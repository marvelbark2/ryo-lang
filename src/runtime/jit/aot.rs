//! AOT (Ahead-of-Time) compiler for Ryo route handlers.
//!
//! Uses Cranelift's `ObjectModule` to compile route handlers into a
//! relocatable object file (`.o`) instead of JIT memory. The resulting
//! object bytes are linked with `libryo_lang.a` and a generated C
//! entry stub to produce a standalone native binary.

use std::collections::HashMap;

use cranelift_codegen::settings::{self, Configurable};
use cranelift_module::{Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

use crate::compiler::ast::RouteDecl;
use crate::runtime::functions::FunctionRegistry;

use super::{abi, error::JitError, lowering};

/// Metadata for a single AOT-compiled route.
pub struct CompiledRoute {
    /// Index of this route in the program's route list.
    pub route_index: usize,
    /// Symbol name in the object file (e.g. `ryo_route_0`).
    pub symbol_name: String,
    /// Span start of the route handler (used to map back to JitCache keys).
    pub span_start: usize,
    /// Span end of the route handler.
    pub span_end: usize,
}

/// Output of AOT compilation.
pub struct AotOutput {
    /// The raw `.o` file bytes (relocatable object).
    pub object_bytes: Vec<u8>,
    /// Metadata for each successfully compiled route.
    pub compiled: Vec<CompiledRoute>,
    /// Total number of routes in the program.
    pub total_routes: usize,
}

/// Compile route handlers to a relocatable object file.
pub fn compile(routes: &[RouteDecl], funcs: &FunctionRegistry) -> Result<AotOutput, JitError> {
    // Configure Cranelift for the host target.
    let mut flag_builder = settings::builder();
    flag_builder
        .set("opt_level", "speed")
        .map_err(|e| JitError::Setup(e.to_string()))?;
    flag_builder
        .set("is_pic", "true")
        .map_err(|e| JitError::Setup(e.to_string()))?;

    let isa_builder = cranelift_native::builder().map_err(|e| JitError::Setup(e.to_string()))?;
    let isa = isa_builder
        .finish(settings::Flags::new(flag_builder))
        .map_err(|e| JitError::Setup(e.to_string()))?;

    let obj_builder =
        ObjectBuilder::new(isa, "ryo_routes", cranelift_module::default_libcall_names())
            .map_err(|e| JitError::Setup(e.to_string()))?;

    let mut module = ObjectModule::new(obj_builder);
    let pointer_type = module.target_config().pointer_type();
    let sig = abi::jit_fn_signature(pointer_type);

    // ── Phase 1: Pre-check & declare user functions ─────────────────
    let mut user_fn_ids: HashMap<String, cranelift_module::FuncId> = HashMap::new();
    for fn_decl in &funcs.funcs {
        if lowering::can_jit_block(&fn_decl.body) {
            let func_name = format!("ryo_fn_{}", fn_decl.name);
            let func_id = module.declare_function(&func_name, Linkage::Export, &sig)?;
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

    // ── Phase 3: Declare & define route handler bodies ───────────────
    let total_routes = routes.len();
    let mut compiled = Vec::new();

    for (i, route) in routes.iter().enumerate() {
        if !lowering::can_jit_block(&route.handler.body) {
            continue;
        }

        let symbol_name = format!("ryo_route_{i}");
        let func_id = module.declare_function(&symbol_name, Linkage::Export, &sig)?;

        match lowering::define_fn_body(
            &mut module,
            func_id,
            &route.handler.params,
            &route.handler.body,
            &user_fn_ids,
        ) {
            Ok(()) => {
                compiled.push(CompiledRoute {
                    route_index: i,
                    symbol_name,
                    span_start: route.handler.span.start,
                    span_end: route.handler.span.end,
                });
            }
            Err(JitError::Unsupported(_)) => continue,
            Err(e) => return Err(e),
        }
    }

    // ── Phase 4: Emit the object file ───────────────────────────────
    let product = module.finish();
    let object_bytes = product
        .emit()
        .map_err(|e| JitError::Codegen(e.to_string()))?;

    Ok(AotOutput {
        object_bytes,
        compiled,
        total_routes,
    })
}
