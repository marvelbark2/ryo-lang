use super::config::ServerConfig;
use super::connection::{ConnectionTracker, RateLimiter};
use super::route_plan::RouteExecutionPlan;
use crate::routes::Router;
use bytes::Bytes;
use hyper::{
    http::{Method, StatusCode},
    rt::Executor as HyperExecutor,
};
use ryo_compiler::ast::Program;
use ryo_value::value::Value;
use std::{
    backtrace::Backtrace,
    collections::HashMap,
    future::Future,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

/// Pre-computed, immutable state shared across all requests (zero per-request alloc).
pub struct ServerContext {
    pub program: Arc<Program>,
    pub router: Arc<Router>,
    pub funcs: Arc<ryo_value::functions::FunctionRegistry>,
    pub resolutions: Arc<[Option<ryo_runtime::exec::VarRef>]>,
    pub call_resolutions: Arc<[Option<usize>]>,
    pub has_state: bool,
    /// Server state eagerly initialized once at startup, shared across all requests.
    pub state: Option<Arc<HashMap<String, Value>>>,
    /// Pre-built `state` map Value — avoids re-constructing HashMap per request.
    pub state_value: Option<Value>,
    pub has_deferred_html: bool,
    /// JIT-compiled route cache. `Some` when `ryo serve` and at least one
    /// route was successfully compiled. `None` when `ryo dev` or no routes
    /// could be JIT compiled.
    pub jit_cache: Option<Arc<ryo_runtime::jit::JitCache>>,
    pub static_dirs: Vec<String>,
    pub graphql_endpoints: Vec<ryo_compiler::ast::GraphqlDecl>,
    pub ws_router: Option<crate::websocket::WsRouter>,
    pub ws_shared_state: Option<Arc<crate::websocket::WsSharedState>>,
    /// Pre-built HTTP responses for pure static routes (no params, no state, no DB).
    /// Small Vec with linear scan — avoids HashMap key allocation per request.
    pub prebuilt_responses: Vec<(Method, String, PrebuiltResponse)>,
    /// When true, prebuilt responses bypass catch_unwind/timeout/handle_fast entirely.
    /// Set at startup when no security features (CORS, CSRF, request ID, security
    /// headers) are enabled and rate limiting is off.
    pub prebuilt_bypass: bool,
    /// Telemetry auto-instrumentation config. When Some, every request is
    /// automatically traced with zero user code.
    pub telemetry_service_name: Option<Arc<str>>,
    /// Resolved declarative server config.
    pub server_config: Arc<ServerConfig>,
    /// Enables informational startup and request logs.
    pub verbose: bool,
    /// Per-IP rate limiter shared across all workers.
    pub rate_limiter: Option<Arc<RateLimiter>>,
    /// Global + per-IP connection tracker shared across all workers.
    pub conn_tracker: Arc<ConnectionTracker>,
    /// Resource handle values, keyed by resource name. Populated at boot by
    /// evaluating each resource's `start` block. Injected into every request executor.
    pub resource_values: Arc<Vec<(String, Value)>>,
    /// Per-request loader-resolve bridge (GQ3.9). `None` when there are no
    /// graphql endpoints declared.
    pub graphql_bridge: Option<crate::graphql_exec::GraphqlExecBridge>,
    /// Route span keys (handler.span.start, handler.span.end) for routes whose
    /// handler body may block the event loop. Checked at the JIT call site.
    pub blocking_route_spans: std::sync::Arc<std::collections::HashSet<(usize, usize)>>,
    /// Pre-parsed route headers keyed by handler span. This avoids
    /// HeaderName/HeaderValue parsing on every response.
    pub route_headers_by_span: std::sync::Arc<
        std::collections::HashMap<
            (usize, usize),
            std::sync::Arc<[(hyper::header::HeaderName, hyper::header::HeaderValue)]>,
        >,
    >,
    /// Startup-proven route execution plans for hot DB/JSON patterns.
    pub route_plans: std::sync::Arc<std::collections::HashMap<(usize, usize), RouteExecutionPlan>>,
    /// True when the server was started with a TLS configuration — gates the
    /// per-request TLS host-mismatch extension lookup in handle_fast.
    pub has_tls: bool,
    /// When true, per-request RED metrics (latency + status counters) are
    /// recorded.  Enabled only when the admin server is active (`--admin` flag
    /// or `admin_port` configured).  Off by default to eliminate Instant::now()
    /// and 3 atomic writes from the hot path.
    pub metrics_enabled: bool,
    /// Cached startup value for the experimental request arena toggle.
    pub request_arena_enabled: bool,
    /// Pre-rendered raw HTTP response bytes for zero-overhead TCP serving.
    /// When non-empty and `prebuilt_bypass` is true, connections whose first
    /// request matches a raw prebuilt route bypass hyper entirely.
    pub raw_prebuilt_responses: Vec<RawPrebuilt>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum JsonTraceMode {
    /// Print stage transitions only.
    Stages,
    /// Print stage transitions and a backtrace at each stage.
    Stack,
    /// Alias for the most verbose mode (same behavior as Stack for now).
    Full,
}

pub static JSON_TRACE_MODE: OnceLock<Option<JsonTraceMode>> = OnceLock::new();
pub static JSON_TRACE_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn json_trace_mode() -> Option<JsonTraceMode> {
    *JSON_TRACE_MODE.get_or_init(|| {
        let raw = std::env::var("RYO_TRACE_JSON_STACK")
            .or_else(|_| std::env::var("RYO_TRACE_JSON"))
            .ok()?;
        let normalized = raw.trim().to_ascii_lowercase();

        match normalized.as_str() {
            "0" | "false" | "no" | "off" => None,
            "stages" | "trace" => Some(JsonTraceMode::Stages),
            "stack" => Some(JsonTraceMode::Stack),
            "1" | "true" | "yes" | "on" | "full" => Some(JsonTraceMode::Full),
            // Unknown non-empty value: default to full trace because this
            // feature is only enabled explicitly via env var.
            _ => Some(JsonTraceMode::Full),
        }
    })
}

pub fn should_trace_json_path(path: &str) -> bool {
    path == "/json" && json_trace_mode().is_some()
}

pub fn should_log_connection_error(e: &hyper::Error) -> bool {
    // Bench clients can close keep-alive sockets while a new request is being
    // parsed; this surfaces as "connection closed before message completed".
    // Treat it as benign disconnect noise and keep logging real transport issues.
    !(e.is_closed() || e.is_incomplete_message())
}

pub fn trace_json_stage(stage: &str, method: &str, path: &str, detail: &str) {
    let Some(mode) = json_trace_mode() else {
        return;
    };
    if path != "/json" {
        return;
    }

    let seq = JSON_TRACE_SEQ.fetch_add(1, Ordering::Relaxed);
    let thread = std::thread::current();
    let tid = thread.id();
    let tname = thread.name().unwrap_or("unnamed");
    if detail.is_empty() {
        eprintln!(
            "[json-trace#{seq}] stage={stage} method={method} path={path} thread={tid:?} thread_name={tname}"
        );
    } else {
        eprintln!(
            "[json-trace#{seq}] stage={stage} method={method} path={path} thread={tid:?} thread_name={tname} detail={detail}"
        );
    }

    if matches!(mode, JsonTraceMode::Stack | JsonTraceMode::Full) {
        let bt = Backtrace::force_capture();
        eprintln!("[json-trace#{seq}] backtrace(stage={stage})\n{bt}");
    }
}

#[derive(Clone, Debug)]
pub struct ServeOptions {
    pub verbose: bool,
    pub admin_port: Option<u16>,
    pub tls: Option<crate::tls::TlsOptions>,
    pub prebuilt_responses: Vec<PrebuiltResponseSpec>,
}

impl ServeOptions {
    pub fn for_cli(verbose: bool, admin_enabled: bool) -> Self {
        Self {
            verbose,
            admin_port: admin_enabled.then_some(ryo_runtime::metrics::DEFAULT_ADMIN_PORT),
            tls: None,
            prebuilt_responses: Vec::new(),
        }
    }
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            verbose: true,
            admin_port: Some(ryo_runtime::metrics::DEFAULT_ADMIN_PORT),
            tls: None,
            prebuilt_responses: Vec::new(),
        }
    }
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct PrebuiltHeaderSpec {
    pub name: String,
    pub value: String,
}

#[derive(Clone, Debug, serde::Deserialize, serde::Serialize)]
pub struct PrebuiltResponseSpec {
    pub method: String,
    pub path: String,
    pub status: u16,
    pub body: String,
    pub content_type: String,
    pub server: String,
    pub extra_headers: Vec<PrebuiltHeaderSpec>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TlsRequestInfo {
    pub sni: Option<String>,
    pub reject_sni_host_mismatch: bool,
}

#[derive(Clone, Debug)]
pub struct ClientDisconnectFlag(pub Arc<AtomicBool>);

impl ClientDisconnectFlag {
    #[inline]
    pub fn is_closed(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }
}

#[derive(Clone, Copy, Debug)]
pub struct LocalTokioExecutor;

impl<F> HyperExecutor<F> for LocalTokioExecutor
where
    F: Future<Output = ()> + 'static,
{
    fn execute(&self, fut: F) {
        tokio::task::spawn_local(fut);
    }
}

impl ServerContext {
    pub fn find_prebuilt(&self, method: &Method, path: &str) -> Option<&PrebuiltResponse> {
        self.prebuilt_responses
            .iter()
            .find(|(m, p, _)| m == method && p == path)
            .map(|(_, _, r)| r)
    }

    pub fn find_raw_prebuilt(&self, request_line: &[u8]) -> Option<&RawPrebuilt> {
        self.raw_prebuilt_responses
            .iter()
            .find(|p| request_line.starts_with(&p.request_line_prefix))
    }
}

/// Complete pre-rendered HTTP response bytes for zero-overhead TCP serving.
/// Bypasses hyper entirely — no HTTP parsing, no HeaderMap, no Response
/// construction, no header encoding. Single `write_all` per response.
pub struct RawPrebuilt {
    /// Request line prefix to match, e.g. `b"GET /json "`.
    pub request_line_prefix: Box<[u8]>,
    /// Complete HTTP/1.1 response bytes (status line + headers + body).
    pub response: Box<[u8]>,
    /// Byte offset of the 29-byte Date value within `response`.
    pub date_value_start: usize,
    /// HTTP status code for metrics recording.
    pub status_code: u16,
}

/// A fully-serialized HTTP response cached at startup for zero-compute serving.
/// Individual HeaderValues instead of HeaderMap — avoids per-request HeaderMap
/// heap allocation. HeaderValue::clone is just a Bytes refcount bump (zero alloc
/// for `from_static` values).
#[derive(Clone)]
pub struct PrebuiltResponse {
    pub status: StatusCode,
    pub body: Bytes,
    pub content_type: hyper::header::HeaderValue,
    pub content_length: hyper::header::HeaderValue,
    pub server: hyper::header::HeaderValue,
    pub extra_headers: Vec<(hyper::header::HeaderName, hyper::header::HeaderValue)>,
}
