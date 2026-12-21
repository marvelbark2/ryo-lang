//! SP-2: build the client on `tokio-postgres`, or on `postgres-protocol`
//! beneath it with a connection loop of our own? The three questions of
//! plan ch. 20.2, asked of both, with the writes counted on the socket.

use std::time::Instant;

use postgres_protocol::message::frontend;
use ryo_pg::api::*;
use tokio_postgres::NoTls;
use tokio_postgres::types::Type;

use crate::net::{self, Counted, Log};
use crate::wire::{Msg, Wire, encode_flight};
use crate::{config, int8, read_int8, stmt, unique};

const SERIALIZABLE: Begin = Begin::new(Isolation::Serializable, Access::ReadWrite);

async fn wire() -> Wire {
    Wire::connect(&config()).await.unwrap()
}

/// A connection with a fresh table `t (id bigserial primary key, v bigint unique)`.
async fn with_table(prefix: &str) -> (Wire, String) {
    let mut w = wire().await;
    let t = unique(prefix);
    w.simple(&format!(
        "CREATE TABLE {t} (id bigserial PRIMARY KEY, v bigint UNIQUE)"
    ))
    .await
    .unwrap();
    w.log.clear();
    (w, t)
}

async fn drop_table(w: &mut Wire, t: &str) {
    w.simple(&format!("DROP TABLE IF EXISTS {t}"))
        .await
        .unwrap();
}

/// `SELECT count(*)` of `t`, on a connection of its own (so it sees only
/// committed rows).
async fn committed_rows(t: &str) -> i64 {
    let mut w = wire().await;
    let mut f = Flight::new();
    f.execute(
        &stmt(&format!("SELECT count(*) FROM {t}"), &[]),
        &Params::new(),
    )
    .unwrap();
    let reply = w.flight(&f).await;
    read_int8(reply.results()[0].rows().row(0).unwrap().get(0))
}

fn evidence(what: &str, log: &Log) {
    let (written, read) = log.bytes();
    eprintln!(
        "SP-2 | {what}: {} write(s) of {written} bytes, {} round trip(s), messages per write {:?}, {read} bytes read",
        log.writes(),
        log.bursts(),
        log.write_tags()
    );
}

async fn tokio_postgres(log: &Log) -> tokio_postgres::Client {
    let config = config();
    let stream = net::open(&config).await.unwrap();
    let (client, connection) = config
        .connect_raw(Counted::new(stream, log.clone()), NoTls)
        .await
        .unwrap();
    tokio::spawn(async move {
        let _ = connection.await;
    });
    log.clear();
    client
}

// ── postgres-protocol: our own connection loop ─────────────────────────────

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn protocol_begin_statement_and_sync_go_as_one_write() {
    let (mut w, t) = with_table("sp2_one").await;
    let insert = stmt(
        &format!("INSERT INTO {t} (v) VALUES ($1) RETURNING id"),
        &[TypeOid::INT8],
    );

    let mut f = Flight::new();
    f.begin(SERIALIZABLE).unwrap();
    f.execute(&insert, &int8(&[1])).unwrap();
    let reply = w.flight(&f).await;
    evidence("protocol, BEGIN + INSERT + Sync", &w.log);
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(reply.status(), TxStatus::InTransaction);
    assert_eq!(reply.results()[0].rows().len(), 1);
    assert_eq!((w.log.writes(), w.log.bursts()), (1, 1));
    assert_eq!(w.log.write_tags(), ["PBEPBDES"]);

    // A whole transaction, with its commit, is one flight too.
    w.log.clear();
    let mut f = Flight::new();
    f.begin(SERIALIZABLE).unwrap();
    f.execute(&insert, &int8(&[2])).unwrap();
    f.execute(&insert, &int8(&[3])).unwrap();
    f.commit().unwrap();
    let mut rollback = Flight::new();
    rollback.rollback().unwrap();
    assert!(w.flight(&rollback).await.is_ok()); // ends the first transaction
    w.log.clear();
    let reply = w.flight(&f).await;
    evidence("protocol, BEGIN + 2 INSERT + COMMIT + Sync", &w.log);
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(reply.status(), TxStatus::Idle);
    assert_eq!((w.log.writes(), w.log.bursts()), (1, 1));
    assert_eq!(committed_rows(&t).await, 2);
    drop_table(&mut w, &t).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn protocol_describes_a_statement_without_running_it() {
    let (mut w, t) = with_table("sp2_describe").await;
    let text = format!("INSERT INTO {t} (v) VALUES ($1) RETURNING id");
    frontend::parse("", &text, [0u32], &mut w.wbuf).unwrap();
    frontend::describe(b'S', "", &mut w.wbuf).unwrap();
    frontend::sync(&mut w.wbuf);
    w.flush().await.unwrap();
    let messages = w.until_ready().await.unwrap();
    evidence("protocol, Parse + Describe + Sync", &w.log);
    assert_eq!(w.log.write_tags(), ["PDS"]);
    assert!(
        matches!(&messages[1], Msg::ParamDesc(p) if p == &[TypeOid::INT8]),
        "{messages:?}"
    );
    assert!(
        matches!(&messages[2], Msg::RowDesc(c) if c.len() == 1 && c[0].name() == "id" && c[0].ty() == TypeOid::INT8),
        "{messages:?}"
    );
    assert_eq!(
        committed_rows(&t).await,
        0,
        "describing must not run the INSERT"
    );
    drop_table(&mut w, &t).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn protocol_after_a_failed_step_the_rest_of_the_flight_is_skipped() {
    let (mut w, t) = with_table("sp2_skip").await;
    let insert = stmt(
        &format!("INSERT INTO {t} (v) VALUES ($1)"),
        &[TypeOid::INT8],
    );
    let mut f = Flight::new();
    f.begin(SERIALIZABLE).unwrap();
    f.execute(&insert, &int8(&[1])).unwrap();
    f.execute(&insert, &int8(&[1])).unwrap(); // unique violation
    f.execute(&insert, &int8(&[2])).unwrap();
    f.commit().unwrap();
    encode_flight(&mut w.wbuf, &f);
    w.flush().await.unwrap();
    let messages = w.until_ready().await.unwrap();
    let completes: Vec<&str> = messages
        .iter()
        .filter_map(|m| match m {
            Msg::Complete(tag) => Some(tag.as_str()),
            _ => None,
        })
        .collect();
    let errors: Vec<&DbError> = messages
        .iter()
        .filter_map(|m| match m {
            Msg::Error(e) => Some(e),
            _ => None,
        })
        .collect();
    eprintln!(
        "SP-2 | protocol, failure at step 2 of 5: command tags {completes:?}, {} error(s), then ReadyForQuery {:?}",
        errors.len(),
        messages.last()
    );
    assert_eq!(completes, ["BEGIN", "INSERT 0 1"]);
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].code(), Some(SqlState::UNIQUE_VIOLATION));
    assert!(matches!(messages.last(), Some(Msg::Ready(b'E'))));
    let mut rollback = Flight::new();
    rollback.rollback().unwrap();
    assert_eq!(w.flight(&rollback).await.status(), TxStatus::Idle);
    assert_eq!(committed_rows(&t).await, 0);

    // A failed BEGIN stops the statement after it: nothing runs outside the
    // transaction that was meant to hold it.
    let mut f = Flight::new();
    f.execute(&stmt("BEGIN ISOLATION LEVEL NONSENSE", &[]), &Params::new())
        .unwrap();
    f.execute(&insert, &int8(&[7])).unwrap();
    encode_flight(&mut w.wbuf, &f);
    w.flush().await.unwrap();
    let messages = w.until_ready().await.unwrap();
    assert!(messages.iter().any(|m| matches!(m, Msg::Error(_))));
    assert!(
        !messages.iter().any(|m| matches!(m, Msg::Complete(_))),
        "{messages:?}"
    );
    assert_eq!(committed_rows(&t).await, 0);
    eprintln!(
        "SP-2 | protocol, a failed BEGIN in the same flight: the INSERT after it did not run"
    );
    drop_table(&mut w, &t).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn protocol_a_flight_without_begin_is_one_implicit_transaction() {
    let (mut w, t) = with_table("sp2_implicit").await;
    let insert = stmt(
        &format!("INSERT INTO {t} (v) VALUES ($1)"),
        &[TypeOid::INT8],
    );
    let mut f = Flight::new();
    f.execute(&insert, &int8(&[5])).unwrap();
    f.execute(&insert, &int8(&[5])).unwrap();
    let reply = w.flight(&f).await;
    assert_eq!(reply.failure().map(Failure::step), Some(1));
    assert_eq!(reply.results().len(), 1, "the first INSERT ran");
    assert_eq!(reply.status(), TxStatus::Idle);
    assert_eq!(
        committed_rows(&t).await,
        0,
        "and was rolled back with the flight"
    );
    eprintln!(
        "SP-2 | protocol, two INSERTs and one Sync, the second failing: the first is rolled back too"
    );
    drop_table(&mut w, &t).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn protocol_flights_pipeline_on_one_connection_and_fail_alone() {
    let (mut w, t) = with_table("sp2_pipeline").await;
    let insert = stmt(
        &format!("INSERT INTO {t} (v) VALUES ($1)"),
        &[TypeOid::INT8],
    );
    let flights: Vec<Flight> = [1, 1, 2]
        .iter()
        .map(|v| {
            let mut f = Flight::new();
            f.execute(&insert, &int8(&[*v])).unwrap();
            f
        })
        .collect();
    for f in &flights {
        encode_flight(&mut w.wbuf, f);
    }
    w.flush().await.unwrap();
    let mut replies = Vec::new();
    for f in &flights {
        replies.push(w.read_reply(f).await);
    }
    evidence("protocol, three one-statement flights pipelined", &w.log);
    assert_eq!(w.log.writes(), 1);
    assert!(replies[0].is_ok() && !replies[1].is_ok() && replies[2].is_ok());
    assert_eq!(committed_rows(&t).await, 2);
    drop_table(&mut w, &t).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn commit_of_a_failed_transaction_is_answered_rollback_without_error() {
    let (mut w, t) = with_table("sp2_commit").await;
    w.simple(&format!("INSERT INTO {t} (v) VALUES (1)"))
        .await
        .unwrap();
    w.simple("BEGIN").await.unwrap();
    assert!(
        w.simple(&format!("INSERT INTO {t} (v) VALUES (1)"))
            .await
            .is_err()
    );
    let messages = w.simple("COMMIT").await.unwrap();
    eprintln!("SP-2 | COMMIT of a failed transaction: {messages:?}");
    assert!(matches!(&messages[0], Msg::Complete(tag) if tag == "ROLLBACK"));
    assert!(matches!(messages.last(), Some(Msg::Ready(b'I'))));
    drop_table(&mut w, &t).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn notify_payload_and_channel_limits() {
    let mut w = wire().await;
    let notify =
        |channel: &str, payload: &str| format!("SELECT pg_notify('{channel}', '{payload}')");
    assert!(
        w.simple(&notify("c", &"x".repeat(MAX_NOTIFY_PAYLOAD)))
            .await
            .is_ok()
    );
    let error = w
        .simple(&notify("c", &"x".repeat(MAX_NOTIFY_PAYLOAD + 1)))
        .await
        .unwrap_err();
    eprintln!("SP-2 | NOTIFY payload of 8000 bytes: {error}");
    assert_eq!(error.code(), SqlState::parse("22023"));
    assert!(
        w.simple(&notify(&"c".repeat(MAX_IDENTIFIER_LEN), "p"))
            .await
            .is_ok()
    );
    let error = w
        .simple(&notify(&"c".repeat(MAX_IDENTIFIER_LEN + 1), "p"))
        .await
        .unwrap_err();
    eprintln!("SP-2 | NOTIFY channel of 64 bytes: {error}");
    assert_eq!(error.code(), SqlState::parse("22023"));
    let error = w.simple(&notify("", "p")).await.unwrap_err();
    assert_eq!(error.code(), SqlState::parse("22023"));
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn type_oid_constants_match_the_server() {
    let constants = [
        (TypeOid::BOOL, "boolean"),
        (TypeOid::BYTEA, "bytea"),
        (TypeOid::CHAR, "\"char\""),
        (TypeOid::NAME, "name"),
        (TypeOid::INT8, "bigint"),
        (TypeOid::INT2, "smallint"),
        (TypeOid::INT4, "integer"),
        (TypeOid::TEXT, "text"),
        (TypeOid::OID, "oid"),
        (TypeOid::JSON, "json"),
        (TypeOid::FLOAT4, "real"),
        (TypeOid::FLOAT8, "double precision"),
        (TypeOid::VARCHAR, "character varying"),
        (TypeOid::DATE, "date"),
        (TypeOid::TIMESTAMP, "timestamp without time zone"),
        (TypeOid::TIMESTAMPTZ, "timestamp with time zone"),
        (TypeOid::INTERVAL, "interval"),
        (TypeOid::NUMERIC, "numeric"),
        (TypeOid::VOID, "void"),
        (TypeOid::UUID, "uuid"),
        (TypeOid::JSONB, "jsonb"),
        (TypeOid::BOOL_ARRAY, "boolean[]"),
        (TypeOid::BYTEA_ARRAY, "bytea[]"),
        (TypeOid::INT4_ARRAY, "integer[]"),
        (TypeOid::TEXT_ARRAY, "text[]"),
        (TypeOid::INT8_ARRAY, "bigint[]"),
        (TypeOid::FLOAT8_ARRAY, "double precision[]"),
        (TypeOid::DATE_ARRAY, "date[]"),
        (TypeOid::TIMESTAMPTZ_ARRAY, "timestamp with time zone[]"),
        (TypeOid::NUMERIC_ARRAY, "numeric[]"),
        (TypeOid::UUID_ARRAY, "uuid[]"),
        (TypeOid::JSONB_ARRAY, "jsonb[]"),
    ];
    let mut w = wire().await;
    let lookup = stmt("SELECT format_type($1::oid, NULL)", &[TypeOid::INT8]);
    for (oid, name) in constants {
        let mut f = Flight::new();
        f.execute(&lookup, &int8(&[i64::from(oid.0)])).unwrap();
        let reply = w.flight(&f).await;
        let got = reply.results()[0]
            .rows()
            .row(0)
            .unwrap()
            .get(0)
            .map(|b| String::from_utf8(b.to_vec()).unwrap());
        assert_eq!(got.as_deref(), Some(name), "{oid:?}");
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn the_server_binds_max_params() {
    let mut w = wire().await;
    let types = vec![TypeOid::INT8; MAX_PARAMS];
    let s = stmt(&format!("SELECT $1::int8 + ${MAX_PARAMS}::int8"), &types);
    let values: Vec<i64> = (1..=MAX_PARAMS as i64).collect();
    let mut f = Flight::new();
    f.execute(&s, &int8(&values)).unwrap();
    let reply = w.flight(&f).await;
    assert!(reply.is_ok(), "{reply:?}");
    let sum = read_int8(reply.results()[0].rows().row(0).unwrap().get(0));
    assert_eq!(sum, 1 + MAX_PARAMS as i64);
    eprintln!("SP-2 | a statement of {MAX_PARAMS} parameters binds and runs");
}

// ── tokio-postgres ─────────────────────────────────────────────────────────

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn tokio_postgres_transaction_api_costs_a_round_trip_per_statement() {
    let log = Log::default();
    let mut client = tokio_postgres(&log).await;
    let t = unique("sp2_tp_tx");
    client
        .batch_execute(&format!(
            "CREATE TABLE {t} (id bigserial PRIMARY KEY, v bigint UNIQUE)"
        ))
        .await
        .unwrap();
    let insert = client
        .prepare(&format!("INSERT INTO {t} (v) VALUES ($1) RETURNING id"))
        .await
        .unwrap();
    log.clear();
    let tx = client.transaction().await.unwrap();
    tx.query(&insert, &[&1i64]).await.unwrap();
    tx.commit().await.unwrap();
    evidence("tokio-postgres, transaction() + query + commit()", &log);
    assert_eq!((log.writes(), log.bursts()), (3, 3));

    // query_typed sends a one-statement flight in one write.
    log.clear();
    client
        .query_typed("SELECT $1::int8", &[(&5i64, Type::INT8)])
        .await
        .unwrap();
    evidence("tokio-postgres, query_typed", &log);
    assert_eq!(log.write_tags(), ["PBDES"]);
    client
        .batch_execute(&format!("DROP TABLE {t}"))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn tokio_postgres_coalesces_begin_and_statement_only_by_scheduling() {
    let log = Log::default();
    let client = tokio_postgres(&log).await;
    let t = unique("sp2_tp_join");
    client
        .batch_execute(&format!(
            "CREATE TABLE {t} (id bigserial PRIMARY KEY, v bigint UNIQUE)"
        ))
        .await
        .unwrap();
    let insert = client
        .prepare(&format!("INSERT INTO {t} (v) VALUES ($1)"))
        .await
        .unwrap();

    // On a single-threaded executor both requests are queued before the
    // connection task runs, so they leave in one write: a simple-query
    // BEGIN with its own implicit Sync, then Bind, Execute, Sync.
    log.clear();
    let (begin, insert1) = tokio::join!(
        client.batch_execute("BEGIN ISOLATION LEVEL SERIALIZABLE"),
        client.execute(&insert, &[&1i64])
    );
    begin.unwrap();
    insert1.unwrap();
    evidence(
        "tokio-postgres, join!(BEGIN, execute) on a current-thread runtime",
        &log,
    );
    assert_eq!(log.write_tags(), ["QBES"]);
    client.batch_execute("ROLLBACK").await.unwrap();

    // But the two are not one unit: a BEGIN that fails does not stop the
    // statement, which then runs and commits outside any transaction.
    let (begin, insert2) = tokio::join!(
        client.batch_execute("BEGIN ISOLATION LEVEL NONSENSE"),
        client.execute(&insert, &[&2i64])
    );
    assert!(begin.is_err());
    assert!(insert2.is_ok());
    assert_eq!(committed_rows(&t).await, 1);
    eprintln!(
        "SP-2 | tokio-postgres, join!(failing BEGIN, INSERT): the INSERT ran and committed alone"
    );

    // And COMMIT after a failed statement reports success: the server
    // answers ROLLBACK, which the client does not treat as an error.
    let (begin, ok, dup, commit) = tokio::join!(
        client.batch_execute("BEGIN"),
        client.execute(&insert, &[&3i64]),
        client.execute(&insert, &[&2i64]),
        client.batch_execute("COMMIT")
    );
    begin.unwrap();
    ok.unwrap();
    assert!(dup.is_err());
    assert!(commit.is_ok(), "COMMIT reported {commit:?}");
    assert_eq!(
        committed_rows(&t).await,
        1,
        "the INSERT of 3 was rolled back"
    );
    eprintln!(
        "SP-2 | tokio-postgres, join!(BEGIN, INSERT, failing INSERT, COMMIT): COMMIT is Ok(()), nothing committed"
    );
    client
        .batch_execute(&format!("DROP TABLE {t}"))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn tokio_postgres_coalescing_on_a_multi_threaded_runtime() {
    let log = Log::default();
    let client = tokio_postgres(&log).await;
    let probe = client.prepare("SELECT $1::int8").await.unwrap();
    let mut writes = std::collections::BTreeMap::new();
    for i in 0..200i64 {
        log.clear();
        let params: [&(dyn tokio_postgres::types::ToSql + Sync); 1] = [&i];
        let (begin, select) =
            tokio::join!(client.batch_execute("BEGIN"), client.query(&probe, &params));
        begin.unwrap();
        select.unwrap();
        *writes.entry(log.writes()).or_insert(0) += 1;
        client.batch_execute("ROLLBACK").await.unwrap();
    }
    eprintln!(
        "SP-2 | tokio-postgres, join!(BEGIN, query) x200 on a 2-thread runtime: writes per flight -> runs {writes:?}"
    );
    assert_eq!(writes.values().sum::<i32>(), 200);
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn tokio_postgres_prepare_describes_without_running_but_looks_up_types() {
    let log = Log::default();
    let client = tokio_postgres(&log).await;
    let t = unique("sp2_tp_prep");
    let mood = unique("sp2_mood");
    client
        .batch_execute(&format!(
            "CREATE TABLE {t} (id bigserial PRIMARY KEY, v bigint); CREATE TYPE {mood} AS ENUM ('calm', 'busy')"
        ))
        .await
        .unwrap();
    log.clear();
    let insert = client
        .prepare(&format!("INSERT INTO {t} (v) VALUES ($1) RETURNING id"))
        .await
        .unwrap();
    evidence("tokio-postgres, prepare(INSERT … RETURNING)", &log);
    assert_eq!(log.write_tags(), ["PDS"]);
    assert_eq!(insert.params(), &[Type::INT8]);
    assert_eq!(committed_rows(&t).await, 0);

    log.clear();
    client.prepare(&format!("SELECT $1::{mood}")).await.unwrap();
    evidence(
        "tokio-postgres, prepare of a statement using an enum type",
        &log,
    );
    assert!(log.bursts() > 1, "type lookups cost extra round trips");
    client
        .batch_execute(&format!("DROP TABLE {t}; DROP TYPE {mood}"))
        .await
        .unwrap();
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn round_trip_cost_of_one_insert_transaction() {
    // Commit durability is switched off for these sessions so the figures
    // show round trips, not the disk; the variants alternate over several
    // rounds and the median round is reported.
    const RUNS: usize = 1000;
    const ROUNDS: usize = 5;
    let log = Log::default();
    let mut client = tokio_postgres(&log).await;
    let t = unique("sp2_time");
    client
        .batch_execute(&format!(
            "SET synchronous_commit TO off; CREATE TABLE {t} (id bigserial PRIMARY KEY, v bigint)"
        ))
        .await
        .unwrap();
    let text = format!("INSERT INTO {t} (v) VALUES ($1)");
    let prepared = client.prepare(&text).await.unwrap();
    let mut w = wire().await;
    w.simple("SET synchronous_commit TO off").await.unwrap();
    let insert = stmt(&text, &[TypeOid::INT8]);
    let mut figures: [Vec<f64>; 4] = Default::default();
    for _ in 0..ROUNDS {
        let start = Instant::now();
        for i in 0..RUNS as i64 {
            let tx = client.transaction().await.unwrap();
            tx.execute(&prepared, &[&i]).await.unwrap();
            tx.commit().await.unwrap();
        }
        figures[0].push(start.elapsed().as_secs_f64());

        let start = Instant::now();
        for i in 0..RUNS as i64 {
            let params: [&(dyn tokio_postgres::types::ToSql + Sync); 1] = [&i];
            let (b, e) = tokio::join!(
                client.batch_execute("BEGIN"),
                client.execute(&prepared, &params)
            );
            b.unwrap();
            e.unwrap();
            client.batch_execute("COMMIT").await.unwrap();
        }
        figures[1].push(start.elapsed().as_secs_f64());

        let start = Instant::now();
        for i in 0..RUNS as i64 {
            let mut first = Flight::new();
            first.begin(SERIALIZABLE).unwrap();
            first.execute(&insert, &int8(&[i])).unwrap();
            assert!(w.flight(&first).await.is_ok());
            let mut commit = Flight::new();
            commit.commit().unwrap();
            assert!(w.flight(&commit).await.is_ok());
        }
        figures[2].push(start.elapsed().as_secs_f64());

        let start = Instant::now();
        for i in 0..RUNS as i64 {
            let mut all = Flight::new();
            all.begin(SERIALIZABLE).unwrap();
            all.execute(&insert, &int8(&[i])).unwrap();
            all.commit().unwrap();
            assert!(w.flight(&all).await.is_ok());
        }
        figures[3].push(start.elapsed().as_secs_f64());
    }
    let median = |runs: &mut Vec<f64>| {
        runs.sort_by(f64::total_cmp);
        runs[ROUNDS / 2] * 1e6 / RUNS as f64
    };
    let [a, b, c, d] = figures.each_mut().map(median);
    eprintln!(
        "SP-2 | one-row INSERT transaction, synchronous_commit off, median of {ROUNDS} rounds of {RUNS} (µs): \
         tokio-postgres transaction() (3 round trips) {a:.1}; tokio-postgres join!(BEGIN, INSERT) + COMMIT (2) {b:.1}; \
         protocol, two flights (2) {c:.1}; protocol, one flight (1) {d:.1}"
    );
    client
        .batch_execute(&format!("DROP TABLE {t}"))
        .await
        .unwrap();
}
