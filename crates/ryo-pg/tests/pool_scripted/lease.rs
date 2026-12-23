//! Leases: what is done when a turn stops in the middle, and when its
//! connection turns out to be dead.

use ryo_pg::api::{Database, Deadline, ErrorKind, Lease, TxStatus, TypeOid};
use ryo_pg::pool::Pool;

use crate::server::{error, parameter, ready};
use crate::stage::{End, Session, Stage, nothing_described};
use crate::*;

const NONE: Deadline = Deadline::NONE;

/// A lease whose first flight was answered, so that its connection is final.
async fn begun(stage: &mut Stage, db: &WorkerDb) -> (PoolLease, Session) {
    let waiting = lease(db, NONE);
    let mut session = stage.session().await;
    let leased = soon(waiting).await.unwrap().unwrap();
    let sent = send(leased, begin(&["FIRST"]), NONE);
    let heard = session
        .expect(&["BEGIN ISOLATION LEVEL READ COMMITTED READ WRITE", "FIRST"])
        .await;
    session.answer(&heard, &[End::Row(1)]).await;
    let (leased, reply) = soon(sent).await.unwrap();
    assert!(reply.is_ok(), "{:?}", reply.failure());
    assert_eq!(leased.status(), TxStatus::InTransaction);
    (leased, session)
}

/// So many free connections. The first is the last to be given back, and so
/// the first to be used again.
async fn free(stage: &mut Stage, db: &WorkerDb, pool: &Pool, count: u32) -> Vec<Session> {
    // A lane as well, since leases do not hold all that there may be.
    let opens = shared(db, "OPENS", NONE);
    let mut sessions = vec![stage.session().await];
    let heard = sessions[0].expect(&["OPENS"]).await;
    let mut leases = Vec::new();
    for _ in 1..count {
        let waiting = lease(db, NONE);
        sessions.push(stage.session().await);
        let mut leased = soon(waiting).await.unwrap().unwrap();
        leased.keep_session();
        leases.push(leased);
    }
    while let Some(leased) = leases.pop() {
        drop(leased);
    }
    sessions[0].answer(&heard, &[End::Row(0)]).await;
    number(opens).await;
    until(|| pool.stats().free == count).await;
    sessions
}

/// The holder goes in the middle of a flight: the request to stop it, and
/// nobody has the connection before the server has seen that request off.
#[tokio::test]
async fn a_dropped_send_is_cancelled_before_anybody_has_the_connection() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), NONE);
        let long = session.expect(&["LONG"]).await;
        let next = lease(&db, NONE);
        settle().await;
        sent.abort();

        let request = stage.cancel().await;
        assert_eq!(request.session, session.number);
        // The statement ends at once, as it happens on its own. The request
        // could still arrive.
        session.answer(&long, &[End::Row(1)]).await;
        assert!(
            session.is_silent().await,
            "nothing is sent before the request is over"
        );
        assert!(!next.is_finished());
        assert_eq!(pool.stats().readying, 1);

        request.finish();
        let heard = session.expect(&["ROLLBACK"]).await;
        session.answer(&heard, &[]).await;
        session.discard().await;
        let next = soon(next).await.unwrap().unwrap();
        assert_eq!(next.status(), TxStatus::Idle);
        let stats = pool.stats();
        assert_eq!((stats.opened, stats.cancel_requests), (1, 1));
        assert_eq!((stats.discards, stats.closed_at_return), (1, 0));
        drop(next);
        session.discard().await;
        stage.nobody_else().await;
    })
    .await;
}

/// The request fails: whether it still arrives nobody knows, so the
/// connection serves nobody any more.
#[tokio::test]
async fn a_request_that_fails_closes_the_connection() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), NONE);
        session.expect(&["LONG"]).await;
        stage.go_down();
        sent.abort();
        assert!(!session.gone().await, "without a goodbye");
        until(|| pool.stats().open == 0).await;
        assert_eq!(pool.stats().closed_at_return, 1);
    })
    .await;
}

/// A turn goes while the request that its deadline has sent is under way, and
/// nobody sees the end of that. The flight is answered, and still nothing
/// more is sent on the connection.
#[tokio::test]
async fn a_request_without_an_end_closes_the_connection() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.grace = Duration::from_millis(100);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), in_ms(100));
        let long = session.expect(&["LONG"]).await;
        let request = stage.cancel().await;
        sent.abort();
        session.answer(&long, &[End::Row(1)]).await;
        assert!(!session.gone().await, "neither a `ROLLBACK` nor a goodbye");
        until(|| pool.stats().open == 0).await;
        let stats = pool.stats();
        assert_eq!((stats.cancel_requests, stats.closed_at_return), (1, 1));
        request.finish();
        stage.nobody_else().await;
    })
    .await;
}

/// The word for the session says nothing of a transaction that is open: that
/// is rolled back, and the session stays as it is.
#[tokio::test]
async fn the_word_for_the_session_does_not_keep_a_transaction() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let (mut leased, mut session) = begun(&mut stage, &db).await;
        leased.keep_session();
        drop(leased);
        let heard = session.expect(&["ROLLBACK"]).await;
        assert_eq!(pool.stats().readying, 1);
        session.answer(&heard, &[]).await;
        until(|| pool.stats().free == 1).await;
        assert!(session.is_silent().await);
        assert_eq!(pool.stats().discards, 0);
    })
    .await;
}

/// A request that comes before the statement has begun stops nothing. The
/// second one does, and the connection goes on.
#[tokio::test]
async fn a_request_that_came_too_early_is_sent_again() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.grace = Duration::from_millis(100);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), NONE);
        let long = session.expect(&["LONG"]).await;
        sent.abort();
        stage.cancel().await.finish();
        let second = stage.cancel().await;
        assert_eq!(second.session, session.number);
        session.answer(&long, &[End::Error("57014")]).await;
        assert!(session.is_silent().await, "not before the request is over");
        second.finish();
        let heard = session.expect(&["ROLLBACK"]).await;
        session.answer(&heard, &[]).await;
        let heard = session.expect(&["DISCARD ALL"]).await;
        session.answer(&heard, &[]).await;
        until(|| pool.stats().free == 1).await;
        let stats = pool.stats();
        assert_eq!((stats.cancel_requests, stats.closed_at_return), (2, 0));
        stage.nobody_else().await;
    })
    .await;
}

/// The same at the deadline of a flight: the lease can go on.
#[tokio::test]
async fn a_request_at_the_deadline_that_came_too_early_is_sent_again() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.grace = Duration::from_millis(100);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), in_ms(30));
        let long = session.expect(&["LONG"]).await;
        stage.cancel().await.finish();
        stage.cancel().await.finish();
        session.answer(&long, &[End::Error("57014")]).await;
        let (leased, reply) = soon(sent).await.unwrap();
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::Cancelled, false)
        );
        assert_eq!(leased.status(), TxStatus::Failed);
        let stats = pool.stats();
        assert_eq!((stats.cancel_requests, stats.open), (2, 1));
        stage.nobody_else().await;
    })
    .await;
}

/// The second request cannot be sent, and the first one did its work, only
/// late: nothing can still arrive, so the reply is waited for.
#[tokio::test]
async fn a_second_request_that_never_left_closes_nothing() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.grace = Duration::from_millis(50);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), NONE);
        let long = session.expect(&["LONG"]).await;
        sent.abort();
        stage.cancel().await.finish();
        stage.go_down();
        tokio::time::sleep(Duration::from_millis(150)).await;
        session.answer(&long, &[End::Error("57014")]).await;
        let heard = session.expect(&["ROLLBACK"]).await;
        session.answer(&heard, &[]).await;
        let heard = session.expect(&["DISCARD ALL"]).await;
        session.answer(&heard, &[]).await;
        until(|| pool.stats().free == 1).await;
        let stats = pool.stats();
        assert_eq!((stats.cancel_requests, stats.closed_at_return), (1, 0));
    })
    .await;
}

/// The longest that breaking off can take: no request is seen to its end, and
/// the send is dropped while the reply is waited for a second time. The pool
/// has ended only when the last request is over too.
#[tokio::test]
async fn the_pool_ends_after_a_send_that_is_dropped_at_the_last_moment() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.grace = Duration::from_millis(200);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), in_ms(30));
        session.expect(&["LONG"]).await;
        let one = stage.cancel().await;
        let began = Instant::now();
        let closing = tokio::task::spawn_local({
            let pool = pool.clone();
            async move {
                pool.close(in_ms(1)).await;
                pool.stats()
            }
        });
        let two = stage.cancel().await;
        tokio::time::sleep_until((began + Duration::from_millis(700)).into()).await;
        sent.abort();
        let stats = soon(closing).await.unwrap();
        assert_eq!((stats.open, stats.readying), (0, 0));
        drop((one, two));
    })
    .await;
}

/// Silence after the request: the server may have been waiting for the rest
/// of the flight when it came. A second one, and then the connection goes.
#[tokio::test]
async fn silence_after_a_request_brings_a_second_one() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.ready = Duration::from_millis(50);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), NONE);
        session.expect(&["LONG"]).await;
        sent.abort();
        stage.cancel().await.finish();
        let second = stage.cancel().await;
        assert_eq!(second.session, session.number);
        assert_eq!(
            pool.stats().open,
            1,
            "not closed before the request is over"
        );
        second.finish();
        assert!(!session.gone().await);
        until(|| pool.stats().open == 0).await;
        let stats = pool.stats();
        assert_eq!((stats.cancel_requests, stats.closed_at_return), (2, 1));
        stage.nobody_else().await;
    })
    .await;
}

/// The deadline of a flight: the request, and what the server says to it is
/// the reply. The lease can go on.
#[tokio::test]
async fn the_deadline_of_a_flight_cancels_it() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), in_ms(30));
        let long = session.expect(&["LONG"]).await;
        stage.cancel().await.finish();
        session.answer(&long, &[End::Error("57014")]).await;
        let (leased, reply) = soon(sent).await.unwrap();
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::Cancelled, false)
        );
        assert_eq!(leased.status(), TxStatus::Failed);

        let sent = send(leased, crate::rollback(), NONE);
        let heard = session.expect(&["ROLLBACK"]).await;
        session.answer(&heard, &[]).await;
        let (leased, reply) = soon(sent).await.unwrap();
        assert!(reply.is_ok());
        assert_eq!(leased.status(), TxStatus::Idle);
        assert_eq!(pool.stats().cancel_requests, 1);
    })
    .await;
}

/// The same, with a server that says nothing for the time of grace.
#[tokio::test]
async fn silence_after_the_deadline_brings_a_second_request() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.grace = Duration::from_millis(100);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), in_ms(30));
        session.expect(&["LONG"]).await;
        stage.cancel().await.finish();
        stage.cancel().await.finish();
        let (mut leased, reply) = soon(sent).await.unwrap();
        // Nobody knows what became of it.
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::ConnectionLost, true)
        );
        assert_eq!(leased.status(), TxStatus::Broken);
        assert!(!session.gone().await);
        // Nothing more is sent, by any connection.
        let reply = leased.send(&flight(&["MORE"]), NONE).await;
        assert_eq!(reply.failure().unwrap().kind(), ErrorKind::ConnectionLost);
        assert!(!reply.failure().unwrap().is_in_doubt());
        assert_eq!((pool.stats().open, pool.stats().leased), (0, 0));
        stage.nobody_else().await;
    })
    .await;
}

/// A connection that died while it was free: the turn goes on with another.
#[tokio::test]
async fn a_dead_connection_is_replaced_at_the_first_flight() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(2, patient());
        let db = pool.worker();
        let mut sessions = free(&mut stage, &db, &pool, 2).await;
        let mut second = sessions.pop().unwrap();
        sessions.pop().unwrap().fatal("57P01").await;
        std::thread::sleep(Duration::from_millis(20));
        let leased = db.lease(NONE).await.unwrap();
        let sent = send(leased, begin(&["FIRST"]), NONE);
        let heard = second.flight().await;
        assert_eq!(heard.texts()[1], "FIRST");
        second.answer(&heard, &[End::Row(1)]).await;
        let (leased, reply) = soon(sent).await.unwrap();
        assert!(reply.is_ok());
        assert_eq!((pool.stats().lost, pool.stats().opened), (1, 2));

        // From the first answer on a loss is final.
        second.fatal("57P01").await;
        std::thread::sleep(Duration::from_millis(20));
        let (leased, reply) = soon(send(leased, flight(&["SECOND"]), NONE)).await.unwrap();
        assert_eq!(reply.failure().unwrap().kind(), ErrorKind::ConnectionLost);
        assert_eq!(leased.status(), TxStatus::Broken);
        assert_eq!((pool.stats().open, pool.stats().opening), (0, 0));
        stage.nobody_else().await;
    })
    .await;
}

/// Every free connection is dead, and the pool is full of them while others
/// wait: the first who had one waits in front of all who came later.
#[tokio::test]
async fn every_free_connection_is_dead_while_others_wait() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(3, patient());
        let db = pool.worker();
        let sessions = free(&mut stage, &db, &pool, 3).await;
        for session in sessions {
            session.fatal("57P01").await;
        }
        std::thread::sleep(Duration::from_millis(20));
        // Two leases of three connections; the third waits for the rule that
        // leases do not hold all, and a shared statement has the last.
        let one = db.lease(NONE).await.unwrap();
        let two = db.lease(NONE).await.unwrap();
        let three = lease(&db, NONE);
        settle().await;
        assert!(!three.is_finished());
        let read = shared(&db, "READ", NONE);
        let one = send(one, flight(&["ONE"]), NONE);
        let two = send(two, flight(&["TWO"]), NONE);

        // One session after another, each for whoever came first.
        let mut served = Vec::new();
        let mut open = Vec::new();
        for _ in 0..3 {
            let mut session = stage.session().await;
            let heard = session.flight().await;
            session.answer(&heard, &[End::Row(1)]).await;
            served.extend(heard.texts().iter().map(|text| (*text).to_owned()));
            open.push(session);
        }
        served.sort();
        assert_eq!(served, ["ONE", "READ", "TWO"]);
        assert_eq!(number(read).await, 1);
        for sent in [one, two] {
            let (leased, reply) = soon(sent).await.unwrap();
            assert!(reply.is_ok(), "{:?}", reply.failure());
            assert_eq!(leased.status(), TxStatus::Idle);
            drop(leased);
        }
        for session in &mut open {
            // Whichever two they were.
            if !session.is_silent().await {
                session.discard().await;
            }
        }
        soon(three).await.unwrap().unwrap();
        let stats = pool.stats();
        assert_eq!((stats.lost, stats.opened, stats.overtakings), (3, 6, 0));
    })
    .await;
}

/// What ends the wait for another connection ends the flight, unsent.
#[tokio::test]
async fn no_other_connection_for_a_first_flight() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.patience = Duration::from_millis(40);
        limits.first_pause = Duration::from_millis(5);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let mut sessions = free(&mut stage, &db, &pool, 1).await;
        let leased = db.lease(NONE).await.unwrap();
        sessions.pop().unwrap().fatal("57P01").await;
        std::thread::sleep(Duration::from_millis(20));

        // The deadline: nothing has happened, and the lease can go on.
        let sent = send(leased, flight(&["FIRST"]), in_ms(20));
        let knocking = stage.knock().await;
        let (leased, reply) = soon(sent).await.unwrap();
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::Cancelled, false)
        );
        assert_eq!(leased.status(), TxStatus::Idle);

        // The database is down: it cannot.
        stage.go_down();
        drop(knocking);
        let sent = send(leased, flight(&["FIRST"]), NONE);
        let (leased, reply) = soon(sent).await.unwrap();
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::ConnectionLost, false)
        );
        assert_eq!(leased.status(), TxStatus::Broken);
    })
    .await;
}

/// The connection dies between the refusal and the second sending: nothing
/// has run, and nothing was sent again.
#[tokio::test]
async fn a_second_sending_that_never_leaves() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let first = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(first).await, 1);
        let leased = soon(db.lease(NONE)).await.unwrap();
        let sent = send(leased, flight(&["READ"]), NONE);
        let heard = session.expect(&["READ"]).await;
        let mut answer = session.reply(&heard, &[End::Refused("0A000")]);
        answer.extend(error(b'E', "FATAL", "57P01", "the end"));
        session.say(&answer).await;
        let (_leased, reply) = soon(sent).await.unwrap();
        let failure = reply.failure().unwrap();
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        assert!(!failure.is_in_doubt());
        assert_eq!((pool.stats().sent_again, pool.stats().open), (0, 0));
    })
    .await;
}

/// The flight is sent for the second time, and the turn gives up while the
/// server runs it: it was sent again all the same.
#[tokio::test]
async fn a_second_sending_that_is_given_up() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let first = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(first).await, 1);
        let leased = soon(db.lease(NONE)).await.unwrap();
        let sent = send(leased, flight(&["READ"]), NONE);
        let heard = session.expect(&["READ"]).await;
        session.answer(&heard, &[End::Refused("0A000")]).await;
        let closes = session.expect(&[]).await;
        session.answer(&closes, &[]).await;
        let heard = session.expect(&["READ"]).await;
        sent.abort();
        stage.cancel().await.finish();
        session.answer(&heard, &[End::Row(1)]).await;
        session.discard().await;
        until(|| pool.stats().free == 1).await;
        assert_eq!(pool.stats().sent_again, 1);
    })
    .await;
}

/// The first statement of the first flight was prepared long ago: refused,
/// rolled back, sent once more. At any other place the error goes up.
#[tokio::test]
async fn an_out_of_date_plan_in_a_first_flight() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let first = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(first).await, 1);

        let leased = soon(db.lease(NONE)).await.unwrap();
        let sent = send(leased, begin(&["READ", "OTHER"]), NONE);
        let heard = session.flight().await;
        session.answer(&heard, &[End::Refused("0A000")]).await;
        // The closing goes ahead of whatever is sent next.
        let closes = session.expect(&[]).await;
        // (The server never came to the `Parse` of OTHER.)
        assert_eq!(closes.closed().len(), 1);
        session.answer(&closes, &[]).await;
        let heard = session.expect(&["ROLLBACK"]).await;
        session.answer(&heard, &[]).await;
        let heard = session.flight().await;
        assert_eq!(heard.names().len(), 2);
        session.answer(&heard, &[End::Row(1), End::Row(2)]).await;
        let (leased, reply) = soon(sent).await.unwrap();
        assert!(reply.is_ok(), "{:?}", reply.failure());
        assert_eq!(leased.status(), TxStatus::InTransaction);
        assert_eq!(pool.stats().sent_again, 1);

        // The second flight: the error of the turn, which has to run again.
        let sent = send(leased, flight(&["READ"]), NONE);
        let heard = session.flight().await;
        session.answer(&heard, &[End::Refused("0A000")]).await;
        let (leased, reply) = soon(sent).await.unwrap();
        assert!(!reply.is_ok());
        assert_eq!(leased.status(), TxStatus::Failed);
        drop(leased);
        let heard = session.expect(&["ROLLBACK"]).await;
        session.answer(&heard, &[]).await;
        session.discard().await;

        // A first flight whose second statement is refused.
        let first = shared(&db, "READ", NONE);
        session.serve("READ", 1).await;
        assert_eq!(number(first).await, 1);
        let leased = soon(db.lease(NONE)).await.unwrap();
        let sent = send(leased, begin(&["STORES", "READ"]), NONE);
        let heard = session.flight().await;
        let ends = [End::Row(5), End::Refused("0A000")];
        session.answer(&heard, &ends).await;
        let (leased, reply) = soon(sent).await.unwrap();
        let failure = reply.failure().unwrap();
        assert_eq!(failure.step(), 2);
        assert_eq!(failure.error().code().unwrap().as_str(), "0A000");
        assert_eq!(leased.status(), TxStatus::Failed);
        assert!(session.is_silent().await);
        assert_eq!(pool.stats().sent_again, 1);
    })
    .await;
}

/// A lease that is dropped where no task can be started, and by a thread
/// that unwinds.
#[test]
fn a_lease_can_be_dropped_anywhere() {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    let (stage, pool, db, leased, mut session) = local.block_on(&runtime, async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let (leased, session) = begun(&mut stage, &db).await;
        (stage, pool, db, leased, session)
    });
    drop(leased);
    assert_eq!(pool.stats().readying, 1);
    local.block_on(&runtime, async {
        let heard = session.expect(&["ROLLBACK"]).await;
        session.answer(&heard, &[]).await;
        session.discard().await;
        until(|| pool.stats().free == 1).await;
    });
    let leased = local.block_on(&runtime, async { db.lease(NONE).await.unwrap() });
    let unwound = std::panic::catch_unwind(std::panic::AssertUnwindSafe(move || {
        let _leased = leased;
        std::panic::resume_unwind(Box::new("a turn that failed"));
    }));
    assert!(unwound.is_err());
    assert_eq!(pool.stats().readying, 1);

    // The `LocalSet` ends, and with it the worker: a value that is left asks
    // for nothing any more, and nothing panics.
    drop(local);
    assert_eq!((pool.stats().open, pool.stats().readying), (0, 0));
    let refused = runtime.block_on(async {
        use ryo_pg::api::AcquireError;
        matches!(db.lease(NONE).await, Err(AcquireError::Failed(_)))
    });
    assert!(refused);
    drop((db, stage));
}

/// Leases hold all but one connection, so a turn that has one can always run
/// a statement outside of its transaction.
#[tokio::test]
async fn leases_leave_a_connection_for_statements() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(2, patient());
        let db = pool.worker();
        let (leased, _first) = begun(&mut stage, &db).await;
        let waiting = lease(&db, NONE);
        settle().await;
        assert_eq!((pool.stats().opening, pool.stats().waiting), (0, 1));
        let read = shared(&db, "READ", NONE);
        let mut second = stage.session().await;
        second.serve("READ", 1).await;
        assert_eq!(number(read).await, 1);
        until(|| pool.stats().free == 1).await;
        assert!(!waiting.is_finished(), "the free one is not for leases");
        let description = {
            let db = db.clone();
            let text = statement("DESCRIBED");
            tokio::task::spawn_local(async move { db.describe(&text, NONE).await })
        };
        let heard = second.flight().await;
        assert_eq!(heard.texts().len(), 0);
        second.say(&nothing_described()).await;
        assert!(
            soon(description)
                .await
                .unwrap()
                .unwrap()
                .columns()
                .is_none()
        );
        drop(leased);
        assert_eq!(pool.stats().overtakings, 0);
    })
    .await;
}

/// Descriptions: no request to cancel, and the answer is read to its end.
#[tokio::test]
async fn a_description_that_nobody_waits_for() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let describe = |deadline| {
            let (db, text) = (db.clone(), statement("DESCRIBED"));
            tokio::task::spawn_local(async move { db.describe(&text, deadline).await })
        };
        let dropped = describe(NONE);
        let mut session = stage.session().await;
        session.flight().await;
        dropped.abort();
        settle().await;
        assert_eq!(pool.stats().readying, 1);
        let answer = [error(b'E', "ERROR", "42P01", "no such table"), ready(b'I')].concat();
        session.say(&answer).await;
        until(|| pool.stats().free == 1).await;

        let late = describe(in_ms(20));
        session.flight().await;
        let failure = soon(late).await.unwrap().unwrap_err();
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::Cancelled, false)
        );
        session.say(&answer).await;
        until(|| pool.stats().free == 1).await;

        let refused = describe(NONE);
        session.flight().await;
        session.say(&answer).await;
        let failure = soon(refused).await.unwrap().unwrap_err();
        assert_eq!(failure.error().code().unwrap().as_str(), "42P01");
        until(|| pool.stats().free == 1).await;
        assert_eq!((pool.stats().opened, pool.stats().cancel_requests), (1, 0));

        // Dead while it was free.
        session.fatal("57P01").await;
        std::thread::sleep(Duration::from_millis(20));
        let again = describe(NONE);
        let mut session = stage.session().await;
        session.flight().await;
        session.say(&nothing_described()).await;
        assert!(soon(again).await.unwrap().is_ok());
        stage.nobody_else().await;
    })
    .await;
}

/// A cancel request whose end nobody has seen can still arrive: no later
/// flight of the lease goes where it could be hit.
#[tokio::test]
async fn nothing_is_sent_behind_a_request_that_may_still_arrive() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.grace = Duration::from_millis(300);
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, flight(&["LONG"]), in_ms(100));
        let long = session.expect(&["LONG"]).await;
        // It is on its way for longer than anybody waits, and the statement
        // ends by itself.
        let request = stage.cancel().await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        session.answer(&long, &[End::Row(1)]).await;
        let (leased, reply) = soon(sent).await.unwrap();
        assert!(reply.is_ok(), "{:?}", reply.failure());

        let sent = send(leased, flight(&["LATER"]), NONE);
        assert!(!session.gone().await, "LATER is not sent");
        let (leased, reply) = soon(sent).await.unwrap();
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::ConnectionLost, false)
        );
        assert_eq!(leased.status(), TxStatus::Broken);
        request.finish();
        drop(leased);
        until(|| pool.stats().open == 0).await;
        stage.nobody_else().await;

        // Nor does anybody else have the connection when it is returned.
        let (leased, mut session) = begun(&mut stage, &db).await;
        let sent = send(leased, commit(), in_ms(100));
        let last = session.expect(&["COMMIT"]).await;
        let request = stage.cancel().await;
        tokio::time::sleep(Duration::from_millis(400)).await;
        session.answer(&last, &[]).await;
        let (mut leased, reply) = soon(sent).await.unwrap();
        assert!(reply.committed(), "{:?}", reply.failure());
        assert_eq!(leased.status(), TxStatus::Idle);
        leased.keep_session();
        drop(leased);
        let stats = pool.stats();
        assert_eq!((stats.open, stats.closed_at_return), (0, 1));
        assert!(!session.gone().await);
        request.finish();
    })
    .await;
}

/// The word that the session is as it was holds until the next flight.
#[tokio::test]
async fn the_word_for_the_session_ends_with_the_next_flight() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let waiting = lease(&db, NONE);
        let mut session = stage.session().await;
        let mut leased = soon(waiting).await.unwrap().unwrap();
        for text in ["ONE", "TWO"] {
            let sent = send(leased, flight(&[text]), NONE);
            session.serve(text, 1).await;
            let (back, reply) = soon(sent).await.unwrap();
            assert!(reply.is_ok(), "{:?}", reply.failure());
            leased = back;
            if text == "ONE" {
                leased.keep_session();
            }
        }
        drop(leased);
        session.discard().await;
        until(|| pool.stats().free == 1).await;
        assert_eq!(pool.stats().discards, 1);
    })
    .await;
}

/// A request that could not even be made stops nothing, now or later: the
/// lease goes on, and nothing was sent that would count.
#[tokio::test]
async fn a_request_that_never_left_is_none() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let (leased, mut session) = begun(&mut stage, &db).await;
        stage.go_down();
        let sent = send(leased, flight(&["LONG"]), in_ms(100));
        let long = session.expect(&["LONG"]).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        session.answer(&long, &[End::Row(1)]).await;
        let (leased, reply) = soon(sent).await.unwrap();
        assert!(reply.is_ok(), "{:?}", reply.failure());
        let sent = send(leased, flight(&["LATER"]), NONE);
        session.serve("LATER", 2).await;
        let (_leased, reply) = soon(sent).await.unwrap();
        assert!(reply.is_ok(), "{:?}", reply.failure());
        assert_eq!(pool.stats().cancel_requests, 0);
    })
    .await;
}

/// The refusal of an old plan comes when the deadline is over, or the answer
/// to the `ROLLBACK` does: nothing more is sent for this flight.
#[tokio::test]
async fn nothing_is_sent_again_after_the_deadline() {
    on_worker(async {
        for rolls_back in [false, true] {
            let mut stage = Stage::open().await;
            let pool = stage.pool(1, patient());
            let db = pool.worker();
            let first = shared(&db, "READ", NONE);
            let mut session = stage.session().await;
            session.serve("READ", 1).await;
            assert_eq!(number(first).await, 1);

            let leased = soon(db.lease(NONE)).await.unwrap();
            let sent = send(leased, begin(&["READ"]), in_ms(400));
            let heard = session.flight().await;
            session.answer(&heard, &[End::Refused("0A000")]).await;
            if rolls_back {
                let closes = session.expect(&[]).await;
                session.answer(&closes, &[]).await;
                let heard = session.expect(&["ROLLBACK"]).await;
                session.answer(&heard, &[]).await;
            }
            // It has come before anybody looks at the clock again.
            std::thread::sleep(Duration::from_millis(410));
            let (leased, reply) = soon(sent).await.unwrap();
            let failure = reply.failure().unwrap();
            assert_eq!(
                (failure.kind(), failure.is_in_doubt()),
                (ErrorKind::Cancelled, false)
            );
            let status = if rolls_back {
                TxStatus::Idle
            } else {
                TxStatus::Failed
            };
            assert_eq!((leased.status(), reply.status()), (status, status));
            assert!(session.is_silent().await);
            let stats = pool.stats();
            assert_eq!((stats.sent_again, stats.cancel_requests), (0, 0));
        }
    })
    .await;
}

/// The holder has given the word, wrongly, and changed what values are
/// decoded by; the server has said so. Nobody else has that connection.
#[tokio::test]
async fn a_setting_that_values_rely_on_is_looked_at_in_any_case() {
    on_worker(async {
        for value in ["UTC", "Europe/Paris"] {
            let mut stage = Stage::open().await;
            let pool = stage.pool(1, patient());
            let db = pool.worker();
            let waiting = lease(&db, NONE);
            let mut session = stage.session().await;
            let leased = soon(waiting).await.unwrap().unwrap();
            let sent = send(leased, flight(&["CHANGES"]), NONE);
            let heard = session.expect(&["CHANGES"]).await;
            session.say(&parameter("TimeZone", value)).await;
            session.answer(&heard, &[End::Row(1)]).await;
            let (mut leased, reply) = soon(sent).await.unwrap();
            assert!(reply.is_ok());
            leased.keep_session();
            drop(leased);
            let is_right = u32::from(value == "UTC");
            let stats = pool.stats();
            assert_eq!((stats.free, stats.open), (is_right, is_right), "{value}");
            assert_eq!(stats.closed_at_return, u64::from(1 - is_right));
        }
    })
    .await;
}

/// The columns of a `FETCH` are those of the cursor that has the name now:
/// the server is asked for them each time, and for a query's once.
#[tokio::test]
async fn the_columns_of_a_fetch_are_asked_for_each_time() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let (mut leased, mut session) = begun(&mut stage, &db).await;
        for (text, asked) in [("SELECT ONE", false), ("FETCH ONE", true)] {
            for again in [false, true] {
                let sent = send(leased, flight(&[text]), NONE);
                let heard = session.expect(&[text]).await;
                assert_eq!(heard.is_described(), asked || !again, "{text}");
                let end = match again && asked {
                    false => End::Row(7),
                    true => End::Text("seven".to_owned()),
                };
                session.answer(&heard, &[end]).await;
                let (back, reply) = soon(sent).await.unwrap();
                leased = back;
                let ty = reply.results()[0].rows().columns()[0].ty();
                let is_text = again && asked;
                assert_eq!(
                    ty,
                    if is_text {
                        TypeOid::TEXT
                    } else {
                        TypeOid::INT8
                    }
                );
            }
        }
        assert_eq!(pool.stats().statements_found, 2);
    })
    .await;
}
