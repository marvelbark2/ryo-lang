//! Cranelift-based hybrid JIT compiler for Ryo.
//!
//! Compiles hot-path route handlers to native code while falling back
//! to the tree-walk executor (via runtime trampolines) for complex
//! features like streams, events, parallel, and ORM.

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

use ryo_compiler::ast::{Block, Expr, Param, ParallelMode, RouteDecl, WsRouteDecl};
use ryo_core::{
    runtime::{RoomSizeFn, WsAction},
    varref::VarRef,
};
use ryo_value::{control::RuntimeControl, functions::FunctionRegistry, value::Value};

use self::error::JitError;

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
    /// Parallel execution callback for `parallel { }` blocks.
    pub parallel_exec: ParallelExecFn,
    /// Parallel task groups (AST expressions), shared from JitCache.
    pub parallel_task_groups: Arc<Vec<ParallelTaskGroup>>,
    /// Optional handle to the JIT cache so runtime trampolines can re-install
    /// JIT pointers on throwaway executors created during fallback paths
    /// (e.g. `rt_call_builtin` → user fn). Keeps nested user calls fast.
    pub jit_cache: Option<Arc<JitCache>>,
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
        let mut user_fn_ids: HashMap<String, cranelift_module::FuncId> = HashMap::new();
        let mut user_fn_generic_ids: HashMap<String, cranelift_module::FuncId> = HashMap::new();
        let mut user_fn_arities: HashMap<String, usize> = HashMap::new();
        let mut memo_fn_indices: HashMap<String, usize> = HashMap::new();
        for (i, fn_decl) in funcs.funcs.iter().enumerate() {
            if !funcs.jit_blocked.contains(&i)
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
        for fn_decl in &funcs.funcs {
            if !fn_decl.memo
                && user_fn_ids.contains_key(&fn_decl.name)
                && fn_decl.body.stmts.len() <= 8
            {
                inlinable_fns.insert(
                    fn_decl.name.clone(),
                    (fn_decl.params.clone(), fn_decl.body.clone()),
                );
            }
        }

        // Compute which user functions provably return only numeric values.
        let numeric_fns = lowering::compute_numeric_fns(funcs, &user_fn_ids);

        let mut parallel_groups: Vec<ParallelTaskGroup> = Vec::new();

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
                )?;
            }
        }

        // ── Phase 2b: Define generic wrappers for non-memo user functions ──
        for fn_decl in &funcs.funcs {
            if let (Some(&generic_id), Some(&direct_id)) = (
                user_fn_generic_ids.get(&fn_decl.name),
                user_fn_ids.get(&fn_decl.name),
            ) {
                if !fn_decl.memo {
                    let arity = fn_decl.params.len();
                    lowering::define_generic_wrapper(&mut module, generic_id, direct_id, arity)?;
                }
            }
        }

        // ── Phase 3: Declare & define route handler bodies ──────────────
        let mut route_fn_ids: HashMap<(usize, usize), cranelift_module::FuncId> = HashMap::new();
        for route in routes {
            // Pre-check: skip handlers that use unsupported features.
            if !lowering::can_jit_block(&route.handler.body) {
                continue;
            }
            let key = (route.handler.span.start, route.handler.span.end);
            let func_name = format!("route_{:x}_{:x}", key.0, key.1);
            let func_id = module.declare_function(&func_name, Linkage::Local, &sig)?;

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
            ) {
                Ok(()) => {
                    route_fn_ids.insert(key, func_id);
                }
                Err(JitError::Unsupported(_)) => {
                    // Route uses features we can't JIT — will fall back to executor.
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
        }
    }
}

/// Stub config dispatch that always errors (used when no runtime callback is available).
pub fn stub_config_dispatch(_kind: &str, _config_name: &str, _method: &str, _args: &[Value]) -> Result<Value, RuntimeControl> {
    Err(RuntimeControl::Error("config dispatch not available in this context".into()))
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
    Err(RuntimeControl::Error("parallel exec not available in this context".into()))
}
