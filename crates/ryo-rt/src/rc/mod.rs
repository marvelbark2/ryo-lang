//! Reference counts: giving counts back, freeing, and updating a value in
//! place when nothing else holds it (§6.2, §7.4, Annex B.1; plan ch. 4.5
//! "Ownership"; T-RT-02).
//!
//! # Design note
//!
//! Every object carries a non-atomic count ([`crate::layout::ObjHeader`]);
//! every count in Rust is an [`Owned`]. This module is what happens when
//! one is given back, and how an updating method changes a value.
//!
//! - **Release.** Dropping an [`Owned`] (or [`release`]) takes one off the
//!   count. A frozen count ([`crate::layout::COUNT_FROZEN`]) is never
//!   written. At zero the object is freed: each reference it holds is
//!   released in turn, deepest first, with an explicit stack (one frame per
//!   level of nesting, inline up to 16), so neither a long list nor a deep
//!   chain of records uses the native stack; then its block goes back on
//!   its region's free list ([`crate::region`]), and a handle object's
//!   resource is closed ([`crate::handle`]). The block's size is computed
//!   from the object's descriptor (a record's layout, a string's length, a
//!   list's capacity).
//! - **Bodies of other modules.** An object whose body only its owning
//!   module knows (a map, `json`, `html`, a query, an opaque type, a string
//!   of the form that [`crate::layout::BYTES_FLAG`] marks) is walked by the
//!   form that module gave its descriptor ([`crate::desc::OwnerHooks`]):
//!   where its references lie and how large its block is. Release, both
//!   copies and the check of [`copy_out`] are then the same walks as for a
//!   record. Without hooks such an object keeps its memory and its
//!   references until its region ends, and copying it is
//!   [`CopyError::Owner`].
//! - **`make_unique`.** Every updating method (Annex B.1) and every
//!   assignment to a path (§7.4(2)) starts with [`make_unique`]: when the
//!   receiver's count is one, the value is changed in place; otherwise it
//!   is copied (a shallow copy that takes a count of each reference) and
//!   the copy is changed. Data is immutable (§6.2(1)) and a count of one
//!   means nothing else can reach the value, so the change is not
//!   observable (the note to §6.2): this is what makes `xs.push(x)` in a
//!   loop linear (plan ch. 4.5).
//! - **[`Unique`] and [`UniqueMut`].** A `Unique` holds a count that was
//!   its object's only one; a `UniqueMut` is exclusive access to such an
//!   object through
//!   the place that holds it: the `Unique` itself, or a field or element of
//!   an object reached through another `UniqueMut`. A list that must grow
//!   moves to a block of at least twice the capacity and writes its new
//!   address into that place, so a path update (`a.b[i].c = e`)
//!   changes in place every level held once, and copies only the levels
//!   that are shared ([`UniqueMut::field_mut`], [`UniqueMut::elem_mut`]).
//!   Its methods are the operations the updating methods of Annex B.1 and
//!   the assignments of §7.4 are made of; the collection natives (T-RT-07)
//!   build on them. Each change checks the count again (one load): a
//!   `Val` lent by a `Unique` can be counted again, by [`copy_out`] keeping
//!   an object already in its target region for instance, and such an
//!   object is then copied before it changes, so the holder of the new
//!   count never sees the change.
//! - **[`copy_out`]** moves a value to another region of the worker by a
//!   deep copy that keeps what is frozen in a heap that outlives it, and
//!   what already lives in the target region when everything it reaches is
//!   kept too; [`crate::region::FrozenHeap::freeze`] makes the frozen form
//!   of a top-level `let`. Both copy an object reached twice once.
//!
//! ## What keeps region values safe
//!
//! The invariant every count relies on is the one of
//! [`crate::abi::Val::from_raw`]: **nothing reached through a count of
//! lifetime `'r` lives shorter than `'r`**. Lifetimes keep it: a value is
//! built, or stored by an update, only from values of the same lifetime.
//!
//! An object's region alone says nothing about what it refers to. An
//! object reached through a `Unique<'r>` may live in a longer-lived region
//! than `'r` (an `Owned` is covariant), and an update stores in it values
//! of `'r`; a host may borrow a long-lived region for a short lifetime and
//! build objects there from values of that lifetime. Both are safe, because
//! such an object is reached only through counts of the shorter lifetime:
//! it is freed (or forgotten and unreachable) before that lifetime ends.
//! Two operations hand out a longer lifetime than their source had, and
//! neither trusts an object's region for what the object reaches:
//! [`copy_out`] keeps an object of the target region only after checking
//! that everything the object reaches is kept as well, and
//! [`crate::region::FrozenHeap::freeze`] copies every object that is not already in its
//! heap, whose objects refer only into that heap.
//!
//! ## Not here
//!
//! The map methods of Annex B.1 (`m.remove(k)`, `m.clear()`) and the entry
//! that `m[k] = e` adds (§7.4(3)) are T-RT-07's: a map's body is its
//! module's, and so are the hooks by which it is released and copied here.
//!
//! The rules of §7.4 above these primitives are not checked here: the root
//! of a place (§7.4(1)) and the ban on assigning a field of a row (§7.4(6))
//! are the checker's, and re-checking invariants after a field is assigned
//! (§7.4(5)) is the generated code's, which runs the check after
//! [`UniqueMut::set_field`].
//!
//! ## Alternatives rejected
//!
//! - **Recursive release**: a list of a million nested records, or a long
//!   chain, would overflow the native stack.
//! - **Copy on every update** (value semantics by construction): `push`
//!   in a loop would be quadratic.
//! - **Updating in place only objects of the current region**: the native
//!   context does not say which region it allocates in (naming it would
//!   widen the `abi` contract's `Host`), every update would pay a lookup of
//!   its object's region, and it would not make an object's region a bound
//!   on what it reaches: a host that borrows a region for a shorter time
//!   builds such objects without any update. Checking what [`copy_out`]
//!   keeps covers both.
//! - **`copy_out` keeping every object of its target region as it is**:
//!   unsound, for the reasons above.
//! - **Growing a list by a fixed step**: a loop of `n` pushes would
//!   allocate `n ÷ step` times; doubling allocates `log₂ n` times.
//! - **A deep copy without a memo**: a value that shares a part twice at
//!   each of `n` levels (`[a, a]`, then `[b, b]`, …) would take `2ⁿ`
//!   copies.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub(crate) mod copy;
pub(crate) mod owner;
pub(crate) mod release;
mod unique;

use core::fmt;

pub use copy::copy_out;
pub(crate) use release::release_raw;
pub(crate) use unique::stable_order;
pub use unique::{Unique, UniqueMut};

use crate::abi::{Fault, FaultKind, NativeCx, Owned, WriteError};
use crate::layout::COUNT_UNIQUE;

/// The smallest capacity a list grows to.
pub const MIN_LIST_CAP: usize = 4;

/// Gives one count back: the same as dropping `v` (D-21). At zero the
/// object is freed, as the [module documentation](self) describes.
#[inline]
pub fn release(v: Owned<'_>) {
    drop(v);
}

/// Whether `v` is the only count of its object: the case in which an
/// updating method changes it in place.
#[inline]
pub fn is_unique(v: &Owned<'_>) -> bool {
    v.val().count() == COUNT_UNIQUE
}

/// The value of `v`, held once, to change: `v`'s own object if its count is
/// one, else a shallow copy in `cx`'s region (holding a count of each of its
/// references) and `v`'s count is given back. Every updating method begins
/// here.
///
/// An error is returned, and `v` given back, if the object is shared and
/// this module cannot copy it: a handle, a body that only its owning module
/// knows and gave no hooks for, or a descriptor of another table than
/// `cx`'s. A module that copies its own bodies better than byte by byte (a
/// map that drops its empty places) uses [`Unique::try_from_owned`] and
/// makes the copy itself.
pub fn make_unique<'r>(cx: &mut NativeCx<'_, 'r>, v: Owned<'r>) -> Result<Unique<'r>, CopyError> {
    match Unique::try_from_owned(v) {
        Ok(u) => Ok(u),
        Err(v) => {
            let copy = copy::shallow_copy(cx, v.val(), 0)?;
            drop(v);
            // SAFETY: the copy is fresh, in `cx`'s region (which outlives
            // 'r), with one count, handed over here.
            Ok(unsafe { Unique::from_raw(copy) })
        }
    }
}

/// As [`make_unique`], for a list that is about to receive `additional`
/// elements: the result has room for them. A shared list is copied once,
/// straight into a block of at least twice its length; a list held once
/// grows in place or moves to such a block.
pub fn make_unique_reserving<'r>(
    cx: &mut NativeCx<'_, 'r>,
    v: Owned<'r>,
    additional: usize,
) -> Result<Unique<'r>, UpdateError> {
    match Unique::try_from_owned(v) {
        Ok(mut u) => {
            if additional > 0 {
                u.as_mut().reserve(cx, additional)?;
            }
            Ok(u)
        }
        Err(v) => {
            let copy = copy::shallow_copy(cx, v.val(), additional).map_err(UpdateError::Copy)?;
            drop(v);
            // SAFETY: the copy is fresh, in `cx`'s region (which outlives
            // 'r), with one count, handed over here.
            Ok(unsafe { Unique::from_raw(copy) })
        }
    }
}

/// Why a value could not be copied.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum CopyError {
    /// It holds a handle of this type, which cannot be copied, stored or
    /// sent (§6.1(2)).
    Handle(Box<str>),
    /// It holds an object of this type, whose body only its owning module
    /// knows and whose descriptor has no hooks.
    Owner(Box<str>),
    /// It holds an object whose descriptor belongs to another table than
    /// the target's.
    ForeignTable,
    /// The copy would be longer than [`crate::layout::MAX_LEN`] elements.
    TooLong,
}

impl fmt::Display for CopyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CopyError::Handle(t) => write!(f, "a `{t}` is a handle and cannot be copied"),
            CopyError::Owner(t) => write!(f, "a `{t}` is copied only by its owning module"),
            CopyError::ForeignTable => f.write_str("a descriptor of another table"),
            CopyError::TooLong => f.write_str("longer than 2³¹ − 1 elements"),
        }
    }
}

impl std::error::Error for CopyError {}

/// Why an update could not be made.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
#[non_exhaustive]
pub enum UpdateError {
    /// No element `index` in a list of `len` elements: the fault `index`
    /// (§7.4(3), Annex B.1).
    Index {
        /// The index asked for.
        index: usize,
        /// The list's length.
        len: usize,
    },
    /// The field or element holds `null`, so there is no value to change in
    /// place.
    Null,
    /// The value does not fit the place, or the object is not of the body
    /// the operation needs.
    Write(WriteError),
    /// A shared part could not be copied.
    Copy(CopyError),
}

impl UpdateError {
    /// The fault a native reports for this error: `index` for a missing
    /// element, `internal` for anything else (a defect of the caller, since
    /// static types rule the rest out).
    pub fn to_fault(&self) -> Fault {
        match self {
            UpdateError::Index { index, len } => Fault::new(
                FaultKind::Index,
                format!("index {index} is out of range for a list of {len} elements"),
            ),
            e => Fault::new(FaultKind::Internal, e.to_string()),
        }
    }
}

impl fmt::Display for UpdateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            UpdateError::Index { index, len } => {
                write!(
                    f,
                    "index {index} is out of range for a list of {len} elements"
                )
            }
            UpdateError::Null => f.write_str("the place holds null"),
            UpdateError::Write(e) => e.fmt(f),
            UpdateError::Copy(e) => e.fmt(f),
        }
    }
}

impl std::error::Error for UpdateError {}

impl From<WriteError> for UpdateError {
    fn from(e: WriteError) -> UpdateError {
        UpdateError::Write(e)
    }
}

impl From<CopyError> for UpdateError {
    fn from(e: CopyError) -> UpdateError {
        UpdateError::Copy(e)
    }
}
