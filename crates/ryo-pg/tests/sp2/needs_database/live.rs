//! The contract against a real server: what a flight reply says matches
//! what PostgreSQL does, every class of error is produced and recognised,
//! and flights recorded from the server replay in the fake.

use std::sync::Arc;

use postgres_protocol::message::frontend;
use ryo_pg::api::fake::{FakeDatabase, Recorder};
use ryo_pg::api::*;

use crate::wire::{Msg, Wire, WireDatabase};
use crate::{config, int8, read_int8, stmt, unique};

const SERIALIZABLE: Begin = Begin::new(Isolation::Serializable, Access::ReadWrite);

fn db() -> WireDatabase {
    WireDatabase::new(config())
}

async fn setup(sql: &str) {
    Wire::connect(&config())
        .await
        .unwrap()
        .simple(sql)
        .await
        .unwrap();
}

/// One `integer` parameter.
fn int4(value: i32) -> Params {
    let mut params = Params::new();
    params.push(TypeOid::INT4, Some(&value.to_be_bytes()));
    params
}

fn flight(build: impl FnOnce(&mut Flight) -> Result<(), FlightError>) -> Flight {
    let mut f = Flight::new();
    build(&mut f).unwrap();
    f
}

async fn count(db: &WireDatabase, t: &str) -> i64 {
    let s = SingleStatement::new(
        &stmt(&format!("SELECT count(*) FROM {t}"), &[]),
        &Params::new(),
    )
    .unwrap();
    let result = db.run_shared(&s, Deadline::NONE).await.unwrap();
    read_int8(result.rows().row(0).unwrap().get(0))
}

/// A table `t (id bigserial primary key, v bigint unique)` and its INSERT.
async fn table(prefix: &str) -> (String, Arc<Statement>) {
    let t = unique(prefix);
    setup(&format!(
        "CREATE TABLE {t} (id bigserial PRIMARY KEY, v bigint UNIQUE)"
    ))
    .await;
    let insert = stmt(
        &format!("INSERT INTO {t} (v) VALUES ($1) RETURNING id"),
        &[TypeOid::INT8],
    );
    (t, insert)
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_flight_results_status_and_skips() {
    let db = db();
    let (t, insert) = table("live_flight").await;
    let mut lease = db.lease(Deadline::NONE).await.unwrap();
    assert_eq!(lease.status(), TxStatus::Idle);

    let first = flight(|f| {
        f.begin(SERIALIZABLE)?;
        f.execute(&insert, &int8(&[1]))?;
        Ok(())
    });
    let reply = lease.send(&first, Deadline::NONE).await;
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(lease.status(), TxStatus::InTransaction);
    let rows = reply.result(StatementSlot(0)).unwrap().rows();
    assert_eq!(rows.columns()[0].name(), "id");
    assert_eq!(rows.columns()[0].ty(), TypeOid::INT8);
    assert!(rows.columns()[0].table_oid().is_some());
    assert_eq!(reply.results()[0].affected(), Some(1));

    // A unique violation at step 1: step 0 done, step 1 failed, the rest skipped.
    let mut second = Flight::new();
    second.execute(&insert, &int8(&[2])).unwrap();
    second.execute(&insert, &int8(&[1])).unwrap();
    second.execute(&insert, &int8(&[3])).unwrap();
    second.commit().unwrap();
    let reply = lease.send(&second, Deadline::NONE).await;
    let failure = reply.failure().expect("a failure");
    assert_eq!(failure.step(), 1);
    assert_eq!(failure.kind(), ErrorKind::UniqueViolation);
    assert_eq!(
        failure.error().constraint(),
        Some(format!("{t}_v_key").as_str())
    );
    assert_eq!(failure.error().table(), Some(t.as_str()));
    assert!(!failure.is_in_doubt());
    assert_eq!(reply.results().len(), 1);
    let outcomes: Vec<StepOutcome> = (0..4).map(|i| reply.outcome(i)).collect();
    use StepOutcome::*;
    assert_eq!(outcomes, [Done, Failed, Skipped, Skipped]);
    assert!(!reply.commit_in_doubt());
    assert_eq!(reply.status(), TxStatus::Failed);

    // The failed transaction refuses statements until it is rolled back.
    let probe = flight(|f| f.execute(&insert, &int8(&[9])).map(|_| ()));
    let reply = lease.send(&probe, Deadline::NONE).await;
    assert_eq!(
        reply.failure().unwrap().error().code(),
        Some(SqlState::IN_FAILED_SQL_TRANSACTION)
    );
    let reply = lease
        .send(&flight(|f| f.rollback().map(|_| ())), Deadline::NONE)
        .await;
    assert!(reply.is_ok());
    assert_eq!(lease.status(), TxStatus::Idle);
    assert_eq!(count(&db, &t).await, 0);
    drop(lease);
    setup(&format!("DROP TABLE {t}")).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_savepoint_lets_the_transaction_continue() {
    let db = db();
    let (t, insert) = table("live_savepoint").await;
    let mut lease = db.lease(Deadline::NONE).await.unwrap();
    let catch = flight(|f| {
        f.begin(SERIALIZABLE)?;
        f.execute(&insert, &int8(&[1]))?;
        f.savepoint(SavepointId(1))?;
        f.execute(&insert, &int8(&[1]))?;
        Ok(())
    });
    let reply = lease.send(&catch, Deadline::NONE).await;
    assert_eq!(reply.failure().unwrap().step(), 3);
    assert_eq!(reply.status(), TxStatus::Failed);
    // The caught failure: back to the savepoint, pipelined with the next statement.
    let resume = flight(|f| {
        f.rollback_to(SavepointId(1))?;
        f.execute(&insert, &int8(&[2]))?;
        f.commit()?;
        Ok(())
    });
    let reply = lease.send(&resume, Deadline::NONE).await;
    assert!(reply.is_ok(), "{reply:?}");
    assert_eq!(reply.status(), TxStatus::Idle);
    assert_eq!(count(&db, &t).await, 2);
    drop(lease);
    setup(&format!("DROP TABLE {t}")).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_commit_of_a_failed_transaction_is_a_failure() {
    let db = db();
    let (t, insert) = table("live_commit").await;
    setup(&format!("INSERT INTO {t} (v) VALUES (1)")).await;
    let mut lease = db.lease(Deadline::NONE).await.unwrap();
    let dup = flight(|f| {
        f.begin(SERIALIZABLE)?;
        f.execute(&insert, &int8(&[1]))?;
        Ok(())
    });
    assert_eq!(
        lease.send(&dup, Deadline::NONE).await.status(),
        TxStatus::Failed
    );
    let commit = flight(|f| f.commit().map(|_| ()));
    let reply = lease.send(&commit, Deadline::NONE).await;
    let failure = reply
        .failure()
        .expect("COMMIT answered ROLLBACK is not success");
    assert_eq!((failure.step(), failure.kind()), (0, ErrorKind::Other));
    assert_eq!(
        failure.error().code(),
        Some(SqlState::IN_FAILED_SQL_TRANSACTION)
    );
    assert_eq!(reply.status(), TxStatus::Idle);
    drop(lease);
    setup(&format!("DROP TABLE {t}")).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_constraint_violations_are_classified_with_their_names() {
    let db = db();
    let parent = unique("live_parent");
    let child = unique("live_child");
    setup(&format!(
        "CREATE TABLE {parent} (id bigint PRIMARY KEY);
         CREATE TABLE {child} (id bigint PRIMARY KEY, parent_id bigint REFERENCES {parent},
                               n bigint NOT NULL, CONSTRAINT {child}_require_1 CHECK (n > 0))"
    ))
    .await;
    let insert = stmt(
        &format!("INSERT INTO {child} (id, parent_id, n) VALUES ($1, $2, $3)"),
        &[TypeOid::INT8, TypeOid::INT8, TypeOid::INT8],
    );
    let run = async |values: Params| {
        let s = SingleStatement::new(&insert, &values).unwrap();
        db.run_shared(&s, Deadline::NONE).await.unwrap_err()
    };

    let fk = run(int8(&[1, 7, 1])).await;
    assert_eq!(fk.kind(), ErrorKind::ForeignKeyViolation);
    assert_eq!(
        fk.error().constraint(),
        Some(format!("{child}_parent_id_fkey").as_str())
    );
    let check = run(int8(&[1, 7, 0])).await;
    assert_eq!(check.kind(), ErrorKind::CheckViolation);
    assert_eq!(
        check.error().constraint(),
        Some(format!("{child}_require_1").as_str())
    );
    let missing = {
        let mut p = Params::new();
        p.push(TypeOid::INT8, Some(&1i64.to_be_bytes()));
        p.push_null(TypeOid::INT8);
        p.push_null(TypeOid::INT8);
        run(p).await
    };
    assert_eq!(missing.kind(), ErrorKind::NotNullViolation);
    assert_eq!(missing.error().column(), Some("n"));
    assert!(fk.kind().is_constraint_violation() && !fk.kind().is_retryable());
    eprintln!(
        "SP-2 | live: foreign key, check and not-null violations classified, with constraint and column"
    );
    setup(&format!("DROP TABLE {child}; DROP TABLE {parent}")).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_statement_timeout_is_cancelled() {
    let db = db();
    let mut lease = db.lease(Deadline::NONE).await.unwrap();
    let f = flight(|f| {
        f.begin(SERIALIZABLE)?;
        f.execute(
            &stmt("SET LOCAL statement_timeout = 50", &[]),
            &Params::new(),
        )?;
        f.execute(&stmt("SELECT pg_sleep(5)", &[]), &Params::new())?;
        Ok(())
    });
    let reply = lease.send(&f, Deadline::NONE).await;
    let failure = reply.failure().unwrap();
    assert_eq!((failure.step(), failure.kind()), (2, ErrorKind::Cancelled));
    assert_eq!(failure.error().code(), Some(SqlState::QUERY_CANCELED));
    assert_eq!(reply.status(), TxStatus::Failed);

    // A deadline that has passed: nothing is sent.
    let past = Deadline::at(std::time::Instant::now());
    let reply = lease.send(&f, past).await;
    assert_eq!(reply.failure().unwrap().kind(), ErrorKind::Cancelled);
    assert!(!reply.failure().unwrap().is_in_doubt());
    assert_eq!(reply.status(), TxStatus::Failed, "unchanged");
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_serialization_failure_and_deadlock_are_retryable() {
    let db = db();
    let t = unique("live_ssi");
    setup(&format!(
        "CREATE TABLE {t} (id bigint PRIMARY KEY, v bigint); INSERT INTO {t} VALUES (1, 0), (2, 0)"
    ))
    .await;
    let sum = stmt(&format!("SELECT sum(v) FROM {t}"), &[]);
    let set = stmt(
        &format!("UPDATE {t} SET v = v + 1 WHERE id = $1"),
        &[TypeOid::INT8],
    );

    // Write skew: each reads both rows and writes one.
    let (mut a, mut b) = (
        db.lease(Deadline::NONE).await.unwrap(),
        db.lease(Deadline::NONE).await.unwrap(),
    );
    let read = flight(|f| {
        f.begin(SERIALIZABLE)?;
        f.execute(&sum, &Params::new())?;
        Ok(())
    });
    assert!(a.send(&read, Deadline::NONE).await.is_ok());
    assert!(b.send(&read, Deadline::NONE).await.is_ok());
    let write = |id: i64| {
        let mut f = Flight::new();
        f.execute(&set, &int8(&[id])).unwrap();
        f.commit().unwrap();
        f
    };
    let ra = a.send(&write(1), Deadline::NONE).await;
    let rb = b.send(&write(2), Deadline::NONE).await;
    assert!(ra.is_ok(), "{ra:?}");
    let failure = rb
        .failure()
        .expect("the second writer cannot be serialised");
    assert_eq!(failure.kind(), ErrorKind::SerializationFailure);
    assert!(failure.kind().is_retryable());
    eprintln!(
        "SP-2 | live: write skew under SERIALIZABLE fails at step {} with {}",
        failure.step(),
        failure.error()
    );

    // Deadlock: each holds one row and asks for the other's.
    let lock = |id: i64| {
        let mut f = Flight::new();
        f.begin(SERIALIZABLE).unwrap();
        f.execute(&set, &int8(&[id])).unwrap();
        f
    };
    let (mut a, mut b) = (
        db.lease(Deadline::NONE).await.unwrap(),
        db.lease(Deadline::NONE).await.unwrap(),
    );
    let cross = |id: i64| {
        let mut f = Flight::new();
        f.execute(&set, &int8(&[id])).unwrap();
        f
    };
    let (ca, cb) = (cross(2), cross(1));
    // A serializable update of a row another transaction changed fails
    // with 40001 once that other commits; a deadlock is reported first.
    assert!(a.send(&lock(1), Deadline::NONE).await.is_ok());
    assert!(b.send(&lock(2), Deadline::NONE).await.is_ok());
    let (ra, rb) = tokio::join!(a.send(&ca, Deadline::NONE), b.send(&cb, Deadline::NONE));
    let kinds: Vec<Option<ErrorKind>> = [&ra, &rb]
        .iter()
        .map(|r| r.failure().map(Failure::kind))
        .collect();
    eprintln!("SP-2 | live: crossed row locks -> {kinds:?}");
    assert!(kinds.contains(&Some(ErrorKind::Deadlock)), "{ra:?} {rb:?}");
    assert!(ErrorKind::Deadlock.is_retryable());
    drop((a, b));
    setup(&format!("DROP TABLE {t}")).await;
}

/// A backend terminated while its lease is idle: the next flight fails with
/// a lost connection. Whether that failure is in doubt depends on whether
/// any of the flight reached the socket before the write failed (the rule
/// of `Failure`), which differs between a Unix socket and TCP and which
/// this loop does not track, so the test asserts only what is certain: the
/// connection is lost and the commit is not reported as done.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_terminated_idle_backend_fails_the_next_flight_as_a_lost_connection() {
    let db = db();
    let mut lease = db.lease(Deadline::NONE).await.unwrap();
    let pid = lease.wire.pid;
    let begin = flight(|f| {
        f.begin(SERIALIZABLE)?;
        f.execute(&stmt("SELECT 1", &[]), &Params::new())?;
        Ok(())
    });
    assert!(lease.send(&begin, Deadline::NONE).await.is_ok());
    let kill = SingleStatement::new(
        &stmt("SELECT pg_terminate_backend($1::int4)", &[TypeOid::INT4]),
        &int4(pid),
    )
    .unwrap();
    db.run_shared(&kill, Deadline::NONE).await.unwrap();
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;

    let commit = flight(|f| {
        f.execute(&stmt("SELECT 2", &[]), &Params::new())?;
        f.commit()?;
        Ok(())
    });
    let reply = lease.send(&commit, Deadline::NONE).await;
    let failure = reply.failure().expect("the connection is gone");
    eprintln!(
        "SP-2 | live: flight on a backend terminated while idle -> {} (in doubt: {})",
        failure.error(),
        failure.is_in_doubt()
    );
    assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
    assert_eq!(reply.status(), TxStatus::Broken);
    assert!(!reply.committed());
    // A broken lease sends nothing more.
    let reply = lease.send(&commit, Deadline::NONE).await;
    assert_eq!(reply.failure().unwrap().kind(), ErrorKind::ConnectionLost);
    assert!(!reply.failure().unwrap().is_in_doubt());
}

/// A `FATAL` at a step the server had not answered: a step that terminates
/// its own backend, inside an explicit transaction, before the `COMMIT`.
/// The reply keeps the rule of `Failure` (a `FATAL` leaves the steps from
/// it in doubt), and a new session shows what the server actually did: it
/// rolled the transaction back, so the `INSERT` did not persist.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_a_fatal_at_a_step_is_in_doubt_though_the_server_rolled_back() {
    let db = db();
    let (t, insert) = table("live_fatal").await;
    let mut lease = db.lease(Deadline::NONE).await.unwrap();
    let pid = lease.wire.pid;
    let terminate = stmt("SELECT pg_terminate_backend(pg_backend_pid())", &[]);
    let f = flight(|f| {
        f.begin(SERIALIZABLE)?;
        f.execute(&insert, &int8(&[1]))?;
        f.execute(&terminate, &Params::new())?;
        f.commit()?;
        Ok(())
    });
    let reply = lease.send(&f, Deadline::NONE).await;
    let failure = reply.failure().expect("the backend terminates itself");
    eprintln!(
        "SP-2 | live: a step that terminates its own backend -> {} at step {}, in doubt: {}",
        failure.error(),
        failure.step(),
        failure.is_in_doubt()
    );
    assert_eq!(
        (failure.step(), failure.kind(), failure.is_in_doubt()),
        (2, ErrorKind::ConnectionLost, true)
    );
    assert_eq!(
        (failure.error().code(), failure.error().severity()),
        (Some(SqlState::ADMIN_SHUTDOWN), Some(Severity::Fatal))
    );
    assert_eq!(reply.results().len(), 1, "the INSERT was answered");
    use StepOutcome::*;
    let outcomes: Vec<StepOutcome> = (0..f.len()).map(|i| reply.outcome(i)).collect();
    assert_eq!(outcomes, [Done, Done, InDoubt, InDoubt]);
    assert!(reply.commit_in_doubt() && !reply.committed());
    assert_eq!(reply.status(), TxStatus::Broken);
    drop(lease);

    // Wait until the backend has gone, so that its transaction is over,
    // then look from a new session.
    let fresh = WireDatabase::new(config());
    let alive = SingleStatement::new(
        &stmt(
            "SELECT count(*) FROM pg_stat_activity WHERE pid = $1",
            &[TypeOid::INT4],
        ),
        &int4(pid),
    )
    .unwrap();
    let mut gone = false;
    for _ in 0..100 {
        let result = fresh.run_shared(&alive, Deadline::NONE).await.unwrap();
        if read_int8(result.rows().row(0).unwrap().get(0)) == 0 {
            gone = true;
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(gone, "backend {pid} is still listed after 5 s");
    assert_eq!(
        count(&fresh, &t).await,
        0,
        "the server rolled the transaction back"
    );
    eprintln!(
        "SP-2 | live: after the FATAL the transaction's INSERT did not persist (the reply said in doubt)"
    );
    setup(&format!("DROP TABLE {t}")).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_notify_is_delivered_with_the_commit() {
    let db = db();
    let (t, insert) = table("live_notify").await;
    let channel = unique("ch");
    let mut listener = Wire::connect(&config()).await.unwrap();
    listener.simple(&format!("LISTEN {channel}")).await.unwrap();
    let payload = "x".repeat(MAX_NOTIFY_PAYLOAD);
    let mut f = Flight::new();
    f.begin(SERIALIZABLE).unwrap();
    f.execute(&insert, &int8(&[1])).unwrap();
    f.notify(&channel, &payload).unwrap();
    assert_eq!(
        f.clone()
            .notify(&channel, &format!("{payload}x"))
            .unwrap_err(),
        FlightError::NotifyPayload {
            len: MAX_NOTIFY_PAYLOAD + 1
        }
    );
    f.commit().unwrap();
    let mut lease = db.lease(Deadline::NONE).await.unwrap();
    let reply = lease.send(&f, Deadline::NONE).await;
    assert!(reply.is_ok(), "{reply:?}");
    let delivered = match listener.recv().await.unwrap() {
        Msg::Notification { channel, payload } => (channel, payload),
        other => panic!("expected a notification, got {other:?}"),
    };
    assert_eq!(delivered, (channel, payload));
    drop(lease);
    setup(&format!("DROP TABLE {t}")).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_describe_infers_types_and_runs_nothing() {
    let db = db();
    let (t, _) = table("live_describe").await;
    let s = Statement::new(
        format!("INSERT INTO {t} (v) VALUES ($1) RETURNING id, v"),
        [TypeOid::UNSPECIFIED],
    )
    .unwrap();
    let d = db.describe(&s, Deadline::NONE).await.unwrap();
    assert_eq!(d.params(), [TypeOid::INT8]);
    let columns = d.columns().unwrap();
    assert_eq!((columns[0].name(), columns[1].name()), ("id", "v"));
    assert_eq!(count(&db, &t).await, 0);
    let delete = Statement::new(format!("DELETE FROM {t}"), []).unwrap();
    assert_eq!(
        db.describe(&delete, Deadline::NONE)
            .await
            .unwrap()
            .columns(),
        None
    );
    let bad = Statement::new("SELEC 1", []).unwrap();
    let failure = db.describe(&bad, Deadline::NONE).await.unwrap_err();
    assert_eq!(
        (failure.kind(), failure.error().code()),
        (ErrorKind::Other, SqlState::parse("42601"))
    );
    setup(&format!("DROP TABLE {t}")).await;
}

/// The shared lane's status check (`Database::run_shared`): a statement
/// whose text opens a transaction is not refused when it is made, but the
/// lane does not carry that transaction to the next statement.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_a_shared_statement_that_opens_a_transaction_is_not_carried_on() {
    let db = db();
    let (t, insert) = table("live_lane_begin").await;
    let begin = SingleStatement::new(&stmt("BEGIN", &[]), &Params::new()).unwrap();
    let failure = db.run_shared(&begin, Deadline::NONE).await.unwrap_err();
    assert_eq!(
        (failure.kind(), failure.is_in_doubt(), failure.step()),
        (ErrorKind::ConnectionLost, true, 0)
    );
    let s = SingleStatement::new(&insert, &int8(&[1])).unwrap();
    db.run_shared(&s, Deadline::NONE).await.unwrap();
    // Counted on a connection of another `WireDatabase`: the INSERT
    // committed at once, so it did not run inside the `BEGIN`'s transaction.
    assert_eq!(count(&WireDatabase::new(config()), &t).await, 1);
    eprintln!(
        "SP-2 | live: BEGIN on the shared lane fails ConnectionLost in doubt; the next statement commits on its own"
    );
    setup(&format!("DROP TABLE {t}")).await;
}

/// A class-08 SQLSTATE at severity ERROR leaves the session alive, so it
/// is `Other` with its code kept, on a lease and on the shared lane, and the
/// connection goes on serving (`ErrorKind::classify`).
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_a_class_08_error_leaves_the_session_alive() {
    let raise = stmt(
        "DO $$ BEGIN RAISE EXCEPTION 'remote connection failed' USING ERRCODE = '08006'; END $$",
        &[],
    );
    let db = db();
    let mut lease = db.lease(Deadline::NONE).await.unwrap();
    let pid = lease.wire.pid;
    let f = flight(|f| {
        f.begin(SERIALIZABLE)?;
        f.execute(&raise, &Params::new())?;
        Ok(())
    });
    let reply = lease.send(&f, Deadline::NONE).await;
    let failure = reply.failure().expect("the DO raises");
    assert_eq!(
        (failure.step(), failure.kind(), failure.is_in_doubt()),
        (1, ErrorKind::Other, false)
    );
    assert_eq!(failure.error().code(), SqlState::parse("08006"));
    assert_eq!(reply.status(), TxStatus::Failed);
    let reply = lease
        .send(&flight(|f| f.rollback().map(|_| ())), Deadline::NONE)
        .await;
    assert!(
        reply.is_ok() && reply.status() == TxStatus::Idle,
        "{reply:?}"
    );
    let backend = stmt("SELECT pg_backend_pid()", &[]);
    let reply = lease
        .send(
            &flight(|f| f.execute(&backend, &Params::new()).map(|_| ())),
            Deadline::NONE,
        )
        .await;
    let rows = reply.into_result().unwrap().remove(0).into_rows();
    let same = i32::from_be_bytes(rows.row(0).unwrap().get(0).unwrap().try_into().unwrap());
    assert_eq!(same, pid, "the same session served on");

    let pid_of = SingleStatement::new(&backend, &Params::new()).unwrap();
    let before = db.run_shared(&pid_of, Deadline::NONE).await.unwrap();
    let shared = SingleStatement::new(&raise, &Params::new()).unwrap();
    let failure = db.run_shared(&shared, Deadline::NONE).await.unwrap_err();
    assert_eq!(
        (failure.step(), failure.kind(), failure.is_in_doubt()),
        (0, ErrorKind::Other, false)
    );
    let after = db.run_shared(&pid_of, Deadline::NONE).await.unwrap();
    assert_eq!(before, after, "the shared connection was kept");

    // The server's own 08P01 at ERROR: a Bind with fewer values than the
    // statement has parameters. The session goes on.
    let mut w = Wire::connect(&config()).await.unwrap();
    frontend::parse("", "SELECT $1::int8", [TypeOid::INT8.0], &mut w.wbuf).unwrap();
    let no_values: [i32; 0] = [];
    let bound = frontend::bind(
        "",
        "",
        [1i16],
        no_values,
        |_: i32, _: &mut bytes::BytesMut| Ok(postgres_protocol::IsNull::No),
        [1i16],
        &mut w.wbuf,
    );
    assert!(bound.is_ok(), "encoding the Bind");
    frontend::execute("", 0, &mut w.wbuf).unwrap();
    frontend::sync(&mut w.wbuf);
    w.flush().await.unwrap();
    let error = w
        .until_ready()
        .await
        .unwrap()
        .into_iter()
        .find_map(|m| match m {
            Msg::Error(e) => Some(e),
            _ => None,
        })
        .expect("the server refuses the Bind");
    assert_eq!(
        (error.code(), error.severity(), error.kind()),
        (
            Some(SqlState::PROTOCOL_VIOLATION),
            Some(Severity::Error),
            ErrorKind::Other
        ),
        "{error}"
    );
    assert!(w.simple("SELECT 1").await.is_ok(), "the session goes on");
    eprintln!(
        "SP-2 | live: 08006 raised and 08P01 from a short Bind, both at ERROR -> Other; the sessions went on ({})",
        error.message()
    );
}

/// An implicit transaction commits at the flight's `Sync`, after every step
/// was answered; a deferred constraint fails there
/// (`FlightReply::failed_at_sync`).
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_an_implicit_transaction_can_fail_at_its_sync() {
    let t = unique("live_sync");
    setup(&format!(
        "CREATE TABLE {t} (id bigserial PRIMARY KEY, v bigint, \
         CONSTRAINT {t}_v_key UNIQUE (v) DEFERRABLE INITIALLY DEFERRED)"
    ))
    .await;
    let insert = stmt(
        &format!("INSERT INTO {t} (v) VALUES ($1)"),
        &[TypeOid::INT8],
    );
    let db = db();
    let mut lease = db.lease(Deadline::NONE).await.unwrap();
    let f = flight(|f| {
        f.execute(&insert, &int8(&[1]))?;
        f.execute(&insert, &int8(&[1]))?;
        Ok(())
    });
    assert!(f.may_commit_at_sync());
    let reply = lease.send(&f, Deadline::NONE).await;
    let failure = reply.failure().expect("the deferred check fails at commit");
    assert_eq!(
        (failure.step(), failure.kind(), failure.is_in_doubt()),
        (f.len(), ErrorKind::UniqueViolation, false)
    );
    assert_eq!(
        failure.error().constraint(),
        Some(format!("{t}_v_key").as_str())
    );
    assert_eq!(
        (reply.outcome(0), reply.outcome(1)),
        (StepOutcome::Done, StepOutcome::Done)
    );
    assert_eq!(reply.results().len(), 2);
    assert_eq!(reply.status(), TxStatus::Idle);
    assert_eq!(count(&db, &t).await, 0, "nothing committed");

    // The same on the shared lane: the statement's failure, at step 0.
    let one = SingleStatement::new(&insert, &int8(&[1])).unwrap();
    db.run_shared(&one, Deadline::NONE).await.unwrap();
    let failure = db.run_shared(&one, Deadline::NONE).await.unwrap_err();
    assert_eq!(
        (failure.step(), failure.kind(), failure.is_in_doubt()),
        (0, ErrorKind::UniqueViolation, false)
    );
    assert_eq!(count(&db, &t).await, 1);
    eprintln!("SP-2 | live: a deferred unique check fails at the Sync of an implicit transaction");
    drop(lease);
    setup(&format!("DROP TABLE {t}")).await;
}

/// The lease's rules before anything is sent: an empty flight is a `Sync`
/// alone; a passed deadline and a broken lease send nothing; a dropped
/// `send` breaks the lease; a lease deadline that has passed gets no lease.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_empty_flights_deadlines_and_a_dropped_send() {
    use std::time::{Duration, Instant};
    let db = db();
    assert_eq!(
        db.lease(Deadline::at(Instant::now())).await.err(),
        Some(AcquireError::DeadlinePassed)
    );
    let mut lease = db
        .lease(Deadline::after(Instant::now(), Duration::from_secs(30)))
        .await
        .unwrap();
    let empty = Flight::new();
    let reply = lease.send(&empty, Deadline::NONE).await;
    assert!(
        reply.is_ok() && reply.status() == TxStatus::Idle,
        "{reply:?}"
    );
    let begin = flight(|f| f.begin(SERIALIZABLE).map(|_| ()));
    assert!(lease.send(&begin, Deadline::NONE).await.is_ok());
    let reply = lease.send(&empty, Deadline::NONE).await;
    assert_eq!(reply.status(), TxStatus::InTransaction);
    let reply = lease.send(&empty, Deadline::at(Instant::now())).await;
    let failure = reply.failure().unwrap();
    assert_eq!(
        (failure.step(), failure.kind(), failure.is_in_doubt()),
        (0, ErrorKind::Cancelled, false)
    );
    assert_eq!(reply.status(), TxStatus::InTransaction, "nothing was sent");

    // A `send` dropped while its reply is awaited breaks the lease.
    let sleep = flight(|f| {
        f.execute(&stmt("SELECT pg_sleep(1)", &[]), &Params::new())
            .map(|_| ())
    });
    let abandoned = tokio::time::timeout(
        Duration::from_millis(50),
        lease.send(&sleep, Deadline::NONE),
    )
    .await;
    assert!(abandoned.is_err(), "the reply came within 50 ms");
    assert_eq!(lease.status(), TxStatus::Broken);
    for f in [&empty, &sleep] {
        let reply = lease.send(f, Deadline::NONE).await;
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.step(), failure.kind(), failure.is_in_doubt()),
            (0, ErrorKind::ConnectionLost, false)
        );
        assert_eq!(reply.status(), TxStatus::Broken);
    }
    eprintln!(
        "SP-2 | live: empty flight = Sync alone; passed deadline and broken lease send nothing"
    );
}

/// What a run of [`script`] observed.
#[derive(Debug, PartialEq)]
enum Seen {
    Flight(FlightReply),
    Shared(Result<StatementResult, Failure>),
    Describe(Result<Description, Failure>),
}

/// A turn-like sequence: a transaction with a caught failure, a shared
/// read, a description.
async fn script<D: Database>(db: &D, t: &str, insert: &Arc<Statement>) -> Vec<Seen> {
    let mut seen = Vec::new();
    let mut lease = db.lease(Deadline::NONE).await.unwrap();
    for f in [
        flight(|f| {
            f.begin(SERIALIZABLE)?;
            f.execute(insert, &int8(&[1]))?;
            f.savepoint(SavepointId(1))?;
            f.execute(insert, &int8(&[1]))?;
            Ok(())
        }),
        flight(|f| {
            f.rollback_to(SavepointId(1))?;
            f.execute(insert, &int8(&[2]))?;
            f.commit()?;
            Ok(())
        }),
    ] {
        seen.push(Seen::Flight(lease.send(&f, Deadline::NONE).await));
    }
    drop(lease);
    let read = SingleStatement::new(
        &stmt(&format!("SELECT v FROM {t} ORDER BY v"), &[]),
        &Params::new(),
    )
    .unwrap();
    seen.push(Seen::Shared(db.run_shared(&read, Deadline::NONE).await));
    let s = Statement::new(
        format!("SELECT id FROM {t} WHERE v = $1"),
        [TypeOid::UNSPECIFIED],
    )
    .unwrap();
    seen.push(Seen::Describe(db.describe(&s, Deadline::NONE).await));
    seen
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL, run with --include-ignored"]
async fn live_recorded_flights_replay_in_the_fake() {
    let (t, insert) = table("live_record").await;
    let recorder = Recorder::new(db());
    let live = script(&recorder, &t, &insert).await;
    let recording = recorder.recording();
    assert_eq!(recording.exchanges().len(), 6, "{recording:#?}");

    let fake = FakeDatabase::new(recording);
    let replayed = script(&fake, &t, &insert).await;
    fake.verify();
    assert_eq!(live, replayed);
    let Seen::Shared(Ok(rows)) = &live[2] else {
        panic!("{:?}", live[2])
    };
    let values: Vec<i64> = rows.rows().iter().map(|r| read_int8(r.get(0))).collect();
    assert_eq!(values, [1, 2]);
    eprintln!(
        "SP-2 | live: {} exchanges recorded from the server replayed identically in the fake",
        6
    );
    setup(&format!("DROP TABLE {t}")).await;
}
