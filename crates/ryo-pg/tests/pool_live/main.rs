//! The pool, its leases and the shared lane against a real server.
//!
//! Every test needs PostgreSQL and lives under `needs_database::`, ignored
//! unless it is asked for:
//!
//! ```text
//! RYO_TEST_DATABASE_URL=postgresql://… cargo test -p ryo-pg --test pool_live -- --ignored
//! ```
//!
//! Without the variable a test fails. The URL is read as `tests/conn_live`
//! reads it: for a TCP host without `sslmode` the tests add
//! `sslmode=disable`. An `application_name` in it is replaced: the tests know
//! their pools by their names.
//!
//! The servers of CI allow 100 connections and the tests run side by side, so
//! the pools are small.

/// Everything that needs a server, for the filter `needs_database::`.
mod needs_database {
    mod chaos;
    mod crossing;
    mod ends;
    mod load;
    mod lost;
    mod schema;
    mod states;
}

use std::future::Future;
use std::num::NonZeroU32;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use ryo_pg::api::{
    Access, Begin, Database, Deadline, Flight, FlightReply, Isolation, Lease, Params, Rows,
    SingleStatement, Statement, TypeOid,
};
use ryo_pg::conn::{Address, Conn, Connector, Settings};
use ryo_pg::pool::{Limits, Pool, PoolLease, WorkerDb};

pub const READ_COMMITTED: Begin = Begin::new(Isolation::ReadCommitted, Access::ReadWrite);

/// The database, for sessions that carry `name`.
pub fn connector(name: &str) -> Connector {
    let url = std::env::var("RYO_TEST_DATABASE_URL").expect(
        "RYO_TEST_DATABASE_URL is not set: this test needs PostgreSQL (see the module documentation of tests/pool_live)",
    );
    let settings = |url: &str| -> Settings {
        url.parse()
            .unwrap_or_else(|error| panic!("RYO_TEST_DATABASE_URL: {error}"))
    };
    let tcp = matches!(settings(&url).address(), Address::Tcp { .. });
    // The name in the URL, if there is one, gives way to this one.
    let (base, parameters) = url.split_once('?').unwrap_or((&url, ""));
    let others = parameters
        .split('&')
        .filter(|parameter| !parameter.is_empty() && !parameter.starts_with("application_name="));
    let mut parameters: Vec<&str> = others.collect();
    let name = format!("application_name={name}");
    parameters.push(&name);
    if tcp && !url.contains("sslmode=") {
        parameters.push("sslmode=disable");
    }
    let url = format!("{base}?{}", parameters.join("&"));
    Connector::new(settings(&url)).unwrap()
}

/// A connection beside every pool, to look at the server and to end
/// sessions.
#[derive(Debug)]
pub struct Admin(Conn);

impl Admin {
    pub async fn new() -> Admin {
        let connector = connector("ryo_pool_admin");
        Admin(connector.connect(soon()).await.unwrap())
    }

    pub async fn number(&mut self, text: &str) -> i64 {
        let reply = self.0.run(&flight(&[text])).await;
        assert!(reply.is_ok(), "{text}: {:?}", reply.failure());
        int8s(&reply)[0]
    }

    /// Runs a statement without a result.
    pub async fn run(&mut self, text: &str) {
        let reply = self.0.run(&flight(&[text])).await;
        assert!(reply.is_ok(), "{text}: {:?}", reply.failure());
    }

    /// How many sessions carry this name.
    pub async fn sessions(&mut self, name: &str) -> i64 {
        let text = "SELECT count(*) FROM pg_stat_activity WHERE application_name = ";
        self.number(&format!("{text}'{name}'")).await
    }

    /// Ends a server process, and waits until it is gone.
    pub async fn terminate(&mut self, pid: i64) {
        let text = format!("SELECT pg_terminate_backend({pid}::int4)::int4::int8");
        assert_eq!(self.number(&text).await, 1);
        let text = format!("SELECT count(*) FROM pg_stat_activity WHERE pid = {pid}");
        while self.number(&text).await != 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// Waits until a statement with this in its text waits for a lock, or
    /// sleeps.
    pub async fn until_waiting(&mut self, name: &str, event: &str) {
        let text = format!(
            "SELECT count(*) FROM pg_stat_activity WHERE application_name = '{name}' \
             AND state = 'active' AND (wait_event_type = '{event}' OR wait_event = '{event}')"
        );
        while self.number(&text).await == 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }
}

pub fn pool_of(size: u32, limits: Limits) -> Pool {
    named_pool(&unique("ryo_pool"), size, limits)
}

pub fn named_pool(name: &str, size: u32, limits: Limits) -> Pool {
    Pool::new(connector(name), NonZeroU32::new(size).unwrap(), limits)
}

/// Runs a test's part on a worker: in a `LocalSet` of its own.
pub async fn on_worker<F: Future>(work: F) -> F::Output {
    tokio::task::LocalSet::new().run_until(work).await
}

/// Ends the pool and checks that nothing of it is left.
pub async fn done(pool: Pool) {
    pool.close(soon()).await;
    let stats = pool.stats();
    assert_eq!((stats.open, stats.opening, stats.waiting), (0, 0, 0));
    assert_eq!(stats.overtakings, 0);
}

pub fn soon() -> Deadline {
    in_ms(30_000)
}

pub fn in_ms(ms: u64) -> Deadline {
    Deadline::after(Instant::now(), Duration::from_millis(ms))
}

/// Waits until it is so; the time bounds a hang and measures nothing.
pub async fn until(what: &str, mut reached: impl FnMut() -> bool) {
    let limit = Instant::now() + Duration::from_secs(30);
    while !reached() {
        assert!(Instant::now() < limit, "waited in vain: {what}");
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// A name of this process's own.
pub fn unique(prefix: &str) -> String {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let number = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}_{}_{number}", std::process::id())
}

/// A statement whose parameters are `bigint`s, with their values.
pub fn bigints(text: &str, values: &[i64]) -> (Arc<Statement>, Params) {
    let mut params = Params::new();
    for value in values {
        params.push(TypeOid::INT8, Some(&value.to_be_bytes()));
    }
    let types = vec![TypeOid::INT8; values.len()];
    (Arc::new(Statement::new(text, types).unwrap()), params)
}

pub fn single(text: &str, values: &[i64]) -> SingleStatement {
    let (statement, params) = bigints(text, values);
    SingleStatement::new(&statement, &params).unwrap()
}

/// Adds a statement without parameters.
pub fn add(flight: &mut Flight, text: &str) {
    let (statement, params) = bigints(text, &[]);
    flight.execute(&statement, &params).unwrap();
}

/// A flight of statements without parameters.
pub fn flight(texts: &[&str]) -> Flight {
    let mut flight = Flight::new();
    texts.iter().for_each(|text| add(&mut flight, text));
    flight
}

/// `BEGIN` and statements without parameters.
pub fn begin(texts: &[&str]) -> Flight {
    let mut flight = Flight::new();
    flight.begin(READ_COMMITTED).unwrap();
    texts.iter().for_each(|text| add(&mut flight, text));
    flight
}

pub fn commit() -> Flight {
    let mut flight = Flight::new();
    flight.commit().unwrap();
    flight
}

/// Sends a flight that must succeed.
pub async fn send(lease: &mut PoolLease, flight: &Flight) -> FlightReply {
    let reply = lease.send(flight, soon()).await;
    assert!(reply.is_ok(), "{flight:?}: {:?}", reply.failure());
    reply
}

/// Runs one shared statement that must succeed.
pub async fn shared(db: &WorkerDb, text: &str) -> Rows {
    let result = db.run_shared(&single(text, &[]), soon()).await;
    result
        .unwrap_or_else(|failure| panic!("{text}: {failure:?}"))
        .into_rows()
}

/// The one `bigint` of a shared statement.
pub async fn number(db: &WorkerDb, text: &str) -> i64 {
    int8(&shared(db, text).await)
}

pub fn int8(rows: &Rows) -> i64 {
    let value = rows.row(0).and_then(|row| row.get(0)).expect("a value");
    i64::from_be_bytes(value.try_into().expect("a bigint"))
}

/// The first value of each result, as `bigint`s.
pub fn int8s(reply: &FlightReply) -> Vec<i64> {
    let results = reply.results().iter();
    results.map(|result| int8(result.rows())).collect()
}

/// The server process of a lease's connection.
pub async fn pid(lease: &mut PoolLease) -> i64 {
    let reply = send(lease, &flight(&["SELECT pg_backend_pid()::int8"])).await;
    int8s(&reply)[0]
}
