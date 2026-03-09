use super::builtins::call_builtin;
use super::control::RuntimeControl;
use super::env::Env;
use super::functions::FunctionRegistry;
use super::value::{LambdaDef, LazyOp, LazyStreamDef, ModuleDef, StreamDef, StructInstance, Value};
use crate::compiler::ast::*;

use std::collections::HashMap;
use std::sync::Arc;

/// A call frame: a window into `Executor::locals_slab`.
#[derive(Debug, Clone)]
struct CallFrame {
    /// Index of the first slot in the slab.
    base: usize,
}

#[derive(Clone, Copy, Debug)]
pub enum VarRef {
    Local(u16),
    Global,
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
    Broadcast(String, String),
    Pong(String),
}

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
}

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

    /// Define a variable in the current environment scope.
    pub fn env_set(&mut self, name: &str, value: Value) {
        self.env.define(name.to_string(), value);
    }

    /// Attach a channel sender for real-time incremental HTML streaming.
    /// Chunks are sent through the channel instead of being collected in html_chunks.
    pub fn set_html_chunk_sender(&mut self, tx: tokio::sync::mpsc::Sender<String>) {
        self.html_chunk_sender = Some(tx);
    }

    /// Returns true if any deferred chunks were emitted during rendering.
    pub fn html_has_chunks(&self) -> bool {
        self.html_has_chunks
    }

    /// Emit a chunk: send through channel if streaming, otherwise collect in vec.
    #[async_recursion::async_recursion(?Send)]
    async fn flush_html_chunk(&mut self, chunk: String) {
        self.html_has_chunks = true;
        if let Some(tx) = &self.html_chunk_sender {
            let _ = tx.send(chunk).await;
        } else {
            self.html_chunks.push(chunk);
        }
    }

    /// Execute queued deferred work and stream each result as plain HTML chunks.
    #[async_recursion::async_recursion(?Send)]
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
                        "<div id=\"ryo-content-{id}\" style=\"display:none\">{html}</div>",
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

    /// Process a single deferred `@for`: lazily iterate the source and stream
    /// each rendered row directly as an HTTP chunk.
    #[async_recursion::async_recursion(?Send)]
    async fn process_deferred_for_in(
        &mut self,
        _id: usize,
        var_slot: Option<u16>,
        variable: &str,
        iterable: &Value,
        body: &[HtmlNode],
        outer_frame_base: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        let variable = variable.to_string();
        let body = body.to_vec();

        // Collect items from the source (list or stream).
        let items = if let Some(list) = iterable.as_list() {
            list.clone()
        } else {
            self.collect_stream_items(iterable, None).await?
        };

        // Render each item with async support.
        for item in items {
            let stream_frame = self.frames.pop();

            let mut row_buf = String::new();
            if let (Some(slot), Some(base)) = (var_slot, outer_frame_base) {
                self.locals_slab[base + slot as usize] = item;
                self.render_html_nodes(&body, &mut row_buf).await?;
            } else {
                self.env.begin_scope();
                self.env.define(variable.clone(), item);
                self.render_html_nodes(&body, &mut row_buf).await?;
                self.env.end_scope();
            }

            if let Some(frame) = stream_frame {
                self.frames.push(frame);
            }

            if !row_buf.is_empty() {
                self.flush_html_chunk(row_buf).await;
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

    /// Inject pre-evaluated server state variables into the executor's environment.
    pub fn inject_state(&mut self, state: &HashMap<String, Value>) {
        let mut state_map = HashMap::new();
        for (name, value) in state {
            self.env.define(name.clone(), value.clone());
            state_map.insert(Arc::<str>::from(name.as_str()), value.clone());
        }
        self.env.define("state".to_string(), Value::map(state_map));
    }

    /// Evaluate server state init expressions and return the resulting name→value map.
    pub async fn evaluate_state(
        &mut self,
        vars: &[crate::compiler::ast::StateVar],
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
        self.env.begin_scope();
        // Bind params to args
        for (i, param) in f.params.iter().enumerate() {
            let val = args.get(i).cloned().unwrap_or(Value::null());
            self.env.define(param.name.clone(), val);
        }
        self.defer_stack.push(Vec::new());
        let result = self.execute_block_val(&f.body).await;

        // Run deferred blocks in LIFO order.
        let defers = self.defer_stack.pop().unwrap_or_default();
        for blk_ptr in defers.into_iter().rev() {
            let _ = unsafe { self.execute_block(&*blk_ptr).await };
        }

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

    #[async_recursion::async_recursion(?Send)]
    async fn execute_user_fn(
        &mut self,
        fn_idx: usize,
        args: &[Value],
    ) -> Result<Value, RuntimeControl> {
        // ---- Memo cache check ----
        let is_memo = self.funcs.is_memo(fn_idx);
        if is_memo && let Some(cached) = self.memo_cache[fn_idx].get(args) {
            return Ok(cached.clone());
        }

        let f: *const FnDecl = self.funcs.get(fn_idx) as *const FnDecl;
        let (slot_count, param_count, params, body) = unsafe {
            let slot_count = ((*f).local_count as usize).max((*f).params.len());
            let param_count = (*f).params.len();
            let params = &(*f).params as *const Vec<crate::compiler::ast::Param>;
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
                        crate::runtime::value::check_type(&arg, type_ann, &params_ref[i].name)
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
        let defers = self.defer_stack.pop().unwrap_or_default();
        for blk_ptr in defers.into_iter().rev() {
            // SAFETY: block pointers come from Arc<FunctionRegistry>, still alive.
            let _ = unsafe { self.execute_block(&*blk_ptr).await };
        }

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

        Ok(value)
    }

    #[async_recursion::async_recursion(?Send)]
    async fn execute_block(&mut self, block: &Block) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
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
            self.execute_stmt(s).await?;
        }

        match last {
            Stmt::Expr { expr, .. } => self.eval_expr(expr).await,
            other => {
                self.execute_stmt(other).await?;
                Ok(Value::null())
            }
        }
    }

    #[async_recursion::async_recursion(?Send)]
    async fn execute_stmt(&mut self, stmt: &Stmt) -> Result<(), RuntimeControl> {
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
                self.eval_expr(expr).await?;
                Ok(())
            }

            Stmt::Block(b) => self.execute_block(b).await,

            Stmt::Emit { value, .. } => {
                let val = self.eval_expr(value).await?;
                Err(RuntimeControl::Emit(val))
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
                iterable,
                body,
                ..
            } => self.execute_for_in(variable, iterable, body).await,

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
                let needs_snapshot = has_detach || n >= 2;
                let env_snapshot = if needs_snapshot {
                    Some(self.env.clone())
                } else {
                    None
                };
                let locals_snapshot = if needs_snapshot {
                    Some(self.locals_slab.clone())
                } else {
                    None
                };
                let frames_snapshot = if needs_snapshot {
                    Some(self.frames.clone())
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
                        let env = env_snap.clone();
                        let locals = locals_snap.clone();
                        let frames = frames_snap.clone();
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
                                let rt = tokio::runtime::Builder::new_current_thread()
                                    .enable_all()
                                    .build()
                                    .unwrap();
                                let _ = rt.block_on(child.eval_expr(&expr));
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
                    // ── Tokio: dispatch N-1 to pool, run Nth inline on self ──
                    // Pool threads run concurrently with the inline task.
                    // Saves 1 spawn_blocking + 1 full env/locals clone.
                    let env_snap = env_snapshot.unwrap();
                    let locals_snap = locals_snapshot.unwrap();
                    let frames_snap = frames_snapshot.unwrap();
                    let last_idx = n - 1;
                    let mut handles = Vec::with_capacity(last_idx);

                    for &task in &join_tasks[..last_idx] {
                        let funcs = funcs.clone();
                        let res = resolutions.clone();
                        let call_res = call_resolutions.clone();
                        let env = env_snap.clone();
                        let locals = locals_snap.clone();
                        let frames = frames_snap.clone();
                        let expr = task.expr.clone();
                        let mode = task.mode.clone();

                        let jh = tokio::task::spawn_blocking(move || {
                            let mut child = Executor::new_fast(funcs, res, call_res);
                            child.env = env;
                            child.locals_slab = locals;
                            child.frames = frames;
                            (mode, futures::executor::block_on(child.eval_expr(&expr)))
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
                            let env = env_snap.clone();
                            let locals = locals_snap.clone();
                            let frames = frames_snap.clone();
                            let ok_slots = ok_slots.clone();
                            let first_error = first_error.clone();

                            s.spawn(move || {
                                let rt = tokio::runtime::Builder::new_current_thread()
                                    .enable_all()
                                    .build()
                                    .unwrap();
                                let mut child = Executor::new_fast(funcs, res, call_res);
                                child.env = env;
                                child.locals_slab = locals;
                                child.frames = frames;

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
        }
    }

    #[async_recursion::async_recursion(?Send)]
    async fn execute_for_in(
        &mut self,
        variable: &Expr,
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

        // Check if the resolver assigned this loop variable to a local slot.
        // The variable Expr carries the declaration's ExprId, same pattern as Stmt::Let.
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

        let iter_val = self.eval_expr(iterable).await?;

        // Support iterating over streams and lazy streams
        if iter_val.as_stream().is_some() || iter_val.as_lazy_stream().is_some() {
            let items = if iter_val.as_lazy_stream().is_some() {
                self.materialize_pipeline(&iter_val, &[], None).await?
            } else {
                self.collect_stream_items(&iter_val, None).await?
            };
            for item in items {
                if let (Some(slot), Some(frame)) = (var_slot, self.frames.last()) {
                    self.locals_slab[frame.base + slot as usize] = item;
                    let body_res = self.execute_block(body).await;
                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                } else {
                    self.env.begin_scope();
                    self.env.define(name.clone(), item);
                    let body_res = self.execute_block(body).await;
                    self.env.end_scope();
                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
            }
            return Ok(());
        }

        if let Some(items) = iter_val.as_list() {
            let items = items.clone();
            for item in items.iter().cloned() {
                // FAST PATH: write directly to the local slot (same as Stmt::Let).
                // This is what eval_expr → Ident reads from, so the value must land here.
                if let (Some(slot), Some(frame)) = (var_slot, self.frames.last()) {
                    self.locals_slab[frame.base + slot as usize] = item;
                    let body_res = self.execute_block(body).await;
                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                } else {
                    // Fallback: env (top-level for-in, no active call frame).
                    self.env.begin_scope();
                    self.env.define(name.clone(), item);
                    let body_res = self.execute_block(body).await;
                    self.env.end_scope();
                    match body_res {
                        Ok(()) => {}
                        Err(RuntimeControl::Continue) => continue,
                        Err(RuntimeControl::Break) => break,
                        Err(other) => return Err(other),
                    }
                }
            }
            Ok(())
        } else {
            Err(RuntimeControl::Error(
                "For-in loop expects a list or stream to iterate over".into(),
            ))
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
    #[async_recursion::async_recursion(?Send)]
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

    #[async_recursion::async_recursion(?Send)]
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
    #[async_recursion::async_recursion(?Send)]
    pub async fn dispatch_events(&mut self, pending_events: &[PendingEvent]) -> Result<(), String> {
        for ev in pending_events {
            self.handle_event_thread(ev.fields.clone(), &ev.event_name)
                .await?;
        }
        Ok(())
    }

    /// Public entry-point for the EventBus: dispatch a single event from Send-safe data.
    /// Converts `SendValue` fields back to `Value` and runs all matching handlers.
    #[async_recursion::async_recursion(?Send)]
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
    #[async_recursion::async_recursion(?Send)]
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
        self.locals_slab.extend(captured_locals);
        self.frames.push(CallFrame { base });

        let mut items = Vec::new();
        self.env.begin_scope();

        let result = self.execute_stream_block(&body, &mut items, limit).await;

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
    #[async_recursion::async_recursion(?Send)]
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
            self.locals_slab.extend(lambda.locals_snapshot.clone());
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

    /// Materialize a lazy stream pipeline (with optional limit for early termination).
    /// Handles LazyStream, plain Stream, and List sources.
    #[async_recursion::async_recursion(?Send)]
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
        if let Some(items) = source.as_list() {
            let items = items.clone();
            return self.apply_ops_to_items(&items, ops, limit).await;
        }

        Err(RuntimeControl::Error(
            "Pipeline source must be a stream or list".into(),
        ))
    }

    /// Apply pipeline ops to a list of items, with optional early termination.
    #[async_recursion::async_recursion(?Send)]
    async fn apply_ops_to_items(
        &mut self,
        items: &[Value],
        ops: &[LazyOp],
        limit: Option<usize>,
    ) -> Result<Vec<Value>, RuntimeControl> {
        let mut result = Vec::new();
        'outer: for item in items {
            let mut current = item.clone();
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

    /// Execute a stream body with pipeline ops applied to each emitted value.
    /// Truly lazy: stops executing the stream body as soon as `limit` items pass the pipeline.
    #[async_recursion::async_recursion(?Send)]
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
        self.locals_slab.extend(captured_locals);
        self.frames.push(CallFrame { base });

        // Store ops on self so execute_stream_stmt_piped can access them
        let prev_pipeline_ops = std::mem::replace(&mut self.pipeline_ops, ops);

        let mut items = Vec::new();
        self.env.begin_scope();
        let exec_result = self
            .execute_stream_block_piped(&body, &mut items, limit)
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
    #[async_recursion::async_recursion(?Send)]
    async fn process_stream_item_with_ops<F>(
        &mut self,
        value: Value,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl>,
    {
        let mut current = value;
        for op in ops {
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

    #[allow(dead_code)]
    #[async_recursion::async_recursion(?Send)]
    async fn for_each_iterable_item_with_ops<F>(
        &mut self,
        source: &Value,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl>,
    {
        if let Some(lazy) = source.as_lazy_stream() {
            let mut all_ops = lazy.ops.clone();
            all_ops.extend_from_slice(ops);
            return self
                .for_each_iterable_item_with_ops(&lazy.source, &all_ops, limit, produced, on_item)
                .await;
        }

        if let Some(items) = source.as_list() {
            let items = items.clone();
            for item in items {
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
        self.locals_slab.extend(captured_locals);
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
    #[async_recursion::async_recursion(?Send)]
    async fn execute_stream_block_with_consumer<F>(
        &mut self,
        block: &Block,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl>,
    {
        for stmt in &block.stmts {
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
    #[async_recursion::async_recursion(?Send)]
    async fn execute_stream_stmt_with_consumer<F>(
        &mut self,
        stmt: &Stmt,
        ops: &[LazyOp],
        limit: Option<usize>,
        produced: &mut usize,
        on_item: &mut F,
    ) -> Result<(), RuntimeControl>
    where
        F: FnMut(&mut Self, Value) -> Result<(), RuntimeControl>,
    {
        match stmt {
            Stmt::Emit { value, .. } => {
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
                if let Some(list_items) = iter_val.as_list() {
                    let list_items = list_items.clone();
                    for item in list_items.iter().cloned() {
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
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

    /// Like execute_stream_block but applies self.pipeline_ops to each emitted item.
    #[async_recursion::async_recursion(?Send)]
    async fn execute_stream_block_piped(
        &mut self,
        block: &Block,
        items: &mut Vec<Value>,
        limit: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.execute_stream_stmt_piped(stmt, items, limit).await?;
            if let Some(max) = limit
                && items.len() >= max
            {
                return Err(RuntimeControl::Break);
            }
        }
        Ok(())
    }

    /// Like execute_stream_stmt but applies pipeline ops to each emitted value.
    #[async_recursion::async_recursion(?Send)]
    async fn execute_stream_stmt_piped(
        &mut self,
        stmt: &Stmt,
        items: &mut Vec<Value>,
        limit: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        match stmt {
            Stmt::Emit { value, .. } => {
                let val = self.eval_expr(value).await?;
                // Apply pipeline ops
                let mut current = val;
                let mut pass = true;
                // Temporarily take ops to avoid borrow conflict with self
                let ops = std::mem::take(&mut self.pipeline_ops);
                for op in &ops {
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
                Ok(())
            }
            // Delegate all other statements to the non-piped version for control flow,
            // but use the piped block handler for nested blocks.
            Stmt::While { cond, body, .. } => {
                loop {
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self.execute_stream_block_piped(body, items, limit).await;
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
                    self.env.begin_scope();
                    let res = self.execute_stream_block_piped(body, items, limit).await;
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
                    self.execute_stream_block_piped(then_, items, limit).await
                } else if let Some(e) = else_ {
                    self.execute_stream_block_piped(e, items, limit).await
                } else {
                    Ok(())
                }
            }
            Stmt::ForIn {
                variable,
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
                if let Some(list_items) = iter_val.as_list() {
                    let list_items = list_items.clone();
                    for item in list_items.iter().cloned() {
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
                        let body_res = self.execute_stream_block_piped(body, items, limit).await;
                        self.env.end_scope();
                        match body_res {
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
                }
                Ok(())
            }
            // Let, Expr, Break, Continue, Return, Block, EmitFrom — delegate to normal handling
            other => self.execute_stream_stmt(other, items, limit).await,
        }
    }

    /// Execute a stream block, collecting emitted values into `items`.
    /// Handles `emit` by catching Emit control flow and continuing execution.
    #[async_recursion::async_recursion(?Send)]
    async fn execute_stream_block(
        &mut self,
        block: &Block,
        items: &mut Vec<Value>,
        limit: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        for stmt in &block.stmts {
            self.execute_stream_stmt(stmt, items, limit).await?;
            if let Some(max) = limit
                && items.len() >= max
            {
                return Err(RuntimeControl::Break);
            }
        }
        Ok(())
    }

    /// Execute a single statement within a stream context.
    /// Intercepts Emit control flow and adds to items vec.
    #[async_recursion::async_recursion(?Send)]
    async fn execute_stream_stmt(
        &mut self,
        stmt: &Stmt,
        items: &mut Vec<Value>,
        limit: Option<usize>,
    ) -> Result<(), RuntimeControl> {
        match stmt {
            Stmt::Emit { value, .. } => {
                let val = self.eval_expr(value).await?;
                items.push(val);
                if let Some(max) = limit
                    && items.len() >= max
                {
                    return Err(RuntimeControl::Break);
                }
                Ok(())
            }

            Stmt::EmitFrom { value, .. } => {
                let val = self.eval_expr(value).await?;
                if let Some(list) = val.as_list() {
                    let list = list.clone();
                    for item in list {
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
                    let c = self.eval_expr(cond).await?;
                    if !truthy(&c) {
                        break;
                    }
                    self.env.begin_scope();
                    let res = self.execute_stream_block(body, items, limit).await;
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
                    self.env.begin_scope();
                    let res = self.execute_stream_block(body, items, limit).await;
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
                    self.execute_stream_block(then_, items, limit).await
                } else if let Some(e) = else_ {
                    self.execute_stream_block(e, items, limit).await
                } else {
                    Ok(())
                }
            }

            Stmt::ForIn {
                variable,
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

                // Check for resolved local slot (same as execute_for_in)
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

                let iter_val = self.eval_expr(iterable).await?;
                let loop_items: Vec<Value> = if let Some(list) = iter_val.as_list() {
                    list.clone()
                } else if iter_val.as_stream().is_some() {
                    self.collect_stream_items(&iter_val, None).await?
                } else {
                    return Err(RuntimeControl::Error(
                        "For-in expects list or stream".into(),
                    ));
                };
                for item in loop_items {
                    if let (Some(slot), Some(frame)) = (var_slot, self.frames.last()) {
                        self.locals_slab[frame.base + slot as usize] = item;
                        let res = self.execute_stream_block(body, items, limit).await;
                        match res {
                            Ok(()) => {}
                            Err(RuntimeControl::Continue) => continue,
                            Err(RuntimeControl::Break) => break,
                            Err(other) => return Err(other),
                        }
                    } else {
                        self.env.begin_scope();
                        self.env.define(name.clone(), item);
                        let res = self.execute_stream_block(body, items, limit).await;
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

    #[async_recursion::async_recursion(?Send)]
    async fn eval_expr(&mut self, expr: &Expr) -> Result<Value, RuntimeControl> {
        use ExprKind::*;

        match &expr.kind {
            Null => Ok(Value::null()),
            Bool(b) => Ok(Value::bool_(*b)),
            Number(n) => Ok(Value::number(*n)),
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
                    let val = &self.locals_slab[idx];
                    return Ok(val.clone());
                }

                // 2) Otherwise, fallback to env (globals/top-level)
                self.env.get(name).ok_or(RuntimeControl::Error(format!(
                    "Undefined variable '{name}'"
                )))
            }

            Unary(op, rhs) => {
                let v = self.eval_expr(rhs).await?;
                match op {
                    UnOp::Not => Ok(Value::bool_(!truthy(&v))),
                    UnOp::Neg => match v.as_number() {
                        Some(n) => Ok(Value::number(-n)),
                        None => Err(RuntimeControl::Error("Unary '-' expects number".into())),
                    },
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
                // Eval args first.
                let mut arg_vals = Vec::with_capacity(args.len());
                for a in args {
                    arg_vals.push(self.eval_expr(a).await?);
                }

                // FAST PATH: pre-resolved user function index (no string hash)
                let call_id = expr.id.0 as usize;
                if call_id < self.call_resolutions.len()
                    && let Some(fn_idx) = self.call_resolutions[call_id]
                {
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
                        return res.map_err(RuntimeControl::Error);
                    }
                    // Last-resort: dynamic user fn lookup (shouldn't happen if resolver ran)
                    if let Some(fn_idx) = self.funcs.get_index(name) {
                        return self.execute_user_fn(fn_idx, &arg_vals).await;
                    }
                }

                // DataType functions (e.g. List, String, number literals) are not supported as builtins yet, so we can hit this for calls like List(...).
                // Member calls (e.g. obj.method()) also hit this because we don't resolve them at all — only direct idents.

                if let ExprKind::Member(obj, func_name) = &callee.kind {
                    let receiver = self.eval_expr(obj).await?;
                    return self
                        .dispatch_method_call(&receiver, func_name, &arg_vals)
                        .await;
                } else if let ExprKind::OptMember(obj, func_name) = &callee.kind {
                    let receiver = self.eval_expr(obj).await?;
                    if receiver.is_null() {
                        return Ok(Value::null());
                    }
                    return self
                        .dispatch_method_call(&receiver, func_name, &arg_vals)
                        .await;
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
                    let fields = inst.fields.borrow();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(res) = base.as_resource() {
                    let fields = res.fields.borrow();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if base.as_module().is_some() {
                    Err(RuntimeControl::Error(format!(
                        "Module member access{} must be a call: use <module>.{}() instead of <module>.{}",
                        target_hint, name, name
                    )))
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
                    let fields = inst.fields.borrow();
                    Ok(fields.get(name.as_str()).cloned().unwrap_or(Value::null()))
                } else if let Some(res) = base.as_resource() {
                    let fields = res.fields.borrow();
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
                let locals_snap = if let Some(frame) = self.frames.last() {
                    self.locals_slab[frame.base..].to_vec()
                } else {
                    vec![]
                };
                let def = StreamDef {
                    body: Arc::new(body.clone()),
                    env_snapshot: self.env.clone(),
                    locals_snapshot: locals_snap,
                };
                Ok(Value::stream(def))
            }

            Lambda(params, body) => {
                // Capture current env and locals into a LambdaDef
                let locals_snap = if let Some(frame) = self.frames.last() {
                    self.locals_slab[frame.base..].to_vec()
                } else {
                    vec![]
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

                let mut fields = HashMap::new();
                for (field_name, fexpr) in field_exprs {
                    let val = self.eval_expr(fexpr).await?;
                    fields.insert(Arc::<str>::from(field_name.as_str()), val);
                }

                // Validate all required fields are present
                for sf in &struct_fields {
                    if !fields.contains_key(sf.as_str()) {
                        return Err(RuntimeControl::Error(format!(
                            "Missing field '{}' in struct '{}' initialization",
                            sf, name
                        )));
                    }
                }

                Ok(Value::struct_instance(StructInstance {
                    type_name: name.clone(),
                    fields: std::cell::RefCell::new(fields),
                }))
            }

            FieldAssign(obj, field, rhs) => {
                let base = self.eval_expr(obj).await?;
                let val = self.eval_expr(rhs).await?;
                if let Some(inst) = base.as_struct_instance() {
                    inst.fields
                        .borrow_mut()
                        .insert(Arc::<str>::from(field.as_str()), val.clone());
                    Ok(val)
                } else if let Some(res) = base.as_resource() {
                    res.fields
                        .borrow_mut()
                        .insert(Arc::<str>::from(field.as_str()), val.clone());
                    Ok(val)
                } else if base.as_map().is_some() {
                    base.as_map_mut()
                        .unwrap()
                        .insert(Arc::<str>::from(field.as_str()), val.clone());
                    Ok(val)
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
                if let Some(mut list) = base.as_list_mut() {
                    let n = index.as_number().ok_or_else(|| {
                        RuntimeControl::Error("List index must be a number".into())
                    })?;
                    let i = n as usize;
                    if i < list.len() {
                        list[i] = val.clone();
                        Ok(val)
                    } else {
                        Err(RuntimeControl::Error(format!(
                            "Index {} out of bounds for list of length {}",
                            i,
                            list.len()
                        )))
                    }
                } else if let Some(mut map) = base.as_map_mut() {
                    let key = index
                        .as_str_val()
                        .ok_or_else(|| RuntimeControl::Error("Map key must be a string".into()))?;
                    map.insert(Arc::from(key), val.clone());
                    Ok(val)
                } else {
                    Err(RuntimeControl::Error(
                        "Index assignment is only supported on lists and maps".into(),
                    ))
                }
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
                            arg_vals.push(self.eval_expr(a).await?);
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
                                return res.map_err(RuntimeControl::Error);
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
                            return res.map_err(RuntimeControl::Error);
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
    #[async_recursion::async_recursion(?Send)]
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
                        result.push(self.call_lambda(&lambda, &[item.clone()]).await?);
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

                // Materialize source
                let items = if source.as_lazy_stream().is_some() {
                    self.materialize_pipeline(source, &[], None).await?
                } else if source.as_stream().is_some() {
                    self.collect_stream_items(source, None).await?
                } else if let Some(list) = source.as_list() {
                    list.clone()
                } else {
                    return Err(RuntimeControl::Error(
                        "reduce() first argument must be a list or stream".into(),
                    ));
                };

                let mut acc = init;
                for item in items {
                    acc = self.call_lambda(&lambda, &[acc, item]).await?;
                }
                Ok(Some(acc))
            }

            "sum" if args.len() == 1 => {
                let source = &args[0];
                let items = if source.as_lazy_stream().is_some() {
                    self.materialize_pipeline(source, &[], None).await?
                } else if source.as_stream().is_some() {
                    self.collect_stream_items(source, None).await?
                } else if let Some(list) = source.as_list() {
                    list.clone()
                } else {
                    return Err(RuntimeControl::Error(
                        "sum() expects a list or stream".into(),
                    ));
                };

                let mut total = 0.0f64;
                for item in items {
                    let n = item.as_number().ok_or_else(|| {
                        RuntimeControl::Error("sum() expects all elements to be numbers".into())
                    })?;
                    total += n;
                }
                Ok(Some(Value::number(total)))
            }

            "count" if args.len() == 1 => {
                let source = &args[0];
                let items = if source.as_lazy_stream().is_some() {
                    self.materialize_pipeline(source, &[], None).await?
                } else if source.as_stream().is_some() {
                    self.collect_stream_items(source, None).await?
                } else if let Some(list) = source.as_list() {
                    list.clone()
                } else {
                    return Err(RuntimeControl::Error(
                        "count() expects a list or stream".into(),
                    ));
                };
                Ok(Some(Value::number(items.len() as f64)))
            }

            "each" if args.len() == 2 => {
                let source = &args[0];
                let lambda = args[1]
                    .as_lambda()
                    .ok_or_else(|| {
                        RuntimeControl::Error("each() second argument must be a lambda".into())
                    })?
                    .clone();

                let items = if source.as_lazy_stream().is_some() {
                    self.materialize_pipeline(source, &[], None).await?
                } else if source.as_stream().is_some() {
                    self.collect_stream_items(source, None).await?
                } else if let Some(list) = source.as_list() {
                    list.clone()
                } else {
                    return Err(RuntimeControl::Error(
                        "each() first argument must be a list, stream, or lazy stream".into(),
                    ));
                };

                for item in items {
                    self.call_lambda(&lambda, &[item]).await?;
                }
                Ok(Some(Value::null()))
            }

            _ => Ok(None),
        }
    }

    #[async_recursion::async_recursion(?Send)]
    async fn dispatch_method_call(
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

        // Struct method dispatch
        if let Some(inst) = receiver.as_struct_instance()
            && let Some(fn_idx) = self.funcs.get_method(&inst.type_name, method_name)
        {
            let mut all_args = vec![receiver.clone()];
            all_args.extend_from_slice(args);
            return self.execute_user_fn(fn_idx, &all_args).await;
        }

        // Resource method dispatch: look up methods by resource type_name
        if let Some(res) = receiver.as_resource()
            && let Some(fn_idx) = self.funcs.get_method(&res.type_name, method_name)
        {
            let mut all_args = vec![receiver.clone()];
            all_args.extend_from_slice(args);
            return self.execute_user_fn(fn_idx, &all_args).await;
        }

        // WebSocket socket method dispatch: socket.send(), socket.close(), etc.
        // Detect by checking if the map has an "id" key (injected ws socket objects).
        if let Some(map) = receiver.as_map()
            && map.contains_key(&Arc::<str>::from("id"))
            && let Some(action) = self.dispatch_ws_socket_method(method_name, args)?
        {
            self.ws_actions.push(action);
            return Ok(Value::null());
        }

        // Fallback: builtin methods (string, list, map, number methods)
        crate::runtime::value_methods::call_method(receiver, method_name, args)
            .map_err(RuntimeControl::Error)
    }

    /// Dispatch a WebSocket socket method call (send, close, join, leave, broadcast).
    /// Returns Some(action) if the method is a known WS operation, None otherwise.
    fn dispatch_ws_socket_method(
        &self,
        method: &str,
        args: &[Value],
    ) -> Result<Option<WsAction>, RuntimeControl> {
        match method {
            "send" => {
                let text = args.first().map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Send(text)))
            }
            "send_json" | "sendJson" => {
                let json_str = args
                    .first()
                    .map(|v| {
                        crate::runtime::builtins::json::to_json(v).unwrap_or_else(|_| v.stringify())
                    })
                    .unwrap_or_default();
                Ok(Some(WsAction::SendJson(json_str)))
            }
            "close" => {
                let code = args
                    .first()
                    .and_then(|v| v.as_number())
                    .map(|n| n as u16)
                    .unwrap_or(1000);
                let reason = args.get(1).map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Close(code, reason)))
            }
            "join" => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.join() requires room name".into())
                })?;
                Ok(Some(WsAction::Join(room)))
            }
            "leave" => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.leave() requires room name".into())
                })?;
                Ok(Some(WsAction::Leave(room)))
            }
            "broadcast" => {
                let room = args.first().map(|v| v.stringify()).ok_or_else(|| {
                    RuntimeControl::Error("socket.broadcast() requires room name".into())
                })?;
                let msg = args.get(1).map(|v| v.stringify()).unwrap_or_default();
                Ok(Some(WsAction::Broadcast(room, msg)))
            }
            _ => Ok(None),
        }
    }

    // ── HTML rendering ─────────────────────────────────────────

    #[async_recursion::async_recursion(?Send)]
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

    #[async_recursion::async_recursion(?Send)]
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

    #[async_recursion::async_recursion(?Send)]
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

    #[async_recursion::async_recursion(?Send)]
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
}

fn eval_binary(op: &BinOp, l: Value, r: Value) -> Result<Value, RuntimeControl> {
    use BinOp::*;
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

/// Convert a runtime Value to a Send-safe SendValue for cross-thread transfer.
pub fn value_to_send(v: &Value) -> SendValue {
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
            .map(|(k, val)| (k.to_string(), value_to_send(val)))
            .collect();
        SendValue::Map(pairs)
    } else if let Some(list) = v.as_list() {
        let items = list.iter().map(value_to_send).collect();
        SendValue::List(items)
    } else {
        // Fallback: stringify
        SendValue::Str(v.stringify())
    }
}

/// Convert a Send-safe SendValue back to a runtime Value.
pub fn send_to_value(sv: &SendValue) -> Value {
    match sv {
        SendValue::Null => Value::null(),
        SendValue::Bool(b) => Value::bool_(*b),
        SendValue::Number(n) => Value::number(*n),
        SendValue::Str(s) => Value::str(s.as_str()),
        SendValue::Map(pairs) => {
            let mut map = HashMap::new();
            for (k, v) in pairs {
                map.insert(Arc::<str>::from(k.as_str()), send_to_value(v));
            }
            Value::map(map)
        }
        SendValue::List(items) => {
            let list: Vec<Value> = items.iter().map(send_to_value).collect();
            Value::list(list)
        }
    }
}

/// Convert Send-safe field pairs to a Value::map for event handler dispatch.
fn send_fields_to_value(fields: &[(String, SendValue)]) -> Value {
    let mut map = HashMap::new();
    for (k, v) in fields {
        map.insert(Arc::<str>::from(k.as_str()), send_to_value(v));
    }
    Value::map(map)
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
