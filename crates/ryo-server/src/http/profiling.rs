//! Optional per-request phase timers.  Enabled by `--features profiling`.
//!
//! Timings are kept in a thread-local so each Tokio worker thread accumulates
//! its own request's data without synchronisation overhead — zero cost when
//! the feature is disabled.
//!
//! A single structured line is written to stderr at the end of each request:
//!
//! ```text
//! [PROF] worker=ryo-worker-0     GET /api/users 200 | total=  12ms  lookup=  12µs  collect=  45µs  parse=   8µs  branch=   3µs  execute=   1ms  normalize=  30µs  finalize=  36µs
//! ```
//!
//! Usage in the dispatch pipeline:
//! 1. Call [`reset`] once at the start of a request.
//! 2. Capture `std::time::Instant::now()` before each phase.
//! 3. Call the matching `record_*` function immediately after the phase.
//! 4. Call [`print_and_reset`] before returning the final response.

use std::cell::RefCell;

const NS_PER_US: u64 = 1_000;
const NS_PER_MS: u64 = 1_000_000;
const NS_PER_S: u64 = 1_000_000_000;

#[inline]
pub(crate) fn format_duration_ns(ns: u64) -> String {
    if ns < NS_PER_US {
        format!("{ns:>3}ns")
    } else if ns < NS_PER_MS {
        format!("{:>3}µs", ns / NS_PER_US)
    } else if ns < NS_PER_S {
        format!("{:>3}ms", ns / NS_PER_MS)
    } else {
        format!("{:>3}s", ns / NS_PER_S)
    }
}

/// Accumulated nanosecond durations for one HTTP request's pipeline phases.
#[derive(Default, Clone, Copy)]
pub struct PhaseTimings {
    pub route_lookup_ns: u64,
    pub body_collect_ns: u64,
    pub body_parse_ns: u64,
    pub dispatch_branch_ns: u64,
    pub execute_ns: u64,
    pub normalize_ns: u64,
    pub finalize_ns: u64,
}

thread_local! {
    static TIMINGS: RefCell<PhaseTimings> = const {
        RefCell::new(PhaseTimings {
            route_lookup_ns: 0,
            body_collect_ns: 0,
            body_parse_ns: 0,
            dispatch_branch_ns: 0,
            execute_ns: 0,
            normalize_ns: 0,
            finalize_ns: 0,
        })
    };
}

/// Reset all phase counters to zero.  Call once at the start of each request.
#[inline]
pub fn reset() {
    TIMINGS.with(|t| *t.borrow_mut() = PhaseTimings::default());
}

/// Record elapsed ns for the **route lookup** phase
/// (`router.find_for_host` → `matched_route`).
#[inline]
pub fn record_route_lookup(ns: u64) {
    TIMINGS.with(|t| t.borrow_mut().route_lookup_ns = ns);
}

/// Record elapsed ns for the **body collect** phase (async hyper I/O).
#[inline]
pub fn record_body_collect(ns: u64) {
    TIMINGS.with(|t| t.borrow_mut().body_collect_ns = ns);
}

/// Record elapsed ns for the **body parse** phase
/// (multipart detection + `parse_request_body_with_limits`).
#[inline]
pub fn record_body_parse(ns: u64) {
    TIMINGS.with(|t| t.borrow_mut().body_parse_ns = ns);
}

/// Record elapsed ns for the **dispatch branch** phase
/// (GraphQL, CSRF, static files, mail-webhook, SSE, HTML-streaming checks).
#[inline]
pub fn record_dispatch_branch(ns: u64) {
    TIMINGS.with(|t| t.borrow_mut().dispatch_branch_ns = ns);
}

/// Record elapsed ns for the **execute** phase (`execute_route_fast`).
#[inline]
pub fn record_execute(ns: u64) {
    TIMINGS.with(|t| t.borrow_mut().execute_ns = ns);
}

/// Record elapsed ns for the **normalize** phase (`normalize_value_to_http`).
#[inline]
pub fn record_normalize(ns: u64) {
    TIMINGS.with(|t| t.borrow_mut().normalize_ns = ns);
}

/// Record elapsed ns for the **finalize** phase
/// (request-ID, CORS, security headers, CSRF cookie).
#[inline]
pub fn record_finalize(ns: u64) {
    TIMINGS.with(|t| t.borrow_mut().finalize_ns = ns);
}

/// Emit a profiling line to stderr, then reset all counters.
///
/// Only prints when at least one phase was recorded (`total > 0`), so
/// prebuilt / WebSocket early-exits that bypass the main dispatch path
/// produce no output.
pub fn print_and_reset(method: &str, path: &str, status: u16) {
    TIMINGS.with(|t| {
        let t = *t.borrow();
        let total = t.route_lookup_ns
            + t.body_collect_ns
            + t.body_parse_ns
            + t.dispatch_branch_ns
            + t.execute_ns
            + t.normalize_ns
            + t.finalize_ns;
        if total == 0 {
            return;
        }
        let thread = std::thread::current();
        let worker = thread.name().unwrap_or("unknown");
        eprintln!(
            "[PROF] worker={worker:<16} {method} {path} {status} | total={:>5}  lookup={:>5}  collect={:>5}  parse={:>5}  branch={:>5}  execute={:>5}  normalize={:>5}  finalize={:>5}",
            format_duration_ns(total),
            format_duration_ns(t.route_lookup_ns),
            format_duration_ns(t.body_collect_ns),
            format_duration_ns(t.body_parse_ns),
            format_duration_ns(t.dispatch_branch_ns),
            format_duration_ns(t.execute_ns),
            format_duration_ns(t.normalize_ns),
            format_duration_ns(t.finalize_ns),
        );
    });
    reset();
}
