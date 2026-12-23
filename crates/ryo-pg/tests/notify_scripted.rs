//! The listener against a server that follows a script: every loss, at every
//! moment, and the clock. (`notify_live` has what a real server does.)

#[path = "conn_scripted/server.rs"]
#[allow(dead_code)]
mod server;

use std::collections::BTreeSet;
use std::future::Future;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::pin::pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use ryo_pg::api::{ErrorKind, MAX_IDENTIFIER_LEN};
use ryo_pg::conn::{Connector, Settings};
use ryo_pg::notify::{Event, InvalidChannel, Listener, Options, Status, Subscription};

use server::{Peer, Server, accept, be, command, error, message, ready, serve_all};

const PATIENCE: Duration = Duration::from_secs(20);

/// The process that the script's notifications come from.
const SENDER: i32 = 97;

// ── The script's side ───────────────────────────────────────────────────────

/// The texts of a flight's statements, up to its `Sync`.
fn flight<S: Read + Write>(peer: &mut Peer<S>) -> Vec<String> {
    let mut statements = Vec::new();
    loop {
        let (tag, body) = peer.message().expect("a flight, not the end");
        match tag {
            b'P' => {
                // No name, the text, no types.
                let text = body.strip_prefix(b"\0").unwrap();
                let text = text.strip_suffix(b"\0\0\0").unwrap();
                statements.push(String::from_utf8(text.to_vec()).unwrap());
            }
            b'B' | b'D' | b'E' => {}
            b'S' => return statements,
            other => panic!("a message of type {:?}", char::from(other)),
        }
    }
}

/// The answer to a flight of this many statements, up to its `ReadyForQuery`.
fn listened(statements: usize) -> Vec<u8> {
    command("LISTEN").repeat(statements)
}

/// Lets the next connection in; it must ask for `statements`, which are not
/// answered yet.
fn asked(listener: &TcpListener, statements: &[&str]) -> Peer<TcpStream> {
    let mut peer = accept(listener);
    peer.log_in();
    assert_eq!(flight(&mut peer), statements);
    peer
}

/// [`asked`], and answered.
fn session(listener: &TcpListener, statements: &[&str]) -> Peer<TcpStream> {
    let mut peer = asked(listener, statements);
    peer.send(&[listened(statements.len()), ready(b'I')].concat());
    peer
}

fn notification(channel: &str, payload: &str) -> Vec<u8> {
    let text = format!("{channel}\0{payload}\0");
    message(b'A', &[&be(SENDER)[..], text.as_bytes()].concat())
}

/// The script waits here until the test has got as far.
struct Gate(Receiver<()>);

impl Gate {
    fn wait(&self) {
        self.0.recv_timeout(PATIENCE).expect("the test goes on");
    }
}

fn gate() -> (Sender<()>, Gate) {
    let (open, wait) = channel();
    (open, Gate(wait))
}

// ── The test's side ─────────────────────────────────────────────────────────

/// Hardly a pause between two attempts.
fn quick() -> Options {
    let mut options = Options::default();
    options.first_pause = Duration::from_millis(2);
    options.longest_pause = Duration::from_millis(10);
    options
}

fn connector(server: &Server) -> Connector {
    Connector::new(server.url().parse::<Settings>().unwrap()).unwrap()
}

/// Runs `test` beside the listener's work, which is dropped after it.
async fn beside<T>(server: &Server, options: Options, test: impl AsyncFnOnce(Listener) -> T) -> T {
    let (listener, work) = Listener::new(connector(server), options);
    tokio::select! {
        // What the test does before it first waits comes before the work.
        biased;
        value = test(listener) => value,
        () = work => panic!("the listener ended by itself"),
        () = tokio::time::sleep(PATIENCE) => panic!("the test waits for what does not come"),
    }
}

async fn next(subscription: &mut Subscription) -> Event {
    subscription.next().await.expect("an event, not the end")
}

/// What there is to read without waiting.
async fn at_hand(subscription: &mut Subscription) -> Vec<Event> {
    let mut events = Vec::new();
    while let Ok(event) = tokio::time::timeout(Duration::ZERO, subscription.next()).await {
        events.push(event.expect("an event, not the end"));
    }
    events
}

fn said(payload: &str) -> Event {
    Event::Notification {
        payload: payload.into(),
        process_id: SENDER,
    }
}

/// Waits until the status is as wanted.
async fn until(listener: &Listener, wanted: impl Fn(&Status) -> bool) -> Status {
    loop {
        let status = listener.status();
        if wanted(&status) {
            return status;
        }
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// Waits until the script says that it has got as far, or has ended.
async fn signal(said: &Receiver<()>) {
    while said.try_recv() == Err(TryRecvError::Empty) {
        tokio::time::sleep(Duration::from_millis(1)).await;
    }
}

/// The code of the error for which the listener does not listen.
fn code(status: &Status) -> Option<String> {
    match status {
        Status::NotListening {
            reason: Some(error),
            ..
        } => error.code().map(|code| code.as_str().to_owned()),
        _ => None,
    }
}

// ── Channels ────────────────────────────────────────────────────────────────

#[tokio::test]
async fn channels_share_a_flight_and_subscribers_a_channel() {
    let (go, gate) = gate();
    let server = serve_all(move |listener| {
        // Both were wanted before there was a connection. The names are
        // quoted.
        let mut peer = session(listener, &[r#"LISTEN "Two ""words""""#, r#"LISTEN "a""#]);
        peer.send(&notification("a", "1"));
        peer.send(&notification(r#"Two "words""#, ""));
        peer.send(&notification("nobody's", "x"));
        // The last of a channel is gone; the other one of the first is not.
        assert_eq!(flight(&mut peer), [r#"UNLISTEN "Two ""words""""#]);
        peer.send(&[command("UNLISTEN"), ready(b'I')].concat());
        gate.wait();
        peer.send(&notification("a", "2"));
        peer.expect_end();
    });
    beside(&server, quick(), async |listener| {
        let mut a = listener.subscribe("a").unwrap();
        let mut words = listener.subscribe(r#"Two "words""#).unwrap();
        assert_eq!((a.channel(), words.channel()), ("a", r#"Two "words""#));
        assert_eq!(
            [next(&mut a).await, next(&mut a).await],
            [Event::Listening, said("1")]
        );
        assert_eq!(next(&mut words).await, Event::Listening);
        assert_eq!(next(&mut words).await, said(""));
        // The server listens on it already, so nothing is asked for again.
        let mut late = listener.subscribe("a").unwrap();
        assert_eq!(next(&mut late).await, Event::Listening);
        drop(words);
        drop(late);
        go.send(()).unwrap();
        assert_eq!(next(&mut a).await, said("2"));
    })
    .await;
    server.finish();
}

#[test]
fn names_that_nothing_can_be_sent_to_are_refused() {
    let connector = Connector::new("postgresql://ada@localhost/app".parse().unwrap()).unwrap();
    let (listener, _work) = Listener::new(connector, Options::default());
    let long = "é".repeat(MAX_IDENTIFIER_LEN / 2) + "x";
    assert_eq!(long.len(), MAX_IDENTIFIER_LEN);
    for good in ["x", " ", "\"", &long] {
        assert_eq!(listener.subscribe(good).unwrap().channel(), good);
    }
    for bad in ["", "a\0b", &format!("{long}x")] {
        let refused: Result<_, InvalidChannel> = listener.subscribe(bad);
        assert!(refused.is_err(), "{bad:?}");
    }
}

/// The server may hand over a notification before it says that the `LISTEN` is
/// done. It waits for that, and the channels confirmed before do not.
#[tokio::test]
async fn what_comes_before_the_ready_waits_for_it() {
    let (go, gate) = gate();
    let server = serve_all(move |listener| {
        let mut peer = session(listener, &[r#"LISTEN "old""#]);
        assert_eq!(flight(&mut peer), [r#"LISTEN "new""#]);
        // Among the answers, and after the last of them.
        peer.send(&server::parsed());
        peer.send(&notification("old", "within"));
        peer.send(
            &[
                server::bound(),
                server::no_data(),
                server::complete("LISTEN"),
            ]
            .concat(),
        );
        peer.send(&notification("new", "early"));
        peer.send(&notification("old", "at once"));
        gate.wait();
        peer.send(&ready(b'I'));
        peer.send(&notification("new", "later"));
        peer.expect_end();
    });
    beside(&server, quick(), async |listener| {
        let mut old = listener.subscribe("old").unwrap();
        assert_eq!(next(&mut old).await, Event::Listening);
        let mut new = listener.subscribe("new").unwrap();
        assert_eq!(next(&mut old).await, said("within"));
        assert_eq!(next(&mut old).await, said("at once"));
        assert_eq!(at_hand(&mut new).await, []);
        go.send(()).unwrap();
        assert_eq!(next(&mut new).await, Event::Listening);
        assert_eq!(next(&mut new).await, said("early"));
        assert_eq!(next(&mut new).await, said("later"));
        assert_eq!(at_hand(&mut old).await, []);
    })
    .await;
    server.finish();
}

// ── Losses ──────────────────────────────────────────────────────────────────

const BOTH: [&str; 2] = [r#"LISTEN "a""#, r#"LISTEN "b""#];

/// A loss before, within and after the answers to a `LISTEN`, once with
/// subscribers that wait for their first event and once with subscribers that
/// had it.
#[tokio::test]
async fn a_loss_at_any_moment_of_a_listen_is_told_once_or_not_at_all() {
    #[derive(Clone, Copy, Debug, PartialEq)]
    enum Loss {
        Before,
        Within,
        After,
    }
    for loss in [Loss::Before, Loss::Within, Loss::After] {
        let (go, gate) = gate();
        let server = serve_all(move |listener| {
            let lose = || {
                let mut peer = asked(listener, &BOTH);
                match loss {
                    Loss::Before => {}
                    Loss::Within => {
                        peer.send(&listened(1));
                        // Held for `a`, and lost with the connection.
                        peer.send(&notification("a", "of a session that was lost"));
                    }
                    Loss::After => {
                        peer.send(&[listened(2), ready(b'I')].concat());
                        gate.wait();
                    }
                }
            };
            lose();
            let peer = session(listener, &BOTH);
            gate.wait();
            drop(peer);
            lose();
            let mut peer = session(listener, &BOTH);
            peer.send(&[notification("a", "end"), notification("b", "end")].concat());
            peer.expect_end();
        });
        let expected = match loss {
            Loss::Before | Loss::Within => vec![Event::Listening, Event::Gap],
            // Four sessions that listened, and three losses between them.
            Loss::After => vec![Event::Listening, Event::Gap, Event::Gap, Event::Gap],
        };
        beside(&server, quick(), async |listener| {
            let mut both = ["a", "b"].map(|channel| listener.subscribe(channel).unwrap());
            for (index, expected) in expected.iter().enumerate() {
                for subscription in &mut both {
                    assert_eq!(
                        next(subscription).await,
                        *expected,
                        "{loss:?}, event {index}"
                    );
                }
                // Read, so the next gap is another one.
                go.send(()).unwrap();
            }
            for subscription in &mut both {
                assert_eq!(next(subscription).await, said("end"), "{loss:?}");
            }
        })
        .await;
        server.finish();
    }
}

/// Five attempts that fail in five ways, one of them a connection that is
/// open and lost before the channels are confirmed, are one loss.
#[tokio::test]
async fn one_loss_is_one_gap_however_many_attempts_it_takes() {
    let (go, gate) = gate();
    let server = serve_all(move |listener| {
        let mut peer = session(listener, &BOTH);
        peer.send(&notification("a", "before"));
        gate.wait();
        drop(peer);
        // Closed without a word.
        drop(accept(listener));
        // The server starts up.
        let mut peer = accept(listener);
        peer.startup();
        peer.send(&error(
            b'E',
            "FATAL",
            "57P03",
            "the database system is starting up",
        ));
        drop(peer);
        // Lost with an open session.
        let mut peer = accept(listener);
        peer.log_in();
        drop(peer);
        // Lost before the channels are confirmed.
        let mut peer = asked(listener, &BOTH);
        peer.send(&listened(2));
        drop(peer);
        // Will not listen: the client gives the connection up.
        let mut peer = asked(listener, &BOTH);
        let refused = error(
            b'E',
            "ERROR",
            "25006",
            "cannot execute LISTEN during recovery",
        );
        peer.send(&[refused, ready(b'I')].concat());
        peer.expect_end();

        let mut peer = session(listener, &BOTH);
        peer.send(&notification("a", "after"));
        gate.wait();
        drop(peer);
        // The next loss is another one.
        let mut peer = session(listener, &BOTH);
        peer.send(&notification("a", "end"));
        peer.expect_end();
    });
    beside(&server, quick(), async |listener| {
        let mut a = listener.subscribe("a").unwrap();
        let mut b = listener.subscribe("b").unwrap();
        assert_eq!(
            [next(&mut a).await, next(&mut a).await],
            [Event::Listening, said("before")]
        );
        assert_eq!(next(&mut b).await, Event::Listening);
        go.send(()).unwrap();
        assert_eq!(
            [next(&mut a).await, next(&mut a).await],
            [Event::Gap, said("after")]
        );
        assert_eq!(next(&mut b).await, Event::Gap);
        assert_eq!(
            (at_hand(&mut a).await, at_hand(&mut b).await),
            (vec![], vec![])
        );
        go.send(()).unwrap();
        assert_eq!(
            [next(&mut a).await, next(&mut a).await],
            [Event::Gap, said("end")]
        );
    })
    .await;
    server.finish();
}

/// The gap comes when the server listens again, not when the loss is noticed.
/// Otherwise what is sent between the two would be missed without a word.
#[tokio::test]
async fn the_gap_comes_once_the_channel_is_listened_on_again() {
    let (go, gate) = gate();
    let server = serve_all(move |listener| {
        let peer = session(listener, &[r#"LISTEN "a""#]);
        gate.wait();
        drop(peer);
        let mut peer = asked(listener, &[r#"LISTEN "a""#]);
        peer.send(&listened(1));
        gate.wait();
        peer.send(&ready(b'I'));
        peer.expect_end();
    });
    beside(&server, quick(), async |listener| {
        let mut a = listener.subscribe("a").unwrap();
        assert_eq!(next(&mut a).await, Event::Listening);
        go.send(()).unwrap();
        until(&listener, |status| *status != Status::Listening).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(at_hand(&mut a).await, []);
        go.send(()).unwrap();
        assert_eq!(next(&mut a).await, Event::Gap);
    })
    .await;
    server.finish();
}

#[tokio::test]
async fn a_subscription_added_during_a_loss_has_missed_nothing() {
    let (go, gate) = gate();
    let server = serve_all(move |listener| {
        let peer = session(listener, &[r#"LISTEN "a""#]);
        gate.wait();
        drop(peer);
        gate.wait();
        // What came in the meantime is in the one flight. `c` came and went.
        let mut peer = session(listener, &BOTH);
        peer.send(&[notification("a", "end"), notification("b", "end")].concat());
        peer.expect_end();
    });
    beside(&server, quick(), async |listener| {
        let mut old = listener.subscribe("a").unwrap();
        assert_eq!(next(&mut old).await, Event::Listening);
        go.send(()).unwrap();
        until(&listener, |status| *status != Status::Listening).await;
        let mut same = listener.subscribe("a").unwrap();
        let mut other = listener.subscribe("b").unwrap();
        drop(listener.subscribe("c").unwrap());
        go.send(()).unwrap();
        assert_eq!(
            [next(&mut old).await, next(&mut old).await],
            [Event::Gap, said("end")]
        );
        for new in [&mut same, &mut other] {
            assert_eq!(
                [next(new).await, next(new).await],
                [Event::Listening, said("end")]
            );
        }
    })
    .await;
    server.finish();
}

#[tokio::test]
async fn the_status_says_since_when_and_why() {
    let (go, gate) = gate();
    let server = serve_all(move |listener| {
        let mut opened = false;
        // Every attempt is refused, in one way and then in the other, until
        // the test has seen it.
        while gate.0.try_recv().is_err() {
            let mut peer = accept(listener);
            peer.startup();
            peer.send(&error(b'E', "FATAL", "53300", "too many clients already"));
            opened = true;
        }
        assert!(opened);
        while gate.0.try_recv().is_err() {
            let mut peer = asked(listener, &[r#"LISTEN "a""#]);
            let refused = error(
                b'E',
                "ERROR",
                "25006",
                "cannot execute LISTEN during recovery",
            );
            peer.send(&[refused, ready(b'I')].concat());
            peer.expect_end();
        }
        let mut peer = session(listener, &[r#"LISTEN "a""#]);
        gate.wait();
        let killed = "terminating connection due to administrator command";
        peer.send(&error(b'E', "FATAL", "57P01", killed));
        drop(peer);
        // The next attempt is left waiting, so the reason stays.
        gate.wait();
    });
    beside(&server, quick(), async |listener| {
        let begun = Instant::now();
        let Status::NotListening {
            since: first,
            reason: None,
        } = listener.status()
        else {
            panic!("{:?}", listener.status());
        };
        assert!(first <= begun);
        let mut a = listener.subscribe("a").unwrap();
        // Since the beginning, however often it was tried and whatever it was.
        for expected in ["53300", "25006"] {
            let status = until(&listener, |status| {
                code(status).as_deref() == Some(expected)
            })
            .await;
            let Status::NotListening { since, .. } = status else {
                unreachable!()
            };
            assert_eq!(since, first);
            go.send(()).unwrap();
        }
        assert_eq!(next(&mut a).await, Event::Listening);
        // It was so before the subscriber heard of it.
        assert_eq!(listener.status(), Status::Listening);
        let listened = Instant::now();
        go.send(()).unwrap();
        let status = until(&listener, |status| *status != Status::Listening).await;
        let Status::NotListening { since, .. } = &status else {
            unreachable!()
        };
        assert!(*since >= listened);
        assert_eq!(code(&status).as_deref(), Some("57P01"));
        go.send(()).unwrap();
    })
    .await;
    server.finish();
}

// ── The clock ───────────────────────────────────────────────────────────────

#[tokio::test]
async fn the_pauses_grow_and_begin_again_after_a_steady_connection() {
    let mut options = Options::default();
    options.first_pause = Duration::from_millis(800);
    options.longest_pause = Duration::from_millis(1_000);
    options.steady = Duration::from_millis(300);
    let (ends, ended) = channel::<()>();
    let server = serve_all(move |listener| {
        let _ends = ends;
        let mut last = Instant::now();
        let mut after = || {
            let peer = accept(listener);
            let pause = last.elapsed();
            last = Instant::now();
            (peer, pause)
        };
        // At once; then the first pause and the longest, each cut by less than
        // a half. A pause begins after the loss, so these are lower bounds.
        for least in [0, 400, 500] {
            let (_, pause) = after();
            assert!(
                pause >= Duration::from_millis(least),
                "{pause:?} for {least}"
            );
        }
        let (mut peer, pause) = after();
        assert!(pause >= Duration::from_millis(500), "{pause:?}");
        // One that has listened for long enough: at once, and not after half
        // of the longest pause. A busy machine may take its time over one of
        // five.
        let at_once = (0..5).any(|_| {
            peer.log_in();
            std::thread::sleep(Duration::from_millis(500));
            peer.stream.shutdown(Shutdown::Both).unwrap();
            let lost = Instant::now();
            peer = accept(listener);
            lost.elapsed() < Duration::from_millis(400)
        });
        assert!(at_once);
        // Then from the start.
        let again = Instant::now();
        drop(peer);
        drop(accept(listener));
        assert!(
            again.elapsed() >= Duration::from_millis(400),
            "{:?}",
            again.elapsed()
        );
    });
    beside(&server, options, async |_listener| {
        signal(&ended).await;
    })
    .await;
    server.finish();
}

/// The script's times are taken before it sends, so they are lower bounds of
/// what the client waited, also on a machine that stops for a moment. After a
/// stop longer than `ANSWER` the client would be right to give up.
#[tokio::test]
async fn a_silent_server_is_asked_and_one_that_does_not_answer_is_lost() {
    const SILENCE: Duration = Duration::from_millis(300);
    const ANSWER: Duration = Duration::from_millis(1_200);
    let mut options = quick();
    options.silence = SILENCE;
    options.answer = ANSWER;
    let server = serve_all(|listener| {
        let mut peer = asked(listener, &[r#"LISTEN "a""#]);
        let mut last = Instant::now();
        peer.send(&[listened(1), ready(b'I')].concat());
        for _ in 0..2 {
            // A `Sync` alone, not before the time is over.
            assert_eq!(peer.until_sync(), "S");
            assert!(last.elapsed() >= SILENCE, "{:?}", last.elapsed());
            last = Instant::now();
            peer.send(&ready(b'I'));
        }
        // Whoever speaks is not asked. If the machine stops for as long as the
        // silence may last, a question comes all the same, and it may cross
        // the message after that silence.
        let mut before = last;
        for _ in 0..12 {
            std::thread::sleep(SILENCE / 6);
            peer.stream.set_nonblocking(true).unwrap();
            let asked = peer.stream.peek(&mut [0]).is_ok();
            peer.stream.set_nonblocking(false).unwrap();
            if asked {
                assert_eq!(peer.until_sync(), "S");
                assert!(before.elapsed() >= SILENCE, "{:?}", before.elapsed());
                peer.send(&ready(b'I'));
            }
            (before, last) = (last, Instant::now());
            peer.send(&notification("a", "here"));
        }
        assert_eq!(peer.until_sync(), "S");
        assert!(before.elapsed() >= SILENCE, "{:?}", before.elapsed());
        // No answer, and no other question.
        peer.expect_end();
        let waited = SILENCE + ANSWER;
        assert!(before.elapsed() >= waited, "{:?}", before.elapsed());

        // The same for a `LISTEN` that is not answered.
        let mut peer = asked(listener, &[r#"LISTEN "a""#]);
        let last = Instant::now();
        peer.send(&listened(1));
        peer.expect_end();
        assert!(last.elapsed() >= ANSWER, "{:?}", last.elapsed());

        let mut peer = session(listener, &[r#"LISTEN "a""#]);
        peer.send(&notification("a", "end"));
        while let Some((tag, _)) = peer.message() {
            assert_eq!(tag, b'S');
            peer.send(&ready(b'I'));
        }
    });
    beside(&server, options, async |listener| {
        let mut a = listener.subscribe("a").unwrap();
        assert_eq!(next(&mut a).await, Event::Listening);
        for _ in 0..12 {
            assert_eq!(next(&mut a).await, said("here"));
        }
        let status = until(&listener, |status| *status != Status::Listening).await;
        let Status::NotListening {
            reason: Some(error),
            ..
        } = status
        else {
            panic!("{status:?}");
        };
        assert_eq!(error.kind(), ErrorKind::ConnectionLost);
        assert_eq!(
            [next(&mut a).await, next(&mut a).await],
            [Event::Gap, said("end")]
        );
    })
    .await;
    server.finish();
}

/// The answer is due by its own time, however much later the silence would be
/// over.
#[tokio::test]
async fn an_answer_is_not_waited_for_as_long_as_a_silence_may_last() {
    let mut options = quick();
    options.silence = Duration::MAX;
    options.answer = Duration::from_secs(1);
    let server = serve_all(|listener| {
        let mut peer = asked(listener, &[r#"LISTEN "a""#]);
        peer.expect_end();
        let mut peer = asked(listener, &[r#"LISTEN "a""#]);
        // In a transaction it would be sent nothing, so that is no answer.
        peer.send(&[listened(1), ready(b'T')].concat());
        peer.expect_end();
        let mut peer = session(listener, &[r#"LISTEN "a""#]);
        peer.send(&notification("a", "end"));
        peer.expect_end();
    });
    beside(&server, options, async |listener| {
        let mut a = listener.subscribe("a").unwrap();
        assert_eq!(
            [next(&mut a).await, next(&mut a).await],
            [Event::Listening, said("end")]
        );
    })
    .await;
    server.finish();
}

/// Every time can be switched off by one that no clock reaches.
#[tokio::test]
async fn a_time_without_end_is_never_over() {
    let server = serve_all(|listener| {
        let mut peer = session(listener, &[r#"LISTEN "a""#]);
        peer.send(&notification("a", "1"));
        peer.expect(b'X');
        peer.expect_end();
    });
    let mut options = Options::default();
    options.first_pause = Duration::MAX;
    options.longest_pause = Duration::MAX;
    options.steady = Duration::MAX;
    options.silence = Duration::MAX;
    options.answer = Duration::MAX;
    let (listener, work) = Listener::new(connector(&server), options);
    let consumer = async {
        let mut a = listener.subscribe("a").unwrap();
        assert_eq!(
            [next(&mut a).await, next(&mut a).await],
            [Event::Listening, said("1")]
        );
        listener.stop();
        assert_eq!(a.next().await, None);
    };
    let both = async { tokio::join!(work, consumer) };
    tokio::time::timeout(PATIENCE, both).await.unwrap();
    server.finish();
}

// ── Consumers ───────────────────────────────────────────────────────────────

/// A worker waits for an event and for something else, over and over.
#[tokio::test]
async fn a_wait_that_is_given_up_loses_no_event() {
    const COUNT: usize = 500;
    let server = serve_all(|listener| {
        let mut peer = session(listener, &[r#"LISTEN "a""#]);
        for number in 0..COUNT {
            peer.send(&notification("a", &number.to_string()));
            if number % 50 == 0 {
                std::thread::sleep(Duration::from_millis(2));
            }
        }
        peer.expect_end();
    });
    beside(&server, quick(), async |listener| {
        let mut a = listener.subscribe("a").unwrap();
        let (mut events, mut given_up) = (Vec::new(), 0);
        while events.len() < COUNT + 1 {
            tokio::select! {
                event = a.next() => events.push(event.unwrap()),
                () = tokio::task::yield_now() => given_up += 1,
            }
        }
        assert!(given_up > 0);
        assert_eq!(events[0], Event::Listening);
        for (number, event) in events[1..].iter().enumerate() {
            assert_eq!(*event, said(&number.to_string()));
        }
    })
    .await;
    server.finish();
}

/// Who does not read holds up neither the others nor the server, and learns
/// where something is missing. A loss of the connection is in the same gap as
/// long as that is unread.
#[tokio::test]
async fn a_consumer_that_does_not_read_gets_one_gap() {
    let (go, gate) = gate();
    let server = serve_all(move |listener| {
        let both = [r#"LISTEN "quick""#, r#"LISTEN "slow""#];
        let mut peer = session(listener, &both);
        for number in 0..1_000 {
            peer.send(&notification("slow", &number.to_string()));
        }
        peer.send(&notification("quick", "read"));
        gate.wait();
        drop(peer);
        let mut peer = session(listener, &both);
        peer.send(&notification("slow", "lost as well"));
        peer.send(&notification("quick", "read"));
        gate.wait();
        peer.send(&notification("slow", "whole again"));
        peer.expect_end();
    });
    let mut options = quick();
    options.queue = 4;
    beside(&server, options, async |listener| {
        let mut fast = listener.subscribe("quick").unwrap();
        let mut slow = listener.subscribe("slow").unwrap();
        assert_eq!(
            [next(&mut fast).await, next(&mut fast).await],
            [Event::Listening, said("read")]
        );
        go.send(()).unwrap();
        assert_eq!(
            [next(&mut fast).await, next(&mut fast).await],
            [Event::Gap, said("read")]
        );
        // Four places: one for the first event, three for the first three.
        let expected = [
            Event::Listening,
            said("0"),
            said("1"),
            said("2"),
            Event::Gap,
        ];
        assert_eq!(at_hand(&mut slow).await, expected);
        go.send(()).unwrap();
        assert_eq!(next(&mut slow).await, said("whole again"));
    })
    .await;
    server.finish();
}

/// A burst that comes in one piece is no reason to call a consumer slow that
/// reads whenever it has its turn on the same thread.
#[tokio::test]
async fn a_burst_leaves_no_gap_with_a_consumer_that_reads() {
    const COUNT: usize = 20_000;
    let server = serve_all(|listener| {
        let mut peer = session(listener, &[r#"LISTEN "a""#]);
        let burst: Vec<u8> = (0..COUNT)
            .flat_map(|number| notification("a", &number.to_string()))
            .collect();
        peer.send(&burst);
        peer.expect_end();
    });
    beside(&server, quick(), async |listener| {
        let mut a = listener.subscribe("a").unwrap();
        assert_eq!(next(&mut a).await, Event::Listening);
        for number in 0..COUNT {
            assert_eq!(next(&mut a).await, said(&number.to_string()));
        }
    })
    .await;
    server.finish();
}

/// The handles and subscriptions go to other threads; the work stays.
#[tokio::test]
async fn every_thread_can_subscribe() {
    fn is_shared<T: Clone + Send + Sync + 'static>(_: &T) {}
    fn is_sent<T: Send + 'static>(_: &T) {}
    let (heard, all_gone) = channel();
    let server = serve_all(move |listener| {
        let mut peer = accept(listener);
        peer.log_in();
        // The threads come and go in any order, some of them together.
        let (mut come, mut gone) = (0, 0);
        while gone < 4 {
            let statements = flight(&mut peer);
            peer.send(&[listened(statements.len()), ready(b'I')].concat());
            for statement in statements {
                let (command, channel) = statement.split_once(' ').unwrap();
                let channel = channel.trim_matches('"');
                match command {
                    "LISTEN" => {
                        come += 1;
                        peer.send(&notification(channel, channel));
                    }
                    "UNLISTEN" => gone += 1,
                    other => panic!("{other}"),
                }
            }
        }
        assert_eq!(come, 4);
        heard.send(()).unwrap();
        peer.expect_end();
    });
    beside(&server, quick(), async |listener| {
        is_shared(&listener);
        is_sent(&listener.subscribe("x").unwrap());
        let threads: Vec<_> = (0..4)
            .map(|number| {
                let listener = listener.clone();
                std::thread::spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread();
                    let runtime = { runtime }.build().unwrap();
                    let channel = number.to_string();
                    let mut subscription = listener.subscribe(&channel).unwrap();
                    let events = [
                        runtime.block_on(subscription.next()).unwrap(),
                        runtime.block_on(subscription.next()).unwrap(),
                    ];
                    assert_eq!(events, [Event::Listening, said(&channel)]);
                })
            })
            .collect();
        while threads.iter().any(|thread| !thread.is_finished()) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        threads
            .into_iter()
            .for_each(|thread| thread.join().unwrap());
        // Nobody is left on any channel, and the server hears of it.
        signal(&all_gone).await;
    })
    .await;
    server.finish();
}

/// The work runs again only when it is called: a timer that ends would make up
/// for a call that was missed.
fn without_timers() -> Options {
    let mut options = quick();
    options.silence = Duration::MAX;
    options.answer = Duration::MAX;
    options
}

/// Does what it is asked for until the client is gone, and keeps in `listens`
/// what that comes to.
fn obeys(listener: &TcpListener, listens: &Mutex<BTreeSet<String>>) {
    let mut peer = accept(listener);
    peer.log_in();
    loop {
        let mut statements = 0;
        while let Some((tag, body)) = peer.message() {
            match tag {
                b'P' => {
                    let text = String::from_utf8(body).unwrap();
                    let (command, channel) = text.trim_matches('\0').split_once(' ').unwrap();
                    let mut listens = listens.lock().unwrap();
                    // Nothing is asked for twice.
                    assert!(match command {
                        "LISTEN" => listens.insert(channel.to_owned()),
                        _ => listens.remove(channel),
                    });
                    statements += 1;
                }
                b'S' => break,
                _ => {}
            }
        }
        if statements == 0 {
            return;
        }
        peer.send(&[listened(statements), ready(b'I')].concat());
    }
}

/// Many come and go on every thread while the work runs. Nobody may wait in
/// vain, and in the end the server listens for nobody.
#[tokio::test]
async fn a_crowd_that_comes_and_goes_is_served() {
    fn come_and_go(thread: usize, listener: &Listener) {
        let runtime = tokio::runtime::Builder::new_current_thread();
        let runtime = { runtime }.build().unwrap();
        let mut kept = None;
        for number in 0..400 {
            let channel = (number * (thread + 1) % 7).to_string();
            let mut subscription = listener.clone().subscribe(&channel).unwrap();
            // Some go before anyone took notice of them.
            if number % 3 > 0 {
                let event = runtime.block_on(subscription.next());
                assert_eq!(event, Some(Event::Listening));
            }
            // Some stay until the next has come.
            if number % 4 > 0 {
                kept = Some(subscription);
            }
        }
        drop(kept);
    }
    let listens = Arc::new(Mutex::new(BTreeSet::new()));
    let kept = Arc::clone(&listens);
    let server = serve_all(move |listener| obeys(listener, &kept));
    beside(&server, without_timers(), async |listener| {
        let threads: Vec<_> = (0..4)
            .map(|thread| {
                let listener = listener.clone();
                std::thread::spawn(move || come_and_go(thread, &listener))
            })
            .collect();
        while threads.iter().any(|thread| !thread.is_finished()) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        threads
            .into_iter()
            .for_each(|thread| thread.join().unwrap());
        while !listens.lock().unwrap().is_empty() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    server.finish();
}

/// One comes while the work takes in another, and so is neither among those
/// that it sees now nor there to wake it later. The waker of the other is
/// called at just that moment, and here it is what subscribes.
#[tokio::test]
async fn nobody_is_overlooked_who_comes_while_the_work_is_busy() {
    struct Comes(Listener, Mutex<Option<Subscription>>);
    impl Wake for Comes {
        fn wake(self: Arc<Self>) {
            let subscription = self.0.subscribe("inner").unwrap();
            *self.1.lock().unwrap() = Some(subscription);
        }
    }
    let server = serve_all(|listener| obeys(listener, &Mutex::default()));
    beside(&server, without_timers(), async |listener| {
        let mut first = listener.subscribe("a").unwrap();
        assert_eq!(next(&mut first).await, Event::Listening);
        // The server listens on the channel, so the event comes as soon as the
        // work takes notice, and it has not had its turn yet.
        let mut outer = listener.subscribe("a").unwrap();
        let comes = Arc::new(Comes(listener.clone(), Mutex::default()));
        let waker = Waker::from(Arc::clone(&comes));
        let waits = pin!(outer.next()).poll(&mut Context::from_waker(&waker));
        assert!(waits.is_pending());
        let mut inner = loop {
            if let Some(inner) = comes.1.lock().unwrap().take() {
                break inner;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(next(&mut inner).await, Event::Listening);
    })
    .await;
    server.finish();
}

// ── The end ─────────────────────────────────────────────────────────────────

#[tokio::test]
async fn stop_says_goodbye_and_ends_every_subscription() {
    let server = serve_all(|listener| {
        let mut peer = session(listener, &[r#"LISTEN "a""#]);
        peer.send(&notification("a", "1"));
        peer.expect(b'X');
        peer.expect_end();
    });
    let (listener, work) = Listener::new(connector(&server), quick());
    let mut a = listener.subscribe("a").unwrap();
    let mut other = listener.subscribe("a").unwrap();
    let consumer = async {
        assert_eq!(
            [next(&mut other).await, next(&mut other).await],
            [Event::Listening, said("1")]
        );
        // One waits while the end comes.
        listener.stop();
        assert_eq!(other.next().await, None);
    };
    tokio::join!(work, consumer);
    // What had come can still be read.
    assert_eq!(a.next().await, Some(Event::Listening));
    assert_eq!(a.next().await, Some(said("1")));
    assert_eq!((a.next().await, a.next().await), (None, None));
    assert_eq!(listener.subscribe("late").unwrap().next().await, None);
    let status = listener.status();
    assert!(
        matches!(
            status,
            Status::NotListening {
                reason: Some(_),
                ..
            }
        ),
        "{status:?}"
    );
    server.finish();
}

/// It ends in the middle of what it does: while it waits for the server, and
/// while it waits for the next attempt.
#[tokio::test]
async fn stop_waits_neither_for_the_server_nor_for_a_pause() {
    for says_something in [false, true] {
        let (go, gate) = gate();
        let (asks, asked) = channel();
        let server = serve_all(move |listener| {
            let mut peer = accept(listener);
            peer.untyped();
            asks.send(()).unwrap();
            if says_something {
                peer.send(&error(
                    b'E',
                    "FATAL",
                    "57P03",
                    "the database system is starting up",
                ));
                drop(peer);
                gate.wait();
            } else {
                gate.wait();
                peer.expect_end();
            }
        });
        let mut options = Options::default();
        options.first_pause = Duration::from_secs(60);
        options.longest_pause = Duration::from_secs(60);
        let (listener, work) = Listener::new(connector(&server), options);
        let mut a = listener.subscribe("a").unwrap();
        let begun = Instant::now();
        let stop = async {
            signal(&asked).await;
            if says_something {
                until(&listener, |status| code(status).as_deref() == Some("57P03")).await;
            }
            listener.stop();
        };
        tokio::join!(work, stop);
        assert!(
            begun.elapsed() < Duration::from_secs(5),
            "{:?}",
            begun.elapsed()
        );
        assert_eq!(a.next().await, None);
        go.send(()).unwrap();
        server.finish();
    }
}

#[tokio::test]
async fn it_ends_with_the_last_handle_and_the_last_subscription() {
    let (go, gate) = gate();
    let server = serve_all(move |listener| {
        let mut peer = session(listener, &[r#"LISTEN "a""#]);
        gate.wait();
        peer.send(&notification("a", "1"));
        // It says goodbye to the server, and does not trouble to unlisten.
        peer.expect(b'X');
        peer.expect_end();
    });
    let (listener, work) = Listener::new(connector(&server), quick());
    let consumer = async {
        let mut a = listener.subscribe("a").unwrap();
        assert_eq!(next(&mut a).await, Event::Listening);
        let other = listener.clone();
        drop(listener);
        drop(other);
        // A subscription alone keeps it going.
        go.send(()).unwrap();
        assert_eq!(next(&mut a).await, said("1"));
    };
    tokio::join!(work, consumer);
    server.finish();
}

/// Also when the work never began.
#[tokio::test]
async fn a_dropped_future_ends_every_subscription() {
    let server = serve_all(|listener| {
        let mut peer = session(listener, &[r#"LISTEN "a""#]);
        peer.expect_end();
    });
    let (listener, work) = Listener::new(connector(&server), quick());
    let mut a = listener.subscribe("a").unwrap();
    {
        let mut work = Box::pin(work);
        tokio::select! {
            () = &mut work => panic!("it ended by itself"),
            event = a.next() => assert_eq!(event, Some(Event::Listening)),
        }
        // Not taken in yet.
        let mut late = listener.subscribe("b").unwrap();
        drop(work);
        assert_eq!(late.next().await, None);
    }
    assert_eq!(a.next().await, None);
    server.finish();

    let connector = Connector::new("postgresql://ada@localhost/app".parse().unwrap()).unwrap();
    let (listener, work) = Listener::new(connector, Options::default());
    let mut a = listener.subscribe("a").unwrap();
    drop(work);
    assert_eq!(a.next().await, None);
}

/// Wherever the work is given up, its socket is closed and nobody waits for
/// an event any more.
#[tokio::test]
async fn the_work_can_be_dropped_at_every_poll() {
    let over = Arc::new(AtomicBool::new(false));
    let last = Arc::clone(&over);
    let server = serve_all(move |listener| {
        // A login and a flight, answered piece by piece; then the connection
        // is lost. The client can be gone at every point of it.
        let login = vec![server::greeting()];
        let flight = vec![
            listened(1),
            notification("a", "early"),
            ready(b'I'),
            notification("a", "late"),
        ];
        loop {
            let mut stream = accept(listener).stream;
            if last.load(Ordering::SeqCst) {
                return;
            }
            for answers in [&login, &flight] {
                let there = matches!(stream.read(&mut [0; 4_096]), Ok(read) if read > 0);
                let told = |answer: &Vec<u8>| stream.write_all(answer).is_ok();
                if !there || !answers.iter().all(told) {
                    break;
                }
            }
        }
    });
    let mut furthest = 0;
    for polls in 0..80 {
        let (listener, work) = Listener::new(connector(&server), quick());
        let mut a = listener.subscribe("a").unwrap();
        let mut work = Box::pin(work);
        let mut other = None;
        let mut left = polls;
        let polled = std::future::poll_fn(|cx| {
            if left > 0 {
                assert!(work.as_mut().poll(cx).is_pending());
                left -= 1;
            }
            if other.is_none() && polls - left == 4 {
                other = Some(listener.subscribe("b").unwrap());
            }
            match left {
                0 => Poll::Ready(()),
                _ => Poll::Pending,
            }
        });
        tokio::time::timeout(PATIENCE, polled).await.unwrap();
        drop(work);
        let mut events = Vec::new();
        let to_the_end = async {
            while let Some(event) = a.next().await {
                events.push(event);
            }
            if let Some(mut other) = other {
                while other.next().await.is_some() {}
            }
        };
        let end = tokio::time::timeout(PATIENCE, to_the_end).await;
        assert!(end.is_ok(), "after {polls} polls");
        // What was handed over makes sense up to where it ends.
        assert!(
            matches!(events.first(), None | Some(Event::Listening)),
            "{events:?}"
        );
        let begun = events.iter().filter(|event| **event == Event::Listening);
        assert!(begun.count() <= 1, "{events:?}");
        furthest = furthest.max(events.len());
    }
    // It got as far as to a loss and beyond.
    assert!(furthest > 4, "{furthest}");
    over.store(true, Ordering::SeqCst);
    drop(TcpStream::connect(("127.0.0.1", server.port)).unwrap());
    server.finish();
}
