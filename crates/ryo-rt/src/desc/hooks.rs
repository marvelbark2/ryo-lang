//! What a type's owning module adds to its descriptor in code: how an
//! object whose body only that module knows is released, copied, compared,
//! hashed and written.
//!
//! # Why hooks, and where they live
//!
//! Most objects are read by their layout, and generic routines need nothing
//! else. A map, a `json`, an `html` or a `Regex` has a body of its owner's
//! making ([`super::Body::Owner`]). Release, copy and comparison meet such
//! an object inside another value and have only its header, which names its
//! descriptor; the owner may be a crate that this one cannot name. So the
//! descriptor carries the owner's functions.
//!
//! They are **code, not data**: no part of an image, which could not store
//! a function, and no part of a descriptor's equality. The image build
//! gives them to [`super::DescBuilder::set_hooks`] when it builds the
//! table: for an opaque type from its registration record
//! ([`crate::abi::OpaqueType`]), and for a built-in type from the one
//! public constant its owner exports.
//!
//! # Two forms of body
//!
//! - **Slots and bytes** ([`OwnerHooks::slots`]): a number of references,
//!   then plain bytes, made by [`crate::abi::NewBody`]. Both lengths are
//!   written into the block by this crate and never asked of the owner, so
//!   an owner without `unsafe` cannot break memory safety, whatever its
//!   hooks answer. It writes neither release, nor copy, nor the check of
//!   what a body reaches: [`crate::rc`] does all three with one walk.
//! - **Raw** ([`OwnerHooks::raw`]): the owner answers how large the block is
//!   and where its next reference lies, under a contract that needs
//!   `unsafe` to promise. This is for the bodies this crate defines itself:
//!   maps, whose entries have types of their own, and a second form of
//!   string (an object of a byte string's descriptor with
//!   [`crate::layout::BYTES_FLAG`] set in `aux`).
//!
//! The same limits hold for both:
//!
//! - A region ends without visiting its objects, so nothing in a body may
//!   need a visit: no `Box`, no `Vec`, no open resource.
//! - A copy lies at another address, so a body does not point into itself.
//! - A reference outside the slots would have no count, so there is none.
//! - Several workers can read one frozen body at once, so reading never
//!   writes: no cache, no `Cell`.
//! - A large compiled thing is a part of the image, and a body holds its
//!   index. The equality and hash hooks are given no context to look it up
//!   with: what they compare is in the body or behind one of its slots.
//!
//! # What each hook does with counts
//!
//! | Hook | Counts | When it fails or panics |
//! |---|---|---|
//! | release (`rc`, from the body's form) | each reference gives up its count; `rc` then frees the block | the other objects of the walk are freed, then the panic goes on; an object whose own hook panicked keeps its block, and the references not yet found, until its region ends |
//! | copy (`rc`) | the copy takes a count of every object that its slots name; those of the source stay | the unfinished copy is released, and the source is as it was |
//! | check (`rc`: is all it reaches kept?) | none | as copy |
//! | equality, hash, map entry | borrow only, and allocate nothing in the region | an error is the comparison's error; a panic goes on to [`crate::abi::run_native`] |
//! | write | owns the output and a count of the value from the call on, while it waits too | the count is released however the write ends; the output is returned by a write that is done or has no form, and lost with one that fails, panics or is dropped while it waits |
//!
//! Release, copy, check, equality and hash take no native stack for a
//! nested value: what lies behind a reference is handed back to the walk
//! that called the hook, which keeps it on an explicit stack. A write has no
//! such step ([`WriteHook`] says what that costs).
//!
//! # Alternatives rejected
//!
//! - **A registry of owners beside the table**: a second structure to pass
//!   to every `drop`, which has only the object's address.
//! - **A trait object per type**: the same two pointers, plus a generic
//!   `dyn` whose methods cannot be constants of a `static` record as simply.
//! - **Safe release and copy hooks written by each owner**: each would be a
//!   walk to get right, and a wrong one breaks every value that holds such
//!   an object. An owner states its form instead.
//! - **The next reference as "the i-th"**: a map would have to find its
//!   `i`-th occupied entry from the start each time. The raw form asks for
//!   the first reference at or after an offset, which needs no state beside
//!   the offset, and which a walk can ask again.

use core::fmt;
use core::hash::Hasher;
use core::ptr::{self, NonNull};

use super::{DescId, Format};
use crate::abi::{Item, NativeCx, Output, Owned, Val, WriteStep};
use crate::cmp::{Bodies, CmpError, EqStep, HashStep, MapCursor};
use crate::layout::ObjHeader;

/// The size in bytes that the block of a raw body was allocated with.
pub type SizeHook = unsafe fn(NonNull<ObjHeader>) -> usize;

/// The offset in bytes of the first reference slot of a raw body at or
/// after an offset, or `None` where there is none.
pub type NextRefHook = unsafe fn(NonNull<ObjHeader>, usize) -> Option<usize>;

/// The next step of the equality of two bodies: [`crate::cmp::Bodies::eq_step`]
/// for one type.
///
/// Both values are of one descriptor, the one that was given the hook:
/// [`OwnerBodies`] answers for any other pair itself. So a hook reads the
/// second body by the same rules as the first.
pub type EqualHook = for<'v> fn(Val<'v>, Val<'v>, &mut MapCursor) -> Result<EqStep<'v>, CmpError>;

/// The next step of the hash of a body: [`crate::cmp::Bodies::hash_step`]
/// for one type.
pub type HashHook =
    for<'v> fn(Val<'v>, &mut MapCursor, &mut dyn Hasher) -> Result<HashStep<'v>, CmpError>;

/// The next entry of a map: [`crate::cmp::Bodies::next_entry`] for one
/// type. Anyone can make up a cursor, so the hook checks it against the map.
pub type EntryHook = for<'v> fn(Val<'v>, &mut MapCursor) -> Option<(Item<'v>, Item<'v>)>;

/// Appends the whole encoded form of a value to an output
/// ([`NativeCx::write_owned`]).
///
/// The hook is given one count of the value, the format, and the output,
/// which it gives back when it is done. For [`Format::Json`] what it appends
/// is one complete JSON value, with its quotes and escapes. Where a part of
/// the value is a function to call, the hook calls it there and then, and
/// each of these calls can wait ([`WriteStep::Waiting`]). A format that the
/// type has no form for is [`WriteStep::NoForm`], with the output as it was
/// given.
///
/// **Nested values.** A hook that meets a value of another owner calls
/// [`NativeCx::write_owned`] for it, or the encoder that does, and each such
/// level takes native stack: a value of some thousand owners nested in one
/// another overflows it, which ends the process. A hook therefore keeps the
/// nested values of its own type, which data can nest to any depth, on a
/// list of its own and not on the native stack.
pub type WriteHook =
    for<'c, 'r> fn(&mut NativeCx<'c, 'r>, Owned<'r>, Format, Output) -> WriteStep<'r>;

/// How `rc` finds the block and the references of a body.
#[derive(Clone, Copy)]
pub(crate) enum BodyForm {
    /// Reference slots, then bytes; both lengths are in the block.
    Slots,
    /// What the owner answers.
    Raw {
        /// The size of the block.
        size: SizeHook,
        /// The next reference slot.
        next_ref: NextRefHook,
    },
}

/// The hooks of one type whose body its owning module defines (this
/// module's notes). Made in a `const`; the owner exports one constant:
///
/// ```
/// #![forbid(unsafe_code)]
///
/// use core::hash::Hasher;
/// use ryo_rt::abi::Val;
/// use ryo_rt::cmp::{CmpError, EqStep, HashStep, MapCursor};
/// use ryo_rt::desc::{DescBuilder, Kind, OpaqueClass, OwnerHooks};
///
/// /// A `Path` is its text, in the bytes of its body.
/// fn equal<'v>(a: Val<'v>, b: Val<'v>, _: &mut MapCursor) -> Result<EqStep<'v>, CmpError> {
///     Ok(if a.body_bytes() == b.body_bytes() { EqStep::Equal } else { EqStep::Differ })
/// }
///
/// fn hash<'v>(
///     a: Val<'v>,
///     _: &mut MapCursor,
///     h: &mut dyn Hasher,
/// ) -> Result<HashStep<'v>, CmpError> {
///     h.write(a.body_bytes().unwrap_or(&[]));
///     Ok(HashStep::Done)
/// }
///
/// pub const PATH_HOOKS: OwnerHooks = OwnerHooks::slots().with_equality(equal, hash);
///
/// let mut b = DescBuilder::new();
/// let path = b.add(
///     "Path",
///     Kind::Opaque { class: OpaqueClass::Data { encodable: true, constant_time: false } },
/// );
/// b.set_hooks(path, &PATH_HOOKS).unwrap();
/// let table = b.build().unwrap();
/// assert!(table[path].hooks().is_some());
/// ```
#[derive(Clone, Copy)]
pub struct OwnerHooks {
    pub(crate) form: BodyForm,
    pub(crate) equality: Option<(EqualHook, HashHook)>,
    pub(crate) entries: Option<EntryHook>,
    pub(crate) write: Option<WriteHook>,
}

impl OwnerHooks {
    /// A body of reference slots and bytes, made by
    /// [`crate::abi::NewBody`]: released, copied and checked by this crate.
    /// The one form for an owner that may not use `unsafe`. Not for a map,
    /// whose `aux` is its number of entries, nor for a byte string.
    pub const fn slots() -> OwnerHooks {
        OwnerHooks::of(BodyForm::Slots)
    }

    /// A body whose owner answers its size and where its references lie.
    ///
    /// # Safety
    ///
    /// For every object of a descriptor that is given these hooks (for a
    /// byte string, every one with [`crate::layout::BYTES_FLAG`] set), live
    /// or with its count at zero but not yet freed, both functions may be
    /// called with its address, any number of times and on any worker that
    /// can read the object, and:
    ///
    /// - `size` answers the size the object was allocated with, a multiple
    ///   of [`crate::layout::OBJECT_ALIGN`] and at least
    ///   [`crate::layout::HEADER_SIZE`]; a body that changes its size in
    ///   place is not possible.
    /// - `next_ref(obj, from)` answers the offset of the first reference
    ///   slot that lies at `from` or after it: `from` ≤ answer, 8-aligned,
    ///   at or past the header, with its 8 bytes inside the block. Asked
    ///   again from past each answer until `None`, it gives every reference
    ///   slot of the body once, in ascending order. A slot holds null or one
    ///   count of a live object that lives at least as long as this one.
    ///   A slot that holds null may be left out.
    /// - Both read the object's own block only, never through a reference:
    ///   while an object is released, what it refers to may be gone.
    /// - The answers depend on the block's contents alone, and of a
    ///   reference slot on no more than whether it holds null. So a byte
    ///   copy of the block answers the same, and one whose slots are filled
    ///   one by one answers for those filled so far.
    /// - Either may panic; it answers right otherwise.
    ///
    /// The body holds what this module's notes allow, and nothing else.
    pub const unsafe fn raw(size: SizeHook, next_ref: NextRefHook) -> OwnerHooks {
        OwnerHooks::of(BodyForm::Raw { size, next_ref })
    }

    const fn of(form: BodyForm) -> OwnerHooks {
        OwnerHooks {
            form,
            equality: None,
            entries: None,
            write: None,
        }
    }

    /// The same, with the equality and the hash of the type: `json`,
    /// `html`, or an opaque data type. They come together because they must
    /// agree: two values that are equal feed the hasher the same writes
    /// (§6.3(4)). Without them, comparing such a value is
    /// [`CmpError::NoBody`].
    ///
    /// The equality hook is only ever given two values of the descriptor
    /// that has these hooks ([`OwnerBodies`]).
    ///
    /// A nested pair is compared part against part. A type whose equality is
    /// that of a whole form (`html`, §14.8) therefore gives one form one
    /// body: parts that can be divided in more than one way are joined when
    /// the value is made, since neither hook has a context to join them
    /// with.
    ///
    /// For a type compared in constant time (`Password`,
    /// [`super::Compare::ConstantTime`]) the equality hook must take the
    /// same time wherever the contents differ, and hands nothing nested
    /// back, which is [`CmpError::Malformed`]. Its hash hook is not called:
    /// every value of such a type hashes alike, as a `secret` does, so an
    /// owner cannot forget it.
    pub const fn with_equality(self, equal: EqualHook, hash: HashHook) -> OwnerHooks {
        OwnerHooks {
            equality: Some((equal, hash)),
            ..self
        }
    }

    /// The same, with the reader of a map's entries. Only for a map.
    pub const fn with_entries(self, next: EntryHook) -> OwnerHooks {
        OwnerHooks {
            entries: Some(next),
            ..self
        }
    }

    /// The same, with the function that writes a value's encoded form.
    pub const fn with_write(self, write: WriteHook) -> OwnerHooks {
        OwnerHooks {
            write: Some(write),
            ..self
        }
    }

    /// Whether the body is of the form that [`crate::abi::NewBody`] makes.
    pub const fn has_slots(&self) -> bool {
        matches!(self.form, BodyForm::Slots)
    }
}

/// The form and which hooks are there, never an address, so that output is
/// the same from run to run.
impl fmt::Debug for OwnerHooks {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("OwnerHooks")
            .field("form", &if self.has_slots() { "slots" } else { "raw" })
            .field("equality", &self.equality.is_some())
            .field("entries", &self.entries.is_some())
            .field("write", &self.write.is_some())
            .finish()
    }
}

/// The hooks of a descriptor, which are not part of what it is: two
/// descriptors are equal whatever their hooks.
#[derive(Clone, Copy, Default, Debug)]
pub(crate) struct Attached(pub(crate) Option<&'static OwnerHooks>);

impl PartialEq for Attached {
    fn eq(&self, _: &Attached) -> bool {
        true
    }
}

/// Reads the bodies of owners through the hooks of their descriptors: the
/// [`Bodies`] that the interpreter, the collections and the codecs give to
/// [`crate::cmp`]. A value without the hook asked for is
/// [`CmpError::NoBody`].
///
/// Two values of two descriptors are [`CmpError::Mismatch`], and no hook is
/// asked: the hook of the one would read the body of the other as its own.
/// So whoever builds a table gives each type with these hooks one descriptor
/// in it, the built-in one for `json` and `html`; the builder does not
/// refuse a second, whose values would not compare with those of the first.
/// Values of two tables can reach this reader all the same, and so can any
/// two values, since it is public.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct OwnerBodies;

fn no_body<T>(desc: DescId) -> Result<T, CmpError> {
    Err(CmpError::NoBody { desc })
}

impl Bodies for OwnerBodies {
    fn next_entry<'v>(&'v self, map: Val<'v>, at: &mut MapCursor) -> Option<(Item<'v>, Item<'v>)> {
        map.desc().hooks()?.entries?(map, at)
    }

    /// The answer, where the hook gives one without nested values; the
    /// walks of [`crate::cmp`] ask [`Bodies::eq_step`].
    fn eq_owned<'v>(&'v self, a: Val<'v>, b: Val<'v>) -> Option<bool> {
        match self.eq_step(a, b, &mut { MapCursor::START }) {
            Ok(EqStep::Equal) => Some(true),
            Ok(EqStep::Differ) => Some(false),
            Ok(EqStep::Nested(..)) | Err(_) => None,
        }
    }

    /// As [`OwnerBodies::eq_owned`]: `true` where the hook feeds the whole
    /// value itself.
    fn hash_owned(&self, a: Val<'_>, h: &mut dyn Hasher) -> bool {
        matches!(
            self.hash_step(a, &mut { MapCursor::START }, h),
            Ok(HashStep::Done)
        )
    }

    fn eq_step<'v>(
        &'v self,
        a: Val<'v>,
        b: Val<'v>,
        at: &mut MapCursor,
    ) -> Result<EqStep<'v>, CmpError> {
        if !ptr::eq(a.desc(), b.desc()) {
            return Err(CmpError::Mismatch);
        }
        match a.desc().hooks().and_then(|h| h.equality) {
            Some((equal, _)) => equal(a, b, at),
            None => no_body(a.desc().id()),
        }
    }

    fn hash_step<'v>(
        &'v self,
        a: Val<'v>,
        at: &mut MapCursor,
        h: &mut dyn Hasher,
    ) -> Result<HashStep<'v>, CmpError> {
        match a.desc().hooks().and_then(|h| h.equality) {
            Some((_, hash)) => hash(a, at, h),
            None => no_body(a.desc().id()),
        }
    }
}
