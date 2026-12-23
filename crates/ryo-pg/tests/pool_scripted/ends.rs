//! Workers that end, and futures that are dropped, before what they had begun
//! was done: whoever is left goes on.

use std::pin::pin;
use std::task::Poll;

use ryo_pg::api::{AcquireError, Database, Deadline, ErrorKind};
use ryo_pg::pool::Pool;

use crate::server::{bound, complete, described, parsed, ready, row};
use crate::stage::{Session, Stage};
use crate::*;

const NONE: Deadline = Deadline::NONE;

/// Polls once.
async fn once<F: Future>(future: std::pin::Pin<&mut F>) -> Poll<F::Output> {
    let mut future = future;
    std::future::poll_fn(|cx| Poll::Ready(future.as_mut().poll(cx))).await
}

/// Answers the two questions of `Conn::inspect_server`.
async fn introduce(session: &mut Session) {
    for value in ["170004", "153.120"] {
        assert_eq!(session.flight().await.texts().len(), 1);
        let answer = [
            parsed(),
            bound(),
            described(&[("v", 25)]),
            row(&[Some(value.as_bytes())]),
            complete("SELECT 1"),
            ready(b'I'),
        ];
        session.say(&answer.concat()).await;
    }
}

/// A worker is asked to open a connection and ends before it has begun to:
/// another worker opens one.
#[tokio::test]
async fn a_worker_that_was_to_open_and_ends_at_once() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(2, patient());
        let db = pool.worker();
        settle().await;
        {
            let mut asking = pin!(db.lease(NONE));
            assert!(once(asking.as_mut()).await.is_pending());
        }
        drop(db);
        settle().await;
        let other = pool.worker();
        let read = shared(&other, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(read).await, 1);
        drop(other);
        assert!(!session.gone().await);
        soon(pool.close(NONE)).await;
        assert_eq!((pool.stats().open, pool.stats().opening), (0, 0));
    })
    .await;
}

/// The end of a pool is given up before the goodbyes have begun, and asked
/// for once more.
#[tokio::test]
async fn an_end_of_the_pool_that_is_given_up() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let read = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(read).await, 1);
        until(|| pool.stats().free == 1).await;
        {
            let mut closing = pin!(pool.close(NONE));
            assert!(once(closing.as_mut()).await.is_pending());
        }
        soon(pool.close(NONE)).await;
        assert_eq!((pool.stats().open, pool.stats().readying), (0, 0));
        session.gone().await;
    })
    .await;
}

/// Two checks of a pool of one: the second waits for the connection of the
/// first, which does not come to be. It makes the attempt itself.
#[tokio::test]
async fn a_check_that_waits_for_another_that_fails() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let check = || {
            let pool = pool.clone();
            tokio::task::spawn_local(async move { pool.check(NONE).await })
        };
        let (first, second) = (check(), check());
        let knocking = stage.knock().await;
        settle().await;
        assert_eq!(pool.stats().waiting, 1);
        knocking.fatal("53300").await;
        assert!(soon(first).await.unwrap().is_err());
        let mut session = stage.session().await;
        introduce(&mut session).await;
        assert!(soon(second).await.unwrap().unwrap().missing().is_empty());
        assert_eq!((pool.stats().free, pool.stats().waiting), (1, 0));
        stage.nobody_else().await;
    })
    .await;
}

/// A check waits for the only connection, and the worker that has it ends.
#[tokio::test]
async fn a_check_that_waits_for_a_worker_that_ends() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let waiting = lease(&db, NONE);
        let session = stage.session().await;
        let leased = soon(waiting).await.unwrap().unwrap();
        let checking = {
            let pool = pool.clone();
            tokio::task::spawn_local(async move { pool.check(NONE).await })
        };
        settle().await;
        assert_eq!(pool.stats().waiting, 1);
        // The connection dies in its hands, and nothing else asks.
        session.fatal("57P01").await;
        settle().await;
        let (leased, _) = soon(send(leased, flight(&["READ"]), in_ms(0)))
            .await
            .unwrap();
        drop(leased);
        drop(db);
        let mut session = stage.session().await;
        introduce(&mut session).await;
        assert!(soon(checking).await.unwrap().is_ok());
    })
    .await;
}

/// The pool is full of a free connection that is dead. That says nothing of
/// the database, so the check goes on with another one.
#[tokio::test]
async fn a_check_that_is_given_a_dead_connection() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let read = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(read).await, 1);
        until(|| pool.stats().free == 1).await;
        session.fatal("57P01").await;
        let checking = {
            let pool = pool.clone();
            tokio::task::spawn_local(async move { pool.check(NONE).await })
        };
        let mut session = stage.session().await;
        introduce(&mut session).await;
        assert!(soon(checking).await.unwrap().unwrap().missing().is_empty());
        let stats = pool.stats();
        assert_eq!((stats.opened, stats.lost, stats.free), (2, 1, 1));
    })
    .await;
}

/// The end of the pool while a check is under way: it is broken off at the
/// latest at the deadline, and nothing is open afterwards.
#[tokio::test]
async fn the_pool_ends_during_a_check() {
    on_worker(async {
        // While it opens its connection.
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.grace = Duration::from_millis(100);
        let pool = stage.pool(1, limits);
        let check = |pool: &Pool| {
            let pool = pool.clone();
            tokio::task::spawn_local(async move { pool.check(NONE).await })
        };
        let checking = check(&pool);
        let knocking = stage.knock().await;
        // At once, and not when connecting has lasted too long (10 s).
        let closing = tokio::time::timeout(PATIENCE / 4, pool.close(NONE));
        assert!(closing.await.is_ok());
        assert!(soon(checking).await.unwrap().is_err());
        assert_eq!((pool.stats().open, pool.stats().opening), (0, 0));
        drop(knocking);

        // While the server is silent.
        let pool = stage.pool(1, limits);
        let checking = check(&pool);
        let mut session = stage.session().await;
        session.flight().await;
        soon(pool.close(in_ms(20))).await;
        assert_eq!((pool.stats().open, pool.stats().opening), (0, 0));
        assert!(soon(checking).await.unwrap().is_err());
        assert!(!session.gone().await);
    })
    .await;
}

/// Somebody waits outside of the `LocalSet`, which ends: they are told, as
/// one is whose statement is in the list of a lane.
#[test]
fn who_waits_outside_of_a_worker_that_ends() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    let (stage, pool, db) = local.block_on(&runtime, async {
        let stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        (stage, pool, db)
    });
    let single =
        ryo_pg::api::SingleStatement::new(&statement("READ"), &ryo_pg::api::Params::new()).unwrap();
    runtime.block_on(async {
        let mut reading = pin!(db.run_shared(&single, NONE));
        let mut asking = pin!(db.lease(NONE));
        assert!(once(reading.as_mut()).await.is_pending());
        assert!(once(asking.as_mut()).await.is_pending());
        drop(local);
        let failure = soon(reading).await.unwrap_err();
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::ConnectionLost, false)
        );
        let refused = soon(asking).await;
        assert!(matches!(refused, Err(AcquireError::Failed(_))));
        assert_eq!(pool.stats().waiting, 0);
        soon(pool.close(NONE)).await;
    });
    drop(stage);
}

/// The `LocalSet` ends with flights in the pipe of its lane: in doubt is what
/// may have left, and only that.
#[test]
fn a_worker_that_ends_with_flights_that_never_left() {
    use ryo_pg::api::{Params, SingleStatement, Statement, TypeOid};
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    // More than the sockets hold.
    let mut params = Params::new();
    params.push(TypeOid::BYTEA, Some(&vec![7; 16 << 20]));
    let big = Statement::new("BIG", [TypeOid::BYTEA]).unwrap();
    let big = SingleStatement::new(&Arc::new(big), &params).unwrap();
    let small = SingleStatement::new(&statement("SMALL"), &Params::new()).unwrap();
    let (mut stage, db) = local.block_on(&runtime, async {
        let stage = Stage::open().await;
        let db = stage.pool(1, patient()).worker();
        (stage, db)
    });
    runtime.block_on(async {
        let mut first = pin!(db.run_shared(&big, NONE));
        let mut second = pin!(db.run_shared(&small, NONE));
        assert!(once(first.as_mut()).await.is_pending());
        assert!(once(second.as_mut()).await.is_pending());
        let session = local
            .run_until(async {
                let session = stage.session().await;
                settle().await;
                session
            })
            .await;
        drop(local);
        let failure = soon(first).await.unwrap_err();
        assert!(failure.is_in_doubt());
        let failure = soon(second).await.unwrap_err();
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        assert!(!failure.is_in_doubt(), "not a byte of it has left");
        drop(session);
    });
}

/// A lease has a connection that another worker opened, and that worker ends
/// before anything is sent on it: the runtime of the socket is gone. The
/// lease goes on with a new connection, and its turn notices nothing.
#[test]
fn a_lease_whose_connection_was_opened_by_a_worker_that_ends() {
    use crate::stage::End;
    use ryo_pg::api::Lease;
    let runtime = || {
        let mut builder = tokio::runtime::Builder::new_current_thread();
        builder.enable_all().build().unwrap()
    };
    let (its, mine) = (runtime(), runtime());
    let (local, other) = (tokio::task::LocalSet::new(), tokio::task::LocalSet::new());
    let (mut stage, pool, opener, _session) = local.block_on(&its, async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let opener = pool.worker();
        let read = shared(&opener, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(read).await, 1);
        until(|| pool.stats().free == 1).await;
        stage.go_down();
        (stage, pool, opener, session)
    });
    let (db, mut leased) = other.block_on(&mine, async {
        let db = pool.worker();
        let leased = soon(db.lease(NONE)).await.unwrap();
        (db, leased)
    });
    assert_eq!(pool.stats().opened, 1, "it has that of the other worker");
    drop((opener, local));
    drop(its);
    other.block_on(&mine, async {
        stage.come_back().await;
        let sent = send(leased, flight(&["READ"]), NONE);
        let mut session = stage.session().await;
        let heard = session.expect(&["READ"]).await;
        session.answer(&heard, &[End::Row(2)]).await;
        let reply;
        (leased, reply) = soon(sent).await.unwrap();
        assert_eq!(int8(&reply.results()[0]), 2);
        assert_eq!(leased.status(), ryo_pg::api::TxStatus::Idle);
        assert_eq!((pool.stats().opened, pool.stats().lost), (2, 1));
        drop((leased, db));
    });
}

/// A lease outlives the worker's `LocalSet`. What it does then is counted
/// like everything else.
#[test]
fn a_lease_that_outlives_its_worker_still_counts() {
    use ryo_pg::api::Lease;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    let (mut stage, pool, db, mut leased, mut session) = local.block_on(&runtime, async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let waiting = lease(&db, NONE);
        let mut session = stage.session().await;
        let leased = soon(waiting).await.unwrap().unwrap();
        let sent = send(leased, begin(&["FIRST"]), NONE);
        let heard = session.flight().await;
        session.answer(&heard, &[crate::stage::End::Row(1)]).await;
        let (leased, _) = soon(sent).await.unwrap();
        (stage, pool, db, leased, session)
    });
    assert_eq!(pool.stats().statements_prepared, 1);
    drop(local);
    assert_eq!(pool.stats().statements_prepared, 1);
    // Nothing drives the worker, so a flight is stopped at once.
    runtime.block_on(async {
        let more = flight(&["FIRST"]);
        let (reply, ()) = tokio::join!(leased.send(&more, NONE), async {
            session.expect(&["FIRST"]).await;
            stage.cancel().await.finish();
        });
        assert!(reply.failure().unwrap().is_in_doubt());
    });
    assert_eq!(pool.stats().cancel_requests, 1, "while it is still there");
    drop((leased, db));
    let stats = pool.stats();
    assert_eq!((stats.cancel_requests, stats.statements_prepared), (1, 1));
    assert_eq!((stats.open, stats.leased, stats.leases_granted), (0, 0, 1));
}

/// A worker whose runtime nobody drives any more can finish nothing. After
/// the deadline the end of the pool waits for it as long as it says, and no
/// longer.
#[test]
fn the_pool_ends_beside_a_worker_that_stands_still() {
    let runtime = || {
        let mut builder = tokio::runtime::Builder::new_current_thread();
        builder.enable_all().build().unwrap()
    };
    let (still, mine) = (runtime(), runtime());
    let local = tokio::task::LocalSet::new();
    let (_stage, pool, _db, _session) = local.block_on(&still, async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.grace = Duration::from_millis(50);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        shared(&db, "LONG", NONE);
        let mut session = stage.session().await;
        session.expect(&["LONG"]).await;
        (stage, pool, db, session)
    });
    let began = Instant::now();
    mine.block_on(soon(pool.close(in_ms(20))));
    assert!(began.elapsed() >= Duration::from_millis(250));
    assert_eq!(pool.stats().lanes, 1, "nobody could take it away");
    drop(local);
    assert_eq!(pool.stats().open, 0);
}
