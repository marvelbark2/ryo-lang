//! A global allocator that counts what the threads that ask for it take and
//! give back: `System`, and a [`Counter`] beside it for each such thread. So
//! measurements may run side by side, a server on a thread that is counted
//! and its clients on one that is not.
//!
//! Shared by the measurements of `idle_memory` and `ws_idle_memory`, tests
//! and benches: the one place with the unsafe code they need.

#![allow(
    dead_code,
    reason = "each measurement compiles this module and uses its own part of it"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};

/// The global allocator of a measurement: `System`, with what each counted
/// thread takes and gives back noted in that thread's [`Counter`].
pub struct Counting;

/// The block-size classes of the breakdown: a block of `size` bytes falls
/// in the first class whose bound exceeds it.
pub const CLASSES: [(usize, &str); 5] = [
    (1024, "under 1 KiB"),
    (4096, "1 to 4 KiB"),
    (8192, "4 to 8 KiB"),
    (16384, "8 to 16 KiB"),
    (usize::MAX, "16 KiB and over"),
];

/// The heap bytes one counted thread holds, and the blocks it has taken.
pub struct Counter {
    held: AtomicIsize,
    /// The most held at once since [`Counter::mark`].
    peak: AtomicIsize,
    /// `held`, by block-size class.
    by_class: [AtomicIsize; CLASSES.len()],
    /// Blocks taken or taken anew at another size, ever.
    blocks: AtomicUsize,
}

impl Counter {
    /// A counter for one thread, kept for the life of the process (the
    /// threads that serve are never joined).
    pub fn leaked() -> &'static Counter {
        Box::leak(Box::new(Counter {
            held: AtomicIsize::new(0),
            peak: AtomicIsize::new(0),
            by_class: [const { AtomicIsize::new(0) }; CLASSES.len()],
            blocks: AtomicUsize::new(0),
        }))
    }

    /// Counts this thread from here on.
    pub fn begin(&'static self) {
        COUNTER.set(Some(self));
    }

    /// Counts this thread no longer.
    pub fn end(&'static self) {
        COUNTER.set(None);
    }

    /// Notes a block of `size` bytes taken.
    fn take(&self, size: usize) {
        self.blocks.fetch_add(1, Ordering::Relaxed);
        self.note(size, 1);
    }

    /// Notes `size` bytes taken (`sign` 1) or given back (`sign` -1).
    fn note(&self, size: usize, sign: isize) {
        let delta = sign * size as isize;
        let held = self.held.fetch_add(delta, Ordering::Relaxed) + delta;
        self.peak.fetch_max(held, Ordering::Relaxed);
        let i = CLASSES
            .iter()
            .position(|&(bound, _)| size < bound)
            .unwrap_or(CLASSES.len() - 1);
        self.by_class[i].fetch_add(delta, Ordering::Relaxed);
    }

    pub fn held(&self) -> isize {
        self.held.load(Ordering::Relaxed)
    }

    pub fn by_class(&self) -> [isize; CLASSES.len()] {
        std::array::from_fn(|i| self.by_class[i].load(Ordering::Relaxed))
    }

    /// Starts a new high-water mark at what is held now, and returns that.
    pub fn mark(&self) -> isize {
        let held = self.held();
        self.peak.store(held, Ordering::Relaxed);
        held
    }

    pub fn peak(&self) -> isize {
        self.peak.load(Ordering::Relaxed)
    }

    pub fn blocks(&self) -> usize {
        self.blocks.load(Ordering::Relaxed)
    }
}

thread_local! {
    /// The counter of this thread, when it is counted.
    static COUNTER: Cell<Option<&'static Counter>> = const { Cell::new(None) };
}

fn counter() -> Option<&'static Counter> {
    COUNTER.try_with(Cell::get).unwrap_or(None)
}

// SAFETY: every method forwards to `System` with the caller's arguments
// unchanged, so `System`'s guarantees are this allocator's; the counter
// beside it touches no memory the caller owns.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract for `alloc` is passed on unchanged.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null()
            && let Some(c) = counter()
        {
            c.take(layout.size());
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract for `dealloc` is passed on unchanged.
        unsafe { System.dealloc(ptr, layout) };
        if let Some(c) = counter() {
            c.note(layout.size(), -1);
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract for `realloc` is passed on unchanged.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null()
            && let Some(c) = counter()
        {
            c.note(layout.size(), -1);
            c.take(new_size);
        }
        p
    }
}
