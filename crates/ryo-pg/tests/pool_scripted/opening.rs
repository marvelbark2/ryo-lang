//! Opening: on demand, after refusals, and while the database is away.

use ryo_pg::api::{AcquireError, Database, Deadline, ErrorKind};
use ryo_pg::conn::Missing;

use crate::server::{bound, complete, described, error, message, parsed, ready, row};
use crate::stage::{End, Session, Stage};
use crate::*;

const NONE: Deadline = Deadline::NONE;

/// Limits under which the database counts as down soon.
fn hasty() -> Limits {
    let mut limits = patient();
    limits.first_pause = Duration::from_millis(5);
    limits.longest_pause = Duration::from_millis(10);
    limits.patience = Duration::from_millis(60);
    limits
}

/// Turns a client away, as a server does that has too many.
async fn turn_away(session: Session) {
    session.fatal("53300").await;
}

fn failed(outcome: Result<PoolLease, AcquireError>) -> ryo_pg::api::DbError {
    match outcome {
        Err(AcquireError::Failed(error)) => error,
        other => panic!("not a failure to open: {other:?}"),
    }
}

/// Nothing is opened before somebody wants it, and no more than are wanted.
#[tokio::test]
async fn connections_are_opened_on_demand() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(5, patient());
        let db = pool.worker();
        settle().await;
        stage.nobody_else().await;
        let first = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 0).await;
        assert_eq!(number(first).await, 0);
        for value in 1..4 {
            let read = shared(&db, "READ", NONE);
            session.serve("READ", value).await;
            assert_eq!(number(read).await, value);
        }
        until(|| pool.stats().free == 1).await;
        assert_eq!(pool.stats().opened, 1);
        stage.nobody_else().await;
    })
    .await;
}

/// Refused three times and then let in: whoever waits, waits on, and there
/// is one attempt at a time.
#[tokio::test]
async fn refused_and_then_not() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = hasty();
        limits.patience = PATIENCE;
        let pool = stage.pool(4, limits);
        let db = pool.worker();
        // The first attempts are made for all who wait, at once.
        let waiting: Vec<_> = (0..3).map(|_| lease(&db, NONE)).collect();
        let mut knocking = Vec::new();
        for _ in 0..3 {
            knocking.push(stage.knock().await);
        }
        for session in knocking {
            turn_away(session).await;
        }
        for _ in 0..3 {
            let session = stage.knock().await;
            assert_eq!(pool.stats().opening, 1, "one at a time");
            settle().await;
            stage.nobody_else().await;
            turn_away(session).await;
        }
        assert!(waiting.iter().all(|waiting| !waiting.is_finished()));
        let mut sessions = vec![stage.session().await];
        // It works again: for all who wait at once.
        sessions.push(stage.session().await);
        sessions.push(stage.session().await);
        for waiting in waiting {
            soon(waiting).await.unwrap().unwrap();
        }
        let stats = pool.stats();
        assert_eq!((stats.opened, stats.attempts_failed), (3, 6));
    })
    .await;
}

/// While a connection is open, a failed attempt fails nobody, however long
/// it goes on.
#[tokio::test]
async fn an_attempt_that_fails_beside_an_open_connection_fails_nobody() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(3, hasty());
        let db = pool.worker();
        let first = lease(&db, NONE);
        let mut session = stage.session().await;
        let first = soon(first).await.unwrap().unwrap();
        let second = lease(&db, NONE);
        let began = Instant::now();
        while began.elapsed() < Duration::from_millis(150) {
            turn_away(stage.knock().await).await;
        }
        assert!(!second.is_finished());
        // The one that is there serves it in the end.
        drop(first);
        session.discard().await;
        soon(second).await.unwrap().unwrap();
        assert_eq!(pool.stats().opened, 1);
    })
    .await;
}

/// A short restart is not seen.
#[tokio::test]
async fn the_database_gone_for_a_moment() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let mut limits = hasty();
        limits.patience = PATIENCE;
        let pool = stage.pool(2, limits);
        let db = pool.worker();
        let read = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(read).await, 1);

        stage.go_down();
        session.fatal("57P01").await;
        std::thread::sleep(Duration::from_millis(20));
        // The lease has the connection that is dead, which nobody knows yet.
        let leased = soon(db.lease(NONE)).await.unwrap();
        let sent = send(leased, flight(&["FIRST"]), NONE);
        let read = shared(&db, "READ", NONE);
        until(|| pool.stats().attempts_failed >= 3).await;
        assert!(!read.is_finished() && !sent.is_finished());
        stage.come_back().await;
        let mut heard = Vec::new();
        for _ in 0..2 {
            let mut session = stage.session().await;
            let flight = session.flight().await;
            session.answer(&flight, &[End::Row(2)]).await;
            heard.push(flight.texts()[0].to_owned());
        }
        assert_eq!(heard, ["FIRST", "READ"], "in the order of their coming");
        assert_eq!(number(read).await, 2);
        assert!(soon(sent).await.unwrap().1.is_ok());
        assert_eq!(pool.stats().overtakings, 0);
    })
    .await;
}

/// Gone past the limit: who waits is told, and who comes, at once. The
/// attempts go on although nobody waits, and end the matter.
#[tokio::test]
async fn the_database_gone_past_the_limit_and_back() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(2, hasty());
        let db = pool.worker();
        stage.go_down();
        let waiting = lease(&db, NONE);
        let read = shared(&db, "READ", NONE);
        let error = failed(soon(waiting).await.unwrap());
        assert_eq!(error.kind(), ErrorKind::ConnectionLost);
        let failure = failure(read).await;
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        assert!(!failure.is_in_doubt(), "it was never sent");
        assert_eq!(pool.stats().waiting, 0);
        // At once: before any task had a turn.
        let mut now = std::pin::pin!(db.lease(NONE));
        let now = std::future::poll_fn(|cx| std::task::Poll::Ready(now.as_mut().poll(cx))).await;
        assert!(matches!(
            now,
            std::task::Poll::Ready(Err(AcquireError::Failed(_)))
        ));

        let before = pool.stats().attempts_failed;
        until(|| pool.stats().attempts_failed > before + 2).await;
        stage.come_back().await;
        let mut session = stage.session().await;
        until(|| pool.stats().free == 1).await;
        // As if nothing had been.
        let read = shared(&db, "READ", NONE);
        session.serve("READ", 1).await;
        assert_eq!(number(read).await, 1);
        soon(db.lease(NONE)).await.unwrap();
        assert_eq!(pool.stats().opened, 1);
    })
    .await;
}

/// The words of the server that refuses, not those of a lost connection.
#[tokio::test]
async fn who_waits_is_told_the_last_error() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, hasty());
        let db = pool.worker();
        let waiting = lease(&db, NONE);
        let read = shared(&db, "READ", NONE);
        let turning_away = async {
            loop {
                turn_away(stage.knock().await).await;
            }
        };
        let error = tokio::select! {
            outcome = soon(waiting) => failed(outcome.unwrap()),
            () = turning_away => unreachable!(),
        };
        assert_eq!(error.code().unwrap().as_str(), "53300");
        // To a statement it is a connection that was not there.
        let failure = failure(read).await;
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        assert!(
            failure.error().to_string().contains("the end"),
            "{failure:?}"
        );
    })
    .await;
}

/// The worker that makes the attempts ends: the next that asks goes on.
#[tokio::test]
async fn the_attempts_go_on_with_another_worker() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(2, hasty());
        let db = pool.worker();
        stage.go_down();
        failed(soon(lease(&db, NONE)).await.unwrap());
        drop(db);
        until(|| pool.stats().opening == 0).await;
        let before = pool.stats().attempts_failed;
        settle().await;
        assert_eq!(pool.stats().attempts_failed, before, "nobody is there");

        let db = pool.worker();
        failed(soon(db.lease(NONE)).await);
        until(|| pool.stats().attempts_failed > before + 1).await;
        // With a second worker there it is taken over without being asked.
        let other = pool.worker();
        drop(db);
        let before = pool.stats().attempts_failed;
        until(|| pool.stats().attempts_failed > before + 2).await;
        stage.come_back().await;
        let _session = stage.session().await;
        until(|| pool.stats().free == 1).await;
        soon(other.lease(NONE)).await.unwrap();
    })
    .await;
}

/// The connection is opened for the pool: deadlines that are shorter than an
/// opening do not keep it from ever being there.
#[tokio::test]
async fn short_deadlines_do_not_stop_an_opening() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(2, patient());
        let db = pool.worker();
        let waiting = lease(&db, in_ms(10));
        let mut session = stage.knock().await;
        for _ in 0..3 {
            let outcome = soon(lease(&db, in_ms(10))).await.unwrap();
            assert!(matches!(outcome, Err(AcquireError::DeadlinePassed)));
        }
        assert!(soon(waiting).await.unwrap().is_err());
        session.let_in().await;
        until(|| pool.stats().free == 1).await;
        db.lease(in_ms(10_000)).await.unwrap();
        let stats = pool.stats();
        assert_eq!((stats.opened, stats.waits_expired), (1, 4));
        stage.nobody_else().await;
    })
    .await;
}

/// Answers the two questions of `Conn::inspect_server`.
async fn introduce(session: &mut Session, version: &str, icu: Option<&str>) {
    for value in [Some(version), icu] {
        assert_eq!(session.flight().await.texts().len(), 1);
        let answer = [
            parsed(),
            bound(),
            described(&[("v", 25)]),
            row(&[value.map(str::as_bytes)]),
            complete("SELECT 1"),
            ready(b'I'),
        ];
        session.say(&answer.concat()).await;
    }
}

#[tokio::test]
async fn the_start_of_a_program() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let check = |deadline| {
            let pool = pool.clone();
            tokio::task::spawn_local(async move { pool.check(deadline).await })
        };
        // One attempt, whatever its end.
        let checking = check(NONE);
        turn_away(stage.knock().await).await;
        let error = soon(checking).await.unwrap().unwrap_err();
        assert_eq!(error.code().unwrap().as_str(), "53300");
        let checking = check(in_ms(20));
        let knocking = stage.knock().await;
        assert!(soon(checking).await.unwrap().is_err());
        drop(knocking);
        assert_eq!((pool.stats().open, pool.stats().opening), (0, 0));
        assert_eq!(pool.stats().attempts_failed, 2);

        // It is kept, by a pool that has no worker yet.
        let checking = check(NONE);
        let mut session = stage.session().await;
        introduce(&mut session, "140019", Some("153.120")).await;
        let info = soon(checking).await.unwrap().unwrap();
        assert_eq!(info.missing(), [Missing::Version { found: 140_019 }]);
        assert_eq!((pool.stats().open, pool.stats().free), (1, 1));

        // No room for another one: the one there is asked, in its turn.
        let db = pool.worker();
        let read = shared(&db, "READ", NONE);
        let heard = session.expect(&["READ"]).await;
        let checking = check(NONE);
        settle().await;
        assert_eq!(pool.stats().waiting, 1);
        session.answer(&heard, &[End::Row(1)]).await;
        assert_eq!(number(read).await, 1);
        introduce(&mut session, "170004", Some("153.120")).await;
        assert_eq!(soon(checking).await.unwrap().unwrap().missing(), []);

        // Lost while it is asked, and given up while it is asked.
        let checking = check(NONE);
        session.flight().await;
        session.fatal("57P01").await;
        assert!(soon(checking).await.unwrap().is_err());
        assert_eq!(pool.stats().open, 0);
        let checking = check(NONE);
        let mut session = stage.session().await;
        session.flight().await;
        checking.abort();
        assert!(!session.gone().await);
        assert_eq!(pool.stats().open, 0);
        stage.nobody_else().await;
    })
    .await;
}

/// What a free connection hears that is no answer: a notice does not end it.
#[tokio::test]
async fn a_notice_to_a_free_connection_is_no_loss() {
    on_worker(async {
        let mut stage = Stage::open().await;
        let pool = stage.pool(1, patient());
        let db = pool.worker();
        let read = shared(&db, "READ", NONE);
        let mut session = stage.session().await;
        session.serve("READ", 1).await;
        assert_eq!(number(read).await, 1);
        let notice = error(b'N', "NOTICE", "00000", "good morning");
        let told = message(b'A', b"\0\0\0\x01orders\x0017\0");
        session.say(&[notice, told].concat()).await;
        let read = shared(&db, "READ", NONE);
        session.serve("READ", 2).await;
        assert_eq!(number(read).await, 2);
        assert_eq!((pool.stats().opened, pool.stats().lost), (1, 0));
    })
    .await;
}
