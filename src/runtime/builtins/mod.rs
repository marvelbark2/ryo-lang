pub mod core;
pub mod db;
pub mod json;
pub mod math;
pub mod socket;
pub mod time;

use super::value::Value;

/// Dispatch a builtin call by name. Returns `None` if the name is not a builtin.
pub async fn call_builtin(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    // Try each category in order; first match wins.
    if let result @ Some(_) = core::call(name, args) {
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

    if name.starts_with("__time_") {
        return time::call(name, args);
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
            | "sum"
            | "count"
            | "each"
            | "sleep"
            | "raw"
    ) || name.starts_with("__math_")
        || name.starts_with("__socket_")
        || name.starts_with("__sqlite_")
        || name.starts_with("__time_")
}

/// Builtins that must never be used as variable names (assignment targets).
/// Pipeline builtins like `sum`, `count`, `map`, `filter` are not included
/// because they share names with common user variables.
pub fn is_reserved_builtin(name: &str) -> bool {
    matches!(
        name,
        "text" | "json" | "clock" | "print" | "dprint" | "range" | "to_number" | "sleep" | "raw"
    )
}
