/// Ryo ORM runtime registry.
///
/// Stores per-model metadata (table name, primary-key field, fields, relations)
/// and the global database connection so that ORM builtins can issue SQL
/// without needing the caller to pass a connection handle each time.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use ryo_value::value::Value;

pub mod cache;
pub mod flight;
pub mod sql;

// ── Model metadata ────────────────────────────────────────────

#[derive(Clone, Debug)]
pub enum OrmRelationKind {
    HasMany,
    BelongsTo,
    HasOne,
}

#[derive(Clone, Debug)]
pub struct OrmRelation {
    pub field: String,
    pub kind: OrmRelationKind,
    pub target: String,
    pub fk: String,
}

/// What a committed write does to a cached node (spec/trees-ryo.md §6.4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OrmWriteStrategy {
    /// Re-read the row and replace the node (warm). Default.
    #[default]
    Refresh,
    /// Delete the node; the next read repopulates lazily.
    Evict,
}

/// How a model's cache learns about writes (spec/trees-ryo.md §9.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum OrmTrack {
    /// Best in-process tracking for the driver. Default. (Equivalent to `Hook`
    /// today; DB-trigger/CDC feeds for out-of-process writers are not wired yet.)
    #[default]
    Auto,
    /// In-process only: ORM writes + raw writes on this process invalidate.
    Hook,
    /// DB triggers / CDC feed (not yet implemented — treated as `Auto`).
    Trigger,
    /// No automatic invalidation; coherence is TTL-only. Reads still cache.
    Off,
}

/// Relational-cache configuration for a model, from its `cache { }` block.
#[derive(Clone, Debug)]
pub struct OrmCacheConfig {
    /// Per-node TTL in milliseconds (`None` = service default / no expiry).
    pub ttl_ms: Option<u64>,
    /// Write strategy applied after a committed write.
    pub write: OrmWriteStrategy,
    /// Compile-time schema fingerprint, embedded in keys so a schema change
    /// makes prior entries unreachable (spec §3.7, §8.4).
    pub schema_fp: u32,
    /// Change-tracking mode (§9.2). `Off` disables write-driven invalidation.
    pub track: OrmTrack,
}

#[derive(Clone, Debug)]
pub struct OrmModelMeta {
    /// SQL table name (e.g. `"users"`).
    pub table: String,
    /// The field name that is the primary key (default: `"id"`).
    pub primary_key: String,
    /// Whether the primary key is auto-incremented (omit on INSERT).
    pub auto_increment_pk: bool,
    /// Ordered list of column/field names declared on the struct.
    pub fields: Vec<String>,
    /// Relation declarations.
    pub relations: Vec<OrmRelation>,
    /// Relational-cache config (`None` = caching disabled for this model).
    pub cache: Option<OrmCacheConfig>,
    /// Name of the optimistic-version column, if the struct declares one
    /// (a field literally named `version`). Powers the populate guard (§7.2).
    pub version_field: Option<String>,
}

/// Compute a stable schema fingerprint from the cached field and relation set.
/// Embedded in node/collection keys so schema evolution auto-invalidates (§8.4).
pub fn schema_fingerprint(fields: &[String], relations: &[OrmRelation]) -> u32 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for f in fields {
        f.hash(&mut h);
    }
    for r in relations {
        r.field.hash(&mut h);
        r.target.hash(&mut h);
        r.fk.hash(&mut h);
    }
    (h.finish() & 0xFFFF_FFFF) as u32
}

impl OrmModelMeta {
    /// Whether writes should invalidate this model's cache (§9.2). False when the
    /// model is uncached or declares `track off` (coherence is then TTL-only).
    pub fn tracking_enabled(&self) -> bool {
        self.cache
            .as_ref()
            .map(|c| c.track != OrmTrack::Off)
            .unwrap_or(false)
    }

    /// Return the list of non-PK fields, or all fields if the PK is not in the list.
    pub fn insert_fields(&self) -> Vec<&str> {
        if self.auto_increment_pk {
            self.fields
                .iter()
                .filter(|f| f.as_str() != self.primary_key.as_str())
                .map(|f| f.as_str())
                .collect()
        } else {
            self.fields.iter().map(|f| f.as_str()).collect()
        }
    }
}

// ── Global registry ───────────────────────────────────────────

pub struct OrmRegistry {
    pub models: HashMap<String, OrmModelMeta>,
    /// Reverse index `lowercased table name → model name`, used by change
    /// tracking to map a raw/bulk write's target table back to its model (§9).
    pub tables: HashMap<String, String>,
    /// Cloneable Value::Resource(Database) set at server startup.
    pub db_value: Option<Value>,
}

impl OrmRegistry {
    fn new() -> Self {
        Self {
            models: HashMap::new(),
            tables: HashMap::new(),
            db_value: None,
        }
    }
}

static REGISTRY: OnceLock<Arc<Mutex<OrmRegistry>>> = OnceLock::new();

fn registry() -> &'static Arc<Mutex<OrmRegistry>> {
    REGISTRY.get_or_init(|| Arc::new(Mutex::new(OrmRegistry::new())))
}

// ── Frozen (lock-free) snapshot for the hot path ──────────────

struct FrozenOrm {
    models: HashMap<String, OrmModelMeta>,
    tables: HashMap<String, String>,
    db_value: Option<Value>,
}

// SAFETY: Value is Send+Sync (asserted elsewhere); HashMap is Send+Sync.
unsafe impl Send for FrozenOrm {}
unsafe impl Sync for FrozenOrm {}

static FROZEN: OnceLock<FrozenOrm> = OnceLock::new();

/// Freeze the ORM registry into an immutable snapshot for lock-free reads.
/// Called once after all models are registered during server startup.
/// After this, `get_model()` and `get_connection()` bypass the Mutex entirely.
pub fn freeze() {
    let reg = registry().lock().unwrap();
    let _ = FROZEN.set(FrozenOrm {
        models: reg.models.clone(),
        tables: reg.tables.clone(),
        db_value: reg.db_value.clone(),
    });
}

/// Register an ORM model. Called during server startup from server.rs.
pub fn register_model(name: impl Into<String>, meta: OrmModelMeta) {
    let name = name.into();
    let mut reg = registry().lock().unwrap();
    // Only index the table for change tracking when tracking is enabled, so raw
    // writes to a `track off` (or uncached) model's table are left alone (§9.2).
    if meta.tracking_enabled() {
        reg.tables
            .insert(meta.table.to_ascii_lowercase(), name.clone());
    }
    reg.models.insert(name, meta);
}

/// Map a (lower-cased) table name back to its model, for change tracking (§9).
/// After `freeze()`, this is lock-free (reads from the immutable snapshot).
pub fn model_for_table(table: &str) -> Option<String> {
    let lower = table.to_ascii_lowercase();
    if let Some(frozen) = FROZEN.get() {
        return frozen.tables.get(&lower).cloned();
    }
    registry().lock().unwrap().tables.get(&lower).cloned()
}

/// Store the database connection Value so ORM builtins can use it.
pub fn set_connection(db: Value) {
    registry().lock().unwrap().db_value = Some(db);
}

/// Retrieve the stored database connection (cloned). Returns `None` if not set.
/// After `freeze()`, this is lock-free (reads from the immutable snapshot).
pub fn get_connection() -> Option<Value> {
    if let Some(frozen) = FROZEN.get() {
        return frozen.db_value.clone();
    }
    registry().lock().unwrap().db_value.clone()
}

/// Retrieve a copy of a model's metadata.
/// After `freeze()`, this is lock-free (reads from the immutable snapshot).
pub fn get_model(name: &str) -> Option<OrmModelMeta> {
    if let Some(frozen) = FROZEN.get() {
        return frozen.models.get(name).cloned();
    }
    registry().lock().unwrap().models.get(name).cloned()
}

/// Return all registered model names (for inspection / debugging).
pub fn all_model_names() -> Vec<String> {
    if let Some(frozen) = FROZEN.get() {
        return frozen.models.keys().cloned().collect();
    }
    registry().lock().unwrap().models.keys().cloned().collect()
}

// ── QueryBuilder state (stored in a Resource handle) ─────────

#[derive(Debug, Clone)]
pub struct Condition {
    pub field: String,
    pub op: String,
    pub value: Value,
}

#[derive(Debug)]
pub struct QueryBuilderState {
    pub model_name: String,
    pub conditions: Vec<Condition>,
    pub order_by: Option<(String, String)>, // (field, "asc"|"desc")
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub with_relations: Vec<String>,
    /// Per-call-site collection TTL override in ms (a fetch-block `ttl:` arg),
    /// taking precedence over the model TTL (§4.6, §5.9).
    pub ttl_ms: Option<u64>,
}

impl QueryBuilderState {
    pub fn new(model_name: impl Into<String>) -> Self {
        Self {
            model_name: model_name.into(),
            conditions: Vec::new(),
            order_by: None,
            limit: None,
            offset: None,
            with_relations: Vec::new(),
            ttl_ms: None,
        }
    }
}
