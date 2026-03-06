use std::{
    cell::RefCell, collections::HashMap, convert::Infallible, net::SocketAddr, rc::Rc, sync::Arc,
};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{
    Request, Response,
    body::Incoming,
    http::{Method, StatusCode},
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use crate::{
    compiler::ast::Program,
    runtime::{
        self,
        event_bus::{EventBus, SharedExecutorState},
        exec::{Executor, PendingEvent},
        value::{Value, ValueKind},
        vm::Vm,
    },
    server::routes::Router,
};

// Thread-local cache for server state values. Since Value is !Send (uses Rc),
// each worker thread lazily evaluates state expressions on first use.
thread_local! {
    static SERVER_STATE: RefCell<Option<HashMap<String, Value>>> = RefCell::new(None);
    /// Thread-local VM reuse: keeps compiled fn_cache and route_cache alive
    /// across requests, eliminating per-request AST→bytecode compilation.
    static VM_CACHE: RefCell<Option<Vm>> = RefCell::new(None);
}

/// Pre-computed, immutable state shared across all requests (zero per-request alloc).
struct ServerContext {
    program: Arc<Program>,
    router: Arc<Router>,
    funcs: Arc<runtime::functions::FunctionRegistry>,
    resolutions: Arc<[Option<crate::runtime::exec::VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,
    has_state: bool,
    vm_compilable: bool,
    static_dirs: Vec<String>,
    middlewares: Vec<crate::compiler::ast::FnExpr>,
}

pub async fn serve(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<crate::compiler::resolver::Resolver>,
    addr: SocketAddr,
) -> Result<(), Box<dyn std::error::Error>> {
    println!("Listening on http://{}", addr);

    let funcs = runtime::functions::build_registry(&program);
    let (flat_res, flat_call) = resolver.build_flat_arrays();

    let has_state = !program.server.state.is_empty();
    let has_middlewares = !program.server.middlewares.is_empty();
    let vm_compilable = !has_state
        && !has_middlewares
        && program.module_bindings.is_empty()
        && crate::runtime::vm::compile_fn_expr_all_routes(&program.server.routes, &funcs);

    let static_dirs: Vec<String> = program
        .server
        .statics
        .iter()
        .map(|s| s.path.clone())
        .collect();
    let middlewares: Vec<crate::compiler::ast::FnExpr> = program
        .server
        .middlewares
        .iter()
        .map(|m| m.handler.clone())
        .collect();

    let ctx = Arc::new(ServerContext {
        program: program.clone(),
        router: router.clone(),
        funcs: funcs.clone(),
        resolutions: flat_res.clone(),
        call_resolutions: flat_call.clone(),
        has_state,
        vm_compilable,
        static_dirs,
        middlewares,
    });

    let shared = Arc::new(SharedExecutorState {
        funcs,
        resolutions: flat_res,
        call_resolutions: flat_call,
    });

    let event_bus = EventBus::start(shared);

    let listener = TcpListener::bind(addr).await?;

    let mut http = hyper::server::conn::http1::Builder::new();
    http.keep_alive(true).max_buf_size(64 * 1024);

    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                let _ = stream.set_nodelay(true);
                let io = TokioIo::new(stream);

                let ctx = ctx.clone();
                let event_bus = event_bus.clone();

                let svc = service_fn(move |req: Request<Incoming>| {
                    let ctx = ctx.clone();
                    let event_bus = event_bus.clone();
                    async move { Ok::<_, Infallible>(handle_fast(&ctx, event_bus, req).await) }
                });

                tokio::spawn(http.serve_connection(io, svc));
            }
            Err(e) => eprintln!("accept error: {e}"),
        }
    }
}
pub fn string_to_method(s: &str) -> Option<Method> {
    match s.to_uppercase().as_str() {
        "GET" => Some(Method::GET),
        "POST" => Some(Method::POST),
        "PUT" => Some(Method::PUT),
        "PATCH" => Some(Method::PATCH),
        "DELETE" => Some(Method::DELETE),
        "HEAD" => Some(Method::HEAD),
        "OPTIONS" => Some(Method::OPTIONS),
        _ => None,
    }
}
pub fn execute_route(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<crate::compiler::resolver::Resolver>,
    path: String,
    method_h: Method,
    query: Option<String>,
) -> Result<(Value, Vec<PendingEvent>), String> {
    let method = to_http_method(&method_h);
    let Some(method) = method else {
        return Err("Method not supported".into());
    };

    let route = router.find_exact(method, &path);
    let Some(route) = route else {
        return Err("Not Found".into());
    };

    let query_map = crate::server::query::parse_query(&query.unwrap_or("".into()));
    let path_params = crate::server::query::extract_path_params(&route.path, &path);

    let funcs = runtime::functions::build_registry(&program);
    let has_state = !program.server.state.is_empty();

    // If the program has no state and no module bindings, try the fast VM path
    let vm_compilable = !has_state
        && program.module_bindings.is_empty()
        && crate::runtime::vm::compile_fn_expr(&route.handler).is_ok()
        && funcs
            .funcs
            .iter()
            .all(|f| crate::runtime::vm::compile_fn_decl(f).is_ok());

    if vm_compilable {
        let mut vm = Vm::with_functions(funcs);
        let vm_req_arg = build_req_arg(&route, &method_h, &path, &query_map);

        for (k, v) in &path_params {
            vm.define_path_param(k, v);
        }

        let vm_result = if let Some(req_arg) = vm_req_arg {
            vm.execute_fn_expr_with_args(&route.handler, &[req_arg])
        } else {
            vm.execute_fn_expr(&route.handler)
        };

        // VM path: no async event support yet, return empty pending
        vm_result
            .map(|v| (v, Vec::new()))
            .map_err(|e| e.to_string())
    } else {
        // Fallback: tree-walk executor (supports streams, emit, pipe, events, etc.)
        let mut exec = Executor::new(
            funcs,
            resolver.resolutions.clone(),
            resolver.call_resolutions.clone(),
        );

        // Initialize module bindings (import math from "std/math" → math.sqrt())
        exec.define_module_bindings(&program.module_bindings);

        // Inject server state (lazily initialized per-thread)
        if has_state {
            let state = get_or_init_state(&program, &resolver)?;
            exec.inject_state(&state);
        }

        // Enable async events so emit queues rather than blocking
        exec.set_async_events(true);

        for (k, v) in &path_params {
            exec.define_path_param(k, v);
        }

        let result = exec.execute_fn(&route.handler).map_err(|e| e.to_string())?;
        let pending = exec.take_pending_events();
        Ok((result, pending))
    }
}

/// Get or lazily initialize server state for the current thread.
/// Each thread evaluates state expressions once and caches the result.
fn get_or_init_state(
    program: &Arc<Program>,
    resolver: &Arc<crate::compiler::resolver::Resolver>,
) -> Result<HashMap<String, Value>, String> {
    SERVER_STATE.with(|cell| {
        let cached = cell.borrow();
        if let Some(ref state) = *cached {
            return Ok(state.clone());
        }
        drop(cached); // release borrow before mutating

        // First call on this thread: evaluate state expressions
        let funcs = runtime::functions::build_registry(program);
        let mut init_exec = Executor::new(
            funcs,
            resolver.resolutions.clone(),
            resolver.call_resolutions.clone(),
        );
        init_exec.define_module_bindings(&program.module_bindings);

        let state = init_exec.evaluate_state(&program.server.state)?;
        *cell.borrow_mut() = Some(state.clone());
        Ok(state)
    })
}

fn build_req_arg(
    route: &crate::compiler::ast::RouteDecl,
    method_h: &Method,
    path: &str,
    query_map: &std::collections::HashMap<String, String>,
) -> Option<Value> {
    if route.handler.params.len() == 1 {
        let mut req = std::collections::HashMap::new();
        req.insert(Rc::<str>::from("method"), Value::str(method_h.as_str()));
        req.insert(Rc::<str>::from("path"), Value::str(path));

        let mut qmap = std::collections::HashMap::new();
        for (k, v) in query_map {
            qmap.insert(Rc::<str>::from(k.as_str()), Value::str(v.as_str()));
        }
        req.insert(Rc::<str>::from("query"), Value::map(qmap));
        Some(Value::map(req))
    } else {
        None
    }
}

async fn handle_fast(
    ctx: &ServerContext,
    event_bus: EventBus,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    let method_h = req.method().clone();
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(|q| q.to_string());

    // Static file serving: check if the path starts with any static dir prefix
    if !ctx.static_dirs.is_empty() {
        if let Some(resp) = try_serve_static(&ctx.static_dirs, &path) {
            return resp;
        }
    }

    match execute_route_fast(ctx, path, method_h, query) {
        Ok((v, pending_events)) => {
            if !pending_events.is_empty() {
                event_bus.emit_all(pending_events);
            }
            normalize_value_to_http(v)
        }
        Err(e) if e == "Not Found" => text_response(StatusCode::NOT_FOUND, "Not Found"),
        Err(e) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Runtime error: {e}"),
        ),
    }
}

/// Hot path: uses pre-computed ServerContext (zero build_registry / HashMap clone per request).
fn execute_route_fast(
    ctx: &ServerContext,
    path: String,
    method_h: Method,
    query: Option<String>,
) -> Result<(Value, Vec<PendingEvent>), String> {
    let method = to_http_method(&method_h);
    let Some(method) = method else {
        return Err("Method not supported".into());
    };

    let route = ctx.router.find_exact(method, &path);
    let Some(route) = route else {
        return Err("Not Found".into());
    };

    let query_map = crate::server::query::parse_query(&query.unwrap_or("".into()));
    let path_params = crate::server::query::extract_path_params(&route.path, &path);

    // Run middlewares (tree-walk only, skip VM fast path when middlewares present)
    if !ctx.middlewares.is_empty() {
        let mut exec = Executor::new_fast(
            ctx.funcs.clone(),
            ctx.resolutions.clone(),
            ctx.call_resolutions.clone(),
        );
        exec.define_module_bindings(&ctx.program.module_bindings);
        if ctx.has_state {
            let state = get_or_init_state_fast(ctx)?;
            exec.inject_state(&state);
        }
        exec.set_async_events(true);

        let req_val = build_req_value(&method_h, &path, &query_map);

        // Execute each middleware with (req). If it returns non-null, short-circuit.
        for mw in &ctx.middlewares {
            let mw_result = exec
                .execute_fn_with_args(mw, &[req_val.clone()])
                .map_err(|e| e.to_string())?;
            if !mw_result.is_null() {
                let pending = exec.take_pending_events();
                return Ok((mw_result, pending));
            }
        }

        // Middlewares passed — execute route handler
        for (k, v) in &path_params {
            exec.define_path_param(k, v);
        }

        let req_arg: Option<Value> = if route.handler.params.len() == 1 {
            Some(req_val)
        } else {
            None
        };

        let result = if let Some(req_arg) = req_arg {
            exec.execute_fn_with_args(&route.handler, &[req_arg])
        } else {
            exec.execute_fn(&route.handler)
        }
        .map_err(|e| e.to_string())?;

        let pending = exec.take_pending_events();
        return Ok((result, pending));
    }

    if ctx.vm_compilable {
        let vm_req_arg = build_req_arg(&route, &method_h, &path, &query_map);

        let vm_result = VM_CACHE.with(|cell| {
            let mut opt = cell.borrow_mut();
            let vm = opt.get_or_insert_with(|| Vm::with_functions(ctx.funcs.clone()));
            vm.reset_for_request();

            for (k, v) in &path_params {
                vm.define_path_param(k, v);
            }

            if let Some(req_arg) = vm_req_arg {
                vm.execute_fn_expr_with_args(&route.handler, &[req_arg])
            } else {
                vm.execute_fn_expr(&route.handler)
            }
        });

        vm_result
            .map(|v| (v, Vec::new()))
            .map_err(|e| e.to_string())
    } else {
        let mut exec = Executor::new_fast(
            ctx.funcs.clone(),
            ctx.resolutions.clone(),
            ctx.call_resolutions.clone(),
        );

        exec.define_module_bindings(&ctx.program.module_bindings);

        if ctx.has_state {
            let state = get_or_init_state_fast(ctx)?;
            exec.inject_state(&state);
        }

        exec.set_async_events(true);

        for (k, v) in &path_params {
            exec.define_path_param(k, v);
        }

        let result = exec.execute_fn(&route.handler).map_err(|e| e.to_string())?;
        let pending = exec.take_pending_events();
        Ok((result, pending))
    }
}

/// Fast state init using pre-computed arrays from ServerContext.
fn get_or_init_state_fast(ctx: &ServerContext) -> Result<HashMap<String, Value>, String> {
    SERVER_STATE.with(|cell| {
        let cached = cell.borrow();
        if let Some(ref state) = *cached {
            return Ok(state.clone());
        }
        drop(cached);

        let mut init_exec = Executor::new_fast(
            ctx.funcs.clone(),
            ctx.resolutions.clone(),
            ctx.call_resolutions.clone(),
        );
        init_exec.define_module_bindings(&ctx.program.module_bindings);

        let state = init_exec.evaluate_state(&ctx.program.server.state)?;
        *cell.borrow_mut() = Some(state.clone());
        Ok(state)
    })
}

/// Try to serve a static file if the request path matches any static dir.
/// `static "/public"` means requests to `/public/foo.js` serve `./public/foo.js`.
fn try_serve_static(static_dirs: &[String], req_path: &str) -> Option<Response<Full<Bytes>>> {
    for dir in static_dirs {
        let prefix = if dir.starts_with('/') {
            dir.as_str()
        } else {
            return None;
        };
        if req_path.starts_with(prefix)
            && (req_path.len() == prefix.len()
                || req_path.as_bytes().get(prefix.len()) == Some(&b'/'))
        {
            // Map URL path to filesystem path (strip leading /)
            let fs_path = &req_path[1..]; // "/public/foo.js" → "public/foo.js"

            // Prevent path traversal
            if fs_path.contains("..") {
                return Some(text_response(StatusCode::FORBIDDEN, "Forbidden"));
            }

            let path = std::path::Path::new(fs_path);
            if path.is_file() {
                match std::fs::read(path) {
                    Ok(contents) => {
                        let mime = guess_content_type(fs_path);
                        let resp = Response::builder()
                            .status(StatusCode::OK)
                            .header("content-type", mime)
                            .body(Full::new(Bytes::from(contents)))
                            .unwrap();
                        return Some(resp);
                    }
                    Err(_) => return Some(text_response(StatusCode::NOT_FOUND, "Not Found")),
                }
            }
            // Path matches prefix but file not found — don't match other dirs
            return Some(text_response(StatusCode::NOT_FOUND, "Not Found"));
        }
    }
    None
}

fn guess_content_type(path: &str) -> &'static str {
    if let Some(ext) = path.rsplit('.').next() {
        match ext {
            "html" | "htm" => "text/html; charset=utf-8",
            "css" => "text/css; charset=utf-8",
            "js" | "mjs" => "application/javascript; charset=utf-8",
            "json" => "application/json; charset=utf-8",
            "png" => "image/png",
            "jpg" | "jpeg" => "image/jpeg",
            "gif" => "image/gif",
            "svg" => "image/svg+xml",
            "ico" => "image/x-icon",
            "woff" => "font/woff",
            "woff2" => "font/woff2",
            "ttf" => "font/ttf",
            "txt" => "text/plain; charset=utf-8",
            "xml" => "application/xml; charset=utf-8",
            "pdf" => "application/pdf",
            "wasm" => "application/wasm",
            _ => "application/octet-stream",
        }
    } else {
        "application/octet-stream"
    }
}

/// Build a request Value map (used by middlewares and route handlers).
fn build_req_value(
    method_h: &Method,
    path: &str,
    query_map: &std::collections::HashMap<String, String>,
) -> Value {
    let mut req = std::collections::HashMap::new();
    req.insert(Rc::<str>::from("method"), Value::str(method_h.as_str()));
    req.insert(Rc::<str>::from("path"), Value::str(path));

    let mut qmap = std::collections::HashMap::new();
    for (k, v) in query_map {
        qmap.insert(Rc::<str>::from(k.as_str()), Value::str(v.as_str()));
    }
    req.insert(Rc::<str>::from("query"), Value::map(qmap));
    Value::map(req)
}

fn to_http_method(m: &Method) -> Option<crate::compiler::ast::HttpMethod> {
    use crate::compiler::ast::HttpMethod as H;
    match *m {
        Method::GET => Some(H::Get),
        Method::POST => Some(H::Post),
        Method::PUT => Some(H::Put),
        Method::PATCH => Some(H::Patch),
        Method::DELETE => Some(H::Delete),
        Method::HEAD => Some(H::Head),
        Method::OPTIONS => Some(H::Options),
        _ => None,
    }
}

fn normalize_value_to_http(v: Value) -> Response<Full<Bytes>> {
    // Inspect kind first, then drop the borrow before arms that need ownership.
    let kind = v.kind();
    match kind {
        ValueKind::Response(r) => {
            if r.content_type.as_str() == "application/json" {
                json_body(StatusCode::OK, &r.body)
            } else {
                text_response(StatusCode::OK, &r.body)
            }
        }

        ValueKind::Null => Response::builder()
            .status(StatusCode::NO_CONTENT) // 204
            .body(Full::new(Bytes::new()))
            .unwrap(),

        ValueKind::Str(s) => text_response(StatusCode::OK, s),

        ValueKind::Bool(b) => text_response(StatusCode::OK, if b { "true" } else { "false" }),
        ValueKind::Number(n) => text_response(StatusCode::OK, &n.to_string()),

        ValueKind::Html(body) => html_response(StatusCode::OK, body),

        // Arms that need ownership of v: drop the borrow first.
        ValueKind::Map(_) | ValueKind::List(_) | ValueKind::StructInstance(_) => {
            drop(kind);
            serialize_json_response(v)
        }

        ValueKind::Stream(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return a stream as HTTP response",
        ),
        ValueKind::Lambda(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return a lambda as HTTP response",
        ),
        ValueKind::LazyStream(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return a lazy stream as HTTP response",
        ),
        ValueKind::Module(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return a module as HTTP response",
        ),
        ValueKind::Resource(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return a resource as HTTP response",
        ),
    }
}

fn serialize_json_response(v: Value) -> Response<Full<Bytes>> {
    match crate::runtime::builtins::call_builtin("json", &[v]) {
        Some(Ok(resp)) => {
            if let Some(r) = resp.as_response() {
                json_body(StatusCode::OK, &r.body)
            } else {
                text_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "Failed to serialize JSON",
                )
            }
        }
        Some(Err(e)) => text_response(StatusCode::INTERNAL_SERVER_ERROR, &e),
        _ => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Failed to serialize JSON",
        ),
    }
}

fn text_response(status: StatusCode, body: &str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap()
}

fn json_body(status: StatusCode, body: &str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap()
}

fn html_response(status: StatusCode, body: &str) -> Response<Full<Bytes>> {
    Response::builder()
        .status(status)
        .header("content-type", "text/html; charset=utf-8")
        .body(Full::new(Bytes::from(body.to_string())))
        .unwrap()
}
