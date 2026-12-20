use crate::graphql::GraphqlHttpLimits;
use ryo_compiler::ast::Program;
use serde::Serialize;
use std::net::SocketAddr;

/// Maximum time to wait for in-flight requests to complete during graceful
/// shutdown.  After the accept loop stops and worker channels are dropped,
/// we wait up to this duration for workers to finish.  Workers exit as soon
/// as they have no in-flight connections (no fixed sleep).
pub const DRAIN_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

/// Worker-thread multiplier.  Defaults to 1 (one worker per CPU core) so
/// that `ryo serve` with no config behaves like bare hyper — no extra
/// threads unless the operator explicitly sets `worker_multiplier` in the
/// server block.  Raise to 4× for high-concurrency workloads (I/O-bound
/// handlers with deep connection queues).
pub const WORKER_MULTIPLIER: usize = 1;

/// In-memory per-IP rate limiter: max requests per window.
pub const RATE_LIMIT_MAX: u32 = 100_000;

/// Rate-limit sliding window duration.
pub const RATE_LIMIT_WINDOW: std::time::Duration = std::time::Duration::from_secs(60);

#[derive(Clone, Debug, Serialize)]
pub struct ServerWebSocketConfig {
    pub conn_channel_size: Option<usize>,
    pub event_channel_size: Option<usize>,
    pub graphql_init_timeout_ms: Option<u64>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ServerRateLimitConfig {
    pub enabled: bool,
    pub max_requests: u32,
    pub window_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ServerCorsConfig {
    pub enabled: bool,
    pub allow_origins: Vec<String>,
    pub allow_methods: Vec<String>,
    pub allow_headers: Vec<String>,
    pub expose_headers: Vec<String>,
    pub allow_credentials: bool,
    pub max_age_ms: u64,
}

#[derive(Clone, Debug, Serialize)]
pub struct ServerCsrfConfig {
    pub enabled: bool,
    pub cookie_name: String,
    pub header_name: String,
    pub protect_methods: Vec<String>,
    pub exempt_paths: Vec<String>,
    pub same_site: String,
    pub secure: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ServerSecurityHeadersConfig {
    pub enabled: bool,
    pub x_content_type_options: Option<String>,
    pub x_frame_options: Option<String>,
    pub referrer_policy: Option<String>,
    pub cross_origin_opener_policy: Option<String>,
    pub content_security_policy: Option<String>,
    pub permissions_policy: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ServerRequestIdConfig {
    pub enabled: bool,
    pub header_name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ServerCookieDefaults {
    pub same_site: String,
    pub secure: bool,
    pub http_only: bool,
    pub path: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ServerConfig {
    pub host: Option<String>,
    pub port: Option<u16>,
    pub worker_multiplier: usize,
    pub max_request_body_size: Option<usize>,
    pub max_json_body_size: Option<usize>,
    pub max_json_depth: Option<usize>,
    pub request_timeout_ms: Option<u64>,
    pub body_read_timeout_ms: Option<u64>,
    pub max_header_count: Option<usize>,
    pub conn_lifetime_timeout_ms: Option<u64>,
    pub max_conns_total: Option<usize>,
    /// `None` = no per-worker cap.
    pub max_conns_per_worker: Option<usize>,
    pub max_conns_per_ip: Option<usize>,
    pub rate_limit: ServerRateLimitConfig,
    pub websocket: ServerWebSocketConfig,
    pub graphql: GraphqlHttpLimits,
    pub cors: ServerCorsConfig,
    pub csrf: ServerCsrfConfig,
    pub security_headers: ServerSecurityHeadersConfig,
    pub request_id: ServerRequestIdConfig,
    pub cookies: ServerCookieDefaults,
    /// Resolved `security { }` preset (see spec/18-server-config-spec-v2.md).
    pub security_mode: String,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            host: None,
            port: None,
            worker_multiplier: WORKER_MULTIPLIER,
            // No request/body/header/connection limits by default. Operators opt in
            // via `server { config { ... } }` when they need hard caps.
            max_request_body_size: None,
            max_json_body_size: None,
            max_json_depth: None,
            request_timeout_ms: None,
            body_read_timeout_ms: None,
            max_header_count: None,
            conn_lifetime_timeout_ms: None,
            max_conns_total: None,
            max_conns_per_worker: None,
            // Disabled by default — enable via `max_conns_per_ip: 256` (or any non-zero value).
            max_conns_per_ip: None,
            rate_limit: ServerRateLimitConfig {
                // Disabled by default — enable via `rate_limit { enabled: true }`.
                enabled: false,
                max_requests: RATE_LIMIT_MAX,
                window_ms: RATE_LIMIT_WINDOW.as_millis() as u64,
            },
            websocket: ServerWebSocketConfig {
                // Per-connection outbound queue depth (messages).
                // Bounded with drop-on-full (mirrors uWebSockets' maxBackpressure
                // — slow consumers lose frames rather than stalling the sink).
                // 65536 absorbs worst-case N×N broadcast bursts (e.g. 32 conns
                // each sending 1600 msgs simultaneously to a shared room)
                // without dropping under healthy load.  Drop-tolerant chat
                // workloads can safely lower this to ~4096 to reach
                // ~50 MB peak RSS (Bun/uWebSockets-equivalent) — the per-room
                // broadcast ring already absorbs publisher bursts.
                // Set to 0 in `server.config.websocket` for unbounded
                // (lossless, memory grows with burst).
                conn_channel_size: Some(65536),
                event_channel_size: None,
                graphql_init_timeout_ms: None,
            },
            graphql: GraphqlHttpLimits::default(),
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
    pub fn request_timeout(&self) -> Option<std::time::Duration> {
        self.request_timeout_ms
            .map(std::time::Duration::from_millis)
    }

    pub fn body_read_timeout(&self) -> Option<std::time::Duration> {
        self.body_read_timeout_ms
            .map(std::time::Duration::from_millis)
    }

    pub fn conn_lifetime_timeout(&self) -> Option<std::time::Duration> {
        self.conn_lifetime_timeout_ms
            .map(std::time::Duration::from_millis)
    }

    pub fn rate_limit_window(&self) -> std::time::Duration {
        std::time::Duration::from_millis(self.rate_limit.window_ms)
    }
}

pub fn parse_duration_literal(input: &str) -> Result<u64, String> {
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

pub fn parse_byte_size_literal(input: &str) -> Result<usize, String> {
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

pub fn parse_bool_value(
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

pub fn parse_u64_value(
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

pub fn parse_u32_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<u32, String> {
    let v = parse_u64_value(value, key)?;
    u32::try_from(v).map_err(|_| format!("server config '{}' is too large", key))
}

pub fn parse_u16_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<u16, String> {
    let v = parse_u64_value(value, key)?;
    u16::try_from(v).map_err(|_| format!("server config '{}' is out of range for a port", key))
}

pub fn parse_usize_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<usize, String> {
    let v = parse_u64_value(value, key)?;
    usize::try_from(v).map_err(|_| format!("server config '{}' is too large", key))
}

pub fn parse_string_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<String, String> {
    match value {
        ryo_value::config_registry::ConfigValue::Str(v)
        | ryo_value::config_registry::ConfigValue::Secret(v) => Ok(v.clone()),
        _ => Err(format!("server config '{}' expects a string", key)),
    }
}

pub fn parse_optional_string_value(
    value: &ryo_value::config_registry::ConfigValue,
    key: &str,
) -> Result<Option<String>, String> {
    match value {
        ryo_value::config_registry::ConfigValue::Null => Ok(None),
        _ => parse_string_value(value, key).map(Some),
    }
}

pub fn parse_string_list_value(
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

pub fn parse_duration_value(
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

pub fn parse_byte_size_value(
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

pub fn canonical_same_site(value: &str, key: &str) -> Result<String, String> {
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

pub fn ensure_range<T>(key: &str, value: T, min: T, max: T) -> Result<(), String>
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

pub fn validate_server_config_shape(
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

pub fn resolve_server_config(program: &Program) -> Result<ServerConfig, String> {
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
                    let size = parse_byte_size_value(value, key)?;
                    ensure_range(key, size, 1024usize, 1024usize * 1024usize * 1024usize)?;
                    config.max_request_body_size = Some(size);
                }
                "max_header_count" => {
                    let count = parse_usize_value(value, key)?;
                    ensure_range(key, count, 8usize, 1024usize)?;
                    config.max_header_count = Some(count);
                }
                "max_json_body_size" => {
                    let size = parse_byte_size_value(value, key)?;
                    ensure_range(key, size, 1024usize, 1024usize * 1024usize * 1024usize)?;
                    config.max_json_body_size = Some(size);
                }
                "max_json_depth" => {
                    let depth = parse_usize_value(value, key)?;
                    ensure_range(key, depth, 1usize, 10_000usize)?;
                    config.max_json_depth = Some(depth);
                }
                "request_timeout" => {
                    let ms = parse_duration_value(value, key)?;
                    ensure_range(key, ms, 100u64, 600_000u64)?;
                    config.request_timeout_ms = Some(ms);
                }
                "body_read_timeout" => {
                    let ms = parse_duration_value(value, key)?;
                    ensure_range(key, ms, 100u64, 300_000u64)?;
                    config.body_read_timeout_ms = Some(ms);
                }
                "conn_lifetime_timeout" => {
                    let ms = parse_duration_value(value, key)?;
                    ensure_range(key, ms, 1_000u64, 600_000u64)?;
                    config.conn_lifetime_timeout_ms = Some(ms);
                }
                "max_conns_total" => {
                    let cap = parse_usize_value(value, key)?;
                    ensure_range(key, cap, 16usize, 1_000_000usize)?;
                    config.max_conns_total = Some(cap);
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
                "websocket" => {
                    for (key, value) in &fields {
                        match key.as_str() {
                            "conn_channel_size" => {
                                let size = parse_usize_value(value, key)?;
                                config.websocket.conn_channel_size = if size == 0 {
                                    None
                                } else {
                                    ensure_range(key, size, 1usize, 10_000_000usize)?;
                                    Some(size)
                                };
                            }
                            "event_channel_size" => {
                                let size = parse_usize_value(value, key)?;
                                config.websocket.event_channel_size = if size == 0 {
                                    None
                                } else {
                                    ensure_range(key, size, 1usize, 10_000_000usize)?;
                                    Some(size)
                                };
                            }
                            "graphql_init_timeout" => {
                                let ms = parse_duration_value(value, key)?;
                                config.websocket.graphql_init_timeout_ms = if ms == 0 {
                                    None
                                } else {
                                    ensure_range(key, ms, 100u64, 600_000u64)?;
                                    Some(ms)
                                };
                            }
                            _ => {
                                return Err(format!(
                                    "E_SERVER_CONFIG_UNKNOWN_KEY: unknown server config key 'websocket.{}'",
                                    key
                                ));
                            }
                        }
                    }
                }
                "graphql" => {
                    for (key, value) in &fields {
                        match key.as_str() {
                            "max_body_size" => {
                                let size = parse_byte_size_value(value, key)?;
                                ensure_range(key, size, 1usize, 1024usize * 1024usize * 1024usize)?;
                                config.graphql.max_body_bytes = Some(size);
                            }
                            "max_get_query_size" => {
                                let size = parse_byte_size_value(value, key)?;
                                ensure_range(key, size, 1usize, 1024usize * 1024usize * 1024usize)?;
                                config.graphql.max_get_query_bytes = Some(size);
                            }
                            "max_get_variables_size" => {
                                let size = parse_byte_size_value(value, key)?;
                                ensure_range(key, size, 1usize, 1024usize * 1024usize * 1024usize)?;
                                config.graphql.max_get_variables_bytes = Some(size);
                            }
                            "max_batch_size" => {
                                let size = parse_usize_value(value, key)?;
                                ensure_range(key, size, 1usize, 1_000_000usize)?;
                                config.graphql.max_batch_size = Some(size);
                            }
                            "max_json_depth" => {
                                let depth = parse_usize_value(value, key)?;
                                ensure_range(key, depth, 1usize, 10_000usize)?;
                                config.graphql.max_json_depth = Some(depth);
                            }
                            _ => {
                                return Err(format!(
                                    "E_SERVER_CONFIG_UNKNOWN_KEY: unknown server config key 'graphql.{}'",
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
pub fn apply_security_block(program: &Program, config: &mut ServerConfig) -> Result<(), String> {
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

pub fn apply_security_preset(config: &mut ServerConfig, mode: &str) -> Result<(), String> {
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

pub fn apply_security_cors(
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

pub fn apply_security_csrf(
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

pub fn apply_security_headers_block(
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

pub fn apply_security_request_id(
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

pub fn apply_security_cookies(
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

pub fn validate_security_invariants(config: &ServerConfig) -> Result<(), String> {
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
pub fn is_valid_origin(origin: &str) -> bool {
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
pub fn is_valid_cookie_name(name: &str) -> bool {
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

pub fn validate_virtual_server_hosts(program: &Program) -> Result<(), String> {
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
