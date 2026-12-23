//! The shared lane.

use ryo_pg::api::{Database, Deadline, ErrorKind, Lease};
use ryo_pg::pool::Limits;

use crate::server::{bound, error, parsed, ready};
use crate::stage::{End, Stage};
use crate::*;

const NONE: Deadline = Deadline::NONE;

/// The connection breaks with one flight answered, one read and not
/// answered, and one that was never sent: the first stands, the second is in
/// doubt, and the caller of the third notices nothing.
#[tokio::test]
async fn a_loss_with_one_answered_one_in_doubt_and_one_unsent() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let answered = shared(&db, "ANSWERED", NONE);
        let in_doubt = shared(&db, "IN DOUBT", NONE);
        let mut first = stage.session().await;
        let heard = first.expect(&["ANSWERED"]).await;
        first.expect(&["IN DOUBT"]).await;
        first.answer(&heard, &[End::Row(1)]).await;
        // It has come before anybody looks at the socket again.
        first.fatal("57P01").await;
        std::thread::sleep(Duration::from_millis(20));
        let unsent = [shared(&db, "UNSENT 1", NONE), shared(&db, "UNSENT 2", NONE)];

        let mut second = stage.session().await;
        second.serve("UNSENT 1", 3).await;
        second.serve("UNSENT 2", 4).await;
        assert_eq!(number(answered).await, 1);
        let failure = failure(in_doubt).await;
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        assert_eq!((failure.is_in_doubt(), failure.step()), (true, 0));
        for (unsent, value) in unsent.into_iter().zip(3..) {
            assert_eq!(number(unsent).await, value);
        }
        let stats = pool.stats();
        assert_eq!((stats.lost, stats.opened, stats.overtakings), (1, 2, 0));
        stage.nobody_else().await;
    })
    .await;
}

/// The server is gone in the middle of an answer, with the flight behind it
/// unread, and without a word: nobody waits for ever.
///
/// How it ends is the point. On macOS the system can keep such an end from
/// the client: if the connection has been used for a while, so that the
/// client puts off its acknowledgements, and the socket is closed before the
/// one for the last bytes has come.
#[tokio::test]
async fn a_server_that_is_gone_in_the_middle_of_an_answer() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let mut front = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        for value in 0..40 {
            let behind = shared(&db, "READ", NONE);
            session.serve("READ", value).await;
            assert_eq!(number(front).await, value);
            front = behind;
        }
        let behind = shared(&db, "READ", NONE);
        let heard = session.expect(&["READ"]).await;
        // Until everything is acknowledged that was sent so far, and the
        // flight behind has come.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let answer = session.reply(&heard, &[End::Row(40)]);
        session.say(&answer[..answer.len() / 2]).await;
        drop(session);
        for lost in [front, behind] {
            let failure = failure(lost).await;
            assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
            assert!(failure.is_in_doubt(), "it was sent");
        }

        let next = shared(&db, "NEXT", NONE);
        stage.session().await.serve("NEXT", 1).await;
        assert_eq!(number(next).await, 1);
        let stats = pool.stats();
        assert_eq!((stats.lost, stats.opened), (1, 2));
    })
    .await;
}

/// What was not sent goes on the next connection ahead of what came later,
/// though that has come before the loss was noticed.
#[tokio::test]
async fn unsent_flights_keep_their_place_before_newer_ones() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.pipe = 2;
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        shared(&db, "ONE", NONE);
        let mut first = stage.session().await;
        first.serve("ONE", 1).await;
        until(|| pool.stats().free == 1).await;

        first.fatal("57P01").await;
        std::thread::sleep(Duration::from_millis(20));
        // Two fit in the pipe, unsent, and two stay in the list.
        let all: Vec<_> = ["A", "B", "C", "D"]
            .map(|text| shared(&db, text, NONE))
            .into();
        let mut second = stage.session().await;
        for (text, value) in ["A", "B", "C", "D"].into_iter().zip(1..) {
            second.serve(text, value).await;
        }
        for (running, value) in all.into_iter().zip(1..) {
            assert_eq!(number(running).await, value);
        }
        assert_eq!(pool.stats().shared_statements, 5, "each counted once");
    })
    .await;
}

/// The reply of a statement that nobody waits for any more goes to nobody.
#[tokio::test]
async fn a_wait_dropped_in_the_pipe_and_one_dropped_in_the_list() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.pipe = 2;
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let dropped = shared(&db, "DROPPED", NONE);
        let second = shared(&db, "SECOND", NONE);
        let mut session = stage.session().await;
        let one = session.expect(&["DROPPED"]).await;
        let two = session.expect(&["SECOND"]).await;
        let listed = shared(&db, "LISTED", NONE);
        let late = shared(&db, "LATE", in_ms(20));
        let last = shared(&db, "LAST", NONE);
        settle().await;

        dropped.abort();
        listed.abort();
        let late = failure(late).await;
        assert_eq!(
            (late.kind(), late.is_in_doubt()),
            (ErrorKind::Cancelled, false)
        );

        session.answer(&one, &[End::Row(1)]).await;
        session.answer(&two, &[End::Row(2)]).await;
        assert_eq!(number(second).await, 2, "its own reply, not the one before");
        session.serve("LAST", 5).await;
        assert_eq!(number(last).await, 5);
        let stats = pool.stats();
        assert_eq!((stats.shared_statements, stats.shared_abandoned), (3, 1));
        assert_eq!((stats.waits_expired, stats.cancel_requests), (1, 0));
        stage.nobody_else().await;
    })
    .await;
}

/// The deadline of a statement that was sent: in doubt, and no request to
/// cancel, which could hit another's. Its connection is held until it ends.
#[tokio::test]
async fn a_late_statement_is_read_to_its_end_and_never_cancelled() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let slow = shared(&db, "SLOW", in_ms(30));
        let mut session = stage.session().await;
        let heard = session.expect(&["SLOW"]).await;
        let failure = failure(slow).await;
        assert_eq!(failure.kind(), ErrorKind::Cancelled);
        assert_eq!((failure.is_in_doubt(), failure.step()), (true, 0));
        settle().await;
        assert_eq!(pool.stats().lanes, 1);

        let next = shared(&db, "NEXT", NONE);
        session.answer(&heard, &[End::Row(1)]).await;
        session.serve("NEXT", 2).await;
        assert_eq!(number(next).await, 2);
        until(|| pool.stats().free == 1).await;
        drop(db);
        pool.close(NONE).await;
        assert!(session.gone().await);
        assert_eq!(pool.stats().cancel_requests, 0);
        stage.nobody_else().await;
    })
    .await;
}

/// A front that runs long holds up nobody but those already behind it.
#[tokio::test]
async fn newer_statements_pass_a_slow_front_by_another_connection() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = Limits::default();
        limits.slow = Duration::from_millis(1);
        let pool = stage.pool(3, limits);
        let db = pool.worker();
        let slow = shared(&db, "SLOW", NONE);
        let mut first = stage.session().await;
        let heard = first.expect(&["SLOW"]).await;
        settle().await;
        let opening = shared(&db, "FAST", NONE);
        let mut second = stage.session().await;
        second.serve("FAST", 0).await;
        assert_eq!(number(opening).await, 0);
        for value in 1..4 {
            // The other connection was given back meanwhile, and is free.
            until(|| pool.stats().lanes == 1).await;
            let fast = shared(&db, "FAST", NONE);
            second.serve("FAST", value).await;
            assert_eq!(number(fast).await, value);
        }
        assert!(
            first.is_silent().await,
            "nothing more was put behind the slow one"
        );
        first.answer(&heard, &[End::Row(1)]).await;
        assert_eq!(number(slow).await, 1);
        assert_eq!(pool.stats().opened, 2);
        stage.nobody_else().await;
    })
    .await;
}

/// A full pipe: the rest waits unsent, and goes by another connection.
#[tokio::test]
async fn no_more_flights_than_the_pipe_holds() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(2, patient());
        let db = pool.worker();
        let texts: Vec<String> = (0..20).map(|n| format!("S{n}")).collect();
        let all: Vec<_> = texts.iter().map(|text| shared(&db, text, NONE)).collect();
        let mut first = stage.session().await;
        let mut heard = Vec::new();
        for text in &texts[..16] {
            heard.push(first.expect(&[text]).await);
        }
        let mut second = stage.session().await;
        assert!(first.is_silent().await);
        for (text, value) in texts[16..].iter().zip(16..) {
            second.serve(text, value).await;
        }
        for (heard, value) in heard.iter().zip(0..) {
            first.answer(heard, &[End::Row(value)]).await;
        }
        for (running, value) in all.into_iter().zip(0..) {
            assert_eq!(number(running).await, value);
        }
    })
    .await;
}

/// While a lease waits for the only connection, the lane takes so many more
/// and no more; what is left goes behind the lease.
#[tokio::test]
async fn a_lane_gives_way_after_so_many_flights() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.give_way_flights = 3;
        limits.give_way_time = PATIENCE;
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let front = shared(&db, "FRONT", NONE);
        let mut session = stage.session().await;
        let heard = session.expect(&["FRONT"]).await;
        let waiting = lease(&db, NONE);
        settle().await;
        let more: Vec<_> = ["1", "2", "3", "4", "5"]
            .map(|text| shared(&db, text, NONE))
            .into();
        let mut taken = Vec::new();
        for text in ["1", "2", "3"] {
            taken.push(session.expect(&[text]).await);
        }
        assert!(session.is_silent().await, "no fourth");
        session.answer(&heard, &[End::Row(0)]).await;
        for (heard, value) in taken.iter().zip(1..) {
            session.answer(heard, &[End::Row(value)]).await;
        }
        // The lease has it now, and the two that are left wait behind it.
        let leased = soon(waiting).await.unwrap().unwrap();
        assert!(session.is_silent().await);
        let (leased, reply) = {
            let sent = send(leased, flight(&["LEASED"]), NONE);
            session.serve("LEASED", 7).await;
            soon(sent).await.unwrap()
        };
        assert!(reply.is_ok());
        drop(leased);
        session.discard().await;
        session.serve("4", 4).await;
        session.serve("5", 5).await;
        assert_eq!(number(front).await, 0);
        for (running, value) in more.into_iter().zip(1..) {
            assert_eq!(number(running).await, value);
        }
        assert_eq!(pool.stats().overtakings, 0);
    })
    .await;
}

/// A statement that opens a transaction by its text: the connection is
/// closed, and what was behind it may have run in that transaction.
#[tokio::test]
async fn a_transaction_left_open_closes_the_connection() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let opens = shared(&db, "OPENS", NONE);
        let behind = shared(&db, "BEHIND", NONE);
        let mut session = stage.session().await;
        session.expect(&["OPENS"]).await;
        session.expect(&["BEHIND"]).await;
        let done = crate::server::select(&[1]);
        session
            .say(&[done.clone(), ready(b'T'), done, ready(b'T')].concat())
            .await;
        for running in [opens, behind] {
            let failure = failure(running).await;
            assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{failure:?}");
            assert!(failure.is_in_doubt());
        }
        until(|| pool.stats().open == 0).await;
        // The next one has a new connection.
        let next = shared(&db, "NEXT", NONE);
        stage.session().await.serve("NEXT", 3).await;
        assert_eq!(number(next).await, 3);
    })
    .await;
}

/// Each caller has the error of its own statement, though the statement was
/// being prepared by the one before.
#[tokio::test]
async fn a_failed_parse_is_no_error_of_the_flight_behind() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let running = [0; 3].map(|_| shared(&db, "WRONG", NONE));
        let mut session = stage.session().await;
        let first = session.expect(&["WRONG"]).await;
        assert_eq!(first.names().len(), 1);
        for _ in 0..2 {
            let behind = session.expect(&["WRONG"]).await;
            assert!(behind.is_whole() && behind.names().is_empty());
        }
        let refused = error(b'E', "ERROR", "42601", "no such statement");
        session
            .say(&[refused, ready(b'I')].concat().repeat(3))
            .await;
        for running in running {
            let failure = failure(running).await;
            assert_eq!(failure.error().code().unwrap().as_str(), "42601");
            assert_eq!(
                (failure.kind(), failure.is_in_doubt()),
                (ErrorKind::Other, false)
            );
        }
        // Not taken for prepared either.
        let again = shared(&db, "WRONG", NONE);
        let heard = session.expect(&["WRONG"]).await;
        assert_eq!(heard.names().len(), 1);
        session.answer(&heard, &[End::Row(1)]).await;
        assert_eq!(number(again).await, 1);
        let found = shared(&db, "WRONG", NONE);
        let heard = session.expect(&["WRONG"]).await;
        assert_eq!(heard.names().len(), 0);
        session.answer(&heard, &[End::Row(2)]).await;
        assert_eq!(number(found).await, 2);
        let stats = pool.stats();
        assert_eq!((stats.statements_prepared, stats.statements_found), (1, 1));
    })
    .await;
}

/// Three in a pipe are refused for the same old plan, one after the other.
/// That is one change of the schema: what the first of them has prepared anew
/// is not thrown away for the second.
#[tokio::test]
async fn one_old_plan_empties_the_cache_once() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let first = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(first).await, 1);

        let reads = [(); 3].map(|()| shared(&db, "READ", NONE));
        let mut old = Vec::new();
        for _ in 0..3 {
            old.push(session.expect(&["READ"]).await);
        }
        // The first is refused, and sent again before the second is.
        session.answer(&old[0], &[End::Refused("0A000")]).await;
        let closes = session.expect(&[]).await;
        let mut again = vec![session.expect(&["READ"]).await];
        assert_eq!((closes.closed().len(), again[0].names().len()), (1, 1));
        for old in &old[1..] {
            session.answer(old, &[End::Refused("0A000")]).await;
            let heard = session.expect(&["READ"]).await;
            assert!(heard.is_whole(), "the new plan is not answered yet");
            again.push(heard);
        }
        session.answer(&closes, &[]).await;
        for (heard, value) in again.iter().zip(1..) {
            session.answer(heard, &[End::Row(value)]).await;
        }
        for (read, value) in reads.into_iter().zip(1..) {
            assert_eq!(number(read).await, value);
        }
        let stats = pool.stats();
        assert_eq!((stats.sent_again, stats.statements_dropped), (3, 1));
        assert_eq!(stats.statements_prepared, 2);
    })
    .await;
}

/// A plan that stays out of date, whatever is prepared: sent once more, and
/// no third time.
#[tokio::test]
async fn an_out_of_date_plan_is_replaced_once() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let first = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(first).await, 1);

        let second = shared(&db, "READ", NONE);
        let heard = session.expect(&["READ"]).await;
        session.answer(&heard, &[End::Refused("0A000")]).await;
        // The old name goes first, in a request of its own.
        let closes = session.expect(&[]).await;
        assert_eq!(closes.closed().len(), 1);
        session.answer(&closes, &[]).await;
        let heard = session.expect(&["READ"]).await;
        assert_eq!(heard.names().len(), 1);
        assert_ne!(heard.names(), closes.closed(), "a new name");
        // Refused at the `Parse`'s place in the flight: its own error now.
        session
            .say(
                &[
                    parsed(),
                    error(b'E', "ERROR", "0A000", "again"),
                    ready(b'I'),
                ]
                .concat(),
            )
            .await;
        let failure = failure(second).await;
        assert_eq!(failure.error().code().unwrap().as_str(), "0A000");
        let stats = pool.stats();
        assert_eq!((stats.sent_again, stats.statements_dropped), (1, 1));

        // The code from a statement that ran is the statement's.
        let third = shared(&db, "READ", NONE);
        let heard = session.expect(&["READ"]).await;
        assert_eq!(heard.names().len(), 0);
        session
            .say(
                &[
                    bound(),
                    error(b'E', "ERROR", "0A000", "raised"),
                    ready(b'I'),
                ]
                .concat(),
            )
            .await;
        assert!(!crate::failure(third).await.is_in_doubt());
        assert_eq!(pool.stats().sent_again, 1);
    })
    .await;
}

/// Two equal reads at once are two statements at the server.
#[tokio::test]
async fn equal_reads_are_never_made_one() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let reads = [0; 5].map(|_| shared(&db, "READ", NONE));
        let mut session = stage.session().await;
        for value in 0..5 {
            session.serve("READ", value).await;
        }
        for (read, value) in reads.into_iter().zip(0..) {
            assert_eq!(number(read).await, value);
        }
    })
    .await;
}

/// How long a statement waited before a connection had it.
#[tokio::test]
async fn the_wait_is_told_apart_from_the_run() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let single = SingleStatement::new(&statement("ONE"), &Params::new()).unwrap();
        let run = |deadline| {
            let (db, single) = (db.clone(), single.clone());
            tokio::task::spawn_local(async move { db.run_shared_timed(&single, deadline).await })
        };
        // The time of the opening, during which it was in the list.
        let (began, opening) = (Instant::now(), run(NONE));
        let mut session = stage.knock().await;
        tokio::time::sleep(Duration::from_millis(30)).await;
        session.let_in().await;
        let heard = session.expect(&["ONE"]).await;
        let handed_over = began.elapsed();
        tokio::time::sleep(Duration::from_millis(30)).await;
        session.answer(&heard, &[End::Row(1)]).await;
        let (result, waited) = soon(opening).await.unwrap();
        assert!(result.is_ok());
        assert!(waited >= Duration::from_millis(30) && waited <= handed_over);

        // Never handed over: all of its time.
        let held = soon(db.lease(NONE)).await.unwrap();
        let (result, waited) = soon(run(in_ms(20))).await.unwrap();
        assert!(!result.unwrap_err().is_in_doubt());
        assert!(waited >= Duration::from_millis(15), "{waited:?}");
        let (result, waited) = soon(run(in_ms(0))).await.unwrap();
        assert_eq!(result.unwrap_err().kind(), ErrorKind::Cancelled);
        assert_eq!(waited, Duration::ZERO);
        drop(held);
        session.discard().await;
        until(|| pool.stats().free == 1).await;
    })
    .await;
}

/// Out of date, and before it could be sent once more its deadline passed:
/// then it was not.
#[tokio::test]
async fn an_out_of_date_plan_and_no_time_left() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.give_way_flights = 0;
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let first = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(first).await, 1);
        until(|| pool.stats().free == 1).await;
        let read = shared(&db, "READ", in_ms(300));
        let heard = session.expect(&["READ"]).await;
        // The lane gives way to this one with the statement in its list.
        let waiting = lease(&db, NONE);
        settle().await;
        session.answer(&heard, &[End::Refused("0A000")]).await;
        let leased = soon(waiting).await.unwrap().unwrap();
        let failure = failure(read).await;
        assert_eq!(
            (failure.kind(), failure.is_in_doubt()),
            (ErrorKind::Cancelled, false)
        );
        drop(leased);
        session.discard().await;
        let stats = pool.stats();
        assert_eq!((stats.sent_again, stats.shared_statements), (0, 2));
    })
    .await;
}

/// Refused as out of date for the second time, since the schema has changed
/// once more meanwhile: that goes up. A statement is sent twice at most.
#[tokio::test]
async fn out_of_date_twice() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = patient();
        limits.give_way_flights = 0;
        let pool = stage.pool(1, limits);
        let db = pool.worker();
        let first = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(first).await, 1);
        until(|| pool.stats().free == 1).await;
        let read = shared(&db, "READ", NONE);
        let heard = session.expect(&["READ"]).await;
        let waiting = lease(&db, NONE);
        settle().await;
        session.answer(&heard, &[End::Refused("0A000")]).await;
        // The lease comes first, and prepares the same statement.
        let mut leased = soon(waiting).await.unwrap().unwrap();
        let again = flight(&["READ"]);
        let (reply, ()) = tokio::join!(leased.send(&again, NONE), async {
            let closes = session.expect(&[]).await;
            session.answer(&closes, &[]).await;
            session.serve("READ", 2).await;
        });
        assert!(reply.is_ok());
        leased.keep_session();
        drop(leased);
        let heard = session.expect(&["READ"]).await;
        assert!(heard.names().is_empty(), "prepared already");
        session.answer(&heard, &[End::Refused("0A000")]).await;
        let failure = failure(read).await;
        assert_eq!(failure.error().code().unwrap().as_str(), "0A000");
        assert_eq!(pool.stats().sent_again, 1);
    })
    .await;
}

/// Out of date, and the connection dies before the second sending has left:
/// it goes to another one, and counts once.
#[tokio::test]
async fn out_of_date_and_the_connection_dies() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let first = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(first).await, 1);
        let read = shared(&db, "READ", NONE);
        let heard = session.expect(&["READ"]).await;
        let mut answer = session.reply(&heard, &[End::Refused("0A000")]);
        answer.extend(error(b'E', "FATAL", "57P01", "the end"));
        session.say(&answer).await;
        let mut session = stage.session().await;
        session.serve("READ", 2).await;
        assert_eq!(number(read).await, 2);
        assert_eq!((pool.stats().sent_again, pool.stats().lost), (1, 1));
    })
    .await;
}
