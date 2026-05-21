use std::cell::{Cell, RefCell};

use super::Heap;

// ── Request-scoped arena allocator ──────────────────────────────────────────
//
// A per-request bump arena (bumpalo::Bump) that replaces individual Arc<Heap>
// allocations with ~2ns pointer bumps. Arena values carry ARENA_BIT in the
// NaN-boxed u64 so Clone is a bit-copy (no refcount) and Drop is a no-op.
// At request end, `arena_reset()` runs destructors on contained data (HashMap,
// Vec, String) then frees the arena in bulk.

/// A request-scoped bump arena with a destructor list.
pub(crate) struct RequestArena {
    bump: bumpalo::Bump,
    /// Raw pointers to arena-allocated `Heap` objects that need Drop for their
    /// inner data (HashMap, Vec, String). The `Heap` enum shell itself lives
    /// in the bump arena and is freed on reset.
    drop_list: Vec<*mut Heap>,
}

impl RequestArena {
    fn new() -> Self {
        RequestArena {
            bump: bumpalo::Bump::new(),
            drop_list: Vec::with_capacity(256),
        }
    }

    #[inline]
    fn alloc(&mut self, heap: Heap) -> *const Heap {
        let ptr: &mut Heap = self.bump.alloc(heap);
        let raw = ptr as *mut Heap;
        self.drop_list.push(raw);
        raw as *const Heap
    }

    fn reset(&mut self) {
        // Phase 1: run destructors on contained data (HashMap/Vec/String)
        // but not the Heap enum shell (arena owns that memory).
        for &ptr in &self.drop_list {
            // SAFETY: each ptr was allocated in this arena and hasn't been
            // freed yet. drop_in_place runs Heap's Drop then Rust's drop glue
            // for the inner fields.
            unsafe {
                std::ptr::drop_in_place(ptr);
            }
        }
        self.drop_list.clear();
        // Phase 2: free all arena memory in one shot.
        self.bump.reset();
    }
}

thread_local! {
    static REQUEST_ARENA: RefCell<RequestArena> = RefCell::new(RequestArena::new());
    /// When true, `Value::map/str/list` allocate from the arena instead of Arc.
    pub static ARENA_ACTIVE: Cell<bool> = const { Cell::new(false) };
}

#[inline]
pub(super) fn alloc_heap(heap: Heap) -> *const Heap {
    REQUEST_ARENA.with(|a| a.borrow_mut().alloc(heap))
}

/// Reset the thread-local request arena, freeing all arena-allocated Values.
/// Called at the end of each server request.
#[inline]
pub fn arena_reset() {
    REQUEST_ARENA.with(|a| a.borrow_mut().reset());
}

/// Enable arena allocation for the duration of `f`, then reset the arena.
/// Returns `f`'s result, which must not contain arena-backed Values (the
/// caller is responsible for serializing all data before returning).
#[inline]
pub fn with_arena<F, R>(f: F) -> R
where
    F: FnOnce() -> R,
{
    ARENA_ACTIVE.with(|a| a.set(true));
    let result = f();
    ARENA_ACTIVE.with(|a| a.set(false));
    arena_reset();
    result
}
