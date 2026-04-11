pub mod core;
pub mod db;
pub mod file;
pub mod http_client;
pub mod json;
pub mod math;
pub mod orm;
pub mod socket;
pub mod sys;
pub mod time;

use super::value::Value;

/// Dispatch a builtin call by name. Returns `None` if the name is not a builtin.
pub async fn call_builtin(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    // ── Middleware v2 builtins ───────────────────────────────────────────
    // next() — middleware continuation. MVP: returns null (sequential execution).
    // The real continuation semantics are handled by the server runtime.
    if name == "next" {
        return Some(Ok(Value::null()));
    }
    // reject(status, body) — provider rejection. Returns a Response value
    // with the given status and body, signalling that the request should be
    // rejected before reaching the route handler.
    if name == "reject" {
        let status = args
            .first()
            .and_then(|v| v.as_number())
            .map(|n| n as u16)
            .unwrap_or(403);
        let body_str = args
            .get(1)
            .map(|v| v.stringify())
            .unwrap_or_else(|| "Forbidden".to_string());
        let resp = crate::runtime::value::Response {
            status,
            body: body_str,
            content_type: "application/json".to_owned(),
            redirect_location: None,
        };
        return Some(Ok(Value::response(resp)));
    }

    // sleep() is async so it's handled here before the sync core::call.
    if name == "sleep" {
        if let Some(n) = args.first().and_then(|v| v.as_number()) {
            if n.is_finite() && n >= 0.0 {
                let ms = n as u64;
                if tokio::runtime::Handle::try_current().is_ok() {
                    tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                } else {
                    std::thread::sleep(std::time::Duration::from_millis(ms));
                }
                return Some(Ok(Value::null()));
            }
            return Some(Err("sleep() expects non-negative finite number".into()));
        }
        return Some(Err("sleep() expects number".into()));
    }

    // Try each category in order; first match wins.
    if let result @ Some(_) = core::call(name, args) {
        return result;
    }
    if let result @ Some(_) = sys::call(name, args) {
        return result;
    }
    if name.starts_with("__math_") {
        return math::call(name, args);
    }
    if name.starts_with("__socket_") {
        return socket::call(name, args);
    }

    if name.starts_with("__sqlite_") {
        return db::sqlite::call(name, args).await;
    }

    if name.starts_with("__pg_") {
        return db::postgres::call(name, args).await;
    }

    if name.starts_with("__orm_") {
        return orm::call(name, args).await;
    }

    if name.starts_with("__time_") {
        return time::call(name, args);
    }
    if name.starts_with("__file_") {
        return file::call(name, args);
    }
    None
}

/// Returns `true` if `name` is recognised as a builtin (used by the resolver).
pub fn is_builtin(name: &str) -> bool {
    matches!(
        name,
        "text"
            | "json"
            | "clock"
            | "print"
            | "dprint"
            | "range"
            | "to_number"
            | "take"
            | "map"
            | "filter"
            | "collect"
            | "reduce"
            | "exists"
            | "last"
            | "sum"
            | "count"
            | "each"
            | "sort"
            | "sleep"
            | "raw"
            | "redirect"
            | "memory_usage"
            | "gc"
            | "gc_count"
            | "cpu_times"
            | "cpu_usage"
            | "next"
            | "reject"
    ) || name.starts_with("__math_")
        || name.starts_with("__socket_")
        || name.starts_with("__sqlite_")
        || name.starts_with("__pg_")
        || name.starts_with("__orm_")
        || name.starts_with("__time_")
        || name.starts_with("__file_")
}

/// Builtins that must never be used as variable names (assignment targets).
/// Pipeline builtins like `sum`, `count`, `map`, `filter` are not included
/// because they share names with common user variables.
pub fn is_reserved_builtin(name: &str) -> bool {
    matches!(
        name,
        "text"
            | "json"
            | "clock"
            | "print"
            | "dprint"
            | "range"
            | "to_number"
            | "sleep"
            | "raw"
            | "redirect"
            | "memory_usage"
    )
}
