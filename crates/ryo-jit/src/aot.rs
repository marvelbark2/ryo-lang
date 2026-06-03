//! AOT (Ahead-of-Time) compiler for Ryo route handlers.
//!
//! Uses Cranelift's `ObjectModule` to compile route handlers into a
//! relocatable object file (`.o`) instead of JIT memory. The resulting
//! object bytes are linked with `libryo.a` and a generated C
//! entry stub to produce a standalone native binary.

use std::collections::{HashMap, HashSet};

use cranelift_codegen::settings::{self, Configurable};
use cranelift_module::{Linkage, Module};
use cranelift_object::{ObjectBuilder, ObjectModule};

use ryo_compiler::ast::{Block, Param, RouteDecl};
use ryo_value::functions::FunctionRegistry;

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
pub fn compile(
    routes: &[RouteDecl],
    funcs: &FunctionRegistry,
    query_registry: Option<&ryo_compiler::query_registry::QueryRegistry>,
) -> Result<AotOutput, JitError> {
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
    let mut memo_fn_indices: HashMap<String, usize> = HashMap::new();
    for (i, fn_decl) in funcs.funcs.iter().enumerate() {
        if !funcs.jit_blocked.contains(&i) && lowering::can_jit_block(&fn_decl.body) {
            let func_name = format!("ryo_fn_{}", fn_decl.name);
            let func_id = module.declare_function(&func_name, Linkage::Export, &sig)?;
            user_fn_ids.insert(fn_decl.name.clone(), func_id);
            if fn_decl.memo {
                memo_fn_indices.insert(fn_decl.name.clone(), i);
            }
        }
    }

    // Build map of small non-memo user functions eligible for inlining.
    let mut inlinable_fns: HashMap<String, (Vec<Param>, Block)> = HashMap::new();
    for fn_decl in &funcs.funcs {
        if !fn_decl.memo && user_fn_ids.contains_key(&fn_decl.name) && fn_decl.body.stmts.len() <= 8
        {
            inlinable_fns.insert(
                fn_decl.name.clone(),
                (fn_decl.params.clone(), fn_decl.body.clone()),
            );
        }
    }

    // ── Phase 2: Define user function bodies ────────────────────────
    let empty_arities: HashMap<String, usize> = HashMap::new();
    let empty_numeric: HashSet<String> = HashSet::new();
    let mut parallel_groups = Vec::new();
    let mut compiled_queries = Vec::new();
    let mut failed_fns = Vec::new();
    for fn_decl in &funcs.funcs {
        if let Some(&func_id) = user_fn_ids.get(&fn_decl.name) {
            match lowering::define_fn_body(
                &mut module,
                func_id,
                &fn_decl.params,
                &fn_decl.body,
                &user_fn_ids,
                &empty_arities,
                &memo_fn_indices,
                &inlinable_fns,
                false, // AOT: generic signature for exported symbols
                &empty_numeric,
                false,
                &mut parallel_groups,
                &mut compiled_queries,
                false, // AOT keeps the blocking DB path (no server resume loop)
                &funcs.struct_defs,
                query_registry,
            ) {
                Ok(()) => {}
                Err(JitError::Unsupported(_)) => {
                    failed_fns.push(fn_decl.name.clone());
                }
                Err(e) => return Err(e),
            }
        }
    }
    for name in &failed_fns {
        user_fn_ids.remove(name);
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
            &empty_arities,
            &memo_fn_indices,
            &inlinable_fns,
            false, // AOT: generic signature for exported symbols
            &empty_numeric,
            false,
            &mut parallel_groups,
            &mut compiled_queries,
            false, // AOT keeps the blocking DB path (no server resume loop)
            &funcs.struct_defs,
            query_registry,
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
    #[cfg_attr(not(target_os = "macos"), allow(unused_mut))]
    let mut product = module.finish();

    // Stamp the platform into the Mach-O object so the linker knows the
    // target OS.  Without this, `ld` warns: "no platform load command found".
    #[cfg(target_os = "macos")]
    {
        let (major, minor) = macos_version();
        let mut bv = object::write::MachOBuildVersion::default();
        bv.platform = object::macho::PLATFORM_MACOS;
        bv.minos = (major << 16) | (minor << 8);
        product.object.set_macho_build_version(bv);
    }

    let object_bytes = product
        .emit()
        .map_err(|e| JitError::Codegen(e.to_string()))?;

    Ok(AotOutput {
        object_bytes,
        compiled,
        total_routes,
    })
}

/// Return the macOS (major, minor) version for embedding in object files.
/// Prefers the SDK version to match what `cc` uses for bundled C code.
/// Falls back to (14, 0) if detection fails.
#[cfg(target_os = "macos")]
fn macos_version() -> (u32, u32) {
    if let Ok(v) = std::env::var("MACOSX_DEPLOYMENT_TARGET") {
        let parts: Vec<&str> = v.split('.').collect();
        if let (Some(Ok(maj)), Some(Ok(min))) = (
            parts.first().map(|s| s.parse::<u32>()),
            parts.get(1).map(|s| s.parse::<u32>()),
        ) {
            return (maj, min);
        }
    }
    if let Ok(out) = std::process::Command::new("xcrun")
        .args(["--show-sdk-version"])
        .output()
    {
        let ver = String::from_utf8_lossy(&out.stdout);
        let parts: Vec<&str> = ver.trim().split('.').collect();
        if let (Some(Ok(maj)), Some(Ok(min))) = (
            parts.first().map(|s| s.parse::<u32>()),
            parts.get(1).map(|s| s.parse::<u32>()),
        ) {
            return (maj, min);
        }
    }
    (14, 0)
}
