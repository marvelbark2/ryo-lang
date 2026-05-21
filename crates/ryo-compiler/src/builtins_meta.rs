const BUILTIN_NAMES: &[&str] = &[
    "clock",
    "print",
    "dprint",
    "text",
    "redirect",
    "json",
    "to_number",
    "range",
    "raw",
    "gc",
    "gc_count",
    "next",
    "reject",
    "sleep",
    "cpu_times",
    "cpu_usage",
    "memory_usage",
    "take",
    "map",
    "filter",
    "collect",
    "reduce",
    "exists",
    "last",
    "group_by",
    "sum",
    "count",
    "each",
    "async",
    "sort",
    "bytes",
    "env",
    "secret",
    "migrate",
    "drop",
];

const RESERVED_BUILTIN_NAMES: &[&str] = &[
    "clock",
    "print",
    "dprint",
    "text",
    "redirect",
    "json",
    "to_number",
    "range",
    "raw",
    "sleep",
    "memory_usage",
    "bytes",
    "migrate",
    "drop",
];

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

const MUTATING_METHODS: &[&str] = &["push", "set", "clear", "insert", "remove"];

pub fn is_builtin(name: &str) -> bool {
    BUILTIN_NAMES.contains(&name) || PREFIXED_BUILTINS.iter().any(|p| name.starts_with(p))
}

pub fn is_reserved_builtin(name: &str) -> bool {
    RESERVED_BUILTIN_NAMES.contains(&name)
}

pub fn is_any_mutating(name: &str) -> bool {
    MUTATING_METHODS.contains(&name)
}
