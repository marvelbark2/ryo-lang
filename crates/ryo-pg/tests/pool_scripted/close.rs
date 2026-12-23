//! The end of the pool, met in each state.

use ryo_pg::api::{AcquireError, Database, Deadline, ErrorKind, Lease, TxStatus};
use ryo_pg::pool::Pool;

use crate::stage::{End, Session, Stage};
use crate::*;

const NONE: Deadline = Deadline::NONE;

/// Limits under which breaking off takes no time to speak of.
fn brisk() -> Limits {
    let mut limits = patient();
    limits.grace = Duration::from_millis(100);
    limits
}

fn close(pool: &Pool, deadline: Deadline) -> JoinHandle<()> {
    let pool = pool.clone();
    tokio::task::spawn_local(async move { pool.close(deadline).await })
}

fn assert_nothing_left(pool: &Pool) {
    let stats = pool.stats();
    assert_eq!((stats.open, stats.opening, stats.waiting), (0, 0, 0));
}

async fn leased(stage: &mut Stage, db: &WorkerDb) -> (PoolLease, Session) {
    let waiting = lease(db, NONE);
    let session = stage.session().await;
    (soon(waiting).await.unwrap().unwrap(), session)
}

/// Free connections say goodbye, and whoever comes is told.
#[tokio::test]
async fn with_a_free_connection() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, brisk());
        let db = pool.worker();
        let (mut held, session) = leased(&mut stage, &db).await;
        held.keep_session();
        drop(held);
        let closing = close(&pool, NONE);
        assert!(session.gone().await, "with a goodbye");
        soon(closing).await.unwrap();
        assert_nothing_left(&pool);

        assert!(matches!(db.lease(NONE).await, Err(AcquireError::Closed)));
        let late = failure(shared(&db, "LATE", NONE)).await;
        assert_eq!(
            (late.kind(), late.is_in_doubt()),
            (ErrorKind::ConnectionLost, false)
        );
        let late = db.describe(&statement("LATE"), NONE).await.unwrap_err();
        assert_eq!(
            (late.kind(), late.is_in_doubt()),
            (ErrorKind::ConnectionLost, false)
        );
        assert!(pool.check(NONE).await.is_err());
        // A worker that is made now is of no use, and no harm.
        let other = pool.worker();
        assert!(matches!(other.lease(NONE).await, Err(AcquireError::Closed)));
        soon(pool.close(NONE)).await;
        assert_eq!(pool.stats().lost, 0);
        stage.nobody_else().await;
    })
    .await;
}

/// A pool that was never used, or never had a worker.
#[tokio::test]
async fn with_nothing_at_all() {
    on_worker(async {
        let stage = Stage::open().await;
        let pool = stage.pool(1, brisk());
        soon(pool.close(NONE)).await;
        let pool = stage.pool(1, brisk());
        let _db = pool.worker();
        soon(pool.close(NONE)).await;
        assert_nothing_left(&pool);
    })
    .await;
}

/// What was handed to a lane is finished, and what was not is refused; so is
/// everybody in the queue.
#[tokio::test]
async fn with_statements_on_a_lane_and_others_waiting() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = brisk();
        limits.pipe = 1;
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let sent = shared(&db, "SENT", NONE);
        let mut session = stage.session().await;
        let heard = session.expect(&["SENT"]).await;
        let unsent = shared(&db, "UNSENT", NONE);
        let waiting = lease(&db, NONE);
        settle().await;
        let closing = close(&pool, NONE);
        let unsent = failure(unsent).await;
        assert_eq!(
            (unsent.kind(), unsent.is_in_doubt()),
            (ErrorKind::ConnectionLost, false)
        );
        assert!(matches!(
            soon(waiting).await.unwrap(),
            Err(AcquireError::Closed)
        ));
        assert!(!closing.is_finished());
        session.answer(&heard, &[End::Row(1)]).await;
        assert_eq!(number(sent).await, 1);
        assert!(session.gone().await);
        soon(closing).await.unwrap();
        assert_nothing_left(&pool);
        stage.nobody_else().await;
    })
    .await;
}

/// A lane whose statement does not end: broken off at the deadline, without
/// a request.
#[tokio::test]
async fn with_a_statement_that_does_not_end() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, brisk());
        let db = pool.worker();
        let endless = shared(&db, "ENDLESS", NONE);
        let mut session = stage.session().await;
        session.expect(&["ENDLESS"]).await;
        let closing = close(&pool, in_ms(20));
        let failure = failure(endless).await;
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::ConnectionLost, true)
        );
        soon(closing).await.unwrap();
        assert!(!session.gone().await);
        assert_nothing_left(&pool);
        assert_eq!(pool.stats().cancel_requests, 0);
        stage.nobody_else().await;
    })
    .await;
}

/// A lease that goes on until it is returned: its transaction commits.
#[tokio::test]
async fn with_a_lease_that_is_returned_in_time() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, brisk());
        let db = pool.worker();
        let (held, mut session) = leased(&mut stage, &db).await;
        let sent = send(held, begin(&["FIRST"]), NONE);
        let heard = session.flight().await;
        session.answer(&heard, &[End::Row(1)]).await;
        let (held, _) = soon(sent).await.unwrap();
        let closing = close(&pool, in_ms(10_000));
        settle().await;

        let sent = send(held, commit(), NONE);
        let heard = session.expect(&["COMMIT"]).await;
        session.answer(&heard, &[]).await;
        let (held, reply) = soon(sent).await.unwrap();
        assert!(reply.committed());
        assert!(!closing.is_finished());
        drop(held);
        session.discard().await;
        assert!(session.gone().await);
        soon(closing).await.unwrap();
        assert_nothing_left(&pool);
        stage.nobody_else().await;
    })
    .await;
}

/// A lease whose flight runs at the deadline: the request, and the reply is
/// lost.
#[tokio::test]
async fn with_a_flight_of_a_lease_under_way() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, brisk());
        let db = pool.worker();
        let (held, mut session) = leased(&mut stage, &db).await;
        let sent = send(held, begin(&["LONG"]), NONE);
        session.flight().await;
        let closing = close(&pool, in_ms(20));
        let request = stage.cancel().await;
        assert_eq!(request.session, session.number);
        request.finish();
        let (mut held, reply) = soon(sent).await.unwrap();
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::ConnectionLost, true)
        );
        soon(closing).await.unwrap();
        assert!(!session.gone().await);
        assert_nothing_left(&pool);
        assert_eq!(held.status(), TxStatus::Broken);
        let reply = held.send(&flight(&["MORE"]), NONE).await;
        assert!(!reply.failure().unwrap().is_in_doubt());
        drop(held);
        stage.nobody_else().await;
    })
    .await;
}

/// The same with a `COMMIT` in the flight: no request, which would undo it.
#[tokio::test]
async fn with_a_commit_under_way() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, brisk());
        let db = pool.worker();
        let (held, mut session) = leased(&mut stage, &db).await;
        let mut flight = begin(&["LAST"]);
        flight.commit().unwrap();
        let sent = send(held, flight, NONE);
        let heard = session.flight().await;
        assert_eq!(heard.texts().last(), Some(&"COMMIT"));
        let closing = close(&pool, in_ms(20));
        let (_held, reply) = soon(sent).await.unwrap();
        assert!(reply.commit_in_doubt());
        soon(closing).await.unwrap();
        assert!(!session.gone().await);
        assert_nothing_left(&pool);
        assert_eq!(pool.stats().cancel_requests, 0);
        stage.nobody_else().await;
    })
    .await;
}

/// A lease that awaits nothing at the deadline is not waited for: it closes
/// its connection when it is next used, or dropped.
#[tokio::test]
async fn with_a_lease_that_sends_nothing() {
    for by_use in [true, false] {
        on_worker(async {
            let mut stage = Stage::open().await;
            let pool = stage.pool(1, brisk());
            let db = pool.worker();
            let (held, mut session) = leased(&mut stage, &db).await;
            let sent = send(held, begin(&["FIRST"]), NONE);
            let heard = session.flight().await;
            session.answer(&heard, &[End::Row(1)]).await;
            let (mut held, _) = soon(sent).await.unwrap();
            soon(pool.close(in_ms(20))).await;
            assert_eq!((pool.stats().open, pool.stats().leased), (1, 1));
            assert!(session.is_silent().await);
            if by_use {
                let reply = held.send(&flight(&["MORE"]), NONE).await;
                let failure = reply.failure().unwrap();
                assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
                assert!(!failure.is_in_doubt());
                assert_eq!(held.status(), TxStatus::Broken);
            } else {
                drop(held);
            }
            assert!(!session.gone().await);
            assert_nothing_left(&pool);
            stage.nobody_else().await;
        })
        .await;
    }
}

/// While a connection is being made ready, and while one is being opened.
#[tokio::test]
async fn with_a_return_and_an_opening_under_way() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(2, brisk());
        let db = pool.worker();
        let (held, mut session) = leased(&mut stage, &db).await;
        let read = shared(&db, "READ", NONE);
        let knocking = stage.knock().await;
        drop(held);
        let heard = session.expect(&["DISCARD ALL"]).await;
        let closing = close(&pool, NONE);
        // The opening is given up, the return is finished.
        assert!(!failure(read).await.is_in_doubt());
        assert!(!knocking.gone().await);
        assert!(!closing.is_finished());
        session.answer(&heard, &[]).await;
        assert!(session.gone().await);
        soon(closing).await.unwrap();
        assert_nothing_left(&pool);
        stage.nobody_else().await;
    })
    .await;
}

/// A return that does not end.
#[tokio::test]
async fn with_a_return_that_does_not_end() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, brisk());
        let db = pool.worker();
        let (held, mut session) = leased(&mut stage, &db).await;
        drop(held);
        session.expect(&["DISCARD ALL"]).await;
        let closing = close(&pool, in_ms(20));
        stage.cancel().await.finish();
        assert!(!session.gone().await);
        soon(closing).await.unwrap();
        assert_nothing_left(&pool);
        stage.nobody_else().await;
    })
    .await;
}

/// The attempts of a pool whose database is down end with it.
#[tokio::test]
async fn while_the_database_is_down() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = brisk();
        limits.patience = Duration::from_millis(20);
        limits.first_pause = Duration::from_millis(5);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        stage.go_down();
        assert!(matches!(
            soon(db.lease(NONE)).await,
            Err(AcquireError::Failed(_))
        ));
        soon(pool.close(NONE)).await;
        assert_nothing_left(&pool);
        let failed = pool.stats().attempts_failed;
        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(pool.stats().attempts_failed, failed);
        assert!(matches!(db.lease(NONE).await, Err(AcquireError::Closed)));
    })
    .await;
}

/// From a thread that is no worker, with two workers that go on.
#[test]
fn from_another_thread() {
    let (tell, told) = std::sync::mpsc::channel::<Pool>();
    let worker = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(on_worker(async {
            let mut stage = Stage::open().await;
            let pool = stage.pool(1, brisk());
            let db = pool.worker();
            let (held, mut session) = leased(&mut stage, &db).await;
            let sent = send(held, begin(&["FIRST"]), NONE);
            let heard = session.flight().await;
            session.answer(&heard, &[End::Row(1)]).await;
            let (held, _) = soon(sent).await.unwrap();
            tell.send(pool.clone()).unwrap();
            until(|| pool.stats().open == 0 || held.status() == TxStatus::InTransaction).await;
            let refused = loop {
                match db.lease(in_ms(5)).await {
                    Err(AcquireError::DeadlinePassed) => {}
                    other => break other,
                }
            };
            assert!(matches!(refused, Err(AcquireError::Closed)));
            drop(held);
            let heard = session.expect(&["ROLLBACK"]).await;
            session.answer(&heard, &[]).await;
            session.discard().await;
            assert!(session.gone().await);
        }));
    });
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let pool = told.recv().unwrap();
    runtime.block_on(soon(pool.close(NONE)));
    assert_nothing_left(&pool);
    worker.join().unwrap();
}
