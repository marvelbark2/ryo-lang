use std::cell::{Cell, UnsafeCell};
use std::fmt;

// ── GcCell: zero-cost Mutex replacement for single-threaded runtime ─────────
//
// The ryo server runs on a single-threaded tokio `LocalSet`. All `Value`
// access is confined to that thread, so real Mutex locking is pure overhead.
// GcCell wraps UnsafeCell with a Mutex-compatible API (`.lock().unwrap()`)
// so every call site works unchanged, but the cost drops from ~25ns to ~0ns.

pub struct GcCell<T> {
    inner: UnsafeCell<T>,
    frozen: Cell<bool>,
}

// SAFETY: Values are only accessed from a single-threaded LocalSet.
// The existing `unsafe impl Send/Sync for Value` already asserts this.
unsafe impl<T> Send for GcCell<T> {}
unsafe impl<T> Sync for GcCell<T> {}

impl<T: fmt::Debug> fmt::Debug for GcCell<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let val = unsafe { &*self.inner.get() };
        f.debug_tuple("GcCell").field(val).finish()
    }
}

impl<T> GcCell<T> {
    #[inline(always)]
    pub fn new(val: T) -> Self {
        GcCell {
            inner: UnsafeCell::new(val),
            frozen: Cell::new(false),
        }
    }

    /// API-compatible with `Mutex::lock()` so `.lock().unwrap()` works unchanged.
    /// Returns a guard with read/write access (used for both reads and legacy writes).
    #[inline(always)]
    pub fn lock(&self) -> Result<GcCellGuard<'_, T>, GcPoisonError> {
        Ok(GcCellGuard(&self.inner))
    }

    /// Mutable access that respects the frozen flag.
    /// Returns `Err` if this cell has been frozen (e.g. server state).
    #[inline(always)]
    pub fn lock_mut(&self) -> Result<GcCellGuard<'_, T>, GcFrozenError> {
        if self.frozen.get() {
            return Err(GcFrozenError);
        }
        Ok(GcCellGuard(&self.inner))
    }

    /// Mark this cell as frozen. Once frozen, `lock_mut()` will always fail.
    #[inline(always)]
    pub fn freeze(&self) {
        self.frozen.set(true);
    }

    /// Returns true if this cell is frozen.
    #[inline(always)]
    pub fn is_frozen(&self) -> bool {
        self.frozen.get()
    }

    /// Direct mutable access (no guard). Used in Drop path.
    #[inline(always)]
    pub fn get_mut(&mut self) -> &mut T {
        self.inner.get_mut()
    }

    /// Signed byte offset of the `frozen` flag relative to the contained value's
    /// address (`inner.get()`). Used by the JIT (Move 3b) to inline the
    /// frozen/immutability guard before an inline slot store. `GcCell` has no
    /// `repr(C)`, so this is measured, not assumed.
    pub fn probe_frozen_offset(&self) -> isize {
        let inner = self.inner.get() as isize;
        let frozen = &self.frozen as *const Cell<bool> as isize;
        frozen - inner
    }
}

/// RAII guard for `GcCell`, drop-in replacement for `MutexGuard`.
pub struct GcCellGuard<'a, T>(&'a UnsafeCell<T>);

impl<T> std::ops::Deref for GcCellGuard<'_, T> {
    type Target = T;
    #[inline(always)]
    fn deref(&self) -> &T {
        unsafe { &*self.0.get() }
    }
}

impl<T> std::ops::DerefMut for GcCellGuard<'_, T> {
    #[inline(always)]
    fn deref_mut(&mut self) -> &mut T {
        unsafe { &mut *self.0.get() }
    }
}

impl<T: fmt::Debug> fmt::Debug for GcCellGuard<'_, T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        fmt::Debug::fmt(&**self, f)
    }
}

impl<T> Drop for GcCellGuard<'_, T> {
    #[inline(always)]
    fn drop(&mut self) {
        // intentional no-op: exists so explicit `drop(guard)` doesn't trigger clippy::drop_non_drop
    }
}

// SAFETY: GcCell and its guard are only accessed from one thread at a time.
// In the parallel execution model each worker owns an independent Executor clone,
// so there is never concurrent access to the same GcCell from multiple threads.
// This mirrors the existing `unsafe impl Send/Sync for Value`.
unsafe impl<T> Send for GcCellGuard<'_, T> {}
unsafe impl<T> Sync for GcCellGuard<'_, T> {}

/// Placeholder error type — never produced, but lets `.lock().unwrap()` compile.
#[derive(Debug)]
pub struct GcPoisonError;

/// Error returned when attempting to mutate a frozen GcCell (e.g. server state).
#[derive(Debug)]
pub struct GcFrozenError;

impl fmt::Display for GcFrozenError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "Cannot mutate: value belongs to immutable server state. Use a Store for mutable shared data"
        )
    }
}
