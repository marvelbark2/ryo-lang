//! Cycle collector for Arc-based heap objects.
//!
//! Ryo values use NaN-boxed `Arc<Heap>` for heap types.  Pure reference counting
//! cannot reclaim reference cycles (A → B → A).  This module implements a
//! trial-deletion cycle collector (similar to CPython's gc) that:
//!
//! 1. Tracks all **container** heap objects (Map, List, StructInstance, Resource)
//!    via `Weak` references in a generational registry.
//! 2. On collection, identifies containers kept alive *only* by each other
//!    (their `gc_refs` drops to 0 after subtracting inter-container references).
//! 3. Breaks the cycles by clearing container contents, letting `Arc` refcounts
//!    cascade to zero and deallocate normally.
//!
//! **Tier 1 – Leaf skip**: containers holding only primitives are never
//! registered.  Promotion occurs lazily when a GC-container value is inserted.
//!
//! **Tier 4 – Generational**: two generations (young / old).  Minor collections
//! process only young entries; a major collection (every `MAJOR_FREQ` minors)
//! processes both generations and catches cross-generation cycles.

use std::cell::RefCell;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};
use std::sync::{Arc, Mutex, Weak};

use super::value::Heap;

// ── Generation registries ───────────────────────────────────────────

// Young generation: **thread-local** — each worker thread tracks its own
// recently allocated containers.  No cross-thread mutex contention.
thread_local! {
    static GEN0: RefCell<Vec<Weak<Heap>>> = RefCell::new(Vec::new());
    static LOCAL_ALLOCS: RefCell<usize> = const { RefCell::new(0) };
    static LOCAL_MINOR_COUNT: RefCell<usize> = const { RefCell::new(0) };
}

/// Old generation: containers that survived at least one minor collection.
/// Stays global since major collections are rare (every 8 minors) and
/// cross-thread cycles can only be caught globally.
static GEN1: Mutex<Vec<Weak<Heap>>> = Mutex::new(Vec::new());

/// Number of containers registered since the last collection (global, for
/// the `gc_collect()` builtin and tests that inspect the counter).
static ALLOCS_SINCE_GC: AtomicUsize = AtomicUsize::new(0);

/// Generation counter — incremented each collection.
static GC_GENERATION: AtomicUsize = AtomicUsize::new(0);

/// Default allocation threshold before a collection is triggered.
const GC_THRESHOLD: usize = 4096;

/// Run a major (full) collection every N minor collections.
const MAJOR_FREQ: usize = 8;

// ── registry helpers ────────────────────────────────────────────────

/// Register a container for cycle tracking.  Called from `Value::from_heap`
/// (only for non-leaf containers) and from `Value::gc_promote`.
/// Now pushes into a **thread-local** GEN0 — zero locking on the hot path.
pub(crate) fn register(weak: Weak<Heap>) {
    ALLOCS_SINCE_GC.fetch_add(1, Relaxed);
    GEN0.with(|g| g.borrow_mut().push(weak));
    LOCAL_ALLOCS.with(|c| *c.borrow_mut() += 1);
}

// ── public API ──────────────────────────────────────────────────────

/// Run the cycle collector only if enough new containers have been allocated
/// on this thread since the last run.  Costs ~2ns (thread-local load) under
/// threshold — no atomic/mutex contention.
#[inline(always)]
pub fn collect_if_needed() -> usize {
    let allocs = LOCAL_ALLOCS.with(|c| *c.borrow());
    if allocs < GC_THRESHOLD {
        return 0;
    }
    let minor = LOCAL_MINOR_COUNT.with(|c| {
        let mut m = c.borrow_mut();
        let v = *m;
        *m += 1;
        v
    });
    if minor % MAJOR_FREQ == 0 {
        collect_major()
    } else {
        collect_minor()
    }
}

/// Run a full (major) collection unconditionally.
/// Public alias used by tests and the `gc_collect()` builtin.
pub fn collect_cycles() -> usize {
    collect_major()
}

// ── minor collection (GEN0 only — thread-local) ────────────────────

fn collect_minor() -> usize {
    LOCAL_ALLOCS.with(|c| *c.borrow_mut() = 0);
    ALLOCS_SINCE_GC.store(0, Relaxed);
    GC_GENERATION.fetch_add(1, Relaxed);

    let entries = GEN0.with(|g| std::mem::take(&mut *g.borrow_mut()));

    if entries.is_empty() {
        return 0;
    }

    let (collected, survivors) = do_collect(entries);

    // Promote survivors to old generation (global, infrequent).
    if !survivors.is_empty()
        && let Ok(mut old) = GEN1.lock()
    {
        old.extend(survivors);
    }

    collected
}

// ── major collection (thread-local GEN0 + global GEN1) ──────────────

fn collect_major() -> usize {
    LOCAL_ALLOCS.with(|c| *c.borrow_mut() = 0);
    ALLOCS_SINCE_GC.store(0, Relaxed);
    GC_GENERATION.fetch_add(1, Relaxed);

    let gen0 = GEN0.with(|g| std::mem::take(&mut *g.borrow_mut()));
    let gen1 = match GEN1.lock() {
        Ok(mut g) => std::mem::take(&mut *g),
        Err(_) => Vec::new(),
    };

    let mut all = gen0;
    all.extend(gen1);

    if all.is_empty() {
        return 0;
    }

    let (collected, survivors) = do_collect(all);

    // All survivors go back to GEN1 (they've survived a full collection).
    if !survivors.is_empty()
        && let Ok(mut old) = GEN1.lock()
    {
        // Also merge any entries registered during collection.
        let mut merged = survivors;
        merged.append(&mut *old);
        *old = merged;
    }

    // Merge any entries registered in GEN0 during collection.
    // (register() pushes to GEN0, which we emptied above.)
    // Nothing to do — new GEN0 entries stay in GEN0 for the next cycle.

    collected
}

// ── shared collection core ──────────────────────────────────────────

/// Run the trial-deletion algorithm on `entries`.
/// Returns `(collected, survivors)` where survivors are Weak refs to
/// containers that are still reachable.
fn do_collect(entries: Vec<Weak<Heap>>) -> (usize, Vec<Weak<Heap>>) {
    // Upgrade live Weaks, discard dead ones (no lock held).
    let live: Vec<Arc<Heap>> = entries.into_iter().filter_map(|w| w.upgrade()).collect();
    let n = live.len();
    if n == 0 {
        return (0, Vec::new());
    }

    // Build a sorted pointer list for binary-search (cache-friendly, no HashMap).
    let mut ptr_idx: Vec<(usize, usize)> = live
        .iter()
        .enumerate()
        .map(|(i, arc)| (Arc::as_ptr(arc) as usize, i))
        .collect();
    ptr_idx.sort_unstable_by_key(|&(ptr, _)| ptr);
    ptr_idx.dedup_by_key(|entry| entry.0); // remove duplicates from double-promotion

    // Rebuild index after dedup — only keep unique entries.
    // (Multiple Weak refs may point to the same Arc after gc_promote.)
    let unique_indices: Vec<usize> = ptr_idx.iter().map(|&(_, i)| i).collect();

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
    for &idx in &unique_indices {
        live[idx].trace_gc_refs(&mut |val| {
            if val.is_heap()
                && let Some(child_idx) = find_idx(val.raw_heap_ptr())
            {
                gc_refs[child_idx] = gc_refs[child_idx].saturating_sub(1);
            }
        });
    }

    // Phase 3 + 4: Mark everything reachable from roots (gc_refs > 0).
    let mut reachable = vec![false; n];
    let mut stack: Vec<usize> = unique_indices
        .iter()
        .copied()
        .filter(|&i| gc_refs[i] > 0)
        .collect();

    while let Some(idx) = stack.pop() {
        if reachable[idx] {
            continue;
        }
        reachable[idx] = true;
        live[idx].trace_gc_refs(&mut |val| {
            if val.is_heap()
                && let Some(child_idx) = find_idx(val.raw_heap_ptr())
                && !reachable[child_idx]
            {
                stack.push(child_idx);
            }
        });
    }

    // Phase 5: Break cycles in unreachable containers.
    let mut collected = 0;
    for &idx in &unique_indices {
        if !reachable[idx] {
            live[idx].clear_gc_refs();
            collected += 1;
        }
    }

    // Collect Weak refs for surviving (reachable) containers.
    let survivors: Vec<Weak<Heap>> = unique_indices
        .iter()
        .copied()
        .filter(|&i| reachable[i])
        .map(|i| Arc::downgrade(&live[i]))
        .collect();

    // Drop temporary strong refs — cascading frees for broken cycles.
    drop(live);

    (collected, survivors)
}

/// Number of live tracked containers (for debugging / `gc_count()` builtin).
pub fn container_count() -> usize {
    let g0 = GEN0.with(|g| g.borrow().iter().filter(|w| w.strong_count() > 0).count());
    let g1 = match GEN1.lock() {
        Ok(vec) => vec.iter().filter(|w| w.strong_count() > 0).count(),
        Err(_) => 0,
    };
    g0 + g1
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

        // Leaf containers were not registered on creation — promote them
        // now that they hold nested GC containers.
        a.gc_promote();
        b.gc_promote();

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

        // Promote a (it now holds a GC container).
        a.gc_promote();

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
