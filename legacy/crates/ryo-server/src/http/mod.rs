use std::{
    collections::HashMap,
    convert::Infallible,
    net::SocketAddr,
    panic::AssertUnwindSafe,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

use bytes::Bytes;
use futures_util::FutureExt;
use http_body_util::Full;
use hyper::{
    Request, Response,
    body::Incoming,
    http::{Method, StatusCode},
    service::service_fn,
};
use hyper_util::rt::TokioIo;
#[cfg(not(target_os = "macos"))]
use tokio::net::TcpListener;
use tokio::net::TcpStream;

use ryo_jit::JitCache;

use crate::jit_support::{acquire_jit_context, build_jit_context, release_jit_context};
use crate::routes::{RouteMatch, Router};
use ryo_compiler::ast::Program;
use ryo_runtime::{
    event_bus::{EventBus, SharedExecutorState},
    exec::{Executor, PendingEvent},
};
use ryo_value::value::Value;

mod body;
mod config;
mod connection;
mod context;
mod cors;
mod dispatch;
mod graphql_host;
#[cfg(feature = "profiling")]
mod profiling;
mod response;
mod route_plan;
mod routing;
mod security;
mod sse;
mod static_files;
mod streaming;
mod validation;

pub use self::config::ServerWebSocketConfig;

use self::body::*;
use self::config::*;
use self::connection::*;
use self::context::*;
use self::dispatch::*;
use self::response::*;
use self::route_plan::*;
use self::routing::*;
use self::security::*;
use self::streaming::*;
use self::validation::*;

pub use self::config::resolve_listen_addr;
pub use self::context::{PrebuiltHeaderSpec, PrebuiltResponseSpec, ServeOptions};

fn route_method_to_hyper(method: ryo_compiler::ast::HttpMethod) -> Method {
    match method {
        ryo_compiler::ast::HttpMethod::Get => Method::GET,
        ryo_compiler::ast::HttpMethod::Post => Method::POST,
        ryo_compiler::ast::HttpMethod::Put => Method::PUT,
        ryo_compiler::ast::HttpMethod::Patch => Method::PATCH,
        ryo_compiler::ast::HttpMethod::Delete => Method::DELETE,
        ryo_compiler::ast::HttpMethod::Head => Method::HEAD,
        ryo_compiler::ast::HttpMethod::Options => Method::OPTIONS,
    }
}

fn prebuilt_response_to_spec(
    method: &Method,
    path: &str,
    response: &PrebuiltResponse,
) -> PrebuiltResponseSpec {
    PrebuiltResponseSpec {
        method: method.as_str().to_string(),
        path: path.to_string(),
        status: response.status.as_u16(),
        body: String::from_utf8_lossy(&response.body).into_owned(),
        content_type: response
            .content_type
            .to_str()
            .unwrap_or_default()
            .to_string(),
        server: response.server.to_str().unwrap_or("ryo").to_string(),
        extra_headers: response
            .extra_headers
            .iter()
            .filter_map(|(name, value)| {
                Some(PrebuiltHeaderSpec {
                    name: name.as_str().to_string(),
                    value: value.to_str().ok()?.to_string(),
                })
            })
            .collect(),
    }
}

fn prebuilt_response_from_spec(
    spec: &PrebuiltResponseSpec,
) -> Option<(Method, String, PrebuiltResponse)> {
    let method = Method::from_bytes(spec.method.as_bytes()).ok()?;
    let status = StatusCode::from_u16(spec.status).ok()?;
    let body = Bytes::from(spec.body.clone());
    let content_type = hyper::header::HeaderValue::from_str(&spec.content_type).ok()?;
    let content_length = hyper::header::HeaderValue::from(body.len());
    let server = hyper::header::HeaderValue::from_str(&spec.server).ok()?;
    let extra_headers = spec
        .extra_headers
        .iter()
        .filter_map(|header| {
            let name = hyper::header::HeaderName::from_bytes(header.name.as_bytes()).ok()?;
            let value = hyper::header::HeaderValue::from_str(&header.value).ok()?;
            Some((name, value))
        })
        .collect();

    Some((
        method,
        spec.path.clone(),
        PrebuiltResponse {
            status,
            body,
            content_type,
            content_length,
            server,
            extra_headers,
        },
    ))
}

async fn build_prebuilt_responses(
    program: &Program,
    funcs: Arc<ryo_value::functions::FunctionRegistry>,
    flat_res: Arc<[Option<ryo_core::varref::VarRef>]>,
    flat_call: Arc<[Option<usize>]>,
    resource_values: &[(String, Value)],
    static_only: bool,
    jit_cache: Option<&Arc<JitCache>>,
) -> Vec<(Method, String, PrebuiltResponse)> {
    let mut cache = Vec::new();
    for route in &program.server.routes {
        if !route.prebuilt {
            continue;
        }
        if static_only
            && (!route.path_params.is_empty()
                || !route.query_params.is_empty()
                || route.uses_state
                || route.uses_body
                || route.uses_req
                || route.uses_query
                || route.uses_headers
                || route.uses_cookies)
        {
            continue;
        }

        let method = route_method_to_hyper(route.method);

        // Evaluate the handler once. Prefer the JIT-compiled native function:
        // for heavy CPU routes it's ~50× faster than the tree-walk executor, so
        // startup isn't dominated by *interpreting* the handler we already
        // compiled. Fall back to the executor when there's no native fn (or it
        // unexpectedly suspends — a prebuilt route must run to completion).
        let jit_key = (route.handler.span.start, route.handler.span.end);
        let jit_eval = jit_cache.and_then(|jc| jc.route_fns.get(&jit_key).map(|&p| (jc, p)));

        let (value, response_headers) = if let Some((jc, fn_ptr)) = jit_eval {
            let mut jit_ctx = build_jit_context(
                funcs.clone(),
                flat_res.clone(),
                flat_call.clone(),
                std::iter::empty::<(String, String)>(),
                std::iter::empty::<(String, String)>(),
                Value::null(),
                None,
                jc.has_memo_fns,
                jc.memo_fn_ptrs.clone(),
                None,
                jc.parallel_task_groups.clone(),
                jc.compiled_queries.clone(),
                Some(jc.clone()),
            );
            let raw = if route.handler.params.is_empty() {
                unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
            } else {
                let args = [Value::null().to_bits()];
                unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
            };
            if raw == ryo_jit::JIT_SUSPENDED {
                continue; // suspended (e.g. DB call) — not a prebuildable constant
            }
            let headers = std::mem::take(&mut jit_ctx.pending_headers);
            (Value::from_bits(raw), headers)
        } else {
            let mut exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
            exec.define_module_bindings(&program.module_bindings);
            for (rname, rval) in resource_values {
                exec.env_set(rname, rval.clone());
            }
            exec.set_async_events(true);
            exec.enable_html_chunk_recording();

            let Ok(value) = exec.execute_fn(&route.handler).await else {
                continue;
            };
            let response_headers = exec.take_response_headers();
            (value, response_headers)
        };
        // Serialize whatever the handler returned — an explicit `response(...)`,
        // a bare map/list (→ JSON), a string, etc. — exactly like the live
        // request path (`value_to_immediate`). Previously only explicit
        // `Response` values were cached, so prebuilt routes that returned a map
        // silently fell through to per-request execution.
        let imm = response::value_to_immediate(value).await;
        let body = Bytes::from(imm.body);
        let content_type = hyper::header::HeaderValue::from_static(imm.content_type);
        let content_length = hyper::header::HeaderValue::from(body.len());
        let mut server = hyper::header::HeaderValue::from_static("ryo");
        let mut extra_headers = Vec::new();
        if let Some(loc) = imm.location
            && let Ok(hv) = hyper::header::HeaderValue::from_str(&loc)
        {
            extra_headers.push((hyper::header::LOCATION, hv));
        }
        for (name, value) in response_headers {
            if let (Ok(header_name), Ok(header_value)) = (
                hyper::header::HeaderName::from_bytes(name.as_bytes()),
                hyper::header::HeaderValue::from_str(&value),
            ) {
                if header_name == hyper::header::SERVER {
                    server = header_value;
                } else {
                    extra_headers.push((header_name, header_value));
                }
            }
        }
        cache.push((
            method,
            route.path.clone(),
            PrebuiltResponse {
                status: StatusCode::from_u16(imm.status).unwrap_or(StatusCode::OK),
                body,
                content_type,
                content_length,
                server,
                extra_headers,
            },
        ));
    }
    cache
}

pub async fn build_prebuilt_response_specs(
    program: &Program,
    funcs: Arc<ryo_value::functions::FunctionRegistry>,
    flat_res: Arc<[Option<ryo_core::varref::VarRef>]>,
    flat_call: Arc<[Option<usize>]>,
) -> Vec<PrebuiltResponseSpec> {
    build_prebuilt_responses(program, funcs, flat_res, flat_call, &[], true, None)
        .await
        .into_iter()
        .map(|(method, path, response)| prebuilt_response_to_spec(&method, &path, &response))
        .collect()
}

enum AcceptedTransport {
    Plain(TcpStream),
    Tls(tokio_rustls::server::TlsStream<TcpStream>),
}

pub async fn serve(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<ryo_compiler::resolver::Resolver>,
    addr: SocketAddr,
    use_jit: bool,
    prebuilt_cache: Option<JitCache>,
    options: ServeOptions,
) -> Result<(), Box<dyn std::error::Error>> {
    raise_fd_limit(options.verbose);
    validate_virtual_server_hosts(&program)
        .map_err(|e| format!("Server host config error: {e}"))?;
    let tls_state = options
        .tls
        .as_ref()
        .map(crate::tls::ConfiguredTls::from_options)
        .transpose()
        .map_err(|e| format!("TLS config error: {e}"))?
        .map(Arc::new);

    // Record server start time for uptime tracking (#36, #40).
    ryo_runtime::metrics::record_server_start();

    let funcs = ryo_value::functions::build_registry_with_jit_blocked(
        &program,
        &resolver.blocking_fn_names,
        &resolver.jit_blocked_fn_names,
    );
    let (flat_res, flat_call) = resolver.build_flat_arrays();

    // Phase 2 wire-up: install the dense (ExprId → query_id) table once so
    // every Executor::new* sees it via GLOBAL_QUERY_RESOLUTIONS.get().cloned().
    // Without this, query_id_for_call always returns None, the compiled DB
    // path never fires, and every database.query(literal) site falls back
    // to row_to_map. Sized to the resolver's flat array (one slot per ExprId).
    {
        let query_resolutions = program
            .query_registry
            .build_dense_resolutions(flat_res.len());
        ryo_runtime::exec::install_global_query_resolutions(query_resolutions);
    }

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

        // Deep-freeze all state values: marks every nested container as immutable.
        // Any runtime attempt to mutate (field assign, index assign, push, insert, etc.)
        // will fail with a clear error pointing the user to Store.
        for value in state.values() {
            value.deep_freeze();
        }

        Some(Arc::new(state))
    } else {
        None
    };

    // Pre-build the `state` map Value once so per-request inject_state
    // doesn't re-construct the HashMap/RyoMap every time.
    let state_value: Option<Value> = server_state.as_ref().map(|s| {
        let map: HashMap<ryo_value::value::RcStr, Value> = s
            .iter()
            .map(|(k, v)| (Arc::<str>::from(k.as_str()), v.clone()))
            .collect();
        let val = Value::map(map);
        val.deep_freeze(); // freeze the `state` map itself too
        val
    });

    // ── Register all config services into the central config registry ──
    // Runs BEFORE ORM init so the ORM can look up its database connection
    // from `config database`. (Previously this block lived below mail
    // setup; moved here when the standalone `database { url, max }`
    // directive was removed in favour of `config database { driver, url }`.)
    ryo_value::config_registry::clear(); // reset between runs
    for cfg in &program.configs {
        match ryo_value::config_registry::build_from_decl(cfg) {
            Ok(svc) => {
                if options.verbose {
                    eprintln!(
                        "[config] Registered {} '{}' (test_only={})",
                        svc.kind, svc.name, svc.test_only
                    );
                }
                ryo_value::config_registry::register(svc);
            }
            Err(e) => {
                eprintln!(
                    "[config] FATAL: failed to boot config {} '{}': {}",
                    cfg.kind,
                    cfg.name.as_deref().unwrap_or("default"),
                    e
                );
                std::process::exit(1);
            }
        }
    }

    // ── Register every struct with a `model {}` block ──
    // Unconditional: a program may declare models without a database (the
    // first ORM call will surface a friendly runtime error). The earlier
    // gate on `program.database` would silently skip registration.
    for s in &program.structs {
        if let Some(model) = &s.model {
            use ryo_compiler::ast::CacheTrack;
            use ryo_compiler::ast::CacheWrite;
            use ryo_compiler::ast::FieldDirective;
            use ryo_compiler::ast::RelationKind;
            use ryo_db::orm::{
                OrmCacheConfig, OrmModelMeta, OrmRelation, OrmRelationKind, OrmTrack,
                OrmWriteStrategy, schema_fingerprint,
            };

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

            let fields_vec: Vec<String> = s.fields.iter().map(|f| f.name.clone()).collect();

            // Detect an optimistic-version column (a field named `version`).
            let version_field = fields_vec.iter().find(|f| f.as_str() == "version").cloned();

            // Translate the `cache { }` block into runtime cache config.
            let cache = model.cache.as_ref().map(|cb| OrmCacheConfig {
                ttl_ms: cb.ttl_ms,
                write: match cb.write {
                    CacheWrite::Refresh => OrmWriteStrategy::Refresh,
                    CacheWrite::Evict => OrmWriteStrategy::Evict,
                },
                schema_fp: schema_fingerprint(&fields_vec, &relations),
                track: match cb.track {
                    CacheTrack::Auto => OrmTrack::Auto,
                    CacheTrack::Hook => OrmTrack::Hook,
                    CacheTrack::Trigger => OrmTrack::Trigger,
                    CacheTrack::Off => OrmTrack::Off,
                },
            });

            ryo_db::orm::register_model(
                s.name.clone(),
                OrmModelMeta {
                    table: model.table.clone(),
                    primary_key: pk_field,
                    auto_increment_pk: auto_incr,
                    fields: fields_vec,
                    relations,
                    cache,
                    version_field,
                },
            );
        }
    }

    // ── Open the ORM's sqlite connection (other drivers go through the
    // registry directly at dispatch time) ──
    // For sqlite the ORM keeps using `__sqlite_open` + the per-conn
    // `orm::get_connection()` Value so the existing fast-path stmt cache
    // stays warm. Postgres and mysql don't need an eager open here — the
    // ORM resolves the ConfigService from the registry per call and
    // dispatches into `ryo_db::{postgres,mysql}::config_*`. Driver routing
    // lives in `orm_builtins::current_orm_driver`.
    if let Some(svc) = ryo_value::config_registry::get("database", "default") {
        match svc.driver() {
            Some("sqlite") => {
                let url = svc
                    .get_str("url")
                    .or_else(|| svc.get_str("path"))
                    .unwrap_or(":memory:");
                let max_conns = svc.get_num("max_connections").unwrap_or(10.0);
                let db_val = ryo_builtins::call_builtin(
                    "__sqlite_open",
                    &[
                        ryo_value::value::Value::str(url),
                        ryo_value::value::Value::number(max_conns),
                    ],
                )
                .await
                .ok_or("ORM: __sqlite_open returned None")?
                .map_err(|e| format!("ORM: failed to open database: {e}"))?;
                ryo_db::orm::set_connection(db_val);
            }
            Some("postgres" | "mysql") => {
                // Nothing to do — ORM dispatch resolves the ConfigService
                // on demand. `database.query(...)` shares the same path.
            }
            Some(other) => {
                eprintln!(
                    "[config] FATAL: `config database` driver '{other}' is not supported by the \
                     ORM (sqlite | postgres | mysql)"
                );
                std::process::exit(1);
            }
            None => {
                eprintln!(
                    "[config] FATAL: `config database` default is missing the `driver` field"
                );
                std::process::exit(1);
            }
        }
    }

    // Freeze ORM registry into an immutable snapshot for lock-free reads.
    ryo_db::orm::freeze();

    // Process mail configs — evaluate declarative config entries and register SMTP clients.
    for cfg in &program.configs {
        if cfg.kind == "mail" {
            let config_name = cfg.name.clone().unwrap_or_else(|| "default".to_string());

            // Lightweight expression evaluator for declarative config values.
            // Handles: string literals, number literals, bool literals,
            // env("KEY") calls, and secret("KEY") calls.
            let eval_str = |expr: &ryo_compiler::ast::Expr| -> Option<String> {
                use ryo_compiler::ast::ExprKind;
                match &expr.kind {
                    ExprKind::Str(s) => Some(s.clone()),
                    ExprKind::Call(callee, args) => {
                        if let ExprKind::Ident(fn_name) = &callee.kind {
                            let key = args.first().and_then(|a| {
                                if let ExprKind::Str(s) = &a.expr().kind {
                                    Some(s.clone())
                                } else {
                                    None
                                }
                            })?;
                            if fn_name.as_str() == "env" {
                                return std::env::var(&key).ok();
                            }
                            if fn_name.as_str() == "secret" {
                                return ryo_builtins::secrets::resolve(&key).ok().flatten();
                            }
                        }
                        None
                    }
                    _ => None,
                }
            };
            let eval_num = |expr: &ryo_compiler::ast::Expr| -> Option<f64> {
                if let ryo_compiler::ast::ExprKind::Number(n) = &expr.kind {
                    Some(*n)
                } else {
                    None
                }
            };
            let eval_bool = |expr: &ryo_compiler::ast::Expr| -> Option<bool> {
                if let ryo_compiler::ast::ExprKind::Bool(b) = &expr.kind {
                    Some(*b)
                } else {
                    None
                }
            };

            let mail_cfg = ryo_mail::extract_config(
                &config_name,
                &cfg.entries,
                &eval_str,
                &eval_num,
                &eval_bool,
            );
            ryo_mail::register(mail_cfg);
        }
    }

    // Eagerly probe every postgres config database so connection errors
    // are visible on startup rather than silently hanging on the first request.
    if let Err(e) = ryo_db::postgres::warmup_pg_pools().await {
        eprintln!("[ryo] FATAL: database startup failed: {e}");
        std::process::exit(1);
    }

    // Register HTTP client declarations.
    for client in &program.clients {
        use ryo_http_client::{EndpointMeta, HttpClientMeta};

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
                ryo_compiler::ast::HttpMethod::Get => "GET",
                ryo_compiler::ast::HttpMethod::Post => "POST",
                ryo_compiler::ast::HttpMethod::Put => "PUT",
                ryo_compiler::ast::HttpMethod::Patch => "PATCH",
                ryo_compiler::ast::HttpMethod::Delete => "DELETE",
                ryo_compiler::ast::HttpMethod::Head => "HEAD",
                ryo_compiler::ast::HttpMethod::Options => "OPTIONS",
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

        ryo_http_client::register_client(
            client.name.clone(),
            HttpClientMeta {
                base_url,
                headers,
                endpoints,
            },
        );
    }

    // ── Lifecycle: resource start blocks (declaration order) ────────
    // Each resource's `start` block is evaluated. The returned value is
    // stored so it can be passed to the `stop` block during teardown.
    // If any resource start fails, already-started resources are torn
    // down in reverse order and the server exits.
    let mut resource_values: Vec<(String, Value)> = Vec::new();
    for res in &program.resources {
        let mut res_exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        res_exec.define_module_bindings(&program.module_bindings);
        match res_exec.execute_block_pub(&res.start_body).await {
            Ok(val) => {
                if options.verbose {
                    eprintln!("[lifecycle] resource '{}' started", res.name);
                }
                resource_values.push((res.name.clone(), val));
            }
            Err(e) => {
                eprintln!(
                    "[lifecycle] FATAL: resource '{}' start failed: {}",
                    res.name, e
                );
                // Rollback: stop already-started resources in reverse order.
                for (rname, rval) in resource_values.iter().rev() {
                    // Find the matching ResourceDecl to get the stop block.
                    if let Some(rdecl) = program.resources.iter().find(|r| &r.name == rname)
                        && let Some(ref stop_block) = rdecl.stop
                    {
                        let mut stop_exec =
                            Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
                        stop_exec.define_module_bindings(&program.module_bindings);
                        stop_exec.env_set(&stop_block.param, rval.clone());
                        if let Err(se) = stop_exec.execute_block_pub(&stop_block.body).await {
                            eprintln!(
                                "[lifecycle] resource '{}' rollback stop error: {}",
                                rname, se
                            );
                        }
                    }
                }
                std::process::exit(1);
            }
        }
    }

    // ── Lifecycle: on start handlers (fatal on error) ────────────────
    for handler in program
        .server
        .lifecycle_handlers
        .iter()
        .filter(|h| h.event == ryo_compiler::ast::LifecycleEvent::Start)
    {
        let mut start_exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        start_exec.define_module_bindings(&program.module_bindings);
        if let Err(e) = start_exec.execute_block_pub(&handler.body).await {
            eprintln!("[lifecycle] FATAL: on start handler failed: {}", e);
            // Tear down resources in reverse order.
            for (rname, rval) in resource_values.iter().rev() {
                if let Some(rdecl) = program.resources.iter().find(|r| &r.name == rname)
                    && let Some(ref stop_block) = rdecl.stop
                {
                    let mut stop_exec =
                        Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
                    stop_exec.define_module_bindings(&program.module_bindings);
                    stop_exec.env_set(&stop_block.param, rval.clone());
                    if let Err(se) = stop_exec.execute_block_pub(&stop_block.body).await {
                        eprintln!(
                            "[lifecycle] resource '{}' rollback stop error: {}",
                            rname, se
                        );
                    }
                }
            }
            std::process::exit(1);
        }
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
        Some(crate::websocket::WsRouter::compile(
            &program.server.ws_routes,
        ))
    };
    let ws_shared_state = ws_router
        .as_ref()
        .map(|_| Arc::new(crate::websocket::WsSharedState::new()));

    // Use prebuilt AOT cache if provided, otherwise JIT-compile at startup.
    let jit_cache = if let Some(cache) = prebuilt_cache {
        let n = cache.route_fns.len();
        if n > 0 || !cache.fn_ptrs.is_empty() {
            Some(Arc::new(cache))
        } else {
            None
        }
    } else if use_jit {
        match JitCache::compile_routes(
            &program.server.routes,
            &program.server.ws_routes,
            &funcs,
            Some(&program.query_registry),
        ) {
            Ok(cache) => {
                let nr = cache.route_fns.len();
                let nf = cache.fn_ptrs.len();
                let nw = cache.ws_handler_fns.len();
                if nr > 0 || nf > 0 || nw > 0 {
                    if options.verbose {
                        println!(
                            "JIT: compiled {nr} route(s) + {nf} function(s) + {nw} ws handler(s) to native code"
                        );
                    }
                    Some(Arc::new(cache))
                } else {
                    if options.verbose {
                        println!("JIT: no routes compiled (all fall back to executor)");
                    }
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
    // `ryo build` can embed these response specs directly in the binary.
    // For `ryo run`, or for routes that could not be evaluated at build time,
    // we still evaluate explicit `prebuilt` routes once at startup.
    let mut prebuilt_responses: Vec<(Method, String, PrebuiltResponse)> = options
        .prebuilt_responses
        .iter()
        .filter_map(prebuilt_response_from_spec)
        .collect();
    let build_time_prebuilt_count = prebuilt_responses.len();

    let startup_prebuilt = build_prebuilt_responses(
        &program,
        funcs.clone(),
        flat_res.clone(),
        flat_call.clone(),
        &resource_values,
        false,
        jit_cache.as_ref(),
    )
    .await;
    for (method, path, response) in startup_prebuilt {
        if !prebuilt_responses
            .iter()
            .any(|(cached_method, cached_path, _)| cached_method == method && cached_path == &path)
        {
            prebuilt_responses.push((method, path, response));
        }
    }

    if options.verbose {
        if build_time_prebuilt_count > 0 {
            println!("Loaded {build_time_prebuilt_count} build-time prebuilt response(s)");
        }
        if !prebuilt_responses.is_empty() {
            println!(
                "Pre-built {} static route response(s)",
                prebuilt_responses.len()
            );
        }
    }

    let raw_prebuilt_responses: Vec<RawPrebuilt> = prebuilt_responses
        .iter()
        .map(|(method, path, resp)| {
            let status = resp.status;
            let reason = status.canonical_reason().unwrap_or("OK");
            let mut buf = Vec::with_capacity(256);
            buf.extend_from_slice(b"HTTP/1.1 ");
            buf.extend_from_slice(status.as_str().as_bytes());
            buf.extend_from_slice(b" ");
            buf.extend_from_slice(reason.as_bytes());
            buf.extend_from_slice(b"\r\ncontent-type: ");
            buf.extend_from_slice(resp.content_type.as_bytes());
            buf.extend_from_slice(b"\r\ncontent-length: ");
            buf.extend_from_slice(resp.content_length.as_bytes());
            buf.extend_from_slice(b"\r\nserver: ");
            buf.extend_from_slice(resp.server.as_bytes());
            buf.extend_from_slice(b"\r\ndate: ");
            let date_value_start = buf.len();
            buf.extend_from_slice(&get_raw_date_bytes());
            buf.extend_from_slice(b"\r\n");
            for (name, value) in &resp.extra_headers {
                buf.extend_from_slice(name.as_str().as_bytes());
                buf.extend_from_slice(b": ");
                buf.extend_from_slice(value.as_bytes());
                buf.extend_from_slice(b"\r\n");
            }
            buf.extend_from_slice(b"\r\n");
            buf.extend_from_slice(&resp.body);

            let prefix = format!("{} {} ", method.as_str(), path);
            RawPrebuilt {
                request_line_prefix: prefix.into_bytes().into_boxed_slice(),
                response: buf.into_boxed_slice(),
                date_value_start,
                status_code: resp.status.as_u16(),
            }
        })
        .collect();

    // ── Telemetry auto-instrumentation init ─────────────────────────
    let telemetry_service_name: Option<Arc<str>> = if let Some(ref telem) = program.server.telemetry
    {
        // Check enabled flag (defaults to true)
        if telem.enabled.unwrap_or(true) {
            let silent = telem.silent.unwrap_or(false);
            // Initialize exporters based on config
            let exporter_desc = match &telem.exporter {
                ryo_compiler::ast::TelemetryExporter::Console => {
                    ryo_builtins::telemetry::auto_init_console(None, silent);
                    "console()".to_string()
                }
                ryo_compiler::ast::TelemetryExporter::ConsoleFile(f) => {
                    ryo_builtins::telemetry::auto_init_console(Some(f.as_str()), silent);
                    format!("console({{file: \"{}\"}})", f)
                }
                ryo_compiler::ast::TelemetryExporter::Otlp(cfg) => {
                    // Initialize console as fallback display + OTLP sender
                    ryo_builtins::telemetry::auto_init_console(telem.file_path.as_deref(), silent);
                    ryo_builtins::telemetry::init_otlp_exporter(cfg, false);
                    format!("otlp(\"{}\")", cfg.endpoint)
                }
                ryo_compiler::ast::TelemetryExporter::OtlpGrpc(cfg) => {
                    ryo_builtins::telemetry::auto_init_console(telem.file_path.as_deref(), silent);
                    ryo_builtins::telemetry::init_otlp_exporter(cfg, true);
                    format!("otlp_grpc(\"{}\")", cfg.endpoint)
                }
                ryo_compiler::ast::TelemetryExporter::Prometheus(cfg) => {
                    ryo_builtins::telemetry::auto_init_console(telem.file_path.as_deref(), silent);
                    ryo_builtins::telemetry::init_prometheus_endpoint(cfg.port);
                    format!("prometheus({{port: {}}})", cfg.port)
                }
            };

            // Initialize per-signal exporters if configured
            if let Some(ref traces_exp) = telem.traces_exporter {
                ryo_builtins::telemetry::init_signal_exporter("traces", traces_exp);
            }
            if let Some(ref metrics_exp) = telem.metrics_exporter {
                ryo_builtins::telemetry::init_signal_exporter("metrics", metrics_exp);
            }
            if let Some(ref logs_exp) = telem.logs_exporter {
                ryo_builtins::telemetry::init_signal_exporter("logs", logs_exp);
            }

            // Store resource attributes
            if let Some(ref resource) = telem.resource {
                ryo_builtins::telemetry::set_resource_attributes(resource.clone());
            }

            if options.verbose {
                println!(
                    "Telemetry enabled: service={}, exporter={}",
                    telem.service_name, exporter_desc
                );
            }
            Some(Arc::from(telem.service_name.as_str()))
        } else {
            if options.verbose {
                println!("Telemetry configured but disabled");
            }
            None
        }
    } else {
        None
    };

    let server_config =
        Arc::new(resolve_server_config(&program).map_err(|e| format!("Server config error: {e}"))?);
    if let Ok(config_json) = serde_json::to_string_pretty(&*server_config) {
        if options.verbose {
            eprintln!("ryo: server config (effective)\n{}", config_json);
        }
        crate::admin::set_config_snapshot(config_json);
    }

    let rate_limiter = if server_config.rate_limit.enabled {
        Some(Arc::new(RateLimiter::new(
            server_config.rate_limit.max_requests,
            server_config.rate_limit_window(),
        )))
    } else {
        None
    };
    let conn_tracker = Arc::new(ConnectionTracker::new(
        server_config.max_conns_total,
        server_config.max_conns_per_ip,
    ));

    // Periodic cleanup of stale rate-limiter entries (every 2 min).
    // Uses a tokio task that terminates cleanly when the runtime shuts down.
    if let Some(ref rl) = rate_limiter {
        let rl = Arc::clone(rl);
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(std::time::Duration::from_secs(120));
            interval.tick().await; // first tick fires immediately, skip it
            loop {
                interval.tick().await;
                rl.cleanup();
            }
        });
    }

    // GraphQL endpoints are passed through unchanged. Resolvers and loaders
    // execute per-request via `GraphqlExecBridge` (see `graphql_exec.rs`);
    // boot-time pre-evaluation was removed because it cannot honor request
    // context (`keys`, `args`, `auth`) and double-fires side effects.
    let hydrated_graphql_endpoints = program.server.graphql.clone();

    let graphql_bridge = if !hydrated_graphql_endpoints.is_empty() {
        Some(crate::graphql_exec::GraphqlExecBridge {
            funcs: funcs.clone(),
            flat_res: flat_res.clone(),
            flat_call: flat_call.clone(),
            state: server_state.clone(),
            module_bindings: Arc::new(program.module_bindings.clone()),
        })
    } else {
        None
    };

    // Pre-compute which routes may block the event loop.
    // O(routes × body_size) at startup, zero cost per request.
    let blocking_route_spans: std::sync::Arc<std::collections::HashSet<(usize, usize)>> = {
        use ryo_compiler::resolver::Resolver;
        let mut spans = std::collections::HashSet::new();
        let blocking_names = &resolver.blocking_fn_names;
        for route in &program.server.routes {
            if Resolver::block_is_blocking(&route.handler.body, blocking_names) {
                spans.insert((route.handler.span.start, route.handler.span.end));
            }
        }
        for vserver in &program.servers {
            for route in &vserver.server.routes {
                if Resolver::block_is_blocking(&route.handler.body, blocking_names) {
                    spans.insert((route.handler.span.start, route.handler.span.end));
                }
            }
        }
        std::sync::Arc::new(spans)
    };

    let route_headers_by_span: std::collections::HashMap<
        (usize, usize),
        Arc<[(hyper::header::HeaderName, hyper::header::HeaderValue)]>,
    > = program
        .server
        .routes
        .iter()
        .filter_map(|route| {
            let typed: Vec<(hyper::header::HeaderName, hyper::header::HeaderValue)> = route
                .route_headers
                .iter()
                .filter_map(|(name, value)| {
                    let hn = hyper::header::HeaderName::from_bytes(name.as_bytes()).ok()?;
                    let hv = hyper::header::HeaderValue::from_str(value).ok()?;
                    Some((hn, hv))
                })
                .collect();
            if typed.is_empty() {
                None
            } else {
                Some((
                    (route.handler.span.start, route.handler.span.end),
                    typed.into(),
                ))
            }
        })
        .collect();

    let route_plans =
        build_route_execution_plans(&program.server.routes, &funcs, server_state.as_ref());
    if options.verbose && !route_plans.is_empty() {
        println!("Planned {} hot route execution path(s)", route_plans.len());
    }

    let prebuilt_bypass = !prebuilt_responses.is_empty()
        && rate_limiter.is_none()
        && !server_config.request_id.enabled
        && !server_config.cors.enabled
        && !server_config.csrf.enabled
        && !server_config.security_headers.enabled;

    #[cfg(target_os = "macos")]
    let acceptor_prebuilt_prefixes: Vec<Box<[u8]>> = if prebuilt_bypass && tls_state.is_none() {
        raw_prebuilt_responses
            .iter()
            .map(|p| p.request_line_prefix.clone())
            .collect()
    } else {
        Vec::new()
    };

    let request_arena_requested = std::env::var("RYO_ENABLE_REQUEST_ARENA")
        .ok()
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes" | "on"));

    // The per-request bumpalo arena assumes Values built during a request
    // do not outlive `arena_reset()`. The ORM relational cache breaks that
    // contract: `cache::put_node`/`put_collection` keep the Value across
    // requests, so the next `get_node` reads `Heap::Str(String)` whose
    // `String` was just `drop_in_place`d and whose backing Heap shell is
    // now bumpalo-reusable memory. That's the use-after-free observed in
    // `escape_json_to` (s.ptr=NULL, s.len=garbage) under
    // RYO_ENABLE_REQUEST_ARENA=1 + fetch_smoke.ryo.
    //
    // Until `Value::deep_clone_to_arc()` is wired into the cache write
    // path (so arena-backed entries get promoted before they escape), the
    // safe answer is: refuse to enable the arena when any struct has a
    // `model {}` block. Keep the env var honoured for non-ORM programs.
    let any_orm_model = program.structs.iter().any(|s| s.model.is_some());
    let request_arena_enabled = if request_arena_requested && any_orm_model {
        eprintln!(
            "[ryo] warning: RYO_ENABLE_REQUEST_ARENA was requested but this \
             program declares ORM `model {{}}` blocks. The per-request arena \
             is currently incompatible with the ORM relational cache (Values \
             stored via put_node/put_collection would outlive arena_reset, \
             causing use-after-free in JSON serialization). Disabling the \
             arena for safety. (Follow-up: deep_clone_to_arc at cache write.)"
        );
        false
    } else {
        request_arena_requested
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
        graphql_endpoints: hydrated_graphql_endpoints,
        ws_router,
        ws_shared_state,
        prebuilt_responses,
        prebuilt_bypass,
        telemetry_service_name,
        server_config,
        verbose: options.verbose,
        rate_limiter,
        conn_tracker,
        resource_values: Arc::new(resource_values),
        graphql_bridge,
        blocking_route_spans,
        route_headers_by_span: Arc::new(route_headers_by_span),
        route_plans: Arc::new(route_plans),
        has_tls: tls_state.is_some(),
        metrics_enabled: options.admin_port.is_some(),
        request_arena_enabled,
        raw_prebuilt_responses,
    });

    let shared = Arc::new(SharedExecutorState {
        funcs,
        resolutions: flat_res,
        call_resolutions: flat_call,
    });

    let event_bus = EventBus::start(shared.clone());

    // Start the scheduler (if a `schedule { ... }` block was defined).
    if let Some(schedule) = &program.schedule {
        ryo_runtime::scheduler::start(schedule, shared, event_bus.clone());
    }

    // ── Multi-core reactor ─────────────────────────────────────────────
    // Spawn N worker threads (one per CPU core), each with a dedicated
    // single-threaded tokio runtime + LocalSet.  Each worker owns its own
    // listening socket (SO_REUSEPORT when available), accepts directly,
    // and handles requests locally — no cross-thread socket dispatch path.
    let num_cores = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    let num_workers = (num_cores * ctx.server_config.worker_multiplier).max(1);
    // On macOS, SO_REUSEPORT routes all connections to the last-bound listener,
    // starving all other workers.  Use a single-acceptor dispatch model instead:
    // one thread does blocking accept() and round-robins connections to workers
    // via tokio::sync::mpsc channels.
    //
    // On Linux, SO_REUSEPORT hashes the source 4-tuple across listeners, giving
    // even distribution with zero overhead — keep direct accept.
    #[cfg(target_os = "macos")]
    let (worker_accept_sources, _acceptor_handle) = {
        let blocking_listener = bind_blocking_listener(addr)?;
        let use_triage = !acceptor_prebuilt_prefixes.is_empty() && num_workers > 1;

        if use_triage {
            // Triage mode: acceptor sends ALL connections to worker-0.
            // Worker-0 does async peek — if prebuilt, handles locally;
            // otherwise forwards to pool workers 1..N via channels.
            let (acceptor_tx, acceptor_rx) =
                tokio::sync::mpsc::channel::<(std::net::TcpStream, SocketAddr)>(256);

            let mut pool_senders = Vec::with_capacity(num_workers - 1);
            let mut sources: Vec<AcceptSource> = Vec::with_capacity(num_workers);

            // Pool channels for workers 1..N
            let mut pool_rxs = Vec::with_capacity(num_workers - 1);
            for _ in 1..num_workers {
                let (tx, rx) = tokio::sync::mpsc::channel::<(std::net::TcpStream, SocketAddr)>(256);
                pool_senders.push(tx);
                pool_rxs.push(rx);
            }

            // Worker-0 = Triage accept source
            sources.push(AcceptSource::Triage {
                input: acceptor_rx,
                pool_senders,
                prefixes: acceptor_prebuilt_prefixes,
                next_pool: std::cell::Cell::new(0),
            });

            // Workers 1..N = Channel accept sources
            for rx in pool_rxs {
                sources.push(AcceptSource::Channel(rx));
            }

            // Acceptor thread: send everything to worker-0
            let handle = std::thread::Builder::new()
                .name("ryo-acceptor".into())
                .spawn(move || {
                    loop {
                        if let Ok((stream, addr)) = blocking_listener.accept() {
                            let _ = stream.set_nonblocking(true);
                            let _ = acceptor_tx.try_send((stream, addr));
                        }
                    }
                })
                .expect("failed to spawn acceptor thread");

            if options.verbose {
                eprintln!(
                    "[server] triage mode: worker-0 peeks + {} pool workers (macOS)",
                    num_workers - 1
                );
            }
            (sources, Some(handle))
        } else {
            // Plain dispatch: round-robin all connections across all workers
            let mut senders = Vec::with_capacity(num_workers);
            let mut sources: Vec<AcceptSource> = Vec::with_capacity(num_workers);
            for _ in 0..num_workers {
                let (tx, rx) = tokio::sync::mpsc::channel::<(std::net::TcpStream, SocketAddr)>(256);
                senders.push(tx);
                sources.push(AcceptSource::Channel(rx));
            }

            let n = num_workers;
            let handle = std::thread::Builder::new()
                .name("ryo-acceptor".into())
                .spawn(move || {
                    let mut next = 0usize;
                    loop {
                        if let Ok((stream, addr)) = blocking_listener.accept() {
                            let _ = stream.set_nonblocking(true);
                            let _ = senders[next].try_send((stream, addr));
                            next = (next + 1) % n;
                        }
                    }
                })
                .expect("failed to spawn acceptor thread");

            if options.verbose {
                eprintln!(
                    "[server] dispatch mode: single acceptor → {num_workers} workers (macOS)"
                );
            }
            (sources, Some(handle))
        }
    };
    #[cfg(not(target_os = "macos"))]
    let (worker_accept_sources, _acceptor_handle): (
        Vec<std::net::TcpListener>,
        Option<std::thread::JoinHandle<()>>,
    ) = {
        let listeners = bind_worker_listeners(addr, num_workers, options.verbose)?;
        (listeners, None)
    };
    let route_statuses: Vec<ryo_runtime::metrics::RouteStartupStatus> = program
        .server
        .routes
        .iter()
        .map(|route| {
            let method = match route.method {
                ryo_compiler::ast::HttpMethod::Get => "GET",
                ryo_compiler::ast::HttpMethod::Post => "POST",
                ryo_compiler::ast::HttpMethod::Put => "PUT",
                ryo_compiler::ast::HttpMethod::Patch => "PATCH",
                ryo_compiler::ast::HttpMethod::Delete => "DELETE",
                ryo_compiler::ast::HttpMethod::Head => "HEAD",
                ryo_compiler::ast::HttpMethod::Options => "OPTIONS",
            };
            let key = (route.handler.span.start, route.handler.span.end);
            let jit = ctx
                .jit_cache
                .as_ref()
                .is_some_and(|cache| cache.route_fns.contains_key(&key));

            ryo_runtime::metrics::RouteStartupStatus {
                label: format!("{} {}", method, route.path),
                jit,
            }
        })
        .collect();

    ryo_runtime::metrics::emit_startup_banner(&ryo_runtime::metrics::BannerInfo {
        addr,
        tls: tls_state.is_some(),
        jit: use_jit,
    });
    if !options.verbose {
        ryo_runtime::metrics::emit_route_startup_modes(&route_statuses);
    }

    // ── Admin server (#37, #40, #41, #42) ──────────────────────────
    // Spawn a lightweight HTTP server on port 9090 for /healthz, /readyz,
    // /metrics (Prometheus) and /runtime without touching the main port.
    let admin_port = options.admin_port;
    if let Some(admin_port) = admin_port {
        crate::admin::start(admin_port, options.verbose);
    }

    // ── Lifecycle: on listening handlers (non-fatal) ─────────────────
    for handler in program
        .server
        .lifecycle_handlers
        .iter()
        .filter(|h| h.event == ryo_compiler::ast::LifecycleEvent::Listening)
    {
        let mut listen_exec = Executor::new_fast(
            ctx.funcs.clone(),
            ctx.resolutions.clone(),
            ctx.call_resolutions.clone(),
        );
        listen_exec.define_module_bindings(&program.module_bindings);
        if let Some(ref param_name) = handler.param {
            // Build info object: { addr, workers, pid }
            let mut info_map: HashMap<ryo_value::value::RcStr, Value> = HashMap::new();
            info_map.insert(Arc::from("addr"), Value::str(addr.to_string()));
            info_map.insert(Arc::from("workers"), Value::number(num_workers as f64));
            info_map.insert(Arc::from("pid"), Value::number(std::process::id() as f64));
            listen_exec.env_set(param_name, Value::map(info_map));
        }
        if let Err(e) = listen_exec.execute_block_pub(&handler.body).await {
            eprintln!("[lifecycle] on listening handler error (non-fatal): {}", e);
        }
    }

    // ── Pretty startup log to stdout ──────────────────────────────
    if options.verbose {
        let db_services: Vec<(String, String)> = ryo_value::config_registry::all_services()
            .into_iter()
            .filter(|(kind, _)| kind == "database")
            .map(|(_, name)| {
                let driver = ryo_value::config_registry::get("database", &name)
                    .and_then(|s| s.driver().map(|d| d.to_string()))
                    .unwrap_or_else(|| "unknown".into());
                (name, driver)
            })
            .collect();

        let jit_routes = ctx
            .jit_cache
            .as_ref()
            .map(|c| c.route_fns.len())
            .unwrap_or(0);
        let jit_fns = ctx.jit_cache.as_ref().map(|c| c.fn_ptrs.len()).unwrap_or(0);
        let prebuilt_routes = ctx.prebuilt_responses.len();
        let ws_routes = program.server.ws_routes.len();

        ryo_runtime::metrics::emit_startup_log(&ryo_runtime::metrics::StartupInfo {
            addr,
            admin_port,
            workers: num_workers,
            cores: num_cores,
            jit_routes,
            jit_fns,
            total_routes: program.server.routes.len(),
            blocking_routes: ctx.blocking_route_spans.len(),
            tls: options.tls.is_some(),
            db_services,
            ws_routes,
            prebuilt_routes,
            route_statuses,
        });
    }

    // ── Shutdown signal ──────────────────────────────────────────────
    let (shutdown_tx, shutdown_rx) = tokio::sync::watch::channel(false);
    let shutdown_verbose = options.verbose;
    tokio::spawn(async move {
        #[cfg(unix)]
        {
            use tokio::signal::unix::{SignalKind, signal};
            let mut sigterm =
                signal(SignalKind::terminate()).expect("failed to install SIGTERM handler");
            tokio::select! {
                _ = tokio::signal::ctrl_c() => {},
                _ = sigterm.recv() => {},
            }
        }
        #[cfg(not(unix))]
        {
            tokio::signal::ctrl_c().await.ok();
        }

        if shutdown_verbose {
            eprintln!("\nShutdown signal received, draining connections...");
        }
        // Mark readiness as false so /readyz returns 503 during drain (#41).
        ryo_runtime::metrics::set_shutting_down();
        let _ = shutdown_tx.send(true);
    });

    let mut worker_handles: Vec<std::thread::JoinHandle<()>> = Vec::with_capacity(num_workers);
    let mut worker_ready_rxs: Vec<tokio::sync::oneshot::Receiver<Result<(), String>>> =
        Vec::with_capacity(num_workers);

    for (worker_id, worker_input) in worker_accept_sources.into_iter().enumerate() {
        let (ready_tx, ready_rx) = tokio::sync::oneshot::channel::<Result<(), String>>();
        worker_ready_rxs.push(ready_rx);

        let ctx = ctx.clone();
        let event_bus = event_bus.clone();
        let tls_state = tls_state.clone();
        let mut shutdown_rx = shutdown_rx.clone();

        let handle = std::thread::Builder::new()
            .name(format!("ryo-worker-{worker_id}"))
            .spawn(move || {
                let rt = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .expect("failed to build worker runtime");

                let local = tokio::task::LocalSet::new();
                local.block_on(&rt, async move {
                    #[cfg(target_os = "macos")]
                    let mut accept_source = worker_input;
                    #[cfg(not(target_os = "macos"))]
                    let mut accept_source = match TcpListener::from_std(worker_input) {
                        Ok(l) => AcceptSource::Listener(l),
                        Err(e) => {
                            let _ = ready_tx.send(Err(format!(
                                "worker listener init failed on worker {worker_id}: {e}"
                            )));
                            return;
                        }
                    };

                    if let Err(e) = ryo_db::postgres::warmup_pg_worker_thread().await {
                        let _ = ready_tx.send(Err(e));
                        return;
                    }

                    // Phase 2 follow-up: pre-prepare every literal-SQL call
                    // site discovered by the compiler, on THIS worker's
                    // connection. Moves the ~0.5–2 ms `client.prepare(...)`
                    // cost out of the first request's critical path and
                    // tightens p95/p99 during the wrk warmup window.
                    // Failures are logged but non-fatal: a prepare error
                    // (schema drift) leaves the runtime to discover it
                    // lazily, with the same error message as before.
                    for q in ctx.program.query_registry.queries() {
                        let svc = match ryo_value::config_registry::get(
                            "database",
                            q.config_name.as_ref(),
                        ) {
                            Some(s) => s,
                            None => continue,
                        };
                        if svc.driver() != Some("postgres") {
                            continue;
                        }
                        if let Err(e) =
                            ryo_db::postgres::prepare_query_for_worker(&svc, q.query_id, &q.sql)
                                .await
                        {
                            eprintln!(
                                "[ryo-worker-{worker_id}] pre-prepare failed for query_id={} sql={:?}: {e}",
                                q.query_id, q.sql
                            );
                        }
                    }

                    // Phase 6.2: for every `let x: T = database.query_one(literal)`
                    // call site, validate that the result columns include every
                    // field declared on `type T { … }`. Catches schema drift at
                    // boot (same value sqlx's compile-check delivers), without
                    // the build-time DB requirement. Mismatch logs but doesn't
                    // refuse to start — the failing query will surface its
                    // missing-column behaviour at request time, exactly as it
                    // would have before Phase 6.2.
                    for (call_id, type_name) in ctx.program.query_registry.type_bindings() {
                        let Some(query_id) =
                            ctx.program.query_registry.query_id_for_call(call_id)
                        else {
                            continue;
                        };
                        let Some(q) = ctx.program.query_registry.get(query_id) else {
                            continue;
                        };
                        // Resolve the binding name against both user-declared
                        // `type T { … }` and `struct T { … }` — the field list
                        // lives in either of those two registries depending on
                        // which keyword the user wrote. Struct also picks up
                        // the shared slot layout below for the slot-decode path.
                        let field_names: Vec<&str> = if let Some(td) = ctx
                            .program
                            .types
                            .iter()
                            .find(|t| t.name == type_name)
                        {
                            td.fields.iter().map(|f| f.name.as_str()).collect()
                        } else if let Some(sd) = ctx
                            .program
                            .structs
                            .iter()
                            .find(|s| s.name == type_name)
                        {
                            sd.fields.iter().map(|f| f.name.as_str()).collect()
                        } else {
                            // Unknown name — resolver should already have errored.
                            continue;
                        };
                        let svc = match ryo_value::config_registry::get(
                            "database",
                            q.config_name.as_ref(),
                        ) {
                            Some(s) => s,
                            None => continue,
                        };
                        if svc.driver() != Some("postgres") {
                            continue;
                        }
                        // When the binding's name resolves to a declared
                        // `struct T { ... }`, hand the per-worker prepare
                        // the shared StructLayout so per-row decode emits
                        // a slot-backed StructInstance instead of RyoMap.
                        // Falls through to the RyoMap path for `type T { ... }`.
                        let struct_layout =
                            ctx.funcs.get_struct_layout(type_name).cloned();
                        if let Err(e) = ryo_db::postgres::prepare_typed_query_for_worker(
                            &svc,
                            query_id,
                            &q.sql,
                            type_name,
                            &field_names,
                            struct_layout,
                        )
                        .await
                        {
                            eprintln!(
                                "[ryo-worker-{worker_id}] typed-shape mismatch for query_id={query_id} type={type_name}: {e}"
                            );
                        }
                    }

                    let _ = ready_tx.send(Ok(()));

                    let mut http = hyper::server::conn::http1::Builder::new();
                    let conn_lifetime_timeout = ctx.server_config.conn_lifetime_timeout();
                    let request_timeout = ctx.server_config.request_timeout();
                    let rate_limit_retry_after = hyper::header::HeaderValue::from_str(
                        &((ctx.server_config.rate_limit.window_ms / 1000).max(1)).to_string(),
                    )
                    .ok();
                    http.keep_alive(true).pipeline_flush(true);

                    let conn_sem = ctx.server_config.max_conns_per_worker.map(|cap| {
                        std::sync::Arc::new(tokio::sync::Semaphore::new(cap))
                    });

                    loop {
                        tokio::select! {
                            _ = shutdown_rx.changed() => {
                                break;
                            }
                            result = accept_source.accept() => {
                                let (stream, peer_addr) = match result {
                                    Ok(v) => v,
                                    Err(e) => {
                                        eprintln!("worker accept error: {e}");
                                        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
                                        continue;
                                    }
                                };

                                let peer_ip = peer_addr.ip();

                                // ── Global + per-IP connection limit (#18, #19) ──
                                if !ctx.conn_tracker.try_admit(peer_ip) {
                                    drop(stream);
                                    continue;
                                }

                                let permit = if let Some(conn_sem) = conn_sem.as_ref() {
                                    match conn_sem.clone().try_acquire_owned() {
                                        Ok(p) => Some(p),
                                        Err(_) => {
                                            ctx.conn_tracker.release(peer_ip);
                                            drop(stream);
                                            continue;
                                        }
                                    }
                                } else {
                                    None
                                };

                                let _ = stream.set_nodelay(true);

                                // Fast path: try raw prebuilt BEFORE allocating
                                // DisconnectWatcher (saves a dup() syscall) and
                                // before entering hyper.  Uses peek() for the first
                                // read so if the request doesn't match a prebuilt
                                // route, the socket buffer is untouched and we fall
                                // through to the full Hyper path.
                                if ctx.prebuilt_bypass
                                    && !ctx.raw_prebuilt_responses.is_empty()
                                    && tls_state.is_none()
                                {
                                    let mut peek_buf = [0u8; 512];
                                    let is_prebuilt = match stream.peek(&mut peek_buf).await {
                                        Ok(n) if n > 0 => {
                                            let first_line_end = peek_buf[..n].iter().position(|&b| b == b'\r').unwrap_or(n);
                                            ctx.raw_prebuilt_responses
                                                .iter()
                                                .any(|p| peek_buf[..first_line_end].starts_with(&p.request_line_prefix))
                                        }
                                        _ => false,
                                    };
                                    if is_prebuilt {
                                        let ctx_pb = ctx.clone();
                                        let metrics = ctx.metrics_enabled;
                                        let pb_peer_ip = peer_ip;
                                        tokio::task::spawn_local(async move {
                                            let mut stream = stream;
                                            try_raw_prebuilt_connection(
                                                &mut stream,
                                                &ctx_pb.raw_prebuilt_responses,
                                                metrics,
                                            )
                                            .await;
                                            ctx_pb.conn_tracker.release(pb_peer_ip);
                                            drop(permit);
                                        });
                                        continue;
                                    }
                                }

                                let client_closed = Arc::new(AtomicBool::new(false));
                                let disconnect_watcher = DisconnectWatcher::from_stream(&stream);

                                let (accepted_transport, tls_request_info, negotiated_http2) =
                                    if let Some(tls_state) = tls_state.as_ref() {
                                        let acceptor = tls_state.acceptor();
                                        match crate::tls::accept_with_meta(&acceptor, stream).await {
                                            Ok((tls_stream, handshake_meta)) => {
                                                let tls_request_info = Arc::new(TlsRequestInfo {
                                                    sni: handshake_meta.sni,
                                                    reject_sni_host_mismatch: tls_state
                                                        .reject_sni_host_mismatch(),
                                                });
                                                (
                                                    AcceptedTransport::Tls(tls_stream),
                                                    Some(tls_request_info),
                                                    handshake_meta.alpn.as_deref() == Some("h2"),
                                                )
                                            }
                                            Err(e) => {
                                                ctx.conn_tracker.release(peer_ip);
                                                eprintln!("tls accept failed: {e}");
                                                drop(permit);
                                                continue;
                                            }
                                        }
                                    } else {
                                        (AcceptedTransport::Plain(stream), None, false)
                                    };

                                let ctx_svc = ctx.clone();
                                let ctx_conn = ctx.clone();
                                let event_bus = event_bus.clone();
                                let conn_peer_ip = peer_ip;
                                let tls_request_info_for_service = tls_request_info.clone();
                                let rate_limit_retry_after_for_service = rate_limit_retry_after.clone();
                                let client_closed_for_service = client_closed.clone();
                                let disconnect_watcher_for_service = disconnect_watcher.clone();

                                let svc = service_fn(move |req: Request<Incoming>| {
                                    let ctx = ctx_svc.clone();
                                    let event_bus = event_bus.clone();
                                    let tls_info = tls_request_info_for_service.clone();
                                    let timeout_opt = request_timeout;
                                    let rate_limit_retry_after = rate_limit_retry_after_for_service.clone();
                                    let client_closed = client_closed_for_service.clone();
                                    let disconnect_watcher = disconnect_watcher_for_service.clone();
                                    async move {
                                        // ── Ultra-fast prebuilt bypass ──
                                        // Checked FIRST: skips extensions insert, rate-limiter,
                                        // and full handler. Pre-built HeaderMap clone replaces
                                        // per-header construction. No Box allocation.
                                        if ctx.prebuilt_bypass
                                            && let Some(cached) = ctx.find_prebuilt(req.method(), req.uri().path()) {
                                                #[cfg(feature = "trace")]
                                                eprintln!("[TRACE][BUILT ] service_fn prebuilt hit: {} {}", req.method().as_str(), req.uri().path());
                                                let mut resp = Response::new(
                                                    HttpBody::Full(Full::new(cached.body.clone())),
                                                );
                                                *resp.status_mut() = cached.status;
                                                let h = resp.headers_mut();
                                                h.reserve(4 + cached.extra_headers.len());
                                                h.insert(hyper::header::CONTENT_TYPE, cached.content_type.clone());
                                                h.insert(hyper::header::CONTENT_LENGTH, cached.content_length.clone());
                                                h.insert(hyper::header::SERVER, cached.server.clone());
                                                h.insert(hyper::header::DATE, get_date_header_value());
                                                for (name, value) in &cached.extra_headers {
                                                    h.insert(name.clone(), value.clone());
                                                }
                                                if ctx.metrics_enabled {
                                                    ryo_runtime::metrics::record_request(
                                                        std::time::Duration::ZERO,
                                                        resp.status().as_u16(),
                                                    );
                                                }
                                                return Ok::<_, Infallible>(resp);
                                            }

                                        // ── Slow path: full request processing ──
                                        let mut req = req;
                                        if let Some(tls_request_info) = tls_info {
                                            req.extensions_mut().insert(tls_request_info);
                                        }
                                        req.extensions_mut().insert(ClientDisconnectFlag(client_closed.clone()));
                                        if let Some(disconnect_watcher) = disconnect_watcher {
                                            req.extensions_mut().insert(disconnect_watcher);
                                        }

                                        // ── Per-request rate limit check ──
                                        if let Some(ref limiter) = ctx.rate_limiter
                                            && !limiter.check(conn_peer_ip)
                                        {
                                            #[cfg(feature = "trace")]
                                            eprintln!("[TRACE][429   ] rate limit hit for {:?}", conn_peer_ip);
                                            let mut resp = text_response(
                                                StatusCode::TOO_MANY_REQUESTS,
                                                "Rate limit exceeded",
                                            );
                                            if let Some(retry_after) = rate_limit_retry_after.as_ref() {
                                                resp.headers_mut().insert(
                                                    hyper::header::RETRY_AFTER,
                                                    retry_after.clone(),
                                                );
                                            }
                                            apply_security_headers(
                                                &mut resp,
                                                &ctx.server_config.security_headers,
                                            );
                                            return Ok::<_, Infallible>(resp);
                                        }

                                        let req_start = if ctx.metrics_enabled {
                                            Some(std::time::Instant::now())
                                        } else {
                                            None
                                        };
                                        let result = AssertUnwindSafe(async {
                                            if let Some(timeout) = timeout_opt {
                                                match tokio::time::timeout(
                                                    timeout,
                                                    handle_fast(&ctx, event_bus, req),
                                                )
                                                .await
                                                {
                                                    Ok(resp) => resp,
                                                    Err(_) => {
                                                        #[cfg(feature = "trace")]
                                                        eprintln!("[TRACE][504   ] global request timeout");
                                                        text_response(
                                                            StatusCode::GATEWAY_TIMEOUT,
                                                            "Request timed out",
                                                        )
                                                    }
                                                }
                                            } else {
                                                handle_fast(&ctx, event_bus, req).await
                                            }
                                        })
                                        .catch_unwind()
                                        .await;
                                        let response = match result {
                                            Ok(resp) => resp,
                                            Err(_) => {
                                                #[cfg(feature = "trace")]
                                                eprintln!("[TRACE][PANIC ] handler panicked → 500");
                                                eprintln!(
                                                    "Panic caught in request handler — returning 500"
                                                );
                                                // Increment panic counter (#45).
                                                ryo_runtime::metrics::record_panic();
                                                text_response(
                                                    StatusCode::INTERNAL_SERVER_ERROR,
                                                    "Internal Server Error",
                                                )
                                            }
                                        };
                                        let mut response = response;
                                        if !response.headers().contains_key(hyper::header::DATE) {
                                            response.headers_mut().insert(
                                                hyper::header::DATE,
                                                get_date_header_value(),
                                            );
                                        }
                                        if !response.headers().contains_key(hyper::header::SERVER) {
                                            response.headers_mut().insert(
                                                hyper::header::SERVER,
                                                hyper::header::HeaderValue::from_static("ryo"),
                                            );
                                        }
                                        // Record RED metrics only when admin/metrics is enabled.
                                        if let Some(start) = req_start {
                                            ryo_runtime::metrics::record_request(
                                                start.elapsed(),
                                                response.status().as_u16(),
                                            );
                                        }
                                        Ok::<_, Infallible>(response)
                                    }
                                });

                                let http_clone = http.clone();
                                tokio::task::spawn_local(async move {
                                    match accepted_transport {
                                        AcceptedTransport::Plain(stream) => {
                                            let io = TokioIo::new(CancelOnDisconnectIo::new(
                                                stream,
                                                client_closed.clone(),
                                            ));
                                            let conn = http_clone.serve_connection(io, svc).with_upgrades();
                                            drive_connection(conn, conn_lifetime_timeout, conn_peer_ip, "http").await;
                                        }
                                        AcceptedTransport::Tls(stream) => {
                                            let io = TokioIo::new(CancelOnDisconnectIo::new(
                                                stream,
                                                client_closed.clone(),
                                            ));
                                            if negotiated_http2 {
                                                let conn = hyper::server::conn::http2::Builder::new(
                                                    LocalTokioExecutor,
                                                )
                                                .serve_connection(io, svc);
                                                drive_connection(conn, conn_lifetime_timeout, conn_peer_ip, "https(h2)").await;
                                            } else {
                                                let conn =
                                                    http_clone.serve_connection(io, svc).with_upgrades();
                                                drive_connection(conn, conn_lifetime_timeout, conn_peer_ip, "https(h1)").await;
                                            }
                                        }
                                    }
                                    client_closed.store(true, Ordering::Relaxed);
                                    ctx_conn.conn_tracker.release(conn_peer_ip);
                                    drop(permit);
                                });
                            }
                        }
                    }

                    // Shutdown: wait for all in-flight connections to complete
                    // before returning from block_on (otherwise LocalSet drops
                    // and cancels remaining spawn_local tasks).
                    if let (Some(conn_sem), Some(max_conns_cap)) = (
                        conn_sem.as_ref(),
                        ctx.server_config.max_conns_per_worker,
                    ) {
                        let _ = tokio::time::timeout(
                            DRAIN_TIMEOUT,
                            conn_sem.acquire_many(max_conns_cap as u32),
                        )
                        .await;
                    }
                });
            })
            .expect("failed to spawn worker thread");
        worker_handles.push(handle);
    }

    for (worker_id, ready_rx) in worker_ready_rxs.into_iter().enumerate() {
        match ready_rx.await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => {
                eprintln!(
                    "[ryo] FATAL: postgres worker warmup failed on worker {}: {}",
                    worker_id, e
                );
                std::process::exit(1);
            }
            Err(_) => {
                eprintln!(
                    "[ryo] FATAL: postgres worker warmup status channel closed on worker {}",
                    worker_id
                );
                std::process::exit(1);
            }
        }
    }

    // Wait for shutdown signal while workers accept directly.
    let mut shutdown_wait_rx = shutdown_rx.clone();
    let _ = shutdown_wait_rx.changed().await;

    // ── Lifecycle: on shutdown handlers (non-fatal) ────────────────
    for handler in program
        .server
        .lifecycle_handlers
        .iter()
        .filter(|h| h.event == ryo_compiler::ast::LifecycleEvent::Shutdown)
    {
        let mut sd_exec = Executor::new_fast(
            ctx.funcs.clone(),
            ctx.resolutions.clone(),
            ctx.call_resolutions.clone(),
        );
        sd_exec.define_module_bindings(&program.module_bindings);
        if let Some(ref param_name) = handler.param {
            let mut ctx_map: HashMap<ryo_value::value::RcStr, Value> = HashMap::new();
            ctx_map.insert(Arc::from("reason"), Value::str("signal"));
            sd_exec.env_set(param_name, Value::map(ctx_map));
        }
        if let Err(e) = sd_exec.execute_block_pub(&handler.body).await {
            eprintln!("[lifecycle] on shutdown handler error (non-fatal): {}", e);
        }
    }

    // Graceful drain: workers stop accepting on shutdown signal and
    // then finish in-flight connections before exiting.

    // Signal WebSocket connections to send close frames.
    if let Some(ref ws_state) = ctx.ws_shared_state {
        ws_state.signal_shutdown();
    }

    if options.verbose {
        eprintln!("Waiting up to {DRAIN_TIMEOUT:?} for in-flight requests...");
    }

    // Join worker threads with a timeout — workers exit as soon as all their
    // in-flight connections complete (no fixed sleep).
    let _ = tokio::time::timeout(DRAIN_TIMEOUT, async {
        tokio::task::spawn_blocking(move || {
            let _drain = ryo_value::gc::DrainGcOnDrop;
            for handle in worker_handles {
                let _ = handle.join();
            }
        })
        .await
    })
    .await;

    // ── Lifecycle: on drained handlers (non-fatal) ───────────────────
    for handler in program
        .server
        .lifecycle_handlers
        .iter()
        .filter(|h| h.event == ryo_compiler::ast::LifecycleEvent::Drained)
    {
        let mut dr_exec = Executor::new_fast(
            ctx.funcs.clone(),
            ctx.resolutions.clone(),
            ctx.call_resolutions.clone(),
        );
        dr_exec.define_module_bindings(&program.module_bindings);
        if let Some(ref param_name) = handler.param {
            let mut ctx_map: HashMap<ryo_value::value::RcStr, Value> = HashMap::new();
            ctx_map.insert(Arc::from("cleanly"), Value::bool_(true));
            ctx_map.insert(Arc::from("aborted"), Value::number(0.0));
            dr_exec.env_set(param_name, Value::map(ctx_map));
        }
        if let Err(e) = dr_exec.execute_block_pub(&handler.body).await {
            eprintln!("[lifecycle] on drained handler error (non-fatal): {}", e);
        }
    }

    // ── Lifecycle: resource stop blocks (reverse declaration order) ──
    for (rname, rval) in ctx.resource_values.iter().rev() {
        if let Some(rdecl) = program.resources.iter().find(|r| &r.name == rname)
            && let Some(ref stop_block) = rdecl.stop
        {
            let mut stop_exec = Executor::new_fast(
                ctx.funcs.clone(),
                ctx.resolutions.clone(),
                ctx.call_resolutions.clone(),
            );
            stop_exec.define_module_bindings(&program.module_bindings);
            stop_exec.env_set(&stop_block.param, rval.clone());
            if let Err(e) = stop_exec.execute_block_pub(&stop_block.body).await {
                eprintln!(
                    "[lifecycle] resource '{}' stop error (non-fatal): {}",
                    rname, e
                );
            } else if options.verbose {
                eprintln!("[lifecycle] resource '{}' stopped", rname);
            }
        }
    }

    // ── Lifecycle: config cleanup (auto-closure) ─────────────────────
    ryo_value::config_registry::shutdown_all();
    if options.verbose {
        eprintln!("[lifecycle] config services shut down");
    }

    // ── Lifecycle: on stop handlers (non-fatal) ──────────────────────
    for handler in program
        .server
        .lifecycle_handlers
        .iter()
        .filter(|h| h.event == ryo_compiler::ast::LifecycleEvent::Stop)
    {
        let mut stop_exec = Executor::new_fast(
            ctx.funcs.clone(),
            ctx.resolutions.clone(),
            ctx.call_resolutions.clone(),
        );
        stop_exec.define_module_bindings(&program.module_bindings);
        if let Err(e) = stop_exec.execute_block_pub(&handler.body).await {
            eprintln!("[lifecycle] on stop handler error (non-fatal): {}", e);
        }
    }

    if options.verbose {
        eprintln!("Server shut down.");
    }
    Ok(())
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
    resolver: Arc<ryo_compiler::resolver::Resolver>,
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
pub async fn execute_route_for_test(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<ryo_compiler::resolver::Resolver>,
    path: String,
    method_h: Method,
    query: Option<String>,
    body: Option<Value>,
    use_jit: bool,
) -> Result<(Value, Vec<String>, Vec<PendingEvent>), String> {
    let funcs = ryo_value::functions::build_registry_with_jit_blocked(
        &program,
        &resolver.blocking_fn_names,
        &resolver.jit_blocked_fn_names,
    );
    let (flat_res, flat_call) = resolver.build_flat_arrays();
    let has_state = !program.server.state.is_empty();

    // Register HTTP client declarations (evaluate base_url / headers expressions).
    if !program.clients.is_empty() {
        let mut client_exec =
            Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        client_exec.define_module_bindings(&program.module_bindings);

        for client in &program.clients {
            use ryo_http_client::{EndpointMeta, HttpClientMeta};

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
                    ryo_compiler::ast::HttpMethod::Get => "GET",
                    ryo_compiler::ast::HttpMethod::Post => "POST",
                    ryo_compiler::ast::HttpMethod::Put => "PUT",
                    ryo_compiler::ast::HttpMethod::Patch => "PATCH",
                    ryo_compiler::ast::HttpMethod::Delete => "DELETE",
                    ryo_compiler::ast::HttpMethod::Head => "HEAD",
                    ryo_compiler::ast::HttpMethod::Options => "OPTIONS",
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

            ryo_http_client::register_client(
                client.name.clone(),
                HttpClientMeta {
                    base_url,
                    headers,
                    endpoints,
                },
            );
        }
    }

    let server_state: Option<Arc<HashMap<String, Value>>> = if has_state {
        let mut init_exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        init_exec.define_module_bindings(&program.module_bindings);
        let state = init_exec
            .evaluate_state(&program.server.state)
            .await
            .map_err(|e| format!("State init error: {e}"))?;

        // Deep-freeze all state values for runtime immutability enforcement.
        for value in state.values() {
            value.deep_freeze();
        }

        Some(Arc::new(state))
    } else {
        None
    };

    let jit_cache: Option<JitCache> = if use_jit {
        match JitCache::compile_routes(
            &program.server.routes,
            &program.server.ws_routes,
            &funcs,
            Some(&program.query_registry),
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
    let query_map = crate::query::parse_query(&query_str);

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

    let req_val = build_request_value(
        &method_h,
        &path,
        &query_map,
        &body_val,
        &empty_headers,
        None,
        None,
    );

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
                // Skip `req`/`next` in params: they are always bound above; call-site args
                // correspond only to the extra declared params.
                let extra_params = mw_decl
                    .params
                    .iter()
                    .filter(|p| p.name != "req" && p.name != "next");
                for (param, arg_expr) in extra_params.zip(mw_ref.args.iter()) {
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
            let no_cache: Option<std::sync::Arc<ryo_jit::JitCache>> = None;
            let mut jit_ctx = acquire_jit_context(
                &funcs,
                &flat_res,
                &flat_call,
                path_params.iter().cloned(),
                query_map.iter().map(|(k, v)| (k.clone(), v.clone())),
                body_val.clone(),
                server_state.clone(),
                cache.has_memo_fns,
                &cache.memo_fn_ptrs,
                None,
                &cache.parallel_task_groups,
                &cache.compiled_queries,
                &no_cache,
            );
            let raw = if route.handler.params.is_empty() {
                unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
            } else {
                let args = [req_val.to_bits()];
                unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), args.len() as u32) }
            };
            let result = Value::from_bits(raw);
            release_jit_context(jit_ctx);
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
        exec.execute_fn_with_owned_args(&route.handler, vec![req_val])
            .await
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
    resolver: Arc<ryo_compiler::resolver::Resolver>,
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

    let query_map = crate::query::parse_query(&query.unwrap_or("".into()));
    let body_value =
        match prepare_route_body(program.as_ref(), &route, body.unwrap_or_else(Value::null)) {
            Ok(value) => value,
            Err(response) => return Ok((response, Vec::new())),
        };

    let funcs = ryo_value::functions::build_registry_with_jit_blocked(
        &program,
        &resolver.blocking_fn_names,
        &resolver.jit_blocked_fn_names,
    );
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
        let funcs2 = ryo_value::functions::build_registry_with_jit_blocked(
            &program,
            &resolver.blocking_fn_names,
            &resolver.jit_blocked_fn_names,
        );
        let mut init_exec = Executor::new(
            funcs2,
            resolver.resolutions.clone(),
            resolver.call_resolutions.clone(),
        );
        init_exec.define_module_bindings(&program.module_bindings);
        let state = futures::executor::block_on(init_exec.evaluate_state(&program.server.state))?;

        // Deep-freeze all state values for runtime immutability enforcement.
        for value in state.values() {
            value.deep_freeze();
        }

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
        let req_val = build_request_value(
            &method_h,
            &path,
            &query_map,
            &body_value,
            &empty_headers,
            None,
            None,
        );
        futures::executor::block_on(exec.execute_fn_with_owned_args(&route.handler, vec![req_val]))
    } else {
        futures::executor::block_on(exec.execute_fn(&route.handler))
    }
    .map_err(|e| e.to_string())?;
    let pending = exec.take_pending_events();
    Ok((result, pending))
}
