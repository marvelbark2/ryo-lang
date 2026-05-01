//! Shared test infrastructure for integration test crates.
//!
//! Each test file includes this module via:
//!   `mod common;`
//!   `use common::*;`
#![allow(dead_code, unused_imports)]

use std::collections::HashMap;
use std::fs;
use std::future::Future;
use std::net::{SocketAddr, TcpListener as StdTcpListener};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use serde_json::Value as JsonValue;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::time::timeout;
use tokio_tungstenite::tungstenite::Message;

use ryo::compiler::ast::Program;
use ryo::compiler::lexer::lex_all;
use ryo::compiler::loader::ModuleLoader;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::runtime::value::{Value, ValueKind};
use ryo::server::routes::Router;
use ryo::server::server::{ServeOptions, execute_route_for_test, serve, string_to_method};

static NEXT_TEST_ID: AtomicU64 = AtomicU64::new(1);

// ── Temp directory helper ────────────────────────────────────────────────────

pub struct TestDir {
    pub abs_path: PathBuf,
    pub rel_path: String,
}

impl TestDir {
    pub fn new(prefix: &str) -> Self {
        let id = NEXT_TEST_ID.fetch_add(1, Ordering::Relaxed);
        let rel_path = format!(
            "target/test-artifacts/{}-{}-{}",
            prefix,
            std::process::id(),
            id
        );
        let abs_path = std::env::current_dir().expect("cwd").join(&rel_path);
        fs::create_dir_all(&abs_path).expect("create test dir");
        Self { abs_path, rel_path }
    }

    pub fn abs(&self, name: &str) -> PathBuf {
        self.abs_path.join(name)
    }

    pub fn rel(&self, name: &str) -> String {
        format!("{}/{}", self.rel_path, name).replace('\\', "/")
    }

    pub fn route_prefix(&self) -> String {
        format!("/{}", self.rel_path).replace('\\', "/")
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.abs_path);
    }
}

// ── HTTP response helper ─────────────────────────────────────────────────────

pub struct HttpResponse {
    pub status: u16,
    pub headers: HashMap<String, Vec<String>>,
    pub body: String,
}

impl HttpResponse {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .and_then(|values| values.first())
            .map(|value| value.as_str())
    }

    pub fn header_values(&self, name: &str) -> Vec<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(|values| values.iter().map(|value| value.as_str()).collect())
            .unwrap_or_default()
    }
}

// ── Compiler helpers ─────────────────────────────────────────────────────────

pub fn compile_source(src: &str) -> (Program, Resolver) {
    let tokens = lex_all(src).expect("lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("resolve failed");
    optimize::optimize_program(&mut program);
    (program, resolver)
}

pub fn compile_file(path: &Path) -> (Program, Resolver) {
    let source = fs::read_to_string(path).expect("read main file");
    let tokens = lex_all(&source).expect("lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("parse failed");

    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let mut loader = ModuleLoader::new();
    loader.set_next_expr_id(parser.next_expr_id());
    loader
        .resolve_imports(&mut program, &canonical)
        .expect("resolve imports failed");

    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("resolve failed");
    optimize::optimize_program(&mut program);
    (program, resolver)
}

pub fn exec_route_from_file(
    path: &Path,
    method: &str,
    route_path: &str,
    query: Option<&str>,
    use_jit: bool,
) -> Result<Value, String> {
    let (program, resolver) = compile_file(path);
    let program = Arc::new(program);
    let resolver = Arc::new(resolver);
    let router = Arc::new(Router::compile(&program));
    let method_h = string_to_method(method).expect("invalid method");

    futures::executor::block_on(execute_route_for_test(
        program,
        router,
        resolver,
        route_path.to_string(),
        method_h,
        query.map(str::to_string),
        None,
        use_jit,
    ))
    .map(|(value, _chunks, _pending)| value)
}

// ── Response extraction helpers ──────────────────────────────────────────────

pub fn response_text(value: Value) -> String {
    match value.kind() {
        ValueKind::Response(response) => response.body.to_string(),
        ValueKind::Str(text) => text.to_string(),
        _ => panic!("expected text-like response"),
    }
}

pub fn response_json(value: Value) -> JsonValue {
    match value.kind() {
        ValueKind::Response(response) => {
            serde_json::from_str(response.body.as_ref()).expect("json response body")
        }
        _ => panic!("expected JSON response"),
    }
}

pub fn json_f64(value: &JsonValue, key: &str) -> f64 {
    value[key]
        .as_f64()
        .unwrap_or_else(|| panic!("missing numeric field {key}"))
}

// ── Live server helpers ───────────────────────────────────────────────────────

pub fn next_server_addr() -> SocketAddr {
    let listener = StdTcpListener::bind(("127.0.0.1", 0)).expect("bind ephemeral port");
    let addr = listener.local_addr().expect("local addr");
    drop(listener);
    addr
}

pub async fn with_server<F, Fut, T>(src: &str, use_jit: bool, test_body: F) -> T
where
    F: FnOnce(SocketAddr) -> Fut,
    Fut: Future<Output = T>,
{
    let (program, resolver) = compile_source(src);
    let program = Arc::new(program);
    let resolver = Arc::new(resolver);
    let router = Arc::new(Router::compile(&program));
    let addr = next_server_addr();

    // Run the server in a dedicated OS thread with its own multi_thread
    // runtime.  The accept loop and all worker threads share the same IO
    // driver, so TcpStream never crosses a runtime boundary.
    let (stop_tx, mut stop_rx) = tokio::sync::oneshot::channel::<()>();

    let t_program = program;
    let t_router = router;
    let t_resolver = resolver;
    let server_thread = std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .worker_threads(2)
            .build()
            .expect("server runtime");
        rt.block_on(async move {
            tokio::select! {
                r = serve(
                    t_program,
                    t_router,
                    t_resolver,
                    addr,
                    use_jit,
                    None,
                    ServeOptions::default(),
                ) => {
                    if let Err(e) = r { eprintln!("server error: {e}"); }
                }
                _ = &mut stop_rx => {}
            }
        });
    });

    // Give the server time to bind and start accepting connections.
    tokio::time::sleep(Duration::from_millis(400)).await;

    let result = timeout(Duration::from_secs(10), test_body(addr))
        .await
        .expect("test timed out after 10s");

    let _ = stop_tx.send(());
    drop(server_thread); // Don't join — let OS reclaim when tests complete
    result
}

pub async fn send_http_request(
    addr: SocketAddr,
    method: &str,
    target: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResponse {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    let mut stream = loop {
        match TcpStream::connect(addr).await {
            Ok(stream) => break stream,
            Err(e) => {
                if tokio::time::Instant::now() >= deadline {
                    panic!("failed to connect to server at {addr} after 5s: {e}");
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };

    let body = body.unwrap_or("");
    let has_host = headers
        .iter()
        .any(|(name, _)| name.eq_ignore_ascii_case("host"));
    let mut request = format!(
        "{} {} HTTP/1.1\r\nConnection: close\r\nContent-Length: {}\r\n",
        method,
        target,
        body.len()
    );
    if !has_host {
        request.push_str("Host: 127.0.0.1\r\n");
    }
    for (name, value) in headers {
        request.push_str(name);
        request.push_str(": ");
        request.push_str(value);
        request.push_str("\r\n");
    }
    request.push_str("\r\n");
    request.push_str(body);

    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    // Do NOT shutdown the write half before reading — hyper closes the
    // connection if it detects client EOF while processing the request.
    // The server sends Connection: close, so read_to_end terminates when
    // the server closes its end.
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.expect("read response");
    parse_http_response(&bytes)
}

pub fn parse_http_response(bytes: &[u8]) -> HttpResponse {
    let raw = String::from_utf8_lossy(bytes);
    let (head, body) = raw.split_once("\r\n\r\n").expect("http response split");
    let mut lines = head.split("\r\n");
    let status_line = lines.next().expect("status line");
    let status = status_line
        .split_whitespace()
        .nth(1)
        .expect("status code")
        .parse::<u16>()
        .expect("parse status code");

    let mut headers: HashMap<String, Vec<String>> = HashMap::new();
    for line in lines {
        let (name, value) = line.split_once(':').expect("header separator");
        headers
            .entry(name.trim().to_ascii_lowercase())
            .or_default()
            .push(value.trim().to_string());
    }

    HttpResponse {
        status,
        headers,
        body: body.to_string(),
    }
}

pub async fn recv_ws_text<S>(stream: &mut S) -> String
where
    S: StreamExt<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    let next = timeout(Duration::from_secs(2), stream.next())
        .await
        .expect("timed out waiting for websocket message");
    match next {
        Some(Ok(Message::Text(text))) => text.to_string(),
        Some(Ok(_)) => panic!("expected websocket text frame"),
        Some(Err(err)) => panic!("websocket receive failed: {err}"),
        None => panic!("websocket stream closed unexpectedly"),
    }
}
