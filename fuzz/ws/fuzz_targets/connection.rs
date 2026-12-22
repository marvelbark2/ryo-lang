//! A whole connection, its client, its handler and its clock driven by the
//! input. Whatever happens in whatever order: what the client receives is
//! well-formed, with one Close at most and nothing after it; the ending is
//! decided once; messages arrive in order; no wait lasts for ever, whichever
//! wake-up it hangs on, and the transport is let go of at the end.

#![no_main]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use bytes::Bytes;
use libfuzzer_sys::fuzz_target;
use ryo_http::ws::{self, Close, CloseCause, Config, End, EndCause, Message, Text};

#[allow(dead_code, reason = "a part of what the tests use")]
#[path = "../../../crates/ryo-http/tests/ws_support/memory.rs"]
mod memory;

use memory::{BIN, CLOSE, CONT, Client, Frame, PING, PONG, TEXT, close_frame, frame, raw};

thread_local! {
    static RUNTIME: tokio::runtime::Runtime = tokio::runtime::Builder::new_current_thread()
        .enable_time()
        .start_paused(true)
        .build()
        .unwrap();
}

/// Whether the task that polls the connection was woken.
struct Woken(AtomicBool);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.store(true, Ordering::Relaxed);
    }
}

/// What the client has received so far, held to the rules.
#[derive(Default)]
struct Received {
    in_message: bool,
    closed: bool,
}

impl Received {
    fn check(&mut self, frames: Vec<Frame>) {
        for f in frames {
            assert!(!self.closed, "{f:?} after the Close");
            match f.op {
                TEXT | BIN => {
                    assert!(!self.in_message);
                    self.in_message = !f.fin;
                }
                CONT => {
                    assert!(self.in_message);
                    self.in_message = !f.fin;
                }
                PING | PONG => assert!(f.fin && f.payload.len() <= 125),
                CLOSE => {
                    assert!(f.fin && f.payload.len() <= 125 && f.payload.len() != 1);
                    self.closed = true;
                }
                op => panic!("opcode {op}"),
            }
        }
    }
}

async fn drive(data: &[u8]) {
    // Enough steps to reach every state, and not so many that a run is slow.
    let mut input = data.iter().copied().take(1024);
    let mut next = || input.next();
    let (client, io, events) = Client::new();
    let mut client = Some(client);
    let mut config = Config::new(usize::from(next().unwrap_or(0)) << 4);
    config.close_within = Duration::from_secs(5);
    let (socket, connection) = ws::open(io, events, config);
    let mut socket = Some(socket);
    let mut connection = Box::pin(connection);
    // A new connection is to be polled once; then it says itself when.
    let woken = Arc::new(Woken(AtomicBool::new(true)));
    let waker = Waker::from(woken.clone());
    let mut cx = Context::from_waker(&waker);
    // The handler is polled at every step, woken or not.
    let mut handler = Context::from_waker(Waker::noop());
    let mut received = Received::default();
    let mut finished = None;
    let mut decided: Option<End> = None;
    let mut sent = 0u32;
    let mut answered = 0u32;

    while let Some(step) = next() {
        let c = client.as_ref().unwrap();
        let mut some = |n: u8| -> Vec<u8> { (0..n).map_while(|_| next()).collect() };
        match step >> 4 {
            // Bytes as they come, or in a frame.
            0 | 1 => c.send(some(step & 0x0f)),
            2..=4 => {
                let first = [0x01, 0x81, 0x02, 0x82, 0x00, 0x80, 0x89, 0x8a][usize::from(step & 7)];
                let payload = some(step & 8);
                c.send(raw(first, &payload));
            }
            // A numbered message, whose order is checked.
            5 => {
                c.send(frame(BIN, &[&b"#"[..], &sent.to_be_bytes()].concat()));
                sent += 1;
            }
            6 => c.send(frame(BIN, &[7; 100]).repeat(usize::from(step & 0x0f) * 80)),
            7 => {
                let mut code = some(2);
                code.resize(2, 0);
                match step & 3 {
                    0 => c.send(close_frame(u16::from_be_bytes([code[0], code[1]]), "")),
                    1 => c.send(frame(CLOSE, b"")),
                    2 => c.end(),
                    _ => c.fail(),
                }
            }
            8 => c.read(step & 1 == 0),
            9 => c.signals.close(),
            10 => c
                .signals
                .shutdown(std::time::Instant::now() + Duration::from_secs(30)),
            // The handler: takes, answers, sends many, sends much, closes.
            11 | 12 => {
                for _ in 0..step & 0x1f {
                    let Some(s) = &socket else { break };
                    match s.poll_message(&mut handler) {
                        Poll::Ready(Some(message)) => {
                            if let Some(n) = message.as_bytes().strip_prefix(b"#")
                                && let Ok(n) = n.try_into().map(u32::from_be_bytes)
                                && message.len() == 5
                                && n < sent
                            {
                                assert!(n >= answered, "{n} after {answered}");
                                answered = n;
                            }
                            let _ = s.send(message);
                        }
                        Poll::Ready(None) => {
                            assert!(s.end().is_some());
                            break;
                        }
                        Poll::Pending => break,
                    }
                }
            }
            13 => {
                if let Some(s) = &socket {
                    for _ in 0..usize::from(step & 0x0f) * 40 {
                        let _ = s.send(Message::Text(Text::from("many")));
                    }
                    if step & 1 == 1 {
                        let _ = s.send(Message::Binary(Bytes::from_static(&[1; 50_000])));
                    }
                }
            }
            14 => match step & 3 {
                0 => socket = None,
                1 => {
                    if let Some(s) = &socket {
                        s.close(Close::with_reason(CloseCause::Denied, "no").unwrap());
                    }
                }
                // The connection is dropped before its time.
                2 if step & 0x0c == 0 => {
                    drop(connection);
                    assert!(c.dropped());
                    if let Some(s) = &socket {
                        while let Poll::Ready(Some(_)) = s.poll_message(&mut handler) {}
                        let end = s.end().unwrap();
                        let expected = decided.as_ref().map_or(EndCause::Lost, End::cause);
                        assert_eq!(end.cause(), expected);
                        assert!(s.send(Message::Text(Text::from("late"))).is_err());
                    }
                    return;
                }
                _ => {}
            },
            _ => tokio::time::advance(Duration::from_secs(u64::from(step & 0x0f) * 4)).await,
        }
        // Whether the connection runs between two steps is the input's too.
        if step & 1 == 0 && finished.is_none() {
            woken.0.store(false, Ordering::Relaxed);
            if let Poll::Ready(f) = connection.as_mut().poll(&mut cx) {
                assert!(c.dropped());
                finished = Some(f);
            }
        }
        received.check(c.frames());
        if let Some(end) = socket.as_ref().and_then(|s| s.end()) {
            assert_eq!(decided.get_or_insert_with(|| end.clone()), &end);
        }
    }

    // The handler takes what there is, and the client says nothing more: it
    // is over within the time that all the waits together take. From here on
    // it is polled only when it was woken, and the clock moves when nothing
    // wakes it any more: with a wake-up lost it would never end, and one for
    // nothing would keep it from resting. In every other run it is polled at
    // rest all the same, which must change nothing; not in all of them, for
    // such a poll can make up for a wake-up that was lost.
    let c = client.take().unwrap();
    if let Some(s) = &socket {
        while let Poll::Ready(Some(_)) = s.poll_message(&mut handler) {}
    }
    let mut waited = 0;
    while finished.is_none() {
        assert!(waited < 100, "it does not end");
        waited += 1;
        let mut polls = 0;
        while finished.is_none() && woken.0.swap(false, Ordering::Relaxed) {
            assert!(polls < 100_000, "it does not rest");
            polls += 1;
            if let Poll::Ready(f) = connection.as_mut().poll(&mut cx) {
                finished = Some(f);
            } else if let Some(s) = &socket {
                while let Poll::Ready(Some(_)) = s.poll_message(&mut handler) {}
            }
        }
        received.check(c.frames());
        if finished.is_none() && data.len() % 2 == 0 {
            let state = || (c.unread(), c.finished(), socket.as_ref().map(|s| s.end()));
            let before = state();
            assert!(connection.as_mut().poll(&mut cx).is_pending());
            assert_eq!(state(), before, "it was not woken");
            assert_eq!(c.frames(), [], "it was not woken");
            assert!(!woken.0.load(Ordering::Relaxed));
        }
        tokio::time::advance(Duration::from_secs(2)).await;
    }
    let finished = finished.unwrap();
    assert!(c.dropped());
    received.check(c.frames());
    if let Some(s) = &socket {
        while let Poll::Ready(Some(_)) = s.poll_message(&mut handler) {}
        assert_eq!(s.end().as_ref(), Some(&finished.end));
        assert!(s.poll_message(&mut handler).is_ready());
        assert!(s.send(Message::Text(Text::from("late"))).is_err());
    }
    if let Some(end) = decided {
        assert_eq!(end, finished.end);
    }
    assert!(!finished.clean || received.closed);
}

fuzz_target!(|data: &[u8]| {
    RUNTIME.with(|rt| rt.block_on(drive(data)));
});
