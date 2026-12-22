//! Connections and codecs against a real server.
//!
//! Every test needs PostgreSQL and lives under `needs_database::`, ignored
//! unless it is asked for:
//!
//! ```text
//! RYO_TEST_DATABASE_URL=postgresql://… cargo test -p ryo-pg --test conn_live -- --ignored
//! ```
//!
//! Without the variable a test fails. The URL is this crate's own form
//! ([`Settings`]). When it names a TCP host and no `sslmode`, the tests add
//! `sslmode=disable`, because the servers of CI have no TLS; to run them
//! over TLS, name `sslmode=require` and the `sslrootcert`.
//!
//! `RYO_TEST_DECIMALS` sets how many decimals make the round trip (200,000
//! without it).

/// Everything that needs a server, for the filter `needs_database::`.
mod needs_database {
    mod decimals;
    mod flights;
    mod opening;
    mod types;
}

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use ryo_pg::api::{Deadline, Flight, FlightReply, Params, Rows, Statement, TypeOid};
use ryo_pg::conn::{Address, Conn, Connector, Settings, Tls};

/// The settings the tests connect with.
pub fn settings() -> Settings {
    let url = std::env::var("RYO_TEST_DATABASE_URL").expect(
        "RYO_TEST_DATABASE_URL is not set: this test needs PostgreSQL (see the module documentation of tests/conn_live)",
    );
    settings_of(&url)
}

fn settings_of(url: &str) -> Settings {
    let parse = |url: &str| -> Settings {
        url.parse()
            .unwrap_or_else(|error| panic!("RYO_TEST_DATABASE_URL: {error}"))
    };
    let settings = parse(url);
    let chosen = url.contains("sslmode=");
    if chosen || matches!(settings.address(), Address::Socket { .. }) {
        return settings;
    }
    let joint = if url.contains('?') { '&' } else { '?' };
    let settings = parse(&format!("{url}{joint}sslmode=disable"));
    assert_eq!(settings.tls(), Tls::Disabled);
    settings
}

pub fn connector() -> Connector {
    Connector::new(settings()).unwrap()
}

pub fn soon() -> Deadline {
    Deadline::after(Instant::now(), Duration::from_secs(20))
}

pub async fn open() -> Conn {
    connector().connect(soon()).await.unwrap()
}

/// A name of this process's own.
pub fn unique(prefix: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{}_{number}", std::process::id())
}

/// A flight of one statement; its parameter types are those of `params`.
pub fn one(sql: &str, params: &Params) -> Flight {
    let mut flight = Flight::new();
    add(&mut flight, sql, params);
    flight
}

pub fn add(flight: &mut Flight, sql: &str, params: &Params) {
    let types: Vec<TypeOid> = params.iter().map(|param| param.ty).collect();
    let statement = Arc::new(Statement::new(sql, types).unwrap());
    flight.execute(&statement, params).unwrap();
}

/// Runs one statement that must succeed.
pub async fn query(conn: &mut Conn, sql: &str, params: &Params) -> Rows {
    let reply: FlightReply = conn.run(&one(sql, params)).await;
    let mut results = reply
        .into_result()
        .unwrap_or_else(|failure| panic!("{sql}: {failure:?}"));
    results.remove(0).into_rows()
}

/// The one text of a statement without parameters.
pub async fn text(conn: &mut Conn, sql: &str) -> String {
    let rows = query(conn, sql, &Params::new()).await;
    let value = rows.row(0).unwrap().get(0).unwrap();
    String::from_utf8(value.to_vec()).unwrap()
}
