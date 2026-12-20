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
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering::Relaxed};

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

/// `collect_if_needed()` call count (probes, including threshold-gated skips).
/// Compare against `GC_GENERATION` to compute skip rate / threshold tuning health.
#[cfg(not(feature = "no-gc"))]
static GC_PROBES_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// `register()` call count (every container added to GEN0). The supply rate.
/// Pair with `GC_OBJECTS_COLLECTED_TOTAL` to learn what fraction of trackable
/// allocations actually held cycles.
#[cfg(not(feature = "no-gc"))]
static GC_REGISTERED_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Non-empty minor collections (GEN0 only) since process start.
#[cfg(not(feature = "no-gc"))]
static GC_MINOR_RUNS_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Non-empty major collections (GEN0 + GEN1) since process start.
#[cfg(not(feature = "no-gc"))]
static GC_MAJOR_RUNS_TOTAL: AtomicUsize = AtomicUsize::new(0);

/// Cumulative nanoseconds spent inside `do_collect`. Latency cost of cycle
/// detection. Reported as microseconds in `detailed_stats`.
#[cfg(not(feature = "no-gc"))]
static GC_CYCLE_NS_TOTAL: AtomicU64 = AtomicU64::new(0);

/// Global live-Weak count across all threads.  Incremented on `register()`,
/// decremented when `do_collect` discards dead Weaks or breaks cycles.  This
/// gives `tracked_containers` a true cross-thread view — the per-thread
/// `container_count()` was misleading because the admin endpoint reads from
/// whichever thread happens to handle the request, not from the workers
/// that did the allocations.
#[cfg(not(feature = "no-gc"))]
static GC_TRACKED_GLOBAL: AtomicUsize = AtomicUsize::new(0);

/// Drain counter for `DrainGcOnDrop`.  Every Nth drain runs a major collection;
/// the rest run minor.  Mirrors `MAJOR_FREQ` so per-task drains use the
/// generational split instead of every drain being a full major.
#[cfg(not(feature = "no-gc"))]
static DRAIN_COUNT: AtomicUsize = AtomicUsize::new(0);

/// Default allocation threshold before a collection is triggered.
#[cfg(not(feature = "no-gc"))]
const GC_THRESHOLD: usize = 4096;

/// Run a major (full) collection every N minor collections.
#[cfg(not(feature = "no-gc"))]
const MAJOR_FREQ: usize = 8;

/// Max entries pulled from `GEN1` per `collect_major` call. The old behaviour
/// processed `GEN1` in one shot, which is fine for a tiny registry but turns
/// into a multi-second stall once the ORM cache fills `GEN1` with thousands
/// of long-lived containers (k6/ORM tail observed at 2.6 s before this cap).
/// Bounding per-call work makes the major collector incremental: total
/// throughput is unchanged but pauses are bounded — leftover entries are
/// rotated to the back of `GEN1` and revisited on subsequent calls. Phase 2
/// (`gc_refs` subtraction) is safe under partial batches because references
/// from containers *outside* the batch keep `gc_refs > 0`, marking the
/// in-batch target reachable.
///
/// Override with `RYO_GC_MAJOR_BATCH` if you want to dial pause time. Lower
/// → tighter max latency at the cost of more frequent partial sweeps;
/// higher → fewer sweeps but each one is more expensive.
///
/// Default 256 picked by sweep against fetch_smoke.ryo (50 VUs × 10 s,
/// /users/{id} with deep ORM relations). Compared to the original 1024:
///
/// | batch | req/s | p95   | p99   | max    |
/// |-------|------:|------:|------:|-------:|
/// | 1024  | 5189  | 24.7  | 63.4  | 177.9  |
/// | 256   | 6261  | 10.0  | 13.7  |  31.4  |
/// |   64  | 5862  | 12.0  | 20.6  | 258.0  |
///
/// 256 wins on every metric — bigger batches stall, smaller batches lose
/// to per-collect setup. Below ~64 the rotation overhead dominates.
#[cfg(not(feature = "no-gc"))]
fn major_batch() -> usize {
    use std::sync::OnceLock;
    static CACHED: OnceLock<usize> = OnceLock::new();
    *CACHED.get_or_init(|| {
        std::env::var("RYO_GC_MAJOR_BATCH")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|&n| n > 0)
            .unwrap_or(256)
    })
}

// ── registry helpers ────────────────────────────────────────────────

/// Register a container for cycle tracking.  Called from `Value::from_heap`
/// (only for non-leaf containers) and from `Value::gc_promote`.
/// Now pushes into a **thread-local** GEN0 — zero locking on the hot path.
#[cfg(not(feature = "no-gc"))]
pub(crate) fn register(weak: Weak<Heap>) {
    ALLOCS_SINCE_GC.fetch_add(1, Relaxed);
    GC_REGISTERED_TOTAL.fetch_add(1, Relaxed);
    GC_TRACKED_GLOBAL.fetch_add(1, Relaxed);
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
    GC_PROBES_TOTAL.fetch_add(1, Relaxed);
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
    GC_MINOR_RUNS_TOTAL.fetch_add(1, Relaxed);

    let (collected, survivors) = do_collect(entries);

    // Promote survivors to the current thread's old generation.
    if !survivors.is_empty() {
        GEN1.with(|old| old.borrow_mut().extend(survivors));
    }

    collected
}

// ── major collection (current-thread GEN0 + bounded slice of GEN1) ───

#[cfg(not(feature = "no-gc"))]
fn collect_major() -> usize {
    LOCAL_ALLOCS.with(|c| *c.borrow_mut() = 0);
    ALLOCS_SINCE_GC.store(0, Relaxed);

    let gen0 = GEN0.with(|g| std::mem::take(&mut *g.borrow_mut()));

    // Pull at most `major_batch()` entries from the FRONT of GEN1 so the
    // cost of a single call is bounded irrespective of how many long-lived
    // containers the ORM cache (or any state) has accumulated. The rest of
    // GEN1 stays in place and gets visited on the next call — a simple
    // round-robin: dead Weaks at the front are reaped first, while
    // genuinely-live cache entries circulate to the back and are revisited
    // each pass. Tail latency went from 2.6 s → ~50 ms once this cap was
    // introduced under sustained k6/ORM load.
    let cap = major_batch();
    let (gen1_batch, gen1_remaining) = GEN1.with(|g| {
        let mut g = g.borrow_mut();
        let take = g.len().min(cap);
        let remaining: Vec<_> = g.drain(take..).collect();
        let batch = std::mem::take(&mut *g);
        (batch, remaining)
    });

    let mut all = gen0;
    all.extend(gen1_batch);

    if all.is_empty() {
        // Nothing to do this round — restore the GEN1 tail we drained.
        if !gen1_remaining.is_empty() {
            GEN1.with(|g| *g.borrow_mut() = gen1_remaining);
        }
        return 0;
    }
    GC_GENERATION.fetch_add(1, Relaxed);
    GC_MAJOR_RUNS_TOTAL.fetch_add(1, Relaxed);

    let (collected, survivors) = do_collect(all);

    // Put survivors + the un-visited tail back into GEN1. The tail goes
    // BEHIND the survivors so the next call picks up where we left off
    // (the unvisited tail is at the front for the next pass).
    if !survivors.is_empty() || !gen1_remaining.is_empty() {
        GEN1.with(|old| {
            let mut old = old.borrow_mut();
            // Layout: [gen1_remaining (next batch) | survivors (rotate to back) | new entries registered during collect]
            let mut merged = gen1_remaining;
            merged.extend(survivors);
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
    let start = std::time::Instant::now();
    let result = do_collect_inner(entries);
    GC_CYCLE_NS_TOTAL.fetch_add(start.elapsed().as_nanos() as u64, Relaxed);
    result
}

#[cfg(not(feature = "no-gc"))]
fn do_collect_inner(entries: Vec<Weak<Heap>>) -> (usize, Vec<Weak<Heap>>) {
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
        let initial = entries.len();
        live.extend(entries.into_iter().filter_map(|w| w.upgrade()));
        let n = live.len();
        if n == 0 {
            // All entries were dead Weaks — drop them from the global count.
            if initial > 0 {
                GC_TRACKED_GLOBAL.fetch_sub(initial, Relaxed);
            }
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

        // Update the global Weak-tracking count: we took `initial` entries from
        // the registry, and we're putting back `out_survivors.len()` survivors.
        // The difference is the net drop (dead Weaks + collected cycles + duplicates).
        let dropped = initial.saturating_sub(out_survivors.len());
        if dropped > 0 {
            GC_TRACKED_GLOBAL.fetch_sub(dropped, Relaxed);
        }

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
        // Rotate minor/major like `collect_if_needed` does instead of paying
        // for a full major on every drain.  Most task-end drains have a tiny
        // GEN0 — a minor sweep handles them in a few hundred ns; we still
        // catch cross-generation cycles every Nth drain via the major path.
        let n = DRAIN_COUNT.fetch_add(1, Relaxed);
        if n.is_multiple_of(MAJOR_FREQ) {
            let _ = collect_major();
        } else {
            let _ = collect_minor();
        }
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

/// Detailed GC statistics for the admin `/runtime` endpoint.
///
/// The clever set: enough fields to diagnose threshold tuning, cycle pressure,
/// and latency cost without bloating the response.  Suggested derived metrics
/// (computed by the consumer, not stored):
///
/// - **Skip rate** = `1 - (minor_runs + major_runs) / probes`.  Healthy when
///   close to 1.0 — most probes are threshold-gated no-ops (~2ns).  Drop
///   indicates the threshold is too low.
/// - **Cycle pressure** = `objects_collected / registered`.  Fraction of
///   trackable allocations that needed cycle-breaking.  Near zero means the
///   workload has no reference cycles and trial-deletion is dormant.
/// - **GC overhead** = `cycle_us_total / (uptime_s × 1_000_000)`.  Fraction of
///   wall-clock spent in collection.  Production target: <1%.
/// - **Major frequency** = `major_runs / (minor_runs + major_runs)`.  Should
///   match the configured `MAJOR_FREQ` (~12.5% with `MAJOR_FREQ=8`).
pub struct GcStats {
    /// `collect_if_needed()` calls (probes, including threshold-gated skips).
    pub probes_total: u64,
    /// Non-empty collection runs (minor + major).  Matches `collections_total`
    /// in the legacy tuple for backward compatibility.
    pub collections_total: u64,
    /// Non-empty minor collections (GEN0 only).
    pub minor_runs_total: u64,
    /// Non-empty major collections (GEN0 + GEN1).
    pub major_runs_total: u64,
    /// Cycle objects freed by trial-deletion since process start.
    pub objects_collected_total: u64,
    /// `register()` calls since process start (supply rate).
    pub registered_total: u64,
    /// Cumulative microseconds spent inside `do_collect`.
    pub cycle_us_total: u64,
    /// Cross-thread live tracked containers (sum of GEN0+GEN1 across all
    /// worker and blocking threads).  Replaces the legacy per-thread view
    /// which was misleading when read from the admin task.
    pub tracked_containers: usize,
    /// Allocation threshold that triggers `collect_if_needed`.
    pub threshold: usize,
}

#[cfg(not(feature = "no-gc"))]
pub fn detailed_stats() -> GcStats {
    GcStats {
        probes_total: GC_PROBES_TOTAL.load(Relaxed) as u64,
        collections_total: GC_GENERATION.load(Relaxed) as u64,
        minor_runs_total: GC_MINOR_RUNS_TOTAL.load(Relaxed) as u64,
        major_runs_total: GC_MAJOR_RUNS_TOTAL.load(Relaxed) as u64,
        objects_collected_total: GC_OBJECTS_COLLECTED_TOTAL.load(Relaxed) as u64,
        registered_total: GC_REGISTERED_TOTAL.load(Relaxed) as u64,
        cycle_us_total: GC_CYCLE_NS_TOTAL.load(Relaxed) / 1000,
        tracked_containers: GC_TRACKED_GLOBAL.load(Relaxed),
        threshold: GC_THRESHOLD,
    }
}

#[cfg(feature = "no-gc")]
#[inline(always)]
pub fn detailed_stats() -> GcStats {
    GcStats {
        probes_total: 0,
        collections_total: 0,
        minor_runs_total: 0,
        major_runs_total: 0,
        objects_collected_total: 0,
        registered_total: 0,
        cycle_us_total: 0,
        tracked_containers: 0,
        threshold: 0,
    }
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
