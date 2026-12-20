//! End-to-end tests for the consistency features (spec/trees-ryo.md §6.5, §9.2):
//!   1. optimistic concurrency — a versioned update by a stale writer is rejected
//!      with `E-RCACHE-030`, and
//!   2. `track off` — a cached model whose tracking is disabled does not
//!      invalidate on write (coherence is TTL-only), and is excluded from the
//!      change-tracking table index.
//!
//! Both run in one test (single shared connection) to avoid racing on the global
//! ORM connection inside this binary.

use std::sync::Arc;

use ryo_db::orm::{self, OrmCacheConfig, OrmModelMeta, OrmTrack, OrmWriteStrategy};
use ryo_db::{orm_builtins, sqlite};
use ryo_value::value::{GcCell, RyoMap, StructInstance, Value};

async fn exec(db: &Value, sql: &str) {
    let stmt = sqlite::call("__sqlite_prepare", &[db.clone(), Value::str(sql)])
        .await
        .unwrap()
        .unwrap();
    sqlite::call("__sqlite_run", &[stmt, Value::list(vec![])])
        .await
        .unwrap()
        .unwrap();
}

fn inst(type_name: &str, pairs: &[(&str, Value)]) -> Value {
    let mut fields = RyoMap::with_capacity(pairs.len());
    for (k, v) in pairs {
        fields.insert_new(Arc::<str>::from(*k), v.clone());
    }
    Value::struct_instance(StructInstance {
        type_name: type_name.into(),
        fields: GcCell::new(fields.into()),
    })
}

async fn save(model: &str, instance: Value) -> Result<Value, String> {
    orm_builtins::call("__orm_save", &[Value::str(model), instance])
        .await
        .unwrap()
}

async fn find(model: &str, id: f64) -> Value {
    orm_builtins::call("__orm_find", &[Value::str(model), Value::number(id)])
        .await
        .unwrap()
        .unwrap()
}

fn name_of(v: &Value) -> Option<String> {
    let inst = v.as_struct_instance()?;
    let g = inst.fields.lock().unwrap();
    g.get("name").and_then(|x| x.as_str_val().map(str::to_string))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn optimistic_concurrency_and_track_off() {
    let tmp = tempfile::NamedTempFile::new().unwrap();
    let path = tmp.path().to_str().unwrap().to_string();
    let db = sqlite::call("__sqlite_open", &[Value::str(&path), Value::number(1.0)])
        .await
        .unwrap()
        .unwrap();
    orm::set_connection(db.clone());

    exec(
        &db,
        "CREATE TABLE widgets (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, version INTEGER)",
    )
    .await;
    exec(
        &db,
        "CREATE TABLE refdata (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT)",
    )
    .await;

    orm::register_model(
        "Widget",
        OrmModelMeta {
            table: "widgets".into(),
            primary_key: "id".into(),
            auto_increment_pk: true,
            fields: vec!["id".into(), "name".into(), "version".into()],
            relations: vec![],
            cache: Some(OrmCacheConfig {
                ttl_ms: None,
                write: OrmWriteStrategy::Refresh,
                schema_fp: 1,
                track: OrmTrack::Auto,
            }),
            version_field: Some("version".into()),
        },
    );
    orm::register_model(
        "RefData",
        OrmModelMeta {
            table: "refdata".into(),
            primary_key: "id".into(),
            auto_increment_pk: true,
            fields: vec!["id".into(), "name".into()],
            relations: vec![],
            cache: Some(OrmCacheConfig {
                ttl_ms: None,
                write: OrmWriteStrategy::Refresh,
                schema_fp: 2,
                track: OrmTrack::Off,
            }),
            version_field: None,
        },
    );

    // ── Optimistic concurrency (§6.5) ──
    // Insert id=1 at version 0.
    save(
        "Widget",
        inst(
            "Widget",
            &[
                ("id", Value::null()),
                ("name", Value::str("v0")),
                ("version", Value::number(0.0)),
            ],
        ),
    )
    .await
    .unwrap();

    // Two readers both hold version 0.
    let writer_a = inst(
        "Widget",
        &[
            ("id", Value::number(1.0)),
            ("name", Value::str("from-a")),
            ("version", Value::number(0.0)),
        ],
    );
    let writer_b = inst(
        "Widget",
        &[
            ("id", Value::number(1.0)),
            ("name", Value::str("from-b")),
            ("version", Value::number(0.0)),
        ],
    );

    // A wins and advances the row to version 1.
    save("Widget", writer_a).await.unwrap();
    // B is now stale → its versioned update matches no row → E-RCACHE-030.
    let err = save("Widget", writer_b).await.unwrap_err();
    assert!(
        err.contains("E-RCACHE-030"),
        "stale write should be rejected, got: {err}"
    );
    // The DB still holds A's write.
    assert_eq!(name_of(&find("Widget", 1.0).await).as_deref(), Some("from-a"));

    // ── track off (§9.2) ──
    // RefData's table must not be in the change-tracking index.
    assert_eq!(orm::model_for_table("refdata"), None);

    save(
        "RefData",
        inst(
            "RefData",
            &[("id", Value::null()), ("name", Value::str("alice"))],
        ),
    )
    .await
    .unwrap();
    assert_eq!(name_of(&find("RefData", 1.0).await).as_deref(), Some("alice")); // cached

    // An ORM update normally refreshes the node; under `track off` it must not,
    // so the cached value persists (coherence is TTL-only).
    save(
        "RefData",
        inst(
            "RefData",
            &[("id", Value::number(1.0)), ("name", Value::str("bob"))],
        ),
    )
    .await
    .unwrap();
    assert_eq!(
        name_of(&find("RefData", 1.0).await).as_deref(),
        Some("alice"),
        "track off must not invalidate the cached node on write"
    );
}
