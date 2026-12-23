//! Statements that are stopped: at a deadline, and by the end of the pool.

use ryo_pg::api::{Database, ErrorKind, Lease, TxStatus};
use ryo_pg::pool::Limits;

use crate::*;

async fn run(db: &WorkerDb, texts: &[&str]) {
    for text in texts {
        shared(db, text).await;
    }
}

/// A statement that waits for another turn's lock is stopped at its
/// deadline, and its lease can go on.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn a_lease_that_waits_for_a_lock_until_its_deadline() {
    on_worker(async {
        let pool = pool_of(3, Limits::default());
        let db = pool.worker();
        let table = unique("locked");
        let create = format!("CREATE TABLE {table} (n int8)");
        run(&db, &[&create, &format!("INSERT INTO {table} VALUES (1)")]).await;
        let update = format!("UPDATE {table} SET n = n + 1");

        let mut holder = db.lease(soon()).await.unwrap();
        send(&mut holder, &begin(&[&update])).await;
        let mut waiter = db.lease(soon()).await.unwrap();
        for _ in 0..3 {
            let reply = waiter.send(&begin(&[&update]), in_ms(30)).await;
            let failure = reply.failure().unwrap();
            assert_eq!(failure.kind(), ErrorKind::Cancelled, "{failure:?}");
            assert_eq!((failure.is_in_doubt(), failure.step()), (false, 1));
            assert_eq!(waiter.status(), TxStatus::Failed);
            let mut rollback = Flight::new();
            rollback.rollback().unwrap();
            send(&mut waiter, &rollback).await;
        }
        // The lane's connection is there before the time runs: a statement
        // that is late while one is opened was never sent, and is not in doubt.
        run(&db, &["SELECT 1::int8"]).await;
        until("a connection is free", || pool.stats().free == 1).await;
        // On the lane it is late too, and runs on until the lock is free.
        let late = db.run_shared(&single(&update, &[]), in_ms(30)).await;
        let late = late.unwrap_err();
        assert_eq!(
            (late.kind(), late.is_in_doubt()),
            (ErrorKind::Cancelled, true)
        );
        assert_eq!(pool.stats().lanes, 1);
        send(&mut holder, &commit()).await;
        until("the lane is given back", || pool.stats().lanes == 0).await;
        let n = number(&db, &format!("SELECT n FROM {table}")).await;
        assert_eq!(n, 3, "the holder's, and the late one's");
        // More, where one came before its statement had begun.
        assert!(pool.stats().cancel_requests >= 3);
        drop((holder, waiter));
        run(&db, &[&format!("DROP TABLE {table}")]).await;
        drop(db);
        done(pool).await;
    })
    .await;
}

/// The end of the pool at its deadline: what a lease runs is stopped at the
/// server too, though it waits for a lock and would not notice the socket.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn the_pool_ends_while_a_lease_waits_for_a_lock() {
    on_worker(async {
        let mut admin = Admin::new().await;
        let others = pool_of(1, Limits::default());
        let other = others.worker();
        let mut holder = other.lease(soon()).await.unwrap();
        let key = i64::from(std::process::id());
        let lock = format!("SELECT pg_advisory_xact_lock({key})::text");
        send(&mut holder, &begin(&[&lock])).await;

        let name = unique("ryo_pool");
        let pool = named_pool(&name, 1, Limits::default());
        let db = pool.worker();
        let mut lease = db.lease(soon()).await.unwrap();
        let waiting = tokio::task::spawn_local({
            let flight = begin(&[&lock]);
            async move { lease.send(&flight, Deadline::NONE).await }
        });
        admin.until_waiting(&name, "Lock").await;
        pool.close(in_ms(10)).await;
        let reply = waiting.await.unwrap();
        let failure = reply.failure().unwrap();
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{failure:?}");
        while admin.sessions(&name).await != 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        assert_eq!(pool.stats().cancel_requests, 1);
        drop((holder, other));
        done(others).await;
    })
    .await;
}

/// A commit that takes long when the pool ends: in doubt for the turn, and
/// not undone.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn the_pool_ends_while_a_commit_runs() {
    on_worker(async {
        let mut admin = Admin::new().await;
        let others = pool_of(1, Limits::default());
        let other = others.worker();
        let table = unique("committing");
        run(
            &other,
            &[
                &format!("CREATE TABLE {table} (n int8)"),
                &format!(
                    "CREATE FUNCTION {table}() RETURNS trigger LANGUAGE plpgsql \
                     AS $$ BEGIN PERFORM pg_sleep(0.3); RETURN NULL; END $$"
                ),
                &format!(
                    "CREATE CONSTRAINT TRIGGER slow AFTER INSERT ON {table} \
                     DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION {table}()"
                ),
            ],
        )
        .await;

        let name = unique("ryo_pool");
        let pool = named_pool(&name, 1, Limits::default());
        let db = pool.worker();
        let mut lease = db.lease(soon()).await.unwrap();
        let mut flight = begin(&[&format!("INSERT INTO {table} VALUES (1)")]);
        flight.commit().unwrap();
        let committing =
            tokio::task::spawn_local(async move { lease.send(&flight, Deadline::NONE).await });
        admin.until_waiting(&name, "PgSleep").await;
        pool.close(in_ms(0)).await;
        assert!(committing.await.unwrap().commit_in_doubt());
        assert_eq!(pool.stats().cancel_requests, 0);
        while admin.sessions(&name).await != 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        let stored = number(&other, &format!("SELECT count(*) FROM {table}")).await;
        assert_eq!(stored, 1);
        run(
            &other,
            &[
                &format!("DROP TABLE {table}"),
                &format!("DROP FUNCTION {table}()"),
            ],
        )
        .await;
        drop(other);
        done(others).await;
    })
    .await;
}

/// The description of a statement, beside a lease that holds the rest.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn descriptions() {
    on_worker(async {
        let pool = pool_of(2, Limits::default());
        let db = pool.worker();
        let mut lease = db.lease(soon()).await.unwrap();
        send(&mut lease, &begin(&["SELECT 1::int8"])).await;
        let text = Statement::new("SELECT $1::int8 AS n, 'a'::text AS t", []).unwrap();
        let description = db.describe(&text, soon()).await.unwrap();
        assert_eq!(description.params(), [TypeOid::INT8]);
        let names = description.columns().unwrap().iter().map(|c| c.name());
        assert_eq!(names.collect::<Vec<_>>(), ["n", "t"]);
        let text = Statement::new("SELECT nothing_like_it", []).unwrap();
        let failure = db.describe(&text, soon()).await.unwrap_err();
        assert_eq!(failure.error().code().unwrap().as_str(), "42703");
        assert_eq!((failure.step(), failure.is_in_doubt()), (0, false));
        drop((lease, db));
        done(pool).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn the_check_at_the_start() {
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        for _ in 0..2 {
            let info = pool.check(soon()).await.unwrap();
            assert_eq!(info.missing(), []);
        }
        assert_eq!((pool.stats().opened, pool.stats().free), (1, 1));
        done(pool).await;
    })
    .await;
}
