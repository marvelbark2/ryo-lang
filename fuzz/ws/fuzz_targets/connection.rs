//! A whole connection, its client, its handler and its clock driven by the
//! input. Whatever happens in whatever order: what the client receives is
//! well-formed, with one Close at most and nothing after it; the ending is
//! decided once; messages arrive in order; no wait lasts for ever, whichever
//! wake-up it hangs on; and the transport is let go of at the end, not before
//! the handler has let go of its socket.

#![no_main]

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake, Waker};
use std::time::Duration;

use bytes::Bytes;
use libfuzzer_sys::fuzz_target;
use ryo_http::ws::{self, Close, CloseCause, Config, End, EndCause, Message, Socket, Text};
use tokio::time::Instant;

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

/// The handler is done with a connection that has ended: it takes what is
/// left, finds the ending it was told of, and lets go of its socket.
fn let_go(socket: Socket, handler: &mut Context<'_>, decided: &mut Option<End>) {
    while let Poll::Ready(Some(_)) = socket.poll_message(handler) {}
    let end = socket.end().expect("it has not ended");
    assert_eq!(decided.get_or_insert_with(|| end.clone()), &end);
    assert!(socket.poll_message(handler).is_ready());
    let late = Message::Text(Text::from("late"));
    assert!(socket.send(late).is_err());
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
    // The exchange was closed, as when the client has left.
    let mut closed = false;
    // The end of the grace period, once the server is stopping.
    let mut stopping: Option<Instant> = None;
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
            9 => {
                c.signals.close();
                closed = true;
            }
            // A second shutdown may end the grace period sooner, not later.
            10 => {
                let grace = Duration::from_secs(30 >> (step & 0x0f));
                c.signals.shutdown((Instant::now() + grace).into_std());
                let end = Instant::now() + grace;
                stopping = Some(stopping.map_or(end, |old| old.min(end)));
            }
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
                assert!(socket.is_none(), "it left a turn");
                finished = Some(f);
            }
        }
        received.check(c.frames());
        if let Some(end) = socket.as_ref().and_then(|s| s.end()) {
            assert_eq!(decided.get_or_insert_with(|| end.clone()), &end);
        }
    }

    // The handler takes what there is, and the client says nothing more: it
    // has ended, and after that is over, within the time that all the waits
    // together take. The handler lets go of its socket as soon as it learns
    // of the end, or keeps it until every wait is over, as the input has it;
    // in a shutdown it keeps it until it is told to stop. From here on the
    // connection is polled only when it was woken, and the clock moves when
    // nothing wakes it any more: with a wake-up lost it would never end, and
    // one for nothing would keep it from resting. In every other run it is
    // polled at rest all the same, which must change nothing; not in all of
    // them, for such a poll can make up for a wake-up that was lost.
    let c = client.take().unwrap();
    let keeps = data.len() & 2 == 0;
    if let Some(s) = &socket {
        while let Poll::Ready(Some(_)) = s.poll_message(&mut handler) {}
    }
    if closed && stopping.is_some() {
        // Once its exchange is closed, nothing wakes the connection for a
        // stop that ends sooner than the one it knows: it looks each second.
        tokio::time::advance(Duration::from_secs(1)).await;
    }
    let mut waited = 0;
    let mut cancelled = false;
    while finished.is_none() {
        assert!(waited < 100, "it does not end");
        waited += 1;
        let mut polls = 0;
        while finished.is_none() && woken.0.swap(false, Ordering::Relaxed) {
            assert!(polls < 100_000, "it does not rest");
            polls += 1;
            if let Poll::Ready(f) = connection.as_mut().poll(&mut cx) {
                assert!(socket.is_none(), "it left a turn");
                finished = Some(f);
            } else if let Some(s) = &socket {
                while let Poll::Ready(Some(_)) = s.poll_message(&mut handler) {}
            }
        }
        received.check(c.frames());
        if finished.is_some() {
            break;
        }
        if data.len().is_multiple_of(2) {
            let state = || (c.unread(), c.finished(), socket.as_ref().map(|s| s.end()));
            let before = state();
            assert!(connection.as_mut().poll(&mut cx).is_pending());
            assert_eq!(state(), before, "it was not woken");
            assert_eq!(c.frames(), [], "it was not woken");
            assert!(!woken.0.load(Ordering::Relaxed));
        }
        if stopping.is_some_and(|end| end < Instant::now()) && !cancelled {
            // The server's part: it cancels the exchange, and the clock
            // stands still until the connection has seen that.
            cancelled = true;
            c.signals.close();
            continue;
        }
        let over = waited > 50;
        let goes = match stopping {
            Some(_) => cancelled,
            None => over || !keeps && socket.as_ref().is_some_and(|s| s.end().is_some()),
        };
        if goes && let Some(s) = socket.take() {
            assert!(!cancelled || s.events().is_closed(), "it was not cancelled");
            assert!(!c.dropped(), "the exchange ended before the turn");
            let_go(s, &mut handler, &mut decided);
            if cancelled || over {
                assert!(woken.0.load(Ordering::Relaxed), "nothing keeps it");
            }
            continue;
        }
        tokio::time::advance(Duration::from_secs(2)).await;
    }
    let finished = finished.unwrap();
    assert!(c.dropped());
    received.check(c.frames());
    if let Some(end) = decided {
        assert_eq!(end, finished.end);
    }
    assert!(!finished.clean || received.closed);
}

fuzz_target!(|data: &[u8]| {
    RUNTIME.with(|rt| rt.block_on(drive(data)));
});
