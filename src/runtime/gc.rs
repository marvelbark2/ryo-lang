//! Cycle collector for Arc-based heap objects.
//!
//! Ryo values use NaN-boxed `Arc<Heap>` for heap types.  Pure reference counting
//! cannot reclaim reference cycles (A → B → A).  This module implements a
//! trial-deletion cycle collector (similar to CPython's gc) that:
//!
//! 1. Tracks all **container** heap objects (Map, List, StructInstance, Resource)
//!    via `Weak` references in a global registry.
//! 2. On collection, identifies containers kept alive *only* by each other
//!    (their `gc_refs` drops to 0 after subtracting inter-container references).
//! 3. Breaks the cycles by clearing container contents, letting `Arc` refcounts
//!    cascade to zero and deallocate normally.

use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};

use super::value::Heap;

/// Global registry of container heap objects (Weak refs).
/// Only container types (Map, List, StructInstance, Resource) are tracked.
static CONTAINERS: Mutex<Vec<Weak<Heap>>> = Mutex::new(Vec::new());

/// Number of containers registered since the last collection.
/// Used for threshold-based amortisation — no point running the collector
/// when nothing new was allocated.
static ALLOCS_SINCE_GC: AtomicUsize = AtomicUsize::new(0);

/// Generation counter — incremented each collection.
static GC_GENERATION: AtomicUsize = AtomicUsize::new(0);

/// Default allocation threshold before a collection is triggered.
const GC_THRESHOLD: usize = 256;

// ── registry helpers ────────────────────────────────────────────────

/// Register a container for cycle tracking.  Called from `Value::from_heap`.
pub(crate) fn register(weak: Weak<Heap>) {
    ALLOCS_SINCE_GC.fetch_add(1, Relaxed);
    if let Ok(mut vec) = CONTAINERS.lock() {
        vec.push(weak);
    }
}

// ── public API ──────────────────────────────────────────────────────

/// Run the cycle collector only if enough new containers have been allocated
/// since the last run.  Returns the number of garbage containers collected
/// (0 if the threshold was not reached).
pub fn collect_if_needed() -> usize {
    if ALLOCS_SINCE_GC.load(Relaxed) < GC_THRESHOLD {
        return 0;
    }
    collect_cycles()
}

/// Run the cycle collector unconditionally.
/// Returns the number of garbage containers collected.
pub fn collect_cycles() -> usize {
    // Reset the allocation counter regardless of outcome.
    ALLOCS_SINCE_GC.store(0, Relaxed);
    GC_GENERATION.fetch_add(1, Relaxed);

    let mut registry = match CONTAINERS.lock() {
        Ok(g) => g,
        Err(_) => return 0,
    };

    // Prune dead entries (normal Arc drops already freed them).
    registry.retain(|w| w.strong_count() > 0);
    if registry.is_empty() {
        return 0;
    }

    // Upgrade to temporary strong refs — prevents deallocation during collection.
    let live: Vec<Arc<Heap>> = registry.iter().filter_map(|w| w.upgrade()).collect();
    let n = live.len();
    if n == 0 {
        return 0;
    }

    // Build a sorted pointer list for binary-search (cache-friendly, no HashMap).
    let mut ptr_idx: Vec<(usize, usize)> = live
        .iter()
        .enumerate()
        .map(|(i, arc)| (Arc::as_ptr(arc) as usize, i))
        .collect();
    ptr_idx.sort_unstable_by_key(|&(ptr, _)| ptr);

    let find_idx = |ptr: usize| -> Option<usize> {
        ptr_idx
            .binary_search_by_key(&ptr, |&(p, _)| p)
            .ok()
            .map(|pos| ptr_idx[pos].1)
    };

    // Phase 1: gc_refs = strong_count − 1  (subtract our temporary upgrade ref).
    let mut gc_refs: Vec<usize> = live
        .iter()
        .map(|arc| Arc::strong_count(arc).saturating_sub(1))
        .collect();

    // Phase 2: Subtract references *between* tracked containers.
    for arc in &live {
        arc.trace_gc_refs(&mut |val| {
            if val.is_heap() {
                if let Some(idx) = find_idx(val.raw_heap_ptr()) {
                    gc_refs[idx] = gc_refs[idx].saturating_sub(1);
                }
            }
        });
    }

    // Phase 3 + 4: Mark everything reachable from roots (gc_refs > 0).
    let mut reachable = vec![false; n];
    let mut stack: Vec<usize> = (0..n).filter(|&i| gc_refs[i] > 0).collect();

    while let Some(idx) = stack.pop() {
        if reachable[idx] {
            continue;
        }
        reachable[idx] = true;
        live[idx].trace_gc_refs(&mut |val| {
            if val.is_heap() {
                if let Some(child_idx) = find_idx(val.raw_heap_ptr()) {
                    if !reachable[child_idx] {
                        stack.push(child_idx);
                    }
                }
            }
        });
    }

    // Phase 5: Break cycles in unreachable containers.
    let mut collected = 0;
    for (i, arc) in live.iter().enumerate() {
        if !reachable[i] {
            arc.clear_gc_refs();
            collected += 1;
        }
    }

    // Drop temporary strong refs — cascading frees for broken cycles.
    drop(live);

    // Final cleanup of entries freed by the cascade.
    registry.retain(|w| w.strong_count() > 0);

    collected
}

/// Number of live tracked containers (for debugging / `gc_count()` builtin).
pub fn container_count() -> usize {
    match CONTAINERS.lock() {
        Ok(vec) => vec.iter().filter(|w| w.strong_count() > 0).count(),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::value::Value;
    use std::collections::HashMap;
    use std::sync::Arc;

    /// Serialize GC tests so they don't interfere with each other.
    static GC_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn cycle_between_two_maps_is_collected() {
        let _guard = GC_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        collect_cycles(); // purge stale entries

        // Create two maps that reference each other (cycle).
        let a = Value::map(HashMap::new());
        let b = Value::map(HashMap::new());
        a.as_map_mut().unwrap().insert(Arc::from("ref"), b.clone());
        b.as_map_mut().unwrap().insert(Arc::from("ref"), a.clone());

        // Drop our stack references — the cycle keeps both alive.
        drop(a);
        drop(b);

        let before = container_count();
        let collected = collect_cycles();
        // Our 2 cyclic maps should be collected (may also collect stale
        // containers from other parallel tests, hence >=).
        assert!(
            collected >= 2,
            "expected at least 2 collected, got {collected}"
        );
        let after = container_count();
        assert!(
            before >= after + 2,
            "container count should drop by at least 2: before={before}, after={after}"
        );
    }

    #[test]
    fn no_false_positives_on_non_cyclic_maps() {
        let _guard = GC_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        collect_cycles(); // purge stale entries

        let a = Value::map(HashMap::new());
        let b = Value::map(HashMap::new());
        a.as_map_mut().unwrap().insert(Arc::from("ref"), b.clone());
        // a → b, but b does NOT reference a (no cycle).

        drop(b);
        // b is still alive via a's entry.

        collect_cycles();
        // a should NOT have been falsely collected.
        assert!(
            a.as_map().is_some(),
            "non-cyclic map should not be collected"
        );

        drop(a);
        collect_cycles(); // prune dead entries
    }
}
