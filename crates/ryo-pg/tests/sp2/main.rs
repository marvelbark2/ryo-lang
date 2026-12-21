//! Spike SP-2 (plan ch. 20.2) and the live tests of the contract.
//!
//! Every test here needs PostgreSQL and lives under `needs_database::`. They
//! are `#[ignore]`d, so the ordinary test run (the gate's `test` job) needs
//! no database and lists them as ignored. Run them with
//!
//! ```text
//! RYO_TEST_DATABASE_URL=postgresql://… cargo test -p ryo-pg --test sp2 -- --ignored --nocapture
//! ```
//!
//! A test run without `RYO_TEST_DATABASE_URL` fails at once; it never skips
//! quietly. Each test creates the tables it uses under a name of its own and
//! drops them at the end, so the database only needs to exist and let the
//! role create tables and types. Lines starting `SP-2 |` are the evidence
//! the crate documentation cites; the assertions next to them are what makes
//! that evidence reproducible.

mod net;
mod wire;

/// Every test that needs PostgreSQL, under one path so that a CI job can
/// select them, or skip them, with the filter `needs_database::`.
mod needs_database {
    mod cases;
    mod live;
    mod spike;
}

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};

use ryo_pg::api::{Params, Statement, TypeOid};

/// The database the tests use.
pub fn config() -> tokio_postgres::Config {
    let url = std::env::var("RYO_TEST_DATABASE_URL").expect(
        "RYO_TEST_DATABASE_URL is not set: this test needs PostgreSQL (see the module documentation of tests/sp2)",
    );
    url.parse()
        .expect("RYO_TEST_DATABASE_URL is not a PostgreSQL connection URL")
}

/// A table name of this process's own.
pub fn unique(prefix: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    format!(
        "{prefix}_{}_{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    )
}

/// A statement, shared.
pub fn stmt(text: &str, types: &[TypeOid]) -> Arc<Statement> {
    Arc::new(Statement::new(text, types).unwrap())
}

/// Parameters of `bigint` values.
pub fn int8(values: &[i64]) -> Params {
    let mut params = Params::new();
    for v in values {
        params.push(TypeOid::INT8, Some(&v.to_be_bytes()));
    }
    params
}

/// A `bigint` from its binary form.
pub fn read_int8(bytes: Option<&[u8]>) -> i64 {
    i64::from_be_bytes(bytes.expect("not NULL").try_into().expect("8 bytes"))
}
