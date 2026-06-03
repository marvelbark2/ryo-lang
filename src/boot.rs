//! C ABI boot entry point for `ryo build` output binaries.

use std::collections::HashMap;
use std::ffi::c_int;
use std::net::SocketAddr;
use std::sync::Arc;

use ryo_compiler::{lexer, loader, optimize, parser, resolver};
use ryo_jit::{JitCache, JitContext};
use ryo_server::{http as http_server, routes};

/// C-compatible route entry passed from the generated entry stub.
#[repr(C)]
pub struct AotRouteEntry {
    pub span_start: usize,
    pub span_end: usize,
    pub fn_ptr: unsafe extern "C" fn(*mut JitContext, *const u64, u32) -> u64,
}

/// Boot a Ryo server from embedded source and AOT-compiled route handlers.
///
/// # Safety
/// All pointer/length pairs must be valid. Called from the generated C `main()`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ryo_boot(
    source_ptr: *const u8,
    source_len: usize,
    imports_ptr: *const u8,
    imports_len: usize,
    prebuilt_ptr: *const u8,
    prebuilt_len: usize,
    port: u16,
    verbose: c_int,
    routes_ptr: *const AotRouteEntry,
    routes_count: usize,
) -> i32 {
    let source = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(source_ptr, source_len))
    };

    let imports_json = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(imports_ptr, imports_len))
    };

    let prebuilt_json = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(prebuilt_ptr, prebuilt_len))
    };

    let prebuilt_responses: Vec<http_server::PrebuiltResponseSpec> = if prebuilt_json.is_empty() {
        Vec::new()
    } else {
        match serde_json::from_str(prebuilt_json) {
            Ok(responses) => responses,
            Err(err) => {
                eprintln!("Boot prebuilt response error: {err}");
                return 1;
            }
        }
    };

    let mut route_fns = HashMap::new();
    if routes_count > 0 {
        let entries = unsafe { std::slice::from_raw_parts(routes_ptr, routes_count) };
        for entry in entries {
            route_fns.insert((entry.span_start, entry.span_end), entry.fn_ptr);
        }
    }

    let tokens = match lexer::lex_all(source) {
        Ok(tokens) => tokens,
        Err(err) => {
            eprintln!("Boot lex error: {}", err.message);
            return 1;
        }
    };

    let mut parser = parser::Parser::new(tokens);
    let mut program = match parser.parse_program() {
        Ok(program) => program,
        Err(err) => {
            eprintln!("Boot parse error: {}", err.message);
            return 1;
        }
    };

    let mut module_loader = loader::ModuleLoader::new();
    module_loader.set_next_expr_id(parser.next_expr_id());

    if !imports_json.is_empty()
        && imports_json != "{}"
        && let Err(err) = module_loader.load_from_json(imports_json, &mut program)
    {
        eprintln!("Boot import error: {err}");
        return 1;
    }

    let mut resolver = resolver::Resolver::new();
    if let Err(err) = resolver.resolve(&mut program) {
        eprintln!("Boot resolve error: {}", err.message);
        return 1;
    }

    optimize::optimize_program(&mut program);

    // Phase 2 of the DB plan: hand the dense ExprId.0 → query_id table over
    // to the runtime once. Every `Executor` constructor reads from this
    // global to populate its own `query_resolutions`, so the runtime
    // dispatcher can route literal-SQL `database.X(...)` calls through the
    // compiled PG cache. Programs without any compiled SQL still install
    // an empty array — `query_id_for_call` returns `None` and dispatch
    // stays on the generic path.
    {
        let (flat_res, _flat_call) = resolver.build_flat_arrays();
        let query_arr = program.query_registry.build_dense_resolutions(flat_res.len());
        ryo_runtime::exec::install_global_query_resolutions(query_arr);
    }

    let jit_cache = if route_fns.is_empty() {
        None
    } else {
        Some(JitCache::from_aot(route_fns))
    };

    let program = Arc::new(program);
    let resolver = Arc::new(resolver);
    let router = Arc::new(routes::Router::compile(&program));
    let addr = SocketAddr::from(([0, 0, 0, 0], port));

    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to create tokio runtime");

    let mut options = http_server::ServeOptions::for_cli(verbose != 0, false);
    options.prebuilt_responses = prebuilt_responses;

    let result = runtime.block_on(async {
        http_server::serve(program, router, resolver, addr, true, jit_cache, options).await
    });

    match result {
        Ok(()) => 0,
        Err(err) => {
            eprintln!("server error: {err}");
            1
        }
    }
}
