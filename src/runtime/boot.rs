//! Runtime boot entry point for AOT-compiled Ryo binaries.
//!
//! The generated C `main()` embeds the `.ryo` source and AOT route
//! function pointers, then calls `ryo_boot()` which parses the source,
//! constructs the server, and starts listening.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::compiler::{lexer, loader, parser, resolver};
use crate::server::{routes, server as http_server};

use super::jit::JitCache;

/// C-compatible route entry passed from the generated entry stub.
#[repr(C)]
pub struct AotRouteEntry {
    pub span_start: usize,
    pub span_end: usize,
    pub fn_ptr: unsafe extern "C" fn(*mut super::jit::JitContext, *const u64, u32) -> u64,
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
    port: u16,
    routes_ptr: *const AotRouteEntry,
    routes_count: usize,
) -> i32 {
    // Reconstruct source string from embedded bytes.
    let source = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(source_ptr, source_len))
    };

    // Reconstruct imports JSON (may be empty "{}").
    let imports_json = unsafe {
        std::str::from_utf8_unchecked(std::slice::from_raw_parts(imports_ptr, imports_len))
    };

    // Collect AOT route entries into a HashMap for JitCache construction.
    let mut route_fns = HashMap::new();
    if routes_count > 0 {
        let entries = unsafe { std::slice::from_raw_parts(routes_ptr, routes_count) };
        for entry in entries {
            route_fns.insert((entry.span_start, entry.span_end), entry.fn_ptr);
        }
    }

    // Parse + resolve the program.
    let tokens = match lexer::lex_all(source) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("Boot lex error: {}", e.message);
            return 1;
        }
    };

    let mut p = parser::Parser::new(tokens);
    let mut program = match p.parse_program() {
        Ok(p) => p,
        Err(e) => {
            eprintln!("Boot parse error: {}", e.message);
            return 1;
        }
    };

    // Resolve embedded imports.
    let mut module_loader = loader::ModuleLoader::new();
    module_loader.set_next_expr_id(p.next_expr_id());

    // Parse the imports JSON: { "path": "source_text", ... }
    // and load each imported module.
    if !imports_json.is_empty()
        && imports_json != "{}"
        && let Err(e) = module_loader.load_from_json(imports_json, &mut program)
    {
        eprintln!("Boot import error: {e}");
        return 1;
    }

    let mut res = resolver::Resolver::new();
    if let Err(e) = res.resolve(&mut program) {
        eprintln!("Boot resolve error: {}", e.message);
        return 1;
    }

    // Build JitCache from AOT function pointers.
    let jit_cache = if route_fns.is_empty() {
        None
    } else {
        Some(JitCache::from_aot(route_fns))
    };

    let program = Arc::new(program);
    let resolver = Arc::new(res);
    let router = Arc::new(routes::Router::compile(&program));
    let addr = SocketAddr::from(([0, 0, 0, 0], port));

    // Build a multi-threaded tokio runtime so WS connections (spawned with
    // tokio::spawn) distribute across CPU cores.  HTTP handling stays on the
    // main thread via LocalSet + spawn_local.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .expect("failed to create tokio runtime");

    let result = rt.block_on(async {
        http_server::serve(
            program,
            router,
            resolver,
            addr,
            true,
            jit_cache,
            http_server::ServeOptions::default(),
        )
        .await
    });

    match result {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("server error: {e}");
            1
        }
    }
}
