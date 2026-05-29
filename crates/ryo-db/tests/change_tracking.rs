//! Change tracking (spec/trees-ryo.md §9): a raw / bulk SQL write against a
//! table that backs a cached model must invalidate that model wholesale, so
//! writes issued outside the ORM stay coherent.
//!
//! This exercises the ryo-db half — the table→model reverse lookup and
//! `invalidate_for_sql` — which the runtime's raw-`execute` dispatch calls after
//! a committed write. A separate test binary gives this its own global ORM
//! registry and memory cache, isolated from the other integration test.

use std::collections::HashMap;
use std::sync::Arc;

use ryo_db::orm::{self, OrmCacheConfig, OrmModelMeta, OrmWriteStrategy};
use ryo_value::value::Value;

fn cached_meta() -> OrmModelMeta {
    OrmModelMeta {
        table: "invoices".to_string(),
        primary_key: "id".to_string(),
        auto_increment_pk: true,
        fields: vec!["id".to_string(), "status".to_string()],
        relations: vec![],
        cache: Some(OrmCacheConfig {
            ttl_ms: None,
            write: OrmWriteStrategy::Refresh,
            schema_fp: 11,
            track: ryo_db::orm::OrmTrack::Auto,
        }),
        version_field: None,
    }
}

fn row(id: f64, status: &str) -> Value {
    let mut m: HashMap<Arc<str>, Value> = HashMap::new();
    m.insert(Arc::<str>::from("id"), Value::number(id));
    m.insert(Arc::<str>::from("status"), Value::str(status));
    Value::map(m)
}

#[test]
fn raw_write_invalidates_only_the_backing_model() {
    orm::register_model("Invoice", cached_meta());
    let meta = orm::get_model("Invoice").unwrap();
    let pk = Value::number(1.0);
    let h = orm::cache::hash_query(&[], &None, None, None, &[]);

    let seed = || {
        orm::cache::put_node(&meta, "Invoice", &pk, &row(1.0, "pending"));
        orm::cache::put_collection(&meta, "Invoice", h, vec![pk.clone()], &[], None);
    };

    // ── A write to the backing table invalidates node + collection ──
    seed();
    assert!(orm::cache::get_node(&meta, "Invoice", &pk).is_some());
    orm::cache::invalidate_for_sql("UPDATE invoices SET status = 'paid' WHERE id = 1");
    assert!(
        orm::cache::get_node(&meta, "Invoice", &pk).is_none(),
        "raw UPDATE must drop the cached node"
    );
    assert!(
        orm::cache::get_collection(&meta, "Invoice", h).is_none(),
        "raw UPDATE must drop cached collections"
    );

    // ── A write to an unrelated table is a no-op ──
    seed();
    orm::cache::invalidate_for_sql("DELETE FROM audit_log WHERE id = 9");
    assert!(
        orm::cache::get_node(&meta, "Invoice", &pk).is_some(),
        "an unrelated table's write must not touch this model"
    );

    // ── A read (SELECT) is a no-op ──
    orm::cache::invalidate_for_sql("SELECT * FROM invoices WHERE id = 1");
    assert!(
        orm::cache::get_node(&meta, "Invoice", &pk).is_some(),
        "a SELECT must never invalidate"
    );

    // ── Case-insensitive / quoted / bulk forms all hit ──
    orm::cache::invalidate_for_sql("delete from \"invoices\" where status = 'void'");
    assert!(
        orm::cache::get_node(&meta, "Invoice", &pk).is_none(),
        "bulk DELETE (quoted, lower-case) must invalidate"
    );
}
