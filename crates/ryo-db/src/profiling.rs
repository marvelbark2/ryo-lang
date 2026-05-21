//! Per-call Postgres profiling timers.
//!
//! Enabled only when the `profiling` crate feature is active. Zero overhead
//! when disabled — every call site is wrapped in `#[cfg(feature = "profiling")]`.
//!
//! # Sub-phases
//! | phase    | what it measures |
//! |----------|------------------|
//! | stmt     | `get_stmt_prepared` / `get_worker_prepared` — TLS cache lookup or network PREPARE |
//! | encode   | `extract_params*` + `params_as_refs` — CPU-only parameter marshalling |
//! | pg       | `client.query_opt` / `client.query` / `client.execute` — wire-protocol I/O |
//! | decode   | `row_to_map` calls — `tokio_postgres::Row` → Ryo `Value::map` |
//!
//! # Output format
//! ```text
//! [PROF-DB] worker=ryo-worker-0     call=pg_get    stmt=  1µs  encode=  0ns  pg=  1ms  decode=  1µs
//! [PROF-DB] worker=ryo-worker-0     call=pg_one    stmt=  0ns  encode=  0ns  pg=801µs  decode=  0ns
//! ```

const NS_PER_US: u64 = 1_000;
const NS_PER_MS: u64 = 1_000_000;
const NS_PER_S: u64 = 1_000_000_000;

#[inline]
fn format_duration_ns(ns: u64) -> String {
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

/// Inline timing accumulator for a single Postgres call.
///
/// Instantiate at the top of a DB function with [`DbCallTimer::new`], call each
/// `mark_*` method immediately after the corresponding sub-phase completes, then
/// call [`DbCallTimer::emit`] just before returning.
pub struct DbCallTimer {
    call: &'static str,
    t_last: std::time::Instant,
    pub stmt_ns: u64,
    pub encode_ns: u64,
    pub pg_ns: u64,
    pub decode_ns: u64,
}

impl DbCallTimer {
    /// Create a new timer. `call` is the function label shown in `[PROF-DB]` output.
    #[inline(always)]
    pub fn new(call: &'static str) -> Self {
        DbCallTimer {
            call,
            t_last: std::time::Instant::now(),
            stmt_ns: 0,
            encode_ns: 0,
            pg_ns: 0,
            decode_ns: 0,
        }
    }

    /// Record time elapsed since the last mark (or `new`) as the stmt-lookup phase.
    #[inline(always)]
    pub fn mark_stmt(&mut self) {
        let now = std::time::Instant::now();
        self.stmt_ns = now.duration_since(self.t_last).as_nanos() as u64;
        self.t_last = now;
    }

    /// Record time elapsed since the last mark as the param-encode phase.
    #[inline(always)]
    pub fn mark_encode(&mut self) {
        let now = std::time::Instant::now();
        self.encode_ns = now.duration_since(self.t_last).as_nanos() as u64;
        self.t_last = now;
    }

    /// Record time elapsed since the last mark as the Postgres roundtrip phase.
    #[inline(always)]
    pub fn mark_pg(&mut self) {
        let now = std::time::Instant::now();
        self.pg_ns = now.duration_since(self.t_last).as_nanos() as u64;
        self.t_last = now;
    }

    /// Record time elapsed since the last mark as the row-decode phase.
    #[inline(always)]
    pub fn mark_decode(&mut self) {
        let now = std::time::Instant::now();
        self.decode_ns = now.duration_since(self.t_last).as_nanos() as u64;
    }

    /// Emit a `[PROF-DB]` line to stderr with all accumulated sub-phase times.
    #[inline(always)]
    pub fn emit(&self) {
        let thread = std::thread::current();
        let worker = thread.name().unwrap_or("unknown");
        eprintln!(
            "[PROF-DB] worker={worker:<16} call={:<8}  stmt={:>5}  encode={:>5}  pg={:>5}  decode={:>5}",
            self.call,
            format_duration_ns(self.stmt_ns),
            format_duration_ns(self.encode_ns),
            format_duration_ns(self.pg_ns),
            format_duration_ns(self.decode_ns),
        );
    }
}
