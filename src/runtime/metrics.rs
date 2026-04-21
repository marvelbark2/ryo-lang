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

/// Emit a single JSON startup log line to stdout.
/// This is default-on, no configuration required.
pub fn emit_startup_log(addr: &std::net::SocketAddr, admin_port: Option<u16>, workers: usize) {
    let ts = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let pid = std::process::id();
    let admin_port = admin_port
        .map(|port| port.to_string())
        .unwrap_or_else(|| "null".to_string());
    println!(
        r#"{{"level":"INFO","ts":{ts},"msg":"server_started","addr":"{addr}","admin_port":{admin_port},"workers":{workers},"pid":{pid}}}"#,
    );
}

/// Emit a single JSON request log line to stdout (default-on, item #36).
/// Format: `{"level":"INFO","ts":<ms>,"msg":"request","method":"GET","path":"/","status":200,"dur_ms":<n>,"req_id":"<id>"}`
pub fn emit_request_log(method: &str, path: &str, status: u16, dur: Duration, req_id: &str) {
    let ts_ms = std::time::SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let dur_ms = dur.as_secs_f64() * 1000.0;
    // Sanitize path to avoid JSON injection
    let safe_path = path.replace('\\', "\\\\").replace('"', "\\\"");
    println!(
        r#"{{"level":"INFO","ts":{ts_ms},"msg":"request","method":"{method}","path":"{safe_path}","status":{status},"dur_ms":{dur_ms:.3},"req_id":"{req_id}"}}"#,
    );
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
