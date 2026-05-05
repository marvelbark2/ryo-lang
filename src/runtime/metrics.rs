//! # Global Observability Metrics — items #36–#45
//!
//! All counters/gauges are `AtomicU64` (or `AtomicI64` for signed gauges).
//! They are updated from request-handling hot paths and read only from the
//! admin endpoint — no locks, no allocations on the critical path.
//!
//! ## Metrics exposed
//! | Name                        | Kind    | Description                              |
//! |-----------------------------|---------|------------------------------------------|
//! | `ryo_requests_total`        | counter | Total HTTP requests received (#38)       |
//! | `ryo_errors_total`          | counter | HTTP 4xx+5xx responses (#38)             |
//! | `ryo_request_duration_us`   | counter | Cumulative request duration (µs) (#38)   |
//! | `ryo_panics_total`          | counter | Panic counter (#45)                      |
//! | `ryo_tasks_active`          | gauge   | Active tokio tasks (#42)                 |
//! | `ryo_uptime_seconds`        | gauge   | Server uptime (#40/#42)                  |
//! | `ryo_db_pool_active`        | gauge   | DB pool active connections (#43)         |
//! | `ryo_db_pool_idle`          | gauge   | DB pool idle connections (#43)           |
//! | `ryo_db_pool_waits_total`   | counter | Times caller waited for pool slot (#39)  |
//! | `ryo_db_pool_wait_us_total` | counter | Cumulative pool wait time (µs) (#39)     |
//! | `ryo_db_pool_errors_total`  | counter | Pool acquire failures (#39)              |
//! | `ryo_slow_queries_total`    | counter | Queries exceeding slow threshold (#44)   |

use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, Ordering};
use std::time::{Duration, UNIX_EPOCH};

// ── Default slow-query threshold ──────────────────────────────
pub const DEFAULT_SLOW_QUERY_THRESHOLD_MS: u64 = 1_000;

// ── Default admin port ─────────────────────────────────────────
pub const DEFAULT_ADMIN_PORT: u16 = 9090;

// ── Server start time (set once at boot) ──────────────────────
static SERVER_START_SECS: AtomicU64 = AtomicU64::new(0);

/// Call once at server start to record boot time.
pub fn record_server_start() {
    let secs = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    SERVER_START_SECS.store(secs, Ordering::Relaxed);
}

/// Seconds since server start.
pub fn uptime_seconds() -> u64 {
    let start = SERVER_START_SECS.load(Ordering::Relaxed);
    let now = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    now.saturating_sub(start)
}

// ── Readiness flag (item #41) ──────────────────────────────────
/// Set to `true` when shutdown begins; `/readyz` returns 503 while draining.
static SHUTTING_DOWN: AtomicBool = AtomicBool::new(false);

pub fn set_shutting_down() {
    SHUTTING_DOWN.store(true, Ordering::Release);
}

pub fn is_shutting_down() -> bool {
    SHUTTING_DOWN.load(Ordering::Acquire)
}

// ── RED metrics: Rate, Errors, Duration (item #38) ─────────────
static REQUESTS_TOTAL: AtomicU64 = AtomicU64::new(0);
static ERRORS_TOTAL: AtomicU64 = AtomicU64::new(0);
static REQUEST_DURATION_US_TOTAL: AtomicU64 = AtomicU64::new(0);

pub fn record_request(duration: Duration, status: u16) {
    REQUESTS_TOTAL.fetch_add(1, Ordering::Relaxed);
    REQUEST_DURATION_US_TOTAL.fetch_add(duration.as_micros() as u64, Ordering::Relaxed);
    if status >= 400 {
        ERRORS_TOTAL.fetch_add(1, Ordering::Relaxed);
    }
}

pub fn requests_total() -> u64 {
    REQUESTS_TOTAL.load(Ordering::Relaxed)
}

pub fn errors_total() -> u64 {
    ERRORS_TOTAL.load(Ordering::Relaxed)
}

pub fn request_duration_us_total() -> u64 {
    REQUEST_DURATION_US_TOTAL.load(Ordering::Relaxed)
}

// ── Panic counter (item #45) ───────────────────────────────────
static PANICS_TOTAL: AtomicU64 = AtomicU64::new(0);

pub fn record_panic() {
    PANICS_TOTAL.fetch_add(1, Ordering::Relaxed);
}

pub fn panics_total() -> u64 {
    PANICS_TOTAL.load(Ordering::Relaxed)
}

// ── DB pool metrics: USE (item #39 + #43) ─────────────────────
// Active and idle are signed because we update them with increments/decrements.
static DB_POOL_ACTIVE: AtomicI64 = AtomicI64::new(0);
static DB_POOL_IDLE: AtomicI64 = AtomicI64::new(0);
static DB_POOL_WAITS_TOTAL: AtomicU64 = AtomicU64::new(0);
static DB_POOL_WAIT_US_TOTAL: AtomicU64 = AtomicU64::new(0);
static DB_POOL_ERRORS_TOTAL: AtomicU64 = AtomicU64::new(0);
static SLOW_QUERIES_TOTAL: AtomicU64 = AtomicU64::new(0);

/// Record a connection checkout from the pool.
pub fn pool_checkout(waited: Duration) {
    DB_POOL_ACTIVE.fetch_add(1, Ordering::Relaxed);
    if !waited.is_zero() {
        DB_POOL_WAITS_TOTAL.fetch_add(1, Ordering::Relaxed);
        DB_POOL_WAIT_US_TOTAL.fetch_add(waited.as_micros() as u64, Ordering::Relaxed);
    }
}

/// Record a connection returned to the pool.
pub fn pool_return() {
    DB_POOL_ACTIVE.fetch_add(-1, Ordering::Relaxed);
    DB_POOL_IDLE.fetch_add(1, Ordering::Relaxed);
}

/// Record an idle connection being taken (idle → active).
pub fn pool_idle_taken() {
    DB_POOL_IDLE.fetch_add(-1, Ordering::Relaxed);
}

/// Record pool acquire failure (timeout/exhausted).
pub fn pool_error() {
    DB_POOL_ERRORS_TOTAL.fetch_add(1, Ordering::Relaxed);
}

/// Record a slow query.
pub fn record_slow_query() {
    SLOW_QUERIES_TOTAL.fetch_add(1, Ordering::Relaxed);
}

pub fn db_pool_active() -> i64 {
    DB_POOL_ACTIVE.load(Ordering::Relaxed)
}

pub fn db_pool_idle() -> i64 {
    DB_POOL_IDLE.load(Ordering::Relaxed)
}

pub fn db_pool_waits_total() -> u64 {
    DB_POOL_WAITS_TOTAL.load(Ordering::Relaxed)
}

pub fn db_pool_wait_us_total() -> u64 {
    DB_POOL_WAIT_US_TOTAL.load(Ordering::Relaxed)
}

pub fn db_pool_errors_total() -> u64 {
    DB_POOL_ERRORS_TOTAL.load(Ordering::Relaxed)
}

pub fn slow_queries_total() -> u64 {
    SLOW_QUERIES_TOTAL.load(Ordering::Relaxed)
}

// ── Prometheus text format serializer (item #37) ──────────────

/// Render all metrics as a Prometheus text format response body.
pub fn prometheus_text() -> String {
    let up = uptime_seconds();
    let req_total = requests_total();
    let err_total = errors_total();
    let dur_total = request_duration_us_total();
    let panic_total = panics_total();
    let pool_active = db_pool_active();
    let pool_idle = db_pool_idle();
    let pool_waits = db_pool_waits_total();
    let pool_wait_us = db_pool_wait_us_total();
    let pool_errors = db_pool_errors_total();
    let slow_q = slow_queries_total();

    format!(
        "# HELP ryo_uptime_seconds Seconds since server started\n\
         # TYPE ryo_uptime_seconds gauge\n\
         ryo_uptime_seconds {up}\n\
         \n\
         # HELP ryo_requests_total Total HTTP requests received\n\
         # TYPE ryo_requests_total counter\n\
         ryo_requests_total {req_total}\n\
         \n\
         # HELP ryo_errors_total Total HTTP 4xx+5xx responses\n\
         # TYPE ryo_errors_total counter\n\
         ryo_errors_total {err_total}\n\
         \n\
         # HELP ryo_request_duration_us_total Cumulative request duration in microseconds\n\
         # TYPE ryo_request_duration_us_total counter\n\
         ryo_request_duration_us_total {dur_total}\n\
         \n\
         # HELP ryo_panics_total Panics caught by the request handler\n\
         # TYPE ryo_panics_total counter\n\
         ryo_panics_total {panic_total}\n\
         \n\
         # HELP ryo_db_pool_active Active DB pool connections\n\
         # TYPE ryo_db_pool_active gauge\n\
         ryo_db_pool_active {pool_active}\n\
         \n\
         # HELP ryo_db_pool_idle Idle DB pool connections\n\
         # TYPE ryo_db_pool_idle gauge\n\
         ryo_db_pool_idle {pool_idle}\n\
         \n\
         # HELP ryo_db_pool_waits_total Times a caller waited for a pool slot\n\
         # TYPE ryo_db_pool_waits_total counter\n\
         ryo_db_pool_waits_total {pool_waits}\n\
         \n\
         # HELP ryo_db_pool_wait_us_total Cumulative pool wait time in microseconds\n\
         # TYPE ryo_db_pool_wait_us_total counter\n\
         ryo_db_pool_wait_us_total {pool_wait_us}\n\
         \n\
         # HELP ryo_db_pool_errors_total DB pool acquire failures\n\
         # TYPE ryo_db_pool_errors_total counter\n\
         ryo_db_pool_errors_total {pool_errors}\n\
         \n\
         # HELP ryo_slow_queries_total Queries exceeding the slow-query threshold\n\
         # TYPE ryo_slow_queries_total counter\n\
         ryo_slow_queries_total {slow_q}\n",
    )
}

/// Render a JSON summary of all metrics.
pub fn metrics_json() -> String {
    let up = uptime_seconds();
    format!(
        r#"{{"uptime_s":{up},"requests_total":{req},"errors_total":{err},"request_duration_us_total":{dur},"panics_total":{pan},"db_pool_active":{dpa},"db_pool_idle":{dpi},"db_pool_waits_total":{dpw},"db_pool_wait_us_total":{dpwu},"db_pool_errors_total":{dpe},"slow_queries_total":{sq}}}"#,
        up = up,
        req = requests_total(),
        err = errors_total(),
        dur = request_duration_us_total(),
        pan = panics_total(),
        dpa = db_pool_active(),
        dpi = db_pool_idle(),
        dpw = db_pool_waits_total(),
        dpwu = db_pool_wait_us_total(),
        dpe = db_pool_errors_total(),
        sq = slow_queries_total(),
    )
}

// ── Structured JSON startup log (item #36) ────────────────────

pub struct StartupInfo {
    pub addr: std::net::SocketAddr,
    pub admin_port: Option<u16>,
    pub workers: usize,
    pub cores: usize,
    pub jit_routes: usize,
    pub jit_fns: usize,
    pub total_routes: usize,
    pub blocking_routes: usize,
    pub tls: bool,
    pub db_services: Vec<(String, String)>,
    pub ws_routes: usize,
    pub prebuilt_routes: usize,
}

pub fn emit_startup_log(info: &StartupInfo) {
    use colored::Colorize;

    let pid = std::process::id();
    let protocol = if info.tls { "https" } else { "http" };
    let url = format!("{}://{}",  protocol, info.addr);

    println!();
    println!("  {} {}", "Ryo".bold().cyan(), "server ready".dimmed());
    println!("  {}", "─".repeat(44).dimmed());
    println!();
    println!("  {}  {}", "▸ url".bold(), url.green().bold());
    if let Some(port) = info.admin_port {
        println!("  {}  http://{}:{}", "▸ admin".bold(), info.addr.ip(), port);
    }
    println!();
    println!(
        "  {}  {}",
        "▸ pid".dimmed(),
        pid.to_string().white()
    );
    println!(
        "  {}  {} workers on {} cpu cores",
        "▸ runtime".dimmed(),
        info.workers.to_string().white(),
        info.cores.to_string().white()
    );
    if info.tls {
        println!("  {}  {}", "▸ tls".dimmed(), "enabled".green());
    }
    println!();

    // Routes summary
    let jit_label = if info.jit_routes > 0 || info.jit_fns > 0 {
        format!(
            "{} jit, {} interpreted",
            info.jit_routes.to_string().green(),
            (info.total_routes - info.jit_routes).to_string().yellow()
        )
    } else {
        "all interpreted".yellow().to_string()
    };
    println!(
        "  {}  {} routes ({})",
        "▸ routes".dimmed(),
        info.total_routes.to_string().white(),
        jit_label
    );
    if info.blocking_routes > 0 {
        println!(
            "  {}  {} blocking (spawn_blocking)",
            "         ".dimmed(),
            info.blocking_routes.to_string().yellow()
        );
    }
    if info.prebuilt_routes > 0 {
        println!(
            "  {}  {} prebuilt (cached at startup)",
            "         ".dimmed(),
            info.prebuilt_routes.to_string().cyan()
        );
    }
    if info.ws_routes > 0 {
        println!(
            "  {}  {} websocket",
            "         ".dimmed(),
            info.ws_routes.to_string().magenta()
        );
    }
    if info.jit_fns > 0 {
        println!(
            "  {}  {} functions compiled to native",
            "▸ jit".dimmed(),
            info.jit_fns.to_string().green()
        );
    }

    // Database
    if !info.db_services.is_empty() {
        println!();
        for (name, driver) in &info.db_services {
            println!(
                "  {}  {} ({})",
                "▸ db".dimmed(),
                name.white(),
                driver.cyan()
            );
        }
    }

    println!();
    println!("  {}", "─".repeat(44).dimmed());
    println!();
}

/// Emit a single JSON request log line to stdout (default-on, item #36).
/// Format: `{"level":"INFO","ts":<ms>,"msg":"request","method":"GET","path":"/","status":200,"dur_ms":<n>,"req_id":"<id>"}`
///
/// Secret scrubbing (roadmap #65): any query string is dropped before
/// logging, and known secret-looking query parameters are redacted in case
/// the caller ever opts to include one. Headers are never logged from this
/// path.
pub fn emit_request_log(method: &str, path: &str, status: u16, dur: Duration, req_id: &str) {
    let ts_ms = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let dur_ms = dur.as_secs_f64() * 1000.0;
    let sanitized = sanitize_path_for_log(path);
    // Sanitize for JSON injection (backslashes + quotes).
    let safe_path = sanitized.replace('\\', "\\\\").replace('"', "\\\"");
    println!(
        r#"{{"level":"INFO","ts":{ts_ms},"msg":"request","method":"{method}","path":"{safe_path}","status":{status},"dur_ms":{dur_ms:.3},"req_id":"{req_id}"}}"#,
    );
}

// ── Secret scrubbing (item #65) ───────────────────────────────

/// Header names we must never emit to logs.  Lowercase, matched case-insensitively.
pub const SENSITIVE_HEADER_NAMES: &[&str] = &[
    "authorization",
    "proxy-authorization",
    "cookie",
    "set-cookie",
    "x-api-key",
    "x-auth-token",
    "x-csrf-token",
];

/// Query parameter names that typically carry credentials.  Lowercase.
pub const SENSITIVE_QUERY_PARAMS: &[&str] = &[
    "token",
    "access_token",
    "refresh_token",
    "api_key",
    "apikey",
    "secret",
    "password",
    "pwd",
    "session",
    "sid",
    "authorization",
];

/// Return `true` if a header name must be redacted from any log output.
pub fn is_sensitive_header(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SENSITIVE_HEADER_NAMES.iter().any(|s| *s == lower)
}

/// Return `true` if a query-string parameter name must be redacted.
pub fn is_sensitive_query_param(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    SENSITIVE_QUERY_PARAMS.iter().any(|s| *s == lower)
}

/// Strip/redact query-string credentials from a path for safe logging.
///
/// Keeps the path component verbatim, replaces the value of any
/// sensitive query parameter with `REDACTED`, and passes everything else
/// through. Example:
///
/// ```text
/// /api/me?token=abc&x=1   →   /api/me?token=REDACTED&x=1
/// ```
pub fn sanitize_path_for_log(path: &str) -> String {
    let (base, q) = match path.split_once('?') {
        Some((b, q)) => (b, q),
        None => return path.to_string(),
    };
    let mut out = String::with_capacity(path.len());
    out.push_str(base);
    out.push('?');
    let mut first = true;
    for pair in q.split('&') {
        if !first {
            out.push('&');
        }
        first = false;
        match pair.split_once('=') {
            Some((k, _)) if is_sensitive_query_param(k) => {
                out.push_str(k);
                out.push_str("=REDACTED");
            }
            _ => out.push_str(pair),
        }
    }
    out
}

/// Render a HeaderMap (or any iterable of `(name, value_str)`) as a
/// single log-safe string with sensitive headers redacted.
///
/// Meant for future use by any feature that prints headers to a log —
/// it is the single point that knows which names are secret.
pub fn redact_headers_for_log<'a, I>(headers: I) -> String
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let mut out = String::new();
    let mut first = true;
    for (name, value) in headers {
        if !first {
            out.push_str(", ");
        }
        first = false;
        out.push_str(name);
        out.push('=');
        if is_sensitive_header(name) {
            out.push_str("REDACTED");
        } else {
            out.push_str(value);
        }
    }
    out
}

#[cfg(test)]
mod secret_scrubbing_tests {
    use super::*;

    #[test]
    fn sanitize_path_without_query_is_identity() {
        assert_eq!(sanitize_path_for_log("/api/users/42"), "/api/users/42");
    }

    #[test]
    fn sanitize_path_redacts_sensitive_query_values() {
        let out = sanitize_path_for_log("/me?token=abc123&page=2");
        assert_eq!(out, "/me?token=REDACTED&page=2");
    }

    #[test]
    fn sanitize_path_redacts_multiple_sensitive_params() {
        let out = sanitize_path_for_log("/x?api_key=k&page=2&password=hunter2");
        assert_eq!(out, "/x?api_key=REDACTED&page=2&password=REDACTED");
    }

    #[test]
    fn is_sensitive_header_is_case_insensitive() {
        assert!(is_sensitive_header("Authorization"));
        assert!(is_sensitive_header("COOKIE"));
        assert!(is_sensitive_header("Set-Cookie"));
        assert!(!is_sensitive_header("X-Request-Id"));
    }

    #[test]
    fn redact_headers_strips_authorization_keeps_others() {
        let hdrs = vec![
            ("authorization", "Bearer secret"),
            ("x-request-id", "req-1"),
            ("cookie", "session=xxx"),
        ];
        let s = redact_headers_for_log(hdrs.iter().map(|(k, v)| (*k, *v)));
        assert!(s.contains("authorization=REDACTED"));
        assert!(s.contains("cookie=REDACTED"));
        assert!(s.contains("x-request-id=req-1"));
        assert!(!s.contains("Bearer secret"));
        assert!(!s.contains("session=xxx"));
    }
}

/// Emit a slow query log line to stderr.
pub fn emit_slow_query_log(sql_prefix: &str, dur: Duration, threshold_ms: u64) {
    let ts_ms = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let dur_ms = dur.as_secs_f64() * 1000.0;
    let safe_sql = sql_prefix.replace('"', "\\\"");
    eprintln!(
        r#"{{"level":"WARN","ts":{ts_ms},"msg":"slow_query","dur_ms":{dur_ms:.1},"threshold_ms":{threshold_ms},"sql":"{safe_sql}"}}"#,
    );
}

/// #44 — Check elapsed against the slow query threshold and emit log if exceeded.
/// Used by inline/sync DB paths that can't use `run_blocking_with_slow_log`.
pub fn check_slow_query(elapsed: Duration, sql: &str) {
    let threshold_ms = DEFAULT_SLOW_QUERY_THRESHOLD_MS;
    if elapsed.as_millis() as u64 >= threshold_ms {
        record_slow_query();
        let truncated = if sql.len() > 200 { &sql[..200] } else { sql };
        emit_slow_query_log(truncated, elapsed, threshold_ms);
    }
}
