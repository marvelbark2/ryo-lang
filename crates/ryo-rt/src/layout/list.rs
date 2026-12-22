//! The bodies of lists and byte strings.

use super::header::{HEADER_SIZE, OBJECT_ALIGN};
use super::slot::Slot;

/// The longest `str`, `bytes` or list, and the largest map (§1.4: at least
/// 2³¹ − 1 bytes or elements).
pub const MAX_LEN: u32 = i32::MAX as u32;

/// Byte offset of a byte string's first byte (`str`, `bytes`, `secret`).
pub const BYTES_DATA_OFFSET: usize = HEADER_SIZE;
/// Mask of a byte string's `aux` that holds its length.
pub const BYTES_LEN_MASK: u32 = MAX_LEN;
/// The bit of a byte string's `aux` reserved for the text module (T-RT-05),
/// zero in every object this contract builds.
///
/// A `str` slot is always an untagged pointer to a byte-string object
/// (slots carry no tags, plan ch. 4.5). A second form of string, such as
/// T-RT-05's small-string form, is therefore a form of the object, told
/// apart by this bit, never a tagged word in a slot.
///
/// The accessors of [`crate::abi::Val`] that read a byte string's length
/// from `aux` bits 0 to 30 ([`Val::bytes`], [`Val::str`], [`Val::reveal`],
/// [`Val::size`] and [`Val::copy_bytes`]) read only the form this contract
/// builds, and debug-assert that this bit is clear. T-RT-05 must update
/// those accessors when it sets the bit.
///
/// [`Val::bytes`]: crate::abi::Val::bytes
/// [`Val::str`]: crate::abi::Val::str
/// [`Val::reveal`]: crate::abi::Val::reveal
/// [`Val::size`]: crate::abi::Val::size
/// [`Val::copy_bytes`]: crate::abi::Val::copy_bytes
pub const BYTES_FLAG: u32 = 1 << 31;

/// The size of a byte string of `len` bytes: the header, then the bytes,
/// rounded up to a multiple of 8. `None` beyond [`MAX_LEN`].
///
/// | Offset | Size | Content |
/// |---|---|---|
/// | 0 | 16 | header; `aux` bits 0 to 30 = `len` |
/// | 16 | `len` | the bytes (valid UTF-8 for `str` and `secret`), no terminator |
/// | 16 + `len` | to a multiple of 8 | zero |
///
/// An allocator may give more; the extra bytes are not part of the value.
#[inline]
pub const fn bytes_size(len: usize) -> Option<usize> {
    if len > MAX_LEN as usize {
        return None;
    }
    Some((BYTES_DATA_OFFSET + len).next_multiple_of(OBJECT_ALIGN))
}

/// Byte offset of a list's capacity (`u32`).
pub const LIST_CAP_OFFSET: usize = HEADER_SIZE;
/// Byte offset of a list's reserved word (`u32`, zero until T-RT-07
/// defines it).
pub const LIST_RESERVED_OFFSET: usize = HEADER_SIZE + 4;
/// Byte offset of a list's first element.
pub const LIST_ELEMS_OFFSET: usize = HEADER_SIZE + 8;

/// The layout of a list `[T]` whose elements have slot `elem`.
///
/// A list is one counted object, so an updating method on a list held once
/// can grow it in place or move it to a larger allocation (Annex B.1):
///
/// | Offset | Size | Content |
/// |---|---|---|
/// | 0 | 16 | header; `aux` = length |
/// | 16 | 4 | capacity |
/// | 20 | 4 | reserved, zero |
/// | 24 | capacity × element size | elements at their storage width (ch. 4.5): a scalar as stored, a reference as a pointer (null for `null`) |
/// | then, 8-aligned | ⌈capacity ÷ 64⌉ × 8 | for nullable scalars only: the validity bitmap, bit `i % 64` of word `i / 64` set when element `i` is present |
///
/// Elements at and beyond the length are zero and their bits clear. A null
/// element below the length has zero bytes too, so two equal lists have equal
/// element bytes. The bitmap's offset depends on the capacity ([`ListLayout::bit_of`]), so a
/// list moved to a larger capacity (T-RT-07) copies its bitmap words to
/// their new place, not with its elements.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ListLayout {
    elem: Slot,
}

impl ListLayout {
    /// The layout of a list of `elem`.
    #[inline]
    pub const fn new(elem: Slot) -> ListLayout {
        ListLayout { elem }
    }

    /// The elements' slot.
    #[inline]
    pub const fn elem(&self) -> Slot {
        self.elem
    }

    /// Bytes per element.
    #[inline]
    pub const fn elem_size(&self) -> usize {
        self.elem.storage().size() as usize
    }

    /// Whether the list has a validity bitmap (its elements are nullable
    /// scalars).
    #[inline]
    pub const fn has_bitmap(&self) -> bool {
        self.elem.has_presence()
    }

    /// Byte offset of element `i`.
    #[inline]
    pub const fn elem_offset(&self, i: usize) -> usize {
        LIST_ELEMS_OFFSET + i * self.elem_size()
    }

    /// Byte offset of the validity bitmap of a list of capacity `cap`.
    #[inline]
    pub const fn bitmap_offset(&self, cap: usize) -> usize {
        self.elem_offset(cap).next_multiple_of(OBJECT_ALIGN)
    }

    /// Byte offset of the bitmap word holding element `i`'s bit, and the
    /// bit's index in it.
    #[inline]
    pub const fn bit_of(&self, cap: usize, i: usize) -> (usize, u32) {
        (self.bitmap_offset(cap) + 8 * (i / 64), (i % 64) as u32)
    }

    /// The size of a list of capacity `cap`, header included; a multiple of
    /// 8. `None` beyond [`MAX_LEN`].
    #[inline]
    pub const fn size(&self, cap: usize) -> Option<usize> {
        if cap > MAX_LEN as usize {
            return None;
        }
        let end = self.bitmap_offset(cap);
        Some(if self.has_bitmap() {
            end + 8 * cap.div_ceil(64)
        } else {
            end
        })
    }
}
