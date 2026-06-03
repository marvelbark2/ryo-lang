//! # Admin HTTP Server — items #37, #40, #41, #42
//!
//! A lightweight single-threaded Hyper HTTP server that listens on a
//! separate admin port (default **9090**).  It serves:
//!
//! | Path       | Description                                                |
//! |------------|------------------------------------------------------------|
//! | `/metrics` | Prometheus text format for all global metrics (#37, #38–#43, #45) |
//! | `/healthz` | Liveness probe — always 200 `{"status":"ok"}` (#40)       |
//! | `/readyz`  | Readiness probe — 503 during shutdown drain (#41)          |
//! | `/runtime` | JSON dump of runtime metrics (#42)                        |
//!
//! The server is spawned as a detached tokio task from `serve()`.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::sync::{Mutex, OnceLock};

use bytes::Bytes;
use http_body_util::Full;
use hyper::{Request, Response, StatusCode, body::Incoming, service::service_fn};
use hyper_util::rt::TokioIo;
use tokio::net::TcpListener;

use ryo_runtime::metrics;

type AdminBody = Full<Bytes>;

static CONFIG_SNAPSHOT: OnceLock<Mutex<Option<String>>> = OnceLock::new();

fn config_snapshot() -> &'static Mutex<Option<String>> {
    CONFIG_SNAPSHOT.get_or_init(|| Mutex::new(None))
}

pub fn set_config_snapshot(snapshot: String) {
    let mut slot = config_snapshot().lock().unwrap();
    *slot = Some(snapshot);
}

fn text(status: StatusCode, body: impl Into<Bytes>) -> Response<AdminBody> {
    Response::builder()
        .status(status)
        .header("content-type", "text/plain; charset=utf-8")
        .body(Full::new(body.into()))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

fn json(status: StatusCode, body: impl Into<Bytes>) -> Response<AdminBody> {
    Response::builder()
        .status(status)
        .header("content-type", "application/json; charset=utf-8")
        .header("cache-control", "no-store")
        .body(Full::new(body.into()))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

fn prometheus(body: String) -> Response<AdminBody> {
    Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/plain; version=0.0.4; charset=utf-8")
        .header("cache-control", "no-store")
        .body(Full::new(Bytes::from(body)))
        .unwrap_or_else(|_| Response::new(Full::new(Bytes::new())))
}

async fn handle_admin(_req: Request<Incoming>) -> Result<Response<AdminBody>, Infallible> {
    let path = _req.uri().path();

    let resp = match path {
        // ── Prometheus metrics (#37, #38–#43, #45) ─────────────────
        "/metrics" => {
            let (gc_cols, gc_freed, _) = ryo_value::gc::global_stats();
            let mut body = metrics::prometheus_text();
            body.push_str(&format!(
                "\n\
                 # HELP ryo_gc_collections_total Non-empty GC passes (minor + major) since start\n\
                 # TYPE ryo_gc_collections_total counter\n\
                 ryo_gc_collections_total {gc_cols}\n\
                 \n\
                 # HELP ryo_gc_objects_collected_total Cycle objects freed by the GC since start\n\
                 # TYPE ryo_gc_objects_collected_total counter\n\
                 ryo_gc_objects_collected_total {gc_freed}\n"
            ));
            prometheus(body)
        }

        // ── Liveness (#40) — always 200 ────────────────────────────
        "/healthz" => {
            let up = metrics::uptime_seconds();
            json(
                StatusCode::OK,
                format!(r#"{{"status":"ok","uptime_s":{up}}}"#),
            )
        }

        // ── Readiness (#41) — 503 while shutting down ───────────────
        "/readyz" => {
            if metrics::is_shutting_down() {
                json(
                    StatusCode::SERVICE_UNAVAILABLE,
                    r#"{"ready":false,"reason":"shutting_down"}"#,
                )
            } else {
                json(StatusCode::OK, r#"{"ready":true}"#)
            }
        }

        // ── Runtime metrics (#42) ───────────────────────────────────
        "/runtime" => {
            let up = metrics::uptime_seconds();
            let req = metrics::requests_total();
            let err = metrics::errors_total();
            let dur = metrics::request_duration_us_total();
            let pan = metrics::panics_total();
            let pool_active = metrics::db_pool_active();
            let pool_idle = metrics::db_pool_idle();
            let pool_waits = metrics::db_pool_waits_total();
            let pool_errors = metrics::db_pool_errors_total();
            let slow_q = metrics::slow_queries_total();

            // Memory: use RSS via /proc/self/status on Linux or getrusage on macOS
            let rss_kb = resident_set_kb();
            let gc = ryo_value::gc::detailed_stats();

            json(
                StatusCode::OK,
                format!(
                    r#"{{"uptime_s":{up},"requests_total":{req},"errors_total":{err},"request_duration_us_total":{dur},"panics_total":{pan},"db_pool_active":{pool_active},"db_pool_idle":{pool_idle},"db_pool_waits_total":{pool_waits},"db_pool_errors_total":{pool_errors},"slow_queries_total":{slow_q},"rss_kb":{rss_kb},"gc_probes_total":{probes},"gc_collections_total":{cols},"gc_minor_runs_total":{minor},"gc_major_runs_total":{major},"gc_objects_collected_total":{freed},"gc_registered_total":{registered},"gc_cycle_us_total":{cycle_us},"gc_tracked_containers":{tracked},"gc_threshold":{threshold}}}"#,
                    probes = gc.probes_total,
                    cols = gc.collections_total,
                    minor = gc.minor_runs_total,
                    major = gc.major_runs_total,
                    freed = gc.objects_collected_total,
                    registered = gc.registered_total,
                    cycle_us = gc.cycle_us_total,
                    tracked = gc.tracked_containers,
                    threshold = gc.threshold,
                ),
            )
        }

        "/config" | "/__/config" => {
            let snapshot = config_snapshot().lock().unwrap().clone();
            match snapshot {
                Some(body) => json(StatusCode::OK, body),
                None => json(
                    StatusCode::SERVICE_UNAVAILABLE,
                    r#"{"error":"server config snapshot unavailable"}"#,
                ),
            }
        }

        _ => text(StatusCode::NOT_FOUND, "not found"),
    };

    Ok(resp)
}

/// Start the admin HTTP server on the given port.  Spawned as a detached
/// tokio task — the main server does not wait for it.
pub fn start(port: u16, verbose: bool) {
    tokio::spawn(async move {
        let addr = SocketAddr::from(([0, 0, 0, 0], port));
        let listener = match TcpListener::bind(addr).await {
            Ok(l) => l,
            Err(e) => {
                eprintln!("[admin] Failed to bind admin port {port}: {e}");
                return;
            }
        };
        if verbose {
            eprintln!(
                "[admin] Admin server listening on http://0.0.0.0:{port}  (/healthz /readyz /metrics /runtime /config)"
            );
        }

        loop {
            let Ok((stream, _peer)) = listener.accept().await else {
                continue;
            };
            let io = TokioIo::new(stream);
            tokio::spawn(async move {
                let svc = service_fn(handle_admin);
                let _ = hyper::server::conn::http1::Builder::new()
                    .serve_connection(io, svc)
                    .await;
            });
        }
    });
}

// ── Memory: resident set size ──────────────────────────────────

fn resident_set_kb() -> u64 {
    #[cfg(target_os = "linux")]
    {
        // /proc/self/status has `VmRSS: <n> kB`
        if let Ok(s) = std::fs::read_to_string("/proc/self/status") {
            for line in s.lines() {
                if line.starts_with("VmRSS:") {
                    return line
                        .split_whitespace()
                        .nth(1)
                        .and_then(|n| n.parse().ok())
                        .unwrap_or(0);
                }
            }
        }
        0
    }

    #[cfg(target_os = "macos")]
    {
        unsafe {
            let mut info: libc::rusage = std::mem::zeroed();
            if libc::getrusage(libc::RUSAGE_SELF, &mut info) == 0 {
                // ru_maxrss is bytes on macOS
                return (info.ru_maxrss as u64) / 1024;
            }
        }
        0
    }

    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    {
        0
    }
}
