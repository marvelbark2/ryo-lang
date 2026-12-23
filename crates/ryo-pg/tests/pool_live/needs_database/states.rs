//! A connection returned in each bad state: the next holder finds nothing of
//! it, on the same connection.

use ryo_pg::api::{Database, ErrorKind, Lease, SavepointId, TxStatus};
use ryo_pg::pool::{Limits, PoolLease, WorkerDb};

use crate::*;

/// What a session can hold beyond its transaction, each as a count that is 0
/// in a new one. (The pool's own prepared statements are not counted: a cache
/// that is empty again is looked at below.)
const TRACES: [(&str, &str); 8] = [
    (
        "an advisory lock",
        "SELECT count(*) FROM pg_locks WHERE locktype = 'advisory' AND pid = pg_backend_pid()",
    ),
    (
        "a temporary table",
        "SELECT count(*) FROM pg_class WHERE relnamespace = pg_my_temp_schema() AND relkind = 'r'",
    ),
    ("a channel", "SELECT count(*) FROM pg_listening_channels()"),
    (
        "a prepared statement",
        "SELECT count(*) FROM pg_prepared_statements WHERE name NOT LIKE 'ryo\\_s\\_%'",
    ),
    (
        "a cursor",
        "SELECT count(*) FROM pg_cursors WHERE name <> ''",
    ),
    (
        "a setting",
        "SELECT count(*) FROM pg_settings WHERE source = 'session' AND name NOT IN ('client_encoding', 'TimeZone', 'transaction_isolation', 'transaction_read_only', 'transaction_deferrable')",
    ),
    (
        "a role",
        "SELECT count(*) FROM pg_settings WHERE name = 'role' AND setting <> 'none'",
    ),
    (
        "a time zone",
        "SELECT count(*) FROM pg_settings WHERE name = 'TimeZone' AND setting <> 'UTC'",
    ),
];

async fn assert_nothing_left(lease: &mut PoolLease, what: &str) {
    assert_eq!(lease.status(), TxStatus::Idle, "{what}");
    let texts = TRACES.map(|(_, text)| text);
    let found = int8s(&send(lease, &flight(&texts)).await);
    for ((trace, _), count) in TRACES.iter().zip(found) {
        assert_eq!(count, 0, "after {what}: {trace} was left behind");
    }
    // In a transaction left open this would be a savepoint's place.
    let mut release = Flight::new();
    release.rollback_to(SavepointId(1)).unwrap();
    let reply = lease.send(&release, soon()).await;
    let code = reply.failure().unwrap().error().code().unwrap();
    assert_eq!(code.as_str(), "25P01", "{what}: a transaction is open");
}

/// Leaves something behind by `leave`, on the only connection of a pool, and
/// looks at what the next holder finds.
async fn returned_after(
    what: &str,
    keep: bool,
    leave: impl AsyncFnOnce(&WorkerDb, &mut PoolLease),
) {
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        let db = pool.worker();
        let mut lease = db.lease(soon()).await.unwrap();
        let before = pid(&mut lease).await;
        leave(&db, &mut lease).await;
        if keep {
            lease.keep_session();
        }
        drop(lease);

        let mut next = db.lease(soon()).await.unwrap();
        assert_nothing_left(&mut next, what).await;
        assert_eq!(pid(&mut next).await, before, "{what}: another connection");
        drop(next);
        let stats = pool.stats();
        assert_eq!((stats.opened, stats.closed_at_return), (1, 0), "{what}");
        assert_eq!(stats.discards, u64::from(!keep), "{what}");
        drop(db);
        done(pool).await;
    })
    .await;
}

/// The table that a transaction which is never committed writes to.
async fn table(db_pool: &str) -> String {
    let pool = pool_of(1, Limits::default());
    let name = unique(db_pool);
    let db = pool.worker();
    shared(&db, &format!("CREATE TABLE {name} (n int8)")).await;
    drop(db);
    done(pool).await;
    name
}

async fn drop_table_that_is_empty(name: &str) {
    let pool = pool_of(1, Limits::default());
    let db = pool.worker();
    let rows = number(&db, &format!("SELECT count(*) FROM {name}")).await;
    assert_eq!(rows, 0, "what was not committed is there");
    shared(&db, &format!("DROP TABLE {name}")).await;
    drop(db);
    done(pool).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn a_transaction_left_open() {
    let name = on_worker(table("open")).await;
    // The word that the session is as it was does not cover a transaction.
    for keep in [false, true] {
        let insert = format!("INSERT INTO {name} VALUES (1)");
        returned_after("an open transaction", keep, async |_, lease| {
            send(lease, &begin(&[&insert])).await;
            assert_eq!(lease.status(), TxStatus::InTransaction);
        })
        .await;
    }
    on_worker(drop_table_that_is_empty(&name)).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn a_transaction_that_has_failed() {
    let name = on_worker(table("failed")).await;
    for keep in [false, true] {
        let insert = format!("INSERT INTO {name} VALUES (1)");
        returned_after("a failed transaction", keep, async |_, lease| {
            send(lease, &begin(&[&insert])).await;
            let reply = lease.send(&flight(&["SELECT 1 / 0"]), soon()).await;
            assert!(!reply.is_ok());
            assert_eq!(lease.status(), TxStatus::Failed);
        })
        .await;
    }
    on_worker(drop_table_that_is_empty(&name)).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn a_transaction_with_a_savepoint() {
    let name = on_worker(table("savepoint")).await;
    for keep in [false, true] {
        let insert = format!("INSERT INTO {name} VALUES (1)");
        returned_after("a savepoint", keep, async |_, lease| {
            let mut opened = begin(&[&insert]);
            opened.savepoint(SavepointId(1)).unwrap();
            add(&mut opened, &insert);
            send(lease, &opened).await;
        })
        .await;
    }
    on_worker(drop_table_that_is_empty(&name)).await;
}

/// The holder goes while its statement runs: that is stopped, and what comes
/// next is not.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn a_statement_still_running() {
    let name = on_worker(table("running")).await;
    let insert = format!("INSERT INTO {name} VALUES (1)");
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        let db = pool.worker();
        for round in 0..20 {
            let mut lease = db.lease(soon()).await.unwrap();
            let before = pid(&mut lease).await;
            let texts = [insert.as_str(), "SELECT pg_sleep(600)::text"];
            // In a transaction, and as one of its own: neither commits.
            let long = if round % 2 == 0 {
                begin(&texts)
            } else {
                flight(&texts)
            };
            let cut = Duration::from_millis(round);
            let sent = tokio::time::timeout(cut, lease.send(&long, Deadline::NONE)).await;
            assert!(sent.is_err(), "ten minutes have not passed");
            // Broken from now on, whatever becomes of the connection.
            assert_eq!(lease.status(), TxStatus::Broken);
            let reply = lease.send(&flight(&["SELECT 1::int8"]), soon()).await;
            let failure = reply.failure().unwrap();
            assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
            assert!(!failure.is_in_doubt());
            drop(lease);

            let mut next = db.lease(soon()).await.unwrap();
            assert_nothing_left(&mut next, "a statement that ran").await;
            assert_eq!(pid(&mut next).await, before);
        }
        let stats = pool.stats();
        assert_eq!(stats.opened, 1);
        // More, where one came before its statement had begun.
        assert!(stats.cancel_requests >= 20, "{stats:?}");
        assert_eq!((stats.closed_at_return, stats.lost), (0, 0));
        drop(db);
        done(pool).await;
    })
    .await;
    on_worker(drop_table_that_is_empty(&name)).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn state_of_the_session() {
    let cases: [(&str, &[&str]); 9] = [
        ("a setting", &["SET search_path TO pg_catalog"]),
        ("a time zone", &["SET TimeZone TO 'Europe/Paris'"]),
        (
            "a role",
            &["SELECT set_config('role', current_user::text, false)"],
        ),
        (
            "a default isolation",
            &["SET default_transaction_isolation TO serializable"],
        ),
        ("an advisory lock", &["SELECT pg_advisory_lock(42)::text"]),
        (
            "a temporary table",
            &["CREATE TEMP TABLE left_behind (n int8)"],
        ),
        ("a channel", &["LISTEN left_behind"]),
        ("a prepared statement", &["PREPARE left_behind AS SELECT 1"]),
        (
            "a cursor",
            &["DECLARE left_behind CURSOR WITH HOLD FOR SELECT 1"],
        ),
    ];
    for (what, texts) in cases {
        returned_after(what, false, async |_, lease| {
            for text in texts {
                send(lease, &flight(&[text])).await;
            }
        })
        .await;
    }
}

/// With the word of the holder the next one gets the connection as it is,
/// prepared statements and all; without it they go.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn keep_session_keeps_what_is_prepared() {
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        let db = pool.worker();
        let read = flight(&["SELECT 1::int8"]);
        let prepared = "SELECT count(*) FROM pg_prepared_statements";
        for round in 1..=3 {
            let mut lease = db.lease(soon()).await.unwrap();
            send(&mut lease, &read).await;
            lease.keep_session();
            drop(lease);
            let stats = pool.stats();
            assert_eq!((stats.free, stats.discards), (1, 0));
            assert_eq!(stats.statements_prepared, 1);
            assert_eq!(stats.statements_found, round - 1);
        }

        // The word holds for what was sent before it.
        let mut lease = db.lease(soon()).await.unwrap();
        lease.keep_session();
        send(&mut lease, &read).await;
        drop(lease);
        let mut lease = db.lease(soon()).await.unwrap();
        assert_eq!(pool.stats().discards, 1);
        let count = int8s(&send(&mut lease, &flight(&[prepared])).await)[0];
        assert_eq!(count, 1, "the one that counts");
        send(&mut lease, &read).await;
        drop(lease);
        assert_eq!(pool.stats().statements_prepared, 3);
        drop(db);
        done(pool).await;
    })
    .await;
}

/// The word for a session whose time zone was changed is wrong, and that
/// much is noticed without a round trip.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn a_kept_session_with_another_time_zone_is_closed() {
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        let db = pool.worker();
        let mut lease = db.lease(soon()).await.unwrap();
        send(&mut lease, &flight(&["SET TimeZone TO 'Europe/Paris'"])).await;
        lease.keep_session();
        drop(lease);
        assert_eq!(pool.stats().closed_at_return, 1);
        let mut next = db.lease(soon()).await.unwrap();
        assert_nothing_left(&mut next, "a time zone").await;
        drop((next, db));
        done(pool).await;
    })
    .await;
}
