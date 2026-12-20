use futures_util::stream::FuturesUnordered;
use memchr::memchr as simd_memchr;
use rustc_hash::FxHashMap;
use ryo_compiler::ast::*;
pub use ryo_core::runtime::{RoomSizeFn, WsAction};
use ryo_jit::{JitCache, JitContext, JitFnPtr};
use ryo_value::control::RuntimeControl;
use ryo_value::env::Env;
use ryo_value::functions::FunctionRegistry;

use ryo_value::value::{GcCell, LambdaDef, LazyOp, RyoMap, StructInstance, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

mod api;
mod bindings;
mod block;
mod call;
mod deferred;
mod eval;
mod event;
mod fetch;
mod helpers;
mod iter;
mod jit_support;
mod render;
mod service;
mod store;
mod stream;
mod sync;
mod types;
mod upload;

use helpers::{deep_copy_value, truthy};
use render::html_escape;
use types::{CachedDbPlan, DeferredWork, StreamMode};

pub use helpers::{send_fields_to_value, send_to_value, value_to_send};
pub use jit_support::{jit_config_dispatch, jit_db_exec_compiled, jit_db_exec_compiled_async, jit_method_fallback, jit_parallel_exec, jit_user_fn_fallback};
pub use types::{PendingCookie, PendingEvent, SendValue};

/// Phase 2 of the DB plan: a process-global dense `ExprId.0` → `query_id`
/// table, set once at boot from the program's `query_registry`. Every
/// `Executor` constructor reads this and stashes a clone in
/// `query_resolutions`, so the many call sites that build child executors
/// (parallel workers, SSE handlers, HTML chunkers, …) don't need to thread
/// the table through manually.
///
/// `None` here means no registry was installed (e.g. tests, JIT trampolines,
/// CLI subcommands) — the dispatch path falls back to the existing generic
/// `config_query` path, which is byte-equivalent on the wire.
static GLOBAL_QUERY_RESOLUTIONS: std::sync::OnceLock<Arc<[Option<u16>]>> =
    std::sync::OnceLock::new();

/// Install the program-wide query resolutions. Idempotent: subsequent calls
/// are silently ignored. Hot-reload swap-in is a Phase-2-follow-up if
/// needed; for now, dev-mode rebuilds get a fresh process.
pub fn install_global_query_resolutions(arr: Arc<[Option<u16>]>) {
    let _ = GLOBAL_QUERY_RESOLUTIONS.set(arr);
}

// Thread-local runtime reuse: pool threads keep a single tokio runtime alive
// for their entire lifetime, avoiding ~30K runtime constructions/sec.
thread_local! {
    pub(super) static WORKER_RT: tokio::runtime::Runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("failed to create worker runtime");

    /// Per-worker Executor pool: avoids ~20 allocations per request by
    /// recycling Executor structs (and their pre-allocated Vecs/HashMaps).
    static EXEC_POOL: RefCell<Vec<Executor>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn with_worker_runtime<R>(f: impl FnOnce(&tokio::runtime::Runtime) -> R) -> R {
    WORKER_RT.with(f)
}

fn configured_usize_env(name: &str) -> Option<usize> {
    std::env::var(name)
        .ok()
        .and_then(|raw| raw.trim().parse::<usize>().ok())
        .filter(|value| *value > 0)
}

#[inline]
pub(super) fn static_sql_arg(args: &[Arg]) -> Option<&str> {
    match &args.first()?.expr().kind {
        ExprKind::Str(sql) => Some(sql.as_str()),
        _ => None,
    }
}

/// A call frame: a window into `Executor::locals_slab`.
#[derive(Debug, Clone)]
struct CallFrame {
    /// Index of the first slot in the slab.
    base: usize,
}

struct AsyncDiscardScheduler {
    concurrency: usize,
    lambda: Arc<LambdaDef>,
    in_flight_bytes: usize,
    max_in_flight_bytes: usize,
    in_flight: FuturesUnordered<
        std::pin::Pin<
            Box<dyn std::future::Future<Output = (usize, Result<(), RuntimeControl>)> + Send>,
        >,
    >,
}

impl AsyncDiscardScheduler {
    fn new(concurrency: usize, max_in_flight_bytes: usize, lambda: &LambdaDef) -> Self {
        Self {
            concurrency: concurrency.max(1),
            lambda: Arc::new(lambda.clone()),
            in_flight_bytes: 0,
            max_in_flight_bytes: max_in_flight_bytes.max(1),
            in_flight: FuturesUnordered::new(),
        }
    }
}

pub use ryo_core::varref::VarRef;

pub struct Executor {
    pub(crate) env: Env,
    funcs: Arc<FunctionRegistry>,

    /// Flat slab of locals shared across all active call frames.
    /// Push on entry, truncate on exit — zero heap allocation per call.
    locals_slab: Vec<Value>,
    frames: Vec<CallFrame>,

    /// Direct-indexed resolution tables (ExprId -> info).
    /// Indexed by `expr.id.0`; `None` means "not a local" or "not a known call".
    resolutions: Arc<[Option<VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,

    /// Static database call plans keyed by call ExprId. These survive request
    /// resets in pooled executors and avoid repeated config/method/SQL planning
    /// for hot routes.
    db_plan_cache: FxHashMap<u32, CachedDbPlan>,

    /// Per-function memoization cache: fn_index → (args → result).
    memo_cache: Vec<FxHashMap<Vec<Value>, Value>>,

    /// Path params extracted from the URL (e.g. `/users/{id}` → `{"id": "42"}`).
    /// Consumed lazily when the parser-injected `let id = null` statement executes.
    injected_bindings: FxHashMap<String, Value>,

    /// Pipeline ops for lazy stream materialization (used by execute_stream_stmt_piped).
    pipeline_ops: Vec<LazyOp>,

    /// If true, events are queued for async dispatch instead of running inline.
    async_events: bool,

    /// Events queued for async background dispatch (only when async_events == true).
    pending_events: Vec<PendingEvent>,

    /// Enables chunk recording for top-level html renders so deferred components
    /// can be streamed as separate HTTP chunks.
    record_html_chunks: bool,

    /// Current nesting depth of html renders. Only depth 1 records deferred
    /// component chunk boundaries; nested component html stays blocking for now.
    html_render_depth: usize,

    /// Recorded top-level html chunks in render order.
    html_chunks: Vec<String>,

    /// Optional sender for real-time chunk streaming. When present, chunks are
    /// sent through the channel as they are produced during rendering, enabling
    /// true incremental HTML streaming (first paint before deferred components finish).
    html_chunk_sender: Option<tokio::sync::mpsc::Sender<String>>,

    /// True once at least one deferred chunk has been emitted (to vec or channel).
    html_has_chunks: bool,

    /// Stack of deferred blocks per call frame (stored as usize addresses for Send safety).
    /// Each function call pushes a new Vec; on exit, blocks run in LIFO order.
    defer_stack: Vec<Vec<usize>>,
    /// Pool of cleared Vec<usize> for reuse across function calls.
    defer_pool: Vec<Vec<usize>>,

    /// Queue of deferred work (components, @for loops) for out-of-order streaming.
    /// Populated during render, drained after the page shell is flushed.
    deferred_queue: Vec<DeferredWork>,
    /// Monotonic counter for placeholder IDs.
    deferred_id_counter: usize,

    /// WebSocket action queue: socket.send() / socket.close() etc. queue actions
    /// here during handler execution, drained by the WS runtime after the block finishes.
    ws_actions: Vec<WsAction>,

    /// Optional callback to query room size from the WS shared state.
    /// Set by the WS runtime before handler execution.
    pub room_size_fn: Option<RoomSizeFn>,

    /// Response headers queued by `headers { }` blocks, sent after handler finishes.
    pending_response_headers: Vec<(String, String)>,

    /// Response cookies queued by `cookies { }` blocks, sent after handler finishes.
    pending_response_cookies: Vec<PendingCookie>,

    /// SSE frame sender. When set, `emit { ... }` (map-literal with SSE fields)
    /// is formatted as an SSE wire frame and sent through this bounded channel
    /// instead of propagating `RuntimeControl::Emit`. Bounded so a slow client
    /// applies backpressure on the producer instead of growing memory unboundedly.
    pub sse_frame_sender: Option<tokio::sync::mpsc::Sender<String>>,

    /// SSE event receiver. When set, the `events` variable in a for-in loop
    /// is backed by this bounded channel, yielding events one at a time.
    sse_event_rx: Option<std::cell::RefCell<Option<tokio::sync::mpsc::Receiver<PendingEvent>>>>,

    /// JIT-compiled user function pointers, indexed by fn_idx.
    /// `None` entry means the function was not JIT-compiled.
    jit_fn_ptrs: Vec<Option<JitFnPtr>>,
    /// Owned JitContext for calling JIT-compiled user functions from the executor.
    jit_ctx: Option<Box<JitContext>>,
    /// Shared handle to the JIT cache so child executors (parallel workers,
    /// runtime trampoline fallbacks) can re-install JIT pointers cheaply.
    jit_cache: Option<Arc<JitCache>>,

    /// Shared request/connection cancellation flag set when the client disconnects.
    cancel_flag: Option<Arc<AtomicBool>>,

    /// Set on parallel-stream workers when the body matches the await-discard
    /// pattern (`emit null` only). Causes `execute_stmt_collecting_emits` to
    /// skip both the value eval and the per-item Vec push, so the worker truly
    /// allocates nothing per emit. Kept in lock-step with the resolver's
    /// `block_only_emits_literal_null` check in `crates/ryo-compiler/src/ast.rs`.
    pub(crate) parallel_discard_emits: bool,

    /// Phase 2 of the DB plan: dense `ExprId.0` → `query_id` map produced
    /// by `crate::ryo_compiler::query_registry`. `None` means the compiler
    /// did not run the registry pass (test helpers, JIT trampolines) — the
    /// dispatch path falls back to the existing generic config_query path.
    /// `Some(arr)` with `arr[call_id] == Some(qid)` means this call site has
    /// a literal-SQL annotation, and the dispatch can use the compiled (PG
    /// `_compiled`) variant which goes through the query_id-indexed cache.
    pub(crate) query_resolutions: Option<Arc<[Option<u16>]>>,

    /// Tree-walk call depth for tracing (zero-cost when trace feature is off).
    #[cfg(feature = "trace")]
    exec_trace_depth: usize,
}

// SAFETY: `Executor` contains `*const Block` pointers in `defer_stack`, which
// the auto-trait system marks as `!Send`.  Those pointers are borrowed references
// into `Arc<FunctionRegistry>` (which is `Send + Sync` and outlives every worker).
// In the parallel execution model each worker owns an *independent clone* of the
// `Executor`; no `*const Block` is ever aliased between threads.  Asserting `Send`
// here is therefore sound, and is consistent with `JitContext: unsafe impl Send`.
unsafe impl Send for Executor {}

impl Executor {
    pub fn new(
        funcs: Arc<FunctionRegistry>,
        resolutions: HashMap<ExprId, VarRef>,
        call_resolutions: HashMap<ExprId, usize>,
    ) -> Self {
        // Build flat indexed arrays from the resolver HashMaps.
        // ExprId values are dense u32s starting from 0.
        let max_id = resolutions
            .keys()
            .chain(call_resolutions.keys())
            .map(|k| k.0)
            .max()
            .unwrap_or(0) as usize;

        let mut res_arr = vec![None; max_id + 1];
        for (id, vr) in &resolutions {
            res_arr[id.0 as usize] = Some(*vr);
        }

        let mut call_arr = vec![None; max_id + 1];
        for (id, idx) in &call_resolutions {
            call_arr[id.0 as usize] = Some(*idx);
        }

        Self::new_fast(funcs, Arc::from(res_arr), Arc::from(call_arr))
    }

    /// Fast constructor using pre-computed flat resolution arrays (zero HashMap work).
    pub fn new_fast(
        funcs: Arc<FunctionRegistry>,
        resolutions: Arc<[Option<VarRef>]>,
        call_resolutions: Arc<[Option<usize>]>,
    ) -> Self {
        // Only allocate memo_cache entries when the program actually has memoized
        // functions. For the common case (no memo), this skips the Vec alloc.
        let memo_cache = if funcs.has_memo_fns {
            (0..funcs.funcs.len())
                .map(|_| FxHashMap::default())
                .collect()
        } else {
            Vec::new()
        };

        Self {
            env: Env::new(),
            funcs,
            locals_slab: Vec::with_capacity(8),
            frames: Vec::with_capacity(4),
            resolutions,
            call_resolutions,
            db_plan_cache: FxHashMap::default(),
            memo_cache,
            injected_bindings: FxHashMap::default(),
            pipeline_ops: Vec::new(),
            async_events: false,
            pending_events: Vec::new(),
            record_html_chunks: false,
            html_render_depth: 0,
            html_chunks: Vec::new(),
            html_chunk_sender: None,
            html_has_chunks: false,
            defer_stack: Vec::with_capacity(2),
            defer_pool: Vec::with_capacity(2),
            deferred_queue: Vec::new(),
            deferred_id_counter: 0,
            ws_actions: Vec::new(),
            room_size_fn: None,
            pending_response_headers: Vec::new(),
            pending_response_cookies: Vec::new(),
            sse_frame_sender: None,
            sse_event_rx: None,
            jit_fn_ptrs: Vec::new(),
            jit_ctx: None,
            jit_cache: None,
            cancel_flag: None,
            parallel_discard_emits: false,
            // Auto-install the process-global query_id table if boot
            // populated it. Tests / JIT trampolines / CLI subcommands that
            // never call `install_global_query_resolutions` get `None` and
            // the dispatch path stays on the generic config_query.
            query_resolutions: GLOBAL_QUERY_RESOLUTIONS.get().cloned(),
            #[cfg(feature = "trace")]
            exec_trace_depth: 0,
        }
    }

    /// Lightweight constructor for short-lived lambda-child executors.
    /// Skips allocating the memo-cache (N empty HashMaps) because these
    /// executors run exactly one lambda and are immediately discarded.
    #[inline]
    fn new_lambda_child(
        funcs: Arc<FunctionRegistry>,
        resolutions: Arc<[Option<VarRef>]>,
        call_resolutions: Arc<[Option<usize>]>,
    ) -> Self {
        Self {
            env: Env::new(),
            funcs,
            locals_slab: Vec::new(),
            frames: Vec::new(),
            resolutions,
            call_resolutions,
            db_plan_cache: FxHashMap::default(),
            memo_cache: Vec::new(),
            injected_bindings: FxHashMap::default(),
            pipeline_ops: Vec::new(),
            async_events: false,
            pending_events: Vec::new(),
            record_html_chunks: false,
            html_render_depth: 0,
            html_chunks: Vec::new(),
            html_chunk_sender: None,
            html_has_chunks: false,
            defer_stack: Vec::new(),
            defer_pool: Vec::new(),
            deferred_queue: Vec::new(),
            deferred_id_counter: 0,
            ws_actions: Vec::new(),
            room_size_fn: None,
            pending_response_headers: Vec::new(),
            pending_response_cookies: Vec::new(),
            sse_frame_sender: None,
            sse_event_rx: None,
            jit_fn_ptrs: Vec::new(),
            jit_ctx: None,
            jit_cache: None,
            cancel_flag: None,
            parallel_discard_emits: false,
            // Auto-install the process-global query_id table if boot
            // populated it. Tests / JIT trampolines / CLI subcommands that
            // never call `install_global_query_resolutions` get `None` and
            // the dispatch path stays on the generic config_query.
            query_resolutions: GLOBAL_QUERY_RESOLUTIONS.get().cloned(),
            #[cfg(feature = "trace")]
            exec_trace_depth: 0,
        }
    }

    /// Minimal constructor for JIT trampolines — no resolutions needed,
    /// only the function registry for executing user functions.
    pub fn new_inline(funcs: FunctionRegistry) -> Self {
        Self::new_fast(
            Arc::new(funcs),
            Arc::from(Vec::new()),
            Arc::from(Vec::new()),
        )
    }

    /// Reset all per-request state while keeping allocated buffers.
    /// Used by the executor pool to recycle instances between requests.
    fn clear_request_state(&mut self) {
        self.env.reset();
        self.locals_slab.clear();
        self.frames.clear();
        for memo in self.memo_cache.iter_mut() {
            memo.clear();
        }
        self.injected_bindings.clear();
        self.pipeline_ops.clear();
        self.async_events = false;
        self.pending_events.clear();
        self.record_html_chunks = false;
        self.html_render_depth = 0;
        self.html_chunks.clear();
        self.html_chunk_sender = None;
        self.html_has_chunks = false;
        self.defer_stack.clear();
        self.deferred_queue.clear();
        self.deferred_id_counter = 0;
        self.ws_actions.clear();
        self.room_size_fn = None;
        self.pending_response_headers.clear();
        self.pending_response_cookies.clear();
        self.sse_frame_sender = None;
        self.sse_event_rx = None;
        self.cancel_flag = None;
        #[cfg(feature = "trace")]
        {
            self.exec_trace_depth = 0;
        }
    }

    fn reset(
        &mut self,
        funcs: &Arc<FunctionRegistry>,
        resolutions: &Arc<[Option<VarRef>]>,
        call_resolutions: &Arc<[Option<usize>]>,
    ) {
        self.clear_request_state();
        // Only clone Arcs if the program changed (hot-reload); typically same ptrs.
        let program_changed = !Arc::ptr_eq(&self.funcs, funcs);
        if program_changed {
            self.funcs = funcs.clone();
        }
        if !Arc::ptr_eq(&self.resolutions, resolutions) {
            self.resolutions = resolutions.clone();
        }
        if !Arc::ptr_eq(&self.call_resolutions, call_resolutions) {
            self.call_resolutions = call_resolutions.clone();
        }
        if program_changed {
            self.db_plan_cache.clear();
        }
        let n_funcs = self.funcs.funcs.len();
        // Only allocate new HashMaps when the function count changes (e.g. hot-reload)
        // and only when there are actually memoized functions.
        if self.funcs.has_memo_fns && self.memo_cache.len() != n_funcs {
            self.memo_cache.resize_with(n_funcs, FxHashMap::default);
        }
        // JIT pointers preserved — they depend on the compiled program, not the request.
    }

    /// Acquire an Executor from the thread-local pool, or create a new one.
    /// This is the primary constructor for the server hot path.
    pub fn acquire_fast(
        funcs: Arc<FunctionRegistry>,
        resolutions: Arc<[Option<VarRef>]>,
        call_resolutions: Arc<[Option<usize>]>,
    ) -> Self {
        EXEC_POOL.with(|pool| {
            if let Some(mut exec) = pool.borrow_mut().pop() {
                exec.reset(&funcs, &resolutions, &call_resolutions);
                exec
            } else {
                Self::new_fast(funcs, resolutions, call_resolutions)
            }
        })
    }

    /// Return an Executor to the thread-local pool for reuse.
    /// Cap at 8 pooled executors per thread to bound memory.
    pub fn release(mut self) {
        const MAX_POOLED: usize = 8;
        self.clear_request_state();
        EXEC_POOL.with(|pool| {
            let mut p = pool.borrow_mut();
            if p.len() < MAX_POOLED {
                p.push(self);
            }
            // else: drop — pool is full
        });
    }

    pub fn set_cancel_flag(&mut self, cancel_flag: Option<Arc<AtomicBool>>) {
        self.cancel_flag = cancel_flag;
    }

    /// Attach a dense `ExprId.0` → `query_id` table built from the
    /// program's `query_registry`. The dispatcher consults this map to
    /// decide between compiled and generic `database.X` execution paths.
    /// Cheap to set — `Arc` clone.
    pub fn set_query_resolutions(&mut self, arr: Arc<[Option<u16>]>) {
        self.query_resolutions = Some(arr);
    }

    /// Read the `query_id` (if any) associated with a call-site `ExprId.0`.
    /// Returns `None` if the registry wasn't attached or the call site has
    /// dynamic SQL.
    #[inline]
    pub(crate) fn query_id_for_call(&self, call_id: u32) -> Option<u16> {
        let arr = self.query_resolutions.as_ref()?;
        arr.get(call_id as usize).copied().flatten()
    }

    #[inline]
    fn check_cancelled(&self) -> Result<(), RuntimeControl> {
        if let Some(flag) = self.cancel_flag.as_ref()
            && flag.load(Ordering::Relaxed) {
                return Err(RuntimeControl::Error("__CLIENT_CLOSED__".into()));
            }
        Ok(())
    }
}
