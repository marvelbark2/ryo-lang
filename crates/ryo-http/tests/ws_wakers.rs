//! Nothing hangs on when a connection is polled: one that is polled only
//! when it was woken must do what another does that is polled after every
//! step besides, at the same time and in the same order. A wake-up that was
//! lost, or a state that a poll too many changes, makes the two differ.

mod ws_support;

use std::cell::Cell;
use std::future::Future;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use bytes::Bytes;
use proptest::prelude::*;
use ryo_http::ws::{Close, CloseCause, Config, Message};
use tokio::sync::Notify;
use tokio::time::{Instant, sleep};
use ws_support::*;

/// What happens to a connection: the client's doing, the handler's, the
/// driver's, or time.
#[derive(Clone, Debug)]
enum Step {
    Messages(usize, usize),
    /// Half a message, then the other half.
    Half,
    Ping,
    Pong,
    /// Frames that no client may send.
    Breach(usize),
    ClientReads(bool),
    ClientCloses,
    ClientEnds,
    ClientFails,
    HandlerTakes(usize),
    HandlerSends(usize, usize),
    HandlerCloses,
    HandlerVanishes,
    ExchangeCloses,
    /// With a grace period of so many seconds from now: a second one may end
    /// it sooner.
    Shutdown(u64),
    Seconds(u64),
}

fn step() -> impl Strategy<Value = Step> {
    // The bounds the module states lie within reach: 64 KiB unread, half of
    // it, 256 messages queued, 30 seconds twice.
    prop_oneof![
        6 => (prop_oneof![Just(1), 1..80usize], prop_oneof![Just(0), Just(1000), Just(20_000usize)])
            .prop_map(|(n, len)| Step::Messages(n, len)),
        8 => prop_oneof![1..5usize, 1..100usize, Just(1000)].prop_map(Step::HandlerTakes),
        4 => (1..5usize, prop_oneof![Just(1), Just(1000), Just(20_000usize)])
            .prop_map(|(n, len)| Step::HandlerSends(n, len)),
        2 => Just(Step::HandlerSends(300, 1000)),
        8 => prop_oneof![1..40u64, Just(29), Just(31), Just(61)].prop_map(Step::Seconds),
        3 => Just(Step::Ping),
        2 => Just(Step::Pong),
        2 => Just(Step::Half),
        3 => any::<bool>().prop_map(Step::ClientReads),
        1 => (0..4usize).prop_map(Step::Breach),
        1 => Just(Step::ClientCloses),
        1 => Just(Step::ClientEnds),
        1 => Just(Step::ClientFails),
        1 => Just(Step::HandlerCloses),
        1 => Just(Step::HandlerVanishes),
        1 => Just(Step::ExchangeCloses),
        2 => prop_oneof![Just(30), Just(5u64)].prop_map(Step::Shutdown),
    ]
}

/// What the client, the handler and the task of the connection see, each
/// with the step and the second.
fn observe(steps: &[Step], polled_besides: bool) -> Vec<String> {
    paused(async {
        let started = Instant::now();
        let (client, socket, connection) = open(Config::new(1 << 20));
        let mut socket = Some(socket);
        let poke = Rc::new(Notify::new());
        let done = Rc::new(Cell::new(None));
        tokio::task::spawn_local({
            let (poke, done) = (poke.clone(), done.clone());
            async move {
                let mut connection = pin!(connection);
                let mut poked = pin!(async {
                    loop {
                        poke.notified().await;
                    }
                });
                let finished = std::future::poll_fn(|cx| {
                    let _: Poll<()> = poked.as_mut().poll(cx);
                    connection.as_mut().poll(cx)
                });
                done.set(Some((finished.await.clean, started.elapsed())));
            }
        });
        let rest = async || {
            settle().await;
            if polled_besides {
                poke.notify_one();
                settle().await;
            }
        };
        let mut seen = Vec::new();
        let mut half = false;
        for (i, step) in steps.iter().enumerate() {
            let mut waits = 0;
            match *step {
                Step::Messages(n, len) => {
                    // Not within another one.
                    let op = if half { PONG } else { BIN };
                    let len = if half { 0 } else { len };
                    for _ in 0..n {
                        client.send(frame(op, &vec![3; len]));
                    }
                }
                Step::Half => {
                    client.send(match half {
                        false => unfinished(BIN, b"x"),
                        true => frame(CONT, b"y"),
                    });
                    half = !half;
                }
                Step::Ping => client.send(frame(PING, b"p")),
                Step::Pong => client.send(frame(PONG, b"")),
                Step::Breach(k) => client.send(match k {
                    0 => frame(3, b""),
                    1 => frame(TEXT, b"\xff"),
                    2 => head(0x80 | BIN, 1 << 40),
                    _ => frame(CLOSE, b"\x03"),
                }),
                Step::ClientReads(reads) => client.read(reads),
                Step::ClientCloses => client.send(close_frame(1000, "bye")),
                Step::ClientEnds => client.end(),
                Step::ClientFails => client.fail(),
                Step::HandlerTakes(n) => {
                    if let Some(s) = &socket {
                        let mut cx = Context::from_waker(Waker::noop());
                        let taken = (0..n)
                            .map_while(|_| match s.poll_message(&mut cx) {
                                Poll::Ready(m) => m,
                                Poll::Pending => None,
                            })
                            .count();
                        seen.push(format!("{i}: {taken} taken"));
                    }
                }
                Step::HandlerSends(n, len) => {
                    if let Some(s) = &socket {
                        let message = Message::Binary(Bytes::from(vec![1; len]));
                        for _ in 0..n {
                            if s.send(message.clone()).is_err() {
                                break;
                            }
                            // A burst's end depends on what the transport has
                            // room for: let it have what a poll gives it.
                            tokio::task::yield_now().await;
                        }
                    }
                }
                Step::HandlerCloses => {
                    if let Some(s) = &socket {
                        s.close(Close::new(CloseCause::Denied));
                    }
                }
                Step::HandlerVanishes => socket = None,
                Step::ExchangeCloses => client.signals.close(),
                Step::Shutdown(grace) => {
                    // By the paused clock.
                    let deadline = Instant::now() + secs(grace);
                    client.signals.shutdown(deadline.into_std());
                }
                Step::Seconds(n) => waits = n,
            }
            loop {
                rest().await;
                let now = started.elapsed().as_secs();
                for f in client.frames() {
                    seen.push(format!("{i}, {now} s: {} of {}", f.op, f.payload.len()));
                }
                if waits == 0 {
                    break;
                }
                let stride = waits.min(5);
                waits -= stride;
                sleep(secs(stride)).await;
            }
            seen.push(format!(
                "{i}, {step:?}: {:?}, unread {}, finished {}, dropped {}, done {:?}",
                socket.as_ref().map(|s| (s.end(), s.events().is_closed())),
                client.unread(),
                client.finished(),
                client.dropped(),
                done.get(),
            ));
        }
        seen
    })
}

proptest! {
    #![proptest_config(ProptestConfig {
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn a_connection_needs_no_poll_it_was_not_woken_for(
        steps in proptest::collection::vec(step(), 1..16),
    ) {
        let (woken, polled) = (observe(&steps, false), observe(&steps, true));
        for (w, p) in woken.iter().zip(&polled) {
            prop_assert_eq!(w, p);
        }
        prop_assert_eq!(woken.len(), polled.len());
    }
}
