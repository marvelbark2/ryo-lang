//! Bodies of slots and bytes: how a module without `unsafe` builds and
//! reads the objects of a type it owns.
//!
//! The body is a number of references and then plain bytes; what they mean
//! is the owner's ([`crate::desc::OwnerHooks::slots`] has the rules). This
//! crate writes both lengths into the block and finds every reference by
//! them, so nothing an owner does here can break memory safety.

use core::fmt;
use core::marker::PhantomData;
use core::mem;
use core::ptr::NonNull;

use super::native::NativeCx;
use super::val::{Item, Owned, Val};
use super::write::WriteError;
use crate::desc::{Body, TypeDesc};
use crate::layout::ObjHeader;
use crate::rc::owner::{body_lens, body_size, body_slot_offset, set_body_lens};
use crate::rc::release_raw;

/// Whether the objects of `desc` have a body of slots and bytes. Nothing
/// but [`NewBody`] and a copy makes such an object: other constructors
/// refuse a descriptor with hooks or with an owner body.
fn has_slots(desc: &TypeDesc) -> bool {
    matches!(desc.body(), Body::Owner) && desc.hooks().is_some_and(|h| h.has_slots())
}

/// A body of slots and bytes being built: every slot null and every byte
/// zero until written. [`NewBody::finish`] makes it a value. Dropped
/// unfinished, it gives back its block and every count written into it.
pub struct NewBody<'r> {
    ptr: NonNull<ObjHeader>,
    slots: usize,
    bytes: usize,
    /// Invariant in `'r`, as [`super::NewObj`]: the object may only be given
    /// counts of objects that live at least as long.
    _region: PhantomData<fn(&'r ObjHeader) -> &'r ObjHeader>,
}

impl<'r> NewBody<'r> {
    /// Allocates an object of `desc` with `slots` references and `bytes`
    /// bytes, through the context.
    ///
    /// [`WriteError::WrongBody`] if the objects of `desc` were not declared
    /// to have such a body, with [`crate::desc::OwnerHooks::slots`];
    /// [`WriteError::TooLong`] past 2³² − 1 of either.
    ///
    /// # Panics
    ///
    /// If `desc` is not one of [`NativeCx::descs`].
    pub fn new(
        cx: &mut NativeCx<'_, 'r>,
        desc: &'r TypeDesc,
        slots: usize,
        bytes: usize,
    ) -> Result<NewBody<'r>, WriteError> {
        if !has_slots(desc) {
            return Err(WriteError::WrongBody);
        }
        let size = body_size(slots, bytes).ok_or(WriteError::TooLong)?;
        let ptr = cx.alloc(desc, size);
        // SAFETY: `Host::alloc` returns a fresh, zeroed object of `size`
        // bytes, which is what these lengths take.
        unsafe { set_body_lens(ptr, slots, bytes) };
        Ok(NewBody {
            ptr,
            slots,
            bytes,
            _region: PhantomData,
        })
    }

    /// Gives slot `i` the count `v`. On an error `v` is dropped:
    /// [`WriteError::NoSuchField`] past the last slot,
    /// [`WriteError::AlreadySet`] for a slot written before.
    pub fn set(&mut self, i: usize, v: Owned<'r>) -> Result<(), WriteError> {
        if i >= self.slots {
            return Err(WriteError::NoSuchField);
        }
        // SAFETY: slot `i` is below the number the body was made with, an
        // 8-aligned pointer inside the object, which nothing else reads yet.
        unsafe {
            let slot = self
                .ptr
                .as_ptr()
                .cast::<u8>()
                .add(body_slot_offset(i))
                .cast::<*mut ObjHeader>();
            if !slot.read().is_null() {
                return Err(WriteError::AlreadySet);
            }
            slot.write(v.into_raw().as_ptr());
        }
        Ok(())
    }

    /// The bytes, to write.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: the bytes follow the slots inside the object, are
        // initialised (zeroed by the host), and nothing else reads them.
        unsafe {
            core::slice::from_raw_parts_mut(
                self.ptr
                    .as_ptr()
                    .cast::<u8>()
                    .add(body_slot_offset(self.slots)),
                self.bytes,
            )
        }
    }

    /// The object as a value, with its count. A slot never written holds
    /// null.
    pub fn finish(self) -> Owned<'r> {
        let ptr = self.ptr;
        mem::forget(self);
        // SAFETY: the object is complete (null is a valid slot), lives in a
        // region that outlives 'r, and its one count is handed over.
        unsafe { Owned::from_raw(ptr) }
    }
}

impl Drop for NewBody<'_> {
    fn drop(&mut self) {
        // SAFETY: the object holds one count, which is given up here; its
        // slots are null or counts it owns.
        unsafe { release_raw(self.ptr) }
    }
}

impl fmt::Debug for NewBody<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NewBody")
            .field("slots", &self.slots)
            .field("bytes", &self.bytes)
            .finish()
    }
}

/// Readers of a body of slots and bytes ([`crate::desc::OwnerHooks::slots`]).
/// Each is `None` for an object without such a body.
impl<'r> Val<'r> {
    /// The lengths of a body of slots and bytes.
    fn body(self) -> Option<(usize, usize)> {
        // SAFETY: an object of such a descriptor was made by `NewBody` or
        // copied from one, with both lengths in its block.
        has_slots(self.desc()).then(|| unsafe { body_lens(self.as_ptr()) })
    }

    /// The number of slots.
    pub fn body_slots(self) -> Option<usize> {
        self.body().map(|(slots, _)| slots)
    }

    /// What slot `i` refers to, [`Item::Null`] for null. `None` past the
    /// last slot too.
    pub fn body_slot(self, i: usize) -> Option<Item<'r>> {
        let (slots, _) = self.body()?;
        if i >= slots {
            return None;
        }
        // SAFETY: slot `i` is below the body's number of slots; a non-null
        // one is a live object for as long as this one, which owns a count
        // of it.
        let v = unsafe {
            NonNull::new(
                self.as_ptr()
                    .as_ptr()
                    .cast::<u8>()
                    .add(body_slot_offset(i))
                    .cast::<*mut ObjHeader>()
                    .read(),
            )
            .map(|p| Val::from_raw(p))
        };
        Some(v.map_or(Item::Null, Item::Obj))
    }

    /// The bytes.
    pub fn body_bytes(self) -> Option<&'r [u8]> {
        let (slots, bytes) = self.body()?;
        // SAFETY: the body holds `bytes` initialised bytes after its slots,
        // unchanged for 'r.
        Some(unsafe {
            core::slice::from_raw_parts(
                self.as_ptr()
                    .as_ptr()
                    .cast::<u8>()
                    .add(body_slot_offset(slots)),
                bytes,
            )
        })
    }
}

impl<'r> Owned<'r> {
    /// A count of what slot `i` of a body of slots and bytes refers to, or
    /// `None` for null, a slot it does not have or another body: as
    /// [`Owned::own_field`].
    pub fn own_body_slot(&self, i: usize) -> Option<Owned<'r>> {
        match self.val().body_slot(i) {
            // SAFETY: what an object of 'r refers to lives for 'r too
            // (`Val::from_raw`), and the slot's count keeps it live now.
            Some(Item::Obj(v)) => Some(unsafe { Owned::retain(v) }),
            _ => None,
        }
    }
}
