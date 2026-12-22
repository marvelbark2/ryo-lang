//! Flights against a server: that it says what the scripted one says.

use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::BufMut;
use postgres_protocol::message::frontend;
use ryo_pg::api::{
    Access, Begin, Column, Deadline, ErrorKind, Flight, Isolation, MAX_MESSAGE_LEN, Params,
    Statement, StepOutcome, TxStatus, TypeOid,
};
use ryo_pg::conn::{Conn, Message, Plan, Plans, StatementName, Unprepared};
use ryo_pg::types::{Bytea, Int8, Text, push, read};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

use crate::{add, connector, one, open, query, soon, text, unique};

const READ_COMMITTED: Begin = Begin::new(Isolation::ReadCommitted, Access::ReadWrite);

fn int8(value: i64) -> Params {
    let mut params = Params::new();
    push::<Int8>(&mut params, Some(value)).unwrap();
    params
}

async fn count(conn: &mut Conn, table: &str) -> String {
    text(conn, &format!("SELECT count(*)::text FROM {table}")).await
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_transaction_is_one_write_and_commits() {
    let mut conn = open().await;
    let table = unique("conn_tx");
    query(
        &mut conn,
        &format!("CREATE TABLE {table} (n bigint PRIMARY KEY)"),
        &Params::new(),
    )
    .await;
    let insert = format!("INSERT INTO {table} VALUES ($1) RETURNING n");

    let mut flight = Flight::new();
    flight.begin(READ_COMMITTED).unwrap();
    add(&mut flight, &insert, &int8(1));
    add(&mut flight, &insert, &int8(2));
    flight.notify("conn_tx", "done").unwrap();
    flight.commit().unwrap();
    let before = conn.traffic().writes;
    let reply = conn.run(&flight).await;
    assert_eq!(conn.traffic().writes - before, 1);
    assert!(reply.committed(), "{reply:?}");
    assert_eq!((reply.results().len(), reply.status()), (2, TxStatus::Idle));
    for (result, expected) in reply.results().iter().zip([1, 2]) {
        assert_eq!(result.affected(), Some(1));
        assert_eq!(
            read::<Int8>(&result.rows().row(0).unwrap(), 0),
            Ok(Some(expected))
        );
    }

    // The second insert fails, the commit is not reached.
    let mut flight = Flight::new();
    flight.begin(READ_COMMITTED).unwrap();
    add(&mut flight, &insert, &int8(3));
    add(&mut flight, &insert, &int8(1));
    flight.commit().unwrap();
    let reply = conn.run(&flight).await;
    let failure = reply.failure().unwrap();
    assert_eq!((failure.step(), failure.is_in_doubt()), (2, false));
    assert_eq!(
        failure.error().constraint(),
        Some(&*format!("{table}_pkey"))
    );
    assert_eq!(failure.error().table(), Some(&*table));
    assert_eq!(reply.outcome(3), StepOutcome::Skipped);
    assert_eq!(conn.status(), TxStatus::Failed);
    let mut commit = Flight::new();
    commit.commit().unwrap();
    let reply = conn.run(&commit).await;
    assert!(!reply.committed() && !reply.commit_in_doubt());
    assert_eq!(conn.status(), TxStatus::Idle);
    assert_eq!(count(&mut conn, &table).await, "2");

    // Outside a transaction: a constraint that is checked at the `Sync`.
    let deferred = format!(
        "ALTER TABLE {table} ADD parent bigint REFERENCES {table} DEFERRABLE INITIALLY DEFERRED"
    );
    query(&mut conn, &deferred, &Params::new()).await;
    let orphan = format!("INSERT INTO {table} VALUES ($1, 99)");
    let reply = conn.run(&one(&orphan, &int8(4))).await;
    let failure = reply.failure().unwrap();
    assert_eq!((failure.step(), failure.is_in_doubt()), (1, false));
    assert_eq!(failure.error().code().unwrap().as_str(), "23503");
    assert_eq!(count(&mut conn, &table).await, "2");
    query(&mut conn, &format!("DROP TABLE {table}"), &Params::new()).await;
}

/// What a pool would keep: a name for each statement, and its columns once
/// they are known.
#[derive(Default)]
struct Cache(Vec<Prepared>);

struct Prepared {
    statement: Arc<Statement>,
    columns: Option<Arc<[Column]>>,
}

impl Plans for Cache {
    fn plan(&mut self, statement: &Arc<Statement>) -> Plan {
        let known = self
            .0
            .iter()
            .position(|known| known.statement == *statement);
        if let Some(index) = known {
            return Plan::prepared(StatementName(index as u32), self.0[index].columns.clone());
        }
        self.0.push(Prepared {
            statement: Arc::clone(statement),
            columns: None,
        });
        Plan::prepare(StatementName(self.0.len() as u32 - 1))
    }
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn prepared_statements_live_as_long_as_the_connection() {
    let mut conn = open().await;
    let mut cache = Cache::default();
    let flight = one("SELECT $1 * 2 AS twice", &int8(21));
    let mut sizes = Vec::new();
    for _ in 0..3 {
        let before = conn.traffic();
        let mut pending = conn.send(&flight, &mut cache);
        let reply = conn.reply(&mut pending).await;
        assert_eq!(pending.statements_prepared(), 1);
        let rows = reply.into_result().unwrap().remove(0).into_rows();
        assert_eq!(rows.columns()[0].name(), "twice");
        assert_eq!(read::<Int8>(&rows.row(0).unwrap(), 0), Ok(Some(42)));
        cache.0[0].columns = Some(Arc::clone(rows.columns_arc()));
        let after = conn.traffic();
        sizes.push((
            after.bytes_out - before.bytes_out,
            after.bytes_in - before.bytes_in,
        ));
    }
    assert!(sizes[1] < sizes[0] && sizes[2] == sizes[1], "{sizes:?}");
    let names = "SELECT string_agg(name, ',') FROM pg_prepared_statements";
    assert_eq!(text(&mut conn, names).await, "ryo_s_0");
    // A name that was never prepared is an error of its statement.
    let unknown = Plan::prepared(StatementName(77), None);
    struct Fixed(Plan);
    impl Plans for Fixed {
        fn plan(&mut self, _: &Arc<Statement>) -> Plan {
            self.0.clone()
        }
    }
    let mut pending = conn.send(&flight, &mut Fixed(unknown));
    let reply = conn.reply(&mut pending).await;
    assert_eq!(
        reply.failure().unwrap().error().code().unwrap().as_str(),
        "26000"
    );
    assert_eq!(
        (pending.statements_prepared(), conn.status()),
        (0, TxStatus::Idle)
    );
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn many_flights_share_one_connection() {
    let mut conn = open().await;
    let before = conn.traffic().writes;
    let mut pending: Vec<_> = (0..200_i64)
        .map(|n| {
            let sql = if n % 10 == 3 {
                "SELECT 1 / ($1 - $1)"
            } else {
                "SELECT $1"
            };
            conn.send(one(sql, &int8(n)), &mut Unprepared)
        })
        .collect();
    for (n, pending) in (0..).zip(&mut pending) {
        let reply = conn.reply(pending).await;
        match n % 10 {
            3 => assert_eq!(
                reply.failure().unwrap().error().code().unwrap().as_str(),
                "22012"
            ),
            _ => assert_eq!(
                read::<Int8>(&reply.results()[0].rows().row(0).unwrap(), 0),
                Ok(Some(n))
            ),
        }
        assert_eq!(reply.status(), TxStatus::Idle);
    }
    assert!(conn.traffic().writes - before < 10);
}

/// 32 MiB each way at once.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn large_values_cross() {
    const LEN: usize = 32 << 20;
    let mut conn = open().await;
    let value: Vec<u8> = (0..LEN).map(|i| (i % 251) as u8).collect();
    let mut params = Params::new();
    push::<Bytea>(&mut params, Some(&value)).unwrap();
    let mut flight = Flight::new();
    for _ in 0..2 {
        add(&mut flight, "SELECT $1", &params);
    }
    let reply = tokio::time::timeout(Duration::from_secs(60), conn.run(&flight))
        .await
        .unwrap();
    for result in reply.into_result().unwrap() {
        assert!(read::<Bytea>(&result.rows().row(0).unwrap(), 0) == Ok(Some(&value)));
    }
}

/// How T-PG-03 stops a statement at a deadline, against a server that is
/// really busy.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_statement_is_stopped_at_a_deadline_and_the_connection_kept() {
    let connector = connector();
    let mut conn = connector.connect(soon()).await.unwrap();
    // Rows first, so that the reply is stopped in its middle.
    let flight = one(
        "SELECT n, CASE WHEN n = 5000 THEN pg_sleep(60)::text ELSE repeat('x', 100) END FROM generate_series(1, 5000) AS n",
        &Params::new(),
    );
    let start = Instant::now();
    let mut pending = conn.send(&flight, &mut Unprepared);
    let deadline = start + Duration::from_millis(200);
    let waited = tokio::time::timeout_at(deadline.into(), conn.reply(&mut pending)).await;
    assert!(waited.is_err());

    let limit = Deadline::after(Instant::now(), Duration::from_secs(10));
    let mut channel = connector.dial(conn.peer(), limit).await.unwrap();
    channel
        .write_all(&conn.backend_key().unwrap().cancel_request())
        .await
        .unwrap();
    channel.flush().await.unwrap();
    let _ = channel.read(&mut [0]).await;

    let reply = conn.reply(&mut pending).await;
    let failure = reply.failure().unwrap();
    assert_eq!(failure.kind(), ErrorKind::Cancelled);
    assert_eq!(failure.error().code().unwrap().as_str(), "57014");
    assert_eq!(
        (failure.is_in_doubt(), conn.status()),
        (false, TxStatus::Idle)
    );
    assert!(start.elapsed() < Duration::from_secs(20));
    assert_eq!(text(&mut conn, "SELECT 'still here'").await, "still here");
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_dropped_run_closes_the_session() {
    let (mut conn, mut other) = (open().await, open().await);
    let process = conn.backend_key().unwrap().process_id();
    let flight = one("SELECT pg_sleep(1)", &Params::new());
    let run = tokio::time::timeout(Duration::from_millis(100), conn.run(&flight)).await;
    assert!(run.is_err() && conn.is_broken());
    let reply = conn.run(&flight).await;
    assert!(!reply.failure().unwrap().is_in_doubt());
    // The server notices once the statement ends.
    let gone = format!("SELECT count(*)::text FROM pg_stat_activity WHERE pid = {process}");
    let start = Instant::now();
    while text(&mut other, &gone).await != "0" {
        assert!(start.elapsed() < Duration::from_secs(20));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The session ends at a step: the server says so, and the rest is in doubt.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_session_that_ends_in_a_flight_leaves_it_in_doubt() {
    let mut conn = open().await;
    let mut flight = Flight::new();
    flight.begin(READ_COMMITTED).unwrap();
    add(
        &mut flight,
        "SELECT pg_terminate_backend(pg_backend_pid())",
        &Params::new(),
    );
    flight.commit().unwrap();
    let reply = conn.run(&flight).await;
    let failure = reply.failure().unwrap();
    assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
    assert_eq!((failure.step(), failure.is_in_doubt()), (1, true));
    assert!(reply.commit_in_doubt() && conn.is_broken());
}

/// What the documentation of `Failure` warns of: an error that is not in
/// doubt, and rows that stay all the same.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn what_a_statement_committed_by_itself_outlives_its_error() {
    let mut conn = open().await;
    let table = unique("conn_commits");
    let create = format!("CREATE TEMP TABLE {table} (n bigint)");
    query(&mut conn, &create, &Params::new()).await;
    for (commit, rows) in [("", "0"), ("COMMIT;", "1")] {
        let block = format!(
            "DO $$ BEGIN INSERT INTO {table} VALUES (1); {commit} RAISE EXCEPTION 'too late'; END $$"
        );
        let reply = conn.run(&one(&block, &Params::new())).await;
        let failure = reply.failure().unwrap();
        assert_eq!(failure.error().code().unwrap().as_str(), "P0001");
        assert_eq!((failure.step(), failure.is_in_doubt()), (0, false));
        assert_eq!(count(&mut conn, &table).await, rows);
    }
}

/// `COPY` has no place in a flight, and must not leave the connection
/// waiting.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_copy_closes_the_connection() {
    let table = unique("conn_copy");
    for direction in ["TO STDOUT", "FROM STDIN"] {
        let mut conn = open().await;
        let mut flight = one(
            &format!("CREATE TEMP TABLE {table} (n bigint)"),
            &Params::new(),
        );
        add(
            &mut flight,
            &format!("COPY {table} {direction}"),
            &Params::new(),
        );
        let run = tokio::time::timeout(Duration::from_secs(20), conn.run(&flight)).await;
        let reply = run.expect("the connection waits for ever");
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.step(), failure.kind()),
            (1, ErrorKind::ConnectionLost)
        );
        assert!(failure.error().message().contains("COPY") && conn.is_broken());
    }
}

/// How T-PG-04 describes a statement without running it.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_statement_is_described_without_a_run() {
    let mut conn = open().await;
    let table = unique("conn_describe");
    let create = format!("CREATE TEMP TABLE {table} (n bigint, price numeric(39, 18))");
    query(&mut conn, &create, &Params::new()).await;
    let sql = format!("INSERT INTO {table} VALUES ($1, $2) RETURNING price");
    conn.request(|out| {
        frontend::parse("", &sql, [], out)?;
        frontend::describe(b'S', "", out)
    })
    .unwrap();
    assert!(matches!(conn.message().await, Ok(Message::ParseComplete)));
    match conn.message().await.unwrap() {
        Message::ParameterDescription(types) => {
            assert!(types.iter().eq([TypeOid::INT8, TypeOid::NUMERIC]));
        }
        other => panic!("{other:?}"),
    }
    match conn.message().await.unwrap() {
        Message::RowDescription(description) => {
            let columns = description.columns();
            assert_eq!((columns.len(), columns[0].name()), (1, "price"));
            assert_eq!(columns[0].ty(), TypeOid::NUMERIC);
            // numeric(39, 18).
            assert_eq!(columns[0].type_modifier(), (39 << 16) + 18 + 4);
            assert_eq!(columns[0].column_number(), Some(2));
        }
        other => panic!("{other:?}"),
    }
    assert!(matches!(
        conn.message().await,
        Ok(Message::Ready(TxStatus::Idle))
    ));
    assert_eq!(count(&mut conn, &table).await, "0");
}

/// How T-PG-04 listens: a connection of its own that waits for messages.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn a_notification_arrives_with_the_commit() {
    let (mut listener, mut sender) = (open().await, open().await);
    let channel = unique("conn_listen");
    // A session hears itself too. So there is always one that comes before
    // the server is ready, as one from elsewhere sometimes does.
    let mut listen = one(&format!("LISTEN {channel}"), &Params::new());
    listen.notify(&channel, "at once").unwrap();
    drop(listener.send(listen, &mut Unprepared));
    let mut heard = Vec::new();
    loop {
        match listener.message().await.unwrap() {
            Message::Notification { payload, .. } => heard.push(payload.to_owned()),
            Message::Ready(status) => break assert_eq!(status, TxStatus::Idle),
            Message::Error(fields) => panic!("{}", fields.to_error()),
            _ => {}
        }
    }
    assert_eq!(heard, ["at once"]);

    let mut flight = Flight::new();
    flight.begin(READ_COMMITTED).unwrap();
    flight.notify(&channel, "first").unwrap();
    assert!(sender.run(&flight).await.is_ok());
    let quiet = tokio::time::timeout(Duration::from_millis(100), listener.message()).await;
    assert!(quiet.is_err(), "nothing before the commit");
    let mut commit = Flight::new();
    commit.commit().unwrap();
    assert!(sender.run(&commit).await.committed());
    let heard = tokio::time::timeout(Duration::from_secs(20), listener.message())
        .await
        .unwrap();
    match heard.unwrap() {
        Message::Notification {
            process_id,
            channel: on,
            payload,
        } => {
            assert_eq!(process_id, sender.backend_key().unwrap().process_id());
            assert_eq!((on, payload), (&*channel, "first"));
        }
        other => panic!("{other:?}"),
    }
    // It can still run flights.
    assert_eq!(text(&mut listener, "SELECT 'x'").await, "x");
}

/// The server's limit is the one of the contract: a header that announces
/// it is waited for, one that announces a byte more ends the session. (The
/// server says why in its log only.)
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn the_longest_message_is_the_servers_longest() {
    for (len, accepted) in [(MAX_MESSAGE_LEN, true), (MAX_MESSAGE_LEN + 1, false)] {
        let mut conn = open().await;
        conn.request(|out| {
            out.put_u8(b'B');
            out.put_i32(i32::try_from(len).unwrap());
            Ok(())
        })
        .unwrap();
        let wait = Duration::from_millis(if accepted { 300 } else { 20_000 });
        match tokio::time::timeout(wait, conn.message()).await {
            Err(_) => assert!(accepted, "{len} is waited for"),
            Ok(Err(error)) => {
                assert!(!accepted, "{len}: {error}");
                assert_eq!(error.kind(), ErrorKind::ConnectionLost);
                assert!(conn.is_broken());
            }
            Ok(other) => panic!("{len}: {other:?}"),
        }
    }
}

/// U+0000 has no form in the server's text, which is why the codec refuses
/// it; and the server's refusal costs the statement, not the connection.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn the_server_itself_refuses_nul() {
    let mut conn = open().await;
    for (ty, bytes, code) in [
        (TypeOid::TEXT, &b"a\0b"[..], "22021"),
        (TypeOid::JSONB, b"\x01\"a\0b\"", "22021"),
        (TypeOid::JSONB, br#"?"\u0000""#, "22P05"),
    ] {
        let mut bytes = bytes.to_vec();
        if bytes[0] == b'?' {
            bytes[0] = 1;
        }
        let mut params = Params::new();
        params.push(ty, Some(&bytes));
        let reply = conn.run(&one("SELECT $1", &params)).await;
        let failure = reply.failure().unwrap();
        assert_eq!(failure.error().code().unwrap().as_str(), code);
        assert_eq!(conn.status(), TxStatus::Idle);
    }
    let mut params = Params::new();
    push::<Text>(&mut params, Some("a\u{1}b")).unwrap();
    let rows = query(&mut conn, "SELECT $1", &params).await;
    assert_eq!(read::<Text>(&rows.row(0).unwrap(), 0), Ok(Some("a\u{1}b")));
}
