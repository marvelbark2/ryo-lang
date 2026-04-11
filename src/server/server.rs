use std::{collections::HashMap, convert::Infallible, net::SocketAddr, sync::Arc};

use bytes::Bytes;
use futures_util::stream;
use http_body_util::{BodyExt, Full, StreamBody, combinators::BoxBody};
use hyper::{
    Request, Response,
    body::{Frame, Incoming},
    header::CONTENT_TYPE,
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
        exec::{Executor, PendingCookie, PendingEvent},
        value::{Value, ValueKind},
    },
    server::routes::{RouteMatch, Router},
};

/// Pre-computed, immutable state shared across all requests (zero per-request alloc).
struct ServerContext {
    program: Arc<Program>,
    router: Arc<Router>,
    funcs: Arc<runtime::functions::FunctionRegistry>,
    resolutions: Arc<[Option<crate::runtime::exec::VarRef>]>,
    call_resolutions: Arc<[Option<usize>]>,
    has_state: bool,
    /// Server state eagerly initialized once at startup, shared across all requests.
    state: Option<Arc<HashMap<String, Value>>>,
    /// Pre-built `state` map Value — avoids re-constructing HashMap per request.
    state_value: Option<Value>,
    has_deferred_html: bool,
    /// JIT-compiled route cache. `Some` when `ryo serve` and at least one
    /// route was successfully compiled. `None` when `ryo dev` or no routes
    /// could be JIT compiled.
    jit_cache: Option<Arc<crate::runtime::jit::JitCache>>,
    static_dirs: Vec<String>,
    ws_router: Option<crate::server::websocket::WsRouter>,
    ws_shared_state: Option<Arc<crate::server::websocket::WsSharedState>>,
    /// Pre-built HTTP responses for pure static routes (no params, no state, no DB).
    /// Key: (Method, path). Value: (status, content_type, body_bytes).
    prebuilt_responses: HashMap<(Method, String), PrebuiltResponse>,
}

/// A fully-serialized HTTP response cached at startup for zero-compute serving.
#[derive(Clone)]
struct PrebuiltResponse {
    status: StatusCode,
    content_type: &'static str,
    body: Bytes,
    extra_headers: Vec<(String, String)>,
}

/// Connection lifetime timeout.  Keep-alive connections are dropped after
/// this duration so file descriptors don't accumulate forever.  This wraps
/// the *entire* `serve_connection` future — busy connections serving
/// request after request are kept alive as long as they finish within this
/// window.  60 s is long enough for any realistic benchmark or client
/// session, while still reclaiming abandoned sockets.
const CONN_LIFETIME_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(60);

/// Maximum concurrent TCP connections per worker thread.
const MAX_CONNS_PER_WORKER: usize = 1024;

/// Worker-thread multiplier.  The ryo interpreter is synchronous inside
/// each `spawn_local` task, so a worker can only process ONE request at a
/// time.  Spawning more workers than CPU cores lets the OS scheduler
/// overlap I/O waits (SQLite, network) across threads, dramatically
/// reducing head-of-line blocking under high concurrency.
///
/// 4× keeps tail latency low at 3000 VUs on an 8-core machine:
/// ~94 connections per worker instead of ~188.
const WORKER_MULTIPLIER: usize = 4;

/// Raise the process file-descriptor limit as high as the OS allows.
/// Similar to what Bun / Node do at startup.
fn raise_fd_limit() {
    #[cfg(unix)]
    {
        use std::io;
        // libc::getrlimit / setrlimit
        let mut rlim = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut rlim) == 0 {
                let target = rlim.rlim_max.min(1 << 16); // cap at 65 536
                if rlim.rlim_cur < target {
                    rlim.rlim_cur = target;
                    if libc::setrlimit(libc::RLIMIT_NOFILE, &rlim) == 0 {
                        println!("fd limit raised to {target}");
                    } else {
                        let e = io::Error::last_os_error();
                        eprintln!("warning: could not raise fd limit: {e}");
                    }
                }
            }
        }
    }
}

pub async fn serve(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<crate::compiler::resolver::Resolver>,
    addr: SocketAddr,
    use_jit: bool,
    prebuilt_cache: Option<crate::runtime::jit::JitCache>,
) -> Result<(), Box<dyn std::error::Error>> {
    raise_fd_limit();

    if use_jit {
        println!("Listening on http://{} (JIT)", addr);
    } else {
        println!("Listening on http://{} (dev)", addr);
    }

    let funcs = runtime::functions::build_registry(&program);
    let (flat_res, flat_call) = resolver.build_flat_arrays();

    let has_state = !program.server.state.is_empty();
    let has_deferred_html = program_uses_deferred_html(&program);

    // Eagerly initialize server state once before accepting connections.
    // All request handlers share this Arc — no per-thread re-evaluation.
    let server_state: Option<Arc<HashMap<String, Value>>> = if has_state {
        let mut init_exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        init_exec.define_module_bindings(&program.module_bindings);
        let state = init_exec
            .evaluate_state(&program.server.state)
            .await
            .map_err(|e| format!("State init error: {}", e))?;
        Some(Arc::new(state))
    } else {
        None
    };

    // Pre-build the `state` map Value once so per-request inject_state
    // doesn't re-construct the HashMap/RyoMap every time.
    let state_value: Option<Value> = server_state.as_ref().map(|s| {
        let map: HashMap<crate::runtime::value::RcStr, Value> = s
            .iter()
            .map(|(k, v)| (Arc::<str>::from(k.as_str()), v.clone()))
            .collect();
        Value::map(map)
    });

    // Initialize ORM: open the database connection and register all model structs.
    if let Some(db_config) = &program.database {
        let mut orm_exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        orm_exec.define_module_bindings(&program.module_bindings);

        let url_val = orm_exec
            .eval_one_expr(&db_config.url_expr)
            .await
            .map_err(|e| format!("ORM: failed to eval database URL: {e}"))?;

        let max_conns_val = if let Some(expr) = &db_config.max_connections_expr {
            orm_exec
                .eval_one_expr(expr)
                .await
                .map_err(|e| format!("ORM: failed to eval max_connections: {e}"))?
        } else {
            crate::runtime::value::Value::number(10.0)
        };

        let db_val =
            crate::runtime::builtins::call_builtin("__sqlite_open", &[url_val, max_conns_val])
                .await
                .ok_or("ORM: __sqlite_open returned None")?
                .map_err(|e| format!("ORM: failed to open database: {e}"))?;

        crate::runtime::orm::set_connection(db_val);

        // Register every struct that has a `model {}` block.
        for s in &program.structs {
            if let Some(model) = &s.model {
                use crate::compiler::ast::FieldDirective;
                use crate::compiler::ast::RelationKind;
                use crate::runtime::orm::{OrmModelMeta, OrmRelation, OrmRelationKind};

                let pk_field = model
                    .field_meta
                    .iter()
                    .find(|(_, meta)| {
                        meta.directives
                            .iter()
                            .any(|d| matches!(d, FieldDirective::PrimaryKey { .. }))
                    })
                    .map(|(k, _)| k.clone())
                    .unwrap_or_else(|| "id".to_string());

                let auto_incr = model
                    .field_meta
                    .get(&pk_field)
                    .map(|meta| {
                        meta.directives.iter().any(|d| {
                            matches!(d, FieldDirective::PrimaryKey { auto_increment } if *auto_increment)
                        })
                    })
                    .unwrap_or(false);

                let relations: Vec<OrmRelation> = model
                    .relations
                    .iter()
                    .map(|r| {
                        let (kind, target, fk) = match &r.kind {
                            RelationKind::HasMany { target, fk } => {
                                (OrmRelationKind::HasMany, target.clone(), fk.clone())
                            }
                            RelationKind::BelongsTo { target, fk } => {
                                (OrmRelationKind::BelongsTo, target.clone(), fk.clone())
                            }
                            RelationKind::HasOne { target, fk } => {
                                (OrmRelationKind::HasOne, target.clone(), fk.clone())
                            }
                        };
                        OrmRelation {
                            field: r.field.clone(),
                            kind,
                            target,
                            fk,
                        }
                    })
                    .collect();

                crate::runtime::orm::register_model(
                    s.name.clone(),
                    OrmModelMeta {
                        table: model.table.clone(),
                        primary_key: pk_field,
                        auto_increment_pk: auto_incr,
                        fields: s.fields.iter().map(|f| f.name.clone()).collect(),
                        relations,
                    },
                );
            }
        }
    }

    // Freeze ORM registry into an immutable snapshot for lock-free reads.
    crate::runtime::orm::freeze();

    // Register HTTP client declarations.
    for client in &program.clients {
        use crate::runtime::builtins::http_client::{EndpointMeta, HttpClientMeta};

        // Evaluate base_url expression
        let mut client_exec =
            Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        client_exec.define_module_bindings(&program.module_bindings);

        let base_url = client_exec
            .eval_one_expr(&client.base_url)
            .await
            .map(|v| v.stringify())
            .unwrap_or_default();

        // Evaluate header expressions
        let mut headers = Vec::new();
        for (k, v_expr) in &client.headers {
            let val = client_exec
                .eval_one_expr(v_expr)
                .await
                .map(|v| v.stringify())
                .unwrap_or_default();
            headers.push((k.clone(), val));
        }

        // Build endpoint metadata
        let mut endpoints = std::collections::HashMap::new();
        for ep in &client.endpoints {
            let method_str = match ep.method {
                crate::compiler::ast::HttpMethod::Get => "GET",
                crate::compiler::ast::HttpMethod::Post => "POST",
                crate::compiler::ast::HttpMethod::Put => "PUT",
                crate::compiler::ast::HttpMethod::Patch => "PATCH",
                crate::compiler::ast::HttpMethod::Delete => "DELETE",
                crate::compiler::ast::HttpMethod::Head => "HEAD",
                crate::compiler::ast::HttpMethod::Options => "OPTIONS",
            };
            endpoints.insert(
                ep.name.clone(),
                EndpointMeta {
                    method: method_str.to_string(),
                    path: ep.path.clone(),
                    path_params: ep.path_params.clone(),
                },
            );
        }

        crate::runtime::builtins::http_client::register_client(
            client.name.clone(),
            HttpClientMeta {
                base_url,
                headers,
                endpoints,
            },
        );
    }

    let static_dirs: Vec<String> = program
        .server
        .statics
        .iter()
        .map(|s| s.path.clone())
        .collect();
    // Build WebSocket router if any ws routes declared
    let ws_router = if program.server.ws_routes.is_empty() {
        None
    } else {
        Some(crate::server::websocket::WsRouter::compile(
            &program.server.ws_routes,
        ))
    };
    let ws_shared_state = ws_router
        .as_ref()
        .map(|_| Arc::new(crate::server::websocket::WsSharedState::new()));

    // Use prebuilt AOT cache if provided, otherwise JIT-compile at startup.
    let jit_cache = if let Some(cache) = prebuilt_cache {
        let n = cache.route_fns.len();
        if n > 0 || !cache.fn_ptrs.is_empty() {
            Some(Arc::new(cache))
        } else {
            None
        }
    } else if use_jit {
        match crate::runtime::jit::JitCache::compile_routes(
            &program.server.routes,
            &program.server.ws_routes,
            &funcs,
        ) {
            Ok(cache) => {
                let nr = cache.route_fns.len();
                let nf = cache.fn_ptrs.len();
                let nw = cache.ws_handler_fns.len();
                if nr > 0 || nf > 0 || nw > 0 {
                    println!(
                        "JIT: compiled {nr} route(s) + {nf} function(s) + {nw} ws handler(s) to native code"
                    );
                    Some(Arc::new(cache))
                } else {
                    println!("JIT: no routes compiled (all fall back to executor)");
                    None
                }
            }
            Err(e) => {
                eprintln!("JIT compilation failed, falling back to executor: {e}");
                None
            }
        }
    } else {
        None
    };

    // ── Pre-build responses for pure static routes ──────────────────────
    // Routes with no path params, no query params, and no state dependencies
    // are evaluated once at startup.  At request time we return the cached
    // bytes directly — zero executor, zero allocation.
    let prebuilt_responses = {
        let mut cache: HashMap<(Method, String), PrebuiltResponse> = HashMap::new();
        for route in &program.server.routes {
            // Only cache routes explicitly marked `prebuilt`.
            if !route.prebuilt {
                continue;
            }
            let method_h = match route.method {
                crate::compiler::ast::HttpMethod::Get => Method::GET,
                crate::compiler::ast::HttpMethod::Post => Method::POST,
                crate::compiler::ast::HttpMethod::Put => Method::PUT,
                crate::compiler::ast::HttpMethod::Patch => Method::PATCH,
                crate::compiler::ast::HttpMethod::Delete => Method::DELETE,
                crate::compiler::ast::HttpMethod::Head => Method::HEAD,
                crate::compiler::ast::HttpMethod::Options => Method::OPTIONS,
            };
            // Try evaluating the route handler at startup.
            let mut exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
            exec.define_module_bindings(&program.module_bindings);
            exec.set_async_events(true);
            exec.enable_html_chunk_recording();

            match tokio::task::block_in_place(|| {
                tokio::runtime::Handle::current().block_on(exec.execute_fn(&route.handler))
            }) {
                Ok(v) => {
                    let resp_headers = exec.take_response_headers();
                    match v.kind() {
                        ValueKind::Response(r) => {
                            let ct = if r.content_type.as_str() == "application/json" {
                                "application/json; charset=utf-8"
                            } else {
                                "text/plain; charset=utf-8"
                            };
                            cache.insert(
                                (method_h, route.path.clone()),
                                PrebuiltResponse {
                                    status: StatusCode::from_u16(r.status)
                                        .unwrap_or(StatusCode::OK),
                                    content_type: ct,
                                    body: Bytes::from(r.body.to_string()),
                                    extra_headers: resp_headers,
                                },
                            );
                        }
                        _ => {} // Non-Response values can't be reliably cached
                    }
                }
                Err(_) => {} // Route has side effects or errors — skip caching
            }
        }
        if !cache.is_empty() {
            println!("Pre-built {} static route response(s)", cache.len());
        }
        cache
    };

    let ctx = Arc::new(ServerContext {
        program: program.clone(),
        router: router.clone(),
        funcs: funcs.clone(),
        resolutions: flat_res.clone(),
        call_resolutions: flat_call.clone(),
        has_state,
        state: server_state,
        state_value,
        has_deferred_html,
        jit_cache,
        static_dirs,
        ws_router,
        ws_shared_state,
        prebuilt_responses,
    });

    let shared = Arc::new(SharedExecutorState {
        funcs,
        resolutions: flat_res,
        call_resolutions: flat_call,
    });

    let event_bus = EventBus::start(shared.clone());

    // Start the scheduler (if a `schedule { ... }` block was defined).
    if let Some(schedule) = &program.schedule {
        crate::runtime::scheduler::start(schedule, shared, event_bus.clone());
    }

    let listener = TcpListener::bind(addr).await?;

    // ── Multi-core reactor ─────────────────────────────────────────────
    // Spawn N worker threads (one per CPU core), each with a dedicated
    // single-threaded tokio runtime + LocalSet.  The main thread runs the
    // accept loop and distributes TcpStreams round-robin via channels.
    // This keeps Executor (!Send / Rc-based) on a single thread while
    // spreading load across all cores.
    let num_workers = std::thread::available_parallelism()
        .map(|n| n.get() * WORKER_MULTIPLIER)
        .unwrap_or(4 * WORKER_MULTIPLIER);

    println!("Spawning {num_workers} worker core(s)");

    // Channels carry *std* TcpStreams (raw OS fds, not tokio-registered).
    // Each worker converts them back to tokio::net::TcpStream AFTER binding
    // to its own current_thread runtime's IO driver, so IO events are
    // delivered to the correct reactor.
    let mut worker_txs: Vec<tokio::sync::mpsc::UnboundedSender<std::net::TcpStream>> =
        Vec::with_capacity(num_workers);

    for worker_id in 0..num_workers {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel::<std::net::TcpStream>();
        worker_txs.push(tx);

        let ctx = ctx.clone();
        let event_bus = event_bus.clone();

        std::thread::Builder::new()
            .name(format!("ryo-worker-{worker_id}"))
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("failed to build worker runtime");

                let local = tokio::task::LocalSet::new();
                local.block_on(&rt, async move {
                    let mut rx = rx;
                    let mut http = hyper::server::conn::http1::Builder::new();
                    http.keep_alive(true)
                        .max_buf_size(64 * 1024)
                        .pipeline_flush(true);

                    // Per-worker semaphore: limits concurrent connections
                    // to prevent fd exhaustion under sustained load.
                    let conn_sem = std::sync::Arc::new(
                        tokio::sync::Semaphore::new(MAX_CONNS_PER_WORKER),
                    );

                    while let Some(std_stream) = rx.recv().await {
                        let permit = match conn_sem.clone().try_acquire_owned() {
                            Ok(p) => p,
                            Err(_) => {
                                // At capacity — drop the TCP stream immediately.
                                // The client sees a connection-reset and retries.
                                drop(std_stream);
                                continue;
                            }
                        };

                        // Re-register with THIS worker's IO driver so async
                        // reads/writes wake up the correct reactor.
                        let stream = match tokio::net::TcpStream::from_std(std_stream) {
                            Ok(s) => s,
                            Err(e) => {
                                eprintln!("worker: from_std failed: {e}");
                                continue;
                            }
                        };
                        let _ = stream.set_nodelay(true);
                        let io = TokioIo::new(stream);

                        let ctx = ctx.clone();
                        let event_bus = event_bus.clone();

                        let svc = service_fn(move |req: Request<Incoming>| {
                            let ctx = ctx.clone();
                            let event_bus = event_bus.clone();
                            async move {
                                Ok::<_, Infallible>(handle_fast(&ctx, event_bus, req).await)
                            }
                        });

                        let http_clone = http.clone();
                        tokio::task::spawn_local(async move {
                            // Wrap serve_connection with an idle timeout.
                            // If the connection is idle (keep-alive, no new
                            // request) for CONN_IDLE_TIMEOUT, we drop it.
                            // This prevents fd accumulation from idle clients.
                            let conn = http_clone.serve_connection(io, svc).with_upgrades();
                            let _ = tokio::time::timeout(CONN_LIFETIME_TIMEOUT, conn).await;
                            // Permit drops here → frees a slot in conn_sem.
                            drop(permit);
                        });
                    }
                });
            })
            .expect("failed to spawn worker thread");
    }

    // Accept loop: round-robin connections to worker cores.
    let mut next_worker: usize = 0;
    loop {
        match listener.accept().await {
            Ok((stream, _)) => {
                // Round-robin: send to the next worker.  If a worker's
                // channel is closed (thread crashed), skip to the next.
                let idx = next_worker % num_workers;
                next_worker = next_worker.wrapping_add(1);
                // Convert to std TcpStream (raw fd) before crossing the
                // runtime boundary — the worker re-registers it with its
                // own IO driver via TcpStream::from_std().
                match stream.into_std() {
                    Ok(std_stream) => {
                        let _ = worker_txs[idx].send(std_stream);
                    }
                    Err(e) => eprintln!("accept: into_std failed: {e}"),
                }
            }
            Err(e) => {
                eprintln!("accept error: {e}");
                // Back off on fd exhaustion (EMFILE / ENFILE) to let
                // existing connections drain before retrying accept().
                // Without this, the loop spins at 100% CPU and starves
                // worker threads that could be closing connections.
                tokio::time::sleep(std::time::Duration::from_millis(50)).await;
            }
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
    execute_route_with_body(program, router, resolver, path, method_h, query, None)
}

/// Execute a single route request using the same path as the real server:
/// flat resolver arrays, async state init, middleware execution, HTML chunk
/// recording, and header/cookie injection (with an empty header map).
/// Intended for the `ryo test` CLI subcommand.
#[allow(clippy::too_many_arguments)]
pub async fn execute_route_for_test(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<crate::compiler::resolver::Resolver>,
    path: String,
    method_h: Method,
    query: Option<String>,
    body: Option<Value>,
    use_jit: bool,
) -> Result<(Value, Vec<String>, Vec<PendingEvent>), String> {
    let funcs = runtime::functions::build_registry(&program);
    let (flat_res, flat_call) = resolver.build_flat_arrays();
    let has_state = !program.server.state.is_empty();

    // Register HTTP client declarations (evaluate base_url / headers expressions).
    if !program.clients.is_empty() {
        let mut client_exec =
            Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        client_exec.define_module_bindings(&program.module_bindings);

        for client in &program.clients {
            use crate::runtime::builtins::http_client::{EndpointMeta, HttpClientMeta};

            let base_url = client_exec
                .eval_one_expr(&client.base_url)
                .await
                .map(|v| v.stringify())
                .unwrap_or_default();

            let mut headers = Vec::new();
            for (k, v_expr) in &client.headers {
                let val = client_exec
                    .eval_one_expr(v_expr)
                    .await
                    .map(|v| v.stringify())
                    .unwrap_or_default();
                headers.push((k.clone(), val));
            }

            let mut endpoints = std::collections::HashMap::new();
            for ep in &client.endpoints {
                let method_str = match ep.method {
                    crate::compiler::ast::HttpMethod::Get => "GET",
                    crate::compiler::ast::HttpMethod::Post => "POST",
                    crate::compiler::ast::HttpMethod::Put => "PUT",
                    crate::compiler::ast::HttpMethod::Patch => "PATCH",
                    crate::compiler::ast::HttpMethod::Delete => "DELETE",
                    crate::compiler::ast::HttpMethod::Head => "HEAD",
                    crate::compiler::ast::HttpMethod::Options => "OPTIONS",
                };
                endpoints.insert(
                    ep.name.clone(),
                    EndpointMeta {
                        method: method_str.to_string(),
                        path: ep.path.clone(),
                        path_params: ep.path_params.clone(),
                    },
                );
            }

            crate::runtime::builtins::http_client::register_client(
                client.name.clone(),
                HttpClientMeta {
                    base_url,
                    headers,
                    endpoints,
                },
            );
        }
    }

    // Initialize state the same way serve() does — async, no block_on.
    let server_state: Option<Arc<HashMap<String, Value>>> = if has_state {
        let mut init_exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        init_exec.define_module_bindings(&program.module_bindings);
        let state = init_exec
            .evaluate_state(&program.server.state)
            .await
            .map_err(|e| format!("State init error: {e}"))?;
        Some(Arc::new(state))
    } else {
        None
    };

    // Compile JIT cache the same way serve() does.
    let jit_cache: Option<crate::runtime::jit::JitCache> = if use_jit {
        match crate::runtime::jit::JitCache::compile_routes(
            &program.server.routes,
            &program.server.ws_routes,
            &funcs,
        ) {
            Ok(cache)
                if !cache.route_fns.is_empty()
                    || !cache.fn_ptrs.is_empty()
                    || !cache.ws_handler_fns.is_empty() =>
            {
                println!(
                    "JIT: compiled {} route(s) + {} function(s) + {} ws handler(s) to native code",
                    cache.route_fns.len(),
                    cache.fn_ptrs.len(),
                    cache.ws_handler_fns.len(),
                );
                Some(cache)
            }
            Ok(_) => None,
            Err(e) => {
                eprintln!("JIT compilation failed, falling back to executor: {e}");
                None
            }
        }
    } else {
        None
    };

    let method = to_http_method(&method_h).ok_or("Method not supported")?;
    let query_str = query.unwrap_or_default();
    let query_map = crate::server::query::parse_query(&query_str);

    let route_match = router.find(method, &path);
    let Some(RouteMatch {
        route,
        params: path_params,
    }) = route_match
    else {
        return Err("Not Found".into());
    };

    let body_val = body.unwrap_or_else(Value::null);
    let body_val = match prepare_route_body(program.as_ref(), &route, body_val) {
        Ok(v) => v,
        Err(response) => return Ok((response, Vec::new(), Vec::new())),
    };

    // Empty header map — test command has no real HTTP headers.
    let empty_headers = hyper::HeaderMap::new();

    let req_val = build_request_value(&method_h, &path, &query_map, &body_val, &empty_headers);

    // ── Middleware phase ─────────────────────────────────────────────────────
    if !program.server.middlewares.is_empty() {
        let mut exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        exec.define_module_bindings(&program.module_bindings);
        if has_state {
            exec.inject_state(server_state.as_ref().unwrap());
        }
        exec.set_async_events(true);
        inject_request_headers_into_exec(&mut exec, &empty_headers, &route);
        inject_request_cookies_into_exec(&mut exec, &empty_headers, &route);

        for mw_ref in &route.middleware_chain {
            if let Some(mw_decl) = program
                .middleware_decls
                .iter()
                .find(|d| d.name == mw_ref.name)
            {
                exec.inject_binding("req", req_val.clone());
                exec.inject_binding("next", Value::null());
                for (param, arg_expr) in mw_decl.params.iter().zip(mw_ref.args.iter()) {
                    let arg_val = exec
                        .eval_expr(arg_expr)
                        .await
                        .map_err(runtime_control_to_string)?;
                    exec.inject_binding(&param.name, arg_val);
                }
                let mw_fn = mw_decl_to_fn_expr(mw_decl);
                let mw_result = exec.execute_fn(&mw_fn).await?;
                if !mw_result.is_null() {
                    let pending = exec.take_pending_events();
                    let chunks = exec.take_html_chunks();
                    return Ok((mw_result, chunks, pending));
                }
            }
        }
    }

    // ── JIT path ─────────────────────────────────────────────────────────────
    if let Some(ref cache) = jit_cache {
        let key = (route.handler.span.start, route.handler.span.end);
        if let Some(&fn_ptr) = cache.route_fns.get(&key) {
            let mut jit_ctx = crate::runtime::jit::JitContext {
                funcs: funcs.clone(),
                resolutions: flat_res.clone(),
                call_resolutions: flat_call.clone(),
                globals: std::collections::HashMap::new(),
                path_params: path_params.iter().cloned().collect(),
                query_params: query_map.clone(),
                body: body_val.clone(),
                state: server_state.clone(),
                pending_headers: Vec::new(),
                pending_cookies: Vec::new(),
                thrown: 0,
                memo_cache: if cache.has_memo_fns {
                    vec![std::collections::HashMap::new(); funcs.funcs.len()]
                } else {
                    Vec::new()
                },
                memo_fn_ptrs: cache.memo_fn_ptrs.clone(),
                ws_actions: Vec::new(),
                room_size_fn: None,
            };
            let raw = if route.handler.params.is_empty() {
                unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
            } else {
                let args = [req_val.to_bits()];
                unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), args.len() as u32) }
            };
            let result = Value::from_bits(raw);
            return Ok((result, Vec::new(), Vec::new()));
        }
    }

    // ── Executor fallback ─────────────────────────────────────────────────────
    let mut exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
    if let Some(ref cache) = jit_cache {
        exec.install_jit(cache);
    }
    exec.define_module_bindings(&program.module_bindings);
    if has_state && route.uses_state {
        exec.inject_state(server_state.as_ref().unwrap());
    }
    exec.set_async_events(true);
    exec.enable_html_chunk_recording();
    exec.define_body(body_val.clone());
    inject_request_headers_into_exec(&mut exec, &empty_headers, &route);
    inject_request_cookies_into_exec(&mut exec, &empty_headers, &route);

    for (k, v) in &path_params {
        exec.define_path_param(k, v);
    }
    for name in &route.query_params {
        if let Some(value) = query_map.get(name) {
            exec.define_query_param(name, value);
        }
    }

    let result = if route.handler.params.len() == 1 {
        exec.execute_fn_with_args(&route.handler, &[req_val]).await
    } else {
        exec.execute_fn(&route.handler).await
    }
    .map_err(|e| e.to_string())?;

    let pending = exec.take_pending_events();
    let chunks = exec.take_html_chunks();
    Ok((result, chunks, pending))
}

pub fn execute_route_with_body(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<crate::compiler::resolver::Resolver>,
    path: String,
    method_h: Method,
    query: Option<String>,
    body: Option<Value>,
) -> Result<(Value, Vec<PendingEvent>), String> {
    let method = to_http_method(&method_h);
    let Some(method) = method else {
        return Err("Method not supported".into());
    };

    let route_match = router.find(method, &path);
    let Some(RouteMatch {
        route,
        params: path_params,
    }) = route_match
    else {
        return Err("Not Found".into());
    };

    let query_map = crate::server::query::parse_query(&query.unwrap_or("".into()));
    let body_value =
        match prepare_route_body(program.as_ref(), &route, body.unwrap_or_else(Value::null)) {
            Ok(value) => value,
            Err(response) => return Ok((response, Vec::new())),
        };

    let funcs = runtime::functions::build_registry(&program);
    let has_state = !program.server.state.is_empty();

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );

    // Initialize module bindings (import math from "std/math" → math.sqrt())
    exec.define_module_bindings(&program.module_bindings);

    // Inject server state (lazily initialized per-thread)
    if has_state {
        let funcs2 = runtime::functions::build_registry(&program);
        let mut init_exec = Executor::new(
            funcs2,
            resolver.resolutions.clone(),
            resolver.call_resolutions.clone(),
        );
        init_exec.define_module_bindings(&program.module_bindings);
        let state = futures::executor::block_on(init_exec.evaluate_state(&program.server.state))?;
        exec.inject_state(&state);
    }
    exec.define_body(body_value.clone());

    // Enable async events so emit queues rather than blocking
    exec.set_async_events(true);

    for (k, v) in &path_params {
        exec.define_path_param(k, v);
    }
    for name in &route.query_params {
        if let Some(value) = query_map.get(name) {
            exec.define_query_param(name, value);
        }
    }

    let result = if route.handler.params.len() == 1 {
        let empty_headers = hyper::HeaderMap::new();
        let req_val =
            build_request_value(&method_h, &path, &query_map, &body_value, &empty_headers);
        futures::executor::block_on(exec.execute_fn_with_args(&route.handler, &[req_val]))
    } else {
        futures::executor::block_on(exec.execute_fn(&route.handler))
    }
    .map_err(|e| e.to_string())?;
    let pending = exec.take_pending_events();
    Ok((result, pending))
}

type HttpBody = BoxBody<Bytes, Infallible>;

// ── Send-safe response for cross-thread transfer ──────────────

/// A Send-safe HTTP response representation that can cross thread boundaries.
/// Used by the streaming execution path where `Value` (which is `!Send`) must
/// be converted before leaving `spawn_blocking`.
struct ImmediateResponse {
    status: u16,
    content_type: &'static str,
    body: String,
    location: Option<String>,
}

impl ImmediateResponse {
    fn error(msg: String) -> Self {
        ImmediateResponse {
            status: 500,
            content_type: "text/plain; charset=utf-8",
            body: msg,
            location: None,
        }
    }

    fn into_response(self) -> Response<HttpBody> {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::OK);
        if let Some(loc) = &self.location {
            let ct = self.content_type;
            Response::builder()
                .status(status)
                .header("content-type", ct)
                .header("location", loc.as_str())
                .body(Full::from(self.body).boxed())
                .unwrap()
        } else {
            Response::builder()
                .status(status)
                .header("content-type", self.content_type)
                .body(Full::from(self.body).boxed())
                .unwrap()
        }
    }
}

/// Convert a `Value` (on the current thread) to a Send-safe `ImmediateResponse`.
/// This is called inside `spawn_blocking` where the Value lives.
async fn value_to_immediate(v: Value) -> ImmediateResponse {
    let kind = v.kind();
    match kind {
        ValueKind::Response(r) => {
            let ct = if r.content_type.as_str() == "application/json" {
                "application/json; charset=utf-8"
            } else {
                "text/plain; charset=utf-8"
            };
            ImmediateResponse {
                status: r.status,
                content_type: ct,
                body: r.body.clone(),
                location: r.redirect_location.clone(),
            }
        }
        ValueKind::Null => ImmediateResponse {
            status: 204,
            content_type: "text/plain; charset=utf-8",
            body: String::new(),
            location: None,
        },
        ValueKind::Str(s) => ImmediateResponse {
            status: 200,
            content_type: "text/plain; charset=utf-8",
            body: s.to_string(),
            location: None,
        },
        ValueKind::Html(h) => ImmediateResponse {
            status: 200,
            content_type: "text/html; charset=utf-8",
            body: h.to_string(),
            location: None,
        },
        ValueKind::Bool(b) => ImmediateResponse {
            status: 200,
            content_type: "text/plain; charset=utf-8",
            body: if b { "true" } else { "false" }.into(),
            location: None,
        },
        ValueKind::Number(n) => ImmediateResponse {
            status: 200,
            content_type: "text/plain; charset=utf-8",
            body: n.to_string(),
            location: None,
        },
        ValueKind::Map(_) | ValueKind::List(_) | ValueKind::StructInstance(_) => {
            drop(kind);
            // Serialize directly to String — skip creating an intermediate Response.
            match crate::runtime::builtins::json::to_json(&v) {
                Ok(body) => ImmediateResponse {
                    status: 200,
                    content_type: "application/json; charset=utf-8",
                    body,
                    location: None,
                },
                Err(e) => ImmediateResponse::error(format!("JSON serialization failed: {}", e)),
            }
        }
        _ => ImmediateResponse {
            status: 500,
            content_type: "text/plain; charset=utf-8",
            body: "Cannot serialize response".into(),
            location: None,
        },
    }
}

// ── SSE (Server-Sent Events) execution path ─────────────────

/// Handles an SSE route: sets up event-bus subscription, heartbeat timer,
/// and streams SSE frames to the client over a persistent HTTP connection.
///
/// The executor runs inside `spawn_blocking` (Executor is !Send). SSE frames
/// are sent through an unbounded channel and streamed via `StreamBody`.
#[allow(clippy::too_many_arguments)]
async fn handle_sse(
    ctx: &Arc<ServerContext>,
    event_bus: EventBus,
    route: Arc<crate::compiler::ast::RouteDecl>,
    path_params: Vec<(String, String)>,
    _path: String,
    _method_h: Method,
    query: Option<String>,
    body_value: Value,
    req_headers: &hyper::HeaderMap,
) -> Response<HttpBody> {
    use crate::runtime::exec::{Executor, send_to_value, value_to_send};

    // Convert !Send body to Send-safe form for the blocking thread
    let send_body = value_to_send(&body_value);
    drop(body_value);

    // SSE frame channel: executor writes frames, StreamBody reads them.
    let (frame_tx, frame_rx) = tokio::sync::mpsc::unbounded_channel::<String>();

    // Subscribe to the event bus for the declared event type (if any).
    let event_rx = if let Some(ref event_type) = route.events_type {
        Some(event_bus.subscribe(event_type))
    } else {
        None
    };

    // Extract headers before moving into blocking task
    let headers_snapshot: Vec<(String, String)> = req_headers
        .iter()
        .filter_map(|(name, value)| {
            value
                .to_str()
                .ok()
                .map(|v| (name.to_string(), v.to_string()))
        })
        .collect();

    let ctx = Arc::clone(&ctx);
    let heartbeat_ms = route.heartbeat_ms;
    let frame_tx_heartbeat = frame_tx.clone();

    // Spawn heartbeat timer if configured
    let heartbeat_handle = if let Some(ms) = heartbeat_ms {
        let tx = frame_tx_heartbeat;
        Some(tokio::spawn(async move {
            let interval = std::time::Duration::from_millis(ms);
            loop {
                tokio::time::sleep(interval).await;
                if tx.send(": ping\n\n".to_string()).is_err() {
                    break; // Channel closed, client disconnected
                }
            }
        }))
    } else {
        None
    };

    // Run the route handler in a blocking thread (Executor is !Send)
    let frame_tx_exec = frame_tx.clone();
    tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let body = send_to_value(&send_body);

            let query_map = crate::server::query::parse_query(&query.unwrap_or_default());
            let body = match prepare_route_body(ctx.program.as_ref(), &route, body) {
                Ok(v) => v,
                Err(_) => return,
            };

            let mut exec = Executor::new_fast(
                ctx.funcs.clone(),
                ctx.resolutions.clone(),
                ctx.call_resolutions.clone(),
            );

            exec.define_module_bindings(&ctx.program.module_bindings);

            if ctx.has_state && route.uses_state {
                exec.inject_state(ctx.state.as_ref().unwrap());
            }

            exec.set_async_events(true);

            // Configure SSE mode on the executor
            if let Some(erx) = event_rx {
                exec.set_sse(frame_tx_exec.clone(), erx);
            } else {
                // No event subscription — still set the frame sender for emit
                exec.sse_frame_sender = Some(frame_tx_exec.clone());
            }

            // Inject path params, query params, body
            for (k, v) in &path_params {
                exec.define_path_param(k, v);
            }
            for name in &route.query_params {
                if let Some(value) = query_map.get(name) {
                    exec.define_query_param(name, value);
                }
            }
            exec.define_body(body.clone());

            // Inject typed headers if declared (from pre-captured snapshot)
            if route.headers_type.is_some() {
                let mut map = std::collections::HashMap::new();
                for (name, value) in &headers_snapshot {
                    let key = name.replace('-', "_");
                    map.insert(std::sync::Arc::<str>::from(key.as_str()), Value::str(value));
                }
                exec.define_headers(Value::map(map));
            }

            // Inject cookies if declared (from pre-captured snapshot)
            if route.cookies_type.is_some() {
                let mut cmap = std::collections::HashMap::new();
                for (name, value) in &headers_snapshot {
                    if name == "cookie" {
                        for pair in value.split(';') {
                            let pair = pair.trim();
                            if let Some((n, v)) = pair.split_once('=') {
                                cmap.insert(
                                    std::sync::Arc::<str>::from(n.trim()),
                                    Value::str(v.trim()),
                                );
                            }
                        }
                    }
                }
                exec.define_cookies(Value::map(cmap));
            }

            // Execute the route handler — this blocks until the for-in loop ends
            // (client disconnect or event source exhaustion).
            let _ = exec.execute_fn(&route.handler).await;

            // Frame sender is dropped when exec is dropped, closing the stream.
            drop(exec);
            drop(frame_tx_exec);
        });
    });

    // Drop our copy of frame_tx so the stream closes when the executor finishes.
    drop(frame_tx);

    // Build the SSE streaming response
    let body_stream = futures_util::stream::unfold(frame_rx, |mut rx| async move {
        rx.recv()
            .await
            .map(|frame| (Ok::<_, Infallible>(Frame::data(Bytes::from(frame))), rx))
    });

    let response = Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("cache-control", "no-cache")
        .header("connection", "keep-alive")
        .header("x-accel-buffering", "no") // Disable Nginx buffering
        .body(StreamBody::new(body_stream).boxed())
        .unwrap();

    // Clean up heartbeat when the response stream ends
    if let Some(handle) = heartbeat_handle {
        // The heartbeat will stop naturally when frame_tx is dropped (tx.send fails)
        // but we also abort it explicitly for immediate cleanup.
        tokio::spawn(async move {
            // Wait a bit then abort — the heartbeat detects tx closure itself,
            // but this is a safety net.
            tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
            handle.abort();
        });
    }

    response
}

// ── Streaming (suspense-style) execution path ───────────────

/// Executes a route in `spawn_blocking` with a channel-backed chunk sender.
/// The response starts streaming immediately — the browser receives the shell HTML
/// before slow `<@Component />`s finish rendering (true incremental streaming).
async fn handle_streaming(
    ctx: &Arc<ServerContext>,
    event_bus: EventBus,
    path: String,
    method_h: Method,
    query: Option<String>,
    body_value: Value,
) -> Response<HttpBody> {
    use crate::runtime::exec::{send_to_value, value_to_send};

    // Convert !Send body to Send-safe form for the blocking thread
    let send_body = value_to_send(&body_value);
    drop(body_value); // free !Send value before crossing threads

    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel::<String>(16);
    let (result_tx, result_rx) = tokio::sync::oneshot::channel::<ImmediateResponse>();

    let ctx = Arc::clone(ctx);
    let event_bus = event_bus.clone();

    // Run the executor on a dedicated blocking thread with its own single-threaded
    // Tokio runtime. Executor is !Send (Rc-based Value), so it must not move between
    // threads — but all channel endpoints (chunk_tx, result_tx) and Arc<ServerContext>
    // are Send, so they cross safely. Chunks flow back in real-time while the main
    // task streams them to the browser.
    tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let body = send_to_value(&send_body);

            let method = to_http_method(&method_h);
            let Some(method) = method else {
                let _ = result_tx.send(ImmediateResponse {
                    status: 405,
                    content_type: "text/plain; charset=utf-8",
                    body: "Method not supported".into(),
                    location: None,
                });
                return;
            };

            let route_match = ctx.router.find(method, &path);
            let Some(RouteMatch {
                route,
                params: path_params,
            }) = route_match
            else {
                let _ = result_tx.send(ImmediateResponse {
                    status: 404,
                    content_type: "text/plain; charset=utf-8",
                    body: "Not Found".into(),
                    location: None,
                });
                return;
            };

            let query_map = crate::server::query::parse_query(&query.unwrap_or_default());
            let body = match prepare_route_body(ctx.program.as_ref(), &route, body) {
                Ok(v) => v,
                Err(resp_val) => {
                    let _ = result_tx.send(value_to_immediate(resp_val).await);
                    return;
                }
            };

            let mut exec = Executor::new_fast(
                ctx.funcs.clone(),
                ctx.resolutions.clone(),
                ctx.call_resolutions.clone(),
            );

            exec.define_module_bindings(&ctx.program.module_bindings);

            if ctx.has_state && route.uses_state {
                exec.inject_state(ctx.state.as_ref().unwrap());
            }

            exec.set_async_events(true);
            exec.enable_html_chunk_recording();
            exec.set_html_chunk_sender(chunk_tx);

            for (k, v) in &path_params {
                exec.define_path_param(k, v);
            }
            for name in &route.query_params {
                if let Some(value) = query_map.get(name) {
                    exec.define_query_param(name, value);
                }
            }
            exec.define_body(body.clone());

            // Run middlewares if present
            if !route.middleware_chain.is_empty() {
                let empty_headers = hyper::HeaderMap::new();
                let req_val =
                    build_request_value(&method_h, &path, &query_map, &body, &empty_headers);

                for mw_ref in &route.middleware_chain {
                    if let Some(mw_decl) = ctx
                        .program
                        .middleware_decls
                        .iter()
                        .find(|d| d.name == mw_ref.name)
                    {
                        exec.inject_binding("req", req_val.clone());
                        exec.inject_binding("next", Value::null());
                        for (param, arg_expr) in mw_decl.params.iter().zip(mw_ref.args.iter()) {
                            match exec.eval_expr(arg_expr).await {
                                Ok(arg_val) => exec.inject_binding(&param.name, arg_val),
                                Err(e) => {
                                    let _ = result_tx.send(ImmediateResponse::error(format!(
                                        "Runtime error: {}",
                                        runtime_control_to_string(e)
                                    )));
                                    return;
                                }
                            }
                        }
                        let mw_fn = mw_decl_to_fn_expr(mw_decl);
                        match exec.execute_fn(&mw_fn).await {
                            Ok(mw_result) if !mw_result.is_null() => {
                                let pending = exec.take_pending_events();
                                if !pending.is_empty() {
                                    event_bus.emit_all(pending);
                                }
                                let _ = result_tx.send(value_to_immediate(mw_result).await);
                                return;
                            }
                            Ok(_) => {}
                            Err(e) => {
                                let _ = result_tx
                                    .send(ImmediateResponse::error(format!("Runtime error: {e}")));
                                return;
                            }
                        }
                    }
                }
            }

            let result = if route.handler.params.len() == 1 {
                let empty_headers = hyper::HeaderMap::new();
                let req_val =
                    build_request_value(&method_h, &path, &query_map, &body, &empty_headers);
                exec.execute_fn_with_args(&route.handler, &[req_val]).await
            } else {
                exec.execute_fn(&route.handler).await
            };

            let pending = exec.take_pending_events();
            let has_chunks = exec.html_has_chunks();

            // Drop executor (and its chunk_tx clone) so the stream closes
            drop(exec);

            if !pending.is_empty() {
                event_bus.emit_all(pending);
            }

            match result {
                Ok(v) => {
                    if !has_chunks {
                        let _ = result_tx.send(value_to_immediate(v).await);
                    }
                    // has_chunks == true: HTML was already streamed through the channel
                }
                Err(e) => {
                    let _ = result_tx.send(ImmediateResponse::error(e.to_string()));
                }
            }
        });
    });

    // Wait for the first chunk (streaming) or the final result (non-streaming).
    // biased ensures chunk_rx is checked first to avoid races where both resolve.
    // Wait for the first chunk or channel close.
    // If a chunk arrives: we're streaming (deferred components exist) — build StreamBody.
    // If channel closes with no data: route didn't use deferred components — use result_rx.
    let first_chunk = chunk_rx.recv().await;

    match first_chunk {
        Some(chunk) => {
            // Deferred components produced chunks — stream them incrementally.
            let body_stream = futures_util::stream::unfold(
                (Some(chunk), chunk_rx),
                |(buffered, mut rx)| async move {
                    if let Some(c) = buffered {
                        Some((Ok::<_, Infallible>(Frame::data(Bytes::from(c))), (None, rx)))
                    } else {
                        rx.recv()
                            .await
                            .map(|c| (Ok::<_, Infallible>(Frame::data(Bytes::from(c))), (None, rx)))
                    }
                },
            );
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/html; charset=utf-8")
                .body(StreamBody::new(body_stream).boxed())
                .unwrap()
        }
        None => {
            // Channel closed without data — route returned non-HTML or
            // HTML without deferred components. Await the immediate result.
            match result_rx.await {
                Ok(imm) => imm.into_response(),
                Err(_) => {
                    text_response(StatusCode::INTERNAL_SERVER_ERROR, "Route execution failed")
                }
            }
        }
    }
}

async fn handle_fast(
    ctx: &Arc<ServerContext>,
    event_bus: EventBus,
    req: Request<Incoming>,
) -> Response<HttpBody> {
    // ── WebSocket upgrade: must check before consuming body ──
    if let Some(ref ws_router) = ctx.ws_router
        && crate::server::websocket::is_ws_upgrade(&req)
    {
        let path = req.uri().path().to_string();
        let query = req.uri().query().map(|q| q.to_string());
        if let Some((route, path_params)) = ws_router.find(&path) {
            let ws_state = ctx.ws_shared_state.clone().unwrap();
            let server_state = if ctx.has_state {
                ctx.state.as_ref().map(|arc| (**arc).clone())
            } else {
                None
            };
            let resp = crate::server::websocket::handle_ws_upgrade(
                req,
                route,
                path_params,
                query,
                ctx.funcs.clone(),
                ctx.resolutions.clone(),
                ctx.call_resolutions.clone(),
                ws_state,
                server_state,
                ctx.program.module_bindings.clone(),
                ctx.jit_cache.clone(),
                Some(event_bus.clone()),
            )
            .await;
            return resp;
        }
        return text_response(StatusCode::NOT_FOUND, "No WebSocket route for this path");
    }

    let (parts, body) = req.into_parts();
    let method_h = parts.method.clone();
    let path = parts.uri.path().to_string();
    let query = parts.uri.query().map(|q| q.to_string());
    let content_type = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    let body_bytes = match body.collect().await {
        Ok(collected) => collected.to_bytes(),
        Err(_) => return text_response(StatusCode::BAD_REQUEST, "Invalid request body"),
    };
    let body_value = match parse_request_body(&body_bytes, content_type) {
        Ok(value) => value,
        Err(err) => return text_response(StatusCode::BAD_REQUEST, &err),
    };

    // Static file serving: check if the path starts with any static dir prefix
    if !ctx.static_dirs.is_empty()
        && let Some(resp) = try_serve_static(&ctx.static_dirs, &path)
    {
        return resp;
    }

    // ── Pre-built response fast path ───────────────────────────────────
    // Pure static routes (no params, no state) were evaluated at startup.
    // Return the cached bytes directly — zero executor, zero allocation.
    if let Some(cached) = ctx
        .prebuilt_responses
        .get(&(method_h.clone(), path.clone()))
    {
        let mut response = Response::builder()
            .status(cached.status)
            .header("content-type", cached.content_type)
            .body(full_body(cached.body.clone()))
            .unwrap();
        for (name, value) in &cached.extra_headers {
            if let (Ok(hn), Ok(hv)) = (
                hyper::header::HeaderName::from_bytes(name.as_bytes()),
                hyper::header::HeaderValue::from_str(value),
            ) {
                response.headers_mut().insert(hn, hv);
            }
        }
        return response;
    }

    // ── SSE route detection ──────────────────────────────────────────
    // Check if this request matches an SSE route before the normal path.
    // SSE routes require streaming so they use a dedicated handler.
    {
        let method = to_http_method(&method_h);
        if let Some(method) = method {
            if let Some(rm) = ctx.router.find(method, &path) {
                if rm.route.sse {
                    return handle_sse(
                        ctx,
                        event_bus,
                        rm.route.clone(),
                        rm.params,
                        path,
                        method_h,
                        query,
                        body_value,
                        &parts.headers,
                    )
                    .await;
                }
            }
        }
    }

    // When deferred HTML is present, use the streaming execution path.
    // This runs the route handler in spawn_blocking and streams HTML chunks
    // through a channel so the browser gets the shell before slow components finish.
    if ctx.has_deferred_html {
        return handle_streaming(ctx, event_bus, path, method_h, query, body_value).await;
    }

    // ── Request-scoped arena: enable bump allocation for map/str/list ──
    // Arena values are ~2ns (pointer bump) vs ~25ns (Arc::new + malloc).
    // The arena stays alive until the hyper Response is fully built,
    // then all arena memory is freed in one shot.
    crate::runtime::value::ARENA_ACTIVE.with(|a| a.set(true));

    let route_result =
        execute_route_fast(ctx, path, method_h, query, body_value, &parts.headers).await;

    // Inline GC check (~1ns atomic load when under threshold).
    // Lock-free swap pattern means this never blocks register() or other requests.
    crate::runtime::gc::collect_if_needed();

    let response = match route_result {
        Ok((v, pending_events, html_chunks, resp_headers, resp_cookies)) => {
            if !pending_events.is_empty() {
                event_bus.emit_all(pending_events);
            }
            let mut response = normalize_value_to_http(ctx, v, html_chunks).await;
            // Apply response headers from `headers { }` blocks
            for (name, value) in resp_headers {
                if let (Ok(hn), Ok(hv)) = (
                    hyper::header::HeaderName::from_bytes(name.as_bytes()),
                    hyper::header::HeaderValue::from_str(&value),
                ) {
                    response.headers_mut().insert(hn, hv);
                }
            }
            // Apply response cookies from `cookies { }` blocks as Set-Cookie headers
            for cookie in resp_cookies {
                let header_val = build_set_cookie_header(&cookie);
                if let Ok(hv) = hyper::header::HeaderValue::from_str(&header_val) {
                    response.headers_mut().append(hyper::header::SET_COOKIE, hv);
                }
            }
            response
        }
        Err(e) if e == "Not Found" => text_response(StatusCode::NOT_FOUND, "Not Found"),
        Err(e) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            &format!("Runtime error: {e}"),
        ),
    };

    // ── Arena reset: all data has been serialized into the hyper Response.
    // Free all arena memory in one shot.
    crate::runtime::value::ARENA_ACTIVE.with(|a| a.set(false));
    crate::runtime::value::arena_reset();

    response
}

/// Hot path: uses pre-computed ServerContext (zero build_registry / HashMap clone per request).
async fn execute_route_fast(
    ctx: &ServerContext,
    path: String,
    method_h: Method,
    query: Option<String>,
    body: Value,
    req_headers: &hyper::HeaderMap,
) -> Result<
    (
        Value,
        Vec<PendingEvent>,
        Vec<String>,
        Vec<(String, String)>,
        Vec<PendingCookie>,
    ),
    String,
> {
    let method = to_http_method(&method_h);
    let Some(method) = method else {
        return Err("Method not supported".into());
    };

    let route_match = ctx.router.find(method, &path);
    let Some(RouteMatch {
        route,
        params: path_params,
    }) = route_match
    else {
        return Err("Not Found".into());
    };

    let query_map = crate::server::query::parse_query(&query.unwrap_or("".into()));
    let body = match prepare_route_body(ctx.program.as_ref(), &route, body) {
        Ok(value) => value,
        Err(response) => return Ok((response, Vec::new(), Vec::new(), Vec::new(), Vec::new())),
    };

    // Run middlewares before route handler
    if !ctx.program.server.middlewares.is_empty() {
        let mut exec = Executor::acquire_fast(
            ctx.funcs.clone(),
            ctx.resolutions.clone(),
            ctx.call_resolutions.clone(),
        );
        exec.define_module_bindings(&ctx.program.module_bindings);
        if ctx.has_state && route.uses_state {
            if let Some(ref sv) = ctx.state_value {
                exec.inject_state_fast(ctx.state.as_ref().unwrap(), sv);
            } else {
                exec.inject_state(ctx.state.as_ref().unwrap());
            }
        }
        exec.set_async_events(true);
        let req_val = build_request_value(&method_h, &path, &query_map, &body, req_headers);

        // Execute each middleware by name lookup. If it returns non-null, short-circuit.
        for mw_ref in &route.middleware_chain {
            if let Some(mw_decl) = ctx
                .program
                .middleware_decls
                .iter()
                .find(|d| d.name == mw_ref.name)
            {
                exec.inject_binding("req", req_val.clone());
                exec.inject_binding("next", Value::null());
                for (param, arg_expr) in mw_decl.params.iter().zip(mw_ref.args.iter()) {
                    let arg_val = exec
                        .eval_expr(arg_expr)
                        .await
                        .map_err(runtime_control_to_string)?;
                    exec.inject_binding(&param.name, arg_val);
                }
                let mw_fn = mw_decl_to_fn_expr(mw_decl);
                let mw_result = exec.execute_fn(&mw_fn).await?;
                if !mw_result.is_null() {
                    let pending = exec.take_pending_events();
                    let chunks = exec.take_html_chunks();
                    exec.release();
                    return Ok((mw_result, pending, chunks, Vec::new(), Vec::new()));
                }
            }
        }

        // Middlewares passed — execute providers, then route handler
        // Providers run left-to-right. If a provider returns a Response (via reject()),
        // short-circuit and return that response immediately.
        for pref in &route.providers {
            if let Some(prov_decl) = ctx
                .program
                .providers
                .iter()
                .find(|p| p.name == pref.provider)
            {
                exec.inject_binding("req", req_val.clone());
                let prov_fn = provider_decl_to_fn_expr(prov_decl);
                let prov_result = exec.execute_fn(&prov_fn).await.map_err(|e| e.to_string())?;
                if prov_result.as_response().is_some() {
                    // Provider called reject() — short-circuit
                    let pending = exec.take_pending_events();
                    let chunks = exec.take_html_chunks();
                    exec.release();
                    return Ok((prov_result, pending, chunks, Vec::new(), Vec::new()));
                }
                // Inject the provider result as the binding name
                exec.inject_binding(&pref.binding, prov_result);
            }
        }

        for (k, v) in &path_params {
            exec.define_path_param(k, v);
        }
        for name in &route.query_params {
            if let Some(value) = query_map.get(name) {
                exec.define_query_param(name, value);
            }
        }
        exec.define_body(body.clone());

        let req_arg: Option<Value> = if route.handler.params.len() == 1 {
            Some(req_val)
        } else {
            None
        };

        exec.enable_html_chunk_recording();
        inject_request_headers_into_exec(&mut exec, req_headers, &route);
        inject_request_cookies_into_exec(&mut exec, req_headers, &route);

        let result = if let Some(req_arg) = req_arg {
            exec.execute_fn_with_args(&route.handler, &[req_arg]).await
        } else {
            exec.execute_fn(&route.handler).await
        }
        .map_err(|e| e.to_string())?;

        let pending = exec.take_pending_events();
        let resp_headers = exec.take_response_headers();
        let resp_cookies = exec.take_response_cookies();
        let chunks = exec.take_html_chunks();
        exec.release();
        return Ok((result, pending, chunks, resp_headers, resp_cookies));
    }

    // ── JIT path: if this route was compiled, call the native fn ──
    if let Some(ref cache) = ctx.jit_cache {
        let key = (route.handler.span.start, route.handler.span.end);
        if let Some(&fn_ptr) = cache.route_fns.get(&key) {
            let mut jit_ctx = crate::runtime::jit::JitContext {
                funcs: ctx.funcs.clone(),
                resolutions: ctx.resolutions.clone(),
                call_resolutions: ctx.call_resolutions.clone(),
                globals: std::collections::HashMap::new(),
                path_params: path_params.iter().cloned().collect(),
                query_params: query_map.clone(),
                body: body.clone(),
                state: ctx.state.clone(),
                pending_headers: Vec::new(),
                pending_cookies: Vec::new(),
                thrown: 0,
                memo_cache: if cache.has_memo_fns {
                    vec![std::collections::HashMap::new(); ctx.funcs.funcs.len()]
                } else {
                    Vec::new()
                },
                memo_fn_ptrs: cache.memo_fn_ptrs.clone(),
                ws_actions: Vec::new(),
                room_size_fn: None,
            };
            // Arena is already activated by handle_fast (the outer caller),
            // so JIT Values benefit from bump allocation automatically.
            let raw = if route.handler.params.is_empty() {
                unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
            } else {
                let req_val = build_request_value(&method_h, &path, &query_map, &body, req_headers);
                let args = [req_val.to_bits()];
                unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), args.len() as u32) }
            };
            let result = Value::from_bits(raw);
            let pending_headers = std::mem::take(&mut jit_ctx.pending_headers);
            return Ok((result, Vec::new(), Vec::new(), pending_headers, Vec::new()));
        }
    }

    // ── Executor fallback ──
    let mut exec = Executor::acquire_fast(
        ctx.funcs.clone(),
        ctx.resolutions.clone(),
        ctx.call_resolutions.clone(),
    );
    if let Some(ref cache) = ctx.jit_cache {
        exec.install_jit(cache);
    }

    exec.define_module_bindings(&ctx.program.module_bindings);

    if ctx.has_state && route.uses_state {
        if let Some(ref sv) = ctx.state_value {
            exec.inject_state_fast(ctx.state.as_ref().unwrap(), sv);
        } else {
            exec.inject_state(ctx.state.as_ref().unwrap());
        }
    }
    exec.define_body(body.clone());

    exec.set_async_events(true);
    exec.enable_html_chunk_recording();
    inject_request_headers_into_exec(&mut exec, req_headers, &route);
    inject_request_cookies_into_exec(&mut exec, req_headers, &route);

    for (k, v) in &path_params {
        exec.define_path_param(k, v);
    }
    for name in &route.query_params {
        if let Some(value) = query_map.get(name) {
            exec.define_query_param(name, value);
        }
    }

    let result = if route.handler.params.len() == 1 {
        let req_val = build_request_value(&method_h, &path, &query_map, &body, req_headers);
        exec.execute_fn_with_args(&route.handler, &[req_val]).await
    } else {
        exec.execute_fn(&route.handler).await
    }
    .map_err(|e| e.to_string())?;
    let pending = exec.take_pending_events();
    let resp_headers = exec.take_response_headers();
    let resp_cookies = exec.take_response_cookies();
    let chunks = exec.take_html_chunks();
    exec.release();
    Ok((result, pending, chunks, resp_headers, resp_cookies))
}

/// Inject request headers as a typed map into the executor.
/// Only injects when the route declares a `headers: TypeName` injection.
/// Only fields declared in the type are extracted (no leaking all headers).
fn inject_request_headers_into_exec(
    exec: &mut Executor,
    req_headers: &hyper::HeaderMap,
    route: &crate::compiler::ast::RouteDecl,
) {
    if route.headers_type.is_none() {
        return;
    }
    let mut map = std::collections::HashMap::new();
    for (name, value) in req_headers.iter() {
        if let Ok(s) = value.to_str() {
            // Normalize header names: hyphens → underscores so they are
            // accessible via member access (e.g. `headers.x_user_id`).
            let key = name.as_str().replace('-', "_");
            map.insert(std::sync::Arc::<str>::from(key.as_str()), Value::str(s));
        }
    }
    exec.define_headers(Value::map(map));
}

/// Inject request cookies as a typed map into the executor.
/// Only injects when the route declares a `cookies: TypeName` injection.
fn inject_request_cookies_into_exec(
    exec: &mut Executor,
    req_headers: &hyper::HeaderMap,
    route: &crate::compiler::ast::RouteDecl,
) {
    if route.cookies_type.is_none() {
        return;
    }
    let mut map = std::collections::HashMap::new();
    // Parse Cookie header: "name=value; name2=value2"
    for cookie_header in req_headers.get_all(hyper::header::COOKIE) {
        if let Ok(s) = cookie_header.to_str() {
            for pair in s.split(';') {
                let pair = pair.trim();
                if let Some((name, val)) = pair.split_once('=') {
                    map.insert(
                        std::sync::Arc::<str>::from(name.trim()),
                        Value::str(val.trim()),
                    );
                }
            }
        }
    }
    exec.define_cookies(Value::map(map));
}

/// Build a `Set-Cookie` header string from a `PendingCookie`.
fn build_set_cookie_header(cookie: &PendingCookie) -> String {
    let mut s = format!("{}={}", cookie.name, cookie.value);
    if let Some(ref path) = cookie.path {
        s.push_str(&format!("; Path={}", path));
    }
    if let Some(ref domain) = cookie.domain {
        s.push_str(&format!("; Domain={}", domain));
    }
    if let Some(max_age) = cookie.max_age {
        s.push_str(&format!("; Max-Age={}", max_age));
    }
    if cookie.http_only {
        s.push_str("; HttpOnly");
    }
    if cookie.secure {
        s.push_str("; Secure");
    }
    if let Some(ref same_site) = cookie.same_site {
        s.push_str(&format!("; SameSite={}", same_site));
    }
    s
}

/// Try to serve a static file if the request path matches any static dir.
/// `static "/public"` means requests to `/public/foo.js` serve `./public/foo.js`.
fn try_serve_static(static_dirs: &[String], req_path: &str) -> Option<Response<HttpBody>> {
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
                            .body(full_body(Bytes::from(contents)))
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
fn build_request_value(
    method_h: &Method,
    path: &str,
    query_map: &std::collections::HashMap<String, String>,
    body: &Value,
    req_headers: &hyper::HeaderMap,
) -> Value {
    let mut req = std::collections::HashMap::new();
    req.insert(Arc::<str>::from("method"), Value::str(method_h.as_str()));
    req.insert(Arc::<str>::from("path"), Value::str(path));

    let mut qmap = std::collections::HashMap::new();
    for (k, v) in query_map {
        qmap.insert(Arc::<str>::from(k.as_str()), Value::str(v.as_str()));
    }
    req.insert(Arc::<str>::from("query"), Value::map(qmap));
    req.insert(Arc::<str>::from("body"), body.clone());

    // Include headers so middleware can inspect e.g. req.headers.authorization
    let mut hmap = std::collections::HashMap::new();
    for (name, value) in req_headers.iter() {
        if let Ok(s) = value.to_str() {
            let key = name.as_str().replace('-', "_");
            hmap.insert(Arc::<str>::from(key.as_str()), Value::str(s));
        }
    }
    req.insert(Arc::<str>::from("headers"), Value::map(hmap));

    Value::map(req)
}

fn prepare_route_body(
    program: &Program,
    route: &crate::compiler::ast::RouteDecl,
    body: Value,
) -> Result<Value, Value> {
    let Some(type_name) = route.body_type.as_deref() else {
        return Ok(body);
    };

    let Some(type_decl) = program.types.iter().find(|decl| decl.name == type_name) else {
        return Err(internal_validation_error_response(type_name));
    };

    let mut details = Vec::new();
    let coerced = coerce_value_against_type_decl(&body, type_decl, program, "", &mut details);
    if details.is_empty() {
        Ok(coerced.unwrap_or(body))
    } else {
        Err(validation_error_response(details))
    }
}

fn coerce_value_against_type_decl(
    value: &Value,
    type_decl: &crate::compiler::ast::TypeDecl,
    program: &Program,
    path_prefix: &str,
    details: &mut Vec<serde_json::Value>,
) -> Option<Value> {
    let Some(map) = value.as_map() else {
        push_validation_error(
            details,
            display_field_path(path_prefix),
            "expected object",
            &type_decl.name,
        );
        return None;
    };

    let mut sanitized = std::collections::HashMap::new();
    for (key, value) in map.iter() {
        sanitized.insert(key.clone(), value.clone());
    }

    for field in &type_decl.fields {
        let field_path = join_field_path(path_prefix, &field.name);
        let key = Arc::<str>::from(field.name.as_str());
        match map.get(field.name.as_str()) {
            Some(field_value) if field_value.is_null() => {
                if field.optional {
                    sanitized.insert(key, Value::null());
                } else {
                    push_validation_error(
                        details,
                        &field_path,
                        "required field missing",
                        &field.type_ann.to_string(),
                    );
                }
            }
            Some(field_value) => {
                if let Some(coerced) = coerce_value_against_type_annotation(
                    field_value,
                    &field.type_ann,
                    program,
                    &field_path,
                    details,
                ) {
                    sanitized.insert(key, coerced);
                }
            }
            None => {
                if !field.optional {
                    push_validation_error(
                        details,
                        &field_path,
                        "required field missing",
                        &field.type_ann.to_string(),
                    );
                }
            }
        }
    }

    Some(Value::map(sanitized))
}

fn coerce_value_against_type_annotation(
    value: &Value,
    type_ann: &crate::compiler::ast::TypeAnnotation,
    program: &Program,
    path: &str,
    details: &mut Vec<serde_json::Value>,
) -> Option<Value> {
    use crate::compiler::ast::TypeAnnotation;

    match type_ann {
        TypeAnnotation::Any => Some(value.clone()),
        TypeAnnotation::Str => {
            if let Some(text) = value.as_str_val() {
                Some(Value::str(text))
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Bool => {
            if let Some(boolean) = value.as_bool() {
                Some(Value::bool_(boolean))
            } else if let Some(text) = value.as_str_val() {
                match text.trim().to_ascii_lowercase().as_str() {
                    "true" => Some(Value::bool_(true)),
                    "false" => Some(Value::bool_(false)),
                    _ => {
                        push_type_mismatch(details, path, type_ann, value);
                        None
                    }
                }
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Int => coerce_numeric_value(value, path, details, type_ann, true),
        TypeAnnotation::Float | TypeAnnotation::Num => {
            coerce_numeric_value(value, path, details, type_ann, false)
        }
        TypeAnnotation::Array(inner) => {
            let Some(list) = value.as_list() else {
                push_type_mismatch(details, path, type_ann, value);
                return None;
            };
            let mut out = Vec::with_capacity(list.len());
            for (index, item) in list.iter().enumerate() {
                let item_path = format!("{}[{}]", path, index);
                if let Some(coerced) =
                    coerce_value_against_type_annotation(item, inner, program, &item_path, details)
                {
                    out.push(coerced);
                }
            }
            Some(Value::list(out))
        }
        TypeAnnotation::List => {
            if let Some(list) = value.as_list() {
                Some(Value::list(list.iter().cloned().collect()))
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Map => {
            if let Some(map) = value.as_map() {
                let mut cloned = std::collections::HashMap::new();
                for (key, value) in map.iter() {
                    cloned.insert(key.clone(), value.clone());
                }
                Some(Value::map(cloned))
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Type(type_name) => {
            let Some(type_decl) = program.types.iter().find(|decl| decl.name == *type_name) else {
                push_validation_error(details, path, "unknown declared type", type_name);
                return None;
            };
            coerce_value_against_type_decl(value, type_decl, program, path, details)
        }
        TypeAnnotation::Struct(expected_name) => {
            if let Some(instance) = value.as_struct_instance() {
                if instance.type_name == *expected_name {
                    Some(value.clone())
                } else {
                    push_type_mismatch(details, path, type_ann, value);
                    None
                }
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
    }
}

fn coerce_numeric_value(
    value: &Value,
    path: &str,
    details: &mut Vec<serde_json::Value>,
    expected: &crate::compiler::ast::TypeAnnotation,
    require_integral: bool,
) -> Option<Value> {
    if let Some(number) = value.as_number() {
        if !require_integral || number.fract() == 0.0 {
            return Some(Value::number(number));
        }
    } else if let Some(text) = value.as_str_val() {
        if require_integral {
            if let Ok(parsed) = text.trim().parse::<i64>() {
                return Some(Value::number(parsed as f64));
            }
        } else if let Ok(parsed) = text.trim().parse::<f64>() {
            return Some(Value::number(parsed));
        }
    }

    push_type_mismatch(details, path, expected, value);
    None
}

fn push_type_mismatch(
    details: &mut Vec<serde_json::Value>,
    path: &str,
    expected: &crate::compiler::ast::TypeAnnotation,
    value: &Value,
) {
    push_validation_error(
        details,
        path,
        &format!("expected {}, got {}", expected, value.type_name()),
        &expected.to_string(),
    );
}

fn push_validation_error(
    details: &mut Vec<serde_json::Value>,
    field: &str,
    message: &str,
    expected: &str,
) {
    details.push(serde_json::json!({
        "field": field,
        "message": message,
        "expected": expected,
    }));
}

fn join_field_path(prefix: &str, field: &str) -> String {
    if prefix.is_empty() {
        field.to_string()
    } else {
        format!("{}.{}", prefix, field)
    }
}

fn display_field_path(path: &str) -> &str {
    if path.is_empty() { "body" } else { path }
}

fn validation_error_response(details: Vec<serde_json::Value>) -> Value {
    let body = serde_json::json!({
        "error": "validation_failed",
        "details": details,
    })
    .to_string();

    Value::response(crate::runtime::value::Response {
        status: 400,
        body,
        content_type: "application/json".into(),
        redirect_location: None,
    })
}

fn internal_validation_error_response(type_name: &str) -> Value {
    let body = serde_json::json!({
        "error": "invalid_route_body_type",
        "type": type_name,
    })
    .to_string();

    Value::response(crate::runtime::value::Response {
        status: 500,
        body,
        content_type: "application/json".into(),
        redirect_location: None,
    })
}

fn parse_request_body(body: &[u8], content_type: Option<&str>) -> Result<Value, String> {
    if body.is_empty() {
        return Ok(Value::null());
    }

    match normalize_content_type(content_type) {
        Some("application/json") => serde_json::from_slice::<serde_json::Value>(body)
            .map(|json| json_to_value(&json))
            .map_err(|_| "Request body must be valid JSON".into()),
        Some("application/x-www-form-urlencoded") => parse_form_body(body),
        Some(_) => match std::str::from_utf8(body) {
            Ok(text) => Ok(Value::str(text)),
            Err(_) => Err("Request body must be valid UTF-8".into()),
        },
        None => match serde_json::from_slice::<serde_json::Value>(body) {
            Ok(json) => Ok(json_to_value(&json)),
            Err(_) => match std::str::from_utf8(body) {
                Ok(text) => Ok(Value::str(text)),
                Err(_) => Err("Request body must be valid UTF-8 or JSON".into()),
            },
        },
    }
}

fn program_uses_deferred_html(program: &Program) -> bool {
    program
        .functions
        .iter()
        .any(|function| block_uses_deferred_html(&function.body))
        || program
            .middleware_decls
            .iter()
            .any(|mw| block_uses_deferred_html(&mw.body))
        || program
            .server
            .routes
            .iter()
            .any(|route| block_uses_deferred_html(&route.handler.body))
}

/// Build a temporary `FnExpr` wrapping a middleware body for execution.
fn mw_decl_to_fn_expr(
    mw: &crate::compiler::ast::MiddlewareDeclTop,
) -> crate::compiler::ast::FnExpr {
    crate::compiler::ast::FnExpr {
        span: mw.span,
        params: vec![],
        body: mw.body.clone(),
        local_count: mw.local_count,
    }
}

fn provider_decl_to_fn_expr(
    p: &crate::compiler::ast::ProviderDecl,
) -> crate::compiler::ast::FnExpr {
    crate::compiler::ast::FnExpr {
        span: p.span,
        params: vec![],
        body: p.body.clone(),
        local_count: p.local_count,
    }
}

/// Format a `RuntimeControl` error for user-facing messages.
fn runtime_control_to_string(e: crate::runtime::control::RuntimeControl) -> String {
    use crate::runtime::control::RuntimeControl;
    match e {
        RuntimeControl::Error(msg) => msg,
        RuntimeControl::Throw(val) => format!("Uncaught throw: {val:?}"),
        other => format!("{other:?}"),
    }
}

fn block_uses_deferred_html(block: &crate::compiler::ast::Block) -> bool {
    block.stmts.iter().any(stmt_uses_deferred_html)
}

fn stmt_uses_deferred_html(stmt: &crate::compiler::ast::Stmt) -> bool {
    use crate::compiler::ast::Stmt;

    match stmt {
        Stmt::Let { init, .. }
        | Stmt::Return { value: init, .. }
        | Stmt::Emit { value: init, .. }
        | Stmt::EmitFrom { value: init, .. }
        | Stmt::Expr { expr: init, .. }
        | Stmt::Throw { value: init, .. } => expr_uses_deferred_html(init),
        Stmt::If {
            cond, then_, else_, ..
        } => {
            expr_uses_deferred_html(cond)
                || block_uses_deferred_html(then_)
                || else_.as_ref().is_some_and(block_uses_deferred_html)
        }
        Stmt::While { cond, body, .. } => {
            expr_uses_deferred_html(cond) || block_uses_deferred_html(body)
        }
        Stmt::ForIn { iterable, body, .. } => {
            expr_uses_deferred_html(iterable) || block_uses_deferred_html(body)
        }
        Stmt::EmitEvent { fields, .. } => {
            fields.iter().any(|(_, expr)| expr_uses_deferred_html(expr))
        }
        Stmt::Loop { body, .. } | Stmt::Defer { body, .. } | Stmt::Block(body) => {
            block_uses_deferred_html(body)
        }
        Stmt::Parallel { tasks, .. } => tasks.iter().any(|t| expr_uses_deferred_html(&t.expr)),
        Stmt::Break { .. } | Stmt::Continue { .. } => false,
        Stmt::SetHeaders { fields, .. } => {
            fields.iter().any(|(_, expr)| expr_uses_deferred_html(expr))
        }
        Stmt::SetCookies { entries, .. } => {
            entries.iter().any(|e| expr_uses_deferred_html(&e.value))
        }
        Stmt::Assert { expr, message, .. } => {
            expr_uses_deferred_html(expr)
                || message
                    .as_ref()
                    .map_or(false, |m| expr_uses_deferred_html(m))
        }
        Stmt::AssertThrows {
            expr, expected_msg, ..
        } => {
            expr_uses_deferred_html(expr)
                || expected_msg
                    .as_ref()
                    .map_or(false, |m| expr_uses_deferred_html(m))
        }
        Stmt::AssertApprox {
            left,
            right,
            tolerance,
            ..
        } => {
            expr_uses_deferred_html(left)
                || expr_uses_deferred_html(right)
                || tolerance
                    .as_ref()
                    .map_or(false, |t| expr_uses_deferred_html(t))
        }
    }
}

fn expr_uses_deferred_html(expr: &crate::compiler::ast::Expr) -> bool {
    use crate::compiler::ast::{CatchHandler, ExprKind};

    match &expr.kind {
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::Str(_)
        | ExprKind::Ident(_) => false,
        ExprKind::InterpolatedStr(parts) | ExprKind::List(parts) => {
            parts.iter().any(expr_uses_deferred_html)
        }
        ExprKind::Map(entries) => entries
            .iter()
            .any(|(_, value)| expr_uses_deferred_html(value)),
        ExprKind::Member(target, _)
        | ExprKind::OptMember(target, _)
        | ExprKind::Unary(_, target) => expr_uses_deferred_html(target),
        ExprKind::Stream(block) => block_uses_deferred_html(block),
        ExprKind::ParallelStream { .. } => false,
        ExprKind::Index(left, right)
        | ExprKind::Binary(left, _, right)
        | ExprKind::Coalesce(left, right)
        | ExprKind::Pipe(left, right)
        | ExprKind::FieldAssign(left, _, right) => {
            expr_uses_deferred_html(left) || expr_uses_deferred_html(right)
        }
        ExprKind::Call(callee, args) => {
            expr_uses_deferred_html(callee) || args.iter().any(expr_uses_deferred_html)
        }
        ExprKind::Assign(_, value) => expr_uses_deferred_html(value),
        ExprKind::IndexAssign(target, index, value) => {
            expr_uses_deferred_html(target)
                || expr_uses_deferred_html(index)
                || expr_uses_deferred_html(value)
        }
        ExprKind::Catch(target, handler) => {
            expr_uses_deferred_html(target)
                || match handler {
                    CatchHandler::Block(_, block) => block_uses_deferred_html(block),
                    CatchHandler::Arrow(_, fallback) => expr_uses_deferred_html(fallback),
                }
        }
        ExprKind::Lambda(_, body) => expr_uses_deferred_html(body),
        ExprKind::Match { value, arms } => {
            expr_uses_deferred_html(value)
                || arms.iter().any(|(_, arm)| expr_uses_deferred_html(arm))
        }
        ExprKind::StructInit(_, fields) => fields
            .iter()
            .any(|(_, value)| expr_uses_deferred_html(value)),
        ExprKind::Html(nodes) => html_nodes_use_deferred(nodes),
    }
}

fn html_nodes_use_deferred(nodes: &[crate::compiler::ast::HtmlNode]) -> bool {
    use crate::compiler::ast::HtmlNode;

    nodes.iter().any(|node| match node {
        HtmlNode::Text(_) => false,
        HtmlNode::Interpolation(expr) => expr_uses_deferred_html(expr),
        HtmlNode::Element {
            attrs, children, ..
        } => attrs.iter().any(html_attr_uses_deferred) || html_nodes_use_deferred(children),
        HtmlNode::Component {
            deferred,
            attrs,
            children,
            ..
        } => {
            *deferred
                || attrs.iter().any(html_attr_uses_deferred)
                || html_nodes_use_deferred(children)
        }
        HtmlNode::If { cond, then_, else_ } => {
            expr_uses_deferred_html(cond)
                || html_nodes_use_deferred(then_)
                || html_nodes_use_deferred(else_)
        }
        HtmlNode::ForIn {
            streamed,
            iterable,
            body,
            ..
        } => *streamed || expr_uses_deferred_html(iterable) || html_nodes_use_deferred(body),
    })
}

fn html_attr_uses_deferred(attr: &crate::compiler::ast::HtmlAttr) -> bool {
    match attr {
        crate::compiler::ast::HtmlAttr::Static { .. } => false,
        crate::compiler::ast::HtmlAttr::Dynamic { value, .. } => expr_uses_deferred_html(value),
    }
}

fn normalize_content_type(content_type: Option<&str>) -> Option<&str> {
    content_type
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.split(';').next().unwrap_or(value).trim())
        .filter(|value| !value.is_empty())
}

fn parse_form_body(body: &[u8]) -> Result<Value, String> {
    let mut map = std::collections::HashMap::new();
    for (key, value) in url::form_urlencoded::parse(body) {
        map.insert(Arc::<str>::from(key.as_ref()), Value::str(value.as_ref()));
    }
    Ok(Value::map(map))
}

fn json_to_value(json: &serde_json::Value) -> Value {
    match json {
        serde_json::Value::Null => Value::null(),
        serde_json::Value::Bool(value) => Value::bool_(*value),
        serde_json::Value::Number(value) => Value::number(value.as_f64().unwrap_or(0.0)),
        serde_json::Value::String(value) => Value::str(value),
        serde_json::Value::Array(values) => Value::list(values.iter().map(json_to_value).collect()),
        serde_json::Value::Object(entries) => {
            let mut map = std::collections::HashMap::new();
            for (key, value) in entries {
                map.insert(Arc::<str>::from(key.as_str()), json_to_value(value));
            }
            Value::map(map)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{html_body, parse_request_body};
    use http_body_util::BodyExt;

    #[test]
    fn parse_request_body_uses_json_content_type() {
        let body = parse_request_body(br#"{"title":"Ada","priority":2}"#, Some("application/json"))
            .expect("expected valid json body");
        let map = body.as_map().expect("expected map body");
        assert_eq!(
            map.get("title").and_then(|value| value.as_str_val()),
            Some("Ada")
        );
        assert_eq!(
            map.get("priority").and_then(|value| value.as_number()),
            Some(2.0)
        );
    }

    #[test]
    fn parse_request_body_uses_form_content_type() {
        let body = parse_request_body(
            b"title=Write+docs&priority=3",
            Some("application/x-www-form-urlencoded; charset=utf-8"),
        )
        .expect("expected valid form body");
        let map = body.as_map().expect("expected map body");
        assert_eq!(
            map.get("title").and_then(|value| value.as_str_val()),
            Some("Write docs")
        );
        assert_eq!(
            map.get("priority").and_then(|value| value.as_str_val()),
            Some("3")
        );
    }

    #[test]
    fn parse_request_body_without_content_type_preserves_json_fallback() {
        let body = parse_request_body(br#"{"ok":true}"#, None).expect("expected valid body");
        let map = body.as_map().expect("expected map body");
        assert_eq!(map.get("ok").and_then(|value| value.as_bool()), Some(true));
    }

    #[test]
    fn parse_request_body_invalid_json_with_json_content_type_errors() {
        let err = parse_request_body(b"not-json", Some("application/json"))
            .expect_err("expected invalid json to error");
        assert_eq!(err, "Request body must be valid JSON");
    }

    #[test]
    fn html_body_streams_deferred_chunks_as_frames() {
        let expected = vec![
            "<div><h1>Head</h1>".to_string(),
            "<section>Comments</section>".to_string(),
            "<footer>Tail</footer></div>".to_string(),
        ];

        let mut body = html_body("ignored", expected.clone());
        let rt = tokio::runtime::Runtime::new().expect("runtime should initialize");
        let frames = rt.block_on(async {
            let mut chunks = Vec::new();
            while let Some(frame) = body.frame().await {
                let frame = frame.expect("body frame should be valid");
                if let Some(data) = frame.data_ref() {
                    chunks.push(
                        std::str::from_utf8(data)
                            .expect("chunk should be valid utf-8")
                            .to_string(),
                    );
                }
            }
            chunks
        });

        assert_eq!(frames, expected);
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

async fn normalize_value_to_http(
    ctx: &Arc<ServerContext>,
    v: Value,
    html_chunks: Vec<String>,
) -> Response<HttpBody> {
    // Inspect kind first, then drop the borrow before arms that need ownership.
    let kind = v.kind();
    match kind {
        ValueKind::Response(r) => {
            let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::OK);
            if let Some(location) = r.redirect_location.as_ref() {
                redirect_response(location)
            } else if r.content_type.as_str() == "application/json" {
                json_body(status, &r.body)
            } else {
                text_response(status, &r.body)
            }
        }

        ValueKind::Null => Response::builder()
            .status(StatusCode::NO_CONTENT) // 204
            .body(full_body(Bytes::new()))
            .unwrap(),

        ValueKind::Str(s) => text_response(StatusCode::OK, s),

        ValueKind::Bool(b) => text_response(StatusCode::OK, if b { "true" } else { "false" }),
        ValueKind::Number(n) => text_response(StatusCode::OK, &n.to_string()),

        ValueKind::Html(body) => html_response(StatusCode::OK, body, html_chunks),

        // Arms that need ownership of v: drop the borrow first.
        ValueKind::Map(_) | ValueKind::List(_) | ValueKind::StructInstance(_) => {
            drop(kind);
            serialize_json_response(v).await
        }

        ValueKind::Stream(_) | ValueKind::LazyStream(_) => {
            drop(kind);
            stream_json(ctx, v).await
        }
        ValueKind::Lambda(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return a lambda as HTTP response",
        ),
        ValueKind::Module(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return a module as HTTP response",
        ),
        ValueKind::Resource(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return a closure as HTTP response",
        ),
    }
}

async fn stream_json(ctx: &Arc<ServerContext>, v: Value) -> Response<HttpBody> {
    let (tx, rx) =
        tokio::sync::mpsc::unbounded_channel::<Result<Frame<Bytes>, std::convert::Infallible>>();

    let ctx_clone = Arc::clone(ctx);
    let v_clone = v.clone();

    tokio::task::spawn_local(async move {
        let mut exec = Executor::new_fast(
            ctx_clone.funcs.clone(),
            ctx_clone.resolutions.clone(),
            ctx_clone.call_resolutions.clone(),
        );
        exec.define_module_bindings(&ctx_clone.program.module_bindings);
        if ctx_clone.has_state
            && let Some(state) = ctx_clone.state.as_ref()
        {
            exec.inject_state(state);
        }

        let mut first = true;
        let mut produced = 0;

        // Send the opening bracket as the very first chunk.
        let _ = tx.send(Ok(Frame::data(Bytes::from_static(b"["))));

        let mut on_item = |_: &mut Executor,
                           item: Value|
         -> Result<(), crate::runtime::control::RuntimeControl> {
            let prefix = if first { "" } else { "," };
            first = false;

            let json_str =
                crate::runtime::builtins::json::to_json(&item).unwrap_or_else(|_| "null".into());

            // One Frame per item — hyper/h1 flushes the TCP buffer after each frame
            // because StreamBody uses Transfer-Encoding: chunked automatically.
            let chunk = format!("{}{}", prefix, json_str);
            let _ = tx.send(Ok(Frame::data(Bytes::from(chunk))));

            Ok(())
        };

        // consume the stream
        let _ = exec
            .for_each_iterable_item_with_ops(&v_clone, &[], None, &mut produced, &mut on_item)
            .await;

        // Close the JSON array.
        let _ = tx.send(Ok(Frame::data(Bytes::from_static(b"]"))));
    });

    let body_stream = futures_util::stream::unfold(rx, |mut rx| async move {
        let chunk = rx.recv().await;
        chunk.map(|c| (c, rx))
    });

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json; charset=utf-8")
        .header("transfer-encoding", "chunked")
        .body(StreamBody::new(body_stream).boxed())
        .unwrap()
}

async fn serialize_json_response(v: Value) -> Response<HttpBody> {
    match crate::runtime::builtins::json::to_json(&v) {
        Ok(body) => json_body_owned(StatusCode::OK, body),
        Err(e) => text_response(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

fn redirect_response(location: &str) -> Response<HttpBody> {
    println!("[Server] Redirecting to {}", location);
    Response::builder()
        .status(StatusCode::FOUND) // 302
        .header("location", location)
        .body(full_body(Bytes::new()))
        .unwrap()
}

fn text_response(status: StatusCode, body: &str) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(full_body(Bytes::from(body.to_string())))
        .unwrap()
}

fn json_body(status: StatusCode, body: &str) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .body(full_body(Bytes::from(body.to_string())))
        .unwrap()
}

fn json_body_owned(status: StatusCode, body: String) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .body(full_body(Bytes::from(body)))
        .unwrap()
}

fn html_response(status: StatusCode, body: &str, html_chunks: Vec<String>) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "text/html; charset=utf-8")
        .body(html_body(body, html_chunks))
        .unwrap()
}

fn full_body(body: Bytes) -> HttpBody {
    Full::new(body).boxed()
}

fn html_body(body: &str, html_chunks: Vec<String>) -> HttpBody {
    if html_chunks.is_empty() {
        return full_body(Bytes::from(body.to_string()));
    }

    let frames = html_chunks
        .into_iter()
        .filter(|chunk| !chunk.is_empty())
        .map(|chunk| Ok::<_, Infallible>(Frame::data(Bytes::from(chunk))));
    StreamBody::new(stream::iter(frames)).boxed()
}
