//! Central config service registry for Ryo's `config <kind> [<name>] { ... }` system.
//!
//! ## Architecture
//!
//! At server startup, `server.rs` evaluates each `config` declaration's entries
//! using the lightweight declarative evaluator [`eval_config_value`]. The resulting
//! key/value maps are registered here by `(kind, name)`.
//!
//! The executor resolves `database`, `cache`, `queue`, `storage` identifiers to
//! `ConfigServiceNs` resources (similar to `MailNs`), and member access like
//! `database.reports` to `ConfigServiceClient` resources.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::compiler::ast::{ConfigEntry, ExprKind};
use crate::runtime::value::Value;

// ── Config entry (evaluated) ─────────────────────────────────────────────────

/// A flattened, evaluated config entry: all env()/secret() calls resolved.
#[derive(Debug, Clone)]
pub enum ConfigValue {
    Str(String),
    Num(f64),
    Bool(bool),
    Null,
    List(Vec<ConfigValue>),
    Map(HashMap<String, ConfigValue>),
    // TODO: Accept secret keys at boot -> decrypt it.
    Secret(String),
}

impl ConfigValue {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            ConfigValue::Str(s) | ConfigValue::Secret(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_num(&self) -> Option<f64> {
        match self {
            ConfigValue::Num(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            ConfigValue::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn to_value(&self) -> Value {
        match self {
            ConfigValue::Str(s) => Value::str(s),
            ConfigValue::Num(n) => Value::number(*n),
            ConfigValue::Bool(b) => Value::bool_(*b),
            ConfigValue::Null => Value::null(),
            ConfigValue::Secret(_) => Value::str("[redacted]"),
            ConfigValue::List(items) => {
                let vals: Vec<Value> = items.iter().map(|v| v.to_value()).collect();
                Value::list(vals)
            }
            ConfigValue::Map(map) => {
                let pairs: HashMap<Arc<str>, Value> = map
                    .iter()
                    .map(|(k, v)| (Arc::<str>::from(k.as_str()), v.to_value()))
                    .collect();
                Value::map(pairs)
            }
        }
    }
}

// ── Evaluated config service ─────────────────────────────────────────────────

/// A fully evaluated config service instance, ready for runtime use.
#[derive(Debug, Clone)]
pub struct ConfigService {
    pub kind: String,
    pub name: String,
    /// Flat key→value for top-level fields.
    pub fields: HashMap<String, ConfigValue>,
    /// Sub-blocks: e.g. `smtp { host: "..." }` → ("smtp", None, { host: ... })
    pub blocks: Vec<(String, Option<String>, HashMap<String, ConfigValue>)>,
    /// Whether this is a test-only config.
    pub test_only: bool,
}

impl ConfigService {
    /// Get a top-level field value.
    pub fn get(&self, key: &str) -> Option<&ConfigValue> {
        self.fields.get(key)
    }

    /// Get a string field or return a default.
    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.fields.get(key).and_then(|v| v.as_str())
    }

    /// Get a number field.
    pub fn get_num(&self, key: &str) -> Option<f64> {
        self.fields.get(key).and_then(|v| v.as_num())
    }

    /// Get a bool field.
    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.fields.get(key).and_then(|v| v.as_bool())
    }

    /// Get a sub-block's fields by block name.
    pub fn get_block(&self, block_name: &str) -> Option<&HashMap<String, ConfigValue>> {
        self.blocks
            .iter()
            .find(|(n, _, _)| n == block_name)
            .map(|(_, _, fields)| fields)
    }

    /// Get the driver string (common across database/cache/queue).
    pub fn driver(&self) -> Option<&str> {
        self.get_str("driver")
    }
}

// ── Registry ─────────────────────────────────────────────────────────────────

/// Key: (kind, name). Name is "default" for unnamed configs.
type RegistryMap = HashMap<(String, String), ConfigService>;

static REGISTRY: OnceLock<Arc<Mutex<RegistryMap>>> = OnceLock::new();

fn registry() -> &'static Arc<Mutex<RegistryMap>> {
    REGISTRY.get_or_init(|| Arc::new(Mutex::new(HashMap::new())))
}

/// Register an evaluated config service. Called during server boot.
pub fn register(svc: ConfigService) {
    let key = (svc.kind.clone(), svc.name.clone());
    let mut reg = registry().lock().unwrap();
    reg.insert(key, svc);
}

/// Look up a config service by (kind, name).
pub fn get(kind: &str, name: &str) -> Option<ConfigService> {
    let reg = registry().lock().unwrap();
    reg.get(&(kind.to_string(), name.to_string())).cloned()
}

/// Check if a kind has any registered config services.
pub fn has_kind(kind: &str) -> bool {
    let reg = registry().lock().unwrap();
    reg.keys().any(|(k, _)| k == kind)
}

/// Get all config service names for a given kind.
pub fn names_for_kind(kind: &str) -> Vec<String> {
    let reg = registry().lock().unwrap();
    reg.keys()
        .filter(|(k, _)| k == kind)
        .map(|(_, n)| n.clone())
        .collect()
}

/// Check if a kind has a default (unnamed) config.
pub fn has_default(kind: &str) -> bool {
    let reg = registry().lock().unwrap();
    reg.contains_key(&(kind.to_string(), "default".to_string()))
}

/// Get the ordered list of all registered services for teardown.
/// Returns in registration order (caller should reverse for teardown).
pub fn all_services() -> Vec<(String, String)> {
    let reg = registry().lock().unwrap();
    reg.keys().cloned().collect()
}

/// Clear all registrations (used in tests / between server runs).
pub fn clear() {
    let mut reg = registry().lock().unwrap();
    reg.clear();
}

/// Graceful shutdown of all config services.
/// 1. Closes persistent SQLite config connections.
/// 2. Clears in-memory cache entries for each registered cache config.
/// 3. Clears in-memory queue entries for each registered queue config.
/// 4. Clears the registry itself.
pub fn shutdown_all() {
    // Close all SQLite config connections
    crate::runtime::builtins::db::sqlite::close_all_config_connections();
    // Drop pooled Postgres + MySQL connections.
    crate::runtime::builtins::db::postgres::close_all_config_pools();
    crate::runtime::builtins::db::mysql::close_all_config_pools();

    // Clear per-kind in-memory resources
    let services = all_services();
    for (kind, name) in &services {
        match crate::runtime::protocol::ConfigKind::parse(kind.as_str()) {
            Some(crate::runtime::protocol::ConfigKind::Cache) => {
                crate::runtime::config_drivers::memory_cache::clear(name);
            }
            Some(crate::runtime::protocol::ConfigKind::Queue) => {
                crate::runtime::config_drivers::memory_queue::clear(name, None);
            }
            _ => {}
        }
    }

    // Clear the registry itself
    clear();
}

// ── Built-in kind names ──────────────────────────────────────────────────────

/// The set of built-in config kinds that the compiler knows about.
pub const BUILTIN_KINDS: &[&str] = &["database", "mail", "cache", "queue", "storage", "secrets"];

/// Check if a kind is a built-in kind.
pub fn is_builtin_kind(kind: &str) -> bool {
    BUILTIN_KINDS.contains(&kind)
}

// ── Declarative evaluator ────────────────────────────────────────────────────

/// Evaluate a declarative config expression to a [`ConfigValue`].
/// Only handles: string/number/bool/null literals, env(), secret(), lists, maps.
/// This is the boot-time evaluator for config blocks.
pub fn eval_config_value(expr: &crate::compiler::ast::Expr) -> Result<ConfigValue, String> {
    match &expr.kind {
        ExprKind::Str(s) => Ok(ConfigValue::Str(s.clone())),
        ExprKind::Number(n) => Ok(ConfigValue::Num(*n)),
        ExprKind::Bool(b) => Ok(ConfigValue::Bool(*b)),
        ExprKind::Null => Ok(ConfigValue::Null),

        ExprKind::Call(callee, args) => {
            if let ExprKind::Ident(fn_name) = &callee.kind {
                match fn_name.as_str() {
                    "env" => {
                        let key = args
                            .first()
                            .and_then(|a| {
                                if let ExprKind::Str(s) = &a.expr().kind {
                                    Some(s.clone())
                                } else {
                                    None
                                }
                            })
                            .ok_or_else(|| "env() requires a string key argument".to_string())?;

                        match std::env::var(&key) {
                            Ok(val) => Ok(ConfigValue::Str(val)),
                            Err(_) => {
                                // Check for fallback/default argument
                                if let Some(fallback) = args.get(1) {
                                    eval_config_value(fallback.expr())
                                } else {
                                    Err(format!(
                                        "E-CONFIG-020: required env var '{}' is missing at boot",
                                        key
                                    ))
                                }
                            }
                        }
                    }
                    "secret" => {
                        let key = args
                            .first()
                            .and_then(|a| {
                                if let ExprKind::Str(s) = &a.expr().kind {
                                    Some(s.clone())
                                } else {
                                    None
                                }
                            })
                            .ok_or_else(|| "secret() requires a string key argument".to_string())?;

                        match crate::runtime::builtins::secrets::resolve(&key) {
                            Ok(Some(val)) => Ok(ConfigValue::Secret(val)),
                            Ok(None) => Err(format!(
                                "E-CONFIG-024: required secret '{key}' is missing at boot"
                            )),
                            Err(e) => Err(e),
                        }
                    }
                    other => Err(format!(
                        "E-CONFIG-010: function '{}' is not allowed in config blocks",
                        other
                    )),
                }
            } else {
                Err("E-CONFIG-010: non-declarative expression in config block".to_string())
            }
        }

        ExprKind::List(items) => {
            let mut vals = Vec::new();
            for item in items {
                vals.push(eval_config_value(item)?);
            }
            Ok(ConfigValue::List(vals))
        }

        ExprKind::Map(pairs) => {
            let mut map = HashMap::new();
            for (k, v) in pairs {
                let key = match k {
                    crate::compiler::ast::MapKey::Ident(s)
                    | crate::compiler::ast::MapKey::Str(s) => s.clone(),
                };
                map.insert(key, eval_config_value(v)?);
            }
            Ok(ConfigValue::Map(map))
        }

        ExprKind::Unary(crate::compiler::ast::UnOp::Neg, inner) => {
            let val = eval_config_value(inner)?;
            match val {
                ConfigValue::Num(n) => Ok(ConfigValue::Num(-n)),
                _ => Err("E-CONFIG-010: negation only allowed on numbers".to_string()),
            }
        }

        _ => Err("E-CONFIG-010: non-declarative expression in config block".to_string()),
    }
}

/// Evaluate all entries in a config block into a flat field map + sub-blocks list.
pub fn eval_config_entries(
    entries: &[ConfigEntry],
) -> Result<
    (
        HashMap<String, ConfigValue>,
        Vec<(String, Option<String>, HashMap<String, ConfigValue>)>,
    ),
    String,
> {
    let mut fields = HashMap::new();
    let mut blocks = Vec::new();

    for entry in entries {
        match entry {
            ConfigEntry::Field { key, value } => {
                let val = eval_config_value(value)?;
                fields.insert(key.clone(), val);
            }
            ConfigEntry::Block {
                name,
                label,
                entries: sub_entries,
            } => {
                let mut sub_fields = HashMap::new();
                for sub in sub_entries {
                    match sub {
                        ConfigEntry::Field { key, value } => {
                            let val = eval_config_value(value)?;
                            sub_fields.insert(key.clone(), val);
                        }
                        ConfigEntry::Block { .. } => {
                            // Nested sub-blocks within sub-blocks — flatten into the sub-block
                            // For now, only one level of nesting is supported
                        }
                    }
                }
                blocks.push((name.clone(), label.clone(), sub_fields));
            }
        }
    }

    Ok((fields, blocks))
}

/// Build a ConfigService from a ConfigDecl, evaluating all entries.
pub fn build_from_decl(decl: &crate::compiler::ast::ConfigDecl) -> Result<ConfigService, String> {
    let (fields, blocks) = eval_config_entries(&decl.entries)?;
    Ok(ConfigService {
        kind: decl.kind.clone(),
        name: decl.name.clone().unwrap_or_else(|| "default".to_string()),
        fields,
        blocks,
        test_only: decl.test_only,
    })
}
