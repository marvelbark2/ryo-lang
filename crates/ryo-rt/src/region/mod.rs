//! Regions: where a turn's objects live, and how they are released in one
//! step (plan ch. 4.5 "Regions"; §6.2; T-RT-02).
//!
//! # Design note
//!
//! A [`Region`] is the memory of one turn (and its continuation turns), of
//! one connection, or of one message turn. Objects are allocated from it
//! through [`Region::alloc`] or a [`RegionHost`] (the [`Host`] that natives
//! allocate through); each lives until its count reaches zero, when it goes
//! back on its region's free list ([`crate::rc`]), or until its region ends,
//! when the region's memory is returned whole, whatever is still in it.
//!
//! - **Size classes over chunks.** A region takes memory from the system in
//!   chunks: the first of 4 KiB ([`FIRST_CHUNK`]), each next one twice the
//!   last up to [`CHUNK_MAX`], so a turn that allocates little costs one
//!   small chunk and a large one a few chunks. Objects are cut from the
//!   current chunk by a bump pointer, rounded to a size class ([`class`]):
//!   every multiple of 8 up to 256 bytes, then four classes per doubling up
//!   to 32 KiB. A freed object goes on its class's free list, which the next
//!   allocation of that class takes first, so a loop that makes and drops
//!   temporaries reuses the same few blocks. Objects above 32 KiB (the
//!   buffers of long lists and texts) are large: each is its own system
//!   allocation, returned to the system as soon as it is freed. The end of
//!   a chunk too small for an allocation is cut into blocks of the largest
//!   classes that fit and put on their free lists, not thrown away.
//! - **Release in one step.** Ending a region closes its open handles
//!   ([`crate::handle`]) and returns its chunks and large objects; nothing
//!   walks its objects, so the cost depends on the number of chunks (which
//!   grows with the logarithm of the bytes allocated, then linearly in
//!   1 MiB steps), never on the number of objects. Objects still alive at
//!   that point are those whose counts were never given back (a count
//!   forgotten, an interpreter frame dropped whole, an object whose body
//!   only its owning module can release); their references to objects of
//!   longer-lived regions keep those objects until their own region ends,
//!   which is safe and bounded.
//! - **Finding an object's region.** A count is a bare pointer
//!   ([`crate::abi::Owned`]), so the release of a count finds the object's
//!   region from its address: every chunk and large object is entered in
//!   a per-thread map (module `registry`), queried only when a count reaches zero
//!   (and through a one-entry cache). An object found in no region belongs
//!   to another host (the test arena): it is released, but its memory is
//!   left to that host.
//! - **No collector, no atomics.** Values are immutable and cannot form
//!   cycles (§6.2(1), §6.2(4)), so counts free everything; a region never
//!   leaves its thread (`Region` is `!Send` and `!Sync`), so counts and
//!   free lists are plain memory.
//! - **The debug allocator.** In builds with debug assertions every freed
//!   block is filled with [`FREED_POISON`] (except its count, set to zero,
//!   and its free-list link), and the poison is checked when the block is
//!   handed out again, so a write after release fails loudly; every chunk
//!   and large object of a region that ends is filled with
//!   [`RELEASED_POISON`] before it goes back to the system, so a read after
//!   the region ended finds a count and a descriptor pointer that cannot be
//!   valid.
//! - **Frozen values** live apart, in a [`FrozenHeap`] that every worker
//!   shares ([`frozen`]).
//!
//! The lifetimes of the value contract keep region values inside their
//! region: a [`RegionHost<'r>`] borrows its region for `'r`, and every
//! value it makes is an `Owned<'r>`, so dropping the region while a value
//! of it is alive does not compile:
//!
//! ```compile_fail,E0597
//! use ryo_rt::abi::{NewObj, Owned};
//! use ryo_rt::desc::{DescBuilder, DescId};
//! use ryo_rt::region::{Region, RegionHost};
//!
//! let descs = DescBuilder::new().build().unwrap();
//! let kept: Owned<'_>;
//! {
//!     let region = Region::new();
//!     let mut host = RegionHost::new(&region, &descs);
//!     kept = NewObj::byte_string(&mut host.cx(), &descs[DescId::STR], b"x").unwrap();
//! } // error: `region` does not live long enough
//! drop(kept);
//! ```
//!
//! Nor can a count moved into a call ([`crate::abi::Moved`]) outlive it:
//!
//! ```compile_fail,E0597
//! use ryo_rt::abi::{Moved, NewObj};
//! use ryo_rt::desc::{DescBuilder, DescId};
//! use ryo_rt::region::{Region, RegionHost};
//!
//! let descs = DescBuilder::new().build().unwrap();
//! let kept: Moved<'_>;
//! {
//!     let region = Region::new();
//!     let mut host = RegionHost::new(&region, &descs);
//!     let s = NewObj::byte_string(&mut host.cx(), &descs[DescId::STR], b"x").unwrap();
//!     kept = Moved::new(s);
//! } // error: `region` does not live long enough
//! drop(kept);
//! ```
//!
//! nor a handle object ([`crate::handle::new_object`]):
//!
//! ```compile_fail,E0597
//! use ryo_rt::abi::Owned;
//! use ryo_rt::desc::{DescBuilder, DescId, Kind, TyRef};
//! use ryo_rt::handle::{self, Resource};
//! use ryo_rt::region::{Region, RegionHost};
//!
//! struct File;
//! impl Resource for File {
//!     fn close(self: Box<Self>) {}
//! }
//! let mut b = DescBuilder::new();
//! let stream = b.add("stream<str>", Kind::Stream { item: TyRef::of(DescId::STR) });
//! let descs = b.build().unwrap();
//! let kept: Owned<'_>;
//! {
//!     let region = Region::new();
//!     let host = RegionHost::new(&region, &descs);
//!     kept = handle::new_object(&host, &descs[stream], Box::new(File)).unwrap();
//! } // error: `region` does not live long enough
//! drop(kept);
//! ```
//!
//! and a frozen value cannot outlive its heap ([`Shared`]):
//!
//! ```compile_fail,E0597
//! use ryo_rt::abi::NewObj;
//! use ryo_rt::desc::{DescBuilder, DescId};
//! use ryo_rt::region::{FrozenHeap, Region, RegionHost, Shared};
//!
//! let descs = DescBuilder::new().build().unwrap();
//! let region = Region::new();
//! let mut host = RegionHost::new(&region, &descs);
//! let v = NewObj::byte_string(&mut host.cx(), &descs[DescId::STR], b"x").unwrap();
//! let kept: Shared<'_>;
//! {
//!     let heap = FrozenHeap::new(&descs);
//!     kept = heap.freeze(v.val()).unwrap();
//! } // error: `heap` does not live long enough
//! assert_eq!(kept.val().str(), Some("x"));
//! ```
//!
//! A region never leaves its thread:
//!
//! ```compile_fail,E0277
//! fn send<T: Send>(_: T) {}
//! send(ryo_rt::region::Region::new()); // error: `Region` is not `Send`
//! ```
//!
//! The same values used inside the life of their region and heap compile
//! (the control of the cases above):
//!
//! ```
//! use ryo_rt::abi::{Moved, NewObj};
//! use ryo_rt::desc::{DescBuilder, DescId, Kind, TyRef};
//! use ryo_rt::handle::{self, Resource};
//! use ryo_rt::region::{FrozenHeap, Region, RegionHost};
//!
//! struct File;
//! impl Resource for File {
//!     fn close(self: Box<Self>) {}
//! }
//! let mut b = DescBuilder::new();
//! let stream = b.add("stream<str>", Kind::Stream { item: TyRef::of(DescId::STR) });
//! let descs = b.build().unwrap();
//! let heap = FrozenHeap::new(&descs);
//! {
//!     let region = Region::new();
//!     let mut host = RegionHost::new(&region, &descs);
//!     let s = NewObj::byte_string(&mut host.cx(), &descs[DescId::STR], b"x").unwrap();
//!     let frozen = heap.freeze(s.val()).unwrap();
//!     let moved = Moved::new(s);
//!     let h = handle::new_object(&host, &descs[stream], Box::new(File)).unwrap();
//!     drop((moved, h));
//!     assert_eq!(frozen.val().str(), Some("x"));
//! }
//! ```
//!
//! ## Alternatives rejected
//!
//! - **A tracing collector (the 0.1 cycle collector, `gc.rs`)**: values
//!   are immutable and acyclic, so counting frees everything a collector
//!   would, at a known moment and without pauses.
//! - **A thread-local "current arena" (the 0.1 request arena)**: values
//!   escaped it into caches and outlived it (the defect of commit
//!   `be4c7df`), and tasks interleaved on one worker shared it. A region is
//!   an explicit object whose lifetime bounds its values at compile time.
//! - **A bump allocator with no per-object free**: a loop that allocates
//!   temporaries would grow its region without bound, and an updating
//!   method that moves a list to a larger buffer would keep every old one.
//! - **A hidden word before each object naming its region and size**:
//!   eight bytes on every object, a third of a short string; and an object
//!   of another host has no such word to read. The object's size is
//!   computed from its descriptor instead ([`crate::rc`]), and its region
//!   from its address.
//! - **Chunks aligned to their size, found by masking the address**: the
//!   chunks grow, so the mask is not known from the address; and masking the
//!   address of another host's object would read memory outside it. The
//!   per-thread map answers for any address.
//! - **One free list per worker shared by all its regions**: a block freed
//!   by one region and reused by another would dangle when the first ends.
//! - **Atomic counts or `Arc`**: a task never leaves its worker (ch. 4.5).

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

pub mod class;
pub mod frozen;
pub(crate) mod registry;

use core::alloc::Layout;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::marker::PhantomData;
use core::ptr::{self, NonNull};
use std::alloc;

pub use frozen::{FrozenHeap, Shared};

use self::class::{CLASS_COUNT, MEDIUM_MAX, MIN_SIZE, class_of, class_size, floor_class};
use crate::abi::{Channel, Failure, Fault, FaultKind, Host, NativeCx, Status, Val};
use crate::desc::{DescTable, TypeDesc};
use crate::handle::HandleTable;
use crate::layout::{HEADER_SIZE, OBJECT_ALIGN, ObjHeader, Word};

/// The size of a region's first chunk.
pub const FIRST_CHUNK: usize = 4 * 1024;
/// The largest chunk a region takes for its small and medium objects.
pub const CHUNK_MAX: usize = 1024 * 1024;
/// The alignment of every chunk and large object.
const CHUNK_ALIGN: usize = 16;
/// The byte every freed block is filled with in debug builds.
pub const FREED_POISON: u8 = 0xDB;
/// The byte a region's memory is filled with, in debug builds, when the
/// region ends.
pub const RELEASED_POISON: u8 = 0xDE;
/// Offset of the free-list link in a free block: the descriptor's place,
/// so the count (set to zero) still says the block is dead.
const LINK_OFFSET: usize = 8;
/// How many bytes after the header the debug allocator checks when it hands
/// a freed block out again.
#[cfg(debug_assertions)]
const POISON_CHECK: usize = 32;

/// The prefix of a large object: its neighbours in its region's list and
/// the size of the whole allocation.
#[repr(C)]
struct LargeHead {
    prev: *mut LargeHead,
    next: *mut LargeHead,
    total: usize,
    _pad: usize,
}

/// Bytes before a large object.
const LARGE_HEAD: usize = size_of::<LargeHead>();
const _: () = assert!(LARGE_HEAD.is_multiple_of(CHUNK_ALIGN));

/// The largest object size [`Region::alloc`] accepts: the largest multiple
/// of 8 whose large allocation (its prefix included) is a valid layout.
/// Larger sizes are refused with a panic, never wrapped; a size this large
/// that the system cannot provide aborts the process, as running out of
/// memory does.
pub const MAX_OBJECT_SIZE: usize =
    (isize::MAX as usize - LARGE_HEAD - CHUNK_ALIGN) & !(OBJECT_ALIGN - 1);

/// The state of a region, at a fixed address (the per-thread map points
/// at it).
pub(crate) struct Inner {
    /// The head of each class's free list.
    free: [Cell<*mut u8>; CLASS_COUNT],
    /// The bump pointer and the end of the current chunk.
    bump: Cell<*mut u8>,
    end: Cell<*mut u8>,
    /// The size of the next chunk.
    next_chunk: Cell<usize>,
    /// Every chunk: its start and size.
    chunks: RefCell<Vec<(NonNull<u8>, usize)>>,
    chunk_bytes: Cell<usize>,
    /// The large objects, a doubly linked list.
    large: Cell<*mut LargeHead>,
    large_count: Cell<usize>,
    /// Objects allocated and freed.
    allocated: Cell<u64>,
    freed: Cell<u64>,
    /// The handle table (see [`crate::handle`]).
    pub(crate) handles: RefCell<HandleTable>,
}

impl Inner {
    fn new() -> Inner {
        Inner {
            free: [const { Cell::new(ptr::null_mut()) }; CLASS_COUNT],
            bump: Cell::new(ptr::null_mut()),
            end: Cell::new(ptr::null_mut()),
            next_chunk: Cell::new(FIRST_CHUNK),
            chunks: RefCell::new(Vec::new()),
            chunk_bytes: Cell::new(0),
            large: Cell::new(ptr::null_mut()),
            large_count: Cell::new(0),
            allocated: Cell::new(0),
            freed: Cell::new(0),
            handles: RefCell::new(HandleTable::new()),
        }
    }

    /// A block of at least `size` bytes (a multiple of 8, at least 16), not
    /// initialised.
    #[inline]
    fn alloc_block(&self, size: usize) -> NonNull<u8> {
        if size > MEDIUM_MAX {
            return self.alloc_large(size);
        }
        let c = class_of(size);
        let head = self.free[c].get();
        if let Some(block) = NonNull::new(head) {
            // SAFETY: a free block is at least its class's size (≥ 16) and
            // holds the next block's address at `LINK_OFFSET`, 8-aligned.
            let next = unsafe { block.as_ptr().add(LINK_OFFSET).cast::<*mut u8>().read() };
            self.free[c].set(next);
            #[cfg(debug_assertions)]
            check_poison(block, class_size(c));
            return block;
        }
        self.bump(class_size(c))
    }

    /// `n` bytes from the current chunk, or from a new one.
    #[inline]
    fn bump(&self, n: usize) -> NonNull<u8> {
        let p = self.bump.get();
        if self.end.get().addr() - p.addr() < n {
            return self.bump_new_chunk(n);
        }
        // SAFETY: `p + n` is at most the end of the current chunk, so the
        // new bump pointer stays inside (or one past) the same allocation.
        self.bump.set(unsafe { p.add(n) });
        // SAFETY: the bump pointer is never null once a chunk exists, and
        // the check above fails while there is none (both are null).
        unsafe { NonNull::new_unchecked(p) }
    }

    #[cold]
    #[inline(never)]
    fn bump_new_chunk(&self, n: usize) -> NonNull<u8> {
        self.retire_tail();
        let size = self.next_chunk.get().max(n.next_power_of_two());
        self.next_chunk
            .set((size * 2).min(CHUNK_MAX).max(self.next_chunk.get()));
        let layout = Layout::from_size_align(size, CHUNK_ALIGN).expect("a valid chunk layout");
        // SAFETY: the layout has a non-zero size.
        let p = unsafe { alloc::alloc(layout) };
        let Some(chunk) = NonNull::new(p) else {
            alloc::handle_alloc_error(layout)
        };
        registry::register(chunk.addr().get(), size, NonNull::from(self));
        self.chunks.borrow_mut().push((chunk, size));
        self.chunk_bytes.set(self.chunk_bytes.get() + size);
        // SAFETY: `n ≤ size`, so both pointers stay inside the chunk or one
        // past its end.
        unsafe {
            self.bump.set(p.add(n));
            self.end.set(p.add(size));
        }
        chunk
    }

    /// Cuts the unused end of the current chunk into free blocks.
    fn retire_tail(&self) {
        let mut p = self.bump.get();
        let mut left = self.end.get().addr() - p.addr();
        while let Some(c) = floor_class(left) {
            let n = class_size(c);
            // SAFETY: `n ≤ left`: the block lies inside the current chunk.
            let block = unsafe { NonNull::new_unchecked(p) };
            self.push_free(block, c);
            // SAFETY: as above.
            p = unsafe { p.add(n) };
            left -= n;
        }
        self.bump.set(self.end.get());
    }

    /// Puts `block`, at least `class_size(c)` bytes of this region, on the
    /// free list of class `c`.
    #[inline]
    fn push_free(&self, block: NonNull<u8>, c: usize) {
        let p = block.as_ptr();
        #[cfg(debug_assertions)]
        // SAFETY: the block is `class_size(c)` bytes of this region's
        // memory that nothing else uses.
        unsafe {
            ptr::write_bytes(p, FREED_POISON, class_size(c));
        }
        // SAFETY: the block is at least 16 bytes and 8-aligned: its count
        // is a `u32` at 0 and its link a pointer at `LINK_OFFSET`.
        unsafe {
            p.cast::<u32>().write(0);
            p.add(LINK_OFFSET)
                .cast::<*mut u8>()
                .write(self.free[c].get());
        }
        self.free[c].set(p);
    }

    fn alloc_large(&self, size: usize) -> NonNull<u8> {
        // `alloc_obj` bounds `size` by `MAX_OBJECT_SIZE`, so this cannot
        // overflow; checked all the same, since a wrapped total would be a
        // small allocation written far past its end.
        let total = LARGE_HEAD
            .checked_add(size)
            .expect("an object size bounded by MAX_OBJECT_SIZE");
        let layout = Layout::from_size_align(total, CHUNK_ALIGN).expect("a valid object layout");
        // SAFETY: the layout has a non-zero size.
        let p = unsafe { alloc::alloc(layout) };
        let Some(base) = NonNull::new(p) else {
            alloc::handle_alloc_error(layout)
        };
        let head = base.cast::<LargeHead>();
        let next = self.large.get();
        // SAFETY: the allocation starts with room for a `LargeHead`, and
        // `next`, when not null, is the live head of another large object
        // of this region.
        unsafe {
            head.as_ptr().write(LargeHead {
                prev: ptr::null_mut(),
                next,
                total,
                _pad: 0,
            });
            if !next.is_null() {
                (*next).prev = head.as_ptr();
            }
        }
        self.large.set(head.as_ptr());
        self.large_count.set(self.large_count.get() + 1);
        registry::register(base.addr().get(), total, NonNull::from(self));
        // SAFETY: the object starts `LARGE_HEAD` bytes into the allocation.
        unsafe { base.add(LARGE_HEAD) }
    }

    /// Unlinks and returns the large object at `obj`.
    fn free_large(&self, obj: NonNull<u8>) {
        // SAFETY: a large object is `LARGE_HEAD` bytes into its allocation,
        // whose head is live and linked in this region's list.
        unsafe {
            let head = obj.sub(LARGE_HEAD).cast::<LargeHead>();
            let LargeHead {
                prev, next, total, ..
            } = head.as_ptr().read();
            if prev.is_null() {
                self.large.set(next);
            } else {
                (*prev).next = next;
            }
            if !next.is_null() {
                (*next).prev = prev;
            }
            self.large_count.set(self.large_count.get() - 1);
            release_memory(head.cast(), total);
        }
    }

    /// Takes back a block of this region allocated for `size` bytes.
    ///
    /// # Safety
    ///
    /// `block` was returned by `alloc_block(s)` of this region with
    /// `class_of(size) ≤ class_of(s)` and both on the same side of
    /// [`MEDIUM_MAX`], and nothing uses it any more.
    pub(crate) unsafe fn free_block(&self, block: NonNull<u8>, size: usize) {
        self.freed.set(self.freed.get() + 1);
        if size > MEDIUM_MAX {
            self.free_large(block);
        } else {
            self.push_free(block, class_of(size));
        }
    }

    /// A new object: allocated, its header written, zeroed after it.
    #[inline]
    pub(crate) fn alloc_obj(&self, desc: &TypeDesc, size: usize) -> NonNull<ObjHeader> {
        assert!(
            size >= MIN_SIZE && size.is_multiple_of(OBJECT_ALIGN) && size <= MAX_OBJECT_SIZE,
            "object size {size} is not a valid object size"
        );
        let block = self.alloc_block(size);
        self.allocated.set(self.allocated.get() + 1);
        let obj = block.cast::<ObjHeader>();
        // SAFETY: the block has at least `size` ≥ 16 bytes, is 8-aligned,
        // and nothing else uses it.
        unsafe {
            obj.as_ptr().write(ObjHeader::new(desc, 0));
            ptr::write_bytes(block.as_ptr().add(HEADER_SIZE), 0, size - HEADER_SIZE);
        }
        obj
    }

    /// Returns every chunk and large object to the system.
    fn release_memory_all(&self) {
        let mut head = self.large.replace(ptr::null_mut());
        while let Some(h) = NonNull::new(head) {
            // SAFETY: `h` is the live head of a large object of this region.
            let LargeHead { next, total, .. } = unsafe { h.as_ptr().read() };
            // SAFETY: the allocation is this region's and nothing uses it
            // any more: the region is ending.
            unsafe { release_memory(h.cast(), total) };
            head = next;
        }
        self.large_count.set(0);
        for (chunk, size) in self.chunks.borrow_mut().drain(..) {
            // SAFETY: as above, for a chunk.
            unsafe { release_memory(chunk, size) };
        }
        self.chunk_bytes.set(0);
        self.bump.set(ptr::null_mut());
        self.end.set(ptr::null_mut());
    }
}

/// Unregisters, poisons (in debug builds) and returns to the system the
/// allocation of `total` bytes at `base`.
///
/// # Safety
///
/// `base` is a chunk or large allocation of `total` bytes made with
/// [`CHUNK_ALIGN`], which nothing uses any more.
unsafe fn release_memory(base: NonNull<u8>, total: usize) {
    registry::unregister(base.addr().get());
    #[cfg(debug_assertions)]
    {
        // SAFETY: the caller gives the whole allocation.
        unsafe { ptr::write_bytes(base.as_ptr(), RELEASED_POISON, total) };
        #[cfg(test)]
        tests::POISONED.with(|n| n.set(n.get() + total));
    }
    // SAFETY: the caller's obligation; the layout is the one it was made
    // with.
    unsafe {
        alloc::dealloc(
            base.as_ptr(),
            Layout::from_size_align_unchecked(total, CHUNK_ALIGN),
        );
    }
}

/// Checks that a block taken from a free list still holds the poison it
/// was freed with: a write after release fails here.
#[cfg(debug_assertions)]
fn check_poison(block: NonNull<u8>, size: usize) {
    let end = size.min(HEADER_SIZE + POISON_CHECK);
    let p = block.as_ptr();
    // SAFETY: the block has `size` bytes; the count and the link are
    // skipped.
    let written = (4..LINK_OFFSET)
        .chain(HEADER_SIZE..end)
        .any(|i| unsafe { p.add(i).read() } != FREED_POISON);
    assert!(
        !written,
        "a freed block of {size} bytes was written after it was released"
    );
}

/// The memory of one turn, one connection or one message turn: objects
/// that live until their count reaches zero or the region ends, whichever
/// comes first, and the handles to close when it ends.
///
/// A region is `!Send` and `!Sync`: it, and every value in it, stays on
/// the worker that made it (plan ch. 4.5).
///
/// ```
/// use ryo_rt::abi::NewObj;
/// use ryo_rt::desc::{DescBuilder, DescId};
/// use ryo_rt::region::{Region, RegionHost};
///
/// let descs = DescBuilder::new().build().unwrap();
/// let region = Region::new();
/// let mut host = RegionHost::new(&region, &descs);
/// let mut cx = host.cx();
/// let s = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"hello").unwrap();
/// assert_eq!(s.val().str(), Some("hello"));
/// drop(s); // its count reaches zero: the block goes back to the free list
/// assert_eq!(region.stats().live(), 0);
/// ```
pub struct Region {
    inner: NonNull<Inner>,
    _not_send: PhantomData<*mut Inner>,
}

impl Region {
    /// An empty region. It takes no memory until its first allocation.
    pub fn new() -> Region {
        Region {
            inner: NonNull::from(Box::leak(Box::new(Inner::new()))),
            _not_send: PhantomData,
        }
    }

    #[inline]
    pub(crate) fn inner(&self) -> &Inner {
        // SAFETY: `inner` is the region's own box, live until `drop`.
        unsafe { self.inner.as_ref() }
    }

    pub(crate) fn inner_ptr(&self) -> NonNull<Inner> {
        self.inner
    }

    /// Allocates an object of `size` bytes: 8-aligned, zeroed, with its
    /// header written as [`ObjHeader::new`]`(desc, 0)`, as [`Host::alloc`]
    /// requires. It lives until its count reaches zero or the region ends.
    /// The caller keeps `desc` alive for as long as the object can be read.
    ///
    /// The block is returned to the region by a size computed from the
    /// object's body when its last count is given back ([`crate::rc`]): a
    /// record's or a handle's fixed size, a byte string's
    /// [`crate::layout::bytes_size`] of its length, a list's
    /// [`crate::layout::ListLayout::size`] of the capacity at offset 16, a
    /// body of slots and bytes the size its two lengths give, and a raw body
    /// what its size hook answers ([`crate::desc::OwnerHooks`]).
    /// Code that makes a count of the block ([`crate::abi::Owned::from_raw`]
    /// is `unsafe`) therefore allocates exactly the size its body implies,
    /// and writes a list's capacity before its first count is given;
    /// [`crate::abi::NewObj`] does both, and so do [`crate::abi::NewBody`]
    /// and [`crate::abi::StrBuilder`] for their bodies.
    ///
    /// # Panics
    ///
    /// If `size` is below 16, not a multiple of 8, or above
    /// [`MAX_OBJECT_SIZE`]. Running out of memory aborts the process.
    #[inline]
    pub fn alloc(&self, desc: &TypeDesc, size: usize) -> NonNull<ObjHeader> {
        self.inner().alloc_obj(desc, size)
    }

    /// Whether `v`'s object lives in this region.
    pub fn contains(&self, v: Val<'_>) -> bool {
        registry::lookup(v.as_ptr().addr().get()) == Some(self.inner)
    }

    /// What the region holds now.
    pub fn stats(&self) -> RegionStats {
        let i = self.inner();
        RegionStats {
            allocated: i.allocated.get(),
            freed: i.freed.get(),
            chunks: i.chunks.borrow().len(),
            chunk_bytes: i.chunk_bytes.get(),
            large: i.large_count.get(),
            handles: i.handles.borrow().open(),
        }
    }
}

impl Default for Region {
    fn default() -> Region {
        Region::new()
    }
}

impl Drop for Region {
    /// Ends the region: closes its open handles, most recently opened
    /// first, then returns all its memory in one step. A handle whose
    /// closing panics does not stop the others from closing; the first
    /// such panic is resumed afterwards (unless the thread is already
    /// panicking).
    fn drop(&mut self) {
        let panic = HandleTable::close_all(&self.inner().handles);
        self.inner().release_memory_all();
        // SAFETY: the box was leaked by `Region::new` and is freed once,
        // here; nothing refers to it any more (its memory is unregistered).
        drop(unsafe { Box::from_raw(self.inner.as_ptr()) });
        if let Some(p) = panic
            && !std::thread::panicking()
        {
            std::panic::resume_unwind(p);
        }
    }
}

impl fmt::Debug for Region {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Region").field(&self.stats()).finish()
    }
}

/// What a region holds: see [`Region::stats`].
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
#[non_exhaustive]
pub struct RegionStats {
    /// Objects allocated so far.
    pub allocated: u64,
    /// Objects freed so far because their count reached zero (or because
    /// an updating method moved them to a larger block).
    pub freed: u64,
    /// Chunks taken from the system.
    pub chunks: usize,
    /// Their total size in bytes.
    pub chunk_bytes: usize,
    /// Large objects alive.
    pub large: usize,
    /// Handles open.
    pub handles: usize,
}

impl RegionStats {
    /// Objects alive: allocated and not yet freed.
    pub fn live(&self) -> u64 {
        self.allocated - self.freed
    }
}

/// The [`Host`] of natives running in a region: it allocates in the region
/// and reads the descriptors of one table. It runs no Ryo code:
/// [`Host::call`] fails with the fault `internal`. The interpreter
/// (T-VM-03) has its own host, which allocates through [`Region::alloc`].
pub struct RegionHost<'r> {
    region: &'r Region,
    descs: &'r DescTable,
}

impl<'r> RegionHost<'r> {
    /// A host over `region` for the descriptors `descs`.
    pub fn new(region: &'r Region, descs: &'r DescTable) -> RegionHost<'r> {
        RegionHost { region, descs }
    }

    /// The region.
    pub fn region(&self) -> &'r Region {
        self.region
    }

    /// The descriptors.
    pub fn descs(&self) -> &'r DescTable {
        self.descs
    }

    /// A native call context over this host.
    pub fn cx(&mut self) -> NativeCx<'_, 'r> {
        NativeCx::new(self)
    }
}

impl fmt::Debug for RegionHost<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RegionHost")
            .field("region", self.region)
            .field("descs", &self.descs.len())
            .finish()
    }
}

// SAFETY: `alloc` returns a fresh, 8-aligned object of the size asked for,
// zeroed after its header, with its header written (`Inner::alloc_obj`);
// the region outlives 'r (the host borrows it), and it frees the object
// only when its count reaches zero (`crate::rc`) or when it ends. `descs`
// is the table the host was made with, alive for 'r. `call` writes no
// result word and leaves exactly one failure in `channel`.
unsafe impl<'r> Host<'r> for RegionHost<'r> {
    fn descs(&self) -> &'r DescTable {
        self.descs
    }

    fn alloc(&mut self, desc: &'r TypeDesc, size: usize) -> NonNull<ObjHeader> {
        self.region.alloc(desc, size)
    }

    unsafe fn call(
        &mut self,
        _function: Val<'_>,
        _args: &[Word],
        _out: &mut [Word],
        channel: &mut Channel<'r>,
    ) -> Status {
        channel.fail(Failure::Fault(Fault::new(
            FaultKind::Internal,
            "a region host runs no Ryo code: calls go through the interpreter's host",
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desc::{DescBuilder, DescId};

    #[test]
    fn the_first_chunk_is_4_kib_and_chunks_double_to_the_maximum() {
        let descs = DescBuilder::new().build().unwrap();
        let str_ = &descs[DescId::STR];
        let region = Region::new();
        assert_eq!(
            region.stats().chunks,
            0,
            "no memory before the first object"
        );
        region.alloc(str_, 64);
        assert_eq!(region.stats().chunks, 1);
        assert_eq!(region.stats().chunk_bytes, FIRST_CHUNK);
        let mut sizes = vec![FIRST_CHUNK];
        while sizes.len() < 12 {
            let before = region.stats().chunks;
            region.alloc(str_, 1024);
            if region.stats().chunks > before {
                let total = region.stats().chunk_bytes;
                sizes.push(total - sizes.iter().sum::<usize>());
            }
        }
        for w in sizes.windows(2) {
            assert_eq!(w[1], (w[0] * 2).min(CHUNK_MAX), "{sizes:?}");
        }
        assert_eq!(*sizes.last().unwrap(), CHUNK_MAX);
    }

    thread_local! {
        /// Bytes poisoned by `release_memory` on this thread: memory that
        /// went back to the system cannot be read to check it.
        pub(super) static POISONED: Cell<usize> = const { Cell::new(0) };
    }

    /// Every byte of every chunk and large object of a region that ends is
    /// poisoned before it is returned.
    #[cfg(debug_assertions)]
    #[test]
    fn released_regions_are_poisoned_in_debug_builds() {
        let descs = DescBuilder::new().build().unwrap();
        let region = Region::new();
        region.alloc(&descs[DescId::STR], 32);
        region.alloc(&descs[DescId::BYTES], MEDIUM_MAX + 8);
        let bytes = region.stats().chunk_bytes + LARGE_HEAD + MEDIUM_MAX + 8;
        let before = POISONED.with(Cell::get);
        drop(region);
        assert_eq!(POISONED.with(Cell::get) - before, bytes);
    }

    /// A freed block is poisoned, and a write into it after its release is
    /// caught when the block is handed out again.
    #[cfg(debug_assertions)]
    #[test]
    fn a_write_after_release_is_caught_in_debug_builds() {
        let descs = DescBuilder::new().build().unwrap();
        let region = Region::new();
        let obj = region.alloc(&descs[DescId::STR], 48);
        // SAFETY: the block was allocated for 48 bytes and is not used.
        unsafe { region.inner().free_block(obj.cast(), 48) };
        let p = obj.as_ptr().cast::<u8>();
        // SAFETY: the freed block is still memory of the region's chunk.
        let body = unsafe { core::slice::from_raw_parts(p.add(HEADER_SIZE), 32) };
        assert!(body.iter().all(|&b| b == FREED_POISON));
        // SAFETY: as above: a write after release, into the region's memory.
        unsafe { p.add(HEADER_SIZE + 3).write(7) };
        let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            region.alloc(&descs[DescId::STR], 48)
        }));
        let message = caught.expect_err("the write was not caught");
        let message = message
            .downcast_ref::<String>()
            .cloned()
            .unwrap_or_default();
        assert!(
            message.contains("written after it was released"),
            "{message}"
        );
    }

    #[test]
    fn chunks_and_large_objects_are_entered_and_removed_from_the_map() {
        let descs = DescBuilder::new().build().unwrap();
        let before = registry::entries();
        let region = Region::new();
        let small = region.alloc(&descs[DescId::STR], 32);
        let large = region.alloc(&descs[DescId::BYTES], MEDIUM_MAX + 8);
        assert_eq!(registry::entries(), before + 2);
        assert_eq!(registry::lookup(small.addr().get()), Some(region.inner));
        assert_eq!(registry::lookup(large.addr().get()), Some(region.inner));
        assert_eq!(region.stats().large, 1);
        drop(region);
        assert_eq!(registry::entries(), before);
        assert_eq!(registry::lookup(small.addr().get()), None);
    }
}
