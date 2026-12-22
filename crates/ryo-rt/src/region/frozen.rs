//! Frozen values: the values of top-level `let`s, shared by every worker
//! and never counted (§6.2(1); plan ch. 4.5 "Leaving a turn").
//!
//! A [`FrozenHeap`] holds deep copies made by [`FrozenHeap::freeze`]. Every
//! object in it has the count [`COUNT_FROZEN`], which no retain or release
//! ever writes, and nothing changes a frozen object in place (an updating
//! method copies any object whose count is not one, [`crate::rc`]). Its
//! objects are therefore never written once frozen, and any number of
//! workers may read them at once: a [`Shared`] is `Send` and `Sync`, and
//! each worker reads it as a [`Val`]. The heap lives as long as the image
//! that made it; it frees its memory when it is dropped, which the
//! lifetime of every [`Shared`] makes wait for the last reader.
//!
//! A frozen object may be held by objects of any region whose life the
//! heap outlives: such references take no count, and releasing them does
//! nothing.
//!
//! ## Alternatives rejected
//!
//! - **Atomic counts on shared values**: every read of a shared value
//!   would pay for an atomic increment and decrement. Frozen values are
//!   read by every request; they are never counted instead.
//! - **Freezing in place, by setting the count of a region object to
//!   frozen**: the object would still die with its region, and other
//!   objects of that region could still point at it with counts. A frozen
//!   value is a copy in memory that outlives every region.
//! - **A lock-free bump allocator**: freezing happens when a top-level
//!   `let` is evaluated, rarely; a mutex keeps it simple.

use core::alloc::Layout;
use core::fmt;
use core::marker::PhantomData;
use core::ptr::{self, NonNull};
use std::alloc;
use std::sync::{Mutex, MutexGuard, PoisonError};

use super::{CHUNK_ALIGN, CHUNK_MAX, FIRST_CHUNK};
use crate::abi::{Owned, Val};
use crate::desc::{DescTable, TypeDesc};
use crate::layout::{COUNT_FROZEN, HEADER_SIZE, ObjHeader};
use crate::rc::CopyError;
use crate::rc::copy::{Keep, Target, deep_copy};

/// Memory that holds frozen values for the life of an image, shared by
/// every worker. See the [module documentation](self).
///
/// ```
/// use ryo_rt::abi::NewObj;
/// use ryo_rt::desc::{DescBuilder, DescId};
/// use ryo_rt::region::{FrozenHeap, Region, RegionHost};
///
/// let descs = DescBuilder::new().build().unwrap();
/// let image = FrozenHeap::new(&descs);
/// let greeting = {
///     // A top-level `let`, evaluated in a region of its own, then frozen.
///     let region = Region::new();
///     let mut host = RegionHost::new(&region, &descs);
///     let s = NewObj::byte_string(&mut host.cx(), &descs[DescId::STR], b"hi").unwrap();
///     image.freeze(s.val()).unwrap()
/// };
/// std::thread::scope(|scope| {
///     for _ in 0..4 {
///         scope.spawn(move || assert_eq!(greeting.val().str(), Some("hi")));
///     }
/// });
/// ```
pub struct FrozenHeap<'d> {
    descs: &'d DescTable,
    inner: Mutex<FrozenInner>,
}

/// The heap's chunks, sorted by address, and its bump pointer.
struct FrozenInner {
    chunks: Vec<(NonNull<u8>, usize)>,
    bump: *mut u8,
    end: *mut u8,
    next_chunk: usize,
    objects: u64,
}

// SAFETY: the pointers are the heap's own allocations, reached only under
// the heap's mutex; moving the owner to another thread moves nothing they
// point at.
unsafe impl Send for FrozenInner {}

impl FrozenInner {
    /// `n` bytes (a multiple of 8) of fresh memory.
    fn bump(&mut self, n: usize) -> NonNull<u8> {
        if self.end.addr() - self.bump.addr() < n {
            let size = self.next_chunk.max(n.next_power_of_two());
            self.next_chunk = (size * 2).min(CHUNK_MAX).max(self.next_chunk);
            let layout = Layout::from_size_align(size, CHUNK_ALIGN).expect("a valid chunk layout");
            // SAFETY: the layout has a non-zero size.
            let p = unsafe { alloc::alloc(layout) };
            let Some(chunk) = NonNull::new(p) else {
                alloc::handle_alloc_error(layout)
            };
            let at = self.chunks.partition_point(|&(c, _)| c < chunk);
            self.chunks.insert(at, (chunk, size));
            self.bump = p;
            // SAFETY: one past the end of the new chunk.
            self.end = unsafe { p.add(size) };
        }
        let p = self.bump;
        // SAFETY: `n` bytes are left in the current chunk.
        self.bump = unsafe { p.add(n) };
        // SAFETY: the current chunk is not null.
        unsafe { NonNull::new_unchecked(p) }
    }

    fn contains(&self, addr: usize) -> bool {
        let at = self
            .chunks
            .partition_point(|&(c, _)| c.addr().get() <= addr);
        at > 0 && {
            let (c, size) = self.chunks[at - 1];
            addr - c.addr().get() < size
        }
    }
}

impl<'d> FrozenHeap<'d> {
    /// An empty heap for values whose descriptors belong to `descs`.
    pub fn new(descs: &'d DescTable) -> FrozenHeap<'d> {
        FrozenHeap {
            descs,
            inner: Mutex::new(FrozenInner {
                chunks: Vec::new(),
                bump: ptr::null_mut(),
                end: ptr::null_mut(),
                next_chunk: FIRST_CHUNK,
                objects: 0,
            }),
        }
    }

    /// The descriptors of the heap's values.
    pub fn descs(&self) -> &'d DescTable {
        self.descs
    }

    fn lock(&self) -> MutexGuard<'_, FrozenInner> {
        // A panic while freezing leaves at worst unreachable objects: the
        // heap stays usable.
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Freezes `v`: a deep copy of it in this heap, every object of which
    /// is frozen. Objects of `v` that are already in this heap are kept,
    /// not copied; everything else is copied, objects reached twice once
    /// (values are shared, not trees). `v` itself is unchanged.
    ///
    /// An error is returned if `v` holds a handle (§6.1: a handle cannot be
    /// stored), an object whose body its owning module defines and whose
    /// descriptor has no hooks ([`crate::desc::OwnerHooks`]), or a descriptor
    /// of another table. Objects already copied when the error is found stay
    /// in the heap, unreachable.
    ///
    /// # Panics
    ///
    /// If a hook of a raw body does.
    pub fn freeze(&self, v: Val<'_>) -> Result<Shared<'_>, CopyError> {
        let mut inner = self.lock();
        let mut target = FrozenTarget {
            descs: self.descs,
            inner: &mut inner,
        };
        let ptr = deep_copy(v, &mut target)?;
        Ok(Shared {
            ptr,
            _heap: PhantomData,
        })
    }

    /// Whether `v`'s object lives in this heap.
    pub fn contains(&self, v: Val<'_>) -> bool {
        self.lock().contains(v.as_ptr().addr().get())
    }

    /// The number of objects frozen so far.
    pub fn objects(&self) -> u64 {
        self.lock().objects
    }

    /// The bytes taken from the system.
    pub fn bytes(&self) -> usize {
        self.lock().chunks.iter().map(|&(_, s)| s).sum()
    }
}

impl Drop for FrozenHeap<'_> {
    fn drop(&mut self) {
        let inner = self.inner.get_mut().unwrap_or_else(PoisonError::into_inner);
        for (chunk, size) in inner.chunks.drain(..) {
            #[cfg(debug_assertions)]
            // SAFETY: the chunk is the heap's; no `Shared` of it is alive
            // (each borrows the heap).
            unsafe {
                ptr::write_bytes(chunk.as_ptr(), super::RELEASED_POISON, size);
            }
            // SAFETY: as above; the layout is the one it was made with.
            unsafe {
                alloc::dealloc(
                    chunk.as_ptr(),
                    Layout::from_size_align_unchecked(size, CHUNK_ALIGN),
                );
            }
        }
    }
}

impl fmt::Debug for FrozenHeap<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("FrozenHeap")
            .field("objects", &self.objects())
            .field("bytes", &self.bytes())
            .finish()
    }
}

/// A frozen value of a [`FrozenHeap`], valid while the heap is borrowed
/// for `'f`. It is `Copy`, `Send` and `Sync`: every worker may read it.
///
/// A worker reads it as a [`Val<'f>`] ([`Shared::val`]) and may store it in
/// objects of any region that the heap outlives ([`Shared::owned`]);
/// neither takes a count, and giving such an `Owned` back does nothing.
#[derive(Clone, Copy)]
pub struct Shared<'f> {
    ptr: NonNull<ObjHeader>,
    _heap: PhantomData<&'f ()>,
}

// SAFETY: a `Shared` points at a frozen object of a heap that outlives
// 'f. A frozen object is never written once its copy is finished: its count
// is `COUNT_FROZEN`, which no retain or release writes; nothing changes a
// frozen object in place (`make_unique` copies an object whose count is not
// one); and its descriptor table is immutable. Reads from several threads
// with no write are not a data race. The copy was finished before the
// `Shared` existed, and a `Shared` reaches another thread only through a
// synchronising transfer, so every write happened before every read.
unsafe impl Send for Shared<'_> {}
// SAFETY: as for `Send`.
unsafe impl Sync for Shared<'_> {}

impl<'f> Shared<'f> {
    /// The value, for reading on this worker.
    #[inline]
    pub fn val(self) -> Val<'f> {
        // SAFETY: a frozen object is live, well formed and unchanged for
        // 'f, and its descriptor table outlives the heap.
        unsafe { Val::from_raw(self.ptr) }
    }

    /// The value as an [`Owned`], to store in an object of a region that the
    /// heap outlives. A frozen object is not counted, so this takes no
    /// count, and dropping the `Owned` gives none back.
    #[inline]
    pub fn owned(self) -> Owned<'f> {
        debug_assert_eq!(self.val().count(), COUNT_FROZEN);
        // SAFETY: the object is frozen, which is all `Owned::from_raw` asks
        // of an object of no region: no count is taken or given.
        unsafe { Owned::from_raw(self.ptr) }
    }
}

impl fmt::Debug for Shared<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Shared({:?})", self.val())
    }
}

/// Copies into a frozen heap.
struct FrozenTarget<'a, 'd> {
    descs: &'d DescTable,
    inner: &'a mut FrozenInner,
}

impl Target for FrozenTarget<'_, '_> {
    fn descs(&self) -> &DescTable {
        self.descs
    }

    fn alloc(&mut self, desc: &TypeDesc, size: usize) -> NonNull<ObjHeader> {
        let block = self.inner.bump(size);
        self.inner.objects += 1;
        let obj = block.cast::<ObjHeader>();
        // SAFETY: the block has `size` ≥ 16 fresh bytes, 8-aligned.
        unsafe {
            obj.as_ptr().write(ObjHeader::new_frozen(desc, 0));
            ptr::write_bytes(block.as_ptr().add(HEADER_SIZE), 0, size - HEADER_SIZE);
        }
        obj
    }

    fn keep(&self, v: Val<'_>) -> Keep {
        // An object of this heap refers only to objects of this heap: kept
        // whole.
        if self.inner.contains(v.as_ptr().addr().get()) {
            Keep::Whole
        } else {
            Keep::Copy
        }
    }
}
