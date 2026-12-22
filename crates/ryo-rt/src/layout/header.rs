//! The object header every counted object starts with.

use core::cell::Cell;
use core::fmt;
use core::ptr::NonNull;

use crate::desc::TypeDesc;

/// Size of [`ObjHeader`] in bytes; an object's body starts at this offset.
pub const HEADER_SIZE: usize = 16;
/// Byte offset of the count in the header.
pub const COUNT_OFFSET: usize = 0;
/// Byte offset of the kind-specific word in the header.
pub const AUX_OFFSET: usize = 4;
/// Byte offset of the descriptor pointer in the header.
pub const DESC_OFFSET: usize = 8;
/// Alignment of every object, and the multiple every object size is
/// rounded to.
pub const OBJECT_ALIGN: usize = 8;

/// The count of an object held by exactly one owner: the state in which an
/// updating method may change it in place (§6.2, Annex B.1).
pub const COUNT_UNIQUE: u32 = 1;
/// The largest count that is counted. An increment beyond it yields
/// [`COUNT_FROZEN`].
pub const COUNT_MAX: u32 = u32::MAX - 1;
/// The count of an object that is never counted and never released by
/// count: a frozen value (a top-level `let`, §11.2(1), or a constant of the
/// image), or an object whose count saturated. Increments and decrements
/// leave it unchanged and never write it, so a frozen object may be read by
/// every worker at once. An object of a region with this count is still
/// reclaimed when its region ends. The count alone therefore does not say
/// that an object outlives its region or may be shared between workers: a
/// saturated object of a region may not. Copying out and freezing
/// (T-RT-02) decide by where the object lives, never by its count.
pub const COUNT_FROZEN: u32 = u32::MAX;

/// The first 16 bytes of every counted object.
///
/// | Offset | Size | Field | Meaning |
/// |---|---|---|---|
/// | 0 | 4 | count | Owned references to the object; [`COUNT_FROZEN`] for a frozen object. Not atomic |
/// | 4 | 4 | aux | Kind-specific, see below |
/// | 8 | 8 | desc | The object's own [`TypeDesc`] |
///
/// The meaning of `aux` depends on the object's body
/// ([`crate::desc::Body`]):
///
/// | Body | `aux` |
/// |---|---|
/// | Fields: record, row, error, enum case | Presence bits 0 to 31 of the body ([`super::BodyLayout`]) |
/// | Fields: closure | The index of the closure's function in the image's function table (T-IR-01) |
/// | Bytes: `str`, `bytes`, `secret` | Bits 0 to 30: the length in bytes, while an unfinished [`crate::abi::StrBuilder`] holds the block its capacity. Bit 31 ([`super::BYTES_FLAG`]): a second form, whose block and references the hooks of its descriptor give |
/// | List | The number of elements |
/// | Owner: map | The number of entries |
/// | Owner: slots and bytes ([`crate::abi::NewBody`]) | `0`; the lengths are in the body |
/// | Owner: another raw body | Defined by the owning module |
///
/// The count lives in a `Cell`: it changes through shared references, and
/// the header is therefore `!Sync`. Counting itself (retain, release,
/// `make_unique`) is T-RT-02's (`rc`); this type fixes only the layout and
/// what each count value means. A count of `0` never belongs to a live
/// object.
#[repr(C, align(8))]
pub struct ObjHeader {
    pub(crate) count: Cell<u32>,
    pub(crate) aux: Cell<u32>,
    pub(crate) desc: NonNull<TypeDesc>,
}

const _: () = {
    assert!(size_of::<ObjHeader>() == HEADER_SIZE);
    assert!(align_of::<ObjHeader>() == OBJECT_ALIGN);
    assert!(core::mem::offset_of!(ObjHeader, count) == COUNT_OFFSET);
    assert!(core::mem::offset_of!(ObjHeader, aux) == AUX_OFFSET);
    assert!(core::mem::offset_of!(ObjHeader, desc) == DESC_OFFSET);
};

impl ObjHeader {
    /// The header of a new object of descriptor `desc` held by one owner.
    ///
    /// The header records `desc` by address. Whoever makes an object from
    /// it must keep `desc` (its [`crate::desc::DescTable`]) alive for as
    /// long as the object can be read; [`crate::abi::Val::from_raw`] states
    /// that obligation.
    #[inline]
    pub fn new(desc: &TypeDesc, aux: u32) -> ObjHeader {
        ObjHeader {
            count: Cell::new(COUNT_UNIQUE),
            aux: Cell::new(aux),
            desc: NonNull::from(desc),
        }
    }

    /// The header of a new frozen object (count [`COUNT_FROZEN`]).
    #[inline]
    pub fn new_frozen(desc: &TypeDesc, aux: u32) -> ObjHeader {
        let h = ObjHeader::new(desc, aux);
        h.count.set(COUNT_FROZEN);
        h
    }

    /// The count.
    #[inline]
    pub fn count(&self) -> u32 {
        self.count.get()
    }

    /// Whether the object is frozen: never counted, never changed.
    #[inline]
    pub fn is_frozen(&self) -> bool {
        self.count.get() == COUNT_FROZEN
    }

    /// Whether the object has exactly one owner.
    #[inline]
    pub fn is_unique(&self) -> bool {
        self.count.get() == COUNT_UNIQUE
    }

    /// The kind-specific word.
    #[inline]
    pub fn aux(&self) -> u32 {
        self.aux.get()
    }

    /// The address of the object's descriptor.
    #[inline]
    pub fn desc_ptr(&self) -> NonNull<TypeDesc> {
        self.desc
    }

    /// Takes one more count: the increment the value contract needs
    /// ([`crate::abi::Owned`]). It saturates: a count that would pass
    /// [`COUNT_MAX`] becomes [`COUNT_FROZEN`], and a frozen count is never
    /// written, so the object is kept until its region ends. Counting
    /// policy beyond this (release, freeing) is T-RT-02's.
    #[inline]
    pub(crate) fn retain(&self) {
        let c = self.count.get();
        if c < COUNT_MAX {
            self.count.set(c + 1);
        } else if c == COUNT_MAX {
            self.count.set(COUNT_FROZEN);
        }
    }
}

impl fmt::Debug for ObjHeader {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjHeader")
            .field("count", &self.count.get())
            .field("aux", &format_args!("{:#010x}", self.aux.get()))
            .field("desc", &self.desc)
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{COUNT_FROZEN, COUNT_MAX, COUNT_UNIQUE, ObjHeader};
    use crate::desc::{DescBuilder, DescId};

    #[test]
    fn retain_counts_then_freezes_at_the_maximum_and_sticks() {
        let table = DescBuilder::new().build().expect("the standard table");
        let desc = table.get(DescId::STR).expect("the standard str");
        let h = ObjHeader::new(desc, 0);
        assert_eq!(h.count(), COUNT_UNIQUE);
        h.retain();
        assert_eq!(h.count(), COUNT_UNIQUE + 1);
        assert!(!h.is_frozen());

        // One below the maximum, the maximum, then saturation.
        h.count.set(COUNT_MAX - 1);
        h.retain();
        assert_eq!(h.count(), COUNT_MAX);
        assert!(!h.is_frozen());
        h.retain();
        assert_eq!(h.count(), COUNT_FROZEN);
        assert!(h.is_frozen());
        // A frozen count is never written again.
        h.retain();
        assert_eq!(h.count(), COUNT_FROZEN);

        let frozen = ObjHeader::new_frozen(desc, 7);
        frozen.retain();
        assert_eq!(frozen.count(), COUNT_FROZEN);
        assert_eq!(frozen.aux(), 7);
    }
}
