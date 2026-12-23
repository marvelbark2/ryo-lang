//! Backends that an administrator ends.

use ryo_pg::api::{Database, ErrorKind, Lease, TxStatus};
use ryo_pg::pool::Limits;

use crate::*;

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn while_it_is_free_nobody_notices() {
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        let db = pool.worker();
        let mut admin = Admin::new().await;
        for round in 0..3 {
            let pid = number(&db, "SELECT pg_backend_pid()::int8").await;
            until("it is free", || pool.stats().free == 1).await;
            admin.terminate(pid).await;
            if round % 2 == 0 {
                assert_eq!(number(&db, "SELECT 5::int8").await, 5);
            } else {
                let mut lease = db.lease(soon()).await.unwrap();
                let reply = send(&mut lease, &begin(&["SELECT 5::int8"])).await;
                assert_eq!(int8s(&reply), [5]);
            }
        }
        assert_eq!((pool.stats().lost, pool.stats().opened), (3, 4));
        drop(db);
        done(pool).await;
    })
    .await;
}

#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn while_the_lane_waits_for_replies() {
    on_worker(async {
        let name = unique("ryo_pool");
        let mut limits = Limits::default();
        limits.slow = Duration::from_secs(30);
        let pool = named_pool(&name, 1, limits);
        let db = pool.worker();
        let mut admin = Admin::new().await;
        let pid = number(&db, "SELECT pg_backend_pid()::int8").await;
        let run = |text: &str| {
            let (db, single) = (db.clone(), single(text, &[]));
            tokio::task::spawn_local(async move { db.run_shared(&single, soon()).await })
        };
        let front = run("SELECT pg_sleep(600)::text");
        let behind = run("SELECT 1::int8");
        admin.until_waiting(&name, "PgSleep").await;
        admin.terminate(pid).await;
        for sent in [front, behind] {
            let failure = sent.await.unwrap().unwrap_err();
            assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{failure:?}");
            assert_eq!((failure.is_in_doubt(), failure.step()), (true, 0));
        }
        assert_eq!(number(&db, "SELECT 6::int8").await, 6);
        assert_eq!(pool.stats().cancel_requests, 0);
        drop(db);
        done(pool).await;
    })
    .await;
}

/// From the first answer on the loss is the turn's.
#[tokio::test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
async fn in_a_transaction() {
    on_worker(async {
        let pool = pool_of(1, Limits::default());
        let db = pool.worker();
        let mut admin = Admin::new().await;
        let mut lease = db.lease(soon()).await.unwrap();
        send(&mut lease, &begin(&["SELECT 1::int8"])).await;
        let pid = pid(&mut lease).await;
        admin.terminate(pid).await;
        for _ in 0..2 {
            let reply = lease.send(&flight(&["SELECT 2::int8"]), soon()).await;
            let failure = reply.failure().unwrap();
            assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
            assert_eq!(lease.status(), TxStatus::Broken);
        }
        let mut next = db.lease(soon()).await.unwrap();
        send(&mut next, &begin(&["SELECT 1::int8"])).await;
        drop((lease, next, db));
        done(pool).await;
    })
    .await;
}
