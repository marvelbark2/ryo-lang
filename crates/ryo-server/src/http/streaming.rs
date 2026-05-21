use std::{
    convert::Infallible,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};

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
use super::connection::DisconnectWatcher;
use super::context::*;
use super::response::*;
use super::routing::*;
use super::validation::*;

use crate::routes::RouteMatch;

struct CancelOnDrop {
    flag: Option<Arc<AtomicBool>>,
}

impl CancelOnDrop {
    fn new(flag: Option<Arc<AtomicBool>>) -> Self {
        Self { flag }
    }

    fn disarm(&mut self) {
        self.flag = None;
    }
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if let Some(flag) = &self.flag {
            flag.store(true, Ordering::Relaxed);
        }
    }
}

pub async fn handle_raw_prebuilt_connection(
    stream: &mut tokio::net::TcpStream,
    prebuilts: &[super::context::RawPrebuilt],
    metrics_enabled: bool,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let mut read_buf = [0u8; 4096];
    let mut fill: usize = 0;
    let mut response_buf = Vec::new();
    let mut response_buf_idx: Option<usize> = None;
    let mut response_buf_secs: u64 = 0;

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

            #[cfg(feature = "profiling")]
            let _pt_write = std::time::Instant::now();

            let now_secs = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs();
            if response_buf_idx != Some(idx) || response_buf_secs != now_secs {
                response_buf.clear();
                response_buf.extend_from_slice(&prebuilt.response);

                let date = get_raw_date_bytes();
                response_buf[prebuilt.date_value_start..prebuilt.date_value_start + 29]
                    .copy_from_slice(&date);
                response_buf_idx = Some(idx);
                response_buf_secs = now_secs;
            }

            if stream.write_all(&response_buf).await.is_err() {
                return;
            }

            #[cfg(feature = "profiling")]
            {
                let write_ns = _pt_write.elapsed().as_nanos() as u64;
                let req_str = std::str::from_utf8(first_line).unwrap_or("?");
                let mut req_parts = req_str.splitn(3, ' ');
                let method = req_parts.next().unwrap_or("?");
                let path = req_parts.next().unwrap_or("?");
                eprintln!(
                    "[PROF] {method} {path} {} | total={:>5}  prebuilt_write={:>5}",
                    prebuilt.status_code,
                    crate::http::profiling::format_duration_ns(write_ns),
                    crate::http::profiling::format_duration_ns(write_ns),
                );
            }

            if end < fill {
                read_buf.copy_within(end..fill, 0);
            }
            fill -= end;

            if metrics_enabled {
                ryo_runtime::metrics::record_request(
                    std::time::Duration::ZERO,
                    prebuilt.status_code,
                );
            }
        }

        if fill >= read_buf.len() {
            return;
        }
    }
}

pub async fn handle_streaming(
    ctx: &Arc<ServerContext>,
    event_bus: EventBus,
    path: String,
    method_h: Method,
    query: Option<String>,
    body_value: Value,
    client_disconnect: Option<ClientDisconnectFlag>,
    disconnect_watcher: Option<DisconnectWatcher>,
) -> Response<HttpBody> {
    use ryo_runtime::exec::{send_to_value, value_to_send};

    let send_body = value_to_send(&body_value);
    drop(body_value);

    let (chunk_tx, mut chunk_rx) = tokio::sync::mpsc::channel::<String>(16);
    let (result_tx, result_rx) = tokio::sync::oneshot::channel::<ImmediateResponse>();
    let mut cancel_on_drop =
        CancelOnDrop::new(client_disconnect.as_ref().map(|flag| flag.0.clone()));

    let ctx = Arc::clone(ctx);
    let event_bus = event_bus.clone();

    tokio::task::spawn_blocking(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async move {
            let _disconnect_watch = match (&client_disconnect, &disconnect_watcher) {
                (Some(flag), Some(watcher)) => Some(watcher.watch_until_drop(flag.0.clone())),
                _ => None,
            };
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

            let query_map = if route.uses_query {
                crate::query::parse_query(&query.unwrap_or_default())
            } else {
                std::collections::HashMap::new()
            };
            let body = match prepare_route_body(ctx.program.as_ref(), &route, body) {
                Ok(v) => v,
                Err(resp_val) => {
                    let _ = result_tx.send(value_to_immediate(resp_val).await);
                    return;
                }
            };

            let mut exec = ryo_runtime::exec::Executor::new_fast(
                ctx.funcs.clone(),
                ctx.resolutions.clone(),
                ctx.call_resolutions.clone(),
            );
            exec.set_cancel_flag(client_disconnect.as_ref().map(|flag| flag.0.clone()));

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
                exec.execute_fn_with_owned_args(&route.handler, vec![req_val])
                    .await
            } else {
                exec.execute_fn(&route.handler).await
            };

            let pending = exec.take_pending_events();
            let has_chunks = exec.html_has_chunks();

            drop(exec);

            if !pending.is_empty() {
                event_bus.emit_all(pending);
            }

            match result {
                Ok(v) => {
                    if !has_chunks {
                        let _ = result_tx.send(value_to_immediate(v).await);
                    }
                }
                Err(e) => {
                    let response = if e == "__CLIENT_CLOSED__" {
                        ImmediateResponse {
                            status: 499,
                            content_type: "text/plain; charset=utf-8",
                            body: "Client Closed Request".into(),
                            location: None,
                        }
                    } else {
                        ImmediateResponse::error(e.to_string())
                    };
                    let _ = result_tx.send(response);
                }
            }
        });
    });

    let first_chunk = chunk_rx.recv().await;

    match first_chunk {
        Some(chunk) => {
            let body_stream = futures_util::stream::unfold(
                (Some(chunk), chunk_rx, cancel_on_drop),
                |(buffered, mut rx, guard)| async move {
                    if let Some(c) = buffered {
                        Some((
                            Ok::<_, Infallible>(Frame::data(Bytes::from(c))),
                            (None, rx, guard),
                        ))
                    } else {
                        rx.recv().await.map(|c| {
                            (
                                Ok::<_, Infallible>(Frame::data(Bytes::from(c))),
                                (None, rx, guard),
                            )
                        })
                    }
                },
            );
            Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/html; charset=utf-8")
                .body(HttpBody::Boxed(StreamBody::new(body_stream).boxed()))
                .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Streaming error"))))
        }
        None => match result_rx.await {
            Ok(imm) => {
                cancel_on_drop.disarm();
                imm.into_response()
            }
            Err(_) => {
                eprintln!("[ryo] 500 — route execution channel dropped unexpectedly");
                text_response(StatusCode::INTERNAL_SERVER_ERROR, "Route execution failed")
            }
        },
    }
}
