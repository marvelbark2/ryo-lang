/// ORM builtins — all `__orm_*` and `__orm_qb_*` functions.
///
/// These are called from exec.rs dispatch after the model value has been
/// resolved in Ryo code via `User.find(id)`, `User.query()`, etc., or as
/// instance methods `u.save()`, `u.delete()`, `u.reload()`.
use std::cell::RefCell;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use crate::orm::sql;
use crate::orm::{self, Condition, QueryBuilderState};
use crate::sqlite as sqlite_builtins;
use ryo_value::value::{
    FieldStore, GcCell, RcStr, ResourceDef, ResourceKind, RyoMap, StructInstance, StructLayout,
    Value,
};

// ── Thread-local ORM statement cache ──────────────────────────
//
// Caches prepared statements by SQL string to avoid calling
// __sqlite_prepare on every ORM query. The FastStmtHandle returned
// by prepare is a reference-counted handle, so cloning is cheap.

thread_local! {
    static ORM_STMT_CACHE: RefCell<HashMap<String, Value>> =
        RefCell::new(HashMap::with_capacity(16));
}

// ── Internal helpers ──────────────────────────────────────────

/// Which driver the default `config database` resolves to. Computed per
/// dispatch so a hot-reload that swaps the registry takes effect; lookups
/// are HashMap-cheap (config_registry::get is a single hash + clone).
enum OrmDriver {
    Sqlite,
    Postgres(ryo_value::config_registry::ConfigService),
    Mysql(ryo_value::config_registry::ConfigService),
}

fn current_orm_driver() -> Result<OrmDriver, String> {
    let svc = ryo_value::config_registry::get("database", "default").ok_or_else(|| {
        "ORM: no `config database` declared. Add `config database { driver: \"…\", url: \"…\" }`."
            .to_string()
    })?;
    match svc.driver() {
        Some("sqlite") => Ok(OrmDriver::Sqlite),
        Some("postgres") => Ok(OrmDriver::Postgres(svc)),
        Some("mysql") => Ok(OrmDriver::Mysql(svc)),
        Some(d) => Err(format!(
            "ORM: unsupported `config database` driver '{d}' (use sqlite/postgres/mysql)"
        )),
        None => Err("ORM: `config database` is missing the `driver` field".into()),
    }
}

/// Build a `{ changes, last_id }` map matching the shape `__sqlite_run`
/// returns natively. Used by the postgres/mysql paths so callers see one
/// shape regardless of driver.
fn make_run_result_map(changes: f64, last_id: Value) -> Value {
    let mut map = RyoMap::with_capacity(2);
    map.insert_new(Arc::<str>::from("changes"), Value::number(changes));
    map.insert_new(Arc::<str>::from("last_id"), last_id);
    Value::map(map)
}

/// Rewrite sqlite/mysql-style `?` placeholders into postgres `$N` form,
/// preserving any `?` that appears inside a single-quoted literal or a
/// double-quoted identifier. The ORM SQL builder always emits `?`
/// (`orm/sql.rs`), so the conversion is done once at dispatch time
/// rather than wired into every `build_*` helper.
fn translate_placeholders_for_postgres(sql: &str) -> String {
    let mut out = String::with_capacity(sql.len() + 8);
    let mut counter = 1u32;
    let mut in_string = false;
    let mut in_ident = false;
    for c in sql.chars() {
        match c {
            '\'' if !in_ident => {
                in_string = !in_string;
                out.push(c);
            }
            '"' if !in_string => {
                in_ident = !in_ident;
                out.push(c);
            }
            '?' if !in_string && !in_ident => {
                out.push('$');
                out.push_str(&counter.to_string());
                counter += 1;
            }
            _ => out.push(c),
        }
    }
    out
}

/// Run an arbitrary SQL query that modifies data. Returns `{ changes,
/// last_id }`. `last_id` is `null` on postgres/mysql unless the caller
/// uses [`orm_run_with_returning`] for INSERT-into-autoinc; sqlite always
/// has it (via `__sqlite_run`).
async fn orm_run(sql_str: &str, params: &[Value]) -> Result<Value, String> {
    match current_orm_driver()? {
        OrmDriver::Sqlite => orm_run_sqlite(sql_str, params).await,
        OrmDriver::Postgres(svc) => {
            let pg_sql = translate_placeholders_for_postgres(sql_str);
            let out = crate::postgres::config_execute(&svc, &pg_sql, params).await?;
            let changes = out.as_number().unwrap_or(0.0);
            Ok(make_run_result_map(changes, Value::null()))
        }
        OrmDriver::Mysql(svc) => {
            let out = crate::mysql::config_execute(&svc, sql_str, params).await?;
            let changes = out.as_number().unwrap_or(0.0);
            // TODO(stage-B+): SELECT LAST_INSERT_ID() on the same connection
            // for autoinc INSERTs, like postgres uses RETURNING.
            Ok(make_run_result_map(changes, Value::null()))
        }
    }
}

/// Postgres-only: INSERT with `RETURNING <pk>` so `last_id` is the just-
/// generated autoinc PK. Falls back to the regular `orm_run` shape for
/// other drivers (sqlite already populates last_id from `__sqlite_run`;
/// mysql will when LAST_INSERT_ID support lands).
async fn orm_run_with_returning(
    sql_str: &str,
    params: &[Value],
    returning_col: &str,
) -> Result<Value, String> {
    match current_orm_driver()? {
        OrmDriver::Sqlite => orm_run_sqlite(sql_str, params).await,
        OrmDriver::Postgres(svc) => {
            // Wire-level INSERT … RETURNING pk: one round trip, no
            // separate currval/SELECT call. tokio-postgres parses the
            // returned row through the same RowParser as a normal query.
            let pg_sql = translate_placeholders_for_postgres(sql_str);
            let returning_sql = format!("{} RETURNING {}", pg_sql, returning_col);
            let rows = crate::postgres::config_query(&svc, &returning_sql, params).await?;
            let last_id = rows
                .as_list()
                .and_then(|l| l.first().cloned())
                .and_then(|row| {
                    row.as_map()
                        .and_then(|m| m.get(returning_col).cloned())
                })
                .unwrap_or_else(Value::null);
            Ok(make_run_result_map(1.0, last_id))
        }
        OrmDriver::Mysql(svc) => {
            let out = crate::mysql::config_execute(&svc, sql_str, params).await?;
            let changes = out.as_number().unwrap_or(0.0);
            Ok(make_run_result_map(changes, Value::null()))
        }
    }
}

async fn orm_run_sqlite(sql_str: &str, params: &[Value]) -> Result<Value, String> {
    let db = orm::get_connection().ok_or_else(|| {
        "ORM: sqlite connection not initialised — server startup failed to open the database"
            .to_string()
    })?;
    let stmt = prepare_stmt_cached(&db, sql_str).await?;
    let param_list = make_param_list(params);
    sqlite_builtins::call("__sqlite_run", &[stmt, param_list])
        .await
        .ok_or_else(|| "ORM: __sqlite_run returned None".to_string())?
}

/// Run a SELECT that returns the first row as a map, or `null`.
async fn orm_get(sql_str: &str, params: &[Value]) -> Result<Value, String> {
    match current_orm_driver()? {
        OrmDriver::Sqlite => orm_get_sqlite(sql_str, params).await,
        OrmDriver::Postgres(svc) => {
            let pg_sql = translate_placeholders_for_postgres(sql_str);
            crate::postgres::config_query_one(&svc, &pg_sql, params).await
        }
        OrmDriver::Mysql(svc) => crate::mysql::config_query_one(&svc, sql_str, params).await,
    }
}

async fn orm_get_sqlite(sql_str: &str, params: &[Value]) -> Result<Value, String> {
    let db = orm::get_connection().ok_or_else(|| "ORM: sqlite connection not initialised".to_string())?;
    let stmt = prepare_stmt_cached(&db, sql_str).await?;
    let param_list = make_param_list(params);
    sqlite_builtins::call("__sqlite_get", &[stmt, param_list])
        .await
        .ok_or_else(|| "ORM: __sqlite_get returned None".to_string())?
}

/// Run a SELECT that returns all rows as a list.
async fn orm_all(sql_str: &str, params: &[Value]) -> Result<Value, String> {
    match current_orm_driver()? {
        OrmDriver::Sqlite => orm_all_sqlite(sql_str, params).await,
        OrmDriver::Postgres(svc) => {
            let pg_sql = translate_placeholders_for_postgres(sql_str);
            crate::postgres::config_query(&svc, &pg_sql, params).await
        }
        OrmDriver::Mysql(svc) => crate::mysql::config_query(&svc, sql_str, params).await,
    }
}

async fn orm_all_sqlite(sql_str: &str, params: &[Value]) -> Result<Value, String> {
    let db = orm::get_connection().ok_or_else(|| "ORM: sqlite connection not initialised".to_string())?;
    let stmt = prepare_stmt_cached(&db, sql_str).await?;
    let param_list = make_param_list(params);
    sqlite_builtins::call("__sqlite_all", &[stmt, param_list])
        .await
        .ok_or_else(|| "ORM: __sqlite_all returned None".to_string())?
}

async fn prepare_stmt(db: &Value, sql_str: &str) -> Result<Value, String> {
    let sql_val = Value::str(sql_str);
    sqlite_builtins::call("__sqlite_prepare", &[db.clone(), sql_val])
        .await
        .ok_or_else(|| format!("ORM: could not prepare statement: {}", sql_str))?
}

/// Cached version of prepare_stmt: reuses previously prepared statements
/// from the thread-local cache, avoiding re-compilation for repeated SQL.
async fn prepare_stmt_cached(db: &Value, sql_str: &str) -> Result<Value, String> {
    // Check thread-local cache first (lock-free, ~2ns).
    let cached = ORM_STMT_CACHE.with(|c| c.borrow().get(sql_str).cloned());
    if let Some(stmt) = cached {
        return Ok(stmt);
    }
    // Cache miss: prepare and store for future reuse.
    let stmt = prepare_stmt(db, sql_str).await?;
    ORM_STMT_CACHE.with(|c| c.borrow_mut().insert(sql_str.to_string(), stmt.clone()));
    Ok(stmt)
}

fn make_param_list(params: &[Value]) -> Value {
    Value::list(params.to_vec())
}

fn map_key_to_string(key: &Value) -> String {
    key.as_str_val()
        .map(str::to_owned)
        .unwrap_or_else(|| key.stringify())
}

thread_local! {
    /// Per-worker cache of a model's slot layout, built from its declared field
    /// order. Reused by every row of that model so instances carry only values.
    static ORM_LAYOUT_CACHE: RefCell<HashMap<String, Arc<StructLayout>>> =
        RefCell::new(HashMap::with_capacity(16));
}

/// The slot layout for a model (cached per worker), or `None` if unregistered.
fn model_layout(type_name: &str) -> Option<Arc<StructLayout>> {
    if let Some(layout) = ORM_LAYOUT_CACHE.with(|c| c.borrow().get(type_name).cloned()) {
        return Some(layout);
    }
    let meta = orm::get_model(type_name)?;
    let layout = StructLayout::new(
        Arc::from(type_name),
        meta.fields.iter().map(|f| Arc::from(f.as_str())),
    );
    ORM_LAYOUT_CACHE.with(|c| c.borrow_mut().insert(type_name.to_string(), layout.clone()));
    Some(layout)
}

/// Convert a row map into a StructInstance with the given type name.
fn row_to_struct(type_name: &str, row: &Value) -> Value {
    let Some(guard) = row.as_map() else {
        return Value::null();
    };

    // Fast path (#3): a full row whose columns are exactly the model's declared
    // fields → slot-backed instance sharing the cached layout (no per-row keys).
    if let Some(layout) = model_layout(type_name)
        && guard.len() == layout.len()
        && (0..layout.len()).all(|i| {
            layout
                .key_at(i)
                .and_then(|k| k.as_str_val())
                .is_some_and(|n| guard.get(n).is_some())
        })
    {
        let mut vals: Box<[Value]> = (0..layout.len()).map(|_| Value::null()).collect();
        for i in 0..layout.len() {
            if let Some(name) = layout.key_at(i).and_then(|k| k.as_str_val())
                && let Some(v) = guard.get(name)
            {
                vals[i] = v.clone();
            }
        }
        return Value::struct_instance(StructInstance {
            type_name: type_name.into(),
            fields: GcCell::new(FieldStore::from_slots(layout, vals)),
        });
    }

    // Fallback: map of all row columns (original behavior; tolerates extras).
    let mut fields = RyoMap::with_capacity(guard.len());
    for (k, v) in guard.iter() {
        fields.insert_new_value(k.clone(), v.clone());
    }
    Value::struct_instance(StructInstance {
        type_name: type_name.into(),
        fields: GcCell::new(fields.into()),
    })
}

/// Convert a list of row maps into a list of StructInstances.
fn rows_to_structs(type_name: &str, list: &Value) -> Value {
    if let Some(guard) = list.as_list() {
        let instances: Vec<Value> = guard
            .iter()
            .map(|row| row_to_struct(type_name, row))
            .collect();

        Value::list(instances)
    } else {
        Value::list(vec![])
    }
}

// ── Public dispatch ───────────────────────────────────────────

pub async fn call(name: &str, args: &[Value]) -> Option<Result<Value, String>> {
    match name {
        // ── Model-level class methods ──────────────────────────
        // `__orm_find(model_name, pk)` → StructInstance | null
        "__orm_find" => Some(orm_find(args).await),

        // `__orm_all(model_name)` → [StructInstance]
        "__orm_all" => Some(orm_all_rows(args).await),

        // `__orm_exists_pk(model_name, pk)` → bool
        "__orm_exists_pk" => Some(orm_exists_pk(args).await),

        // `__orm_delete_pk(model_name, pk)` → null
        "__orm_delete_pk" => Some(orm_delete_by_pk(args).await),

        // ── Instance methods ───────────────────────────────────
        // `__orm_save(model_name, instance)` → null
        "__orm_save" => Some(orm_save(args).await),

        "__orm_save_many" => Some(orm_save_many(args).await),

        // `__orm_delete(model_name, instance)` → null
        "__orm_delete" => Some(orm_delete_instance(args).await),

        // `__orm_reload(model_name, instance)` → updated StructInstance
        "__orm_reload" => Some(orm_reload(args).await),

        // ── QueryBuilder creation ──────────────────────────────
        // `__orm_query(model_name)` → Resource("QueryBuilder")
        "__orm_query" => Some(Ok(orm_query_builder(args))),

        // ── QueryBuilder mutators (return new QB resource) ─────
        "__orm_qb_where" => Some(Ok(orm_qb_where(args))),
        "__orm_qb_order" => Some(Ok(orm_qb_order(args))),
        "__orm_qb_limit" => Some(Ok(orm_qb_limit(args))),
        "__orm_qb_offset" => Some(Ok(orm_qb_offset(args))),
        "__orm_qb_with" => Some(Ok(orm_qb_with(args))),
        "__orm_qb_ttl" => Some(Ok(orm_qb_ttl(args))),

        // ── QueryBuilder terminals ─────────────────────────────
        "__orm_qb_fetch" => Some(orm_qb_fetch(args).await),
        "__orm_qb_cursor" => Some(orm_qb_cursor(args).await),
        "__orm_qb_first" => Some(orm_qb_first(args).await),
        "__orm_qb_count" => Some(orm_qb_count(args).await),
        "__orm_qb_exists" => Some(orm_qb_exists(args).await),
        "__orm_qb_update" => Some(orm_qb_update(args).await),
        "__orm_qb_delete" => Some(orm_qb_delete(args).await),

        _ => None,
    }
}

// ── Model-level implementations ───────────────────────────────

async fn orm_find(args: &[Value]) -> Result<Value, String> {
    let model_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("__orm_find: expected model name as first arg")?
        .to_string();
    let pk_val = args
        .get(1)
        .cloned()
        .ok_or("__orm_find: expected pk as second arg")?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;

    if meta.cache.is_some() {
        // Cache fast path: a hit returns the cached row without touching the DB.
        if let Some(row) = orm::cache::get_node(&meta, &model_name, &pk_val) {
            ryo_metrics::record_rcache_hit();
            return Ok(row_to_struct(&model_name, &row));
        }

        // Miss → single-flight the DB load so concurrent misses for this pk
        // collapse into one query (§7.3). Hold the guard across load + populate.
        let key = orm::cache::node_flight_key(&meta, &model_name, &pk_val);
        let _flight = orm::flight::acquire(&key).await;
        if let Some(row) = orm::cache::get_node(&meta, &model_name, &pk_val) {
            ryo_metrics::record_rcache_hit(); // a peer flight populated it
            return Ok(row_to_struct(&model_name, &row));
        }
        ryo_metrics::record_rcache_miss();

        let (sql_str, params) = sql::build_find(&meta, &pk_val);
        let row = orm_get(&sql_str, &params).await?;
        if row.is_null() {
            return Ok(Value::null());
        }
        orm::cache::put_node(&meta, &model_name, &pk_val, &row); // whole-row (§5.1)
        return Ok(row_to_struct(&model_name, &row));
    }

    let (sql_str, params) = sql::build_find(&meta, &pk_val);
    let row = orm_get(&sql_str, &params).await?;
    if row.is_null() {
        return Ok(Value::null());
    }
    Ok(row_to_struct(&model_name, &row))
}

async fn orm_all_rows(args: &[Value]) -> Result<Value, String> {
    let model_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("__orm_all: expected model name")?
        .to_string();

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;
    let (sql_str, params) = sql::build_select(&meta, &[], None, None, None);

    let rows = orm_all(&sql_str, &params).await?;
    Ok(rows_to_structs(&model_name, &rows))
}

async fn orm_exists_pk(args: &[Value]) -> Result<Value, String> {
    let model_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("__orm_exists_pk: expected model name")?
        .to_string();
    let pk_val = args.get(1).cloned().ok_or("__orm_exists_pk: expected pk")?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;
    let (sql_str, params) = sql::build_find(&meta, &pk_val);

    let row = orm_get(&sql_str, &params).await?;
    Ok(Value::bool_(!row.is_null()))
}

async fn orm_delete_by_pk(args: &[Value]) -> Result<Value, String> {
    let model_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("__orm_delete_pk: expected model name")?
        .to_string();
    let pk_val = args.get(1).cloned().ok_or("__orm_delete_pk: expected pk")?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;
    let (sql_str, params) = sql::build_delete_by_pk(&meta, &pk_val);

    orm_run(&sql_str, &params).await?;
    invalidate_on_delete(&meta, &model_name, &pk_val);
    Ok(Value::null())
}

// ── Instance method implementations ───────────────────────────

async fn orm_save(args: &[Value]) -> Result<Value, String> {
    let model_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("__orm_save: expected model name")?
        .to_string();
    let instance = args
        .get(1)
        .cloned()
        .ok_or("__orm_save: expected instance")?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;

    let inst = instance
        .as_struct_instance()
        .ok_or("__orm_save: second arg must be a struct instance")?;

    // Collect all field data while holding the lock, then release before any await.
    let (pk_val_opt, field_pairs_owned): (Option<Value>, Vec<(String, Value)>) = {
        let guard = inst.fields.lock().unwrap();
        let pk_key: RcStr = Arc::from(meta.primary_key.as_str());
        let pk_val = guard.get(&pk_key).cloned();
        let pairs: Vec<(String, Value)> = guard
            .iter()
            .map(|(k, v)| (map_key_to_string(k), v.clone()))
            .collect();
        (pk_val, pairs)
    }; // guard dropped here

    let pk_key: RcStr = Arc::from(meta.primary_key.as_str());
    let is_new = pk_val_opt.as_ref().map(|v| v.is_null()).unwrap_or(true);

    if is_new {
        let insert_field_names = meta.insert_fields();
        let field_pairs: Vec<(&str, &Value)> = field_pairs_owned
            .iter()
            .filter(|(fname, _)| insert_field_names.contains(&fname.as_str()))
            .map(|(k, v)| (k.as_str(), v))
            .collect();

        let (sql_str, params) = sql::build_insert(&meta, &field_pairs);
        // For autoinc PKs on postgres, the only way to get the just-
        // inserted id back is `INSERT … RETURNING <pk>` (no per-connection
        // currval like mysql). Sqlite still goes through `__sqlite_run`
        // which fills `last_id` natively; mysql currently returns null
        // (LAST_INSERT_ID round-trip is a Stage B+ follow-up).
        let result = if meta.auto_increment_pk {
            orm_run_with_returning(&sql_str, &params, &meta.primary_key).await?
        } else {
            orm_run(&sql_str, &params).await?
        };

        if meta.auto_increment_pk
            && let Some(map) = result.as_map()
            && let Some(last_id) = map.get("last_id").cloned()
            && !last_id.is_null()
        {
            drop(map);
            inst.fields.lock().unwrap().insert(pk_key.clone(), last_id);
        }
    } else {
        let pk_value = pk_val_opt.unwrap();
        let pk_name = meta.primary_key.clone();

        // Optimistic concurrency (§6.5): when the model has a `version` column,
        // guard the UPDATE with `WHERE pk = ? AND version = ?` and bump it. A
        // zero-row result means another writer advanced the row first.
        let version_info = meta.version_field.as_ref().and_then(|vf| {
            field_pairs_owned
                .iter()
                .find(|(name, _)| name == vf)
                .and_then(|(_, v)| v.as_number())
                .map(|cur| (vf.clone(), cur))
        });

        if let Some((vf, cur_version)) = version_info {
            // Exclude both the pk and the version column from the SET list
            // (the builder writes `version = version + 1` itself).
            let field_pairs: Vec<(&str, &Value)> = field_pairs_owned
                .iter()
                .filter(|(fname, _)| fname != &pk_name && fname != &vf)
                .map(|(k, v)| (k.as_str(), v))
                .collect();

            let (sql_str, params) = sql::build_update_optimistic(
                &meta,
                &field_pairs,
                &pk_value,
                &vf,
                &Value::number(cur_version),
            );
            let result = orm_run(&sql_str, &params).await?;
            let changes = result
                .as_map()
                .and_then(|m| m.get("changes").and_then(|v| v.as_number()))
                .unwrap_or(0.0);
            if changes == 0.0 {
                return Err(format!(
                    "E-RCACHE-030: optimistic-lock conflict saving {model_name} \
                     (id={}, version={cur_version}); the row was modified by another \
                     writer. Reload and retry.",
                    pk_value.stringify()
                ));
            }
            // Reflect the new version in the in-memory instance.
            inst.fields
                .lock()
                .unwrap()
                .insert(Arc::from(vf.as_str()), Value::number(cur_version + 1.0));
        } else {
            let field_pairs: Vec<(&str, &Value)> = field_pairs_owned
                .iter()
                .filter(|(fname, _)| fname.as_str() != pk_name.as_str())
                .map(|(k, v)| (k.as_str(), v))
                .collect();

            let (sql_str, params) = sql::build_update(&meta, &field_pairs, &pk_value);
            orm_run(&sql_str, &params).await?;
        }
    }

    // Keep the cache coherent: refresh or evict the node, then bump the
    // model generation so cached collections recompute (§6.4, §6.6).
    // `track off` disables this — coherence is TTL-only there (§9.2).
    if meta.tracking_enabled() {
        let pk_now = inst
            .fields
            .lock()
            .unwrap()
            .get(&pk_key)
            .cloned()
            .filter(|v| !v.is_null());
        if let Some(pk_now) = pk_now {
            apply_write_strategy(&meta, &model_name, &pk_now).await?;
        }
        orm::cache::bump_generation(&model_name);
        ryo_metrics::record_rcache_invalidation();
    }

    Ok(Value::null())
}

/// After a committed single-row write, update the node per the model's write
/// strategy: `Refresh` re-reads the row and stores it; `Evict` deletes it.
async fn apply_write_strategy(
    meta: &orm::OrmModelMeta,
    model_name: &str,
    pk: &Value,
) -> Result<(), String> {
    match meta.cache.as_ref().map(|c| c.write) {
        Some(orm::OrmWriteStrategy::Refresh) => {
            let (sql_str, params) = sql::build_find(meta, pk);
            let row = orm_get(&sql_str, &params).await?;
            if row.is_null() {
                orm::cache::evict_node(meta, model_name, pk);
            } else {
                orm::cache::put_node(meta, model_name, pk, &row);
            }
        }
        Some(orm::OrmWriteStrategy::Evict) => {
            orm::cache::evict_node(meta, model_name, pk);
        }
        None => {}
    }
    Ok(())
}

/// Remove a deleted row's node and bump the generation (§6.4, §7.4).
fn invalidate_on_delete(meta: &orm::OrmModelMeta, model_name: &str, pk: &Value) {
    if meta.tracking_enabled() {
        orm::cache::evict_node(meta, model_name, pk);
        orm::cache::bump_generation(model_name);
        ryo_metrics::record_rcache_invalidation();
    }
}

async fn orm_save_many(args: &[Value]) -> Result<Value, String> {
    let model_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("__orm_save_many: expected model name")?
        .to_string();
    let instances_val = args
        .get(1)
        .ok_or("__orm_save_many: expected list of instances")?;

    let instances = instances_val
        .as_list()
        .ok_or("__orm_save_many: second arg must be a list")?;

    if instances.is_empty() {
        return Ok(Value::null());
    }

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;

    // Determine the columns to insert from the model meta
    let insert_field_names = meta.insert_fields();
    let columns: Vec<&str> = insert_field_names.clone();

    // Prepare records
    let mut all_pairs = Vec::with_capacity(instances.len());

    let _pk_key: RcStr = Arc::from(meta.primary_key.as_str());

    for inst_val in instances.iter() {
        let inst = inst_val
            .as_struct_instance()
            .ok_or("__orm_save_many: all elements must be struct instances")?;

        let pairs: Vec<(String, Value)> = {
            let guard = inst.fields.lock().unwrap();
            guard
                .iter()
                .map(|(k, v)| (map_key_to_string(k), v.clone()))
                .collect()
        };
        all_pairs.push(pairs);
    }

    // SQLite max bind variables limit is typically 999. Since it's params.len() == columns.len() * chunk_size
    let max_vars = 999;
    let max_chunk = (max_vars / columns.len().max(1)).max(1);

    let mut total_changes = 0.0;

    for chunk_idx in (0..all_pairs.len()).step_by(max_chunk) {
        let end_idx = (chunk_idx + max_chunk).min(all_pairs.len());
        let chunk_pairs = &all_pairs[chunk_idx..end_idx];

        let mut records: Vec<Vec<Value>> = Vec::with_capacity(chunk_pairs.len());

        for pairs in chunk_pairs {
            let mut record = Vec::with_capacity(columns.len());
            for col in &columns {
                let val = pairs
                    .iter()
                    .find(|(k, _)| k == *col)
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(Value::null);
                record.push(val);
            }
            records.push(record);
        }

        let (sql_str, params) = sql::build_insert_many(&meta, &columns, &records);
        let result = orm_run(&sql_str, &params).await?;

        if let Some(map) = result.as_map()
            && let Some(changes) = map.get("changes").and_then(|v| v.as_number())
        {
            total_changes += changes;
        }

        // Bulk inserts do not easily give back mapping of auto increment IDs in basic SQLite without RETURNING clause,
        // so we don't automatically update IDs in instances for bulk saves right now.
        // It's meant for simple fast bulk inserts.
    }

    Ok(Value::number(total_changes))
}

async fn orm_delete_instance(args: &[Value]) -> Result<Value, String> {
    let model_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("__orm_delete: expected model name")?
        .to_string();
    let instance = args
        .get(1)
        .cloned()
        .ok_or("__orm_delete: expected instance")?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;
    let inst = instance
        .as_struct_instance()
        .ok_or("__orm_delete: second arg must be a struct instance")?;

    let pk_key: RcStr = Arc::from(meta.primary_key.as_str());
    let pk_val = inst
        .fields
        .lock()
        .unwrap()
        .get(&pk_key)
        .cloned()
        .ok_or_else(|| format!("__orm_delete: instance has no '{}' field", meta.primary_key))?;

    let (sql_str, params) = sql::build_delete_by_pk(&meta, &pk_val);
    orm_run(&sql_str, &params).await?;
    invalidate_on_delete(&meta, &model_name, &pk_val);
    Ok(Value::null())
}

async fn orm_reload(args: &[Value]) -> Result<Value, String> {
    let model_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .ok_or("__orm_reload: expected model name")?
        .to_string();
    let instance = args
        .get(1)
        .cloned()
        .ok_or("__orm_reload: expected instance")?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;
    let inst = instance
        .as_struct_instance()
        .ok_or("__orm_reload: second arg must be a struct instance")?;

    let pk_key: RcStr = Arc::from(meta.primary_key.as_str());
    let pk_val = inst
        .fields
        .lock()
        .unwrap()
        .get(&pk_key)
        .cloned()
        .ok_or_else(|| format!("__orm_reload: instance has no '{}' field", meta.primary_key))?;

    let (sql_str, params) = sql::build_find(&meta, &pk_val);
    let row = orm_get(&sql_str, &params).await?;

    if let Some(fresh_guard) = row.as_map() {
        let fresh = fresh_guard.clone();
        drop(fresh_guard);
        let mut guard = inst.fields.lock().unwrap();
        for (k, v) in fresh {
            guard.insert_value(k, v);
        }
    }

    Ok(instance)
}

// ── QueryBuilder implementations ──────────────────────────────

fn orm_query_builder(args: &[Value]) -> Value {
    let model_name = args
        .first()
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .unwrap_or_default();

    let state = QueryBuilderState::new(model_name);
    Value::resource(ResourceDef {
        kind: ResourceKind::QueryBuilder,
        fields: GcCell::new(HashMap::new()),
        handle: Arc::new(Mutex::new(Some(
            Box::new(state) as Box<dyn std::any::Any + Send>
        ))),
    })
}

fn with_qb_state<F>(qb: &Value, f: F) -> Value
where
    F: FnOnce(&mut QueryBuilderState),
{
    if let Some(res) = qb.as_resource() {
        let mut guard = res.handle.lock().unwrap();
        if let Some(any) = guard.as_mut()
            && let Some(state) = any.downcast_mut::<QueryBuilderState>()
        {
            f(state);
        }
    }
    qb.clone()
}

fn orm_qb_where(args: &[Value]) -> Value {
    // TODO: support multiple signatures: where(field, value) or where(field, op, value) or even where(bool_field)

    let qb = args.first().cloned().unwrap_or_else(Value::null);

    let (field, op, value) = match args.len() {
        // where(bool_field)
        2 => {
            let field = args
                .get(1)
                .and_then(|v| v.as_str_val())
                .map(|s| s.to_string())
                .unwrap_or_default();

            (field, "=".to_string(), Value::bool_(true))
        }

        // where(field, value)
        3 => {
            let field = args
                .get(1)
                .and_then(|v| v.as_str_val())
                .map(|s| s.to_string())
                .unwrap_or_default();

            let value = args.get(2).cloned().unwrap_or_else(Value::null);

            (field, "=".to_string(), value)
        }

        // where(field, op, value)
        4 => {
            let field = args
                .get(1)
                .and_then(|v| v.as_str_val())
                .map(|s| s.to_string())
                .unwrap_or_default();

            let op = args
                .get(2)
                .and_then(|v| v.as_str_val())
                .map(|s| s.to_string())
                .unwrap_or_else(|| "=".to_string());

            let value = args.get(3).cloned().unwrap_or_else(Value::null);

            (field, op, value)
        }
        _ => {
            // Invalid usage, but we'll just ignore it and return the unchanged QB.
            return qb;
        }
    };

    with_qb_state(&qb, |state| {
        state.conditions.push(Condition { field, op, value });
    })
}

fn orm_qb_order(args: &[Value]) -> Value {
    let qb = args.first().cloned().unwrap_or_else(Value::null);
    let field = args
        .get(1)
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .unwrap_or_default();
    let dir = args
        .get(2)
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .unwrap_or_else(|| "asc".to_string());

    with_qb_state(&qb, |state| {
        state.order_by = Some((field.clone(), dir.clone()));
    })
}

fn orm_qb_limit(args: &[Value]) -> Value {
    let qb = args.first().cloned().unwrap_or_else(Value::null);
    let n = args.get(1).and_then(|v| v.as_number()).unwrap_or(0.0) as i64;
    with_qb_state(&qb, |state| {
        state.limit = Some(n);
    })
}

fn orm_qb_offset(args: &[Value]) -> Value {
    let qb = args.first().cloned().unwrap_or_else(Value::null);
    let n = args.get(1).and_then(|v| v.as_number()).unwrap_or(0.0) as i64;
    with_qb_state(&qb, |state| {
        state.offset = Some(n);
    })
}

fn orm_qb_with(args: &[Value]) -> Value {
    let qb = args.first().cloned().unwrap_or_else(Value::null);
    let relation = args
        .get(1)
        .and_then(|v| v.as_str_val())
        .map(|s| s.to_string())
        .unwrap_or_default();

    with_qb_state(&qb, |state| {
        if !state.with_relations.contains(&relation) {
            state.with_relations.push(relation.clone());
        }
    })
}

/// Set a per-call-site collection TTL override in milliseconds (§5.9). Accepts a
/// duration (converted from nanos) or a plain number of ms.
fn orm_qb_ttl(args: &[Value]) -> Value {
    let qb = args.first().cloned().unwrap_or_else(Value::null);
    let ttl_ms = args.get(1).and_then(|v| {
        v.as_duration_nanos()
            .map(|ns| (ns / 1_000_000).max(0) as u64)
            .or_else(|| v.as_number().map(|n| n.max(0.0) as u64))
    });
    with_qb_state(&qb, |state| {
        state.ttl_ms = ttl_ms;
    })
}

// ── QueryBuilder terminal operations ──────────────────────────

#[allow(clippy::type_complexity)]
fn read_qb_state(
    qb: &Value,
) -> Result<
    (
        String,
        Vec<Condition>,
        Option<(String, String)>,
        Option<i64>,
        Option<i64>,
        Vec<String>,
        Option<u64>,
    ),
    String,
> {
    let res = qb
        .as_resource()
        .ok_or("ORM qb: expected QueryBuilder resource")?;
    let guard = res.handle.lock().unwrap();
    let any = guard
        .as_ref()
        .ok_or("ORM qb: QueryBuilder handle is empty")?;
    let state = any
        .downcast_ref::<QueryBuilderState>()
        .ok_or("ORM qb: resource is not a QueryBuilder")?;
    Ok((
        state.model_name.clone(),
        state.conditions.clone(),
        state.order_by.clone(),
        state.limit,
        state.offset,
        state.with_relations.clone(),
        state.ttl_ms,
    ))
}

/// Eagerly load requested relations and inject them as fields on each struct.
///
/// - `HasMany` : inject a `[RelatedStruct]` list field (child.fk = parent.pk)
/// - `HasOne`  : inject a single `RelatedStruct | null` field  (same lookup, take first)
/// - `BelongsTo`: inject a single `RelatedStruct | null` field (parent.fk → related.pk)
async fn load_relations(
    structs: &[Value],
    model_name: &str,
    with_relations: &[String],
) -> Result<(), String> {
    use crate::orm::OrmRelationKind;

    if with_relations.is_empty() || structs.is_empty() {
        return Ok(());
    }

    let meta =
        orm::get_model(model_name).ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;

    for rel_name in with_relations {
        let rel = meta
            .relations
            .iter()
            .find(|r| r.field == *rel_name)
            .ok_or_else(|| format!("ORM: model '{}' has no relation '{}'", model_name, rel_name))?;

        let related_meta = orm::get_model(&rel.target)
            .ok_or_else(|| format!("ORM: unknown related model '{}'", rel.target))?;

        // TODO: this naive N+1 approach can be optimized with fewer queries for HasMany by batching the child.fk IN (parent.pk, ...) lookups. For now we expect users to specify only a few relations and/or small collections.
        for struct_val in structs {
            let related = match &rel.kind {
                OrmRelationKind::HasMany | OrmRelationKind::HasOne => {
                    // parent.pk → child.fk
                    let pk_val = {
                        let inst = struct_val
                            .as_struct_instance()
                            .ok_or("ORM load_relations: expected struct instance")?;
                        let fields = inst.fields.lock().unwrap();
                        fields
                            .get(&(Arc::from(meta.primary_key.as_str()) as RcStr))
                            .cloned()
                            .unwrap_or_else(Value::null)
                    };

                    let (sql_str, params) =
                        sql::build_select_where_fk(&related_meta, &rel.fk, &pk_val);
                    let rows = orm_all(&sql_str, &params).await?;

                    match &rel.kind {
                        OrmRelationKind::HasMany => rows_to_structs(&rel.target, &rows),
                        _ => {
                            // HasOne: take first row
                            rows.as_list()
                                .and_then(|list| list.first().cloned())
                                .map(|row| row_to_struct(&rel.target, &row))
                                .unwrap_or_else(Value::null)
                        }
                    }
                }
                OrmRelationKind::BelongsTo => {
                    // parent.fk → related.pk
                    let fk_val = {
                        let inst = struct_val
                            .as_struct_instance()
                            .ok_or("ORM load_relations: expected struct instance")?;
                        let fields = inst.fields.lock().unwrap();
                        fields
                            .get(&(Arc::from(rel.fk.as_str()) as RcStr))
                            .cloned()
                            .unwrap_or_else(Value::null)
                    };

                    let (sql_str, params) = sql::build_find(&related_meta, &fk_val);
                    let row = orm_get(&sql_str, &params).await?;
                    if row.is_null() {
                        Value::null()
                    } else {
                        row_to_struct(&rel.target, &row)
                    }
                }
            };

            // Inject as a named field on the struct instance
            let inst = struct_val
                .as_struct_instance()
                .ok_or("ORM load_relations: expected struct instance")?;
            inst.fields
                .lock()
                .unwrap()
                .insert(Arc::from(rel_name.as_str()), related);
        }
    }

    Ok(())
}

/// Try to satisfy a query entirely from cache: a live collection id-list whose
/// every row is still present as a node. Returns `None` (forcing a recompute)
/// if the collection is absent/stale or any node is missing.
async fn try_collection_hit(
    meta: &orm::OrmModelMeta,
    model_name: &str,
    coll_hash: u64,
    with_relations: &[String],
) -> Result<Option<Value>, String> {
    let Some(ids) = orm::cache::get_collection(meta, model_name, coll_hash) else {
        return Ok(None);
    };
    let mut hits: Vec<Value> = Vec::with_capacity(ids.len());
    for id in &ids {
        match orm::cache::get_node(meta, model_name, id) {
            Some(row) => hits.push(row_to_struct(model_name, &row)),
            None => return Ok(None), // a node expired/evicted — recompute
        }
    }
    let structs = Value::list(hits);
    if !with_relations.is_empty()
        && let Some(list) = structs.as_list()
    {
        let items: Vec<Value> = list.clone();
        drop(list);
        load_relations(&items, model_name, with_relations).await?;
    }
    Ok(Some(structs))
}

async fn orm_qb_fetch(args: &[Value]) -> Result<Value, String> {
    let qb = args
        .first()
        .ok_or("__orm_qb_fetch: expected QueryBuilder")?;
    let (model_name, conditions, order_by, limit, offset, with_relations, ttl_ms) =
        read_qb_state(qb)?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;

    // The collection key discriminator for this query shape (cache only).
    let coll_hash = meta
        .cache
        .as_ref()
        .map(|_| orm::cache::hash_query(&conditions, &order_by, limit, offset, &with_relations));

    // Collection fast path.
    if let Some(h) = coll_hash
        && let Some(structs) = try_collection_hit(&meta, &model_name, h, &with_relations).await?
    {
        ryo_metrics::record_rcache_hit();
        return Ok(structs);
    }

    // Miss/stale → single-flight the recompute so concurrent misses for the same
    // query collapse into one database pass (§7.3). Hold the guard across it.
    let _flight = match coll_hash {
        Some(h) => {
            let key = orm::cache::collection_flight_key(&meta, &model_name, h);
            let guard = orm::flight::acquire(&key).await;
            // Re-check: a peer flight may have populated while we waited.
            if let Some(structs) =
                try_collection_hit(&meta, &model_name, h, &with_relations).await?
            {
                ryo_metrics::record_rcache_hit();
                return Ok(structs);
            }
            ryo_metrics::record_rcache_recompute();
            Some(guard)
        }
        None => None,
    };

    // Recompute from the database.
    let (sql_str, params) = sql::build_select(&meta, &conditions, order_by.as_ref(), limit, offset);
    let rows = orm_all(&sql_str, &params).await?;

    // Populate the node cache and the collection id-list (§5.5, §5.9). The id-list
    // depends only on the root model's data (no joins yet), so its gen_set is the
    // root model alone.
    if let Some(h) = coll_hash
        && let Some(rows_list) = rows.as_list()
    {
        let mut ids: Vec<Value> = Vec::with_capacity(rows_list.len());
        for row in rows_list.iter() {
            let pk = row
                .as_map()
                .and_then(|m| m.get(meta.primary_key.as_str()).cloned());
            if let Some(pk) = pk {
                orm::cache::put_node(&meta, &model_name, &pk, row);
                ids.push(pk);
            }
        }
        drop(rows_list);
        orm::cache::put_collection(&meta, &model_name, h, ids, &[], ttl_ms);
    }

    let structs = rows_to_structs(&model_name, &rows);

    // Eager-load relations requested via .with_("relation")
    if !with_relations.is_empty()
        && let Some(list) = structs.as_list()
    {
        let items: Vec<Value> = list.clone();
        drop(list);
        load_relations(&items, &model_name, &with_relations).await?;
    }

    Ok(structs)
}

async fn orm_qb_cursor(args: &[Value]) -> Result<Value, String> {
    let qb = args
        .first()
        .ok_or("__orm_qb_cursor: expected QueryBuilder")?;
    let (model_name, conditions, order_by, limit, offset, with_relations, _ttl) =
        read_qb_state(qb)?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;
    let (sql_str, params) = sql::build_select(&meta, &conditions, order_by.as_ref(), limit, offset);

    let rows = orm_all(&sql_str, &params).await?;
    let structs = rows_to_structs(&model_name, &rows);

    // Eager-load relations requested via .with_("relation")
    if !with_relations.is_empty()
        && let Some(list) = structs.as_list()
    {
        let items: Vec<Value> = list.clone();
        drop(list);
        load_relations(&items, &model_name, &with_relations).await?;
    }

    Ok(Value::lazy_stream(ryo_value::value::LazyStreamDef {
        source: structs,
        ops: vec![],
    }))
}

async fn orm_qb_first(args: &[Value]) -> Result<Value, String> {
    let qb = args
        .first()
        .ok_or("__orm_qb_first: expected QueryBuilder")?;
    let (model_name, conditions, order_by, _, _, with_relations, _ttl) = read_qb_state(qb)?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;
    let (sql_str, params) = sql::build_select(&meta, &conditions, order_by.as_ref(), Some(1), None);

    let row = orm_get(&sql_str, &params).await?;
    if row.is_null() {
        return Ok(Value::null());
    }
    let result = row_to_struct(&model_name, &row);

    // Eager-load relations requested via .with_("relation")
    if !with_relations.is_empty() {
        load_relations(std::slice::from_ref(&result), &model_name, &with_relations).await?;
    }

    Ok(result)
}

async fn orm_qb_count(args: &[Value]) -> Result<Value, String> {
    let qb = args
        .first()
        .ok_or("__orm_qb_count: expected QueryBuilder")?;
    let (model_name, conditions, ..) = read_qb_state(qb)?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;
    let (sql_str, params) = sql::build_count(&meta, &conditions);

    let row = orm_get(&sql_str, &params).await?;
    let count = row
        .as_map()
        .and_then(|m| m.get("count").cloned())
        .and_then(|v| v.as_number())
        .unwrap_or(0.0);
    Ok(Value::number(count))
}

async fn orm_qb_exists(args: &[Value]) -> Result<Value, String> {
    let count = orm_qb_count(args).await?;
    Ok(Value::bool_(count.as_number().unwrap_or(0.0) > 0.0))
}

async fn orm_qb_update(args: &[Value]) -> Result<Value, String> {
    let qb = args
        .first()
        .ok_or("__orm_qb_update: expected QueryBuilder")?;
    let update_map = args
        .get(1)
        .cloned()
        .ok_or("__orm_qb_update: expected update map")?;

    let (model_name, conditions, ..) = read_qb_state(qb)?;
    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;

    // Collect field data while holding the guard, then drop before any await.
    let field_pairs_owned: Vec<(String, Value)> = {
        let map = update_map
            .as_map()
            .ok_or("__orm_qb_update: second arg must be a map")?;
        map.iter()
            .map(|(k, v)| (map_key_to_string(k), v.clone()))
            .collect()
    };

    let field_pairs: Vec<(&str, &Value)> = field_pairs_owned
        .iter()
        .map(|(k, v)| (k.as_str(), v))
        .collect();

    let (sql_str, params) = sql::build_update_where(&meta, &field_pairs, &conditions);
    orm_run(&sql_str, &params).await?;
    // Bulk write: invalidate the whole model so collections recompute and stale
    // nodes are dropped (§9.4); skipped under `track off`.
    if meta.tracking_enabled() {
        orm::cache::invalidate_model(&model_name);
        ryo_metrics::record_rcache_invalidation();
    }
    Ok(Value::null())
}

async fn orm_qb_delete(args: &[Value]) -> Result<Value, String> {
    let qb = args
        .first()
        .ok_or("__orm_qb_delete: expected QueryBuilder")?;
    let (model_name, conditions, ..) = read_qb_state(qb)?;

    let meta = orm::get_model(&model_name)
        .ok_or_else(|| format!("ORM: unknown model '{}'", model_name))?;
    let (sql_str, params) = sql::build_delete_where(&meta, &conditions);
    orm_run(&sql_str, &params).await?;
    if meta.tracking_enabled() {
        orm::cache::invalidate_model(&model_name);
        ryo_metrics::record_rcache_invalidation();
    }
    Ok(Value::null())
}
