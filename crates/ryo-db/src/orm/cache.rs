//! Relational cache engine (see `spec/trees-ryo.md`).
//!
//! A normalized node + collection cache layered over the ORM and backed by the
//! in-process memory cache (`ryo_storage::memory_cache`). Entries are:
//!
//! - **Nodes**: one cached row, keyed by `(model, schema_fp, pk)`, holding all
//!   scalar columns and (when present) a `version` used as a populate guard.
//! - **Generations**: a per-model integer bumped on every committed write;
//!   collection entries are stale when it advances (no reverse index, §7.4).
//! - **Collections**: an ordered id-list for a query, keyed by the query shape,
//!   stamped with the generation it was built at.
//!
//! Within the `memory` driver the version guard and generation check run under
//! the cache's lock per call; the get-then-set used by `put_node` has a small
//! non-atomic window that a driver-level CAS would close (tracked for redis).

use std::collections::HashMap;
use std::hash::{Hash, Hasher};
use std::sync::Arc;

use ryo_storage::memory_cache as mc;
use ryo_value::value::Value;

use super::{Condition, OrmModelMeta};

/// Backing `config cache` service name for a model's relational-cache entries.
///
/// Each model gets its own namespace (`__ryo_rcache:<Model>`) so that an opaque
/// external write — a bulk `UPDATE` or raw `db.execute(...)` we cannot map to
/// specific primary keys — can be invalidated wholesale in O(1) by clearing the
/// namespace (`invalidate_model`, §9.4) without touching other models.
fn service(model: &str) -> String {
    let mut s = String::with_capacity(13 + model.len());
    s.push_str("__ryo_rcache:");
    s.push_str(model);
    s
}

// ── Key construction ──────────────────────────────────────────

fn pk_to_string(pk: &Value) -> String {
    pk.as_str_val()
        .map(str::to_owned)
        .unwrap_or_else(|| pk.stringify())
}

fn node_key_str(model: &str, fp: u32, pk: &Value) -> String {
    format!("n:{model}@{fp}:{}", pk_to_string(pk))
}

fn node_key(model: &str, fp: u32, pk: &Value) -> Value {
    Value::str(node_key_str(model, fp, pk))
}

fn gen_key(model: &str) -> Value {
    Value::str(format!("gen:{model}"))
}

fn collection_key_str(model: &str, fp: u32, args_hash: u64) -> String {
    format!("c:{model}@{fp}:{args_hash:x}")
}

fn collection_key(model: &str, fp: u32, args_hash: u64) -> Value {
    Value::str(collection_key_str(model, fp, args_hash))
}

/// Stable string key for single-flighting a node population (§7.3).
pub fn node_flight_key(meta: &OrmModelMeta, model: &str, pk: &Value) -> String {
    node_key_str(model, schema_fp(meta), pk)
}

/// Stable string key for single-flighting a collection population (§7.3).
pub fn collection_flight_key(meta: &OrmModelMeta, model: &str, args_hash: u64) -> String {
    collection_key_str(model, schema_fp(meta), args_hash)
}

fn schema_fp(meta: &OrmModelMeta) -> u32 {
    meta.cache.as_ref().map(|c| c.schema_fp).unwrap_or(0)
}

// ── Generations ───────────────────────────────────────────────

/// Current generation of a model (0 if never written).
pub fn current_generation(model: &str) -> f64 {
    let v = mc::get(&service(model), &gen_key(model));
    v.as_number().unwrap_or(0.0)
}

/// Bump a model's generation, invalidating all its cached collections (§7.4).
pub fn bump_generation(model: &str) {
    #[cfg(feature = "profiling")]
    let _pt = crate::profiling::CacheCallTimer::new("bump", model);
    mc::increment(&service(model), &gen_key(model), 1.0);
    #[cfg(feature = "profiling")]
    _pt.emit(crate::profiling::CacheStatus::Bump);
}

/// Invalidate a model's entire cache: drop every node, collection, and its
/// generation counter in one O(1) namespace clear. This is the conservative
/// response to an opaque external write (bulk/raw SQL — §9.4) that we cannot map
/// to specific primary keys; the next read repopulates lazily via fall-through.
/// Clearing only ever drops cache entries, so it can never serve data the
/// database has not committed (safe under rollback — §9.3).
pub fn invalidate_model(model: &str) {
    #[cfg(feature = "profiling")]
    let _pt = crate::profiling::CacheCallTimer::new("invalidate", model);
    mc::clear(&service(model));
    #[cfg(feature = "profiling")]
    _pt.emit(crate::profiling::CacheStatus::Clear);
}

// ── Nodes ─────────────────────────────────────────────────────

/// Read a cached node's row map, or `None` on miss/expiry.
pub fn get_node(meta: &OrmModelMeta, model: &str, pk: &Value) -> Option<Value> {
    #[cfg(feature = "profiling")]
    let _pt = crate::profiling::CacheCallTimer::new("node_get", model);
    let v = mc::get(&service(model), &node_key(model, schema_fp(meta), pk));
    let out = if v.is_null() { None } else { Some(v) };
    #[cfg(feature = "profiling")]
    _pt.emit(if out.is_some() {
        crate::profiling::CacheStatus::Hit
    } else {
        crate::profiling::CacheStatus::Miss
    });
    out
}

/// Version of a node row (the `version` column), if the model declares one.
fn row_version(meta: &OrmModelMeta, row: &Value) -> Option<f64> {
    let field = meta.version_field.as_ref()?;
    row.as_map()
        .and_then(|m| m.get(field.as_str()).and_then(|v| v.as_number()))
}

/// Store a node row. Version-guarded: when the model has a `version` column,
/// an incoming row strictly older than the cached one is dropped, so a slow
/// reader's populate cannot overwrite a fresher value (§7.2).
pub fn put_node(meta: &OrmModelMeta, model: &str, pk: &Value, row: &Value) {
    #[cfg(feature = "profiling")]
    let _pt = crate::profiling::CacheCallTimer::new("node_put", model);
    let fp = schema_fp(meta);
    let key = node_key(model, fp, pk);
    let svc = service(model);

    if meta.version_field.is_some() {
        let existing = mc::get(&svc, &key);
        if !existing.is_null()
            && let (Some(incoming), Some(current)) =
                (row_version(meta, row), row_version(meta, &existing))
            && incoming < current
        {
            // Stale incoming: emit so the version-guard skip is visible in
            // profiling traces too. Treated as Evict (a logical drop).
            #[cfg(feature = "profiling")]
            _pt.emit(crate::profiling::CacheStatus::Evict);
            return; // keep the newer cached version
        }
    }

    let ttl = meta.cache.as_ref().and_then(|c| c.ttl_ms);
    mc::set(&svc, &key, row.clone(), ttl);
    #[cfg(feature = "profiling")]
    _pt.emit(crate::profiling::CacheStatus::Store);
}

/// Remove a node from the cache.
pub fn evict_node(meta: &OrmModelMeta, model: &str, pk: &Value) {
    #[cfg(feature = "profiling")]
    let _pt = crate::profiling::CacheCallTimer::new("node_evict", model);
    mc::del(&service(model), &node_key(model, schema_fp(meta), pk));
    #[cfg(feature = "profiling")]
    _pt.emit(crate::profiling::CacheStatus::Evict);
}

// ── Collections ───────────────────────────────────────────────

/// Hash a query shape into a stable collection-key discriminator.
pub fn hash_query(
    conditions: &[Condition],
    order_by: &Option<(String, String)>,
    limit: Option<i64>,
    offset: Option<i64>,
    with_relations: &[String],
) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for c in conditions {
        c.field.hash(&mut h);
        c.op.hash(&mut h);
        c.value.stringify().hash(&mut h);
    }
    if let Some((field, dir)) = order_by {
        field.hash(&mut h);
        dir.hash(&mut h);
    }
    limit.hash(&mut h);
    offset.hash(&mut h);
    for r in with_relations {
        r.hash(&mut h);
    }
    h.finish()
}

/// Read a cached collection's id-list. Returns `None` if absent or stale —
/// stale meaning *any* struct the query touched has advanced its generation
/// since the entry was built. The generations are compared on read, not baked
/// into the key, so a bump never orphans entries (§5.9, §7.4).
pub fn get_collection(meta: &OrmModelMeta, model: &str, args_hash: u64) -> Option<Vec<Value>> {
    #[cfg(feature = "profiling")]
    let _pt = crate::profiling::CacheCallTimer::new("col_get", model);
    let out = (|| -> Option<Vec<Value>> {
        let v = mc::get(&service(model), &collection_key(model, schema_fp(meta), args_hash));
        if v.is_null() {
            return None;
        }
        let map = v.as_map()?;
        // Every struct in the recorded `gen_set` must still be at that generation.
        let pairs: Vec<(String, f64)> = {
            let gens = map.get("gens").and_then(|g| g.as_map())?;
            gens.iter()
                .map(|(m, g)| {
                    (
                        m.as_str_val().unwrap_or_default().to_string(),
                        g.as_number().unwrap_or(-1.0),
                    )
                })
                .collect()
        };
        let ids = map.get("ids")?;
        let list: Vec<Value> = ids.as_list()?.iter().cloned().collect();
        drop(map);
        for (m, want) in pairs {
            if current_generation(&m) != want {
                return None; // a touched struct advanced — stale
            }
        }
        Some(list)
    })();
    #[cfg(feature = "profiling")]
    _pt.emit(if out.is_some() {
        crate::profiling::CacheStatus::Hit
    } else {
        crate::profiling::CacheStatus::Miss
    });
    out
}

/// Store a collection's ordered id-list, stamped with the current generation of
/// every struct it touched (its `gen_set` — §5.9). `touched` lists related
/// structs whose data the query's predicate/sort crosses (the root model is
/// always included); the entry invalidates when any of them advances.
/// `ttl_override` (a call-site field `ttl:`) wins over the model TTL (§4.6).
pub fn put_collection(
    meta: &OrmModelMeta,
    model: &str,
    args_hash: u64,
    ids: Vec<Value>,
    touched: &[String],
    ttl_override: Option<u64>,
) {
    #[cfg(feature = "profiling")]
    let _pt = crate::profiling::CacheCallTimer::new("col_put", model);
    let mut gens: HashMap<Arc<str>, Value> = HashMap::new();
    gens.insert(Arc::from(model), Value::number(current_generation(model)));
    for t in touched {
        gens.entry(Arc::from(t.as_str()))
            .or_insert_with(|| Value::number(current_generation(t)));
    }

    let mut m: HashMap<Arc<str>, Value> = HashMap::new();
    m.insert(Arc::<str>::from("ids"), Value::list(ids));
    m.insert(Arc::<str>::from("gens"), Value::map(gens));
    let ttl = ttl_override.or_else(|| meta.cache.as_ref().and_then(|c| c.ttl_ms));
    mc::set(
        &service(model),
        &collection_key(model, schema_fp(meta), args_hash),
        Value::map(m),
        ttl,
    );
    #[cfg(feature = "profiling")]
    _pt.emit(crate::profiling::CacheStatus::Store);
}

// ── Change tracking for raw / bulk writes (§9) ────────────────

/// Normalize a raw table token from SQL into a bare table name: strip a trailing
/// column list (`orders(a,b)` → `orders`), surrounding quotes/brackets, and any
/// schema qualifier (`main.orders` → `orders`).
fn clean_table_token(tok: &str) -> String {
    let tok = tok.split('(').next().unwrap_or(tok);
    let trim = |c: char| matches!(c, '"' | '`' | '[' | ']' | '\'');
    let tok = tok.trim_matches(trim);
    let last = tok.rsplit('.').next().unwrap_or(tok);
    last.trim_matches(trim).to_string()
}

/// Best-effort: extract the target table of a single write statement
/// (`INSERT`/`REPLACE`/`UPDATE`/`DELETE`), or `None` for reads and anything we
/// don't recognize. Lower-cased for case-insensitive model matching. This is the
/// in-process change detector (§9.2 `hook`); it does not parse multi-statement
/// scripts or quoted identifiers containing spaces.
pub fn write_target_table(sql: &str) -> Option<String> {
    let mut tokens = sql.split_whitespace();
    let kw = tokens.next()?.to_ascii_uppercase();
    let table = match kw.as_str() {
        // INSERT [OR ...] INTO <table> / REPLACE INTO <table>
        "INSERT" | "REPLACE" => {
            tokens
                .by_ref()
                .find(|t| t.eq_ignore_ascii_case("into"))?; // skip to INTO
            tokens.next()?
        }
        // UPDATE [OR ...] <table> SET ...
        "UPDATE" => {
            let t = tokens.next()?;
            // tolerate `UPDATE OR REPLACE <table>`
            if t.eq_ignore_ascii_case("or") {
                tokens.next()?; // the conflict action
                tokens.next()?
            } else {
                t
            }
        }
        // DELETE FROM <table>
        "DELETE" => {
            tokens
                .by_ref()
                .find(|t| t.eq_ignore_ascii_case("from"))?; // skip to FROM
            tokens.next()?
        }
        _ => return None,
    };
    Some(clean_table_token(table).to_ascii_lowercase())
}

/// Inspect a raw SQL statement; if it is a write against a table backing a
/// cached model, invalidate that model wholesale (§9). Reads and writes to
/// untracked tables are no-ops.
pub fn invalidate_for_sql(sql: &str) {
    if let Some(table) = write_target_table(sql)
        && let Some(model) = super::model_for_table(&table)
    {
        invalidate_model(&model);
        ryo_metrics::record_rcache_invalidation();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orm::{OrmCacheConfig, OrmWriteStrategy};

    fn meta(model_fields: &[&str], versioned: bool) -> OrmModelMeta {
        OrmModelMeta {
            table: "t".into(),
            primary_key: "id".into(),
            auto_increment_pk: true,
            fields: model_fields.iter().map(|s| s.to_string()).collect(),
            relations: vec![],
            cache: Some(OrmCacheConfig {
                ttl_ms: None,
                write: OrmWriteStrategy::Refresh,
                schema_fp: 1,
                track: crate::orm::OrmTrack::Auto,
            }),
            version_field: versioned.then(|| "version".to_string()),
        }
    }

    fn row(id: f64, name: &str, version: Option<f64>) -> Value {
        let mut m: HashMap<Arc<str>, Value> = HashMap::new();
        m.insert(Arc::<str>::from("id"), Value::number(id));
        m.insert(Arc::<str>::from("name"), Value::str(name));
        if let Some(v) = version {
            m.insert(Arc::<str>::from("version"), Value::number(v));
        }
        Value::map(m)
    }

    #[test]
    fn node_put_get_evict() {
        let m = meta(&["id", "name"], false);
        let model = "NodePutGet";
        let pk = Value::number(1.0);

        assert!(get_node(&m, model, &pk).is_none());

        put_node(&m, model, &pk, &row(1.0, "alice", None));
        let got = get_node(&m, model, &pk).expect("cached");
        assert_eq!(
            got.as_map().unwrap().get("name").unwrap().as_str_val(),
            Some("alice")
        );

        evict_node(&m, model, &pk);
        assert!(get_node(&m, model, &pk).is_none());
    }

    #[test]
    fn version_guard_keeps_newer() {
        let m = meta(&["id", "name", "version"], true);
        let model = "VersionGuard";
        let pk = Value::number(1.0);

        put_node(&m, model, &pk, &row(1.0, "v2", Some(2.0)));
        // A stale populate carrying an older version must not overwrite v2.
        put_node(&m, model, &pk, &row(1.0, "v1", Some(1.0)));

        let got = get_node(&m, model, &pk).expect("cached");
        assert_eq!(
            got.as_map().unwrap().get("name").unwrap().as_str_val(),
            Some("v2")
        );

        // A newer version wins.
        put_node(&m, model, &pk, &row(1.0, "v3", Some(3.0)));
        let got = get_node(&m, model, &pk).expect("cached");
        assert_eq!(
            got.as_map().unwrap().get("name").unwrap().as_str_val(),
            Some("v3")
        );
    }

    #[test]
    fn generation_invalidates_collection() {
        let m = meta(&["id", "name"], false);
        let model = "GenCollection";
        let h = hash_query(&[], &None, None, None, &[]);

        put_collection(&m, model, h, vec![Value::number(1.0), Value::number(2.0)], &[], None);
        let ids = get_collection(&m, model, h).expect("cached collection");
        assert_eq!(ids.len(), 2);

        // A committed write bumps the generation → the collection is now stale.
        bump_generation(model);
        assert!(get_collection(&m, model, h).is_none());
    }

    #[test]
    fn cross_struct_gen_set_invalidates() {
        let m = meta(&["id", "name"], false);
        let model = "GenSetRoot";
        let h = hash_query(&[], &None, None, None, &[]);

        // The collection touched a related struct, so its gen_set records both.
        put_collection(
            &m,
            model,
            h,
            vec![Value::number(1.0)],
            &["GenSetRel".to_string()],
            None,
        );
        assert!(get_collection(&m, model, h).is_some());

        // Advancing the *related* struct's generation invalidates the entry
        // even though the root model never changed (§5.6, §5.9).
        bump_generation("GenSetRel");
        assert!(
            get_collection(&m, model, h).is_none(),
            "a touched struct's bump must invalidate the cross-struct collection"
        );
    }

    #[test]
    fn invalidate_model_clears_everything() {
        let m = meta(&["id", "name"], false);
        let model = "InvalidateAll";
        let pk = Value::number(1.0);
        let h = hash_query(&[], &None, None, None, &[]);

        put_node(&m, model, &pk, &row(1.0, "alice", None));
        put_collection(&m, model, h, vec![pk.clone()], &[], None);
        bump_generation(model);
        assert!(get_node(&m, model, &pk).is_some());

        invalidate_model(model);

        assert!(get_node(&m, model, &pk).is_none());
        assert!(get_collection(&m, model, h).is_none());
        assert_eq!(current_generation(model), 0.0, "generation resets on clear");
    }

    #[test]
    fn write_target_table_parses_each_op() {
        let cases = [
            ("INSERT INTO orders (a, b) VALUES (1, 2)", Some("orders")),
            ("insert  into   orders values(1)", Some("orders")),
            ("INSERT OR REPLACE INTO orders VALUES (1)", Some("orders")),
            ("REPLACE INTO orders VALUES (1)", Some("orders")),
            ("UPDATE orders SET status = 'x' WHERE id = 1", Some("orders")),
            ("UPDATE OR IGNORE orders SET x = 1", Some("orders")),
            ("DELETE FROM orders WHERE id = 1", Some("orders")),
            ("delete from \"orders\" where id = 1", Some("orders")),
            ("UPDATE main.orders SET x = 1", Some("orders")),
            ("INSERT INTO orders(a,b) VALUES (1,2)", Some("orders")),
            ("SELECT * FROM orders", None),
            ("CREATE TABLE orders (id INTEGER)", None),
            ("", None),
        ];
        for (sql, want) in cases {
            assert_eq!(
                write_target_table(sql).as_deref(),
                want,
                "parsing `{sql}`"
            );
        }
    }
}
