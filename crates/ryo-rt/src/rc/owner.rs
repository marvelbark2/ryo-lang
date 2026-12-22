//! The blocks and the references of bodies that their owning modules define,
//! found through the hooks of their descriptors
//! ([`crate::desc::OwnerHooks`]): the one place that `free_dead`, both
//! copies and the check of [`super::copy_out`] ask.
//!
//! # The body of slots and bytes
//!
//! ```text
//! offset 16  u32  number of reference slots n
//! offset 20  u32  number of bytes b
//! offset 24  n pointers, each null or one count
//! 24 + 8n    b bytes, then zeros to a multiple of 8
//! ```
//!
//! Both numbers are written when the object is made and never change, so
//! the size a block is freed with is the one it was allocated with, and no
//! code of an owner takes part in finding a reference.
//!
//! # A raw body
//!
//! Its owner answers its size and its next reference slot at or after an
//! offset. A walk keeps the place it has come to as a number of words after
//! the header, in the `u32` that indexes the references of any other object:
//! every slot below [`RAW_SLOTS_END`] is in reach. A copy asks for every slot
//! before it allocates: a hook that panics then leaves nothing half counted.

use core::any::Any;
use core::ptr::NonNull;
use std::panic::{self, AssertUnwindSafe};

use smallvec::SmallVec;

use super::release::ref_at;
use crate::desc::{Body, BodyForm, TypeDesc};
use crate::layout::{BYTES_FLAG, HEADER_SIZE, OBJECT_ALIGN, ObjHeader};
use crate::region::MAX_OBJECT_SIZE;

/// Where a body of slots and bytes holds its number of slots.
const SLOTS_LEN_OFFSET: usize = HEADER_SIZE;
/// Where it holds its number of bytes.
const BYTES_LEN_OFFSET: usize = HEADER_SIZE + 4;
/// Where its slots begin.
const SLOTS_OFFSET: usize = HEADER_SIZE + 8;
/// The size of a slot.
const WORD: usize = 8;

/// Where the reference slots of a raw body end at the latest: a walk cannot
/// go on past a later one, and panics there.
pub(crate) const RAW_SLOTS_END: usize = HEADER_SIZE + u32::MAX as usize * WORD;

/// The offset from which a walk of a raw body looks for its next slot.
#[inline]
fn raw_from(at: u32) -> usize {
    HEADER_SIZE + at as usize * WORD
}

/// The place of a walk that has come past the slot at `offset`.
#[inline]
fn raw_past(offset: usize) -> u32 {
    u32::try_from((offset - HEADER_SIZE) / WORD + 1)
        .expect("a reference slot of a raw body within reach of a walk")
}

/// The size of a body of `slots` references and `bytes` bytes with its
/// header, or `None` past what a `u32` of either or one object
/// ([`MAX_OBJECT_SIZE`]) holds.
pub(crate) fn body_size(slots: usize, bytes: usize) -> Option<usize> {
    u32::try_from(slots).ok()?;
    u32::try_from(bytes).ok()?;
    slots
        .checked_mul(WORD)?
        .checked_add(SLOTS_OFFSET)?
        .checked_add(bytes)?
        .checked_next_multiple_of(OBJECT_ALIGN)
        .filter(|&n| n <= MAX_OBJECT_SIZE)
}

/// The offset of slot `i` of a body of slots and bytes.
#[inline]
pub(crate) fn body_slot_offset(i: usize) -> usize {
    SLOTS_OFFSET + WORD * i
}

/// Writes the two lengths of a body of slots and bytes.
///
/// # Safety
///
/// `obj` is a fresh object of [`body_size`]`(slots, bytes)` bytes.
pub(crate) unsafe fn set_body_lens(obj: NonNull<ObjHeader>, slots: usize, bytes: usize) {
    let p = obj.as_ptr().cast::<u8>();
    // SAFETY: a body of slots and bytes has at least 24 bytes; both offsets
    // are 4-aligned in it. The numbers fit (`body_size` checked them).
    unsafe {
        p.add(SLOTS_LEN_OFFSET).cast::<u32>().write(slots as u32);
        p.add(BYTES_LEN_OFFSET).cast::<u32>().write(bytes as u32);
    }
}

/// The two lengths of a body of slots and bytes.
///
/// # Safety
///
/// `obj` is an object with such a body.
#[inline]
pub(crate) unsafe fn body_lens(obj: NonNull<ObjHeader>) -> (usize, usize) {
    let p = obj.as_ptr().cast::<u8>();
    // SAFETY: as in `set_body_lens`, which wrote them.
    unsafe {
        (
            p.add(SLOTS_LEN_OFFSET).cast::<u32>().read() as usize,
            p.add(BYTES_LEN_OFFSET).cast::<u32>().read() as usize,
        )
    }
}

/// How the body of an object of `desc` whose header says `aux` is walked,
/// if its owner said so: an owner body with hooks, or a byte string of the
/// form that [`BYTES_FLAG`] marks whose descriptor has them. `None` for
/// every other object.
#[inline]
pub(crate) fn form(desc: &TypeDesc, aux: u32) -> Option<&'static BodyForm> {
    let hooks = desc.hooks()?;
    match desc.body() {
        Body::Owner => Some(&hooks.form),
        Body::Bytes if aux & BYTES_FLAG != 0 => Some(&hooks.form),
        _ => None,
    }
}

/// The size the block of `obj` was allocated with.
///
/// # Safety
///
/// `obj` is an object, live or dead but not yet freed, whose body has the
/// form `form`.
#[inline(never)]
pub(crate) unsafe fn size(obj: NonNull<ObjHeader>, form: &BodyForm) -> usize {
    match form {
        BodyForm::Slots => {
            // SAFETY: the body is of slots and bytes.
            let (slots, bytes) = unsafe { body_lens(obj) };
            body_size(slots, bytes).expect("the lengths of a body that was allocated")
        }
        BodyForm::Raw { size, .. } => {
            // SAFETY: the contract of `OwnerHooks::raw`: the hook may be
            // asked about any object of its descriptor.
            let size = unsafe { size(obj) };
            debug_assert!(
                size >= HEADER_SIZE && size.is_multiple_of(OBJECT_ALIGN),
                "a raw body answers the size {size}"
            );
            size
        }
    }
}

/// The offset of the next reference slot of `obj`, moving `at` past it:
/// from `0` on, every slot in ascending order.
///
/// # Safety
///
/// As [`size`].
#[inline]
pub(crate) unsafe fn next_slot(
    obj: NonNull<ObjHeader>,
    form: &BodyForm,
    at: &mut u32,
) -> Option<usize> {
    match form {
        BodyForm::Slots => {
            // SAFETY: the body is of slots and bytes.
            let (slots, _) = unsafe { body_lens(obj) };
            let i = *at as usize;
            (i < slots).then(|| {
                *at += 1;
                body_slot_offset(i)
            })
        }
        BodyForm::Raw { next_ref, .. } => {
            let from = raw_from(*at);
            // SAFETY: as in `size`.
            let offset = unsafe { next_ref(obj, from) }?;
            assert!(
                offset >= from && offset.is_multiple_of(WORD),
                "a raw body answers the slot {offset} from {from}"
            );
            *at = raw_past(offset);
            Some(offset)
        }
    }
}

/// The offsets of every reference slot of `obj`. Heap memory only for a raw
/// body of more than 16 references.
///
/// # Safety
///
/// As [`size`].
#[inline(never)]
pub(crate) unsafe fn slots(obj: NonNull<ObjHeader>, form: &BodyForm) -> SmallVec<[usize; 16]> {
    let mut found = SmallVec::new();
    let mut at = 0;
    // SAFETY: the caller's obligation.
    while let Some(offset) = unsafe { next_slot(obj, form, &mut at) } {
        found.push(offset);
    }
    found
}

/// The next object that the dead object `obj` refers to, moving `at` past
/// its slot. An error is the panic of the owner's hook: `obj` can then be
/// walked no further.
///
/// # Safety
///
/// As [`size`].
pub(crate) unsafe fn next_child(
    obj: NonNull<ObjHeader>,
    form: &BodyForm,
    at: &mut u32,
) -> Result<Option<NonNull<ObjHeader>>, Box<dyn Any + Send>> {
    loop {
        let slot = if let BodyForm::Slots = form {
            // SAFETY: the caller's obligation. No hook runs.
            unsafe { next_slot(obj, form, at) }
        } else {
            // SAFETY: the caller's obligation.
            panic::catch_unwind(AssertUnwindSafe(|| unsafe { next_slot(obj, form, at) }))?
        };
        let Some(offset) = slot else {
            return Ok(None);
        };
        // SAFETY: `offset` is a reference slot of the object.
        if let Some(c) = NonNull::new(unsafe { ref_at(obj, offset) }) {
            return Ok(Some(c));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A walk begins after the header, comes past each slot to the word
    /// behind it, and reaches the last one that 32 bits can count. One slot
    /// further it stops with a panic and does not begin again.
    #[test]
    fn a_walk_of_a_raw_body_counts_words_after_the_header() {
        assert_eq!(raw_from(0), HEADER_SIZE);
        for at in [0, 1, 2, 1 << 20, u32::MAX - 2, u32::MAX - 1] {
            assert_eq!(raw_past(raw_from(at)), at + 1);
        }
        assert_eq!(raw_from(u32::MAX), RAW_SLOTS_END);
        assert!(panic::catch_unwind(|| raw_past(RAW_SLOTS_END)).is_err());
    }
}
