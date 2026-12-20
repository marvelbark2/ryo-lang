// Subjective design lints accepted project-wide: some builtins take many
// parameters, and a few boxed-closure/handle types are irreducibly complex —
// factoring them out adds indirection without improving clarity.
#![allow(clippy::too_many_arguments, clippy::type_complexity)]

pub mod bytes;
pub mod core;
pub mod crypto;
pub mod encoding;
pub mod file;
pub mod hash;
pub mod json;
pub mod math;
pub mod migrate;
pub mod secrets;
pub mod socket;
pub mod sys;
pub mod telemetry;
pub mod time;

pub use ryo_mail as mail;

use ryo_value::value::Value;
use std::cell::RefCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

thread_local! {
    static CANCEL_FLAG: RefCell<Option<Arc<AtomicBool>>> = const { RefCell::new(None) };
}

pub struct CancelScope {
    previous: Option<Arc<AtomicBool>>,
    noop: bool,
}

pub fn enter_cancel_scope(flag: Option<Arc<AtomicBool>>) -> CancelScope {
    // Fast path: if the incoming flag is None and TLS is already None, no state
    // change is needed — skip all TLS operations entirely (saves ~4 TLS ops per call).
    if flag.is_none() && CANCEL_FLAG.with(|cell| cell.borrow().is_none()) {
        return CancelScope {
            previous: None,
            noop: true,
        };
    }
    let previous = CANCEL_FLAG.with(|cell| cell.replace(flag));
    CancelScope {
        previous,
        noop: false,
    }
}

impl Drop for CancelScope {
    fn drop(&mut self) {
        if !self.noop {
            CANCEL_FLAG.with(|cell| {
                cell.replace(self.previous.take());
            });
        }
    }
}

#[inline]
pub fn is_cancelled() -> bool {
    CANCEL_FLAG.with(|cell| {
        cell.borrow()
            .as_ref()
            .is_some_and(|flag| flag.load(Ordering::Relaxed))
    })
}

// ─── Builtin Registry ───────────────────────────────────────────────────────
//
// Single source of truth for every builtin function in Ryo.
//
// Each variant carries metadata: name, arity, doc, signature, return type,
// and whether it is reserved (cannot be used as a variable name).
//
// Consumers:
//   - builtins/mod.rs  → dispatch + is_builtin / is_reserved_builtin
//   - builtins/core.rs → sync execution
//   - builtins/sys.rs  → system calls
//   - lsp/server.rs    → completions, hover, signatures, type inference
//
// To add a new builtin:
//   1. Add a variant below with ALL metadata fields.
//   2. Add the execution arm in the appropriate module (core.rs, sys.rs, etc.).
//   That's it — resolver + LSP pick it up automatically.
// ─────────────────────────────────────────────────────────────────────────────

macro_rules! define_builtins {
    (
        $(#[$enum_meta:meta])*
        $Enum:ident {
            $(
                $Variant:ident => {
                    name: $name:expr,
                    arity: ($min:expr, $max:expr),
                    reserved: $reserved:expr,
                    doc: $doc:expr,
                    sig: $sig:expr,
                    ret: $ret:expr $(,)?
                }
            ),+ $(,)?
        }
    ) => {
        $(#[$enum_meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $Enum {
            $( $Variant, )+
        }

        impl $Enum {
            /// Every variant, in declaration order.
            pub const ALL: &[Self] = &[ $( Self::$Variant, )+ ];

            /// Parse a builtin name string into the enum.
            pub fn from_name(s: &str) -> Option<Self> {
                match s {
                    $( $name => Some(Self::$Variant), )+
                    _ => None,
                }
            }

            /// The builtin name as it appears in Ryo source code.
            pub fn name(self) -> &'static str {
                match self {
                    $( Self::$Variant => $name, )+
                }
            }

            /// (min_args, max_args). Equal values mean exact arity.
            pub fn arity(self) -> (usize, usize) {
                match self {
                    $( Self::$Variant => ($min, $max), )+
                }
            }

            /// Whether this builtin is reserved (cannot be used as variable name).
            pub fn is_reserved(self) -> bool {
                match self {
                    $( Self::$Variant => $reserved, )+
                }
            }

            /// Short description for LSP completions / hover.
            pub fn doc(self) -> &'static str {
                match self {
                    $( Self::$Variant => $doc, )+
                }
            }

            /// Human-readable signature for LSP signature help.
            pub fn signature(self) -> &'static str {
                match self {
                    $( Self::$Variant => $sig, )+
                }
            }

            /// Return type hint for LSP type inference.
            pub fn return_type(self) -> &'static str {
                match self {
                    $( Self::$Variant => $ret, )+
                }
            }
        }
    };
}

define_builtins! {
    /// All builtin functions in Ryo.
    Builtin {
        // ── Core (sync — dispatched in core.rs) ─────────────────────────
        Clock => {
            name: "clock",
            arity: (0, 0),
            reserved: true,
            doc: "**clock**() — Current timestamp in seconds.",
            sig: "clock()",
            ret: "number",
        },
        Print => {
            name: "print",
            arity: (1, 255),
            reserved: true,
            doc: "**print**(value) — Print to stdout.",
            sig: "print(value)",
            ret: "null",
        },
        Dprint => {
            name: "dprint",
            arity: (1, 255),
            reserved: true,
            doc: "**dprint**(value) — Debug print with type info.",
            sig: "dprint(value)",
            ret: "null",
        },
        Text => {
            name: "text",
            arity: (1, 2),
            reserved: true,
            doc: "**text**(str, status?) — Return plain text HTTP response.",
            sig: "text(str, status?)",
            ret: "Response",
        },
        Redirect => {
            name: "redirect",
            arity: (1, 2),
            reserved: true,
            doc: "**redirect**(url, status?) — HTTP redirect response.",
            sig: "redirect(url, status?)",
            ret: "Response",
        },
        Json => {
            name: "json",
            arity: (1, 2),
            reserved: true,
            doc: "**json**(data, status?) — Return JSON HTTP response.",
            sig: "json(data, status?)",
            ret: "Response",
        },
        ToNumber => {
            name: "to_number",
            arity: (1, 1),
            reserved: true,
            doc: "**to_number**(str) — Parse string to number.",
            sig: "to_number(str)",
            ret: "number",
        },
        Range => {
            name: "range",
            arity: (1, 3),
            reserved: true,
            doc: "**range**(start, end, step?) — Integer sequence [start, end).",
            sig: "range(start, end, step?)",
            ret: "array",
        },
        Raw => {
            name: "raw",
            arity: (1, 1),
            reserved: true,
            doc: "**raw**(str) — Return raw HTML response.",
            sig: "raw(str)",
            ret: "html",
        },
        Gc => {
            name: "gc",
            arity: (0, 0),
            reserved: false,
            doc: "**gc**() — Run cycle collector, returns freed count.",
            sig: "gc()",
            ret: "number",
        },
        GcCount => {
            name: "gc_count",
            arity: (0, 0),
            reserved: false,
            doc: "**gc_count**() — Number of tracked GC containers.",
            sig: "gc_count()",
            ret: "number",
        },

        // ── Async (dispatched in mod.rs) ────────────────────────────────
        Next => {
            name: "next",
            arity: (0, 0),
            reserved: false,
            doc: "**next**() — Middleware continuation.",
            sig: "next()",
            ret: "null",
        },
        Reject => {
            name: "reject",
            arity: (1, 2),
            reserved: false,
            doc: "**reject**(status, message?) — Provider rejection response.",
            sig: "reject(status, message?)",
            ret: "Response",
        },
        Sleep => {
            name: "sleep",
            arity: (1, 1),
            reserved: true,
            doc: "**sleep**(ms) — Pause execution.",
            sig: "sleep(ms)",
            ret: "null",
        },

        // ── System (dispatched in sys.rs) ───────────────────────────────
        CpuTimes => {
            name: "cpu_times",
            arity: (0, 0),
            reserved: false,
            doc: "**cpu_times**() — Per-core CPU tick counters.",
            sig: "cpu_times()",
            ret: "array",
        },
        CpuUsage => {
            name: "cpu_usage",
            arity: (0, 0),
            reserved: false,
            doc: "**cpu_usage**() — Per-core CPU usage percentage.",
            sig: "cpu_usage()",
            ret: "array",
        },
        MemoryUsage => {
            name: "memory_usage",
            arity: (0, 0),
            reserved: true,
            doc: "**memory_usage**() — Process memory usage.",
            sig: "memory_usage()",
            ret: "map",
        },

        // ── Pipeline builtins (recognised by resolver, dispatched by
        //    the pipeline engine — not through call_builtin) ─────────────
        Take => {
            name: "take",
            arity: (1, 1),
            reserved: false,
            doc: "**take**(n) — Take first n elements.",
            sig: "take(n)",
            ret: "array",
        },
        Map => {
            name: "map",
            arity: (1, 1),
            reserved: false,
            doc: "**map**(fn) — Transform each element.",
            sig: "map(fn)",
            ret: "array",
        },
        Filter => {
            name: "filter",
            arity: (1, 1),
            reserved: false,
            doc: "**filter**(fn) — Keep matching elements.",
            sig: "filter(fn)",
            ret: "array",
        },
        Collect => {
            name: "collect",
            arity: (0, 0),
            reserved: false,
            doc: "**collect**() — Materialize stream into array.",
            sig: "collect()",
            ret: "array",
        },
        Reduce => {
            name: "reduce",
            arity: (2, 2),
            reserved: false,
            doc: "**reduce**(init, fn) — Fold into single value.",
            sig: "reduce(init, fn)",
            ret: "any",
        },
        Exists => {
            name: "exists",
            arity: (1, 1),
            reserved: false,
            doc: "**exists**(fn) — Check if any element matches.",
            sig: "exists(fn)",
            ret: "bool",
        },
        Last => {
            name: "last",
            arity: (0, 0),
            reserved: false,
            doc: "**last**() — Last element.",
            sig: "last()",
            ret: "any",
        },
        Sum => {
            name: "sum",
            arity: (0, 0),
            reserved: false,
            doc: "**sum**() — Sum numeric elements.",
            sig: "sum()",
            ret: "number",
        },
        Count => {
            name: "count",
            arity: (0, 0),
            reserved: false,
            doc: "**count**() — Count elements.",
            sig: "count()",
            ret: "number",
        },
        Each => {
            name: "each",
            arity: (1, 1),
            reserved: false,
            doc: "**each**(fn) — Execute for each element.",
            sig: "each(fn)",
            ret: "null",
        },
        Async => {
            name: "async",
            arity: (1, 2),
            reserved: false,
            doc: "**async**(fn, limit?) — Concurrently transform list, stream, or lazy stream elements.",
            sig: "async(fn, limit?)",
            ret: "array",
        },
        Sort => {
            name: "sort",
            arity: (0, 0),
            reserved: false,
            doc: "**sort**() — Sort array.",
            sig: "sort()",
            ret: "array",
        },
        Bytes => {
            name: "bytes",
            arity: (1, 1),
            reserved: true,
            doc: "**bytes**(value) — Convert str, list, number, or bytes to a bytes value. str → UTF-8; list → byte values 0–255; number → zero-filled buffer of that length; bytes → identity copy.",
            sig: "bytes(value)",
            ret: "bytes",
        },

        // ── Config helpers (allowed inside `config {}` blocks) ──────────
        Env => {
            name: "env",
            arity: (1, 2),
            reserved: false,
            doc: "**env**(key, fallback?) — Read an environment variable. Returns the fallback (or null) if unset.",
            sig: "env(key, fallback?)",
            ret: "str | null",
        },
        Secret => {
            name: "secret",
            arity: (1, 1),
            reserved: false,
            doc: "**secret**(key) — Resolve a secret via a three-tier lookup: (1) `<KEY>` env var, (2) `<KEY>_FILE` env var → file, (3) `<KEY>_ENC` env var → decrypt with `RYO_MASTER_KEY`. Returns null when the key is absent in all sources. Prefer over `env()` for sensitive values.",
            sig: "secret(key)",
            ret: "str | null",
        },
        Migrate => {
            name: "migrate",
            arity: (1, 2),
            reserved: true,
            doc: "**migrate**(database, dir?) — Run pending SQL migrations from `dir` (default `./migrations`) against the given `database` config service. SQLite + Postgres supported; MySQL pending.",
            sig: "migrate(database, dir?)",
            ret: "null",
        },

        Drop => {
            name: "drop",
            arity: (1, 1),
            reserved: true,
            doc: "**drop**(resource) — Drop a resource, e.g. database connection or WebSocket room.",
            sig: "drop(resource)",
            ret: "null",
        },
    }
}

// ─── Prefix routing (dynamic sub-module dispatch) ───────────────────────────

/// Known `__prefix_` patterns that route to sub-modules.
const PREFIXED_BUILTINS: &[&str] = &[
    "__bytes_",
    "__math_",
    "__socket_",
    "__sqlite_",
    "__pg_",
    "__mysql_",
    "__orm_",
    "__time_",
    "__file_",
    "__telemetry_",
    "__encoding_",
    "__crypto_",
    "__hash_",
    "__mail_",
];

/// Returns `true` if `name` matches a `__prefix_*` builtin pattern.
fn is_prefixed_builtin(name: &str) -> bool {
    PREFIXED_BUILTINS.iter().any(|p| name.starts_with(p))
}

// ─── Public API ─────────────────────────────────────────────────────────────

/// Dispatch a **synchronous** builtin call by name.
///
/// Only covers the pure/sync subset of builtins (Range, Json, Math, etc.).
/// Returns `None` if the name is not a known sync builtin.
///
/// This is a plain (non-async) function, so calling it from an async context
/// does NOT embed a large async state machine in the caller's future.
#[inline]
pub fn call_builtin_sync(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    let b = Builtin::from_name(name)?;
    core::call(b, args)
}

/// Dispatch a builtin call by name. Returns `None` if the name is not a builtin.
pub async fn call_builtin(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    // Try named builtins first.
    if let Some(b) = Builtin::from_name(name) {
        return match b {
            // ── Async builtins ──────────────────────────────────────────
            Builtin::Next => Some(Ok(Value::null())),
            Builtin::Reject => {
                let status = args
                    .first()
                    .and_then(|v| v.as_number())
                    .map(|n| n as u16)
                    .unwrap_or(403);
                let body_str = args
                    .get(1)
                    .map(|v| v.stringify())
                    .unwrap_or_else(|| "Forbidden".to_string());
                let resp = ryo_value::value::Response {
                    status,
                    body: body_str,
                    content_type: std::borrow::Cow::Borrowed("application/json"),
                    redirect_location: None,
                };
                Some(Ok(Value::response(resp)))
            }
            Builtin::Sleep => {
                // Accept Duration value (preferred) or plain number (milliseconds, backward compat).
                if let Some(nanos) = args.first().and_then(|v| v.as_duration_nanos()) {
                    let ms = (nanos.max(0) as u64) / 1_000_000;
                    if tokio::runtime::Handle::try_current().is_ok() {
                        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
                    } else {
                        std::thread::sleep(std::time::Duration::from_millis(ms));
                    }
                    return Some(Ok(Value::null()));
                }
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
                Some(Err(
                    "sleep() expects a duration (e.g. 5s) or number (ms)".into()
                ))
            }

            // ── Sync core builtins ──────────────────────────────────────
            Builtin::Clock
            | Builtin::Print
            | Builtin::Dprint
            | Builtin::Text
            | Builtin::Redirect
            | Builtin::Json
            | Builtin::ToNumber
            | Builtin::Range
            | Builtin::Raw
            | Builtin::Gc
            | Builtin::GcCount => core::call(b, args),

            // ── Bytes constructor ───────────────────────────────────────
            Builtin::Bytes => bytes::cast(args),

            // ── System builtins ─────────────────────────────────────────
            Builtin::CpuTimes | Builtin::CpuUsage => sys::call(b),

            // ── Config helpers ──────────────────────────────────────────
            Builtin::Env | Builtin::Secret => core::call(b, args),

            // ── Database migrations ─────────────────────────────────────
            Builtin::Migrate => Some(handle_migrate(args).await),

            // ── Pipeline builtins / stubs — not dispatched here ─────────
            _ => None,
        };
    }

    // ── Prefixed sub-module routing ─────────────────────────────────────
    if name.starts_with("__bytes_") {
        return bytes::call(name, args);
    }
    if name.starts_with("__math_") {
        return math::call(name, args);
    }
    if name.starts_with("__socket_") {
        return socket::call(name, args);
    }
    if name.starts_with("__sqlite_") {
        return ryo_db::sqlite::call(name, args).await;
    }
    if name.starts_with("__pg_") {
        return ryo_db::postgres::call(name, args).await;
    }
    if name.starts_with("__mysql_") {
        return ryo_db::mysql::call(name).await;
    }
    if name.starts_with("__orm_") {
        return ryo_db::orm_builtins::call(name, args).await;
    }
    if name.starts_with("__time_") {
        return time::call(name, args);
    }
    if name.starts_with("__file_") {
        return file::call(name, args);
    }
    if name.starts_with("__telemetry_") {
        return telemetry::call(name, args);
    }
    if name.starts_with("__encoding_") {
        return encoding::call(name, args);
    }
    if name.starts_with("__crypto_") {
        return crypto::call(name, args);
    }
    if name.starts_with("__hash_") {
        return hash::call(name, args);
    }
    if name.starts_with("__mail_") {
        return ryo_mail::call(name, args).await;
    }
    None
}

/// Returns `true` if `name` is recognised as a builtin (used by the resolver).
pub fn is_builtin(name: &str) -> bool {
    Builtin::from_name(name).is_some() || is_prefixed_builtin(name)
}

/// Builtins that must never be used as variable names (assignment targets).
/// Pipeline builtins like `sum`, `count`, `map`, `filter` are not included
/// because they share names with common user variables.
pub fn is_reserved_builtin(name: &str) -> bool {
    Builtin::from_name(name).is_some_and(|b| b.is_reserved())
}

// ─── migrate(database, dir?) implementation ─────────────────────────────────

/// Run pending SQL migrations against a `database` config service.
///
/// Resolves the (kind, config_name) pair from a `ConfigServiceNs` /
/// `ConfigServiceClient` resource argument, derives a connection URL from the
/// registered [`ConfigService`], then delegates to [`crate::migrate::up`].
///
/// SQLite uses a file path; Postgres uses a `postgres://` URL; MySQL is not
/// yet supported by the migration tool and returns `E-MIG-005`.
async fn handle_migrate(args: &[Value]) -> Result<Value, String> {
    let res = args.first().and_then(|v| v.as_resource()).ok_or_else(|| {
        "migrate(database, dir?) — expected a config service resource (e.g. `database`)".to_string()
    })?;

    // Resolve (kind, config_name) from either ConfigServiceNs or ConfigServiceClient.
    let (kind, config_name) = {
        let fields = res.fields.lock().unwrap();
        let kind = fields
            .get("kind")
            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
            .unwrap_or_default();
        let name = fields
            .get("config_name")
            .and_then(|v| v.as_str_val().map(|s| s.to_string()))
            .unwrap_or_else(|| "default".to_string());
        (kind, name)
    };

    if kind != "database" {
        return Err(format!(
            "E-MIG-001: migrate() expected a `database` resource but got `{kind}`"
        ));
    }

    let svc = ryo_value::config_registry::get(&kind, &config_name).ok_or_else(|| {
        format!(
            "E-MIG-002: no `database` config named '{config_name}' registered. \
             Did you forget `config database {} {{ ... }}`?",
            if config_name == "default" {
                String::new()
            } else {
                config_name.clone()
            }
        )
    })?;

    let dir: String = args
        .get(1)
        .and_then(|v| v.as_str_val().map(|s| s.to_string()))
        .unwrap_or_else(|| "./migrations".to_string());

    let driver = svc.driver().unwrap_or("sqlite").to_string();
    let url: String = match driver.as_str() {
        "sqlite" => svc
            .get_str("path")
            .or_else(|| svc.get_str("url"))
            .unwrap_or(":memory:")
            .to_string(),
        "postgres" => {
            ryo_db::postgres::build_pg_url(&svc).map_err(|e| format!("E-MIG-003: {e}"))?
        }
        "mysql" => {
            return Err(
                "E-MIG-005: migrations against driver='mysql' are not yet supported. \
                 Open an issue or run migrations manually for now."
                    .to_string(),
            );
        }
        other => {
            return Err(format!(
                "E-MIG-004: unknown database driver '{other}' for migration"
            ));
        }
    };

    // Run migrations in a blocking task so we don't tie up the async runtime
    // (the `migrate::up` path is sync and may spin up its own runtime for PG).
    let url_owned = url;
    let dir_owned = dir;
    let result = tokio::task::spawn_blocking(move || {
        crate::migrate::up(&dir_owned, Some(&url_owned), false)
    })
    .await
    .map_err(|e| format!("E-MIG-006: migrate task join error: {e}"))?;

    result.map_err(|e| format!("E-MIG-007: {e}"))?;
    Ok(Value::null())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiler_builtins_meta_in_sync() {
        for b in Builtin::ALL {
            assert!(
                ryo_compiler::builtins_meta::is_builtin(b.name()),
                "builtin '{}' not in compiler's builtins_meta BUILTIN_NAMES",
                b.name()
            );
            if b.is_reserved() {
                assert!(
                    ryo_compiler::builtins_meta::is_reserved_builtin(b.name()),
                    "reserved builtin '{}' not in compiler's RESERVED_BUILTIN_NAMES",
                    b.name()
                );
            }
        }
        for prefix in PREFIXED_BUILTINS {
            let probe = format!("{prefix}x");
            assert!(
                ryo_compiler::builtins_meta::is_builtin(&probe),
                "prefixed builtin pattern '{}' not recognised by compiler",
                prefix
            );
        }
    }

    #[test]
    fn compiler_mutating_methods_in_sync() {
        use ryo_value::method::{ListMethod, MapMethod};
        for m in ListMethod::ALL {
            if m.is_mutating() {
                assert!(
                    ryo_compiler::builtins_meta::is_any_mutating(m.name()),
                    "mutating ListMethod '{}' not in compiler's MUTATING_METHODS",
                    m.name()
                );
            }
        }
        for m in MapMethod::ALL {
            if m.is_mutating() {
                assert!(
                    ryo_compiler::builtins_meta::is_any_mutating(m.name()),
                    "mutating MapMethod '{}' not in compiler's MUTATING_METHODS",
                    m.name()
                );
            }
        }
    }
}
