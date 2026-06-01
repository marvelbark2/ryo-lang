//! End-to-end test of the relational cache wired through the real ORM dispatch
//! (`orm_builtins::call`) against an on-disk SQLite database.
//!
//! Proves the two properties that matter for the wiring (the engine logic itself
//! is unit-tested in `orm::cache`):
//!   1. reads are served from the cache (a row mutated behind the ORM's back is
//!      still returned from cache until something invalidates it), and
//!   2. ORM writes keep the cache coherent (a `save()` refreshes the node and a
//!      generation bump recomputes cached collections).

use std::sync::Arc;

use ryo_db::orm::{self, OrmCacheConfig, OrmModelMeta, OrmWriteStrategy};
use ryo_db::{orm_builtins, sqlite};
use ryo_value::value::{GcCell, RyoMap, StructInstance, Value};

async fn exec(db: &Value, sql: &str, params: Vec<Value>) {
    let stmt = sqlite::call("__sqlite_prepare", &[db.clone(), Value::str(sql)])
        .await
        .unwrap()
        .unwrap();
    sqlite::call("__sqlite_run", &[stmt, Value::list(params)])
        .await
        .unwrap()
        .unwrap();
}

fn make_order(id: Value, name: &str) -> Value {
    let mut fields = RyoMap::with_capacity(2);
    fields.insert_new(Arc::<str>::from("id"), id);
    fields.insert_new(Arc::<str>::from("name"), Value::str(name));
    Value::struct_instance(StructInstance {
        type_name: "Order".into(),
        fields: GcCell::new(fields.into()),
    })
}

fn field_str(v: &Value, field: &str) -> Option<String> {
    let inst = v.as_struct_instance()?;
    let guard = inst.fields.lock().unwrap();
    guard
        .get(field)
        .and_then(|x| x.as_str_val().map(|s| s.to_string()))
}

async fn find(id: f64) -> Value {
    orm_builtins::call("__orm_find", &[Value::str("Order"), Value::number(id)])
        .await
        .unwrap()
        .unwrap()
}

async fn fetch_all() -> Vec<Value> {
    let qb = orm_builtins::call("__orm_query", &[Value::str("Order")])
        .await
        .unwrap()
        .unwrap();
    let res = orm_builtins::call("__orm_qb_fetch", &[qb])
        .await
        .unwrap()
        .unwrap();
    res.as_list().map(|l| l.iter().cloned().collect()).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn relational_cache_is_consulted_and_kept_coherent() {
    // ── Setup: temp-file SQLite (single pooled connection) + a cached model ──
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let path = tmp.path().to_str().unwrap().to_string();

    let db = sqlite::call("__sqlite_open", &[Value::str(&path), Value::number(1.0)])
        .await
        .unwrap()
        .unwrap();
    orm::set_connection(db.clone());

    exec(
        &db,
        "CREATE TABLE orders (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT)",
        vec![],
    )
    .await;

    orm::register_model(
        "Order",
        OrmModelMeta {
            table: "orders".to_string(),
            primary_key: "id".to_string(),
            auto_increment_pk: true,
            fields: vec!["id".to_string(), "name".to_string()],
            relations: vec![],
            cache: Some(OrmCacheConfig {
                ttl_ms: None,
                write: OrmWriteStrategy::Refresh,
                schema_fp: 7,
                track: ryo_db::orm::OrmTrack::Auto,
            }),
            version_field: None,
        },
    );

    // ── Insert via the ORM (id=1, name="alice") ──
    let inst = make_order(Value::null(), "alice");
    orm_builtins::call("__orm_save", &[Value::str("Order"), inst])
        .await
        .unwrap()
        .unwrap();

    // First find populates the node cache.
    assert_eq!(field_str(&find(1.0).await, "name").as_deref(), Some("alice"));

    // ── Proof #1: reads come from the cache ──
    // Mutate the row directly in SQL, bypassing the ORM so the cache is NOT
    // invalidated. A cache-backed read must still return the old value.
    exec(&db, "UPDATE orders SET name = 'bob' WHERE id = 1", vec![]).await;
    assert_eq!(
        field_str(&find(1.0).await, "name").as_deref(),
        Some("alice"),
        "read should be served from cache, not the mutated DB row"
    );

    // ── Proof #2a: an ORM write refreshes the node (coherence) ──
    let upd = make_order(Value::number(1.0), "carol");
    orm_builtins::call("__orm_save", &[Value::str("Order"), upd])
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        field_str(&find(1.0).await, "name").as_deref(),
        Some("carol"),
        "save() should refresh the cached node"
    );

    // ── Proof #2b: a generation bump recomputes cached collections ──
    assert_eq!(fetch_all().await.len(), 1, "one row cached as a collection");

    let inst2 = make_order(Value::null(), "dave");
    orm_builtins::call("__orm_save", &[Value::str("Order"), inst2])
        .await
        .unwrap()
        .unwrap();

    assert_eq!(
        fetch_all().await.len(),
        2,
        "collection must recompute after the insert bumped the generation"
    );
}
