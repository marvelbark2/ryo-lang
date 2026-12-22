//! Opening: what the session is, and what a server refuses.

use std::sync::Arc;

use ryo_pg::api::{ErrorKind, Params, Statement, TxStatus, TypeOid};
use ryo_pg::conn::{
    Address, ConnectError, Connector, MIN_SERVER_VERSION, Peer, Plan, Plans, Settings,
    StatementName, Tls,
};

use crate::{add, connector, one, open, query, settings, soon, text};

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_session_has_what_the_rules_rely_on() {
    let mut conn = open().await;
    assert_eq!(conn.status(), TxStatus::Idle);
    conn.check_session().unwrap();
    // The server's own word for each, not only what it reported.
    for (name, expected) in [
        ("client_encoding", "UTF8"),
        ("server_encoding", "UTF8"),
        ("TimeZone", "UTC"),
        ("integer_datetimes", "on"),
        ("standard_conforming_strings", "on"),
    ] {
        let sql = format!("SELECT current_setting('{name}')");
        assert_eq!(text(&mut conn, &sql).await, expected, "{name}");
    }
    // §17.8(6): a day begins at midnight in UTC, on every connection.
    let day = "SELECT ('2024-06-30T23:30:00Z'::timestamptz)::date::text";
    assert_eq!(text(&mut conn, day).await, "2024-06-30");

    let settings = settings();
    let encrypted =
        matches!(settings.address(), Address::Tcp { .. }) && settings.tls() == Tls::Verified;
    assert_eq!(conn.is_tls(), encrypted);
    let ssl = "SELECT ssl::text FROM pg_stat_ssl WHERE pid = pg_backend_pid()";
    assert_eq!(text(&mut conn, ssl).await, encrypted.to_string());
    let matching = match settings.address() {
        Address::Tcp { .. } => matches!(conn.peer(), Peer::Tcp(_)),
        Address::Socket { .. } => matches!(conn.peer(), Peer::Socket(_)),
    };
    assert!(matching, "{:?}", conn.peer());

    let process = text(&mut conn, "SELECT pg_backend_pid()::text").await;
    assert_eq!(
        conn.backend_key().unwrap().process_id().to_string(),
        process
    );
    let version = text(&mut conn, "SHOW server_version").await;
    assert_eq!(conn.server_version(), Some(&*version));
    let name = "SELECT current_setting('application_name')";
    let named = settings.application_name().unwrap_or_default();
    assert_eq!(text(&mut conn, name).await, named);
    assert_eq!(
        text(&mut conn, "SELECT session_user::text").await,
        connector().user()
    );
    conn.close().await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_statement_that_changes_the_session_is_noticed() {
    let mut conn = open().await;
    query(&mut conn, "SET TimeZone = 'Europe/Paris'", &Params::new()).await;
    let changed = conn.check_session().unwrap_err();
    assert_eq!(
        (changed.name(), changed.found()),
        ("TimeZone", Some("Europe/Paris"))
    );
    query(&mut conn, "RESET TimeZone", &Params::new()).await;
    conn.check_session().unwrap();
    query(&mut conn, "SET client_encoding = 'LATIN1'", &Params::new()).await;
    assert_eq!(conn.check_session().unwrap_err().name(), "client_encoding");
}

/// What a holder can leave in a session without `check_session` seeing it,
/// and what T-PG-03 can clear it with.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn discard_all_clears_what_the_check_does_not_see() {
    struct Named;
    impl Plans for Named {
        fn plan(&mut self, _: &Arc<Statement>) -> Plan {
            Plan::prepare(StatementName(0))
        }
    }
    const LEFT: &str = "SELECT concat_ws(' ', \
         current_setting('search_path') = 'pg_catalog', \
         current_setting('statement_timeout'), \
         current_setting('default_transaction_isolation') = 'serializable', \
         (SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND pid = pg_backend_pid()), \
         (SELECT count(*) FROM pg_class WHERE relnamespace = pg_my_temp_schema()), \
         (SELECT count(*) FROM pg_listening_channels()), \
         (SELECT count(*) FROM pg_prepared_statements WHERE name <> ''))";
    let mut conn = open().await;
    let clean = text(&mut conn, LEFT).await;
    for sql in [
        "SET search_path = pg_catalog",
        "SET statement_timeout = '7min'",
        "SET default_transaction_isolation = 'serializable'",
        "SELECT pg_advisory_lock(pg_backend_pid())",
        "CREATE TEMP TABLE left_behind (n bigint)",
        "LISTEN left_behind",
    ] {
        query(&mut conn, sql, &Params::new()).await;
        conn.check_session().unwrap();
    }
    let flight = one("SELECT 1", &Params::new());
    let mut pending = conn.send(&flight, &mut Named);
    assert!(conn.reply(&mut pending).await.is_ok());
    assert_eq!(text(&mut conn, LEFT).await, "t 7min t 1 1 1 1");
    query(&mut conn, "SET TimeZone = 'Europe/Paris'", &Params::new()).await;

    // Behind another step it is refused, and nothing is cleared.
    let mut second = one("SELECT 1", &Params::new());
    add(&mut second, "DISCARD ALL", &Params::new());
    let reply = conn.run(&second).await;
    let failure = reply.failure().unwrap();
    assert_eq!(failure.step(), 1);
    assert_eq!(failure.error().code().unwrap().as_str(), "25001");
    assert_eq!(text(&mut conn, LEFT).await, "t 7min t 1 1 1 1");

    query(&mut conn, "DISCARD ALL", &Params::new()).await;
    assert_eq!(text(&mut conn, LEFT).await, clean);
    // The settings of the startup message are those a session goes back to.
    conn.check_session().unwrap();
    assert_eq!(text(&mut conn, "SHOW TimeZone").await, "UTC");
}

/// §17.9(2). The servers of the tests are what the rule asks for.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn the_server_is_inspected() {
    let mut conn = open().await;
    let info = conn.inspect_server().await.unwrap();
    assert_eq!(info.missing(), []);
    let version = text(&mut conn, "SHOW server_version_num").await;
    assert_eq!(info.version().to_string(), version);
    assert!(info.version() >= MIN_SERVER_VERSION);
    let icu =
        "SELECT pg_collation_actual_version(oid) FROM pg_collation WHERE collname = 'und-x-icu'";
    assert_eq!(info.icu(), Some(&*text(&mut conn, icu).await));
    assert_eq!(conn.status(), TxStatus::Idle);
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn an_unknown_database_is_a_refusal() {
    let url = std::env::var("RYO_TEST_DATABASE_URL").unwrap();
    let (before, query) = url.split_once('?').unwrap_or((&url, ""));
    let end = before.rfind('/').unwrap();
    let url = format!("{}/ryo_no_such_database?{query}", &before[..end]);
    let settings: Settings = crate::settings_of(url.trim_end_matches('?'));
    let refused = Connector::new(settings)
        .unwrap()
        .connect(soon())
        .await
        .unwrap_err();
    let ConnectError::Refused(error) = refused else {
        panic!("{refused:?}")
    };
    assert_eq!(error.code().unwrap().as_str(), "3D000");
}

/// The error an application meets when the session is ended from outside
/// while nobody waits.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_session_ended_from_outside_is_never_written_to() {
    let (mut conn, mut other) = (open().await, open().await);
    let mut params = Params::new();
    let process = conn.backend_key().unwrap().process_id();
    params.push(TypeOid::INT4, Some(&process.to_be_bytes()));
    query(&mut other, "SELECT pg_terminate_backend($1)", &params).await;
    let gone = "SELECT count(*)::text FROM pg_stat_activity WHERE pid = $1";
    while query(&mut other, gone, &params)
        .await
        .row(0)
        .unwrap()
        .get(0)
        != Some(b"0")
    {
        tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    }
    // The process has left the list and is about to close its socket.
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    let reply = conn.run(&one("SELECT 1", &Params::new())).await;
    let failure = reply.failure().unwrap();
    assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
    assert_eq!(failure.error().code().unwrap().as_str(), "57P01");
    assert_eq!((failure.step(), failure.is_in_doubt()), (0, false));
    assert!(conn.is_broken());
}
