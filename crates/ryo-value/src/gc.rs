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
//! **Tier 4 – Generational**: two thread-local generations (young / old).
//! Minor collections process only young entries; a major collection (every
//! `MAJOR_FREQ` minors) processes both generations and catches
//! cross-generation cycles on the current thread.

use std::sync::Weak;

#[cfg(not(feature = "no-gc"))]
use std::cell::RefCell;
#[cfg(not(feature = "no-gc"))]
use std::sync::Arc;
#[cfg(not(feature = "no-gc"))]
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use super::value::Heap;

// ── Generation registries ───────────────────────────────────────────

// Young generation: **thread-local** — each worker thread tracks its own
// recently allocated containers.  No cross-thread mutex contention.
#[cfg(not(feature = "no-gc"))]
thread_local! {
    static GEN0: RefCell<Vec<Weak<Heap>>> = const { RefCell::new(Vec::new()) };
    static GEN1: RefCell<Vec<Weak<Heap>>> = const { RefCell::new(Vec::new()) };
    static LOCAL_ALLOCS: RefCell<usize> = const { RefCell::new(0) };
    static LOCAL_MINOR_COUNT: RefCell<usize> = const { RefCell::new(0) };
}

/// Number of containers registered since the last collection (global, for
/// the `gc_collect()` builtin and tests that inspect the counter).
#[cfg(not(feature = "no-gc"))]
static ALLOCS_SINCE_GC: AtomicUsize = AtomicUsize::new(0);

/// Generation counter — incremented each collection.
#[cfg(not(feature = "no-gc"))]
static GC_GENERATION: AtomicUsize = AtomicUsize::new(0);

/// Total objects freed by the cycle collector since process start.
#[cfg(not(feature = "no-gc"))]
static GC_OBJECTS_COLLECTED_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Default allocation threshold before a collection is triggered.
#[cfg(not(feature = "no-gc"))]
const GC_THRESHOLD: usize = 4096;

/// Run a major (full) collection every N minor collections.
#[cfg(not(feature = "no-gc"))]
const MAJOR_FREQ: usize = 8;

// ── registry helpers ────────────────────────────────────────────────

/// Register a container for cycle tracking.  Called from `Value::from_heap`
/// (only for non-leaf containers) and from `Value::gc_promote`.
/// Now pushes into a **thread-local** GEN0 — zero locking on the hot path.
#[cfg(not(feature = "no-gc"))]
pub(crate) fn register(weak: Weak<Heap>) {
    ALLOCS_SINCE_GC.fetch_add(1, Relaxed);
    GEN0.with(|g| g.borrow_mut().push(weak));
    LOCAL_ALLOCS.with(|c| *c.borrow_mut() += 1);
}

/// Epsilon mode: GC registration is disabled.
#[cfg(feature = "no-gc")]
#[inline(always)]
pub(crate) fn register(_weak: Weak<Heap>) {}

// ── public API ──────────────────────────────────────────────────────

/// Run the cycle collector only if enough new containers have been allocated
/// on this thread since the last run.  Costs ~2ns (thread-local load) under
/// threshold — no atomic/mutex contention.
#[inline(always)]
#[cfg(not(feature = "no-gc"))]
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
    if minor.is_multiple_of(MAJOR_FREQ) {
        collect_major()
    } else {
        collect_minor()
    }
}

/// Epsilon mode: GC never collects.
#[cfg(feature = "no-gc")]
#[inline(always)]
pub fn collect_if_needed() -> usize {
    0
}

/// Run a full (major) collection unconditionally.
/// Public alias used by tests and the `gc_collect()` builtin.
#[cfg(not(feature = "no-gc"))]
pub fn collect_cycles() -> usize {
    collect_major()
}

/// Epsilon mode: explicit GC requests are no-ops.
#[cfg(feature = "no-gc")]
#[inline(always)]
pub fn collect_cycles() -> usize {
    0
}

// ── minor collection (GEN0 only — thread-local) ────────────────────

#[cfg(not(feature = "no-gc"))]
fn collect_minor() -> usize {
    LOCAL_ALLOCS.with(|c| *c.borrow_mut() = 0);
    ALLOCS_SINCE_GC.store(0, Relaxed);

    let entries = GEN0.with(|g| std::mem::take(&mut *g.borrow_mut()));

    if entries.is_empty() {
        return 0;
    }
    GC_GENERATION.fetch_add(1, Relaxed);

    let (collected, survivors) = do_collect(entries);

    // Promote survivors to the current thread's old generation.
    if !survivors.is_empty() {
        GEN1.with(|old| old.borrow_mut().extend(survivors));
    }

    collected
}

// ── major collection (current-thread GEN0 + GEN1) ───────────────────

#[cfg(not(feature = "no-gc"))]
fn collect_major() -> usize {
    LOCAL_ALLOCS.with(|c| *c.borrow_mut() = 0);
    ALLOCS_SINCE_GC.store(0, Relaxed);

    let gen0 = GEN0.with(|g| std::mem::take(&mut *g.borrow_mut()));
    let gen1 = GEN1.with(|g| std::mem::take(&mut *g.borrow_mut()));

    let mut all = gen0;
    all.extend(gen1);

    if all.is_empty() {
        return 0;
    }
    GC_GENERATION.fetch_add(1, Relaxed);

    let (collected, survivors) = do_collect(all);

    // All survivors go back to the current thread's GEN1.
    if !survivors.is_empty() {
        GEN1.with(|old| {
            let mut old = old.borrow_mut();
            // Also merge any entries registered during collection.
            let mut merged = survivors;
            merged.append(&mut *old);
            *old = merged;
        });
    }

    // Merge any entries registered in GEN0 during collection.
    // (register() pushes to GEN0, which we emptied above.)
    // Nothing to do — new GEN0 entries stay in GEN0 for the next cycle.

    collected
}

// ── GC scratch buffers (thread-local, amortises per-collection allocs) ──────

/// Reusable scratch buffers for `do_collect`.  Cleared at the start of each
/// collection; allocations are retained across calls.
#[cfg(not(feature = "no-gc"))]
struct GcScratch {
    live: Vec<Arc<Heap>>,
    ptr_idx: Vec<(usize, usize)>,
    unique_indices: Vec<usize>,
    gc_refs: Vec<usize>,
    reachable: Vec<bool>,
    stack: Vec<usize>,
    survivors: Vec<Weak<Heap>>,
}

#[cfg(not(feature = "no-gc"))]
thread_local! {
    static GC_SCRATCH: RefCell<GcScratch> = const { RefCell::new(GcScratch {
        live: Vec::new(),
        ptr_idx: Vec::new(),
        unique_indices: Vec::new(),
        gc_refs: Vec::new(),
        reachable: Vec::new(),
        stack: Vec::new(),
        survivors: Vec::new(),
    }) };
}

// ── shared collection core ──────────────────────────────────────────

/// Run the trial-deletion algorithm on `entries`.
/// Returns `(collected, survivors)` where survivors are Weak refs to
/// containers that are still reachable.
#[cfg(not(feature = "no-gc"))]
fn do_collect(entries: Vec<Weak<Heap>>) -> (usize, Vec<Weak<Heap>>) {
    GC_SCRATCH.with(|scratch| {
        let mut s = scratch.borrow_mut();
        let GcScratch {
            live,
            ptr_idx,
            unique_indices,
            gc_refs,
            reachable,
            stack,
            survivors,
        } = &mut *s;

        // Clear scratch buffers, retaining allocated capacity.
        live.clear();
        ptr_idx.clear();
        unique_indices.clear();
        gc_refs.clear();
        reachable.clear();
        stack.clear();
        survivors.clear();

        // Upgrade live Weaks, discard dead ones (no lock held).
        live.extend(entries.into_iter().filter_map(|w| w.upgrade()));
        let n = live.len();
        if n == 0 {
            return (0, Vec::new());
        }

        // Build a sorted pointer list for binary-search (cache-friendly, no HashMap).
        ptr_idx.extend(
            live.iter()
                .enumerate()
                .map(|(i, arc)| (Arc::as_ptr(arc) as usize, i)),
        );
        ptr_idx.sort_unstable_by_key(|&(ptr, _)| ptr);
        ptr_idx.dedup_by_key(|entry| entry.0); // remove duplicates from double-promotion

        // Rebuild index after dedup — only keep unique entries.
        unique_indices.extend(ptr_idx.iter().map(|&(_, i)| i));

        let find_idx = |ptr: usize| -> Option<usize> {
            ptr_idx
                .binary_search_by_key(&ptr, |&(p, _)| p)
                .ok()
                .map(|pos| ptr_idx[pos].1)
        };

        // Phase 1: gc_refs = strong_count − 1  (subtract our temporary upgrade ref).
        gc_refs.extend(
            live.iter()
                .map(|arc| Arc::strong_count(arc).saturating_sub(1)),
        );

        // Phase 2: Subtract references *between* tracked containers.
        for &idx in unique_indices.iter() {
            live[idx].trace_gc_refs(&mut |val| {
                if val.is_heap()
                    && let Some(child_idx) = find_idx(val.raw_heap_ptr())
                {
                    gc_refs[child_idx] = gc_refs[child_idx].saturating_sub(1);
                }
            });
        }

        // Phase 3 + 4: Mark everything reachable from roots (gc_refs > 0).
        reachable.resize(n, false);
        stack.extend(unique_indices.iter().copied().filter(|&i| gc_refs[i] > 0));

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
        for &idx in unique_indices.iter() {
            if !reachable[idx] {
                live[idx].clear_gc_refs();
                collected += 1;
            }
        }
        GC_OBJECTS_COLLECTED_TOTAL.fetch_add(collected, Relaxed);

        // Collect Weak refs for surviving (reachable) containers.
        survivors.extend(
            unique_indices
                .iter()
                .copied()
                .filter(|&i| reachable[i])
                .map(|i| Arc::downgrade(&live[i])),
        );
        let out_survivors = std::mem::take(survivors);

        // Drop temporary strong refs — cascading frees for broken cycles.
        live.clear();

        (collected, out_survivors)
    })
}

/// RAII guard that drains this thread's GC registry (full major collection)
/// when dropped. Place at the top of a `spawn_blocking` closure that runs
/// Ryo code:
///
/// ```ignore
/// tokio::task::spawn_blocking(move || {
///     let _drain = ryo_value::gc::DrainGcOnDrop;
///     // ... run Ryo handler ...
/// })
/// ```
///
/// Why this exists: blocking-pool threads are long-lived and pooled — they
/// outlive any single task. Each task that allocates GC containers leaves
/// `Weak`s in the thread's `GEN0`/`GEN1`. The threshold trigger only fires
/// during sustained allocation; once load ends, the registry stops draining
/// and the dead `Weak`s pin `Arc<Heap>` backing blocks until the thread is
/// reused enough to re-cross the threshold (or never, if the pool is idle).
/// HTTP dispatch's `collect_if_needed` runs on the *worker* thread after
/// `.await`, not on the blocking thread where the registrations happened —
/// so it doesn't drain them. This guard closes that hole.
///
/// `collect_cycles()` is a no-op when both generations are empty (~ns),
/// and is bounded by per-task allocation count when non-empty.
#[cfg(not(feature = "no-gc"))]
pub struct DrainGcOnDrop;

#[cfg(not(feature = "no-gc"))]
impl Drop for DrainGcOnDrop {
    #[inline]
    fn drop(&mut self) {
        let _ = collect_cycles();
    }
}

/// Epsilon mode: drain guard is a no-op.
#[cfg(feature = "no-gc")]
pub struct DrainGcOnDrop;

/// Snapshot of global GC statistics for the admin metrics portal.
///
/// Returns `(collections_total, objects_collected_total, tracked_containers)` where:
/// - `collections_total` — number of GC passes (minor + major) since process start.
/// - `objects_collected_total` — total cycle objects freed since process start.
/// - `tracked_containers` — live containers currently in GEN0 + GEN1 on the **calling thread**.
///   This is a per-thread view; cross-thread aggregation is not supported because the
///   generational registry is intentionally thread-local.
#[cfg(not(feature = "no-gc"))]
pub fn global_stats() -> (u64, u64, usize) {
    let collections = GC_GENERATION.load(Relaxed) as u64;
    let collected = GC_OBJECTS_COLLECTED_TOTAL.load(Relaxed) as u64;
    let tracked = container_count();
    (collections, collected, tracked)
}

/// Epsilon mode: all GC stats are zero.
#[cfg(feature = "no-gc")]
#[inline(always)]
pub fn global_stats() -> (u64, u64, usize) {
    (0, 0, 0)
}

/// Number of live tracked containers (for debugging / `gc_count()` builtin).
#[cfg(not(feature = "no-gc"))]
pub fn container_count() -> usize {
    let g0 = GEN0.with(|g| g.borrow().iter().filter(|w| w.strong_count() > 0).count());
    let g1 = GEN1.with(|g| g.borrow().iter().filter(|w| w.strong_count() > 0).count());
    g0 + g1
}

/// Epsilon mode: no tracked containers.
#[cfg(feature = "no-gc")]
#[inline(always)]
pub fn container_count() -> usize {
    0
}

#[cfg(all(test, not(feature = "no-gc")))]
mod tests {
    use super::*;
    use crate::value::{RyoMap, Value};
    use std::sync::Arc;
    use std::sync::Mutex;
    /// Serialize GC tests so they don't interfere with each other.
    static GC_TEST_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn cycle_between_two_maps_is_collected() {
        let _guard = GC_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        collect_cycles(); // purge stale entries

        // Create two maps that reference each other (cycle).
        let a = Value::map(RyoMap::new());
        let b = Value::map(RyoMap::new());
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

        let a = Value::map(RyoMap::new());
        let b = Value::map(RyoMap::new());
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
