//! Building a `str`, `bytes` or `secret` in place.
//!
//! [`super::NewObj::byte_string`] copies bytes that lie ready. A native
//! that produces its text piece by piece (`join`, a template, an encoder)
//! would build it on the Rust heap first and copy it once more.
//! [`StrBuilder`] appends to the object itself.
//!
//! # The size of the block
//!
//! A block is freed by the size that the object's length gives, so an
//! object must never be shorter than its block, which would go back under
//! the wrong size. While it is built the object's length is therefore its
//! capacity, the whole block, and the bytes in use are counted beside it.
//! That is the length a dropped builder is freed by.
//! [`StrBuilder::finish`] keeps the block if the text needs one of that
//! size, and otherwise copies the text into a block of its own.
//!
//! Appending is amortised constant time: a full block is replaced by one of
//! twice the size. A capacity of the text's length, where it is known, makes
//! one allocation and no copy.

use core::fmt;
use core::marker::PhantomData;
use core::mem;
use core::ptr::NonNull;

use super::native::NativeCx;
use super::val::Owned;
use super::write::WriteError;
use crate::desc::{Body, Kind, TypeDesc};
use crate::layout::{BYTES_DATA_OFFSET, MAX_LEN, ObjHeader, bytes_size};
use crate::rc::release_raw;

/// A `str`, `bytes` or `secret` being built in its own object (this
/// module's notes). Dropped unfinished, it gives its block back.
pub struct StrBuilder<'r> {
    ptr: NonNull<ObjHeader>,
    desc: &'r TypeDesc,
    len: usize,
    /// The object's `aux`: all the bytes its block has room for.
    cap: usize,
    _region: PhantomData<&'r ObjHeader>,
}

impl<'r> StrBuilder<'r> {
    /// An empty builder of `desc`, with room for `capacity` bytes.
    ///
    /// [`WriteError::WrongBody`] if `desc` is no byte string;
    /// [`WriteError::TooLong`] for a capacity past [`MAX_LEN`], before
    /// anything is allocated.
    ///
    /// # Panics
    ///
    /// If `desc` is not one of [`NativeCx::descs`].
    pub fn new(
        cx: &mut NativeCx<'_, 'r>,
        desc: &'r TypeDesc,
        capacity: usize,
    ) -> Result<StrBuilder<'r>, WriteError> {
        if !matches!(desc.body(), Body::Bytes) {
            return Err(WriteError::WrongBody);
        }
        let (ptr, cap) = block(cx, desc, capacity)?;
        Ok(StrBuilder {
            ptr,
            desc,
            len: 0,
            cap,
            _region: PhantomData,
        })
    }

    /// The number of bytes appended.
    pub fn len(&self) -> usize {
        self.len
    }

    /// Whether nothing is appended.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// Appends text.
    ///
    /// [`WriteError::TooLong`] if the whole would be longer than
    /// [`MAX_LEN`]: nothing is allocated or appended then.
    ///
    /// # Panics
    ///
    /// If the object must move and `cx` is of another table than the one it
    /// was made with; the builder is then as it was.
    pub fn push_str(&mut self, cx: &mut NativeCx<'_, 'r>, s: &str) -> Result<(), WriteError> {
        self.append(cx, s.as_bytes())
    }

    /// Appends bytes, to a `bytes` only: [`WriteError::NotUtf8`] for a `str`
    /// or a `secret`, which hold text. Otherwise as
    /// [`StrBuilder::push_str`].
    pub fn push_bytes(&mut self, cx: &mut NativeCx<'_, 'r>, b: &[u8]) -> Result<(), WriteError> {
        if !matches!(self.desc.kind(), Kind::Bytes) {
            return Err(WriteError::NotUtf8);
        }
        self.append(cx, b)
    }

    fn append(&mut self, cx: &mut NativeCx<'_, 'r>, b: &[u8]) -> Result<(), WriteError> {
        let len = self
            .len
            .checked_add(b.len())
            .filter(|&n| n <= MAX_LEN as usize)
            .ok_or(WriteError::TooLong)?;
        if len > self.cap {
            self.move_to(cx, len.max(self.cap * 2).min(MAX_LEN as usize))?;
        }
        // SAFETY: the object has room for `cap` ≥ `len` bytes after its
        // header, and `b` is not part of it: nothing lends its bytes while
        // it is built.
        unsafe {
            core::ptr::copy_nonoverlapping(b.as_ptr(), self.data().add(self.len), b.len());
        }
        self.len = len;
        Ok(())
    }

    /// Moves the text to a block with room for `capacity` ≥ `len` bytes and
    /// gives the old one back.
    fn move_to(&mut self, cx: &mut NativeCx<'_, 'r>, capacity: usize) -> Result<(), WriteError> {
        let (ptr, cap) = block(cx, self.desc, capacity)?;
        let old = mem::replace(&mut self.ptr, ptr);
        self.cap = cap;
        // SAFETY: both objects hold at least `len` bytes after their
        // headers and do not overlap (the new one is fresh). The old one's
        // count is this builder's, given up here; its length is still its
        // whole block.
        unsafe {
            core::ptr::copy_nonoverlapping(
                old.as_ptr().cast::<u8>().add(BYTES_DATA_OFFSET),
                self.data(),
                self.len,
            );
            release_raw(old);
        }
        Ok(())
    }

    fn data(&self) -> *mut u8 {
        // SAFETY: a byte string's data begins at this offset of its object,
        // which has at least a header.
        unsafe { self.ptr.as_ptr().cast::<u8>().add(BYTES_DATA_OFFSET) }
    }

    /// The finished value, with its count. It allocates only if the block is
    /// larger than one for the text's length.
    ///
    /// # Panics
    ///
    /// As [`StrBuilder::push_str`].
    pub fn finish(mut self, cx: &mut NativeCx<'_, 'r>) -> Owned<'r> {
        if bytes_size(self.len) != bytes_size(self.cap) {
            self.move_to(cx, self.len)
                .expect("a text that fits its block");
        }
        // The bytes between the text and the end of the block are zero:
        // the host zeroed them, and nothing was written past the text.
        // SAFETY: the object is live and its header written.
        unsafe { self.ptr.as_ref() }.aux.set(self.len as u32);
        let ptr = self.ptr;
        mem::forget(self);
        // SAFETY: a complete byte string (UTF-8 for a `str` or a `secret`,
        // appended as `&str` only) in a region that outlives 'r, freed by
        // the size of its block, with its one count.
        unsafe { Owned::from_raw(ptr) }
    }
}

/// A fresh byte string of `desc` for `capacity` bytes: its object, whose
/// length is all its block has room for, and that length.
fn block<'r>(
    cx: &mut NativeCx<'_, 'r>,
    desc: &'r TypeDesc,
    capacity: usize,
) -> Result<(NonNull<ObjHeader>, usize), WriteError> {
    let size = bytes_size(capacity).ok_or(WriteError::TooLong)?;
    let cap = (size - BYTES_DATA_OFFSET).min(MAX_LEN as usize);
    debug_assert_eq!(bytes_size(cap), Some(size));
    let ptr = cx.alloc(desc, size);
    // SAFETY: `Host::alloc` returns a fresh object with its header written.
    unsafe { ptr.as_ref() }.aux.set(cap as u32);
    Ok((ptr, cap))
}

impl Drop for StrBuilder<'_> {
    fn drop(&mut self) {
        // SAFETY: the object's one count is the builder's, given up here;
        // its length is its whole block.
        unsafe { release_raw(self.ptr) }
    }
}

impl fmt::Debug for StrBuilder<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StrBuilder")
            .field("desc", &self.desc.name())
            .field("len", &self.len)
            .finish_non_exhaustive()
    }
}
