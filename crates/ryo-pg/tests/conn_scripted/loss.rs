//! A connection that is lost before, between and after the messages of a
//! flight: what is reported, and what is in doubt. The expectations are
//! worked out from the rule of [`Failure`](ryo_pg::api::Failure) and the
//! message boundaries, not from the client.

use std::io::Read;

use ryo_pg::api::{Access, Begin, ErrorKind, Flight, Isolation, Params, StepOutcome, TxStatus};
use ryo_pg::conn::{Conn, Unprepared};

use super::server::{Peer, accept, command, control, error, ready, select, serve, serve_all};
use super::{one, open, statement};

const READ_COMMITTED: Begin = Begin::new(Isolation::ReadCommitted, Access::ReadWrite);

/// A flight and, for each step, the server's answer to it.
struct Case {
    name: &'static str,
    flight: Flight,
    answers: Vec<Vec<u8>>,
    /// Whether it commits at its `Sync`.
    implicit: bool,
}

fn cases() -> Vec<Case> {
    let none = Params::new();
    let (read, write) = (statement("SELECT", 0), statement("INSERT", 0));

    let mut transaction = Flight::new();
    transaction.begin(READ_COMMITTED).unwrap();
    transaction.execute(&read, &none).unwrap();
    transaction.execute(&write, &none).unwrap();
    transaction.notify("orders", "17").unwrap();
    transaction.commit().unwrap();

    let mut implicit = Flight::new();
    implicit.execute(&write, &none).unwrap();
    implicit.execute(&read, &none).unwrap();

    let mut open_end = Flight::new();
    open_end.begin(READ_COMMITTED).unwrap();
    open_end.execute(&write, &none).unwrap();

    let notified = [
        super::server::parsed(),
        super::server::bound(),
        super::server::row(&[Some(b"")]),
        super::server::complete("SELECT 1"),
    ]
    .concat();
    vec![
        Case {
            name: "a transaction",
            flight: transaction,
            answers: vec![
                control("BEGIN"),
                select(&[1, 2]),
                command("INSERT 0 1"),
                notified,
                control("COMMIT"),
            ],
            implicit: false,
        },
        Case {
            name: "two statements outside a transaction",
            flight: implicit,
            answers: vec![command("INSERT 0 1"), select(&[1])],
            implicit: true,
        },
        Case {
            name: "the start of a transaction",
            flight: open_end,
            answers: vec![control("BEGIN"), command("INSERT 0 1")],
            implicit: false,
        },
        Case {
            name: "nothing",
            flight: Flight::new(),
            answers: vec![],
            implicit: false,
        },
    ]
}

/// The server's part of a [`Case`], cut after `cut` bytes; then the end of
/// the stream, or a `FATAL` before it.
#[tokio::test]
async fn at_every_byte_of_the_reply() {
    for case in cases() {
        let answer = [case.answers.concat(), ready(b'I')].concat();
        // Where the answer to each step ends.
        let ends: Vec<usize> = case
            .answers
            .iter()
            .scan(0, |end, answer| {
                *end += answer.len();
                Some(*end)
            })
            .collect();
        let len = answer.len();
        let server = serve_all(move |listener| {
            for cut in 0..len {
                let mut peer = accept(listener);
                peer.log_in();
                peer.until_sync();
                peer.send(&answer[..cut]);
            }
        });
        for cut in 0..len {
            let what = format!("{}, cut at {cut}", case.name);
            let mut conn = open(&server).await;
            let reply = conn.run(&case.flight).await;

            let answered = ends.iter().filter(|end| **end <= cut).count();
            let all = answered == case.flight.len();
            let failure = reply
                .failure()
                .unwrap_or_else(|| panic!("{what}: no failure"));
            assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{what}");
            assert_eq!(failure.step(), answered, "{what}");
            assert_eq!(failure.is_in_doubt(), !all || case.implicit, "{what}");
            assert_eq!(reply.status(), TxStatus::Broken, "{what}");
            for step in 0..case.flight.len() {
                let expected = match step < answered {
                    true => StepOutcome::Done,
                    false => StepOutcome::InDoubt,
                };
                assert_eq!(reply.outcome(step), expected, "{what}, step {step}");
            }
            if case.name == "a transaction" {
                assert_eq!(reply.committed(), answered == 5, "{what}");
                assert_eq!(reply.commit_in_doubt(), answered < 5, "{what}");
            }
            assert!(conn.is_broken());
            assert_not_sent(&mut conn).await;
        }
        server.finish();
    }
}

/// A statement inside an open transaction: once it was answered, the loss
/// leaves nothing in doubt, for its `Sync` commits nothing.
#[tokio::test]
async fn a_flight_inside_a_transaction_commits_nothing_at_its_sync() {
    let end = ready(b'T');
    let len = end.len();
    let server = serve_all(move |listener| {
        for cut in 0..len {
            let mut peer = accept(listener);
            peer.log_in();
            peer.until_sync();
            peer.send(&[control("BEGIN"), ready(b'T')].concat());
            peer.until_sync();
            peer.send(&[command("UPDATE 1"), end[..cut].to_vec()].concat());
        }
    });
    let mut begin = Flight::new();
    begin.begin(READ_COMMITTED).unwrap();
    for cut in 0..len {
        let mut conn = open(&server).await;
        assert!(conn.run(&begin).await.is_ok());
        assert_eq!(conn.status(), TxStatus::InTransaction);
        let reply = conn.run(&one("UPDATE")).await;
        let failure = reply.failure().unwrap();
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        assert_eq!((failure.step(), failure.is_in_doubt()), (1, false), "{cut}");
        assert_eq!(reply.outcome(0), StepOutcome::Done);
        assert_eq!(reply.results().len(), 1);
    }
    server.finish();
}

/// On a broken connection a flight is never sent, and says so.
async fn assert_not_sent(conn: &mut Conn) {
    let before = conn.traffic();
    let reply = conn.run(&one("UPDATE")).await;
    let failure = reply.failure().unwrap();
    assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
    assert_eq!((failure.step(), failure.is_in_doubt()), (0, false));
    assert_eq!(reply.outcome(0), StepOutcome::Failed);
    assert_eq!(reply.status(), TxStatus::Broken);
    assert_eq!(conn.traffic(), before);
}

/// The server's `ERROR` is an answer: nothing is in doubt, also when the
/// connection is lost at any byte after it.
#[tokio::test]
async fn after_an_error_nothing_is_in_doubt() {
    let refused = error(b'E', "ERROR", "23505", "duplicate key");
    let answer = [control("BEGIN"), refused, ready(b'E')].concat();
    let first = answer.len() - ready(b'E').len();
    let len = answer.len();
    let server = serve_all(move |listener| {
        for cut in first..len {
            let mut peer = accept(listener);
            peer.log_in();
            peer.until_sync();
            peer.send(&answer[..cut]);
        }
    });
    let mut flight = Flight::new();
    flight.begin(READ_COMMITTED).unwrap();
    flight
        .execute(&statement("INSERT", 0), &Params::new())
        .unwrap();
    flight.commit().unwrap();
    for cut in first..len {
        let mut conn = open(&server).await;
        let reply = conn.run(&flight).await;
        let failure = reply.failure().unwrap();
        assert_eq!(failure.error().code().unwrap().as_str(), "23505", "{cut}");
        assert_eq!((failure.step(), failure.is_in_doubt()), (1, false));
        assert_eq!(reply.status(), TxStatus::Broken);
        assert_eq!(reply.outcome(2), StepOutcome::Skipped);
        assert!(!reply.commit_in_doubt() && conn.is_broken());
    }
    server.finish();
}

/// A `FATAL` ends the session, and leaves in doubt what was not answered.
#[tokio::test]
async fn a_fatal_error_leaves_the_rest_in_doubt() {
    for severity in ["FATAL", "PANIC"] {
        for case in cases() {
            for answered in 0..=case.flight.len() {
                let mut script = case.answers[..answered].concat();
                script.extend(error(b'E', severity, "57P01", "terminating connection"));
                let server = serve(move |mut peer| {
                    peer.log_in();
                    peer.until_sync();
                    peer.send(&script);
                    peer.expect_end();
                });
                let mut conn = open(&server).await;
                let reply = conn.run(&case.flight).await;
                let what = format!("{}, {answered} answered", case.name);
                let failure = reply.failure().unwrap();
                assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{what}");
                assert_eq!(failure.error().code().unwrap().as_str(), "57P01", "{what}");
                assert_eq!(failure.step(), answered, "{what}");
                let all = answered == case.flight.len();
                assert_eq!(failure.is_in_doubt(), !all || case.implicit, "{what}");
                assert_eq!(reply.status(), TxStatus::Broken);
                assert_not_sent(&mut conn).await;
                server.finish();
            }
        }
    }
}

/// The server ended the session while nothing was awaited: the flight is
/// never sent, and the reply says why.
#[tokio::test]
async fn a_session_that_ended_while_it_was_idle_is_never_written_to() {
    let endings = [
        error(
            b'E',
            "FATAL",
            "57P01",
            "terminating connection due to administrator command",
        ),
        error(
            b'E',
            "FATAL",
            "57P05",
            "terminating connection due to idle-session timeout",
        ),
        Vec::new(),
    ];
    for ending in endings {
        let text = String::from_utf8_lossy(&ending).into_owned();
        let server = serve(move |mut peer| {
            peer.log_in();
            peer.send(&ending);
        });
        let mut conn = open(&server).await;
        // Until the script has ended, and the runtime has seen it.
        server.finish();
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        let before = conn.traffic();
        let reply = conn.run(&one("UPDATE")).await;
        let failure = reply.failure().unwrap();
        assert_eq!(
            (failure.step(), failure.is_in_doubt()),
            (0, false),
            "{failure:?}"
        );
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        assert_eq!(reply.status(), TxStatus::Broken);
        if let Some(code) = failure.error().code() {
            assert!(text.contains(code.as_str()));
        } else {
            assert!(text.is_empty());
        }
        assert_eq!(
            conn.traffic().bytes_out,
            before.bytes_out,
            "nothing was written"
        );
        assert_not_sent(&mut conn).await;
    }
}

/// A task that has used up its turn gets no answer from its sockets, not
/// even that there is nothing to read. That is no reason to write.
#[tokio::test]
async fn a_task_at_the_end_of_its_turn_does_not_write_to_an_ended_session() {
    let (end, ended) = std::sync::mpsc::channel();
    let server = serve(move |mut peer| {
        peer.log_in();
        ended.recv().unwrap();
        peer.send(&error(b'E', "FATAL", "57P05", "idle for too long"));
    });
    let mut conn = open(&server).await;
    end.send(()).unwrap();
    server.finish();
    tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    let before = conn.traffic().bytes_out;
    while tokio::task::coop::has_budget_remaining() {
        tokio::task::coop::consume_budget().await;
    }
    let reply = conn.run(&one("UPDATE")).await;
    assert_eq!(conn.traffic().bytes_out, before, "nothing was written");
    let failure = reply.failure().unwrap();
    assert_eq!((failure.step(), failure.is_in_doubt()), (0, false));
    assert_eq!(failure.error().code().unwrap().as_str(), "57P05");
}

/// What a session reports while it is idle is in the client's buffer, behind
/// two replies, when a third flight is encoded. It is not the answer to that,
/// which is never sent.
#[tokio::test]
async fn an_error_from_before_a_flight_is_not_its_answer() {
    let server = serve(|mut peer| {
        peer.log_in();
        peer.until_sync();
        peer.until_sync();
        let reply = [command("UPDATE 1"), ready(b'I')].concat();
        let idle = [
            error(b'E', "ERROR", "58P01", "reported while idle"),
            ready(b'I'),
        ]
        .concat();
        peer.send(&[&reply[..], &reply, &idle].concat());
        peer.expect_end();
    });
    let mut conn = open(&server).await;
    let [one, two, three, four] = ["ONE", "TWO", "UPDATE THREE", "SELECT FOUR"].map(one);
    let mut first = conn.send(&one, &mut Unprepared);
    let mut second = conn.send(&two, &mut Unprepared);
    assert!(conn.reply(&mut first).await.is_ok());
    let mut third = conn.send(&three, &mut Unprepared);
    assert!(conn.reply(&mut second).await.is_ok());
    let mut fourth = conn.send(&four, &mut Unprepared);
    for pending in [&mut third, &mut fourth] {
        let reply = conn.reply(pending).await;
        let failure = reply.failure().unwrap();
        assert_eq!((failure.step(), failure.is_in_doubt()), (0, false));
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost, "{failure:?}");
    }
    assert!(conn.is_broken());
    drop(conn);
    server.finish();
}

/// The server goes away while the flight is still being written: part of it
/// went out, so it is in doubt. The parameter is larger than what the
/// sockets hold, so the write cannot have ended.
#[tokio::test]
async fn a_loss_in_the_middle_of_the_writing_is_in_doubt() {
    let server = serve(|mut peer: Peer<_>| {
        peer.log_in();
        let mut some = vec![0; 100_000];
        peer.stream.read_exact(&mut some).unwrap();
    });
    let mut flight = Flight::new();
    let large = vec![b'x'; 64 << 20];
    let mut params = Params::new();
    params.push(ryo_pg::api::TypeOid::BYTEA, Some(&large));
    let insert = ryo_pg::api::Statement::new("INSERT", [ryo_pg::api::TypeOid::BYTEA]).unwrap();
    flight
        .execute(&std::sync::Arc::new(insert), &params)
        .unwrap();
    let mut conn = open(&server).await;
    let before = conn.traffic().bytes_out;
    let reply = conn.run(&flight).await;
    let failure = reply.failure().unwrap();
    assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
    assert_eq!((failure.step(), failure.is_in_doubt()), (0, true));
    let written = conn.traffic().bytes_out - before;
    assert!(written < large.len() as u64, "{written}");
    // Elsewhere the call that fails may have written some and not say so.
    if cfg!(target_os = "linux") {
        assert!(written >= 100_000, "{written}");
    }
    assert_not_sent(&mut conn).await;
    server.finish();
}

/// A server that ends without a word, with a flight unread, right after a
/// part of an answer to the one before. That the client hears of it is not
/// certain on every system: macOS can lose this end if the client has not
/// acknowledged the last bytes, which it puts off on a connection that has
/// been used for a while.
#[tokio::test]
async fn an_end_that_the_system_does_not_tell() {
    const BEFORE: usize = 40;
    let server = serve(|mut peer| {
        peer.log_in();
        let answer = [select(&[1]), ready(b'I')].concat();
        for _ in 0..BEFORE {
            peer.until_sync();
            peer.send(&answer);
        }
        peer.until_sync();
        // The flight behind it comes, and all is acknowledged.
        std::thread::sleep(std::time::Duration::from_millis(300));
        peer.send(&answer[..answer.len() / 2]);
    });
    let mut conn = open(&server).await;
    let select = one("SELECT");
    let mut front = conn.send(&select, &mut Unprepared);
    // Two are under way all the time.
    for _ in 0..BEFORE {
        let behind = conn.send(&select, &mut Unprepared);
        assert!(conn.reply(&mut front).await.is_ok());
        front = behind;
    }
    let behind = conn.send(&select, &mut Unprepared);
    for mut pending in [front, behind] {
        let limit = std::time::Duration::from_secs(20);
        let reply = tokio::time::timeout(limit, conn.reply(&mut pending)).await;
        let reply = reply.expect("the server has been gone for long");
        let failure = reply.failure().unwrap();
        assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
        assert_eq!((failure.step(), failure.is_in_doubt()), (0, true));
    }
    assert_not_sent(&mut conn).await;
    server.finish();
}

/// The runtime that a connection was opened in has ended, and its socket with
/// it, as when a worker ends whose connection another one uses. A flight that
/// is sent then has not left: nothing offered it to the socket.
#[test]
fn a_connection_outlives_its_runtime() {
    let runtime = || {
        let mut builder = tokio::runtime::Builder::new_current_thread();
        builder.enable_all().build().unwrap()
    };
    let server = serve(|mut peer| {
        peer.log_in();
        peer.until_sync();
        peer.send(&[command("UPDATE 1"), ready(b'I')].concat());
        peer.expect_end();
    });
    let (opener, other) = (runtime(), runtime());
    let mut conn = opener.block_on(open(&server));
    assert!(opener.block_on(conn.run(&one("UPDATE"))).is_ok());
    drop(opener);
    let reply = other.block_on(conn.run(&one("UPDATE")));
    let failure = reply.failure().unwrap();
    assert_eq!(failure.kind(), ErrorKind::ConnectionLost);
    assert_eq!((failure.step(), failure.is_in_doubt()), (0, false));
    other.block_on(assert_not_sent(&mut conn));
    drop(conn);
    server.finish();
}

/// Several flights at once: each has its own verdict.
#[tokio::test]
async fn each_flight_of_a_pipeline_has_its_own_verdict() {
    let answers = [select(&[1]), ready(b'I'), command("UPDATE 1")];
    let server = serve(move |mut peer| {
        peer.log_in();
        for _ in 0..3 {
            peer.until_sync();
        }
        peer.send(&answers.concat());
    });
    let mut conn = open(&server).await;
    let flights = ["SELECT", "UPDATE", "DELETE"].map(one);
    let mut pending = flights
        .each_ref()
        .map(|flight| conn.send(flight, &mut ryo_pg::conn::Unprepared));
    let [first, second, third] = &mut pending;
    assert!(conn.reply(first).await.is_ok());
    // Its step was answered, its `Sync` was not: the commit is in doubt.
    let reply = conn.reply(second).await;
    let failure = reply.failure().unwrap();
    assert_eq!((failure.step(), failure.is_in_doubt()), (1, true));
    // Nothing of it was answered, and it was written.
    let reply = conn.reply(third).await;
    let failure = reply.failure().unwrap();
    assert_eq!((failure.step(), failure.is_in_doubt()), (0, true));
    // A flight after them was not written.
    assert_not_sent(&mut conn).await;
    server.finish();
}
