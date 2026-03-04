use std::{convert::Infallible, net::SocketAddr, rc::Rc, sync::Arc};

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
        exec::Executor,
        value::{Value, ValueKind},
        vm::Vm,
    },
    server::routes::Router,
};

pub async fn serve(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<crate::compiler::resolver::Resolver>,
    addr: SocketAddr,
) -> Result<(), Box<dyn std::error::Error>> {
    let listener = TcpListener::bind(addr).await?;
    println!("Listening on http://{}", addr);

    loop {
        let (stream, _) = listener.accept().await?;
        let io = TokioIo::new(stream);

        let program = program.clone();
        let router = router.clone();
        let resolver = resolver.clone();
        tokio::task::spawn(async move {
            let svc = service_fn(move |req: Request<Incoming>| {
                let program = program.clone();
                let router = router.clone();
                let resolver = resolver.clone();
                async move { Ok::<_, Infallible>(handle(program, router, resolver, req).await) }
            });

            // HTTP/1
            if let Err(err) = hyper::server::conn::http1::Builder::new()
                .serve_connection(io, svc)
                .await
            {
                eprintln!("conn error: {err}");
            }
        });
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
) -> Result<Value, String> {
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

    // Try to *compile* the handler to bytecode first (no side effects).
    // Only if compilation succeeds do we execute via the VM.
    // This avoids double-execution when the VM would fail at runtime
    // and the tree-walk executor would re-run the handler as a fallback.
    // We also check that ALL functions in the registry compile — otherwise
    // a VM-compiled handler that calls an uncompilable function (e.g. one
    // using stream/emit) would hit a runtime error with no fallback.
    let vm_compilable = crate::runtime::vm::compile_fn_expr(&route.handler).is_ok()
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

        vm_result.map_err(|e| e.to_string())
    } else {
        // Fallback: tree-walk executor (supports streams, emit, pipe, etc.)
        let mut exec = Executor::new(
            funcs,
            resolver.resolutions.clone(),
            resolver.call_resolutions.clone(),
        );

        for (k, v) in &path_params {
            exec.define_path_param(k, v);
        }

        exec.execute_fn(&route.handler).map_err(|e| e.to_string())
    }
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

async fn handle(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<crate::compiler::resolver::Resolver>,
    req: Request<Incoming>,
) -> Response<Full<Bytes>> {
    let method_h = req.method().clone();
    let path = req.uri().path().to_string();
    let query = req.uri().query().map(|q| q.to_string());

    match execute_route(program, router, resolver, path, method_h, query) {
        Ok(v) => normalize_value_to_http(v),
        Err(e) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Runtime error: {e}"),
        ),
    }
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
    let v_clone = v.clone();
    match v_clone.kind() {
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

        // DX: allow returning a string directly
        ValueKind::Str(s) => text_response(StatusCode::OK, s),

        // DX: allow returning objects/arrays directly
        ValueKind::Map(_) | ValueKind::List(_) => {
            // reuse builtin json serialization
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
        ValueKind::Bool(b) => text_response(StatusCode::OK, if b { "true" } else { "false" }),
        ValueKind::Number(n) => text_response(StatusCode::OK, &n.to_string()),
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
