use std::{
    backtrace::Backtrace,
    collections::HashMap,
    convert::Infallible,
    future::Future,
    net::SocketAddr,
    panic::AssertUnwindSafe,
    sync::{
        Arc, OnceLock,
        atomic::{AtomicU64, Ordering},
    },
};

use bytes::Bytes;
use futures_util::{FutureExt, stream};
use http_body_util::{BodyExt, Full, Limited, StreamBody, combinators::BoxBody};
use hyper::{
    Request, Response,
    body::{Frame, Incoming},
    header::CONTENT_TYPE,
    http::{Method, StatusCode},
    rt::Executor as HyperExecutor,
    service::service_fn,
};
use hyper_util::rt::TokioIo;
use serde::Serialize;
use tokio::net::{TcpListener, TcpStream};

use crate::routes::{ERR_INVALID_HOST, ERR_UNKNOWN_HOST, RouteMatch, Router};
use ryo_builtins::telemetry::AutoSpanEntry;
use ryo_compiler::ast::Program;
use ryo_runtime::{
    event_bus::{EventBus, SharedExecutorState},
    exec::{Executor, PendingCookie, PendingEvent},
};

use ryo_value::value::{Value, ValueKind};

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
}

/// Pre-computed, immutable state shared across all requests (zero per-request alloc).
struct ServerContext {
    program: Arc<Program>,
    router: Arc<Router>,
    funcs: Arc<ryo_value::functions::FunctionRegistry>,
    resolutions: Arc<[Option<ryo_runtime::exec::VarRef>]>,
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
    jit_cache: Option<Arc<ryo_runtime::jit::JitCache>>,
    static_dirs: Vec<String>,
    graphql_endpoints: Vec<ryo_compiler::ast::GraphqlDecl>,
    ws_router: Option<crate::websocket::WsRouter>,
    ws_shared_state: Option<Arc<crate::websocket::WsSharedState>>,
    /// Pre-built HTTP responses for pure static routes (no params, no state, no DB).
    /// Key: (Method, path). Value: (status, content_type, body_bytes).
    prebuilt_responses: HashMap<(Method, String), PrebuiltResponse>,
    /// Telemetry auto-instrumentation config. When Some, every request is
    /// automatically traced with zero user code.
    telemetry_service_name: Option<Arc<str>>,
    /// Resolved declarative server config.
    server_config: Arc<ServerConfig>,
    /// Enables informational startup and request logs.
    verbose: bool,
    /// Per-IP rate limiter shared across all workers.
    rate_limiter: Option<Arc<RateLimiter>>,
    /// Global + per-IP connection tracker shared across all workers.
    conn_tracker: Arc<ConnectionTracker>,
    /// Resource handle values, keyed by resource name. Populated at boot by
    /// evaluating each resource's `start` block. Injected into every request executor.
    resource_values: Arc<Vec<(String, Value)>>,
    /// Per-request loader-resolve bridge (GQ3.9). `None` when there are no
    /// graphql endpoints declared.
    graphql_bridge: Option<crate::graphql_exec::GraphqlExecBridge>,
    /// Route span keys (handler.span.start, handler.span.end) for routes whose
    /// handler body may block the event loop. Checked at the JIT call site.
    blocking_route_spans: std::sync::Arc<std::collections::HashSet<(usize, usize)>>,
    /// True when the server was started with a TLS configuration — gates the
    /// per-request TLS host-mismatch extension lookup in handle_fast.
    has_tls: bool,
    /// When true, per-request RED metrics (latency + status counters) are
    /// recorded.  Enabled only when the admin server is active (`--admin` flag
    /// or `admin_port` configured).  Off by default to eliminate Instant::now()
    /// and 3 atomic writes from the hot path.
    metrics_enabled: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum JsonTraceMode {
    /// Print stage transitions only.
    Stages,
    /// Print stage transitions and a backtrace at each stage.
    Stack,
    /// Alias for the most verbose mode (same behavior as Stack for now).
    Full,
}

static JSON_TRACE_MODE: OnceLock<Option<JsonTraceMode>> = OnceLock::new();
static JSON_TRACE_SEQ: AtomicU64 = AtomicU64::new(1);

fn json_trace_mode() -> Option<JsonTraceMode> {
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

fn should_trace_json_path(path: &str) -> bool {
    path == "/json" && json_trace_mode().is_some()
}

fn should_log_connection_error(e: &hyper::Error) -> bool {
    // Bench clients can close keep-alive sockets while a new request is being
    // parsed; this surfaces as "connection closed before message completed".
    // Treat it as benign disconnect noise and keep logging real transport issues.
    !(e.is_closed() || e.is_incomplete_message())
}

fn trace_json_stage(stage: &str, method: &str, path: &str, detail: &str) {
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
}

impl ServeOptions {
    pub fn for_cli(verbose: bool, admin_enabled: bool) -> Self {
        Self {
            verbose,
            admin_port: admin_enabled.then_some(ryo_runtime::metrics::DEFAULT_ADMIN_PORT),
            tls: None,
        }
    }
}

impl Default for ServeOptions {
    fn default() -> Self {
        Self {
            verbose: true,
            admin_port: Some(ryo_runtime::metrics::DEFAULT_ADMIN_PORT),
            tls: None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct TlsRequestInfo {
    sni: Option<String>,
    reject_sni_host_mismatch: bool,
}

#[derive(Clone, Copy, Debug)]
struct LocalTokioExecutor;

impl<F> HyperExecutor<F> for LocalTokioExecutor
where
    F: Future<Output = ()> + 'static,
{
    fn execute(&self, fut: F) {
        tokio::task::spawn_local(fut);
    }
}

/// A fully-serialized HTTP response cached at startup for zero-compute serving.
#[derive(Clone)]
struct PrebuiltResponse {
    status: StatusCode,
    content_type: &'static str,
    body: Bytes,
    // Header names/values are parsed once at startup and cloned per request.
    extra_headers: Vec<(hyper::header::HeaderName, hyper::header::HeaderValue)>,
}

/// Maximum time to wait for in-flight requests to complete during graceful
/// shutdown.  After the accept loop stops and worker channels are dropped,
/// we wait up to this duration for workers to finish.  Workers exit as soon
/// as they have no in-flight connections (no fixed sleep).
const DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Worker-thread multiplier.  Defaults to 1 (one worker per CPU core) so
/// that `ryo serve` with no config behaves like bare hyper — no extra
/// threads unless the operator explicitly sets `worker_multiplier` in the
/// server block.  Raise to 4× for high-concurrency workloads (I/O-bound
/// handlers with deep connection queues).
const WORKER_MULTIPLIER: usize = 1;

/// Maximum request body size in bytes (1 MiB).  Requests exceeding this
/// limit are rejected with 413 Payload Too Large.
const MAX_REQUEST_BODY_SIZE: usize = 1_048_576;

/// Maximum HTTP/1 read buffer size per connection.
///
/// Deep pipelining workloads (TechEmpower plaintext at 16384) can queue
/// large request bursts on a single socket. A too-small cap causes read-side
/// failures and throughput collapse under otherwise healthy load.
const HTTP1_MAX_BUF_SIZE: usize = 2 * 1024 * 1024;

/// Timeout for reading the full request body.
/// Protects against slow-loris / trickle attacks.
const BODY_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Maximum number of HTTP headers per request.
const MAX_HEADER_COUNT: usize = 100;

/// Maximum request body size accepted by the JSON parser path.
/// This is a second gate after the 1 MiB body limit — it exists so that
/// operators who raise the global body cap (multipart uploads, etc.) still
/// keep JSON payloads bounded. Roadmap #63.
const MAX_JSON_BODY_SIZE: usize = 512 * 1024;

/// Maximum nesting depth for parsed JSON bodies. serde_json's built-in
/// recursion limit (128) protects the parser itself from stack blow-ups, but
/// a payload nested 100+ levels deep is hostile input for any handler that
/// walks the structure — reject earlier. Roadmap #62.
const MAX_JSON_DEPTH: usize = 32;

/// Maximum total concurrent TCP connections server-wide.
/// When exceeded, new connections are dropped at the accept loop.
const MAX_TOTAL_CONNECTIONS: usize = 65_536;

/// In-memory per-IP rate limiter: max requests per window.
const RATE_LIMIT_MAX: u32 = 100_000;

/// Rate-limit sliding window duration.
const RATE_LIMIT_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone, Debug, Serialize)]
struct ServerRateLimitConfig {
    enabled: bool,
    max_requests: u32,
    window_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
struct ServerCorsConfig {
    enabled: bool,
    allow_origins: Vec<String>,
    allow_methods: Vec<String>,
    allow_headers: Vec<String>,
    expose_headers: Vec<String>,
    allow_credentials: bool,
    max_age_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
struct ServerCsrfConfig {
    enabled: bool,
    cookie_name: String,
    header_name: String,
    protect_methods: Vec<String>,
    exempt_paths: Vec<String>,
    same_site: String,
    secure: bool,
}

#[derive(Clone, Debug, Serialize)]
struct ServerSecurityHeadersConfig {
    enabled: bool,
    x_content_type_options: Option<String>,
    x_frame_options: Option<String>,
    referrer_policy: Option<String>,
    cross_origin_opener_policy: Option<String>,
    content_security_policy: Option<String>,
    permissions_policy: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct ServerRequestIdConfig {
    enabled: bool,
    header_name: String,
}

#[derive(Clone, Debug, Serialize)]
struct ServerCookieDefaults {
    same_site: String,
    secure: bool,
    http_only: bool,
    path: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
struct ServerConfig {
    host: Option<String>,
    port: Option<u16>,
    worker_multiplier: usize,
    max_request_body_size: usize,
    request_timeout_ms: Option<u64>,
    body_read_timeout_ms: u64,
    max_header_count: usize,
    conn_lifetime_timeout_ms: Option<u64>,
    max_conns_total: usize,
    /// `None` = no per-worker cap; semaphore sized to `max_conns_total` for drain tracking only.
    max_conns_per_worker: Option<usize>,
    max_conns_per_ip: Option<usize>,
    rate_limit: ServerRateLimitConfig,
    cors: ServerCorsConfig,
    csrf: ServerCsrfConfig,
    security_headers: ServerSecurityHeadersConfig,
    request_id: ServerRequestIdConfig,
    cookies: ServerCookieDefaults,
    /// Resolved `security { }` preset (see spec/18-server-config-spec-v2.md).
    security_mode: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: None,
            port: None,
            worker_multiplier: WORKER_MULTIPLIER,
            max_request_body_size: MAX_REQUEST_BODY_SIZE,
            // No request timeout by default — avoids tokio::time::timeout overhead on
            // every request.  Set `request_timeout` in your server block to enable.
            request_timeout_ms: None,
            body_read_timeout_ms: BODY_READ_TIMEOUT.as_millis() as u64,
            max_header_count: MAX_HEADER_COUNT,
            // No connection lifetime timeout by default — behaves like bare hyper.
            // Set `conn_lifetime_timeout` in your server block to enable it.
            conn_lifetime_timeout_ms: None,
            max_conns_total: MAX_TOTAL_CONNECTIONS,
            // None = unlimited per-worker; semaphore is sized to max_conns_total for drain.
            max_conns_per_worker: None,
            // Disabled by default — enable via `max_conns_per_ip: 256` (or any non-zero value).
            max_conns_per_ip: None,
            rate_limit: ServerRateLimitConfig {
                // Disabled by default — enable via `rate_limit { enabled: true }`.
                enabled: false,
                max_requests: RATE_LIMIT_MAX,
                window_ms: RATE_LIMIT_WINDOW.as_millis() as u64,
            },
            cors: ServerCorsConfig {
                // V2 (spec/18-server-config-spec-v2.md): CORS is OFF by default.
                enabled: false,
                allow_origins: Vec::new(),
                allow_methods: vec![
                    "GET".to_string(),
                    "POST".to_string(),
                    "PUT".to_string(),
                    "PATCH".to_string(),
                    "DELETE".to_string(),
                    "OPTIONS".to_string(),
                ],
                allow_headers: vec!["Content-Type".to_string(), "Authorization".to_string()],
                expose_headers: Vec::new(),
                allow_credentials: false,
                max_age_ms: 600_000,
            },
            csrf: ServerCsrfConfig {
                // Disabled by default — enable via `csrf { enabled: true }`.
                enabled: false,
                cookie_name: "__csrf".to_string(),
                header_name: "X-CSRF-Token".to_string(),
                protect_methods: vec![
                    "POST".to_string(),
                    "PUT".to_string(),
                    "PATCH".to_string(),
                    "DELETE".to_string(),
                ],
                exempt_paths: Vec::new(),
                same_site: "Lax".to_string(),
                secure: false,
            },
            security_headers: ServerSecurityHeadersConfig {
                // Disabled by default — enable via `security_headers { enabled: true }`.
                enabled: false,
                x_content_type_options: Some("nosniff".to_string()),
                x_frame_options: Some("DENY".to_string()),
                referrer_policy: Some("strict-origin-when-cross-origin".to_string()),
                cross_origin_opener_policy: Some("same-origin".to_string()),
                content_security_policy: None,
                permissions_policy: None,
            },
            request_id: ServerRequestIdConfig {
                // Disabled by default — enable via `request_id { enabled: true }`.
                enabled: false,
                header_name: "X-Request-Id".to_string(),
            },
            cookies: ServerCookieDefaults {
                same_site: "Lax".to_string(),
                secure: false,
                // V2: HttpOnly defaults to true.
                http_only: true,
                path: Some("/".to_string()),
            },
            security_mode: "none".to_string(),
        }
    }
}

impl ServerConfig {
    fn request_timeout(&self) -> Option<std::time::Duration> {
        self.request_timeout_ms
            .map(std::time::Duration::from_millis)
    }

    fn body_read_timeout(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.body_read_timeout_ms)
    }

    fn conn_lifetime_timeout(&self) -> Option<std::time::Duration> {
        self.conn_lifetime_timeout_ms
            .map(std::time::Duration::from_millis)
    }

    fn rate_limit_window(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.rate_limit.window_ms)
    }
}

fn parse_duration_literal(input: &str) -> Result<u64, String> {
    let trimmed = input.trim();
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .ok_or_else(|| {
            format!(
                "expected duration with unit (for example 5s or 500ms), got '{}'",
                input
            )
        })?;
    let (num, unit) = trimmed.split_at(split);
    let value = num
        .parse::<f64>()
        .map_err(|_| format!("invalid duration number '{}'", input))?;
    Ok(match unit.trim().to_ascii_lowercase().as_str() {
        "ms" => value as u64,
        "s" => (value * 1000.0) as u64,
        "m" => (value * 60_000.0) as u64,
        "h" => (value * 3_600_000.0) as u64,
        "d" => (value * 86_400_000.0) as u64,
        other => return Err(format!("unsupported duration unit '{}'", other)),
    })
}

fn parse_byte_size_literal(input: &str) -> Result<usize, String> {
    let trimmed = input.trim();
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .ok_or_else(|| {
            format!(
                "expected byte-size with unit (for example 16mb or 1024), got '{}'",
                input
            )
        })?;
    let (num, unit) = trimmed.split_at(split);
    let value = num
        .parse::<f64>()
        .map_err(|_| format!("invalid byte-size number '{}'", input))?;
    Ok(match unit.trim().to_ascii_lowercase().as_str() {
        "b" => value as usize,
        "kb" | "kib" => (value * 1024.0) as usize,
        "mb" | "mib" => (value * 1024.0 * 1024.0) as usize,
        "gb" | "gib" => (value * 1024.0 * 1024.0 * 1024.0) as usize,
        other => return Err(format!("unsupported byte-size unit '{}'", other)),
    })
}

fn parse_bool_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<bool, String> {
    match value {
        ryo_value::config_registry::ConfigValue::Bool(v) => Ok(*v),
        ryo_value::config_registry::ConfigValue::Str(v) => {
            match v.trim().to_ascii_lowercase().as_str() {
                "true" => Ok(true),
                "false" => Ok(false),
                _ => Err(format!(
                    "server config '{}' expects a bool, got '{}'",
                    key, v
                )),
            }
        }
        _ => Err(format!("server config '{}' expects a bool", key)),
    }
}

fn parse_u64_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<u64, String> {
    match value {
        ryo_value::config_registry::ConfigValue::Num(v) if *v >= 0.0 => Ok(*v as u64),
        ryo_value::config_registry::ConfigValue::Str(v) => v
            .trim()
            .parse::<u64>()
            .map_err(|_| format!("server config '{}' expects an integer, got '{}'", key, v)),
        _ => Err(format!("server config '{}' expects an integer", key)),
    }
}

fn parse_u32_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<u32, String> {
    let v = parse_u64_value(value, key)?;
    u32::try_from(v).map_err(|_| format!("server config '{}' is too large", key))
}

fn parse_u16_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<u16, String> {
    let v = parse_u64_value(value, key)?;
    u16::try_from(v).map_err(|_| format!("server config '{}' is out of range for a port", key))
}

fn parse_usize_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<usize, String> {
    let v = parse_u64_value(value, key)?;
    usize::try_from(v).map_err(|_| format!("server config '{}' is too large", key))
}

fn parse_string_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<String, String> {
    match value {
        ryo_value::config_registry::ConfigValue::Str(v)
        | ryo_value::config_registry::ConfigValue::Secret(v) => Ok(v.clone()),
        _ => Err(format!("server config '{}' expects a string", key)),
    }
}

fn parse_optional_string_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<Option<String>, String> {
    match value {
        ryo_value::config_registry::ConfigValue::Null => Ok(None),
        _ => parse_string_value(value, key).map(Some),
    }
}

fn parse_string_list_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<Vec<String>, String> {
    match value {
        ryo_value::config_registry::ConfigValue::List(items) => items
            .iter()
            .map(|item| parse_string_value(item, key))
            .collect(),
        _ => Err(format!("server config '{}' expects a string list", key)),
    }
}

fn parse_duration_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<u64, String> {
    match value {
        ryo_value::config_registry::ConfigValue::Num(v) if *v >= 0.0 => Ok(*v as u64),
        ryo_value::config_registry::ConfigValue::Str(v) => {
            parse_duration_literal(v).map_err(|e| format!("server config '{}': {}", key, e))
        }
        _ => Err(format!("server config '{}' expects a duration", key)),
    }
}

fn parse_byte_size_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<usize, String> {
    match value {
        ryo_value::config_registry::ConfigValue::Num(v) if *v >= 0.0 => Ok(*v as usize),
        ryo_value::config_registry::ConfigValue::Str(v) => {
            parse_byte_size_literal(v).map_err(|e| format!("server config '{}': {}", key, e))
        }
        _ => Err(format!("server config '{}' expects a byte size", key)),
    }
}

fn canonical_same_site(value: &str, key: &str) -> Result<String, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "lax" => Ok("Lax".to_string()),
        "strict" => Ok("Strict".to_string()),
        "none" => Ok("None".to_string()),
        _ => Err(format!(
            "server config '{}' expects one of lax, strict, none",
            key
        )),
    }
}

fn ensure_range<T>(key: &str, value: T, min: T, max: T) -> Result<(), String>
where
    T: std::fmt::Display + Ord,
{
    if value < min || value > max {
        Err(format!(
            "server config '{}' out of bounds: got {}, expected {}..={} ",
            key, value, min, max
        ))
    } else {
        Ok(())
    }
}

fn validate_server_config_shape(
    entries: &[ryo_compiler::ast::ConfigEntry],
    depth: usize,
) -> Result<(), String> {
    for entry in entries {
        if let ryo_compiler::ast::ConfigEntry::Block { label, entries, .. } = entry {
            if label.is_some() {
                return Err("server config does not support labeled sub-blocks".to_string());
            }
            if depth >= 1 {
                return Err("server config supports only one nested block level".to_string());
            }
            validate_server_config_shape(entries, depth + 1)?;
        }
    }
    Ok(())
}

fn resolve_server_config(program: &Program) -> Result<ServerConfig, String> {
    let mut config = ServerConfig::default();

    if !program.server.config.is_empty() {
        validate_server_config_shape(&program.server.config, 0)?;
        let (fields, blocks) =
            ryo_value::config_registry::eval_config_entries(&program.server.config)?;

        for (key, value) in &fields {
            match key.as_str() {
                "host" => config.host = Some(parse_string_value(value, key)?),
                "port" => config.port = Some(parse_u16_value(value, key)?),
                "worker_multiplier" => {
                    config.worker_multiplier = parse_usize_value(value, key)?;
                    ensure_range(key, config.worker_multiplier, 1usize, 32usize)?;
                }
                "max_body_size" => {
                    config.max_request_body_size = parse_byte_size_value(value, key)?;
                    ensure_range(
                        key,
                        config.max_request_body_size,
                        1024usize,
                        1024usize * 1024usize * 1024usize,
                    )?;
                }
                "max_header_count" => {
                    config.max_header_count = parse_usize_value(value, key)?;
                    ensure_range(key, config.max_header_count, 8usize, 1024usize)?;
                }
                "request_timeout" => {
                    let ms = parse_duration_value(value, key)?;
                    ensure_range(key, ms, 100u64, 600_000u64)?;
                    config.request_timeout_ms = Some(ms);
                }
                "body_read_timeout" => {
                    config.body_read_timeout_ms = parse_duration_value(value, key)?;
                    ensure_range(key, config.body_read_timeout_ms, 100u64, 300_000u64)?;
                }
                "conn_lifetime_timeout" => {
                    let ms = parse_duration_value(value, key)?;
                    ensure_range(key, ms, 1_000u64, 600_000u64)?;
                    config.conn_lifetime_timeout_ms = Some(ms);
                }
                "max_conns_total" => {
                    config.max_conns_total = parse_usize_value(value, key)?;
                    ensure_range(key, config.max_conns_total, 16usize, 1_000_000usize)?;
                }
                "max_conns_per_worker" => {
                    let cap = parse_usize_value(value, key)?;
                    ensure_range(key, cap, 16usize, 65_536usize)?;
                    config.max_conns_per_worker = Some(cap);
                }
                "max_conns_per_ip" => {
                    let raw = parse_usize_value(value, key)?;
                    config.max_conns_per_ip = if raw == 0 { None } else { Some(raw) };
                    if let Some(v) = config.max_conns_per_ip {
                        ensure_range(key, v, 1usize, 65_536usize)?;
                    }
                }
                // V2 §4.6 reserved keys.
                "tls" | "http2" | "compression" | "trusted_proxies" | "routes" => {
                    return Err(format!(
                        "E_SERVER_CONFIG_RESERVED: server config key '{}' is reserved for a future spec",
                        key
                    ));
                }
                _ => {
                    // V2 moved these into `security { }` (spec/18-server-config-spec-v2.md).
                    if matches!(
                        key.as_str(),
                        "cors" | "csrf" | "security_headers" | "request_id" | "cookies"
                    ) {
                        return Err(format!(
                            "E_SERVER_CONFIG_UNKNOWN_KEY: '{}' moved to `server {{ security {{ ... }} }}` in V2; see spec/18-server-config-spec-v2.md",
                            key
                        ));
                    }
                    return Err(format!(
                        "E_SERVER_CONFIG_UNKNOWN_KEY: unknown server config key '{}'",
                        key
                    ));
                }
            }
        }

        let mut seen_blocks = std::collections::HashSet::new();
        for (name, _label, fields) in blocks {
            if !seen_blocks.insert(name.clone()) {
                return Err(format!(
                    "E_SERVER_CONFIG_DUPLICATE: duplicate server config block '{}'",
                    name
                ));
            }
            match name.as_str() {
                "rate_limit" => {
                    for (key, value) in &fields {
                        match key.as_str() {
                            "enabled" => config.rate_limit.enabled = parse_bool_value(value, key)?,
                            "max_requests" => {
                                config.rate_limit.max_requests = parse_u32_value(value, key)?;
                                ensure_range(
                                    key,
                                    config.rate_limit.max_requests,
                                    1u32,
                                    10_000_000u32,
                                )?;
                            }
                            "window" => {
                                config.rate_limit.window_ms = parse_duration_value(value, key)?;
                                ensure_range(
                                    key,
                                    config.rate_limit.window_ms,
                                    1_000u64,
                                    3_600_000u64,
                                )?;
                            }
                            _ => {
                                return Err(format!(
                                    "E_SERVER_CONFIG_UNKNOWN_KEY: unknown server config key 'rate_limit.{}'",
                                    key
                                ));
                            }
                        }
                    }
                }
                // V2: security keys have moved to `security { }`.
                "cors" | "csrf" | "security_headers" | "request_id" | "cookies" => {
                    return Err(format!(
                        "E_SERVER_CONFIG_UNKNOWN_KEY: `{}` block moved to `server {{ security {{ ... }} }}` in V2; see spec/18-server-config-spec-v2.md",
                        name
                    ));
                }
                // V2 §4.6 reserved keys.
                "tls" | "http2" | "compression" | "trusted_proxies" | "routes" => {
                    return Err(format!(
                        "E_SERVER_CONFIG_RESERVED: server config block '{}' is reserved for a future spec",
                        name
                    ));
                }
                _ => {
                    return Err(format!(
                        "E_SERVER_CONFIG_UNKNOWN_KEY: unknown server config block '{}'",
                        name
                    ));
                }
            }
        }
    }

    apply_security_block(program, &mut config)?;

    Ok(config)
}

/// Apply the V2 `server { security { ... } }` block.
///
/// If the block is missing, the `"web_app"` preset is applied. The preset sets
/// safe defaults; any explicit sub-block (`cors`, `csrf`, `security_headers`,
/// `request_id`, `cookies`) overrides those defaults.
///
/// See spec/18-server-config-spec-v2.md.
fn apply_security_block(program: &Program, config: &mut ServerConfig) -> Result<(), String> {
    use ryo_value::config_registry::ConfigValue;
    use std::collections::HashMap;

    // Resolve the mode first so preset defaults are applied before overrides.
    // Default is "none" — no security preset applied; all features stay at their
    // off-by-default values unless the operator explicitly sets them.
    let mut mode = "none".to_string();
    let mut top_fields: HashMap<String, ConfigValue> = HashMap::new();
    let mut blocks: Vec<(String, Option<String>, HashMap<String, ConfigValue>)> = Vec::new();

    if !program.server.security.is_empty() {
        validate_server_config_shape(&program.server.security, 0)?;
        let (f, b) = ryo_value::config_registry::eval_config_entries(&program.server.security)?;
        top_fields = f;
        blocks = b;
        if let Some(v) = top_fields.remove("mode") {
            mode = parse_string_value(&v, "mode")?;
        }
    }

    apply_security_preset(config, &mode)?;
    config.security_mode = mode;

    // Top-level fields other than `mode` are not allowed in V2.
    if let Some(k) = top_fields.keys().next() {
        return Err(format!(
            "E_SERVER_SECURITY_UNKNOWN_KEY: unknown security key '{}' (did you mean to put it inside a sub-block?)",
            k
        ));
    }

    let mut seen = std::collections::HashSet::new();
    for (name, _label, fields) in blocks {
        if !seen.insert(name.clone()) {
            return Err(format!(
                "E_SERVER_SECURITY_DUPLICATE: duplicate security sub-block '{}'",
                name
            ));
        }
        match name.as_str() {
            "cors" => apply_security_cors(&mut config.cors, &fields)?,
            "csrf" => apply_security_csrf(&mut config.csrf, &fields)?,
            "security_headers" => {
                apply_security_headers_block(&mut config.security_headers, &fields)?
            }
            "request_id" => apply_security_request_id(&mut config.request_id, &fields)?,
            "cookies" => apply_security_cookies(&mut config.cookies, &fields)?,
            _ => {
                return Err(format!(
                    "E_SERVER_SECURITY_UNKNOWN_KEY: unknown security block '{}'",
                    name
                ));
            }
        }
    }

    validate_security_invariants(config)
}

fn apply_security_preset(config: &mut ServerConfig, mode: &str) -> Result<(), String> {
    match mode {
        "web_app" => {
            config.cors.enabled = false;
            config.cors.allow_origins.clear();
            config.cors.allow_credentials = false;
            config.csrf.enabled = true;
            config.security_headers.enabled = true;
            config.cookies.http_only = true;
            config.cookies.same_site = "Lax".to_string();
        }
        "api" => {
            config.cors.enabled = true;
            config.cors.allow_origins.clear();
            config.csrf.enabled = false;
            config.security_headers.enabled = true;
            config.cookies.http_only = true;
            config.cookies.same_site = "Lax".to_string();
        }
        "internal" => {
            config.cors.enabled = false;
            config.cors.allow_origins.clear();
            config.csrf.enabled = false;
            config.security_headers.enabled = true;
            config.cookies.http_only = true;
            config.cookies.same_site = "Lax".to_string();
        }
        "none" => {
            // No-op: leave all fields at their default off-values.
            // This is the default when no `security { }` block is present.
        }
        other => {
            return Err(format!(
                "RYO_SEC_004: E_SERVER_SECURITY_INVALID_MODE: unknown preset '{}'; expected one of 'web_app', 'api', 'internal', 'none'",
                other
            ));
        }
    }
    Ok(())
}

fn apply_security_cors(
    cors: &mut ServerCorsConfig,
    fields: &std::collections::HashMap<String, ryo_value::config_registry::ConfigValue>,
) -> Result<(), String> {
    for (key, value) in fields {
        match key.as_str() {
            "enabled" => cors.enabled = parse_bool_value(value, key)?,
            "allow_origins" => cors.allow_origins = parse_string_list_value(value, key)?,
            "allow_methods" => cors.allow_methods = parse_string_list_value(value, key)?,
            "allow_headers" => cors.allow_headers = parse_string_list_value(value, key)?,
            "expose_headers" => cors.expose_headers = parse_string_list_value(value, key)?,
            "allow_credentials" => cors.allow_credentials = parse_bool_value(value, key)?,
            "max_age" => {
                cors.max_age_ms =
                    parse_duration_value(value, key).map_err(|e| format!("RYO_SEC_005: {e}"))?;
                ensure_range(key, cors.max_age_ms, 0u64, 86_400_000u64)
                    .map_err(|e| format!("RYO_SEC_005: {e}"))?;
            }
            _ => {
                return Err(format!(
                    "E_SERVER_SECURITY_UNKNOWN_KEY: unknown 'cors.{}'",
                    key
                ));
            }
        }
    }
    Ok(())
}

fn apply_security_csrf(
    csrf: &mut ServerCsrfConfig,
    fields: &std::collections::HashMap<String, ryo_value::config_registry::ConfigValue>,
) -> Result<(), String> {
    for (key, value) in fields {
        match key.as_str() {
            "enabled" => csrf.enabled = parse_bool_value(value, key)?,
            "cookie_name" => csrf.cookie_name = parse_string_value(value, key)?,
            "header_name" => csrf.header_name = parse_string_value(value, key)?,
            "protect_methods" => {
                csrf.protect_methods = parse_string_list_value(value, key)?
                    .into_iter()
                    .map(|m| m.to_ascii_uppercase())
                    .collect();
            }
            "exempt_paths" => csrf.exempt_paths = parse_string_list_value(value, key)?,
            "same_site" => {
                csrf.same_site = canonical_same_site(&parse_string_value(value, key)?, key)?;
            }
            "secure" => csrf.secure = parse_bool_value(value, key)?,
            _ => {
                return Err(format!(
                    "E_SERVER_SECURITY_UNKNOWN_KEY: unknown 'csrf.{}'",
                    key
                ));
            }
        }
    }
    Ok(())
}

fn apply_security_headers_block(
    security: &mut ServerSecurityHeadersConfig,
    fields: &std::collections::HashMap<String, ryo_value::config_registry::ConfigValue>,
) -> Result<(), String> {
    for (key, value) in fields {
        match key.as_str() {
            "enabled" => security.enabled = parse_bool_value(value, key)?,
            "x_content_type_options" => {
                // V2 §5.3: `x_content_type_options` is a bool.
                let as_bool = matches!(value, ryo_value::config_registry::ConfigValue::Bool(_));
                if as_bool {
                    security.x_content_type_options = if parse_bool_value(value, key)? {
                        Some("nosniff".to_string())
                    } else {
                        None
                    };
                } else {
                    security.x_content_type_options = parse_optional_string_value(value, key)?;
                }
            }
            "x_frame_options" => {
                security.x_frame_options = parse_optional_string_value(value, key)?
            }
            "referrer_policy" => {
                security.referrer_policy = parse_optional_string_value(value, key)?
            }
            "cross_origin_opener_policy" => {
                security.cross_origin_opener_policy = parse_optional_string_value(value, key)?
            }
            "content_security_policy" => {
                security.content_security_policy = parse_optional_string_value(value, key)?
            }
            "permissions_policy" => {
                security.permissions_policy = parse_optional_string_value(value, key)?
            }
            // V2 §5.3 rule 1: x_xss_protection removed; §5.3 rule 2: HSTS out of scope.
            "x_xss_protection" | "strict_transport_security" => {
                return Err(format!(
                    "E_SERVER_SECURITY_UNKNOWN_KEY: 'security_headers.{}' was removed in V2",
                    key
                ));
            }
            _ => {
                return Err(format!(
                    "E_SERVER_SECURITY_UNKNOWN_KEY: unknown 'security_headers.{}'",
                    key
                ));
            }
        }
    }
    Ok(())
}

fn apply_security_request_id(
    request_id: &mut ServerRequestIdConfig,
    fields: &std::collections::HashMap<String, ryo_value::config_registry::ConfigValue>,
) -> Result<(), String> {
    for (key, value) in fields {
        match key.as_str() {
            "enabled" => request_id.enabled = parse_bool_value(value, key)?,
            "header_name" => request_id.header_name = parse_string_value(value, key)?,
            // V2 §5.4 rule 1: inbound request IDs are never trusted; key removed.
            "trust_inbound" => {
                return Err(
                    "E_SERVER_SECURITY_UNKNOWN_KEY: 'request_id.trust_inbound' was removed in V2"
                        .to_string(),
                );
            }
            _ => {
                return Err(format!(
                    "E_SERVER_SECURITY_UNKNOWN_KEY: unknown 'request_id.{}'",
                    key
                ));
            }
        }
    }
    Ok(())
}

fn apply_security_cookies(
    cookies: &mut ServerCookieDefaults,
    fields: &std::collections::HashMap<String, ryo_value::config_registry::ConfigValue>,
) -> Result<(), String> {
    for (key, value) in fields {
        match key.as_str() {
            "same_site" => {
                cookies.same_site = canonical_same_site(&parse_string_value(value, key)?, key)?;
            }
            "secure" => cookies.secure = parse_bool_value(value, key)?,
            "http_only" => cookies.http_only = parse_bool_value(value, key)?,
            "path" => {
                let path = parse_string_value(value, key)?;
                if !path.starts_with('/') {
                    return Err(format!(
                        "E_SERVER_SECURITY_COMBINATION: cookies.path must start with '/' (got '{}')",
                        path
                    ));
                }
                cookies.path = Some(path);
            }
            _ => {
                return Err(format!(
                    "E_SERVER_SECURITY_UNKNOWN_KEY: unknown 'cookies.{}'",
                    key
                ));
            }
        }
    }
    Ok(())
}

fn validate_security_invariants(config: &ServerConfig) -> Result<(), String> {
    // CORS rules.
    if config.cors.enabled && config.cors.allow_origins.is_empty() {
        return Err(
            "E_SERVER_SECURITY_CORS_REQUIRES_ORIGINS: cors.enabled = true but cors.allow_origins is empty".to_string(),
        );
    }
    let wildcard_origin = config.cors.allow_origins.iter().any(|o| o == "*");
    if config.cors.allow_credentials && wildcard_origin {
        return Err(
            "RYO_SEC_001: E_SERVER_SECURITY_COMBINATION: cors.allow_credentials cannot be true when cors.allow_origins contains '*'"
                .to_string(),
        );
    }
    for origin in &config.cors.allow_origins {
        if origin == "*" {
            continue;
        }
        if !is_valid_origin(origin) {
            return Err(format!(
                "RYO_SEC_006: E_SERVER_SECURITY_INVALID_ORIGIN: invalid CORS origin '{}' (expected scheme://host[:port])",
                origin
            ));
        }
    }

    // CSRF rules.
    if !is_valid_cookie_name(&config.csrf.cookie_name) {
        return Err(format!(
            "E_SERVER_SECURITY_INVALID_COOKIE_NAME: invalid csrf.cookie_name '{}'",
            config.csrf.cookie_name
        ));
    }
    for path in &config.csrf.exempt_paths {
        if !path.starts_with('/') || path.contains("//") || path.contains("..") {
            return Err(format!(
                "E_SERVER_SECURITY_CSRF_EXEMPT_PATH: csrf.exempt_paths must be normalized absolute paths (got '{}')",
                path
            ));
        }
    }
    if config.csrf.same_site == "None" && !config.csrf.secure {
        return Err(
            "RYO_SEC_002: E_SERVER_SECURITY_COMBINATION: csrf.same_site = 'none' requires csrf.secure = true"
                .to_string(),
        );
    }

    // Cookies rules.
    if config.cookies.same_site == "None" && !config.cookies.secure {
        return Err(
            "RYO_SEC_003: E_SERVER_SECURITY_COMBINATION: cookies.same_site = 'none' requires cookies.secure = true"
                .to_string(),
        );
    }
    if let Some(path) = &config.cookies.path
        && !path.starts_with('/')
    {
        return Err(format!(
            "E_SERVER_SECURITY_COMBINATION: cookies.path must start with '/' (got '{}')",
            path
        ));
    }

    // Header names.
    hyper::header::HeaderName::from_bytes(config.request_id.header_name.as_bytes()).map_err(
        |_| {
            format!(
                "E_SERVER_SECURITY_INVALID_HEADER_NAME: invalid request_id.header_name '{}'",
                config.request_id.header_name
            )
        },
    )?;
    hyper::header::HeaderName::from_bytes(config.csrf.header_name.as_bytes()).map_err(|_| {
        format!(
            "E_SERVER_SECURITY_INVALID_HEADER_NAME: invalid csrf.header_name '{}'",
            config.csrf.header_name
        )
    })?;

    Ok(())
}

/// Valid absolute origin per RFC 6454: scheme "://" host [":" port], and
/// nothing else. No path, no query, no fragment, no trailing slash.
fn is_valid_origin(origin: &str) -> bool {
    let Some((scheme, rest)) = origin.split_once("://") else {
        return false;
    };
    if scheme.is_empty()
        || !scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '-' || c == '.')
    {
        return false;
    }
    if rest.is_empty() || rest.contains('/') || rest.contains('?') || rest.contains('#') {
        return false;
    }
    // host[:port] — allow IPv6 brackets.
    true
}

/// RFC 6265 token rule — safe subset suitable for cookie names.
fn is_valid_cookie_name(name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    name.chars().all(|c| {
        c.is_ascii_graphic()
            && !matches!(
                c,
                '(' | ')'
                    | '<'
                    | '>'
                    | '@'
                    | ','
                    | ';'
                    | ':'
                    | '\\'
                    | '"'
                    | '/'
                    | '['
                    | ']'
                    | '?'
                    | '='
                    | '{'
                    | '}'
                    | ' '
                    | '\t'
            )
    })
}

pub fn resolve_listen_addr(
    program: &Program,
    cli_host: Option<String>,
    cli_port: Option<u16>,
) -> Result<SocketAddr, String> {
    validate_virtual_server_hosts(program)?;
    let config = resolve_server_config(program)?;
    let host = cli_host
        .or(config.host)
        .unwrap_or_else(|| "127.0.0.1".to_string());
    let port = cli_port.or(config.port).unwrap_or(8080);
    format!("{}:{}", host, port)
        .parse::<SocketAddr>()
        .map_err(|e| format!("invalid listen address {}:{}: {}", host, port, e))
}

fn validate_virtual_server_hosts(program: &Program) -> Result<(), String> {
    if program.servers.is_empty() {
        return Ok(());
    }

    let mut seen = std::collections::HashSet::new();
    let mut fallback_count = 0usize;

    for server in &program.servers {
        if server.fallback {
            fallback_count += 1;
            if fallback_count > 1 {
                return Err(
                    "RYO_SRV_002: more than one bare `server { ... }` fallback block".to_string(),
                );
            }
            continue;
        }

        if server.hosts.is_empty() {
            return Err("RYO_SRV_004: empty host array in server declaration".to_string());
        }

        for host in &server.hosts {
            if host.trim().is_empty() {
                return Err("RYO_SRV_004: empty host string".to_string());
            }

            let normalized = match crate::routes::normalize_declared_host(host) {
                Ok(v) => v,
                Err(reason) => {
                    let code = match reason.as_str() {
                        "empty host" => "RYO_SRV_004",
                        "invalid wildcard host" => "RYO_SRV_005",
                        _ => "RYO_SRV_003",
                    };
                    return Err(format!(
                        "{}: invalid host literal '{}' ({})",
                        code, host, reason
                    ));
                }
            };

            if !seen.insert(normalized.clone()) {
                return Err(format!(
                    "RYO_SRV_001: duplicate host '{}' across server declarations",
                    normalized
                ));
            }
        }
    }

    Ok(())
}

// ── Rate limiter ──────────────────────────────────────────────

/// Simple in-memory per-IP token-bucket rate limiter.
struct RateLimiter {
    buckets: std::sync::Mutex<HashMap<std::net::IpAddr, (u32, std::time::Instant)>>,
    max_requests: u32,
    window: std::time::Duration,
}

impl RateLimiter {
    fn new(max_requests: u32, window: std::time::Duration) -> Self {
        Self {
            buckets: std::sync::Mutex::new(HashMap::new()),
            max_requests,
            window,
        }
    }

    /// Returns `true` if the request is allowed, `false` if rate-limited.
    fn check(&self, ip: std::net::IpAddr) -> bool {
        let now = std::time::Instant::now();
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        let entry = buckets.entry(ip).or_insert((0, now));
        if now.duration_since(entry.1) >= self.window {
            // Window expired — reset.
            entry.0 = 1;
            entry.1 = now;
            true
        } else if entry.0 < self.max_requests {
            entry.0 += 1;
            true
        } else {
            false
        }
    }

    /// Remove stale entries older than 2× window.
    fn cleanup(&self) {
        let cutoff = std::time::Instant::now() - self.window * 2;
        let mut buckets = self.buckets.lock().unwrap_or_else(|e| e.into_inner());
        buckets.retain(|_, (_, ts)| *ts > cutoff);
        // Release backing allocation so peak-burst capacity doesn't inflate RSS.
        buckets.shrink_to_fit();
    }
}

// ── Connection tracker ────────────────────────────────────────

/// Tracks active connections globally and per-IP for back-pressure.
struct ConnectionTracker {
    total: std::sync::atomic::AtomicUsize,
    per_ip: Option<std::sync::Mutex<HashMap<std::net::IpAddr, usize>>>,
    max_total: usize,
    max_per_ip: Option<usize>,
}

impl ConnectionTracker {
    fn new(max_total: usize, max_per_ip: Option<usize>) -> Self {
        Self {
            total: std::sync::atomic::AtomicUsize::new(0),
            per_ip: max_per_ip.map(|_| std::sync::Mutex::new(HashMap::new())),
            max_total,
            max_per_ip,
        }
    }

    /// Try to admit a connection. Returns false if limits exceeded.
    fn try_admit(&self, ip: std::net::IpAddr) -> bool {
        // Fast path: when per-IP limiting is disabled, avoid the mutex and
        // HashMap entirely and rely on a lock-free global connection cap.
        if self.max_per_ip.is_none() {
            return self
                .total
                .fetch_update(
                    std::sync::atomic::Ordering::Relaxed,
                    std::sync::atomic::Ordering::Relaxed,
                    |current| (current < self.max_total).then_some(current + 1),
                )
                .is_ok();
        }

        let mut per_ip = self
            .per_ip
            .as_ref()
            .expect("per-IP tracker missing while max_conns_per_ip is enabled")
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let current = self.total.load(std::sync::atomic::Ordering::Relaxed);
        if current >= self.max_total {
            return false;
        }
        let count = per_ip.entry(ip).or_insert(0);
        if let Some(max_per_ip) = self.max_per_ip
            && *count >= max_per_ip
        {
            return false;
        }
        *count += 1;
        self.total
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        true
    }

    /// Release a connection slot.
    fn release(&self, ip: std::net::IpAddr) {
        self.total
            .fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
        let Some(per_ip) = &self.per_ip else {
            return;
        };
        let mut per_ip = per_ip.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(count) = per_ip.get_mut(&ip) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                per_ip.remove(&ip);
                // Reclaim capacity after connection bursts.
                per_ip.shrink_to_fit();
            }
        }
    }
}

/// Generate a short request ID (16 hex chars) for X-Request-Id.
fn generate_request_id() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos() as u64;
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    format!("{:08x}{:08x}", (ts >> 16) as u32, seq as u32)
}

/// Raise the process file-descriptor limit as high as the OS allows.
/// Similar to what Bun / Node do at startup.
fn raise_fd_limit(verbose: bool) {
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
                        if verbose {
                            println!("fd limit raised to {target}");
                        }
                    } else {
                        let e = io::Error::last_os_error();
                        eprintln!("warning: could not raise fd limit: {e}");
                    }
                }
            }
        }
    }
}

fn bind_worker_listeners(
    addr: SocketAddr,
    num_workers: usize,
    verbose: bool,
) -> std::io::Result<Vec<std::net::TcpListener>> {
    if num_workers == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "num_workers must be > 0",
        ));
    }

    #[cfg(unix)]
    {
        match bind_reuseport_listeners(addr, num_workers) {
            Ok(listeners) => return Ok(listeners),
            Err(e) => {
                if verbose {
                    eprintln!(
                        "[server] SO_REUSEPORT unavailable ({e}); falling back to shared listener clones"
                    );
                }
            }
        }
    }

    bind_cloned_listeners(addr, num_workers)
}

fn bind_cloned_listeners(
    addr: SocketAddr,
    num_workers: usize,
) -> std::io::Result<Vec<std::net::TcpListener>> {
    let base = std::net::TcpListener::bind(addr)?;
    base.set_nonblocking(true)?;

    let mut listeners = Vec::with_capacity(num_workers);
    for _ in 1..num_workers {
        listeners.push(base.try_clone()?);
    }
    listeners.push(base);
    Ok(listeners)
}

#[cfg(unix)]
fn bind_reuseport_listeners(
    addr: SocketAddr,
    num_workers: usize,
) -> std::io::Result<Vec<std::net::TcpListener>> {
    let mut listeners = Vec::with_capacity(num_workers);
    for _ in 0..num_workers {
        listeners.push(bind_one_reuseport_listener(addr)?);
    }
    Ok(listeners)
}

#[cfg(unix)]
fn bind_one_reuseport_listener(addr: SocketAddr) -> std::io::Result<std::net::TcpListener> {
    use std::os::fd::FromRawFd;

    struct FdGuard(libc::c_int);
    impl Drop for FdGuard {
        fn drop(&mut self) {
            unsafe {
                libc::close(self.0);
            }
        }
    }

    let domain = match addr {
        SocketAddr::V4(_) => libc::AF_INET,
        SocketAddr::V6(_) => libc::AF_INET6,
    };
    let fd = unsafe { libc::socket(domain, libc::SOCK_STREAM, 0) };
    if fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    let guard = FdGuard(fd);

    let one: libc::c_int = 1;
    let set_opt = |level: libc::c_int, name: libc::c_int| -> std::io::Result<()> {
        let rc = unsafe {
            libc::setsockopt(
                fd,
                level,
                name,
                (&one as *const libc::c_int).cast::<libc::c_void>(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            )
        };
        if rc == 0 {
            Ok(())
        } else {
            Err(std::io::Error::last_os_error())
        }
    };

    set_opt(libc::SOL_SOCKET, libc::SO_REUSEADDR)?;
    set_opt(libc::SOL_SOCKET, libc::SO_REUSEPORT)?;

    match addr {
        SocketAddr::V4(addr4) => {
            let mut raw: libc::sockaddr_in = unsafe { std::mem::zeroed() };
            raw.sin_family = libc::AF_INET as libc::sa_family_t;
            set_sockaddr_in_len(&mut raw);
            raw.sin_port = addr4.port().to_be();
            raw.sin_addr = libc::in_addr {
                s_addr: u32::from_ne_bytes(addr4.ip().octets()).to_be(),
            };
            let rc = unsafe {
                libc::bind(
                    fd,
                    (&raw as *const libc::sockaddr_in).cast::<libc::sockaddr>(),
                    std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
        SocketAddr::V6(addr6) => {
            let mut raw: libc::sockaddr_in6 = unsafe { std::mem::zeroed() };
            raw.sin6_family = libc::AF_INET6 as libc::sa_family_t;
            set_sockaddr_in6_len(&mut raw);
            raw.sin6_port = addr6.port().to_be();
            raw.sin6_flowinfo = addr6.flowinfo();
            raw.sin6_scope_id = addr6.scope_id();
            raw.sin6_addr = libc::in6_addr {
                s6_addr: addr6.ip().octets(),
            };
            let rc = unsafe {
                libc::bind(
                    fd,
                    (&raw as *const libc::sockaddr_in6).cast::<libc::sockaddr>(),
                    std::mem::size_of::<libc::sockaddr_in6>() as libc::socklen_t,
                )
            };
            if rc != 0 {
                return Err(std::io::Error::last_os_error());
            }
        }
    }

    let rc = unsafe { libc::listen(fd, libc::SOMAXCONN) };
    if rc != 0 {
        return Err(std::io::Error::last_os_error());
    }

    let listener = unsafe { std::net::TcpListener::from_raw_fd(fd) };
    std::mem::forget(guard);
    listener.set_nonblocking(true)?;
    Ok(listener)
}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
))]
fn set_sockaddr_in_len(addr: &mut libc::sockaddr_in) {
    addr.sin_len = std::mem::size_of::<libc::sockaddr_in>() as u8;
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
)))]
fn set_sockaddr_in_len(_: &mut libc::sockaddr_in) {}

#[cfg(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
))]
fn set_sockaddr_in6_len(addr: &mut libc::sockaddr_in6) {
    addr.sin6_len = std::mem::size_of::<libc::sockaddr_in6>() as u8;
}

#[cfg(not(any(
    target_os = "macos",
    target_os = "ios",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
)))]
fn set_sockaddr_in6_len(_: &mut libc::sockaddr_in6) {}

pub async fn serve(
    program: Arc<Program>,
    router: Arc<Router>,
    resolver: Arc<ryo_compiler::resolver::Resolver>,
    addr: SocketAddr,
    use_jit: bool,
    prebuilt_cache: Option<ryo_runtime::jit::JitCache>,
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

    let funcs = ryo_value::functions::build_registry(&program, &resolver.blocking_fn_names);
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
            ryo_value::value::Value::number(10.0)
        };

        let db_val = ryo_builtins::call_builtin("__sqlite_open", &[url_val, max_conns_val])
            .await
            .ok_or("ORM: __sqlite_open returned None")?
            .map_err(|e| format!("ORM: failed to open database: {e}"))?;

        ryo_db::orm::set_connection(db_val);

        // Register every struct that has a `model {}` block.
        for s in &program.structs {
            if let Some(model) = &s.model {
                use ryo_compiler::ast::FieldDirective;
                use ryo_compiler::ast::RelationKind;
                use ryo_db::orm::{OrmModelMeta, OrmRelation, OrmRelationKind};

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

                ryo_db::orm::register_model(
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

    // ── Register all config services into the central config registry ──
    // This evaluates config declarations at boot time, resolving env()/secret()
    // and making config services available at runtime.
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
                    if let Some(rdecl) = program.resources.iter().find(|r| &r.name == rname) {
                        if let Some(ref stop_block) = rdecl.stop {
                            let mut stop_exec = Executor::new_fast(
                                funcs.clone(),
                                flat_res.clone(),
                                flat_call.clone(),
                            );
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
                if let Some(rdecl) = program.resources.iter().find(|r| &r.name == rname) {
                    if let Some(ref stop_block) = rdecl.stop {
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
        match ryo_runtime::jit::JitCache::compile_routes(
            &program.server.routes,
            &program.server.ws_routes,
            &funcs,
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
                ryo_compiler::ast::HttpMethod::Get => Method::GET,
                ryo_compiler::ast::HttpMethod::Post => Method::POST,
                ryo_compiler::ast::HttpMethod::Put => Method::PUT,
                ryo_compiler::ast::HttpMethod::Patch => Method::PATCH,
                ryo_compiler::ast::HttpMethod::Delete => Method::DELETE,
                ryo_compiler::ast::HttpMethod::Head => Method::HEAD,
                ryo_compiler::ast::HttpMethod::Options => Method::OPTIONS,
            };
            // Try evaluating the route handler at startup.
            let mut exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
            exec.define_module_bindings(&program.module_bindings);
            for (rname, rval) in &resource_values {
                exec.env_set(rname, rval.clone());
            }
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
                            let typed_headers = resp_headers
                                .into_iter()
                                .filter_map(|(name, value)| {
                                    let hn = hyper::header::HeaderName::from_bytes(name.as_bytes())
                                        .ok()?;
                                    let hv = hyper::header::HeaderValue::from_str(&value).ok()?;
                                    Some((hn, hv))
                                })
                                .collect();
                            cache.insert(
                                (method_h, route.path.clone()),
                                PrebuiltResponse {
                                    status: StatusCode::from_u16(r.status)
                                        .unwrap_or(StatusCode::OK),
                                    content_type: ct,
                                    body: Bytes::from(r.body.to_string()),
                                    extra_headers: typed_headers,
                                },
                            );
                        }
                        _ => {} // Non-Response values can't be reliably cached
                    }
                }
                Err(_) => {} // Route has side effects or errors — skip caching
            }
        }
        if options.verbose && !cache.is_empty() {
            println!("Pre-built {} static route response(s)", cache.len());
        }
        cache
    };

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
        telemetry_service_name,
        server_config,
        verbose: options.verbose,
        rate_limiter,
        conn_tracker,
        resource_values: Arc::new(resource_values),
        graphql_bridge,
        blocking_route_spans,
        has_tls: tls_state.is_some(),
        metrics_enabled: options.admin_port.is_some(),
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
    let worker_listeners = bind_worker_listeners(addr, num_workers, options.verbose)?;

    let scheme = if tls_state.is_some() { "https" } else { "http" };
    if use_jit {
        println!("Listening on {scheme}://{} (JIT)", addr);
    } else {
        println!("Listening on {scheme}://{} (dev)", addr);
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
            info_map.insert(Arc::from("addr"), Value::str(&addr.to_string()));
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

    for (worker_id, worker_listener) in worker_listeners.into_iter().enumerate() {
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
                    let listener = match TcpListener::from_std(worker_listener) {
                        Ok(l) => l,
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
                    let _ = ready_tx.send(Ok(()));

                    let mut http = hyper::server::conn::http1::Builder::new();
                    let conn_lifetime_timeout = ctx.server_config.conn_lifetime_timeout();
                    http.keep_alive(true)
                        .max_buf_size(HTTP1_MAX_BUF_SIZE)
                        .pipeline_flush(true);

                    // Per-worker semaphore: enforces optional per-worker cap and
                    // tracks in-flight connections for graceful drain on shutdown.
                    // When max_conns_per_worker is None, size to the global total —
                    // the global conn_tracker is the real gate, so try_acquire always
                    // succeeds under normal operation.
                    let max_conns_cap = ctx
                        .server_config
                        .max_conns_per_worker
                        .unwrap_or(ctx.server_config.max_conns_total);
                    let conn_sem =
                        std::sync::Arc::new(tokio::sync::Semaphore::new(max_conns_cap));

                    loop {
                        tokio::select! {
                            _ = shutdown_rx.changed() => {
                                break;
                            }
                            result = listener.accept() => {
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

                                let permit = match conn_sem.clone().try_acquire_owned() {
                                    Ok(p) => p,
                                    Err(_) => {
                                        // Per-worker cap hit (only when explicitly configured).
                                        ctx.conn_tracker.release(peer_ip);
                                        drop(stream);
                                        continue;
                                    }
                                };

                                let _ = stream.set_nodelay(true);

                                enum AcceptedTransport {
                                    Plain(TcpStream),
                                    Tls(tokio_rustls::server::TlsStream<TcpStream>),
                                }

                                let (accepted_transport, tls_request_info, negotiated_http2) =
                                    if let Some(tls_state) = tls_state.as_ref() {
                                        let acceptor = tls_state.acceptor();
                                        match crate::tls::accept_with_meta(&acceptor, stream).await {
                                            Ok((tls_stream, handshake_meta)) => {
                                                let tls_request_info = TlsRequestInfo {
                                                    sni: handshake_meta.sni,
                                                    reject_sni_host_mismatch: tls_state
                                                        .reject_sni_host_mismatch(),
                                                };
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

                                let ctx = ctx.clone();
                                let event_bus = event_bus.clone();
                                let conn_tracker = ctx.conn_tracker.clone();
                                let conn_peer_ip = peer_ip;
                                let tls_request_info_for_service = tls_request_info.clone();

                                let svc = service_fn(move |mut req: Request<Incoming>| {
                                    let ctx = ctx.clone();
                                    let event_bus = event_bus.clone();
                                    // Inject peer IP into request extensions for rate limiting.
                                    req.extensions_mut().insert(conn_peer_ip);
                                    if let Some(tls_request_info) = tls_request_info_for_service.clone() {
                                        req.extensions_mut().insert(tls_request_info);
                                    }
                                    async move {
                                        // ── Per-request rate limit check ──
                                        if let Some(ref limiter) = ctx.rate_limiter
                                            && !limiter.check(conn_peer_ip)
                                        {
                                            let mut resp = Response::builder()
                                                .status(StatusCode::TOO_MANY_REQUESTS)
                                                .header(
                                                    "retry-after",
                                                    (ctx.server_config.rate_limit.window_ms / 1000)
                                                        .max(1)
                                                        .to_string(),
                                                )
                                                .header("content-type", "text/plain; charset=utf-8")
                                                .body(full_body(Bytes::from("Rate limit exceeded")))
                                                .unwrap_or_else(|_| {
                                                    Response::new(full_body(Bytes::from(
                                                        "Rate limit exceeded",
                                                    )))
                                                });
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
                                            if let Some(timeout) = ctx.server_config.request_timeout() {
                                                match tokio::time::timeout(
                                                    timeout,
                                                    handle_fast(&ctx, event_bus, req),
                                                )
                                                .await
                                                {
                                                    Ok(resp) => resp,
                                                    Err(_) => text_response(
                                                        StatusCode::GATEWAY_TIMEOUT,
                                                        "Request timed out",
                                                    ),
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
                                            let io = TokioIo::new(stream);
                                            let conn = http_clone.serve_connection(io, svc).with_upgrades();
                                            if let Some(dur) = conn_lifetime_timeout {
                                                match tokio::time::timeout(dur, conn).await {
                                                    Ok(Ok(())) => {}
                                                    Ok(Err(e)) => {
                                                        if should_log_connection_error(&e) {
                                                            eprintln!(
                                                                "http connection error from {}: {}",
                                                                conn_peer_ip, e
                                                            );
                                                        }
                                                    }
                                                    Err(_) => {
                                                        eprintln!(
                                                            "http connection lifetime timeout from {} after {:?}",
                                                            conn_peer_ip, dur
                                                        );
                                                    }
                                                }
                                            } else if let Err(e) = conn.await {
                                                if should_log_connection_error(&e) {
                                                    eprintln!(
                                                        "http connection error from {}: {}",
                                                        conn_peer_ip, e
                                                    );
                                                }
                                            }
                                        }
                                        AcceptedTransport::Tls(stream) => {
                                            let io = TokioIo::new(stream);
                                            if negotiated_http2 {
                                                let conn = hyper::server::conn::http2::Builder::new(
                                                    LocalTokioExecutor,
                                                )
                                                .serve_connection(io, svc);
                                                if let Some(dur) = conn_lifetime_timeout {
                                                    match tokio::time::timeout(dur, conn).await {
                                                        Ok(Ok(())) => {}
                                                        Ok(Err(e)) => {
                                                            if should_log_connection_error(&e) {
                                                                eprintln!(
                                                                    "https(h2) connection error from {}: {}",
                                                                    conn_peer_ip, e
                                                                );
                                                            }
                                                        }
                                                        Err(_) => {
                                                            eprintln!(
                                                                "https(h2) connection lifetime timeout from {} after {:?}",
                                                                conn_peer_ip, dur
                                                            );
                                                        }
                                                    }
                                                } else if let Err(e) = conn.await {
                                                    if should_log_connection_error(&e) {
                                                        eprintln!(
                                                            "https(h2) connection error from {}: {}",
                                                            conn_peer_ip, e
                                                        );
                                                    }
                                                }
                                            } else {
                                                let conn =
                                                    http_clone.serve_connection(io, svc).with_upgrades();
                                                if let Some(dur) = conn_lifetime_timeout {
                                                    match tokio::time::timeout(dur, conn).await {
                                                        Ok(Ok(())) => {}
                                                        Ok(Err(e)) => {
                                                            if should_log_connection_error(&e) {
                                                                eprintln!(
                                                                    "https(h1) connection error from {}: {}",
                                                                    conn_peer_ip, e
                                                                );
                                                            }
                                                        }
                                                        Err(_) => {
                                                            eprintln!(
                                                                "https(h1) connection lifetime timeout from {} after {:?}",
                                                                conn_peer_ip, dur
                                                            );
                                                        }
                                                    }
                                                } else if let Err(e) = conn.await {
                                                    if should_log_connection_error(&e) {
                                                        eprintln!(
                                                            "https(h1) connection error from {}: {}",
                                                            conn_peer_ip, e
                                                        );
                                                    }
                                                }
                                            }
                                        }
                                    }
                                    // Release connection tracking slot + semaphore permit.
                                    conn_tracker.release(conn_peer_ip);
                                    drop(permit);
                                });
                            }
                        }
                    }

                    // Shutdown: wait for all in-flight connections to complete
                    // before returning from block_on (otherwise LocalSet drops
                    // and cancels remaining spawn_local tasks).
                    let _ = tokio::time::timeout(
                        DRAIN_TIMEOUT,
                        conn_sem.acquire_many(max_conns_cap as u32),
                    )
                    .await;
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
        if let Some(rdecl) = program.resources.iter().find(|r| &r.name == rname) {
            if let Some(ref stop_block) = rdecl.stop {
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
#[allow(clippy::too_many_arguments)]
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
    let funcs = ryo_value::functions::build_registry(&program, &resolver.blocking_fn_names);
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

    let jit_cache: Option<ryo_runtime::jit::JitCache> = if use_jit {
        match ryo_runtime::jit::JitCache::compile_routes(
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
            let mut jit_ctx = ryo_runtime::jit::JitContext {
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
                blocking_fns: std::sync::Arc::new(funcs.blocking.clone()),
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

    let funcs = ryo_value::functions::build_registry(&program, &resolver.blocking_fn_names);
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
        let funcs2 = ryo_value::functions::build_registry(&program, &resolver.blocking_fn_names);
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
        eprintln!("[ryo] 500 — {msg}");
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
                .unwrap_or_else(|_| Response::new(Full::from("Internal Server Error").boxed()))
        } else {
            Response::builder()
                .status(status)
                .header("content-type", self.content_type)
                .body(Full::from(self.body).boxed())
                .unwrap_or_else(|_| Response::new(Full::from("Internal Server Error").boxed()))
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
async fn handle_sse(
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
        .body(StreamBody::new(body_stream).boxed())
        .unwrap_or_else(|_| Response::new(Full::from("SSE error").boxed()));

    // Heartbeat self-terminates when the client disconnects (frame_rx dropped
    // → tx.send returns Err → loop breaks). No safety-net timer needed.
    drop(heartbeat_handle);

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
                .body(StreamBody::new(body_stream).boxed())
                .unwrap_or_else(|_| Response::new(Full::from("Streaming error").boxed()))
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

async fn handle_fast(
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
            .await;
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
            let bridge = ctx.graphql_bridge.clone();
            let decl_clone = decl.clone();
            let resp = crate::websocket::handle_graphql_ws_upgrade(req, decl_clone, bridge).await;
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
        if let Some(cached) = ctx
            .prebuilt_responses
            .get(&(method_h.clone(), path.clone()))
        {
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

            let mut response = Response::builder()
                .status(cached.status)
                .header("content-type", cached.content_type)
                .body(full_body(cached.body.clone()))
                .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Internal Server Error"))));

            for (hn, hv) in &cached.extra_headers {
                response.headers_mut().insert(hn.clone(), hv.clone());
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
    if let Some(cached) = ctx
        .prebuilt_responses
        .get(&(method_h.clone(), path.clone()))
    {
        if json_trace_active {
            trace_json_stage(
                "handle_fast.prebuilt.hit",
                method_h.as_str(),
                &path,
                "serving startup-cached response bytes",
            );
        }

        let mut response = Response::builder()
            .status(cached.status)
            .header("content-type", cached.content_type)
            .body(full_body(cached.body.clone()))
            .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Internal Server Error"))));
        for (hn, hv) in &cached.extra_headers {
            response.headers_mut().insert(hn.clone(), hv.clone());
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
async fn execute_route_fast(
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
fn inject_request_headers_into_exec(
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
fn inject_request_cookies_into_exec(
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
fn build_set_cookie_header(cookie: &PendingCookie, defaults: &ServerCookieDefaults) -> String {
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
fn try_serve_static(static_dirs: &[String], req_path: &str) -> Option<Response<HttpBody>> {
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
fn is_safe_url_path(rel: &str) -> bool {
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

fn prepare_route_body(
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

fn coerce_value_against_type_decl(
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
const MAX_INPUT_STR_LEN: usize = 64 * 1024;
/// Max element count of an array/list-typed field.
const MAX_INPUT_ARRAY_LEN: usize = 10_000;
/// Max entry count of a map-typed field.
const MAX_INPUT_MAP_ENTRIES: usize = 1_000;

fn coerce_value_against_type_annotation(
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

fn coerce_numeric_value(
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

fn push_type_mismatch(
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

    Value::response(ryo_value::value::Response {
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

    Value::response(ryo_value::value::Response {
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
fn parse_json_body_checked(body: &[u8]) -> Result<Value, String> {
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
fn json_depth(v: &serde_json::Value) -> usize {
    match v {
        serde_json::Value::Array(items) => 1 + items.iter().map(json_depth).max().unwrap_or(0),
        serde_json::Value::Object(entries) => {
            1 + entries.values().map(json_depth).max().unwrap_or(0)
        }
        _ => 0,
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
fn mw_decl_to_fn_expr(mw: &ryo_compiler::ast::MiddlewareDeclTop) -> ryo_compiler::ast::FnExpr {
    ryo_compiler::ast::FnExpr {
        span: mw.span,
        params: vec![],
        body: mw.body.clone(),
        local_count: mw.local_count,
    }
}

fn provider_decl_to_fn_expr(p: &ryo_compiler::ast::ProviderDecl) -> ryo_compiler::ast::FnExpr {
    ryo_compiler::ast::FnExpr {
        span: p.span,
        params: vec![],
        body: p.body.clone(),
        local_count: p.local_count,
    }
}

/// Format a `RuntimeControl` error for user-facing messages.
fn runtime_control_to_string(e: ryo_value::control::RuntimeControl) -> String {
    use ryo_value::control::RuntimeControl;
    match e {
        RuntimeControl::Error(msg) => msg,
        RuntimeControl::Throw(val) => format!("Uncaught throw: {val:?}"),
        other => format!("{other:?}"),
    }
}

fn block_uses_deferred_html(block: &ryo_compiler::ast::Block) -> bool {
    block.stmts.iter().any(stmt_uses_deferred_html)
}

fn stmt_uses_deferred_html(stmt: &ryo_compiler::ast::Stmt) -> bool {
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

fn expr_uses_deferred_html(expr: &ryo_compiler::ast::Expr) -> bool {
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

fn html_nodes_use_deferred(nodes: &[ryo_compiler::ast::HtmlNode]) -> bool {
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

fn html_attr_uses_deferred(attr: &ryo_compiler::ast::HtmlAttr) -> bool {
    match attr {
        ryo_compiler::ast::HtmlAttr::Static { .. } => false,
        ryo_compiler::ast::HtmlAttr::Dynamic { value, .. } => expr_uses_deferred_html(value),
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

fn to_http_method(m: &Method) -> Option<ryo_compiler::ast::HttpMethod> {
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

async fn stream_json(ctx: &Arc<ServerContext>, v: Value) -> Response<HttpBody> {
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
        .body(StreamBody::new(body_stream).boxed())
        .unwrap_or_else(|_| Response::new(Full::from("Streaming error").boxed()))
}

async fn serialize_json_response(v: Value) -> Response<HttpBody> {
    match ryo_builtins::json::to_json(&v) {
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
        .unwrap_or_else(|_| Response::new(full_body(Bytes::new())))
}

// ── CORS response header injection (#21) ────────────────────────
fn insert_header_if_valid(response: &mut Response<HttpBody>, name: &str, value: &str) {
    if let (Ok(header_name), Ok(header_value)) = (
        hyper::header::HeaderName::from_bytes(name.as_bytes()),
        hyper::header::HeaderValue::from_str(value),
    ) {
        response.headers_mut().insert(header_name, header_value);
    }
}

fn apply_request_id_header(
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

fn append_vary_header(response: &mut Response<HttpBody>, value: &str) {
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

fn resolve_cors_response_origin(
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

fn apply_cors_headers(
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

fn apply_cors_preflight_headers(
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
fn apply_security_headers(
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

fn maybe_bootstrap_csrf_cookie(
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
fn chrono_now_iso() -> String {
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

fn text_response(status: StatusCode, body: &str) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(full_body(Bytes::from(body.to_string())))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Internal Server Error"))))
}

fn is_tls_host_mismatch(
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

fn wildcard_graphql_host_match_len(pattern: &str, host: &str) -> Option<usize> {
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

fn score_graphql_host_match(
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

fn find_graphql_endpoint_for_request<'a>(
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
fn json_error_response(status: StatusCode, error: &str, field: Option<&str>) -> Response<HttpBody> {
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

fn json_body(status: StatusCode, body: &str) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .body(full_body(Bytes::from(body.to_string())))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("{}"))))
}

fn json_body_owned(status: StatusCode, body: String) -> Response<HttpBody> {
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
fn graphql_response(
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

fn html_response(status: StatusCode, body: &str, html_chunks: Vec<String>) -> Response<HttpBody> {
    Response::builder()
        .status(status)
        .header("content-type", "text/html; charset=utf-8")
        .body(html_body(body, html_chunks))
        .unwrap_or_else(|_| Response::new(full_body(Bytes::from("Internal Server Error"))))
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
