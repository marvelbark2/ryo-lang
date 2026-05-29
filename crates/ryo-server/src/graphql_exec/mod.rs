//! Minimal GraphQL query parser + executor.
//!
//! Pairs with [`crate::graphql`] (transport) and the schema parsed by
//! [`ryo_compiler::parser::Parser::parse_graphql_decl`].
//!
//! Scope (v0):
//! - Parses GraphQL query documents: operation type + name, variable refs,
//!   nested selection sets with field args.
//! - Executes selections against the static schema declared inside
//!   `graphql "/path" { query { ... } mutation { ... } }`.
//! - Resolvers are JSON-literal expressions captured at parse time.
//! - Supports simple top-level loader-backed fields declared as
//!   `... { load LoaderName { key: argName } }`.
//!
//! Out of scope (future slices): fragments, directives, aliases, variables of
//! complex shapes, custom scalar coercion, type-system enforcement, Ryo block
//! resolvers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use serde_json::{Map, Value as JsonValue};

use crate::graphql::GraphqlHttpRequest;
use ryo_compiler::ast::{
    GraphqlAuthDenied, GraphqlAuthKind, GraphqlCustomScalarDecl, GraphqlDecl, GraphqlEnumDecl,
    GraphqlFieldLoaderRef, GraphqlInputDecl, GraphqlInterfaceDecl, GraphqlLoaderDecl,
    GraphqlObjectDecl, GraphqlSchema, GraphqlSchemaField, GraphqlTypeRef, GraphqlUnionDecl,
    GraphqlValidator,
};
use ryo_runtime::exec::{Executor, VarRef};
use ryo_value::functions::FunctionRegistry;
use ryo_value::value::Value;

/// Convert a `serde_json::Value` into a runtime `Value`. Used to bind
/// `keys` into a loader's executor scope before running the body.
fn json_to_runtime_value(v: &JsonValue) -> Value {
    match v {
        JsonValue::Null => Value::null(),
        JsonValue::Bool(b) => Value::bool_(*b),
        JsonValue::Number(n) => {
            if let Some(i) = n.as_i64() {
                Value::number(i as f64)
            } else if let Some(f) = n.as_f64() {
                Value::number(f)
            } else {
                Value::null()
            }
        }
        JsonValue::String(s) => Value::str(s),
        JsonValue::Array(arr) => Value::list(arr.iter().map(json_to_runtime_value).collect()),
        JsonValue::Object(obj) => {
            let mut map = HashMap::new();
            for (k, val) in obj {
                map.insert(Arc::from(k.as_str()), json_to_runtime_value(val));
            }
            Value::map(map)
        }
    }
}

/// Bridge that lets the GraphQL executor re-evaluate loader `resolve { ... }`
/// blocks per request (GQ3.9). Cloned once at boot and stashed on
/// `ServerContext`; the HTTP handler uses it to materialize live loader entries
/// before invoking the (still-sync) field executor.
#[derive(Clone)]
pub struct GraphqlExecBridge {
    pub funcs: Arc<FunctionRegistry>,
    pub flat_res: Arc<[Option<VarRef>]>,
    pub flat_call: Arc<[Option<usize>]>,
    pub state: Option<Arc<HashMap<String, Value>>>,
    pub module_bindings: Arc<Vec<(String, Vec<String>)>>,
}

/// Per-loader, per-request entries map (key string → JSON value), keyed by
/// loader name. Populated by [`pre_resolve_loaders`].
pub type LoaderOverrides = HashMap<String, Map<String, JsonValue>>;

/// Per-request top-level field results (top-level field name → JSON value).
/// Populated by [`pre_resolve_fields`] from each top-level query/paginate
/// `resolve { ... }` body that the request actually selects. Replaces the
/// boot-hydrated `field.default` snapshot for live data.
pub type FieldOverrides = HashMap<String, JsonValue>;

/// Run every selected top-level query/paginate field's `resolve_body` once
/// per HTTP request, with declared args (and their `$variable` references,
/// already coerced) bound into the resolver's executor scope so the body
/// can read them by name. Mutations are deliberately not pre-resolved —
/// they execute during the request pipeline so side effects fire in
/// selection order.
async fn pre_resolve_fields(
    decl: &GraphqlDecl,
    bridge: &GraphqlExecBridge,
    op: &OperationDef,
    coerced_variables: &Map<String, JsonValue>,
    type_index: &TypeIndex<'_>,
) -> FieldOverrides {
    let mut out = FieldOverrides::new();
    let pool: &[GraphqlSchemaField] = match op.op_type {
        OperationType::Query => &decl.schema.queries,
        OperationType::Mutation => return out,
        OperationType::Subscription => return out,
    };

    for sel in &op.selection_set {
        if sel.name.starts_with("__") {
            continue;
        }
        let Some(field) = pool.iter().find(|f| f.name == sel.name) else {
            continue;
        };
        let Some(body) = field.resolve_body.as_ref() else {
            continue;
        };

        // Coerce the selection's args (literals + $variables) into a JSON
        // map. Errors are swallowed here — the sync executor re-runs the
        // same coercion and surfaces the diagnostic in the response.
        let arg_values = match coerce_field_args(field, sel, coerced_variables, type_index, &[]) {
            Ok(v) => v,
            Err(_) => continue,
        };

        let mut hex = Executor::new_fast(
            bridge.funcs.clone(),
            bridge.flat_res.clone(),
            bridge.flat_call.clone(),
        );
        hex.define_module_bindings(bridge.module_bindings.as_ref());
        if let Some(ref state_arc) = bridge.state {
            hex.inject_state(state_arc.as_ref());
        }
        // Spec §11: declared args are implicit bindings inside `resolve { }`.
        // Bind each one into the executor scope before running the body.
        for (name, value) in &arg_values {
            hex.env_set(name, json_to_runtime_value(value));
        }

        match hex.execute_block_pub(body).await {
            Ok(val) => match ryo_builtins::json::value_to_json_value(&val) {
                Ok(jv) => {
                    out.insert(field.name.clone(), jv);
                }
                Err(e) => eprintln!(
                    "[graphql] field '{}': failed to convert value: {}",
                    field.name, e
                ),
            },
            Err(e) => eprintln!("[graphql] field '{}' failed: {}", field.name, e),
        }
    }
    out
}

/// Resolve every selected loader in dependency order: a loader is run only
/// once at least one of its parent object types has already been produced
/// (either by a top-level field or by a previously-run loader). Each pass
/// makes progress on at least one loader; the loop terminates when no
/// loader can advance — leftovers (parents never resolved) emit a warning.
///
/// This is the multi-level form of GQ3.10. Earlier versions only handled
/// the case where parents came from a top-level field, which broke chains
/// like `event → items → subitems` (the second loader's parents live in
/// the first loader's output, not in `field_overrides`).
async fn pre_resolve_loaders(
    decl: &GraphqlDecl,
    bridge: &GraphqlExecBridge,
    field_overrides: &FieldOverrides,
    selected: &HashSet<String>,
) -> LoaderOverrides {
    let mut out: LoaderOverrides = HashMap::new();

    // A type is "resolved" once any field or completed loader has produced
    // records of it. We seed with top-level field return types.
    let mut resolved_types: HashSet<String> = HashSet::new();
    for tf in decl
        .schema
        .queries
        .iter()
        .chain(decl.schema.paginates.iter())
    {
        if field_overrides.contains_key(&tf.name) {
            resolved_types.insert(tf.return_type.name.clone());
        }
    }

    let mut pending: Vec<&GraphqlLoaderDecl> = decl
        .schema
        .loaders
        .iter()
        .filter(|l| selected.contains(&l.name) && l.resolve_body.is_some())
        .collect();

    loop {
        let mut still_pending: Vec<&GraphqlLoaderDecl> = Vec::new();
        let mut progress = false;
        for loader in pending.drain(..) {
            // Find every object type that references this loader via
            // `key: self.x`. Loader is "ready" when at least one such type
            // has been resolved upstream.
            let parent_types: Vec<&str> = decl
                .schema
                .objects
                .iter()
                .filter(|o| {
                    o.fields.iter().any(|f| {
                        f.loader
                            .as_ref()
                            .map(|l| l.loader_name == loader.name && l.key_is_self)
                            .unwrap_or(false)
                    })
                })
                .map(|o| o.name.as_str())
                .collect();
            let ready = parent_types.iter().any(|t| resolved_types.contains(*t));
            if !ready {
                still_pending.push(loader);
                continue;
            }

            let body = loader
                .resolve_body
                .as_ref()
                .expect("body checked at filter");
            let all_keys = collect_loader_keys(decl, &loader.name, field_overrides, &out);

            // ── Loader cache: check named config cache for hits ──
            let mut cached_entries: Map<String, JsonValue> = Map::new();
            let mut miss_keys: Vec<JsonValue> = Vec::new();
            if let Some(ref cname) = loader.cache_name {
                for key in &all_keys {
                    if let Some(cache_key) = json_to_loader_key(key) {
                        let full_key = format!("gql:loader:{}:{}", loader.name, cache_key);
                        let full_key_value = ryo_value::value::Value::str(full_key);
                        let cached = ryo_storage::memory_cache::get(cname, &full_key_value);
                        if !cached.is_null() {
                            if let Ok(jv) = ryo_builtins::json::value_to_json_value(&cached) {
                                cached_entries.insert(cache_key, jv);
                                continue;
                            }
                        }
                    }
                    miss_keys.push(key.clone());
                }
            } else {
                miss_keys = all_keys;
            }

            // Only run the resolver body if there are cache misses.
            let mut resolved_map: Map<String, JsonValue> = Map::new();
            if !miss_keys.is_empty() {
                let keys_value = json_to_runtime_value(&JsonValue::Array(miss_keys));
                let mut hex = Executor::new_fast(
                    bridge.funcs.clone(),
                    bridge.flat_res.clone(),
                    bridge.flat_call.clone(),
                );
                hex.define_module_bindings(bridge.module_bindings.as_ref());
                if let Some(ref state_arc) = bridge.state {
                    hex.inject_state(state_arc.as_ref());
                }
                hex.env_set("keys", keys_value);
                for arg in &loader.args {
                    let val = arg.default.clone().unwrap_or(serde_json::Value::Null);
                    hex.env_set(&arg.name, json_to_runtime_value(&val));
                }
                match hex.execute_block_pub(body).await {
                    Ok(val) => match ryo_builtins::json::value_to_json_value(&val) {
                        Ok(JsonValue::Object(map)) => {
                            resolved_map = map;
                        }
                        Ok(JsonValue::Array(_)) => {
                            let parent_key = decl
                                .schema
                                .objects
                                .iter()
                                .flat_map(|o| &o.fields)
                                .filter_map(|f| f.loader.as_ref())
                                .find(|lref| lref.loader_name == loader.name && lref.key_is_self)
                                .map(|lref| lref.key_arg.as_str())
                                .unwrap_or("<key>");
                            eprintln!(
                                "[graphql] loader '{}': resolve returned a flat list; \
                                 expected map<{}, …>. Add the foreign-key column to the \
                                 SELECT and call `.group_by(r => r.<fk_column>)` \
                                 (one-to-many) or `.index_by(r => r.<key>)` (one-to-one) \
                                 before returning.",
                                loader.name, parent_key
                            );
                        }
                        Ok(_) => eprintln!(
                            "[graphql] loader '{}': resolve must return a map",
                            loader.name
                        ),
                        Err(e) => eprintln!(
                            "[graphql] loader '{}': failed to convert value: {}",
                            loader.name, e
                        ),
                    },
                    Err(e) => eprintln!("[graphql] loader '{}' failed: {}", loader.name, e),
                }
            }

            // ── Loader cache: store fresh results back + merge ──
            if let Some(ref cname) = loader.cache_name {
                let ttl_ms = ryo_value::config_registry::get("cache", cname)
                    .and_then(|svc| svc.get_num("ttl").map(|n| n as u64));
                for (k, v) in &resolved_map {
                    let full_key = format!("gql:loader:{}:{}", loader.name, k);
                    let full_key_value = ryo_value::value::Value::str(full_key);
                    ryo_storage::memory_cache::set(
                        cname,
                        &full_key_value,
                        json_to_runtime_value(v),
                        ttl_ms,
                    );
                }
            }
            // Merge: cached entries first, then resolved (resolved wins on conflict).
            let mut merged = cached_entries;
            for (k, v) in resolved_map {
                merged.insert(k, v);
            }
            if !merged.is_empty() {
                out.insert(loader.name.clone(), merged);
            }
            // Whether or not the body returned data, the loader has been
            // attempted; mark its return type resolved so chained loaders
            // can proceed.
            resolved_types.insert(loader.return_type.name.clone());
            progress = true;
        }
        pending = still_pending;
        if pending.is_empty() {
            break;
        }
        if !progress {
            // Cycle / unresolved upstream — surface and stop to avoid spin.
            for loader in &pending {
                eprintln!(
                    "[graphql] loader '{}' was selected but none of its parent types \
                     (one of: {:?}) was ever resolved",
                    loader.name,
                    decl.schema
                        .objects
                        .iter()
                        .filter(|o| {
                            o.fields.iter().any(|f| {
                                f.loader
                                    .as_ref()
                                    .map(|l| l.loader_name == loader.name && l.key_is_self)
                                    .unwrap_or(false)
                            })
                        })
                        .map(|o| o.name.as_str())
                        .collect::<Vec<_>>()
                );
            }
            break;
        }
    }

    out
}

/// Walk every object that references this loader via `key: self.x`, then
/// pull `record[x]` from any matching parent record visible so far —
/// either from a top-level field result OR from another loader's already-
/// resolved values. Deduped, preserving first-seen order.
fn collect_loader_keys(
    decl: &GraphqlDecl,
    loader_name: &str,
    field_overrides: &FieldOverrides,
    loader_overrides: &LoaderOverrides,
) -> Vec<JsonValue> {
    let mut keys: Vec<JsonValue> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for obj in &decl.schema.objects {
        let key_args: Vec<&str> = obj
            .fields
            .iter()
            .filter_map(|f| f.loader.as_ref())
            .filter(|lref| lref.loader_name == loader_name && lref.key_is_self)
            .map(|lref| lref.key_arg.as_str())
            .collect();
        if key_args.is_empty() {
            continue;
        }
        let parents = collect_records_of_type(decl, &obj.name, field_overrides, loader_overrides);
        for rec in parents {
            let JsonValue::Object(rec_map) = rec else {
                continue;
            };
            for arg in &key_args {
                let Some(v) = rec_map.get(*arg) else {
                    continue;
                };
                if v.is_null() {
                    continue;
                }
                let dedup_key = match v {
                    JsonValue::String(s) => s.clone(),
                    JsonValue::Number(n) => n.to_string(),
                    JsonValue::Bool(b) => b.to_string(),
                    _ => continue,
                };
                if seen.insert(dedup_key) {
                    keys.push(v.clone());
                }
            }
        }
    }
    keys
}

/// Find every record of a given object type anywhere in the per-request
/// state — top-level field results AND already-resolved loader outputs
/// (their values, since loader maps are keyed by parent id but the
/// *records* are the values).
fn collect_records_of_type<'a>(
    decl: &'a GraphqlDecl,
    type_name: &str,
    field_overrides: &'a FieldOverrides,
    loader_overrides: &'a LoaderOverrides,
) -> Vec<&'a JsonValue> {
    let mut out: Vec<&JsonValue> = Vec::new();
    // Top-level fields whose return type matches.
    for tf in decl
        .schema
        .queries
        .iter()
        .chain(decl.schema.paginates.iter())
    {
        if tf.return_type.name == type_name {
            if let Some(v) = field_overrides.get(&tf.name) {
                push_records(v, &mut out);
            }
        }
    }
    // Loaders whose return-element type matches: their map values are the
    // records (one per parent key for one-to-one, list per parent key for
    // one-to-many).
    for loader in &decl.schema.loaders {
        if loader.return_type.name == type_name {
            if let Some(map) = loader_overrides.get(&loader.name) {
                for v in map.values() {
                    push_records(v, &mut out);
                }
            }
        }
    }
    out
}

fn push_records<'a>(v: &'a JsonValue, out: &mut Vec<&'a JsonValue>) {
    match v {
        JsonValue::Array(arr) => {
            for r in arr {
                if matches!(r, JsonValue::Object(_)) {
                    out.push(r);
                }
            }
        }
        JsonValue::Object(_) => out.push(v),
        _ => {}
    }
}

/// One top-level operation parsed from an incoming GraphQL document.
#[derive(Debug, Clone, PartialEq)]
pub struct OperationDef {
    pub op_type: OperationType,
    pub name: Option<String>,
    pub selection_set: Vec<Selection>,
    /// Declared `$var: Type [= default]` definitions, parsed into structured
    /// form for spec-conformant variable coercion (GQ5.2-5.6).
    pub var_defs: Vec<VarDef>,
}

/// One `$name: Type [= default]` declaration on an operation.
#[derive(Debug, Clone, PartialEq)]
pub struct VarDef {
    pub name: String,
    pub type_ref: GraphqlTypeRef,
    pub default: Option<JsonValue>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OperationType {
    Query,
    Mutation,
    Subscription,
}

/// A single field selection. Fragments are flattened at parse time, so
/// the executor only ever sees concrete fields here.
#[derive(Debug, Clone, PartialEq)]
pub struct Selection {
    pub name: String,
    /// Response key when the query uses `alias: name` syntax. When `None`
    /// the response key is `name`.
    pub alias: Option<String>,
    pub args: Vec<(String, Argument)>,
    pub selection_set: Vec<Selection>,
    /// Directives applied to this selection (`@skip(if: …)`, `@include(if: …)`,
    /// etc.). Stored as `(name, args)` pairs; applied during selection walk.
    pub directives: Vec<(String, Vec<(String, Argument)>)>,
    /// GQ1.10: byte offset in the source query where this field appears.
    /// Used to produce `errors[].locations` per spec §7.2 / GQ7.4.
    pub position: usize,
}

impl Selection {
    /// Key under which this selection's value should appear in the
    /// response object — alias if present, otherwise the field name.
    pub fn response_key(&self) -> &str {
        self.alias.as_deref().unwrap_or(self.name.as_str())
    }
}

/// An argument value as appearing inline in a query document.
#[derive(Debug, Clone, PartialEq)]
pub enum Argument {
    Literal(JsonValue),
    /// `$varName` — resolved against the request `variables` map.
    Variable(String),
}

/// Errors produced by parsing a query document.
#[derive(Debug, Clone, PartialEq)]
pub struct QueryParseError {
    pub message: String,
    /// Byte offset into the source where the parser hit the violation. `0`
    /// when the parse helper that constructed the error didn't have a
    /// position handy. Resolved into `{line, column}` at envelope time.
    pub position: usize,
}

impl QueryParseError {
    fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            position: 0,
        }
    }
}

/// Convert a byte offset into `(line, column)` (both 1-indexed). Used to
/// surface `errors[].locations` per spec §7.2 / GQ7.4.
fn byte_offset_to_line_col(src: &str, byte_offset: usize) -> (u32, u32) {
    let bytes = src.as_bytes();
    let limit = byte_offset.min(bytes.len());
    let mut line = 1u32;
    let mut last_newline = 0usize;
    for (i, b) in bytes.iter().enumerate().take(limit) {
        if *b == b'\n' {
            line += 1;
            last_newline = i + 1;
        }
    }
    let col = (limit - last_newline) as u32 + 1;
    (line, col)
}

/// Errors produced during execution.
#[derive(Debug, Clone, PartialEq)]
pub struct ExecError {
    pub message: String,
    pub path: Vec<String>,
    pub code: String,
    /// GQ7.4: source location for this error (line, column), 1-indexed.
    /// Populated from `sel.position` when a field-level error occurs.
    pub location: Option<(u32, u32)>,
}

impl ExecError {
    fn new(msg: impl Into<String>) -> Self {
        Self {
            message: msg.into(),
            path: Vec::new(),
            code: "GRAPHQL_VALIDATION_FAILED".to_string(),
            location: None,
        }
    }
}

// ── Tokenizer + Parser for incoming GraphQL documents ─────────────

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Name(String),
    Int(i64),
    Float(f64),
    String(String),
    Dollar,
    Colon,
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Bang,
    Eq,
    Spread,
    At,
    Eof,
}

struct Lex<'a> {
    src: &'a [u8],
    pos: usize,
}

impl<'a> Lex<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src: src.as_bytes(),
            pos: 0,
        }
    }

    fn skip_ignored(&mut self) {
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            match b {
                b' ' | b'\t' | b'\n' | b'\r' | b',' => self.pos += 1,
                b'#' => {
                    while self.pos < self.src.len() && self.src[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn next(&mut self) -> Result<Tok, QueryParseError> {
        self.skip_ignored();
        if self.pos >= self.src.len() {
            return Ok(Tok::Eof);
        }
        let b = self.src[self.pos];
        match b {
            b'{' => {
                self.pos += 1;
                Ok(Tok::LBrace)
            }
            b'}' => {
                self.pos += 1;
                Ok(Tok::RBrace)
            }
            b'(' => {
                self.pos += 1;
                Ok(Tok::LParen)
            }
            b')' => {
                self.pos += 1;
                Ok(Tok::RParen)
            }
            b'[' => {
                self.pos += 1;
                Ok(Tok::LBracket)
            }
            b']' => {
                self.pos += 1;
                Ok(Tok::RBracket)
            }
            b':' => {
                self.pos += 1;
                Ok(Tok::Colon)
            }
            b'$' => {
                self.pos += 1;
                Ok(Tok::Dollar)
            }
            b'!' => {
                self.pos += 1;
                Ok(Tok::Bang)
            }
            b'=' => {
                self.pos += 1;
                Ok(Tok::Eq)
            }
            b'@' => {
                self.pos += 1;
                Ok(Tok::At)
            }
            b'.' => {
                if self.pos + 2 < self.src.len()
                    && self.src[self.pos + 1] == b'.'
                    && self.src[self.pos + 2] == b'.'
                {
                    self.pos += 3;
                    Ok(Tok::Spread)
                } else {
                    Err(QueryParseError::new(format!(
                        "Unexpected character '.' at position {}",
                        self.pos
                    )))
                }
            }
            b'"' => self.read_string(),
            b'-' | b'0'..=b'9' => self.read_number(),
            b'_' | b'A'..=b'Z' | b'a'..=b'z' => self.read_name(),
            _ => Err(QueryParseError::new(format!(
                "Unexpected character '{}' at position {}",
                b as char, self.pos
            ))),
        }
    }

    fn peek(&mut self) -> Result<Tok, QueryParseError> {
        let saved = self.pos;
        let t = self.next()?;
        self.pos = saved;
        Ok(t)
    }

    /// GQ1.10: return the byte offset of the next non-ignored token without
    /// consuming it. Used by `parse_field` to record selection source positions.
    fn peek_pos(&mut self) -> usize {
        self.skip_ignored();
        self.pos
    }

    fn read_name(&mut self) -> Result<Tok, QueryParseError> {
        let start = self.pos;
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            if b.is_ascii_alphanumeric() || b == b'_' {
                self.pos += 1;
            } else {
                break;
            }
        }
        let raw = &self.src[start..self.pos];
        let s = std::str::from_utf8(raw).map_err(|_| QueryParseError::new("invalid utf-8 name"))?;
        Ok(Tok::Name(s.to_string()))
    }

    fn read_number(&mut self) -> Result<Tok, QueryParseError> {
        let start = self.pos;
        if self.src[self.pos] == b'-' {
            self.pos += 1;
        }
        while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
            self.pos += 1;
        }
        let mut is_float = false;
        if self.pos < self.src.len() && self.src[self.pos] == b'.' {
            is_float = true;
            self.pos += 1;
            while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        if self.pos < self.src.len() && (self.src[self.pos] == b'e' || self.src[self.pos] == b'E') {
            is_float = true;
            self.pos += 1;
            if self.pos < self.src.len()
                && (self.src[self.pos] == b'+' || self.src[self.pos] == b'-')
            {
                self.pos += 1;
            }
            while self.pos < self.src.len() && self.src[self.pos].is_ascii_digit() {
                self.pos += 1;
            }
        }
        let s = std::str::from_utf8(&self.src[start..self.pos])
            .map_err(|_| QueryParseError::new("invalid utf-8 number"))?;
        if is_float {
            s.parse::<f64>()
                .map(Tok::Float)
                .map_err(|e| QueryParseError::new(format!("invalid float '{}': {}", s, e)))
        } else {
            s.parse::<i64>()
                .map(Tok::Int)
                .map_err(|e| QueryParseError::new(format!("invalid int '{}': {}", s, e)))
        }
    }

    fn read_string(&mut self) -> Result<Tok, QueryParseError> {
        // GQ1.9: detect triple-quoted block strings before consuming the
        // first `"`. `"""..."""` allows newlines and applies the
        // BlockStringValue indentation algorithm from spec §2.9.4.
        if self.pos + 2 < self.src.len()
            && self.src[self.pos + 1] == b'"'
            && self.src[self.pos + 2] == b'"'
        {
            return self.read_block_string();
        }
        // Consume opening "
        self.pos += 1;
        let mut out = String::new();
        while self.pos < self.src.len() {
            let b = self.src[self.pos];
            match b {
                b'"' => {
                    self.pos += 1;
                    return Ok(Tok::String(out));
                }
                b'\\' => {
                    self.pos += 1;
                    if self.pos >= self.src.len() {
                        return Err(QueryParseError::new("unterminated escape in string"));
                    }
                    let esc = self.src[self.pos];
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        // GQ1.11: \uXXXX with optional surrogate pair.
                        b'u' => {
                            let codepoint = self.read_unicode_escape()?;
                            out.push(codepoint);
                        }
                        _ => {
                            return Err(QueryParseError::new(format!(
                                "unsupported escape \\{}",
                                esc as char
                            )));
                        }
                    }
                }
                _ => {
                    // Multi-byte UTF-8 char — `b as char` would split it into
                    // bogus code points. Take the next full char from the
                    // source and advance by its UTF-8 byte length.
                    if b >= 0x80 {
                        let tail = std::str::from_utf8(&self.src[self.pos..])
                            .map_err(|_| QueryParseError::new("invalid utf-8 in string"))?;
                        let ch = tail
                            .chars()
                            .next()
                            .ok_or_else(|| QueryParseError::new("unterminated string"))?;
                        out.push(ch);
                        self.pos += ch.len_utf8();
                    } else {
                        out.push(b as char);
                        self.pos += 1;
                    }
                }
            }
        }
        Err(QueryParseError::new("unterminated string literal"))
    }

    /// Spec §2.9.4 — block-string lexer. Consumes the opening `"""`,
    /// accumulates a raw string, then applies BlockStringValue: split by
    /// lines, find the common leading whitespace across all but the first
    /// line, strip it, and trim leading/trailing blank lines.
    fn read_block_string(&mut self) -> Result<Tok, QueryParseError> {
        self.pos += 3; // opening """
        let mut raw = String::new();
        while self.pos < self.src.len() {
            // Closing """ — but `\"""` is an escape for the literal triple.
            if self.src[self.pos] == b'\\'
                && self.pos + 3 < self.src.len()
                && self.src[self.pos + 1] == b'"'
                && self.src[self.pos + 2] == b'"'
                && self.src[self.pos + 3] == b'"'
            {
                raw.push_str("\"\"\"");
                self.pos += 4;
                continue;
            }
            if self.pos + 2 < self.src.len()
                && self.src[self.pos] == b'"'
                && self.src[self.pos + 1] == b'"'
                && self.src[self.pos + 2] == b'"'
            {
                self.pos += 3;
                return Ok(Tok::String(block_string_value(&raw)));
            }
            // No `\u` escape inside block strings per spec, but UTF-8 is fine.
            let b = self.src[self.pos];
            if b >= 0x80 {
                let tail = std::str::from_utf8(&self.src[self.pos..])
                    .map_err(|_| QueryParseError::new("invalid utf-8 in block string"))?;
                let ch = tail
                    .chars()
                    .next()
                    .ok_or_else(|| QueryParseError::new("unterminated block string"))?;
                raw.push(ch);
                self.pos += ch.len_utf8();
            } else {
                raw.push(b as char);
                self.pos += 1;
            }
        }
        Err(QueryParseError::new("unterminated block string literal"))
    }

    /// Consume `XXXX` after `\u` and return the resulting `char`. Handles
    /// surrogate pairs by re-entering itself to consume the trailing `\uXXXX`.
    fn read_unicode_escape(&mut self) -> Result<char, QueryParseError> {
        if self.pos + 4 > self.src.len() {
            return Err(QueryParseError::new("incomplete \\u escape"));
        }
        let hex = std::str::from_utf8(&self.src[self.pos..self.pos + 4])
            .map_err(|_| QueryParseError::new("invalid utf-8 in \\u escape"))?;
        let unit = u32::from_str_radix(hex, 16)
            .map_err(|_| QueryParseError::new(format!("invalid \\u escape '\\u{}'", hex)))?;
        self.pos += 4;
        // High surrogate? Look for a `\uXXXX` low surrogate to combine.
        if (0xD800..=0xDBFF).contains(&unit) {
            if self.pos + 2 < self.src.len()
                && self.src[self.pos] == b'\\'
                && self.src[self.pos + 1] == b'u'
            {
                self.pos += 2;
                if self.pos + 4 > self.src.len() {
                    return Err(QueryParseError::new("incomplete \\u low surrogate"));
                }
                let hex2 = std::str::from_utf8(&self.src[self.pos..self.pos + 4])
                    .map_err(|_| QueryParseError::new("invalid utf-8 in low surrogate"))?;
                let low = u32::from_str_radix(hex2, 16).map_err(|_| {
                    QueryParseError::new(format!("invalid \\u escape '\\u{}'", hex2))
                })?;
                self.pos += 4;
                if !(0xDC00..=0xDFFF).contains(&low) {
                    return Err(QueryParseError::new(
                        "expected low surrogate after high surrogate",
                    ));
                }
                let combined = 0x10000 + ((unit - 0xD800) << 10) + (low - 0xDC00);
                return char::from_u32(combined)
                    .ok_or_else(|| QueryParseError::new("invalid combined surrogate codepoint"));
            }
            return Err(QueryParseError::new(
                "lone high surrogate without paired low surrogate",
            ));
        }
        char::from_u32(unit)
            .ok_or_else(|| QueryParseError::new(format!("invalid codepoint \\u{:04X}", unit)))
    }
}

/// Spec §2.9.4 BlockStringValue: trim a common leading-whitespace prefix
/// from every line after the first, then drop leading and trailing blank
/// lines.
fn block_string_value(raw: &str) -> String {
    let lines: Vec<&str> = raw.split('\n').collect();
    let common_indent = lines
        .iter()
        .skip(1)
        .filter_map(|l| {
            let leading = l.bytes().take_while(|b| *b == b' ' || *b == b'\t').count();
            if leading == l.len() {
                None
            } else {
                Some(leading)
            }
        })
        .min()
        .unwrap_or(0);
    let mut formatted: Vec<String> = lines
        .iter()
        .enumerate()
        .map(|(i, l)| {
            if i == 0 {
                (*l).to_string()
            } else if l.len() >= common_indent {
                l[common_indent..].to_string()
            } else {
                String::new()
            }
        })
        .collect();
    while formatted
        .first()
        .map(|l| l.bytes().all(|b| matches!(b, b' ' | b'\t')))
        .unwrap_or(false)
    {
        formatted.remove(0);
    }
    while formatted
        .last()
        .map(|l| l.bytes().all(|b| matches!(b, b' ' | b'\t')))
        .unwrap_or(false)
    {
        formatted.pop();
    }
    formatted.join("\n")
}

/// Parse a GraphQL document. v0 supports one operation per document.
/// Internal marker prefix used while parsing to denote a fragment-spread
/// placeholder selection. Replaced by [`expand_spreads`] before
/// [`parse_document`] returns, so callers (and tests) never observe it.
const SPREAD_PREFIX: &str = "__ryo_spread__";

/// Parse a GraphQL document. Supports queries, mutations, subscriptions,
/// inline fragments, named fragments, aliases, and directives (directives
/// are tolerated but ignored).
pub fn parse_document(src: &str) -> Result<Vec<OperationDef>, QueryParseError> {
    let mut lex = Lex::new(src);
    parse_document_inner(&mut lex).map_err(|mut e| {
        // GQ7.4: any error that didn't already capture a position picks up
        // the lexer's current cursor — close enough to point a user at the
        // offending region in their query.
        if e.position == 0 {
            e.position = lex.pos;
        }
        e
    })
}

fn parse_document_inner(lex: &mut Lex<'_>) -> Result<Vec<OperationDef>, QueryParseError> {
    let mut ops = Vec::new();
    let mut fragments: HashMap<String, Vec<Selection>> = HashMap::new();
    loop {
        let tok = lex.peek()?;
        match tok {
            Tok::Eof => break,
            Tok::LBrace => {
                // Anonymous shorthand query: `{ field }`
                let _ = lex.next()?;
                let selection_set = parse_selection_set_after_lbrace(lex)?;
                ops.push(OperationDef {
                    op_type: OperationType::Query,
                    name: None,
                    selection_set,
                    var_defs: Vec::new(),
                });
            }
            Tok::Name(ref kw) if kw == "query" || kw == "mutation" || kw == "subscription" => {
                let kw = match lex.next()? {
                    Tok::Name(s) => s,
                    _ => unreachable!(),
                };
                let op_type = match kw.as_str() {
                    "mutation" => OperationType::Mutation,
                    "subscription" => OperationType::Subscription,
                    _ => OperationType::Query,
                };
                // Optional operation name
                let name = match lex.peek()? {
                    Tok::Name(_) => {
                        if let Tok::Name(n) = lex.next()? {
                            Some(n)
                        } else {
                            None
                        }
                    }
                    _ => None,
                };
                // Optional variable definitions: ($x: Int = 1, ...)
                let var_defs = if matches!(lex.peek()?, Tok::LParen) {
                    let _ = lex.next()?;
                    parse_variable_definitions(lex)?
                } else {
                    Vec::new()
                };
                skip_directives(lex)?;
                // Body
                match lex.next()? {
                    Tok::LBrace => {}
                    other => {
                        return Err(QueryParseError::new(format!(
                            "Expected '{{' after operation header, found {:?}",
                            other
                        )));
                    }
                }
                let selection_set = parse_selection_set_after_lbrace(lex)?;
                ops.push(OperationDef {
                    op_type,
                    name,
                    selection_set,
                    var_defs,
                });
            }
            Tok::Name(ref kw) if kw == "fragment" => {
                let _ = lex.next()?; // consume 'fragment'
                let frag_name = match lex.next()? {
                    Tok::Name(ref n) if n == "on" => {
                        return Err(QueryParseError::new("Fragment cannot be named 'on'"));
                    }
                    Tok::Name(n) => n,
                    other => {
                        return Err(QueryParseError::new(format!(
                            "Expected fragment name, found {:?}",
                            other
                        )));
                    }
                };
                match lex.next()? {
                    Tok::Name(ref n) if n == "on" => {}
                    other => {
                        return Err(QueryParseError::new(format!(
                            "Expected 'on' after fragment name, found {:?}",
                            other
                        )));
                    }
                }
                match lex.next()? {
                    Tok::Name(_) => {}
                    other => {
                        return Err(QueryParseError::new(format!(
                            "Expected type condition after 'on', found {:?}",
                            other
                        )));
                    }
                }
                skip_directives(lex)?;
                match lex.next()? {
                    Tok::LBrace => {}
                    other => {
                        return Err(QueryParseError::new(format!(
                            "Expected '{{' for fragment body, found {:?}",
                            other
                        )));
                    }
                }
                let body = parse_selection_set_after_lbrace(lex)?;
                fragments.insert(frag_name, body);
            }
            other => {
                return Err(QueryParseError::new(format!(
                    "Unexpected token {:?} at top level of query document",
                    other
                )));
            }
        }
    }
    if ops.is_empty() {
        return Err(QueryParseError::new("Empty GraphQL document"));
    }
    // Resolve fragment spread placeholders.
    // GQ4.13: report any fragment defined but never spread in any operation.
    // Track usage as we expand each operation's selection set.
    let mut used: std::collections::HashSet<String> = std::collections::HashSet::new();
    for op in &mut ops {
        let mut visited: std::collections::HashSet<String> = std::collections::HashSet::new();
        op.selection_set =
            expand_spreads_tracked(&op.selection_set, &fragments, &mut visited, &mut used)?;
    }
    if let Some(unused) = fragments.keys().find(|k| !used.contains(k.as_str())) {
        return Err(QueryParseError::new(format!(
            "Fragment '{}' is defined but never used",
            unused
        )));
    }
    Ok(ops)
}

/// Same as [`expand_spreads`] but records every fragment name actually
/// spread so the caller can flag unused fragment definitions.
fn expand_spreads_tracked(
    selections: &[Selection],
    fragments: &HashMap<String, Vec<Selection>>,
    visited: &mut std::collections::HashSet<String>,
    used: &mut std::collections::HashSet<String>,
) -> Result<Vec<Selection>, QueryParseError> {
    let mut out = Vec::with_capacity(selections.len());
    for sel in selections {
        if let Some(frag) = sel.name.strip_prefix(SPREAD_PREFIX) {
            used.insert(frag.to_string());
            if !visited.insert(frag.to_string()) {
                return Err(QueryParseError::new(format!(
                    "Cyclic fragment spread '{}'",
                    frag
                )));
            }
            let body = fragments
                .get(frag)
                .ok_or_else(|| QueryParseError::new(format!("Undefined fragment '{}'", frag)))?;
            let expanded = expand_spreads_tracked(body, fragments, visited, used)?;
            visited.remove(frag);
            out.extend(expanded);
        } else {
            let nested = expand_spreads_tracked(&sel.selection_set, fragments, visited, used)?;
            out.push(Selection {
                name: sel.name.clone(),
                alias: sel.alias.clone(),
                args: sel.args.clone(),
                selection_set: nested,
                directives: sel.directives.clone(),
                position: sel.position,
            });
        }
    }
    Ok(out)
}

/// Parse zero or more directives from the lexer. For built-in `@skip` /
/// `@include` we keep the args so the walker can evaluate them; for other
/// directives we still capture them (forward-compat / introspection).
fn parse_directives(
    lex: &mut Lex<'_>,
) -> Result<Vec<(String, Vec<(String, Argument)>)>, QueryParseError> {
    let mut out = Vec::new();
    while matches!(lex.peek()?, Tok::At) {
        let _ = lex.next()?; // '@'
        let name = match lex.next()? {
            Tok::Name(n) => n,
            other => {
                return Err(QueryParseError::new(format!(
                    "Expected directive name after '@', found {:?}",
                    other
                )));
            }
        };
        let mut args: Vec<(String, Argument)> = Vec::new();
        if matches!(lex.peek()?, Tok::LParen) {
            let _ = lex.next()?;
            loop {
                match lex.next()? {
                    Tok::RParen => break,
                    Tok::Name(arg_name) => {
                        match lex.next()? {
                            Tok::Colon => {}
                            other => {
                                return Err(QueryParseError::new(format!(
                                    "Expected ':' after directive arg name, found {:?}",
                                    other
                                )));
                            }
                        }
                        let val = parse_value(lex)?;
                        args.push((arg_name, val));
                    }
                    Tok::Eof => {
                        return Err(QueryParseError::new("Unterminated directive arguments"));
                    }
                    other => {
                        return Err(QueryParseError::new(format!(
                            "Expected directive argument name, found {:?}",
                            other
                        )));
                    }
                }
            }
        }
        out.push((name, args));
    }
    Ok(out)
}

/// Backwards-compat shim — discards the captured directives. Used at parse
/// sites that don't yet thread directives through (operation/fragment
/// definitions, where directives don't currently affect execution).
fn skip_directives(lex: &mut Lex<'_>) -> Result<(), QueryParseError> {
    let _ = parse_directives(lex)?;
    Ok(())
}

fn parse_variable_definitions(lex: &mut Lex<'_>) -> Result<Vec<VarDef>, QueryParseError> {
    // Already consumed '('. Parse `$name: Type [= default], ...` until ')'.
    let mut out = Vec::new();
    loop {
        match lex.peek()? {
            Tok::RParen => {
                let _ = lex.next()?;
                return Ok(out);
            }
            Tok::Eof => {
                return Err(QueryParseError::new(
                    "Unterminated variable definitions list",
                ));
            }
            Tok::Dollar => {
                let _ = lex.next()?;
                let name = match lex.next()? {
                    Tok::Name(n) => n,
                    other => {
                        return Err(QueryParseError::new(format!(
                            "Expected variable name after '$', found {:?}",
                            other
                        )));
                    }
                };
                match lex.next()? {
                    Tok::Colon => {}
                    other => {
                        return Err(QueryParseError::new(format!(
                            "Expected ':' after variable name, found {:?}",
                            other
                        )));
                    }
                }
                let type_ref = parse_var_type(lex)?;
                let default = if matches!(lex.peek()?, Tok::Eq) {
                    let _ = lex.next()?;
                    match parse_value(lex)? {
                        Argument::Literal(v) => Some(v),
                        Argument::Variable(_) => {
                            return Err(QueryParseError::new(
                                "Variable defaults cannot reference other variables",
                            ));
                        }
                    }
                } else {
                    None
                };
                // Variable definitions may carry directives (e.g. @deprecated).
                skip_directives(lex)?;
                out.push(VarDef {
                    name,
                    type_ref,
                    default,
                });
            }
            other => {
                return Err(QueryParseError::new(format!(
                    "Expected '$' or ')' in variable definitions, found {:?}",
                    other
                )));
            }
        }
    }
}

fn parse_var_type(lex: &mut Lex<'_>) -> Result<GraphqlTypeRef, QueryParseError> {
    // Type := Name [!] | '[' Type [!] ']' [!]
    match lex.next()? {
        Tok::Name(n) => {
            let non_null = matches!(lex.peek()?, Tok::Bang);
            if non_null {
                let _ = lex.next()?;
            }
            Ok(GraphqlTypeRef {
                name: n,
                list: false,
                non_null,
                inner_non_null: false,
            })
        }
        Tok::LBracket => {
            let inner = parse_var_type(lex)?;
            match lex.next()? {
                Tok::RBracket => {}
                other => {
                    return Err(QueryParseError::new(format!(
                        "Expected ']' to close list type, found {:?}",
                        other
                    )));
                }
            }
            let non_null = matches!(lex.peek()?, Tok::Bang);
            if non_null {
                let _ = lex.next()?;
            }
            Ok(GraphqlTypeRef {
                name: inner.name,
                list: true,
                non_null,
                inner_non_null: inner.non_null,
            })
        }
        other => Err(QueryParseError::new(format!(
            "Expected type name or '[', found {:?}",
            other
        ))),
    }
}

fn parse_selection_set_after_lbrace(lex: &mut Lex<'_>) -> Result<Vec<Selection>, QueryParseError> {
    let mut out = Vec::new();
    loop {
        let tok = lex.peek()?;
        match tok {
            Tok::RBrace => {
                let _ = lex.next()?;
                return Ok(out);
            }
            Tok::Eof => {
                return Err(QueryParseError::new("Unterminated selection set"));
            }
            Tok::Spread => {
                let _ = lex.next()?; // consume '...'
                match lex.peek()? {
                    Tok::LBrace => {
                        // Inline fragment without type condition.
                        let _ = lex.next()?;
                        let inner = parse_selection_set_after_lbrace(lex)?;
                        out.extend(inner);
                    }
                    Tok::Name(ref n) if n == "on" => {
                        // Inline fragment: ... on TypeName { ... }
                        let _ = lex.next()?; // consume 'on'
                        match lex.next()? {
                            Tok::Name(_) => {}
                            other => {
                                return Err(QueryParseError::new(format!(
                                    "Expected type condition after 'on', found {:?}",
                                    other
                                )));
                            }
                        }
                        skip_directives(lex)?;
                        match lex.next()? {
                            Tok::LBrace => {}
                            other => {
                                return Err(QueryParseError::new(format!(
                                    "Expected '{{' for inline fragment body, found {:?}",
                                    other
                                )));
                            }
                        }
                        let inner = parse_selection_set_after_lbrace(lex)?;
                        out.extend(inner);
                    }
                    Tok::Name(_) => {
                        // Named fragment spread: ... FragName [@dir]
                        let frag_name = if let Tok::Name(n) = lex.next()? {
                            n
                        } else {
                            unreachable!()
                        };
                        let directives = parse_directives(lex)?;
                        out.push(Selection {
                            name: format!("{}{}", SPREAD_PREFIX, frag_name),
                            alias: None,
                            args: Vec::new(),
                            selection_set: Vec::new(),
                            directives,
                            position: 0,
                        });
                    }
                    other => {
                        return Err(QueryParseError::new(format!(
                            "Expected fragment name, type condition, or '{{' after '...', found {:?}",
                            other
                        )));
                    }
                }
            }
            Tok::Name(_) => out.push(parse_field(lex)?),
            other => {
                return Err(QueryParseError::new(format!(
                    "Expected field name in selection set, found {:?}",
                    other
                )));
            }
        }
    }
}

fn parse_field(lex: &mut Lex<'_>) -> Result<Selection, QueryParseError> {
    let position = lex.peek_pos(); // GQ1.10: byte offset of this field in the query source.
    let first = match lex.next()? {
        Tok::Name(n) => n,
        other => {
            return Err(QueryParseError::new(format!(
                "Expected field name, found {:?}",
                other
            )));
        }
    };
    let (alias, name) = if matches!(lex.peek()?, Tok::Colon) {
        let _ = lex.next()?; // consume ':'
        let real = match lex.next()? {
            Tok::Name(n) => n,
            other => {
                return Err(QueryParseError::new(format!(
                    "Expected field name after alias, found {:?}",
                    other
                )));
            }
        };
        (Some(first), real)
    } else {
        (None, first)
    };
    let mut args = Vec::new();
    if matches!(lex.peek()?, Tok::LParen) {
        let _ = lex.next()?;
        loop {
            match lex.peek()? {
                Tok::RParen => {
                    let _ = lex.next()?;
                    break;
                }
                Tok::Name(_) => {
                    let aname = if let Tok::Name(s) = lex.next()? {
                        s
                    } else {
                        unreachable!()
                    };
                    match lex.next()? {
                        Tok::Colon => {}
                        other => {
                            return Err(QueryParseError::new(format!(
                                "Expected ':' after argument name, found {:?}",
                                other
                            )));
                        }
                    }
                    let val = parse_value(lex)?;
                    args.push((aname, val));
                }
                other => {
                    return Err(QueryParseError::new(format!(
                        "Expected argument name or ')', found {:?}",
                        other
                    )));
                }
            }
        }
    }
    let directives = parse_directives(lex)?;
    let selection_set = if matches!(lex.peek()?, Tok::LBrace) {
        let _ = lex.next()?;
        parse_selection_set_after_lbrace(lex)?
    } else {
        Vec::new()
    };
    Ok(Selection {
        name,
        alias,
        args,
        selection_set,
        directives,
        position,
    })
}

fn parse_value(lex: &mut Lex<'_>) -> Result<Argument, QueryParseError> {
    match lex.next()? {
        Tok::Dollar => match lex.next()? {
            Tok::Name(n) => Ok(Argument::Variable(n)),
            other => Err(QueryParseError::new(format!(
                "Expected variable name after '$', found {:?}",
                other
            ))),
        },
        Tok::Int(n) => Ok(Argument::Literal(JsonValue::Number(
            serde_json::Number::from(n),
        ))),
        Tok::Float(n) => Ok(Argument::Literal(
            serde_json::Number::from_f64(n)
                .map(JsonValue::Number)
                .unwrap_or(JsonValue::Null),
        )),
        Tok::String(s) => Ok(Argument::Literal(JsonValue::String(s))),
        Tok::Name(n) => match n.as_str() {
            "true" => Ok(Argument::Literal(JsonValue::Bool(true))),
            "false" => Ok(Argument::Literal(JsonValue::Bool(false))),
            "null" => Ok(Argument::Literal(JsonValue::Null)),
            // Enum values are represented as their name (string).
            other => Ok(Argument::Literal(JsonValue::String(other.to_string()))),
        },
        Tok::LBracket => {
            let mut items = Vec::new();
            loop {
                match lex.peek()? {
                    Tok::RBracket => {
                        let _ = lex.next()?;
                        return Ok(Argument::Literal(JsonValue::Array(items)));
                    }
                    Tok::Eof => {
                        return Err(QueryParseError::new("Unterminated list value"));
                    }
                    _ => {
                        let v = parse_value(lex)?;
                        items.push(match v {
                            Argument::Literal(j) => j,
                            Argument::Variable(_) => {
                                return Err(QueryParseError::new(
                                    "Variables inside list literals are not supported in v0",
                                ));
                            }
                        });
                    }
                }
            }
        }
        Tok::LBrace => {
            let mut map = Map::new();
            loop {
                match lex.peek()? {
                    Tok::RBrace => {
                        let _ = lex.next()?;
                        return Ok(Argument::Literal(JsonValue::Object(map)));
                    }
                    Tok::Eof => {
                        return Err(QueryParseError::new("Unterminated object value"));
                    }
                    Tok::Name(_) => {
                        let key = if let Tok::Name(s) = lex.next()? {
                            s
                        } else {
                            unreachable!()
                        };
                        match lex.next()? {
                            Tok::Colon => {}
                            other => {
                                return Err(QueryParseError::new(format!(
                                    "Expected ':' after object key, found {:?}",
                                    other
                                )));
                            }
                        }
                        let v = parse_value(lex)?;
                        match v {
                            Argument::Literal(j) => {
                                map.insert(key, j);
                            }
                            Argument::Variable(_) => {
                                return Err(QueryParseError::new(
                                    "Variables inside object literals are not supported in v0",
                                ));
                            }
                        }
                    }
                    other => {
                        return Err(QueryParseError::new(format!(
                            "Expected object key or '}}', found {:?}",
                            other
                        )));
                    }
                }
            }
        }
        other => Err(QueryParseError::new(format!(
            "Unexpected token {:?} in value position",
            other
        ))),
    }
}

// ── Executor ──────────────────────────────────────────────────────

/// Per-request executor state: schema indices, request variables, and
/// counters used to enforce `limits { ... }` from the schema.
struct ExecCtx<'a> {
    schema: &'a GraphqlSchema,
    type_index: TypeIndex<'a>,
    depth: u32,
    complexity: u64,
    field_count: u32,
    /// Per-request loader entries materialized by [`pre_resolve_loaders`].
    /// `None` means no loaders were materialized for this request (test path
    /// or schemas with no `resolve_body`); callers fall back to the empty
    /// `loader.entries` map on the AST.
    loader_overrides: Option<&'a LoaderOverrides>,
    /// Per-request top-level field results materialized by
    /// [`pre_resolve_fields`]. Consulted by [`resolve_field`] before falling
    /// back to `field.default` (the latter is a JSON-literal compile-time
    /// snapshot used by tests / schemas with no live resolver).
    field_overrides: Option<&'a FieldOverrides>,
    /// Coerced variables produced by [`coerce_variables`] (GQ5.2-5.6). Owned
    /// so projector layers can borrow without lifetime gymnastics.
    coerced_variables: Map<String, JsonValue>,
    /// Field errors collected during execution. Bubbled errors are pushed
    /// here once at the leaf, then a [`null_bubble`] sentinel travels up the
    /// projector stack until a nullable position absorbs it.
    errors: Vec<ExecError>,
    /// GQ7.4: the raw query source string. Threaded here so field-level
    /// errors can resolve `sel.position` (byte offset) into `(line, column)`
    /// via [`byte_offset_to_line_col`].
    query_src: &'a str,
}

impl<'a> ExecCtx<'a> {
    fn sel_location(&self, sel: &Selection) -> Option<(u32, u32)> {
        if sel.position > 0 {
            Some(byte_offset_to_line_col(self.query_src, sel.position))
        } else {
            None
        }
    }
}

/// Sentinel `code` used by the null-bubble propagation. Never appears in
/// the response — it tells parent projectors that a child error has already
/// been recorded and they only need to convert the position to `null`.
const NULL_BUBBLE_CODE: &str = "__null_bubble__";

fn null_bubble() -> ExecError {
    ExecError {
        message: String::new(),
        path: Vec::new(),
        code: NULL_BUBBLE_CODE.to_string(),
        location: None,
    }
}

fn is_null_bubble(e: &ExecError) -> bool {
    e.code == NULL_BUBBLE_CODE
}

/// Lookup tables built once per request from the schema declarations.
struct TypeIndex<'a> {
    objects: HashMap<&'a str, &'a GraphqlObjectDecl>,
    enums: HashMap<&'a str, &'a GraphqlEnumDecl>,
    #[allow(dead_code)]
    inputs: HashMap<&'a str, &'a GraphqlInputDecl>,
    loaders: HashMap<&'a str, &'a GraphqlLoaderDecl>,
    interfaces: HashMap<&'a str, &'a GraphqlInterfaceDecl>,
    unions: HashMap<&'a str, &'a GraphqlUnionDecl>,
    custom_scalars: HashMap<&'a str, &'a GraphqlCustomScalarDecl>,
    /// O(1) field lookup: (object_name, field_name) → &SchemaField.
    /// Eliminates the `fields.iter().find()` linear scan in `project_with_type`.
    obj_fields: HashMap<(&'a str, &'a str), &'a GraphqlSchemaField>,
}

impl<'a> TypeIndex<'a> {
    fn build(schema: &'a GraphqlSchema) -> Self {
        let mut objects = HashMap::with_capacity(schema.objects.len());
        for o in &schema.objects {
            objects.insert(o.name.as_str(), o);
        }
        let mut enums = HashMap::with_capacity(schema.enums.len());
        for e in &schema.enums {
            enums.insert(e.name.as_str(), e);
        }
        let mut inputs = HashMap::with_capacity(schema.inputs.len());
        for i in &schema.inputs {
            inputs.insert(i.name.as_str(), i);
        }
        let mut loaders = HashMap::with_capacity(schema.loaders.len());
        for l in &schema.loaders {
            loaders.insert(l.name.as_str(), l);
        }
        let mut interfaces = HashMap::with_capacity(schema.interfaces.len());
        for i in &schema.interfaces {
            interfaces.insert(i.name.as_str(), i);
        }
        let mut unions = HashMap::with_capacity(schema.unions.len());
        for u in &schema.unions {
            unions.insert(u.name.as_str(), u);
        }
        let mut custom_scalars = HashMap::with_capacity(schema.custom_scalars.len());
        for s in &schema.custom_scalars {
            custom_scalars.insert(s.name.as_str(), s);
        }
        let field_count: usize = schema.objects.iter().map(|o| o.fields.len()).sum();
        let mut obj_fields = HashMap::with_capacity(field_count);
        for o in &schema.objects {
            for f in &o.fields {
                obj_fields.insert((o.name.as_str(), f.name.as_str()), f);
            }
        }
        Self {
            objects,
            enums,
            inputs,
            loaders,
            interfaces,
            unions,
            custom_scalars,
            obj_fields,
        }
    }
}

/// Document-level validation per spec §5.2 / §5.8. Runs once after parsing
/// and before any operation is executed. Returns the first violation found.
///
/// Rules:
/// - GQ4.6 §5.2.1.1: each named operation must be unique by name.
/// - GQ4.7 §5.2.2.1: an anonymous operation must be the only one.
/// - GQ4.11 §5.8.1: `$variable` names within an operation must be unique.
/// - GQ4.11 §5.8.3: every `$variable` referenced by a field arg must be
///   declared in the operation's variable definitions.
/// - GQ4.12 §5.8.2: a variable's declared type must be an input type
///   (`object` types are never valid in this position).
/// - GQ4.12 §5.8.5: a variable's default value must be type-coercible to
///   the declared type at validation time.
/// GQ2.14: Detect non-null circular references in input types (which would
/// make it impossible to construct a valid value).
fn detect_input_circular_refs(schema: &GraphqlSchema) -> Result<(), ExecError> {
    let input_map: HashMap<&str, &GraphqlInputDecl> =
        schema.inputs.iter().map(|i| (i.name.as_str(), i)).collect();

    fn dfs<'a>(
        current: &str,
        stack: &mut Vec<String>,
        input_map: &HashMap<&str, &'a GraphqlInputDecl>,
        visited: &mut HashSet<String>,
    ) -> Result<(), ExecError> {
        if stack.contains(&current.to_string()) {
            return Err(ExecError {
                message: format!(
                    "Input type '{}' contains a non-null circular reference via '{}'",
                    stack[0], current
                ),
                path: Vec::new(),
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: None,
            });
        }
        if visited.contains(current) {
            return Ok(());
        }
        stack.push(current.to_string());
        if let Some(decl) = input_map.get(current) {
            for field in &decl.fields {
                if field.type_ref.non_null && !field.type_ref.list {
                    dfs(&field.type_ref.name, stack, input_map, visited)?;
                }
            }
        }
        stack.pop();
        visited.insert(current.to_string());
        Ok(())
    }

    let mut visited = HashSet::new();
    for inp in &schema.inputs {
        let mut stack = Vec::new();
        dfs(&inp.name, &mut stack, &input_map, &mut visited)?;
    }
    Ok(())
}

fn validate_document_with_schema(
    document: &[OperationDef],
    schema: &GraphqlSchema,
) -> Result<(), ExecError> {
    detect_input_circular_refs(schema)?;
    // §5.8.2 / §5.8.5: check variable types and defaults BEFORE the unused-variable
    // check (§5.8.4 inside validate_document) so type errors take precedence.
    let object_names: HashSet<&str> = schema.objects.iter().map(|o| o.name.as_str()).collect();
    for op in document {
        for vd in &op.var_defs {
            if object_names.contains(vd.type_ref.name.as_str()) {
                return Err(ExecError {
                    message: format!(
                        "Variable '${}' has type '{}' which is an object type; only input types are allowed",
                        vd.name, vd.type_ref.name
                    ),
                    path: Vec::new(),
                    code: "GRAPHQL_VARIABLE_COERCION_FAILED".to_string(),
                    location: None,
                });
            }
            if let Some(default) = &vd.default {
                if let Err(reason) = check_default_compatible(&vd.type_ref, default) {
                    return Err(ExecError {
                        message: format!(
                            "Variable '${}' default does not match declared type '{}': {}",
                            vd.name, vd.type_ref.name, reason
                        ),
                        path: Vec::new(),
                        code: "GRAPHQL_VARIABLE_COERCION_FAILED".to_string(),
                        location: None,
                    });
                }
            }
        }
    }
    validate_document(document)?;
    // GQ5.7 §5.8.5 — variable type must be allowed in the position it is used.
    for op in document {
        let var_types: HashMap<&str, &GraphqlTypeRef> = op
            .var_defs
            .iter()
            .map(|vd| (vd.name.as_str(), &vd.type_ref))
            .collect();
        let var_has_default: HashSet<&str> = op
            .var_defs
            .iter()
            .filter(|vd| vd.default.is_some())
            .map(|vd| vd.name.as_str())
            .collect();
        let pool: &[GraphqlSchemaField] = match op.op_type {
            OperationType::Query => &schema.queries,
            OperationType::Mutation => &schema.mutations,
            OperationType::Subscription => &schema.subscriptions,
        };
        check_variable_positions_in_selections(
            &op.selection_set,
            pool,
            &var_types,
            &var_has_default,
            schema,
            &op.name,
        )?;
    }
    Ok(())
}

/// GQ5.7 §5.8.5 — recursively check that every `$var` argument usage is
/// compatible with the position's expected type.  Operates top-down: the
/// initial `pool` is Query/Mutation/Subscription root fields; nested
/// selection sets are matched against the corresponding object-type fields.
fn check_variable_positions_in_selections(
    selections: &[Selection],
    pool: &[GraphqlSchemaField],
    var_types: &HashMap<&str, &GraphqlTypeRef>,
    var_has_default: &HashSet<&str>,
    schema: &GraphqlSchema,
    op_name: &Option<String>,
) -> Result<(), ExecError> {
    for sel in selections {
        let Some(field_def) = pool.iter().find(|f| f.name == sel.name) else {
            continue;
        };
        for (arg_name, arg_val) in &sel.args {
            if let Argument::Variable(var_name) = arg_val {
                let Some(arg_def) = field_def.args.iter().find(|a| a.name == *arg_name) else {
                    continue;
                };
                let Some(var_type) = var_types.get(var_name.as_str()) else {
                    continue;
                };
                let has_default = var_has_default.contains(var_name.as_str());
                if !variable_type_allowed_in_position(var_type, &arg_def.type_ref, has_default) {
                    return Err(ExecError {
                        message: format!(
                            "Variable '${}' of type '{}' cannot be used in position of type '{}' (arg '{}' on field '{}')",
                            var_name,
                            type_ref_display(var_type),
                            type_ref_display(&arg_def.type_ref),
                            arg_name,
                            sel.name
                        ),
                        path: Vec::new(),
                        code: "GRAPHQL_VARIABLE_TYPE_MISMATCH".to_string(),
                        location: None,
                    });
                }
            }
        }
        // Recurse into nested selection sets using the object type's field pool.
        if !sel.selection_set.is_empty() {
            let return_type_name = &field_def.return_type.name;
            if let Some(obj) = schema.objects.iter().find(|o| &o.name == return_type_name) {
                check_variable_positions_in_selections(
                    &sel.selection_set,
                    &obj.fields,
                    var_types,
                    var_has_default,
                    schema,
                    op_name,
                )?;
            }
        }
    }
    Ok(())
}

/// Spec §5.8.5 AreTypesCompatible — returns true when a variable declared as
/// `var_type` may be passed to a location requiring `loc_type`.
/// `var_has_default` allows a nullable variable to satisfy a non-null position
/// because the default ensures a value is always present.
fn variable_type_allowed_in_position(
    var_type: &GraphqlTypeRef,
    loc_type: &GraphqlTypeRef,
    var_has_default: bool,
) -> bool {
    // Non-null location: variable must also be non-null, OR have a default.
    if loc_type.non_null && !var_type.non_null && !var_has_default {
        return false;
    }
    // List shape must match.
    if loc_type.list != var_type.list {
        return false;
    }
    // Inner non-null: if location item is non-null, variable item must also be.
    if loc_type.list && loc_type.inner_non_null && !var_type.inner_non_null {
        return false;
    }
    // Named types must agree.
    var_type.name == loc_type.name
}

/// Cheap structural check that a variable's default value is plausible for
/// its declared type. Doesn't run validators or recurse into input objects —
/// those are enforced at request time by `coerce_variables`.
fn check_default_compatible(
    type_ref: &GraphqlTypeRef,
    value: &JsonValue,
) -> Result<(), &'static str> {
    if value.is_null() {
        if type_ref.non_null {
            return Err("non-null variable cannot default to null");
        }
        return Ok(());
    }
    if type_ref.list {
        return match value {
            JsonValue::Array(_) => Ok(()),
            _ => Err("list variable default must be an array"),
        };
    }
    match type_ref.name.as_str() {
        "Int" => {
            if matches!(value, JsonValue::Number(n) if n.is_i64() || n.is_u64()) {
                Ok(())
            } else {
                Err("Int default must be a JSON integer")
            }
        }
        "Float" => match value {
            JsonValue::Number(_) => Ok(()),
            _ => Err("Float default must be a JSON number"),
        },
        "Boolean" => match value {
            JsonValue::Bool(_) => Ok(()),
            _ => Err("Boolean default must be true or false"),
        },
        "String" | "ID" => match value {
            JsonValue::String(_) => Ok(()),
            _ => Err("String/ID default must be a JSON string"),
        },
        // Custom scalars and enums and input objects: deferred to runtime
        // coercion (which has access to the type index).
        _ => Ok(()),
    }
}

fn validate_document(document: &[OperationDef]) -> Result<(), ExecError> {
    // §5.2.1.1 — operation-name uniqueness.
    let mut names: HashSet<&str> = HashSet::new();
    for op in document {
        if let Some(n) = op.name.as_deref() {
            if !names.insert(n) {
                return Err(ExecError {
                    message: format!("Operation name '{}' is declared more than once", n),
                    path: Vec::new(),
                    code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                    location: None,
                });
            }
        }
    }
    // §5.2.2.1 — lone anonymous operation.
    let anonymous_count = document.iter().filter(|op| op.name.is_none()).count();
    if anonymous_count > 0 && document.len() > 1 {
        return Err(ExecError {
            message: "Anonymous operations must be the only operation in the document".to_string(),
            path: Vec::new(),
            code: "GRAPHQL_VALIDATION_FAILED".to_string(),
            location: None,
        });
    }
    // §5.8.1 — variable-name uniqueness within each operation.
    for op in document {
        let mut seen: HashSet<&str> = HashSet::new();
        for vd in &op.var_defs {
            if !seen.insert(vd.name.as_str()) {
                return Err(ExecError {
                    message: format!(
                        "Variable '${}' is declared more than once in operation '{}'",
                        vd.name,
                        op.name.as_deref().unwrap_or("<anonymous>")
                    ),
                    path: Vec::new(),
                    code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                    location: None,
                });
            }
        }
    }
    // §5.8.3 — referenced variables must be declared.
    for op in document {
        let declared: HashSet<&str> = op.var_defs.iter().map(|v| v.name.as_str()).collect();
        if let Some(missing) = first_undeclared_variable(&op.selection_set, &declared) {
            return Err(ExecError {
                message: format!(
                    "Variable '${}' is used but not declared in operation '{}'",
                    missing,
                    op.name.as_deref().unwrap_or("<anonymous>")
                ),
                path: Vec::new(),
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: None,
            });
        }
    }
    // §5.8.4 — all declared variables must be used in the operation.
    for op in document {
        let referenced = all_referenced_variables(&op.selection_set);
        for vd in &op.var_defs {
            if !referenced.contains(vd.name.as_str()) {
                return Err(ExecError {
                    message: format!(
                        "Variable '${}'  is declared but never used in operation '{}'",
                        vd.name,
                        op.name.as_deref().unwrap_or("<anonymous>")
                    ),
                    path: Vec::new(),
                    code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                    location: None,
                });
            }
        }
    }
    Ok(())
}

/// Collect all `$variable` names referenced anywhere in a selection set (recursive).
fn all_referenced_variables<'a>(selections: &'a [Selection]) -> HashSet<&'a str> {
    let mut out = HashSet::new();
    for sel in selections {
        for (_, arg) in &sel.args {
            if let Argument::Variable(name) = arg {
                out.insert(name.as_str());
            }
        }
        out.extend(all_referenced_variables(&sel.selection_set));
    }
    out
}

/// Walk a selection set looking for any `$variable` reference whose name is
/// not in `declared`. Returns the first offender, or `None` if all are valid.
fn first_undeclared_variable<'a>(
    selections: &'a [Selection],
    declared: &HashSet<&str>,
) -> Option<&'a str> {
    for sel in selections {
        for (_, arg) in &sel.args {
            if let Argument::Variable(name) = arg {
                if !declared.contains(name.as_str()) {
                    return Some(name.as_str());
                }
            }
        }
        if let Some(found) = first_undeclared_variable(&sel.selection_set, declared) {
            return Some(found);
        }
    }
    None
}

/// Spec §3.13 / §6.1.4 — apply `@skip(if:)` and `@include(if:)` to a
/// selection set. Drops selections whose `@skip` evaluates to true or
/// whose `@include` evaluates to false. Recurses into nested selection
/// sets. Variables are resolved against `coerced_variables`.
fn apply_skip_include(
    selections: Vec<Selection>,
    coerced_variables: &Map<String, JsonValue>,
) -> Result<Vec<Selection>, ExecError> {
    let mut out = Vec::with_capacity(selections.len());
    for mut sel in selections {
        let mut keep = true;
        for (name, args) in &sel.directives {
            match name.as_str() {
                "skip" | "include" => {
                    let if_arg = args.iter().find(|(n, _)| n == "if").ok_or_else(|| {
                        ExecError::new(format!("Directive '@{}' requires an `if` argument", name))
                    })?;
                    let val = match &if_arg.1 {
                        Argument::Literal(JsonValue::Bool(b)) => *b,
                        Argument::Literal(other) => {
                            return Err(ExecError::new(format!(
                                "@{} expects a Boolean, got {}",
                                name, other
                            )));
                        }
                        Argument::Variable(var_name) => match coerced_variables.get(var_name) {
                            Some(JsonValue::Bool(b)) => *b,
                            Some(other) => {
                                return Err(ExecError::new(format!(
                                    "@{}'s `if` variable '${}' must be Boolean, got {}",
                                    name, var_name, other
                                )));
                            }
                            None => {
                                return Err(ExecError::new(format!(
                                    "@{}'s `if` variable '${}' was not provided",
                                    name, var_name
                                )));
                            }
                        },
                    };
                    let drop = match name.as_str() {
                        "skip" => val,     // @skip(if: true) → drop
                        "include" => !val, // @include(if: false) → drop
                        _ => unreachable!(),
                    };
                    if drop {
                        keep = false;
                        break;
                    }
                }
                _ => {} // Unknown directives are ignored at runtime (forward-compat).
            }
        }
        if !keep {
            continue;
        }
        sel.selection_set = apply_skip_include(sel.selection_set, coerced_variables)?;
        out.push(sel);
    }
    Ok(out)
}

/// Pick the operation that the request is asking for.
fn select_operation<'a>(
    document: &'a [OperationDef],
    requested: Option<&str>,
) -> Result<&'a OperationDef, ExecError> {
    if document.len() == 1 {
        return Ok(&document[0]);
    }
    let name = requested.ok_or_else(|| {
        ExecError::new("Document defines multiple operations; 'operationName' must be provided")
    })?;
    document
        .iter()
        .find(|op| op.name.as_deref() == Some(name))
        .ok_or_else(|| ExecError::new(format!("Operation '{}' not found in document", name)))
}

/// Execute one parsed document against the schema. Returns the JSON body
/// (`{ "data": ..., "errors": [...] }`) for a single request.
pub fn execute_request(decl: &GraphqlDecl, request: &GraphqlHttpRequest) -> JsonValue {
    execute_request_with_overrides(decl, request, None, None)
}

/// Same as [`execute_request`] but consults `overrides` for loader entries
/// and `field_overrides` for top-level query results, both produced
/// per-request by [`pre_resolve_fields`] / [`pre_resolve_loaders`].
pub fn execute_request_with_overrides(
    decl: &GraphqlDecl,
    request: &GraphqlHttpRequest,
    overrides: Option<&LoaderOverrides>,
    field_overrides: Option<&FieldOverrides>,
) -> JsonValue {
    let request_start = std::time::Instant::now();
    let trace_id = next_trace_id();
    let document = match parse_document(&request.query) {
        Ok(doc) => doc,
        Err(e) => {
            let loc = if e.position > 0 {
                Some(byte_offset_to_line_col(&request.query, e.position))
            } else {
                None
            };
            return error_envelope_with_location(&e.message, "GRAPHQL_PARSE_FAILED", loc);
        }
    };

    if let Err(e) = validate_document_with_schema(&document, &decl.schema) {
        return error_envelope(&e.message, &e.code);
    }

    let op = match select_operation(&document, request.operation_name.as_deref()) {
        Ok(op) => op,
        Err(e) => return error_envelope(&e.message, "GRAPHQL_VALIDATION_FAILED"),
    };

    let type_index = TypeIndex::build(&decl.schema);
    let coerced_variables =
        match coerce_variables(&op.var_defs, request.variables.as_ref(), &type_index) {
            Ok(v) => v,
            Err(e) => return error_envelope(&e.message, &e.code),
        };

    execute_pre_parsed(
        decl,
        &request.query,
        op,
        type_index,
        coerced_variables,
        overrides,
        field_overrides,
        request_start,
        trace_id,
    )
}

fn next_trace_id() -> u64 {
    static TRACE_COUNTER: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    TRACE_COUNTER.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// Core executor that operates on pre-parsed, pre-validated, pre-coerced
/// inputs. Both the sync path (`execute_request_with_overrides`) and the
/// async path (`execute_one_async_inner`) funnel into this to avoid
/// redundant parsing, validation, TypeIndex builds, and variable coercion.
fn execute_pre_parsed(
    decl: &GraphqlDecl,
    query_src: &str,
    op: &OperationDef,
    type_index: TypeIndex<'_>,
    coerced_variables: Map<String, JsonValue>,
    overrides: Option<&LoaderOverrides>,
    field_overrides: Option<&FieldOverrides>,
    request_start: std::time::Instant,
    trace_id: u64,
) -> JsonValue {
    let op_name = op.name.clone().unwrap_or_default();
    let op_type_str = match op.op_type {
        OperationType::Query => "query",
        OperationType::Mutation => "mutation",
        OperationType::Subscription => "subscription",
    };

    let fields_pool: &[GraphqlSchemaField] = match op.op_type {
        OperationType::Query => &decl.schema.queries,
        OperationType::Mutation => &decl.schema.mutations,
        OperationType::Subscription => &decl.schema.subscriptions,
    };

    let filtered_selection_set =
        match apply_skip_include(op.selection_set.clone(), &coerced_variables) {
            Ok(v) => v,
            Err(e) => return error_envelope(&e.message, "GRAPHQL_VALIDATION_FAILED"),
        };

    let mut ctx = ExecCtx {
        schema: &decl.schema,
        type_index,
        depth: 0,
        complexity: 0,
        field_count: 0,
        loader_overrides: overrides,
        field_overrides,
        coerced_variables,
        errors: Vec::new(),
        query_src,
    };

    let mut data = Map::new();
    let mut errors: Vec<JsonValue> = Vec::new();
    for sel in &filtered_selection_set {
        let mut path: Vec<String> = Vec::new();
        let key = sel.response_key().to_string();
        match resolve_root_selection(sel, fields_pool, &mut ctx, &mut path) {
            Ok(v) => {
                data.insert(key, v);
            }
            Err(err) => {
                data.insert(key, JsonValue::Null);
                if !is_null_bubble(&err) {
                    let mut ej = serde_json::json!({
                        "message": err.message,
                        "path": err.path,
                        "extensions": { "code": err.code },
                    });
                    if let Some((line, col)) = err.location {
                        ej["locations"] = serde_json::json!([{ "line": line, "column": col }]);
                    }
                    errors.push(ej);
                }
            }
        }
        for e in ctx.errors.drain(..) {
            let mut ej = serde_json::json!({
                "message": e.message,
                "path": e.path,
                "extensions": { "code": e.code },
            });
            if let Some((line, col)) = e.location {
                ej["locations"] = serde_json::json!([{ "line": line, "column": col }]);
            }
            errors.push(ej);
        }
    }

    let mut out = Map::new();
    out.insert("data".to_string(), JsonValue::Object(data));
    if !errors.is_empty() {
        out.insert("errors".to_string(), JsonValue::Array(errors));
    }
    out.insert(
        "extensions".to_string(),
        serde_json::json!({
            "complexity": ctx.complexity,
            "duration_ms": request_start.elapsed().as_millis() as u64,
            "operation_name": op_name,
            "operation_type": op_type_str,
            "trace_id": trace_id,
        }),
    );
    JsonValue::Object(out)
}

/// Execute a batch of requests. Returns either a single JSON body or a JSON
/// array, mirroring the input shape via `was_batch`.
pub fn execute_batch(
    decl: &GraphqlDecl,
    requests: &[GraphqlHttpRequest],
    was_batch: bool,
) -> String {
    if was_batch {
        let arr: Vec<JsonValue> = requests.iter().map(|r| execute_request(decl, r)).collect();
        JsonValue::Array(arr).to_string()
    } else {
        debug_assert_eq!(requests.len(), 1);
        execute_request(decl, &requests[0]).to_string()
    }
}

/// Async variant of [`execute_batch`]. When `bridge` is `Some`, every
/// selected top-level field's `resolve_body` runs once per HTTP request,
/// then every selected loader's body runs with `keys` bound to the keys
/// collected from the parent records produced in the first pass.
pub async fn execute_batch_async(
    decl: &GraphqlDecl,
    requests: &[GraphqlHttpRequest],
    was_batch: bool,
    bridge: Option<&GraphqlExecBridge>,
) -> String {
    let mut results: Vec<JsonValue> = Vec::with_capacity(requests.len());
    for req in requests {
        results.push(execute_one_async(decl, req, bridge).await);
    }
    if was_batch {
        JsonValue::Array(results).to_string()
    } else {
        debug_assert_eq!(results.len(), 1);
        results
            .into_iter()
            .next()
            .unwrap_or(JsonValue::Null)
            .to_string()
    }
}

// ─── GQ3.3 + GQ9.5: Subscription execution over graphql-sse ─────────────────

/// Execute a GraphQL subscription request and stream results over the
/// graphql-sse protocol using the supplied `frame_tx` sender.
///
/// Sends exactly one `event: next` frame with the result, then an
/// `event: complete` frame to signal end-of-stream. This provides a
/// correct graphql-sse baseline (GQ3.3). Full streaming / multi-event
/// subscriptions require async resolver push and are tracked in the roadmap.
pub async fn execute_subscription_graphql_sse(
    decl: &GraphqlDecl,
    request: &GraphqlHttpRequest,
    bridge: Option<&GraphqlExecBridge>,
    frame_tx: tokio::sync::mpsc::Sender<String>,
) -> Result<(), ExecError> {
    // Parse and validate the document.
    let document = parse_document(&request.query).map_err(|e| ExecError {
        message: e.message,
        path: Vec::new(),
        code: "GRAPHQL_PARSE_ERROR".to_string(),
        location: None,
    })?;
    let op = select_operation(&document, request.operation_name.as_deref())?;

    // GQ3.3: Only subscription operations are accepted on this path.
    if op.op_type != OperationType::Subscription {
        return Err(ExecError {
            message:
                "Operation is not a subscription; use the HTTP endpoint for queries and mutations"
                    .to_string(),
            path: Vec::new(),
            code: "WRONG_OPERATION_TYPE".to_string(),
            location: None,
        });
    }

    // Execute through the shared async pipeline, bypassing the subscription
    // rejection guard in `execute_request_with_overrides` by going directly
    // to `execute_one_async_inner`.
    let result = execute_one_async_inner(decl, request, bridge).await;

    // Stream the result as a graphql-sse `next` event followed by `complete`.
    let payload = serde_json::to_string(&result).unwrap_or_else(|_| "{}".to_string());
    let next_frame = format!("event: next\ndata: {}\n\n", payload);
    let _ = frame_tx.send(next_frame).await;
    let _ = frame_tx
        .send("event: complete\ndata: \n\n".to_string())
        .await;
    Ok(())
}

/// pre-resolve loaders (with `keys` bound) → run the sync executor.
///
/// GQ4.5: when the schema declares `limits { timeout: <ms> }`, the whole
/// pipeline runs inside a `tokio::time::timeout` — exceeding the budget
/// returns a `REQUEST_TIMEOUT` envelope rather than dragging the request
/// open indefinitely. Field-level cancellation (GQ3.11) requires async
/// resolvers and is tracked separately.
async fn execute_one_async(
    decl: &GraphqlDecl,
    request: &GraphqlHttpRequest,
    bridge: Option<&GraphqlExecBridge>,
) -> JsonValue {
    let timeout_ms = decl.schema.limits.timeout_ms;
    if let Some(ms) = timeout_ms {
        let dur = std::time::Duration::from_millis(ms);
        match tokio::time::timeout(dur, execute_one_async_inner(decl, request, bridge)).await {
            Ok(value) => value,
            Err(_) => error_envelope(
                &format!("GraphQL request exceeded the {}ms timeout", ms),
                "REQUEST_TIMEOUT",
            ),
        }
    } else {
        execute_one_async_inner(decl, request, bridge).await
    }
}

async fn execute_one_async_inner(
    decl: &GraphqlDecl,
    request: &GraphqlHttpRequest,
    bridge: Option<&GraphqlExecBridge>,
) -> JsonValue {
    let request_start = std::time::Instant::now();
    let trace_id = next_trace_id();
    let Some(bridge) = bridge else {
        return execute_request_with_overrides(decl, request, None, None);
    };

    let document = match parse_document(&request.query) {
        Ok(doc) => doc,
        Err(e) => {
            let loc = if e.position > 0 {
                Some(byte_offset_to_line_col(&request.query, e.position))
            } else {
                None
            };
            return error_envelope_with_location(&e.message, "GRAPHQL_PARSE_FAILED", loc);
        }
    };

    if let Err(e) = validate_document_with_schema(&document, &decl.schema) {
        return error_envelope(&e.message, &e.code);
    }

    let op = match select_operation(&document, request.operation_name.as_deref()) {
        Ok(op) => op,
        Err(e) => return error_envelope(&e.message, "GRAPHQL_VALIDATION_FAILED"),
    };
    let pool: &[GraphqlSchemaField] = match op.op_type {
        OperationType::Query => &decl.schema.queries,
        OperationType::Mutation => &decl.schema.mutations,
        OperationType::Subscription => &decl.schema.subscriptions,
    };

    let (_selected_fields, selected_loaders) = walk_selected(decl, op, pool);

    let type_index = TypeIndex::build(&decl.schema);
    let coerced_variables =
        match coerce_variables(&op.var_defs, request.variables.as_ref(), &type_index) {
            Ok(v) => v,
            Err(e) => return error_envelope(&e.message, &e.code),
        };

    let field_overrides =
        pre_resolve_fields(decl, bridge, op, &coerced_variables, &type_index).await;
    let loader_overrides =
        pre_resolve_loaders(decl, bridge, &field_overrides, &selected_loaders).await;

    execute_pre_parsed(
        decl,
        &request.query,
        op,
        type_index,
        coerced_variables,
        Some(&loader_overrides),
        Some(&field_overrides),
        request_start,
        trace_id,
    )
}

/// Walk the operation's selection set to find which top-level fields and
/// which loaders are referenced — recursively, so chains like
/// `event → items → subitems` collect every loader along the path.
/// Skips introspection meta fields (`__typename`, `__schema`, `__type`).
fn walk_selected(
    decl: &GraphqlDecl,
    op: &OperationDef,
    pool: &[GraphqlSchemaField],
) -> (HashSet<String>, HashSet<String>) {
    let mut fields = HashSet::new();
    let mut loaders = HashSet::new();
    for sel in &op.selection_set {
        if sel.name.starts_with("__") {
            continue;
        }
        fields.insert(sel.name.clone());
        let Some(top_field) = pool.iter().find(|f| f.name == sel.name) else {
            continue;
        };
        // For each top-level field, descend through its selection_set into
        // the object graph collecting every loader reached along the way.
        walk_object_selections(
            decl,
            &top_field.return_type.name,
            &sel.selection_set,
            &mut loaders,
        );
    }
    (fields, loaders)
}

/// Descend into `selections` against the schema declaration of `type_name`,
/// adding every loader referenced (and recursing through that loader's
/// element type so nested loaders are found too).
fn walk_object_selections(
    decl: &GraphqlDecl,
    type_name: &str,
    selections: &[Selection],
    loaders: &mut HashSet<String>,
) {
    let Some(obj) = decl.schema.objects.iter().find(|o| o.name == type_name) else {
        return;
    };
    for child in selections {
        if child.name.starts_with("__") {
            continue;
        }
        let Some(obj_field) = obj.fields.iter().find(|f| f.name == child.name) else {
            continue;
        };
        let next_type_name = if let Some(lref) = &obj_field.loader {
            loaders.insert(lref.loader_name.clone());
            // Loader's own return type is what its child selections will
            // walk over (e.g. EventItems returns Item; subitems lives on Item).
            decl.schema
                .loaders
                .iter()
                .find(|l| l.name == lref.loader_name)
                .map(|l| l.return_type.name.as_str())
                .unwrap_or(obj_field.return_type.name.as_str())
        } else {
            obj_field.return_type.name.as_str()
        };
        if !child.selection_set.is_empty() {
            walk_object_selections(decl, next_type_name, &child.selection_set, loaders);
        }
    }
}

#[inline]
fn pool_find<'a>(pool: &'a [GraphqlSchemaField], name: &str) -> Option<&'a GraphqlSchemaField> {
    pool.iter().find(|f| f.name == name)
}

/// Top-level field resolution entry point. Handles introspection
/// (`__typename`, `__schema`, `__type`) and dispatches the rest through the
/// type-aware resolver.
fn resolve_root_selection(
    sel: &Selection,
    pool: &[GraphqlSchemaField],
    ctx: &mut ExecCtx<'_>,
    path: &mut Vec<String>,
) -> Result<JsonValue, ExecError> {
    if sel.name == "__typename" {
        return Ok(JsonValue::String("Query".to_string()));
    }
    if sel.name == "__schema" {
        return Ok(introspection_schema(ctx.schema));
    }
    if sel.name == "__type" {
        return Ok(introspection_type(sel, ctx));
    }

    let field = pool_find(pool, &sel.name).ok_or_else(|| {
        let mut p = path.clone();
        p.push(sel.name.clone());
        ExecError {
            message: format!("Cannot query field '{}' on schema", sel.name),
            path: p,
            code: "GRAPHQL_VALIDATION_FAILED".to_string(),
            location: ctx.sel_location(sel),
        }
    })?;

    enter_field(ctx, field, path, &sel.name)?;
    let result = resolve_field(field, sel, None, ctx, path);
    leave_field(ctx);
    result
}

/// Increment counters and check schema-level limits before resolving a field.
fn enter_field(
    ctx: &mut ExecCtx<'_>,
    field: &GraphqlSchemaField,
    path: &[String],
    name: &str,
) -> Result<(), ExecError> {
    ctx.depth += 1;
    ctx.field_count += 1;
    let cost = field
        .complexity
        .as_ref()
        .map(|c| c.base.max(0.0) as u64)
        .unwrap_or(1);
    ctx.complexity = ctx.complexity.saturating_add(cost);

    let limits = &ctx.schema.limits;
    if let Some(max_depth) = limits.max_depth {
        if ctx.depth > max_depth {
            let mut p = path.to_vec();
            p.push(name.to_string());
            return Err(ExecError {
                message: format!("Query exceeds max depth of {}", max_depth),
                path: p,
                code: "GRAPHQL_DEPTH_EXCEEDED".to_string(),
                location: None,
            });
        }
    }
    if let Some(max_complexity) = limits.max_complexity {
        if ctx.complexity > max_complexity {
            let mut p = path.to_vec();
            p.push(name.to_string());
            return Err(ExecError {
                message: format!("Query exceeds max complexity of {}", max_complexity),
                path: p,
                code: "GRAPHQL_COMPLEXITY_EXCEEDED".to_string(),
                location: None,
            });
        }
    }
    if let Some(max_aliases) = limits.max_aliases {
        if ctx.field_count > max_aliases {
            let mut p = path.to_vec();
            p.push(name.to_string());
            return Err(ExecError {
                message: format!("Query exceeds max field count of {}", max_aliases),
                path: p,
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: None,
            });
        }
    }
    Ok(())
}

fn leave_field(ctx: &mut ExecCtx<'_>) {
    if ctx.depth > 0 {
        ctx.depth -= 1;
    }
}

/// Resolve a single field selection. `parent` is `Some` for nested object
/// fields and `None` for root operations.
fn resolve_field(
    field: &GraphqlSchemaField,
    sel: &Selection,
    parent: Option<&JsonValue>,
    ctx: &mut ExecCtx<'_>,
    path: &mut Vec<String>,
) -> Result<JsonValue, ExecError> {
    // 1) Validate args by name.
    for (aname, _) in &sel.args {
        if !field.args.iter().any(|d| &d.name == aname) {
            let mut p = path.clone();
            p.push(sel.name.clone());
            return Err(ExecError {
                message: format!("Unknown argument '{}' on field '{}'", aname, sel.name),
                path: p,
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: ctx.sel_location(sel),
            });
        }
    }

    // 1b) GQ4.9: leaf-vs-composite selection validation. Object types must
    //     have a selection set; enums and named scalars must not. The `any`
    //     type is treated as polymorphic and skips this check.
    let has_selection = !sel.selection_set.is_empty();
    let tname = field.return_type.name.as_str();
    let is_object_type = !field.return_type.list && ctx.type_index.objects.contains_key(tname);
    let is_enum_type = ctx.type_index.enums.contains_key(tname);
    let is_known_scalar = matches!(
        tname,
        "Int"
            | "Float"
            | "Boolean"
            | "String"
            | "ID"
            | "str"
            | "num"
            | "bool"
            | "timestamp"
            | "duration"
    );
    if has_selection && !field.return_type.list && (is_enum_type || is_known_scalar) {
        let mut p = path.clone();
        p.push(sel.name.clone());
        return Err(ExecError {
            message: format!(
                "Field '{}' of type '{}' must not have a selection set",
                sel.name, tname
            ),
            path: p,
            code: "GRAPHQL_VALIDATION_FAILED".to_string(),
            location: ctx.sel_location(sel),
        });
    }
    if !has_selection && is_object_type {
        let mut p = path.clone();
        p.push(sel.name.clone());
        return Err(ExecError {
            message: format!(
                "Field '{}' of object type '{}' must have a selection set",
                sel.name, tname
            ),
            path: p,
            code: "GRAPHQL_VALIDATION_FAILED".to_string(),
            location: ctx.sel_location(sel),
        });
    }
    // For lists, the element constraints apply when the inner type is a
    // known leaf or a declared object. Same predicates, but only when the
    // selection-set requirement disagrees with the inner kind.
    if field.return_type.list {
        let inner_object = ctx.type_index.objects.contains_key(tname);
        if has_selection && (is_enum_type || is_known_scalar) {
            let mut p = path.clone();
            p.push(sel.name.clone());
            return Err(ExecError {
                message: format!(
                    "Field '{}' of list type '[{}]' must not have a selection set",
                    sel.name, tname
                ),
                path: p,
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: ctx.sel_location(sel),
            });
        }
        if !has_selection && inner_object {
            let mut p = path.clone();
            p.push(sel.name.clone());
            return Err(ExecError {
                message: format!(
                    "Field '{}' of list type '[{}]' must have a selection set",
                    sel.name, tname
                ),
                path: p,
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: ctx.sel_location(sel),
            });
        }
    }

    // 2) Resolve all declared args (variables, defaults, enum coercion,
    //    validators) into a name -> JsonValue map.
    let arg_values = resolve_arguments(field, sel, ctx, path)?;

    // 3) Auth gating. Without a per-request auth context we treat any
    //    declared `auth` block as denied; on_denied controls whether that
    //    yields null or a typed error.
    if let Some(auth) = &field.auth {
        let denied = match (&auth.kind, auth.role.as_deref()) {
            (GraphqlAuthKind::Required, _) => true,
            (GraphqlAuthKind::Role, _) => true,
            (GraphqlAuthKind::Allow, _) => true,
        };
        if denied {
            return match &auth.on_denied {
                GraphqlAuthDenied::Null => Ok(JsonValue::Null),
                GraphqlAuthDenied::Error(msg) => {
                    let mut p = path.clone();
                    p.push(sel.name.clone());
                    let code = if matches!(auth.kind, GraphqlAuthKind::Required) {
                        "UNAUTHORIZED"
                    } else {
                        "FORBIDDEN"
                    };
                    Err(ExecError {
                        message: msg.clone(),
                        path: p,
                        code: code.to_string(),
                        location: ctx.sel_location(sel),
                    })
                }
            };
        }
    }

    // 4) Resolve the raw value: loader, parent.field, per-request override,
    //    or the JSON-literal compile-time default.
    let raw = if let Some(loader_ref) = &field.loader {
        resolve_loader_value(field, loader_ref, parent, &arg_values, ctx, sel, path)?
    } else if let Some(parent_obj) = parent {
        match parent_obj {
            JsonValue::Object(map) => map.get(&field.name).cloned().unwrap_or(JsonValue::Null),
            _ => JsonValue::Null,
        }
    } else if let Some(value) = ctx.field_overrides.and_then(|o| o.get(field.name.as_str())) {
        value.clone()
    } else {
        field.default.clone()
    };

    // 5) Project through selection set / type system.
    path.push(sel.name.clone());
    let projected = project_with_type(&raw, &field.return_type, &sel.selection_set, ctx, path);
    path.pop();
    let value = projected?;

    // 6) Nullability check (spec §13.4 — minimal: non-null leaf must not be
    //    null at this position; we surface as field error and the caller
    //    decides whether to bubble).
    if value.is_null() && field.return_type.non_null {
        let mut p = path.clone();
        p.push(sel.name.clone());
        return Err(ExecError {
            message: format!(
                "Field '{}' returned null but its type is non-null",
                sel.name
            ),
            path: p,
            code: "GRAPHQL_NULLABILITY_VIOLATION".to_string(),
            location: ctx.sel_location(sel),
        });
    }
    Ok(value)
}

/// Resolve a loader-backed field. Supports two key sources:
/// - `key: argName`  → look up `arg_values[argName]`
/// - `key: self.x`   → look up `parent.x`
fn resolve_loader_value(
    field: &GraphqlSchemaField,
    loader_ref: &GraphqlFieldLoaderRef,
    parent: Option<&JsonValue>,
    arg_values: &Map<String, JsonValue>,
    ctx: &ExecCtx<'_>,
    sel: &Selection,
    path: &[String],
) -> Result<JsonValue, ExecError> {
    let loader = ctx
        .type_index
        .loaders
        .get(loader_ref.loader_name.as_str())
        .ok_or_else(|| {
            let mut p = path.to_vec();
            p.push(sel.name.clone());
            ExecError {
                message: format!(
                    "Loader '{}' referenced by field '{}' is not declared",
                    loader_ref.loader_name, sel.name
                ),
                path: p,
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: if sel.position > 0 {
                    Some(byte_offset_to_line_col(ctx.query_src, sel.position))
                } else {
                    None
                },
            }
        })?;

    let key_value: JsonValue = if loader_ref.key_is_self {
        match parent {
            Some(JsonValue::Object(map)) => map
                .get(&loader_ref.key_arg)
                .cloned()
                .unwrap_or(JsonValue::Null),
            _ => JsonValue::Null,
        }
    } else {
        arg_values
            .get(&loader_ref.key_arg)
            .cloned()
            .unwrap_or(JsonValue::Null)
    };

    if key_value.is_null() {
        return Ok(if field.return_type.list {
            JsonValue::Array(Vec::new())
        } else {
            JsonValue::Null
        });
    }

    let key = json_to_loader_key(&key_value).ok_or_else(|| {
        let mut p = path.to_vec();
        p.push(sel.name.clone());
        ExecError {
            message: format!(
                "Loader key '{}' on field '{}' must be scalar",
                loader_ref.key_arg, sel.name
            ),
            path: p,
            code: "GRAPHQL_VALIDATION_FAILED".to_string(),
            location: if sel.position > 0 {
                Some(byte_offset_to_line_col(ctx.query_src, sel.position))
            } else {
                None
            },
        }
    })?;

    if let Some(value) = ctx
        .loader_overrides
        .and_then(|o| o.get(loader.name.as_str()))
        .and_then(|m| m.get(&key))
    {
        Ok(value.clone())
    } else if let Some(value) = loader.entries.get(&key) {
        Ok(value.clone())
    } else if field.return_type.list {
        Ok(JsonValue::Array(Vec::new()))
    } else {
        Ok(JsonValue::Null)
    }
}

/// Coerce, default, and validate argument values into a name → JsonValue map.
fn resolve_arguments(
    field: &GraphqlSchemaField,
    sel: &Selection,
    ctx: &ExecCtx<'_>,
    path: &[String],
) -> Result<Map<String, JsonValue>, ExecError> {
    coerce_field_args(field, sel, &ctx.coerced_variables, &ctx.type_index, path)
}

/// Same as [`resolve_arguments`] but takes its dependencies explicitly so it
/// can be reused from the per-request pre-resolve path (which has no
/// `ExecCtx` yet but still needs to bind args into the resolver's scope).
fn coerce_field_args(
    field: &GraphqlSchemaField,
    sel: &Selection,
    coerced_variables: &Map<String, JsonValue>,
    type_index: &TypeIndex<'_>,
    path: &[String],
) -> Result<Map<String, JsonValue>, ExecError> {
    let mut out = Map::new();
    for arg_def in &field.args {
        let provided = sel.args.iter().find(|(n, _)| n == &arg_def.name);
        let value: JsonValue = match provided {
            Some((_, Argument::Literal(v))) => v.clone(),
            Some((_, Argument::Variable(name))) => {
                coerced_variables.get(name).cloned().ok_or_else(|| {
                    let mut p = path.to_vec();
                    p.push(sel.name.clone());
                    ExecError {
                        message: format!("Variable '${}' was not provided", name),
                        path: p,
                        code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                        location: None,
                    }
                })?
            }
            None => arg_def.default.clone().unwrap_or(JsonValue::Null),
        };

        // Required (non-null) without value → error.
        if arg_def.type_ref.non_null && value.is_null() {
            let mut p = path.to_vec();
            p.push(sel.name.clone());
            return Err(ExecError {
                message: format!(
                    "Argument '{}' on field '{}' is required",
                    arg_def.name, sel.name
                ),
                path: p,
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: None,
            });
        }

        // Enum coercion: accept either variant name or wire value.
        let coerced = if let Some(enum_decl) = type_index.enums.get(arg_def.type_ref.name.as_str())
        {
            coerce_enum(enum_decl, &value, &arg_def.name, &sel.name, path)?
        } else {
            value
        };

        // Validators.
        run_validators(
            &arg_def.validators,
            &coerced,
            &arg_def.name,
            &sel.name,
            path,
        )?;

        out.insert(arg_def.name.clone(), coerced);
    }
    // Surface unprovided variables for any vars referenced even if filtered above.
    for (_, arg) in &sel.args {
        if let Argument::Variable(name) = arg {
            if !coerced_variables.contains_key(name) {
                let mut p = path.to_vec();
                p.push(sel.name.clone());
                return Err(ExecError {
                    message: format!("Variable '${}' was not provided", name),
                    path: p,
                    code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                    location: None,
                });
            }
        }
    }
    Ok(out)
}

/// GQ5.2-5.6: coerce request `variables` against the operation's declared
/// `var_defs`. Applies defaults, enforces required+non-null, and converts
/// scalars/enums/lists to their canonical wire shape. Variables not declared
/// by the operation are silently dropped (the executor will surface
/// "Variable '$x' was not provided" if any field references them).
fn coerce_variables(
    var_defs: &[VarDef],
    incoming: Option<&Map<String, JsonValue>>,
    types: &TypeIndex<'_>,
) -> Result<Map<String, JsonValue>, ExecError> {
    let mut out = Map::new();
    let empty = Map::new();
    let provided = incoming.unwrap_or(&empty);
    for vd in var_defs {
        let raw = match provided.get(&vd.name) {
            Some(v) if !v.is_null() => Some(v.clone()),
            Some(_) | None => vd.default.clone(),
        };
        let value = match raw {
            Some(v) => v,
            None => {
                if vd.type_ref.non_null {
                    return Err(ExecError {
                        message: format!(
                            "Variable '${}' of required type '{}' was not provided",
                            vd.name,
                            type_ref_display(&vd.type_ref)
                        ),
                        path: Vec::new(),
                        code: "GRAPHQL_VARIABLE_COERCION_FAILED".to_string(),
                        location: None,
                    });
                }
                JsonValue::Null
            }
        };
        let coerced = coerce_var_value(&value, &vd.type_ref, &vd.name, types)?;
        out.insert(vd.name.clone(), coerced);
    }
    Ok(out)
}

fn type_ref_display(t: &GraphqlTypeRef) -> String {
    let inner = if t.list {
        let inner_bang = if t.inner_non_null { "!" } else { "" };
        format!("[{}{}]", t.name, inner_bang)
    } else {
        t.name.clone()
    };
    if t.non_null {
        format!("{}!", inner)
    } else {
        inner
    }
}

fn coerce_var_value(
    value: &JsonValue,
    type_ref: &GraphqlTypeRef,
    var_name: &str,
    types: &TypeIndex<'_>,
) -> Result<JsonValue, ExecError> {
    if value.is_null() {
        if type_ref.non_null {
            return Err(ExecError {
                message: format!(
                    "Variable '${}' of non-null type '{}' must not be null",
                    var_name,
                    type_ref_display(type_ref)
                ),
                path: Vec::new(),
                code: "GRAPHQL_VARIABLE_COERCION_FAILED".to_string(),
                location: None,
            });
        }
        return Ok(JsonValue::Null);
    }
    if type_ref.list {
        let elem_ref = GraphqlTypeRef {
            name: type_ref.name.clone(),
            list: false,
            non_null: type_ref.inner_non_null,
            inner_non_null: false,
        };
        return match value {
            JsonValue::Array(items) => {
                let mut out = Vec::with_capacity(items.len());
                for item in items {
                    out.push(coerce_var_value(item, &elem_ref, var_name, types)?);
                }
                Ok(JsonValue::Array(out))
            }
            // Spec §5.6.1: a single value at a list position is coerced to
            // a singleton list.
            other => Ok(JsonValue::Array(vec![coerce_var_value(
                other, &elem_ref, var_name, types,
            )?])),
        };
    }
    match type_ref.name.as_str() {
        "Int" | "num" => match value {
            JsonValue::Number(n) => {
                if n.as_i64().is_some() {
                    Ok(value.clone())
                } else if let Some(f) = n.as_f64() {
                    if f.fract() == 0.0 && f >= i64::MIN as f64 && f <= i64::MAX as f64 {
                        Ok(JsonValue::Number(serde_json::Number::from(f as i64)))
                    } else {
                        Err(var_type_err(var_name, type_ref, value))
                    }
                } else {
                    Err(var_type_err(var_name, type_ref, value))
                }
            }
            _ => Err(var_type_err(var_name, type_ref, value)),
        },
        "Float" => match value {
            JsonValue::Number(n) => {
                if let Some(f) = n.as_f64() {
                    serde_json::Number::from_f64(f)
                        .map(JsonValue::Number)
                        .ok_or_else(|| var_type_err(var_name, type_ref, value))
                } else {
                    Err(var_type_err(var_name, type_ref, value))
                }
            }
            _ => Err(var_type_err(var_name, type_ref, value)),
        },
        "Boolean" | "bool" => match value {
            JsonValue::Bool(_) => Ok(value.clone()),
            _ => Err(var_type_err(var_name, type_ref, value)),
        },
        "String" | "str" | "timestamp" | "duration" => match value {
            JsonValue::String(_) => Ok(value.clone()),
            _ => Err(var_type_err(var_name, type_ref, value)),
        },
        "ID" => match value {
            JsonValue::String(_) => Ok(value.clone()),
            JsonValue::Number(n) => Ok(JsonValue::String(n.to_string())),
            _ => Err(var_type_err(var_name, type_ref, value)),
        },
        "any" => Ok(value.clone()),
        name if types.enums.contains_key(name) => {
            let decl = types.enums.get(name).unwrap();
            let s = value.as_str().ok_or_else(|| ExecError {
                message: format!(
                    "Variable '${}' expected enum '{}', got non-string value",
                    var_name, name
                ),
                path: Vec::new(),
                code: "GRAPHQL_VARIABLE_COERCION_FAILED".to_string(),
                location: None,
            })?;
            for v in &decl.variants {
                if v.name == s || v.wire_value == s {
                    return Ok(JsonValue::String(v.wire_value.clone()));
                }
            }
            Err(ExecError {
                message: format!(
                    "Variable '${}' value '{}' is not a member of enum '{}'",
                    var_name, s, name
                ),
                path: Vec::new(),
                code: "GRAPHQL_VARIABLE_COERCION_FAILED".to_string(),
                location: None,
            })
        }
        name if types.inputs.contains_key(name) => match value {
            JsonValue::Object(_) => Ok(value.clone()),
            _ => Err(var_type_err(var_name, type_ref, value)),
        },
        // GQ2.12: custom scalars — accept scalar-shaped JSON values.
        name if types.custom_scalars.contains_key(name) => match value {
            JsonValue::String(_) | JsonValue::Number(_) | JsonValue::Bool(_) => Ok(value.clone()),
            _ => Err(var_type_err(var_name, type_ref, value)),
        },
        // Unknown type — pass through (forward-compat).
        _ => Ok(value.clone()),
    }
}

fn var_type_err(var_name: &str, t: &GraphqlTypeRef, value: &JsonValue) -> ExecError {
    ExecError {
        message: format!(
            "Variable '${}' got invalid value {} for type '{}'",
            var_name,
            value,
            type_ref_display(t)
        ),
        path: Vec::new(),
        code: "GRAPHQL_VARIABLE_COERCION_FAILED".to_string(),
        location: None,
    }
}

fn coerce_enum(
    decl: &GraphqlEnumDecl,
    value: &JsonValue,
    arg_name: &str,
    field_name: &str,
    path: &[String],
) -> Result<JsonValue, ExecError> {
    if value.is_null() {
        return Ok(JsonValue::Null);
    }
    let s = value
        .as_str()
        .ok_or_else(|| {
            let mut p = path.to_vec();
            p.push(field_name.to_string());
            ExecError {
                message: format!(
                    "Argument '{}' expected enum '{}' (string), got {}",
                    arg_name, decl.name, value
                ),
                path: p,
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: None,
            }
        })?
        .to_string();
    for v in &decl.variants {
        if v.name == s || v.wire_value == s {
            return Ok(JsonValue::String(v.wire_value.clone()));
        }
    }
    let mut p = path.to_vec();
    p.push(field_name.to_string());
    Err(ExecError {
        message: format!(
            "Argument '{}' value '{}' is not a member of enum '{}'",
            arg_name, s, decl.name
        ),
        path: p,
        code: "GRAPHQL_VALIDATION_FAILED".to_string(),
        location: None,
    })
}

fn run_validators(
    validators: &[GraphqlValidator],
    value: &JsonValue,
    arg_name: &str,
    field_name: &str,
    path: &[String],
) -> Result<(), ExecError> {
    for v in validators {
        let ok = match v.kind.as_str() {
            "min" => match (value.as_f64(), v.value.as_f64()) {
                (Some(a), Some(b)) => a >= b,
                _ => true,
            },
            "max" => match (value.as_f64(), v.value.as_f64()) {
                (Some(a), Some(b)) => a <= b,
                _ => true,
            },
            "min_length" => match (value.as_str(), v.value.as_u64()) {
                (Some(s), Some(n)) => s.chars().count() as u64 >= n,
                _ => true,
            },
            "max_length" => match (value.as_str(), v.value.as_u64()) {
                (Some(s), Some(n)) => s.chars().count() as u64 <= n,
                _ => true,
            },
            "one_of" => match v.value.as_array() {
                Some(arr) => arr.iter().any(|x| x == value),
                None => true,
            },
            // Unknown validator kinds are ignored (forward compatibility).
            _ => true,
        };
        if !ok {
            let mut p = path.to_vec();
            p.push(field_name.to_string());
            return Err(ExecError {
                message: format!(
                    "Argument '{}' on field '{}' failed validator '{}'",
                    arg_name, field_name, v.kind
                ),
                path: p,
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: None,
            });
        }
    }
    Ok(())
}

fn json_to_loader_key(value: &JsonValue) -> Option<String> {
    match value {
        JsonValue::String(s) => Some(s.clone()),
        JsonValue::Number(n) => Some(n.to_string()),
        JsonValue::Bool(b) => Some(b.to_string()),
        JsonValue::Null => None,
        JsonValue::Array(_) | JsonValue::Object(_) => None,
    }
}

/// Project a resolved value through a selection set, type-aware:
/// - Lists recurse on each element using the same type's non-list view.
/// - Object types look up their `object` declaration for nested field
///   resolvers (loaders, defaults, sub-selections).
/// - Scalars/enums/unknown types fall back to JSON-shape projection so that
///   ad-hoc literal resolvers continue to work.
fn project_with_type(
    value: &JsonValue,
    type_ref: &GraphqlTypeRef,
    selection_set: &[Selection],
    ctx: &mut ExecCtx<'_>,
    path: &mut Vec<String>,
) -> Result<JsonValue, ExecError> {
    if value.is_null() {
        return Ok(JsonValue::Null);
    }

    // List handling.
    if type_ref.list {
        if let JsonValue::Array(items) = value {
            let inner = GraphqlTypeRef {
                name: type_ref.name.clone(),
                list: false,
                non_null: type_ref.inner_non_null,
                inner_non_null: false,
            };
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                path.push(i.to_string());
                let v = project_with_type(item, &inner, selection_set, ctx, path);
                path.pop();
                let v = match v {
                    Ok(v) => v,
                    Err(e) => {
                        // GQ3.7/7.6: record the leaf error once, then either
                        // bubble (if the inner type is non-null) or absorb
                        // by writing null at this index.
                        if !is_null_bubble(&e) {
                            ctx.errors.push(e);
                        }
                        if type_ref.inner_non_null {
                            return Err(null_bubble());
                        }
                        JsonValue::Null
                    }
                };
                if v.is_null() && type_ref.inner_non_null {
                    let mut p = path.clone();
                    p.push(i.to_string());
                    ctx.errors.push(ExecError {
                        message: format!("Non-null list element was null at index {}", i),
                        path: p,
                        code: "GRAPHQL_NULLABILITY_VIOLATION".to_string(),
                        location: None,
                    });
                    return Err(null_bubble());
                }
                out.push(v);
            }
            return Ok(JsonValue::Array(out));
        } else {
            // Non-list value at a list type: wrap as singleton or error.
            return Err(ExecError {
                message: format!(
                    "Field at path '{}' expected a list of '{}', got {}",
                    path.join("."),
                    type_ref.name,
                    value
                ),
                path: path.clone(),
                code: "GRAPHQL_TYPE_MISMATCH".to_string(),
                location: None,
            });
        }
    }

    // Object types.
    if let Some(object_decl) = ctx.type_index.objects.get(type_ref.name.as_str()).copied() {
        if selection_set.is_empty() {
            return Err(ExecError {
                message: format!(
                    "Field at path '{}' of object type '{}' must have a selection set",
                    path.join("."),
                    type_ref.name
                ),
                path: path.clone(),
                code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                location: None,
            });
        }
        let mut out = Map::new();
        for sub in selection_set {
            // Introspection inside any object.
            if sub.name == "__typename" {
                out.insert(
                    sub.response_key().to_string(),
                    JsonValue::String(object_decl.name.clone()),
                );
                continue;
            }
            let field = match ctx
                .type_index
                .obj_fields
                .get(&(object_decl.name.as_str(), sub.name.as_str()))
            {
                Some(f) => *f,
                None => {
                    let mut p = path.clone();
                    p.push(sub.name.clone());
                    return Err(ExecError {
                        message: format!(
                            "Cannot query field '{}' on type '{}'",
                            sub.name, object_decl.name
                        ),
                        path: p,
                        code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                        location: ctx.sel_location(sub),
                    });
                }
            };
            enter_field(ctx, field, path, &sub.name)?;
            let resolved = resolve_field(field, sub, Some(value), ctx, path);
            leave_field(ctx);
            match resolved {
                Ok(v) => {
                    out.insert(sub.response_key().to_string(), v);
                }
                Err(e) => {
                    // GQ3.7/7.6: record the leaf error once, then either
                    // bubble (when the sub-field is non-null and we cannot
                    // absorb here) or absorb by writing null at this key.
                    if !is_null_bubble(&e) {
                        ctx.errors.push(e);
                    }
                    if field.return_type.non_null {
                        return Err(null_bubble());
                    }
                    out.insert(sub.response_key().to_string(), JsonValue::Null);
                }
            }
        }
        return Ok(JsonValue::Object(out));
    }

    // GQ2.8/2.9: Union type dispatch by __typename
    if let Some(_union_decl) = ctx.type_index.unions.get(type_ref.name.as_str()).copied() {
        let typename = value
            .get("__typename")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if let Some(obj) = ctx.type_index.objects.get(typename).copied() {
            let concrete_ref = GraphqlTypeRef {
                name: obj.name.clone(),
                list: type_ref.list,
                non_null: type_ref.non_null,
                inner_non_null: type_ref.inner_non_null,
            };
            return project_with_type(value, &concrete_ref, selection_set, ctx, path);
        }
        return project_value_json(value, selection_set, path);
    }

    // GQ2.7/2.9: Interface type dispatch by __typename
    if let Some(_iface) = ctx
        .type_index
        .interfaces
        .get(type_ref.name.as_str())
        .copied()
    {
        let typename = value
            .get("__typename")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        if let Some(obj) = ctx.type_index.objects.get(typename).copied() {
            let concrete_ref = GraphqlTypeRef {
                name: obj.name.clone(),
                list: type_ref.list,
                non_null: type_ref.non_null,
                inner_non_null: type_ref.inner_non_null,
            };
            return project_with_type(value, &concrete_ref, selection_set, ctx, path);
        }
        return project_value_json(value, selection_set, path);
    }

    // No object decl; fall back to JSON-shape projection (legacy behaviour).
    project_value_json(value, selection_set, path)
}

/// Legacy structural projection used when a type has no object declaration.
fn project_value_json(
    value: &JsonValue,
    selection_set: &[Selection],
    path: &mut Vec<String>,
) -> Result<JsonValue, ExecError> {
    if selection_set.is_empty() {
        return Ok(value.clone());
    }
    match value {
        JsonValue::Null => Ok(JsonValue::Null),
        JsonValue::Array(items) => {
            let mut out = Vec::with_capacity(items.len());
            for (i, item) in items.iter().enumerate() {
                path.push(i.to_string());
                let v = project_value_json(item, selection_set, path)?;
                path.pop();
                out.push(v);
            }
            Ok(JsonValue::Array(out))
        }
        JsonValue::Object(obj) => {
            let mut out = Map::new();
            for sel in selection_set {
                if sel.name == "__typename" {
                    out.insert(
                        sel.response_key().to_string(),
                        JsonValue::String("Object".to_string()),
                    );
                    continue;
                }
                if !sel.args.is_empty() {
                    return Err(ExecError {
                        message: format!(
                            "Field '{}' on nested object does not accept arguments",
                            sel.name
                        ),
                        path: {
                            let mut p = path.clone();
                            p.push(sel.name.clone());
                            p
                        },
                        code: "GRAPHQL_VALIDATION_FAILED".to_string(),
                        location: None,
                    });
                }
                let nested = obj.get(&sel.name).cloned().unwrap_or(JsonValue::Null);
                path.push(sel.name.clone());
                let v = project_value_json(&nested, &sel.selection_set, path)?;
                path.pop();
                out.insert(sel.response_key().to_string(), v);
            }
            Ok(JsonValue::Object(out))
        }
        _ => Err(ExecError {
            message: format!(
                "Cannot apply a selection set to scalar value at path '{}'",
                path.join(".")
            ),
            path: path.clone(),
            code: "GRAPHQL_TYPE_MISMATCH".to_string(),
            location: None,
        }),
    }
}

// ── Introspection (minimal) ───────────────────────────────────────

/// Built-in scalar names always exposed via introspection so client
/// codegen tools (Apollo, GraphiQL, Altair) can resolve every type
/// reference appearing in field signatures. The names cover both the
/// canonical GraphQL scalars and the Ryo-flavoured aliases (`str`,
/// `num`, `bool`, `timestamp`, `duration`, `any`) that may appear in
/// schemas authored against the Ryo type vocabulary.
const BUILTIN_SCALARS: &[&str] = &[
    "ID",
    "String",
    "Int",
    "Float",
    "Boolean",
    "str",
    "num",
    "bool",
    "timestamp",
    "duration",
    "any",
];

/// Build a name → `__TypeKind` index for every named type the schema
/// can mention (objects, enums, inputs, operation roots, scalars). Used
/// by [`type_ref_to_json`] so each `__Type` entry advertises a valid
/// GraphQL `kind` rather than the placeholder `"NAMED"`.
fn build_kind_index(schema: &GraphqlSchema) -> HashMap<String, &'static str> {
    let cap = BUILTIN_SCALARS.len()
        + schema.objects.len()
        + schema.enums.len()
        + schema.inputs.len()
        + schema.interfaces.len()
        + schema.unions.len()
        + schema.custom_scalars.len()
        + 3;
    let mut idx: HashMap<String, &'static str> = HashMap::with_capacity(cap);
    for s in BUILTIN_SCALARS {
        idx.insert((*s).to_string(), "SCALAR");
    }
    for o in &schema.objects {
        idx.insert(o.name.clone(), "OBJECT");
    }
    for e in &schema.enums {
        idx.insert(e.name.clone(), "ENUM");
    }
    for i in &schema.inputs {
        idx.insert(i.name.clone(), "INPUT_OBJECT");
    }
    for i in &schema.interfaces {
        idx.insert(i.name.clone(), "INTERFACE");
    }
    for u in &schema.unions {
        idx.insert(u.name.clone(), "UNION");
    }
    for s in &schema.custom_scalars {
        idx.insert(s.name.clone(), "SCALAR");
    }
    idx.insert("Query".to_string(), "OBJECT");
    if !schema.mutations.is_empty() {
        idx.insert("Mutation".to_string(), "OBJECT");
    }
    if !schema.subscriptions.is_empty() {
        idx.insert("Subscription".to_string(), "OBJECT");
    }
    idx
}

fn field_to_json(f: &GraphqlSchemaField, kinds: &HashMap<String, &'static str>) -> JsonValue {
    serde_json::json!({
        "name": f.name,
        "description": f.doc.clone().unwrap_or_default(),
        "args": f.args.iter().map(|a| arg_to_json(a, kinds)).collect::<Vec<_>>(),
        "type": type_ref_to_json(&f.return_type, kinds),
        "isDeprecated": f.deprecated.is_some(),
        "deprecationReason": f.deprecated.clone().unwrap_or_default(),
    })
}

fn arg_to_json(
    a: &ryo_compiler::ast::GraphqlArgDef,
    kinds: &HashMap<String, &'static str>,
) -> JsonValue {
    serde_json::json!({
        "name": a.name,
        "description": a.doc.clone().unwrap_or_default(),
        "type": type_ref_to_json(&a.type_ref, kinds),
        "defaultValue": a.default.as_ref()
            .map(|v| serde_json::Value::String(v.to_string()))
            .unwrap_or(JsonValue::Null),
    })
}

fn object_type_json(o: &GraphqlObjectDecl, kinds: &HashMap<String, &'static str>) -> JsonValue {
    let ifaces: Vec<JsonValue> = o
        .implements
        .iter()
        .map(|name| {
            serde_json::json!({
                "kind": "INTERFACE",
                "name": name,
                "ofType": JsonValue::Null,
            })
        })
        .collect();
    serde_json::json!({
        "kind": "OBJECT",
        "name": o.name,
        "description": o.doc.clone().unwrap_or_default(),
        "fields": o.fields.iter().map(|f| field_to_json(f, kinds)).collect::<Vec<_>>(),
        "inputFields": JsonValue::Null,
        "interfaces": ifaces,
        "enumValues": JsonValue::Null,
        "possibleTypes": JsonValue::Null,
    })
}

fn synth_root_object_json(
    name: &str,
    fields: &[GraphqlSchemaField],
    kinds: &HashMap<String, &'static str>,
) -> JsonValue {
    serde_json::json!({
        "kind": "OBJECT",
        "name": name,
        "description": "",
        "fields": fields.iter().map(|f| field_to_json(f, kinds)).collect::<Vec<_>>(),
        "inputFields": JsonValue::Null,
        "interfaces": Vec::<JsonValue>::new(),
        "enumValues": JsonValue::Null,
        "possibleTypes": JsonValue::Null,
    })
}

fn enum_type_json(e: &GraphqlEnumDecl) -> JsonValue {
    serde_json::json!({
        "kind": "ENUM",
        "name": e.name,
        "description": e.doc.clone().unwrap_or_default(),
        "fields": JsonValue::Null,
        "inputFields": JsonValue::Null,
        "interfaces": JsonValue::Null,
        "enumValues": e.variants.iter().map(|v| serde_json::json!({
            "name": v.name,
            "description": "",
            "isDeprecated": v.deprecated.is_some(),
            "deprecationReason": v.deprecated.clone().map(JsonValue::String).unwrap_or(JsonValue::Null),
        })).collect::<Vec<_>>(),
        "possibleTypes": JsonValue::Null,
    })
}

fn input_type_json(i: &GraphqlInputDecl, kinds: &HashMap<String, &'static str>) -> JsonValue {
    serde_json::json!({
        "kind": "INPUT_OBJECT",
        "name": i.name,
        "description": i.doc.clone().unwrap_or_default(),
        "fields": JsonValue::Null,
        "inputFields": i.fields.iter().map(|f| arg_to_json(f, kinds)).collect::<Vec<_>>(),
        "interfaces": JsonValue::Null,
        "enumValues": JsonValue::Null,
        "possibleTypes": JsonValue::Null,
    })
}

fn scalar_type_json(name: &str) -> JsonValue {
    serde_json::json!({
        "kind": "SCALAR",
        "name": name,
        "description": "",
        "fields": JsonValue::Null,
        "inputFields": JsonValue::Null,
        "interfaces": JsonValue::Null,
        "enumValues": JsonValue::Null,
        "possibleTypes": JsonValue::Null,
    })
}

fn interface_type_json(
    iface: &GraphqlInterfaceDecl,
    kinds: &HashMap<String, &'static str>,
) -> JsonValue {
    let fields: Vec<JsonValue> = iface
        .fields
        .iter()
        .map(|f| {
            serde_json::json!({
                "name": f.name,
                "description": f.doc.clone().unwrap_or_default(),
                "args": [],
                "type": type_ref_to_json(&f.return_type, kinds),
                "isDeprecated": false,
                "deprecationReason": JsonValue::Null,
            })
        })
        .collect();
    serde_json::json!({
        "kind": "INTERFACE",
        "name": iface.name,
        "description": iface.doc.clone().unwrap_or_default(),
        "fields": fields,
        "inputFields": JsonValue::Null,
        "interfaces": JsonValue::Null,
        "enumValues": JsonValue::Null,
        "possibleTypes": JsonValue::Null,
    })
}

fn union_type_json(u: &GraphqlUnionDecl) -> JsonValue {
    let possible: Vec<JsonValue> = u
        .members
        .iter()
        .map(|m| {
            serde_json::json!({
                "kind": "OBJECT",
                "name": m,
                "ofType": JsonValue::Null,
            })
        })
        .collect();
    serde_json::json!({
        "kind": "UNION",
        "name": u.name,
        "description": u.doc.clone().unwrap_or_default(),
        "fields": JsonValue::Null,
        "inputFields": JsonValue::Null,
        "interfaces": JsonValue::Null,
        "enumValues": JsonValue::Null,
        "possibleTypes": possible,
    })
}

fn custom_scalar_type_json(s: &GraphqlCustomScalarDecl) -> JsonValue {
    serde_json::json!({
        "kind": "SCALAR",
        "name": s.name,
        "description": s.doc.clone().unwrap_or_default(),
        "specifiedByURL": s.specified_by_url,
        "fields": JsonValue::Null,
        "inputFields": JsonValue::Null,
        "interfaces": JsonValue::Null,
        "enumValues": JsonValue::Null,
        "possibleTypes": JsonValue::Null,
    })
}

fn introspection_schema(schema: &GraphqlSchema) -> JsonValue {
    let kinds = build_kind_index(schema);
    let mut types: Vec<JsonValue> = Vec::new();

    // Synthetic operation root types so clients always find Query/Mutation
    // even though they aren't declared as `object` in the source.
    types.push(synth_root_object_json("Query", &schema.queries, &kinds));
    if !schema.mutations.is_empty() {
        types.push(synth_root_object_json(
            "Mutation",
            &schema.mutations,
            &kinds,
        ));
    }
    if !schema.subscriptions.is_empty() {
        types.push(synth_root_object_json(
            "Subscription",
            &schema.subscriptions,
            &kinds,
        ));
    }

    for o in &schema.objects {
        types.push(object_type_json(o, &kinds));
    }
    for e in &schema.enums {
        types.push(enum_type_json(e));
    }
    for i in &schema.inputs {
        types.push(input_type_json(i, &kinds));
    }
    for s in BUILTIN_SCALARS {
        types.push(scalar_type_json(s));
    }
    for i in &schema.interfaces {
        types.push(interface_type_json(i, &kinds));
    }
    for u in &schema.unions {
        types.push(union_type_json(u));
    }
    for s in &schema.custom_scalars {
        types.push(custom_scalar_type_json(s));
    }

    serde_json::json!({
        "queryType": { "name": "Query" },
        "mutationType": if schema.mutations.is_empty() {
            JsonValue::Null
        } else {
            serde_json::json!({"name": "Mutation"})
        },
        "subscriptionType": if schema.subscriptions.is_empty() {
            JsonValue::Null
        } else {
            serde_json::json!({"name": "Subscription"})
        },
        "types": types,
        "directives": builtin_directives_json(),
        "description": "",
    })
}

/// Spec §3.13: every GraphQL service advertises the three built-in
/// directives via `__schema.directives` so client tools can verify they're
/// available. Shape matches the introspection `__Directive` type.
fn builtin_directives_json() -> Vec<JsonValue> {
    let bool_non_null = serde_json::json!({
        "kind": "NON_NULL",
        "name": JsonValue::Null,
        "ofType": { "kind": "SCALAR", "name": "Boolean", "ofType": JsonValue::Null },
    });
    let str_scalar = serde_json::json!({
        "kind": "SCALAR",
        "name": "String",
        "ofType": JsonValue::Null,
    });
    vec![
        serde_json::json!({
            "name": "skip",
            "description": "Directs the executor to skip this field or fragment when the `if` argument is true.",
            "locations": ["FIELD", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"],
            "args": [{
                "name": "if",
                "description": "Skipped when true.",
                "type": bool_non_null,
                "defaultValue": JsonValue::Null,
            }],
            "isRepeatable": false,
        }),
        serde_json::json!({
            "name": "include",
            "description": "Directs the executor to include this field or fragment only when the `if` argument is true.",
            "locations": ["FIELD", "FRAGMENT_SPREAD", "INLINE_FRAGMENT"],
            "args": [{
                "name": "if",
                "description": "Included when true.",
                "type": bool_non_null,
                "defaultValue": JsonValue::Null,
            }],
            "isRepeatable": false,
        }),
        serde_json::json!({
            "name": "deprecated",
            "description": "Marks an element of a GraphQL schema as no longer supported.",
            "locations": ["FIELD_DEFINITION", "ARGUMENT_DEFINITION", "INPUT_FIELD_DEFINITION", "ENUM_VALUE"],
            "args": [{
                "name": "reason",
                "description": "Explains why this element was deprecated.",
                "type": str_scalar,
                "defaultValue": "\"No longer supported\"",
            }],
            "isRepeatable": false,
        }),
    ]
}

fn introspection_type(sel: &Selection, ctx: &ExecCtx<'_>) -> JsonValue {
    let name_arg = sel.args.iter().find(|(n, _)| n == "name");
    let name = match name_arg {
        Some((_, Argument::Literal(JsonValue::String(s)))) => s.as_str(),
        _ => return JsonValue::Null,
    };
    let kinds = build_kind_index(ctx.schema);
    if name == "Query" {
        return synth_root_object_json("Query", &ctx.schema.queries, &kinds);
    }
    if name == "Mutation" && !ctx.schema.mutations.is_empty() {
        return synth_root_object_json("Mutation", &ctx.schema.mutations, &kinds);
    }
    if name == "Subscription" && !ctx.schema.subscriptions.is_empty() {
        return synth_root_object_json("Subscription", &ctx.schema.subscriptions, &kinds);
    }
    if let Some(o) = ctx.type_index.objects.get(name) {
        return object_type_json(o, &kinds);
    }
    if let Some(e) = ctx.type_index.enums.get(name) {
        return enum_type_json(e);
    }
    if let Some(i) = ctx.type_index.inputs.get(name) {
        return input_type_json(i, &kinds);
    }
    if BUILTIN_SCALARS.contains(&name) {
        return scalar_type_json(name);
    }
    if let Some(i) = ctx.type_index.interfaces.get(name) {
        return interface_type_json(i, &kinds);
    }
    if let Some(u) = ctx.type_index.unions.get(name) {
        return union_type_json(u);
    }
    if let Some(s) = ctx.type_index.custom_scalars.get(name) {
        return custom_scalar_type_json(s);
    }
    JsonValue::Null
}

fn type_ref_to_json(t: &GraphqlTypeRef, kinds: &HashMap<String, &'static str>) -> JsonValue {
    let kind = kinds.get(t.name.as_str()).copied().unwrap_or("SCALAR");
    let mut inner = serde_json::json!({
        "kind": kind,
        "name": t.name,
        "ofType": JsonValue::Null,
    });
    if t.list {
        if t.inner_non_null {
            inner = serde_json::json!({
                "kind": "NON_NULL",
                "name": JsonValue::Null,
                "ofType": inner,
            });
        }
        inner = serde_json::json!({
            "kind": "LIST",
            "name": JsonValue::Null,
            "ofType": inner,
        });
    }
    if t.non_null {
        inner = serde_json::json!({
            "kind": "NON_NULL",
            "name": JsonValue::Null,
            "ofType": inner,
        });
    }
    inner
}

fn error_envelope(message: &str, code: &str) -> JsonValue {
    error_envelope_with_location(message, code, None)
}

/// Build a single-error envelope, optionally carrying a `(line, column)` to
/// be surfaced as `errors[].locations` per spec §7.2 / GQ7.4.
fn error_envelope_with_location(
    message: &str,
    code: &str,
    location: Option<(u32, u32)>,
) -> JsonValue {
    let mut err = serde_json::json!({
        "message": message,
        "path": [],
        "extensions": { "code": code },
    });
    if let Some((line, col)) = location {
        err["locations"] = serde_json::json!([{ "line": line, "column": col }]);
    }
    serde_json::json!({
        "data": JsonValue::Null,
        "errors": [err],
    })
}

/// Returns true when the schema declared at least one query or mutation.
pub fn schema_is_executable(schema: &GraphqlSchema) -> bool {
    !schema.queries.is_empty() || !schema.mutations.is_empty()
}

// ─── GQ9.10: SDL printer ──────────────────────────────────────────────────

/// Emit a standard GraphQL SDL representation of the schema.
pub fn schema_to_sdl(schema: &GraphqlSchema) -> String {
    let mut out = String::new();
    // custom scalars
    for s in &schema.custom_scalars {
        if let Some(ref url) = s.specified_by_url {
            out.push_str(&format!(
                "scalar {} @specifiedBy(url: \"{}\")\n\n",
                s.name, url
            ));
        } else {
            out.push_str(&format!("scalar {}\n\n", s.name));
        }
    }
    // enums
    for e in &schema.enums {
        out.push_str(&format!("enum {} {{\n", e.name));
        for v in &e.variants {
            if let Some(ref reason) = v.deprecated {
                out.push_str(&format!(
                    "  {} @deprecated(reason: \"{}\")\n",
                    v.name, reason
                ));
            } else {
                out.push_str(&format!("  {}\n", v.name));
            }
        }
        out.push_str("}\n\n");
    }
    // input types
    for i in &schema.inputs {
        out.push_str(&format!("input {} {{\n", i.name));
        for f in &i.fields {
            out.push_str(&format!("  {}: {}\n", f.name, type_ref_to_sdl(&f.type_ref)));
        }
        out.push_str("}\n\n");
    }
    // interfaces
    for i in &schema.interfaces {
        out.push_str(&format!("interface {} {{\n", i.name));
        for f in &i.fields {
            out.push_str(&format!(
                "  {}: {}\n",
                f.name,
                type_ref_to_sdl(&f.return_type)
            ));
        }
        out.push_str("}\n\n");
    }
    // unions (Ryo brace-list → SDL pipe syntax)
    for u in &schema.unions {
        out.push_str(&format!("union {} = {}\n\n", u.name, u.members.join(" | ")));
    }
    // object types
    for o in &schema.objects {
        if o.implements.is_empty() {
            out.push_str(&format!("type {} {{\n", o.name));
        } else {
            out.push_str(&format!(
                "type {} implements {} {{\n",
                o.name,
                o.implements.join(" & ")
            ));
        }
        for f in &o.fields {
            out.push_str(&format!(
                "  {}: {}\n",
                f.name,
                type_ref_to_sdl(&f.return_type)
            ));
        }
        out.push_str("}\n\n");
    }
    // Query root
    if !schema.queries.is_empty() {
        out.push_str("type Query {\n");
        for f in &schema.queries {
            out.push_str(&format!(
                "  {}: {}\n",
                f.name,
                type_ref_to_sdl(&f.return_type)
            ));
        }
        out.push_str("}\n\n");
    }
    // Mutation root
    if !schema.mutations.is_empty() {
        out.push_str("type Mutation {\n");
        for f in &schema.mutations {
            out.push_str(&format!(
                "  {}: {}\n",
                f.name,
                type_ref_to_sdl(&f.return_type)
            ));
        }
        out.push_str("}\n\n");
    }
    // Subscription root
    if !schema.subscriptions.is_empty() {
        out.push_str("type Subscription {\n");
        for f in &schema.subscriptions {
            out.push_str(&format!(
                "  {}: {}\n",
                f.name,
                type_ref_to_sdl(&f.return_type)
            ));
        }
        out.push_str("}\n\n");
    }
    out
}

fn type_ref_to_sdl(t: &GraphqlTypeRef) -> String {
    let inner = if t.list {
        if t.inner_non_null {
            format!("[{}!]", t.name)
        } else {
            format!("[{}]", t.name)
        }
    } else {
        t.name.clone()
    };
    if t.non_null {
        format!("{}!", inner)
    } else {
        inner
    }
}

// ─── GQ9.6: graphql-ws (graphql-transport-ws) protocol handler ──────────────

/// Message types for the graphql-transport-ws protocol.
/// See: https://github.com/enisdenjo/graphql-ws/blob/master/PROTOCOL.md
#[derive(Debug)]
pub enum GraphqlWsMessage {
    ConnectionInit {
        payload: Option<JsonValue>,
    },
    Subscribe {
        id: String,
        query: String,
        variables: Option<Map<String, JsonValue>>,
        operation_name: Option<String>,
    },
    Complete {
        id: String,
    },
    Ping {
        payload: Option<JsonValue>,
    },
    Pong {
        payload: Option<JsonValue>,
    },
}

/// Parse an incoming graphql-ws text frame into a typed message.
pub fn parse_graphql_ws_message(text: &str) -> Result<GraphqlWsMessage, String> {
    let v: JsonValue = serde_json::from_str(text).map_err(|e| format!("invalid JSON: {}", e))?;
    let obj = v.as_object().ok_or("message must be a JSON object")?;
    let msg_type = obj
        .get("type")
        .and_then(|t| t.as_str())
        .ok_or("missing 'type' field")?;
    match msg_type {
        "connection_init" => Ok(GraphqlWsMessage::ConnectionInit {
            payload: obj.get("payload").cloned(),
        }),
        "subscribe" => {
            let id = obj
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or("subscribe: missing 'id'")?
                .to_string();
            let payload = obj
                .get("payload")
                .and_then(|v| v.as_object())
                .ok_or("subscribe: missing 'payload'")?;
            let query = payload
                .get("query")
                .and_then(|v| v.as_str())
                .ok_or("subscribe: missing 'query' in payload")?
                .to_string();
            let variables = payload
                .get("variables")
                .and_then(|v| v.as_object())
                .cloned();
            let operation_name = payload
                .get("operationName")
                .and_then(|v| v.as_str())
                .map(|s| s.to_string());
            Ok(GraphqlWsMessage::Subscribe {
                id,
                query,
                variables,
                operation_name,
            })
        }
        "complete" => {
            let id = obj
                .get("id")
                .and_then(|v| v.as_str())
                .ok_or("complete: missing 'id'")?
                .to_string();
            Ok(GraphqlWsMessage::Complete { id })
        }
        "ping" => Ok(GraphqlWsMessage::Ping {
            payload: obj.get("payload").cloned(),
        }),
        "pong" => Ok(GraphqlWsMessage::Pong {
            payload: obj.get("payload").cloned(),
        }),
        other => Err(format!("unknown message type: '{}'", other)),
    }
}

/// Build a graphql-ws `connection_ack` frame.
pub fn graphql_ws_connection_ack() -> String {
    serde_json::json!({"type": "connection_ack"}).to_string()
}

/// Build a graphql-ws `next` frame.
pub fn graphql_ws_next(id: &str, payload: &JsonValue) -> String {
    serde_json::json!({"type": "next", "id": id, "payload": payload}).to_string()
}

/// Build a graphql-ws `error` frame.
pub fn graphql_ws_error(id: &str, errors: &[JsonValue]) -> String {
    serde_json::json!({"type": "error", "id": id, "payload": errors}).to_string()
}

/// Build a graphql-ws `complete` frame (server → client).
pub fn graphql_ws_complete(id: &str) -> String {
    serde_json::json!({"type": "complete", "id": id}).to_string()
}

/// Build a graphql-ws `pong` frame.
pub fn graphql_ws_pong(payload: Option<&JsonValue>) -> String {
    let mut msg = serde_json::json!({"type": "pong"});
    if let Some(p) = payload {
        msg["payload"] = p.clone();
    }
    msg.to_string()
}

/// Handle a single graphql-ws `subscribe` message. Executes the query/mutation/subscription
/// and returns the frames to send back (one `next` + one `complete`, or one `error`).
pub async fn handle_graphql_ws_subscribe(
    decl: &GraphqlDecl,
    bridge: Option<&GraphqlExecBridge>,
    id: &str,
    query: &str,
    variables: Option<&Map<String, JsonValue>>,
    operation_name: Option<&str>,
) -> Vec<String> {
    let request = crate::graphql::GraphqlHttpRequest {
        query: query.to_string(),
        operation_name: operation_name.map(|s| s.to_string()),
        variables: variables.cloned(),
    };
    let result = execute_one_async(decl, &request, bridge).await;

    let has_errors = result
        .get("errors")
        .and_then(|e| e.as_array())
        .map(|a| !a.is_empty())
        .unwrap_or(false);
    let has_data = result.get("data").is_some();

    if has_errors && !has_data {
        let errors = result
            .get("errors")
            .and_then(|e| e.as_array())
            .cloned()
            .unwrap_or_default();
        vec![graphql_ws_error(id, &errors)]
    } else {
        vec![graphql_ws_next(id, &result), graphql_ws_complete(id)]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mk_field(name: &str, default: JsonValue) -> GraphqlSchemaField {
        use ryo_compiler::ast::GraphqlTypeRef;
        let mut f = GraphqlSchemaField::empty(
            name,
            GraphqlTypeRef {
                name: "any".to_string(),
                list: false,
                non_null: false,
                inner_non_null: false,
            },
        );
        f.default = default;
        f
    }

    fn mk_decl_with_query(fields: Vec<GraphqlSchemaField>) -> GraphqlDecl {
        use ryo_core::span::Span;
        GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                queries: fields,
                ..Default::default()
            },
        }
    }

    #[test]
    fn parse_anonymous_shorthand() {
        let doc = parse_document("{ hello }").unwrap();
        assert_eq!(doc.len(), 1);
        assert_eq!(doc[0].op_type, OperationType::Query);
        assert_eq!(doc[0].name, None);
        assert_eq!(doc[0].selection_set.len(), 1);
        assert_eq!(doc[0].selection_set[0].name, "hello");
    }

    #[test]
    fn parse_named_query_with_args() {
        let doc = parse_document("query GetUser { user(id: 7) { id name } }").unwrap();
        assert_eq!(doc[0].name.as_deref(), Some("GetUser"));
        let sel = &doc[0].selection_set[0];
        assert_eq!(sel.name, "user");
        assert_eq!(sel.args.len(), 1);
        assert_eq!(sel.args[0].0, "id");
        assert_eq!(sel.selection_set.len(), 2);
    }

    #[test]
    fn parse_mutation_with_variables_block_skipped() {
        let doc = parse_document("mutation M($x: Int = 1) { ping }").unwrap();
        assert_eq!(doc[0].op_type, OperationType::Mutation);
        assert_eq!(doc[0].name.as_deref(), Some("M"));
    }

    #[test]
    fn parse_string_and_bool_args() {
        let doc = parse_document("{ search(q: \"abc\", live: true) }").unwrap();
        let sel = &doc[0].selection_set[0];
        assert_eq!(
            sel.args[0].1,
            Argument::Literal(JsonValue::String("abc".to_string()))
        );
        assert_eq!(sel.args[1].1, Argument::Literal(JsonValue::Bool(true)));
    }

    #[test]
    fn parse_variable_ref() {
        let doc = parse_document("{ user(id: $id) { name } }").unwrap();
        let sel = &doc[0].selection_set[0];
        assert_eq!(sel.args[0].1, Argument::Variable("id".to_string()));
    }

    #[test]
    fn execute_scalar_field() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("world".into()))]);
        let req = GraphqlHttpRequest {
            query: "{ hello }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        assert_eq!(out["data"]["hello"], JsonValue::String("world".into()));
        assert!(out.get("errors").is_none());
    }

    #[test]
    fn execute_object_projection() {
        let user = serde_json::json!({"id": 1, "name": "Ada", "email": "a@x"});
        let decl = mk_decl_with_query(vec![mk_field("me", user)]);
        let req = GraphqlHttpRequest {
            query: "{ me { name } }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        assert_eq!(out["data"]["me"]["name"], "Ada");
        assert!(out["data"]["me"].get("email").is_none());
    }

    #[test]
    fn execute_list_projection() {
        let users = serde_json::json!([
            {"id": 1, "name": "Ada"},
            {"id": 2, "name": "Bob"}
        ]);
        let decl = mk_decl_with_query(vec![mk_field("users", users)]);
        let req = GraphqlHttpRequest {
            query: "{ users { id } }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let arr = out["data"]["users"].as_array().unwrap();
        assert_eq!(arr.len(), 2);
        assert_eq!(arr[0]["id"], 1);
        assert!(arr[0].get("name").is_none());
    }

    #[test]
    fn execute_unknown_field_returns_error() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("w".into()))]);
        let req = GraphqlHttpRequest {
            query: "{ nope }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        assert_eq!(out["data"]["nope"], JsonValue::Null);
        let errs = out["errors"].as_array().unwrap();
        assert_eq!(errs.len(), 1);
    }

    #[test]
    fn execute_unknown_argument_returns_error() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("w".into()))]);
        let req = GraphqlHttpRequest {
            query: "{ hello(unexpected: 1) }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().unwrap();
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("Unknown argument")
        );
    }

    #[test]
    fn execute_missing_variable_returns_error() {
        use ryo_compiler::ast::{GraphqlArgDef, GraphqlTypeRef};
        let mut field = mk_field("user", serde_json::json!({"id": 1}));
        field.args.push(GraphqlArgDef {
            name: "id".to_string(),
            type_ref: GraphqlTypeRef {
                name: "Int".to_string(),
                list: false,
                non_null: true,
                inner_non_null: false,
            },
            default: None,
            validators: Vec::new(),
            doc: None,
        });
        let decl = mk_decl_with_query(vec![field]);
        let req = GraphqlHttpRequest {
            query: "{ user(id: $id) { id } }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().unwrap();
        // Spec §5.8.3 (GQ4.11): referencing a `$variable` not declared in the
        // operation is a document-level validation error, surfaced before
        // any field is resolved.
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("Variable '$id' is used but not declared")
        );
    }

    #[test]
    fn execute_loader_field_uses_argument_key() {
        use ryo_compiler::ast::{
            GraphqlArgDef, GraphqlFieldLoaderRef, GraphqlLoaderDecl, GraphqlTypeRef,
        };
        use ryo_core::span::Span;

        let mut field = GraphqlSchemaField::empty(
            "commentsByUser",
            GraphqlTypeRef {
                name: "Comment".to_string(),
                list: true,
                non_null: false,
                inner_non_null: false,
            },
        );
        field.args = vec![GraphqlArgDef {
            name: "userId".to_string(),
            type_ref: GraphqlTypeRef {
                name: "ID".to_string(),
                list: false,
                non_null: true,
                inner_non_null: false,
            },
            default: None,
            validators: Vec::new(),
            doc: None,
        }];
        field.loader = Some(GraphqlFieldLoaderRef {
            loader_name: "UserComments".to_string(),
            key_arg: "userId".to_string(),
            key_is_self: false,
        });

        let mut entries = Map::new();
        entries.insert(
            "u1".to_string(),
            serde_json::json!([
                {"id": "c1", "body": "First"},
                {"id": "c2", "body": "Hi"}
            ]),
        );
        entries.insert(
            "u2".to_string(),
            serde_json::json!([
                {"id": "c3", "body": "Nice post"}
            ]),
        );

        let decl = GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                queries: vec![field],
                loaders: vec![GraphqlLoaderDecl {
                    span: Span { start: 0, end: 0 },
                    name: "UserComments".to_string(),
                    doc: None,
                    return_type: GraphqlTypeRef {
                        name: "Comment".to_string(),
                        list: true,
                        non_null: false,
                        inner_non_null: false,
                    },
                    key_type: GraphqlTypeRef {
                        name: "ID".to_string(),
                        list: false,
                        non_null: true,
                        inner_non_null: false,
                    },
                    args: Vec::new(),
                    batch: Default::default(),
                    entries,
                    resolve_body: None,
                    cache_name: None,
                }],
                ..Default::default()
            },
        };

        let req = GraphqlHttpRequest {
            query: "{ commentsByUser(userId: \"u2\") { id body } }".to_string(),
            operation_name: None,
            variables: None,
        };

        let out = execute_request(&decl, &req);
        assert_eq!(out["data"]["commentsByUser"][0]["id"], "c3");
        assert_eq!(out["data"]["commentsByUser"][0]["body"], "Nice post");
    }

    #[test]
    fn execute_loader_missing_key_returns_empty_list() {
        use ryo_compiler::ast::{
            GraphqlArgDef, GraphqlFieldLoaderRef, GraphqlLoaderDecl, GraphqlTypeRef,
        };
        use ryo_core::span::Span;

        let mut field = GraphqlSchemaField::empty(
            "commentsByUser",
            GraphqlTypeRef {
                name: "Comment".to_string(),
                list: true,
                non_null: false,
                inner_non_null: false,
            },
        );
        field.args = vec![GraphqlArgDef {
            name: "userId".to_string(),
            type_ref: GraphqlTypeRef {
                name: "ID".to_string(),
                list: false,
                non_null: true,
                inner_non_null: false,
            },
            default: None,
            validators: Vec::new(),
            doc: None,
        }];
        field.loader = Some(GraphqlFieldLoaderRef {
            loader_name: "UserComments".to_string(),
            key_arg: "userId".to_string(),
            key_is_self: false,
        });

        let decl = GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                queries: vec![field],
                loaders: vec![GraphqlLoaderDecl {
                    span: Span { start: 0, end: 0 },
                    name: "UserComments".to_string(),
                    doc: None,
                    return_type: GraphqlTypeRef {
                        name: "Comment".to_string(),
                        list: true,
                        non_null: false,
                        inner_non_null: false,
                    },
                    key_type: GraphqlTypeRef {
                        name: "ID".to_string(),
                        list: false,
                        non_null: true,
                        inner_non_null: false,
                    },
                    args: Vec::new(),
                    batch: Default::default(),
                    entries: Map::new(),
                    resolve_body: None,
                    cache_name: None,
                }],
                ..Default::default()
            },
        };

        let req = GraphqlHttpRequest {
            query: "{ commentsByUser(userId: \"u404\") { id } }".to_string(),
            operation_name: None,
            variables: None,
        };

        let out = execute_request(&decl, &req);
        assert_eq!(out["data"]["commentsByUser"], JsonValue::Array(Vec::new()));
        assert!(out.get("errors").is_none());
    }

    #[test]
    fn execute_batch_returns_array() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("world".into()))]);
        let reqs = vec![
            GraphqlHttpRequest {
                query: "{ hello }".to_string(),
                operation_name: None,
                variables: None,
            },
            GraphqlHttpRequest {
                query: "{ hello }".to_string(),
                operation_name: None,
                variables: None,
            },
        ];
        let body = execute_batch(&decl, &reqs, true);
        let parsed: JsonValue = serde_json::from_str(&body).unwrap();
        assert!(parsed.is_array());
        assert_eq!(parsed.as_array().unwrap().len(), 2);
    }

    #[test]
    fn schema_is_executable_works() {
        let empty = GraphqlSchema::default();
        assert!(!schema_is_executable(&empty));
        let with_q = GraphqlSchema {
            queries: vec![mk_field("a", JsonValue::Null)],
            ..Default::default()
        };
        assert!(schema_is_executable(&with_q));
    }

    // ── GQ4.8 / GQ4.9 / GQ7.3 ────────────────────────────────────────

    fn mk_decl_with_object_user() -> GraphqlDecl {
        use ryo_compiler::ast::{GraphqlObjectDecl, GraphqlTypeRef};
        use ryo_core::span::Span;
        let mut me = GraphqlSchemaField::empty(
            "me",
            GraphqlTypeRef {
                name: "User".to_string(),
                list: false,
                non_null: false,
                inner_non_null: false,
            },
        );
        me.default = serde_json::json!({ "id": 1, "name": "Ada" });
        let user_obj = GraphqlObjectDecl {
            span: Span { start: 0, end: 0 },
            name: "User".to_string(),
            doc: None,
            fields: vec![
                GraphqlSchemaField::empty(
                    "id",
                    GraphqlTypeRef {
                        name: "Int".to_string(),
                        list: false,
                        non_null: false,
                        inner_non_null: false,
                    },
                ),
                GraphqlSchemaField::empty(
                    "name",
                    GraphqlTypeRef {
                        name: "String".to_string(),
                        list: false,
                        non_null: false,
                        inner_non_null: false,
                    },
                ),
            ],
            implements: vec![],
        };
        GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                queries: vec![me],
                objects: vec![user_obj],
                ..Default::default()
            },
        }
    }

    #[test]
    fn gq4_8_unknown_field_on_object_type_errors() {
        let decl = mk_decl_with_object_user();
        let req = GraphqlHttpRequest {
            query: "{ me { id bogus } }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().expect("errors present");
        assert_eq!(errs.len(), 1);
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("Cannot query field 'bogus' on type 'User'")
        );
        // GQ7.3: the error must carry a structured `path` array.
        let path = errs[0]["path"].as_array().expect("path is array");
        assert_eq!(path.len(), 2);
        assert_eq!(path[0], "me");
        assert_eq!(path[1], "bogus");
    }

    #[test]
    fn gq4_9_object_field_without_selection_errors() {
        let decl = mk_decl_with_object_user();
        let req = GraphqlHttpRequest {
            query: "{ me }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().expect("errors present");
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("must have a selection set")
        );
        assert_eq!(errs[0]["path"][0], "me");
    }

    #[test]
    fn gq4_9_scalar_field_with_selection_errors() {
        use ryo_compiler::ast::GraphqlTypeRef;
        let mut hello = GraphqlSchemaField::empty(
            "hello",
            GraphqlTypeRef {
                name: "String".to_string(),
                list: false,
                non_null: false,
                inner_non_null: false,
            },
        );
        hello.default = JsonValue::String("world".into());
        let decl = mk_decl_with_query(vec![hello]);
        let req = GraphqlHttpRequest {
            query: "{ hello { whatever } }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().expect("errors present");
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("must not have a selection set")
        );
        assert_eq!(errs[0]["path"][0], "hello");
    }

    // ── GQ5.2-5.6: variable coercion ─────────────────────────────────

    /// Helper: a `user(id: Int!)` query field that returns `{id: Int}`.
    fn mk_decl_user_id_arg() -> GraphqlDecl {
        use ryo_compiler::ast::{GraphqlArgDef, GraphqlObjectDecl, GraphqlTypeRef};
        use ryo_core::span::Span;
        let mut me = GraphqlSchemaField::empty(
            "user",
            GraphqlTypeRef {
                name: "User".to_string(),
                list: false,
                non_null: false,
                inner_non_null: false,
            },
        );
        me.default = serde_json::json!({ "id": 42 });
        me.args = vec![GraphqlArgDef {
            name: "id".to_string(),
            type_ref: GraphqlTypeRef {
                name: "Int".to_string(),
                list: false,
                non_null: true,
                inner_non_null: false,
            },
            default: None,
            validators: Vec::new(),
            doc: None,
        }];
        let user_obj = GraphqlObjectDecl {
            span: Span { start: 0, end: 0 },
            name: "User".to_string(),
            doc: None,
            fields: vec![GraphqlSchemaField::empty(
                "id",
                GraphqlTypeRef {
                    name: "Int".to_string(),
                    list: false,
                    non_null: false,
                    inner_non_null: false,
                },
            )],
            implements: vec![],
        };
        GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                queries: vec![me],
                objects: vec![user_obj],
                ..Default::default()
            },
        }
    }

    #[test]
    fn gq5_variable_coercion_int_widening() {
        let decl = mk_decl_user_id_arg();
        let mut vars = Map::new();
        vars.insert("n".into(), serde_json::json!(7.0));
        let req = GraphqlHttpRequest {
            query: "query Q($n: Int!) { user(id: $n) { id } }".to_string(),
            operation_name: None,
            variables: Some(vars),
        };
        let out = execute_request(&decl, &req);
        assert!(out.get("errors").is_none(), "got errors: {:?}", out);
        assert_eq!(out["data"]["user"]["id"], JsonValue::from(42));
    }

    #[test]
    fn gq5_variable_required_missing_errors() {
        let decl = mk_decl_user_id_arg();
        let req = GraphqlHttpRequest {
            query: "query Q($n: Int!) { user(id: $n) { id } }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().expect("errors present");
        assert_eq!(
            errs[0]["extensions"]["code"],
            "GRAPHQL_VARIABLE_COERCION_FAILED"
        );
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("Variable '$n' of required type 'Int!' was not provided")
        );
    }

    #[test]
    fn gq5_variable_default_applied_when_omitted() {
        let decl = mk_decl_user_id_arg();
        let req = GraphqlHttpRequest {
            query: "query Q($n: Int = 99) { user(id: $n) { id } }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        assert!(out.get("errors").is_none(), "got errors: {:?}", out);
        assert_eq!(out["data"]["user"]["id"], JsonValue::from(42));
    }

    #[test]
    fn gq5_variable_non_null_explicit_null_errors() {
        let decl = mk_decl_user_id_arg();
        let mut vars = Map::new();
        vars.insert("n".into(), JsonValue::Null);
        let req = GraphqlHttpRequest {
            query: "query Q($n: Int!) { user(id: $n) { id } }".to_string(),
            operation_name: None,
            variables: Some(vars),
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().expect("errors present");
        assert_eq!(
            errs[0]["extensions"]["code"],
            "GRAPHQL_VARIABLE_COERCION_FAILED"
        );
    }

    #[test]
    fn gq5_variable_int_invalid_string_errors() {
        let decl = mk_decl_user_id_arg();
        let mut vars = Map::new();
        vars.insert("n".into(), JsonValue::String("oops".into()));
        let req = GraphqlHttpRequest {
            query: "query Q($n: Int!) { user(id: $n) { id } }".to_string(),
            operation_name: None,
            variables: Some(vars),
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().expect("errors present");
        assert_eq!(
            errs[0]["extensions"]["code"],
            "GRAPHQL_VARIABLE_COERCION_FAILED"
        );
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("got invalid value")
        );
    }

    // ── GQ3.7 / GQ7.6: null bubble through non-null wrappers ─────────

    /// `me: User` with `User { name: String! }`. We resolve `me` to an
    /// object whose `name` is JSON null — the non-null inner must bubble
    /// up to the nullable parent `me`, leaving `me = null` and one error.
    fn mk_decl_with_non_null_inner_field() -> GraphqlDecl {
        use ryo_compiler::ast::{GraphqlObjectDecl, GraphqlTypeRef};
        use ryo_core::span::Span;
        let mut me = GraphqlSchemaField::empty(
            "me",
            GraphqlTypeRef {
                name: "User".to_string(),
                list: false,
                non_null: false,
                inner_non_null: false,
            },
        );
        me.default = serde_json::json!({ "name": null });
        let user_obj = GraphqlObjectDecl {
            span: Span { start: 0, end: 0 },
            name: "User".to_string(),
            doc: None,
            fields: vec![GraphqlSchemaField::empty(
                "name",
                GraphqlTypeRef {
                    name: "String".to_string(),
                    list: false,
                    non_null: true,
                    inner_non_null: false,
                },
            )],
            implements: vec![],
        };
        GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                queries: vec![me],
                objects: vec![user_obj],
                ..Default::default()
            },
        }
    }

    #[test]
    fn gq3_7_null_bubble_through_non_null_field() {
        let decl = mk_decl_with_non_null_inner_field();
        let req = GraphqlHttpRequest {
            query: "{ me { name } }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        // `me` is nullable, so the bubble stops here.
        assert_eq!(out["data"]["me"], JsonValue::Null);
        let errs = out["errors"].as_array().expect("errors present");
        assert_eq!(errs.len(), 1);
        assert_eq!(
            errs[0]["extensions"]["code"],
            "GRAPHQL_NULLABILITY_VIOLATION"
        );
        let path = errs[0]["path"].as_array().unwrap();
        assert_eq!(path[0], "me");
        assert_eq!(path[1], "name");
    }

    #[test]
    fn gq7_6_list_inner_non_null_bubbles_to_parent() {
        use ryo_compiler::ast::GraphqlTypeRef;
        // `tags: [String!]` resolved to `["a", null]`. Non-null inner must
        // bubble to the nullable list parent → `tags = null`, 1 error.
        let mut tags = GraphqlSchemaField::empty(
            "tags",
            GraphqlTypeRef {
                name: "String".to_string(),
                list: true,
                non_null: false,
                inner_non_null: true,
            },
        );
        tags.default = serde_json::json!(["a", null]);
        let decl = mk_decl_with_query(vec![tags]);
        let req = GraphqlHttpRequest {
            query: "{ tags }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        assert_eq!(out["data"]["tags"], JsonValue::Null);
        let errs = out["errors"].as_array().expect("errors present");
        assert_eq!(errs.len(), 1);
        assert_eq!(
            errs[0]["extensions"]["code"],
            "GRAPHQL_NULLABILITY_VIOLATION"
        );
    }

    // ─── GQ3.9 / GQ3.10 — per-request loader pipeline ──────────────────
    //
    // Builds the schema shape from spec/22-graphql-spec.md §2 (a top-level
    // `events: [Event]` query and an `Event.items: [Item]` field backed by
    // `loader EventItems { key: ID; resolve { … keys … } }`) and exercises
    // the helpers introduced when boot hydration was removed.

    fn mk_event_items_decl() -> GraphqlDecl {
        use ryo_compiler::ast::{
            GraphqlFieldLoaderRef, GraphqlLoaderDecl, GraphqlObjectDecl, GraphqlTypeRef,
        };
        use ryo_core::span::Span;

        let event_t = GraphqlTypeRef {
            name: "Event".to_string(),
            list: false,
            non_null: false,
            inner_non_null: false,
        };
        let event_list_t = GraphqlTypeRef {
            list: true,
            ..event_t.clone()
        };
        let item_list_t = GraphqlTypeRef {
            name: "Item".to_string(),
            list: true,
            non_null: false,
            inner_non_null: false,
        };
        let id_t = GraphqlTypeRef {
            name: "ID".to_string(),
            list: false,
            non_null: true,
            inner_non_null: false,
        };

        let events_query = GraphqlSchemaField::empty("events", event_list_t);
        // events.default left null — the test populates it via field_overrides.

        let mut items_field = GraphqlSchemaField::empty("items", item_list_t);
        items_field.loader = Some(GraphqlFieldLoaderRef {
            loader_name: "EventItems".to_string(),
            key_arg: "id".to_string(),
            key_is_self: true,
        });

        let event_obj = GraphqlObjectDecl {
            span: Span { start: 0, end: 0 },
            name: "Event".to_string(),
            doc: None,
            fields: vec![items_field],
            implements: vec![],
        };

        let loader = GraphqlLoaderDecl {
            span: Span { start: 0, end: 0 },
            name: "EventItems".to_string(),
            doc: None,
            return_type: GraphqlTypeRef {
                name: "Item".to_string(),
                list: true,
                non_null: false,
                inner_non_null: false,
            },
            key_type: id_t,
            args: Vec::new(),
            batch: Default::default(),
            entries: Map::new(),
            resolve_body: None,
            cache_name: None,
        };

        GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                queries: vec![events_query],
                objects: vec![event_obj],
                loaders: vec![loader],
                ..Default::default()
            },
        }
    }

    #[test]
    fn collect_loader_keys_extracts_parent_ids_in_order() {
        let decl = mk_event_items_decl();
        let mut field_overrides = FieldOverrides::new();
        field_overrides.insert(
            "events".to_string(),
            serde_json::json!([
                { "id": 1, "name": "Alpha" },
                { "id": 2, "name": "Beta" },
                { "id": 3, "name": "Gamma" },
            ]),
        );
        let keys = collect_loader_keys(
            &decl,
            "EventItems",
            &field_overrides,
            &LoaderOverrides::new(),
        );
        assert_eq!(keys.len(), 3);
        assert_eq!(keys[0], serde_json::json!(1));
        assert_eq!(keys[1], serde_json::json!(2));
        assert_eq!(keys[2], serde_json::json!(3));
    }

    #[test]
    fn collect_loader_keys_dedups_and_skips_nulls() {
        let decl = mk_event_items_decl();
        let mut field_overrides = FieldOverrides::new();
        field_overrides.insert(
            "events".to_string(),
            serde_json::json!([
                { "id": 1 },
                { "id": 2 },
                { "id": 1 },           // dup
                { "id": null },        // skipped
                { "name": "no id" },   // skipped
            ]),
        );
        let keys = collect_loader_keys(
            &decl,
            "EventItems",
            &field_overrides,
            &LoaderOverrides::new(),
        );
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0], serde_json::json!(1));
        assert_eq!(keys[1], serde_json::json!(2));
    }

    #[test]
    fn collect_loader_keys_returns_empty_when_no_field_uses_loader() {
        let decl = mk_event_items_decl();
        let mut field_overrides = FieldOverrides::new();
        field_overrides.insert("events".to_string(), serde_json::json!([{ "id": 1 }]));
        let keys = collect_loader_keys(
            &decl,
            "DoesNotExist",
            &field_overrides,
            &LoaderOverrides::new(),
        );
        assert!(keys.is_empty());
    }

    #[test]
    fn walk_selected_recurses_into_chained_loaders() {
        // Reproduces the user-reported case: event → items → subitems.
        // The walker must visit Item (returned by EventItems) and find the
        // subitems loader on it.
        use ryo_compiler::ast::{
            GraphqlFieldLoaderRef, GraphqlLoaderDecl, GraphqlObjectDecl, GraphqlTypeRef,
        };
        use ryo_core::span::Span;

        let id_t = GraphqlTypeRef {
            name: "ID".to_string(),
            list: false,
            non_null: true,
            inner_non_null: false,
        };
        let item_list = GraphqlTypeRef {
            name: "Item".to_string(),
            list: true,
            non_null: false,
            inner_non_null: false,
        };
        let subitem_list = GraphqlTypeRef {
            name: "SubItem".to_string(),
            list: true,
            non_null: false,
            inner_non_null: false,
        };

        let mut event_field = GraphqlSchemaField::empty(
            "event",
            GraphqlTypeRef {
                name: "Event".to_string(),
                list: false,
                non_null: false,
                inner_non_null: false,
            },
        );
        event_field.return_type.list = false;

        let mut items_field = GraphqlSchemaField::empty("items", item_list.clone());
        items_field.loader = Some(GraphqlFieldLoaderRef {
            loader_name: "EventItems".to_string(),
            key_arg: "id".to_string(),
            key_is_self: true,
        });
        let event_obj = GraphqlObjectDecl {
            span: Span { start: 0, end: 0 },
            name: "Event".to_string(),
            doc: None,
            fields: vec![items_field],
            implements: vec![],
        };

        let mut subitems_field = GraphqlSchemaField::empty("subitems", subitem_list.clone());
        subitems_field.loader = Some(GraphqlFieldLoaderRef {
            loader_name: "ItemSubItems".to_string(),
            key_arg: "id".to_string(),
            key_is_self: true,
        });
        let item_obj = GraphqlObjectDecl {
            span: Span { start: 0, end: 0 },
            name: "Item".to_string(),
            doc: None,
            fields: vec![subitems_field],
            implements: vec![],
        };

        let event_items_loader = GraphqlLoaderDecl {
            span: Span { start: 0, end: 0 },
            name: "EventItems".to_string(),
            doc: None,
            return_type: item_list,
            key_type: id_t.clone(),
            args: Vec::new(),
            batch: Default::default(),
            entries: Map::new(),
            resolve_body: None,
            cache_name: None,
        };
        let item_subitems_loader = GraphqlLoaderDecl {
            span: Span { start: 0, end: 0 },
            name: "ItemSubItems".to_string(),
            doc: None,
            return_type: subitem_list,
            key_type: id_t,
            args: Vec::new(),
            batch: Default::default(),
            entries: Map::new(),
            resolve_body: None,
            cache_name: None,
        };

        let decl = GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                queries: vec![event_field],
                objects: vec![event_obj, item_obj],
                loaders: vec![event_items_loader, item_subitems_loader],
                ..Default::default()
            },
        };
        let doc = parse_document("{ event { items { subitems { id } } } }").unwrap();
        let (_fields, loaders) = walk_selected(&decl, &doc[0], &decl.schema.queries);
        assert!(loaders.contains("EventItems"));
        assert!(
            loaders.contains("ItemSubItems"),
            "ItemSubItems must be picked up via the chain Event → items → subitems"
        );
    }

    #[test]
    fn collect_loader_keys_walks_loader_overrides_for_nested_parents() {
        use ryo_compiler::ast::{
            GraphqlFieldLoaderRef, GraphqlLoaderDecl, GraphqlObjectDecl, GraphqlTypeRef,
        };
        use ryo_core::span::Span;

        let item_list = GraphqlTypeRef {
            name: "Item".to_string(),
            list: true,
            non_null: false,
            inner_non_null: false,
        };
        let subitem_list = GraphqlTypeRef {
            name: "SubItem".to_string(),
            list: true,
            non_null: false,
            inner_non_null: false,
        };

        let mut subitems_field = GraphqlSchemaField::empty("subitems", subitem_list.clone());
        subitems_field.loader = Some(GraphqlFieldLoaderRef {
            loader_name: "ItemSubItems".to_string(),
            key_arg: "id".to_string(),
            key_is_self: true,
        });
        let item_obj = GraphqlObjectDecl {
            span: Span { start: 0, end: 0 },
            name: "Item".to_string(),
            doc: None,
            fields: vec![subitems_field],
            implements: vec![],
        };
        let event_items_loader = GraphqlLoaderDecl {
            span: Span { start: 0, end: 0 },
            name: "EventItems".to_string(),
            doc: None,
            return_type: item_list,
            key_type: GraphqlTypeRef {
                name: "ID".to_string(),
                list: false,
                non_null: true,
                inner_non_null: false,
            },
            args: Vec::new(),
            batch: Default::default(),
            entries: Map::new(),
            resolve_body: None,
            cache_name: None,
        };
        let item_subitems_loader = GraphqlLoaderDecl {
            span: Span { start: 0, end: 0 },
            name: "ItemSubItems".to_string(),
            doc: None,
            return_type: subitem_list,
            key_type: GraphqlTypeRef {
                name: "ID".to_string(),
                list: false,
                non_null: true,
                inner_non_null: false,
            },
            args: Vec::new(),
            batch: Default::default(),
            entries: Map::new(),
            resolve_body: None,
            cache_name: None,
        };
        let decl = GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                queries: vec![],
                objects: vec![item_obj],
                loaders: vec![event_items_loader, item_subitems_loader],
                ..Default::default()
            },
        };

        // EventItems already produced two Items keyed by their parent event.
        let mut event_items_map: Map<String, JsonValue> = Map::new();
        event_items_map.insert(
            "evt-1".to_string(),
            serde_json::json!([{ "id": "i1" }, { "id": "i2" }]),
        );
        let mut loader_overrides = LoaderOverrides::new();
        loader_overrides.insert("EventItems".to_string(), event_items_map);

        let keys = collect_loader_keys(
            &decl,
            "ItemSubItems",
            &FieldOverrides::new(),
            &loader_overrides,
        );
        assert_eq!(keys.len(), 2);
        assert_eq!(keys[0], serde_json::json!("i1"));
        assert_eq!(keys[1], serde_json::json!("i2"));
    }

    #[test]
    fn walk_selected_finds_top_level_fields_and_referenced_loaders() {
        let decl = mk_event_items_decl();
        let doc = parse_document("{ events { id name items { id label } } }").unwrap();
        let (fields, loaders) = walk_selected(&decl, &doc[0], &decl.schema.queries);
        assert!(fields.contains("events"));
        assert!(loaders.contains("EventItems"));
    }

    #[test]
    fn walk_selected_skips_loaders_when_field_not_selected() {
        let decl = mk_event_items_decl();
        // No `items` selection → loader not referenced.
        let doc = parse_document("{ events { id name } }").unwrap();
        let (fields, loaders) = walk_selected(&decl, &doc[0], &decl.schema.queries);
        assert!(fields.contains("events"));
        assert!(loaders.is_empty());
    }

    #[test]
    fn walk_selected_skips_introspection_meta_fields() {
        let decl = mk_event_items_decl();
        let doc = parse_document("{ __typename __schema { types { name } } }").unwrap();
        let (fields, loaders) = walk_selected(&decl, &doc[0], &decl.schema.queries);
        assert!(fields.is_empty());
        assert!(loaders.is_empty());
    }

    #[test]
    fn gq4_12_variable_typed_as_object_is_rejected() {
        // §5.8.2: object types are not input types; using one as a variable
        // type is a validation error before exec.
        use ryo_compiler::ast::{GraphqlObjectDecl, GraphqlTypeRef};
        use ryo_core::span::Span;
        let mut hello = mk_field("hello", JsonValue::String("w".into()));
        hello.return_type = GraphqlTypeRef {
            name: "String".to_string(),
            list: false,
            non_null: false,
            inner_non_null: false,
        };
        let decl = GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                queries: vec![hello],
                objects: vec![GraphqlObjectDecl {
                    span: Span { start: 0, end: 0 },
                    name: "User".to_string(),
                    doc: None,
                    fields: Vec::new(),
                    implements: vec![],
                }],
                ..Default::default()
            },
        };
        let req = GraphqlHttpRequest {
            query: "query Q($u: User) { hello }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().unwrap();
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("only input types are allowed")
        );
    }

    #[test]
    fn gq4_12_variable_default_must_match_declared_type() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("w".into()))]);
        let req = GraphqlHttpRequest {
            query: r#"query Q($n: Int = "not-a-number") { hello }"#.to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().unwrap();
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("default does not match declared type")
        );
    }

    #[test]
    fn gq1_7_variable_definitions_retain_full_type_shape() {
        // Spec §2.10: variable definitions parse `$name: Type [= default]`
        // including List / Non-Null wrappers. The structured `VarDef` flows
        // into `coerce_variables` (GQ5.2-5.6) so the shape must round-trip.
        let doc = parse_document(
            "query Q($id: Int!, $tags: [String!]!, $opt: Float = 1.5) { __typename }",
        )
        .unwrap();
        let vds = &doc[0].var_defs;
        assert_eq!(vds.len(), 3);
        assert_eq!(vds[0].name, "id");
        assert_eq!(vds[0].type_ref.name, "Int");
        assert!(vds[0].type_ref.non_null);
        assert!(!vds[0].type_ref.list);
        assert!(vds[0].default.is_none());

        assert_eq!(vds[1].name, "tags");
        assert_eq!(vds[1].type_ref.name, "String");
        assert!(vds[1].type_ref.list);
        assert!(vds[1].type_ref.non_null);
        assert!(vds[1].type_ref.inner_non_null);

        assert_eq!(vds[2].name, "opt");
        assert_eq!(vds[2].type_ref.name, "Float");
        assert!(!vds[2].type_ref.non_null);
        assert_eq!(vds[2].default, Some(serde_json::json!(1.5)));
    }

    #[test]
    fn gq1_9_block_string_strips_common_indent() {
        // Spec §2.9.4: block strings preserve newlines but drop the common
        // leading whitespace and the leading/trailing blank lines.
        let doc = parse_document("{ search(q: \"\"\"\n  hello\n  world\n\"\"\") }").unwrap();
        let arg_value = match &doc[0].selection_set[0].args[0].1 {
            Argument::Literal(JsonValue::String(s)) => s.clone(),
            other => panic!("expected string literal, got {:?}", other),
        };
        assert_eq!(arg_value, "hello\nworld");
    }

    #[test]
    fn gq1_11_unicode_escape_decodes_surrogate_pair() {
        // 😀 = U+1F600 (😀) — two code units form the emoji.
        let doc = parse_document(r#"{ smile(emoji: "😀") }"#).unwrap();
        match &doc[0].selection_set[0].args[0].1 {
            Argument::Literal(JsonValue::String(s)) => {
                assert_eq!(s, "\u{1F600}");
            }
            other => panic!("expected emoji string, got {:?}", other),
        }
    }

    #[test]
    fn gq1_11_unicode_escape_decodes_bmp_codepoint() {
        // é = é (U+00E9) — single-unit BMP codepoint.
        let doc = parse_document(r#"{ greet(s: "café") }"#).unwrap();
        match &doc[0].selection_set[0].args[0].1 {
            Argument::Literal(JsonValue::String(s)) => {
                assert_eq!(s, "café");
            }
            other => panic!("expected string, got {:?}", other),
        }
    }

    #[test]
    fn gq1_11_lone_high_surrogate_is_rejected() {
        // High surrogate without a paired low surrogate is invalid UTF-16
        // and must error per the WTF-16/UTF-8 rules implemented in the spec.
        let err = parse_document(r#"{ x(s: "\uD83DA") }"#).unwrap_err();
        assert!(err.message.contains("low surrogate"));
    }

    #[test]
    fn gq1_lexer_handles_multi_byte_utf8_in_strings() {
        // Direct UTF-8 in the source (no escape) must round-trip cleanly.
        let doc = parse_document(r#"{ x(s: "café 😀") }"#).unwrap();
        match &doc[0].selection_set[0].args[0].1 {
            Argument::Literal(JsonValue::String(s)) => {
                assert_eq!(s, "café 😀");
            }
            other => panic!("expected string, got {:?}", other),
        }
    }

    #[test]
    fn gq4_13_unused_fragment_is_rejected() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("w".into()))]);
        let req = GraphqlHttpRequest {
            query: "fragment X on Query { hello } { hello }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().unwrap();
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("defined but never used")
        );
    }

    #[test]
    fn gq7_7_response_includes_top_level_extensions_complexity() {
        let mut hello = mk_field("hello", JsonValue::String("w".into()));
        hello.return_type.name = "String".to_string();
        let decl = mk_decl_with_query(vec![hello]);
        let req = GraphqlHttpRequest {
            query: "{ hello }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let extensions = out["extensions"].as_object().expect("extensions present");
        assert!(extensions.contains_key("complexity"));
        // One field selected → complexity is at least 1 (default per-field cost).
        assert!(extensions["complexity"].as_u64().unwrap_or(0) >= 1);
    }

    #[test]
    fn gq7_4_parse_error_includes_location() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("w".into()))]);
        // Garbage at line 2 — unbalanced/unexpected tokens.
        let req = GraphqlHttpRequest {
            query: "{\n  ???".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().unwrap();
        let locs = errs[0]["locations"].as_array().unwrap();
        assert!(!locs.is_empty());
        // Don't assert exact column — depends on which token the parser
        // tripped over — but the line number must reflect the source.
        assert_eq!(locs[0]["line"], 2);
    }

    #[test]
    fn byte_offset_to_line_col_handles_multi_line_input() {
        let src = "line1\nline2\nline3";
        assert_eq!(byte_offset_to_line_col(src, 0), (1, 1));
        assert_eq!(byte_offset_to_line_col(src, 5), (1, 6)); // newline byte
        assert_eq!(byte_offset_to_line_col(src, 6), (2, 1));
        assert_eq!(byte_offset_to_line_col(src, 12), (3, 1));
    }

    #[test]
    fn gq3_2_mutations_execute_in_document_order() {
        // Spec §6.2.2: mutations within a single document run sequentially in
        // the order they appear. Keys in the response data must mirror that
        // order so clients reading a top-down log see the same sequence.
        use ryo_core::span::Span;
        let mut a = mk_field("first", JsonValue::String("A".into()));
        a.return_type.name = "String".to_string();
        let mut b = mk_field("second", JsonValue::String("B".into()));
        b.return_type.name = "String".to_string();
        let mut c = mk_field("third", JsonValue::String("C".into()));
        c.return_type.name = "String".to_string();

        let decl = GraphqlDecl {
            span: Span { start: 0, end: 0 },
            path: "/graphql".to_string(),
            host_targets: Vec::new(),
            fallback_host: true,
            body_span: Span { start: 0, end: 0 },
            schema: GraphqlSchema {
                mutations: vec![a, b, c],
                ..Default::default()
            },
        };
        let req = GraphqlHttpRequest {
            query: "mutation M { second first third }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let keys: Vec<&str> = out["data"]
            .as_object()
            .expect("data is an object")
            .keys()
            .map(|s| s.as_str())
            .collect();
        assert_eq!(keys, vec!["second", "first", "third"]);
    }

    #[test]
    fn gq6_6_introspection_advertises_builtin_directives() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("w".into()))]);
        let req = GraphqlHttpRequest {
            query: "{ __schema { directives { name args { name } } } }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let dirs = out["data"]["__schema"]["directives"].as_array().unwrap();
        let names: Vec<&str> = dirs.iter().map(|d| d["name"].as_str().unwrap()).collect();
        assert!(names.contains(&"skip"));
        assert!(names.contains(&"include"));
        assert!(names.contains(&"deprecated"));
        // Each takes a single named arg.
        for d in dirs {
            let args = d["args"].as_array().unwrap();
            assert_eq!(args.len(), 1);
        }
    }

    #[test]
    fn gq6_1_skip_with_literal_true_drops_selection() {
        let mut hello = mk_field("hello", JsonValue::String("w".into()));
        hello.return_type.name = "String".to_string();
        let mut bye = mk_field("bye", JsonValue::String("b".into()));
        bye.return_type.name = "String".to_string();
        let decl = mk_decl_with_query(vec![hello, bye]);
        let req = GraphqlHttpRequest {
            query: "{ hello @skip(if: true) bye }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        assert!(out["data"].get("hello").is_none());
        assert_eq!(out["data"]["bye"], "b");
    }

    #[test]
    fn gq6_2_include_with_literal_false_drops_selection() {
        let mut hello = mk_field("hello", JsonValue::String("w".into()));
        hello.return_type.name = "String".to_string();
        let decl = mk_decl_with_query(vec![hello]);
        let req = GraphqlHttpRequest {
            query: "{ hello @include(if: false) }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        assert!(out["data"].get("hello").is_none());
    }

    #[test]
    fn gq6_skip_via_variable_resolves_against_coerced_vars() {
        use ryo_compiler::ast::GraphqlTypeRef;
        let mut hello = mk_field("hello", JsonValue::String("w".into()));
        hello.return_type.name = "String".to_string();
        let decl = mk_decl_with_query(vec![hello]);
        let req = GraphqlHttpRequest {
            query: "query Q($s: Boolean!) { hello @skip(if: $s) }".to_string(),
            operation_name: None,
            variables: Some({
                let mut m = Map::new();
                m.insert("s".to_string(), JsonValue::Bool(true));
                m
            }),
        };
        let _ = GraphqlTypeRef {
            name: "Boolean".to_string(),
            list: false,
            non_null: true,
            inner_non_null: false,
        };
        let out = execute_request(&decl, &req);
        assert!(out["data"].get("hello").is_none());
    }

    #[test]
    fn gq4_6_duplicate_operation_name_is_rejected() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("w".into()))]);
        let req = GraphqlHttpRequest {
            query: "query Foo { hello } query Foo { hello }".to_string(),
            operation_name: Some("Foo".to_string()),
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().unwrap();
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("declared more than once")
        );
        assert_eq!(errs[0]["extensions"]["code"], "GRAPHQL_VALIDATION_FAILED");
    }

    #[test]
    fn gq4_7_anonymous_with_named_operation_is_rejected() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("w".into()))]);
        let req = GraphqlHttpRequest {
            query: "{ hello } query Named { hello }".to_string(),
            operation_name: Some("Named".to_string()),
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().unwrap();
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("Anonymous operations must be the only operation")
        );
    }

    #[test]
    fn gq4_11_duplicate_variable_name_is_rejected() {
        let decl = mk_decl_with_query(vec![mk_field("hello", JsonValue::String("w".into()))]);
        let req = GraphqlHttpRequest {
            query: "query Q($x: Int, $x: String) { hello }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request(&decl, &req);
        let errs = out["errors"].as_array().unwrap();
        assert!(
            errs[0]["message"]
                .as_str()
                .unwrap()
                .contains("declared more than once")
        );
    }

    #[test]
    fn coerce_field_args_binds_literal_and_variable() {
        // Verifies the standalone arg-coercion helper threads literals and
        // variables identically — the path used by `pre_resolve_fields` to
        // bind args into a resolver's executor scope (GQ3.9b).
        use ryo_compiler::ast::{GraphqlArgDef, GraphqlTypeRef};
        let mut field = mk_field("event", JsonValue::Null);
        field.return_type.name = "Event".to_string();
        field.args.push(GraphqlArgDef {
            name: "id".to_string(),
            type_ref: GraphqlTypeRef {
                name: "ID".to_string(),
                list: false,
                non_null: true,
                inner_non_null: false,
            },
            default: None,
            validators: Vec::new(),
            doc: None,
        });
        let decl = mk_decl_with_query(vec![field.clone()]);

        let sel_lit = Selection {
            name: "event".to_string(),
            alias: None,
            args: vec![(
                "id".to_string(),
                Argument::Literal(JsonValue::String("evt-1".into())),
            )],
            selection_set: Vec::new(),
            directives: Vec::new(),
            position: 0,
        };
        let coerced_vars = Map::new();
        let type_index = TypeIndex::build(&decl.schema);
        let out = coerce_field_args(&field, &sel_lit, &coerced_vars, &type_index, &[]).unwrap();
        assert_eq!(out["id"], "evt-1");

        let sel_var = Selection {
            name: "event".to_string(),
            alias: None,
            args: vec![("id".to_string(), Argument::Variable("eventId".to_string()))],
            selection_set: Vec::new(),
            directives: Vec::new(),
            position: 0,
        };
        let mut vars = Map::new();
        vars.insert("eventId".to_string(), JsonValue::String("evt-2".into()));
        let out = coerce_field_args(&field, &sel_var, &vars, &type_index, &[]).unwrap();
        assert_eq!(out["id"], "evt-2");
    }

    #[test]
    fn execute_with_field_override_replaces_default() {
        // Confirms ctx.field_overrides takes precedence over field.default
        // (the per-request hand-off the bridge relies on after boot
        // hydration was removed).
        let mut hello = mk_field("hello", JsonValue::String("compile-time".into()));
        hello.return_type.name = "String".to_string();
        let decl = mk_decl_with_query(vec![hello]);

        let mut overrides = FieldOverrides::new();
        overrides.insert("hello".to_string(), JsonValue::String("runtime".into()));

        let req = GraphqlHttpRequest {
            query: "{ hello }".to_string(),
            operation_name: None,
            variables: None,
        };
        let out = execute_request_with_overrides(&decl, &req, None, Some(&overrides));
        assert_eq!(out["data"]["hello"], "runtime");
        assert!(out.get("errors").is_none());
    }
}
