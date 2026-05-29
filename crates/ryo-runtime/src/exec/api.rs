use rustc_hash::FxHashMap;
use std::sync::Arc;

use ryo_compiler::ast::Block;
use ryo_jit::{JitCache, JitContext, YieldReason};

use super::{
    Executor, PendingEvent, Value, WsAction, jit_config_dispatch, jit_db_exec_compiled,
    jit_method_fallback, jit_parallel_exec, jit_user_fn_fallback,
};

impl Executor {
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

    /// Queue a WebSocket action (called by WS builtins during handler execution).
    pub fn push_ws_action(&mut self, action: WsAction) {
        self.ws_actions.push(action);
    }

    /// Install JIT-compiled function pointers so `execute_user_fn` can
    /// fast-path into native code instead of tree-walking.
    ///
    /// This variant does NOT keep a handle to the cache, so child executors
    /// (parallel workers, runtime trampoline fallbacks) cannot re-install JIT.
    /// Prefer `install_jit_arc` when an `Arc<JitCache>` is available.
    pub fn install_jit(&mut self, cache: &JitCache) {
        self.install_jit_inner(cache, None);
    }

    /// Install JIT pointers from a shared `Arc<JitCache>`. The Arc is stored
    /// on the executor so child executors (parallel workers, runtime trampoline
    /// fallbacks) can re-install the same JIT cheaply via `Arc::clone`.
    pub fn install_jit_arc(&mut self, cache: Arc<JitCache>) {
        let handle = cache.clone();
        self.install_jit_inner(&cache, Some(handle));
    }

    fn install_jit_inner(&mut self, cache: &JitCache, cache_handle: Option<Arc<JitCache>>) {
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
                mc.push(FxHashMap::default());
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
            globals: FxHashMap::default(),
            path_params: FxHashMap::default(),
            query_params: FxHashMap::default(),
            body: Value::null(),
            state: None,
            pending_headers: Vec::new(),
            pending_cookies: Vec::new(),
            thrown: 0,
            memo_cache,
            memo_fn_ptrs,
            ws_actions: Vec::new(),
            room_size_fn: None,
            user_fn_fallback: jit_user_fn_fallback,
            method_fallback: jit_method_fallback,
            blocking_fns: std::sync::Arc::new(self.funcs.blocking.clone()),
            config_dispatch: jit_config_dispatch,
            db_exec_compiled: jit_db_exec_compiled,
            compiled_queries: cache.compiled_queries.clone(),
            parallel_exec: jit_parallel_exec,
            parallel_task_groups: cache.parallel_task_groups.clone(),
            jit_cache: cache_handle.clone(),
            resume_point: 0,
            pending_query_id: 0,
            pending_params: [0; 16],
            pending_nparams: 0,
            db_result: 0,
            spill_slots: [0; 64],
            yield_reason: YieldReason::None,
            loop_fuel: 10_000, // Give it initial fuel!
            resume_stack: Vec::new(),
            spill_stack: Vec::new(),
        }));
        self.jit_cache = cache_handle;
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
            Err(super::RuntimeControl::Return(v)) => Ok(v),
            Err(super::RuntimeControl::Error(e)) => Err(e),
            Err(super::RuntimeControl::Throw(v)) => {
                Err(format!("Uncaught throw: {}", v.stringify()))
            }
            Err(other) => Err(format!("Unexpected control flow: {:?}", other)),
        }
    }

    /// Evaluate a guard expression and return whether it is truthy.
    /// Used by WebSocket `on Event(e) where <guard>` handlers.
    pub async fn eval_guard(&mut self, expr: &ryo_compiler::ast::Expr) -> bool {
        match self.eval_expr(expr).await {
            Ok(v) => super::truthy(&v),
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
}
