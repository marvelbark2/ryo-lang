use std::{convert::Infallible, panic::AssertUnwindSafe, sync::Arc};

use bytes::Bytes;
use futures_util::{FutureExt, stream};
use http_body_util::{BodyExt, Full, StreamBody};
use hyper::{
    Response,
    body::Frame,
    http::{Method, StatusCode},
};
use ryo_runtime::exec::Executor;
use ryo_value::value::{Value, ValueKind};

use super::body::HttpBody;
use super::context::ServerContext;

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
            let ct = if r.content_type == "application/json" {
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

// ── HTTP method conversion ────────────────────────────────────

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

// ── Value → HTTP response normalization ───────────────────────

pub async fn normalize_value_to_http(
    ctx: &Arc<ServerContext>,
    v: Value,
    html_chunks: Vec<String>,
) -> Response<HttpBody> {
    // Inspect kind first, then drop the borrow before arms that need ownership.
    let kind = v.kind();
    #[cfg(feature = "trace")]
    {
        let kind_label = match &kind {
            ValueKind::Response(r) => {
                if r.redirect_location.is_some() { "Response(redirect)" }
                else if r.content_type == "application/json" { "Response(json)" }
                else { "Response(text)" }
            }
            ValueKind::Null => "Null",
            ValueKind::Str(_) => "Str",
            ValueKind::Bool(_) => "Bool",
            ValueKind::Number(_) => "Number",
            ValueKind::Html(_) => "Html",
            ValueKind::Map(_) => "Map",
            ValueKind::List(_) => "List",
            ValueKind::StructInstance(_) => "Struct",
            ValueKind::Stream(_) => "Stream",
            ValueKind::LazyStream(_) => "LazyStream",
            ValueKind::Lambda(_) => "Lambda",
            ValueKind::Module(_) => "Module",
            ValueKind::Resource(_) => "Resource",
            ValueKind::Store(_) => "Store",
            ValueKind::ShellResult(_) => "ShellResult",
            ValueKind::Bytes(_) => "Bytes",
            ValueKind::Upload(_) => "Upload",
            ValueKind::Duration(_) => "Duration",
        };
        eprintln!("[TRACE][NORM  ] normalize_value_to_http: kind={}", kind_label);
    }
    match kind {
        ValueKind::Response(r) => {
            let status = StatusCode::from_u16(r.status).unwrap_or(StatusCode::OK);
            if let Some(location) = r.redirect_location.as_ref() {
                redirect_response(location)
            } else if r.content_type == "application/json" {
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
    let (tx, rx) =
        tokio::sync::mpsc::unbounded_channel::<Result<Frame<Bytes>, std::convert::Infallible>>();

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

            let _ = tx.send(Ok(Frame::data(Bytes::from_static(b"["))));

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
                match tx_for_items.send(Ok(Frame::data(Bytes::from(chunk)))) {
                    Ok(()) => Ok(()),
                    Err(_) => {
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
            let _ = tx.send(Ok(Frame::data(Bytes::from_static(b"]"))));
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

// ── Response body builders ────────────────────────────────────

/// Static, pre-parsed content-type values — `from_static` stores the &'static
/// bytes with no allocation and no header-name/value parsing. Building the
/// response with `Response::new` + a direct `insert(CONTENT_TYPE, ...)` avoids
/// the per-response `HeaderName::from_bytes` + `HeaderValue::from_str` that
/// `Response::builder().header(&str, &str)` performs (a hot spot in profiling).
#[inline]
fn response_with_content_type(
    status: StatusCode,
    content_type: hyper::header::HeaderValue,
    body: Bytes,
) -> Response<HttpBody> {
    let mut resp = Response::new(full_body(body));
    *resp.status_mut() = status;
    resp.headers_mut()
        .insert(hyper::header::CONTENT_TYPE, content_type);
    resp
}

#[inline]
fn ct_json() -> hyper::header::HeaderValue {
    hyper::header::HeaderValue::from_static("application/json; charset=utf-8")
}

#[inline]
fn ct_text() -> hyper::header::HeaderValue {
    hyper::header::HeaderValue::from_static("text/plain; charset=utf-8")
}

pub fn text_response(status: StatusCode, body: &str) -> Response<HttpBody> {
    response_with_content_type(status, ct_text(), Bytes::from(body.to_string()))
}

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
    response_with_content_type(status, ct_json(), Bytes::from(body))
}

pub fn json_body(status: StatusCode, body: &str) -> Response<HttpBody> {
    response_with_content_type(status, ct_json(), Bytes::from(body.to_string()))
}

pub fn json_body_owned(status: StatusCode, body: String) -> Response<HttpBody> {
    response_with_content_type(status, ct_json(), Bytes::from(body))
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

    // Per spec #22, GraphQL endpoints SHOULD include `Allow` on 405s so the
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
