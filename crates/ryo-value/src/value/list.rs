use std::sync::Arc;

use super::{ARENA_ACTIVE, GcCell, GcCellGuard, GcFrozenError, HEAP_BITS, Heap, PTR_MASK, Value};

impl Value {
    #[inline]
    pub fn list(v: Vec<Value>) -> Self {
        let heap = Heap::List(GcCell::new(v));
        if ARENA_ACTIVE.with(|a| a.get()) {
            Self::from_arena_heap(heap)
        } else {
            Self::from_heap(heap)
        }
    }

    #[inline]
    pub fn list_from_iter<I: IntoIterator<Item = Value>>(iter: I) -> Self {
        Self::list(iter.into_iter().collect())
    }

    /// Like `Value::list()` but skips the `has_gc_children` scan and GC
    /// registration. Safe ONLY when all items are known to be non-heap values
    /// (numbers, bools, null) — e.g. lists produced by `range()`.
    #[inline]
    pub fn list_no_gc(v: Vec<Value>) -> Self {
        let heap = Heap::List(GcCell::new(v));
        if ARENA_ACTIVE.with(|a| a.get()) {
            return Self::from_arena_heap(heap);
        }
        let arc = Arc::new(heap);
        let ptr = Arc::into_raw(arc) as u64;
        debug_assert_eq!(ptr & !PTR_MASK, 0, "heap pointer exceeds 48 bits");
        Value(HEAP_BITS | ptr)
    }

    #[inline]
    pub fn as_list(&self) -> Option<GcCellGuard<'_, Vec<Value>>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::List(m) => Some(m.lock().unwrap()),
            _ => None,
        }
    }

    #[inline]
    pub fn as_list_mut(&self) -> Option<GcCellGuard<'_, Vec<Value>>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::List(m) => Some(m.lock().unwrap()),
            _ => None,
        }
    }

    /// Like `as_list_mut` but checks the frozen flag.
    /// Returns `None` if not a list, `Some(Err)` if frozen, `Some(Ok)` if mutable.
    #[inline]
    pub fn as_list_mut_checked(
        &self,
    ) -> Option<Result<GcCellGuard<'_, Vec<Value>>, GcFrozenError>> {
        if !self.is_heap() {
            return None;
        }
        match self.heap_ref() {
            Heap::List(m) => Some(m.lock_mut()),
            _ => None,
        }
    }
}
