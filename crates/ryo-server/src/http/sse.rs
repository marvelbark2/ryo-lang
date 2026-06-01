use std::{convert::Infallible, sync::Arc};

use bytes::Bytes;
use http_body_util::{BodyExt, StreamBody};
use hyper::{
    Response,
    body::Frame,
    http::{Method, StatusCode},
};

use ryo_runtime::event_bus::EventBus;
use ryo_value::value::Value;

use super::body::*;
use super::context::*;
use super::response::*;
use super::validation::*;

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

    let send_body = value_to_send(&body_value);
    drop(body_value);

    let (frame_tx, frame_rx) = tokio::sync::mpsc::channel::<String>(256);

    let event_rx = route.events_type.as_ref().map(|event_type| event_bus.subscribe(event_type));

    let headers_snapshot: Vec<(String, String)> = if route.uses_headers || route.uses_cookies {
        req_headers
            .iter()
            .filter_map(|(name, value)| {
                value
                    .to_str()
                    .ok()
                    .map(|v| (name.to_string(), v.to_string()))
            })
            .collect()
    } else {
        Vec::new()
    };

    let ctx = Arc::clone(ctx);
    let heartbeat_ms = route.heartbeat_ms;
    let frame_tx_heartbeat = frame_tx.clone();

    let heartbeat_handle = if let Some(ms) = heartbeat_ms {
        let tx = frame_tx_heartbeat;
        Some(tokio::spawn(async move {
            let interval = std::time::Duration::from_millis(ms);
            loop {
                tokio::time::sleep(interval).await;
                if tx.send(": ping\n\n".to_string()).await.is_err() {
                    break;
                }
            }
        }))
    } else {
        None
    };

    let frame_tx_exec = frame_tx.clone();
    tokio::task::spawn_blocking(move || {
        // Drain this blocking thread's GC registry on task end. SSE handlers
        // are typically long-running (one `execute_fn` that iterates emitting
        // frames) and allocate registered containers (ctx/req/query/headers,
        // plus whatever the user emits). Without this, the blocking thread
        // accumulates dead `Weak`s in GEN1 across SSE sessions.
        let _drain_gc = ryo_value::gc::DrainGcOnDrop;
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let body = send_to_value(&send_body);

            let query_map = if route.uses_query {
                crate::query::parse_query(&query.unwrap_or_default())
            } else {
                std::collections::HashMap::new()
            };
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

            if let Some(erx) = event_rx {
                exec.set_sse(frame_tx_exec.clone(), erx);
            } else {
                exec.sse_frame_sender = Some(frame_tx_exec.clone());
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

            if route.headers_type.is_some() {
                let mut map = std::collections::HashMap::new();
                for (name, value) in &headers_snapshot {
                    let key = name.replace('-', "_");
                    map.insert(std::sync::Arc::<str>::from(key.as_str()), Value::str(value));
                }
                exec.define_headers(Value::map(map));
            }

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

            let _ = exec.execute_fn(&route.handler).await;

            drop(exec);
            drop(frame_tx_exec);
        });
    });

    drop(frame_tx);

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
        .header("x-accel-buffering", "no")
        .body(HttpBody::Boxed(StreamBody::new(body_stream).boxed()))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("SSE error"))));

    drop(heartbeat_handle);

    response
}
