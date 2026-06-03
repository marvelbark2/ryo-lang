#[cfg(not(feature = "memory-profiling"))]
#[global_allocator]
static GLOBAL: mimalloc::MiMalloc = mimalloc::MiMalloc;

// Heap-profiling allocator — only active when compiled with --features memory-profiling
#[cfg(feature = "memory-profiling")]
#[global_allocator]
static ALLOC: dhat::Alloc = dhat::Alloc;

use clap::{Parser, Subcommand};
use serde::{Deserialize, Serialize};
use std::{
    collections::{HashMap, HashSet},
    net::SocketAddr,
    path::{Path, PathBuf},
    sync::Arc,
};

use colored::*;
use ryo::compiler::{ast, fmt, lexer, loader, optimize, parser, pretty, resolver};
use ryo::core::{diagnostic, error};
use ryo::server::{http as http_server, routes, tls as http_tls};

#[derive(Parser)]
#[command(name = "ryo")]
#[command(version)]
#[command(about = "The Ryo language runtime", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the HTTP server (JIT-enabled)
    Run {
        /// Path to the .ryo source file
        file: String,
        /// Path to runtime YAML config (`ryo.runtime.yaml`)
        #[arg(long)]
        config: Option<String>,
        /// Host/interface to bind to
        #[arg(long)]
        host: Option<String>,
        /// Port to listen on
        #[arg(short, long)]
        port: Option<u16>,
        /// Print effective runtime/server configuration and exit
        #[arg(long)]
        print_config: bool,
        /// Print startup and per-request logs
        #[arg(long, visible_alias = "debug")]
        verbose: bool,
        /// Start the admin server on the default admin port
        #[arg(long)]
        admin: bool,
        /// Write a CPU flamegraph (.svg) to this path when the server stops
        #[arg(long, value_name = "FILE")]
        cpu_profile: Option<PathBuf>,
        /// Write a heap profile (.json) to this path when the server stops
        #[arg(long, value_name = "FILE")]
        memory_profile: Option<PathBuf>,
    },
    /// Start in development mode (interpreter only, no JIT)
    Dev {
        /// Path to the .ryo source file
        file: String,
        /// Path to runtime YAML config (`ryo.runtime.yaml`)
        #[arg(long)]
        config: Option<String>,
        /// Host/interface to bind to
        #[arg(long)]
        host: Option<String>,
        /// Port to listen on
        #[arg(short, long)]
        port: Option<u16>,
        /// Print effective runtime/server configuration and exit
        #[arg(long)]
        print_config: bool,
        /// Print startup and per-request logs
        #[arg(long, visible_alias = "debug")]
        verbose: bool,
        /// Start the admin server on the default admin port
        #[arg(long)]
        admin: bool,
        /// Write a CPU flamegraph (.svg) to this path when the server stops
        #[arg(long, value_name = "FILE")]
        cpu_profile: Option<PathBuf>,
        /// Write a heap profile (.json) to this path when the server stops
        #[arg(long, value_name = "FILE")]
        memory_profile: Option<PathBuf>,
    },
    /// Start app in background under the Ryo supervisor
    Up {
        /// Path to the .ryo source file
        app: String,
        /// App name in supervisor state (required unless runtime config has `name`)
        #[arg(long)]
        name: Option<String>,
        /// Port to listen on
        #[arg(long)]
        port: Option<u16>,
        /// Working directory for the process
        #[arg(long)]
        cwd: Option<String>,
        /// Inline environment variable override (repeatable KEY=VALUE)
        #[arg(long)]
        env: Vec<String>,
        /// Path to env file
        #[arg(long = "env-file")]
        env_file: Option<String>,
        /// Restart policy: no | on-failure | always
        #[arg(long, default_value = "on-failure")]
        restart: String,
        /// Maximum restarts within restart window
        #[arg(long, default_value_t = 10)]
        max_restarts: u32,
        /// Restart window duration (e.g. 10m)
        #[arg(long, default_value = "10m")]
        restart_window: String,
        /// Custom log directory (defaults to ~/.ryo/state/apps/<name>)
        #[arg(long)]
        log_dir: Option<String>,
        /// Path to runtime YAML config (`ryo.runtime.yaml`)
        #[arg(long)]
        config: Option<String>,
        /// Print effective config and exit without starting
        #[arg(long)]
        print_config: bool,
        /// Enable verbose runtime logging
        #[arg(long, visible_alias = "debug")]
        verbose: bool,
        /// Enable admin server
        #[arg(long)]
        admin: bool,
    },
    /// List supervised apps
    Ps,
    /// Print status for a supervised app
    Status { name: String },
    /// Print machine-readable JSON for a supervised app
    Inspect { name: String },
    /// Show logs for a supervised app
    Logs {
        name: String,
        #[arg(long)]
        follow: bool,
        #[arg(long)]
        tail: Option<usize>,
        #[arg(long)]
        since: Option<String>,
        #[arg(long)]
        stderr: bool,
    },
    /// Stop a supervised app
    Stop { name: String },
    /// Restart a supervised app
    Restart { name: String },
    /// Remove a supervised app from state
    Rm { name: String },
    /// Generate service integration artifacts
    Service {
        #[command(subcommand)]
        command: ServiceCommands,
    },
    #[command(name = "__supervise", hide = true)]
    Supervise {
        #[arg(long)]
        name: String,
    },
    /// Compile a .ryo file to a native executable
    Build {
        /// Path to the .ryo source file
        file: String,
        /// Output binary path (defaults to the source file stem)
        #[arg(short, long)]
        output: Option<String>,
        /// Link against a debug libryo.a if no optimized release build exists.
        /// Produces a much slower binary — for fast iteration only.
        #[arg(long)]
        allow_debug_lib: bool,
    },
    /// Send a one-shot HTTP request to a route and print the response
    Call {
        /// Path to the .ryo source file
        file: String,
        /// HTTP method (GET, POST, …)
        method: String,
        /// Request path, optionally with query string (e.g. /hello?name=world)
        path: String,
    },
    /// Print the abstract syntax tree
    #[command(name = "ast")]
    PrintAst {
        /// Path to the .ryo source file
        file: String,
    },
    /// Format .ryo source files
    #[command(name = "format")]
    Format {
        /// Path to the .ryo source file (omit when using --stdin)
        file: Option<String>,
        /// Read from stdin, write formatted output to stdout
        #[arg(long)]
        stdin: bool,
        /// Check if file is already formatted (exit 1 if not)
        #[arg(long)]
        check: bool,
    },
    /// Start the LSP server (stdin/stdout)
    Lsp,
    /// Run tests in .ryo files
    Test {
        /// Path to a .ryo file or directory (defaults to current directory)
        file: Option<String>,
        /// Only run tests whose name contains the pattern
        #[arg(long)]
        filter: Option<String>,
        /// Disable parallelism, run tests sequentially
        #[arg(long)]
        serial: bool,
        /// Per-test timeout in milliseconds (default: 5000)
        #[arg(long, default_value = "5000")]
        timeout: u64,
        /// Print all test names, not just failures
        #[arg(long)]
        verbose: bool,
        /// Stop on the first failure
        #[arg(long)]
        fail_fast: bool,
    },
    /// Validate a .ryo source file and runtime config without starting the server (roadmap #88)
    Check {
        /// Path to the .ryo source file
        file: String,
        /// Path to runtime YAML config (`ryo.runtime.yaml`)
        #[arg(long)]
        config: Option<String>,
    },
    /// Print the effective runtime + server config resolved from CLI flags, env, and YAML (roadmap #89)
    PrintConfig {
        /// Path to the .ryo source file
        file: String,
        /// Path to runtime YAML config (`ryo.runtime.yaml`)
        #[arg(long)]
        config: Option<String>,
        /// Host/interface override (same precedence as `ryo run`)
        #[arg(long)]
        host: Option<String>,
        /// Port override
        #[arg(short, long)]
        port: Option<u16>,
    },
    /// Print the binary version, commit SHA, and build date (roadmap #90)
    Version,
    /// Manage SQL migrations (roadmap #87)
    Migrate {
        #[command(subcommand)]
        command: MigrateCommands,
    },
    /// Manage encrypted secrets (generate keys, seal/unseal values)
    Secret {
        #[command(subcommand)]
        command: SecretCommands,
    },
}

#[derive(Subcommand)]
enum SecretCommands {
    /// Generate a new random 32-byte master key and print it as hex
    GenKey,
    /// Encrypt a plaintext value with the master key (reads RYO_MASTER_KEY by default)
    Seal {
        /// Plaintext value to encrypt
        value: String,
        /// Override master key (hex-encoded 32 bytes); defaults to $RYO_MASTER_KEY
        #[arg(long)]
        master_key: Option<String>,
    },
    /// Decrypt and verify an encrypted blob (reads RYO_MASTER_KEY by default)
    Unseal {
        /// Encrypted blob (ryo:enc:v1:...)
        blob: String,
        /// Override master key (hex-encoded 32 bytes); defaults to $RYO_MASTER_KEY
        #[arg(long)]
        master_key: Option<String>,
    },
}

#[derive(Subcommand)]
enum ServiceCommands {
    Generate { target: String, name: String },
}

#[derive(Subcommand)]
enum MigrateCommands {
    /// Apply all pending migrations
    Up {
        /// Migrations directory (default: ./migrations)
        #[arg(long, default_value = "migrations")]
        dir: String,
        /// Database URL or path (SQLite path or postgres://… URL); defaults to $DATABASE_URL
        #[arg(long)]
        database_url: Option<String>,
        /// Print the SQL that would run without executing it
        #[arg(long)]
        dry_run: bool,
    },
    /// Roll back the most recently applied migration
    Down {
        #[arg(long, default_value = "migrations")]
        dir: String,
        #[arg(long)]
        database_url: Option<String>,
        #[arg(long)]
        dry_run: bool,
    },
    /// Print migration status (applied, pending, per-file hash)
    Status {
        #[arg(long, default_value = "migrations")]
        dir: String,
        #[arg(long)]
        database_url: Option<String>,
    },
    /// Scaffold a new migration pair (`NNNN_<name>.up.sql` + `.down.sql`)
    New {
        /// Human-readable name, snake-cased
        name: String,
        #[arg(long, default_value = "migrations")]
        dir: String,
    },
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeYamlConfig {
    app: Option<String>,
    name: Option<String>,
    bind: Option<RuntimeBindConfig>,
    tls: Option<RuntimeTlsConfig>,
    runtime: Option<RuntimeLimitsConfig>,
    logging: Option<RuntimeLoggingConfig>,
    env_file: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeBindConfig {
    host: Option<String>,
    port: Option<u16>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeTlsConfig {
    enabled: Option<bool>,
    default: Option<RuntimeTlsCertPair>,
    hosts: Option<HashMap<String, RuntimeTlsCertPair>>,
    min_version: Option<String>,
    alpn: Option<Vec<String>>,
    reject_sni_host_mismatch: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeTlsCertPair {
    cert: String,
    key: String,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeLimitsConfig {
    workers: Option<RuntimeWorkersValue>,
    request_timeout: Option<String>,
    read_timeout: Option<String>,
    write_timeout: Option<String>,
    idle_timeout: Option<String>,
    max_header_bytes: Option<u64>,
    graceful_timeout: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(untagged)]
enum RuntimeWorkersValue {
    Auto(String),
    Count(u32),
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct RuntimeLoggingConfig {
    level: Option<String>,
    format: Option<String>,
    destination: Option<String>,
}

fn resolve_runtime_yaml_path(cli_path: Option<&str>) -> Result<Option<PathBuf>, String> {
    if let Some(path) = cli_path {
        let pb = PathBuf::from(path);
        if !pb.exists() {
            return Err(format!(
                "RYO_CFG_002: runtime config file not found: {}",
                pb.display()
            ));
        }
        return Ok(Some(pb));
    }

    if let Ok(path) = std::env::var("RYO_CONFIG") {
        let pb = PathBuf::from(path);
        if !pb.exists() {
            return Err(format!(
                "RYO_CFG_002: runtime config file not found: {}",
                pb.display()
            ));
        }
        return Ok(Some(pb));
    }

    for candidate in ["ryo.runtime.yaml", "ryo.runtime.yml"] {
        let pb = PathBuf::from(candidate);
        if pb.exists() {
            return Ok(Some(pb));
        }
    }

    Ok(None)
}

fn parse_duration_literal_cfg(input: &str) -> Result<u64, String> {
    let trimmed = input.trim();
    let split = trimmed
        .find(|c: char| !c.is_ascii_digit() && c != '.')
        .ok_or_else(|| format!("invalid duration '{}'", input))?;
    let (num, unit) = trimmed.split_at(split);
    let value = num
        .parse::<f64>()
        .map_err(|_| format!("invalid duration '{}'", input))?;
    match unit.trim().to_ascii_lowercase().as_str() {
        "ms" => Ok(value as u64),
        "s" => Ok((value * 1000.0) as u64),
        "m" => Ok((value * 60_000.0) as u64),
        "h" => Ok((value * 3_600_000.0) as u64),
        _ => Err(format!("invalid duration '{}'", input)),
    }
}

fn expand_env_placeholders(input: &str) -> Result<String, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0usize;
    let mut out = String::with_capacity(input.len());

    while i < chars.len() {
        if chars[i] == '$' && i + 1 < chars.len() && chars[i + 1] == '{' {
            let mut j = i + 2;
            while j < chars.len() && chars[j] != '}' {
                j += 1;
            }
            if j >= chars.len() {
                return Err("RYO_CFG_007: unresolved ${...} expansion".to_string());
            }

            let expr: String = chars[i + 2..j].iter().collect();
            let (name, default) = match expr.split_once(":-") {
                Some((k, v)) => (k.trim(), Some(v)),
                None => (expr.trim(), None),
            };

            let value = std::env::var(name)
                .ok()
                .or_else(|| default.map(str::to_string));
            match value {
                Some(v) => out.push_str(&v),
                None => {
                    return Err(format!(
                        "RYO_CFG_007: unresolved environment variable '${{{}}}'",
                        name
                    ));
                }
            }

            i = j + 1;
            continue;
        }

        out.push(chars[i]);
        i += 1;
    }

    Ok(out)
}

fn resolve_relative(base_dir: &Path, path: &str) -> PathBuf {
    let pb = PathBuf::from(path);
    if pb.is_absolute() {
        pb
    } else {
        base_dir.join(pb)
    }
}

fn resolve_tls_options(
    runtime_yaml: Option<&(PathBuf, RuntimeYamlConfig)>,
) -> Result<Option<http_tls::TlsOptions>, String> {
    let Some((path, cfg)) = runtime_yaml else {
        return Ok(None);
    };
    let Some(tls) = &cfg.tls else {
        return Ok(None);
    };
    if !tls.enabled.unwrap_or(false) {
        return Ok(None);
    }

    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    let default_pair = tls
        .default
        .as_ref()
        .ok_or_else(|| "RYO_CFG_004: tls.enabled=true requires tls.default".to_string())?;
    let hosts = tls
        .hosts
        .clone()
        .unwrap_or_default()
        .into_iter()
        .map(|(host, pair)| {
            (
                host,
                http_tls::TlsFilePair {
                    cert: resolve_relative(base_dir, &pair.cert),
                    key: resolve_relative(base_dir, &pair.key),
                },
            )
        })
        .collect();
    let min_version = match tls.min_version.as_deref().unwrap_or("1.3") {
        "1.2" => http_tls::TlsMinVersion::Tls12,
        "1.3" => http_tls::TlsMinVersion::Tls13,
        other => {
            return Err(format!(
                "RYO_CFG_003: invalid tls.min_version '{}', expected '1.2' or '1.3'",
                other
            ));
        }
    };

    Ok(Some(http_tls::TlsOptions {
        default: http_tls::TlsFilePair {
            cert: resolve_relative(base_dir, &default_pair.cert),
            key: resolve_relative(base_dir, &default_pair.key),
        },
        hosts,
        min_version,
        alpn: tls
            .alpn
            .clone()
            .unwrap_or_else(|| vec!["h2".to_string(), "http/1.1".to_string()]),
        reject_sni_host_mismatch: tls.reject_sni_host_mismatch.unwrap_or(true),
    }))
}

fn validate_runtime_yaml(cfg: &RuntimeYamlConfig, base_dir: &Path) -> Result<(), String> {
    if cfg
        .app
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none()
    {
        return Err("RYO_CFG_001: missing required 'app' key".to_string());
    }

    if let Some(bind) = &cfg.bind
        && bind.port == Some(0)
    {
        return Err("RYO_CFG_008: port out of range".to_string());
    }

    if let Some(tls) = &cfg.tls {
        if let Some(min) = &tls.min_version
            && min != "1.2"
            && min != "1.3"
        {
            return Err(format!(
                "RYO_CFG_003: invalid tls.min_version '{}', expected '1.2' or '1.3'",
                min
            ));
        }

        if tls.enabled.unwrap_or(false) && tls.default.is_none() {
            return Err("RYO_CFG_004: tls.enabled=true requires tls.default".to_string());
        }

        if let Some(host_pairs) = &tls.hosts {
            let mut seen = HashSet::new();
            for host in host_pairs.keys() {
                let normalized = routes::normalize_declared_host(host).map_err(|_| {
                    format!(
                        "RYO_CFG_003: invalid tls.hosts entry '{}' (expected hostname or *.hostname)",
                        host
                    )
                })?;
                if !seen.insert(normalized.clone()) {
                    return Err(format!(
                        "RYO_CFG_003: duplicate tls.hosts entry '{}' after normalization",
                        normalized
                    ));
                }
            }
        }

        if let Some(alpn) = &tls.alpn {
            for proto in alpn {
                match proto.as_str() {
                    "h2" | "http/1.1" => {}
                    _ => {
                        return Err(format!(
                            "RYO_CFG_003: invalid tls.alpn value '{}', expected h2|http/1.1",
                            proto
                        ));
                    }
                }
            }
        }

        let mut pairs = Vec::new();
        if let Some(default_pair) = &tls.default {
            pairs.push(default_pair.clone());
        }
        if let Some(host_pairs) = &tls.hosts {
            pairs.extend(host_pairs.values().cloned());
        }

        for pair in pairs {
            for f in [&pair.cert, &pair.key] {
                let p = resolve_relative(base_dir, f);
                if std::fs::File::open(&p).is_err() {
                    return Err(format!(
                        "RYO_CFG_005: TLS certificate/key file not readable: {}",
                        p.display()
                    ));
                }
            }
        }
    }

    if let Some(runtime) = &cfg.runtime {
        if let Some(workers) = &runtime.workers {
            match workers {
                RuntimeWorkersValue::Auto(v) if v.eq_ignore_ascii_case("auto") => {}
                RuntimeWorkersValue::Auto(v) => {
                    return Err(format!(
                        "RYO_CFG_003: invalid runtime.workers value '{}', expected 'auto' or integer",
                        v
                    ));
                }
                RuntimeWorkersValue::Count(0) => {
                    return Err("RYO_CFG_006: runtime.workers must be >= 1".to_string());
                }
                RuntimeWorkersValue::Count(_) => {}
            }
        }

        for (name, value) in [
            ("request_timeout", runtime.request_timeout.as_deref()),
            ("read_timeout", runtime.read_timeout.as_deref()),
            ("write_timeout", runtime.write_timeout.as_deref()),
            ("idle_timeout", runtime.idle_timeout.as_deref()),
            ("graceful_timeout", runtime.graceful_timeout.as_deref()),
        ] {
            if let Some(v) = value {
                parse_duration_literal_cfg(v)
                    .map_err(|_| format!("RYO_CFG_006: invalid duration in runtime.{}", name))?;
            }
        }
    }

    if let Some(logging) = &cfg.logging {
        if let Some(level) = &logging.level {
            match level.as_str() {
                "error" | "warn" | "info" | "debug" => {}
                _ => {
                    return Err(format!(
                        "RYO_CFG_003: invalid logging.level '{}', expected error|warn|info|debug",
                        level
                    ));
                }
            }
        }
        if let Some(format) = &logging.format {
            match format.as_str() {
                "text" | "json" => {}
                _ => {
                    return Err(format!(
                        "RYO_CFG_003: invalid logging.format '{}', expected text|json",
                        format
                    ));
                }
            }
        }
    }

    Ok(())
}

fn load_runtime_yaml(
    cli_path: Option<&str>,
) -> Result<Option<(PathBuf, RuntimeYamlConfig)>, String> {
    let Some(path) = resolve_runtime_yaml_path(cli_path)? else {
        return Ok(None);
    };

    let raw = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "RYO_CFG_002: cannot read runtime config {}: {}",
            path.display(),
            e
        )
    })?;
    let expanded = expand_env_placeholders(&raw)?;

    let cfg: RuntimeYamlConfig = serde_yaml::from_str(&expanded).map_err(|e| {
        let msg = e.to_string();
        if msg.contains("unknown field") {
            format!("RYO_CFG_002: {}", msg)
        } else {
            format!("RYO_CFG_003: {}", msg)
        }
    })?;

    let base_dir = path.parent().unwrap_or_else(|| Path::new("."));
    validate_runtime_yaml(&cfg, base_dir)?;
    Ok(Some((path, cfg)))
}

fn load_env_file_if_present(
    runtime_cfg: &RuntimeYamlConfig,
    base_dir: &Path,
) -> Result<(), String> {
    let Some(env_file) = runtime_cfg.env_file.as_deref() else {
        return Ok(());
    };

    let path = resolve_relative(base_dir, env_file);
    let content = std::fs::read_to_string(&path).map_err(|e| {
        format!(
            "RYO_CFG_002: cannot read env_file {}: {}",
            path.display(),
            e
        )
    })?;
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let Some((k, v)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k.trim();
        let val = v.trim().trim_matches('"').trim_matches('\'');
        if std::env::var(key).is_err() {
            // SAFETY: this binary is single-process and intentionally mutates
            // process env at boot before request workers start.
            unsafe { std::env::set_var(key, val) };
        }
    }
    Ok(())
}

fn resolve_bind_overrides(
    cli_host: Option<String>,
    cli_port: Option<u16>,
    runtime_cfg: Option<&RuntimeYamlConfig>,
) -> Result<(Option<String>, Option<u16>), String> {
    let env_host = std::env::var("RYO_BIND_HOST").ok();
    let env_port = match std::env::var("RYO_BIND_PORT") {
        Ok(v) => Some(
            v.parse::<u16>()
                .map_err(|_| "RYO_CFG_008: invalid RYO_BIND_PORT value".to_string())?,
        ),
        Err(_) => None,
    };

    let yaml_host = runtime_cfg
        .and_then(|cfg| cfg.bind.as_ref())
        .and_then(|b| b.host.clone());
    let yaml_port = runtime_cfg
        .and_then(|cfg| cfg.bind.as_ref())
        .and_then(|b| b.port);

    Ok((
        cli_host.or(env_host).or(yaml_host),
        cli_port.or(env_port).or(yaml_port),
    ))
}

fn parse_env_overrides(values: &[String]) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for raw in values {
        let Some((k, v)) = raw.split_once('=') else {
            return Err(format!("invalid --env value '{}': expected KEY=VALUE", raw));
        };
        let key = k.trim();
        if key.is_empty() {
            return Err(format!(
                "invalid --env value '{}': key must not be empty",
                raw
            ));
        }
        out.push((key.to_string(), v.to_string()));
    }
    Ok(out)
}

fn print_effective_config(
    program: &ast::Program,
    bind_host: Option<String>,
    bind_port: Option<u16>,
    runtime_cfg: Option<&RuntimeYamlConfig>,
) {
    use serde_json::json;

    let servers = if !program.servers.is_empty() {
        program
            .servers
            .iter()
            .map(|vs| {
                json!({
                    "hosts": vs.hosts,
                    "fallback": vs.fallback,
                    "routes": vs.server.routes.iter().map(|r| format!("{:?} {}", r.method, r.path)).collect::<Vec<_>>()
                })
            })
            .collect::<Vec<_>>()
    } else {
        vec![json!({
            "hosts": Vec::<String>::new(),
            "fallback": true,
            "routes": program.server.routes.iter().map(|r| format!("{:?} {}", r.method, r.path)).collect::<Vec<_>>()
        })]
    };

    let output = json!({
        "servers": servers,
        "runtime": {
            "bind": {
                "host": bind_host.unwrap_or_else(|| "127.0.0.1".to_string()),
                "port": bind_port.unwrap_or(8080),
            },
            "tls": runtime_cfg.and_then(|cfg| cfg.tls.clone()),
            "runtime": runtime_cfg.and_then(|cfg| cfg.runtime.clone()),
            "logging": runtime_cfg.and_then(|cfg| cfg.logging.clone()),
        }
    });

    println!(
        "{}",
        serde_json::to_string_pretty(&output).unwrap_or_else(|_| "{}".to_string())
    );
}

fn exit_supervisor_error(err: ryo::supervisor::SupervisorError) -> ! {
    eprintln!("{}", err);
    std::process::exit(err.exit_code());
}

fn print_program(program: &ast::Program) {
    let str_p = pretty::format_program(program);
    println!("{str_p}");
}

async fn run_server(
    program: ast::Program,
    resolver: resolver::Resolver,
    addr: SocketAddr,
    use_jit: bool,
    options: http_server::ServeOptions,
) {
    let program = Arc::new(program);
    let resolver = Arc::new(resolver);

    let router = Arc::new(routes::Router::compile(&program));

    if let Err(e) =
        http_server::serve(program, router, resolver, addr, use_jit, None, options).await
    {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}

async fn execute_path(
    program: ast::Program,
    resolver: resolver::Resolver,
    method: String,
    path: String,
) {
    let program = Arc::new(program);
    let resolver = Arc::new(resolver);
    let router = Arc::new(routes::Router::compile(&program));

    // Boot config services for the call context
    ryo::runtime::config_registry::clear();
    for cfg in &program.configs {
        if let Ok(svc) = ryo::runtime::config_registry::build_from_decl(cfg) {
            ryo::runtime::config_registry::register(svc);
        }
    }

    let method_h = http_server::string_to_method(&method).unwrap_or_else(|| {
        eprintln!("Unsupported HTTP method: {method}");
        std::process::exit(1);
    });

    // Parse path and query string the same way the real server does.
    let (clean_path, query) = match path.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (path, None),
    };

    match http_server::execute_route_for_test(
        program, router, resolver, clean_path, method_h, query, None, true,
    )
    .await
    {
        Ok((value, html_chunks, pending)) => {
            use ryo::runtime::value::ValueKind;
            match value.kind() {
                ValueKind::Response(r) => {
                    println!("HTTP {}", r.status);
                    println!("Content-Type: {}", r.content_type);
                    if let Some(loc) = &r.redirect_location {
                        println!("Location: {loc}");
                    }
                    println!();
                    println!("{}", r.body);
                }
                ValueKind::Null => {
                    println!("HTTP 204 No Content");
                }
                ValueKind::Str(s) => {
                    println!("HTTP 200");
                    println!("Content-Type: text/plain");
                    println!();
                    println!("{s}");
                }
                _ => {
                    // HTML or any other value — print chunks if any, else debug
                    if !html_chunks.is_empty() {
                        println!("HTTP 200");
                        println!("Content-Type: text/html");
                        println!();
                        for chunk in &html_chunks {
                            print!("{chunk}");
                        }
                        println!();
                    } else {
                        println!("HTTP 200");
                        println!();
                        println!("{value:?}");
                    }
                }
            }
            if !pending.is_empty() {
                eprintln!(
                    "({} pending event(s) not dispatched in test mode)",
                    pending.len()
                );
            }
        }
        Err(e) => eprintln!("Error: {e}"),
    }
}

fn get_program_from_file(
    path: &str,
) -> Result<(ast::Program, resolver::Resolver), error::SemanticError> {
    let src = std::fs::read_to_string(path).expect("failed to read file");

    let tokens = match lexer::lex_all(&src) {
        Ok(t) => t,
        Err(e) => {
            diagnostic::print_diagnostic(path, &src, e.span, &e.message, "LexError");
            std::process::exit(1);
        }
    };

    let mut p = parser::Parser::new(tokens);
    let mut program = match p.parse_program() {
        Ok(p) => p,
        Err(e) => {
            diagnostic::print_diagnostic(path, &src, e.span, &e.message, "ParseError");
            std::process::exit(1);
        }
    };

    // Resolve imports before semantic resolution
    let abs_path = std::path::Path::new(path)
        .canonicalize()
        .unwrap_or_else(|_| std::path::PathBuf::from(path));
    let mut module_loader = loader::ModuleLoader::new();
    module_loader.set_next_expr_id(p.next_expr_id());
    if let Err(e) = module_loader.resolve_imports(&mut program, &abs_path) {
        eprintln!("Import error: {e}");
        std::process::exit(1);
    }

    let mut res = resolver::Resolver::new();
    res.set_source(&src);

    if let Err(e) = res.resolve(&mut program) {
        diagnostic::print_semantic_error(path, &src, &e);
        std::process::exit(1);
    }

    emit_compile_diagnostics(&res);

    optimize::optimize_program(&mut program);

    Ok((program, res))
}

fn get_program_for_build(
    path: &str,
) -> Result<(ast::Program, resolver::Resolver, loader::ModuleLoader), error::SemanticError> {
    let src = std::fs::read_to_string(path).expect("failed to read file");

    let tokens = match lexer::lex_all(&src) {
        Ok(t) => t,
        Err(e) => {
            diagnostic::print_diagnostic(path, &src, e.span, &e.message, "LexError");
            std::process::exit(1);
        }
    };

    let mut p = parser::Parser::new(tokens);
    let mut program = match p.parse_program() {
        Ok(p) => p,
        Err(e) => {
            diagnostic::print_diagnostic(path, &src, e.span, &e.message, "ParseError");
            std::process::exit(1);
        }
    };

    let abs_path = std::path::Path::new(path)
        .canonicalize()
        .unwrap_or_else(|_| std::path::PathBuf::from(path));
    let mut module_loader = loader::ModuleLoader::new();
    module_loader.set_next_expr_id(p.next_expr_id());
    if let Err(e) = module_loader.resolve_imports(&mut program, &abs_path) {
        eprintln!("Import error: {e}");
        std::process::exit(1);
    }

    let mut res = resolver::Resolver::new();
    res.set_source(&src);

    if let Err(e) = res.resolve(&mut program) {
        diagnostic::print_semantic_error(path, &src, &e);
        std::process::exit(1);
    }

    emit_compile_diagnostics(&res);

    optimize::optimize_program(&mut program);

    Ok((program, res, module_loader))
}

/// Print every resolver warning (legacy strings + structured stability
/// diagnostics) and surface `FeatureGate::redundant_gates` so stabilized
/// features pinned in `RYO_UNSTABLE` surface as a `W-STAB-004` warning.
///
/// When `RYO_DENY_WARNINGS=1` is set, any structured diagnostic — including
/// the `E-STAB-003` experimental-feature gate error — causes the process to
/// exit with a non-zero status. CI uses this to keep stability regressions
/// from landing.
fn emit_compile_diagnostics(res: &resolver::Resolver) {
    use ryo::compiler::stability::FeatureGate;
    use ryo::core::span::Span;

    let total_warnings = res.warnings.len() + res.diagnostics.len();
    if total_warnings > 0 {
        eprintln!();
    }
    for w in &res.warnings {
        eprintln!("{w}");
    }
    for d in &res.diagnostics {
        eprintln!("{}", d.format());
    }

    let gate = FeatureGate::from_env();
    let redundant = gate.redundant_gates(Span { start: 0, end: 0 });
    for d in &redundant {
        eprintln!("{}", d.format());
    }

    let total = total_warnings + redundant.len();
    if total > 0 {
        eprintln!(
            "\x1b[1;33m{total} warning{}\x1b[0m generated",
            if total == 1 { "" } else { "s" }
        );
    }

    let deny = std::env::var("RYO_DENY_WARNINGS")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false);
    if deny {
        let has_fail = res.diagnostics.iter().any(|d| d.code.is_error())
            || redundant.iter().any(|d| d.code.is_error())
            || !res.diagnostics.is_empty()
            || !res.warnings.is_empty();
        if has_fail {
            eprintln!(
                "error: RYO_DENY_WARNINGS=1 treats warnings as errors; \
                 fix the warnings above or unset the env var."
            );
            std::process::exit(1);
        }
    }
}

fn build_binary(
    program: ast::Program,
    resolver: resolver::Resolver,
    module_loader: loader::ModuleLoader,
    source_file: &str,
    output: Option<&str>,
    allow_debug_lib: bool,
) {
    use ryo::runtime::functions::build_registry;
    use ryo_jit::aot;

    // Determine output path: -o flag, or stem of source file.
    let out_path = match output {
        Some(o) => o.to_string(),
        None => {
            let stem = std::path::Path::new(source_file)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("out");
            stem.to_string()
        }
    };

    println!("   Compiling  {source_file}");

    // Build function registry.
    let funcs = build_registry(&program, &resolver.blocking_fn_names);

    // AOT compile all eligible route handlers.
    let aot_output = match aot::compile(
        &program.server.routes,
        &funcs,
        Some(&program.query_registry),
    ) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: AOT compilation failed: {e}");
            std::process::exit(1);
        }
    };

    let aot_count = aot_output.compiled.len();
    let interp_count = aot_output.total_routes - aot_count;
    println!(
        "   Routes     {} total  ({aot_count} native, {interp_count} interpreter)",
        aot_output.total_routes
    );

    let (flat_res, flat_call) = resolver.build_flat_arrays();
    let prebuilt_responses = tokio::task::block_in_place(|| {
        tokio::runtime::Handle::current().block_on(
            ryo::server::http::build_prebuilt_response_specs(
                &program,
                funcs.clone(),
                flat_res,
                flat_call,
            ),
        )
    });
    if !prebuilt_responses.is_empty() {
        println!(
            "   Prebuilt   {} response(s) embedded",
            prebuilt_responses.len()
        );
    }

    // Create a temp directory for intermediate files.
    let tmpdir = std::env::temp_dir().join(format!("ryo_build_{}", std::process::id()));
    std::fs::create_dir_all(&tmpdir).unwrap_or_else(|e| {
        eprintln!("error: cannot create temp dir: {e}");
        std::process::exit(1);
    });

    let routes_o = tmpdir.join("routes.o");
    let entry_c = tmpdir.join("entry.c");
    let entry_o = tmpdir.join("entry.o");

    // Write the object file.
    if let Err(e) = std::fs::write(&routes_o, &aot_output.object_bytes) {
        eprintln!("error: cannot write routes.o: {e}");
        std::process::exit(1);
    }

    // Collect source files for embedding.
    let main_source = std::fs::read_to_string(source_file).expect("failed to read source file");
    let mut imports_map = std::collections::HashMap::<String, String>::new();
    for path in module_loader.loaded_sources() {
        if let Ok(src) = std::fs::read_to_string(path) {
            imports_map.insert(path.display().to_string(), src);
        }
    }
    let imports_json = serde_json::to_string(&imports_map).unwrap_or_else(|_| "{}".to_string());
    let prebuilt_json =
        serde_json::to_string(&prebuilt_responses).unwrap_or_else(|_| "[]".to_string());

    // Generate entry.c
    let entry_source = generate_entry_c(
        &main_source,
        &imports_json,
        &prebuilt_json,
        &aot_output.compiled,
    );
    if let Err(e) = std::fs::write(&entry_c, &entry_source) {
        eprintln!("error: cannot write entry.c: {e}");
        std::process::exit(1);
    }

    // Compile entry.c → entry.o (optimized; section flags let the linker
    // dead-strip everything that isn't reachable from the entry point).
    let cc_flags = platform_cc_flags();
    let cc_status = std::process::Command::new("cc")
        .args(&cc_flags)
        .args(["-O3", "-ffunction-sections", "-fdata-sections"])
        .args(["-c", "-o"])
        .arg(&entry_o)
        .arg(&entry_c)
        .status();

    match cc_status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!("error: cc failed with {s}");
            let _ = std::fs::remove_dir_all(&tmpdir);
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("error: cannot run cc: {e}");
            let _ = std::fs::remove_dir_all(&tmpdir);
            std::process::exit(1);
        }
    }

    // Locate libryo.a — require an optimized release lib (it IS the bulk of the
    // produced binary; a debug lib makes the whole runtime slow). `find_libryo`
    // only falls back to target/debug when `allow_debug_lib` is set.
    let lib_path = find_libryo(allow_debug_lib).unwrap_or_else(|| {
        eprintln!("error: no optimized libryo.a found");
        eprintln!("  Build a host-native release lib first:");
        eprintln!("    RUSTFLAGS=\"-C target-cpu=native\" cargo build --release");
        eprintln!("  (plain `cargo build --release` for a portable lib.)");
        eprintln!("  Or set RYOLIB=/path/to/libryo.a, or pass --allow-debug-lib for a slow iteration build.");
        let _ = std::fs::remove_dir_all(&tmpdir);
        std::process::exit(1);
    });
    let lib_is_debug = lib_path.components().any(|c| c.as_os_str() == "debug");
    let lib_profile = if lib_is_debug {
        "debug — UNOPTIMIZED"
    } else {
        "release"
    };
    println!("   Library    {} ({lib_profile})", lib_path.display());
    if lib_is_debug {
        println!(
            "   ⚠ linking a debug libryo.a — the binary will be slow; rebuild with `cargo build --release`"
        );
    }

    // Link: entry.o + routes.o + libryo.a → output
    let mut link_cmd = std::process::Command::new("cc");
    link_cmd
        .args(&cc_flags)
        .arg("-o")
        .arg(&out_path)
        .arg(&entry_o)
        .arg(&routes_o)
        .arg(&lib_path);

    // Add platform-specific system libraries + link-time optimization:
    // dead-strip drops every function/section not reachable from the entry
    // point (only the routes actually used are pulled out of libryo.a), and
    // symbol stripping shrinks the final binary — closer to a `go build`
    // artifact, no behavior change.
    #[cfg(target_os = "macos")]
    {
        link_cmd.args([
            "-framework",
            "CoreFoundation",
            "-framework",
            "Security",
            "-framework",
            "SystemConfiguration",
            "-liconv",
            "-lz",
            "-lm",
            "-lresolv",
            "-Wl,-dead_strip",
            "-Wl,-x",
        ]);
    }
    #[cfg(target_os = "linux")]
    {
        link_cmd.args([
            "-lz",
            "-lpthread",
            "-ldl",
            "-lm",
            "-lgcc_s",
            "-Wl,--gc-sections",
            "-Wl,--strip-all",
        ]);
    }

    let link_status = link_cmd.status();
    match link_status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!("error: link failed with {s}");
            let _ = std::fs::remove_dir_all(&tmpdir);
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("error: cannot run linker: {e}");
            let _ = std::fs::remove_dir_all(&tmpdir);
            std::process::exit(1);
        }
    }

    // Cleanup temp files.
    let _ = std::fs::remove_dir_all(&tmpdir);

    println!("   Output     ./{out_path}");
    println!("   Done");
}

/// Generate the C entry stub that embeds source + AOT route table.
fn generate_entry_c(
    source: &str,
    imports_json: &str,
    prebuilt_json: &str,
    compiled_routes: &[ryo_jit::aot::CompiledRoute],
) -> String {
    let mut c = String::new();

    c.push_str("#include <stdlib.h>\n#include <string.h>\n#include <stdio.h>\n\n");

    // Embed main source as a byte array.
    c.push_str("static const unsigned char _source[] = {");
    for (i, b) in source.as_bytes().iter().enumerate() {
        if i % 16 == 0 {
            c.push_str("\n  ");
        }
        c.push_str(&format!("0x{b:02x},"));
    }
    c.push_str("\n};\n");
    c.push_str(&format!(
        "static const unsigned long _source_len = {};\n\n",
        source.len()
    ));

    // Embed imports JSON as a byte array.
    c.push_str("static const unsigned char _imports[] = {");
    for (i, b) in imports_json.as_bytes().iter().enumerate() {
        if i % 16 == 0 {
            c.push_str("\n  ");
        }
        c.push_str(&format!("0x{b:02x},"));
    }
    c.push_str("\n};\n");
    c.push_str(&format!(
        "static const unsigned long _imports_len = {};\n\n",
        imports_json.len()
    ));

    // Embed build-time prebuilt response specs as JSON.
    c.push_str("static const unsigned char _prebuilt[] = {");
    for (i, b) in prebuilt_json.as_bytes().iter().enumerate() {
        if i % 16 == 0 {
            c.push_str("\n  ");
        }
        c.push_str(&format!("0x{b:02x},"));
    }
    c.push_str("\n};\n");
    c.push_str(&format!(
        "static const unsigned long _prebuilt_len = {};\n\n",
        prebuilt_json.len()
    ));

    // Declare AOT route symbols.
    for route in compiled_routes {
        c.push_str(&format!(
            "extern unsigned long {}(void*, const unsigned long*, unsigned int);\n",
            route.symbol_name
        ));
    }
    c.push('\n');

    // Route entry struct + table.
    c.push_str("struct ryo_aot_entry { unsigned long span_start; unsigned long span_end; void* fn_ptr; };\n");

    if compiled_routes.is_empty() {
        c.push_str("static struct ryo_aot_entry _routes[] = {{0,0,0}};\n");
        c.push_str("static const unsigned long _routes_count = 0;\n\n");
    } else {
        c.push_str("static struct ryo_aot_entry _routes[] = {\n");
        for route in compiled_routes {
            c.push_str(&format!(
                "  {{{}, {}, (void*){}}},\n",
                route.span_start, route.span_end, route.symbol_name
            ));
        }
        c.push_str("};\n");
        c.push_str(&format!(
            "static const unsigned long _routes_count = {};\n\n",
            compiled_routes.len()
        ));
    }

    // Declare ryo_boot.
    c.push_str("extern int ryo_boot(\n");
    c.push_str("    const unsigned char* src, unsigned long src_len,\n");
    c.push_str("    const unsigned char* imports, unsigned long imports_len,\n");
    c.push_str("    const unsigned char* prebuilt, unsigned long prebuilt_len,\n");
    c.push_str("    unsigned short port,\n");
    c.push_str("    int verbose,\n");
    c.push_str("    const struct ryo_aot_entry* routes, unsigned long route_count\n");
    c.push_str(");\n\n");

    // main()
    c.push_str("int main(int argc, char** argv) {\n");
    c.push_str("    unsigned short port = 8080;\n");
    c.push_str("    int verbose = 0;\n");
    c.push_str("    const char* pe = getenv(\"PORT\");\n");
    c.push_str("    if (pe) port = (unsigned short)atoi(pe);\n");
    c.push_str("    for (int i = 1; i < argc; i++) {\n");
    c.push_str("        if (strcmp(argv[i], \"--port\") == 0 && i+1 < argc) {\n");
    c.push_str("            port = (unsigned short)atoi(argv[++i]);\n");
    c.push_str("        } else if (strcmp(argv[i], \"--verbose\") == 0 || strcmp(argv[i], \"--debug\") == 0) {\n");
    c.push_str("            verbose = 1;\n");
    c.push_str("        }\n");
    c.push_str("    }\n");
    c.push_str("    return ryo_boot(_source, _source_len, _imports, _imports_len, _prebuilt, _prebuilt_len, port, verbose, _routes, _routes_count);\n");
    c.push_str("}\n");

    c
}

/// Detect platform-specific flags for cc/linker invocations.
/// On macOS: passes -mmacosx-version-min to suppress platform warnings.
/// On other platforms: returns nothing.
#[cfg(target_os = "macos")]
fn platform_cc_flags() -> Vec<String> {
    if let Ok(v) = std::env::var("MACOSX_DEPLOYMENT_TARGET") {
        return vec![format!("-mmacosx-version-min={v}")];
    }
    // Prefer the SDK version — this matches what `cc` uses when compiling
    // bundled C code (e.g. sqlite3), so the linker won't warn about a
    // version mismatch between objects.
    if let Ok(out) = std::process::Command::new("xcrun")
        .args(["--show-sdk-version"])
        .output()
    {
        let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !ver.is_empty() {
            return vec![format!("-mmacosx-version-min={ver}")];
        }
    }
    vec![]
}

#[cfg(not(target_os = "macos"))]
fn platform_cc_flags() -> Vec<String> {
    vec![]
}

/// Search for libryo.a in standard locations. Prefers an optimized release
/// build; only falls back to `target/debug` when `allow_debug` is set (explicit
/// `RYOLIB` / next-to-binary locations are trusted regardless).
fn find_libryo(allow_debug: bool) -> Option<std::path::PathBuf> {
    // 1. RYOLIB env var (explicit — trust the user's choice of profile)
    if let Ok(value) = std::env::var("RYOLIB") {
        let path = std::path::PathBuf::from(&value);
        if path.is_file() {
            return Some(path);
        }
        let lib = path.join("libryo.a");
        if lib.exists() {
            return Some(lib);
        }
    }

    // 2. Next to the ryo binary (an installed release artifact)
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join("libryo.a");
        if p.exists() {
            return Some(p);
        }
        // 3. ../lib/ relative to binary
        let p = dir.join("../lib/libryo.a");
        if p.exists() {
            return Some(p);
        }
    }

    // 4. target/release in the current working dir (the optimized lib).
    let release = std::path::PathBuf::from("target/release/libryo.a");
    if release.exists() {
        return Some(release);
    }
    // 5. target/debug ONLY when explicitly allowed — a debug lib defeats the
    //    point of `ryo build` (the runtime would be unoptimized).
    if allow_debug {
        let debug = std::path::PathBuf::from("target/debug/libryo.a");
        if debug.exists() {
            return Some(debug);
        }
    }

    None
}

// Multi-threaded runtime — HTTP request handling stays on the main thread
// via LocalSet + spawn_local (Value is !Send / Rc-based), while WS
// connections (tokio::spawn) distribute across worker threads for higher
// throughput.  The blocking thread-pool is also multi-threaded.
#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let cli = Cli::parse();

    match cli.command {
        Commands::Run {
            file,
            config,
            host,
            port,
            print_config,
            verbose,
            admin,
            cpu_profile,
            memory_profile,
        } => {
            let runtime_yaml = load_runtime_yaml(config.as_deref()).unwrap_or_else(|e| {
                eprintln!("Runtime config error: {e}");
                std::process::exit(1);
            });

            if let Some((path, cfg)) = &runtime_yaml
                && let Err(e) =
                    load_env_file_if_present(cfg, path.parent().unwrap_or_else(|| Path::new(".")))
            {
                eprintln!("Runtime config error: {e}");
                std::process::exit(1);
            }

            let (host_override, port_override) =
                resolve_bind_overrides(host, port, runtime_yaml.as_ref().map(|(_, cfg)| cfg))
                    .unwrap_or_else(|e| {
                        eprintln!("Runtime config error: {e}");
                        std::process::exit(1);
                    });
            let tls_options = resolve_tls_options(runtime_yaml.as_ref()).unwrap_or_else(|e| {
                eprintln!("Runtime config error: {e}");
                std::process::exit(1);
            });

            let (program, resolver) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });

            if print_config {
                print_effective_config(
                    &program,
                    host_override,
                    port_override,
                    runtime_yaml.as_ref().map(|(_, cfg)| cfg),
                );
                return;
            }

            let addr = http_server::resolve_listen_addr(&program, host_override, port_override)
                .unwrap_or_else(|e| {
                    eprintln!("Server config error: {e}");
                    std::process::exit(1);
                });
            let mut serve_options = http_server::ServeOptions::for_cli(verbose, admin);
            serve_options.tls = tls_options;

            // -- Start profilers before serving ------------------------------------------
            #[cfg(feature = "cpu-profiling")]
            let _cpu_guard: Option<pprof::ProfilerGuard<'static>> = if cpu_profile.is_some() {
                match pprof::ProfilerGuardBuilder::default()
                    .frequency(1000)
                    .blocklist(&["libc", "libgcc", "pthread", "vdso"])
                    .build()
                {
                    Ok(g) => {
                        eprintln!("[profiler] CPU sampling started at 1 kHz");
                        Some(g)
                    }
                    Err(e) => {
                        eprintln!("warning: failed to start CPU profiler: {e}");
                        None
                    }
                }
            } else {
                None
            };
            #[cfg(not(feature = "cpu-profiling"))]
            if cpu_profile.is_some() {
                eprintln!("error: --cpu-profile requires `cargo build --features cpu-profiling`");
                std::process::exit(1);
            }

            #[cfg(feature = "memory-profiling")]
            let _dhat_profiler: Option<dhat::Profiler> = if memory_profile.is_some() {
                eprintln!("[profiler] Heap profiling started");
                Some(dhat::Profiler::new_heap())
            } else {
                None
            };
            #[cfg(not(feature = "memory-profiling"))]
            if memory_profile.is_some() {
                eprintln!(
                    "error: --memory-profile requires `cargo build --features memory-profiling`"
                );
                std::process::exit(1);
            }

            run_server(program, resolver, addr, true, serve_options).await;

            // -- Write profiles after server shuts down ----------------------------------
            #[cfg(feature = "cpu-profiling")]
            if let (Some(path), Some(guard)) = (cpu_profile.as_ref(), _cpu_guard) {
                match guard.report().build() {
                    Ok(report) => match std::fs::File::create(path) {
                        Ok(file) => {
                            if let Err(e) = report.flamegraph(file) {
                                eprintln!("warning: failed to write CPU flamegraph: {e}");
                            } else {
                                eprintln!(
                                    "[profiler] CPU flamegraph written to {}",
                                    path.display()
                                );
                            }
                        }
                        Err(e) => {
                            eprintln!("warning: failed to create {}: {e}", path.display());
                        }
                    },
                    Err(e) => eprintln!("warning: failed to build CPU profile report: {e}"),
                }
            }

            #[cfg(feature = "memory-profiling")]
            if let (Some(path), Some(profiler)) = (memory_profile.as_ref(), _dhat_profiler) {
                drop(profiler); // flushes dhat-heap.json
                if path.as_os_str() != "dhat-heap.json" {
                    if let Err(e) = std::fs::rename("dhat-heap.json", path) {
                        eprintln!(
                            "warning: failed to move heap profile to {}: {e}",
                            path.display()
                        );
                    } else {
                        eprintln!("[profiler] Heap profile written to {}", path.display());
                    }
                }
            }
        }
        Commands::Dev {
            file,
            config,
            host,
            port,
            print_config,
            verbose,
            admin,
            cpu_profile,
            memory_profile,
        } => {
            let runtime_yaml = load_runtime_yaml(config.as_deref()).unwrap_or_else(|e| {
                eprintln!("Runtime config error: {e}");
                std::process::exit(1);
            });

            if let Some((path, cfg)) = &runtime_yaml
                && let Err(e) =
                    load_env_file_if_present(cfg, path.parent().unwrap_or_else(|| Path::new(".")))
            {
                eprintln!("Runtime config error: {e}");
                std::process::exit(1);
            }

            let (host_override, port_override) =
                resolve_bind_overrides(host, port, runtime_yaml.as_ref().map(|(_, cfg)| cfg))
                    .unwrap_or_else(|e| {
                        eprintln!("Runtime config error: {e}");
                        std::process::exit(1);
                    });
            let tls_options = resolve_tls_options(runtime_yaml.as_ref()).unwrap_or_else(|e| {
                eprintln!("Runtime config error: {e}");
                std::process::exit(1);
            });

            let (program, resolver) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });

            if print_config {
                print_effective_config(
                    &program,
                    host_override,
                    port_override,
                    runtime_yaml.as_ref().map(|(_, cfg)| cfg),
                );
                return;
            }

            let addr = http_server::resolve_listen_addr(&program, host_override, port_override)
                .unwrap_or_else(|e| {
                    eprintln!("Server config error: {e}");
                    std::process::exit(1);
                });
            let mut serve_options = http_server::ServeOptions::for_cli(verbose, admin);
            serve_options.tls = tls_options;

            // -- Start profilers before serving ------------------------------------------
            #[cfg(feature = "cpu-profiling")]
            let _cpu_guard: Option<pprof::ProfilerGuard<'static>> = if cpu_profile.is_some() {
                match pprof::ProfilerGuardBuilder::default()
                    .frequency(1000)
                    .blocklist(&["libc", "libgcc", "pthread", "vdso"])
                    .build()
                {
                    Ok(g) => {
                        eprintln!("[profiler] CPU sampling started at 1 kHz");
                        Some(g)
                    }
                    Err(e) => {
                        eprintln!("warning: failed to start CPU profiler: {e}");
                        None
                    }
                }
            } else {
                None
            };
            #[cfg(not(feature = "cpu-profiling"))]
            if cpu_profile.is_some() {
                eprintln!("error: --cpu-profile requires `cargo build --features cpu-profiling`");
                std::process::exit(1);
            }

            #[cfg(feature = "memory-profiling")]
            let _dhat_profiler: Option<dhat::Profiler> = if memory_profile.is_some() {
                eprintln!("[profiler] Heap profiling started");
                Some(dhat::Profiler::new_heap())
            } else {
                None
            };
            #[cfg(not(feature = "memory-profiling"))]
            if memory_profile.is_some() {
                eprintln!(
                    "error: --memory-profile requires `cargo build --features memory-profiling`"
                );
                std::process::exit(1);
            }

            run_server(program, resolver, addr, false, serve_options).await;

            // -- Write profiles after server shuts down ----------------------------------
            #[cfg(feature = "cpu-profiling")]
            if let (Some(path), Some(guard)) = (cpu_profile.as_ref(), _cpu_guard) {
                match guard.report().build() {
                    Ok(report) => match std::fs::File::create(path) {
                        Ok(file) => {
                            if let Err(e) = report.flamegraph(file) {
                                eprintln!("warning: failed to write CPU flamegraph: {e}");
                            } else {
                                eprintln!(
                                    "[profiler] CPU flamegraph written to {}",
                                    path.display()
                                );
                            }
                        }
                        Err(e) => {
                            eprintln!("warning: failed to create {}: {e}", path.display());
                        }
                    },
                    Err(e) => eprintln!("warning: failed to build CPU profile report: {e}"),
                }
            }

            #[cfg(feature = "memory-profiling")]
            if let (Some(path), Some(profiler)) = (memory_profile.as_ref(), _dhat_profiler) {
                drop(profiler); // flushes dhat-heap.json
                if path.as_os_str() != "dhat-heap.json" {
                    if let Err(e) = std::fs::rename("dhat-heap.json", path) {
                        eprintln!(
                            "warning: failed to move heap profile to {}: {e}",
                            path.display()
                        );
                    } else {
                        eprintln!("[profiler] Heap profile written to {}", path.display());
                    }
                }
            }
        }
        Commands::Up {
            app,
            name,
            port,
            cwd,
            env,
            env_file,
            restart,
            max_restarts,
            restart_window,
            log_dir,
            config,
            print_config,
            verbose,
            admin,
        } => {
            let runtime_yaml = load_runtime_yaml(config.as_deref()).unwrap_or_else(|e| {
                eprintln!("Runtime config error: {e}");
                std::process::exit(1);
            });

            if let Some((path, cfg)) = &runtime_yaml
                && let Err(e) =
                    load_env_file_if_present(cfg, path.parent().unwrap_or_else(|| Path::new(".")))
            {
                eprintln!("Runtime config error: {e}");
                std::process::exit(1);
            }

            let app_name = name
                .or_else(|| runtime_yaml.as_ref().and_then(|(_, cfg)| cfg.name.clone()))
                .unwrap_or_else(|| {
                    eprintln!("missing app name: pass --name or set runtime config `name`");
                    std::process::exit(2);
                });

            let restart_policy = match ryo::supervisor::RestartPolicy::parse(&restart) {
                Ok(v) => v,
                Err(err) => exit_supervisor_error(err),
            };
            let restart_window_duration =
                match ryo::supervisor::parse_since_duration(&restart_window) {
                    Ok(v) => v,
                    Err(err) => exit_supervisor_error(err),
                };

            let env_overrides = parse_env_overrides(&env).unwrap_or_else(|e| {
                eprintln!("{e}");
                std::process::exit(2);
            });

            let (host_override, port_override) =
                resolve_bind_overrides(None, port, runtime_yaml.as_ref().map(|(_, cfg)| cfg))
                    .unwrap_or_else(|e| {
                        eprintln!("Runtime config error: {e}");
                        std::process::exit(1);
                    });

            let (program, _) = get_program_from_file(&app).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });

            if print_config {
                print_effective_config(
                    &program,
                    host_override.clone(),
                    port_override,
                    runtime_yaml.as_ref().map(|(_, cfg)| cfg),
                );
                return;
            }

            // Validate server/runtime config before starting a background process.
            let _ =
                http_server::resolve_listen_addr(&program, host_override.clone(), port_override)
                    .unwrap_or_else(|e| {
                        eprintln!("Server config error: {e}");
                        std::process::exit(1);
                    });

            let resolved_config_path = runtime_yaml
                .as_ref()
                .map(|(p, _)| p.to_string_lossy().to_string());
            let effective_env_file = env_file.or_else(|| {
                runtime_yaml
                    .as_ref()
                    .and_then(|(_, cfg)| cfg.env_file.clone())
            });

            let cwd = cwd.or_else(|| {
                std::env::current_dir()
                    .ok()
                    .map(|p| p.to_string_lossy().to_string())
            });

            // default value for port is 8080
            let port = port_override.or(Some(8080));

            let up_opts = ryo::supervisor::UpOptions {
                name: app_name,
                app,
                port,
                cwd,
                env: env_overrides,
                env_file: effective_env_file,
                restart: restart_policy,
                max_restarts,
                restart_window: restart_window_duration,
                log_dir,
                config: resolved_config_path,
                verbose,
                admin,
            };

            if let Err(err) = ryo::supervisor::up(up_opts) {
                exit_supervisor_error(err);
            }
        }
        Commands::Ps => match ryo::supervisor::ps() {
            Ok(rows) => {
                // Compute cell values once
                let cells: Vec<[String; 7]> = rows
                    .iter()
                    .map(|row| {
                        [
                            row.name.clone(),
                            row.status.clone(),
                            row.pid.map(|v| v.to_string()).unwrap_or_else(|| "-".into()),
                            row.port
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                            row.uptime.clone().unwrap_or_else(|| "-".into()),
                            row.restarts.to_string(),
                            row.exit
                                .map(|v| v.to_string())
                                .unwrap_or_else(|| "-".into()),
                        ]
                    })
                    .collect();

                let headers = [
                    "NAME", "STATUS", "PID", "PORT", "UPTIME", "RESTARTS", "EXIT",
                ];

                // Compute dynamic column widths (max of header and all cells)
                let mut widths = headers.map(|h| h.len());
                for row in &cells {
                    for (i, cell) in row.iter().enumerate() {
                        widths[i] = widths[i].max(cell.len());
                    }
                }

                // Helper: build a horizontal border like ├─────┼─────┤
                let make_border = |left: &str, mid: &str, right: &str| -> String {
                    let segs: Vec<String> = widths.iter().map(|w| "─".repeat(w + 2)).collect();
                    format!("{}{}{}", left, segs.join(mid), right)
                };

                let top = make_border("┌", "┬", "┐");
                let sep = make_border("├", "┼", "┤");
                let bottom = make_border("└", "┴", "┘");

                // Print header
                println!("{}", top.bright_black());
                let header_line: Vec<String> = headers
                    .iter()
                    .zip(widths.iter())
                    .map(|(h, w)| format!(" {:<width$} ", h.bold().cyan(), width = w))
                    .collect();
                println!(
                    "{}{}{}",
                    "│".bright_black(),
                    header_line.join(&"│".bright_black().to_string()),
                    "│".bright_black()
                );
                println!("{}", sep.bright_black());

                // Print rows
                for row in &cells {
                    let status_colored = match row[1].to_lowercase().as_str() {
                        s if s.contains("run") || s.contains("online") || s.contains("active") => {
                            row[1].green().bold()
                        }
                        s if s.contains("stop") || s.contains("exit") || s.contains("dead") => {
                            row[1].red().bold()
                        }
                        s if s.contains("restart") || s.contains("pend") || s.contains("start") => {
                            row[1].yellow().bold()
                        }
                        _ => row[1].normal(),
                    };

                    // Highlight restarts if > 0
                    let restarts_colored = if row[5] != "0" {
                        row[5].yellow()
                    } else {
                        row[5].dimmed()
                    };

                    // Exit code: red if non-zero, dim if "-" or "0"
                    let exit_colored = match row[6].as_str() {
                        "-" | "0" => row[6].dimmed(),
                        _ => row[6].red().bold(),
                    };

                    let bar = "│".bright_black();
                    println!(
                        "{b} {:<w0$} {b} {:<w1$} {b} {:>w2$} {b} {:>w3$} {b} {:<w4$} {b} {:>w5$} {b} {:>w6$} {b}",
                        row[0].bold(),
                        status_colored,
                        row[2].blue(),
                        row[3].magenta(),
                        row[4],
                        restarts_colored,
                        exit_colored,
                        b = bar,
                        w0 = widths[0],
                        w1 = widths[1],
                        w2 = widths[2],
                        w3 = widths[3],
                        w4 = widths[4],
                        w5 = widths[5],
                        w6 = widths[6],
                    );
                }

                println!("{}", bottom.bright_black());
                println!("  {} process(es)", cells.len().to_string().bold());
            }
            Err(err) => exit_supervisor_error(err),
        },
        Commands::Status { name } => match ryo::supervisor::status_text(&name) {
            Ok(text) => println!("{}", text),
            Err(err) => exit_supervisor_error(err),
        },
        Commands::Inspect { name } => match ryo::supervisor::inspect_json(&name) {
            Ok(value) => println!(
                "{}",
                serde_json::to_string_pretty(&value).unwrap_or_else(|_| "{}".to_string())
            ),
            Err(err) => exit_supervisor_error(err),
        },
        Commands::Logs {
            name,
            follow,
            tail,
            since,
            stderr,
        } => {
            let since_duration = since
                .as_deref()
                .map(ryo::supervisor::parse_since_duration)
                .transpose()
                .unwrap_or_else(|err| exit_supervisor_error(err));

            let opts = ryo::supervisor::LogsOptions {
                follow,
                tail,
                since: since_duration,
                stderr_only: stderr,
            };
            if let Err(err) = ryo::supervisor::logs(&name, opts) {
                exit_supervisor_error(err);
            }
        }
        Commands::Stop { name } => {
            if let Err(err) = ryo::supervisor::stop(&name) {
                exit_supervisor_error(err);
            }
        }
        Commands::Restart { name } => {
            if let Err(err) = ryo::supervisor::restart(&name) {
                exit_supervisor_error(err);
            }
        }
        Commands::Rm { name } => {
            if let Err(err) = ryo::supervisor::remove(&name) {
                exit_supervisor_error(err);
            }
        }
        Commands::Service { command } => match command {
            ServiceCommands::Generate { target, name } => {
                if target != "systemd" {
                    eprintln!("unsupported service target '{target}' (expected 'systemd')");
                    std::process::exit(2);
                }
                match ryo::supervisor::generate_systemd(&name) {
                    Ok(unit) => println!("{}", unit),
                    Err(err) => exit_supervisor_error(err),
                }
            }
        },
        Commands::Supervise { name } => {
            if let Err(err) = ryo::supervisor::supervise(&name) {
                exit_supervisor_error(err);
            }
        }
        Commands::Build {
            file,
            output,
            allow_debug_lib,
        } => {
            let (program, resolver, module_loader) =
                get_program_for_build(&file).unwrap_or_else(|e| {
                    eprintln!("Semantic error: {}", e.message);
                    std::process::exit(1);
                });
            build_binary(
                program,
                resolver,
                module_loader,
                &file,
                output.as_deref(),
                allow_debug_lib,
            );
        }
        Commands::Call { file, method, path } => {
            let (program, resolver) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });
            execute_path(program, resolver, method, path).await;
        }
        Commands::PrintAst { file } => {
            let (program, _) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e);
                std::process::exit(1);
            });
            print_program(&program);
        }
        Commands::Format { file, stdin, check } => {
            let (source, path) = if stdin {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .unwrap_or_else(|e| {
                        eprintln!("Failed to read stdin: {e}");
                        std::process::exit(1);
                    });
                (buf, None)
            } else {
                let p = file.unwrap_or_else(|| {
                    eprintln!("Either provide a file path or use --stdin");
                    std::process::exit(1);
                });
                let src = std::fs::read_to_string(&p).unwrap_or_else(|e| {
                    eprintln!("Cannot read {p}: {e}");
                    std::process::exit(1);
                });
                (src, Some(p))
            };
            let formatted = fmt::format_source(&source);
            if check {
                if formatted != source {
                    std::process::exit(1);
                }
            } else if stdin {
                print!("{formatted}");
            } else if let Some(p) = path {
                std::fs::write(&p, &formatted).unwrap_or_else(|e| {
                    eprintln!("Cannot write {p}: {e}");
                    std::process::exit(1);
                });
                println!("Formatted {p}");
            }
        }
        Commands::Lsp => {
            ryo::lsp::run_lsp().unwrap_or_else(|e| {
                eprintln!("LSP error: {e}");
                std::process::exit(1);
            });
        }
        Commands::Test {
            file,
            filter,
            serial,
            timeout,
            verbose,
            fail_fast,
        } => {
            use ryo::runtime::test_runner::{TestRunConfig, run_tests};

            let target = file.unwrap_or_else(|| ".".to_string());

            // Collect .ryo files to test
            let paths = collect_test_files(&target);
            if paths.is_empty() {
                eprintln!("No .ryo test files found in '{target}'");
                std::process::exit(1);
            }

            let config = TestRunConfig {
                filter,
                serial,
                default_timeout_ms: timeout,
                verbose,
                fail_fast,
            };

            let mut total_passed = 0usize;
            let mut total_failed = 0usize;
            let mut any_failure = false;

            for path in &paths {
                let (program, resolver) = get_program_from_file(path).unwrap_or_else(|e| {
                    eprintln!("Semantic error in {path}: {}", e.message);
                    std::process::exit(1);
                });

                if program.tests.is_empty() {
                    continue;
                }

                if paths.len() > 1 && verbose {
                    println!("\n  {path}");
                }

                let summary = run_tests(&program, &resolver, &config).await;
                total_passed += summary.passed();
                total_failed += summary.failed();
                if !summary.all_passed() {
                    any_failure = true;
                    if fail_fast {
                        break;
                    }
                }
            }

            if paths.len() > 1 {
                println!();
                if total_failed == 0 {
                    println!(
                        "  \x1b[32m{total_passed} passed\x1b[0m · 0 failed · {} total",
                        total_passed + total_failed
                    );
                } else {
                    println!(
                        "  \x1b[32m{total_passed} passed\x1b[0m · \x1b[31m{total_failed} failed\x1b[0m · {} total",
                        total_passed + total_failed
                    );
                }
            }

            if any_failure {
                std::process::exit(1);
            }
        }
        Commands::Check { file, config } => {
            run_check(&file, config.as_deref());
        }
        Commands::PrintConfig {
            file,
            config,
            host,
            port,
        } => {
            run_print_config(&file, config.as_deref(), host, port);
        }
        Commands::Version => {
            run_version();
        }
        Commands::Migrate { command } => {
            run_migrate(command);
        }
        Commands::Secret { command } => {
            run_secret(command);
        }
    }
}

fn run_check(file: &str, config: Option<&str>) {
    let runtime_yaml = load_runtime_yaml(config).unwrap_or_else(|e| {
        eprintln!("Runtime config error: {e}");
        std::process::exit(1);
    });

    if let Some((path, cfg)) = &runtime_yaml
        && let Err(e) =
            load_env_file_if_present(cfg, path.parent().unwrap_or_else(|| Path::new(".")))
    {
        eprintln!("Runtime config error: {e}");
        std::process::exit(1);
    }

    let (program, _resolver) = get_program_from_file(file).unwrap_or_else(|e| {
        eprintln!("Semantic error: {}", e.message);
        std::process::exit(1);
    });

    let (_host_override, _port_override) =
        resolve_bind_overrides(None, None, runtime_yaml.as_ref().map(|(_, cfg)| cfg))
            .unwrap_or_else(|e| {
                eprintln!("Runtime config error: {e}");
                std::process::exit(1);
            });

    if let Err(e) = http_server::resolve_listen_addr(&program, None, None) {
        eprintln!("Server config error: {e}");
        std::process::exit(1);
    }

    println!("ok: {file}");
    if let Some((path, _)) = runtime_yaml {
        println!("ok: {}", path.display());
    }
}

fn run_print_config(file: &str, config: Option<&str>, host: Option<String>, port: Option<u16>) {
    let runtime_yaml = load_runtime_yaml(config).unwrap_or_else(|e| {
        eprintln!("Runtime config error: {e}");
        std::process::exit(1);
    });

    if let Some((path, cfg)) = &runtime_yaml
        && let Err(e) =
            load_env_file_if_present(cfg, path.parent().unwrap_or_else(|| Path::new(".")))
    {
        eprintln!("Runtime config error: {e}");
        std::process::exit(1);
    }

    let (host_override, port_override) =
        resolve_bind_overrides(host, port, runtime_yaml.as_ref().map(|(_, cfg)| cfg))
            .unwrap_or_else(|e| {
                eprintln!("Runtime config error: {e}");
                std::process::exit(1);
            });

    let (program, _resolver) = get_program_from_file(file).unwrap_or_else(|e| {
        eprintln!("Semantic error: {}", e.message);
        std::process::exit(1);
    });

    print_effective_config(
        &program,
        host_override,
        port_override,
        runtime_yaml.as_ref().map(|(_, cfg)| cfg),
    );
}

fn run_version() {
    let pkg = env!("CARGO_PKG_VERSION");
    let sha = env!("RYO_BUILD_SHA");
    let epoch: i64 = env!("RYO_BUILD_EPOCH").parse().unwrap_or(0);
    let iso = iso8601_utc(epoch);
    println!("ryo {pkg}");
    println!("commit: {sha}");
    println!("built:  {iso} (epoch {epoch})");
    println!("target: {}", std::env::consts::ARCH);
    println!("os:     {}", std::env::consts::OS);
}

/// Format a Unix epoch as `YYYY-MM-DDTHH:MM:SSZ` without pulling a date crate.
///
/// The algorithm is the civil-from-days conversion from Howard Hinnant's
/// public-domain `date` library — correct for all dates after 0000-03-01.
fn iso8601_utc(secs: i64) -> String {
    let days = secs.div_euclid(86_400);
    let sod = secs.rem_euclid(86_400);
    let hh = sod / 3600;
    let mm = (sod % 3600) / 60;
    let ss = sod % 60;

    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = if m <= 2 { y + 1 } else { y };

    format!("{year:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}Z")
}

fn run_migrate(command: MigrateCommands) {
    match command {
        MigrateCommands::Up {
            dir,
            database_url,
            dry_run,
        } => {
            if let Err(e) = ryo::migrate::up(&dir, database_url.as_deref(), dry_run) {
                eprintln!("migrate up failed: {e}");
                std::process::exit(1);
            }
        }
        MigrateCommands::Down {
            dir,
            database_url,
            dry_run,
        } => {
            if let Err(e) = ryo::migrate::down(&dir, database_url.as_deref(), dry_run) {
                eprintln!("migrate down failed: {e}");
                std::process::exit(1);
            }
        }
        MigrateCommands::Status { dir, database_url } => {
            if let Err(e) = ryo::migrate::status(&dir, database_url.as_deref()) {
                eprintln!("migrate status failed: {e}");
                std::process::exit(1);
            }
        }
        MigrateCommands::New { name, dir } => {
            if let Err(e) = ryo::migrate::new_pair(&dir, &name) {
                eprintln!("migrate new failed: {e}");
                std::process::exit(1);
            }
        }
    }
}

fn run_secret(command: SecretCommands) {
    use ryo_builtins::secrets;

    match command {
        SecretCommands::GenKey => {
            let key = secrets::gen_key();
            println!("{}", hex::encode(key));
        }
        SecretCommands::Seal { value, master_key } => {
            let key_hex = master_key
                .or_else(|| std::env::var("RYO_MASTER_KEY").ok())
                .unwrap_or_else(|| {
                    eprintln!(
                        "error: master key not provided — set RYO_MASTER_KEY or pass --master-key\n\
                         Tip: generate one with: ryo secret gen-key"
                    );
                    std::process::exit(1);
                });
            let master = secrets::parse_master_key(&key_hex).unwrap_or_else(|e| {
                eprintln!("error: {e}");
                std::process::exit(1);
            });
            let blob = secrets::seal(&master, value.as_bytes());
            println!("{blob}");
        }
        SecretCommands::Unseal { blob, master_key } => {
            let key_hex = master_key
                .or_else(|| std::env::var("RYO_MASTER_KEY").ok())
                .unwrap_or_else(|| {
                    eprintln!(
                        "error: master key not provided — set RYO_MASTER_KEY or pass --master-key"
                    );
                    std::process::exit(1);
                });
            let master = secrets::parse_master_key(&key_hex).unwrap_or_else(|e| {
                eprintln!("error: {e}");
                std::process::exit(1);
            });
            match secrets::unseal(&master, blob.trim()) {
                Ok(plaintext) => println!("{plaintext}"),
                Err(e) => {
                    eprintln!("error: {e}");
                    std::process::exit(1);
                }
            }
        }
    }
}

/// Collect `.ryo` files for testing. If `target` is a file, return it directly.
/// If a directory, recursively find all `*_test.ryo` files and files in `tests/` dirs.
fn collect_test_files(target: &str) -> Vec<String> {
    let path = std::path::Path::new(target);
    if path.is_file() {
        return vec![target.to_string()];
    }
    if !path.is_dir() {
        return vec![];
    }

    let mut files = Vec::new();
    collect_ryo_files_recursive(path, &mut files);
    files.sort();
    files
}

fn collect_ryo_files_recursive(dir: &std::path::Path, out: &mut Vec<String>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // Skip target/ and hidden directories
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') || name_str == "target" {
                continue;
            }
            collect_ryo_files_recursive(&path, out);
        } else if let Some(ext) = path.extension()
            && ext == "ryo"
        {
            // Include files named *_test.ryo, or any .ryo files in a tests/ directory
            let file_name = path.file_name().unwrap_or_default().to_string_lossy();
            let in_tests_dir = path
                .parent()
                .and_then(|p| p.file_name())
                .map(|n| n == "tests")
                .unwrap_or(false);
            if file_name.ends_with("_test.ryo") || in_tests_dir {
                out.push(path.to_string_lossy().to_string());
            }
        }
    }
}
