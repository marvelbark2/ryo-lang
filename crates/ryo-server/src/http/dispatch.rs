use std::sync::Arc;

use bytes::Bytes;
use http_body_util::{BodyExt, Limited};
use hyper::{
    Request, Response,
    body::Incoming,
    header::CONTENT_TYPE,
    http::{Method, StatusCode},
};

use crate::{
    http::{
        graphql_host::find_graphql_endpoint_for_request,
        response::{
            full_body, graphql_response, json_error_response, normalize_value_to_http,
            text_response, to_http_method,
        },
    },
    routes::{ERR_INVALID_HOST, ERR_UNKNOWN_HOST},
};
use ryo_runtime::event_bus::EventBus;
use ryo_value::value::{Value, ValueKind};

use super::body::*;
use super::connection::*;
use super::context::*;
use super::cors::*;
use super::graphql_host::is_tls_host_mismatch;
use super::routing::*;
use super::security::*;
use super::sse::*;
use super::static_files::*;
use super::streaming::*;
use super::validation::*;

#[cfg(feature = "profiling")]
use super::profiling;

pub async fn handle_fast(
    ctx: &Arc<ServerContext>,
    event_bus: EventBus,
    req: Request<Incoming>,
) -> Response<HttpBody> {
    let req_id = if ctx.server_config.request_id.enabled {
        Some(generate_request_id())
    } else {
        None
    };
    if ctx.server_config.request_id.enabled {
        REQUEST_ID.with(|r| *r.borrow_mut() = req_id.clone());
    }
    let request_origin = if ctx.server_config.cors.enabled {
        req.headers()
            .get(hyper::header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.to_string())
    } else {
        None
    };

    #[cfg(feature = "trace")]
    eprintln!(
        "[TRACE][REQ   ] {} {}",
        req.method().as_str(),
        req.uri().path()
    );

    if ctx.has_tls {
        match is_tls_host_mismatch(
            req.headers(),
            req.extensions()
                .get::<Arc<TlsRequestInfo>>()
                .map(Arc::as_ref),
        ) {
            Ok(true) => {
                let mut resp =
                    text_response(StatusCode::MISDIRECTED_REQUEST, "misdirected request");
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    None,
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, false);
                return resp;
            }
            Err(ERR_INVALID_HOST) => {
                let mut resp = text_response(StatusCode::BAD_REQUEST, "invalid host");
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    None,
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, false);
                return resp;
            }
            _ => {}
        }
    }

    let request_start = if ctx.verbose {
        Some(std::time::Instant::now())
    } else {
        None
    };

    if req.method() == Method::OPTIONS && ctx.server_config.cors.enabled {
        #[cfg(feature = "trace")]
        eprintln!("[TRACE][CORS  ] OPTIONS preflight: {}", req.uri().path());
        let preflight_path = req.uri().path();
        let requested_method = req
            .headers()
            .get("access-control-request-method")
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.parse::<Method>().ok());
        let preflight_origins = requested_method
            .as_ref()
            .and_then(to_http_method)
            .and_then(|method| ctx.router.find(method, preflight_path))
            .and_then(|rm| rm.route.cors_origins.as_ref().cloned())
            .or_else(|| {
                ["GET", "POST", "PUT", "PATCH", "DELETE", "HEAD"]
                    .iter()
                    .filter_map(|method| method.parse::<Method>().ok())
                    .filter_map(|method| to_http_method(&method))
                    .find_map(|method| {
                        ctx.router
                            .find(method, preflight_path)
                            .and_then(|rm| rm.route.cors_origins.as_ref().cloned())
                    })
            });

        let mut resp = Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(full_body(Bytes::new()))
            .unwrap_or_else(|_| Response::new(full_body(Bytes::new())));
        apply_cors_preflight_headers(
            &mut resp,
            &ctx.server_config.cors,
            &ctx.server_config.request_id,
            preflight_origins.as_deref(),
            request_origin.as_deref(),
        );
        apply_request_id_header(&mut resp, &ctx.server_config.request_id, req_id.as_deref());
        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
        return resp;
    }

    let has_ws_or_graphql = ctx.ws_router.is_some() || !ctx.graphql_endpoints.is_empty();
    let is_ws_upgrade = has_ws_or_graphql && crate::websocket::is_ws_upgrade(&req);
    if let Some(ref ws_router) = ctx.ws_router
        && is_ws_upgrade
    {
        let path = req.uri().path().to_string();
        let query = req.uri().query().map(|q| q.to_string());
        #[cfg(feature = "trace")]
        eprintln!("[TRACE][WS    ] WebSocket upgrade: {}", path);
        if let Some((route, path_params)) = ws_router.find(&path) {
            let Some(ws_state) = ctx.ws_shared_state.clone() else {
                let mut resp = text_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    "WebSocket state not initialized",
                );
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    None,
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                return resp;
            };
            let ws_uses_state = ctx.has_state && route.uses_state;
            let server_state = if ws_uses_state {
                ctx.state.clone()
            } else {
                None
            };
            let server_state_value = if ws_uses_state {
                ctx.state_value.clone()
            } else {
                None
            };
            let resp = crate::websocket::handle_ws_upgrade(
                req,
                route,
                path_params,
                query,
                ctx.funcs.clone(),
                ctx.resolutions.clone(),
                ctx.call_resolutions.clone(),
                ws_state,
                server_state,
                server_state_value,
                ctx.program.module_bindings.clone(),
                ctx.jit_cache.clone(),
                Some(event_bus.clone()),
                ctx.server_config.websocket.clone(),
            )
            .await
            .map(HttpBody::Boxed);
            return resp;
        }
        let mut resp = text_response(StatusCode::NOT_FOUND, "No WebSocket route for this path");
        apply_request_id_header(&mut resp, &ctx.server_config.request_id, req_id.as_deref());
        apply_cors_headers(
            &mut resp,
            &ctx.server_config.cors,
            &ctx.server_config.request_id,
            None,
            request_origin.as_deref(),
        );
        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
        return resp;
    }

    if is_ws_upgrade {
        let ws_path = req.uri().path().to_string();
        let gql_match = find_graphql_endpoint_for_request(
            &ctx.graphql_endpoints,
            &ws_path,
            req.headers()
                .get(hyper::header::HOST)
                .and_then(|v| v.to_str().ok()),
        );
        if let Ok(Some(decl)) = gql_match {
            let decl_clone = decl.clone();
            let resp = crate::websocket::handle_graphql_ws_upgrade(
                req,
                decl_clone,
                ctx.server_config.websocket.graphql_init_timeout_ms,
            )
            .await
            .map(HttpBody::Boxed);
            return resp;
        }
    }

    #[cfg(feature = "profiling")]
    profiling::reset();

    let (parts, body) = req.into_parts();
    let client_disconnect = parts.extensions.get::<ClientDisconnectFlag>().cloned();
    let disconnect_watcher = parts.extensions.get::<DisconnectWatcher>().cloned();
    // NOTE: the fast request/response path does NOT spawn a disconnect watcher.
    // `CancelOnDisconnectIo` already flips `client_closed` on read/write EOF/error,
    // and responses here complete in microseconds. The watcher is spawned only for
    // streaming/deferred responses (below), where the connection can sit idle.
    let method_h = parts.method.clone();
    let path = parts.uri.path().to_string();

    #[cfg(feature = "profiling")]
    let _pt_route_lookup = std::time::Instant::now();

    if matches!(method_h, Method::GET | Method::HEAD | Method::OPTIONS) {
        if let Some(cached) = ctx.find_prebuilt(&method_h, &path) {
            #[cfg(feature = "trace")]
            eprintln!(
                "[TRACE][BUILT ] prebuilt cache hit: {} {}",
                method_h.as_str(),
                path
            );
            let has_csrf_cookie = ctx.server_config.csrf.enabled && {
                parts
                    .headers
                    .get_all(hyper::header::COOKIE)
                    .iter()
                    .filter_map(|v| v.to_str().ok())
                    .flat_map(|s| s.split(';'))
                    .any(|pair| {
                        pair.trim().split_once('=').map_or(false, |(k, _)| {
                            k.trim() == ctx.server_config.csrf.cookie_name
                        })
                    })
            };

            let mut response = Response::new(full_body(cached.body.clone()));
            *response.status_mut() = cached.status;
            let h = response.headers_mut();
            h.reserve(4 + cached.extra_headers.len());
            h.insert(hyper::header::CONTENT_TYPE, cached.content_type.clone());
            h.insert(hyper::header::CONTENT_LENGTH, cached.content_length.clone());
            h.insert(hyper::header::SERVER, cached.server.clone());
            h.insert(hyper::header::DATE, get_date_header_value());
            for (name, value) in &cached.extra_headers {
                h.insert(name.clone(), value.clone());
            }

            #[cfg(feature = "profiling")]
            profiling::record_route_lookup(_pt_route_lookup.elapsed().as_nanos() as u64);
            #[cfg(feature = "profiling")]
            let _pt_finalize = std::time::Instant::now();

            apply_request_id_header(
                &mut response,
                &ctx.server_config.request_id,
                req_id.as_deref(),
            );
            apply_cors_headers(
                &mut response,
                &ctx.server_config.cors,
                &ctx.server_config.request_id,
                None,
                request_origin.as_deref(),
            );
            apply_security_headers(&mut response, &ctx.server_config.security_headers);
            maybe_bootstrap_csrf_cookie(&mut response, &ctx.server_config.csrf, has_csrf_cookie);
            #[cfg(feature = "profiling")]
            profiling::record_finalize(_pt_finalize.elapsed().as_nanos() as u64);
            #[cfg(feature = "profiling")]
            profiling::print_and_reset(method_h.as_str(), &path, response.status().as_u16());

            return response;
        }
    }

    let request_host = parts
        .headers
        .get(hyper::header::HOST)
        .and_then(|v| v.to_str().ok());

    let matched_route = match to_http_method(&method_h) {
        Some(m) => match ctx.router.find_for_host(m, &path, request_host) {
            Ok(r) => r,
            Err(ERR_INVALID_HOST) => {
                let mut resp = text_response(StatusCode::BAD_REQUEST, "invalid host");
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    None,
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, false);
                return resp;
            }
            Err(ERR_UNKNOWN_HOST) => {
                let mut resp = text_response(StatusCode::NOT_FOUND, "unknown host");
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    None,
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, false);
                return resp;
            }
            Err(_) => None,
        },
        None => None,
    };

    #[cfg(feature = "trace")]
    eprintln!(
        "[TRACE][ROUTE ] {} {} → {}",
        method_h.as_str(),
        path,
        if matched_route.is_some() {
            "matched"
        } else {
            "no route"
        }
    );

    #[cfg(feature = "profiling")]
    profiling::record_route_lookup(_pt_route_lookup.elapsed().as_nanos() as u64);

    let route_uses_queries: bool = matched_route
        .as_ref()
        .map(|rm| rm.route.uses_query)
        .unwrap_or(false);

    let query = if route_uses_queries {
        parts.uri.query().map(|q| q.to_string())
    } else {
        None
    };
    if let Some(max_header_count) = ctx.server_config.max_header_count
        && parts.headers.len() > max_header_count
    {
        let mut resp = text_response(
            StatusCode::from_u16(431).unwrap_or(StatusCode::BAD_REQUEST),
            "Too many headers",
        );
        apply_request_id_header(&mut resp, &ctx.server_config.request_id, req_id.as_deref());
        apply_cors_headers(
            &mut resp,
            &ctx.server_config.cors,
            &ctx.server_config.request_id,
            matched_route.as_ref(),
            request_origin.as_deref(),
        );
        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
        return resp;
    }

    let has_csrf_cookie = ctx.server_config.csrf.enabled && {
        parts
            .headers
            .get_all(hyper::header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|s| s.split(';'))
            .any(|pair| {
                pair.trim().split_once('=').map_or(false, |(k, _)| {
                    k.trim() == ctx.server_config.csrf.cookie_name
                })
            })
    };

    let is_state_changing = ctx
        .server_config
        .csrf
        .protect_methods
        .iter()
        .filter(|_| !matches!(parts.method, Method::GET | Method::HEAD | Method::OPTIONS))
        .any(|method| parts.method.as_str().eq_ignore_ascii_case(method));
    let route_csrf_enabled = matched_route
        .as_ref()
        .and_then(|rm| rm.route.csrf)
        .unwrap_or(ctx.server_config.csrf.enabled);
    let csrf_exempt = ctx
        .server_config
        .csrf
        .exempt_paths
        .iter()
        .any(|prefix| path.starts_with(prefix));

    let mut csrf_cookie_for_body_check: Option<String> = None;
    let mut csrf_needs_body_check = false;
    if route_csrf_enabled && is_state_changing && !csrf_exempt {
        let csrf_cookie = parts
            .headers
            .get_all(hyper::header::COOKIE)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|s| s.split(';'))
            .find_map(|pair| {
                let pair = pair.trim();
                pair.split_once('=')
                    .filter(|(k, _)| k.trim() == ctx.server_config.csrf.cookie_name)
                    .map(|(_, v)| v.trim().to_string())
            });
        let csrf_header = parts
            .headers
            .get(ctx.server_config.csrf.header_name.as_str())
            .and_then(|v| v.to_str().ok())
            .map(|s| s.to_string());

        match (csrf_cookie.as_deref(), csrf_header.as_deref()) {
            (Some(cookie_val), Some(header_val)) if cookie_val == header_val => { /* OK */ }
            (None, _) => {}
            (Some(_), None) => {
                csrf_cookie_for_body_check = csrf_cookie;
                csrf_needs_body_check = true;
            }
            _ => {
                #[cfg(feature = "trace")]
                eprintln!(
                    "[TRACE][403   ] {} {} → CSRF header mismatch",
                    method_h.as_str(),
                    path
                );
                let mut resp = text_response(StatusCode::FORBIDDEN, "CSRF token mismatch");
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    matched_route.as_ref(),
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                return resp;
            }
        }
    }

    if method_h == Method::GET
        && !csrf_needs_body_check
        && ctx.telemetry_service_name.is_none()
        && let Some(ref rm) = matched_route
        && let Some(plan) = ctx
            .route_plans
            .get(&(rm.route.handler.span.start, rm.route.handler.span.end))
    {
        drop(body);

        #[cfg(feature = "trace")]
        eprintln!(
            "[TRACE][PLAN  ] {} {} → RoutePlan fast-path",
            method_h.as_str(),
            path
        );

        let mut response = match plan.execute(query.as_deref()).await {
            Ok(response) => response,
            Err(e) => {
                eprintln!("[ryo] 500 {} {} — {}", method_h.as_str(), path, e);
                text_response(
                    StatusCode::INTERNAL_SERVER_ERROR,
                    &format!("Runtime error: {e}"),
                )
            }
        };
        apply_request_id_header(
            &mut response,
            &ctx.server_config.request_id,
            req_id.as_deref(),
        );
        apply_cors_headers(
            &mut response,
            &ctx.server_config.cors,
            &ctx.server_config.request_id,
            Some(rm),
            request_origin.as_deref(),
        );
        if let Some(headers) = ctx
            .route_headers_by_span
            .get(&(rm.route.handler.span.start, rm.route.handler.span.end))
        {
            for (hn, hv) in headers.iter() {
                response.headers_mut().insert(hn.clone(), hv.clone());
            }
        }
        apply_security_headers(&mut response, &ctx.server_config.security_headers);
        maybe_bootstrap_csrf_cookie(&mut response, &ctx.server_config.csrf, has_csrf_cookie);
        return response;
    }

    let content_type = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    let effective_body_limit = matched_route
        .as_ref()
        .and_then(|rm| rm.route.max_body_size)
        .or(ctx.server_config.max_request_body_size);
    #[cfg(feature = "profiling")]
    let _pt_body_collect = std::time::Instant::now();

    let route_uses_body = matched_route.as_ref().map_or(true, |rm| rm.route.uses_body);
    let body_bytes = if !route_uses_body && !csrf_needs_body_check {
        drop(body);
        Bytes::new()
    } else {
        let collected = if let Some(timeout) = ctx.server_config.body_read_timeout() {
            if let Some(limit) = effective_body_limit {
                match tokio::time::timeout(timeout, Limited::new(body, limit).collect()).await {
                    Ok(Ok(collected)) => collected,
                    Ok(Err(_)) => {
                        let mut resp =
                            text_response(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
                        apply_request_id_header(
                            &mut resp,
                            &ctx.server_config.request_id,
                            req_id.as_deref(),
                        );
                        apply_cors_headers(
                            &mut resp,
                            &ctx.server_config.cors,
                            &ctx.server_config.request_id,
                            matched_route.as_ref(),
                            request_origin.as_deref(),
                        );
                        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                        maybe_bootstrap_csrf_cookie(
                            &mut resp,
                            &ctx.server_config.csrf,
                            has_csrf_cookie,
                        );
                        return resp;
                    }
                    Err(_) => {
                        let mut resp =
                            text_response(StatusCode::REQUEST_TIMEOUT, "Body read timed out");
                        apply_request_id_header(
                            &mut resp,
                            &ctx.server_config.request_id,
                            req_id.as_deref(),
                        );
                        apply_cors_headers(
                            &mut resp,
                            &ctx.server_config.cors,
                            &ctx.server_config.request_id,
                            matched_route.as_ref(),
                            request_origin.as_deref(),
                        );
                        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                        maybe_bootstrap_csrf_cookie(
                            &mut resp,
                            &ctx.server_config.csrf,
                            has_csrf_cookie,
                        );
                        return resp;
                    }
                }
            } else {
                match tokio::time::timeout(timeout, body.collect()).await {
                    Ok(Ok(collected)) => collected,
                    Ok(Err(_)) => {
                        let mut resp = text_response(StatusCode::BAD_REQUEST, "Invalid body");
                        apply_request_id_header(
                            &mut resp,
                            &ctx.server_config.request_id,
                            req_id.as_deref(),
                        );
                        apply_cors_headers(
                            &mut resp,
                            &ctx.server_config.cors,
                            &ctx.server_config.request_id,
                            matched_route.as_ref(),
                            request_origin.as_deref(),
                        );
                        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                        maybe_bootstrap_csrf_cookie(
                            &mut resp,
                            &ctx.server_config.csrf,
                            has_csrf_cookie,
                        );
                        return resp;
                    }
                    Err(_) => {
                        let mut resp =
                            text_response(StatusCode::REQUEST_TIMEOUT, "Body read timed out");
                        apply_request_id_header(
                            &mut resp,
                            &ctx.server_config.request_id,
                            req_id.as_deref(),
                        );
                        apply_cors_headers(
                            &mut resp,
                            &ctx.server_config.cors,
                            &ctx.server_config.request_id,
                            matched_route.as_ref(),
                            request_origin.as_deref(),
                        );
                        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                        maybe_bootstrap_csrf_cookie(
                            &mut resp,
                            &ctx.server_config.csrf,
                            has_csrf_cookie,
                        );
                        return resp;
                    }
                }
            }
        } else if let Some(limit) = effective_body_limit {
            match Limited::new(body, limit).collect().await {
                Ok(collected) => collected,
                Err(_) => {
                    let mut resp =
                        text_response(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
                    apply_request_id_header(
                        &mut resp,
                        &ctx.server_config.request_id,
                        req_id.as_deref(),
                    );
                    apply_cors_headers(
                        &mut resp,
                        &ctx.server_config.cors,
                        &ctx.server_config.request_id,
                        matched_route.as_ref(),
                        request_origin.as_deref(),
                    );
                    apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                    maybe_bootstrap_csrf_cookie(
                        &mut resp,
                        &ctx.server_config.csrf,
                        has_csrf_cookie,
                    );
                    return resp;
                }
            }
        } else {
            match body.collect().await {
                Ok(collected) => collected,
                Err(_) => {
                    let mut resp = text_response(StatusCode::BAD_REQUEST, "Invalid body");
                    apply_request_id_header(
                        &mut resp,
                        &ctx.server_config.request_id,
                        req_id.as_deref(),
                    );
                    apply_cors_headers(
                        &mut resp,
                        &ctx.server_config.cors,
                        &ctx.server_config.request_id,
                        matched_route.as_ref(),
                        request_origin.as_deref(),
                    );
                    apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                    maybe_bootstrap_csrf_cookie(
                        &mut resp,
                        &ctx.server_config.csrf,
                        has_csrf_cookie,
                    );
                    return resp;
                }
            }
        };
        collected.to_bytes()
    };

    #[cfg(feature = "profiling")]
    profiling::record_body_collect(_pt_body_collect.elapsed().as_nanos() as u64);
    #[cfg(feature = "profiling")]
    let _pt_body_parse = std::time::Instant::now();

    let is_multipart = crate::multipart::is_multipart(content_type);
    let multipart_result = if is_multipart {
        let boundary = match content_type.and_then(crate::multipart::extract_boundary) {
            Some(b) => b,
            None => {
                let mut resp =
                    json_error_response(StatusCode::BAD_REQUEST, "malformed_multipart", None);
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    matched_route.as_ref(),
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, has_csrf_cookie);
                return resp;
            }
        };
        let upload_cfg = matched_route
            .as_ref()
            .and_then(|rm| rm.route.upload_config.as_ref());
        match crate::multipart::parse_multipart(&body_bytes, &boundary, upload_cfg) {
            Ok(result) => Some(result),
            Err(err) => {
                let mut resp = json_error_response(
                    StatusCode::from_u16(err.status).unwrap_or(StatusCode::BAD_REQUEST),
                    &err.error,
                    err.field.as_deref(),
                );
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    matched_route.as_ref(),
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, has_csrf_cookie);
                return resp;
            }
        }
    } else {
        None
    };

    let body_value = if multipart_result.is_some() {
        Value::null()
    } else {
        match parse_request_body_with_limits(
            &body_bytes,
            content_type,
            JsonBodyLimits {
                max_body_size: ctx.server_config.max_json_body_size,
                max_depth: ctx.server_config.max_json_depth,
            },
        ) {
            Ok(value) => value,
            Err(err) => {
                let mut resp = text_response(StatusCode::BAD_REQUEST, &err);
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    matched_route.as_ref(),
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, has_csrf_cookie);
                return resp;
            }
        }
    };

    #[cfg(feature = "profiling")]
    profiling::record_body_parse(_pt_body_parse.elapsed().as_nanos() as u64);
    #[cfg(feature = "profiling")]
    let _pt_dispatch_branch = std::time::Instant::now();

    let graphql_endpoint =
        match find_graphql_endpoint_for_request(&ctx.graphql_endpoints, &path, request_host) {
            Ok(found) => found,
            Err(ERR_INVALID_HOST) => {
                let mut resp = text_response(StatusCode::BAD_REQUEST, "invalid host");
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    None,
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, has_csrf_cookie);
                return resp;
            }
            Err(ERR_UNKNOWN_HOST) => {
                let mut resp = text_response(StatusCode::NOT_FOUND, "unknown host");
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    None,
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, has_csrf_cookie);
                return resp;
            }
            Err(_) => None,
        };

    if graphql_endpoint.is_some() {
        #[cfg(feature = "trace")]
        eprintln!(
            "[TRACE][GQL   ] {} {} → GraphQL endpoint",
            method_h.as_str(),
            path
        );
        if csrf_needs_body_check && method_h == Method::POST {
            let err = crate::graphql::GraphqlHttpError {
                status: 403,
                code: "GRAPHQL_FORBIDDEN",
                message: "Missing or invalid CSRF token (X-CSRF-Token header required)".to_string(),
            };
            let mut resp = graphql_response(
                &method_h,
                parts
                    .headers
                    .get(hyper::header::ACCEPT)
                    .and_then(|v| v.to_str().ok()),
                StatusCode::FORBIDDEN,
                crate::graphql::error_body(&err, req_id.as_deref(), None),
            );
            apply_request_id_header(&mut resp, &ctx.server_config.request_id, req_id.as_deref());
            apply_cors_headers(
                &mut resp,
                &ctx.server_config.cors,
                &ctx.server_config.request_id,
                None,
                request_origin.as_deref(),
            );
            apply_security_headers(&mut resp, &ctx.server_config.security_headers);
            maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, has_csrf_cookie);
            return resp;
        }

        let accept_header = parts
            .headers
            .get(hyper::header::ACCEPT)
            .and_then(|v| v.to_str().ok());

        let was_batch = method_h == Method::POST
            && body_bytes
                .as_ref()
                .iter()
                .find(|b| !matches!(**b, b' ' | b'\t' | b'\n' | b'\r'))
                .map(|b| *b == b'[')
                .unwrap_or(false);

        if method_h == Method::GET
            && accept_header
                .map(|a| a.contains("text/html"))
                .unwrap_or(false)
        // && query
        //     .as_deref()
        //     .map(|qs| !qs.contains("query="))
        //     .unwrap_or(true)
        {
            let introspection_enabled = graphql_endpoint
                .map(|d| d.schema.introspection.unwrap_or(true))
                .unwrap_or(true);
            if introspection_enabled {
                let body_str = crate::graphql::graphiql_page(&path);
                let mut resp = hyper::Response::builder()
                    .status(StatusCode::OK)
                    .header(
                        hyper::header::CONTENT_TYPE,
                        hyper::header::HeaderValue::from_static("text/html; charset=utf-8"),
                    )
                    .body(full_body(Bytes::from(body_str)))
                    .expect("graphiql response");
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                return resp;
            }
        }

        let mut resp = match crate::graphql::parse_http_requests_with_limits(
            &method_h,
            query.as_deref(),
            content_type,
            body_bytes.as_ref(),
            &ctx.server_config.graphql,
        ) {
            Ok(requests) => {
                let body = if let Some(decl) = graphql_endpoint {
                    if crate::graphql_exec::schema_is_executable(&decl.schema) {
                        crate::graphql_exec::execute_batch_async(
                            decl,
                            &requests,
                            was_batch,
                            ctx.graphql_bridge.as_ref(),
                        )
                        .await
                    } else {
                        crate::graphql::not_implemented_body(&requests, req_id.as_deref(), None)
                    }
                } else {
                    crate::graphql::not_implemented_body(&requests, req_id.as_deref(), None)
                };
                graphql_response(&method_h, accept_header, StatusCode::OK, body)
            }
            Err(err) => graphql_response(
                &method_h,
                accept_header,
                StatusCode::from_u16(err.status).unwrap_or(StatusCode::BAD_REQUEST),
                crate::graphql::error_body(&err, req_id.as_deref(), None),
            ),
        };

        apply_request_id_header(&mut resp, &ctx.server_config.request_id, req_id.as_deref());
        apply_cors_headers(
            &mut resp,
            &ctx.server_config.cors,
            &ctx.server_config.request_id,
            None,
            request_origin.as_deref(),
        );
        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
        maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, has_csrf_cookie);
        return resp;
    }

    if csrf_needs_body_check {
        let body_form_token = if let Some(map) = body_value.as_map() {
            if let Some(value) = map.get("__csrf") {
                if let Some(token) = value.as_str_val() {
                    Some(token.to_string())
                } else {
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        let multipart_form_token = multipart_result
            .as_ref()
            .and_then(|m| m.form.get("__csrf"))
            .and_then(|value| value.as_str_val())
            .map(str::to_string);
        let csrf_body_token = body_form_token.or(multipart_form_token);

        let csrf_body_valid = match (
            csrf_cookie_for_body_check.as_deref(),
            csrf_body_token.as_deref(),
        ) {
            (Some(cookie_val), Some(body_val)) => cookie_val == body_val,
            _ => false,
        };

        if !csrf_body_valid {
            #[cfg(feature = "trace")]
            eprintln!(
                "[TRACE][403   ] {} {} → CSRF body token mismatch",
                method_h.as_str(),
                path
            );
            let mut resp = text_response(StatusCode::FORBIDDEN, "CSRF token mismatch");
            apply_request_id_header(&mut resp, &ctx.server_config.request_id, req_id.as_deref());
            apply_cors_headers(
                &mut resp,
                &ctx.server_config.cors,
                &ctx.server_config.request_id,
                matched_route.as_ref(),
                request_origin.as_deref(),
            );
            apply_security_headers(&mut resp, &ctx.server_config.security_headers);
            return resp;
        }
    }

    if !ctx.static_dirs.is_empty()
        && let Some(mut resp) = try_serve_static(&ctx.static_dirs, &path)
    {
        apply_request_id_header(&mut resp, &ctx.server_config.request_id, req_id.as_deref());
        apply_cors_headers(
            &mut resp,
            &ctx.server_config.cors,
            &ctx.server_config.request_id,
            None,
            request_origin.as_deref(),
        );
        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
        maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, has_csrf_cookie);
        return resp;
    }

    if let Some(cached) = ctx.find_prebuilt(&method_h, &path) {
        #[cfg(feature = "trace")]
        eprintln!(
            "[TRACE][BUILT ] prebuilt cache hit (late): {} {}",
            method_h.as_str(),
            path
        );
        let mut response = Response::new(full_body(cached.body.clone()));
        *response.status_mut() = cached.status;
        let h = response.headers_mut();
        h.reserve(4 + cached.extra_headers.len());
        h.insert(hyper::header::CONTENT_TYPE, cached.content_type.clone());
        h.insert(hyper::header::CONTENT_LENGTH, cached.content_length.clone());
        h.insert(hyper::header::SERVER, cached.server.clone());
        h.insert(hyper::header::DATE, get_date_header_value());
        for (name, value) in &cached.extra_headers {
            h.insert(name.clone(), value.clone());
        }
        apply_request_id_header(
            &mut response,
            &ctx.server_config.request_id,
            req_id.as_deref(),
        );
        apply_cors_headers(
            &mut response,
            &ctx.server_config.cors,
            &ctx.server_config.request_id,
            matched_route.as_ref(),
            request_origin.as_deref(),
        );
        apply_security_headers(&mut response, &ctx.server_config.security_headers);
        maybe_bootstrap_csrf_cookie(&mut response, &ctx.server_config.csrf, has_csrf_cookie);

        return response;
    }

    if method_h == Method::POST {
        use ryo_mail as mail;
        let incoming_cfgs = mail::all_incoming_configs();
        for (config_name, inc) in &incoming_cfgs {
            if inc.mode != "webhook" {
                continue;
            }
            let webhook_path = inc.path.as_deref().unwrap_or_else(|| "").to_string();
            let effective_path = if webhook_path.is_empty() {
                format!("/_mail/{}", inc.source)
            } else {
                webhook_path
            };
            if path != effective_path {
                continue;
            }

            if let Some(ref secret) = inc.secret {
                let sig_header = inc.signature_header.as_deref().unwrap_or("x-signature");
                let provided_sig = parts
                    .headers
                    .get(sig_header)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("");

                use hmac::{Hmac, Mac};
                use sha2::Sha256;
                type HmacSha256 = Hmac<Sha256>;

                let mut mac = match HmacSha256::new_from_slice(secret.as_bytes()) {
                    Ok(m) => m,
                    Err(_) => {
                        let mut resp = text_response(
                            StatusCode::INTERNAL_SERVER_ERROR,
                            "Mail webhook: invalid HMAC key",
                        );
                        apply_request_id_header(
                            &mut resp,
                            &ctx.server_config.request_id,
                            req_id.as_deref(),
                        );
                        apply_cors_headers(
                            &mut resp,
                            &ctx.server_config.cors,
                            &ctx.server_config.request_id,
                            matched_route.as_ref(),
                            request_origin.as_deref(),
                        );
                        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                        maybe_bootstrap_csrf_cookie(
                            &mut resp,
                            &ctx.server_config.csrf,
                            has_csrf_cookie,
                        );
                        return resp;
                    }
                };
                mac.update(&body_bytes);

                let cleaned = provided_sig.strip_prefix("sha256=").unwrap_or(provided_sig);
                let sig_bytes = match hex::decode(cleaned) {
                    Ok(b) => b,
                    Err(_) => {
                        let mut resp =
                            text_response(StatusCode::UNAUTHORIZED, "Invalid signature format");
                        apply_request_id_header(
                            &mut resp,
                            &ctx.server_config.request_id,
                            req_id.as_deref(),
                        );
                        apply_cors_headers(
                            &mut resp,
                            &ctx.server_config.cors,
                            &ctx.server_config.request_id,
                            matched_route.as_ref(),
                            request_origin.as_deref(),
                        );
                        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                        maybe_bootstrap_csrf_cookie(
                            &mut resp,
                            &ctx.server_config.csrf,
                            has_csrf_cookie,
                        );
                        return resp;
                    }
                };
                if mac.verify_slice(&sig_bytes).is_err() {
                    let mut resp = text_response(StatusCode::UNAUTHORIZED, "Invalid signature");
                    apply_request_id_header(
                        &mut resp,
                        &ctx.server_config.request_id,
                        req_id.as_deref(),
                    );
                    apply_cors_headers(
                        &mut resp,
                        &ctx.server_config.cors,
                        &ctx.server_config.request_id,
                        matched_route.as_ref(),
                        request_origin.as_deref(),
                    );
                    apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                    maybe_bootstrap_csrf_cookie(
                        &mut resp,
                        &ctx.server_config.csrf,
                        has_csrf_cookie,
                    );
                    return resp;
                }
            }

            let msg = body_value.clone();
            mail::inject_incoming(config_name, &inc.source, msg.clone());

            use ryo_runtime::exec::{SendValue, value_to_send};
            let fields = vec![
                ("source".to_string(), SendValue::Str(inc.source.clone())),
                ("config".to_string(), SendValue::Str(config_name.clone())),
                ("body".to_string(), value_to_send(&msg)),
            ];
            let pending = ryo_runtime::exec::PendingEvent {
                event_name: inc.emit_event.clone(),
                fields,
            };
            event_bus.emit(pending);

            let mut resp = Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(full_body(Bytes::from(r#"{"ok":true}"#)))
                .unwrap_or_else(|_| Response::new(full_body(Bytes::new())));
            apply_request_id_header(&mut resp, &ctx.server_config.request_id, req_id.as_deref());
            apply_cors_headers(
                &mut resp,
                &ctx.server_config.cors,
                &ctx.server_config.request_id,
                matched_route.as_ref(),
                request_origin.as_deref(),
            );
            apply_security_headers(&mut resp, &ctx.server_config.security_headers);
            return resp;
        }
    }

    {
        if let Some(rm) = matched_route.as_ref() {
            if rm.route.sse {
                #[cfg(feature = "trace")]
                eprintln!("[TRACE][SSE   ] {} {} → SSE route", method_h.as_str(), path);
                let mut resp = handle_sse(
                    ctx,
                    event_bus,
                    rm.route.clone(),
                    rm.params.clone(),
                    path,
                    method_h,
                    query,
                    body_value,
                    &parts.headers,
                )
                .await;
                apply_request_id_header(
                    &mut resp,
                    &ctx.server_config.request_id,
                    req_id.as_deref(),
                );
                apply_cors_headers(
                    &mut resp,
                    &ctx.server_config.cors,
                    &ctx.server_config.request_id,
                    Some(rm),
                    request_origin.as_deref(),
                );
                apply_security_headers(&mut resp, &ctx.server_config.security_headers);
                maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, has_csrf_cookie);
                return resp;
            }
        }
    }

    if ctx.has_deferred_html {
        #[cfg(feature = "trace")]
        eprintln!(
            "[TRACE][HTML  ] {} {} → deferred-HTML streaming",
            method_h.as_str(),
            path
        );
        let mut resp = handle_streaming(
            ctx,
            event_bus,
            path,
            method_h,
            query,
            body_value,
            client_disconnect.clone(),
            disconnect_watcher.clone(),
        )
        .await;
        apply_request_id_header(&mut resp, &ctx.server_config.request_id, req_id.as_deref());
        apply_cors_headers(
            &mut resp,
            &ctx.server_config.cors,
            &ctx.server_config.request_id,
            matched_route.as_ref(),
            request_origin.as_deref(),
        );
        apply_security_headers(&mut resp, &ctx.server_config.security_headers);
        maybe_bootstrap_csrf_cookie(&mut resp, &ctx.server_config.csrf, has_csrf_cookie);
        return resp;
    }

    #[cfg(feature = "profiling")]
    profiling::record_dispatch_branch(_pt_dispatch_branch.elapsed().as_nanos() as u64);

    let request_arena_enabled = ctx.request_arena_enabled;
    ryo_value::value::ARENA_ACTIVE.with(|a| a.set(request_arena_enabled));

    let telem_service = ctx.telemetry_service_name.clone();
    let telem_start = if telem_service.is_some() {
        TELEMETRY_ENTRIES.with(|e| e.borrow_mut().clear());
        let trace_id = ryo_builtins::telemetry::generate_trace_id();
        TELEMETRY_TRACE_ID.with(|t| *t.borrow_mut() = Some(trace_id.clone()));
        ryo_builtins::telemetry::set_current_trace_id(Some(trace_id));
        Some(std::time::Instant::now())
    } else {
        None
    };

    let body_len = body_bytes.len();

    #[cfg(feature = "profiling")]
    let _pt_execute = std::time::Instant::now();

    let route_timeout = matched_route.as_ref().and_then(|rm| rm.route.timeout_ms);

    let route_result = if let Some(ms) = route_timeout {
        match tokio::time::timeout(
            std::time::Duration::from_millis(ms),
            execute_route_fast(
                ctx,
                &path,
                &method_h,
                query,
                body_value,
                &parts.headers,
                body_len,
                matched_route.as_ref(),
                multipart_result,
                client_disconnect.clone(),
            ),
        )
        .await
        {
            Ok(r) => r,
            Err(_) => {
                #[cfg(feature = "trace")]
                eprintln!(
                    "[TRACE][408   ] {} {} → route handler timeout",
                    method_h.as_str(),
                    path
                );
                Err("__408__".into())
            }
        }
    } else {
        execute_route_fast(
            ctx,
            &path,
            &method_h,
            query,
            body_value,
            &parts.headers,
            body_len,
            matched_route.as_ref(),
            multipart_result,
            client_disconnect.clone(),
        )
        .await
    };

    #[cfg(feature = "profiling")]
    profiling::record_execute(_pt_execute.elapsed().as_nanos() as u64);

    ryo_value::gc::collect_if_needed();

    let mut response = match route_result {
        Ok((v, pending_events, html_chunks, resp_headers, resp_cookies)) => {
            #[cfg(feature = "trace")]
            eprintln!(
                "[TRACE][OK    ] {} {} → {} pending event(s)",
                method_h.as_str(),
                path,
                pending_events.len()
            );
            if !pending_events.is_empty() {
                event_bus.emit_all(pending_events);
            }

            let telem_status = if telem_service.is_some() {
                match v.kind() {
                    ValueKind::Response(r) => r.status,
                    ValueKind::Null => 204,
                    _ => 200,
                }
            } else {
                0
            };

            #[cfg(feature = "profiling")]
            let _pt_normalize = std::time::Instant::now();
            let mut response = normalize_value_to_http(ctx, v, html_chunks).await;
            #[cfg(feature = "profiling")]
            profiling::record_normalize(_pt_normalize.elapsed().as_nanos() as u64);
            for (name, value) in resp_headers {
                if let (Ok(hn), Ok(hv)) = (
                    hyper::header::HeaderName::from_bytes(name.as_bytes()),
                    hyper::header::HeaderValue::from_str(&value),
                ) {
                    response.headers_mut().insert(hn, hv);
                }
            }
            for cookie in resp_cookies {
                let header_val = build_set_cookie_header(&cookie, &ctx.server_config.cookies);
                if let Ok(hv) = hyper::header::HeaderValue::from_str(&header_val) {
                    response.headers_mut().append(hyper::header::SET_COOKIE, hv);
                }
            }

            if let (Some(start), Some(svc)) = (telem_start, &telem_service) {
                let total_dur = start.elapsed().as_micros();
                let mut entries = TELEMETRY_ENTRIES.with(|e| std::mem::take(&mut *e.borrow_mut()));
                let trace_id = TELEMETRY_TRACE_ID.with(|t| t.borrow().clone());

                for (label, dur_us) in ryo_builtins::telemetry::drain_trace_block_entries() {
                    entries.push(ryo_builtins::telemetry::AutoSpanEntry {
                        label,
                        duration_us: dur_us,
                        detail: "(custom trace block)".to_string(),
                    });
                }

                let children_sum: u128 = entries.iter().map(|e| e.duration_us).sum();
                if total_dur > children_sum {
                    let overhead = total_dur - children_sum;
                    if overhead > 10 {
                        entries.push(ryo_builtins::telemetry::AutoSpanEntry {
                            label: "⚙ Framework Overhead".to_string(),
                            duration_us: overhead,
                            detail: "router + serialization".to_string(),
                        });
                    }
                }

                ryo_builtins::telemetry::auto_print_request_tree(
                    method_h.as_str(),
                    &path,
                    telem_status,
                    total_dur,
                    &entries,
                    svc,
                    trace_id.as_deref(),
                );
            }

            response
        }
        Err(e) if e == "Not Found" => {
            #[cfg(feature = "trace")]
            eprintln!("[TRACE][404   ] {} {} → Not Found", method_h.as_str(), path);
            if let (Some(start), Some(svc)) = (telem_start, &telem_service) {
                let total_dur = start.elapsed().as_micros();
                let trace_id = TELEMETRY_TRACE_ID.with(|t| t.borrow().clone());
                ryo_builtins::telemetry::auto_print_request_tree(
                    method_h.as_str(),
                    &path,
                    404,
                    total_dur,
                    &[],
                    svc,
                    trace_id.as_deref(),
                );
            }
            text_response(StatusCode::NOT_FOUND, "Not Found")
        }
        Err(e) if e == ERR_UNKNOWN_HOST => text_response(StatusCode::NOT_FOUND, "unknown host"),
        Err(e) if e == ERR_INVALID_HOST => text_response(StatusCode::BAD_REQUEST, "invalid host"),
        Err(e) if e == "__413__" => {
            #[cfg(feature = "trace")]
            eprintln!(
                "[TRACE][413   ] {} {} → payload too large",
                method_h.as_str(),
                path
            );
            text_response(
                StatusCode::PAYLOAD_TOO_LARGE,
                "Request body exceeds route limit",
            )
        }
        Err(e) if e == "__401__" => {
            #[cfg(feature = "trace")]
            eprintln!(
                "[TRACE][401   ] {} {} → Unauthorized",
                method_h.as_str(),
                path
            );
            text_response(StatusCode::UNAUTHORIZED, "Unauthorized")
        }
        Err(e) if e == "__408__" => {
            #[cfg(feature = "trace")]
            eprintln!(
                "[TRACE][408   ] {} {} → route timeout",
                method_h.as_str(),
                path
            );
            text_response(StatusCode::REQUEST_TIMEOUT, "Route handler timed out")
        }
        Err(e) if e == "__CLIENT_CLOSED__" => {
            #[cfg(feature = "trace")]
            eprintln!(
                "[TRACE][499   ] {} {} → client closed",
                method_h.as_str(),
                path
            );
            text_response(
                StatusCode::from_u16(499).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR),
                "Client Closed Request",
            )
        }
        Err(e) => {
            #[cfg(feature = "trace")]
            eprintln!("[TRACE][500   ] {} {} → {}", method_h.as_str(), path, e);
            eprintln!("[ryo] 500 {} {} — {}", method_h.as_str(), path, e);
            if let (Some(start), Some(svc)) = (telem_start, &telem_service) {
                let total_dur = start.elapsed().as_micros();
                let trace_id = TELEMETRY_TRACE_ID.with(|t| t.borrow().clone());
                ryo_builtins::telemetry::auto_print_request_tree(
                    method_h.as_str(),
                    &path,
                    500,
                    total_dur,
                    &[],
                    svc,
                    trace_id.as_deref(),
                );
            }
            text_response(
                StatusCode::INTERNAL_SERVER_ERROR,
                &format!("Runtime error: {e}"),
            )
        }
    };

    #[cfg(feature = "trace")]
    eprintln!(
        "[TRACE][DONE  ] {} {} → {}",
        method_h.as_str(),
        path,
        response.status().as_u16()
    );

    #[cfg(feature = "profiling")]
    let _pt_finalize = std::time::Instant::now();

    apply_request_id_header(
        &mut response,
        &ctx.server_config.request_id,
        req_id.as_deref(),
    );

    if let Some(ref rm) = matched_route {
        apply_cors_headers(
            &mut response,
            &ctx.server_config.cors,
            &ctx.server_config.request_id,
            Some(rm),
            request_origin.as_deref(),
        );
        if let Some(headers) = ctx
            .route_headers_by_span
            .get(&(rm.route.handler.span.start, rm.route.handler.span.end))
        {
            for (hn, hv) in headers.iter() {
                response.headers_mut().insert(hn.clone(), hv.clone());
            }
        }
    } else {
        apply_cors_headers(
            &mut response,
            &ctx.server_config.cors,
            &ctx.server_config.request_id,
            None,
            request_origin.as_deref(),
        );
    }

    apply_security_headers(&mut response, &ctx.server_config.security_headers);

    maybe_bootstrap_csrf_cookie(&mut response, &ctx.server_config.csrf, has_csrf_cookie);

    #[cfg(feature = "profiling")]
    profiling::record_finalize(_pt_finalize.elapsed().as_nanos() as u64);
    #[cfg(feature = "profiling")]
    profiling::print_and_reset(method_h.as_str(), &path, response.status().as_u16());

    if let Some(request_start) = request_start {
        let elapsed = request_start.elapsed();
        let status = response.status().as_u16();
        let log_req_id = req_id.as_deref().unwrap_or("");
        eprintln!(
            "{{\"ts\":\"{}\",\"method\":\"{}\",\"path\":\"{}\",\"status\":{},\"dur_ms\":{:.2},\"req_id\":\"{}\"}}",
            chrono_now_iso(),
            method_h.as_str(),
            path,
            status,
            elapsed.as_secs_f64() * 1000.0,
            log_req_id,
        );

        ryo_runtime::metrics::emit_request_log(
            method_h.as_str(),
            &path,
            status,
            elapsed,
            log_req_id,
        );
    }

    if request_arena_enabled {
        ryo_value::value::ARENA_ACTIVE.with(|a| a.set(false));
        ryo_value::value::arena_reset();
    }

    response
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::response::html_body;
    use crate::routes::{ERR_INVALID_HOST, ERR_UNKNOWN_HOST};

    use ryo_core::span::Span;

    use http_body_util::BodyExt;
    use ryo_compiler::ast::GraphqlDecl;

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

    #[test]
    fn graphql_endpoint_match_prefers_exact_host_over_fallback() {
        let endpoints = vec![
            GraphqlDecl {
                span: Span { start: 0, end: 0 },
                path: "/graphql".to_string(),
                host_targets: vec!["api.example.com".to_string()],
                fallback_host: false,
                body_span: Span { start: 0, end: 0 },
                schema: Default::default(),
            },
            GraphqlDecl {
                span: Span { start: 0, end: 0 },
                path: "/graphql".to_string(),
                host_targets: vec![],
                fallback_host: true,
                body_span: Span { start: 0, end: 0 },
                schema: Default::default(),
            },
        ];

        let matched =
            find_graphql_endpoint_for_request(&endpoints, "/graphql", Some("api.example.com:443"))
                .expect("host match should resolve")
                .expect("endpoint should exist");

        assert!(!matched.fallback_host);
        assert_eq!(matched.host_targets, vec!["api.example.com".to_string()]);
    }

    #[test]
    fn graphql_endpoint_match_reports_unknown_host_without_fallback() {
        let endpoints = vec![GraphqlDecl {
            span: ryo_core::span::Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: vec!["api.example.com".to_string()],
            fallback_host: false,
            body_span: ryo_core::span::Span { start: 0, end: 0 },
            schema: Default::default(),
        }];

        let err =
            find_graphql_endpoint_for_request(&endpoints, "/graphql", Some("www.example.com"))
                .expect_err("should fail without fallback host");

        assert_eq!(err, ERR_UNKNOWN_HOST);
    }

    #[test]
    fn graphql_endpoint_match_reports_invalid_host_header() {
        let endpoints = vec![GraphqlDecl {
            span: ryo_core::span::Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: vec!["api.example.com".to_string()],
            fallback_host: false,
            body_span: ryo_core::span::Span { start: 0, end: 0 },
            schema: Default::default(),
        }];

        let err = find_graphql_endpoint_for_request(
            &endpoints,
            "/graphql",
            Some("https://api.example.com"),
        )
        .expect_err("invalid host header should fail");

        assert_eq!(err, ERR_INVALID_HOST);
    }
}

#[cfg(test)]
mod tls_request_tests {
    use super::*;
    use hyper::{HeaderMap, header::HOST};

    #[test]
    fn tls_host_mismatch_rejects_different_host() {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, "api.example.com:443".parse().expect("host header"));
        let info = TlsRequestInfo {
            sni: Some("app.example.com".to_string()),
            reject_sni_host_mismatch: true,
        };

        let mismatch = is_tls_host_mismatch(&headers, Some(&info)).expect("host check");

        assert!(mismatch);
    }

    #[test]
    fn tls_host_mismatch_allows_matching_host() {
        let mut headers = HeaderMap::new();
        headers.insert(HOST, "api.example.com:8443".parse().expect("host header"));
        let info = TlsRequestInfo {
            sni: Some("api.example.com".to_string()),
            reject_sni_host_mismatch: true,
        };

        let mismatch = is_tls_host_mismatch(&headers, Some(&info)).expect("host check");

        assert!(!mismatch);
    }
}
