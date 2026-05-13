use crate::jit::{JitContext, JitFnPtr};
use futures_util::stream::{FuturesUnordered, StreamExt};
use ryo_builtins::call_builtin;
use ryo_compiler::ast::*;
use ryo_value::control::RuntimeControl;
use ryo_value::env::Env;
use ryo_value::functions::FunctionRegistry;
use ryo_value::protocol::{
    CacheDriver, ConfigKind, DatabaseDriver, DatabaseMethod, MailMethod, MetricKind, QueueDriver,
    StorageDriver, TelemetryLogLevel, TelemetryNamespace, TelemetryTraceMethod,
    UploadHashAlgorithm, WsSocketMethod,
};
use ryo_value::value::{
    GcCell, LambdaDef, LazyOp, LazyStreamDef, ModuleDef, ResourceKind, RyoMap, StreamDef,
    StructInstance, Value,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

// Thread-local runtime reuse: pool threads keep a single tokio runtime alive
// for their entire lifetime, avoiding ~30K runtime constructions/sec.
thread_local! {
    static WORKER_RT: tokio::runtime::Runtime = tokio::runtime::Builder::new_current_thread()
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
fn static_sql_arg(args: &[Arg]) -> Option<&str> {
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

/// Selects behaviour for `execute_stream_stmt_unified`.
/// `Collect` just pushes emitted values; `Piped` applies `self.pipeline_ops` first.
#[derive(Clone, Debug)]
enum StreamMode {
    Collect,
    Piped,
    /// Per-emit HTML rendering: rather than collecting items into a Vec, each
    /// emitted stream value is immediately rendered into the @for body template
    /// and flushed as a browser-injectable HTML chunk.
    Render {
        body: std::sync::Arc<Vec<HtmlNode>>,
        variable: std::sync::Arc<str>,
        var_slot: Option<u16>,
        frame_base: Option<usize>,
        for_id: usize,
    },
}

pub use ryo_core::varref::VarRef;

#[derive(Clone)]
struct CachedDbPlan {
    driver: DatabaseDriver,
    method: DatabaseMethod,
    config_name: String,
    sql: Arc<str>,
    mysql_sql: Option<Arc<str>>,
    sqlite_path: Option<Arc<str>>,
    sqlite_query_timeout_ms: Option<f64>,
    svc: ryo_value::config_registry::ConfigService,
}

/// Serializable event data for async dispatch (Send-safe).
#[derive(Clone, Debug)]
pub enum SendValue {
    Null,
    Bool(bool),
    Number(f64),
    Str(String),
    Map(Vec<(String, SendValue)>),
    List(Vec<SendValue>),
    Struct {
        type_name: String,
        fields: Vec<(String, SendValue)>,
    },
}

/// A pending event queued for async background dispatch.
#[derive(Clone, Debug)]
pub struct PendingEvent {
    pub event_name: String,
    pub fields: Vec<(String, SendValue)>,
}

/// WebSocket action queued during handler block execution (Send-safe).
#[derive(Clone, Debug)]
pub enum WsAction {
    Send(String),
    SendJson(String),
    Close(u16, String),
    Join(String),
    Leave(String),
    Broadcast(String, String, bool),
    RoomSize(String),
    Pong(String),
}

/// Callback to query the number of clients in a WebSocket room.
pub type RoomSizeFn = Arc<dyn Fn(&str) -> usize + Send + Sync>;

/// Deferred work queued for out-of-order streaming.
/// Instead of executing inline (which blocks sibling content), we insert
/// a placeholder and replay the work after the page shell is flushed.
enum DeferredWork {
    /// A deferred component invocation (`<@Component />`).
    Component {
        /// Unique placeholder id (maps to `<div id="ryo-d-N">`).
        id: usize,
        /// Index into the FunctionRegistry.
        fn_idx: usize,
        /// Pre-evaluated arguments (including children).
        args: Vec<Value>,
    },
    /// A deferred `@for` loop — rows stream after the shell.
    ForIn {
        /// Unique id for this deferred work item.
        id: usize,
        /// Resolved local slot for the loop variable.
        var_slot: Option<u16>,
        /// Loop variable name (fallback when slot is None).
        variable: String,
        /// Pre-evaluated iterable value (stream, lazy stream, or list).
        iterable: Value,
        /// Cloned body nodes to render per row.
        body: Vec<HtmlNode>,
        /// Frame base of the enclosing html function.
        outer_frame_base: Option<usize>,
    },
}

/// A cookie queued by a `cookies { }` block to be written into Set-Cookie response headers.
#[derive(Clone, Debug)]
pub struct PendingCookie {
    pub name: String,
    pub value: String,
    pub http_only: Option<bool>,
    pub secure: Option<bool>,
    pub same_site: Option<String>,
    pub max_age: Option<i64>,
    pub path: Option<String>,
    pub domain: Option<String>,
}

pub struct Executor {
    env: Env,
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
    db_plan_cache: HashMap<u32, CachedDbPlan>,

    /// Per-function memoization cache: fn_index → (args → result).
    memo_cache: Vec<HashMap<Vec<Value>, Value>>,

    /// Path params extracted from the URL (e.g. `/users/{id}` → `{"id": "42"}`).
    /// Consumed lazily when the parser-injected `let id = null` statement executes.
    injected_bindings: HashMap<String, Value>,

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

    /// Stack of deferred blocks per call frame.
    /// Each function call pushes a new Vec; on exit, blocks run in LIFO order.
    defer_stack: Vec<Vec<*const Block>>,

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

    /// Shared request/connection cancellation flag set when the client disconnects.
    cancel_flag: Option<Arc<AtomicBool>>,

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
        // Build per-function memo cache (empty maps for memoized fns).
        let memo_cache = (0..funcs.funcs.len()).map(|_| HashMap::new()).collect();

        Self {
            env: Env::new(),
            funcs,
            locals_slab: Vec::with_capacity(64),
            frames: Vec::new(),
            resolutions,
            call_resolutions,
            db_plan_cache: HashMap::new(),
            memo_cache,
            injected_bindings: HashMap::new(),
            pipeline_ops: Vec::new(),
            async_events: false,
            pending_events: Vec::new(),
            record_html_chunks: false,
            html_render_depth: 0,
            html_chunks: Vec::new(),
            html_chunk_sender: None,
            html_has_chunks: false,
            defer_stack: Vec::with_capacity(4),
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
            cancel_flag: None,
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
            db_plan_cache: HashMap::new(),
            memo_cache: Vec::new(),
            injected_bindings: HashMap::new(),
            pipeline_ops: Vec::new(),
            async_events: false,
            pending_events: Vec::new(),
            record_html_chunks: false,
            html_render_depth: 0,
            html_chunks: Vec::new(),
            html_chunk_sender: None,
            html_has_chunks: false,
            defer_stack: Vec::new(),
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
            cancel_flag: None,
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
        self.memo_cache.resize_with(n_funcs, HashMap::new);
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

    #[inline]
    fn check_cancelled(&self) -> Result<(), RuntimeControl> {
        if self
            .cancel_flag
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
        {
            Err(RuntimeControl::Error("__CLIENT_CLOSED__".into()))
        } else {
            Ok(())
        }
    }

    pub fn enable_html_chunk_recording(&mut self) {
        self.record_html_chunks = true;
        self.html_render_depth = 0;
        self.html_chunks.clear();
        self.html_has_chunks = false;
        self.deferred_queue.clear();
        self.deferred_id_counter = 0;
    }

    pub fn take_html_chunks(&mut self) -> Vec<String> {
        std::mem::take(&mut self.html_chunks)
    }

    // ── WebSocket support ─────────────────────────────────────

    /// Queue a WebSocket action (called by WS builtins during handler execution).
    pub fn push_ws_action(&mut self, action: WsAction) {
        self.ws_actions.push(action);
    }

    /// Install JIT-compiled function pointers so `execute_user_fn` can
    /// fast-path into native code instead of tree-walking.
    pub fn install_jit(&mut self, cache: &crate::jit::JitCache) {
        let n = self.funcs.funcs.len();
        let mut ptrs = vec![None; n];
        let mut memo_fn_ptrs = vec![None; n];
        let memo_cache = if cache.has_memo_fns {
            let mut mc = Vec::with_capacity(n);
            for (i, decl) in self.funcs.funcs.iter().enumerate() {
                if let Some(&fn_ptr) = cache.fn_ptrs.get(&decl.name) {
                    ptrs[i] = Some(fn_ptr);
                    if decl.memo {
                        memo_fn_ptrs[i] = Some(fn_ptr);
                    }
                }
                mc.push(std::collections::HashMap::new());
            }
            mc
        } else {
            for (i, decl) in self.funcs.funcs.iter().enumerate() {
                if let Some(&fn_ptr) = cache.fn_ptrs.get(&decl.name) {
                    ptrs[i] = Some(fn_ptr);
                    if decl.memo {
                        memo_fn_ptrs[i] = Some(fn_ptr);
                    }
                }
            }
            Vec::new()
        };
        self.jit_fn_ptrs = ptrs;

        self.jit_ctx = Some(Box::new(JitContext {
            funcs: self.funcs.clone(),
            resolutions: self.resolutions.clone(),
            call_resolutions: self.call_resolutions.clone(),
            globals: HashMap::new(),
            path_params: HashMap::new(),
            query_params: HashMap::new(),
            body: Value::null(),
            state: None,
            pending_headers: Vec::new(),
            pending_cookies: Vec::new(),
            thrown: 0,
            memo_cache,
            memo_fn_ptrs,
            ws_actions: Vec::new(),
            room_size_fn: None,
            blocking_fns: std::sync::Arc::new(self.funcs.blocking.clone()),
        }));
    }

    /// Drain and return all queued WS actions (Send-safe).
    pub fn take_ws_actions(&mut self) -> Vec<WsAction> {
        std::mem::take(&mut self.ws_actions)
    }

    /// Execute a block and return the trailing value (public for WS runtime).
    pub async fn execute_block_pub(&mut self, block: &Block) -> Result<Value, String> {
        self.env.begin_scope();
        let result = self.execute_block_val(block).await;
        self.env.end_scope();
        match result {
            Ok(v) => Ok(v),
            Err(RuntimeControl::Return(v)) => Ok(v),
            Err(RuntimeControl::Error(e)) => Err(e),
            Err(RuntimeControl::Throw(v)) => Err(format!("Uncaught throw: {}", v.stringify())),
            Err(other) => Err(format!("Unexpected control flow: {:?}", other)),
        }
    }

    /// Evaluate a guard expression and return whether it is truthy.
    /// Used by WebSocket `on Event(e) where <guard>` handlers.
    pub async fn eval_guard(&mut self, expr: &ryo_compiler::ast::Expr) -> bool {
        match self.eval_expr(expr).await {
            Ok(v) => crate::exec::truthy(&v),
            _ => false,
        }
    }

    /// Define a variable in the current environment scope.
    pub fn env_set(&mut self, name: &str, value: Value) {
        self.env.define(name.to_string(), value);
    }

    /// Attach a channel sender for real-time incremental HTML streaming.
    /// Chunks are sent through the channel instead of being collected in html_chunks.
    pub fn set_html_chunk_sender(&mut self, tx: tokio::sync::mpsc::Sender<String>) {
        self.html_chunk_sender = Some(tx);
    }

    /// Configure SSE mode: sets the bounded frame sender for emitting SSE wire
    /// frames and the bounded event receiver for the `events` variable in SSE
    /// routes. Bounded channels apply backpressure so slow clients cannot OOM
    /// the server (production-readiness item #34/#35).
    pub fn set_sse(
        &mut self,
        frame_tx: tokio::sync::mpsc::Sender<String>,
        event_rx: tokio::sync::mpsc::Receiver<PendingEvent>,
    ) {
        self.sse_frame_sender = Some(frame_tx);
        self.sse_event_rx = Some(std::cell::RefCell::new(Some(event_rx)));
    }

    /// Returns true if this executor is in SSE streaming mode.
    pub fn is_sse(&self) -> bool {
        self.sse_frame_sender.is_some()
    }

    /// Returns true if any deferred chunks were emitted during rendering.
    pub fn html_has_chunks(&self) -> bool {
        self.html_has_chunks
    }

    /// Emit a chunk: send through channel if streaming, otherwise collect in vec.
    #[async_recursion::async_recursion]
    async fn flush_html_chunk(&mut self, chunk: String) {
        self.html_has_chunks = true;
        if let Some(tx) = &self.html_chunk_sender {
            let _ = tx.send(chunk).await;
        } else {
            self.html_chunks.push(chunk);
        }
    }

    /// Execute queued deferred work and stream each result as plain HTML chunks.
    #[async_recursion::async_recursion]
    async fn process_deferred_queue(&mut self) -> Result<(), RuntimeControl> {
        let queue = std::mem::take(&mut self.deferred_queue);
        for work in queue {
            match work {
                DeferredWork::Component { id, fn_idx, args } => {
                    // Set depth so inner html{} blocks don't think they're outermost
                    // and flush spurious extra chunks.
                    self.html_render_depth = 1;
                    let result = self.execute_user_fn(fn_idx, &args).await?;
                    self.html_render_depth = 0;
                    let rendered = if let Some(html) = result.as_html() {
                        html.to_string()
                    } else {
                        html_escape(&result.stringify())
                    };
                    // Wrap in a div with a known id so developers can target it
                    // with their own JS to swap the placeholder with this content.
                    let swap = format!(
                        "<div id=\"ryo-content-{id}\" style=\"display:contents\">{html}</div>",
                        id = id,
                        html = rendered,
                    );
                    self.flush_html_chunk(swap).await;
                }
                DeferredWork::ForIn {
                    id,
                    var_slot,
                    variable,
                    iterable,
                    body,
                    outer_frame_base,
                } => {
                    self.html_render_depth = 1;
                    self.process_deferred_for_in(
                        id,
                        var_slot,
                        &variable,
                        &iterable,
                        &body,
                        outer_frame_base,
                    )
                    .await?;
                    self.html_render_depth = 0;
                }
            }
        }
        Ok(())
    }

    async fn run_deferred_blocks(&mut self, defer_addrs: Vec<usize>) {
        let saved_cancel_flag = self.cancel_flag.take();
        {
            let _cancel_scope = ryo_builtins::enter_cancel_scope(None);
            for addr in defer_addrs.into_iter().rev() {
                let blk_ptr = addr as *const ryo_compiler::ast::Block;
                let _ = unsafe { self.execute_block(&*blk_ptr).await };
            }
        }
        self.cancel_flag = saved_cancel_flag;
    }

    /// Process a single deferred `@for`: lazily iterate the source and stream
    /// each rendered row directly as an HTTP chunk using `<template>` + `<script>`
    /// DOM injection so rows appear immediately as each value is emitted.
    #[async_recursion::async_recursion]
    async fn process_deferred_for_in(
        &mut self,
        id: usize,
        var_slot: Option<u16>,
        variable: &str,
        iterable: &Value,
        body: &[HtmlNode],
        outer_frame_base: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        let variable = variable.to_string();
        let body_nodes = body.to_vec();

        // Helper: build a <template>+<script> chunk that injects one row into
        // the TABLE that follows the placeholder <div id="ryo-for-{id}">.
        let make_row_chunk = |for_id: usize, row_html: &str| -> String {
            let mut chunk = String::new();
            chunk.push_str("<template id=\"ryo-t-");
            chunk.push_str(&for_id.to_string());
            chunk.push_str("\">");
            chunk.push_str(row_html);
            chunk.push_str("</template>");
            chunk.push_str("<script>(function(){");
            chunk.push_str("var t=document.getElementById('ryo-t-");
            chunk.push_str(&for_id.to_string());
            chunk.push_str("');if(!t)return;");
            chunk.push_str("var d=document.getElementById('ryo-for-");
            chunk.push_str(&for_id.to_string());
            chunk.push_str("');");
            chunk.push_str("var s=d&&d.nextElementSibling;");
            chunk.push_str("while(s&&s.tagName!=='TABLE')s=s.nextElementSibling;");
            chunk.push_str("(s?s.tBodies[0]||s:d||document.body)");
            chunk.push_str(".insertAdjacentHTML('beforeend',t.innerHTML);");
            chunk.push_str("t.remove()");
            chunk.push_str("})()</script>");
            chunk
        };

        if let Some(stream_def) = iterable.as_stream() {
            // ──────────────────────────────────────────────────────────────────
            // KEY FIX: lazy per-emit streaming.
            // Instead of collecting all items first, we run the stream body
            // with StreamMode::Render so that every `emit` call immediately
            // renders the @for body and flushes a chunk to the browser.
            // ──────────────────────────────────────────────────────────────────
            let stream_body = stream_def.body.clone();
            let saved_env = stream_def.env_snapshot.clone();
            let captured_locals = stream_def.locals_snapshot.clone();

            // Swap in the stream's captured environment.
            let prev_env = std::mem::replace(&mut self.env, saved_env);
            let base = self.locals_slab.len();
            let prev_frames = self.frames.clone();
            self.locals_slab.extend_from_slice(&captured_locals);
            self.frames.push(CallFrame { base });
            self.env.begin_scope();

            // Pass the real var_slot / outer_frame_base so the Emit arm writes
            // the loop value into the correct slab location (the route frame's
            // slot, not the stream frame's slot).  The stream frame is
            // temporarily popped around each render call so that eval_expr
            // resolves locals against the route frame.
            let mode = StreamMode::Render {
                body: std::sync::Arc::new(body_nodes),
                variable: std::sync::Arc::from(variable.as_str()),
                var_slot,
                frame_base: outer_frame_base,
                for_id: id,
            };

            let mut dummy_items = Vec::new();
            let result = self
                .execute_stream_block_unified(&stream_body, &mut dummy_items, None, mode)
                .await;

            self.env.end_scope();
            self.frames = prev_frames;
            self.locals_slab.truncate(base);
            self.env = prev_env;

            match result {
                Ok(())
                | Err(RuntimeControl::Break)
                | Err(RuntimeControl::Return(_))
                | Err(RuntimeControl::Continue) => {}
                Err(e) => return Err(e),
            }
        } else {
            // ──────────────────────────────────────────────────────────────────
            // Fallback for List / LazyStream: collect then render each item.
            // ──────────────────────────────────────────────────────────────────
            let items: Vec<Value> = if let Some(list) = iterable.as_list() {
                list.clone()
            } else {
                // LazyStream — materialize via the pipeline engine.
                match self.materialize_pipeline(iterable, &[], None).await {
                    Ok(v) => v,
                    Err(e) => return Err(e),
                }
            };

            for item in items {
                let mut row_buf = String::new();
                if let (Some(slot), Some(base)) = (var_slot, outer_frame_base) {
                    self.locals_slab[base + slot as usize] = item;
                    self.render_html_nodes(body, &mut row_buf).await?;
                } else {
                    self.env.begin_scope();
                    self.env.define(variable.clone(), item);
                    self.render_html_nodes(body, &mut row_buf).await?;
                    self.env.end_scope();
                }
                if !row_buf.is_empty() {
                    let chunk = make_row_chunk(id, &row_buf);
                    self.flush_html_chunk(chunk).await;
                }
            }
        }

        Ok(())
    }

    pub fn define_path_param(&mut self, name: &str, value: &str) {
        self.injected_bindings
            .insert(name.to_string(), Value::str(value));
    }

    pub fn define_query_param(&mut self, name: &str, value: &str) {
        self.injected_bindings
            .insert(name.to_string(), Value::str(value));
    }

    pub fn define_body(&mut self, value: Value) {
        self.env.define("body".to_string(), value);
    }

    pub fn define_headers(&mut self, value: Value) {
        self.injected_bindings.insert("headers".to_string(), value);
    }

    pub fn define_cookies(&mut self, value: Value) {
        self.injected_bindings.insert("cookies".to_string(), value);
    }

    /// Inject an arbitrary named binding. When the executor encounters a
    /// parser-injected `let <name> = null` placeholder, it will use this
    /// value instead of evaluating the null init expression.
    pub fn inject_binding(&mut self, name: &str, value: Value) {
        self.injected_bindings.insert(name.to_string(), value);
    }

    pub fn take_response_headers(&mut self) -> Vec<(String, String)> {
        std::mem::take(&mut self.pending_response_headers)
    }

    pub fn take_response_cookies(&mut self) -> Vec<PendingCookie> {
        std::mem::take(&mut self.pending_response_cookies)
    }

    /// Inject pre-evaluated server state variables into the executor's environment.
    pub fn inject_state(&mut self, state: &HashMap<String, Value>) {
        let mut state_map = HashMap::new();
        for (name, value) in state {
            self.env.define(name.clone(), value.clone());
            state_map.insert(Arc::<str>::from(name.as_str()), value.clone());
        }
        self.env.define("state".to_string(), Value::map(state_map));
    }

    /// Fast version of inject_state: uses a pre-built state map Value
    /// to avoid re-constructing the HashMap/RyoMap on every request.
    pub fn inject_state_fast(
        &mut self,
        state: &HashMap<String, Value>,
        prebuilt_state_val: &Value,
    ) {
        for (name, value) in state {
            self.env.define(name.clone(), value.clone());
        }
        self.env
            .define("state".to_string(), prebuilt_state_val.clone());
    }

    /// Evaluate server state init expressions and return the resulting name→value map.
    pub async fn evaluate_state(
        &mut self,
        vars: &[ryo_compiler::ast::StateVar],
    ) -> Result<HashMap<String, Value>, String> {
        let mut state = HashMap::new();
        for sv in vars {
            let val_err = self.eval_expr(&sv.init).await;
            let val = val_err.map_err(|e| match e {
                RuntimeControl::Error(msg) => msg,
                other => format!("State init error: {:?}", other),
            })?;
            self.env.define(sv.name.clone(), val.clone());
            state.insert(sv.name.clone(), val);
        }
        Ok(state)
    }

    /// Evaluate a single expression (publicly accessible for server startup, e.g. ORM DB URL).
    pub async fn eval_one_expr(&mut self, expr: &ryo_compiler::ast::Expr) -> Result<Value, String> {
        self.eval_expr(expr).await.map_err(|e| match e {
            RuntimeControl::Error(msg) => msg,
            other => format!("Eval error: {:?}", other),
        })
    }
    pub fn define_param(
        &mut self,
        name: &str,
        method: &str,
        path: &str,
        query: HashMap<String, String>,
        body: Value,
    ) {
        let mut req = HashMap::new();
        req.insert(Arc::<str>::from("method"), Value::str(method));
        req.insert(Arc::<str>::from("path"), Value::str(path));

        // req.query as a map of strings
        let mut qmap = HashMap::new();
        for (k, v) in query {
            qmap.insert(Arc::<str>::from(k.as_str()), Value::str(v));
        }
        req.insert(Arc::<str>::from("query"), Value::map(qmap));
        req.insert(Arc::<str>::from("body"), body);

        self.env.define(name.to_string(), Value::map(req));
    }

    /// Initialize module bindings from `import math from "std/math"`.
    /// Creates a `Value::Module` for each module binding and defines it in the env.
    pub fn define_module_bindings(&mut self, bindings: &[(String, Vec<String>)]) {
        for (alias, fn_names) in bindings {
            let mut members = HashMap::new();
            for fn_name in fn_names {
                if let Some(idx) = self.funcs.get_index(fn_name) {
                    members.insert(fn_name.clone(), idx);
                }
            }
            let module = Value::module(ModuleDef {
                name: alias.clone(),
                members,
            });
            self.env.define(alias.clone(), module);
        }
    }

    pub async fn execute_fn(&mut self, f: &FnExpr) -> Result<Value, String> {
        self.execute_fn_with_args(f, &[]).await
    }

    pub async fn execute_fn_with_args(
        &mut self,
        f: &FnExpr,
        args: &[Value],
    ) -> Result<Value, String> {
        let _cancel_scope = ryo_builtins::enter_cancel_scope(self.cancel_flag.clone());
        if let Err(RuntimeControl::Error(e)) = self.check_cancelled() {
            return Err(e);
        }
        self.env.begin_scope();
        // Bind params to args
        for (i, param) in f.params.iter().enumerate() {
            let val = args.get(i).cloned().unwrap_or(Value::null());
            self.env.define(param.name.clone(), val);
        }
        self.defer_stack.push(Vec::new());
        let result = self.execute_block_val(&f.body).await;

        // Run deferred blocks in LIFO order.
        let defer_addrs: Vec<usize> = self
            .defer_stack
            .pop()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p as usize)
            .collect();
        self.run_deferred_blocks(defer_addrs).await;

        self.env.end_scope();

        match result {
            Ok(v) => Ok(v),
            Err(RuntimeControl::Return(v)) => Ok(v),
            Err(RuntimeControl::Error(e)) => Err(e),
            Err(RuntimeControl::Throw(v)) => Err(format!("Uncaught throw: {}", v.stringify())),
            Err(RuntimeControl::Break) => Err("Cannot use 'break' inside function".into()),
            Err(RuntimeControl::Continue) => Err("Cannot use 'continue' inside function".into()),
            Err(RuntimeControl::Emit(_)) => Err("Cannot use 'emit' outside of stream block".into()),
        }
    }

    #[async_recursion::async_recursion]
    pub async fn execute_user_fn(
        &mut self,
        fn_idx: usize,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let _cancel_scope = ryo_builtins::enter_cancel_scope(self.cancel_flag.clone());
        self.check_cancelled()?;
        // ---- Trace: CALL ----
        #[cfg(feature = "trace")]
        {
            self.exec_trace_depth += 1;
            let fn_name = self.funcs.get(fn_idx).name.as_str();
            eprintln!(
                "EXEC  CALL {} (idx={}, arity={}, depth={})",
                fn_name,
                fn_idx,
                args.len(),
                self.exec_trace_depth
            );
        }

        // ---- Memo cache check ----
        let is_memo = self.funcs.is_memo(fn_idx);
        if is_memo && let Some(cached) = self.memo_cache[fn_idx].get(args) {
            #[cfg(feature = "trace")]
            {
                self.exec_trace_depth = self.exec_trace_depth.saturating_sub(1);
            }
            return Ok(cached.clone());
        }

        // ---- JIT fast-path: call native code instead of tree-walking ----
        // Skip JIT for blocking functions: their rt_call_method uses
        // futures::executor::block_on which deadlocks the worker's
        // single-threaded event loop (prevents pool connections from
        // being established). The interpreter path properly .await's.
        if !is_memo
            && !self.funcs.blocking.contains(&fn_idx)
            && let Some(Some(fn_ptr)) = self.jit_fn_ptrs.get(fn_idx)
        {
            let fn_ptr = *fn_ptr;
            if let Some(ref mut jit_ctx) = self.jit_ctx {
                let nan_args: Vec<u64> = args.iter().map(|v| v.to_bits()).collect();
                jit_ctx.thrown = 0;
                let raw = unsafe {
                    fn_ptr(
                        jit_ctx.as_mut() as *mut JitContext,
                        nan_args.as_ptr(),
                        nan_args.len() as u32,
                    )
                };
                if jit_ctx.thrown != 0 {
                    let thrown_val = Value::from_bits(jit_ctx.thrown);
                    jit_ctx.thrown = 0;
                    return Err(RuntimeControl::Throw(thrown_val));
                }
                #[cfg(feature = "trace")]
                {
                    self.exec_trace_depth = self.exec_trace_depth.saturating_sub(1);
                }
                return Ok(Value::from_bits(raw));
            }
        }

        let f: *const FnDecl = self.funcs.get(fn_idx) as *const FnDecl;
        let (slot_count, param_count, params, body) = unsafe {
            let slot_count = ((*f).local_count as usize).max((*f).params.len());
            let param_count = (*f).params.len();
            let params = &(*f).params as *const Vec<ryo_compiler::ast::Param>;
            let body = &(*f).body as *const Block;
            (slot_count, param_count, params, body)
        };

        let base = self.locals_slab.len();

        // Extend slab with Null — safe, cheap when capacity is sufficient.
        self.locals_slab.resize(base + slot_count, Value::null());

        // Write params into slots 0..param_count
        for i in 0..param_count {
            let arg = args.get(i).cloned().unwrap_or(Value::null());
            // Runtime type check if param has a type annotation
            unsafe {
                let params_ref = &(*params);
                if let Some(ref type_ann) = params_ref[i].type_ann {
                    // Interface compliance: if the annotation names an interface,
                    // validate that the argument struct implements it.
                    if let TypeAnnotation::Struct(type_name) = type_ann
                        && self.funcs.is_interface(type_name)
                    {
                        if !arg.is_null() {
                            if let Some(inst) = arg.as_struct_instance() {
                                if !self.funcs.struct_implements(&inst.type_name, type_name) {
                                    return Err(RuntimeControl::Error(format!(
                                        "Type error: parameter '{}' expects a value implementing \
                                         interface '{}', but '{}' does not implement it",
                                        params_ref[i].name, type_name, inst.type_name
                                    )));
                                }
                            } else {
                                return Err(RuntimeControl::Error(format!(
                                    "Type error: parameter '{}' expects interface '{}', got {}",
                                    params_ref[i].name,
                                    type_name,
                                    arg.type_name()
                                )));
                            }
                        }
                    } else if let Err(e) =
                        ryo_value::value::check_type(&arg, type_ann, &params_ref[i].name)
                    {
                        return Err(RuntimeControl::Error(e));
                    }
                }
            }
            self.locals_slab[base + i] = arg;
        }

        self.frames.push(CallFrame { base });
        self.defer_stack.push(Vec::new());

        // SAFETY: body points into Arc<FunctionRegistry> which outlives this call.
        let result = unsafe { self.execute_block_val(&*body).await };

        // Run deferred blocks in LIFO order, regardless of how the function exited.
        // Convert raw pointers to usize addresses before the async loop so the
        // iterator (Vec<*const Block>) does not cross await points — raw pointers
        // are !Send and would make the future !Send.
        let defer_addrs: Vec<usize> = self
            .defer_stack
            .pop()
            .unwrap_or_default()
            .into_iter()
            .map(|p| p as usize)
            .collect();
        self.run_deferred_blocks(defer_addrs).await;

        self.frames.pop();
        self.locals_slab.truncate(base);

        let value = match result {
            Ok(v) => v,
            Err(RuntimeControl::Return(v)) => v,
            Err(other) => return Err(other),
        };

        // ---- Memo: store result ----
        if is_memo {
            self.memo_cache[fn_idx].insert(args.to_vec(), value.clone());
        }

        // ---- Trace: RET ----
        #[cfg(feature = "trace")]
        {
            self.exec_trace_depth = self.exec_trace_depth.saturating_sub(1);
            eprintln!("EXEC  RET  (depth={})", self.exec_trace_depth);
        }

        Ok(value)
    }

    /// Instantiate a store: evaluate state var init expressions, build StoreHandle.
    async fn instantiate_store(
        &mut self,
        decl: &Arc<ryo_compiler::ast::StoreDecl>,
    ) -> Result<Value, RuntimeControl> {
        use ryo_value::value::{StoreHandle, StoreInner};

        let mut state = HashMap::new();
        for sv in &decl.state_vars {
            let val = self.eval_expr(&sv.init).await?;
            state.insert(sv.name.clone(), val);
        }

        let handle = StoreHandle {
            inner: Arc::new(StoreInner {
                name: decl.name.clone(),
                op_lock: tokio::sync::RwLock::new(()),
                state: std::sync::Mutex::new(state),
                decl: Arc::clone(decl),
            }),
        };

        Ok(Value::store(handle))
    }

    /// Execute a store query or action method.
    /// Locks the store's Mutex, binds state vars + params, executes the body,
    /// writes back state vars if action, returns result.
    async fn dispatch_store_method(
        &mut self,
        store: &ryo_value::value::StoreHandle,
        method_name: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let decl = &store.inner.decl;

        // Find the method — first check queries, then actions
        let (method, is_action) = {
            if let Some(q) = decl.queries.iter().find(|q| q.name == method_name) {
                (q, false)
            } else if let Some(a) = decl.actions.iter().find(|a| a.name == method_name) {
                (a, true)
            } else {
                return Err(RuntimeControl::Error(format!(
                    "'{}' has no method '{}'",
                    store.inner.name, method_name
                )));
            }
        };

        let _read_guard;
        let _write_guard;
        if is_action {
            _write_guard = Some(store.inner.op_lock.write().await);
            _read_guard = None;
        } else {
            _read_guard = Some(store.inner.op_lock.read().await);
            _write_guard = None;
        }

        // Lock the store state, load state vars into env, then drop the guard
        // BEFORE any .await so the MutexGuard does not cross an await point
        // (MutexGuard: !Send would make the future !Send).
        let was_arena = {
            // scope: guard dropped at end of block
            let state_guard = store.inner.state.lock().map_err(|_| {
                RuntimeControl::Error(format!("Store '{}' mutex poisoned", store.inner.name))
            })?;

            let arena_prev = if is_action {
                let prev = ryo_value::value::ARENA_ACTIVE.with(|a| a.get());
                ryo_value::value::ARENA_ACTIVE.with(|a| a.set(false));
                prev
            } else {
                false
            };

            self.env.begin_scope();
            for (name, val) in state_guard.iter() {
                self.env.define(name.clone(), val.clone());
            }
            // state_guard dropped here — guard does not cross the await below
            arena_prev
        };

        // Rule C: deep-copy args at boundary
        let copied_args: Vec<Value> = args.iter().map(|v| deep_copy_value(v)).collect();
        let store_inner = Arc::clone(&store.inner);

        // Set up call frame: allocate local slots for params
        let base = self.locals_slab.len();
        let slot_count = (method.local_count as usize).max(method.params.len());
        self.locals_slab.resize(base + slot_count, Value::null());

        for (i, p) in method.params.iter().enumerate() {
            let arg = copied_args.get(i).cloned().unwrap_or(Value::null());
            // Runtime type check
            if let Some(ref type_ann) = p.type_ann {
                if let Err(e) = ryo_value::value::check_type(&arg, type_ann, &p.name) {
                    self.locals_slab.truncate(base);
                    self.env.end_scope();
                    return Err(RuntimeControl::Error(e));
                }
            }
            self.locals_slab[base + i] = arg;
        }

        self.frames.push(CallFrame { base });

        let result = self.execute_block_val(&method.body).await;

        self.frames.pop();
        self.locals_slab.truncate(base);

        // If action: re-acquire the guard and write modified state vars back
        if is_action {
            let mut state_guard = store_inner.state.lock().map_err(|_| {
                RuntimeControl::Error(format!("Store '{}' mutex poisoned", store_inner.name))
            })?;
            for sv in &decl.state_vars {
                if let Some(val) = self.env.get(&sv.name) {
                    state_guard.insert(sv.name.clone(), deep_copy_value(&val));
                }
            }
            // Restore arena state after the action is fully committed
            ryo_value::value::ARENA_ACTIVE.with(|a| a.set(was_arena));
        }

        self.env.end_scope();

        let value = match result {
            Ok(v) => v,
            Err(RuntimeControl::Return(v)) => v,
            Err(other) => return Err(other),
        };

        // Rule C: deep-copy return value at boundary
        Ok(deep_copy_value(&value))
    }

    #[async_recursion::async_recursion]
    async fn execute_block(&mut self, block: &Block) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.check_cancelled()?;
            self.execute_stmt(stmt).await?;
        }
        Ok(())
    }

    /// Like execute_block, but returns the value of the last Stmt::Expr.
    /// Used for function bodies so `fn foo() { 42 }` implicitly returns 42.
    async fn execute_block_val(&mut self, block: &Block) -> Result<Value, RuntimeControl> {
        let stmts = &block.stmts;
        if stmts.is_empty() {
            return Ok(Value::null());
        }

        let (init, last) = (&stmts[..stmts.len() - 1], &stmts[stmts.len() - 1]);

        for s in init {
            self.check_cancelled()?;
            self.execute_stmt(s).await?;
        }

        self.check_cancelled()?;
        match last {
            Stmt::Expr { expr, .. } => self.eval_expr(expr).await,
            other => {
                self.execute_stmt(other).await?;
                Ok(Value::null())
            }
        }
    }

    #[async_recursion::async_recursion]
    async fn execute_stmt(&mut self, stmt: &Stmt) -> Result<(), RuntimeControl> {
        self.check_cancelled()?;
        match stmt {
            Stmt::Let { id, name, init, .. } => {
                // If this is a parser-injected path-param placeholder (`let id = null`),
                // use the real extracted value instead of evaluating the null init.
                let val = if let Some(injected) = self.injected_bindings.remove(name.as_str()) {
                    injected
                } else {
                    self.eval_expr(init).await?
                };
                // FAST PATH: write to local slot if resolved inside a call frame
                let sid = id.0 as usize;
                if sid < self.resolutions.len()
                    && let Some(VarRef::Local(slot)) = self.resolutions[sid]
                    && let Some(frame) = self.frames.last()
                {
                    self.locals_slab[frame.base + slot as usize] = val;
                    return Ok(());
                }
                // fallback: env (top-level or no frame)
                self.env.define(name.clone(), val);
                Ok(())
            }

            Stmt::Return { value, .. } => {
                let val = self.eval_expr(value).await?;
                Err(RuntimeControl::Return(val))
            }

            Stmt::Break { .. } => Err(RuntimeControl::Break),
            Stmt::Continue { .. } => Err(RuntimeControl::Continue),

            Stmt::Defer { body, .. } => {
                if let Some(frame_defers) = self.defer_stack.last_mut() {
                    frame_defers.push(body as *const Block);
                }
                Ok(())
            }

            Stmt::Throw { value, .. } => {
                let val = self.eval_expr(value).await?;
                Err(RuntimeControl::Throw(val))
            }

            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_block(then_).await
                } else if let Some(e) = else_ {
                    self.execute_block(e).await
                } else {
                    Ok(())
                }
            }

            Stmt::While { cond, body, .. } => {
                loop {
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }

                    // Run body in its own scope (recommended)
                    self.env.begin_scope();
                    let body_res = self.execute_block(body).await;
                    self.env.end_scope();

                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }

            Stmt::Expr { expr, .. } => {
                if !self.try_execute_discard_async_expr(expr).await? {
                    self.eval_expr(expr).await?;
                }
                Ok(())
            }

            Stmt::Block(b) => self.execute_block(b).await,

            Stmt::Emit { value, .. } => {
                let val = self.eval_expr(value).await?;
                // In SSE mode, format and send the frame through the bounded
                // SSE channel. `.send().await` applies backpressure when the
                // client is slow (consumer-paced), preventing unbounded memory
                // growth (production-readiness item #34/#35).
                if let Some(tx) = self.sse_frame_sender.clone() {
                    let frame = format_sse_frame(&val);
                    let _ = tx.send(frame).await;
                    Ok(())
                } else {
                    Err(RuntimeControl::Emit(val))
                }
            }

            Stmt::EmitFrom { value, .. } => {
                let val = self.eval_expr(value).await?;
                // emit from iterates over a list or stream and emits each item
                if let Some(items) = val.as_list() {
                    let items = items.clone();
                    if let Some(item) = items.into_iter().next() {
                        // Propagate each item as an Emit
                        return Err(RuntimeControl::Emit(item));
                        // Note: This only emits the first item. The full emit-from
                        // is handled by collect_stream_items which re-executes.
                    }
                    Ok(())
                } else if val.as_stream().is_some() {
                    // For stream sources, we collect all items and emit them
                    let items = self.collect_stream_items(&val, None).await?;
                    if let Some(item) = items.into_iter().next() {
                        return Err(RuntimeControl::Emit(item));
                    }
                    Ok(())
                } else {
                    Err(RuntimeControl::Error(
                        "emit from expects a list or stream".into(),
                    ))
                }
            }

            Stmt::Loop { body, .. } => {
                loop {
                    self.env.begin_scope();
                    let body_res = self.execute_block(body).await;
                    self.env.end_scope();

                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }

            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                self.execute_for_in(variable, index_variable.as_ref(), iterable, body)
                    .await
            }

            Stmt::EmitEvent {
                event_name, fields, ..
            } => {
                // Evaluate all field expressions
                let mut field_values: HashMap<Arc<str>, Value> = HashMap::new();
                for (name, expr) in fields {
                    let val = self.eval_expr(expr).await?;
                    field_values.insert(Arc::from(name.as_str()), val);
                }
                let event_data = Value::map(field_values);

                if self.async_events {
                    // Queue for async background dispatch
                    let sv = value_to_send(&event_data);
                    let fields_vec = match sv {
                        SendValue::Map(m) => m,
                        _ => Vec::new(),
                    };
                    self.pending_events.push(PendingEvent {
                        event_name: event_name.clone(),
                        fields: fields_vec,
                    });
                } else {
                    // Synchronous inline dispatch
                    self.dispatch_event(event_name, &event_data).await?;
                }
                Ok(())
            }

            Stmt::Parallel { tasks, .. } => {
                // Arc clones are cheap (atomic ref count bump).
                let funcs = self.funcs.clone();
                let resolutions = self.resolutions.clone();
                let call_resolutions = self.call_resolutions.clone();

                let maybe_handle = tokio::runtime::Handle::try_current().ok();

                // Partition tasks.
                let has_detach = tasks.iter().any(|t| t.mode == ParallelMode::Detach);
                let join_tasks: Vec<&ParallelTask> = tasks
                    .iter()
                    .filter(|t| t.mode != ParallelMode::Detach)
                    .collect();
                let n = join_tasks.len();

                // Only snapshot env/locals/frames when we actually need threads.
                // For the common n<=1-no-detach case this saves a full deep clone.
                // Wrap in Arc so N workers pay only an atomic bump, not N deep clones.
                let needs_snapshot = has_detach || n >= 2;
                let env_snapshot = if needs_snapshot {
                    Some(Arc::new(self.env.clone()))
                } else {
                    None
                };
                let locals_snapshot = if needs_snapshot {
                    Some(Arc::new(self.locals_slab.clone()))
                } else {
                    None
                };
                let frames_snapshot = if needs_snapshot {
                    Some(Arc::new(self.frames.clone()))
                } else {
                    None
                };

                // ── Detach tasks: fire-and-forget ──
                if has_detach {
                    let env_snap = env_snapshot.as_ref().unwrap();
                    let locals_snap = locals_snapshot.as_ref().unwrap();
                    let frames_snap = frames_snapshot.as_ref().unwrap();
                    for task in tasks.iter().filter(|t| t.mode == ParallelMode::Detach) {
                        let funcs = funcs.clone();
                        let res = resolutions.clone();
                        let call_res = call_resolutions.clone();
                        let env = (**env_snap).clone();
                        let locals = (**locals_snap).clone();
                        let frames = (**frames_snap).clone();
                        let expr = task.expr.clone();
                        let handle_clone = maybe_handle.clone();

                        std::thread::spawn(move || {
                            let mut child = Executor::new_fast(funcs, res, call_res);
                            child.env = env;
                            child.locals_slab = locals;
                            child.frames = frames;
                            if let Some(h) = &handle_clone {
                                let _guard = h.enter();
                                let _ = futures::executor::block_on(child.eval_expr(&expr));
                            } else {
                                WORKER_RT.with(|rt| {
                                    let _ = rt.block_on(child.eval_expr(&expr));
                                });
                            }
                        });
                    }
                }

                // Helper: assign a JoinValue result into the parent scope.
                macro_rules! assign_join_result {
                    ($val:expr, $task:expr) => {
                        if $task.mode == ParallelMode::JoinValue {
                            let name = $task.target.as_ref().unwrap();
                            let sid = $task.id.0 as usize;
                            if sid < self.resolutions.len()
                                && let Some(VarRef::Local(slot)) = self.resolutions[sid]
                                && let Some(frame) = self.frames.last()
                            {
                                self.locals_slab[frame.base + slot as usize] = $val;
                            } else {
                                self.env.define(name.clone(), $val);
                            }
                        }
                    };
                }

                if n == 0 {
                    // Nothing to join.
                } else if n == 1 {
                    // ── Single task: run inline on self (zero overhead) ──
                    let task = join_tasks[0];
                    let val = self.eval_expr(&task.expr).await?;
                    assign_join_result!(val, task);
                } else if maybe_handle.is_some() {
                    // ── Tokio: dispatch N-1 as green tasks, run Nth inline ──
                    // Executor: Send (unsafe impl) and async_recursion fns are
                    // now Send, so tokio::spawn replaces spawn_blocking entirely.
                    let env_snap = env_snapshot.unwrap();
                    let locals_snap = locals_snapshot.unwrap();
                    let frames_snap = frames_snapshot.unwrap();
                    let last_idx = n - 1;
                    let mut handles = Vec::with_capacity(last_idx);

                    for &task in &join_tasks[..last_idx] {
                        let funcs = funcs.clone();
                        let res = resolutions.clone();
                        let call_res = call_resolutions.clone();
                        let env_snap = Arc::clone(&env_snap);
                        let locals_snap = Arc::clone(&locals_snap);
                        let frames_snap = Arc::clone(&frames_snap);
                        let expr = task.expr.clone();
                        let mode = task.mode.clone();

                        let jh = tokio::spawn(async move {
                            let mut child = Executor::new_fast(funcs, res, call_res);
                            child.env = (*env_snap).clone();
                            child.locals_slab = (*locals_snap).clone();
                            child.frames = (*frames_snap).clone();
                            (mode, child.eval_expr(&expr).await)
                        });
                        handles.push(jh);
                    }

                    // Run last task inline (zero dispatch, uses self directly).
                    let last_task = join_tasks[last_idx];
                    let inline_val = self.eval_expr(&last_task.expr).await?;
                    assign_join_result!(inline_val, last_task);

                    // Collect pool results.
                    for (i, jh) in handles.into_iter().enumerate() {
                        let (mode, result) = jh.await.map_err(|e| {
                            RuntimeControl::Error(format!("Parallel task join error: {}", e))
                        })?;
                        match result {
                            Ok(val) => {
                                if mode == ParallelMode::JoinValue {
                                    let task = join_tasks[i];
                                    assign_join_result!(val, task);
                                }
                            }
                            Err(e) => return Err(e),
                        }
                    }
                } else {
                    // ── No Tokio: fall back to std::thread::scope ──
                    let env_snap = env_snapshot.unwrap();
                    let locals_snap = locals_snapshot.unwrap();
                    let frames_snap = frames_snapshot.unwrap();
                    let ok_slots: Arc<std::sync::Mutex<Vec<Option<Value>>>> =
                        Arc::new(std::sync::Mutex::new(vec![None; n]));
                    let first_error: Arc<std::sync::Mutex<Option<RuntimeControl>>> =
                        Arc::new(std::sync::Mutex::new(None));

                    std::thread::scope(|s| {
                        for (i, &task) in join_tasks.iter().enumerate() {
                            let funcs = funcs.clone();
                            let res = resolutions.clone();
                            let call_res = call_resolutions.clone();
                            let env_snap = Arc::clone(&env_snap);
                            let locals_snap = Arc::clone(&locals_snap);
                            let frames_snap = Arc::clone(&frames_snap);
                            let ok_slots = ok_slots.clone();
                            let first_error = first_error.clone();

                            s.spawn(move || {
                                WORKER_RT.with(|rt| {
                                    let mut child = Executor::new_fast(funcs, res, call_res);
                                    child.env = (*env_snap).clone();
                                    child.locals_slab = (*locals_snap).clone();
                                    child.frames = (*frames_snap).clone();

                                    match rt.block_on(child.eval_expr(&task.expr)) {
                                        Ok(val) => {
                                            if task.mode == ParallelMode::JoinValue {
                                                ok_slots.lock().unwrap()[i] = Some(val);
                                            }
                                        }
                                        Err(e) => {
                                            let mut guard = first_error.lock().unwrap();
                                            if guard.is_none() {
                                                *guard = Some(e);
                                            }
                                        }
                                    }
                                });
                            });
                        }
                    });

                    {
                        let mut guard = first_error.lock().unwrap();
                        if let Some(e) = guard.take() {
                            return Err(e);
                        }
                    }

                    let slots = Arc::try_unwrap(ok_slots).unwrap().into_inner().unwrap();
                    for (val_opt, task) in slots.into_iter().zip(join_tasks.iter()) {
                        if task.mode == ParallelMode::JoinValue {
                            let val = val_opt.unwrap();
                            assign_join_result!(val, task);
                        }
                    }
                }
                Ok(())
            }

            Stmt::SetHeaders { fields, .. } => {
                for (key, val_expr) in fields {
                    let val = self.eval_expr(val_expr).await?;
                    self.pending_response_headers
                        .push((key.clone(), val.stringify()));
                }
                Ok(())
            }

            Stmt::SetCookies { entries, .. } => {
                use ryo_compiler::ast::CookieOption;
                for entry in entries {
                    let val = self.eval_expr(&entry.value).await?;
                    let value_str = val.stringify();

                    let mut cookie = PendingCookie {
                        name: entry.name.clone(),
                        value: value_str,
                        http_only: None,
                        secure: None,
                        same_site: None,
                        max_age: None,
                        path: None,
                        domain: None,
                    };

                    for opt in &entry.options {
                        match opt {
                            CookieOption::HttpOnly(b) => cookie.http_only = Some(*b),
                            CookieOption::Secure(b) => cookie.secure = Some(*b),
                            CookieOption::SameSite(s) => cookie.same_site = Some(s.clone()),
                            CookieOption::MaxAge(expr) => {
                                let v = self.eval_expr(expr).await?;
                                cookie.max_age = v.as_number().map(|n| n as i64);
                            }
                            CookieOption::Path(s) => cookie.path = Some(s.clone()),
                            CookieOption::Domain(s) => cookie.domain = Some(s.clone()),
                        }
                    }

                    self.pending_response_cookies.push(cookie);
                }
                Ok(())
            }

            Stmt::Assert {
                span: _,
                expr,
                message,
            } => {
                let val = self.eval_expr(expr).await?;
                if !truthy(&val) {
                    let msg = if let Some(m) = message {
                        let m_val = self.eval_expr(m).await?;
                        m_val.stringify()
                    } else {
                        "assertion failed".to_string()
                    };
                    return Err(RuntimeControl::Throw(Value::str(msg)));
                }
                Ok(())
            }

            Stmt::AssertThrows {
                span: _,
                expr,
                expected_msg,
                capture,
            } => {
                let thrown_val = match self.eval_expr(expr).await {
                    Err(RuntimeControl::Throw(v)) => v,
                    Err(RuntimeControl::Error(s)) => Value::str(s),
                    Ok(_) => {
                        return Err(RuntimeControl::Throw(Value::str(
                            "assert throws: expression did not throw",
                        )));
                    }
                    Err(e) => return Err(e),
                };
                // Check expected message if provided
                if let Some(msg_expr) = expected_msg {
                    let expected = self.eval_expr(msg_expr).await?;
                    let expected_str = expected.stringify();
                    let thrown_str = thrown_val.stringify();
                    if thrown_str != expected_str {
                        return Err(RuntimeControl::Throw(Value::str(format!(
                            "assert throws: expected '{}', got '{}'",
                            expected_str, thrown_str
                        ))));
                    }
                }
                // Capture the thrown value if requested
                if let Some(name) = capture {
                    self.env.define(name.clone(), thrown_val);
                }
                Ok(())
            }

            Stmt::AssertApprox {
                span: _,
                left,
                right,
                tolerance,
            } => {
                let l = self.eval_expr(left).await?;
                let r = self.eval_expr(right).await?;
                let tol = if let Some(t) = tolerance {
                    let t_val = self.eval_expr(t).await?;
                    t_val.as_number().unwrap_or(1e-10)
                } else {
                    1e-10
                };
                let lv = l.as_number().unwrap_or(f64::NAN);
                let rv = r.as_number().unwrap_or(f64::NAN);
                if (lv - rv).abs() > tol {
                    return Err(RuntimeControl::Throw(Value::str(format!(
                        "assert_approx failed: |{} - {}| = {} > tolerance {}",
                        lv,
                        rv,
                        (lv - rv).abs(),
                        tol
                    ))));
                }
                Ok(())
            }

            Stmt::Is { cond, .. } => {
                let val = self.eval_expr(cond).await?;
                if !truthy(&val) {
                    return Err(RuntimeControl::Throw(Value::str("is assertion failed")));
                }
                Ok(())
            }
        }
    }

    #[async_recursion::async_recursion]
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
    async fn execute_parallel_stream(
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

        // ── 3. Prepare shared state ────────────────────────────────────────
        let n = items.len();
        let sem = Arc::new(tokio::sync::Semaphore::new(concurrency));
        #[allow(clippy::type_complexity)]
        let all_results: Arc<std::sync::Mutex<Vec<(usize, Vec<Value>)>>> =
            Arc::new(std::sync::Mutex::new(Vec::with_capacity(n)));
        let first_error: Arc<std::sync::Mutex<Option<RuntimeControl>>> =
            Arc::new(std::sync::Mutex::new(None));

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

        // ── 5. Spawn one lightweight Tokio task per item ───────────────────
        //
        // Green-thread model: `Executor: Send` (unsafe impl) and every
        // `async_recursion` fn is now Send, so we use `tokio::spawn` instead
        // of `spawn_blocking`.  Benefits over the old model:
        //
        //  • No OS thread creation / destruction per item.
        //  • The semaphore `acquire_owned().await` yields cooperatively while
        //    waiting — the Tokio worker thread is freed to handle other
        //    requests, just like Go goroutines.
        //  • DB Connection background tasks live on the same multi-threaded
        //    runtime and are always driven — no WORKER_RT cross-runtime issues.
        //  • `limit:` is now a business-logic rate-limiter only; system
        //    stability is no longer dependent on keeping it small.
        let mut handles = Vec::with_capacity(n);

        for (idx, item) in items.into_iter().enumerate() {
            let sem = Arc::clone(&sem);
            let all_results = Arc::clone(&all_results);
            let first_error = Arc::clone(&first_error);
            let funcs = funcs.clone();
            let res = res.clone();
            let call_res = call_res.clone();
            let shared_env = Arc::clone(&shared_env);
            let shared_locals = Arc::clone(&shared_locals);
            let shared_frames = Arc::clone(&shared_frames);
            let body = Arc::clone(&body_arc);
            let param_name = Arc::clone(&param_owned);

            let jh = tokio::spawn(async move {
                // Cooperative permit acquisition: yields to the Tokio scheduler
                // while at capacity instead of parking an OS thread.
                let _permit = sem.acquire_owned().await.map_err(|_| ())?;

                let mut child = Executor::new_fast(funcs, res, call_res);
                // Clone from the shared snapshot (cheap: Vec clone from Arc deref).
                child.env = (*shared_env).clone();
                child.locals_slab = (*shared_locals).clone();
                child.frames = (*shared_frames).clone();
                child.env.define(param_name.to_string(), item);

                let mut emitted: Vec<Value> = Vec::new();
                let result = child
                    .execute_block_collecting_emits(&body, &mut emitted)
                    .await;

                match result {
                    Ok(()) | Err(RuntimeControl::Return(_)) | Err(RuntimeControl::Break) => {
                        all_results.lock().unwrap().push((idx, emitted));
                        Ok(())
                    }
                    Err(e) => {
                        let mut guard = first_error.lock().unwrap();
                        if guard.is_none() {
                            *guard = Some(e);
                        }
                        Err(())
                    }
                }
            });
            handles.push(jh);
        }

        // ── 6. Wait for all tasks ──────────────────────────────────────────
        for jh in handles {
            jh.await
                .map_err(|e| RuntimeControl::Error(format!("parallel worker panicked: {}", e)))?
                .ok(); // per-worker errors already stored in first_error
        }

        // ── 7. Propagate first error ───────────────────────────────────────
        {
            let mut guard = first_error.lock().unwrap();
            if let Some(e) = guard.take() {
                return Err(e);
            }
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

    /// Execute `block`, collecting all `emit` values into `emitted`.
    ///
    /// Unlike the normal executor, this method does **not** propagate
    /// `RuntimeControl::Emit` upward — it intercepts every emit (at any nesting
    /// level that bubbles up) and appends the value to `emitted`, then continues
    /// executing the next top-level statement in the block.
    ///
    /// A `return` or `break` statement causes this block to stop cleanly
    /// (returning `Ok(())`).  Any other error propagates normally.
    #[async_recursion::async_recursion]
    pub async fn execute_block_collecting_emits(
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
                    return Ok(());
                }
                Err(RuntimeControl::Return(_)) | Err(RuntimeControl::Break) => {
                    self.env.end_scope();
                    return Ok(());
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
                let v = self.eval_expr(value).await?;
                emitted.push(v);
                Ok(())
            }

            // Recurse into control-flow blocks so inner emits are also captured.
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_block_collecting_emits(then_, emitted).await
                } else if let Some(e) = else_ {
                    self.execute_block_collecting_emits(e, emitted).await
                } else {
                    Ok(())
                }
            }

            Stmt::While { cond, body, .. } => loop {
                let c = self.eval_expr(cond).await?;
                if !truthy(&c) {
                    break Ok(());
                }
                match self.execute_block_collecting_emits(body, emitted).await {
                    Ok(()) => {}
                    Err(RuntimeControl::Break) => break Ok(()),
                    Err(RuntimeControl::Continue) => continue,
                    Err(e) => break Err(e),
                }
            },

            Stmt::Loop { body, .. } => loop {
                match self.execute_block_collecting_emits(body, emitted).await {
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
                let iter_val = self.eval_expr(iterable).await?;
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
                    let res = self.execute_block_collecting_emits(body, emitted).await;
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

            Stmt::Block(inner) => self.execute_block_collecting_emits(inner, emitted).await,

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

    #[async_recursion::async_recursion]
    async fn execute_for_in(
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
                if let Some(ref tx) = self.sse_frame_sender {
                    if tx.is_closed() {
                        break; // Client disconnected
                    }
                }
            }

            return Ok(());
        }

        let iter_val = self.eval_expr(iterable).await?;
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

    #[async_recursion::async_recursion]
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

    #[async_recursion::async_recursion]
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

    #[async_recursion::async_recursion]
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

    #[async_recursion::async_recursion]
    async fn apply_lazy_ops_to_iter_item(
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
            }
        }
        Ok(Some(current))
    }

    #[async_recursion::async_recursion]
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

    // ── Event dispatch ────────────────────────────────────────

    /// Enable async event mode: events are queued instead of running inline.
    pub fn set_async_events(&mut self, enabled: bool) {
        self.async_events = enabled;
    }

    /// Take all pending events (drain), for the caller to dispatch in the background.
    pub fn take_pending_events(&mut self) -> Vec<PendingEvent> {
        std::mem::take(&mut self.pending_events)
    }

    /// Synchronously dispatch a single event to all matching handlers.
    #[async_recursion::async_recursion]
    async fn dispatch_event(
        &mut self,
        event_name: &str,
        event_data: &Value,
    ) -> Result<(), RuntimeControl> {
        let handlers = match self.funcs.get_event_handlers(event_name) {
            Some(h) => h.clone(), // clone to release borrow on self.funcs
            None => {
                eprintln!("[event] no handlers registered for '{event_name}'");
                return Ok(());
            }
        };

        for handler in &handlers {
            match handler {
                EventHandler::Block {
                    guard,
                    body,
                    local_count,
                    ..
                } => {
                    let base = self.locals_slab.len();
                    let slots = (*local_count as usize).max(1);
                    self.locals_slab.resize(base + slots, Value::null());
                    self.locals_slab[base] = event_data.clone(); // param at slot 0
                    self.frames.push(CallFrame { base });

                    // Evaluate guard condition (if present)
                    let should_run = if let Some(guard_expr) = guard {
                        match self.eval_expr(guard_expr).await {
                            Ok(v) => truthy(&v),
                            Err(RuntimeControl::Error(e)) => {
                                eprintln!("[event:{event_name}] guard error: {e}");
                                false
                            }
                            _ => false,
                        }
                    } else {
                        true
                    };

                    if should_run {
                        match self.execute_block(body).await {
                            Ok(()) | Err(RuntimeControl::Return(_)) => {}
                            Err(RuntimeControl::Error(e)) => {
                                eprintln!("[event:{event_name}] handler error: {e}");
                            }
                            _ => {} // ignore break/continue from handlers
                        }
                    }

                    self.frames.pop();
                    self.locals_slab.truncate(base);
                }
                EventHandler::Pipeline {
                    pipeline,
                    local_count,
                    ..
                } => {
                    // Pipeline handlers: wrap event data in a list so pipe operators
                    // (filter, map, each) can iterate over it.
                    let base = self.locals_slab.len();
                    let slots = (*local_count as usize).max(1);
                    self.locals_slab.resize(base + slots, Value::null());
                    self.locals_slab[base] = Value::list(vec![event_data.clone()]);
                    self.frames.push(CallFrame { base });

                    match self.eval_expr(pipeline).await {
                        Ok(_) => {}
                        Err(RuntimeControl::Error(e)) => {
                            eprintln!("[event:{event_name}] pipeline error: {e}");
                        }
                        _ => {}
                    }

                    self.frames.pop();
                    self.locals_slab.truncate(base);
                }
            }
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    async fn handle_event_thread(
        &mut self,
        fields: Vec<(String, SendValue)>,
        event_name: &str,
    ) -> Result<(), String> {
        let event_data = send_fields_to_value(&fields);
        self.dispatch_event(event_name, &event_data)
            .await
            .map_err(|e| match e {
                RuntimeControl::Error(msg) => msg,
                _ => format!("Unexpected control flow in event handler for '{event_name}'"),
            })
    }
    /// Run event handlers for a single event, using Send-safe data.
    /// Called from background threads — creates its own scope.
    #[async_recursion::async_recursion]
    pub async fn dispatch_events(&mut self, pending_events: &[PendingEvent]) -> Result<(), String> {
        for ev in pending_events {
            self.handle_event_thread(ev.fields.clone(), &ev.event_name)
                .await?;
        }
        Ok(())
    }

    /// Public entry-point for the EventBus: dispatch a single event from Send-safe data.
    /// Converts `SendValue` fields back to `Value` and runs all matching handlers.
    #[async_recursion::async_recursion]
    pub async fn dispatch_event_from_send(
        &mut self,
        event_name: &str,
        fields: &[(String, SendValue)],
    ) {
        let event_data = send_fields_to_value(fields);
        if let Err(e) = self.dispatch_event(event_name, &event_data).await {
            let msg = match e {
                RuntimeControl::Error(msg) => msg,
                _ => format!("Unexpected control flow in handler for '{event_name}'"),
            };
            eprintln!("[event-bus] {event_name}: {msg}");
        }
    }

    /// Collect all items from a stream by executing its body block.
    /// `emit` statements produce items; `break` or block completion ends the stream.
    /// If `limit` is Some(n), stop after collecting n items.
    #[async_recursion::async_recursion]
    async fn collect_stream_items(
        &mut self,
        stream_val: &Value,
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let stream_def = stream_val
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        // Save current env, replace with stream's captured env
        let prev_env = std::mem::replace(&mut self.env, saved_env);

        // Restore captured locals into a new call frame so the stream body
        // can access outer function params/lets via their resolved slots.
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        let mut items = Vec::new();
        self.env.begin_scope();

        let result = self
            .execute_stream_block_unified(&body, &mut items, limit, StreamMode::Collect)
            .await;

        self.env.end_scope();

        // Restore frames and locals
        self.frames = prev_frames;
        self.locals_slab.truncate(base);

        // Restore previous env
        self.env = prev_env;

        match result {
            Ok(()) => Ok(items),
            Err(RuntimeControl::Break) => Ok(items),
            Err(RuntimeControl::Return(_)) => Ok(items),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Throw(v)) => Err(RuntimeControl::Throw(v)),
            Err(RuntimeControl::Emit(_)) => Ok(items), // shouldn't happen
            Err(RuntimeControl::Continue) => Ok(items),
        }
    }

    /// Call a lambda value with the given arguments.
    /// Restores the lambda's captured env, binds params → args, evaluates the body expression.
    #[async_recursion::async_recursion]
    async fn call_lambda(
        &mut self,
        lambda: &LambdaDef,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        // Save current env and frames
        let prev_env = std::mem::replace(&mut self.env, lambda.env_snapshot.clone());
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();

        // Only push a call frame if there are captured locals.
        // Route handlers (FnExpr) don't use frames — their vars live in env.
        if !lambda.locals_snapshot.is_empty() {
            self.locals_slab.extend_from_slice(&lambda.locals_snapshot);
            self.frames.push(CallFrame { base });
        }

        // Bind params to args in env scope
        self.env.begin_scope();
        for (i, param) in lambda.params.iter().enumerate() {
            let val = args.get(i).cloned().unwrap_or(Value::null());
            self.env.define(param.clone(), val);
        }

        let result = self.eval_expr(&lambda.body).await;

        self.env.end_scope();

        // Restore
        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        result
    }

    #[async_recursion::async_recursion]
    async fn materialize_for_in_items(
        &mut self,
        iter_val: Value,
    ) -> Result<Vec<Value>, RuntimeControl> {
        if let Some(list) = iter_val.as_list() {
            return Ok(list.clone());
        }

        if iter_val.as_stream().is_some() || iter_val.as_lazy_stream().is_some() {
            return self.materialize_pipeline(&iter_val, &[], None).await;
        }

        Err(RuntimeControl::Error(
            "For-in loop expects a list or stream to iterate over".into(),
        ))
    }

    /// Materialize a lazy stream pipeline (with optional limit for early termination).
    /// Handles LazyStream, plain Stream, and List sources.
    #[async_recursion::async_recursion]
    async fn materialize_pipeline(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        // Flatten nested LazyStreams
        if let Some(lazy) = source.as_lazy_stream() {
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .materialize_pipeline(&lazy.source, &all_ops, limit)
                .await;
        }

        // Stream source: execute body with ops applied per-emit for true laziness
        if source.as_stream().is_some() {
            return self.collect_stream_with_ops(source, ops, limit).await;
        }

        // List source: iterate items, apply ops, collect with limit
        if source.as_list().is_some() {
            return self.apply_ops_to_items(source, ops, limit).await;
        }

        Err(RuntimeControl::Error(
            "Pipeline source must be a stream or list".into(),
        ))
    }

    /// Apply pipeline ops to a list of items, with optional early termination.
    #[async_recursion::async_recursion]
    async fn apply_ops_to_items(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let mut result = Vec::new();
        let mut idx = 0usize;
        'outer: loop {
            self.check_cancelled()?;
            let next = match source.as_list() {
                Some(items) => items.get(idx).cloned(),
                None => None,
            };
            let Some(mut current) = next else {
                break;
            };
            idx += 1;
            for op in ops {
                match op {
                    LazyOp::Map(lambda) => {
                        current = self.call_lambda(lambda, &[current]).await?;
                    }
                    LazyOp::Filter(lambda) => {
                        let test = self.call_lambda(lambda, &[current.clone()]).await?;
                        if !truthy(&test) {
                            continue 'outer;
                        }
                    }
                    LazyOp::Each(lambda) => {
                        self.call_lambda(lambda, &[current.clone()]).await?;
                    }
                }
            }
            result.push(current);
            if let Some(max) = limit
                && result.len() >= max
            {
                break;
            }
        }
        Ok(result)
    }

    fn default_async_concurrency(item_count: usize) -> usize {
        let workers = std::thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(4);
        (workers * 16).clamp(16, 256).min(item_count.max(1))
    }

    fn async_call_limit() -> usize {
        configured_usize_env("RYO_ASYNC_CALL_LIMIT").unwrap_or(256)
    }

    fn async_discard_stream_byte_budget() -> usize {
        configured_usize_env("RYO_ASYNC_STREAM_IN_FLIGHT_BYTES").unwrap_or(64 * 1024 * 1024)
    }

    /// Returns `(cap, explicit)` where `explicit` is true when the caller has
    /// set `RYO_ASYNC_STREAM_ITEM_CAP` themselves.  When explicit, the cap is
    /// used as a hard collection limit and the overflow guard is suppressed.
    fn async_stream_item_cap() -> (usize, bool) {
        match configured_usize_env("RYO_ASYNC_STREAM_ITEM_CAP") {
            Some(cap) => (cap, true),
            None => (50_000, false),
        }
    }

    fn async_concurrency(
        limit: Option<&Value>,
        item_count: usize,
    ) -> Result<usize, RuntimeControl> {
        let requested = if let Some(limit) = limit {
            let n = limit
                .as_number()
                .ok_or_else(|| RuntimeControl::Error("async() limit must be a number".into()))?;
            if !n.is_finite() {
                return Err(RuntimeControl::Error(
                    "async() limit must be a finite number".into(),
                ));
            }
            (n as usize).max(1)
        } else {
            Self::default_async_concurrency(item_count)
        };
        Ok(requested
            .min(item_count.max(1))
            .min(Self::async_call_limit().max(1)))
    }

    async fn async_map_iterable(
        &mut self,
        source: &Value,
        lambda: &LambdaDef,
        limit: Option<&Value>,
    ) -> Result<Value, RuntimeControl> {
        if source.as_lazy_stream().is_none()
            && source.as_stream().is_none()
            && source.as_list().is_none()
        {
            return Err(RuntimeControl::Error(
                "async() first argument must be a list, stream, or lazy stream".into(),
            ));
        }

        let items = if source.as_list().is_some() {
            self.materialize_pipeline(source, &[], None).await?
        } else {
            let (cap, explicit) = Self::async_stream_item_cap();
            if explicit {
                // Caller opted in: collect at most `cap` items, no overflow guard.
                self.materialize_pipeline(source, &[], Some(cap)).await?
            } else {
                // Default safety net: probe one beyond cap to detect unbounded streams.
                let probe_limit = cap.saturating_add(1);
                let items = self
                    .materialize_pipeline(source, &[], Some(probe_limit))
                    .await?;
                if items.len() > cap {
                    return Err(RuntimeControl::Error(format!(
                        "async() over streams must be bounded before async(); collected more than {cap} items. Use take(n) before async() or raise RYO_ASYNC_STREAM_ITEM_CAP."
                    )));
                }
                items
            }
        };
        let results = self.apply_lambda_concurrently(items, lambda, limit).await?;
        Ok(Value::list(results))
    }

    async fn async_each_iterable(
        &mut self,
        source: &Value,
        lambda: &LambdaDef,
        limit: Option<&Value>,
    ) -> Result<(), RuntimeControl> {
        if source.as_lazy_stream().is_none()
            && source.as_stream().is_none()
            && source.as_list().is_none()
        {
            return Err(RuntimeControl::Error(
                "async() first argument must be a list, stream, or lazy stream".into(),
            ));
        }

        let list_len = source.as_list().map(|items| items.len());
        let concurrency = Self::async_concurrency(limit, list_len.unwrap_or(usize::MAX))?;
        let mut scheduler = AsyncDiscardScheduler::new(
            concurrency,
            Self::async_discard_stream_byte_budget(),
            lambda,
        );
        let mut produced = 0usize;

        if source.as_list().is_some() {
            self.for_each_iterable_item_with_async_discard(
                source,
                &[],
                None,
                &mut produced,
                &mut scheduler,
            )
            .await?;
            return self.finish_async_discard_scheduler(&mut scheduler).await;
        }

        let (cap, explicit) = Self::async_stream_item_cap();
        let source_limit = if explicit {
            Some(cap)
        } else {
            Some(cap.saturating_add(1))
        };

        self.for_each_iterable_item_with_async_discard(
            source,
            &[],
            source_limit,
            &mut produced,
            &mut scheduler,
        )
        .await?;
        self.finish_async_discard_scheduler(&mut scheduler).await?;

        if !explicit && produced > cap {
            return Err(RuntimeControl::Error(format!(
                "async() over streams must be bounded before async(); collected more than {cap} items. Use take(n) before async() or raise RYO_ASYNC_STREAM_ITEM_CAP."
            )));
        }

        Ok(())
    }

    async fn apply_lambda_concurrently(
        &mut self,
        items: Vec<Value>,
        lambda: &LambdaDef,
        limit: Option<&Value>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let item_count = items.len();
        if item_count == 0 {
            return Ok(Vec::new());
        }

        let concurrency = Self::async_concurrency(limit, item_count)?;
        if let Some(plan) = self.try_build_async_db_map_plan(lambda)? {
            return Self::apply_db_map_plan_concurrently(items, plan, concurrency).await;
        }

        if concurrency == 1 || tokio::runtime::Handle::try_current().is_err() {
            let mut results = Vec::with_capacity(item_count);
            for item in items {
                results.push(self.call_lambda(lambda, &[item]).await?);
            }
            return Ok(results);
        }

        let funcs = self.funcs.clone();
        let resolutions = self.resolutions.clone();
        let call_resolutions = self.call_resolutions.clone();
        let cancel_flag = self.cancel_flag.clone();
        let lambda = Arc::new(lambda.clone());

        // Green-thread style fan-out: keep all work cooperative within the
        // current async runtime task instead of spawning Send tasks that may
        // migrate across OS threads.
        // Each child executor starts fresh — call_lambda immediately replaces
        // env/locals/frames from lambda.env_snapshot/locals_snapshot, so no
        // parent state needs to be copied into the child.
        let mut in_flight = FuturesUnordered::<
            std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = Result<(usize, Value), RuntimeControl>> + Send,
                >,
            >,
        >::new();
        let mut iter = items.into_iter().enumerate();
        let mut results = vec![None; item_count];

        while in_flight.len() < concurrency {
            let Some((idx, item)) = iter.next() else {
                break;
            };

            let funcs = funcs.clone();
            let resolutions = resolutions.clone();
            let call_resolutions = call_resolutions.clone();
            let cancel_flag = cancel_flag.clone();
            let lambda = Arc::clone(&lambda);

            in_flight.push(Box::pin(async move {
                let mut child = Executor::new_lambda_child(funcs, resolutions, call_resolutions);
                child.set_cancel_flag(cancel_flag);
                child
                    .call_lambda(lambda.as_ref(), &[item])
                    .await
                    .map(|value| (idx, value))
            }));
        }

        while let Some(next_result) = in_flight.next().await {
            let (idx, value) = next_result?;
            results[idx] = Some(value);

            if let Some((next_idx, next_item)) = iter.next() {
                let funcs = funcs.clone();
                let resolutions = resolutions.clone();
                let call_resolutions = call_resolutions.clone();
                let cancel_flag = cancel_flag.clone();
                let lambda = Arc::clone(&lambda);

                in_flight.push(Box::pin(async move {
                    let mut child =
                        Executor::new_lambda_child(funcs, resolutions, call_resolutions);
                    child.set_cancel_flag(cancel_flag);
                    child
                        .call_lambda(lambda.as_ref(), &[next_item])
                        .await
                        .map(|value| (next_idx, value))
                }));
            }
        }

        Ok(results
            .into_iter()
            .map(|v| v.unwrap_or_else(Value::null))
            .collect())
    }

    fn enqueue_async_discard_item(&self, scheduler: &mut AsyncDiscardScheduler, item: Value) {
        let funcs = self.funcs.clone();
        let resolutions = self.resolutions.clone();
        let call_resolutions = self.call_resolutions.clone();
        let cancel_flag = self.cancel_flag.clone();
        let lambda = Arc::clone(&scheduler.lambda);
        let item_bytes = item.as_bytes_val().map(|bytes| bytes.len()).unwrap_or(0);

        scheduler.in_flight_bytes = scheduler.in_flight_bytes.saturating_add(item_bytes);

        scheduler.in_flight.push(Box::pin(async move {
            let mut child = Executor::new_lambda_child(funcs, resolutions, call_resolutions);
            child.set_cancel_flag(cancel_flag);
            let result = child
                .call_lambda(lambda.as_ref(), &[item])
                .await
                .map(|_| ());
            (item_bytes, result)
        }));
    }

    async fn push_async_discard_item(
        &mut self,
        scheduler: &mut AsyncDiscardScheduler,
        item: Value,
    ) -> Result<(), RuntimeControl> {
        let item_bytes = item.as_bytes_val().map(|bytes| bytes.len()).unwrap_or(0);

        while scheduler.in_flight.len() >= scheduler.concurrency
            || (item_bytes > 0
                && scheduler.in_flight_bytes > 0
                && scheduler.in_flight_bytes.saturating_add(item_bytes)
                    > scheduler.max_in_flight_bytes)
        {
            let Some((completed_bytes, next_result)) = scheduler.in_flight.next().await else {
                break;
            };
            scheduler.in_flight_bytes = scheduler.in_flight_bytes.saturating_sub(completed_bytes);
            next_result?;
        }

        self.enqueue_async_discard_item(scheduler, item);
        Ok(())
    }

    async fn finish_async_discard_scheduler(
        &mut self,
        scheduler: &mut AsyncDiscardScheduler,
    ) -> Result<(), RuntimeControl> {
        while let Some((completed_bytes, next_result)) = scheduler.in_flight.next().await {
            scheduler.in_flight_bytes = scheduler.in_flight_bytes.saturating_sub(completed_bytes);
            next_result?;
        }
        Ok(())
    }

    async fn try_execute_discard_async_expr(
        &mut self,
        expr: &Expr,
    ) -> Result<bool, RuntimeControl> {
        match &expr.kind {
            ExprKind::Call(callee, args) => {
                if let ExprKind::Ident(name) = &callee.kind {
                    if name == "async" && (args.len() == 2 || args.len() == 3) {
                        let source = self.eval_expr(args[0].expr()).await?;
                        let lambda_val = self.eval_expr(args[1].expr()).await?;
                        let lambda = lambda_val
                            .as_lambda()
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "async() second argument must be a lambda".into(),
                                )
                            })?
                            .clone();
                        let limit_val = if args.len() == 3 {
                            Some(self.eval_expr(args[2].expr()).await?)
                        } else {
                            None
                        };
                        self.async_each_iterable(&source, &lambda, limit_val.as_ref())
                            .await?;
                        return Ok(true);
                    }
                }

                if let ExprKind::Member(obj, method_name) = &callee.kind {
                    if method_name == "async" && (args.len() == 1 || args.len() == 2) {
                        let source = self.eval_expr(obj).await?;
                        if source.as_list().is_some()
                            || source.as_stream().is_some()
                            || source.as_lazy_stream().is_some()
                        {
                            let lambda_val = self.eval_expr(args[0].expr()).await?;
                            let lambda = lambda_val
                                .as_lambda()
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "async() second argument must be a lambda".into(),
                                    )
                                })?
                                .clone();
                            let limit_val = if args.len() == 2 {
                                Some(self.eval_expr(args[1].expr()).await?)
                            } else {
                                None
                            };
                            self.async_each_iterable(&source, &lambda, limit_val.as_ref())
                                .await?;
                            return Ok(true);
                        }
                    }
                }

                if let ExprKind::OptMember(obj, method_name) = &callee.kind {
                    if method_name == "async" && (args.len() == 1 || args.len() == 2) {
                        let source = self.eval_expr(obj).await?;
                        if source.is_null() {
                            return Ok(true);
                        }
                        if source.as_list().is_some()
                            || source.as_stream().is_some()
                            || source.as_lazy_stream().is_some()
                        {
                            let lambda_val = self.eval_expr(args[0].expr()).await?;
                            let lambda = lambda_val
                                .as_lambda()
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "async() second argument must be a lambda".into(),
                                    )
                                })?
                                .clone();
                            let limit_val = if args.len() == 2 {
                                Some(self.eval_expr(args[1].expr()).await?)
                            } else {
                                None
                            };
                            self.async_each_iterable(&source, &lambda, limit_val.as_ref())
                                .await?;
                            return Ok(true);
                        }
                    }
                }

                Ok(false)
            }

            ExprKind::Pipe(left, right) => {
                if let ExprKind::Call(callee, args) = &right.kind {
                    if let ExprKind::Ident(name) = &callee.kind {
                        if name == "async" && (args.len() == 1 || args.len() == 2) {
                            let source = self.eval_expr(left).await?;
                            let lambda_val = self.eval_expr(args[0].expr()).await?;
                            let lambda = lambda_val
                                .as_lambda()
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "async() second argument must be a lambda".into(),
                                    )
                                })?
                                .clone();
                            let limit_val = if args.len() == 2 {
                                Some(self.eval_expr(args[1].expr()).await?)
                            } else {
                                None
                            };
                            self.async_each_iterable(&source, &lambda, limit_val.as_ref())
                                .await?;
                            return Ok(true);
                        }
                    }
                }

                Ok(false)
            }

            _ => Ok(false),
        }
    }

    fn strip_force_throw_expr(expr: &Expr) -> &Expr {
        match &expr.kind {
            ExprKind::ForceThrow(inner) => Self::strip_force_throw_expr(inner),
            _ => expr,
        }
    }

    fn block_return_expr(block: &Block) -> Option<&Expr> {
        let [stmt] = block.stmts.as_slice() else {
            return None;
        };
        match stmt {
            Stmt::Return { value, .. } | Stmt::Expr { expr: value, .. } => Some(value),
            _ => None,
        }
    }

    fn arg_is_ident(arg: &Arg, name: &str) -> bool {
        matches!(&arg.expr().kind, ExprKind::Ident(ident) if ident == name)
    }

    fn arg_is_single_ident_list(arg: &Arg, name: &str) -> bool {
        match &arg.expr().kind {
            ExprKind::List(items) if items.len() == 1 => {
                matches!(&items[0].kind, ExprKind::Ident(ident) if ident == name)
            }
            _ => false,
        }
    }

    fn try_build_async_db_map_plan(
        &mut self,
        lambda: &LambdaDef,
    ) -> Result<Option<CachedDbPlan>, RuntimeControl> {
        let [lambda_param] = lambda.params.as_slice() else {
            return Ok(None);
        };

        let body = Self::strip_force_throw_expr(&lambda.body);
        let ExprKind::Call(callee, lambda_args) = &body.kind else {
            return Ok(None);
        };
        let ExprKind::Ident(fn_name) = &callee.kind else {
            return Ok(None);
        };
        let [db_arg, item_arg] = lambda_args.as_slice() else {
            return Ok(None);
        };
        if !Self::arg_is_ident(item_arg, lambda_param) {
            return Ok(None);
        }

        let receiver = match &db_arg.expr().kind {
            ExprKind::Ident(name) => lambda
                .env_snapshot
                .get(name)
                .or_else(|| self.env.get(name))
                .unwrap_or_else(Value::null),
            _ => return Ok(None),
        };
        let Some(config_name) = Self::database_config_name_from_receiver(&receiver) else {
            return Ok(None);
        };

        let Some(fn_idx) = self.funcs.get_index(fn_name) else {
            return Ok(None);
        };
        let Some((call_id, method, sql)) = ({
            let fn_decl = self.funcs.get(fn_idx);
            let [db_param, item_param] = fn_decl.params.as_slice() else {
                return Ok(None);
            };
            let Some(return_expr) = Self::block_return_expr(&fn_decl.body) else {
                return Ok(None);
            };
            let return_expr = Self::strip_force_throw_expr(return_expr);
            let ExprKind::Call(db_callee, db_args) = &return_expr.kind else {
                return Ok(None);
            };
            let ExprKind::Member(db_receiver, method_name) = &db_callee.kind else {
                return Ok(None);
            };
            let ExprKind::Ident(receiver_name) = &db_receiver.kind else {
                return Ok(None);
            };
            if receiver_name != &db_param.name {
                return Ok(None);
            }

            let Some(method) = DatabaseMethod::parse(method_name) else {
                return Ok(None);
            };
            if !matches!(
                method,
                DatabaseMethod::Query | DatabaseMethod::QueryOne | DatabaseMethod::Execute
            ) {
                return Ok(None);
            }
            let Some(sql) = static_sql_arg(db_args) else {
                return Ok(None);
            };
            let Some(params_arg) = db_args.get(1) else {
                return Ok(None);
            };
            if !Self::arg_is_ident(params_arg, &item_param.name)
                && !Self::arg_is_single_ident_list(params_arg, &item_param.name)
            {
                return Ok(None);
            }

            Some((return_expr.id.0, method, sql.to_string()))
        }) else {
            return Ok(None);
        };

        self.get_database_plan(call_id, &config_name, method, &sql)
            .map(Some)
    }

    async fn apply_db_map_plan_concurrently(
        items: Vec<Value>,
        plan: CachedDbPlan,
        concurrency: usize,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let item_count = items.len();
        if concurrency == 1 || tokio::runtime::Handle::try_current().is_err() {
            let mut results = Vec::with_capacity(item_count);
            for item in items {
                results.push(
                    Self::execute_database_plan_params(&plan, std::slice::from_ref(&item)).await?,
                );
            }
            return Ok(results);
        }

        let plan = Arc::new(plan);
        let mut in_flight = FuturesUnordered::<
            std::pin::Pin<
                Box<
                    dyn std::future::Future<Output = Result<(usize, Value), RuntimeControl>> + Send,
                >,
            >,
        >::new();
        let mut iter = items.into_iter().enumerate();
        let mut results = vec![None; item_count];

        while in_flight.len() < concurrency {
            let Some((idx, item)) = iter.next() else {
                break;
            };
            let plan = Arc::clone(&plan);
            in_flight.push(Box::pin(async move {
                let params = [item];
                Self::execute_database_plan_params(&plan, &params)
                    .await
                    .map(|value| (idx, value))
            }));
        }

        while let Some(next_result) = in_flight.next().await {
            let (idx, value) = next_result?;
            results[idx] = Some(value);

            if let Some((next_idx, next_item)) = iter.next() {
                let plan = Arc::clone(&plan);
                in_flight.push(Box::pin(async move {
                    let params = [next_item];
                    Self::execute_database_plan_params(&plan, &params)
                        .await
                        .map(|value| (next_idx, value))
                }));
            }
        }

        Ok(results
            .into_iter()
            .map(|value| value.unwrap_or_else(Value::null))
            .collect())
    }

    /// Execute a stream body with pipeline ops applied to each emitted value.
    /// Truly lazy: stops executing the stream body as soon as `limit` items pass the pipeline.
    #[async_recursion::async_recursion]
    async fn collect_stream_with_ops(
        &mut self,
        stream_val: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let stream_def = stream_val
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();
        let ops = ops.to_vec();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        // Store ops on self so execute_stream_stmt_piped can access them
        let prev_pipeline_ops = std::mem::replace(&mut self.pipeline_ops, ops);

        let mut items = Vec::new();
        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_unified(&body, &mut items, limit, StreamMode::Piped)
            .await;
        self.env.end_scope();

        self.pipeline_ops = prev_pipeline_ops;
        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        match exec_result {
            Ok(())
            | Err(RuntimeControl::Break)
            | Err(RuntimeControl::Return(_))
            | Err(RuntimeControl::Emit(_))
            | Err(RuntimeControl::Continue) => Ok(items),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Throw(v)) => Err(RuntimeControl::Throw(v)),
        }
    }

    #[allow(dead_code)]
    #[async_recursion::async_recursion]
    async fn process_stream_item_with_ops<F>(
        &mut self,
        value: Value,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl> + Send,
    {
        self.check_cancelled()?;
        let mut current = value;
        for op in ops {
            self.check_cancelled()?;
            match op {
                LazyOp::Map(lambda) => {
                    current = self.call_lambda(lambda, &[current]).await?;
                }
                LazyOp::Filter(lambda) => {
                    let test = self.call_lambda(lambda, &[current.clone()]).await?;
                    if !truthy(&test) {
                        return Ok(());
                    }
                }
                LazyOp::Each(lambda) => {
                    self.call_lambda(lambda, &[current.clone()]).await?;
                }
            }
        }

        on_item(self, current)?;
        *produced += 1;
        if let Some(max) = limit
            && *produced >= max
        {
            return Err(RuntimeControl::Break);
        }
        Ok(())
    }

    /// Fold one item into an accumulator after applying lazy pipeline ops.
    #[async_recursion::async_recursion]
    async fn reduce_item_with_ops(
        &mut self,
        mut current: Value,
        ops: &[LazyOp],
        reducer: &LambdaDef,
        acc: &mut Value,
    ) -> Result<(), RuntimeControl> {
        self.check_cancelled()?;
        for op in ops {
            self.check_cancelled()?;
            match op {
                LazyOp::Map(lambda) => {
                    current = self.call_lambda(lambda, &[current]).await?;
                }
                LazyOp::Filter(lambda) => {
                    let test = self.call_lambda(lambda, &[current.clone()]).await?;
                    if !truthy(&test) {
                        return Ok(());
                    }
                }
                LazyOp::Each(lambda) => {
                    self.call_lambda(lambda, &[current.clone()]).await?;
                }
            }
        }

        let prev_acc = std::mem::replace(acc, Value::null());
        *acc = self.call_lambda(reducer, &[prev_acc, current]).await?;
        Ok(())
    }

    /// Execute a stream block and fold each emitted value into `acc`.
    #[async_recursion::async_recursion]
    async fn execute_stream_block_reduce(
        &mut self,
        block: &Block,
        ops: &[LazyOp],
        reducer: &LambdaDef,
        acc: &mut Value,
    ) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.check_cancelled()?;
            self.execute_stream_stmt_reduce(stmt, ops, reducer, acc)
                .await?;
        }
        Ok(())
    }

    /// Execute one statement in reduce-stream mode.
    #[async_recursion::async_recursion]
    async fn execute_stream_stmt_reduce(
        &mut self,
        stmt: &Stmt,
        ops: &[LazyOp],
        reducer: &LambdaDef,
        acc: &mut Value,
    ) -> Result<(), RuntimeControl> {
        match stmt {
            Stmt::Emit { value, .. } => {
                self.check_cancelled()?;
                let value = self.eval_expr(value).await?;
                self.reduce_item_with_ops(value, ops, reducer, acc).await
            }
            Stmt::EmitFrom { value, .. } => {
                let source = self.eval_expr(value).await?;
                self.reduce_iterable_with_ops(&source, ops, reducer, acc)
                    .await
            }
            Stmt::While { cond, body, .. } => {
                loop {
                    self.check_cancelled()?;
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_reduce(body, ops, reducer, acc)
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }
            Stmt::Loop { body, .. } => {
                loop {
                    self.check_cancelled()?;
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_reduce(body, ops, reducer, acc)
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_stream_block_reduce(then_, ops, reducer, acc)
                        .await
                } else if let Some(e) = else_ {
                    self.execute_stream_block_reduce(e, ops, reducer, acc).await
                } else {
                    Ok(())
                }
            }
            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                let name = match &variable.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => {
                        return Err(RuntimeControl::Error(
                            "For-in loop variable must be an identifier".into(),
                        ));
                    }
                };

                let iter_val = self.eval_expr(iterable).await?;
                let loop_items = self.materialize_for_in_items(iter_val).await?;
                let index_name = index_variable.as_ref().and_then(|expr| match &expr.kind {
                    ExprKind::Ident(name) => Some(name.clone()),
                    _ => None,
                });

                for (index, item) in loop_items.into_iter().enumerate() {
                    self.check_cancelled()?;
                    self.env.begin_scope();
                    self.env.define(name.clone(), item);
                    if let Some(index_name) = &index_name {
                        self.env
                            .define(index_name.clone(), Value::number(index as f64));
                    }
                    let body_res = self
                        .execute_stream_block_reduce(body, ops, reducer, acc)
                        .await;
                    self.env.end_scope();
                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
                Ok(())
            }
            other => self.execute_stmt(other).await,
        }
    }

    /// Fold over list/stream/lazy-stream sources with optional lazy ops.
    #[async_recursion::async_recursion]
    async fn reduce_iterable_with_ops(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        reducer: &LambdaDef,
        acc: &mut Value,
    ) -> Result<(), RuntimeControl> {
        if let Some(lazy) = source.as_lazy_stream() {
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .reduce_iterable_with_ops(&lazy.source, &all_ops, reducer, acc)
                .await;
        }

        if source.as_list().is_some() {
            let mut idx = 0usize;
            loop {
                self.check_cancelled()?;
                let next = match source.as_list() {
                    Some(items) => items.get(idx).cloned(),
                    None => None,
                };
                let Some(item) = next else {
                    break;
                };
                idx += 1;
                self.reduce_item_with_ops(item, ops, reducer, acc).await?;
            }
            return Ok(());
        }

        let stream_def = source
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_reduce(&body, ops, reducer, acc)
            .await;
        self.env.end_scope();

        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        match exec_result {
            Ok(())
            | Err(RuntimeControl::Break)
            | Err(RuntimeControl::Return(_))
            | Err(RuntimeControl::Emit(_))
            | Err(RuntimeControl::Continue) => Ok(()),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Throw(v)) => Err(RuntimeControl::Throw(v)),
        }
    }

    #[async_recursion::async_recursion]
    async fn process_stream_item_with_async_discard(
        &mut self,
        value: Value,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        scheduler: &mut AsyncDiscardScheduler,
    ) -> Result<(), RuntimeControl> {
        self.check_cancelled()?;
        let mut current = value;
        for op in ops {
            self.check_cancelled()?;
            match op {
                LazyOp::Map(lambda) => {
                    current = self.call_lambda(lambda, &[current]).await?;
                }
                LazyOp::Filter(lambda) => {
                    let test = self.call_lambda(lambda, &[current.clone()]).await?;
                    if !truthy(&test) {
                        return Ok(());
                    }
                }
                LazyOp::Each(lambda) => {
                    self.call_lambda(lambda, &[current.clone()]).await?;
                }
            }
        }

        self.push_async_discard_item(scheduler, current).await?;
        *produced += 1;
        if let Some(max) = limit
            && *produced >= max
        {
            return Err(RuntimeControl::Break);
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    async fn for_each_iterable_item_with_async_discard(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        scheduler: &mut AsyncDiscardScheduler,
    ) -> Result<(), RuntimeControl> {
        if let Some(lazy) = source.as_lazy_stream() {
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .for_each_iterable_item_with_async_discard(
                    &lazy.source,
                    &all_ops,
                    limit,
                    produced,
                    scheduler,
                )
                .await;
        }

        if source.as_list().is_some() {
            let mut idx = 0usize;
            loop {
                let next = match source.as_list() {
                    Some(items) => items.get(idx).cloned(),
                    None => None,
                };
                let Some(item) = next else {
                    break;
                };
                idx += 1;
                self.process_stream_item_with_async_discard(item, ops, limit, produced, scheduler)
                    .await?;
            }
            return Ok(());
        }

        let stream_def = source
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_with_async_discard(&body, ops, limit, produced, scheduler)
            .await;
        self.env.end_scope();

        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        match exec_result {
            Ok(())
            | Err(RuntimeControl::Break)
            | Err(RuntimeControl::Return(_))
            | Err(RuntimeControl::Emit(_))
            | Err(RuntimeControl::Continue) => Ok(()),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Throw(v)) => Err(RuntimeControl::Throw(v)),
        }
    }

    #[async_recursion::async_recursion]
    async fn execute_stream_block_with_async_discard(
        &mut self,
        block: &Block,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        scheduler: &mut AsyncDiscardScheduler,
    ) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.check_cancelled()?;
            self.execute_stream_stmt_with_async_discard(stmt, ops, limit, produced, scheduler)
                .await?;
            if let Some(max) = limit
                && *produced >= max
            {
                return Err(RuntimeControl::Break);
            }
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    async fn execute_stream_stmt_with_async_discard(
        &mut self,
        stmt: &Stmt,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        scheduler: &mut AsyncDiscardScheduler,
    ) -> Result<(), RuntimeControl> {
        match stmt {
            Stmt::Emit { value, .. } => {
                self.check_cancelled()?;
                let value = self.eval_expr(value).await?;
                self.process_stream_item_with_async_discard(value, ops, limit, produced, scheduler)
                    .await
            }
            Stmt::EmitFrom { value, .. } => {
                let source = self.eval_expr(value).await?;
                self.for_each_iterable_item_with_async_discard(
                    &source, ops, limit, produced, scheduler,
                )
                .await
            }
            Stmt::While { cond, body, .. } => {
                loop {
                    self.check_cancelled()?;
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_with_async_discard(
                            body, ops, limit, produced, scheduler,
                        )
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && *produced >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }
            Stmt::Loop { body, .. } => {
                loop {
                    self.check_cancelled()?;
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_with_async_discard(
                            body, ops, limit, produced, scheduler,
                        )
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && *produced >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_stream_block_with_async_discard(
                        then_, ops, limit, produced, scheduler,
                    )
                    .await
                } else if let Some(e) = else_ {
                    self.execute_stream_block_with_async_discard(e, ops, limit, produced, scheduler)
                        .await
                } else {
                    Ok(())
                }
            }
            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                let name = match &variable.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => {
                        return Err(RuntimeControl::Error(
                            "For-in loop variable must be an identifier".into(),
                        ));
                    }
                };
                let index_name = index_variable.as_ref().and_then(|expr| match &expr.kind {
                    ExprKind::Ident(name) => Some(name.clone()),
                    _ => None,
                });
                let iter_val = self.eval_expr(iterable).await?;
                if let Some(list_items) = iter_val.as_list() {
                    let mut idx = 0usize;
                    loop {
                        self.check_cancelled()?;
                        let Some(item) = list_items.get(idx).cloned() else {
                            break;
                        };
                        idx += 1;
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
                        if let Some(index_name) = &index_name {
                            self.env
                                .define(index_name.clone(), Value::number((idx - 1) as f64));
                        }
                        let body_res = self
                            .execute_stream_block_with_async_discard(
                                body, ops, limit, produced, scheduler,
                            )
                            .await;
                        self.env.end_scope();
                        match body_res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                        if let Some(max) = limit
                            && *produced >= max
                        {
                            return Err(RuntimeControl::Break);
                        }
                    }
                }
                Ok(())
            }
            other => self.execute_stmt(other).await,
        }
    }

    #[allow(dead_code)]
    #[async_recursion::async_recursion]
    pub async fn for_each_iterable_item_with_ops<F>(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl> + Send,
    {
        if let Some(lazy) = source.as_lazy_stream() {
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .for_each_iterable_item_with_ops(&lazy.source, &all_ops, limit, produced, on_item)
                .await;
        }

        if source.as_list().is_some() {
            let mut idx = 0usize;
            loop {
                let next = match source.as_list() {
                    Some(items) => items.get(idx).cloned(),
                    None => None,
                };
                let Some(item) = next else {
                    break;
                };
                idx += 1;
                self.process_stream_item_with_ops(item, ops, limit, produced, on_item)
                    .await?;
            }
            return Ok(());
        }

        let stream_def = source
            .as_stream()
            .ok_or_else(|| RuntimeControl::Error("Expected stream value".into()))?;

        let body = stream_def.body.clone();
        let saved_env = stream_def.env_snapshot.clone();
        let captured_locals = stream_def.locals_snapshot.clone();

        let prev_env = std::mem::replace(&mut self.env, saved_env);
        let base = self.locals_slab.len();
        let prev_frames = self.frames.clone();
        self.locals_slab.extend_from_slice(&captured_locals);
        self.frames.push(CallFrame { base });

        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_with_consumer(&body, ops, limit, produced, on_item)
            .await;
        self.env.end_scope();

        self.frames = prev_frames;
        self.locals_slab.truncate(base);
        self.env = prev_env;

        match exec_result {
            Ok(())
            | Err(RuntimeControl::Break)
            | Err(RuntimeControl::Return(_))
            | Err(RuntimeControl::Emit(_))
            | Err(RuntimeControl::Continue) => Ok(()),
            Err(RuntimeControl::Error(e)) => Err(RuntimeControl::Error(e)),
            Err(RuntimeControl::Throw(v)) => Err(RuntimeControl::Throw(v)),
        }
    }

    #[allow(dead_code)]
    #[async_recursion::async_recursion]
    async fn execute_stream_block_with_consumer<F>(
        &mut self,
        block: &Block,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl> + Send,
    {
        for stmt in &block.stmts {
            self.check_cancelled()?;
            self.execute_stream_stmt_with_consumer(stmt, ops, limit, produced, on_item)
                .await?;
            if let Some(max) = limit
                && *produced >= max
            {
                return Err(RuntimeControl::Break);
            }
        }
        Ok(())
    }

    #[allow(dead_code)]
    #[async_recursion::async_recursion]
    async fn execute_stream_stmt_with_consumer<F>(
        &mut self,
        stmt: &Stmt,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl> + Send,
    {
        match stmt {
            Stmt::Emit { value, .. } => {
                self.check_cancelled()?;
                let value = self.eval_expr(value).await?;
                self.process_stream_item_with_ops(value, ops, limit, produced, on_item)
                    .await
            }
            Stmt::EmitFrom { value, .. } => {
                let source = self.eval_expr(value).await?;
                self.for_each_iterable_item_with_ops(&source, ops, limit, produced, on_item)
                    .await
            }
            Stmt::While { cond, body, .. } => {
                loop {
                    self.check_cancelled()?;
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_with_consumer(body, ops, limit, produced, on_item)
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && *produced >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }
            Stmt::Loop { body, .. } => {
                loop {
                    self.check_cancelled()?;
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_with_consumer(body, ops, limit, produced, on_item)
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && *produced >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }
            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_stream_block_with_consumer(then_, ops, limit, produced, on_item)
                        .await
                } else if let Some(e) = else_ {
                    self.execute_stream_block_with_consumer(e, ops, limit, produced, on_item)
                        .await
                } else {
                    Ok(())
                }
            }
            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
                let name = match &variable.kind {
                    ExprKind::Ident(name) => name.clone(),
                    _ => {
                        return Err(RuntimeControl::Error(
                            "For-in loop variable must be an identifier".into(),
                        ));
                    }
                };
                let index_name = index_variable.as_ref().and_then(|expr| match &expr.kind {
                    ExprKind::Ident(name) => Some(name.clone()),
                    _ => None,
                });
                let iter_val = self.eval_expr(iterable).await?;
                if let Some(list_items) = iter_val.as_list() {
                    let mut idx = 0usize;
                    loop {
                        self.check_cancelled()?;
                        let Some(item) = list_items.get(idx).cloned() else {
                            break;
                        };
                        idx += 1;
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
                        if let Some(index_name) = &index_name {
                            self.env
                                .define(index_name.clone(), Value::number((idx - 1) as f64));
                        }
                        let body_res = self
                            .execute_stream_block_with_consumer(body, ops, limit, produced, on_item)
                            .await;
                        self.env.end_scope();
                        match body_res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                        if let Some(max) = limit
                            && *produced >= max
                        {
                            return Err(RuntimeControl::Break);
                        }
                    }
                }
                Ok(())
            }
            other => self.execute_stmt(other).await,
        }
    }

    /// Unified stream block executor.
    /// `Collect` mode: push emitted values directly.
    /// `Piped` mode: run `self.pipeline_ops` on each value before pushing.
    #[async_recursion::async_recursion]
    async fn execute_stream_block_unified(
        &mut self,
        block: &Block,
        items: &mut Vec<Value>,
        limit: Option<usize>,
        mode: StreamMode,
    ) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.check_cancelled()?;
            self.execute_stream_stmt_unified(stmt, items, limit, mode.clone())
                .await?;
            if let Some(max) = limit
                && items.len() >= max
            {
                return Err(RuntimeControl::Break);
            }
        }
        Ok(())
    }

    /// Unified single-statement stream executor.
    /// `Collect` mode pushes emitted values directly; `Piped` applies `self.pipeline_ops` first.
    #[async_recursion::async_recursion]
    async fn execute_stream_stmt_unified(
        &mut self,
        stmt: &Stmt,
        items: &mut Vec<Value>,
        limit: Option<usize>,
        mode: StreamMode,
    ) -> Result<(), RuntimeControl> {
        self.check_cancelled()?;
        match stmt {
            Stmt::Emit { value, .. } => {
                let val = self.eval_expr(value).await?;
                match mode {
                    StreamMode::Collect => {
                        items.push(val);
                        if let Some(max) = limit
                            && items.len() >= max
                        {
                            return Err(RuntimeControl::Break);
                        }
                    }
                    StreamMode::Render {
                        ref body,
                        ref variable,
                        var_slot,
                        frame_base,
                        for_id,
                    } => {
                        let body = body.clone();
                        let variable = variable.to_string();
                        let mut row_buf = String::new();
                        if let (Some(slot), Some(base)) = (var_slot, frame_base) {
                            // Write the emitted value into the route frame's slab slot.
                            self.locals_slab[base + slot as usize] = val;
                            // Temporarily pop the stream frame so that eval_expr
                            // resolves body variable slots against the route frame
                            // (which is now self.frames.last()).
                            let stream_frame = self.frames.pop();
                            let result = self.render_html_nodes(&body, &mut row_buf).await;
                            if let Some(f) = stream_frame {
                                self.frames.push(f);
                            }
                            result?;
                        } else {
                            self.env.begin_scope();
                            self.env.define(variable, val);
                            self.render_html_nodes(&body, &mut row_buf).await?;
                            self.env.end_scope();
                        }
                        if !row_buf.is_empty() {
                            // Wrap in a <template> element (parsed but not rendered)
                            // plus an inline <script> that injects the row into the
                            // nearest table following the placeholder div.
                            // Using <template> avoids JS string-escaping issues.
                            let mut chunk = String::new();
                            chunk.push_str("<template id=\"ryo-t-");
                            chunk.push_str(&for_id.to_string());
                            chunk.push_str("\">");
                            chunk.push_str(&row_buf);
                            chunk.push_str("</template>");
                            chunk.push_str("<script>(function(){");
                            chunk.push_str("var t=document.getElementById('ryo-t-");
                            chunk.push_str(&for_id.to_string());
                            chunk.push_str("');if(!t)return;");
                            chunk.push_str("var d=document.getElementById('ryo-for-");
                            chunk.push_str(&for_id.to_string());
                            chunk.push_str("');");
                            chunk.push_str("var s=d&&d.nextElementSibling;");
                            chunk.push_str("while(s&&s.tagName!=='TABLE')s=s.nextElementSibling;");
                            chunk.push_str("(s?s.tBodies[0]||s:d||document.body)");
                            chunk.push_str(".insertAdjacentHTML('beforeend',t.innerHTML);");
                            chunk.push_str("t.remove()");
                            chunk.push_str("})()</script>");
                            self.flush_html_chunk(chunk).await;
                        }
                    }
                    StreamMode::Piped => {
                        let mut current = val;
                        let mut pass = true;
                        let ops = std::mem::take(&mut self.pipeline_ops);
                        for op in &ops {
                            self.check_cancelled()?;
                            match op {
                                LazyOp::Map(lambda) => {
                                    current = self.call_lambda(lambda, &[current]).await?;
                                }
                                LazyOp::Filter(lambda) => {
                                    let test = self.call_lambda(lambda, &[current.clone()]).await?;
                                    if !truthy(&test) {
                                        pass = false;
                                        break;
                                    }
                                }
                                LazyOp::Each(lambda) => {
                                    self.call_lambda(lambda, &[current.clone()]).await?;
                                }
                            }
                        }
                        self.pipeline_ops = ops;
                        if pass {
                            items.push(current);
                            if let Some(max) = limit
                                && items.len() >= max
                            {
                                return Err(RuntimeControl::Break);
                            }
                        }
                    }
                }
                Ok(())
            }

            Stmt::EmitFrom { value, .. } => {
                let val = self.eval_expr(value).await?;
                if let Some(list) = val.as_list() {
                    let list = list.clone();
                    for item in list {
                        self.check_cancelled()?;
                        items.push(item);
                        if let Some(max) = limit
                            && items.len() >= max
                        {
                            return Err(RuntimeControl::Break);
                        }
                    }
                } else if val.as_stream().is_some() {
                    let sub_items = self
                        .collect_stream_items(&val, limit.map(|l| l - items.len()))
                        .await?;
                    for item in sub_items {
                        self.check_cancelled()?;
                        items.push(item);
                        if let Some(max) = limit
                            && items.len() >= max
                        {
                            return Err(RuntimeControl::Break);
                        }
                    }
                } else {
                    return Err(RuntimeControl::Error(
                        "emit from expects a list or stream".into(),
                    ));
                }
                Ok(())
            }

            Stmt::While { cond, body, .. } => {
                loop {
                    self.check_cancelled()?;
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_unified(body, items, limit, mode.clone())
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && items.len() >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }

            Stmt::Loop { body, .. } => {
                loop {
                    self.check_cancelled()?;
                    self.env.begin_scope();
                    let res = self
                        .execute_stream_block_unified(body, items, limit, mode.clone())
                        .await;
                    self.env.end_scope();
                    match res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                    if let Some(max) = limit
                        && items.len() >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }

            Stmt::If {
                cond, then_, else_, ..
            } => {
                let c = self.eval_expr(cond).await?;
                if truthy(&c) {
                    self.execute_stream_block_unified(then_, items, limit, mode)
                        .await
                } else if let Some(e) = else_ {
                    self.execute_stream_block_unified(e, items, limit, mode)
                        .await
                } else {
                    Ok(())
                }
            }

            Stmt::ForIn {
                variable,
                index_variable,
                iterable,
                body,
                ..
            } => {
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
                let index_slot: Option<u16> = index_variable.as_ref().and_then(|index_variable| {
                    let vid = index_variable.id.0 as usize;
                    if vid < self.resolutions.len()
                        && let Some(VarRef::Local(slot)) = self.resolutions[vid]
                    {
                        Some(slot)
                    } else {
                        None
                    }
                });

                let iter_val = self.eval_expr(iterable).await?;
                let loop_items = self.materialize_for_in_items(iter_val).await?;

                for (index, item) in loop_items.into_iter().enumerate() {
                    self.check_cancelled()?;
                    if let (Some(slot), Some(frame)) = (var_slot, self.frames.last())
                        && (index_name.is_none() || index_slot.is_some())
                    {
                        self.locals_slab[frame.base + slot as usize] = item;
                        if let Some(index_slot) = index_slot {
                            self.locals_slab[frame.base + index_slot as usize] =
                                Value::number(index as f64);
                        }
                        let res = self
                            .execute_stream_block_unified(body, items, limit, mode.clone())
                            .await;
                        match res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                    } else {
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
                        if let Some(index_name) = &index_name {
                            self.env
                                .define(index_name.clone(), Value::number(index as f64));
                        }
                        let res = self
                            .execute_stream_block_unified(body, items, limit, mode.clone())
                            .await;
                        self.env.end_scope();
                        match res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                    }
                    if let Some(max) = limit
                        && items.len() >= max
                    {
                        return Err(RuntimeControl::Break);
                    }
                }
                Ok(())
            }

            // All other statements: delegate to normal execution
            _ => self.execute_stmt(stmt).await,
        }
    }

    #[async_recursion::async_recursion]
    pub async fn eval_expr(&mut self, expr: &Expr) -> Result<Value, RuntimeControl> {
        use ExprKind::*;

        self.check_cancelled()?;
        match &expr.kind {
            Null => Ok(Value::null()),
            Bool(b) => Ok(Value::bool_(*b)),
            Number(n) => Ok(Value::number(*n)),
            Duration(nanos) => Ok(Value::duration(*nanos)),
            Str(s) => Ok(Value::str(s.as_str())),

            InterpolatedStr(exprs) => {
                let mut result = String::new();
                for e in exprs {
                    match &e.kind {
                        ExprKind::Str(s) => result.push_str(s),
                        _ => {
                            let val: Value = self.eval_expr(e).await?;
                            result.push_str(&val.stringify());
                        }
                    }
                }
                Ok(Value::str(result))
            }

            Ident(name) => {
                // 1) If the resolver mapped this expr to a local slot, read locals first.
                let id: usize = expr.id.0 as usize;
                if id < self.resolutions.len()
                    && let Some(VarRef::Local(slot)) = self.resolutions[id]
                    && let Some(frame) = self.frames.last()
                {
                    let idx = frame.base + slot as usize;
                    // Guard against out-of-bounds access caused by stale resolver
                    // slots in streaming/eval contexts where locals_slab is
                    // shorter than expected.
                    if idx < self.locals_slab.len() {
                        let val = &self.locals_slab[idx];
                        return Ok(val.clone());
                    }
                }

                // 2) Otherwise, fallback to env (globals/top-level)
                if let Some(val) = self.env.get(name) {
                    return Ok(val);
                }

                // 3) ORM model name: `User`, `Post`, etc. evaluate to an OrmModel resource
                //    so that `User.find(1)` dispatches to the ORM builtins.
                if ryo_db::orm::get_model(name).is_some() {
                    use ryo_value::value::ResourceDef;
                    let mut fields = HashMap::new();
                    fields.insert(Arc::from("name"), Value::str(name));
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::OrmModel,
                        fields: ryo_value::value::GcCell::new(fields),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 4) HTTP client name: `StripeAPI`, `GitHub`, etc. evaluate to an
                //    HttpClient resource so that `StripeAPI.getCustomer(...)` dispatches.
                if ryo_http_client::is_client(name) {
                    use ryo_value::value::ResourceDef;
                    let mut fields = HashMap::new();
                    fields.insert(Arc::from("name"), Value::str(name));
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::HttpClient,
                        fields: ryo_value::value::GcCell::new(fields),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 5) Telemetry namespaces: trace, metric, log
                if let Some(ns) = TelemetryNamespace::parse(name.as_str()) {
                    use ryo_value::value::ResourceDef;
                    let mut fields = HashMap::new();
                    fields.insert(Arc::from("name"), Value::str(name));
                    let telemetry_kind = match ns {
                        TelemetryNamespace::Trace => ResourceKind::TelemetryNsTrace,
                        TelemetryNamespace::Metric => ResourceKind::TelemetryNsMetric,
                        TelemetryNamespace::Log => ResourceKind::TelemetryNsLog,
                    };
                    return Ok(Value::resource(ResourceDef {
                        kind: telemetry_kind,
                        fields: ryo_value::value::GcCell::new(fields),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 6) Shell namespace: sh
                if name.as_str() == "sh" {
                    use ryo_value::value::ResourceDef;
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::ShNs,
                        fields: ryo_value::value::GcCell::new(HashMap::new()),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 7) Mail namespace: mail
                // Always available; method calls will error at runtime if no config registered.
                if name.as_str() == "mail" {
                    use ryo_value::value::ResourceDef;
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::MailNs,
                        fields: ryo_value::value::GcCell::new(HashMap::new()),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 7b) Upload namespace: upload (for upload.fixture())
                if name.as_str() == "upload" {
                    use ryo_value::value::ResourceDef;
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::UploadNs,
                        fields: ryo_value::value::GcCell::new(HashMap::new()),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 7c) Duration namespace: duration (for duration.from_seconds() etc.)
                if name.as_str() == "duration" {
                    use ryo_value::value::ResourceDef;
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::DurationNs,
                        fields: ryo_value::value::GcCell::new(HashMap::new()),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // 8) Config service namespaces: database, cache, queue, storage, secrets
                //    Resolves to a ConfigServiceNs resource with the kind name.
                if ryo_value::config_registry::has_kind(name) {
                    use ryo_value::value::ResourceDef;
                    let mut fields = HashMap::new();
                    fields.insert(Arc::from("kind"), Value::str(name));
                    return Ok(Value::resource(ResourceDef {
                        kind: ResourceKind::ConfigServiceNs,
                        fields: ryo_value::value::GcCell::new(fields),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                Err(RuntimeControl::Error(format!(
                    "Undefined variable '{name}'"
                )))
            }

            Unary(op, rhs) => {
                let v = self.eval_expr(rhs).await?;
                match op {
                    UnOp::Not => Ok(Value::bool_(!truthy(&v))),
                    UnOp::Neg => {
                        if let Some(n) = v.as_duration_nanos() {
                            return Ok(Value::duration(-n));
                        }
                        match v.as_number() {
                            Some(n) => Ok(Value::number(-n)),
                            None => Err(RuntimeControl::Error(
                                "Unary '-' expects number or duration".into(),
                            )),
                        }
                    }
                }
            }

            Binary(left, op, right) => {
                // Short-circuit for logical operators: don't evaluate rhs
                // if lhs already determines the result.
                match op {
                    BinOp::Or => {
                        let l = self.eval_expr(left).await?;
                        if truthy(&l) {
                            return Ok(l);
                        }
                        return self.eval_expr(right).await;
                    }
                    BinOp::And => {
                        let l = self.eval_expr(left).await?;
                        if !truthy(&l) {
                            return Ok(l);
                        }
                        return self.eval_expr(right).await;
                    }
                    _ => {}
                }
                let l = self.eval_expr(left).await?;
                let r = self.eval_expr(right).await?;
                eval_binary(op, l, r)
            }

            Call(callee, args) => {
                let has_named = args.iter().any(|a| a.is_named());

                // FAST PATH: pre-resolved user function index (no string hash)
                let call_id = expr.id.0 as usize;
                let fn_idx_opt = if call_id < self.call_resolutions.len() {
                    self.call_resolutions[call_id]
                } else {
                    None
                };

                let arg_vals: Vec<Value> = if !has_named {
                    // Fast path: all positional, no reordering needed
                    let mut vals = Vec::with_capacity(args.len());
                    for a in args {
                        vals.push(self.eval_expr(a.expr()).await?);
                    }
                    vals
                } else {
                    // Named args: evaluate all, then reorder to match parameter positions
                    let mut evaled: Vec<(Option<String>, Value)> = Vec::with_capacity(args.len());
                    for a in args {
                        let val = self.eval_expr(a.expr()).await?;
                        evaled.push((a.name().map(|s| s.to_string()), val));
                    }
                    if let Some(fn_idx) = fn_idx_opt {
                        let params: Vec<String> = self
                            .funcs
                            .get(fn_idx)
                            .params
                            .iter()
                            .map(|p| p.name.clone())
                            .collect();
                        let mut result = vec![Value::null(); params.len().max(evaled.len())];
                        let mut pos_idx = 0;
                        for (name, val) in &evaled {
                            if name.is_none() {
                                result[pos_idx] = val.clone();
                                pos_idx += 1;
                            }
                        }
                        for (name, val) in evaled {
                            if let Some(n) = name {
                                if let Some(idx) = params.iter().position(|p| p == &n) {
                                    result[idx] = val;
                                }
                            }
                        }
                        // Trim trailing nulls that are beyond param count
                        result.truncate(params.len());
                        result
                    } else {
                        // Unknown function, just use positional order of values
                        evaled.into_iter().map(|(_, v)| v).collect()
                    }
                };

                // FAST PATH: pre-resolved user function index (no string hash)
                if let Some(fn_idx) = fn_idx_opt {
                    return self.execute_user_fn(fn_idx, &arg_vals).await;
                }

                // declared function with builtin function
                if let ExprKind::Ident(name) = &callee.kind {
                    // Special handling for take() on streams/lazy/lists
                    if name == "take" && arg_vals.len() == 2 {
                        let n = arg_vals[1].as_number().ok_or_else(|| {
                            RuntimeControl::Error("take() second argument must be a number".into())
                        })? as usize;
                        if arg_vals[0].as_lazy_stream().is_some() {
                            let items = self
                                .materialize_pipeline(&arg_vals[0], &[], Some(n))
                                .await?;
                            return Ok(Value::list(items));
                        } else if arg_vals[0].as_stream().is_some() {
                            let items = self.collect_stream_items(&arg_vals[0], Some(n)).await?;
                            return Ok(Value::list(items));
                        } else if arg_vals[0].as_list().is_some() {
                            let list = arg_vals[0].as_list().unwrap().clone();
                            let taken: Vec<Value> = list.into_iter().take(n).collect();
                            return Ok(Value::list(taken));
                        }
                    }

                    // Handle pipeline builtins
                    if let Some(result) = self.handle_pipeline_builtin(name, &arg_vals).await? {
                        return Ok(result);
                    }

                    // Fallback: builtin or unresolved call
                    if let Some(res) = call_builtin(name, &arg_vals).await {
                        let val = res.map_err(RuntimeControl::Error)?;
                        // reject() short-circuits: immediately return from current fn
                        if name == "reject" {
                            return Err(RuntimeControl::Return(val));
                        }
                        return Ok(val);
                    }
                    // Last-resort: dynamic user fn lookup (shouldn't happen if resolver ran)
                    if let Some(fn_idx) = self.funcs.get_index(name) {
                        return self.execute_user_fn(fn_idx, &arg_vals).await;
                    }

                    // Store instantiation: Counter() → Value::Store
                    if let Some(store_decl) = self.funcs.store_defs.get(name.as_str()).cloned() {
                        return self.instantiate_store(&store_decl).await;
                    }
                }

                // DataType functions (e.g. List, String, number literals) are not supported as builtins yet, so we can hit this for calls like List(...).
                // Member calls (e.g. obj.method()) also hit this because we don't resolve them at all — only direct idents.

                if let ExprKind::Member(obj, func_name) = &callee.kind {
                    let receiver = self.eval_expr(obj).await?;
                    if let Some(sql) = static_sql_arg(args)
                        && let Some(value) = self
                            .try_dispatch_database_plan(
                                expr.id.0, &receiver, func_name, &arg_vals, sql,
                            )
                            .await?
                    {
                        return Ok(value);
                    }
                    return self
                        .dispatch_method_call(&receiver, func_name, &arg_vals)
                        .await;
                } else if let ExprKind::OptMember(obj, func_name) = &callee.kind {
                    let receiver = self.eval_expr(obj).await?;
                    if receiver.is_null() {
                        return Ok(Value::null());
                    }
                    if let Some(sql) = static_sql_arg(args)
                        && let Some(value) = self
                            .try_dispatch_database_plan(
                                expr.id.0, &receiver, func_name, &arg_vals, sql,
                            )
                            .await?
                    {
                        return Ok(value);
                    }
                    return self
                        .dispatch_method_call(&receiver, func_name, &arg_vals)
                        .await;
                }

                // Evaluate the callee as a value to handle lambdas stored in variables
                // (e.g. `let f = x => x + 1; f(2)`).
                // Only attempt this for Ident callees to avoid double-evaluating
                // side-effectful expressions.  Member/OptMember are already handled above.
                if let ExprKind::Ident(_) = &callee.kind
                    && let Ok(callee_val) = self.eval_expr(callee).await
                    && let Some(lambda) = callee_val.as_lambda()
                {
                    let lambda = lambda.clone();
                    return self.call_lambda(&lambda, &arg_vals).await;
                }

                Err(RuntimeControl::Error(format!(
                    "Unsupported function call: {:?}",
                    callee.kind
                )))
            }

            Coalesce(left, right) => {
                let l = self.eval_expr(left).await?;
                if l.is_null() {
                    self.eval_expr(right).await
                } else {
                    Ok(l)
                }
            }

            // `expr!` — force-throw bypass: at runtime just evaluate the inner expression
            // transparently; the `!` is a compile-time-only annotation.
            ForceThrow(inner) => self.eval_expr(inner).await,

            Catch(inner, handler) => match self.eval_expr(inner).await {
                Ok(v) => Ok(v),
                Err(RuntimeControl::Error(err)) => {
                    let mut error_map = HashMap::new();
                    error_map.insert(Arc::<str>::from("code"), Value::str("RUNTIME_ERROR"));
                    error_map.insert(Arc::<str>::from("message"), Value::str(&err));
                    let error_val = Value::map(error_map);
                    self.run_catch_handler(handler, error_val).await
                }
                Err(RuntimeControl::Throw(val)) => self.run_catch_handler(handler, val).await,
                Err(other) => Err(other),
            },

            List(items) => {
                let mut out = Vec::with_capacity(items.len());
                for it in items {
                    out.push(self.eval_expr(it).await?);
                }
                Ok(Value::list(out))
            }

            Map(entries) => {
                use std::collections::HashMap;
                let mut map = HashMap::new();
                for (k, vexpr) in entries {
                    let key = match k {
                        MapKey::Ident(s) => Arc::<str>::from(s.as_str()),
                        MapKey::Str(s) => Arc::<str>::from(s.as_str()),
                    };
                    let val = self.eval_expr(vexpr).await?;
                    map.insert(key, val);
                }
                Ok(Value::map(map))
            }

            Member(obj, name) => {
                let base = self.eval_expr(obj).await?;
                let target_hint = member_target_hint(obj);
                if let Some(m) = base.as_map() {
                    Ok(m.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(inst) = base.as_struct_instance() {
                    let fields = inst.fields.lock().unwrap();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(res) = base.as_resource() {
                    // ── MailNs member access: mail.support → MailClient("support") ──
                    //    mail.sent → sent log (memory transport)
                    //    mail.incoming → MailIncomingNs (config_name = "default")
                    if res.kind == ResourceKind::MailNs {
                        // Special members
                        if name.as_str() == "sent" {
                            // mail.sent → returns list of sent messages (memory transport)
                            return call_builtin("__mail_sent", &[])
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error("__mail_sent returned None".into())
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        if name.as_str() == "incoming" {
                            // mail.incoming → MailIncomingNs with config_name="default"
                            use ryo_value::value::ResourceDef;
                            let mut fields = std::collections::HashMap::new();
                            fields.insert(
                                std::sync::Arc::<str>::from("config_name"),
                                Value::str("default"),
                            );
                            return Ok(Value::resource(ResourceDef {
                                kind: ResourceKind::MailIncomingNs,
                                fields: ryo_value::value::GcCell::new(fields),
                                handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
                            }));
                        }
                        // Otherwise: mail.<name> → MailClient("name")
                        use ryo_value::value::ResourceDef;
                        let mut fields = std::collections::HashMap::new();
                        fields.insert(
                            std::sync::Arc::<str>::from("config_name"),
                            Value::str(name.as_str()),
                        );
                        return Ok(Value::resource(ResourceDef {
                            kind: ResourceKind::MailClient,
                            fields: ryo_value::value::GcCell::new(fields),
                            handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
                        }));
                    }
                    // ── MailClient member access ─────────────────────────────
                    //    mail.billing.sent → sent log (convenience alias)
                    //    mail.billing.incoming → MailIncomingNs with config_name
                    if res.kind == ResourceKind::MailClient {
                        let config_name = {
                            let f = res.fields.lock().unwrap();
                            f.get("config_name")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_else(|| "default".to_string())
                        };
                        if name.as_str() == "sent" {
                            return call_builtin("__mail_sent", &[])
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error("__mail_sent returned None".into())
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        if name.as_str() == "incoming" {
                            use ryo_value::value::ResourceDef;
                            let mut fields = std::collections::HashMap::new();
                            fields.insert(
                                std::sync::Arc::<str>::from("config_name"),
                                Value::str(&config_name),
                            );
                            return Ok(Value::resource(ResourceDef {
                                kind: ResourceKind::MailIncomingNs,
                                fields: ryo_value::value::GcCell::new(fields),
                                handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
                            }));
                        }
                        // Fall through to generic field access
                    }
                    // ── MailIncomingNs member: mail.incoming.support → MailIncomingSource ──
                    if res.kind == ResourceKind::MailIncomingNs {
                        let config_name = {
                            let f = res.fields.lock().unwrap();
                            f.get("config_name")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_else(|| "default".to_string())
                        };
                        use ryo_value::value::ResourceDef;
                        let mut fields = std::collections::HashMap::new();
                        fields.insert(
                            std::sync::Arc::<str>::from("config_name"),
                            Value::str(&config_name),
                        );
                        fields.insert(
                            std::sync::Arc::<str>::from("source"),
                            Value::str(name.as_str()),
                        );
                        return Ok(Value::resource(ResourceDef {
                            kind: ResourceKind::MailIncomingSource,
                            fields: ryo_value::value::GcCell::new(fields),
                            handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
                        }));
                    }
                    // ── ConfigServiceNs member: database.reports → ConfigServiceClient ──
                    if res.kind == ResourceKind::ConfigServiceNs {
                        let kind = {
                            let f = res.fields.lock().unwrap();
                            f.get("kind")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_default()
                        };
                        use ryo_value::value::ResourceDef;
                        let mut fields = std::collections::HashMap::new();
                        fields.insert(std::sync::Arc::<str>::from("kind"), Value::str(&kind));
                        fields.insert(
                            std::sync::Arc::<str>::from("config_name"),
                            Value::str(name.as_str()),
                        );
                        return Ok(Value::resource(ResourceDef {
                            kind: ResourceKind::ConfigServiceClient,
                            fields: ryo_value::value::GcCell::new(fields),
                            handle: std::sync::Arc::new(std::sync::Mutex::new(None)),
                        }));
                    }
                    let fields = res.fields.lock().unwrap();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(r) = base.as_shell_result() {
                    let val = match name.as_str() {
                        "ok" => Value::bool_(r.ok),
                        "code" => Value::number(r.code as f64),
                        "stdout" => Value::str(&r.stdout),
                        "stderr" => Value::str(&r.stderr),
                        other => {
                            return Err(RuntimeControl::Error(format!(
                                "shell_result has no field '{other}'"
                            )));
                        }
                    };
                    Ok(val)
                } else if base.as_module().is_some() {
                    Err(RuntimeControl::Error(format!(
                        "Module member access{} must be a call: use <module>.{}() instead of <module>.{}",
                        target_hint, name, name
                    )))
                } else if let Some(u) = base.as_upload() {
                    match name.as_str() {
                        "filename" => Ok(Value::str(&u.filename)),
                        "raw_filename" => {
                            Ok(u.raw_filename.as_deref().map_or(Value::null(), Value::str))
                        }
                        "content_type" => Ok(Value::str(&u.content_type)),
                        "detected_type" => {
                            Ok(u.detected_type.as_deref().map_or(Value::null(), Value::str))
                        }
                        "size" => Ok(Value::number(u.size as f64)),
                        "field_name" => Ok(Value::str(&u.field_name)),
                        "temp_path" => {
                            Ok(u.temp_path().as_deref().map_or(Value::null(), Value::str))
                        }
                        other => Err(RuntimeControl::Error(format!(
                            "Upload has no field '{other}'. \
                             Available fields: filename, raw_filename, content_type, detected_type, size, field_name, temp_path. \
                             Use `upload.bytes()` or `upload.read_text()` for payload."
                        ))),
                    }
                } else {
                    Err(RuntimeControl::Error(format!(
                        "(exec): Member access{} .{} is only supported on maps and structs, got {:?}",
                        target_hint, name, base
                    )))
                }
            }

            OptMember(obj, name) => {
                let base = self.eval_expr(obj).await?;
                let target_hint = member_target_hint(obj);
                if base.is_null() {
                    Ok(Value::null())
                } else if let Some(m) = base.as_map() {
                    Ok(m.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(inst) = base.as_struct_instance() {
                    let fields = inst.fields.lock().unwrap();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(res) = base.as_resource() {
                    let fields = res.fields.lock().unwrap();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else {
                    Err(RuntimeControl::Error(format!(
                        "Optional member access{} ?.{name} is only supported on maps/structs/null",
                        target_hint
                    )))
                }
            }

            Index(obj, idx) => {
                let base = self.eval_expr(obj).await?;
                let index = self.eval_expr(idx).await?;
                if let (Some(list), Some(n)) = (base.as_list(), index.as_number()) {
                    let i = n as usize;
                    if i < list.len() {
                        Ok(list[i].clone())
                    } else {
                        Ok(Value::null())
                    }
                } else {
                    Err(RuntimeControl::Error(
                        "[Runtime control error] Invalid index operation".into(),
                    ))
                }
            }

            Assign(name, rhs) => {
                let val = self.eval_expr(rhs).await?;

                // FAST PATH: locals by slot (direct array index)
                let id = expr.id.0 as usize;
                if id < self.resolutions.len()
                    && let Some(VarRef::Local(slot)) = self.resolutions[id]
                    && let Some(frame) = self.frames.last()
                {
                    self.locals_slab[frame.base + slot as usize] = val.clone();
                    return Ok(val);
                }
                // No frame: fall through to env assignment.

                // fallback: globals/env
                if self.env.assign(name, val.clone()) {
                    Ok(val)
                } else {
                    Err(RuntimeControl::Error(format!(
                        "Undefined variable '{name}' in assignment"
                    )))
                }
            }

            Match { value, arms } => {
                let val = self.eval_expr(value).await?;

                let mut fallback_arm: Option<&Expr> = None;
                for (pat, arm_expr) in arms {
                    let pat_matches = match pat {
                        Pattern::Wildcard => false,
                        Pattern::Bool(x) => val.as_bool() == Some(*x),
                        Pattern::Number(n) => val.as_number() == Some(*n),
                        Pattern::Duration(n) => val.as_duration_nanos() == Some(*n),
                        Pattern::Str(s) => val.as_str_val() == Some(s.as_str()),
                        Pattern::Null => val.is_null(),
                        Pattern::IStr(s) => val.as_str_val() == Some(s.as_str()),
                    };
                    if pat_matches {
                        return self.eval_expr(arm_expr).await;
                    } else if matches!(pat, Pattern::Wildcard) {
                        fallback_arm = Some(arm_expr);
                    }
                }

                if let Some(fallback) = fallback_arm {
                    return self.eval_expr(fallback).await;
                }

                Err(RuntimeControl::Error(
                    "No match found and no fallback arm".into(),
                ))
            }

            Stream(body) => {
                // Create a stream value capturing the block, current env, and locals
                let locals_snap: Arc<[Value]> = if let Some(frame) = self.frames.last() {
                    self.locals_slab[frame.base..].iter().cloned().collect()
                } else {
                    Arc::from([])
                };
                let def = StreamDef {
                    body: Arc::new(body.clone()),
                    env_snapshot: self.env.clone(),
                    locals_snapshot: locals_snap,
                };
                Ok(Value::stream(def))
            }

            ParallelStream {
                source,
                limit,
                keep_order,
                param,
                body,
            } => {
                self.execute_parallel_stream(source, limit.as_deref(), *keep_order, param, body)
                    .await
            }

            Lambda(params, body) => {
                // Capture current env and locals into a LambdaDef
                let locals_snap: Arc<[Value]> = if let Some(frame) = self.frames.last() {
                    self.locals_slab[frame.base..].iter().cloned().collect()
                } else {
                    Arc::from([])
                };
                let def = LambdaDef {
                    params: params.clone(),
                    body: Arc::new(*body.clone()),
                    env_snapshot: self.env.clone(),
                    locals_snapshot: locals_snap,
                };
                Ok(Value::lambda(def))
            }

            StructInit(name, field_exprs) => {
                let struct_fields = self
                    .funcs
                    .get_struct_fields(name)
                    .ok_or_else(|| RuntimeControl::Error(format!("Unknown struct '{}'", name)))?
                    .clone();

                let mut fields = RyoMap::with_capacity(field_exprs.len());
                for (field_name, fexpr) in field_exprs {
                    let val = self.eval_expr(fexpr).await?;
                    fields.insert_new(Arc::<str>::from(field_name.as_str()), val);
                }

                // Validate all required fields are present
                for sf in &struct_fields {
                    if fields.get(sf.as_str()).is_none() {
                        return Err(RuntimeControl::Error(format!(
                            "Missing field '{}' in struct '{}' initialization",
                            sf, name
                        )));
                    }
                }

                Ok(Value::struct_instance(StructInstance {
                    type_name: name.clone(),
                    fields: ryo_value::value::GcCell::new(fields),
                }))
            }

            FieldAssign(obj, field, rhs) => {
                let base = self.eval_expr(obj).await?;
                let val = self.eval_expr(rhs).await?;
                if let Some(inst) = base.as_struct_instance() {
                    match Value::struct_fields_mut_checked(inst) {
                        Ok(mut fields) => {
                            fields.insert(Arc::<str>::from(field.as_str()), val.clone());
                            if val.is_gc_container_value() {
                                drop(fields);
                                base.gc_promote();
                            }
                            Ok(val)
                        }
                        Err(_) => Err(RuntimeControl::Error(format!(
                            "Cannot assign to '.{field}': value belongs to immutable server state. Use a Store for mutable shared data"
                        ))),
                    }
                } else if let Some(res) = base.as_resource() {
                    match Value::resource_fields_mut_checked(res) {
                        Ok(mut fields) => {
                            fields.insert(Arc::<str>::from(field.as_str()), val.clone());
                            if val.is_gc_container_value() {
                                drop(fields);
                                base.gc_promote();
                            }
                            Ok(val)
                        }
                        Err(_) => Err(RuntimeControl::Error(format!(
                            "Cannot assign to '.{field}': value belongs to immutable server state. Use a Store for mutable shared data"
                        ))),
                    }
                } else if base.as_map().is_some() {
                    match base.as_map_mut_checked() {
                        Some(Ok(mut map)) => {
                            map.insert(Arc::<str>::from(field.as_str()), val.clone());
                            if val.is_gc_container_value() {
                                drop(map);
                                base.gc_promote();
                            }
                            Ok(val)
                        }
                        Some(Err(_)) => Err(RuntimeControl::Error(format!(
                            "Cannot assign to '.{field}': value belongs to immutable server state. Use a Store for mutable shared data"
                        ))),
                        None => Err(RuntimeControl::Error(format!(
                            "Field assignment .{} is only supported on struct instances, resources, and maps",
                            field
                        ))),
                    }
                } else {
                    Err(RuntimeControl::Error(format!(
                        "Field assignment .{} is only supported on struct instances, resources, and maps",
                        field
                    )))
                }
            }

            IndexAssign(obj, idx, rhs) => {
                let base = self.eval_expr(obj).await?;
                let index = self.eval_expr(idx).await?;
                let val = self.eval_expr(rhs).await?;
                // Try list index assign (checked for frozen state)
                if let Some(check) = base.as_list_mut_checked() {
                    match check {
                        Ok(mut list) => {
                            let n = index.as_number().ok_or_else(|| {
                                RuntimeControl::Error("List index must be a number".into())
                            })?;
                            let i = n as usize;
                            if i < list.len() {
                                list[i] = val.clone();
                                if val.is_gc_container_value() {
                                    drop(list);
                                    base.gc_promote();
                                }
                                return Ok(val);
                            } else {
                                return Err(RuntimeControl::Error(format!(
                                    "Index {} out of bounds for list of length {}",
                                    i,
                                    list.len()
                                )));
                            }
                        }
                        Err(_) => {
                            return Err(RuntimeControl::Error(
                                "Cannot index-assign: value belongs to immutable server state. Use a Store for mutable shared data".into(),
                            ));
                        }
                    }
                }
                // Try map index assign (checked for frozen state)
                if let Some(check) = base.as_map_mut_checked() {
                    match check {
                        Ok(mut map) => {
                            let key = index.as_str_val().ok_or_else(|| {
                                RuntimeControl::Error("Map key must be a string".into())
                            })?;
                            map.insert(Arc::from(key), val.clone());
                            if val.is_gc_container_value() {
                                drop(map);
                                base.gc_promote();
                            }
                            return Ok(val);
                        }
                        Err(_) => {
                            return Err(RuntimeControl::Error(
                                "Cannot index-assign: value belongs to immutable server state. Use a Store for mutable shared data".into(),
                            ));
                        }
                    }
                }
                Err(RuntimeControl::Error(
                    "Index assignment is only supported on lists and maps".into(),
                ))
            }

            IsType(inner, type_name) => {
                let val = self.eval_expr(inner).await?;
                let matches = match type_name.as_str() {
                    "str" => val.as_str_val().is_some(),
                    "num" => val.is_number(),
                    "bool" => val.is_bool(),
                    "null" => val.is_null(),
                    "list" => val.as_list().is_some(),
                    "map" => val.as_map().is_some(),
                    "fn" | "lambda" => val.as_lambda().is_some(),
                    "stream" => val.as_stream().is_some(),
                    "module" => val.as_module().is_some(),
                    "html" => val.as_html().is_some(),
                    "resource" => val.as_resource().is_some(),
                    "store" => val.as_store().is_some(),
                    "duration" => val.as_duration_nanos().is_some(),
                    name => {
                        // Check struct instance type name
                        if let Some(si) = val.as_struct_instance() {
                            si.type_name == name
                        } else if let Some(r) = val.as_resource() {
                            r.kind.as_str() == name
                        } else {
                            false
                        }
                    }
                };
                Ok(Value::bool_(matches))
            }

            Html(nodes) => {
                let mut buf = String::new();
                let is_outermost = self.record_html_chunks && self.html_render_depth == 0;
                self.html_render_depth += 1;
                self.render_html_nodes(nodes, &mut buf).await?;
                self.html_render_depth -= 1;

                // At the outermost level, process any queued deferred components.
                if is_outermost && !self.deferred_queue.is_empty() {
                    // Flush the page shell (contains placeholders) as the first chunk.
                    if !buf.is_empty() {
                        self.flush_html_chunk(std::mem::take(&mut buf)).await;
                    }
                    self.process_deferred_queue().await?;
                } else if is_outermost && self.html_has_chunks && !buf.is_empty() {
                    self.flush_html_chunk(buf.clone()).await;
                }

                Ok(Value::html(buf))
            }

            TraceBlock { name, body } => {
                // Evaluate the span name
                let span_name = self.eval_expr(name).await?;
                let span_name_str = span_name
                    .as_str_val()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| span_name.stringify());

                // Create a span resource via the telemetry intrinsic
                let span_val =
                    call_builtin("__telemetry_span_start", &[Value::str(&span_name_str)])
                        .await
                        .unwrap_or_else(|| Ok(Value::null()))
                        .map_err(RuntimeControl::Error)?;

                // Push onto active span stack
                ryo_builtins::telemetry::push_active_span(span_val.clone());

                // Execute the trace block body (returns last expression value)
                let result = self.execute_block_val(body).await;

                // Pop from active span stack
                ryo_builtins::telemetry::pop_active_span();

                // End the span (records timing, auto-prints to console if active)
                let end_result = call_builtin("__telemetry_span_end", &[span_val.clone()])
                    .await
                    .unwrap_or_else(|| Ok(Value::null()))
                    .map_err(RuntimeControl::Error)?;

                // Record in telemetry trace block entries for server auto-instrumentation
                let dur_us = end_result
                    .as_map()
                    .and_then(|m| m.get("duration_us").cloned())
                    .and_then(|v| v.as_number());
                if let Some(dur_us) = dur_us {
                    ryo_builtins::telemetry::push_trace_block_entry(&span_name_str, dur_us as u128);
                }

                result
            }

            ShCmd { parts, opts: _ } => self.eval_sh_cmd(parts).await,

            ShBlock { lines, opts: _ } => {
                let mut last = Value::null();
                for line_parts in lines {
                    let result = self.eval_sh_cmd(line_parts).await?;
                    let ok = result.as_shell_result().map(|r| r.ok).unwrap_or(false);
                    last = result;
                    if !ok {
                        break; // fail-fast
                    }
                }
                Ok(last)
            }

            Pipe(left, right) => {
                // Evaluate left side (should produce a stream, lazy stream, or list)
                let source = self.eval_expr(left).await?;

                // Right side should be a function call expression.
                // We pass the source as the first argument.
                match &right.kind {
                    ExprKind::Call(callee, args) => {
                        // Eval existing args
                        let mut arg_vals = vec![source];
                        for a in args {
                            arg_vals.push(self.eval_expr(a.expr()).await?);
                        }

                        if let ExprKind::Ident(name) = &callee.kind {
                            // take() with lazy/stream/list support
                            if name == "take" && arg_vals.len() == 2 {
                                let n = arg_vals[1].as_number().ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "take() second argument must be a number".into(),
                                    )
                                })? as usize;
                                if arg_vals[0].as_lazy_stream().is_some() {
                                    let items = self
                                        .materialize_pipeline(&arg_vals[0], &[], Some(n))
                                        .await?;
                                    return Ok(Value::list(items));
                                } else if arg_vals[0].as_stream().is_some() {
                                    let items =
                                        self.collect_stream_items(&arg_vals[0], Some(n)).await?;
                                    return Ok(Value::list(items));
                                } else if arg_vals[0].as_list().is_some() {
                                    let list = arg_vals[0].as_list().unwrap().clone();
                                    let taken: Vec<Value> = list.into_iter().take(n).collect();
                                    return Ok(Value::list(taken));
                                }
                            }

                            // Pipeline builtins: map, filter, collect, reduce, sum, count
                            if let Some(result) =
                                self.handle_pipeline_builtin(name, &arg_vals).await?
                            {
                                return Ok(result);
                            }
                        }

                        // Resolve the callee
                        let call_id = right.id.0 as usize;
                        if call_id < self.call_resolutions.len()
                            && let Some(fn_idx) = self.call_resolutions[call_id]
                        {
                            return self.execute_user_fn(fn_idx, &arg_vals).await;
                        }

                        if let ExprKind::Ident(name) = &callee.kind {
                            if let Some(res) = call_builtin(name, &arg_vals).await {
                                let val = res.map_err(RuntimeControl::Error)?;
                                if name == "reject" {
                                    return Err(RuntimeControl::Return(val));
                                }
                                return Ok(val);
                            }
                            if let Some(fn_idx) = self.funcs.get_index(name) {
                                return self.execute_user_fn(fn_idx, &arg_vals).await;
                            }
                        }

                        Err(RuntimeControl::Error(format!(
                            "Pipe: cannot resolve function in pipe rhs: {:?}",
                            right.kind
                        )))
                    }
                    ExprKind::Ident(name) => {
                        // Simple ident on RHS: call as function with source as only arg
                        let arg_vals = vec![source];

                        // Pipeline builtins
                        if let Some(result) = self.handle_pipeline_builtin(name, &arg_vals).await? {
                            return Ok(result);
                        }

                        if let Some(res) = call_builtin(name, &arg_vals).await {
                            let val = res.map_err(RuntimeControl::Error)?;
                            if name == "reject" {
                                return Err(RuntimeControl::Return(val));
                            }
                            return Ok(val);
                        }
                        if let Some(fn_idx) = self.funcs.get_index(name) {
                            return self.execute_user_fn(fn_idx, &arg_vals).await;
                        }

                        Err(RuntimeControl::Error(format!(
                            "Pipe: unknown function '{name}'"
                        )))
                    }
                    _ => Err(RuntimeControl::Error(
                        "Pipe operator |> expects a function call on the right side".into(),
                    )),
                }
            }
        }
    }

    /// Handle pipeline / functional builtins: map, filter, collect, reduce, sum, count.
    /// Returns Some(value) if handled, None if not a pipeline builtin.
    #[async_recursion::async_recursion]
    async fn handle_pipeline_builtin(
        &mut self,
        name: &str,
        args: &[Value],
    ) -> Result<Option<Value>, RuntimeControl> {
        match name {
            "map" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("map() second argument must be a lambda".into())
                    })?
                    .clone();

                // If source is list and no existing lazy ops, stay eager for backwards compat
                // Actually, always create lazy stream for stream & lazy inputs
                if source.as_stream().is_some() || source.as_lazy_stream().is_some() {
                    // Append Map op to lazy pipeline
                    if let Some(existing) = source.as_lazy_stream() {
                        let mut ops = existing.ops.clone();
                        ops.push(LazyOp::Map(lambda));
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: existing.source.clone(),
                            ops,
                        })))
                    } else {
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: source.clone(),
                            ops: vec![LazyOp::Map(lambda)],
                        })))
                    }
                } else if source.as_list().is_some() {
                    // Eager map on lists
                    let items = source.as_list().unwrap().clone();
                    let mut result = Vec::with_capacity(items.len());
                    for item in items.iter() {
                        result.push(
                            self.call_lambda(&lambda, std::slice::from_ref(item))
                                .await?,
                        );
                    }
                    Ok(Some(Value::list(result)))
                } else {
                    Err(RuntimeControl::Error(
                        "map() first argument must be a list, stream, or lazy stream".into(),
                    ))
                }
            }

            "filter" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("filter() second argument must be a lambda".into())
                    })?
                    .clone();

                if source.as_stream().is_some() || source.as_lazy_stream().is_some() {
                    if let Some(existing) = source.as_lazy_stream() {
                        let mut ops = existing.ops.clone();
                        ops.push(LazyOp::Filter(lambda));
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: existing.source.clone(),
                            ops,
                        })))
                    } else {
                        Ok(Some(Value::lazy_stream(LazyStreamDef {
                            source: source.clone(),
                            ops: vec![LazyOp::Filter(lambda)],
                        })))
                    }
                } else if source.as_list().is_some() {
                    // Eager filter on lists — but create lazy so take() can short-circuit
                    Ok(Some(Value::lazy_stream(LazyStreamDef {
                        source: source.clone(),
                        ops: vec![LazyOp::Filter(lambda)],
                    })))
                } else {
                    println!(
                        "filter() error: source is not list/stream/lazy_stream, got {:?}",
                        source
                    );
                    Err(RuntimeControl::Error(
                        "filter() first argument must be a list, stream, or lazy stream".into(),
                    ))
                }
            }

            "collect" if args.len() == 1 => {
                let source = &args[0];
                if source.as_lazy_stream().is_some() {
                    let items = self.materialize_pipeline(source, &[], None).await?;
                    Ok(Some(Value::list(items)))
                } else if source.as_stream().is_some() {
                    let items = self.collect_stream_items(source, None).await?;
                    Ok(Some(Value::list(items)))
                } else if source.as_list().is_some() {
                    Ok(Some(source.clone()))
                } else {
                    Err(RuntimeControl::Error(
                        "collect() expects a stream, lazy stream, or list".into(),
                    ))
                }
            }

            "reduce" if args.len() == 3 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("reduce() second argument must be a lambda".into())
                    })?
                    .clone();
                let init = args[2].clone();

                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "reduce() first argument must be a list, stream, or lazy stream".into(),
                    ));
                }

                let mut acc = init;
                self.reduce_iterable_with_ops(source, &[], &lambda, &mut acc)
                    .await?;
                Ok(Some(acc))
            }

            "last" if args.len() == 2 || args.len() == 1 => {
                if args.len() == 2 {
                    let source = &args[0];
                    let lambda = args[1]
                        .as_lambda()
                        .ok_or_else(|| {
                            RuntimeControl::Error("last() second argument must be a lambda".into())
                        })?
                        .clone();
                    if source.as_lazy_stream().is_none()
                        && source.as_stream().is_none()
                        && source.as_list().is_none()
                    {
                        return Err(RuntimeControl::Error(
                            "last() first argument must be a list or stream".into(),
                        ));
                    }

                    let ops = [LazyOp::Filter(lambda)];
                    let mut produced = 0usize;
                    let mut last_match = Value::null();
                    let mut on_item = |_: &mut Self, item: Value| {
                        last_match = item;
                        Ok(())
                    };

                    self.for_each_iterable_item_with_ops(
                        source,
                        &ops,
                        None,
                        &mut produced,
                        &mut on_item,
                    )
                    .await?;
                    Ok(Some(last_match))
                } else if args.len() == 1 {
                    let source = &args[0];
                    if source.as_lazy_stream().is_none()
                        && source.as_stream().is_none()
                        && source.as_list().is_none()
                    {
                        return Err(RuntimeControl::Error(
                            "last() first argument must be a list or stream".into(),
                        ));
                    }

                    let mut produced = 0usize;
                    let mut last_item = Value::null();
                    let mut on_item = |_: &mut Self, item: Value| {
                        last_item = item;
                        Ok(())
                    };

                    self.for_each_iterable_item_with_ops(
                        source,
                        &[],
                        None,
                        &mut produced,
                        &mut on_item,
                    )
                    .await?;
                    Ok(Some(last_item))
                } else {
                    Ok(None)
                }
            }

            "sum" if args.len() == 1 || args.len() == 2 => {
                let source = &args[0];

                if args.len() == 2 {
                    let lambda = args[1]
                        .as_lambda()
                        .ok_or_else(|| {
                            RuntimeControl::Error("sum() second argument must be a lambda".into())
                        })?
                        .clone();
                    if source.as_lazy_stream().is_none()
                        && source.as_stream().is_none()
                        && source.as_list().is_none()
                    {
                        return Err(RuntimeControl::Error(
                            "sum() first argument must be a list or stream".into(),
                        ));
                    }

                    let ops = [LazyOp::Map(lambda)];
                    let mut produced = 0usize;
                    let mut total = 0.0f64;
                    let mut on_item = |_: &mut Self, item: Value| {
                        let n = item.as_number().ok_or_else(|| {
                            RuntimeControl::Error(
                                "sum() expects the lambda to return numbers".into(),
                            )
                        })?;
                        total += n;
                        Ok(())
                    };

                    self.for_each_iterable_item_with_ops(
                        source,
                        &ops,
                        None,
                        &mut produced,
                        &mut on_item,
                    )
                    .await?;
                    return Ok(Some(Value::number(total)));
                }

                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "sum() expects a list or stream".into(),
                    ));
                }

                let mut produced = 0usize;
                let mut total = 0.0f64;
                let mut on_item = |_: &mut Self, item: Value| {
                    let n = item.as_number().ok_or_else(|| {
                        RuntimeControl::Error("sum() expects all elements to be numbers".into())
                    })?;
                    total += n;
                    Ok(())
                };

                self.for_each_iterable_item_with_ops(
                    source,
                    &[],
                    None,
                    &mut produced,
                    &mut on_item,
                )
                .await?;
                Ok(Some(Value::number(total)))
            }

            "count" if args.len() == 1 => {
                let source = &args[0];
                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "count() expects a list or stream".into(),
                    ));
                }

                let mut produced = 0usize;
                let mut count = 0usize;
                let mut on_item = |_: &mut Self, _item: Value| {
                    count += 1;
                    Ok(())
                };

                self.for_each_iterable_item_with_ops(
                    source,
                    &[],
                    None,
                    &mut produced,
                    &mut on_item,
                )
                .await?;
                Ok(Some(Value::number(count as f64)))
            }

            "each" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("each() second argument must be a lambda".into())
                    })?
                    .clone();

                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "each() first argument must be a list, stream, or lazy stream".into(),
                    ));
                }

                let ops = [LazyOp::Each(lambda)];
                let mut produced = 0usize;
                let mut on_item = |_: &mut Self, _item: Value| Ok(());

                self.for_each_iterable_item_with_ops(
                    source,
                    &ops,
                    None,
                    &mut produced,
                    &mut on_item,
                )
                .await?;
                Ok(Some(Value::null()))
            }

            "async" if args.len() == 2 || args.len() == 3 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("async() second argument must be a lambda".into())
                    })?
                    .clone();
                let limit = args.get(2);
                self.async_map_iterable(source, &lambda, limit)
                    .await
                    .map(Some)
            }

            "exists" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("exists() second argument must be a lambda".into())
                    })?
                    .clone();

                if source.as_lazy_stream().is_none()
                    && source.as_stream().is_none()
                    && source.as_list().is_none()
                {
                    return Err(RuntimeControl::Error(
                        "exists() first argument must be a list or stream".into(),
                    ));
                }

                let ops = [LazyOp::Filter(lambda)];
                let mut produced = 0usize;
                let mut found = false;
                let mut on_item = |_: &mut Self, _item: Value| {
                    found = true;
                    Err(RuntimeControl::Break)
                };

                match self
                    .for_each_iterable_item_with_ops(
                        source,
                        &ops,
                        None,
                        &mut produced,
                        &mut on_item,
                    )
                    .await
                {
                    Ok(()) | Err(RuntimeControl::Break) => {}
                    Err(e) => return Err(e),
                }

                Ok(Some(Value::bool_(found)))
            }
            _ => Ok(None),
        }
    }

    #[async_recursion::async_recursion]
    pub async fn dispatch_method_call(
        &mut self,
        receiver: &Value,
        method_name: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        // Module member call: math.sqrt(16) → look up fn index and call it
        if let Some(module) = receiver.as_module() {
            if let Some(&fn_idx) = module.members.get(method_name) {
                return self.execute_user_fn(fn_idx, args).await;
            }
            return Err(RuntimeControl::Error(format!(
                "'{}' not found in module '{}'",
                method_name, module.name
            )));
        }

        // Duration instance methods
        if let Some(nanos) = receiver.as_duration_nanos() {
            return dispatch_duration_method(nanos, method_name, args);
        }

        // Duration namespace (static constructors): duration.from_seconds(5) etc.
        if let Some(res) = receiver.as_resource() {
            if res.kind == ResourceKind::DurationNs {
                return dispatch_duration_ns_method(method_name, args);
            }
        }

        // Store method dispatch: state.counter.increment()
        if let Some(store) = receiver.as_store() {
            return self.dispatch_store_method(store, method_name, args).await;
        }

        // Struct method dispatch
        if let Some(inst) = receiver.as_struct_instance()
            && let Some(fn_idx) = self.funcs.get_method(&inst.type_name, method_name)
        {
            let mut all_args = vec![receiver.clone()];
            all_args.extend_from_slice(args);
            return self.execute_user_fn(fn_idx, &all_args).await;
        }

        // ORM instance method auto-injection: save(), delete(), reload()
        // Triggered when the struct has a `model {}` block but no user-defined method.
        if let Some(inst) = receiver.as_struct_instance()
            && ryo_db::orm::get_model(&inst.type_name).is_some()
        {
            let builtin_name = match method_name {
                "save" => Some("__orm_save"),
                "delete" => Some("__orm_delete"),
                "reload" => Some("__orm_reload"),
                _ => None,
            };
            if let Some(bname) = builtin_name {
                let model_name_val = Value::str(&inst.type_name);
                let mut full_args = vec![model_name_val, receiver.clone()];
                full_args.extend_from_slice(args);
                return call_builtin(bname, &full_args)
                    .await
                    .ok_or_else(|| RuntimeControl::Error(format!("ORM: {bname} returned None")))?
                    .map_err(RuntimeControl::Error);
            }
        }

        // Resource method dispatch: look up methods by resource type_name
        if let Some(res) = receiver.as_resource()
            && let Some(fn_idx) = self.funcs.get_method(res.kind.as_str(), method_name)
        {
            let mut all_args = vec![receiver.clone()];
            all_args.extend_from_slice(args);
            return self.execute_user_fn(fn_idx, &all_args).await;
        }

        // ORM class-level method dispatch: User.find(id), User.all(), User.query(), ...
        if let Some(res) = receiver.as_resource()
            && res.kind == ResourceKind::OrmModel
        {
            let model_name = {
                let fields = res.fields.lock().unwrap();
                fields.get("name").cloned().unwrap_or_else(Value::null)
            };
            let builtin_name = match method_name {
                "find" => "__orm_find",
                "all" => "__orm_all",
                "exists" => "__orm_exists_pk",
                "delete" => "__orm_delete_pk",
                "query" => "__orm_query",
                "saveMany" | "save_many" => "__orm_save_many",
                other => {
                    return Err(RuntimeControl::Error(format!(
                        "ORM model has no class method '{other}'"
                    )));
                }
            };
            let mut full_args = vec![model_name];
            full_args.extend_from_slice(args);
            return call_builtin(builtin_name, &full_args)
                .await
                .ok_or_else(|| RuntimeControl::Error(format!("ORM: {builtin_name} returned None")))?
                .map_err(RuntimeControl::Error);
        }

        // HTTP client method dispatch: StripeAPI.getCustomer({ ... }), StripeAPI.get("/path", { ... })
        if let Some(res) = receiver.as_resource()
            && res.kind == ResourceKind::HttpClient
        {
            let client_name = {
                let fields = res.fields.lock().unwrap();
                fields
                    .get("name")
                    .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                    .unwrap_or_default()
            };
            let meta = ryo_http_client::get_client(&client_name).ok_or_else(|| {
                RuntimeControl::Error(format!("HttpClient: '{}' not registered", client_name))
            })?;

            let result = match method_name {
                // Dynamic verb methods: .get(), .post(), .put(), .patch(), .delete()
                "get" | "post" | "put" | "patch" | "delete" | "head" | "options" => {
                    ryo_http_client::call_dynamic_verb(&meta, method_name, args).await
                }
                // Raw fetch fallback: .fetch("/path", { method: "PURGE" })
                "fetch" => ryo_http_client::call_fetch(&meta, args).await,
                // Named endpoint: .getCustomer({ params: { id: "123" } })
                _ => ryo_http_client::call_endpoint(&meta, method_name, args).await,
            };
            return result.map_err(RuntimeControl::Error);
        }

        // QueryBuilder method dispatch: qb.where_(...).limit(10).fetch()
        if let Some(res) = receiver.as_resource()
            && res.kind == ResourceKind::QueryBuilder
        {
            let builtin_name = match method_name {
                "where_" | "where" | "filter" => "__orm_qb_where",
                "order_by" | "order" => "__orm_qb_order",
                "limit" => "__orm_qb_limit",
                "offset" => "__orm_qb_offset",
                "with_" | "with" => "__orm_qb_with",
                "fetch" | "all" => "__orm_qb_fetch",
                "cursor" => "__orm_qb_cursor",
                "first" => "__orm_qb_first",
                "count" => "__orm_qb_count",
                "exists" => "__orm_qb_exists",
                "update" => "__orm_qb_update",
                "delete" => "__orm_qb_delete",
                other => {
                    return Err(RuntimeControl::Error(format!(
                        "QueryBuilder has no method '{other}'"
                    )));
                }
            };
            let mut full_args = vec![receiver.clone()];
            full_args.extend_from_slice(args);
            return call_builtin(builtin_name, &full_args)
                .await
                .ok_or_else(|| RuntimeControl::Error(format!("ORM: {builtin_name} returned None")))?
                .map_err(RuntimeControl::Error);
        }

        // WebSocket socket method dispatch: socket.send(), socket.close(), etc.
        // Detect by checking if the map has an "id" key (injected ws socket objects).
        if let Some(map) = receiver.as_map()
            && map.contains_key(&Arc::<str>::from("id"))
        {
            // room_size returns a value directly (not a fire-and-forget action)
            if matches!(
                WsSocketMethod::parse(method_name),
                Some(WsSocketMethod::RoomSize)
            ) {
                let room = args.first().map(|v| v.stringify()).unwrap_or_default();
                let count = self.room_size_fn.as_ref().map(|f| f(&room)).unwrap_or(0);
                return Ok(Value::number(count as f64));
            }
            if let Some(action) = self.dispatch_ws_socket_method(method_name, args)? {
                self.ws_actions.push(action);
                return Ok(Value::null());
            }
        }

        // ── Telemetry namespace dispatch ──────────────────────────
        // trace.set_attribute(key, val), metric.counter("name"), log.info("msg", data)
        if let Some(res) = receiver.as_resource() {
            match res.kind {
                // trace.set_attribute(key, val) / trace.add_event(name, data) / trace.set_status(status)
                ResourceKind::TelemetryNsTrace => {
                    let method = TelemetryTraceMethod::parse(method_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "trace namespace has no method '{method_name}'. \
                             Use: {}",
                            TelemetryTraceMethod::supported_list()
                        ))
                    })?;
                    let builtin_name = method.as_builtin();
                    return call_builtin(builtin_name, args)
                        .await
                        .ok_or_else(|| {
                            RuntimeControl::Error(format!("{builtin_name} returned None"))
                        })?
                        .map_err(RuntimeControl::Error);
                }

                // metric.counter("name") / metric.histogram("name") / metric.gauge("name")
                // Returns a MetricHandle resource so .inc() / .record() / .set() can be chained
                ResourceKind::TelemetryNsMetric => {
                    let metric_name = args
                        .first()
                        .and_then(|v| v.as_str_val())
                        .map(|s| s.to_string())
                        .unwrap_or_default();
                    let kind = MetricKind::parse(method_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "metric namespace has no method '{method_name}'. \
                             Use: {}",
                            MetricKind::supported_list()
                        ))
                    })?;
                    let handle_kind = match kind {
                        MetricKind::Counter => ResourceKind::MetricCounter,
                        MetricKind::Histogram => ResourceKind::MetricHistogram,
                        MetricKind::Gauge => ResourceKind::MetricGauge,
                    };
                    let mut fields = HashMap::new();
                    fields.insert(Arc::from("name"), Value::str(&metric_name));
                    return Ok(Value::resource(ryo_value::value::ResourceDef {
                        kind: handle_kind,
                        fields: ryo_value::value::GcCell::new(fields),
                        handle: Arc::new(std::sync::Mutex::new(None)),
                    }));
                }

                // log.info(msg, data) / log.warn(...) / log.error(...) / log.debug(...)
                ResourceKind::TelemetryNsLog => {
                    let log_level = TelemetryLogLevel::parse(method_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "log namespace has no method '{method_name}'. \
                             Use: {}",
                            TelemetryLogLevel::supported_list()
                        ))
                    })?;
                    let mut log_args = vec![Value::str(log_level.as_str())];
                    log_args.extend_from_slice(args);
                    return call_builtin("__telemetry_log", &log_args)
                        .await
                        .ok_or_else(|| {
                            RuntimeControl::Error("__telemetry_log returned None".to_string())
                        })?
                        .map_err(RuntimeControl::Error);
                }

                // MetricCounter.inc() / MetricCounter.inc(amount) / MetricCounter.inc({labels})
                ResourceKind::MetricCounter => {
                    let metric_name = {
                        let fields = res.fields.lock().unwrap();
                        fields
                            .get("name")
                            .and_then(|v| v.as_str_val())
                            .map(|s| s.to_string())
                            .unwrap_or_default()
                    };
                    match method_name {
                        "inc" => {
                            // .inc() → amount=1, no labels
                            // .inc(amount) → amount=N, no labels
                            // .inc({labels}) → amount=1, with labels
                            let mut builtin_args = vec![Value::str(&metric_name)];
                            if let Some(first) = args.first() {
                                if first.as_map().is_some() {
                                    // .inc({labels}) → name, 1, labels
                                    builtin_args.push(Value::number(1.0));
                                    builtin_args.push(first.clone());
                                } else {
                                    builtin_args.extend_from_slice(args);
                                }
                            }
                            return call_builtin("__telemetry_counter_inc", &builtin_args)
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "__telemetry_counter_inc returned None".to_string(),
                                    )
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        other => {
                            return Err(RuntimeControl::Error(format!(
                                "counter has no method '{other}'"
                            )));
                        }
                    }
                }

                // MetricHistogram.record(value)
                ResourceKind::MetricHistogram => {
                    let metric_name = {
                        let fields = res.fields.lock().unwrap();
                        fields
                            .get("name")
                            .and_then(|v| v.as_str_val())
                            .map(|s| s.to_string())
                            .unwrap_or_default()
                    };
                    match method_name {
                        "record" => {
                            let mut builtin_args = vec![Value::str(&metric_name)];
                            builtin_args.extend_from_slice(args);
                            return call_builtin("__telemetry_histogram_record", &builtin_args)
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "__telemetry_histogram_record returned None".to_string(),
                                    )
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        other => {
                            return Err(RuntimeControl::Error(format!(
                                "histogram has no method '{other}'"
                            )));
                        }
                    }
                }

                // MetricGauge.set(value)
                ResourceKind::MetricGauge => {
                    let metric_name = {
                        let fields = res.fields.lock().unwrap();
                        fields
                            .get("name")
                            .and_then(|v| v.as_str_val())
                            .map(|s| s.to_string())
                            .unwrap_or_default()
                    };
                    match method_name {
                        "set" => {
                            let mut builtin_args = vec![Value::str(&metric_name)];
                            builtin_args.extend_from_slice(args);
                            return call_builtin("__telemetry_gauge_set", &builtin_args)
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error(
                                        "__telemetry_gauge_set returned None".to_string(),
                                    )
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        other => {
                            return Err(RuntimeControl::Error(format!(
                                "gauge has no method '{other}'"
                            )));
                        }
                    }
                }

                // sh.exec("cmd arg1 arg2") — run command, return ShellResult
                ResourceKind::ShNs => match method_name {
                    "exec" => {
                        use ryo_value::value::ShellResultData;
                        let cmd_str = args
                            .first()
                            .and_then(|v| v.as_str_val())
                            .map(|s| s.to_string())
                            .unwrap_or_default();
                        let words: Vec<&str> = cmd_str.split_whitespace().collect();
                        if words.is_empty() {
                            return Ok(Value::shell_result(ShellResultData {
                                ok: true,
                                code: 0,
                                stdout: String::new(),
                                stderr: String::new(),
                            }));
                        }
                        let output = tokio::process::Command::new(words[0])
                            .args(&words[1..])
                            .output()
                            .await
                            .map_err(|e| RuntimeControl::Error(format!("sh.exec: {e}")))?;
                        let code = output.status.code().unwrap_or(-1) as i64;
                        return Ok(Value::shell_result(ShellResultData {
                            ok: output.status.success(),
                            code,
                            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
                        }));
                    }
                    other => {
                        return Err(RuntimeControl::Error(format!(
                            "sh namespace has no method '{other}'"
                        )));
                    }
                },

                // ── mail namespace: mail.send(msg) / mail.enqueue(msg) ──────
                // `mail` resolves to a MailNs resource; method calls are lowered here.
                ResourceKind::MailNs => {
                    let config_name = "default".to_string();
                    let method = MailMethod::parse(method_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "mail namespace has no method '{method_name}'. \
                             Use: {}",
                            MailMethod::supported_list()
                        ))
                    })?;
                    let builtin = match method {
                        MailMethod::Send => "__mail_send",
                        MailMethod::Enqueue => "__mail_enqueue",
                        MailMethod::ClearSent => "__mail_clear_sent",
                    };
                    let full_args = if method == MailMethod::ClearSent {
                        vec![]
                    } else {
                        let mut a = vec![Value::str(&config_name)];
                        a.extend_from_slice(args);
                        a
                    };
                    return call_builtin(builtin, &full_args)
                        .await
                        .ok_or_else(|| RuntimeControl::Error(format!("{builtin} returned None")))?
                        .map_err(RuntimeControl::Error);
                }

                // ── MailClient: mail.<name>.send(msg) / mail.<name>.enqueue(msg) ──
                ResourceKind::MailClient => {
                    let config_name = {
                        let fields = res.fields.lock().unwrap();
                        fields
                            .get("config_name")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_else(|| "default".to_string())
                    };
                    let method = MailMethod::parse(method_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "mail client '{}' has no method '{method_name}'. \
                             Use: {}",
                            config_name,
                            MailMethod::supported_list()
                        ))
                    })?;
                    let builtin = match method {
                        MailMethod::Send => "__mail_send",
                        MailMethod::Enqueue => "__mail_enqueue",
                        MailMethod::ClearSent => "__mail_clear_sent",
                    };
                    let full_args = if method == MailMethod::ClearSent {
                        vec![]
                    } else {
                        let mut a = vec![Value::str(&config_name)];
                        a.extend_from_slice(args);
                        a
                    };
                    return call_builtin(builtin, &full_args)
                        .await
                        .ok_or_else(|| RuntimeControl::Error(format!("{builtin} returned None")))?
                        .map_err(RuntimeControl::Error);
                }

                // ── MailIncomingSource: mail.incoming.<source>.inject(msg) / .fetch() ──
                ResourceKind::MailIncomingSource => {
                    let (config_name, source) = {
                        let fields = res.fields.lock().unwrap();
                        let cn = fields
                            .get("config_name")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_else(|| "default".to_string());
                        let src = fields
                            .get("source")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_default();
                        (cn, src)
                    };
                    match method_name {
                        "inject" => {
                            let full_args = vec![
                                Value::str(&config_name),
                                Value::str(&source),
                                args.first().cloned().unwrap_or_else(Value::null),
                            ];
                            return call_builtin("__mail_inject", &full_args)
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error("__mail_inject returned None".into())
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        "fetch" => {
                            let full_args = vec![Value::str(&config_name), Value::str(&source)];
                            return call_builtin("__mail_fetch", &full_args)
                                .await
                                .ok_or_else(|| {
                                    RuntimeControl::Error("__mail_fetch returned None".into())
                                })?
                                .map_err(RuntimeControl::Error);
                        }
                        other => {
                            return Err(RuntimeControl::Error(format!(
                                "mail.incoming.{source} has no method '{other}'. \
                                 Use .inject(msg) or .fetch()."
                            )));
                        }
                    }
                }

                // ── ConfigServiceNs: database.query(...) (default config) ──
                ResourceKind::ConfigServiceNs => {
                    let kind = {
                        let fields = res.fields.lock().unwrap();
                        fields
                            .get("kind")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_default()
                    };
                    return Self::dispatch_config_method(&kind, "default", method_name, args).await;
                }

                // ── ConfigServiceClient: database.reports.query(...) ──
                ResourceKind::ConfigServiceClient => {
                    let (kind, config_name) = {
                        let fields = res.fields.lock().unwrap();
                        let kind = fields
                            .get("kind")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_default();
                        let name = fields
                            .get("config_name")
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_else(|| "default".to_string());
                        (kind, name)
                    };
                    return Self::dispatch_config_method(&kind, &config_name, method_name, args)
                        .await;
                }

                // ── Transaction: tx.query/execute/commit/rollback ────
                ResourceKind::SqliteTransaction => match method_name {
                    "query" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.query() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        return ryo_db::sqlite::tx_query(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "execute" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.execute() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        return ryo_db::sqlite::tx_execute(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "commit" => {
                        return ryo_db::sqlite::tx_commit(res)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "rollback" => {
                        return ryo_db::sqlite::tx_rollback(res)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    other => {
                        return Err(RuntimeControl::Error(format!(
                            "Transaction has no method '{other}'. Available: query, execute, commit, rollback"
                        )));
                    }
                },

                // ── PgTransaction: postgres tx.query/execute/commit/rollback ─
                ResourceKind::PgTransaction => match method_name {
                    "query" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.query() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        return ryo_db::postgres::pgtx_query(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "execute" | "exec" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.execute() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        return ryo_db::postgres::pgtx_execute(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "commit" => {
                        return ryo_db::postgres::pgtx_commit(res)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "rollback" => {
                        return ryo_db::postgres::pgtx_rollback(res)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    other => {
                        return Err(RuntimeControl::Error(format!(
                            "PgTransaction has no method '{other}'. Available: query, execute, commit, rollback"
                        )));
                    }
                },

                // ── MyTransaction: mysql tx.query/execute/commit/rollback ────
                ResourceKind::MyTransaction => match method_name {
                    "query" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.query() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        return ryo_db::mysql::mytx_query(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "execute" | "exec" => {
                        let sql = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(
                                    "tx.execute() requires a SQL string argument".into(),
                                )
                            })?;
                        let params: Vec<Value> = args.get(1..).unwrap_or(&[]).to_vec();
                        return ryo_db::mysql::mytx_execute(res, &sql, &params)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "commit" => {
                        return ryo_db::mysql::mytx_commit(res)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    "rollback" => {
                        return ryo_db::mysql::mytx_rollback(res)
                            .await
                            .map_err(RuntimeControl::Error);
                    }
                    other => {
                        return Err(RuntimeControl::Error(format!(
                            "MyTransaction has no method '{other}'. Available: query, execute, commit, rollback"
                        )));
                    }
                },

                // ── UploadNs: upload.fixture({...}) ─────────────────────
                ResourceKind::UploadNs => match method_name {
                    "fixture" => {
                        let opts = args.first().cloned().unwrap_or_else(Value::null);
                        let (filename, content_type, data, field_name) = {
                            let map = opts.as_map().ok_or_else(|| {
                                RuntimeControl::Error(
                                    "upload.fixture() requires a map argument with \
                                         filename, content_type, bytes/content"
                                        .into(),
                                )
                            })?;
                            let filename = map
                                .get("filename")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_else(|| "test_upload".to_string());
                            let content_type = map
                                .get("content_type")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_else(|| "application/octet-stream".to_string());
                            let data = if let Some(b) = map.get("bytes") {
                                b.as_bytes_val().map(|b| b.to_vec()).unwrap_or_default()
                            } else if let Some(s) = map.get("content") {
                                s.as_str_val()
                                    .map(|s| s.as_bytes().to_vec())
                                    .unwrap_or_default()
                            } else {
                                Vec::new()
                            };
                            let field_name = map
                                .get("field_name")
                                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                                .unwrap_or_else(|| "file".to_string());
                            (filename, content_type, data, field_name)
                        };
                        let size = data.len();
                        let upload_data = ryo_value::value::UploadData {
                            filename: filename.clone(),
                            raw_filename: Some(filename),
                            content_type: content_type.clone(),
                            detected_type: Some(content_type),
                            size,
                            source: ryo_value::value::UploadSource::InMemory(std::sync::Arc::new(
                                data,
                            )),
                            field_name,
                            is_fixture: true,
                        };
                        return Ok(Value::upload(upload_data));
                    }
                    other => {
                        return Err(RuntimeControl::Error(format!(
                            "upload namespace has no method '{other}'. Available: fixture"
                        )));
                    }
                },

                _ => {}
            }
        }

        // ── ShellResult member access ──────────────────────────────
        if let Some(r) = receiver.as_shell_result() {
            let val = match method_name {
                "ok" => Value::bool_(r.ok),
                "code" => Value::number(r.code as f64),
                "stdout" => Value::str(&r.stdout),
                "stderr" => Value::str(&r.stderr),
                other => {
                    return Err(RuntimeControl::Error(format!(
                        "shell_result has no method '{other}'"
                    )));
                }
            };
            return Ok(val);
        }

        // ── Upload value method dispatch ─────────────────────────────
        if let Some(upload) = receiver.as_upload() {
            return Self::dispatch_upload_method(upload, method_name, args).await;
        }

        if receiver.as_list().is_some()
            || receiver.as_stream().is_some()
            || receiver.as_lazy_stream().is_some()
        {
            let mut pipeline_args = Vec::with_capacity(args.len() + 1);
            pipeline_args.push(receiver.clone());
            pipeline_args.extend_from_slice(args);
            if let Some(result) = self
                .handle_pipeline_builtin(method_name, &pipeline_args)
                .await?
            {
                return Ok(result);
            }
        }

        // Fallback: builtin methods (string, list, map, number methods)
        ryo_value::value_methods::call_method(receiver, method_name, args)
            .map_err(RuntimeControl::Error)
    }

    /// Dispatch method calls on an Upload value.
    ///
    /// Streaming-first: `save`, `save_to`, `hash`, `stream` all use bounded
    /// chunk reads (see `UPLOAD_CHUNK_SIZE_DEFAULT`).  Materializing methods
    /// (`read_text`, `bytes`) refuse payloads above `max_materialize_size`
    /// (default 4 MiB, overridable per call).

    async fn dispatch_upload_method(
        upload: &ryo_value::value::UploadData,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        use ryo_compiler::ast::UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT;

        /// Extract an optional size limit from the first argument (positional).
        fn arg_limit(args: &[Value]) -> Option<usize> {
            args.first().and_then(|v| v.as_number()).map(|n| n as usize)
        }

        /// Enforce the materialize cap.  Errors with `upload.too_large_to_materialize`
        /// if `size` exceeds the resolved limit.
        fn check_materialize(size: usize, args: &[Value]) -> Result<(), RuntimeControl> {
            let limit = arg_limit(args).unwrap_or(UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT);
            if size > limit {
                return Err(RuntimeControl::Error(format!(
                    "upload.too_large_to_materialize: payload is {size} bytes, limit is {limit}. \
                     Use upload.save(), upload.save_to(), upload.stream(), or pass a larger \
                     `limit` argument."
                )));
            }
            Ok(())
        }

        match method {
            // ── Field accessors (mirrors of the field-access path) ──
            "filename" => Ok(Value::str(&upload.filename)),
            "raw_filename" => Ok(upload
                .raw_filename
                .as_deref()
                .map_or(Value::null(), Value::str)),
            "content_type" => Ok(Value::str(&upload.content_type)),
            "detected_type" => Ok(upload
                .detected_type
                .as_deref()
                .map_or(Value::null(), Value::str)),
            "size" => Ok(Value::number(upload.size as f64)),
            "field_name" => Ok(Value::str(&upload.field_name)),
            "temp_path" => Ok(upload
                .temp_path()
                .as_deref()
                .map_or(Value::null(), Value::str)),

            // ── bytes() — materializing, capped ─────────────────────
            "bytes" => {
                check_materialize(upload.size, args)?;
                let buf = upload
                    .source
                    .read_all()
                    .map_err(|e| RuntimeControl::Error(format!("upload.bytes(): {e}")))?;
                Ok(Value::bytes(buf))
            }

            // ── read_text() — materializing, capped ─────────────────
            "read_text" => {
                check_materialize(upload.size, args)?;
                let buf = upload
                    .source
                    .read_all()
                    .map_err(|e| RuntimeControl::Error(format!("upload.read_text(): {e}")))?;
                match String::from_utf8(buf) {
                    Ok(s) => Ok(Value::str(&s)),
                    Err(e) => Err(RuntimeControl::Error(format!(
                        "upload.read_text(): not valid UTF-8: {e}"
                    ))),
                }
            }

            // ── save(path) — streaming copy, O(1) memory ────────────
            "save" => {
                let dest = args.first().and_then(|v| v.as_str_val()).ok_or_else(|| {
                    RuntimeControl::Error(
                        "upload.save() requires a destination path argument".into(),
                    )
                })?;
                let final_path = resolve_upload_dest(&dest, &upload.filename);

                stream_upload_to_path(upload, &final_path, "upload.save()")
                    .await
                    .map(|_| Value::str(&final_path.to_string_lossy()))
            }

            // ── save_to(dir_or_storage) — streaming copy ────────────
            "save_to" => {
                let first = args.first().ok_or_else(|| {
                    RuntimeControl::Error(
                        "upload.save_to() requires a directory path or storage handle".into(),
                    )
                })?;
                // String path → treat as directory; filename is appended.
                if let Some(dir) = first.as_str_val() {
                    let dir_path = std::path::Path::new(&*dir);
                    tokio::fs::create_dir_all(dir_path)
                        .await
                        .map_err(|e| RuntimeControl::Error(format!("upload.save_to(): {e}")))?;
                    let final_path = dir_path.join(&upload.filename);
                    stream_upload_to_path(upload, &final_path, "upload.save_to()")
                        .await
                        .map(|_| Value::str(&final_path.to_string_lossy()))
                } else {
                    Err(RuntimeControl::Error(
                        "upload.save_to(): first arg must be a directory path (string). \
                         Storage-handle overload is not yet wired — use \
                         storage.write(key, upload.stream()) instead."
                            .into(),
                    ))
                }
            }

            // ── hash(algo?) — streaming digest, O(1) memory ─────────
            "hash" => {
                use sha1::Sha1;
                use sha2::{Digest, Sha256};
                let algo_str = args
                    .first()
                    .and_then(|v| v.as_str_val())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| "sha256".to_string());
                let algo = UploadHashAlgorithm::parse(&algo_str).ok_or_else(|| {
                    RuntimeControl::Error(format!(
                        "upload.hash(): unsupported algorithm '{}'. Supported: {}",
                        algo_str,
                        UploadHashAlgorithm::supported_list()
                    ))
                })?;

                let mut reader = upload
                    .source
                    .reader()
                    .map_err(|e| RuntimeControl::Error(format!("upload.hash(): {e}")))?;
                let mut buf = [0u8; 8192];

                match algo {
                    UploadHashAlgorithm::Sha256 => {
                        use std::io::Read;
                        let mut hasher = Sha256::new();
                        loop {
                            let n = reader.read(&mut buf).map_err(|e| {
                                RuntimeControl::Error(format!("upload.hash(): {e}"))
                            })?;
                            if n == 0 {
                                break;
                            }
                            hasher.update(&buf[..n]);
                        }
                        Ok(Value::str(&hex::encode(hasher.finalize())))
                    }
                    UploadHashAlgorithm::Sha1 => {
                        use std::io::Read;
                        let mut hasher = Sha1::new();
                        loop {
                            let n = reader.read(&mut buf).map_err(|e| {
                                RuntimeControl::Error(format!("upload.hash(): {e}"))
                            })?;
                            if n == 0 {
                                break;
                            }
                            hasher.update(&buf[..n]);
                        }
                        Ok(Value::str(&hex::encode(hasher.finalize())))
                    }
                }
            }

            // ── stream() — lazy iterator of bytes chunks ────────────
            "stream" => build_upload_chunk_stream(upload),

            // ── open() — bridge to std/file.File ────────────────────
            "open" => build_upload_file_handle(upload),

            // ── save_storage(STORAGE, key?) — persist via storage driver ──
            "save_storage" => {
                let svc_arg = args.first().ok_or_else(|| {
                    RuntimeControl::Error(
                        "upload.save_storage() requires a storage handle (e.g. `storage` or \
                         `storage.uploads`) as the first argument"
                            .into(),
                    )
                })?;
                let res = svc_arg.as_resource().ok_or_else(|| {
                    RuntimeControl::Error(
                        "upload.save_storage(): first argument must be a storage handle".into(),
                    )
                })?;
                let (kind, config_name) = {
                    let fields = res.fields.lock().unwrap();
                    let kind = fields
                        .get("kind")
                        .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                        .unwrap_or_default();
                    let name = fields
                        .get("config_name")
                        .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                        .unwrap_or_else(|| "default".to_string());
                    (kind, name)
                };
                if kind != "storage" {
                    return Err(RuntimeControl::Error(format!(
                        "upload.save_storage(): expected a storage handle, got '{}' handle",
                        if kind.is_empty() { "<unknown>" } else { &kind }
                    )));
                }
                let key = args
                    .get(1)
                    .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                    .unwrap_or_else(|| upload.filename.clone());

                let svc =
                    ryo_value::config_registry::get(&kind, &config_name).ok_or_else(|| {
                        RuntimeControl::Error(format!(
                            "upload.save_storage(): storage '{config_name}' is not registered"
                        ))
                    })?;
                let driver_str = svc.driver().unwrap_or("local");
                let driver = StorageDriver::parse(driver_str).ok_or_else(|| {
                    RuntimeControl::Error(format!(
                        "upload.save_storage(): driver '{}' is not supported. Currently supported: local, s3, minio",
                        driver_str
                    ))
                })?;

                match driver {
                    StorageDriver::Local => {
                        let base_path = svc.get_str("path").unwrap_or("./storage").to_string();
                        let final_path = std::path::PathBuf::from(&base_path).join(&key);
                        stream_upload_to_path(upload, &final_path, "upload.save_storage()")
                            .await
                            .map(|_| Value::str(&key))
                    }
                    StorageDriver::S3 | StorageDriver::Minio => {
                        // S3 has no streaming put in this driver yet — materialize.
                        let buf = upload.source.read_all().map_err(|e| {
                            RuntimeControl::Error(format!("upload.save_storage(): {e}"))
                        })?;
                        ryo_storage::s3_storage::write_bytes(&svc, &key, buf)
                            .await
                            .map_err(RuntimeControl::Error)?;
                        Ok(Value::str(&key))
                    }
                    _ => Err(RuntimeControl::Error(format!(
                        "upload.save_storage(): driver '{}' is not supported. Currently supported: local, s3, minio",
                        driver_str
                    ))),
                }
            }

            other => Err(RuntimeControl::Error(format!(
                "upload has no method '{other}'. \
                 Available: filename, content_type, size, temp_path, bytes, read_text, \
                 save, save_to, save_storage, hash, stream, open"
            ))),
        }
    }

    fn database_config_name_from_receiver(receiver: &Value) -> Option<String> {
        let res = receiver.as_resource()?;
        match res.kind {
            ResourceKind::ConfigServiceNs => {
                let fields = res.fields.lock().ok()?;
                let kind = fields.get("kind")?.as_str_val()?;
                (kind == "database").then(|| "default".to_string())
            }
            ResourceKind::ConfigServiceClient => {
                let fields = res.fields.lock().ok()?;
                let kind = fields.get("kind")?.as_str_val()?;
                if kind != "database" {
                    return None;
                }
                Some(
                    fields
                        .get("config_name")
                        .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                        .unwrap_or_else(|| "default".to_string()),
                )
            }
            _ => None,
        }
    }

    fn build_database_plan(
        config_name: &str,
        method: DatabaseMethod,
        sql: &str,
    ) -> Result<CachedDbPlan, RuntimeControl> {
        let svc = ryo_value::config_registry::get("database", config_name).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "No config 'database' with name '{config_name}' registered. \
                 Did you forget to declare `config database {} {{ ... }}`?",
                if config_name == "default" {
                    "".to_string()
                } else {
                    config_name.to_string()
                }
            ))
        })?;

        let driver_str = svc.driver().unwrap_or("sqlite");
        let driver = DatabaseDriver::parse(driver_str).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Unknown database driver '{}'. Supported: {}",
                driver_str,
                DatabaseDriver::supported_list()
            ))
        })?;

        if driver == DatabaseDriver::Sqlite && svc.blocks.iter().any(|(n, _, _)| n == "pool") {
            return Err(RuntimeControl::Error(format!(
                "E-DB-005: config database '{config_name}' uses driver='sqlite' but \
                 declares a `pool {{ ... }}` block. SQLite uses a single connection — \
                 remove the pool block or switch to driver='postgres' / 'mysql'."
            )));
        }

        let sqlite_path = if driver == DatabaseDriver::Sqlite {
            Some(Arc::<str>::from(
                svc.get_str("path")
                    .or_else(|| svc.get_str("url"))
                    .unwrap_or(":memory:"),
            ))
        } else {
            None
        };
        let sqlite_query_timeout_ms = if driver == DatabaseDriver::Sqlite {
            svc.get_num("query_timeout_ms")
        } else {
            None
        };
        let mysql_sql = if driver == DatabaseDriver::Mysql {
            Some(Arc::<str>::from(ryo_db::mysql::normalize_placeholders(sql)))
        } else {
            None
        };

        Ok(CachedDbPlan {
            driver,
            method,
            config_name: config_name.to_string(),
            sql: Arc::<str>::from(sql),
            mysql_sql,
            sqlite_path,
            sqlite_query_timeout_ms,
            svc,
        })
    }

    fn get_database_plan(
        &mut self,
        call_id: u32,
        config_name: &str,
        method: DatabaseMethod,
        sql: &str,
    ) -> Result<CachedDbPlan, RuntimeControl> {
        let rebuild = self
            .db_plan_cache
            .get(&call_id)
            .map(|plan| {
                plan.config_name != config_name || plan.method != method || plan.sql.as_ref() != sql
            })
            .unwrap_or(true);

        if rebuild {
            let plan = Self::build_database_plan(config_name, method, sql)?;
            self.db_plan_cache.insert(call_id, plan);
        }

        Ok(self.db_plan_cache.get(&call_id).unwrap().clone())
    }

    async fn execute_database_plan(
        plan: &CachedDbPlan,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let params = args.get(1..).unwrap_or(&[]);
        Self::execute_database_plan_params(plan, params).await
    }

    async fn execute_database_plan_params(
        plan: &CachedDbPlan,
        params: &[Value],
    ) -> Result<Value, RuntimeControl> {
        match plan.driver {
            DatabaseDriver::Sqlite => {
                let db_path = plan.sqlite_path.as_deref().unwrap_or(":memory:");
                match plan.method {
                    DatabaseMethod::Query => ryo_db::sqlite::config_query_plan(
                        &plan.config_name,
                        db_path,
                        &plan.sql,
                        params,
                        plan.sqlite_query_timeout_ms,
                    )
                    .await
                    .map_err(RuntimeControl::Error),
                    DatabaseMethod::QueryOne => ryo_db::sqlite::config_query_one_plan(
                        &plan.config_name,
                        db_path,
                        &plan.sql,
                        params,
                        plan.sqlite_query_timeout_ms,
                    )
                    .await
                    .map_err(RuntimeControl::Error),
                    DatabaseMethod::Execute => ryo_db::sqlite::config_execute_plan(
                        &plan.config_name,
                        db_path,
                        &plan.sql,
                        params,
                        plan.sqlite_query_timeout_ms,
                    )
                    .await
                    .map_err(RuntimeControl::Error),
                    DatabaseMethod::Transaction | DatabaseMethod::Prepare => Ok(Value::null()),
                }
            }
            DatabaseDriver::Postgres => match plan.method {
                DatabaseMethod::Query => {
                    ryo_db::postgres::config_query_plan(&plan.svc, &plan.sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::QueryOne => {
                    ryo_db::postgres::config_query_one_plan(&plan.svc, &plan.sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::Execute => {
                    ryo_db::postgres::config_execute_plan(&plan.svc, &plan.sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::Transaction | DatabaseMethod::Prepare => Ok(Value::null()),
            },
            DatabaseDriver::Mysql => {
                let sql = plan.mysql_sql.as_deref().unwrap_or(&plan.sql);
                match plan.method {
                    DatabaseMethod::Query => {
                        ryo_db::mysql::config_query_plan(&plan.svc, sql, params)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::QueryOne => {
                        ryo_db::mysql::config_query_one_plan(&plan.svc, sql, params)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::Execute => {
                        ryo_db::mysql::config_execute_plan(&plan.svc, sql, params)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::Transaction | DatabaseMethod::Prepare => Ok(Value::null()),
                }
            }
        }
    }

    async fn try_dispatch_database_plan(
        &mut self,
        call_id: u32,
        receiver: &Value,
        method: &str,
        args: &[Value],
        sql: &str,
    ) -> Result<Option<Value>, RuntimeControl> {
        let Some(config_name) = Self::database_config_name_from_receiver(receiver) else {
            return Ok(None);
        };

        let Some(method_enum) = DatabaseMethod::parse(method) else {
            return Ok(None);
        };
        if !matches!(
            method_enum,
            DatabaseMethod::Query | DatabaseMethod::QueryOne | DatabaseMethod::Execute
        ) {
            return Ok(None);
        }

        let plan = self.get_database_plan(call_id, &config_name, method_enum, sql)?;
        Self::execute_database_plan(&plan, args).await.map(Some)
    }

    /// Dispatch a method call on a config service (database.query, cache.get, etc.).
    async fn dispatch_config_method(
        kind: &str,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let svc = ryo_value::config_registry::get(kind, config_name).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "No config '{kind}' with name '{config_name}' registered. \
                 Did you forget to declare `config {kind} {} {{ ... }}`?",
                if config_name == "default" {
                    "".to_string()
                } else {
                    config_name.to_string()
                }
            ))
        })?;

        let kind_enum = ConfigKind::parse(kind).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Config kind '{kind}' has no built-in methods. \
                 Use a custom driver or check the kind name."
            ))
        })?;

        match kind_enum {
            ConfigKind::Database => {
                Self::dispatch_database_method(&svc, config_name, method, args).await
            }
            ConfigKind::Cache => Self::dispatch_cache_method(&svc, config_name, method, args).await,
            ConfigKind::Queue => Self::dispatch_queue_method(&svc, config_name, method, args).await,
            ConfigKind::Storage => {
                Self::dispatch_storage_method(&svc, config_name, method, args).await
            }
            ConfigKind::Mail | ConfigKind::Secrets => Err(RuntimeControl::Error(format!(
                "Config kind '{}' has no built-in methods. \
                 Use a custom driver or check the kind name.",
                kind_enum.as_str()
            ))),
        }
    }

    /// Database config service methods: query, query_one, execute, exec, transaction
    async fn dispatch_database_method(
        svc: &ryo_value::config_registry::ConfigService,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        // Helper kept inside impl scope — extracts first row of a list, or null.
        fn first_row_or_null(rows: Value) -> Value {
            if let Some(list) = rows.as_list()
                && let Some(first) = list.first()
            {
                return first.clone();
            }
            Value::null()
        }

        let driver_str = svc.driver().unwrap_or("sqlite");
        let driver = DatabaseDriver::parse(driver_str).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Unknown database driver '{}'. Supported: {}",
                driver_str,
                DatabaseDriver::supported_list()
            ))
        })?;
        let method_enum = DatabaseMethod::parse(method).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "database '{config_name}' has no method '{method}'. Available: {}",
                DatabaseMethod::supported_list()
            ))
        })?;

        // Helper: extract (sql, params) from args.
        // Returns borrows into `args` — zero heap allocation.
        fn parse_sql_and_params<'a>(
            args: &'a [Value],
            method: &str,
        ) -> Result<(&'a str, &'a [Value]), RuntimeControl> {
            let sql = args.first().and_then(|v| v.as_str_val()).ok_or_else(|| {
                RuntimeControl::Error(format!(
                    "database.{method}() requires a SQL string argument"
                ))
            })?;
            Ok((sql, args.get(1..).unwrap_or(&[])))
        }

        // Audit: reject `pool { ... }` block on sqlite (no connection pool concept).
        if driver == DatabaseDriver::Sqlite && svc.blocks.iter().any(|(n, _, _)| n == "pool") {
            return Err(RuntimeControl::Error(format!(
                "E-DB-005: config database '{config_name}' uses driver='sqlite' but \
                 declares a `pool {{ ... }}` block. SQLite uses a single connection — \
                 remove the pool block or switch to driver='postgres' / 'mysql'."
            )));
        }

        match driver {
            DatabaseDriver::Sqlite => {
                let db_path = svc
                    .get_str("path")
                    .or_else(|| svc.get_str("url"))
                    .unwrap_or(":memory:");
                let query_timeout_ms = svc.get_num("query_timeout_ms");

                match method_enum {
                    DatabaseMethod::Query => {
                        let (sql, params) = parse_sql_and_params(args, "query")?;
                        ryo_db::sqlite::config_query(
                            config_name,
                            db_path,
                            sql,
                            params,
                            query_timeout_ms,
                        )
                        .await
                        .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::QueryOne => {
                        let (sql, params) = parse_sql_and_params(args, "query_one")?;
                        let rows = ryo_db::sqlite::config_query(
                            config_name,
                            db_path,
                            sql,
                            params,
                            query_timeout_ms,
                        )
                        .await
                        .map_err(RuntimeControl::Error)?;
                        Ok(first_row_or_null(rows))
                    }
                    DatabaseMethod::Execute => {
                        let (sql, params) = parse_sql_and_params(args, method)?;
                        ryo_db::sqlite::config_execute(
                            config_name,
                            db_path,
                            sql,
                            params,
                            query_timeout_ms,
                        )
                        .await
                        .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::Transaction => {
                        ryo_db::sqlite::config_transaction(config_name, db_path, query_timeout_ms)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    DatabaseMethod::Prepare => {
                        todo!("database.prepare() is not yet implemented for sqlite driver")
                    }
                }
            }
            DatabaseDriver::Postgres => match method_enum {
                DatabaseMethod::Query => {
                    let (sql, params) = parse_sql_and_params(args, "query")?;
                    ryo_db::postgres::config_query(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::QueryOne => {
                    let (sql, params) = parse_sql_and_params(args, "query_one")?;
                    ryo_db::postgres::config_query_one(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::Execute => {
                    let (sql, params) = parse_sql_and_params(args, method)?;
                    ryo_db::postgres::config_execute(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::Transaction => ryo_db::postgres::config_transaction(svc)
                    .await
                    .map_err(RuntimeControl::Error),

                DatabaseMethod::Prepare => {
                    let sql = args.first().and_then(|v| v.as_str_val()).ok_or_else(|| {
                        RuntimeControl::Error(
                            "database.prepare() requires a SQL string argument".into(),
                        )
                    })?;
                    ryo_db::postgres::config_prepare(svc, sql)
                        .await
                        .map_err(RuntimeControl::Error)
                }
            },
            DatabaseDriver::Mysql => match method_enum {
                DatabaseMethod::Query => {
                    let (sql, params) = parse_sql_and_params(args, "query")?;
                    ryo_db::mysql::config_query(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::QueryOne => {
                    let (sql, params) = parse_sql_and_params(args, "query_one")?;
                    ryo_db::mysql::config_query_one(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::Execute => {
                    let (sql, params) = parse_sql_and_params(args, method)?;
                    ryo_db::mysql::config_execute(svc, sql, params)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                DatabaseMethod::Transaction => ryo_db::mysql::config_transaction(svc)
                    .await
                    .map_err(RuntimeControl::Error),

                DatabaseMethod::Prepare => {
                    todo!("database.prepare() is not yet implemented for mysql driver")
                }
            },
        }
    }

    /// Cache config service methods: get, set, del, has, clear, keys
    async fn dispatch_cache_method(
        svc: &ryo_value::config_registry::ConfigService,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let driver_str = svc.driver().unwrap_or("memory");
        let driver = CacheDriver::parse(driver_str).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Unknown cache driver '{}'. Supported: {}",
                driver_str,
                CacheDriver::supported_list()
            ))
        })?;

        match driver {
            CacheDriver::Memory => {
                use ryo_storage::memory_cache;
                match method {
                    // ── Core CRUD ──
                    "get" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.get() requires a key".into())
                        })?;
                        Ok(memory_cache::get(config_name, &key))
                    }
                    "set" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.set() requires a key".into())
                        })?;
                        let value = args.get(1).cloned().unwrap_or(Value::null());
                        let ttl_ms = args.get(2).and_then(|v| v.as_number()).map(|n| n as u64);
                        memory_cache::set(config_name, &key, value, ttl_ms);
                        Ok(Value::null())
                    }
                    "del" | "delete" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.del() requires a key".into())
                        })?;
                        Ok(Value::bool_(memory_cache::del(config_name, &key)))
                    }
                    "has" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.has() requires a key".into())
                        })?;
                        Ok(Value::bool_(memory_cache::has(config_name, &key)))
                    }
                    "clear" => {
                        memory_cache::clear(config_name);
                        Ok(Value::null())
                    }
                    "keys" => Ok(memory_cache::keys(config_name)),

                    // ── Extended reads ──
                    "values" => Ok(memory_cache::values(config_name)),
                    "entries" => Ok(memory_cache::entries(config_name)),
                    "entry" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.entry() requires a key".into())
                        })?;
                        Ok(memory_cache::entry(config_name, &key))
                    }
                    "size" | "len" => Ok(Value::number(memory_cache::size(config_name) as f64)),

                    // ── Batch operations ──
                    "get_many" => {
                        let keys_list: Vec<String> = match args.first().and_then(|v| v.as_list()) {
                            Some(l) => l
                                .iter()
                                .filter_map(|v: &Value| v.as_str_val().map(|s| s.to_string()))
                                .collect(),
                            None => {
                                return Err(RuntimeControl::Error(
                                    "cache.get_many() requires an array of string keys".into(),
                                ));
                            }
                        };
                        Ok(memory_cache::get_many(config_name, &keys_list))
                    }
                    "set_many" => {
                        let pairs: Vec<(String, Value)> = match args.first() {
                            Some(v) => {
                                if let Some(map) = v.as_map() {
                                    map.iter()
                                        .map(|(k, v)| (k.to_string(), v.clone()))
                                        .collect()
                                } else {
                                    return Err(RuntimeControl::Error(
                                        "cache.set_many() requires a map {key: value}".into(),
                                    ));
                                }
                            }
                            None => {
                                return Err(RuntimeControl::Error(
                                    "cache.set_many() requires a map argument".into(),
                                ));
                            }
                        };
                        let ttl_ms = args.get(1).and_then(|v| v.as_number()).map(|n| n as u64);
                        memory_cache::set_many(config_name, &pairs, ttl_ms);
                        Ok(Value::null())
                    }
                    "del_many" => {
                        let keys_list: Vec<String> = match args.first().and_then(|v| v.as_list()) {
                            Some(l) => l
                                .iter()
                                .filter_map(|v: &Value| v.as_str_val().map(|s| s.to_string()))
                                .collect(),
                            None => {
                                return Err(RuntimeControl::Error(
                                    "cache.del_many() requires an array of string keys".into(),
                                ));
                            }
                        };
                        Ok(Value::number(
                            memory_cache::del_many(config_name, &keys_list) as f64,
                        ))
                    }

                    // ── Atomic operations ──
                    "take" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.take() requires a key".into())
                        })?;
                        Ok(memory_cache::take(config_name, &key))
                    }
                    "get_or_set" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.get_or_set() requires a key".into())
                        })?;
                        let default = args.get(1).cloned().unwrap_or(Value::null());
                        let ttl_ms = args.get(2).and_then(|v| v.as_number()).map(|n| n as u64);
                        Ok(memory_cache::get_or_set(config_name, &key, default, ttl_ms))
                    }
                    "rename" => {
                        let old_key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.rename() requires an old key".into())
                        })?;
                        let new_key = args.get(1).cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.rename() requires a new key".into())
                        })?;
                        Ok(Value::bool_(memory_cache::rename(
                            config_name,
                            &old_key,
                            &new_key,
                        )))
                    }
                    "increment" | "incr" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.increment() requires a key".into())
                        })?;
                        let amount = args.get(1).and_then(|v| v.as_number()).unwrap_or(1.0);
                        Ok(memory_cache::increment(config_name, &key, amount))
                    }
                    "decrement" | "decr" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.decrement() requires a key".into())
                        })?;
                        let amount = args.get(1).and_then(|v| v.as_number()).unwrap_or(1.0);
                        Ok(memory_cache::decrement(config_name, &key, amount))
                    }

                    // ── TTL management ──
                    "ttl" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.ttl() requires a key".into())
                        })?;
                        Ok(memory_cache::ttl(config_name, &key))
                    }
                    "expire" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.expire() requires a key".into())
                        })?;
                        let ttl_ms = args.get(1).and_then(|v| v.as_number()).ok_or_else(|| {
                            RuntimeControl::Error(
                                "cache.expire() requires ttl_ms as second argument".into(),
                            )
                        })? as u64;
                        Ok(Value::bool_(memory_cache::expire(
                            config_name,
                            &key,
                            ttl_ms,
                        )))
                    }
                    "persist" => {
                        let key = args.first().cloned().ok_or_else(|| {
                            RuntimeControl::Error("cache.persist() requires a key".into())
                        })?;
                        Ok(Value::bool_(memory_cache::persist(config_name, &key)))
                    }

                    // ── Stats ──
                    "stats" => Ok(memory_cache::stats(config_name)),

                    other => Err(RuntimeControl::Error(format!(
                        "cache '{}' has no method '{other}'. Available: get, set, del, has, clear, keys, values, entries, size, get_many, set_many, del_many, take, get_or_set, rename, increment, decrement, ttl, expire, persist, stats",
                        config_name
                    ))),
                }
            }
            CacheDriver::Redis | CacheDriver::Memcached => Err(RuntimeControl::Error(format!(
                "Cache driver '{}' is not yet implemented. Currently supported: memory",
                driver_str
            ))),
        }
    }

    /// Queue config service methods: full API
    async fn dispatch_queue_method(
        svc: &ryo_value::config_registry::ConfigService,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let driver_str = svc.driver().unwrap_or("memory");
        let driver = QueueDriver::parse(driver_str).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Unknown queue driver '{}'. Supported: {}",
                driver_str,
                QueueDriver::supported_list()
            ))
        })?;

        match driver {
            QueueDriver::Memory => {
                use ryo_storage::memory_queue;

                // Helper: extract topic string from first arg
                macro_rules! topic_arg {
                    ($method_name:expr) => {
                        args.first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .ok_or_else(|| {
                                RuntimeControl::Error(format!(
                                    "queue.{}() requires a topic string",
                                    $method_name
                                ))
                            })?
                    };
                }

                match method {
                    // ── Core operations ──
                    "publish" | "push" => {
                        let topic = topic_arg!("publish");
                        let payload = args.get(1).cloned().unwrap_or(Value::null());
                        Ok(memory_queue::publish(config_name, &topic, payload))
                    }
                    "publish_many" => {
                        let topic = topic_arg!("publish_many");
                        let items: Vec<Value> = match args.get(1).and_then(|v| v.as_list()) {
                            Some(l) => l.to_vec(),
                            None => {
                                return Err(RuntimeControl::Error(
                                    "queue.publish_many() requires an array as second argument"
                                        .into(),
                                ));
                            }
                        };
                        Ok(Value::number(
                            memory_queue::publish_many(config_name, &topic, &items) as f64,
                        ))
                    }
                    "pop" => {
                        let topic = topic_arg!("pop");
                        Ok(memory_queue::pop(config_name, &topic))
                    }
                    "pop_many" => {
                        let topic = topic_arg!("pop_many");
                        let n = args.get(1).and_then(|v| v.as_number()).unwrap_or(1.0) as usize;
                        Ok(memory_queue::pop_many(config_name, &topic, n))
                    }
                    "peek" => {
                        let topic = topic_arg!("peek");
                        Ok(memory_queue::peek(config_name, &topic))
                    }
                    "peek_many" => {
                        let topic = topic_arg!("peek_many");
                        let n = args.get(1).and_then(|v| v.as_number()).unwrap_or(1.0) as usize;
                        Ok(memory_queue::peek_many(config_name, &topic, n))
                    }

                    // ── Acknowledgement ──
                    "ack" => {
                        let topic = topic_arg!("ack");
                        let msg_id = args.get(1).and_then(|v| v.as_number()).ok_or_else(|| {
                            RuntimeControl::Error(
                                "queue.ack() requires msg_id as second argument".into(),
                            )
                        })? as u64;
                        Ok(Value::bool_(memory_queue::ack(config_name, &topic, msg_id)))
                    }
                    "nack" => {
                        let topic = topic_arg!("nack");
                        let msg_id = args.get(1).and_then(|v| v.as_number()).ok_or_else(|| {
                            RuntimeControl::Error(
                                "queue.nack() requires msg_id as second argument".into(),
                            )
                        })? as u64;
                        Ok(Value::bool_(memory_queue::nack(
                            config_name,
                            &topic,
                            msg_id,
                        )))
                    }
                    "retry" => {
                        let topic = topic_arg!("retry");
                        let msg_id = args.get(1).and_then(|v| v.as_number()).ok_or_else(|| {
                            RuntimeControl::Error(
                                "queue.retry() requires msg_id as second argument".into(),
                            )
                        })? as u64;
                        Ok(Value::bool_(memory_queue::retry(
                            config_name,
                            &topic,
                            msg_id,
                        )))
                    }
                    "dead_letter" => {
                        let topic = topic_arg!("dead_letter");
                        let msg_id = args.get(1).and_then(|v| v.as_number()).ok_or_else(|| {
                            RuntimeControl::Error(
                                "queue.dead_letter() requires msg_id as second argument".into(),
                            )
                        })? as u64;
                        let reason = args
                            .get(2)
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                            .unwrap_or_else(|| "unknown".to_string());
                        Ok(Value::bool_(memory_queue::dead_letter(
                            config_name,
                            &topic,
                            msg_id,
                            &reason,
                        )))
                    }

                    // ── Inspection ──
                    "count" | "len" | "size" => {
                        let topic = topic_arg!("count");
                        Ok(Value::number(
                            memory_queue::count(config_name, &topic) as f64
                        ))
                    }
                    "pending" => {
                        let topic = topic_arg!("pending");
                        Ok(Value::number(
                            memory_queue::pending(config_name, &topic) as f64
                        ))
                    }
                    "dead_count" => {
                        let topic = topic_arg!("dead_count");
                        Ok(Value::number(
                            memory_queue::dead_count(config_name, &topic) as f64
                        ))
                    }
                    "dead_letters" => {
                        let topic = topic_arg!("dead_letters");
                        Ok(memory_queue::get_dead_letters(config_name, &topic))
                    }
                    "drain" => {
                        let topic = topic_arg!("drain");
                        let n = args.get(1).and_then(|v| v.as_number()).map(|n| n as usize);
                        Ok(memory_queue::drain(config_name, &topic, n))
                    }
                    "topics" => Ok(memory_queue::topics(config_name)),
                    "has_topic" => {
                        let topic = topic_arg!("has_topic");
                        Ok(Value::bool_(memory_queue::has_topic(config_name, &topic)))
                    }

                    // ── Lifecycle ──
                    "clear" | "purge" => {
                        let topic = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()));
                        memory_queue::clear(config_name, topic.as_deref());
                        Ok(Value::null())
                    }

                    // ── Stats ──
                    "stats" => {
                        let topic = args
                            .first()
                            .and_then(|v| v.as_str_val().map(|s| s.to_string()));
                        Ok(memory_queue::stats(config_name, topic.as_deref()))
                    }

                    other => Err(RuntimeControl::Error(format!(
                        "queue '{}' has no method '{other}'. Available: publish, publish_many, pop, pop_many, peek, peek_many, ack, nack, retry, dead_letter, count, pending, dead_count, dead_letters, drain, topics, has_topic, clear, purge, stats",
                        config_name
                    ))),
                }
            }
        }
    }

    /// Storage config service methods: read, write, delete, exists, list
    async fn dispatch_storage_method(
        svc: &ryo_value::config_registry::ConfigService,
        config_name: &str,
        method: &str,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        let driver_str = svc.driver().unwrap_or("local");
        let driver = StorageDriver::parse(driver_str).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "Unknown storage driver '{}'. Supported: {}",
                driver_str,
                StorageDriver::supported_list()
            ))
        })?;

        match driver {
            StorageDriver::Local => {
                let base_path = svc.get_str("path").unwrap_or("./storage");
                match method {
                    "read" => {
                        let file_path = Self::storage_path_arg(args, "read")?;
                        ryo_storage::local_storage::read(base_path, &file_path)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    "write" => {
                        let (file_path, content) = Self::storage_write_args(args)?;
                        ryo_storage::local_storage::write(base_path, &file_path, &content)
                            .await
                            .map_err(RuntimeControl::Error)
                    }

                    "delete" | "del" => {
                        let file_path = Self::storage_path_arg(args, "delete")?;
                        ryo_storage::local_storage::delete(base_path, &file_path)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    "exists" => {
                        let file_path = Self::storage_path_arg(args, "exists")?;
                        Ok(Value::bool_(ryo_storage::local_storage::exists(
                            base_path, &file_path,
                        )))
                    }
                    "list" => {
                        let dir_path = Self::storage_list_arg(args);
                        ryo_storage::local_storage::list(base_path, &dir_path)
                            .await
                            .map_err(RuntimeControl::Error)
                    }
                    other => Err(RuntimeControl::Error(format!(
                        "storage '{}' has no method '{other}'. Available: read, write, delete, exists, list",
                        config_name
                    ))),
                }
            }
            StorageDriver::S3 | StorageDriver::Minio => match method {
                "read" => {
                    let file_path = Self::storage_path_arg(args, "read")?;
                    ryo_storage::s3_storage::read(svc, &file_path)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                "write" => {
                    let (file_path, content) = Self::storage_write_args(args)?;
                    ryo_storage::s3_storage::write(svc, &file_path, &content)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                "delete" | "del" => {
                    let file_path = Self::storage_path_arg(args, "delete")?;
                    ryo_storage::s3_storage::delete(svc, &file_path)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                "exists" => {
                    let file_path = Self::storage_path_arg(args, "exists")?;
                    ryo_storage::s3_storage::exists(svc, &file_path)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                "list" => {
                    let dir_path = Self::storage_list_arg(args);
                    ryo_storage::s3_storage::list(svc, &dir_path)
                        .await
                        .map_err(RuntimeControl::Error)
                }
                other => Err(RuntimeControl::Error(format!(
                    "storage '{}' has no method '{other}'. Available: read, write, delete, exists, list",
                    config_name
                ))),
            },
            StorageDriver::Gcs | StorageDriver::AzureBlob => Err(RuntimeControl::Error(format!(
                "Storage driver '{}' is not yet implemented. Currently supported: local, s3",
                driver_str
            ))),
        }
    }

    fn storage_path_arg(args: &[Value], method: &str) -> Result<String, RuntimeControl> {
        args.first()
            .and_then(|value| value.as_str_val().map(|text| text.to_string()))
            .ok_or_else(|| {
                RuntimeControl::Error(format!("storage.{method}() requires a file path"))
            })
    }

    fn storage_write_args(args: &[Value]) -> Result<(String, String), RuntimeControl> {
        let file_path = Self::storage_path_arg(args, "write")?;
        let content = args
            .get(1)
            .and_then(|value| value.as_str_val().map(|text| text.to_string()))
            .ok_or_else(|| {
                RuntimeControl::Error("storage.write() requires content as second argument".into())
            })?;
        Ok((file_path, content))
    }

    fn storage_list_arg(args: &[Value]) -> String {
        args.first()
            .and_then(|value| value.as_str_val().map(|text| text.to_string()))
            .unwrap_or_else(|| ".".to_string())
    }

    fn dispatch_ws_socket_method(
        &self,
        method: &str,
        args: &[Value],
    ) -> Result<Option<WsAction>, RuntimeControl> {
        let Some(method_kind) = WsSocketMethod::parse(method) else {
            return Ok(None);
        };

        match method_kind {
            WsSocketMethod::Send => {
                let text = args.first().map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Send(text)))
            }
            WsSocketMethod::SendJson => {
                let json_str = args
                    .first()
                    .map(|v| ryo_builtins::json::to_json(v).unwrap_or_else(|_| v.stringify()))
                    .unwrap_or_default();
                Ok(Some(WsAction::SendJson(json_str)))
            }
            WsSocketMethod::Close => {
                let code = args
                    .first()
                    .and_then(|v| v.as_number())
                    .map(|n| n as u16)
                    .unwrap_or(1000);
                let reason = args.get(1).map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Close(code, reason)))
            }
            WsSocketMethod::Join => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.join() requires room name".into())
                })?;
                Ok(Some(WsAction::Join(room)))
            }
            WsSocketMethod::Leave => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.leave() requires room name".into())
                })?;
                Ok(Some(WsAction::Leave(room)))
            }
            WsSocketMethod::Broadcast => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.broadcast() requires room name".into())
                })?;
                let msg = args.get(1).map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Broadcast(room, msg, false)))
            }
            WsSocketMethod::BroadcastAll => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.broadcast_all() requires room name".into())
                })?;
                let msg = args.get(1).map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Broadcast(room, msg, true)))
            }
            WsSocketMethod::RoomSize => Ok(None),
        }
    }

    // ── HTML rendering ─────────────────────────────────────────

    #[async_recursion::async_recursion]
    async fn render_html_nodes(
        &mut self,
        nodes: &[HtmlNode],
        buf: &mut String,
    ) -> Result<(), RuntimeControl> {
        for node in nodes {
            self.render_html_node(node, buf).await?;
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    async fn render_html_node(
        &mut self,
        node: &HtmlNode,
        buf: &mut String,
    ) -> Result<(), RuntimeControl> {
        match node {
            HtmlNode::Text(text) => {
                buf.push_str(text);
            }
            HtmlNode::Interpolation(expr) => {
                let val = self.eval_expr(expr).await?;
                // If the value is already Html, insert raw (trusted content)
                if let Some(html) = val.as_html() {
                    buf.push_str(html);
                } else {
                    // Auto-escape for XSS protection
                    buf.push_str(&html_escape(&val.stringify()));
                }
            }
            HtmlNode::Element {
                tag,
                attrs,
                children,
            } => {
                buf.push('<');
                buf.push_str(tag);
                self.render_html_attrs(attrs, buf).await?;
                buf.push('>');
                if !is_void_element(tag) {
                    self.render_html_nodes(children, buf).await?;
                    buf.push_str("</");
                    buf.push_str(tag);
                    buf.push('>');
                }
            }
            HtmlNode::Component {
                name,
                deferred,
                attrs,
                children,
            } => {
                // Render children first (they become the `children` argument)
                // Save chunk state so deferred children inside wrappers don't
                // leak to the stream or the parent's chunk list.
                let saved_state = if self.record_html_chunks {
                    let saved_chunks = std::mem::take(&mut self.html_chunks);
                    let saved_has = self.html_has_chunks;
                    let saved_sender = self.html_chunk_sender.take();
                    self.html_has_chunks = false;
                    Some((saved_chunks, saved_has, saved_sender))
                } else {
                    None
                };
                let mut children_buf = String::new();
                self.render_html_nodes(children, &mut children_buf).await?;

                if let Some((saved_chunks, saved_has, saved_sender)) = saved_state {
                    let child_chunks = std::mem::take(&mut self.html_chunks);
                    self.html_chunks = saved_chunks;
                    self.html_has_chunks = saved_has;
                    self.html_chunk_sender = saved_sender;
                    if !child_chunks.is_empty() {
                        let mut combined_children = child_chunks.concat();
                        combined_children.push_str(&children_buf);
                        children_buf = combined_children;
                    }
                }

                let children_val = if children_buf.is_empty() {
                    Value::null()
                } else {
                    Value::html(&children_buf)
                };

                // Build args: named attrs become positional args in declaration order
                // + `children` as the last arg if non-null
                let mut arg_vals = Vec::new();
                for attr in attrs {
                    match attr {
                        HtmlAttr::Static { value, .. } => {
                            arg_vals.push(Value::str(value.as_str()));
                        }
                        HtmlAttr::Dynamic { value, .. } => {
                            arg_vals.push(self.eval_expr(value).await?);
                        }
                    }
                }
                // Always pass children as the last argument
                arg_vals.push(children_val);

                // For deferred components at any html depth: instead of executing
                // inline (which blocks everything below), insert a placeholder
                // and queue the invocation.  After the page shell is fully
                // rendered we execute the queue and stream each result with a
                // <template>/<script> pair that swaps the placeholder content
                // — true out-of-order streaming.
                let is_streaming_boundary =
                    *deferred && self.record_html_chunks && self.html_render_depth >= 1;

                if is_streaming_boundary {
                    let fn_idx = self.funcs.get_index(name).ok_or_else(|| {
                        RuntimeControl::Error(format!("Unknown component '{name}'"))
                    })?;
                    let id = self.deferred_id_counter;
                    self.deferred_id_counter += 1;
                    // Placeholder — `display:contents` so it doesn't affect layout.
                    // If the component had children, render them as fallback content
                    // inside the placeholder so the user sees something while the
                    // deferred component executes (React-Suspense-style fallback).
                    buf.push_str("<div id=\"ryo-d-");
                    buf.push_str(&id.to_string());
                    buf.push_str("\" style=\"display:contents\">");
                    buf.push_str(&children_buf); // fallback (may be empty)
                    buf.push_str("</div>");
                    self.deferred_queue.push(DeferredWork::Component {
                        id,
                        fn_idx,
                        args: arg_vals,
                    });
                } else {
                    // Non-deferred (or nested) — execute immediately
                    let result = if let Some(fn_idx) = self.funcs.get_index(name) {
                        self.execute_user_fn(fn_idx, &arg_vals).await?
                    } else {
                        return Err(RuntimeControl::Error(format!("Unknown component '{name}'")));
                    };

                    let rendered = if let Some(html) = result.as_html() {
                        html.to_string()
                    } else {
                        html_escape(&result.stringify())
                    };
                    buf.push_str(&rendered);
                }
            }
            HtmlNode::If { cond, then_, else_ } => {
                let val = self.eval_expr(cond).await?;
                if truthy(&val) {
                    self.render_html_nodes(then_, buf).await?;
                } else {
                    self.render_html_nodes(else_, buf).await?;
                }
            }
            HtmlNode::ForIn {
                var_id,
                variable,
                iterable,
                body,
                fallback,
                streamed,
            } => {
                let var_slot: Option<u16> = {
                    let vid = var_id.0 as usize;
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

                // Determine if this is a streaming boundary: @for at any html
                // depth with chunk recording enabled.  The placeholder flows
                // up through component buffers into the shell; the deferred
                // queue runs after the outermost html{} flushes that shell.
                let is_streaming_boundary =
                    *streamed && self.record_html_chunks && self.html_render_depth >= 1;

                // At a streaming boundary, defer the @for to run after the
                // shell is flushed.  This ensures the page structure (Layout,
                // FeatureSection, table header) renders instantly while the
                // stream rows are sent progressively.
                if is_streaming_boundary {
                    let outer_frame_base = self.frames.last().map(|f| f.base);
                    let iter_val = self.eval_expr(iterable).await?;

                    let id = self.deferred_id_counter;
                    self.deferred_id_counter += 1;

                    // Placeholder div — developer JS can target id="ryo-for-{N}"
                    // to remove or replace it with the streamed rows.
                    buf.push_str("<div id=\"ryo-for-");
                    buf.push_str(&id.to_string());
                    buf.push_str("\" style=\"display:contents\">");
                    // Render fallback nodes (from `else { ... }`) inside the placeholder.
                    if !fallback.is_empty() {
                        self.render_html_nodes(fallback, buf).await?;
                    }
                    buf.push_str("</div>");

                    self.deferred_queue.push(DeferredWork::ForIn {
                        id,
                        var_slot,
                        variable: variable.clone(),
                        iterable: iter_val,
                        body: body.clone(),
                        outer_frame_base,
                    });
                    return Ok(());
                }

                // Non-streaming path: resolve items eagerly and render inline.
                let iter_val = self.eval_expr(iterable).await?;
                let items = if let Some(list) = iter_val.as_list() {
                    list.clone()
                } else if iter_val.as_stream().is_some() || iter_val.as_lazy_stream().is_some() {
                    if iter_val.as_lazy_stream().is_some() {
                        self.materialize_pipeline(&iter_val, &[], None).await?
                    } else {
                        self.collect_stream_items(&iter_val, None).await?
                    }
                } else {
                    return Err(RuntimeControl::Error(
                        "for..in in html block requires a list or stream".into(),
                    ));
                };

                for item in &items {
                    if let (Some(slot), Some(frame)) = (var_slot, self.frames.last()) {
                        self.locals_slab[frame.base + slot as usize] = item.clone();
                        self.render_html_nodes(body, buf).await?;
                    } else {
                        self.env.begin_scope();
                        self.env.define(variable.clone(), item.clone());
                        self.render_html_nodes(body, buf).await?;
                        self.env.end_scope();
                    }
                }
            }
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    async fn render_html_attrs(
        &mut self,
        attrs: &[HtmlAttr],
        buf: &mut String,
    ) -> Result<(), RuntimeControl> {
        for attr in attrs {
            match attr {
                HtmlAttr::Static { name, value } => {
                    if value.is_empty() {
                        // Boolean attribute
                        buf.push(' ');
                        buf.push_str(name);
                    } else {
                        buf.push(' ');
                        buf.push_str(name);
                        buf.push_str("=\"");
                        buf.push_str(&html_escape_attr(value));
                        buf.push('"');
                    }
                }
                HtmlAttr::Dynamic { name, value } => {
                    let val = self.eval_expr(value).await?;
                    // Boolean attributes: if value is false/null, omit entirely
                    if val.is_null() || val.as_bool() == Some(false) {
                        continue;
                    }
                    // If true, render as boolean attribute
                    if val.as_bool() == Some(true) {
                        buf.push(' ');
                        buf.push_str(name);
                        continue;
                    }
                    buf.push(' ');
                    buf.push_str(name);
                    buf.push_str("=\"");
                    buf.push_str(&html_escape_attr(&val.stringify()));
                    buf.push('"');
                }
            }
        }
        Ok(())
    }

    #[async_recursion::async_recursion]
    async fn run_catch_handler(
        &mut self,
        handler: &CatchHandler,
        error_val: Value,
    ) -> Result<Value, RuntimeControl> {
        match handler {
            CatchHandler::Block(param, b) => {
                self.env.begin_scope();
                if let Some(name) = param {
                    self.env.define(name.clone(), error_val);
                }
                // Execute all statements except the last.
                // The last Stmt::Expr becomes the default value for the catch expression.
                // `return` propagates as a real function return.
                let stmts = &b.stmts;
                let (init, last) = if stmts.is_empty() {
                    (&stmts[..], None)
                } else {
                    (&stmts[..stmts.len() - 1], Some(&stmts[stmts.len() - 1]))
                };

                for s in init {
                    if let Err(ctrl) = self.execute_stmt(s).await {
                        self.env.end_scope();
                        return Err(ctrl); // Return/Break/Throw all propagate
                    }
                }

                let result = match last {
                    // Last statement is a bare expression → its value is the catch result
                    Some(Stmt::Expr { expr, .. }) => match self.eval_expr(expr).await {
                        Ok(v) => Ok(v),
                        Err(ctrl) => {
                            self.env.end_scope();
                            return Err(ctrl);
                        }
                    },
                    // Last statement is something else (let, if, return, etc.)
                    Some(other) => {
                        if let Err(ctrl) = self.execute_stmt(other).await {
                            self.env.end_scope();
                            return Err(ctrl); // return propagates!
                        }
                        Ok(Value::null())
                    }
                    None => Ok(Value::null()),
                };

                self.env.end_scope();
                result
            }
            CatchHandler::Arrow(param, e) => {
                if let Some(name) = param {
                    self.env.begin_scope();
                    self.env.define(name.clone(), error_val);
                    let result = self.eval_expr(e).await;
                    self.env.end_scope();
                    result
                } else {
                    self.eval_expr(e).await
                }
            }
        }
    }

    /// Execute a shell command from `sh$"..."` or one line of `shell {}`.
    /// Parts alternate: Str("literal ") / Expr(interpolated).
    /// Str parts are split on whitespace into multiple argv words;
    /// Expr parts become a single atomic argument (no splitting).
    async fn eval_sh_cmd(
        &mut self,
        parts: &[ryo_compiler::ast::Expr],
    ) -> Result<Value, RuntimeControl> {
        use ryo_value::value::ShellResultData;

        // Build argv
        let mut argv: Vec<String> = Vec::new();
        for part in parts {
            match &part.kind {
                ExprKind::Str(s) => {
                    for word in s.split_whitespace() {
                        argv.push(word.to_string());
                    }
                }
                _ => {
                    let val = self.eval_expr(part).await?;
                    argv.push(val.stringify());
                }
            }
        }

        if argv.is_empty() {
            return Ok(Value::shell_result(ShellResultData {
                ok: true,
                code: 0,
                stdout: String::new(),
                stderr: String::new(),
            }));
        }

        let program = argv.remove(0);
        let output = tokio::process::Command::new(&program)
            .args(&argv)
            .output()
            .await
            .map_err(|e| RuntimeControl::Error(format!("sh: failed to start {program:?}: {e}")))?;

        let code = output.status.code().unwrap_or(-1) as i64;
        let ok = output.status.success();
        let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();

        Ok(Value::shell_result(ShellResultData {
            ok,
            code,
            stdout,
            stderr,
        }))
    }
}

// ── Duration method dispatch ─────────────────────────────────────────────────

fn dispatch_duration_method(
    nanos: i64,
    method: &str,
    args: &[Value],
) -> Result<Value, RuntimeControl> {
    use ryo_value::value::format_duration;
    match method {
        // Predicates
        "is_zero" => Ok(Value::bool_(nanos == 0)),
        "is_positive" => Ok(Value::bool_(nanos > 0)),
        "is_negative" => Ok(Value::bool_(nanos < 0)),
        "sign" => Ok(Value::number(nanos.signum() as f64)),
        "abs" => Ok(Value::duration(nanos.abs())),

        // Float conversions (may be fractional)
        "in_nanoseconds" => Ok(Value::number(nanos as f64)),
        "in_microseconds" => Ok(Value::number(nanos as f64 / 1_000.0)),
        "in_milliseconds" => Ok(Value::number(nanos as f64 / 1_000_000.0)),
        "in_seconds" => Ok(Value::number(nanos as f64 / 1_000_000_000.0)),
        "in_minutes" => Ok(Value::number(nanos as f64 / 60_000_000_000.0)),
        "in_hours" => Ok(Value::number(nanos as f64 / 3_600_000_000_000.0)),
        "in_days" => Ok(Value::number(nanos as f64 / 86_400_000_000_000.0)),

        // Integer (truncating) conversions
        "whole_nanoseconds" => Ok(Value::number(nanos as f64)),
        "whole_microseconds" => Ok(Value::number((nanos / 1_000) as f64)),
        "whole_milliseconds" => Ok(Value::number((nanos / 1_000_000) as f64)),
        "whole_seconds" => Ok(Value::number((nanos / 1_000_000_000) as f64)),
        "whole_minutes" => Ok(Value::number((nanos / 60_000_000_000) as f64)),
        "whole_hours" => Ok(Value::number((nanos / 3_600_000_000_000) as f64)),
        "whole_days" => Ok(Value::number((nanos / 86_400_000_000_000) as f64)),

        // Component parts (like time struct fields)
        "nanoseconds_part" => Ok(Value::number((nanos.abs() % 1_000) as f64)),
        "microseconds_part" => Ok(Value::number(((nanos.abs() % 1_000_000) / 1_000) as f64)),
        "milliseconds_part" => Ok(Value::number(
            ((nanos.abs() % 1_000_000_000) / 1_000_000) as f64,
        )),
        "seconds_part" => Ok(Value::number(
            ((nanos.abs() % 60_000_000_000) / 1_000_000_000) as f64,
        )),
        "minutes_part" => Ok(Value::number(
            ((nanos.abs() % 3_600_000_000_000) / 60_000_000_000) as f64,
        )),
        "hours_part" => Ok(Value::number(
            ((nanos.abs() % 86_400_000_000_000) / 3_600_000_000_000) as f64,
        )),

        // Rounding (unit = Duration argument)
        "round" | "floor" | "ceil" | "trunc" => {
            let unit = args
                .first()
                .and_then(|v| v.as_duration_nanos())
                .unwrap_or(1_000_000_000);
            if unit == 0 {
                return Err(RuntimeControl::Error(
                    "duration.round: unit must be non-zero".into(),
                ));
            }
            let result = match method {
                "floor" => {
                    let q = nanos.div_euclid(unit);
                    q * unit
                }
                "ceil" => {
                    let q = nanos.div_euclid(unit);
                    let rem = nanos.rem_euclid(unit);
                    if rem == 0 { q * unit } else { (q + 1) * unit }
                }
                "trunc" => (nanos / unit) * unit,
                _ => {
                    // round-half-away-from-zero
                    let q = nanos / unit;
                    let rem = nanos % unit;
                    if rem.abs() * 2 >= unit.abs() {
                        (q + rem.signum()) * unit
                    } else {
                        q * unit
                    }
                }
            };
            Ok(Value::duration(result))
        }

        // Clamp
        "clamp" => {
            let min_ns = args
                .first()
                .and_then(|v| v.as_duration_nanos())
                .ok_or_else(|| {
                    RuntimeControl::Error("duration.clamp: first arg must be duration (min)".into())
                })?;
            let max_ns = args
                .get(1)
                .and_then(|v| v.as_duration_nanos())
                .ok_or_else(|| {
                    RuntimeControl::Error(
                        "duration.clamp: second arg must be duration (max)".into(),
                    )
                })?;
            Ok(Value::duration(nanos.clamp(min_ns, max_ns)))
        }

        // String
        "to_string" => Ok(Value::str(format_duration(nanos))),

        other => Err(RuntimeControl::Error(format!(
            "duration has no method '{other}'"
        ))),
    }
}

fn dispatch_duration_ns_method(method: &str, args: &[Value]) -> Result<Value, RuntimeControl> {
    fn require_num(args: &[Value], method: &str) -> Result<f64, RuntimeControl> {
        args.first().and_then(|v| v.as_number()).ok_or_else(|| {
            RuntimeControl::Error(format!("duration.{method}: expected a number argument"))
        })
    }
    match method {
        "from_nanoseconds" => Ok(Value::duration(require_num(args, method)? as i64)),
        "from_microseconds" => Ok(Value::duration(
            (require_num(args, method)? * 1_000.0) as i64,
        )),
        "from_milliseconds" => Ok(Value::duration(
            (require_num(args, method)? * 1_000_000.0) as i64,
        )),
        "from_seconds" => Ok(Value::duration(
            (require_num(args, method)? * 1_000_000_000.0) as i64,
        )),
        "from_minutes" => Ok(Value::duration(
            (require_num(args, method)? * 60_000_000_000.0) as i64,
        )),
        "from_hours" => Ok(Value::duration(
            (require_num(args, method)? * 3_600_000_000_000.0) as i64,
        )),
        "from_days" => Ok(Value::duration(
            (require_num(args, method)? * 86_400_000_000_000.0) as i64,
        )),
        "parse" => {
            let s = args
                .first()
                .and_then(|v| v.as_str_val().map(|s| s.to_string()))
                .ok_or_else(|| {
                    RuntimeControl::Error("duration.parse: expected a string argument".into())
                })?;
            parse_duration_str(&s)
        }
        other => Err(RuntimeControl::Error(format!(
            "duration.{other}: no such constructor"
        ))),
    }
}

/// Parse a human-readable duration string like "1h30m5s" into nanoseconds.
fn parse_duration_str(s: &str) -> Result<Value, RuntimeControl> {
    let s = s.trim();
    let (s, sign) = if let Some(rest) = s.strip_prefix('-') {
        (rest, -1i64)
    } else {
        (s, 1i64)
    };
    let mut total: i64 = 0;
    let mut rem = s;
    if rem.is_empty() {
        return Err(RuntimeControl::Error("duration.parse: empty string".into()));
    }
    while !rem.is_empty() {
        // parse digits (possibly decimal)
        let num_end = rem.find(|c: char| c.is_alphabetic()).ok_or_else(|| {
            RuntimeControl::Error(format!(
                "duration.parse: expected unit after number in {s:?}"
            ))
        })?;
        let num_str = &rem[..num_end];
        let value: f64 = num_str.parse().map_err(|_| {
            RuntimeControl::Error(format!("duration.parse: invalid number {num_str:?}"))
        })?;
        rem = &rem[num_end..];
        // parse unit (1-2 alpha chars)
        let unit_end = rem.find(|c: char| c.is_ascii_digit()).unwrap_or(rem.len());
        let unit = &rem[..unit_end];
        rem = &rem[unit_end..];
        let ns = match unit {
            "ns" => value as i64,
            "us" => (value * 1_000.0) as i64,
            "ms" => (value * 1_000_000.0) as i64,
            "s" => (value * 1_000_000_000.0) as i64,
            "m" => (value * 60_000_000_000.0) as i64,
            "h" => (value * 3_600_000_000_000.0) as i64,
            "d" => (value * 86_400_000_000_000.0) as i64,
            other => {
                return Err(RuntimeControl::Error(format!(
                    "duration.parse: unknown unit {other:?}"
                )));
            }
        };
        total += ns;
    }
    Ok(Value::duration(sign * total))
}

fn eval_binary(op: &BinOp, l: Value, r: Value) -> Result<Value, RuntimeControl> {
    use BinOp::*;
    // ── Duration arithmetic ────────────────────────────────────────────────────
    if let (Some(a), Some(b)) = (l.as_duration_nanos(), r.as_duration_nanos()) {
        return match op {
            Add => Ok(Value::duration(a + b)),
            Sub => Ok(Value::duration(a - b)),
            Mul => Err(RuntimeControl::Error(
                "Cannot multiply two durations; use duration * number".into(),
            )),
            Div => {
                if b == 0 {
                    return Err(RuntimeControl::Error(
                        "Division by zero (duration / duration)".into(),
                    ));
                }
                Ok(Value::number(a as f64 / b as f64))
            }
            Mod => {
                if b == 0 {
                    return Err(RuntimeControl::Error(
                        "Division by zero (duration % duration)".into(),
                    ));
                }
                Ok(Value::duration(a % b))
            }
            Eq => Ok(Value::bool_(a == b)),
            Ne => Ok(Value::bool_(a != b)),
            Lt => Ok(Value::bool_(a < b)),
            Lte => Ok(Value::bool_(a <= b)),
            Gt => Ok(Value::bool_(a > b)),
            Gte => Ok(Value::bool_(a >= b)),
            And | Or => Err(RuntimeControl::Error(
                "Logical operators not valid for duration".into(),
            )),
        };
    }
    if let (Some(a), Some(b)) = (l.as_duration_nanos(), r.as_number()) {
        return match op {
            Mul => Ok(Value::duration((a as f64 * b) as i64)),
            Div => {
                if b == 0.0 {
                    return Err(RuntimeControl::Error(
                        "Division by zero (duration / number)".into(),
                    ));
                }
                Ok(Value::duration((a as f64 / b) as i64))
            }
            _ => Err(RuntimeControl::Error(format!(
                "Operator '{op:?}' not supported between duration and number"
            ))),
        };
    }
    if let (Some(a), Some(b)) = (l.as_number(), r.as_duration_nanos()) {
        return match op {
            Mul => Ok(Value::duration((a * b as f64) as i64)),
            _ => Err(RuntimeControl::Error(format!(
                "Operator '{op:?}' not supported between number and duration"
            ))),
        };
    }
    match op {
        Add => {
            if let (Some(a), Some(b)) = (l.as_number(), r.as_number()) {
                Ok(Value::number(a + b))
            } else if let (Some(a), Some(b)) = (l.as_str_val(), r.as_str_val()) {
                Ok(Value::str(format!("{}{}", a, b)))
            } else {
                Err(RuntimeControl::Error("Invalid + operands".into()))
            }
        }

        Sub => num_bin(l, r, |a, b| a - b),
        Mul => num_bin(l, r, |a, b| a * b),
        Div => {
            if r.as_number() == Some(0.0) {
                return Err(RuntimeControl::Error("Division by zero".into()));
            }
            num_bin(l, r, |a, b| a / b)
        }
        Mod => num_bin(l, r, |a, b| a % b),

        Eq => Ok(Value::bool_(eq_val(&l, &r))),
        Ne => Ok(Value::bool_(!eq_val(&l, &r))),

        Lt => num_cmp(l, r, |a, b| a < b),
        Lte => num_cmp(l, r, |a, b| a <= b),
        Gt => num_cmp(l, r, |a, b| a > b),
        Gte => num_cmp(l, r, |a, b| a >= b),

        // And / Or are handled by short-circuit logic in eval_expr;
        // these arms are unreachable but kept for exhaustiveness.
        And => Ok(Value::bool_(truthy(&l) && truthy(&r))),
        Or => {
            if truthy(&l) {
                Ok(l)
            } else {
                Ok(r)
            }
        }
    }
}

fn num_bin(l: Value, r: Value, f: fn(f64, f64) -> f64) -> Result<Value, RuntimeControl> {
    match (l.as_number(), r.as_number()) {
        (Some(a), Some(b)) => Ok(Value::number(f(a, b))),
        _ => Err(RuntimeControl::Error(
            "Numeric operator expects numbers".into(),
        )),
    }
}

fn num_cmp(l: Value, r: Value, f: fn(f64, f64) -> bool) -> Result<Value, RuntimeControl> {
    match (l.as_number(), r.as_number()) {
        (Some(a), Some(b)) => Ok(Value::bool_(f(a, b))),
        _ => Err(RuntimeControl::Error("Comparison expects numbers".into())),
    }
}

fn eq_val(a: &Value, b: &Value) -> bool {
    a == b
}

/// Rule C deep-copy: re-allocate every heap value (lists, maps, *and*
/// strings) so the store's private state cannot be aliased by route-level
/// references.  Strings must also be re-allocated because the original may
/// be arena-backed; a simple `clone()` would copy the arena pointer, which
/// becomes dangling after `arena_reset`.
fn deep_copy_value(v: &Value) -> Value {
    if let Some(list) = v.as_list() {
        let copied: Vec<Value> = list.iter().map(|item| deep_copy_value(item)).collect();
        Value::list(copied)
    } else if let Some(map) = v.as_map() {
        let mut copied = HashMap::new();
        for (k, val) in map.iter() {
            copied.insert(k.clone(), deep_copy_value(val));
        }
        Value::map(copied)
    } else if let Some(s) = v.as_str_val() {
        Value::str(s)
    } else {
        v.clone()
    }
}

fn truthy(v: &Value) -> bool {
    if v.is_null() {
        return false;
    }
    v.as_bool().unwrap_or(true)
}

fn member_target_hint(expr: &Expr) -> String {
    match &expr.kind {
        ExprKind::Ident(name) => format!(" on variable '{}'", name),
        _ => String::new(),
    }
}

// ── Send-safe value conversion ────────────────────────────────

const SEND_VALUE_MAX_DEPTH: usize = 128;

/// Convert a runtime Value to a Send-safe SendValue for cross-thread transfer.
pub fn value_to_send(v: &Value) -> SendValue {
    value_to_send_with_depth(v, 0)
}

fn value_to_send_with_depth(v: &Value, depth: usize) -> SendValue {
    if depth >= SEND_VALUE_MAX_DEPTH {
        // Guard against cyclic or excessively deep values crossing thread boundaries.
        return SendValue::Str(v.stringify());
    }

    if v.is_null() {
        SendValue::Null
    } else if let Some(b) = v.as_bool() {
        SendValue::Bool(b)
    } else if let Some(n) = v.as_number() {
        SendValue::Number(n)
    } else if let Some(s) = v.as_str_val() {
        SendValue::Str(s.to_string())
    } else if let Some(m) = v.as_map() {
        let pairs = m
            .iter()
            .map(|(k, val)| (k.to_string(), value_to_send_with_depth(val, depth + 1)))
            .collect();
        SendValue::Map(pairs)
    } else if let Some(list) = v.as_list() {
        let items = list
            .iter()
            .map(|item| value_to_send_with_depth(item, depth + 1))
            .collect();
        SendValue::List(items)
    } else if let Some(inst) = v.as_struct_instance() {
        let fields = inst
            .fields
            .lock()
            .unwrap()
            .iter()
            .map(|(k, val)| (k.to_string(), value_to_send_with_depth(val, depth + 1)))
            .collect();
        SendValue::Struct {
            type_name: inst.type_name.clone(),
            fields,
        }
    } else {
        // Fallback: stringify
        SendValue::Str(v.stringify())
    }
}

/// Convert a Send-safe SendValue back to a runtime Value.
pub fn send_to_value(sv: &SendValue) -> Value {
    send_to_value_with_depth(sv, 0)
}

fn send_to_value_with_depth(sv: &SendValue, depth: usize) -> Value {
    if depth >= SEND_VALUE_MAX_DEPTH {
        return Value::str("<max-depth>");
    }

    match sv {
        SendValue::Null => Value::null(),
        SendValue::Bool(b) => Value::bool_(*b),
        SendValue::Number(n) => Value::number(*n),
        SendValue::Str(s) => Value::str(s.as_str()),
        SendValue::Map(pairs) => {
            let mut map = HashMap::new();
            for (k, v) in pairs {
                map.insert(
                    Arc::<str>::from(k.as_str()),
                    send_to_value_with_depth(v, depth + 1),
                );
            }
            Value::map(map)
        }
        SendValue::List(items) => {
            let list: Vec<Value> = items
                .iter()
                .map(|item| send_to_value_with_depth(item, depth + 1))
                .collect();
            Value::list(list)
        }
        SendValue::Struct { type_name, fields } => {
            let mut map = RyoMap::with_capacity(fields.len());
            for (k, v) in fields {
                map.insert_new(
                    Arc::<str>::from(k.as_str()),
                    send_to_value_with_depth(v, depth + 1),
                );
            }
            Value::struct_instance(StructInstance {
                type_name: type_name.clone(),
                fields: GcCell::new(map),
            })
        }
    }
}

/// Convert Send-safe field pairs to a Value::map for event handler dispatch.
pub fn send_fields_to_value(fields: &[(String, SendValue)]) -> Value {
    let mut map = HashMap::new();
    for (k, v) in fields {
        map.insert(Arc::<str>::from(k.as_str()), send_to_value(v));
    }
    Value::map(map)
}

/// Format a Value (expected to be a map with SSE wire fields) into an SSE wire frame string.
///
/// Recognized fields: `data` (required), `event`, `id`, `retry`.
/// The `data` field is JSON-serialized if it's an object/array, otherwise sent as-is.
/// Each frame is terminated with `\n\n`.
fn format_sse_frame(val: &Value) -> String {
    let mut frame = String::new();

    let map = match val.as_map() {
        Some(m) => m,
        None => {
            // If it's not a map, just send the value as data
            frame.push_str("data: ");
            frame.push_str(&val.stringify());
            frame.push_str("\n\n");
            return frame;
        }
    };

    // event: <name>\n
    if let Some(event_val) = map.get("event") {
        let s = event_val.stringify();
        if !s.is_empty() && s != "null" {
            frame.push_str("event: ");
            frame.push_str(&s);
            frame.push('\n');
        }
    }

    // id: <id>\n
    if let Some(id_val) = map.get("id") {
        let s = id_val.stringify();
        if !s.is_empty() && s != "null" {
            frame.push_str("id: ");
            frame.push_str(&s);
            frame.push('\n');
        }
    }

    // retry: <ms>\n
    if let Some(retry_val) = map.get("retry") {
        if let Some(n) = retry_val.as_number() {
            frame.push_str("retry: ");
            frame.push_str(&(n as u64).to_string());
            frame.push('\n');
        }
    }

    // data: <payload>\n
    if let Some(data_val) = map.get("data") {
        let data_str = if data_val.as_map().is_some()
            || data_val.as_list().is_some()
            || data_val.as_struct_instance().is_some()
        {
            ryo_builtins::json::to_json(data_val).unwrap_or_else(|_| "null".into())
        } else {
            data_val.stringify()
        };
        // SSE spec: multi-line data should be split into separate `data:` lines
        for line in data_str.split('\n') {
            frame.push_str("data: ");
            frame.push_str(line);
            frame.push('\n');
        }
    }

    frame.push('\n'); // End of frame
    frame
}

// ── HTML escaping ──────────────────────────────────────────────

/// Escape HTML special characters in text content (XSS protection).
fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(c),
        }
    }
    out
}

/// Escape HTML special characters in attribute values.
fn html_escape_attr(s: &str) -> String {
    html_escape(s)
}

fn is_void_element(tag: &str) -> bool {
    matches!(
        tag,
        "area"
            | "base"
            | "br"
            | "col"
            | "embed"
            | "hr"
            | "img"
            | "input"
            | "link"
            | "meta"
            | "param"
            | "source"
            | "track"
            | "wbr"
    )
}

// ── Upload streaming helpers ──────────────────────────────────────────

/// Resolve a destination argument for `upload.save(path)`.  If the path is an
/// existing directory, the sanitized filename is appended; otherwise the path
/// is taken as-is.
fn resolve_upload_dest(dest: &str, filename: &str) -> std::path::PathBuf {
    let dest_path = std::path::Path::new(dest);
    if dest_path.is_dir() {
        dest_path.join(filename)
    } else {
        dest_path.to_path_buf()
    }
}

/// Stream an upload's body into a destination file using a bounded 8 KiB
/// buffer.  O(1) memory regardless of payload size.  Runs the blocking I/O
/// on a `spawn_blocking` thread so the tokio executor isn't pinned.
async fn stream_upload_to_path(
    upload: &ryo_value::value::UploadData,
    final_path: &std::path::Path,
    ctx: &'static str,
) -> Result<u64, RuntimeControl> {
    if let Some(parent) = final_path.parent()
        && !parent.as_os_str().is_empty()
    {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(|e| RuntimeControl::Error(format!("{ctx}: {e}")))?;
    }

    let source = upload.source.clone();
    let dest = final_path.to_path_buf();

    let bytes_written = tokio::task::spawn_blocking(move || -> std::io::Result<u64> {
        let mut reader = source.reader()?;
        let mut file = std::fs::File::create(&dest)?;
        let n = std::io::copy(&mut reader, &mut file)?;
        file.sync_all().ok();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&dest, std::fs::Permissions::from_mode(0o600));
        }
        Ok(n)
    })
    .await
    .map_err(|e| RuntimeControl::Error(format!("{ctx}: join error: {e}")))?
    .map_err(|e| RuntimeControl::Error(format!("{ctx}: {e}")))?;

    Ok(bytes_written)
}

/// Build a list of bytes chunks from an upload's body.  Returns a `Value::list`
/// of `bytes` values, each up to `UPLOAD_CHUNK_SIZE_DEFAULT` bytes.
///
/// Note: this materializes all chunks into interpreter heap at once (bounded
/// by `max_materialize_size` — see below).  A truly lazy chunk iterator would
/// require a new `Heap::UploadStream` variant; that's a follow-up.
fn build_upload_chunk_stream(
    upload: &ryo_value::value::UploadData,
) -> Result<Value, RuntimeControl> {
    use ryo_compiler::ast::{UPLOAD_CHUNK_SIZE_DEFAULT, UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT};
    use std::io::Read;

    // Refuse streaming into an in-memory list above the materialize cap — the
    // user should use `save`/`save_to` for bigger payloads.
    if upload.size > UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT {
        return Err(RuntimeControl::Error(format!(
            "upload.stream(): payload is {} bytes, exceeds max_materialize_size ({}). \
             For larger files use upload.save_to(dir) or upload.hash() directly.",
            upload.size, UPLOAD_MAX_MATERIALIZE_SIZE_DEFAULT
        )));
    }

    let mut reader = upload
        .source
        .reader()
        .map_err(|e| RuntimeControl::Error(format!("upload.stream(): {e}")))?;
    let mut buf = vec![0u8; UPLOAD_CHUNK_SIZE_DEFAULT];
    let mut chunks: Vec<Value> = Vec::new();
    loop {
        let n = reader
            .read(&mut buf)
            .map_err(|e| RuntimeControl::Error(format!("upload.stream(): {e}")))?;
        if n == 0 {
            break;
        }
        chunks.push(Value::bytes(buf[..n].to_vec()));
    }
    Ok(Value::list(chunks))
}

/// Bridge an upload to a `std/file.File`-shaped value.  Currently returns a
/// map with `{ path, mode: "r", handle: null, open: false }` — the user can
/// then call `file.open(upload.temp_path)` from Ryo to get a real handle.
/// Full native bridging (returning a StructInstance identical to what
/// `std/file.open` returns) is a follow-up.
fn build_upload_file_handle(
    upload: &ryo_value::value::UploadData,
) -> Result<Value, RuntimeControl> {
    let path = upload.temp_path().ok_or_else(|| {
        RuntimeControl::Error(
            "upload.open(): this upload has no backing temp file (in-memory fixture). \
             Save it first with upload.save(path), then file.open(path)."
                .into(),
        )
    })?;

    let mut map: std::collections::HashMap<std::sync::Arc<str>, Value> =
        std::collections::HashMap::new();
    map.insert(std::sync::Arc::<str>::from("path"), Value::str(&path));
    map.insert(std::sync::Arc::<str>::from("mode"), Value::str("r"));
    map.insert(std::sync::Arc::<str>::from("handle"), Value::null());
    map.insert(std::sync::Arc::<str>::from("open"), Value::bool_(false));
    map.insert(
        std::sync::Arc::<str>::from("filename"),
        Value::str(&upload.filename),
    );
    map.insert(
        std::sync::Arc::<str>::from("size"),
        Value::number(upload.size as f64),
    );
    Ok(Value::map(map))
}
