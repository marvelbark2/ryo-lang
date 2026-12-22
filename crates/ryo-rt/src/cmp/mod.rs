//! Equality, order and hashing by descriptor (§6.3; T-RT-03).
//!
//! Generic routines that read two values through their type descriptors
//! ([`crate::desc::TypeDesc`]) and apply the rule of §6.3 the descriptor
//! names ([`crate::desc::Compare`]). Every consumer that compares, sorts
//! or hashes values at run time goes through here: the `==`, `!=`, `<`,
//! `<=`, `>` and `>=` of the interpreter and the native tier, sorting, and
//! the keys of maps (T-RT-07).
//!
//! # What a value is here
//!
//! A value is an [`Item`]: `null`, a decoded [`Scalar`], or an object
//! ([`crate::abi::Val`]). No static type is passed in. A scalar carries its
//! kind, an object names its own descriptor in its header, and `null` is
//! `null` whatever the type, so two items say everything a comparison
//! needs. Values held as slot words (registers, argument arrays) become
//! items through [`slot_item`].
//!
//! - [`eq`]: the equality of §6.3(2), for every data type.
//! - [`cmp`]: the order of §6.3(2) and §6.3(3), for the ordered types,
//!   with `null` first (the place sorting and map keys give it).
//! - [`hash`]: a hash that agrees with [`eq`] (§6.3(4)), fed into any
//!   [`Hasher`]. Which hasher is the caller's choice (see below).
//!
//! Each returns a [`CmpError`] where the checker should have stopped the
//! program: operands of two types (§6.3(1)), a value that is not data
//! (§6.1: functions and handles have no `==`), an order asked of a type
//! that has none (§6.3(3)), or a body whose owning module is not
//! available. Callers raise it as the fault `internal` (`From<CmpError>
//! for Fault`); no program that type-checks meets one, except through the
//! open question listed under "Error values" below.
//!
//! # The rules, type by type
//!
//! | Type | Equality | Order |
//! |---|---|---|
//! | `bool`, `int`, `time`, `date`, `duration`, plain enum, `decimal`, generated `id` | the value; in memory, the stored bytes | numeric, signed except `bool`, enums and ids |
//! | `float` | [`float_eq`] (§6.6(2)) | [`float_cmp`] (§6.6(2)) |
//! | `str`, `bytes` | the same bytes | bytewise, a proper prefix first; on `str` this is the order by scalar value, which UTF-8 preserves |
//! | `secret` | the bytes, through `subtle::ConstantTimeEq` (see "Secrets") | none |
//! | `[T]` | lengths, then the elements pairwise | the elements pairwise, a shorter list first on a tie; only for an ordered element type |
//! | `map<K, V>` | length, then entry by entry in ascending key order | none |
//! | record, row, error, case | one type (see "Error values"), the same presence bits, then field by field | none |
//! | `json`, `html`, other opaque data | through the owning module ([`Bodies`]) | none |
//! | function, closure, query, stream, handle | [`CmpError::NotData`] | [`CmpError::NotData`] |
//!
//! Two objects that are one object are equal without being read: equality
//! is reflexive (§6.3(2)), for floats holding NaN too.
//!
//! ## Records of one type, several descriptors
//!
//! Two objects of one structural record type may name two descriptors
//! (fields declared in another order, a projection). Their
//! layouts are equal, because layouts are canonical (T-RT-01): the
//! routines check that the two layouts are equal (once per pair of
//! objects, only when the descriptors differ) and then compare the two
//! bodies offset by offset. Hashing walks a body in its canonical
//! placement, never in a descriptor's declaration order, so every
//! descriptor of a type hashes a value alike.
//!
//! ## Error values
//!
//! A value of the standard type `Error` is an object of any declared error
//! type. §6.3 leaves open how two of them compare (issue SFI-16).
//! The binding interim reading, implemented here: two error objects are
//! equal only if they name one descriptor (one declared error type), and
//! then field by field, as records are. Two error types that
//! share a name are not equal. The hash agrees: an error hashes its type
//! class, then its fields. Two values of an enum with payloads compare the
//! same way by case: another case is unequal, not a type error.
//!
//! The descriptor table derives "data" for an error type from its fields
//! (§6.1(1)), while the static type `Error` is data. An error type with a
//! field that is not data would make `==` on `Error` meet a value without
//! equality; such a pair is [`CmpError::NotData`] when it is read. Whether
//! an error type may declare such a field at all is open (SFI-119).
//!
//! "When it is read" matters inside a larger value. A comparison stops at
//! the first difference, and a part that both sides share is equal without
//! being read, so either may answer before such an error value is met: a
//! list holding it equals another list holding the same object, while a
//! list holding a copy of it is `NotData`. Whether two holders share an
//! object is not for a program to see (§6.2(1)). If no error type may
//! declare such a field, no program can.
//!
//! ## Secrets
//!
//! Two secrets of one length are compared in the same time wherever their
//! contents differ (§6.3(2)). The time does depend on their lengths: two
//! of different lengths are unequal at once, and longer ones take longer.
//! So what a comparison can give away by its time is how long a secret is,
//! never what it holds.
//!
//! # Bodies this crate does not define
//!
//! A map, a `json`, an `html` and an opaque standard type have bodies their
//! owning modules define ([`crate::desc::Body::Owner`]). The routines reach
//! them through a [`Bodies`]: for a map, its entries in ascending key order
//! (§5.3(2)), from which this module compares and hashes maps itself, by
//! the same rules as everything else; for the others, the owning module's
//! own equality and hash. [`NoBodies`] answers none of them;
//! [`testing::TestBodies`] stands in for maps in tests until T-RT-07 lands.
//! The number of entries of a map is its header's `aux` (T-RT-01).
//!
//! # Hashing
//!
//! [`hash`] feeds a value into the caller's [`Hasher`]. Equal values feed
//! equal sequences of writes; that is the whole of §6.3(4). Which hasher
//! to use is the caller's choice: programs cannot see hash values
//! (§6.3(4)), and a map whose keys come from requests needs a hasher
//! keyed per process against collision flooding (T-RT-07's choice, for
//! example the standard library's `RandomState`). Tests use a fixed one.
//!
//! - A `float` hashes [`float_hash_bits`]: every NaN alike, `-0` as `+0`.
//! - A `secret` hashes the same constant whatever its content: hashing its
//!   text would leave a fingerprint of it in every hash table it passes
//!   through, against §6.9. A constant agrees with equality. The price is
//!   that values which differ only in secrets all collide: in a hash table
//!   over them a lookup takes linear time, and filling it quadratic. No map
//!   is slowed by it, because a key type must be ordered (§5.3(2)) and a
//!   `secret` is not. It is met where a hash only finds equal values:
//!   `unique` (§26.2) over secrets, or over records that agree in every
//!   other field. Code that hashes a list of unknown length for that
//!   purpose should expect it.
//! - A map hashes its length, then its entries in key order, so equal maps
//!   hash alike (0.1 hashed every map to one constant).
//!
//! # Cost
//!
//! Scalar fields and elements are compared in place, by their stored width,
//! without decoding.
//!
//! **Records of scalars.** Two records of one descriptor without reference
//! fields are answered before anything else is set up, by one pass over
//! their words that stops at the first difference. Equal words are equal
//! values. Two words that differ are unequal values unless they are two
//! NaNs or two zeros of a `float` field, so they are read as two `float`s
//! first: if those differ, as nearly always, the answer is "unequal"
//! whatever the words hold. Only otherwise is the field at that word looked
//! up, in constant time, amortised over the body: the slower outcome, met
//! only by records whose `float`s are equal with different bits.
//!
//! Two records of one type under two descriptors do not take that pass.
//! Each such pair of objects costs a check that the two layouts agree,
//! linear in the fields, and then the general walk: for eight `int`s,
//! about nine times the cost of the pass. `benches/cmp_record8.rs` measures
//! each of these outcomes.
//!
//! **Nesting.** Composite parts are walked with an explicit stack, one frame
//! per level of nesting (one more for a map whose keys are lists), never
//! one per element. The first eight frames are inline, so shallower values
//! are compared and hashed without allocating. Deeper ones put the stack on
//! the Rust heap, at most 64 bytes a frame for a comparison and 48 for a
//! hash, which no region's memory limit counts; a value nested a million
//! deep is compared without overflowing the native stack.
//!
//! **Sharing.** A part shared by both sides is not read. A part that one
//! side reaches twice is read twice, so two values built apart cost the size
//! of their trees, not of their objects: a chain of records that each hold
//! the previous one in two fields doubles the cost with every level. A walk
//! runs to its end: it has no budget and no point at which a deadline could
//! stop it.
//!
//! **The zero rule.** The passes over words and bytes rely on the contract's
//! zero rule (T-RT-01): the bytes of a `null` or absent scalar and of
//! padding are zero, so equal values have equal bytes; and equal bytes are
//! equal values, since equal float bits are equal floats. Whatever writes a
//! body must keep it, on update too, or equal values compare unequal and
//! hash apart. Debug builds check the scalars without a value of each body
//! whose scalars they compare or hash.
//!
//! # Alternatives rejected
//!
//! - **Recursion on the native stack**: the natural code, but a value
//!   nested deeply enough (a long linked list of records) overflows the
//!   stack, which aborts the worker instead of raising a fault. An explicit
//!   stack with inline frames costs nothing for shallow values.
//! - **Comparison plans precomputed per table** (byte ranges to compare
//!   wholesale, whether a body holds a float): a second structure beside
//!   the descriptors to build and keep in step. Reading the layouts
//!   directly keeps records with the same bytes and records that differ
//!   within the bench line; compiled specialisations can come later from a
//!   native tier.
//! - **Looking up the field of every word that differs**: the first
//!   difference would cost a search among the fields before it could answer
//!   "unequal", and a body with many of them a time quadratic in its size.
//!   Reading the two words as `float`s first needs no field.
//! - **Function pointers for every type's equality**: a record, a list or a
//!   scalar is read by its layout, and descriptors stay data that generic
//!   routines interpret (the crate's design note). The one exception is a
//!   body that its owning module defines, for which there is no layout to
//!   interpret: its descriptor carries that module's functions
//!   ([`crate::desc::OwnerHooks`]).
//! - **No [`Bodies`] parameter, the hooks read directly**: the walks would
//!   be tied to one source of bodies. The parameter costs nothing for
//!   [`crate::desc::OwnerBodies`], which has no fields, and it lets a test
//!   give a map without a map's module. It stays.
//! - **A hook that compares or hashes nested values itself**, by calling
//!   back into this module: each level of nesting would take native stack,
//!   and an `html` can hold a value that holds an `html`. A hook hands
//!   nested values back one step at a time ([`EqStep`], [`HashStep`]), and
//!   the walk keeps them in a frame like any others.
//! - **A hook that returns a list of nested pairs**: an allocation for each
//!   comparison, and every pair collected although the first may decide.
//! - **Comparing whole bodies with one `memcmp` as the answer**: wrong for
//!   floats (NaN, `-0`) and for references, which compare by content. Equal
//!   bytes are only a shortcut to "equal", for bodies without references.
//! - **Map entries by rank**: comparing two maps would then be linear only
//!   for a map that finds its `i`-th entry in constant time. A cursor
//!   ([`MapCursor`]) leaves the representation to the map's module.
//! - **Matching the fields of two descriptors by name**: canonical layouts
//!   make the offsets of one type's fields equal, so a check that the two
//!   layouts are equal replaces a lookup per field.
//! - **`bool` results that panic on misuse**: a panic in the dispatch loop
//!   is the wrong tool for a checker defect. Errors are values, raised as
//!   the fault `internal`.
//! - **Hashing float bits, or maps to a constant, as 0.1 did**: the first
//!   breaks §6.3(4) for NaN and `-0`, the second makes every map collide.
//! - **One hasher fixed by this module**: either predictable (flooding) or
//!   random (no reproducible tests). The caller passes one.
//! - **A static type argument**: items carry what is needed; passing the
//!   type would duplicate it and let the two disagree.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod mem;
pub mod testing;
mod walk;

use core::cmp::Ordering;
use core::fmt;
use core::hash::Hasher;

use crate::abi::{Fault, FaultKind, Item, Val};
use crate::desc::{DescId, TypeDesc};
use crate::layout::{Repr, Scalar, Word};

/// Why two values could not be compared or one could not be hashed. Each
/// is a defect the checker or the image builder should have prevented;
/// callers raise it as the fault `internal`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum CmpError {
    /// A value of a type that is not data: a function, a closure, a query,
    /// a stream or another handle (§6.1), or an error whose type has a
    /// field of such a type (SFI-119). For the error, `desc` is the error
    /// type's descriptor, not that of the field's value.
    ///
    /// An operand of such a type is refused even beside itself. Inside an
    /// operand, only an error can be such a value, and it is reported only
    /// if it is read: in a comparison an earlier difference, or a part that
    /// both operands share, may answer first. Hashing reads every part.
    ///
    /// The test of such a value against the literal `null`, which narrows it
    /// (§5.12), reads only whether there is one: it is the compiler's to
    /// emit and does not come here (SFI-118).
    NotData {
        /// The value's descriptor.
        desc: DescId,
    },
    /// An order asked of a type that has none (§6.3(3)).
    NotOrdered {
        /// The descriptor of the unordered type.
        desc: DescId,
    },
    /// Two operands of different types (§6.3(1)): scalars of two kinds, a
    /// scalar and an object, or objects of two types.
    Mismatch,
    /// A body defined by its owning module that the [`Bodies`] given does
    /// not read: a map, `json`, `html` or an opaque standard type.
    NoBody {
        /// The descriptor of the object.
        desc: DescId,
    },
    /// Words or an object that are not a value of their type: a slot of the
    /// wrong number of words, a presence word other than `0` or `1`, a
    /// scalar outside its kind, `null` in a slot that is not nullable, or a
    /// header that names a descriptor no object may name.
    Malformed {
        /// The descriptor involved.
        desc: DescId,
    },
}

impl fmt::Display for CmpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CmpError::NotData { desc } => {
                write!(f, "a value of type {desc} has no equality (§6.1)")
            }
            CmpError::NotOrdered { desc } => write!(f, "type {desc} has no order (§6.3)"),
            CmpError::Mismatch => f.write_str("operands of two different types (§6.3)"),
            CmpError::NoBody { desc } => write!(
                f,
                "no reader for the body of a value of type {desc}, which its owning module defines"
            ),
            CmpError::Malformed { desc } => {
                write!(f, "words or an object that are not a value of type {desc}")
            }
        }
    }
}

impl std::error::Error for CmpError {}

impl From<CmpError> for Fault {
    /// The fault `internal`: a comparison the checker should have refused.
    fn from(e: CmpError) -> Fault {
        Fault::new(FaultKind::Internal, e.to_string())
    }
}

/// How far a walk over one body has come: what a reader of map bodies keeps
/// between two calls of [`Bodies::next_entry`], and any reader between two
/// of [`Bodies::eq_step`] or [`Bodies::hash_step`].
///
/// The two words are the reader's to use: a rank for entries kept in a
/// sorted array, the path to a leaf for a tree. So a map need not find its
/// `i`-th entry fast to be compared in linear time. They are plain numbers
/// that any safe code can make up, so a reader checks them against the map,
/// as it would an index: memory safety must not rest on their being right.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct MapCursor {
    /// The reader's state; both words zero before the first entry.
    pub state: [u64; 2],
}

impl MapCursor {
    /// Before the first entry of any map.
    pub const START: MapCursor = MapCursor { state: [0; 2] };
}

/// One step of the equality of two bodies ([`Bodies::eq_step`]).
#[derive(Clone, Copy, Debug)]
pub enum EqStep<'v> {
    /// Nothing is left to compare: the two are equal if every nested pair
    /// given before was.
    Equal,
    /// The two are not equal.
    Differ,
    /// Compare these two values, which lie inside the bodies, then ask for
    /// the next step. They are values of one data type, or `null`.
    Nested(Item<'v>, Item<'v>),
}

/// One step of the hash of a body ([`Bodies::hash_step`]).
#[derive(Clone, Copy, Debug)]
pub enum HashStep<'v> {
    /// The whole value has been fed.
    Done,
    /// Feed this value, which lies inside the body, then ask for the next
    /// step.
    Nested(Item<'v>),
}

/// Reads the bodies that their owning modules define
/// ([`crate::desc::Body::Owner`]), for the routines of this module.
/// [`crate::desc::OwnerBodies`] reads them by the hooks of their
/// descriptors.
///
/// Maps are compared and hashed here, from their entries; `json`, `html`
/// and the opaque standard data types are compared and hashed by their
/// owners. A method that does not handle a value answers `None` (or
/// `false`), which the routines report as [`CmpError::NoBody`].
///
/// The routines ask [`Bodies::eq_step`] and [`Bodies::hash_step`], in
/// which an owner can hand nested values back and answer an error of its
/// own. A reader without either need write only the first three methods.
pub trait Bodies {
    /// The entry of the map `map` at `at`, its key and its value, moving
    /// `at` to the entry after it. From [`MapCursor::START`] on, the calls
    /// give every entry in ascending key order (§5.3(2)). `None` if `map`
    /// is not a map this reader knows, or has no entry left.
    ///
    /// Map equality and hashing take as many entries as the map's header
    /// says (`aux`), one call for each, so the order must be the order of
    /// [`cmp`] on the keys, each key once. Their cost is linear in the map
    /// if a step takes constant time, amortised.
    fn next_entry<'v>(&'v self, map: Val<'v>, at: &mut MapCursor) -> Option<(Item<'v>, Item<'v>)>;

    /// The equality of §6.3 of two objects of one data type whose body the
    /// owning module defines, other than a map: `json` (§6.3, row `json`),
    /// `html` (serialised forms), an opaque type (`Password` in constant
    /// time). `None` if this reader does not handle their type.
    fn eq_owned<'v>(&'v self, a: Val<'v>, b: Val<'v>) -> Option<bool>;

    /// Feeds a hash of `a` that agrees with [`Bodies::eq_owned`] into `h`.
    /// `false` if this reader does not handle its type.
    fn hash_owned(&self, a: Val<'_>, h: &mut dyn Hasher) -> bool;

    /// The next step of the equality of `a` and `b`, as
    /// [`Bodies::eq_owned`], for bodies that hold values of other types (an
    /// `html` holds arguments of any data type, §14.8). The calls for one
    /// pair start with [`MapCursor::START`] and pass the same `at`, whose
    /// two words are the reader's to use and to check. They end with an
    /// answer or an error, or when a nested pair differs. A nested value is
    /// never compared here: it is handed back ([`EqStep::Nested`]), so a
    /// deep value takes no native stack.
    ///
    /// The routines ask about two values whose descriptors say one type
    /// class. A class is a number of one table, so for values of two tables
    /// this says nothing: a reader that reads `b` by what it knows of `a`
    /// compares their descriptors first, as [`crate::desc::OwnerBodies`]
    /// does.
    ///
    /// For a type compared in constant time a nested pair is
    /// [`CmpError::Malformed`]: where the walk stops would tell where the
    /// contents differ.
    ///
    /// As provided it asks [`Bodies::eq_owned`].
    fn eq_step<'v>(
        &'v self,
        a: Val<'v>,
        b: Val<'v>,
        at: &mut MapCursor,
    ) -> Result<EqStep<'v>, CmpError> {
        let _ = at;
        match self.eq_owned(a, b) {
            Some(true) => Ok(EqStep::Equal),
            Some(false) => Ok(EqStep::Differ),
            None => Err(CmpError::NoBody {
                desc: a.desc().id(),
            }),
        }
    }

    /// The next step of the hash of `a`, as [`Bodies::hash_owned`]: feeds
    /// into `h` what of `a` comes before the next nested value, and hands
    /// that value back. The calls for one value start with
    /// [`MapCursor::START`] and pass the same `at`. Equal values must feed
    /// equal writes and hand back equal values in one order (§6.3(4)).
    ///
    /// As provided it asks [`Bodies::hash_owned`].
    fn hash_step<'v>(
        &'v self,
        a: Val<'v>,
        at: &mut MapCursor,
        h: &mut dyn Hasher,
    ) -> Result<HashStep<'v>, CmpError> {
        let _ = at;
        if self.hash_owned(a, h) {
            Ok(HashStep::Done)
        } else {
            Err(CmpError::NoBody {
                desc: a.desc().id(),
            })
        }
    }
}

/// A [`Bodies`] that reads none: comparing a map, `json`, `html` or opaque
/// value through it is [`CmpError::NoBody`]. Enough for every other type.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct NoBodies;

impl Bodies for NoBodies {
    fn next_entry<'v>(&'v self, _: Val<'v>, _: &mut MapCursor) -> Option<(Item<'v>, Item<'v>)> {
        None
    }

    fn eq_owned<'v>(&'v self, _: Val<'v>, _: Val<'v>) -> Option<bool> {
        None
    }

    fn hash_owned(&self, _: Val<'_>, _: &mut dyn Hasher) -> bool {
        false
    }
}

/// Whether `a` equals `b` by §6.3(2). Both are values of one data type.
///
/// Linear in the size of the smaller value, as a tree; allocation-free for
/// values nested at most eight deep (see the module's "Cost").
///
/// [`CmpError::NotData`] for an operand that is not data (§6.1), an object
/// beside itself included. A part that is not data, which only an error
/// value can hold, is reported only when it is read: a difference found
/// before it, or a part that both operands share, answers first.
#[inline]
pub fn eq<'v, B: Bodies + ?Sized>(
    bodies: &'v B,
    a: Item<'v>,
    b: Item<'v>,
) -> Result<bool, CmpError> {
    walk::compare(bodies, walk::Mode::Eq, a, b).map(|o| o == Ordering::Equal)
}

/// The order of `a` and `b` by §6.3(2): both values of one ordered type,
/// `null` first (§6.3(3), the place sorting and map keys give it). Agrees
/// with [`eq`]: `Equal` exactly when the two are equal. Its cost is that of
/// [`eq`].
///
/// [`CmpError::NotData`] and [`CmpError::NotOrdered`] go by the operands'
/// own types, an object beside itself included. An ordered type has only
/// ordered parts, so neither depends on which parts are read.
#[inline]
pub fn cmp<'v, B: Bodies + ?Sized>(
    bodies: &'v B,
    a: Item<'v>,
    b: Item<'v>,
) -> Result<Ordering, CmpError> {
    walk::compare(bodies, walk::Mode::Ord, a, b)
}

/// Feeds `a` into `h` so that equal values (by [`eq`]) feed equal writes
/// (§6.3(4)). On an error, part of `a` may have been fed.
#[inline]
pub fn hash<'v, B: Bodies + ?Sized, H: Hasher>(
    bodies: &'v B,
    a: Item<'v>,
    h: &mut H,
) -> Result<(), CmpError> {
    walk::hash(bodies, a, h)
}

/// §6.3 equality of two `float`s (§6.6(2)): IEEE 754 `==`, under which
/// the two zeros are already equal, except that every NaN, whatever its
/// sign and payload, is equal to every other.
///
/// ```
/// use ryo_rt::cmp::float_eq;
///
/// assert!(float_eq(f64::NAN, -f64::NAN));
/// assert!(float_eq(-0.0, 0.0));
/// assert!(!float_eq(1.0, f64::NAN));
/// ```
#[inline]
pub fn float_eq(a: f64, b: f64) -> bool {
    a == b || (a.is_nan() && b.is_nan())
}

/// §6.3 order of two `float`s (§6.6(2)): IEEE 754 comparison where it is
/// defined; every NaN is one value, placed above `+∞`. Agrees with
/// [`float_eq`].
///
/// ```
/// use core::cmp::Ordering;
/// use ryo_rt::cmp::float_cmp;
///
/// assert_eq!(float_cmp(f64::INFINITY, f64::NAN), Ordering::Less);
/// assert_eq!(float_cmp(-0.0, 0.0), Ordering::Equal);
/// assert_eq!(float_cmp(f64::NAN, -f64::NAN), Ordering::Equal);
/// ```
#[inline]
pub fn float_cmp(a: f64, b: f64) -> Ordering {
    match a.partial_cmp(&b) {
        Some(o) => o,
        // At least one is NaN: NaN after everything else, and equal to NaN.
        None => a.is_nan().cmp(&b.is_nan()),
    }
}

/// The bits a `float` is hashed by: one pattern for every NaN, `0` for
/// both zeros, the value's own bits otherwise. Equal floats ([`float_eq`])
/// have equal hash bits.
#[inline]
pub fn float_hash_bits(a: f64) -> u64 {
    if a.is_nan() {
        CANONICAL_NAN
    } else if a == 0.0 {
        0
    } else {
        a.to_bits()
    }
}

/// The quiet NaN every NaN hashes as.
const CANONICAL_NAN: u64 = 0x7ff8_0000_0000_0000;

/// The order of two scalars of one kind (§6.3(2)); every scalar type is
/// ordered. [`CmpError::Mismatch`] for two kinds. (`int`, `time` and
/// `duration` are three kinds even though they are stored alike.)
#[inline]
pub fn scalar_cmp(a: Scalar, b: Scalar) -> Result<Ordering, CmpError> {
    Ok(match (a, b) {
        (Scalar::Bool(x), Scalar::Bool(y)) => x.cmp(&y),
        (Scalar::Int(x), Scalar::Int(y)) => x.cmp(&y),
        (Scalar::Float(x), Scalar::Float(y)) => float_cmp(x, y),
        (Scalar::Time(x), Scalar::Time(y)) => x.cmp(&y),
        (Scalar::Date(x), Scalar::Date(y)) => x.cmp(&y),
        (Scalar::Duration(x), Scalar::Duration(y)) => x.cmp(&y),
        (Scalar::Enum(x), Scalar::Enum(y)) => x.cmp(&y),
        (Scalar::Decimal(x), Scalar::Decimal(y)) => x.cmp(&y),
        (Scalar::Uuid(x), Scalar::Uuid(y)) => x.cmp(&y),
        _ => return Err(CmpError::Mismatch),
    })
}

/// Whether two scalars of one kind are equal (§6.3(2)).
#[inline]
pub fn scalar_eq(a: Scalar, b: Scalar) -> Result<bool, CmpError> {
    scalar_cmp(a, b).map(|o| o == Ordering::Equal)
}

/// Feeds a scalar into `h`, agreeing with [`scalar_eq`].
#[inline]
pub fn hash_scalar<H: Hasher + ?Sized>(s: Scalar, h: &mut H) {
    match s {
        Scalar::Bool(v) => h.write_u8(u8::from(v)),
        Scalar::Int(v) => h.write_i64(v),
        Scalar::Float(v) => h.write_u64(float_hash_bits(v)),
        Scalar::Time(v) => h.write_i64(v.0),
        Scalar::Date(v) => h.write_i32(v.0),
        Scalar::Duration(v) => h.write_i64(v.0),
        Scalar::Enum(v) => h.write_u32(v),
        Scalar::Decimal(v) => h.write_i128(v.0),
        Scalar::Uuid(v) => h.write_u128(v.0),
    }
}

/// The form in which a map stores the key `s` (§6.3(6)): a `float` zero as
/// `+0`; every other scalar, NaN included, unchanged. Equal keys stay
/// equal, so a map that stores keys in this form keeps one entry per key.
/// It is for keys that are scalars: a zero inside a list used as a key keeps
/// its sign until SFI-122 is settled, and finds the same entry either way.
///
/// ```
/// use ryo_rt::cmp::stored_key;
/// use ryo_rt::layout::Scalar;
///
/// let Scalar::Float(k) = stored_key(Scalar::Float(-0.0)) else { unreachable!() };
/// assert!(k.is_sign_positive() && k == 0.0);
/// ```
#[inline]
pub fn stored_key(s: Scalar) -> Scalar {
    match s {
        // `-0.0 == 0.0`, so both zeros become `+0`.
        Scalar::Float(v) => Scalar::Float(if v == 0.0 { 0.0 } else { v }),
        other => other,
    }
}

/// The value held in the slot words `words` of a value of type `desc`,
/// nullable if `nullable` (T-RT-01's slot convention: one or two value
/// words, then a presence word for a nullable scalar; the null pointer for
/// `null` of a reference).
///
/// [`CmpError::Malformed`] if `words` is shorter than the slot, a presence
/// word is neither `0` nor `1`, a scalar is not of its kind, or a
/// reference slot that is not nullable holds the null pointer.
///
/// # Safety
///
/// A reference word is the null pointer or was written by
/// [`Word::from_ptr`] from an object that obeys the contract of
/// [`Val::from_raw`] for all of `'r`.
pub unsafe fn slot_item<'r>(
    desc: &TypeDesc,
    nullable: bool,
    words: &[Word],
) -> Result<Item<'r>, CmpError> {
    let malformed = CmpError::Malformed { desc: desc.id() };
    let slot = desc.slot(nullable);
    if words.len() < slot.words() as usize {
        return Err(malformed);
    }
    match desc.repr() {
        // SAFETY: the caller's obligation is that of `Val::from_word`.
        Repr::Ref => match unsafe { Val::from_word(words[0]) } {
            Some(v) => Ok(Item::Obj(v)),
            None if nullable => Ok(Item::Null),
            None => Err(malformed),
        },
        Repr::Scalar(kind) => {
            if slot.has_presence() {
                match words[kind.storage().words() as usize].bits() {
                    0 => return Ok(Item::Null),
                    1 => {}
                    _ => return Err(malformed),
                }
            }
            Scalar::read_words(kind, words)
                .map(Item::Scalar)
                .ok_or(malformed)
        }
    }
}
