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

use std::collections::HashMap;
use std::sync::Arc;

use cranelift_codegen::settings::{self, Configurable};
use cranelift_jit::{JITBuilder, JITModule};

use crate::compiler::ast::RouteDecl;
use crate::runtime::exec::VarRef;
use crate::runtime::functions::FunctionRegistry;
use crate::runtime::value::Value;

use self::error::JitError;

/// Compiled native function pointer: `fn(*mut JitContext, *const u64, u32) -> u64`
type JitFnPtr = unsafe extern "C" fn(*mut JitContext, *const u64, u32) -> u64;

/// Per-request mutable context passed into JIT-compiled functions via pointer.
/// Contains everything the runtime trampolines need to service JIT calls.
pub struct JitContext {
    pub funcs: FunctionRegistry,
    pub resolutions: Arc<[Option<VarRef>]>,
    pub call_resolutions: Arc<[Option<usize>]>,
    pub globals: HashMap<String, Value>,
    pub path_params: HashMap<String, String>,
    pub query_params: HashMap<String, String>,
    pub body: Value,
    pub state: Option<Arc<HashMap<String, Value>>>,
}

/// A cache of JIT-compiled route handlers, analogous to the old `CompiledCache`.
pub struct JitCache {
    /// The Cranelift JIT module that owns the compiled code memory.
    /// After `compile_routes` finishes the module is never mutated — only kept
    /// alive so the compiled function pointers remain valid.
    /// `None` when constructed from AOT (binary-linked) function pointers.
    _module: Option<JITModule>,
    /// Map from route key (span start, span end) → native fn pointer.
    pub route_fns: HashMap<(usize, usize), JitFnPtr>,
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
        funcs: &FunctionRegistry,
    ) -> Result<Self, JitError> {
        use cranelift_module::{Linkage, Module};

        // Configure Cranelift for the host target.
        let mut flag_builder = settings::builder();
        flag_builder
            .set("opt_level", "speed")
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
        // Only declare functions whose bodies are fully JIT-supported.
        let mut user_fn_ids: HashMap<String, cranelift_module::FuncId> = HashMap::new();
        for fn_decl in &funcs.funcs {
            if lowering::can_jit_block(&fn_decl.body) {
                let func_name = format!("user_{}", fn_decl.name);
                let func_id = module.declare_function(&func_name, Linkage::Local, &sig)?;
                user_fn_ids.insert(fn_decl.name.clone(), func_id);
            }
        }

        // ── Phase 2: Define user function bodies ────────────────────────
        for fn_decl in &funcs.funcs {
            if let Some(&func_id) = user_fn_ids.get(&fn_decl.name) {
                lowering::define_fn_body(
                    &mut module,
                    func_id,
                    &fn_decl.params,
                    &fn_decl.body,
                    &user_fn_ids,
                )?;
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

        Ok(JitCache {
            _module: Some(module),
            route_fns,
        })
    }

    /// Construct a JitCache from pre-compiled AOT function pointers.
    /// Used by `ryo_boot` when running a standalone binary — the function
    /// pointers live in the binary's text segment, no JIT module needed.
    pub fn from_aot(entries: HashMap<(usize, usize), JitFnPtr>) -> Self {
        JitCache {
            _module: None,
            route_fns: entries,
        }
    }
}
