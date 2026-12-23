//! Statements that the server has prepared for a table that has changed
//! since.

use ryo_pg::api::{Database, ErrorKind, Lease, TxStatus};
use ryo_pg::pool::{Limits, Pool, WorkerDb};

use crate::*;

/// A table `name (id, v)` with one row.
async fn table(db: &WorkerDb) -> String {
    let name = unique("schema");
    shared(db, &format!("CREATE TABLE {name} (id int8, v int4)")).await;
    shared(db, &format!("INSERT INTO {name} VALUES (1, 7)")).await;
    name
}

/// Changes the type of `v`, by another pool.
async fn change(table: &str, ty: &str) {
    let pool = pool_of(1, Limits::default());
    let db = pool.worker();
    let text = format!("ALTER TABLE {table} ALTER COLUMN v TYPE {ty}");
    shared(&db, &text).await;
    drop(db);
    done(pool).await;
}

async fn end(pool: Pool, db: WorkerDb, table: &str) {
    shared(&db, &format!("DROP TABLE {table}")).await;
    drop(db);
    done(pool).await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn on_the_lane_nobody_notices() {
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        let db = pool.worker();
        let table = table(&db).await;
        let read = format!("SELECT v FROM {table}");
        for _ in 0..2 {
            let rows = shared(&db, &read).await;
            assert_eq!(rows.row(0).unwrap().get(0), Some(&7_i32.to_be_bytes()[..]));
        }
        change(&table, "int8").await;

        // Sixteen in one pipe, all on the plan that is out of date.
        let mut reads = tokio::task::JoinSet::new();
        for _ in 0..16 {
            let (db, read) = (db.clone(), read.clone());
            reads.spawn_local(async move { number(&db, &read).await });
        }
        while let Some(value) = reads.join_next().await {
            assert_eq!(value.unwrap(), 7);
        }
        assert_eq!(pool.stats().sent_again, 16);
        // Once: what was prepared after the first of them was met stays.
        let prepared = pool.stats().statements_prepared;
        assert_eq!(number(&db, &read).await, 7);
        assert_eq!(pool.stats().statements_prepared, prepared);
        assert_eq!(pool.stats().sent_again, 16);

        // Another column, which the query leaves out, changes nothing for it.
        shared(&db, &format!("ALTER TABLE {table} ADD COLUMN w text")).await;
        assert_eq!(number(&db, &read).await, 7);
        assert_eq!(pool.stats().sent_again, 16);
        assert_eq!(pool.stats().opened, 1);
        end(pool, db, &table).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn in_a_first_flight_nobody_notices() {
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        let db = pool.worker();
        let table = table(&db).await;
        let read = format!("SELECT v FROM {table}");
        shared(&db, &read).await;
        for (ty, with_begin) in [("int8", true), ("int4", false), ("int8", false)] {
            change(&table, ty).await;
            let flight = match with_begin {
                true => begin(&[&read, "SELECT 5::int8"]),
                false => flight(&[&read, "SELECT 5::int8"]),
            };
            let mut lease = db.lease(soon()).await.unwrap();
            let reply = send(&mut lease, &flight).await;
            let len = reply.results()[0]
                .rows()
                .row(0)
                .unwrap()
                .get(0)
                .unwrap()
                .len();
            assert_eq!(len, if ty == "int8" { 8 } else { 4 });
            let expected = match with_begin {
                true => TxStatus::InTransaction,
                false => TxStatus::Idle,
            };
            assert_eq!(reply.status(), expected);
            assert_eq!(lease.status(), expected);
            lease.keep_session();
        }
        assert_eq!(pool.stats().sent_again, 3);
        end(pool, db, &table).await;
    })
    .await;
}

/// Later in a transaction the error goes up, since the transaction cannot be
/// saved; and a turn that then runs again meets no other connection with an
/// old plan.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn inside_a_transaction_it_goes_up_once() {
    on_worker(async {
        let pool = pool_of(4, Limits::default());
        let db = pool.worker();
        let table = table(&db).await;
        let read = format!("SELECT v FROM {table}");
        // Three connections prepare it.
        let mut leases = Vec::new();
        for _ in 0..3 {
            let mut lease = db.lease(soon()).await.unwrap();
            send(&mut lease, &flight(&[&read])).await;
            lease.keep_session();
            leases.push(lease);
        }
        drop(leases);
        change(&table, "int8").await;

        let turn = async || {
            let mut lease = db.lease(soon()).await.unwrap();
            send(&mut lease, &begin(&["SELECT 1::int8"])).await;
            let reply = lease.send(&flight(&[&read]), soon()).await;
            let status = lease.status();
            lease.keep_session();
            // Kept until the end, so that each turn has another connection.
            (reply, status, lease)
        };
        let (reply, status, _first) = turn().await;
        let failure = reply.failure().unwrap();
        assert_eq!(failure.error().code().unwrap().as_str(), "0A000");
        assert_eq!(failure.kind(), ErrorKind::Other);
        assert_eq!(status, TxStatus::Failed);
        for _ in 0..2 {
            let (reply, ..) = turn().await;
            assert_eq!(int8s(&reply), [7], "{:?}", reply.failure());
        }
        assert_eq!(pool.stats().sent_again, 0);
        drop(_first);
        end(pool, db, &table).await;
    })
    .await;
}

/// The same code, raised by a statement that has already stored something:
/// that is its own error, and it is not run again.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn a_procedure_that_commits_and_raises_the_code_runs_once() {
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        let db = pool.worker();
        let table = table(&db).await;
        for code in ["0A000", "26000"] {
            let procedure = unique("raises");
            shared(
                &db,
                &format!(
                    "CREATE PROCEDURE {procedure}() LANGUAGE plpgsql AS $$ BEGIN \
                     INSERT INTO {table} VALUES (2, 0); COMMIT; \
                     RAISE EXCEPTION 'cached plan must not change result type' \
                     USING ERRCODE = '{code}'; END $$"
                ),
            )
            .await;
            let call = format!("CALL {procedure}()");
            let count = format!("SELECT count(*) FROM {table}");
            let mut stored = number(&db, &count).await;
            // First while it is prepared, then prepared; on the lane, and as
            // the first flight of a lease.
            for on_lane in [true, true, false, false] {
                let failure = if on_lane {
                    let result = db.run_shared(&single(&call, &[]), soon()).await;
                    result.unwrap_err()
                } else {
                    let mut lease = db.lease(soon()).await.unwrap();
                    let reply = lease.send(&flight(&[&call]), soon()).await;
                    lease.keep_session();
                    reply.failure().unwrap().clone()
                };
                assert_eq!(failure.error().code().unwrap().as_str(), code);
                stored += 1;
                assert_eq!(number(&db, &count).await, stored, "once each time");
            }
            shared(&db, &format!("DROP PROCEDURE {procedure}")).await;
        }
        assert_eq!(pool.stats().sent_again, 0);
        assert_eq!(pool.stats().statements_dropped, 0, "no cache was touched");
        end(pool, db, &table).await;
    })
    .await;
}

/// A statement can end the transaction that the flight began, by its text.
/// So once one was answered, nothing is sent again.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn a_first_flight_that_has_committed_by_a_text_runs_once() {
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        let db = pool.worker();
        let table = table(&db).await;
        let read = format!("SELECT v FROM {table}");
        shared(&db, &read).await;
        change(&table, "int8").await;

        let insert = format!("INSERT INTO {table} VALUES (2, 0)");
        let mut lease = db.lease(soon()).await.unwrap();
        let sent = begin(&[&insert, "COMMIT", &read]);
        let reply = lease.send(&sent, soon()).await;
        let failure = reply.failure().unwrap();
        assert_eq!(failure.step(), 3);
        assert_eq!(failure.error().code().unwrap().as_str(), "0A000");
        drop(lease);
        let count = number(&db, &format!("SELECT count(*) FROM {table}")).await;
        assert_eq!(count, 2, "stored once");
        assert_eq!(pool.stats().sent_again, 0);
        end(pool, db, &table).await;
    })
    .await;
}

/// The names of a cache that is full are used once each, and the server
/// keeps no more than the cache does.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn the_server_forgets_what_the_cache_forgets() {
    on_worker(async {
        let mut limits = Limits::default();
        limits.statements = 4;
        let pool = pool_of(1, limits);
        let db = pool.worker();
        let kept = "SELECT count(*) FROM pg_prepared_statements";
        for round in 0..3 {
            for n in 0..10_i64 {
                let text = format!("SELECT {n}::int8");
                assert_eq!(number(&db, &text).await, n);
            }
            // With the one that counts, and one that its preparing drove out
            // and the next flight closes.
            let count = number(&db, kept).await;
            assert!((4..=5).contains(&count), "round {round}: {count}");
        }
        // A session that lost its names by the holder's own doing.
        let mut lease = db.lease(soon()).await.unwrap();
        send(&mut lease, &flight(&["DEALLOCATE ALL"])).await;
        lease.keep_session();
        drop(lease);
        assert_eq!(number(&db, "SELECT 9::int8").await, 9);
        assert_eq!(number(&db, kept).await, 2);
        assert_eq!(pool.stats().sent_again, 1);
        drop(db);
        done(pool).await;
    })
    .await;
}
