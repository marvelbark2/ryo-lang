//! Many clients and few connections. What is checked is counted: time is
//! only a bound.

use std::sync::Barrier;

use ryo_pg::api::{AcquireError, Database, ErrorKind};
use ryo_pg::pool::Limits;

use super::crossing::worker;
use crate::*;

/// While the database keeps up, nobody fails for want of a connection.
#[test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
fn two_hundred_clients_and_ten_connections() {
    const WORKERS: usize = 4;
    const CLIENTS: usize = 50;
    const ROUNDS: i64 = 50;
    let name = unique("ryo_load");
    let pool = named_pool(&name, 10, Limits::default());
    // The clients are done; what they left behind was looked at.
    let done_here = Arc::new(Barrier::new(WORKERS + 1));
    let looked_at = Arc::new(Barrier::new(WORKERS + 1));
    let workers: Vec<_> = (0..WORKERS)
        .map(|_| {
            let (pool, done_here, looked_at) =
                (pool.clone(), Arc::clone(&done_here), Arc::clone(&looked_at));
            worker(move || async move {
                let db = pool.worker();
                let mut clients = tokio::task::JoinSet::new();
                for client in 0..CLIENTS {
                    clients.spawn_local(rounds(db.clone(), client as i64, ROUNDS));
                }
                while let Some(client) = clients.join_next().await {
                    client.unwrap();
                }
                // Not before the last lease is ready again, whose reset runs
                // on this thread.
                until("everything is free", || {
                    let stats = pool.stats();
                    stats.free == stats.open
                })
                .await;
                done_here.wait();
                looked_at.wait();
            })
        })
        .collect();

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let mut admin = Admin::new().await;
        let expected = (WORKERS * CLIENTS) as u64 * ROUNDS as u64;
        let mut most = 0;
        loop {
            most = most.max(admin.sessions(&name).await);
            let stats = pool.stats();
            assert!(stats.open + stats.opening <= stats.bound);
            if stats.leases_granted == expected && stats.free == stats.open {
                break;
            }
            // A client that failed has ended its thread.
            assert!(!workers.iter().any(|worker| worker.is_finished()));
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!((1..=10).contains(&most), "{most} sessions at once");
    });
    done_here.wait();
    let stats = pool.stats();
    looked_at.wait();
    for worker in workers {
        worker.join().unwrap();
    }
    let all = (WORKERS * CLIENTS) as u64 * ROUNDS as u64;
    assert_eq!((stats.leases_granted, stats.shared_statements), (all, all));
    assert!(stats.opened <= 10, "{} opened", stats.opened);
    assert_eq!((stats.waiting, stats.free), (0, stats.open));
    assert_eq!((stats.overtakings, stats.waits_expired), (0, 0));
    assert_eq!((stats.lost, stats.closed_at_return), (0, 0));
    assert_eq!((stats.attempts_failed, stats.cancel_requests), (0, 0));
}

/// One client: a shared read, and a transaction that holds its lease for
/// about two milliseconds.
async fn rounds(db: WorkerDb, client: i64, rounds: i64) {
    let deadline = || in_ms(30_000);
    let read = single("SELECT $1::int8", &[client]);
    let (first, first_params) = bigints("SELECT $1::int8 + 1", &[client]);
    let (second, second_params) = bigints("SELECT pg_sleep(0.002)::text", &[]);
    for round in 0..rounds {
        let result = db.run_shared(&read, deadline()).await.unwrap();
        assert_eq!(int8(result.rows()), client);

        let mut lease = db.lease(deadline()).await.unwrap();
        let mut flight = Flight::new();
        flight.begin(READ_COMMITTED).unwrap();
        flight.execute(&first, &first_params).unwrap();
        let reply = lease.send(&flight, deadline()).await;
        assert_eq!(int8s(&reply), [client + 1], "{:?}", reply.failure());
        flight.clear();
        flight.execute(&second, &second_params).unwrap();
        let reply = lease.send(&flight, deadline()).await;
        assert!(reply.is_ok(), "{:?}", reply.failure());
        let reply = lease.send(&commit(), deadline()).await;
        assert!(reply.committed(), "{:?}", reply.failure());
        // Both kinds of return.
        if round % 2 == 0 {
            lease.keep_session();
        }
    }
}

/// A database that does not keep up: every wait ends at its deadline.
#[test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
fn every_connection_is_busy() {
    let name = unique("ryo_busy");
    let pool = named_pool(&name, 10, Limits::default());
    let (busy, wait_busy) = std::sync::mpsc::channel();
    let (over, wait_over) = std::sync::mpsc::channel::<()>();
    let a = worker({
        let (pool, name) = (pool.clone(), name.clone());
        move || async move {
            let db = pool.worker();
            let mut leases = Vec::new();
            for _ in 0..9 {
                let mut lease = db.lease(soon()).await.unwrap();
                send(&mut lease, &begin(&["SELECT 1::int8"])).await;
                leases.push(lease);
            }
            let front = tokio::task::spawn_local({
                let (db, sleep) = (db.clone(), single("SELECT pg_sleep(600)::text", &[]));
                async move { db.run_shared(&sleep, Deadline::NONE).await }
            });
            let mut admin = Admin::new().await;
            admin.until_waiting(&name, "PgSleep").await;
            busy.send(()).unwrap();
            until("the waits are over", || wait_over.try_recv().is_ok()).await;
            // The server would go on with it.
            let pid = admin
                .number(&format!(
                    "SELECT pid::int8 FROM pg_stat_activity \
                     WHERE application_name = '{name}' AND wait_event = 'PgSleep'"
                ))
                .await;
            admin.terminate(pid).await;
            let failure = front.await.unwrap().unwrap_err();
            assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        }
    });
    let b = worker({
        let pool = pool.clone();
        move || async move {
            wait_busy.recv().unwrap();
            let db = pool.worker();
            let mut waits = tokio::task::JoinSet::new();
            for number in 0..50_u64 {
                let db = db.clone();
                let after = Duration::from_millis(50 + number * 450 / 49);
                waits.spawn_local(async move {
                    let began = Instant::now();
                    let deadline = Deadline::after(began, after);
                    if number % 2 == 0 {
                        let refused = db.lease(deadline).await.unwrap_err();
                        assert!(matches!(refused, AcquireError::DeadlinePassed));
                    } else {
                        let read = single("SELECT 1::int8", &[]);
                        let failure = db.run_shared(&read, deadline).await.unwrap_err();
                        assert_eq!(failure.kind(), ErrorKind::Cancelled);
                        assert!(!failure.is_in_doubt());
                    }
                    let took = began.elapsed();
                    assert!(took >= after, "{took:?}, not {after:?}");
                    assert!(took < after + Duration::from_secs(5), "{took:?}");
                });
            }
            while let Some(wait) = waits.join_next().await {
                wait.unwrap();
            }
            let stats = pool.stats();
            assert_eq!((stats.waiting, stats.waits_expired), (0, 50));
            assert_eq!((stats.leased, stats.lanes, stats.opened), (9, 1, 10));
            over.send(()).unwrap();
        }
    });
    b.join().unwrap();
    a.join().unwrap();
    assert_eq!(pool.stats().overtakings, 0);
}
