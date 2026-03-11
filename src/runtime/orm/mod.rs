/// Ryo ORM runtime registry.
///
/// Stores per-model metadata (table name, primary-key field, fields, relations)
/// and the global database connection so that ORM builtins can issue SQL
/// without needing the caller to pass a connection handle each time.
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use crate::runtime::value::Value;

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
}

impl OrmModelMeta {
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
    /// Cloneable Value::Resource(Database) set at server startup.
    pub db_value: Option<Value>,
}

impl OrmRegistry {
    fn new() -> Self {
        Self {
            models: HashMap::new(),
            db_value: None,
        }
    }
}

static REGISTRY: OnceLock<Arc<Mutex<OrmRegistry>>> = OnceLock::new();

fn registry() -> &'static Arc<Mutex<OrmRegistry>> {
    REGISTRY.get_or_init(|| Arc::new(Mutex::new(OrmRegistry::new())))
}

/// Register an ORM model. Called during server startup from server.rs.
pub fn register_model(name: impl Into<String>, meta: OrmModelMeta) {
    registry().lock().unwrap().models.insert(name.into(), meta);
}

/// Store the database connection Value so ORM builtins can use it.
pub fn set_connection(db: Value) {
    registry().lock().unwrap().db_value = Some(db);
}

/// Retrieve the stored database connection (cloned). Returns `None` if not set.
pub fn get_connection() -> Option<Value> {
    registry().lock().unwrap().db_value.clone()
}

/// Retrieve a copy of a model's metadata.
pub fn get_model(name: &str) -> Option<OrmModelMeta> {
    registry().lock().unwrap().models.get(name).cloned()
}

/// Return all registered model names (for inspection / debugging).
pub fn all_model_names() -> Vec<String> {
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
        }
    }
}
