//! What the live tests of T-PG-04 share: `error_live`, `describe_live`,
//! `cancel_live` and `notify_live`.

use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use ryo_pg::api::{Deadline, Failure, Flight, Params, Statement};
use ryo_pg::conn::{Address, Conn, Connector, Settings, Tls};

/// The settings the tests connect with, as in `tests/conn_live`: a URL with a
/// TCP host and no `sslmode` gets `sslmode=disable`.
pub fn settings() -> Settings {
    let url = std::env::var("RYO_TEST_DATABASE_URL").expect(
        "RYO_TEST_DATABASE_URL is not set: this test needs PostgreSQL (see the module documentation of tests/conn_live)",
    );
    let parse = |url: &str| -> Settings {
        url.parse()
            .unwrap_or_else(|error| panic!("RYO_TEST_DATABASE_URL: {error}"))
    };
    let settings = parse(&url);
    if url.contains("sslmode=") || matches!(settings.address(), Address::Socket { .. }) {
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

/// Adds a statement without parameters.
pub fn add(flight: &mut Flight, sql: &str) {
    let statement = Arc::new(Statement::new(sql, []).unwrap());
    flight.execute(&statement, &Params::new()).unwrap();
}

/// A flight of statements without parameters.
pub fn flight(statements: &[&str]) -> Flight {
    let mut flight = Flight::new();
    statements.iter().for_each(|sql| add(&mut flight, sql));
    flight
}

/// Runs each statement by itself; all must succeed.
pub async fn run(conn: &mut Conn, statements: &[&str]) {
    for sql in statements {
        let reply = conn.run(&flight(&[sql])).await;
        if let Some(failure) = reply.failure() {
            panic!("{sql}: {failure:?}");
        }
    }
}

/// The one value of a query, as text. `None` for `NULL`.
pub async fn value(conn: &mut Conn, sql: &str) -> Option<String> {
    let reply = conn.run(&flight(&[&format!("SELECT ({sql})::text")])).await;
    let results = reply
        .into_result()
        .unwrap_or_else(|failure| panic!("{sql}: {failure:?}"));
    let row = results[0].rows().row(0).unwrap();
    row.get(0)
        .map(|value| String::from_utf8(value.to_vec()).unwrap())
}

/// The failure of a flight that must fail.
pub async fn failure(conn: &mut Conn, flight: &Flight) -> Failure {
    let reply = conn.run(flight).await;
    reply.into_result().expect_err("the flight must fail")
}

/// A schema of one test's own. Its connections find their tables there.
pub struct Place {
    pub schema: String,
}

impl Place {
    pub async fn new(prefix: &str) -> Place {
        let schema = unique(prefix);
        run(&mut open().await, &[&format!("CREATE SCHEMA {schema}")]).await;
        Place { schema }
    }

    pub async fn open(&self) -> Conn {
        let mut conn = open().await;
        run(&mut conn, &[&format!("SET search_path = {}", self.schema)]).await;
        conn
    }

    /// Removes it. No connection may have a transaction open in it.
    pub async fn clear(self) {
        let sql = format!("DROP SCHEMA {} CASCADE", self.schema);
        run(&mut open().await, &[&sql]).await;
    }
}

/// Waits until `sql`, a condition, holds.
pub async fn until(conn: &mut Conn, sql: &str) {
    let end = Instant::now() + Duration::from_secs(20);
    while value(conn, sql).await.as_deref() != Some("true") {
        assert!(Instant::now() < end, "it never came true: {sql}");
        tokio::time::sleep(Duration::from_millis(2)).await;
    }
}

/// The server process of a connection.
pub fn process(conn: &Conn) -> i32 {
    conn.backend_key().unwrap().process_id()
}

/// The major version of the server.
pub async fn version(conn: &mut Conn) -> u32 {
    let number = value(conn, "current_setting('server_version_num')").await;
    number.unwrap().parse::<u32>().unwrap() / 10_000
}
