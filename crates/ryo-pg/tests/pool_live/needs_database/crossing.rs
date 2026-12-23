//! A connection used on another thread than the one whose runtime holds its
//! socket.

use std::sync::atomic::AtomicBool;
use std::sync::mpsc::channel;

use ryo_pg::api::Database;
use ryo_pg::pool::Limits;

use crate::*;

/// Runs `work` on a thread of its own, as a worker.
pub fn worker<F: Future<Output = ()>>(
    work: impl FnOnce() -> F + Send + 'static,
) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(on_worker(async { work().await }));
        // As a worker does that ends in order.
        runtime.shutdown_timeout(Duration::from_secs(5));
    })
}

/// Opened on A and used on B while a turn computes on A: the answer comes
/// when that turn ends, and is no error.
#[test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
fn used_on_one_worker_while_the_opener_computes() {
    let pool = pool_of(1, Limits::default());
    let (opened, wait_opened) = channel();
    let (waits, wait_waits) = channel();
    let (answered, wait_answered) = channel();
    let over = Arc::new(AtomicBool::new(false));

    let a = worker({
        let (pool, over) = (pool.clone(), Arc::clone(&over));
        move || async move {
            let db = pool.worker();
            number(&db, "SELECT 1::int8").await;
            until("the connection is free", || pool.stats().free == 1).await;
            opened.send(()).unwrap();
            // Its turn: nothing else on this thread runs, the runtime's
            // driver included.
            wait_waits.recv().unwrap();
            let began = Instant::now();
            while began.elapsed() < Duration::from_millis(200) {
                std::hint::spin_loop();
            }
            over.store(true, Ordering::SeqCst);
            // Its runtime goes on: from now on it turns its driver.
            until("the other worker is done", || {
                wait_answered.try_recv().is_ok()
            })
            .await;
        }
    });
    let b = worker({
        let (pool, over) = (pool.clone(), Arc::clone(&over));
        move || async move {
            wait_opened.recv().unwrap();
            let db = pool.worker();
            let mut lease = db.lease(soon()).await.unwrap();
            waits.send(()).unwrap();
            let reply = send(&mut lease, &flight(&["SELECT pg_sleep(0.02)::text"])).await;
            assert!(reply.is_ok());
            assert!(over.load(Ordering::SeqCst), "before the turn on A was over");
            // And as often as one likes.
            for value in 0..20 {
                let text = format!("SELECT {value}::int8");
                let reply = send(&mut lease, &flight(&[&text])).await;
                assert_eq!(int8s(&reply), [value]);
            }
            lease.keep_session();
            drop(lease);
            assert_eq!(number(&db, "SELECT 1::int8").await, 1);
            answered.send(()).unwrap();
            assert_eq!(pool.stats().opened, 1);
        }
    });
    b.join().unwrap();
    a.join().unwrap();
    assert_eq!(pool.stats().overtakings, 0);
}

/// The opener ends: its connections go with its runtime, and the other
/// workers go on with others.
#[test]
#[ignore = "needs PostgreSQL: set RYO_TEST_DATABASE_URL"]
fn the_opener_ends() {
    let pool = pool_of(2, Limits::default());
    let (opened, wait_opened) = channel();
    let (goes, wait_goes) = channel::<()>();
    let a = worker({
        let pool = pool.clone();
        move || async move {
            let db = pool.worker();
            number(&db, "SELECT 1::int8").await;
            until("the connection is free", || pool.stats().free == 1).await;
            opened.send(()).unwrap();
            let gone = || wait_goes.try_recv().is_ok();
            until("the other worker holds the connection", gone).await;
        }
    });
    let b = worker({
        let pool = pool.clone();
        move || async move {
            wait_opened.recv().unwrap();
            let db = pool.worker();
            let mut held = db.lease(soon()).await.unwrap();
            assert_eq!(pool.stats().opened, 1, "the one of A");
            goes.send(()).unwrap();
            a.join().unwrap();
            // Its socket went with A's runtime. Nothing was sent on it yet,
            // so the lease takes another one.
            assert_eq!(pid(&mut held).await, pid(&mut held).await);
            held.keep_session();
            drop(held);
            assert_eq!(number(&db, "SELECT 2::int8").await, 2);
            assert_eq!(pool.stats().opened, 2);
            drop(db);
            done(pool).await;
        }
    });
    b.join().unwrap();
}
