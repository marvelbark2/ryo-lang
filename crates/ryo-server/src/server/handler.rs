use std::{convert::Infallible, panic::AssertUnwindSafe, sync::Arc};

use bytes::Bytes;
use futures_util::{FutureExt, stream};
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::BoxBody};
use hyper::{
    Request, Response,
    body::{Frame, Incoming},
    header::CONTENT_TYPE,
    http::{Method, StatusCode},
};

use crate::routes::{ERR_INVALID_HOST, ERR_UNKNOWN_HOST, RouteMatch};
use ryo_builtins::telemetry::AutoSpanEntry;
use ryo_compiler::ast::Program;
use ryo_runtime::{
    event_bus::EventBus,
    exec::{Executor, PendingCookie, PendingEvent},
};
use ryo_value::value::{Value, ValueKind};

use super::config::*;
use super::connection::*;
use super::context::*;

// Thread-local storage for auto-telemetry span entries within a single request.
thread_local! {
    static TELEMETRY_ENTRIES: std::cell::RefCell<Vec<AutoSpanEntry>> =
        std::cell::RefCell::new(Vec::new());
    /// Per-request trace ID (128-bit hex string) for trace-correlated logging.
    static TELEMETRY_TRACE_ID: std::cell::RefCell<Option<String>> =
        std::cell::RefCell::new(None);
    /// Per-request unique identifier (injected as X-Request-Id).
    static REQUEST_ID: std::cell::RefCell<Option<String>> =
        std::cell::RefCell::new(None);
    static CACHED_DATE: std::cell::RefCell<(std::time::Instant, hyper::header::HeaderValue)> =
        std::cell::RefCell::new((
            std::time::Instant::now(),
            format_http_date(std::time::SystemTime::now()),
        ));
}

pub enum HttpBody {
    Full(Full<Bytes>),
    Boxed(BoxBody<Bytes, Infallible>),
}

impl hyper::body::Body for HttpBody {
    type Data = Bytes;
    type Error = Infallible;

    fn poll_frame(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Result<Frame<Self::Data>, Self::Error>>> {
        match self.get_mut() {
            HttpBody::Full(inner) => std::pin::Pin::new(inner).poll_frame(cx),
            HttpBody::Boxed(inner) => std::pin::Pin::new(inner).poll_frame(cx),
        }
    }

    fn is_end_stream(&self) -> bool {
        match self {
            HttpBody::Full(inner) => inner.is_end_stream(),
            HttpBody::Boxed(inner) => inner.is_end_stream(),
        }
    }

    fn size_hint(&self) -> hyper::body::SizeHint {
        match self {
            HttpBody::Full(inner) => inner.size_hint(),
            HttpBody::Boxed(inner) => inner.size_hint(),
        }
    }
}

#[cfg(unix)]
fn format_http_date(time: std::time::SystemTime) -> hyper::header::HeaderValue {
    let secs = time
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let time_t = secs as libc::time_t;
    unsafe { libc::gmtime_r(&time_t, &mut tm) };

    static DAY: [&[u8; 3]; 7] = [b"Sun", b"Mon", b"Tue", b"Wed", b"Thu", b"Fri", b"Sat"];
    static MON: [&[u8; 3]; 12] = [
        b"Jan", b"Feb", b"Mar", b"Apr", b"May", b"Jun",
        b"Jul", b"Aug", b"Sep", b"Oct", b"Nov", b"Dec",
    ];

    let mut buf = [0u8; 29];
    buf[0..3].copy_from_slice(DAY[tm.tm_wday as usize]);
    buf[3..5].copy_from_slice(b", ");
    buf[5] = b'0' + (tm.tm_mday / 10) as u8;
    buf[6] = b'0' + (tm.tm_mday % 10) as u8;
    buf[7] = b' ';
    buf[8..11].copy_from_slice(MON[tm.tm_mon as usize]);
    buf[11] = b' ';
    let year = (tm.tm_year + 1900) as u32;
    buf[12] = b'0' + (year / 1000) as u8;
    buf[13] = b'0' + ((year / 100) % 10) as u8;
    buf[14] = b'0' + ((year / 10) % 10) as u8;
    buf[15] = b'0' + (year % 10) as u8;
    buf[16] = b' ';
    buf[17] = b'0' + (tm.tm_hour / 10) as u8;
    buf[18] = b'0' + (tm.tm_hour % 10) as u8;
    buf[19] = b':';
    buf[20] = b'0' + (tm.tm_min / 10) as u8;
    buf[21] = b'0' + (tm.tm_min % 10) as u8;
    buf[22] = b':';
    buf[23] = b'0' + (tm.tm_sec / 10) as u8;
    buf[24] = b'0' + (tm.tm_sec % 10) as u8;
    buf[25..29].copy_from_slice(b" GMT");
    hyper::header::HeaderValue::from_bytes(&buf).unwrap()
}

#[cfg(not(unix))]
fn format_http_date(time: std::time::SystemTime) -> hyper::header::HeaderValue {
    hyper::header::HeaderValue::from_str(&format!("{:?}", time)).unwrap_or_else(|_| {
        hyper::header::HeaderValue::from_static("Thu, 01 Jan 1970 00:00:00 GMT")
    })
}

pub fn get_date_header_value() -> hyper::header::HeaderValue {
    CACHED_DATE.with(|cell| {
        let mut cached = cell.borrow_mut();
        if cached.0.elapsed() >= std::time::Duration::from_secs(1) {
            cached.1 = format_http_date(std::time::SystemTime::now());
            cached.0 = std::time::Instant::now();
        }
        cached.1.clone()
    })
}

pub fn get_raw_date_bytes() -> [u8; 29] {
    CACHED_DATE.with(|cell| {
        let mut cached = cell.borrow_mut();
        if cached.0.elapsed() >= std::time::Duration::from_secs(1) {
            cached.1 = format_http_date(std::time::SystemTime::now());
            cached.0 = std::time::Instant::now();
        }
        let src = cached.1.as_bytes();
        let mut out = [b' '; 29];
        let len = src.len().min(29);
        out[..len].copy_from_slice(&src[..len]);
        out
    })
}

fn find_double_crlf(buf: &[u8]) -> Option<usize> {
    if buf.len() < 4 {
        return None;
    }
    for i in 0..buf.len() - 3 {
        if buf[i] == b'\r' && buf[i + 1] == b'\n' && buf[i + 2] == b'\r' && buf[i + 3] == b'\n' {
            return Some(i + 4);
        }
    }
    None
}

pub async fn handle_raw_prebuilt_connection(
    stream: &mut tokio::net::TcpStream,
    prebuilts: &[super::context::RawPrebuilt],
    metrics_enabled: bool,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut resp_bufs: Vec<Vec<u8>> = prebuilts.iter().map(|p| p.response.to_vec()).collect();

    let mut read_buf = [0u8; 4096];
    let mut fill: usize = 0;
    let mut last_date_secs: u64 = 0;

    loop {
        let n = match stream.read(&mut read_buf[fill..]).await {
            Ok(0) | Err(_) => return,
            Ok(n) => n,
        };
        fill += n;

        while let Some(end) = find_double_crlf(&read_buf[..fill]) {
            let first_line_end = read_buf[..end]
                .iter()
                .position(|&b| b == b'\r')
                .unwrap_or(end);
            let first_line = &read_buf[..first_line_end];

            let matched = prebuilts
                .iter()
                .enumerate()
                .find(|(_, p)| first_line.starts_with(&p.request_line_prefix));

            let Some((idx, prebuilt)) = matched else {
                return;
            };

            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            if now_secs != last_date_secs {
                let date = get_raw_date_bytes();
                for (i, p) in prebuilts.iter().enumerate() {
                    resp_bufs[i][p.date_value_start..p.date_value_start + 29]
                        .copy_from_slice(&date);
                }
                last_date_secs = now_secs;
            }

            if stream.write_all(&resp_bufs[idx]).await.is_err() {
                return;
            }

            if end < fill {
                read_buf.copy_within(end..fill, 0);
            }
            fill -= end;

            if metrics_enabled {
                ryo_runtime::metrics::record_request(std::time::Duration::ZERO, prebuilt.status_code);
            }
        }

        if fill >= read_buf.len() {
            return;
        }
    }
}

// ── Send-safe response for cross-thread transfer ──────────────

/// A Send-safe HTTP response representation that can cross thread boundaries.
/// Used by the streaming execution path where `Value` (which is `!Send`) must
/// be converted before leaving `spawn_blocking`.
pub struct ImmediateResponse {
    pub status: u16,
    pub content_type: &'static str,
    pub body: String,
    pub location: Option<String>,
}

impl ImmediateResponse {
    pub fn error(msg: String) -> Self {
        eprintln!("[ryo] 500 — {msg}");
        ImmediateResponse {
            status: 500,
            content_type: "text/plain; charset=utf-8",
            body: msg,
            location: None,
        }
    }

    pub fn into_response(self) -> Response<HttpBody> {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::OK);
        if let Some(loc) = &self.location {
            let ct = self.content_type;
            Response::builder()
                .status(status)
                .header("content-type", ct)
                .header("location", loc.as_str())
                .body(full_body(Bytes::from(self.body)))
                .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Internal Server Error"))))
        } else {
            Response::builder()
                .status(status)
                .header("content-type", self.content_type)
                .body(full_body(Bytes::from(self.body)))
                .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Internal Server Error"))))
        }
    }
}

/// Convert a `Value` (on the current thread) to a Send-safe `ImmediateResponse`.
/// This is called inside `spawn_blocking` where the Value lives.
pub async fn value_to_immediate(v: Value) -> ImmediateResponse {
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
            match ryo_builtins::json::to_json(&v) {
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
pub async fn handle_sse(
    ctx: &Arc<ServerContext>,
    event_bus: EventBus,
    route: Arc<ryo_compiler::ast::RouteDecl>,
    path_params: Vec<(String, String)>,
    _path: String,
    _method_h: Method,
    query: Option<String>,
    body_value: Value,
    req_headers: &hyper::HeaderMap,
) -> Response<HttpBody> {
    use ryo_runtime::exec::{Executor, send_to_value, value_to_send};

    // Convert !Send body to Send-safe form for the blocking thread
    let send_body = value_to_send(&body_value);
    drop(body_value);

    // SSE frame channel: executor writes frames, StreamBody reads them.
    // Bounded so a slow HTTP client backpressures the producer (production
    // readiness item #34/#35). Capacity matches WS per-connection channel.
    let (frame_tx, frame_rx) = tokio::sync::mpsc::channel::<String>(256);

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
                if tx.send(": ping\n\n".to_string()).await.is_err() {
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

            let query_map = crate::query::parse_query(&query.unwrap_or_default());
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
            for (rname, rval) in ctx.resource_values.iter() {
                exec.env_set(rname, rval.clone());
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
        .body(HttpBody::Boxed(StreamBody::new(body_stream).boxed()))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("SSE error"))));

    // Heartbeat self-terminates when the client disconnects (frame_rx dropped
    // → tx.send returns Err → loop breaks). No safety-net timer needed.
    drop(heartbeat_handle);

    response
}

// ── Streaming (suspense-style) execution path ───────────────

/// Executes a route in `spawn_blocking` with a channel-backed chunk sender.
/// The response starts streaming immediately — the browser receives the shell HTML
/// before slow `<@Component />`s finish rendering (true incremental streaming).
pub async fn handle_streaming(
    ctx: &Arc<ServerContext>,
    event_bus: EventBus,
    path: String,
    method_h: Method,
    query: Option<String>,
    body_value: Value,
) -> Response<HttpBody> {
    use ryo_runtime::exec::{send_to_value, value_to_send};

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

            let query_map = crate::query::parse_query(&query.unwrap_or_default());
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
            for (rname, rval) in ctx.resource_values.iter() {
                exec.env_set(rname, rval.clone());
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
                let req_val = build_request_value(
                    &method_h,
                    &path,
                    &query_map,
                    &body,
                    &empty_headers,
                    None,
                    None,
                );

                for mw_ref in &route.middleware_chain {
                    if let Some(mw_decl) = ctx
                        .program
                        .middleware_decls
                        .iter()
                        .find(|d| d.name == mw_ref.name)
                    {
                        exec.inject_binding("req", req_val.clone());
                        exec.inject_binding("next", Value::null());
                        // Skip `req`/`next` in params: they are always bound above.
                        let extra_params = mw_decl
                            .params
                            .iter()
                            .filter(|p| p.name != "req" && p.name != "next");
                        for (param, arg_expr) in extra_params.zip(mw_ref.args.iter()) {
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
                let req_val = build_request_value(
                    &method_h,
                    &path,
                    &query_map,
                    &body,
                    &empty_headers,
                    None,
                    None,
                );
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
                .body(HttpBody::Boxed(StreamBody::new(body_stream).boxed()))
                .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Streaming error"))))
        }
        None => {
            // Channel closed without data — route returned non-HTML or
            // HTML without deferred components. Await the immediate result.
            match result_rx.await {
                Ok(imm) => imm.into_response(),
                Err(_) => {
                    eprintln!("[ryo] 500 — route execution channel dropped unexpectedly");
                    text_response(StatusCode::INTERNAL_SERVER_ERROR, "Route execution failed")
                }
            }
        }
    }
}

pub async fn handle_fast(
    ctx: &Arc<ServerContext>,
    event_bus: EventBus,
    req: Request<Incoming>,
) -> Response<HttpBody> {
    // ── Request ID (#13) ─────────────────────────────────────────────
    // V2 (spec/18-server-config-spec-v2.md §5.4): inbound request IDs are
    // never trusted; always generate a fresh one when enabled.
    let req_id = if ctx.server_config.request_id.enabled {
        Some(generate_request_id())
    } else {
        None
    };
    // Only touch the thread-local when request IDs are actually enabled.
    // When disabled req_id is always None — no point paying the TL write cost.
    if ctx.server_config.request_id.enabled {
        REQUEST_ID.with(|r| *r.borrow_mut() = req_id.clone());
    }
    // Only extract ORIGIN when CORS is enabled — avoids a String alloc + memcpy
    // on every request for apps that have CORS turned off (e.g. TFB benchmarks).
    let request_origin = if ctx.server_config.cors.enabled {
        req.headers()
            .get(hyper::header::ORIGIN)
            .and_then(|value| value.to_str().ok())
            .map(|value| value.to_string())
    } else {
        None
    };

    // Only perform the TLS host-mismatch check when the server is actually
    // running with TLS — avoids a TypeMap extension lookup on every request
    // for plain-HTTP deployments (e.g. TFB benchmarks, internal services).
    if ctx.has_tls {
        match is_tls_host_mismatch(req.headers(), req.extensions().get::<TlsRequestInfo>()) {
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

    // ── CORS preflight (#21) ─────────────────────────────────────────
    if req.method() == Method::OPTIONS && ctx.server_config.cors.enabled {
        // Per-route CORS: look up the route to check for custom origins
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

    // ── WebSocket upgrade: must check before consuming body ──
    // Only scan the Upgrade header when the server actually has WS routes or
    // GraphQL subscriptions — saves a header lookup for apps with neither
    // (e.g. TFB plaintext/json benchmarks).
    // Cache the result so the graphql-ws check below reuses it without a
    // second header scan.
    let has_ws_or_graphql = ctx.ws_router.is_some() || !ctx.graphql_endpoints.is_empty();
    let is_ws_upgrade = has_ws_or_graphql && crate::websocket::is_ws_upgrade(&req);
    if let Some(ref ws_router) = ctx.ws_router
        && is_ws_upgrade
    {
        let path = req.uri().path().to_string();
        let query = req.uri().query().map(|q| q.to_string());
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
            let server_state = if ctx.has_state {
                ctx.state.as_ref().map(|arc| (**arc).clone())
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
                ctx.program.module_bindings.clone(),
                ctx.jit_cache.clone(),
                Some(event_bus.clone()),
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

    // GQ9.6: graphql-ws upgrade — check before consuming the body.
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
            let resp = crate::websocket::handle_graphql_ws_upgrade(req, decl_clone).await
                .map(HttpBody::Boxed);
            return resp;
        }
    }

    let (parts, body) = req.into_parts();
    let method_h = parts.method.clone();
    let path = parts.uri.path().to_string();
    let query = parts.uri.query().map(|q| q.to_string());
    let json_trace_active = should_trace_json_path(&path);
    if json_trace_active {
        trace_json_stage("handle_fast.request.start", method_h.as_str(), &path, "");
    }

    // ── Ultra-fast prebuilt path (before router lookup & CSRF scan) ──────────
    // Once we have method + path we can hit the O(1) prebuilt map directly,
    // skipping find_for_host (trie walk), request_host String allocation, the
    // header-count check, and the has_csrf_cookie O(cookies) scan — all of
    // which run before the original prebuilt check and are pure waste for a
    // static cached endpoint like /json.
    // NOTE: matched_route is passed as None here, so apply_cors_headers falls
    // back to the global cors.allow_origins list instead of per-route origins.
    // Prebuilt routes are static content and rarely override CORS per-route;
    // the global fallback is correct for the common case.
    if matches!(method_h, Method::GET | Method::HEAD | Method::OPTIONS) {
        if let Some(cached) = ctx.find_prebuilt(&method_h, &path) {
            if json_trace_active {
                trace_json_stage(
                    "handle_fast.prebuilt.early_hit",
                    method_h.as_str(),
                    &path,
                    "serving startup-cached response before router lookup and cookie scan",
                );
            }
            // Only scan cookies when CSRF is enabled — saves O(cookies) work for
            // apps where CSRF protection is turned off (e.g. TFB benchmarks).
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

            if json_trace_active {
                let detail = format!(
                    "status={} source=prebuilt-early",
                    response.status().as_u16()
                );
                trace_json_stage(
                    "handle_fast.response.ready",
                    method_h.as_str(),
                    &path,
                    &detail,
                );
            }
            return response;
        }
    }

    let request_host = parts
        .headers
        .get(hyper::header::HOST)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    let matched_route = match to_http_method(&method_h) {
        Some(m) => match ctx.router.find_for_host(m, &path, request_host.as_deref()) {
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

    // ── Header count check (defense against header-bombing) ──
    if parts.headers.len() > ctx.server_config.max_header_count {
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

    // Only scan cookies when CSRF is actually enabled — saves O(cookies) scan for
    // every request on apps where CSRF is turned off (non-prebuilt path).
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

    // ── CSRF double-submit cookie check (#24) ────────────────────────
    // State-changing methods must present the configured CSRF header matching
    // the configured CSRF cookie unless disabled globally or per-route.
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
            (None, _) => {
                // No CSRF cookie set yet — allow (first request bootstrapping).
            }
            (Some(_), None) => {
                // Header missing: defer validation until body parsing so regular
                // HTML forms can submit `__csrf` as a hidden field.
                csrf_cookie_for_body_check = csrf_cookie;
                csrf_needs_body_check = true;
            }
            _ => {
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
    let content_type = parts
        .headers
        .get(CONTENT_TYPE)
        .and_then(|value| value.to_str().ok());
    let effective_body_limit = matched_route
        .as_ref()
        .and_then(|rm| rm.route.max_body_size)
        .unwrap_or(ctx.server_config.max_request_body_size);
    let body_bytes = match tokio::time::timeout(
        ctx.server_config.body_read_timeout(),
        Limited::new(body, effective_body_limit).collect(),
    )
    .await
    {
        Ok(Ok(collected)) => collected.to_bytes(),
        Ok(Err(_)) => {
            let mut resp = text_response(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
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
        Err(_) => {
            let mut resp = text_response(StatusCode::REQUEST_TIMEOUT, "Body read timed out");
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
    };

    // ── Multipart/form-data detection and parsing ─────────────────────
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
        // Look up upload config from matched route
        let upload_cfg = to_http_method(&method_h)
            .and_then(|m| ctx.router.find(m, &path))
            .and_then(|rm| rm.route.upload_config.clone());
        match crate::multipart::parse_multipart(&body_bytes, &boundary, upload_cfg.as_ref()) {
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
        // For multipart, body_value is null — the parsed parts are passed separately
        Value::null()
    } else {
        match parse_request_body(&body_bytes, content_type) {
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

    // ── GraphQL endpoint transport (v0 start) ───────────────────────
    // Mounts `graphql "/path" { ... }` endpoints with host-aware matching,
    // parses GraphQL HTTP envelopes (GET/POST + batching), and returns
    // GraphQL-shaped responses. Schema execution lands in follow-up slices.
    let graphql_endpoint = match find_graphql_endpoint_for_request(
        &ctx.graphql_endpoints,
        &path,
        request_host.as_deref(),
    ) {
        Ok(found) => found,
        Err(ERR_INVALID_HOST) => {
            let mut resp = text_response(StatusCode::BAD_REQUEST, "invalid host");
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
        Err(ERR_UNKNOWN_HOST) => {
            let mut resp = text_response(StatusCode::NOT_FOUND, "unknown host");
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
        Err(_) => None,
    };

    if graphql_endpoint.is_some() {
        // C1 fix: GraphQL POST mutations require the X-CSRF-Token header — we
        // do NOT accept a `__csrf` body field here because GraphQL bodies are
        // JSON and unrelated to form-encoded CSRF flows. Reject early so that
        // the GraphQL parser never sees a request that failed CSRF.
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

        // Detect batch shape from the raw body — a batch starts with '['
        // (after leading whitespace). GET requests are always single.
        let was_batch = method_h == Method::POST
            && body_bytes
                .as_ref()
                .iter()
                .find(|b| !matches!(**b, b' ' | b'\t' | b'\n' | b'\r'))
                .map(|b| *b == b'[')
                .unwrap_or(false);

        // GQ9.9: serve a bundled GraphiQL UI on GET requests that ask for
        // HTML, gated behind `introspection.enabled` (default true). Skips
        // when the request looks like a standard GET-via-`?query=` call so
        // we don't shadow API consumers.
        if method_h == Method::GET
            && accept_header
                .map(|a| a.contains("text/html"))
                .unwrap_or(false)
            && query
                .as_deref()
                .map(|qs| !qs.contains("query="))
                .unwrap_or(true)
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

        let mut resp = match crate::graphql::parse_http_requests(
            &method_h,
            query.as_deref(),
            content_type,
            body_bytes.as_ref(),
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

    // Static file serving: check if the path starts with any static dir prefix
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

    // ── Pre-built response fast path ───────────────────────────────────
    // Pure static routes (no params, no state) were evaluated at startup.
    // Return the cached bytes directly — zero executor, zero allocation.
    if let Some(cached) = ctx.find_prebuilt(&method_h, &path) {
        if json_trace_active {
            trace_json_stage(
                "handle_fast.prebuilt.hit",
                method_h.as_str(),
                &path,
                "serving startup-cached response bytes",
            );
        }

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

        if json_trace_active {
            let detail = format!("status={} source=prebuilt", response.status().as_u16());
            trace_json_stage(
                "handle_fast.response.ready",
                method_h.as_str(),
                &path,
                &detail,
            );
        }
        return response;
    }

    // ── Incoming mail webhook intercept ──────────────────────────────
    // If a POST matches a registered mail incoming webhook path, handle it
    // without going through the normal router.  Verify HMAC signature,
    // store the message, and emit the configured event.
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

            // ── Signature verification (HMAC-SHA256) ──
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

                // Accept both raw hex and `sha256=<hex>` prefix forms.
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

            // ── Store the inbound message ──
            let msg = body_value.clone();
            mail::inject_incoming(config_name, &inc.source, msg.clone());

            // ── Emit event ──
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

    // ── SSE route detection ──────────────────────────────────────────
    // Check if this request matches an SSE route before the normal path.
    // SSE routes require streaming so they use a dedicated handler.
    {
        let method = to_http_method(&method_h);
        if let Some(method) = method {
            if let Some(rm) = match ctx
                .router
                .find_for_host(method, &path, request_host.as_deref())
            {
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
                    maybe_bootstrap_csrf_cookie(
                        &mut resp,
                        &ctx.server_config.csrf,
                        has_csrf_cookie,
                    );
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
                    maybe_bootstrap_csrf_cookie(
                        &mut resp,
                        &ctx.server_config.csrf,
                        has_csrf_cookie,
                    );
                    return resp;
                }
                Err(_) => None,
            } {
                if rm.route.sse {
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
                        Some(&rm),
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
    }

    // When deferred HTML is present, use the streaming execution path.
    // This runs the route handler in spawn_blocking and streams HTML chunks
    // through a channel so the browser gets the shell before slow components finish.
    if ctx.has_deferred_html {
        let mut resp = handle_streaming(ctx, event_bus, path, method_h, query, body_value).await;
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

    // ── Request-scoped arena ─────────────────────────────────────────
    // Keep this off by default for async HTTP serving. The current arena is
    // thread-local, while Tokio can interleave multiple in-flight requests on
    // the same worker thread; resetting one request's arena can invalidate
    // values still owned by another suspended request.
    let request_arena_enabled = std::env::var("RYO_ENABLE_REQUEST_ARENA")
        .ok()
        .is_some_and(|v| matches!(v.as_str(), "1" | "true" | "TRUE" | "yes" | "on"));
    ryo_value::value::ARENA_ACTIVE.with(|a| a.set(request_arena_enabled));

    // ── Auto-telemetry: start request timing ──────────────────────────
    let telem_service = ctx.telemetry_service_name.clone();
    let telem_start = if telem_service.is_some() {
        // Clear thread-local telemetry entries for this request
        TELEMETRY_ENTRIES.with(|e| e.borrow_mut().clear());
        // Generate a unique trace_id for this request (128-bit hex)
        let trace_id = ryo_builtins::telemetry::generate_trace_id();
        TELEMETRY_TRACE_ID.with(|t| *t.borrow_mut() = Some(trace_id.clone()));
        // Also set in the telemetry module's thread-local for log injection
        ryo_builtins::telemetry::set_current_trace_id(Some(trace_id));
        Some(std::time::Instant::now())
    } else {
        None
    };

    let telem_method = method_h.to_string();
    let telem_path = path.clone();

    let body_len = body_bytes.len();

    // ── Per-route timeout (#17) ───────────────────────────────────────
    let route_timeout = matched_route.as_ref().and_then(|rm| rm.route.timeout_ms);

    if json_trace_active {
        let detail = route_timeout
            .map(|ms| format!("route_timeout_ms={ms}"))
            .unwrap_or_else(|| "route_timeout_ms=none".to_string());
        trace_json_stage(
            "handle_fast.execute_route_fast.call",
            method_h.as_str(),
            &path,
            &detail,
        );
    }

    let route_result = if let Some(ms) = route_timeout {
        match tokio::time::timeout(
            std::time::Duration::from_millis(ms),
            execute_route_fast(
                ctx,
                path,
                method_h,
                query,
                body_value,
                &parts.headers,
                body_len,
                request_host.as_deref(),
                multipart_result,
            ),
        )
        .await
        {
            Ok(r) => r,
            Err(_) => Err("__408__".into()),
        }
    } else {
        execute_route_fast(
            ctx,
            path,
            method_h,
            query,
            body_value,
            &parts.headers,
            body_len,
            request_host.as_deref(),
            multipart_result,
        )
        .await
    };

    // Inline GC check (~1ns atomic load when under threshold).
    // Lock-free swap pattern means this never blocks register() or other requests.
    ryo_value::gc::collect_if_needed();

    let mut response = match route_result {
        Ok((v, pending_events, html_chunks, resp_headers, resp_cookies)) => {
            if !pending_events.is_empty() {
                event_bus.emit_all(pending_events);
            }

            // Extract status code for telemetry before building response
            let telem_status = if telem_service.is_some() {
                match v.kind() {
                    ValueKind::Response(r) => r.status,
                    ValueKind::Null => 204,
                    _ => 200,
                }
            } else {
                0
            };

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
                let header_val = build_set_cookie_header(&cookie, &ctx.server_config.cookies);
                if let Ok(hv) = hyper::header::HeaderValue::from_str(&header_val) {
                    response.headers_mut().append(hyper::header::SET_COOKIE, hv);
                }
            }

            // ── Auto-telemetry: print request trace tree ──────────────
            if let (Some(start), Some(svc)) = (telem_start, &telem_service) {
                let total_dur = start.elapsed().as_micros();
                let mut entries = TELEMETRY_ENTRIES.with(|e| std::mem::take(&mut *e.borrow_mut()));
                let trace_id = TELEMETRY_TRACE_ID.with(|t| t.borrow().clone());

                // Merge trace block entries from user trace "Name" { ... } blocks
                for (label, dur_us) in ryo_builtins::telemetry::drain_trace_block_entries() {
                    entries.push(ryo_builtins::telemetry::AutoSpanEntry {
                        label,
                        duration_us: dur_us,
                        detail: "(custom trace block)".to_string(),
                    });
                }

                // Compute overhead: total minus sum of children
                let children_sum: u128 = entries.iter().map(|e| e.duration_us).sum();
                if total_dur > children_sum {
                    let overhead = total_dur - children_sum;
                    if overhead > 10 {
                        // Only show if > 0.01ms to avoid noise
                        entries.push(ryo_builtins::telemetry::AutoSpanEntry {
                            label: "⚙ Framework Overhead".to_string(),
                            duration_us: overhead,
                            detail: "router + serialization".to_string(),
                        });
                    }
                }

                ryo_builtins::telemetry::auto_print_request_tree(
                    &telem_method,
                    &telem_path,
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
            // ── Auto-telemetry for 404 ──
            if let (Some(start), Some(svc)) = (telem_start, &telem_service) {
                let total_dur = start.elapsed().as_micros();
                let trace_id = TELEMETRY_TRACE_ID.with(|t| t.borrow().clone());
                ryo_builtins::telemetry::auto_print_request_tree(
                    &telem_method,
                    &telem_path,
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
        Err(e) if e == "__413__" => text_response(
            StatusCode::PAYLOAD_TOO_LARGE,
            "Request body exceeds route limit",
        ),
        Err(e) if e == "__401__" => text_response(StatusCode::UNAUTHORIZED, "Unauthorized"),
        Err(e) if e == "__408__" => {
            text_response(StatusCode::REQUEST_TIMEOUT, "Route handler timed out")
        }
        Err(e) => {
            eprintln!("[ryo] 500 {} {} — {}", telem_method, telem_path, e);
            // ── Auto-telemetry for 500 ──
            if let (Some(start), Some(svc)) = (telem_start, &telem_service) {
                let total_dur = start.elapsed().as_micros();
                let trace_id = TELEMETRY_TRACE_ID.with(|t| t.borrow().clone());
                ryo_builtins::telemetry::auto_print_request_tree(
                    &telem_method,
                    &telem_path,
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

    // ── Inject standard response headers (#13, #21, #22) ──────────────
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
        // Per-route extra response headers
        for (name, value) in &rm.route.route_headers {
            if let (Ok(hn), Ok(hv)) = (
                hyper::header::HeaderName::from_bytes(name.as_bytes()),
                hyper::header::HeaderValue::from_str(value),
            ) {
                response.headers_mut().insert(hn, hv);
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

    // Security headers
    apply_security_headers(&mut response, &ctx.server_config.security_headers);

    // ── CSRF cookie bootstrap (#24) ──────────────────────────────────
    // If client had no __csrf cookie, issue one so subsequent POSTs can
    // include it in the X-CSRF-Token header (double-submit pattern).
    maybe_bootstrap_csrf_cookie(&mut response, &ctx.server_config.csrf, has_csrf_cookie);

    // ── Structured request log (#15) ──────────────────────────────────
    if let Some(request_start) = request_start {
        let elapsed = request_start.elapsed();
        let status = response.status().as_u16();
        let log_req_id = req_id.as_deref().unwrap_or("");
        eprintln!(
            "{{\"ts\":\"{}\",\"method\":\"{}\",\"path\":\"{}\",\"status\":{},\"dur_ms\":{:.2},\"req_id\":\"{}\"}}",
            chrono_now_iso(),
            telem_method,
            telem_path,
            status,
            elapsed.as_secs_f64() * 1000.0,
            log_req_id,
        );

        // RED metrics (#38) are recorded at the outer wrapper to cover all
        // paths (panics, timeouts, OPTIONS, streaming, early returns).
        ryo_runtime::metrics::emit_request_log(
            &telem_method,
            &telem_path,
            status,
            elapsed,
            log_req_id,
        );
    }

    if request_arena_enabled {
        // ── Arena reset: all data has been serialized into the hyper Response.
        // Free all arena memory in one shot.
        ryo_value::value::ARENA_ACTIVE.with(|a| a.set(false));
        ryo_value::value::arena_reset();
    }

    response
}

/// Hot path: uses pre-computed ServerContext (zero build_registry / HashMap clone per request).
pub async fn execute_route_fast(
    ctx: &ServerContext,
    path: String,
    method_h: Method,
    query: Option<String>,
    body: Value,
    req_headers: &hyper::HeaderMap,
    body_len: usize,
    request_host: Option<&str>,
    multipart: Option<crate::multipart::MultipartResult>,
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
    let json_trace_active = should_trace_json_path(&path);
    if json_trace_active {
        trace_json_stage("execute_route_fast.enter", method_h.as_str(), &path, "");
    }

    let method = to_http_method(&method_h);
    let Some(method) = method else {
        return Err("Method not supported".into());
    };

    let route_match = ctx.router.find_for_host(method, &path, request_host)?;
    let Some(RouteMatch {
        route,
        params: path_params,
    }) = route_match
    else {
        return Err("Not Found".into());
    };

    if json_trace_active {
        let detail = format!(
            "matched_route={} uses_state={} prebuilt={} sse={}",
            route.path, route.uses_state, route.prebuilt, route.sse
        );
        trace_json_stage(
            "execute_route_fast.route.matched",
            method_h.as_str(),
            &path,
            &detail,
        );
    }

    // ── Per-route body-size limit (#16) ──────────────────────────
    if let Some(max) = route.max_body_size {
        if body_len > max {
            return Err("__413__".into());
        }
    }

    // ── Per-route auth mode check ────────────────────────────────
    if let Some(ref mode) = route.auth_mode {
        let auth_header = req_headers
            .get(hyper::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok());
        match mode.as_str() {
            "bearer" => {
                match auth_header {
                    Some(h) if h.starts_with("Bearer ") && h.len() > 7 => { /* OK */ }
                    _ => return Err("__401__".into()),
                }
            }
            "basic" => {
                match auth_header {
                    Some(h) if h.starts_with("Basic ") && h.len() > 6 => { /* OK */ }
                    _ => return Err("__401__".into()),
                }
            }
            "api_key" => {
                let has_key = req_headers.get("x-api-key").is_some()
                    || req_headers.get(hyper::header::AUTHORIZATION).is_some();
                if !has_key {
                    return Err("__401__".into());
                }
            }
            _ => { /* unknown mode — skip check */ }
        }
    }

    let query_map = crate::query::parse_query(&query.unwrap_or("".into()));
    if json_trace_active {
        let detail = format!(
            "query_params={} path_params={}",
            query_map.len(),
            path_params.len()
        );
        trace_json_stage(
            "execute_route_fast.query.parsed",
            method_h.as_str(),
            &path,
            &detail,
        );
    }

    // ── Multipart body assembly ───────────────────────────────────
    // When multipart data is present and route has body:Type, assemble the
    // body map from multipart fields (text fields + upload values).
    let (body, mp_files, mp_form) = if let Some(mp) = multipart {
        let mut body_map = std::collections::HashMap::new();

        // Add text fields
        for (key, val) in &mp.form {
            body_map.insert(key.clone(), val.clone());
        }
        // Add file fields. File parts are ALWAYS exposed as a list, even
        // when only one file was uploaded — otherwise a `[upload]`-typed
        // field would semantically fail validation when the client sent a
        // single file (multipart has no wire-level "list of one"). Routes
        // that want a single file should declare `[upload]` and index `[0]`.
        for (key, uploads) in &mp.files {
            body_map.insert(key.clone(), Value::list(uploads.clone()));
        }

        let files_val = crate::multipart::files_to_value(&mp.files);
        let form_val = crate::multipart::form_to_value(&mp.form);

        (Value::map(body_map), Some(files_val), Some(form_val))
    } else {
        (body, None, None)
    };

    let body = match prepare_route_body(ctx.program.as_ref(), &route, body) {
        Ok(value) => value,
        Err(response) => return Ok((response, Vec::new(), Vec::new(), Vec::new(), Vec::new())),
    };

    // Run middlewares before route handler
    if !route.middleware_chain.is_empty() {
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
        for (rname, rval) in ctx.resource_values.iter() {
            exec.env_set(rname, rval.clone());
        }
        exec.set_async_events(true);
        let req_val = build_request_value(
            &method_h,
            &path,
            &query_map,
            &body,
            req_headers,
            mp_files.as_ref(),
            mp_form.as_ref(),
        );

        let telem_active = ctx.telemetry_service_name.is_some();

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

                let mw_start = if telem_active {
                    Some(std::time::Instant::now())
                } else {
                    None
                };

                let mw_result = exec.execute_fn(&mw_fn).await?;

                if telem_active {
                    let dur = mw_start.unwrap().elapsed().as_micros();
                    let short_circuited = !mw_result.is_null();
                    TELEMETRY_ENTRIES.with(|e| {
                        e.borrow_mut().push(AutoSpanEntry {
                            label: format!("MW: {}", mw_ref.name),
                            duration_us: dur,
                            detail: if short_circuited {
                                "short-circuit".to_string()
                            } else {
                                String::new()
                            },
                        });
                    });
                }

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

                let prov_start = if telem_active {
                    Some(std::time::Instant::now())
                } else {
                    None
                };

                let prov_result = exec.execute_fn(&prov_fn).await.map_err(|e| e.to_string())?;

                let rejected = prov_result.as_response().is_some();

                if telem_active {
                    let dur = prov_start.unwrap().elapsed().as_micros();
                    TELEMETRY_ENTRIES.with(|e| {
                        e.borrow_mut().push(AutoSpanEntry {
                            label: format!("Provider: {}", pref.provider),
                            duration_us: dur,
                            detail: if rejected {
                                "✗ rejected".to_string()
                            } else {
                                "✓".to_string()
                            },
                        });
                    });
                }

                if rejected {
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

        let handler_start = if telem_active {
            Some(std::time::Instant::now())
        } else {
            None
        };

        // Prefer the JIT-compiled route handler when available.
        let jit_key = (route.handler.span.start, route.handler.span.end);
        let result = if let Some(ref cache) = ctx.jit_cache {
            if let Some(&fn_ptr) = cache.route_fns.get(&jit_key) {
                if json_trace_active {
                    trace_json_stage(
                        "execute_route_fast.route.jit.hit",
                        method_h.as_str(),
                        &path,
                        "dispatching native route fn",
                    );
                }

                let jit_ctx = ryo_runtime::jit::JitContext {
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
                    blocking_fns: std::sync::Arc::new(ctx.funcs.blocking.clone()),
                };

                // Pre-compute req bits before conditionally moving jit_ctx.
                let req_bits: Option<u64> = if !route.handler.params.is_empty() {
                    let req_val = req_arg.unwrap_or_else(|| {
                        build_request_value(
                            &method_h,
                            &path,
                            &query_map,
                            &body,
                            req_headers,
                            mp_files.as_ref(),
                            mp_form.as_ref(),
                        )
                    });
                    Some(req_val.to_bits())
                } else {
                    None
                };

                let (raw, jit_headers) = if ctx.blocking_route_spans.contains(&jit_key) {
                    // Blocking route: run native code on tokio's blocking thread pool
                    // so this LocalSet remains free to serve /ping and other light routes.
                    tokio::task::spawn_blocking(move || {
                        let mut jit_ctx = jit_ctx;
                        let raw = if let Some(bits) = req_bits {
                            let args = [bits];
                            unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
                        } else {
                            unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
                        };
                        let headers = std::mem::take(&mut jit_ctx.pending_headers);
                        (raw, headers)
                    })
                    .await
                    .unwrap_or_else(|_| (Value::null().to_bits(), Vec::new()))
                } else {
                    // Non-blocking route: direct call, zero spawn_blocking overhead.
                    let mut jit_ctx = jit_ctx;
                    let raw = if let Some(bits) = req_bits {
                        let args = [bits];
                        unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
                    } else {
                        unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
                    };
                    (raw, std::mem::take(&mut jit_ctx.pending_headers))
                };

                // Collect pending headers from JIT context.
                let pending = exec.take_pending_events();
                let chunks = exec.take_html_chunks();
                exec.release();
                if json_trace_active {
                    trace_json_stage(
                        "execute_route_fast.route.jit.return",
                        method_h.as_str(),
                        &path,
                        "route value returned from JIT",
                    );
                }
                return Ok((
                    Value::from_bits(raw),
                    pending,
                    chunks,
                    jit_headers,
                    Vec::new(),
                ));
            }
            // Fall through to executor if route wasn't JIT-compiled.
            if let Some(req_arg) = req_arg {
                exec.execute_fn_with_args(&route.handler, &[req_arg]).await
            } else {
                exec.execute_fn(&route.handler).await
            }
        } else if let Some(req_arg) = req_arg {
            exec.execute_fn_with_args(&route.handler, &[req_arg]).await
        } else {
            exec.execute_fn(&route.handler).await
        }
        .map_err(|e| e.to_string())?;

        if telem_active {
            let dur = handler_start.unwrap().elapsed().as_micros();
            TELEMETRY_ENTRIES.with(|e| {
                e.borrow_mut().push(AutoSpanEntry {
                    label: "Route Handler".to_string(),
                    duration_us: dur,
                    detail: String::new(),
                });
            });
        }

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
            if json_trace_active {
                trace_json_stage(
                    "execute_route_fast.jit.fastpath.hit",
                    method_h.as_str(),
                    &path,
                    "dispatching JIT fast path",
                );
            }

            let jit_ctx = ryo_runtime::jit::JitContext {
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
                blocking_fns: std::sync::Arc::new(ctx.funcs.blocking.clone()),
            };

            // Pre-compute req bits before conditionally moving jit_ctx.
            let req_bits: Option<u64> = if !route.handler.params.is_empty() {
                let req_val = build_request_value(
                    &method_h,
                    &path,
                    &query_map,
                    &body,
                    req_headers,
                    mp_files.as_ref(),
                    mp_form.as_ref(),
                );
                Some(req_val.to_bits())
            } else {
                None
            };

            let (result, pending_headers) = if ctx.blocking_route_spans.contains(&key) {
                // Blocking route: offload to tokio's blocking thread pool.
                tokio::task::spawn_blocking(move || {
                    let mut jit_ctx = jit_ctx;
                    let raw = if let Some(bits) = req_bits {
                        let args = [bits];
                        unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
                    } else {
                        unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
                    };
                    let headers = std::mem::take(&mut jit_ctx.pending_headers);
                    (Value::from_bits(raw), headers)
                })
                .await
                .unwrap_or_else(|_| (Value::null(), Vec::new()))
            } else {
                // Non-blocking route: direct call, zero overhead.
                let mut jit_ctx = jit_ctx;
                let raw = if let Some(bits) = req_bits {
                    let args = [bits];
                    unsafe { fn_ptr(&mut jit_ctx as *mut _, args.as_ptr(), 1) }
                } else {
                    unsafe { fn_ptr(&mut jit_ctx as *mut _, std::ptr::null(), 0) }
                };
                (
                    Value::from_bits(raw),
                    std::mem::take(&mut jit_ctx.pending_headers),
                )
            };

            if json_trace_active {
                trace_json_stage(
                    "execute_route_fast.jit.fastpath.return",
                    method_h.as_str(),
                    &path,
                    "route value returned from JIT fast path",
                );
            }
            return Ok((result, Vec::new(), Vec::new(), pending_headers, Vec::new()));
        }
    }

    // ── Executor fallback ──
    if json_trace_active {
        trace_json_stage(
            "execute_route_fast.executor.fallback",
            method_h.as_str(),
            &path,
            "running executor path",
        );
    }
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
    for (rname, rval) in ctx.resource_values.iter() {
        exec.env_set(rname, rval.clone());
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

    let telem_active_fb = ctx.telemetry_service_name.is_some();

    let handler_start_fb = if telem_active_fb {
        Some(std::time::Instant::now())
    } else {
        None
    };

    let result = if route.handler.params.len() == 1 {
        let req_val = build_request_value(
            &method_h,
            &path,
            &query_map,
            &body,
            req_headers,
            mp_files.as_ref(),
            mp_form.as_ref(),
        );
        exec.execute_fn_with_args(&route.handler, &[req_val]).await
    } else {
        exec.execute_fn(&route.handler).await
    }
    .map_err(|e| e.to_string())?;

    if telem_active_fb {
        let dur = handler_start_fb.unwrap().elapsed().as_micros();
        TELEMETRY_ENTRIES.with(|e| {
            e.borrow_mut().push(AutoSpanEntry {
                label: "Route Handler".to_string(),
                duration_us: dur,
                detail: String::new(),
            });
        });
    }

    let pending = exec.take_pending_events();
    let resp_headers = exec.take_response_headers();
    let resp_cookies = exec.take_response_cookies();
    let chunks = exec.take_html_chunks();
    exec.release();
    if json_trace_active {
        trace_json_stage(
            "execute_route_fast.executor.return",
            method_h.as_str(),
            &path,
            "route value returned from executor",
        );
    }
    Ok((result, pending, chunks, resp_headers, resp_cookies))
}

/// Inject request headers as a typed map into the executor.
/// Only injects when the route declares a `headers: TypeName` injection.
/// Only fields declared in the type are extracted (no leaking all headers).
pub fn inject_request_headers_into_exec(
    exec: &mut Executor,
    req_headers: &hyper::HeaderMap,
    route: &ryo_compiler::ast::RouteDecl,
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
pub fn inject_request_cookies_into_exec(
    exec: &mut Executor,
    req_headers: &hyper::HeaderMap,
    route: &ryo_compiler::ast::RouteDecl,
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
pub fn build_set_cookie_header(cookie: &PendingCookie, defaults: &ServerCookieDefaults) -> String {
    let mut s = format!("{}={}", cookie.name, cookie.value);
    if let Some(ref path) = cookie.path.as_ref().or(defaults.path.as_ref()) {
        s.push_str(&format!("; Path={}", path));
    }
    if let Some(ref domain) = cookie.domain {
        s.push_str(&format!("; Domain={}", domain));
    }
    if let Some(max_age) = cookie.max_age {
        s.push_str(&format!("; Max-Age={}", max_age));
    }
    if cookie.http_only.unwrap_or(defaults.http_only) {
        s.push_str("; HttpOnly");
    }
    if cookie.secure.unwrap_or(defaults.secure) {
        s.push_str("; Secure");
    }
    match cookie.same_site.as_ref() {
        Some(same_site) => s.push_str(&format!("; SameSite={}", same_site)),
        None => s.push_str(&format!("; SameSite={}", defaults.same_site)),
    }
    s
}

/// Try to serve a static file if the request path matches any static dir.
/// `static "/public"` means requests to `/public/foo.js` serve `./public/foo.js`.
///
/// Security (roadmap #60): reject traversal at the URL layer (`..`, `.`, `\`,
/// NUL, absolute segments) AND confirm that the resolved filesystem path
/// (after following symlinks) is contained in the canonicalized root. Either
/// check alone is insufficient — the string check stops obvious attacks
/// without touching disk; the canonicalization check stops symlink escapes
/// that URL-level scrubbing can't see.
pub fn try_serve_static(static_dirs: &[String], req_path: &str) -> Option<Response<HttpBody>> {
    for dir in static_dirs {
        let prefix = if dir.starts_with('/') {
            dir.as_str()
        } else {
            return None;
        };
        if !(req_path.starts_with(prefix)
            && (req_path.len() == prefix.len()
                || req_path.as_bytes().get(prefix.len()) == Some(&b'/')))
        {
            continue;
        }

        // Map URL path → relative filesystem path. Strip the matching prefix
        // (not just the leading "/") so that `static "/assets"` mapped to
        // `./assets` does not double-prefix.
        let fs_rel = req_path[1..].to_string();

        // URL-level defense: reject any obviously dangerous shape before we
        // touch the filesystem. This keeps disk I/O off the attack path.
        if !is_safe_url_path(&fs_rel) {
            return Some(text_response(StatusCode::FORBIDDEN, "Forbidden"));
        }

        // Resolve the canonical root once. If the configured directory does
        // not exist we treat this as 404 rather than leaking config state.
        let root_rel = &prefix[1..]; // "/public" → "public"
        let root_canon = match std::fs::canonicalize(root_rel) {
            Ok(p) => p,
            Err(_) => return Some(text_response(StatusCode::NOT_FOUND, "Not Found")),
        };

        // Resolve the requested file. canonicalize() follows symlinks, so the
        // containment check below catches "symlink inside root pointing out".
        let target_canon = match std::fs::canonicalize(std::path::Path::new(&fs_rel)) {
            Ok(p) => p,
            Err(_) => return Some(text_response(StatusCode::NOT_FOUND, "Not Found")),
        };

        // Containment: the resolved file must live under the resolved root.
        if !target_canon.starts_with(&root_canon) {
            return Some(text_response(StatusCode::FORBIDDEN, "Forbidden"));
        }

        let md = match std::fs::metadata(&target_canon) {
            Ok(m) => m,
            Err(_) => return Some(text_response(StatusCode::NOT_FOUND, "Not Found")),
        };
        if !md.is_file() {
            // Directory listings and special files (sockets, fifos) are not
            // served — an attacker can't turn a mounted device into content.
            return Some(text_response(StatusCode::NOT_FOUND, "Not Found"));
        }

        return match std::fs::read(&target_canon) {
            Ok(contents) => {
                let mime = guess_content_type(&fs_rel);
                let resp = Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", mime)
                    .body(full_body(Bytes::from(contents)))
                    .unwrap_or_else(|_| {
                        Response::new(full_body(Bytes::from("Internal Server Error")))
                    });
                Some(resp)
            }
            Err(_) => Some(text_response(StatusCode::NOT_FOUND, "Not Found")),
        };
    }
    None
}

/// Validate a relative URL→FS path before it touches disk.
///
/// Accepts `a/b/c.txt`; rejects `..`, `.`, empty segments, NUL bytes,
/// backslashes (Windows traversal), percent-encoded traversal, and any
/// absolute segment. This is a URL-level defense-in-depth; the caller must
/// still do a canonicalize + containment check to catch symlink escapes.
pub fn is_safe_url_path(rel: &str) -> bool {
    if rel.is_empty() {
        return false;
    }
    if rel.as_bytes().contains(&0) {
        return false;
    }
    if rel.contains('\\') {
        return false;
    }
    // `%2e%2e` / `%2E%2E` — don't rely on the OS to reject this.
    let lowered = rel.to_ascii_lowercase();
    if lowered.contains("%2e%2e") || lowered.contains("%2e.") || lowered.contains(".%2e") {
        return false;
    }
    for seg in rel.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return false;
        }
    }
    true
}

pub fn guess_content_type(path: &str) -> &'static str {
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
pub fn build_request_value(
    method_h: &Method,
    path: &str,
    query_map: &std::collections::HashMap<String, String>,
    body: &Value,
    req_headers: &hyper::HeaderMap,
    mp_files: Option<&Value>,
    mp_form: Option<&Value>,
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

    // ── Multipart fields ─────────────────────────────────────────
    if let Some(files) = mp_files {
        req.insert(Arc::<str>::from("files"), files.clone());
    }
    if let Some(form) = mp_form {
        req.insert(Arc::<str>::from("form"), form.clone());
    }

    Value::map(req)
}

pub fn prepare_route_body(
    program: &Program,
    route: &ryo_compiler::ast::RouteDecl,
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

pub fn coerce_value_against_type_decl(
    value: &Value,
    type_decl: &ryo_compiler::ast::TypeDecl,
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

// ── Input-validation caps (roadmap #61) ────────────────────────
// Applied at the typed-body coercion layer. JSON bodies are already
// bounded by #63 (size) + #62 (depth) at parse time; these caps add
// the semantic upper bounds every handler can rely on without writing
// its own guard. Handlers that need larger fields must declare
// `any` / `map` / `list` and do their own validation.

/// Max length of a `str`-typed field in bytes (64 KiB).
pub const MAX_INPUT_STR_LEN: usize = 64 * 1024;
/// Max element count of an array/list-typed field.
pub const MAX_INPUT_ARRAY_LEN: usize = 10_000;
/// Max entry count of a map-typed field.
pub const MAX_INPUT_MAP_ENTRIES: usize = 1_000;

pub fn coerce_value_against_type_annotation(
    value: &Value,
    type_ann: &ryo_compiler::ast::TypeAnnotation,
    program: &Program,
    path: &str,
    details: &mut Vec<serde_json::Value>,
) -> Option<Value> {
    use ryo_compiler::ast::TypeAnnotation;

    match type_ann {
        TypeAnnotation::Any => Some(value.clone()),
        TypeAnnotation::Str => {
            if let Some(text) = value.as_str_val() {
                if text.len() > MAX_INPUT_STR_LEN {
                    push_validation_error(
                        details,
                        path,
                        &format!("string exceeds {} bytes", MAX_INPUT_STR_LEN),
                        "str",
                    );
                    return None;
                }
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
            if list.len() > MAX_INPUT_ARRAY_LEN {
                push_validation_error(
                    details,
                    path,
                    &format!("array exceeds {} items", MAX_INPUT_ARRAY_LEN),
                    "array",
                );
                return None;
            }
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
                if list.len() > MAX_INPUT_ARRAY_LEN {
                    push_validation_error(
                        details,
                        path,
                        &format!("list exceeds {} items", MAX_INPUT_ARRAY_LEN),
                        "list",
                    );
                    return None;
                }
                Some(Value::list(list.iter().cloned().collect()))
            } else {
                push_type_mismatch(details, path, type_ann, value);
                None
            }
        }
        TypeAnnotation::Map => {
            if let Some(map) = value.as_map() {
                if map.len() > MAX_INPUT_MAP_ENTRIES {
                    push_validation_error(
                        details,
                        path,
                        &format!("map exceeds {} entries", MAX_INPUT_MAP_ENTRIES),
                        "map",
                    );
                    return None;
                }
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
        TypeAnnotation::Upload => {
            // Accept Upload values directly.
            if value.as_upload().is_some() {
                return Some(value.clone());
            }
            // Multipart always exposes file fields as a list (it has no
            // wire-level "list of one"). When a route declares a scalar
            // `upload` field, transparently unwrap a single-element list
            // so single-file uploads work without forcing `[upload]` + `[0]`.
            if let Some(items) = value.as_list() {
                if items.len() == 1 && items[0].as_upload().is_some() {
                    return Some(items[0].clone());
                }
            }
            push_type_mismatch(details, path, type_ann, value);
            None
        }
    }
}

pub fn coerce_numeric_value(
    value: &Value,
    path: &str,
    details: &mut Vec<serde_json::Value>,
    expected: &ryo_compiler::ast::TypeAnnotation,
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

pub fn push_type_mismatch(
    details: &mut Vec<serde_json::Value>,
    path: &str,
    expected: &ryo_compiler::ast::TypeAnnotation,
    value: &Value,
) {
    push_validation_error(
        details,
        path,
        &format!("expected {}, got {}", expected, value.type_name()),
        &expected.to_string(),
    );
}

pub fn push_validation_error(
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

pub fn join_field_path(prefix: &str, field: &str) -> String {
    if prefix.is_empty() {
        field.to_string()
    } else {
        format!("{}.{}", prefix, field)
    }
}

pub fn display_field_path(path: &str) -> &str {
    if path.is_empty() { "body" } else { path }
}

pub fn validation_error_response(details: Vec<serde_json::Value>) -> Value {
    let body = serde_json::json!({
        "error": "validation_failed",
        "details": details,
    })
    .to_string();

    Value::response(ryo_value::value::Response {
        status: 400,
        body,
        content_type: "application/json".into(),
        redirect_location: None,
    })
}

pub fn internal_validation_error_response(type_name: &str) -> Value {
    let body = serde_json::json!({
        "error": "invalid_route_body_type",
        "type": type_name,
    })
    .to_string();

    Value::response(ryo_value::value::Response {
        status: 500,
        body,
        content_type: "application/json".into(),
        redirect_location: None,
    })
}

pub fn parse_request_body(body: &[u8], content_type: Option<&str>) -> Result<Value, String> {
    if body.is_empty() {
        return Ok(Value::null());
    }

    match normalize_content_type(content_type) {
        Some("application/json") => parse_json_body_checked(body),
        Some("application/x-www-form-urlencoded") => parse_form_body(body),
        Some(_) => match std::str::from_utf8(body) {
            Ok(text) => Ok(Value::str(text)),
            Err(_) => Err("Request body must be valid UTF-8".into()),
        },
        None => {
            // Only speculatively parse as JSON if the body is within the JSON
            // size cap; otherwise fall back to UTF-8 text. This keeps the
            // "no content-type" legacy fallback from turning into a DoS vector.
            if body.len() <= MAX_JSON_BODY_SIZE {
                if let Ok(json) = serde_json::from_slice::<serde_json::Value>(body) {
                    if json_depth(&json) <= MAX_JSON_DEPTH {
                        return Ok(json_to_value(&json));
                    }
                }
            }
            match std::str::from_utf8(body) {
                Ok(text) => Ok(Value::str(text)),
                Err(_) => Err("Request body must be valid UTF-8 or JSON".into()),
            }
        }
    }
}

/// Parse a JSON request body with explicit size + nesting-depth caps.
/// Roadmap #62 (depth) and #63 (size) — both return 400 via the caller.
pub fn parse_json_body_checked(body: &[u8]) -> Result<Value, String> {
    if body.len() > MAX_JSON_BODY_SIZE {
        return Err(format!("JSON body exceeds {} bytes", MAX_JSON_BODY_SIZE));
    }
    let parsed: serde_json::Value =
        serde_json::from_slice(body).map_err(|_| "Request body must be valid JSON".to_string())?;
    if json_depth(&parsed) > MAX_JSON_DEPTH {
        return Err(format!(
            "JSON body nesting exceeds {} levels",
            MAX_JSON_DEPTH
        ));
    }
    Ok(json_to_value(&parsed))
}

/// Return the maximum nesting depth of a parsed JSON value.
/// Scalars have depth 0; a flat object/array has depth 1.
pub fn json_depth(v: &serde_json::Value) -> usize {
    match v {
        serde_json::Value::Array(items) => 1 + items.iter().map(json_depth).max().unwrap_or(0),
        serde_json::Value::Object(entries) => {
            1 + entries.values().map(json_depth).max().unwrap_or(0)
        }
        _ => 0,
    }
}

pub fn program_uses_deferred_html(program: &Program) -> bool {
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
pub fn mw_decl_to_fn_expr(mw: &ryo_compiler::ast::MiddlewareDeclTop) -> ryo_compiler::ast::FnExpr {
    ryo_compiler::ast::FnExpr {
        span: mw.span,
        params: vec![],
        body: mw.body.clone(),
        local_count: mw.local_count,
    }
}

pub fn provider_decl_to_fn_expr(p: &ryo_compiler::ast::ProviderDecl) -> ryo_compiler::ast::FnExpr {
    ryo_compiler::ast::FnExpr {
        span: p.span,
        params: vec![],
        body: p.body.clone(),
        local_count: p.local_count,
    }
}

/// Format a `RuntimeControl` error for user-facing messages.
pub fn runtime_control_to_string(e: ryo_value::control::RuntimeControl) -> String {
    use ryo_value::control::RuntimeControl;
    match e {
        RuntimeControl::Error(msg) => msg,
        RuntimeControl::Throw(val) => format!("Uncaught throw: {val:?}"),
        other => format!("{other:?}"),
    }
}

pub fn block_uses_deferred_html(block: &ryo_compiler::ast::Block) -> bool {
    block.stmts.iter().any(stmt_uses_deferred_html)
}

pub fn stmt_uses_deferred_html(stmt: &ryo_compiler::ast::Stmt) -> bool {
    use ryo_compiler::ast::Stmt;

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
        Stmt::Is { cond, .. } => expr_uses_deferred_html(cond),
    }
}

pub fn expr_uses_deferred_html(expr: &ryo_compiler::ast::Expr) -> bool {
    use ryo_compiler::ast::{CatchHandler, ExprKind};

    match &expr.kind {
        ExprKind::Null
        | ExprKind::Bool(_)
        | ExprKind::Number(_)
        | ExprKind::Duration(_)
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
            expr_uses_deferred_html(callee)
                || args.iter().any(|a| expr_uses_deferred_html(a.expr()))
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
        ExprKind::ForceThrow(inner) => expr_uses_deferred_html(inner),
        ExprKind::Lambda(_, body) => expr_uses_deferred_html(body),
        ExprKind::Match { value, arms } => {
            expr_uses_deferred_html(value)
                || arms.iter().any(|(_, arm)| expr_uses_deferred_html(arm))
        }
        ExprKind::StructInit(_, fields) => fields
            .iter()
            .any(|(_, value)| expr_uses_deferred_html(value)),
        ExprKind::Html(nodes) => html_nodes_use_deferred(nodes),
        ExprKind::IsType(inner, _) => expr_uses_deferred_html(inner),
        ExprKind::TraceBlock { name, body } => {
            expr_uses_deferred_html(name) || body.stmts.iter().any(|s| stmt_uses_deferred_html(s))
        }
        ExprKind::ShCmd { parts, opts: _ } => parts.iter().any(expr_uses_deferred_html),
        ExprKind::ShBlock { lines, opts: _ } => {
            lines.iter().any(|l| l.iter().any(expr_uses_deferred_html))
        }
    }
}

pub fn html_nodes_use_deferred(nodes: &[ryo_compiler::ast::HtmlNode]) -> bool {
    use ryo_compiler::ast::HtmlNode;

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

pub fn html_attr_uses_deferred(attr: &ryo_compiler::ast::HtmlAttr) -> bool {
    match attr {
        ryo_compiler::ast::HtmlAttr::Static { .. } => false,
        ryo_compiler::ast::HtmlAttr::Dynamic { value, .. } => expr_uses_deferred_html(value),
    }
}

pub fn normalize_content_type(content_type: Option<&str>) -> Option<&str> {
    content_type
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| value.split(';').next().unwrap_or(value).trim())
        .filter(|value| !value.is_empty())
}

pub fn parse_form_body(body: &[u8]) -> Result<Value, String> {
    let mut map = std::collections::HashMap::new();
    for (key, value) in url::form_urlencoded::parse(body) {
        map.insert(Arc::<str>::from(key.as_ref()), Value::str(value.as_ref()));
    }
    Ok(Value::map(map))
}

pub fn json_to_value(json: &serde_json::Value) -> Value {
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
    use super::{
        ERR_INVALID_HOST, ERR_UNKNOWN_HOST, find_graphql_endpoint_for_request, html_body,
        parse_request_body,
    };

    use ryo_core::span::Span;

    use http_body_util::BodyExt;
    use ryo_compiler::ast::GraphqlDecl;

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

pub fn to_http_method(m: &Method) -> Option<ryo_compiler::ast::HttpMethod> {
    use ryo_compiler::ast::HttpMethod as H;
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

pub async fn normalize_value_to_http(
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
            .unwrap_or_else(|_| Response::new(full_body(Bytes::new()))),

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
        ValueKind::Store(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return a store as HTTP response",
        ),
        ValueKind::ShellResult(r) => {
            if r.ok {
                text_response(StatusCode::OK, &r.stdout)
            } else {
                let status = match r.code {
                    124 => StatusCode::GATEWAY_TIMEOUT,
                    _ => StatusCode::BAD_GATEWAY,
                };
                text_response(status, "Command failed")
            }
        }
        ValueKind::Bytes(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return raw bytes as HTTP response; use .to_hex() or .to_b64()",
        ),
        ValueKind::Upload(_) => text_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Cannot return an upload value as HTTP response; use upload.save() or upload.bytes",
        ),
        ValueKind::Duration(n) => {
            let s = ryo_value::value::format_duration(n);
            text_response(StatusCode::OK, &s)
        }
    }
}

pub async fn stream_json(ctx: &Arc<ServerContext>, v: Value) -> Response<HttpBody> {
    // Bounded frame channel: a slow HTTP client backpressures the producer
    // via `try_send` instead of letting unbounded queueing exhaust memory
    // (production-readiness item #35).
    let (tx, rx) = tokio::sync::mpsc::channel::<Result<Frame<Bytes>, std::convert::Infallible>>(64);

    let ctx_clone = Arc::clone(ctx);
    let v_clone = v.clone();

    tokio::task::spawn_local(async move {
        // Panic isolation (production-readiness item #28): a panic inside the
        // stream generator must NOT abort the spawn_local task and corrupt the
        // surrounding LocalSet. We catch_unwind around the whole producer body
        // and degrade to a clean stream close on failure.
        let producer = AssertUnwindSafe(async {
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
            for (rname, rval) in ctx_clone.resource_values.iter() {
                exec.env_set(rname, rval.clone());
            }

            let mut first = true;
            let mut produced = 0;

            // Send the opening bracket as the very first chunk.
            // try_send is safe because the channel is empty at this point.
            let _ = tx.try_send(Ok(Frame::data(Bytes::from_static(b"["))));

            let tx_for_items = tx.clone();
            let mut on_item = |_: &mut Executor,
                               item: Value|
             -> Result<(), ryo_value::control::RuntimeControl> {
                let prefix = if first { "" } else { "," };
                first = false;

                let json_str = ryo_builtins::json::to_json(&item).unwrap_or_else(|_| "null".into());

                // One Frame per item — hyper/h1 flushes the TCP buffer after
                // each frame because StreamBody uses Transfer-Encoding: chunked.
                let chunk = format!("{}{}", prefix, json_str);
                match tx_for_items.try_send(Ok(Frame::data(Bytes::from(chunk)))) {
                    Ok(()) => Ok(()),
                    Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {
                        // Slow consumer / full buffer: stop producing rather
                        // than block the local task or grow memory. The JSON
                        // array will be truncated cleanly by the closing
                        // bracket emitted below.
                        eprintln!("[stream_json] consumer slow, truncating stream");
                        Err(ryo_value::control::RuntimeControl::Break)
                    }
                    Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => {
                        // Client disconnected.
                        Err(ryo_value::control::RuntimeControl::Break)
                    }
                }
            };

            // consume the stream
            let _ = exec
                .for_each_iterable_item_with_ops(&v_clone, &[], None, &mut produced, &mut on_item)
                .await;

            // Close the JSON array (best-effort — channel may be closed).
            let _ = tx.try_send(Ok(Frame::data(Bytes::from_static(b"]"))));
        })
        .catch_unwind()
        .await;

        if producer.is_err() {
            ryo_runtime::metrics::record_panic();
            eprintln!("[stream_json] generator panicked; stream truncated");
            // tx was moved into the AssertUnwindSafe closure, so it's already
            // dropped here, which closes the StreamBody cleanly.
        }
    });

    let body_stream = futures_util::stream::unfold(rx, |mut rx| async move {
        let chunk = rx.recv().await;
        chunk.map(|c| (c, rx))
    });

    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "application/json; charset=utf-8")
        .header("transfer-encoding", "chunked")
        .body(HttpBody::Boxed(StreamBody::new(body_stream).boxed()))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Streaming error"))))
}

pub async fn serialize_json_response(v: Value) -> Response<HttpBody> {
    match ryo_builtins::json::to_json(&v) {
        Ok(body) => json_body_owned(StatusCode::OK, body),
        Err(e) => text_response(StatusCode::INTERNAL_SERVER_ERROR, &e),
    }
}

pub fn redirect_response(location: &str) -> Response<HttpBody> {
    println!("[Server] Redirecting to {}", location);
    Response::builder()
        .status(StatusCode::FOUND) // 302
        .header("location", location)
        .body(full_body(Bytes::new()))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::new())))
}

// ── CORS response header injection (#21) ────────────────────────
pub fn insert_header_if_valid(response: &mut Response<HttpBody>, name: &str, value: &str) {
    if let (Ok(header_name), Ok(header_value)) = (
        hyper::header::HeaderName::from_bytes(name.as_bytes()),
        hyper::header::HeaderValue::from_str(value),
    ) {
        response.headers_mut().insert(header_name, header_value);
    }
}

pub fn apply_request_id_header(
    response: &mut Response<HttpBody>,
    request_id: &ServerRequestIdConfig,
    req_id: Option<&str>,
) {
    if request_id.enabled
        && let Some(req_id) = req_id
    {
        insert_header_if_valid(response, &request_id.header_name, req_id);
    }
}

pub fn append_vary_header(response: &mut Response<HttpBody>, value: &str) {
    let already_present = response
        .headers()
        .get_all(hyper::header::VARY)
        .iter()
        .filter_map(|header| header.to_str().ok())
        .flat_map(|header| header.split(','))
        .any(|existing| existing.trim().eq_ignore_ascii_case(value));
    if already_present {
        return;
    }

    if let Ok(header_value) = hyper::header::HeaderValue::from_str(value) {
        response
            .headers_mut()
            .append(hyper::header::VARY, header_value);
    }
}

pub fn resolve_cors_response_origin(
    origins: &[String],
    request_origin: Option<&str>,
) -> Option<String> {
    if origins.is_empty() {
        return None;
    }
    if origins.iter().any(|origin| origin == "*") {
        return Some("*".to_string());
    }

    let request_origin = request_origin
        .map(str::trim)
        .filter(|origin| !origin.is_empty());
    if let Some(request_origin) = request_origin {
        return origins
            .iter()
            .find(|origin| origin.as_str() == request_origin)
            .cloned();
    }

    if origins.len() == 1 {
        Some(origins[0].clone())
    } else {
        None
    }
}

pub fn apply_cors_headers(
    response: &mut Response<HttpBody>,
    cors: &ServerCorsConfig,
    request_id: &ServerRequestIdConfig,
    route: Option<&RouteMatch>,
    request_origin: Option<&str>,
) {
    let configured_origins = route
        .and_then(|rm| rm.route.cors_origins.as_deref())
        .or_else(|| cors.enabled.then_some(cors.allow_origins.as_slice()));
    let Some(origin) = configured_origins
        .and_then(|origins| resolve_cors_response_origin(origins, request_origin))
    else {
        return;
    };

    insert_header_if_valid(response, "access-control-allow-origin", &origin);
    if origin != "*" {
        append_vary_header(response, "Origin");
    }
    if !cors.expose_headers.is_empty() {
        insert_header_if_valid(
            response,
            "access-control-expose-headers",
            &cors.expose_headers.join(", "),
        );
    } else if request_id.enabled {
        insert_header_if_valid(
            response,
            "access-control-expose-headers",
            &request_id.header_name,
        );
    }
    if cors.allow_credentials {
        insert_header_if_valid(response, "access-control-allow-credentials", "true");
    }
}

pub fn apply_cors_preflight_headers(
    response: &mut Response<HttpBody>,
    cors: &ServerCorsConfig,
    request_id: &ServerRequestIdConfig,
    route_origins: Option<&[String]>,
    request_origin: Option<&str>,
) {
    let configured_origins =
        route_origins.or_else(|| cors.enabled.then_some(cors.allow_origins.as_slice()));
    let Some(origin) = configured_origins
        .and_then(|origins| resolve_cors_response_origin(origins, request_origin))
    else {
        return;
    };

    insert_header_if_valid(response, "access-control-allow-origin", &origin);
    if origin != "*" {
        append_vary_header(response, "Origin");
    }
    insert_header_if_valid(
        response,
        "access-control-allow-methods",
        &cors.allow_methods.join(", "),
    );
    insert_header_if_valid(
        response,
        "access-control-allow-headers",
        &cors.allow_headers.join(", "),
    );
    // V2 §5.1 rule 5: preflight echoes Vary for the request-negotiation headers.
    append_vary_header(response, "Access-Control-Request-Method");
    append_vary_header(response, "Access-Control-Request-Headers");
    if cors.max_age_ms > 0 {
        insert_header_if_valid(
            response,
            "access-control-max-age",
            &(cors.max_age_ms / 1000).to_string(),
        );
    }
    if !cors.expose_headers.is_empty() {
        insert_header_if_valid(
            response,
            "access-control-expose-headers",
            &cors.expose_headers.join(", "),
        );
    } else if request_id.enabled {
        insert_header_if_valid(
            response,
            "access-control-expose-headers",
            &request_id.header_name,
        );
    }
    if cors.allow_credentials {
        insert_header_if_valid(response, "access-control-allow-credentials", "true");
    }
}

// ── Security response headers (#22) ─────────────────────────────
pub fn apply_security_headers(
    response: &mut Response<HttpBody>,
    security: &ServerSecurityHeadersConfig,
) {
    if !security.enabled {
        return;
    }
    let headers = response.headers_mut();

    if let Some(value) = &security.x_content_type_options
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        headers
            .entry(hyper::header::X_CONTENT_TYPE_OPTIONS)
            .or_insert(header_value);
    }
    if let Some(value) = &security.x_frame_options
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        headers
            .entry(hyper::header::X_FRAME_OPTIONS)
            .or_insert(header_value);
    }
    if let Some(value) = &security.referrer_policy
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        headers
            .entry(hyper::header::HeaderName::from_static("referrer-policy"))
            .or_insert(header_value);
    }
    if let Some(value) = &security.cross_origin_opener_policy
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        headers
            .entry(hyper::header::HeaderName::from_static(
                "cross-origin-opener-policy",
            ))
            .or_insert(header_value);
    }
    if let Some(value) = &security.content_security_policy
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        headers
            .entry(hyper::header::HeaderName::from_static(
                "content-security-policy",
            ))
            .or_insert(header_value);
    }
    if let Some(value) = &security.permissions_policy
        && let Ok(header_value) = hyper::header::HeaderValue::from_str(value)
    {
        headers
            .entry(hyper::header::HeaderName::from_static("permissions-policy"))
            .or_insert(header_value);
    }
}

pub fn maybe_bootstrap_csrf_cookie(
    response: &mut Response<HttpBody>,
    csrf: &ServerCsrfConfig,
    has_csrf_cookie: bool,
) {
    if !csrf.enabled || has_csrf_cookie {
        return;
    }
    let csrf_token = generate_request_id();
    let mut cookie_val = format!(
        "{}={}; Path=/; HttpOnly; SameSite={}",
        csrf.cookie_name, csrf_token, csrf.same_site
    );
    if csrf.secure {
        cookie_val.push_str("; Secure");
    }
    if let Ok(hv) = hyper::header::HeaderValue::from_str(&cookie_val) {
        response.headers_mut().append(hyper::header::SET_COOKIE, hv);
    }
}

/// Compact ISO-8601 timestamp for structured log lines (no external crate).
pub fn chrono_now_iso() -> String {
    let dur = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = dur.as_secs();
    // Seconds since epoch → broken-down UTC (manual, no libc).
    let days = secs / 86400;
    let time_of_day = secs % 86400;
    let h = time_of_day / 3600;
    let m = (time_of_day % 3600) / 60;
    let s = time_of_day % 60;
    // Day count → year/month/day using the civil-from-days algorithm.
    let z = days as i64 + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mon = if mp < 10 { mp + 3 } else { mp - 9 };
    let yr = if mon <= 2 { y + 1 } else { y };
    format!("{yr:04}-{mon:02}-{d:02}T{h:02}:{m:02}:{s:02}Z")
}

pub fn text_response(status: StatusCode, body: &str) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(full_body(Bytes::from(body.to_string())))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Internal Server Error"))))
}

pub fn is_tls_host_mismatch(
    headers: &hyper::HeaderMap,
    tls_request_info: Option<&TlsRequestInfo>,
) -> Result<bool, &'static str> {
    let Some(tls_request_info) = tls_request_info else {
        return Ok(false);
    };
    if !tls_request_info.reject_sni_host_mismatch {
        return Ok(false);
    }
    let Some(sni) = tls_request_info.sni.as_deref() else {
        return Ok(false);
    };
    let Some(host_header) = headers
        .get(hyper::header::HOST)
        .and_then(|value| value.to_str().ok())
    else {
        return Ok(false);
    };
    let host = crate::routes::normalize_request_host(host_header).map_err(|_| ERR_INVALID_HOST)?;
    Ok(host != sni)
}

pub fn wildcard_graphql_host_match_len(pattern: &str, host: &str) -> Option<usize> {
    let suffix = pattern.strip_prefix("*.")?;
    let want = format!(".{suffix}");
    if host.ends_with(&want) {
        let prefix = &host[..host.len() - want.len()];
        if !prefix.is_empty() {
            return Some(suffix.len());
        }
    }
    None
}

pub fn score_graphql_host_match(
    endpoint: &ryo_compiler::ast::GraphqlDecl,
    host: &str,
) -> Option<(u8, usize)> {
    let mut best: Option<(u8, usize)> = None;
    for raw in &endpoint.host_targets {
        let Ok(target) = crate::routes::normalize_declared_host(raw) else {
            continue;
        };
        if target.starts_with("*.") {
            if let Some(suffix_len) = wildcard_graphql_host_match_len(&target, host) {
                let cand = (1u8, suffix_len);
                if best.map(|b| cand > b).unwrap_or(true) {
                    best = Some(cand);
                }
            }
        } else if target == host {
            let cand = (2u8, target.len());
            if best.map(|b| cand > b).unwrap_or(true) {
                best = Some(cand);
            }
        }
    }
    best
}

pub fn find_graphql_endpoint_for_request<'a>(
    endpoints: &'a [ryo_compiler::ast::GraphqlDecl],
    path: &str,
    host_header: Option<&str>,
) -> Result<Option<&'a ryo_compiler::ast::GraphqlDecl>, &'static str> {
    let candidates: Vec<&ryo_compiler::ast::GraphqlDecl> =
        endpoints.iter().filter(|e| e.path == path).collect();
    if candidates.is_empty() {
        return Ok(None);
    }

    let Some(host_header) = host_header else {
        return Ok(candidates.first().copied());
    };

    let host = crate::routes::normalize_request_host(host_header).map_err(|_| ERR_INVALID_HOST)?;

    let mut best: Option<((u8, usize), &ryo_compiler::ast::GraphqlDecl)> = None;
    let mut fallback: Option<&ryo_compiler::ast::GraphqlDecl> = None;

    for endpoint in candidates {
        if endpoint.fallback_host {
            if fallback.is_none() {
                fallback = Some(endpoint);
            }
            continue;
        }
        if let Some(score) = score_graphql_host_match(endpoint, &host) {
            match &best {
                Some((best_score, _)) if score <= *best_score => {}
                _ => best = Some((score, endpoint)),
            }
        }
    }

    if let Some((_, endpoint)) = best {
        return Ok(Some(endpoint));
    }
    if let Some(endpoint) = fallback {
        return Ok(Some(endpoint));
    }

    Err(ERR_UNKNOWN_HOST)
}

/// Return a JSON error response with `{ "error": "...", "field": "..." }` shape.
pub fn json_error_response(
    status: StatusCode,
    error: &str,
    field: Option<&str>,
) -> Response<HttpBody> {
    let body = if let Some(f) = field {
        format!(
            r#"{{"error":"{}","field":"{}"}}"#,
            error.replace('"', r#"\""#),
            f.replace('"', r#"\""#)
        )
    } else {
        format!(r#"{{"error":"{}"}}"#, error.replace('"', r#"\""#))
    };
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .body(full_body(Bytes::from(body)))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("{}"))))
}

pub fn json_body(status: StatusCode, body: &str) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .body(full_body(Bytes::from(body.to_string())))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("{}"))))
}

pub fn json_body_owned(status: StatusCode, body: String) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .body(full_body(Bytes::from(body)))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("{}"))))
}

/// Build a GraphQL transport response with content-type negotiated against
/// the client's Accept header. For `application/graphql-response+json` the
/// HTTP status code carries semantic meaning (4xx for parse/validation
/// errors); for legacy `application/json` we collapse to 200 unless the
/// caller explicitly demanded a non-2xx status (CSRF 403, oversized 413, etc.)
/// in which case we honor it.
pub fn graphql_response(
    method: &Method,
    accept_header: Option<&str>,
    status: StatusCode,
    body: String,
) -> Response<HttpBody> {
    use crate::graphql::negotiate_response_media_type;

    let media = negotiate_response_media_type(accept_header);
    let mut builder = Response::builder()
        .status(status)
        .header("content-type", media.content_type());

    // Per spec §22, GraphQL endpoints SHOULD include `Allow` on 405s so the
    // client knows which methods are valid.
    if status == StatusCode::METHOD_NOT_ALLOWED {
        builder = builder.header("allow", "GET, POST, OPTIONS");
    }
    let _ = media;
    let _ = method;

    builder
        .body(full_body(Bytes::from(body)))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("{}"))))
}

pub fn html_response(
    status: StatusCode,
    body: &str,
    html_chunks: Vec<String>,
) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "text/html; charset=utf-8")
        .body(html_body(body, html_chunks))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Internal Server Error"))))
}

pub fn full_body(body: Bytes) -> HttpBody {
    HttpBody::Full(Full::new(body))
}

pub fn html_body(body: &str, html_chunks: Vec<String>) -> HttpBody {
    if html_chunks.is_empty() {
        return full_body(Bytes::from(body.to_string()));
    }

    let frames = html_chunks
        .into_iter()
        .filter(|chunk| !chunk.is_empty())
        .map(|chunk| Ok::<_, Infallible>(Frame::data(Bytes::from(chunk))));
    HttpBody::Boxed(StreamBody::new(stream::iter(frames)).boxed())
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
