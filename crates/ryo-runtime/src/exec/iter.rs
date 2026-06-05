use ryo_compiler::ast::*;
use ryo_value::control::RuntimeControl;
use ryo_value::env::Env;
use ryo_value::value::{LazyOp, Value};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};

// INSTRUMENTATION: aggregate per-call clone/body cost for `execute_parallel_io_adaptive`.
// Reset after each call's eprintln dump.
static PARALLEL_IO_CLONE_NS: AtomicU64 = AtomicU64::new(0);
static PARALLEL_IO_BODY_NS: AtomicU64 = AtomicU64::new(0);
static PARALLEL_IO_ITEMS: AtomicUsize = AtomicUsize::new(0);
// Time spent inside `execute_block_collecting_emits` itself (wraps the scoped impl).
// Includes await suspension time on inner statements.
static COLLECT_EMITS_NS: AtomicU64 = AtomicU64::new(0);
static COLLECT_EMITS_CALLS: AtomicUsize = AtomicUsize::new(0);

use super::{
    CallFrame, Executor, VarRef, send_fields_to_value, simd_memchr, truthy, with_worker_runtime,
};

/// Pipeline depth for I/O-bound parallel worker bodies — read from
/// `RYO_PIPELINE_DEPTH` once and cached. Clamped to [1, 64]. Default 8.
/// Used by `execute_parallel_stream` to size the per-worker
/// `FuturesUnordered` when the body contains a `database.X(...)` call.
fn pipeline_depth_from_env() -> usize {
    static CACHED: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    *CACHED.get_or_init(|| {
        std::env::var("RYO_PIPELINE_DEPTH")
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or(8)
            .clamp(1, 64)
    })
}

/// What the AIMD controller decided after observing one task completion.
/// The task acts on this when releasing its semaphore permit.
#[derive(Debug, Clone, Copy)]
enum AimdAction {
    /// Permit drops normally (`current_permits` unchanged).
    Idle,
    /// Permit drops AND we add one more — net effect: pool size grows by 1.
    Grow,
    /// Permit is forgotten — never returns to pool. Pool size shrinks by 1.
    Shrink,
}

/// Adaptive concurrency controller for the parallel-IO path. TCP-style
/// AIMD on observed per-item latency:
///
/// - **AI (additive increase):** when current latency is within 1.2× the EMA,
///   we have headroom. Grow `current_permits` by 1 on the next completion.
/// - **MD (multiplicative decrease):** when current latency is over 2.0× the
///   EMA, we are over-saturated. Cut `current_permits` in half. Half the
///   reduction lands immediately; the rest is paid down via `shrink_debt`
///   on subsequent completions.
/// - **Warmup:** during the first 20 samples we only update the EMA, never
///   AI/MD. Avoids bouncing on noisy initial measurements before the EMA
///   has stabilised.
///
/// Bounded above by `cap` (the user's `limit:` if explicit, else 1024), and
/// floored at 1. Lock contention is one short critical section per item.
struct AimdController {
    ema_ns: f64,
    sample_count: usize,
    current_permits: usize,
    cap: usize,
    /// Pending shrinks queued up by a recent MD. Each completed task pays
    /// one off until back to zero.
    shrink_debt: usize,
}

impl AimdController {
    fn new(initial: usize, cap: usize) -> Self {
        Self {
            ema_ns: 0.0,
            sample_count: 0,
            current_permits: initial,
            cap,
            shrink_debt: 0,
        }
    }

    fn record_completion(&mut self, latency: std::time::Duration) -> AimdAction {
        // EMA smoothing factor. 0.05 ≈ effective window of ~20 samples.
        const ALPHA: f64 = 0.05;
        // Don't adjust until we've seen this many samples — protects against
        // initial-call jitter from cold caches or warm-up.
        const WARMUP: usize = 20;
        // Below this multiplier of the EMA, we conclude there's room to grow.
        const GROW_THRESHOLD: f64 = 1.2;
        // Above this multiplier, we conclude we're saturated and back off.
        const SHRINK_THRESHOLD: f64 = 2.0;

        let latency_ns = latency.as_nanos() as f64;
        if self.sample_count == 0 {
            self.ema_ns = latency_ns;
        } else {
            self.ema_ns = (1.0 - ALPHA) * self.ema_ns + ALPHA * latency_ns;
        }
        self.sample_count += 1;

        // Pay down any pending shrinks first — pending MD takes priority
        // over any new AI decision based on this sample.
        if self.shrink_debt > 0 && self.current_permits > 1 {
            self.shrink_debt -= 1;
            self.current_permits -= 1;
            return AimdAction::Shrink;
        }

        if self.sample_count < WARMUP {
            return AimdAction::Idle;
        }

        if latency_ns > SHRINK_THRESHOLD * self.ema_ns && self.current_permits > 1 {
            // MD: halve, pay one off now, queue the rest.
            let target = (self.current_permits / 2).max(1);
            let diff = self.current_permits - target;
            if diff >= 1 {
                self.shrink_debt = diff - 1;
                self.current_permits -= 1;
                return AimdAction::Shrink;
            }
        }

        if latency_ns < GROW_THRESHOLD * self.ema_ns && self.current_permits < self.cap {
            self.current_permits += 1;
            return AimdAction::Grow;
        }

        AimdAction::Idle
    }
}

impl Executor {
    async fn execute_for_in_item(
        &mut self,
        var_slot: Option<u16>,
        var_name: &str,
        item: Value,
        index_slot: Option<u16>,
        index_name: Option<&str>,
        index: usize,
        body: &Block,
    ) -> Result<(), RuntimeControl> {
        let base = self.frames.last().map(|frame| frame.base);
        if let (Some(base), Some(slot)) = (base, var_slot)
            && (index_name.is_none() || index_slot.is_some())
        {
            let item_idx = base + slot as usize;
            if item_idx >= self.locals_slab.len() {
                self.locals_slab.resize(item_idx + 1, Value::null());
            }
            self.locals_slab[item_idx] = item;
            if let Some(index_slot) = index_slot {
                let index_idx = base + index_slot as usize;
                if index_idx >= self.locals_slab.len() {
                    self.locals_slab.resize(index_idx + 1, Value::null());
                }
                self.locals_slab[index_idx] = Value::number(index as f64);
            }
            return self.execute_block(body).await;
        }

        self.env.begin_scope();
        self.env.define(var_name.to_string(), item);
        if let Some(index_name) = index_name {
            self.env
                .define(index_name.to_string(), Value::number(index as f64));
        }
        let body_res = self.execute_block(body).await;
        self.env.end_scope();
        body_res
    }

    // ── parallel(source, limit?, keep_order?) { item => body } ─────────────

    /// Execute a `parallel(source, ...) { item => body }` statement.
    ///
    /// Spawns up to `limit` concurrent worker threads (via `spawn_blocking`), each
    /// running `body` with `param` bound to one item from `source`.  Workers may
    /// call `emit` zero or more times; all emitted values are collected.
    ///
    /// When `keep_order` is **true** (the default) the collected values are sorted
    /// by source-item index so the output order matches the input order.
    /// When `keep_order` is **false** values arrive in completion order (fastest-first).
    ///
    /// The result is stored as a `Value::LazyStream` wrapping a plain list so that
    /// callers can pipe it through `json()` and receive a chunked HTTP response.
    pub(super) async fn execute_parallel_stream(
        &mut self,
        source: &Expr,
        limit: Option<&Expr>,
        keep_order: bool,
        param: &str,
        body: &Block,
    ) -> Result<Value, RuntimeControl> {
        // ── 1. Materialise source ──────────────────────────────────────────
        let source_val = self.eval_expr(source).await?;
        let items: Vec<Value> = if let Some(list) = source_val.as_list() {
            list.clone()
        } else if source_val.as_stream().is_some() || source_val.as_lazy_stream().is_some() {
            let mut collected = Vec::new();
            let mut produced = 0usize;
            self.for_each_iterable_item_with_ops(
                &source_val,
                &[],
                None,
                &mut produced,
                &mut |_, v| {
                    collected.push(v);
                    Ok(())
                },
            )
            .await?;
            collected
        } else {
            return Err(RuntimeControl::Error(
                "parallel() source must be a list or stream".into(),
            ));
        };

        if items.is_empty() {
            return Ok(Value::list(vec![]));
        }

        // ── 2. Evaluate concurrency limit ──────────────────────────────────
        // `limit_explicit` lets the adaptive path treat `limit:` as a CEILING
        // when the user passed one, and use a large default ceiling (1024)
        // when they didn't — so the runtime is free to find the operating
        // point on its own.
        let limit_explicit = limit.is_some();
        let concurrency: usize = if let Some(limit_expr) = limit {
            let lv = self.eval_expr(limit_expr).await?;
            lv.as_number()
                .map(|n| (n as usize).max(1))
                .unwrap_or_else(|| {
                    std::thread::available_parallelism()
                        .map(|n| n.get())
                        .unwrap_or(4)
                })
        } else {
            std::thread::available_parallelism()
                .map(|n| n.get())
                .unwrap_or(4)
        }
        .min(items.len());

        // Early branch: I/O-bound bodies (a `database.X(...)` call appears in
        // the body) take the new adaptive multi-thread async path. It uses
        // `tokio::spawn` per item with a semaphore-bounded in-flight count
        // — no `spawn_blocking`, no per-worker OS thread, no two-knob model.
        // Detach mode keeps the existing fire-and-forget spawn_blocking path.
        if !block_emits(body) {
            // Falls through to existing spawn_blocking path: detach handling
            // is identical to today.
        } else if block_contains_db_call(body) {
            let discard_emits = block_only_emits_literal_null(body);
            return self
                .execute_parallel_io_adaptive(
                    items,
                    concurrency,
                    limit_explicit,
                    keep_order,
                    param,
                    body,
                    discard_emits,
                )
                .await;
        }

        // ── 3. Prepare shared state ────────────────────────────────────────
        let n = items.len();
        let items = Arc::new(items);
        let next_index = Arc::new(AtomicUsize::new(0));
        #[allow(clippy::type_complexity)]
        let all_results: Arc<std::sync::Mutex<Vec<(usize, Vec<Value>)>>> =
            Arc::new(std::sync::Mutex::new(Vec::with_capacity(n)));
        let first_error: Arc<std::sync::Mutex<Option<RuntimeControl>>> =
            Arc::new(std::sync::Mutex::new(None));
        let has_error = Arc::new(AtomicBool::new(false));

        // ── 4. Snapshot executor state ONCE; share via Arc ─────────────────
        // One Arc-wrapped snapshot; each worker clones from it cheaply.
        let shared_env = Arc::new(self.env.clone());
        let shared_locals = Arc::new(self.locals_slab.clone());
        let shared_frames = Arc::new(self.frames.clone());
        let funcs = self.funcs.clone();
        let res = self.resolutions.clone();
        let call_res = self.call_resolutions.clone();
        let body_arc = Arc::new(body.clone());
        let param_owned: Arc<str> = Arc::from(param);
        // Snapshot JIT cache so each worker can re-install JIT pointers
        // without paying the compile cost. Without this, child executors
        // run pure interpreter even though the parent had JIT installed.
        let jit_cache_snapshot = self.jit_cache.clone();
        // Phase 2: propagate the query_id resolutions to worker children so
        // their `database.X(literal)` calls can use the compiled cache path.
        // `Option<Arc<...>>` clone is a single refcount bump.
        let query_resolutions_snapshot = self.query_resolutions.clone();

        // A stream whose body never emits has nothing to collect. The resolver
        // guarantees such a stream is always discarded (a bare statement), so it
        // is fire-and-forget: spawn the workers and return immediately without
        // awaiting them, instead of blocking the handler until every worker
        // finishes. `block_emits` is the same predicate the resolver uses, so the
        // two stay in lock-step.
        let detach = !block_emits(body);

        // Await-discard mode: the body emits, but every reachable emit is the
        // literal `emit null`. The resolver permits this pattern as a bare
        // statement; here we honour it by awaiting every worker (so callers
        // see side-effects completed) while skipping per-emit pushes, the
        // per-worker aggregation push, and the final sort/collect. Same
        // predicate as the resolver — they must agree.
        let discard_emits = !detach && block_only_emits_literal_null(body);

        // Phase 5 of the DB plan: pipelined mode. When the body contains at
        // least one `database.X(...)` call, the worker keeps multiple body
        // futures in flight via `FuturesUnordered`. Each future awaits its
        // DB call(s) independently, and tokio_postgres pipelines concurrent
        // `client.query` futures on a single connection — so the worker's
        // PG socket is never idle waiting for a round-trip. Pure-CPU bodies
        // (no DB calls) stay on the one-item-at-a-time serial loop, where
        // the existing Phase 0 hoist applies.
        //
        // Detach mode skips pipelining: detached workers are fire-and-
        // forget and never collect emits, so the throughput model is
        // already "no waiting" — adding an extra scheduler layer would
        // only add cost.
        let pipeline_eligible = !detach && block_contains_db_call(body);
        // Bounded depth. Per-worker memory grows linearly with K (K live
        // child Executors and their env clones), while wire-level pipelining
        // saturates fast — PG processes pipelined queries on each connection
        // serially, so past the per-connection ceiling the extra futures
        // just queue. Default 8 keeps the connection busy for a typical
        // 0.5 ms RTT + ~3 ms exec query without ballooning RSS.
        //
        // `RYO_PIPELINE_DEPTH` overrides the default; clamped to [1, 64].
        // At 1, pipelining is effectively disabled — bodies serialize per
        // worker, same shape as pre-Phase-5. At higher values, more wire
        // queue depth; useful when each worker has many DB-bound items and
        // PG is happy to process more in flight on the same connection.
        // Orthogonal to `limit:` (which controls connection count). Total
        // in-flight = limit × PIPELINE_DEPTH.
        let pipeline_depth = pipeline_depth_from_env();

        // ── 5. Spawn a fixed blocking worker pool ──────────────────────────
        //
        // `parallel(source) { ... }` is intended for blocking/CPU-heavy work
        // such as file partitions and byte parsing. Running those bodies as
        // green Tokio tasks serializes them on current-thread server workers.
        // Use exactly `limit` blocking workers; each worker pulls the next item
        // from an atomic cursor. This avoids one Tokio blocking job per item and
        // makes `limit:` the actual worker count for large partition lists.
        let mut handles = Vec::with_capacity(concurrency);

        for _ in 0..concurrency {
            let items = Arc::clone(&items);
            let next_index = Arc::clone(&next_index);
            let all_results = Arc::clone(&all_results);
            let first_error = Arc::clone(&first_error);
            let has_error = Arc::clone(&has_error);
            let funcs = funcs.clone();
            let res = res.clone();
            let call_res = call_res.clone();
            let shared_env = Arc::clone(&shared_env);
            let shared_locals = Arc::clone(&shared_locals);
            let shared_frames = Arc::clone(&shared_frames);
            let body = Arc::clone(&body_arc);
            let param_name = Arc::clone(&param_owned);
            let jit_cache = jit_cache_snapshot.clone();
            let query_resolutions = query_resolutions_snapshot.clone();

            let jh = tokio::task::spawn_blocking(move || {
                if pipeline_eligible {
                    // ── Pipelined mode (Phase 5) ────────────────────────
                    // Block on an async driver that runs up to pipeline_depth
                    // body futures concurrently on the worker's local Tokio
                    // runtime. Each future owns its own child Executor (env
                    // mutation precludes sharing one `&mut`), so memory
                    // grows by K small Vec clones instead of one — fine for
                    // K=8. Pipelining of the underlying `client.query`
                    // futures happens automatically inside tokio_postgres.
                    with_worker_runtime(|rt| {
                        rt.block_on(async {
                            use futures::stream::StreamExt;
                            let mut in_flight: futures::stream::FuturesUnordered<
                                std::pin::Pin<
                                    Box<dyn std::future::Future<Output = (
                                        usize,
                                        Result<(), RuntimeControl>,
                                        Vec<Value>,
                                    )>>,
                                >,
                            > = futures::stream::FuturesUnordered::new();

                            // Prime the pipeline: spawn the first up-to-K
                            // body futures. Each future is owned by the
                            // FuturesUnordered set and polled to completion.
                            let pump_one = |in_flight: &mut futures::stream::FuturesUnordered<
                                std::pin::Pin<
                                    Box<dyn std::future::Future<Output = (
                                        usize,
                                        Result<(), RuntimeControl>,
                                        Vec<Value>,
                                    )>>,
                                >,
                            >| -> bool {
                                if has_error.load(Ordering::Relaxed) {
                                    return false;
                                }
                                let idx = next_index.fetch_add(1, Ordering::Relaxed);
                                let Some(item) = items.get(idx).cloned() else {
                                    return false;
                                };
                                let funcs = funcs.clone();
                                let res = res.clone();
                                let call_res = call_res.clone();
                                let shared_env = Arc::clone(&shared_env);
                                let shared_locals = Arc::clone(&shared_locals);
                                let shared_frames = Arc::clone(&shared_frames);
                                let body = Arc::clone(&body);
                                let param_name = Arc::clone(&param_name);
                                let jit_cache_for_fut = jit_cache.clone();
                                let query_resolutions_for_fut = query_resolutions.clone();
                                in_flight.push(Box::pin(async move {
                                    let mut child =
                                        Executor::new_fast(funcs, res, call_res);
                                    if let Some(ref cache) = jit_cache_for_fut {
                                        child.install_jit_arc(cache.clone());
                                    }
                                    if let Some(qr) = query_resolutions_for_fut {
                                        child.set_query_resolutions(qr);
                                    }
                                    child.parallel_discard_emits = discard_emits;
                                    child.env = (*shared_env).clone();
                                    child.locals_slab = (*shared_locals).clone();
                                    child.frames = (*shared_frames).clone();
                                    child.env.define(param_name.to_string(), item);
                                    let mut emitted: Vec<Value> = Vec::new();
                                    let result = child
                                        .execute_block_collecting_emits(&body, &mut emitted)
                                        .await;
                                    (idx, result, emitted)
                                }));
                                true
                            };

                            for _ in 0..pipeline_depth {
                                if !pump_one(&mut in_flight) {
                                    break;
                                }
                            }

                            while let Some((idx, result, emitted)) = in_flight.next().await {
                                match result {
                                    Ok(())
                                    | Err(RuntimeControl::Return(_))
                                    | Err(RuntimeControl::Break) => {
                                        if !discard_emits {
                                            all_results
                                                .lock()
                                                .unwrap()
                                                .push((idx, emitted));
                                        }
                                    }
                                    Err(e) => {
                                        let mut guard = first_error.lock().unwrap();
                                        if guard.is_none() {
                                            *guard = Some(e);
                                        }
                                        has_error.store(true, Ordering::Relaxed);
                                        // Drop in-flight without awaiting:
                                        // the worker is tearing down anyway.
                                        break;
                                    }
                                }
                                ryo_value::gc::collect_if_needed();
                                pump_one(&mut in_flight);
                            }
                        });
                    });
                    ryo_value::gc::collect_cycles();
                    return;
                }

                // ── Serial mode (CPU-bound bodies; pre-Phase-5 path) ────
                // Build the child Executor ONCE per worker, not per item. Per-item
                // we only refresh the snapshot-derived state (env/locals/frames +
                // the loop param). What this saves is small per item (~1–2 µs of
                // Vec/HashMap init from `new_fast` + an `Arc` clone for the JIT
                // cache), but it compounds with item count and — more importantly —
                // keeps `db_plan_cache` warm across items: the second through Nth
                // item on this worker skip `build_database_plan` entirely.
                //
                // Locals/frames are still re-cloned per item: a body that errors
                // mid-execution may leave the slab in a non-truncated state, and
                // the snapshot is the only known-good baseline. The `Vec` clones
                // are cheap (the snapshot lives behind `Arc`, so deref + memcpy)
                // and dominate nothing in practice.
                let mut child =
                    Executor::new_fast(funcs, res, call_res);
                if let Some(ref cache) = jit_cache {
                    child.install_jit_arc(cache.clone());
                }
                if let Some(qr) = query_resolutions {
                    child.set_query_resolutions(qr);
                }
                child.parallel_discard_emits = discard_emits;

                while !has_error.load(Ordering::Relaxed) {
                    let idx = next_index.fetch_add(1, Ordering::Relaxed);
                    let Some(item) = items.get(idx).cloned() else {
                        break;
                    };

                    // Reset per-item state from the shared snapshot (cheap: Vec
                    // clone from Arc deref). `db_plan_cache` is intentionally
                    // NOT cleared — plans are keyed by call_id and stable across
                    // items in the same body.
                    child.env = (*shared_env).clone();
                    child.locals_slab = (*shared_locals).clone();
                    child.frames = (*shared_frames).clone();
                    child.env.define(param_name.to_string(), item);

                    let mut emitted: Vec<Value> = Vec::new();
                    let result = with_worker_runtime(|rt| {
                        rt.block_on(child.execute_block_collecting_emits(&body, &mut emitted))
                    });

                    match result {
                        Ok(()) | Err(RuntimeControl::Return(_)) | Err(RuntimeControl::Break) => {
                            if !discard_emits {
                                all_results.lock().unwrap().push((idx, emitted));
                            }
                        }
                        Err(e) => {
                            let mut guard = first_error.lock().unwrap();
                            if guard.is_none() {
                                *guard = Some(e);
                            }
                            has_error.store(true, Ordering::Relaxed);
                            break;
                        }
                    }

                    // Prune this worker's thread-local GC registry. `spawn_blocking`
                    // threads are pooled and reused, so their GEN0/GEN1 (which every
                    // allocated container registers into) grow unbounded otherwise:
                    // `collect_if_needed` runs only on the request/dispatch thread,
                    // never here. Without this, parallel-allocated containers pin
                    // their Arc backing blocks forever (the parallel+ORM RSS leak).
                    ryo_value::gc::collect_if_needed();
                }
                // Final drain before the pooled thread parks, so a sub-threshold
                // last batch doesn't leave its registry uncollected until reuse.
                ryo_value::gc::collect_cycles();
            });
            handles.push(jh);
        }

        // ── 5b. Fire-and-forget: don't await detached workers ──────────────
        // Dropping the `spawn_blocking` JoinHandles does NOT cancel the tasks —
        // they run to completion in the background on the blocking pool. Workers
        // capture only Arc snapshots (env/locals/frames/funcs), so they are safe
        // after this handler returns and the executor is reused. Errors in a
        // detached worker are intentionally not propagated (the response is
        // already produced); the body never emits, so there is nothing to
        // collect. Each worker still prunes its own GC registry (see the loop).
        if detach {
            drop(handles);
            return Ok(Value::list(vec![]));
        }

        // ── 6. Wait for all tasks ──────────────────────────────────────────
        for jh in handles {
            jh.await
                .map_err(|e| RuntimeControl::Error(format!("parallel worker panicked: {}", e)))?;
        }

        // ── 7. Propagate first error ───────────────────────────────────────
        {
            let mut guard = first_error.lock().unwrap();
            if let Some(e) = guard.take() {
                return Err(e);
            }
        }

        // Await-discard: nothing to aggregate or sort — every emit was
        // intentionally dropped at the worker. Return an empty list as the
        // unit value for callers that pipe the result.
        if discard_emits {
            return Ok(Value::list(vec![]));
        }

        // ── 8. Collect and order results ───────────────────────────────────
        let mut raw = Arc::try_unwrap(all_results)
            .unwrap_or_else(|arc| std::sync::Mutex::new(arc.lock().unwrap().drain(..).collect()))
            .into_inner()
            .unwrap();

        if keep_order {
            raw.sort_unstable_by_key(|(idx, _)| *idx);
        }

        let collected: Vec<Value> = raw.into_iter().flat_map(|(_, vals)| vals).collect();

        // ── 9. Return collected list ───────────────────────────────────────
        Ok(Value::list(collected))
    }

    /// Adaptive I/O-bound parallel path. Step A of the "no-knob" model:
    ///
    /// - One `tokio::spawn` per item on the current multi-thread runtime —
    ///   no `spawn_blocking`, no per-worker OS thread. Each task is a
    ///   ~hundred-byte future, not 8 MB of thread stack.
    /// - In-flight count bounded by a `tokio::sync::Semaphore`. Fixed at 8
    ///   for Step A (with `limit:` as a hard cap when explicit); Step B will
    ///   make the size adaptive via AIMD on observed per-item latency.
    /// - Per-Tokio-worker PG connection (existing `TL_PG_CLIENTS`) — tasks
    ///   work-steal across cores; whichever worker thread runs a task uses
    ///   its local connection. Total connections ≈ Tokio worker count
    ///   (typically `cores`).
    /// - Items pulled by spawning order; results aggregated by `idx` and
    ///   sorted only if `keep_order`. No `next_index` atomic — the for loop
    ///   feeds tasks naturally.
    ///
    /// Detach is handled on the existing path (caller branches before us).
    /// `discard_emits` is honoured: the per-item `emitted` Vec stays empty
    /// because `parallel_discard_emits` short-circuits the emit push inside
    /// `execute_block_collecting_emits`.
    #[allow(clippy::too_many_arguments)]
    async fn execute_parallel_io_adaptive(
        &mut self,
        items: Vec<Value>,
        concurrency: usize,
        limit_explicit: bool,
        keep_order: bool,
        param: &str,
        body: &Block,
        discard_emits: bool,
    ) -> Result<Value, RuntimeControl> {
        use futures::FutureExt;
        use futures::stream::StreamExt;
        use tokio::sync::Semaphore;
        use tokio::task::JoinHandle;

        // Permit ceiling: user-set `limit:` becomes the hard cap (their
        // answer to "I know my resource budget"); otherwise default 1024,
        // well above any single-machine PG ceiling. AIMD in Step B will
        // grow the actual semaphore size up to this ceiling.
        let cap = if limit_explicit { concurrency } else { 1024 };
        // Initial permit count — Step B starts at 8 (user-chosen default)
        // and lets AIMD grow up to `cap` or shrink down to 1 based on the
        // observed latency curve.
        let initial = 8.min(cap);

        let semaphore = Arc::new(Semaphore::new(initial));
        let controller = Arc::new(std::sync::Mutex::new(AimdController::new(initial, cap)));

        // Snapshot what every spawned task needs. All cheap Arc clones —
        // the underlying buffers stay shared.
        let funcs = self.funcs.clone();
        let res = self.resolutions.clone();
        let call_res = self.call_resolutions.clone();
        let shared_env = Arc::new(self.env.clone());
        let shared_locals = Arc::new(self.locals_slab.clone());
        let shared_frames = Arc::new(self.frames.clone());
        let body_arc = Arc::new(body.clone());
        let param_owned: Arc<str> = Arc::from(param);
        let jit_cache_snapshot = self.jit_cache.clone();
        let query_resolutions_snapshot = self.query_resolutions.clone();

        type TaskResult = (usize, Result<(), RuntimeControl>, Vec<Value>);
        let mut handles: futures::stream::FuturesUnordered<JoinHandle<TaskResult>> =
            futures::stream::FuturesUnordered::new();
        let mut all_results: Vec<(usize, Vec<Value>)> = if discard_emits {
            Vec::new()
        } else {
            Vec::with_capacity(items.len())
        };
        let mut first_error: Option<RuntimeControl> = None;

        // Spawn one task per item. Backpressure: the semaphore's permit
        // count caps in-flight tasks. When at the cap, `acquire_owned()`
        // awaits — the loop yields, completed tasks finish, permits drop,
        // a new permit becomes available. No bounded queue needed.
        for (idx, item) in items.into_iter().enumerate() {
            // Opportunistic drain of completed tasks without awaiting,
            // so we can detect errors without spawning the whole list.
            while let Some(joined) = handles.next().now_or_never().flatten() {
                Self::handle_io_task_result(
                    joined,
                    discard_emits,
                    &mut all_results,
                    &mut first_error,
                )?;
                if first_error.is_some() {
                    break;
                }
            }
            if first_error.is_some() {
                break;
            }

            let permit = match semaphore.clone().acquire_owned().await {
                Ok(p) => p,
                Err(_) => break,
            };

            let funcs = funcs.clone();
            let res = res.clone();
            let call_res = call_res.clone();
            let shared_env = Arc::clone(&shared_env);
            let shared_locals = Arc::clone(&shared_locals);
            let shared_frames = Arc::clone(&shared_frames);
            let body = Arc::clone(&body_arc);
            let param_name = Arc::clone(&param_owned);
            let jit_cache = jit_cache_snapshot.clone();
            let query_resolutions = query_resolutions_snapshot.clone();
            let controller_for_task = controller.clone();
            let semaphore_for_task = semaphore.clone();

            handles.push(tokio::spawn(async move {
                let task_start = std::time::Instant::now();

                let mut child = Executor::new_fast(funcs, res, call_res);
                if let Some(ref cache) = jit_cache {
                    child.install_jit_arc(cache.clone());
                }
                if let Some(qr) = query_resolutions {
                    child.set_query_resolutions(qr);
                }
                child.parallel_discard_emits = discard_emits;
                // INSTRUMENTATION: time the three clones.
                let clone_start = std::time::Instant::now();
                child.env = (*shared_env).clone();
                child.locals_slab = (*shared_locals).clone();
                child.frames = (*shared_frames).clone();
                child.env.define(param_name.to_string(), item);
                PARALLEL_IO_CLONE_NS
                    .fetch_add(clone_start.elapsed().as_nanos() as u64, Ordering::Relaxed);

                let body_start = std::time::Instant::now();
                let mut emitted: Vec<Value> = Vec::new();
                let result = child
                    .execute_block_collecting_emits(&body, &mut emitted)
                    .await;
                PARALLEL_IO_BODY_NS
                    .fetch_add(body_start.elapsed().as_nanos() as u64, Ordering::Relaxed);
                PARALLEL_IO_ITEMS.fetch_add(1, Ordering::Relaxed);
                ryo_value::gc::collect_if_needed();

                // AIMD: hand the controller this task's latency, act on its
                // decision before the permit drops. `Shrink` forgets the
                // permit (pool shrinks by 1). `Grow` lets the permit drop
                // normally AND adds one extra permit. `Idle` does nothing
                // special — permit drops, pool size unchanged.
                let action = controller_for_task
                    .lock()
                    .unwrap()
                    .record_completion(task_start.elapsed());
                match action {
                    AimdAction::Shrink => permit.forget(),
                    AimdAction::Grow => {
                        drop(permit);
                        semaphore_for_task.add_permits(1);
                    }
                    AimdAction::Idle => drop(permit),
                }

                (idx, result, emitted)
            }));
        }

        // Drain remaining in-flight tasks. Each carries its own permit,
        // released on task completion — the semaphore self-cleans.
        while let Some(joined) = handles.next().await {
            Self::handle_io_task_result(
                joined,
                discard_emits,
                &mut all_results,
                &mut first_error,
            )?;
        }

        // INSTRUMENTATION: dump per-item timing breakdown for this call.
        {
            let n = PARALLEL_IO_ITEMS.swap(0, Ordering::Relaxed);
            let clone = PARALLEL_IO_CLONE_NS.swap(0, Ordering::Relaxed);
            let body = PARALLEL_IO_BODY_NS.swap(0, Ordering::Relaxed);
            let ce_n = COLLECT_EMITS_CALLS.swap(0, Ordering::Relaxed);
            let ce_ns = COLLECT_EMITS_NS.swap(0, Ordering::Relaxed);
            if n > 0 {
                let denom = (clone + body).max(1);
                eprintln!(
                    "[parallel_io] items={n} clone_avg={}ns body_avg={}ns clone_pct={:.3}%",
                    clone / n as u64,
                    body / n as u64,
                    100.0 * clone as f64 / denom as f64
                );
                if ce_n > 0 {
                    let wrapper_overhead =
                        body.saturating_sub(ce_ns).checked_div(n as u64).unwrap_or(0);
                    eprintln!(
                        "[collect_emits] calls={ce_n} wall_avg={}ns body-collect_avg={}ns",
                        ce_ns / ce_n as u64,
                        wrapper_overhead
                    );
                }
            }
        }

        if let Some(e) = first_error {
            return Err(e);
        }
        if discard_emits {
            return Ok(Value::list(vec![]));
        }

        if keep_order {
            all_results.sort_unstable_by_key(|(idx, _)| *idx);
        }
        let collected: Vec<Value> = all_results.into_iter().flat_map(|(_, v)| v).collect();
        Ok(Value::list(collected))
    }

    /// Match a single completed parallel-IO task's `JoinHandle` result into
    /// the success/error channels. Pulled into a helper to avoid duplicating
    /// the `match` in both the spawn-time drain and the final-drain loop.
    fn handle_io_task_result(
        joined: Result<(usize, Result<(), RuntimeControl>, Vec<Value>), tokio::task::JoinError>,
        discard_emits: bool,
        all_results: &mut Vec<(usize, Vec<Value>)>,
        first_error: &mut Option<RuntimeControl>,
    ) -> Result<(), RuntimeControl> {
        let (idx, result, emitted) = joined.map_err(|e| {
            RuntimeControl::Error(format!("parallel task panicked: {}", e))
        })?;
        match result {
            Ok(()) | Err(RuntimeControl::Return(_)) | Err(RuntimeControl::Break) => {
                if !discard_emits {
                    all_results.push((idx, emitted));
                }
            }
            Err(e) => {
                if first_error.is_none() {
                    *first_error = Some(e);
                }
            }
        }
        Ok(())
    }

    /// Execute `block`, collecting all `emit` values into `emitted`.
    ///
    /// Unlike the normal executor, this method does **not** propagate
    /// `RuntimeControl::Emit` upward — it intercepts every emit (at any nesting
    /// level that bubbles up) and appends the value to `emitted`, then continues
    /// executing the next top-level statement in the block.
    ///
    /// A `return` or `break` statement causes this block to stop cleanly
    /// (returning `Ok(())`).  Any other error propagates normally.
    pub async fn execute_block_collecting_emits(
        &mut self,
        block: &Block,
        emitted: &mut Vec<Value>,
    ) -> Result<(), RuntimeControl> {
        // INSTRUMENTATION: total wall (including inner awaits) per call.
        let _entry = std::time::Instant::now();
        let out = match self
            .execute_block_collecting_emits_scoped(block, emitted)
            .await
        {
            Ok(()) | Err(RuntimeControl::Return(_)) | Err(RuntimeControl::Break) => Ok(()),
            Err(e) => Err(e),
        };
        COLLECT_EMITS_NS.fetch_add(_entry.elapsed().as_nanos() as u64, Ordering::Relaxed);
        COLLECT_EMITS_CALLS.fetch_add(1, Ordering::Relaxed);
        out
    }

    async fn execute_block_collecting_emits_scoped(
        &mut self,
        block: &Block,
        emitted: &mut Vec<Value>,
    ) -> Result<(), RuntimeControl> {
        self.env.begin_scope();
        for stmt in &block.stmts {
            let result = self.execute_stmt_collecting_emits(stmt, emitted).await;
            match result {
                Ok(()) => {}
                // Emit bubbled up from a nested context (e.g. inside a catch block);
                // collect and treat as "stop this item" — the item has communicated
                // its result via emit and control returns to the parallel scheduler.
                Err(RuntimeControl::Emit(v)) => {
                    emitted.push(v);
                    self.env.end_scope();
                    return Err(RuntimeControl::Return(Value::null()));
                }
                Err(e) => {
                    self.env.end_scope();
                    return Err(e);
                }
            }
        }
        self.env.end_scope();
        Ok(())
    }

    /// Execute a single statement for `execute_block_collecting_emits`, intercepting
    /// top-level `Stmt::Emit` and recursing into control-flow blocks.
    #[async_recursion::async_recursion]
    async fn execute_stmt_collecting_emits(
        &mut self,
        stmt: &Stmt,
        emitted: &mut Vec<Value>,
    ) -> Result<(), RuntimeControl> {
        match stmt {
            // Directly emit a value — do NOT propagate as an error.
            Stmt::Emit { value, .. } => {
                // Await-discard mode (parallel worker, `emit null`-only body):
                // the resolver has proven every reachable emit is the literal
                // `null`, so there is nothing to evaluate and nothing to keep.
                // Skipping both kills the per-item Value churn and the Vec
                // growth — the whole point of the escape hatch.
                if self.parallel_discard_emits {
                    return Ok(());
                }
                let v = match self.eval_simple(value) {
                    Some(v) => v,
                    None => self.eval_expr(value).await?,
                };
                emitted.push(v);
                Ok(())
            }

            // Recurse into control-flow blocks so inner emits are also captured.
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = match self.eval_simple(cond) {
                    Some(v) => v,
                    None => self.eval_expr(cond).await?,
                };
                if truthy(&c) {
                    self.execute_block_collecting_emits_scoped(then_, emitted)
                        .await
                } else if let Some(e) = else_ {
                    self.execute_block_collecting_emits_scoped(e, emitted).await
                } else {
                    Ok(())
                }
            }

            Stmt::While { cond, body, .. } => loop {
                let c = match self.eval_simple(cond) {
                    Some(v) => v,
                    None => self.eval_expr(cond).await?,
                };
                if !truthy(&c) {
                    break Ok(());
                }
                match self
                    .execute_block_collecting_emits_scoped(body, emitted)
                    .await
                {
                    Ok(()) => {}
                    Err(RuntimeControl::Break) => break Ok(()),
                    Err(RuntimeControl::Continue) => continue,
                    Err(e) => break Err(e),
                }
            },

            Stmt::Loop { body, .. } => loop {
                match self
                    .execute_block_collecting_emits_scoped(body, emitted)
                    .await
                {
                    Ok(()) => {}
                    Err(RuntimeControl::Break) => break Ok(()),
                    Err(RuntimeControl::Continue) => continue,
                    Err(e) => break Err(e),
                }
            },

            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                let iter_val = match self.eval_simple(iterable) {
                    Some(v) => v,
                    None => self.eval_expr(iterable).await?,
                };
                let items = self.materialize_for_in_items(iter_val).await?;
                let var_name = match &variable.kind {
                    ExprKind::Ident(n) => n.clone(),
                    _ => "_".to_string(),
                };
                let index_name = index_variable.as_ref().and_then(|expr| match &expr.kind {
                    ExprKind::Ident(n) => Some(n.clone()),
                    _ => None,
                });
                for (index, item) in items.into_iter().enumerate() {
                    self.env.begin_scope();
                    self.env.define(var_name.clone(), item);
                    if let Some(index_name) = &index_name {
                        self.env
                            .define(index_name.clone(), Value::number(index as f64));
                    }
                    let res = self
                        .execute_block_collecting_emits_scoped(body, emitted)
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Break) => break,
                        Err(RuntimeControl::Continue) => continue,
                        Err(e) => return Err(e),
                    }
                }
                Ok(())
            }

            Stmt::Block(inner) => {
                self.execute_block_collecting_emits_scoped(inner, emitted)
                    .await
            }

            // For all other statements (let, assign, expr, etc.) run normally.
            // If an Emit bubbles up (e.g. from inside a `catch` handler), collect
            // it and stop this item cleanly.
            other => match self.execute_stmt(other).await {
                Ok(()) => Ok(()),
                Err(RuntimeControl::Emit(v)) => {
                    emitted.push(v);
                    Err(RuntimeControl::Return(Value::null()))
                }
                Err(e) => Err(e),
            },
        }
    }

    pub(super) async fn execute_for_in(
        &mut self,
        variable: &Expr,
        index_variable: Option<&Expr>,
        iterable: &Expr,
        body: &Block,
    ) -> Result<(), RuntimeControl> {
        let name = match &variable.kind {
            ExprKind::Ident(name) => name.clone(),
            _ => {
                return Err(RuntimeControl::Error(
                    "For-in loop variable must be an identifier".into(),
                ));
            }
        };
        let index_name = match index_variable {
            Some(index_variable) => match &index_variable.kind {
                ExprKind::Ident(name) => Some(name.clone()),
                _ => None,
            },
            None => None,
        };

        let var_slot: Option<u16> = {
            let vid = variable.id.0 as usize;
            if vid < self.resolutions.len() {
                if let Some(VarRef::Local(slot)) = self.resolutions[vid] {
                    Some(slot)
                } else {
                    None
                }
            } else {
                None
            }
        };
        let index_slot: Option<u16> = index_variable.and_then(|index_variable| {
            let vid = index_variable.id.0 as usize;
            if vid < self.resolutions.len()
                && let Some(VarRef::Local(slot)) = self.resolutions[vid]
            {
                Some(slot)
            } else {
                None
            }
        });

        // ── SSE event-bus streaming: `for event in events { ... }` ──
        // When in SSE mode and iterating over the `events` variable,
        // pull events one-at-a-time from the event bus subscription channel.
        let is_events_ident = matches!(&iterable.kind, ExprKind::Ident(n) if n == "events");
        if is_events_ident && self.sse_event_rx.is_some() {
            // Take the receiver out of the RefCell so we can await on it.
            let mut rx = self
                .sse_event_rx
                .as_ref()
                .unwrap()
                .borrow_mut()
                .take()
                .ok_or_else(|| {
                    RuntimeControl::Error("SSE events receiver already consumed".into())
                })?;

            let mut event_index = 0usize;
            loop {
                // Drive the cycle collector before parking on the next event.
                // `for event in events {}` is an unbounded SSE bus loop on a
                // thread that never reaches HTTP dispatch; without this the
                // per-event container backing blocks leak (RSS plateau).
                ryo_value::gc::collect_if_needed();
                // Await the next event from the bus subscription.
                let ev = rx.recv().await;
                let Some(pending) = ev else {
                    // Channel closed — event source ended.
                    break;
                };

                // Convert PendingEvent fields to a Value map.
                let event_val = send_fields_to_value(&pending.fields);
                let item_index = event_index;
                event_index += 1;

                match self
                    .execute_for_in_item(
                        var_slot,
                        &name,
                        event_val,
                        index_slot,
                        index_name.as_deref(),
                        item_index,
                        body,
                    )
                    .await
                {
                    Ok(()) => {}
                    Err(RuntimeControl::Continue) => continue,
                    Err(RuntimeControl::Break) => break,
                    Err(other) => {
                        // Put receiver back before propagating error.
                        *self.sse_event_rx.as_ref().unwrap().borrow_mut() = Some(rx);
                        return Err(other);
                    }
                }

                // Check if the SSE frame channel is still open (client disconnected?)
                if let Some(ref tx) = self.sse_frame_sender
                    && tx.is_closed() {
                        break;
                    }
            }

            return Ok(());
        }

        let iter_val = match self.eval_simple(iterable) {
            Some(v) => v,
            None => self.eval_expr(iterable).await?,
        };
        self.execute_for_in_value(
            iter_val,
            var_slot,
            &name,
            index_slot,
            index_name.as_deref(),
            body,
        )
        .await?;

        Ok(())
    }

    async fn execute_for_in_value(
        &mut self,
        iter_val: Value,
        var_slot: Option<u16>,
        var_name: &str,
        index_slot: Option<u16>,
        index_name: Option<&str>,
        body: &Block,
    ) -> Result<(), RuntimeControl> {
        let mut index = 0usize;
        self.execute_for_in_value_with_ops(
            iter_val,
            &[],
            var_slot,
            var_name,
            index_slot,
            index_name,
            body,
            &mut index,
        )
        .await
        .map(|_| ())
    }

    #[async_recursion::async_recursion]
    async fn execute_for_in_value_with_ops(
        &mut self,
        iter_val: Value,
        ops: &[LazyOp],
        var_slot: Option<u16>,
        var_name: &str,
        index_slot: Option<u16>,
        index_name: Option<&str>,
        body: &Block,
        index: &mut usize,
    ) -> Result<bool, RuntimeControl> {
        if let Some(lazy) = iter_val.as_lazy_stream() {
            let source = lazy.source.clone();
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .execute_for_in_value_with_ops(
                    source, &all_ops, var_slot, var_name, index_slot, index_name, body, index,
                )
                .await;
        }

        if iter_val.as_list().is_some() {
            let mut idx = 0usize;
            loop {
                let next = match iter_val.as_list() {
                    Some(items) => items.get(idx).cloned(),
                    None => None,
                };
                let Some(item) = next else {
                    break;
                };
                idx += 1;
                if self
                    .execute_for_in_item_with_ops(
                        item, ops, var_slot, var_name, index_slot, index_name, body, index,
                    )
                    .await?
                {
                    return Ok(true);
                }
            }
            return Ok(false);
        }

        // ── Bytes source: O(1) space byte iteration ───────────────────────
        if let Some(bytes_buf) = iter_val.as_bytes_buf() {
            // Peel off a leading SplitByte op: iterate the segments *between*
            // each delimiter match, yielding each as a zero-copy RyoBytes slice.
            let (split_byte, rest_ops): (Option<u8>, &[LazyOp]) = match ops.first() {
                Some(LazyOp::SplitByte(b)) => (Some(*b), &ops[1..]),
                _ => (None, ops),
            };
            let data: &[u8] = bytes_buf.as_ref();
            if let Some(needle) = split_byte {
                // SIMD fast path: advance delimiter to delimiter, yield slice between.
                let mut seg_start = 0usize;
                loop {
                    match simd_memchr(needle, &data[seg_start..]) {
                        Some(rel) => {
                            let delim_pos = seg_start + rel;
                            let item = Value::bytes(bytes_buf.slice(seg_start..delim_pos));
                            if self
                                .execute_for_in_item_with_ops(
                                    item, rest_ops, var_slot, var_name, index_slot, index_name,
                                    body, index,
                                )
                                .await?
                            {
                                return Ok(true);
                            }
                            seg_start = delim_pos + 1;
                        }
                        None => {
                            // Final segment (after last delimiter)
                            let item = Value::bytes(bytes_buf.slice(seg_start..data.len()));
                            if self
                                .execute_for_in_item_with_ops(
                                    item, rest_ops, var_slot, var_name, index_slot, index_name,
                                    body, index,
                                )
                                .await?
                            {
                                return Ok(true);
                            }
                            break;
                        }
                    }
                }
            } else {
                // Unfiltered: emit every byte as a number, O(1) space.
                for i in 0..data.len() {
                    let item = Value::number(data[i] as f64);
                    if self
                        .execute_for_in_item_with_ops(
                            item, ops, var_slot, var_name, index_slot, index_name, body, index,
                        )
                        .await?
                    {
                        return Ok(true);
                    }
                }
            }
            return Ok(false);
        }

        let stream_def = match iter_val.as_stream() {
            Some(stream_def) => stream_def,
            None => {
                return Err(RuntimeControl::Error(
                    "For-in loop expects a list or stream to iterate over".into(),
                ));
            }
        };

        let source_body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        let mut body_env = prev_env;
        let mut body_frames = prev_frames;

        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_for_in(
                &source_body,
                ops,
                var_slot,
                var_name,
                index_slot,
                index_name,
                body,
                &mut body_env,
                &mut body_frames,
                index,
            )
            .await;
        self.env.end_scope();

        self.frames = body_frames;
        self.locals_slab.truncate(base);
        self.env = body_env;

        match exec_result {
            Ok(stopped) => Ok(stopped),
            Err(RuntimeControl::Break) | Err(RuntimeControl::Continue) => Ok(false),
            Err(other) => Err(other),
        }
    }

    async fn execute_for_in_item_with_ops(
        &mut self,
        item: Value,
        ops: &[LazyOp],
        var_slot: Option<u16>,
        var_name: &str,
        index_slot: Option<u16>,
        index_name: Option<&str>,
        body: &Block,
        index: &mut usize,
    ) -> Result<bool, RuntimeControl> {
        let Some(item) = self.apply_lazy_ops_to_iter_item(item, ops).await? else {
            return Ok(false);
        };

        let item_index = *index;
        *index += 1;

        match self
            .execute_for_in_item(
                var_slot, var_name, item, index_slot, index_name, item_index, body,
            )
            .await
        {
            Ok(()) | Err(RuntimeControl::Continue) => Ok(false),
            Err(RuntimeControl::Break) => Ok(true),
            Err(other) => Err(other),
        }
    }

    #[async_recursion::async_recursion]
    async fn execute_for_in_value_with_ops_in_context(
        &mut self,
        iter_val: Value,
        ops: &[LazyOp],
        var_slot: Option<u16>,
        var_name: &str,
        index_slot: Option<u16>,
        index_name: Option<&str>,
        body: &Block,
        body_env: &mut Env,
        body_frames: &mut Vec<CallFrame>,
        index: &mut usize,
    ) -> Result<bool, RuntimeControl> {
        if let Some(lazy) = iter_val.as_lazy_stream() {
            let source = lazy.source.clone();
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .execute_for_in_value_with_ops_in_context(
                    source,
                    &all_ops,
                    var_slot,
                    var_name,
                    index_slot,
                    index_name,
                    body,
                    body_env,
                    body_frames,
                    index,
                )
                .await;
        }

        if iter_val.as_list().is_some() {
            let mut idx = 0usize;
            loop {
                let next = match iter_val.as_list() {
                    Some(items) => items.get(idx).cloned(),
                    None => None,
                };
                let Some(item) = next else {
                    break;
                };
                idx += 1;
                if self
                    .execute_for_in_item_with_ops_in_context(
                        item,
                        ops,
                        var_slot,
                        var_name,
                        index_slot,
                        index_name,
                        body,
                        body_env,
                        body_frames,
                        index,
                    )
                    .await?
                {
                    return Ok(true);
                }
            }
            return Ok(false);
        }

        // ── Bytes source: O(1) space byte iteration ───────────────────────
        if let Some(bytes_buf) = iter_val.as_bytes_buf() {
            let (split_byte, rest_ops): (Option<u8>, &[LazyOp]) = match ops.first() {
                Some(LazyOp::SplitByte(b)) => (Some(*b), &ops[1..]),
                _ => (None, ops),
            };
            let data: &[u8] = bytes_buf.as_ref();
            if let Some(needle) = split_byte {
                let mut seg_start = 0usize;
                loop {
                    match simd_memchr(needle, &data[seg_start..]) {
                        Some(rel) => {
                            let delim_pos = seg_start + rel;
                            let item = Value::bytes(bytes_buf.slice(seg_start..delim_pos));
                            if self
                                .execute_for_in_item_with_ops_in_context(
                                    item,
                                    rest_ops,
                                    var_slot,
                                    var_name,
                                    index_slot,
                                    index_name,
                                    body,
                                    body_env,
                                    body_frames,
                                    index,
                                )
                                .await?
                            {
                                return Ok(true);
                            }
                            seg_start = delim_pos + 1;
                        }
                        None => {
                            let item = Value::bytes(bytes_buf.slice(seg_start..data.len()));
                            if self
                                .execute_for_in_item_with_ops_in_context(
                                    item,
                                    rest_ops,
                                    var_slot,
                                    var_name,
                                    index_slot,
                                    index_name,
                                    body,
                                    body_env,
                                    body_frames,
                                    index,
                                )
                                .await?
                            {
                                return Ok(true);
                            }
                            break;
                        }
                    }
                }
            } else {
                for i in 0..data.len() {
                    let item = Value::number(data[i] as f64);
                    if self
                        .execute_for_in_item_with_ops_in_context(
                            item,
                            ops,
                            var_slot,
                            var_name,
                            index_slot,
                            index_name,
                            body,
                            body_env,
                            body_frames,
                            index,
                        )
                        .await?
                    {
                        return Ok(true);
                    }
                }
            }
            return Ok(false);
        }

        let stream_def = match iter_val.as_stream() {
            Some(stream_def) => stream_def,
            None => {
                return Err(RuntimeControl::Error(
                    "For-in loop expects a list or stream to iterate over".into(),
                ));
            }
        };

        let source_body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_for_in(
                &source_body,
                ops,
                var_slot,
                var_name,
                index_slot,
                index_name,
                body,
                body_env,
                body_frames,
                index,
            )
            .await;
        self.env.end_scope();

        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        match exec_result {
            Ok(stopped) => Ok(stopped),
            Err(RuntimeControl::Break) | Err(RuntimeControl::Continue) => Ok(false),
            Err(other) => Err(other),
        }
    }

    async fn execute_for_in_item_with_ops_in_context(
        &mut self,
        item: Value,
        ops: &[LazyOp],
        var_slot: Option<u16>,
        var_name: &str,
        index_slot: Option<u16>,
        index_name: Option<&str>,
        body: &Block,
        body_env: &mut Env,
        body_frames: &mut Vec<CallFrame>,
        index: &mut usize,
    ) -> Result<bool, RuntimeControl> {
        let Some(item) = self.apply_lazy_ops_to_iter_item(item, ops).await? else {
            return Ok(false);
        };

        let item_index = *index;
        *index += 1;

        let producer_env = std::mem::replace(&mut self.env, std::mem::take(body_env));
        let producer_frames = std::mem::replace(&mut self.frames, std::mem::take(body_frames));

        let result = self
            .execute_for_in_item(
                var_slot, var_name, item, index_slot, index_name, item_index, body,
            )
            .await;

        *body_env = std::mem::replace(&mut self.env, producer_env);
        *body_frames = std::mem::replace(&mut self.frames, producer_frames);

        match result {
            Ok(()) | Err(RuntimeControl::Continue) => Ok(false),
            Err(RuntimeControl::Break) => Ok(true),
            Err(other) => Err(other),
        }
    }

    pub(super) async fn apply_lazy_ops_to_iter_item(
        &mut self,
        mut current: Value,
        ops: &[LazyOp],
    ) -> Result<Option<Value>, RuntimeControl> {
        for op in ops {
            match op {
                LazyOp::Map(lambda) => {
                    current = self.call_lambda(lambda, &[current]).await?;
                }
                LazyOp::Filter(lambda) => {
                    let test = self.call_lambda(lambda, &[current.clone()]).await?;
                    if !truthy(&test) {
                        return Ok(None);
                    }
                }
                LazyOp::Each(lambda) => {
                    self.call_lambda(lambda, &[current.clone()]).await?;
                }

                LazyOp::Take(n) => {
                    if let Some(num) = current.as_number() {
                        if num.is_nan() || num < 0.0 || num >= *n as f64 {
                            return Ok(None);
                        }
                    } else {
                        return Err(RuntimeControl::Error(
                            "Take operator requires numeric stream items".into(),
                        ));
                    }
                }

                LazyOp::SplitByte(_) => {
                    // SplitByte is a source-level op consumed in the for-in driver.
                    // It should never appear as a per-item op; pass through unchanged.
                }
            }
        }
        Ok(Some(current))
    }

    async fn execute_stream_block_for_in(
        &mut self,
        block: &Block,
        ops: &[LazyOp],
        var_slot: Option<u16>,
        var_name: &str,
        index_slot: Option<u16>,
        index_name: Option<&str>,
        loop_body: &Block,
        body_env: &mut Env,
        body_frames: &mut Vec<CallFrame>,
        index: &mut usize,
    ) -> Result<bool, RuntimeControl> {
        for stmt in &block.stmts {
            if self
                .execute_stream_stmt_for_in(
                    stmt,
                    ops,
                    var_slot,
                    var_name,
                    index_slot,
                    index_name,
                    loop_body,
                    body_env,
                    body_frames,
                    index,
                )
                .await?
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    #[async_recursion::async_recursion]
    async fn execute_stream_stmt_for_in(
        &mut self,
        stmt: &Stmt,
        ops: &[LazyOp],
        var_slot: Option<u16>,
        var_name: &str,
        index_slot: Option<u16>,
        index_name: Option<&str>,
        loop_body: &Block,
        body_env: &mut Env,
        body_frames: &mut Vec<CallFrame>,
        index: &mut usize,
    ) -> Result<bool, RuntimeControl> {
        match stmt {
            Stmt::Emit { value, .. } => {
                let value = self.eval_expr(value).await?;
                self.execute_for_in_item_with_ops_in_context(
                    value,
                    ops,
                    var_slot,
                    var_name,
                    index_slot,
                    index_name,
                    loop_body,
                    body_env,
                    body_frames,
                    index,
                )
                .await
            }
            Stmt::EmitFrom { value, .. } => {
                let source = self.eval_expr(value).await?;
                self.execute_for_in_value_with_ops_in_context(
                    source,
                    ops,
                    var_slot,
                    var_name,
                    index_slot,
                    index_name,
                    loop_body,
                    body_env,
                    body_frames,
                    index,
                )
                .await
            }
            Stmt::While { cond, body, .. } => {
                loop {
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_for_in(
                            body,
                            ops,
                            var_slot,
                            var_name,
                            index_slot,
                            index_name,
                            loop_body,
                            body_env,
                            body_frames,
                            index,
                        )
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(true) => return Ok(true),
                        Ok(false) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(false)
            }
            Stmt::Loop { body, .. } => {
                loop {
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_for_in(
                            body,
                            ops,
                            var_slot,
                            var_name,
                            index_slot,
                            index_name,
                            loop_body,
                            body_env,
                            body_frames,
                            index,
                        )
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(true) => return Ok(true),
                        Ok(false) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(false)
            }
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_stream_block_for_in(
                        then_,
                        ops,
                        var_slot,
                        var_name,
                        index_slot,
                        index_name,
                        loop_body,
                        body_env,
                        body_frames,
                        index,
                    )
                    .await
                } else if let Some(e) = else_ {
                    self.execute_stream_block_for_in(
                        e,
                        ops,
                        var_slot,
                        var_name,
                        index_slot,
                        index_name,
                        loop_body,
                        body_env,
                        body_frames,
                        index,
                    )
                    .await
                } else {
                    Ok(false)
                }
            }
            Stmt::Block(inner) => {
                self.execute_stream_block_for_in(
                    inner,
                    ops,
                    var_slot,
                    var_name,
                    index_slot,
                    index_name,
                    loop_body,
                    body_env,
                    body_frames,
                    index,
                )
                .await
            }
            other => match self.execute_stmt(other).await {
                Ok(()) => Ok(false),
                Err(RuntimeControl::Return(_)) => Ok(true),
                Err(other) => Err(other),
            },
        }
    }
}
