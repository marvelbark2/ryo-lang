//! Cranelift-based hybrid JIT compiler for Ryo.
//!
//! Compiles hot-path route handlers to native code while falling back
//! to the tree-walk executor (via runtime trampolines) for complex
//! features like streams, events, parallel, and ORM.

// Codegen lowering routines legitimately take many parameters (builder, env,
// block refs, …); threading them through a struct would not aid clarity.
#![allow(clippy::too_many_arguments)]

pub mod abi;
pub mod aot;
pub mod error;
pub mod lowering;
pub mod runtime_calls;

use rustc_hash::FxHashMap;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use cranelift_codegen::settings::{self, Configurable};
use cranelift_jit::{JITBuilder, JITModule};

use ryo_compiler::ast::{Block, Expr, ParallelMode, Param, RouteDecl, WsRouteDecl};
use ryo_core::{
    runtime::{RoomSizeFn, WsAction},
    varref::VarRef,
};
use ryo_value::{control::RuntimeControl, functions::FunctionRegistry, value::Value};

use self::error::JitError;

/// Sentinel return value from JIT: the function suspended for an async DB query.
/// The HTTP handler should execute the query asynchronously, write the result
/// to `JitContext::db_result`, and re-enter the JIT function to resume.
pub const JIT_SUSPENDED: u64 = 0xFFF8_0000_0000_FFFE;

/// Compiled native function pointer: `fn(*mut JitContext, *const u64, u32) -> u64`
pub type JitFnPtr = unsafe extern "C" fn(*mut JitContext, *const u64, u32) -> u64;

pub type UserFnFallback = fn(
    Arc<FunctionRegistry>,
    Arc<[Option<VarRef>]>,
    Arc<[Option<usize>]>,
    usize,
    Vec<Value>,
    Option<Arc<JitCache>>,
) -> Result<Value, RuntimeControl>;

pub type MethodFallback = fn(
    Arc<FunctionRegistry>,
    Arc<[Option<VarRef>]>,
    Arc<[Option<usize>]>,
    Value,
    String,
    Vec<Value>,
) -> Result<Value, RuntimeControl>;

pub type ConfigDispatchFn = fn(&str, &str, &str, &[Value]) -> Result<Value, RuntimeControl>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum DbMethod {
    Query = 0,
    QueryOne = 1,
    Execute = 2,
}

pub struct CompiledQuery {
    pub config_kind: String,
    pub config_name: String,
    pub method: DbMethod,
    pub sql: String,
    /// Phase 4 of the DB plan: the global `query_id` assigned by
    /// `ryo_compiler::query_registry`, if known at JIT compile time. When
    /// `Some`, the runtime trampoline routes to the PG `_compiled` cache
    /// path (Phase 2/3) — same wire bytes, smaller per-row decode and Vec-
    /// indexed prepared lookup. `None` falls back to the existing generic
    /// dispatch, so unregistered SQL and non-PG drivers keep working.
    pub registry_query_id: Option<u16>,
}

pub type DbExecCompiledFn =
    fn(&str, &str, DbMethod, &str, &[Value], Option<u16>) -> Result<Value, RuntimeControl>;

pub type ParallelExecFn = fn(
    Arc<FunctionRegistry>,
    Arc<[Option<VarRef>]>,
    Arc<[Option<usize>]>,
    &[ParallelTaskDescriptor],
    &[String],
    &[Value],
    Option<Arc<JitCache>>,
) -> Result<Vec<Option<Value>>, RuntimeControl>;

/// A single task inside a `parallel { }` block, stored at compile time.
pub struct ParallelTaskDescriptor {
    pub mode: ParallelMode,
    pub target: Option<String>,
    pub expr: Expr,
}

/// A group of parallel tasks from one `parallel { }` block, plus
/// the names of locals captured from the enclosing JIT scope.
pub struct ParallelTaskGroup {
    pub tasks: Vec<ParallelTaskDescriptor>,
    pub captured_names: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum YieldReason {
    None = 0,
    AsyncDbCall = 1,
    CpuFuelExhausted = 2,
}
/// Per-request mutable context passed into JIT-compiled functions via pointer.
/// Contains everything the runtime trampolines need to service JIT calls.
pub struct JitContext {
    pub funcs: Arc<FunctionRegistry>,
    pub resolutions: Arc<[Option<VarRef>]>,
    pub call_resolutions: Arc<[Option<usize>]>,
    pub globals: FxHashMap<String, Value>,
    pub path_params: FxHashMap<String, String>,
    pub query_params: FxHashMap<String, String>,
    pub body: Value,
    pub state: Option<Arc<HashMap<String, Value>>>,
    /// Pending response headers set by SetHeaders stmts in JIT code.
    pub pending_headers: Vec<(String, String)>,
    /// Pending response cookies set by SetCookies stmts in JIT code.
    pub pending_cookies: Vec<(String, String)>,
    /// NaN-boxed bits of a thrown value (0 = no throw).
    pub thrown: u64,
    /// Per-function memo cache: fn_idx → (args_bits → result_bits).
    pub memo_cache: Vec<FxHashMap<Vec<u64>, u64>>,
    /// 🌟 NEW: Tells the Tokio runner WHY the JIT yielded
    pub yield_reason: YieldReason,

    /// 🌟 NEW: Decremented on loop back-edges. When 0, triggers a CpuFuelExhausted yield.
    pub loop_fuel: i32,

    /// JIT fn pointers for memo functions, indexed by fn_idx.
    pub memo_fn_ptrs: Vec<Option<JitFnPtr>>,
    /// Queued WebSocket actions produced by JIT-compiled WS handler code.
    pub ws_actions: Vec<WsAction>,
    /// Optional callback to query room size from the WS shared state.
    pub room_size_fn: Option<RoomSizeFn>,
    /// Tree-walk fallback for user-function calls that must escape JIT.
    pub user_fn_fallback: UserFnFallback,
    /// Tree-walk fallback for dynamic method dispatch that must escape JIT.
    pub method_fallback: MethodFallback,
    /// Set of fn indices that may block the event loop; used for spawn_blocking routing.
    pub blocking_fns: Arc<HashSet<usize>>,
    /// Config service dispatch callback (database.query, cache.get, etc.).
    pub config_dispatch: ConfigDispatchFn,
    /// Direct compiled-query execution callback (bypasses generic dispatch).
    pub db_exec_compiled: DbExecCompiledFn,
    /// Compiled queries registered at JIT compile time, indexed by query_id.
    pub compiled_queries: Arc<Vec<CompiledQuery>>,
    /// Parallel execution callback for `parallel { }` blocks.
    pub parallel_exec: ParallelExecFn,
    /// Parallel task groups (AST expressions), shared from JitCache.
    pub parallel_task_groups: Arc<Vec<ParallelTaskGroup>>,
    /// Optional handle to the JIT cache so runtime trampolines can re-install
    /// JIT pointers on throwaway executors created during fallback paths
    /// (e.g. `rt_call_builtin` → user fn). Keeps nested user calls fast.
    pub jit_cache: Option<Arc<JitCache>>,

    // ── Async DB suspension fields ──────────────────────────────────
    /// Non-zero when the JIT suspended for an async DB query. The value
    /// is the 1-based resume point ID. Zero = normal (not suspended).
    pub resume_point: u32,
    /// Query ID into `compiled_queries` for the pending DB call.
    pub pending_query_id: u32,
    /// NaN-boxed param values for the pending DB call.
    pub pending_params: [u64; 16],
    /// Number of params for the pending DB call.
    pub pending_nparams: u32,
    /// NaN-boxed result from the async DB call, written by the HTTP handler
    /// before re-entering the JIT.
    pub db_result: u64,
    /// Spill slots for preserving local variables across DB suspension.
    pub spill_slots: [u64; 64],

    // ── Cross-frame suspension stacks ───────────────────────────────
    // The single-frame `resume_point`/`spill_slots` above can't represent
    // multiple suspended call frames (e.g. a route → helper fn → db.query
    // chain). These LIFO stacks do: on suspend each active frame pushes its
    // resume id and live locals (innermost first); on re-entry each frame pops
    // them back (outermost first) as execution re-descends the call chain.
    // Manipulated only by trampolines (never inline IR), so a Vec is safe.
    /// Per-frame resume-point ids, one push per suspended frame.
    pub resume_stack: Vec<u32>,
    /// Spilled local values, layered by frame (LIFO, nested by call depth).
    pub spill_stack: Vec<u64>,
}

impl JitContext {
    /// Clear all *per-request* state (keeping allocated capacity) so this
    /// context can be reused for the next request from a per-worker pool.
    /// Program-constant fields (`funcs`, `resolutions`, `call_resolutions`,
    /// `compiled_queries`, `parallel_task_groups`, `jit_cache`, `memo_fn_ptrs`,
    /// `blocking_fns`, the callback fn-pointers, `room_size_fn`) are left intact;
    /// the pool's acquire path re-points them only when the program changes.
    pub fn reset_request_state(&mut self) {
        self.globals.clear();
        self.path_params.clear();
        self.query_params.clear();
        self.body = Value::null();
        self.state = None;
        self.pending_headers.clear();
        self.pending_cookies.clear();
        self.ws_actions.clear();
        self.thrown = 0;
        // Keep the Vec length (one slot per fn) — just empty each cache.
        for m in self.memo_cache.iter_mut() {
            m.clear();
        }
        self.yield_reason = YieldReason::None;
        self.loop_fuel = 10_000;
        // ── Suspension state — correctness-critical ──────────────────
        // A stale resume frame, thrown value, or db_result would leak into the
        // next request and corrupt its result. `db_result` holds NaN-boxed bits
        // the resume loop already `mem::forget`-ed; just overwrite to 0 — never
        // `Value::from_bits` it here (that would double-free).
        self.resume_point = 0;
        self.pending_query_id = 0;
        self.pending_nparams = 0;
        self.db_result = 0;
        self.pending_params = [0; 16];
        self.spill_slots = [0; 64];
        self.resume_stack.clear();
        self.spill_stack.clear();
    }
}

// SAFETY: JitContext is per-request and never aliased across threads.
// Each spawn_blocking call moves an owned JitContext into the blocking thread.
unsafe impl Send for JitContext {}

/// A cache of JIT-compiled route handlers, analogous to the old `CompiledCache`.
pub struct JitCache {
    /// The Cranelift JIT module that owns the compiled code memory.
    /// After `compile_routes` finishes the module is never mutated — only kept
    /// alive so the compiled function pointers remain valid.
    /// `None` when constructed from AOT (binary-linked) function pointers.
    _module: Option<JITModule>,
    /// Map from route key (span start, span end) → native fn pointer.
    pub route_fns: HashMap<(usize, usize), JitFnPtr>,
    /// Map from user function name → native fn pointer.
    /// Populated for every user function whose body passed `can_jit_block`.
    pub fn_ptrs: HashMap<String, JitFnPtr>,
    /// Pre-computed memo function pointer array, indexed by fn_idx.
    /// Built once at startup to avoid per-request iteration.
    pub memo_fn_ptrs: Vec<Option<JitFnPtr>>,
    /// True when at least one memo function was compiled.
    /// When false, JitContext skips allocating the per-function memo_cache
    /// (saves N HashMap allocations per request).
    pub has_memo_fns: bool,
    /// Map from WS handler key (span start, span end) → native fn pointer.
    pub ws_handler_fns: HashMap<(usize, usize), JitFnPtr>,
    /// Parallel task groups stored at compile time, indexed by group_idx.
    pub parallel_task_groups: Arc<Vec<ParallelTaskGroup>>,
    /// Compiled database queries registered at JIT compile time, indexed by query_id.
    pub compiled_queries: Arc<Vec<CompiledQuery>>,
    /// Route spans compiled for the async DB suspend/resume path — the server
    /// drives them with a re-entry loop, awaiting each query on the worker.
    pub async_db_route_spans: HashSet<(usize, usize)>,
    /// Route spans with compiled DB queries on the blocking path — must run via
    /// spawn_blocking (the trampoline `block_on`s the query).
    pub blocking_db_route_spans: HashSet<(usize, usize)>,
    /// Non-DB route spans that (transitively) run a loop — CPU-heavy, run via
    /// spawn_blocking so a long synchronous handler can't monopolize a worker.
    pub cpu_heavy_route_spans: HashSet<(usize, usize)>,
}

// SAFETY: After `compile_routes` returns, `_module` is never mutated again.
// It only exists to keep the backing code memory alive.  The `route_fns`
// function pointers are plain `extern "C" fn` and are trivially Send/Sync.
unsafe impl Send for JitCache {}
unsafe impl Sync for JitCache {}

impl JitCache {
    /// Compile all route handlers in the given program to native code.
    /// Also JIT-compiles user functions that only use supported features,
    /// so recursive/mutual calls become direct native calls.
    /// Returns `None` if no routes could be compiled (all fell back to executor).
    pub fn compile_routes(
        routes: &[RouteDecl],
        ws_routes: &[WsRouteDecl],
        funcs: &FunctionRegistry,
        query_registry: Option<&ryo_compiler::query_registry::QueryRegistry>,
    ) -> Result<Self, JitError> {
        use cranelift_module::{Linkage, Module};

        // Configure Cranelift for the host target.
        let mut flag_builder = settings::builder();
        flag_builder
            .set("opt_level", "speed")
            .map_err(|e| JitError::Setup(e.to_string()))?;
        flag_builder
            .set("enable_probestack", "false")
            .map_err(|e| JitError::Setup(e.to_string()))?;
        flag_builder
            .set("preserve_frame_pointers", "false")
            .map_err(|e| JitError::Setup(e.to_string()))?;

        let isa_builder =
            cranelift_native::builder().map_err(|e| JitError::Setup(e.to_string()))?;
        let isa = isa_builder
            .finish(settings::Flags::new(flag_builder))
            .map_err(|e| JitError::Setup(e.to_string()))?;

        let mut builder = JITBuilder::with_isa(isa, cranelift_module::default_libcall_names());

        // Register all runtime trampoline symbols.
        runtime_calls::register_trampolines(&mut builder);

        let mut module = JITModule::new(builder);
        let pointer_type = module.target_config().pointer_type();
        let sig = abi::jit_fn_signature(pointer_type);

        // ── Phase 1: Pre-check & declare user functions ─────────────────
        // For non-memo functions: declare a fast "direct-arg" version whose
        // signature passes arguments in registers, plus a thin "generic"
        // wrapper matching JitFnPtr so exec.rs can call it unchanged.
        // For memo functions: keep the generic signature (called by rt_call_memo).
        // Functions that (transitively) perform a config-service DB call. These
        // `block_on` in JIT code (~3.7× slower than the executor's async
        // `.await`), so we keep them — and any route that reaches them — off the
        // JIT path. The async suspend/resume path is the sole exception, handled
        // per-route in Phase 3.
        let db_touching_fns: HashSet<usize> = {
            let mut flag: Vec<bool> = funcs
                .funcs
                .iter()
                .map(|f| lowering::block_has_db_call(&f.body))
                .collect();
            loop {
                let mut changed = false;
                for i in 0..funcs.funcs.len() {
                    if flag[i] {
                        continue;
                    }
                    for j in 0..funcs.funcs.len() {
                        if i != j
                            && flag[j]
                            && lowering::body_calls_fn(&funcs.funcs[i].body, &funcs.funcs[j].name)
                        {
                            flag[i] = true;
                            changed = true;
                            break;
                        }
                    }
                }
                if !changed {
                    break;
                }
            }
            flag.iter()
                .enumerate()
                .filter_map(|(i, &b)| b.then_some(i))
                .collect()
        };

        // Functions that (transitively) contain a loop. A non-DB route reaching
        // one is CPU-heavy: it would run to completion on its async worker with
        // no yield point, head-of-line-blocking other connections (measured:
        // a 165ms handler collapses fast-route throughput from 168k to ~57 req/s
        // once worker-count of them are in flight). Such routes are run via
        // spawn_blocking so the worker stays free.
        let loop_touching_fns: HashSet<usize> = {
            let mut flag: Vec<bool> = funcs
                .funcs
                .iter()
                .map(|f| lowering::block_has_loop(&f.body))
                .collect();
            loop {
                let mut changed = false;
                for i in 0..funcs.funcs.len() {
                    if flag[i] {
                        continue;
                    }
                    for j in 0..funcs.funcs.len() {
                        if i != j
                            && flag[j]
                            && lowering::body_calls_fn(&funcs.funcs[i].body, &funcs.funcs[j].name)
                        {
                            flag[i] = true;
                            changed = true;
                            break;
                        }
                    }
                }
                if !changed {
                    break;
                }
            }
            flag.iter()
                .enumerate()
                .filter_map(|(i, &b)| b.then_some(i))
                .collect()
        };

        let mut user_fn_ids: HashMap<String, cranelift_module::FuncId> = HashMap::new();
        let mut user_fn_generic_ids: HashMap<String, cranelift_module::FuncId> = HashMap::new();
        let mut user_fn_arities: HashMap<String, usize> = HashMap::new();
        let mut memo_fn_indices: HashMap<String, usize> = HashMap::new();
        for (i, fn_decl) in funcs.funcs.iter().enumerate() {
            if !funcs.jit_blocked.contains(&i)
                && !db_touching_fns.contains(&i)
                && lowering::can_jit_block(&fn_decl.body)
                && !lowering::body_calls_any_param(&fn_decl.body, &fn_decl.params)
            {
                if fn_decl.memo {
                    // Memo: generic signature (called by rt_call_memo trampoline).
                    let func_name = format!("user_{}", fn_decl.name);
                    let func_id = module.declare_function(&func_name, Linkage::Local, &sig)?;
                    user_fn_ids.insert(fn_decl.name.clone(), func_id);
                    memo_fn_indices.insert(fn_decl.name.clone(), i);
                } else {
                    // Non-memo: direct-arg version for JIT→JIT calls.
                    let arity = fn_decl.params.len();
                    let direct_sig = abi::direct_fn_signature(pointer_type, arity);
                    let direct_name = format!("user_{}_d", fn_decl.name);
                    let direct_id =
                        module.declare_function(&direct_name, Linkage::Local, &direct_sig)?;
                    user_fn_ids.insert(fn_decl.name.clone(), direct_id);
                    user_fn_arities.insert(fn_decl.name.clone(), arity);

                    // Generic wrapper for exec.rs / JitFnPtr compatibility.
                    let generic_name = format!("user_{}", fn_decl.name);
                    let generic_id =
                        module.declare_function(&generic_name, Linkage::Local, &sig)?;
                    user_fn_generic_ids.insert(fn_decl.name.clone(), generic_id);
                }
            }
        }

        // Build map of small non-memo user functions eligible for inlining.
        let mut inlinable_fns: HashMap<String, (Vec<Param>, Block)> = HashMap::new();
        for (i, fn_decl) in funcs.funcs.iter().enumerate() {
            if fn_decl.memo || fn_decl.body.stmts.len() > 8 {
                continue;
            }
            // Non-DB user fns that were compiled standalone are inlinable.
            // DB-touching helpers are NOT compiled standalone (they'd block_on),
            // but inlining a small one into an async-eligible handler turns its
            // `db.query(...)` into a top-level compiled suspend (namespace flows
            // through via `config_ns_origins`). So allow small, jit-able,
            // non-param-recursive DB helpers to inline too.
            // NOTE: db-touching fns are `jit_blocked` precisely because they call a
            // throwable IO method (`db.query(...)`). That's exactly what the async
            // suspend path handles, so we do NOT filter on `jit_blocked` here —
            // the inline-aware `is_async_db_eligible` classifier vets whether
            // inlining actually yields a block_on-free, suspendable handler.
            let eligible = user_fn_ids.contains_key(&fn_decl.name)
                || (db_touching_fns.contains(&i)
                    && lowering::can_jit_block(&fn_decl.body)
                    && !lowering::body_calls_any_param(&fn_decl.body, &fn_decl.params));
            if eligible {
                inlinable_fns.insert(
                    fn_decl.name.clone(),
                    (fn_decl.params.clone(), fn_decl.body.clone()),
                );
            }
        }

        // Compute which user functions provably return only numeric values.
        let numeric_fns = lowering::compute_numeric_fns(funcs, &user_fn_ids);

        let mut parallel_groups: Vec<ParallelTaskGroup> = Vec::new();
        let mut compiled_queries: Vec<CompiledQuery> = Vec::new();

        // ── Phase 2: Define user function bodies ────────────────────────
        for fn_decl in &funcs.funcs {
            if let Some(&func_id) = user_fn_ids.get(&fn_decl.name) {
                let is_direct = user_fn_arities.contains_key(&fn_decl.name);
                let is_numeric = numeric_fns.contains(&fn_decl.name);
                lowering::define_fn_body(
                    &mut module,
                    func_id,
                    &fn_decl.params,
                    &fn_decl.body,
                    &user_fn_ids,
                    &user_fn_arities,
                    &memo_fn_indices,
                    &inlinable_fns,
                    is_direct,
                    &numeric_fns,
                    is_numeric,
                    &mut parallel_groups,
                    &mut compiled_queries,
                    false, // user fns keep the blocking DB path (no suspend across calls)
                    &funcs.struct_defs,
                    query_registry,
                )?;
            }
        }

        // ── Phase 2b: Define generic wrappers for non-memo user functions ──
        for fn_decl in &funcs.funcs {
            if let (Some(&generic_id), Some(&direct_id)) = (
                user_fn_generic_ids.get(&fn_decl.name),
                user_fn_ids.get(&fn_decl.name),
            )
                && !fn_decl.memo {
                    let arity = fn_decl.params.len();
                    lowering::define_generic_wrapper(&mut module, generic_id, direct_id, arity)?;
                }
        }

        // ── Phase 3: Declare & define route handler bodies ──────────────
        let mut route_fn_ids: HashMap<(usize, usize), cranelift_module::FuncId> = HashMap::new();
        let mut async_db_route_spans: HashSet<(usize, usize)> = HashSet::new();
        let mut blocking_db_route_spans: HashSet<(usize, usize)> = HashSet::new();
        let mut cpu_heavy_route_spans: HashSet<(usize, usize)> = HashSet::new();
        for route in routes {
            // Pre-check: skip handlers that use unsupported features.
            if !lowering::can_jit_block(&route.handler.body) {
                continue;
            }

            // Eligible handlers compile DB calls to async suspends; others must
            // NOT be JIT-compiled if they reach a DB call (directly or via a
            // called fn), because the JIT path would `block_on` (~3.7× slower).
            // Let them run on the async executor instead.
            let async_eligible =
                lowering::is_async_db_eligible(&route.handler.body, &inlinable_fns);
            if !async_eligible {
                let reaches_db = lowering::block_has_db_call(&route.handler.body)
                    || funcs.funcs.iter().enumerate().any(|(j, f)| {
                        db_touching_fns.contains(&j)
                            && lowering::body_calls_fn(&route.handler.body, &f.name)
                    });
                if reaches_db {
                    continue;
                }
            }

            let key = (route.handler.span.start, route.handler.span.end);
            let func_name = format!("route_{:x}_{:x}", key.0, key.1);
            let func_id = module.declare_function(&func_name, Linkage::Local, &sig)?;
            let cq_before = compiled_queries.len();
            match lowering::define_fn_body(
                &mut module,
                func_id,
                &route.handler.params,
                &route.handler.body,
                &user_fn_ids,
                &user_fn_arities,
                &memo_fn_indices,
                &inlinable_fns,
                false, // route handlers keep generic signature
                &numeric_fns,
                false, // route handlers don't get numeric param seeding
                &mut parallel_groups,
                &mut compiled_queries,
                async_eligible,
                &funcs.struct_defs,
                query_registry,
            ) {
                Ok(()) => {
                    route_fn_ids.insert(key, func_id);
                    if compiled_queries.len() > cq_before {
                        if async_eligible {
                            async_db_route_spans.insert(key);
                        } else {
                            blocking_db_route_spans.insert(key);
                        }
                    } else if async_eligible {
                        // Classifier saw DB syntax but nothing compiled (e.g. a
                        // shadowed namespace falling back to a blocking method
                        // call) — force spawn_blocking so the worker can't stall.
                        blocking_db_route_spans.insert(key);
                    } else {
                        // Non-DB route: if it (transitively) runs a loop, it's
                        // CPU-heavy — offload to spawn_blocking so a long
                        // synchronous handler can't monopolize an async worker.
                        // (async-eligible routes can't contain loops by construction.)
                        let reaches_loop = lowering::block_has_loop(&route.handler.body)
                            || funcs.funcs.iter().enumerate().any(|(j, f)| {
                                loop_touching_fns.contains(&j)
                                    && lowering::body_calls_fn(&route.handler.body, &f.name)
                            });
                        if reaches_loop {
                            cpu_heavy_route_spans.insert(key);
                        }
                    }
                }
                Err(JitError::Unsupported(ref _msg)) => {
                    #[cfg(debug_assertions)]
                    eprintln!("[JIT] route {}: define_fn_body bail: {_msg}", route.path);
                    continue;
                }
                Err(e) => return Err(e),
            }
        }

        // ── Phase 3b: Declare & define WebSocket handler bodies ────────
        // WS handlers receive (socket, [ctx], [event_param]) as synthetic args.
        let mut ws_handler_fn_ids: HashMap<(usize, usize), cranelift_module::FuncId> =
            HashMap::new();
        for ws_route in ws_routes {
            for handler in &ws_route.handlers {
                if !lowering::can_jit_block(&handler.body) {
                    continue;
                }
                let key = (handler.span.start, handler.span.end);
                let func_name = format!("ws_{:x}_{:x}", key.0, key.1);
                let func_id = module.declare_function(&func_name, Linkage::Local, &sig)?;

                // Build synthetic params: socket, [ctx_param], [event_param]
                let mut params = vec![Param::untyped("socket".into())];
                if let Some(ref ctx_name) = ws_route.ctx_param {
                    params.push(Param::untyped(ctx_name.clone()));
                }
                if let Some(ref p) = handler.param {
                    params.push(Param::untyped(p.clone()));
                }

                match lowering::define_fn_body(
                    &mut module,
                    func_id,
                    &params,
                    &handler.body,
                    &user_fn_ids,
                    &user_fn_arities,
                    &memo_fn_indices,
                    &inlinable_fns,
                    false, // WS handlers keep generic signature
                    &numeric_fns,
                    false, // WS handlers don't get numeric param seeding
                    &mut parallel_groups,
                    &mut compiled_queries,
                    false, // WS handlers keep the blocking DB path
                    &funcs.struct_defs,
                    query_registry,
                ) {
                    Ok(()) => {
                        ws_handler_fn_ids.insert(key, func_id);
                    }
                    Err(JitError::Unsupported(_)) => continue,
                    Err(e) => return Err(e),
                }
            }
        }

        // ── Phase 4: Finalize all definitions at once ───────────────────
        module
            .finalize_definitions()
            .map_err(|e| JitError::Codegen(e.to_string()))?;

        // ── Phase 5: Collect function pointers ──────────────────────────
        let mut route_fns: HashMap<(usize, usize), JitFnPtr> = HashMap::new();
        for (key, func_id) in route_fn_ids {
            let code_ptr = module.get_finalized_function(func_id);
            let fn_ptr: JitFnPtr = unsafe { std::mem::transmute(code_ptr) };
            route_fns.insert(key, fn_ptr);
        }

        let mut fn_ptrs: HashMap<String, JitFnPtr> = HashMap::new();
        // Memo functions: stored directly (generic signature).
        for (name, func_id) in &user_fn_ids {
            if memo_fn_indices.contains_key(name) {
                let code_ptr = module.get_finalized_function(*func_id);
                let fn_ptr: JitFnPtr = unsafe { std::mem::transmute(code_ptr) };
                fn_ptrs.insert(name.clone(), fn_ptr);
            }
        }
        // Non-memo functions: store the generic wrapper for exec.rs compat.
        for (name, &wrapper_id) in &user_fn_generic_ids {
            let code_ptr = module.get_finalized_function(wrapper_id);
            let fn_ptr: JitFnPtr = unsafe { std::mem::transmute(code_ptr) };
            fn_ptrs.insert(name.clone(), fn_ptr);
        }

        // Pre-compute memo_fn_ptrs indexed by fn_idx.
        let memo_fn_ptrs: Vec<Option<JitFnPtr>> = funcs
            .funcs
            .iter()
            .map(|decl| {
                if decl.memo {
                    fn_ptrs.get(&decl.name).copied()
                } else {
                    None
                }
            })
            .collect();

        let has_memo_fns = memo_fn_ptrs.iter().any(|p| p.is_some());

        // Collect WS handler function pointers.
        let mut ws_handler_fns: HashMap<(usize, usize), JitFnPtr> = HashMap::new();
        for (key, func_id) in ws_handler_fn_ids {
            let code_ptr = module.get_finalized_function(func_id);
            let fn_ptr: JitFnPtr = unsafe { std::mem::transmute(code_ptr) };
            ws_handler_fns.insert(key, fn_ptr);
        }

        Ok(JitCache {
            _module: Some(module),
            route_fns,
            fn_ptrs,
            memo_fn_ptrs,
            has_memo_fns,
            ws_handler_fns,
            parallel_task_groups: Arc::new(parallel_groups),
            compiled_queries: Arc::new(compiled_queries),
            async_db_route_spans,
            blocking_db_route_spans,
            cpu_heavy_route_spans,
        })
    }

    /// Construct a JitCache from pre-compiled AOT function pointers.
    /// Used by `ryo_boot` when running a standalone binary — the function
    /// pointers live in the binary's text segment, no JIT module needed.
    pub fn from_aot(entries: HashMap<(usize, usize), JitFnPtr>) -> Self {
        JitCache {
            _module: None,
            route_fns: entries,
            fn_ptrs: HashMap::new(),
            memo_fn_ptrs: Vec::new(),
            has_memo_fns: false,
            ws_handler_fns: HashMap::new(),
            parallel_task_groups: Arc::new(Vec::new()),
            compiled_queries: Arc::new(Vec::new()),
            async_db_route_spans: HashSet::new(),
            blocking_db_route_spans: HashSet::new(),
            cpu_heavy_route_spans: HashSet::new(),
        }
    }
}

/// Stub config dispatch that always errors (used when no runtime callback is available).
pub fn stub_config_dispatch(
    _kind: &str,
    _config_name: &str,
    _method: &str,
    _args: &[Value],
) -> Result<Value, RuntimeControl> {
    Err(RuntimeControl::Error(
        "config dispatch not available in this context".into(),
    ))
}

pub fn stub_db_exec_compiled(
    _kind: &str,
    _config_name: &str,
    _method: DbMethod,
    _sql: &str,
    _params: &[Value],
    _registry_query_id: Option<u16>,
) -> Result<Value, RuntimeControl> {
    Err(RuntimeControl::Error(
        "compiled db exec not available in this context".into(),
    ))
}

/// Stub parallel exec that always errors (used when no runtime callback is available).
pub fn stub_parallel_exec(
    _funcs: Arc<FunctionRegistry>,
    _resolutions: Arc<[Option<VarRef>]>,
    _call_resolutions: Arc<[Option<usize>]>,
    _tasks: &[ParallelTaskDescriptor],
    _names: &[String],
    _values: &[Value],
    _jit_cache: Option<Arc<JitCache>>,
) -> Result<Vec<Option<Value>>, RuntimeControl> {
    Err(RuntimeControl::Error(
        "parallel exec not available in this context".into(),
    ))
}
