//! WebSocket connections on real sockets, over both drivers, with a client
//! that shares no code with the crate (tungstenite). HTTP/1.1 is what 1.0
//! promises; HTTP/2 (RFC 8441) is carried by the same code and tested alike.

mod ws_support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use ryo_http::ws::{Close, CloseCause, CloseCode, Config, EndCause, OUTBOX_MAX, SendError};
use tokio::io::AsyncWriteExt;
use tokio_tungstenite::tungstenite;
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use ws_support::net::*;
use ws_support::*;

type Theirs = tungstenite::Message;

const LIMIT: usize = 8 << 20;

fn config() -> Config {
    Config::new(LIMIT)
}

fn their_close(code: u16, reason: &str) -> Theirs {
    Theirs::Close(Some(CloseFrame {
        code: code.into(),
        reason: reason.into(),
    }))
}

#[test]
fn messages_of_every_size_come_back_the_same() {
    run(async {
        for proto in BOTH {
            let route = Route::echo(config());
            let server = serve(proto, &route).await;
            let mut c = tungstenite(&server).await;
            for n in [
                0, 1, 125, 126, 16_383, 16_384, 16_385, 65_535, 65_536, 1_000_000, 5_000_000,
            ] {
                let bytes: Vec<u8> = (0..n).map(|i| (i % 253) as u8).collect();
                let message = Theirs::Binary(bytes.into());
                let back = within("the echo", async {
                    c.send(message.clone()).await.unwrap();
                    c.next().await.unwrap().unwrap()
                })
                .await;
                assert!(back == message, "{proto:?}: {n} bytes differ");
                let message = Theirs::Text("é".repeat(n / 2).into());
                let back = within("the echo", async {
                    c.send(message.clone()).await.unwrap();
                    c.next().await.unwrap().unwrap()
                })
                .await;
                assert!(back == message, "{proto:?}: {n} bytes of text differ");
            }
            // The client closes; the server answers and ends the stream.
            c.send(their_close(1000, "enough")).await.unwrap();
            assert_eq!(
                within("the answer", c.next()).await.unwrap().unwrap(),
                their_close(1000, "")
            );
            assert!(within("the end", c.next()).await.is_none());
            let finished = route.ended(1).await;
            assert_eq!(finished.end.cause(), EndCause::Client, "{proto:?}");
            assert_eq!(
                (finished.end.code(), finished.end.reason()),
                (1000, "enough")
            );
            assert!(finished.clean, "{proto:?}");
        }
    });
}

#[test]
fn many_messages_cross_in_both_directions() {
    run(async {
        for proto in BOTH {
            let route = Route::echo(config());
            let server = serve(proto, &route).await;
            let c = tungstenite(&server).await;
            let (mut sink, mut stream) = c.split();
            const N: u32 = 20_000;
            let sending = async {
                for i in 0..N {
                    sink.feed(Theirs::Text(i.to_string().into())).await.unwrap();
                }
                sink.flush().await.unwrap();
            };
            let receiving = async {
                for i in 0..N {
                    let m = stream.next().await.unwrap().unwrap();
                    assert_eq!(m, Theirs::Text(i.to_string().into()), "{proto:?}");
                }
            };
            within("the echoes", async { tokio::join!(sending, receiving) }).await;
        }
    });
}

#[test]
fn pings_are_answered_while_the_handler_waits() {
    run(async {
        for proto in BOTH {
            let release = Rc::new(tokio::sync::Notify::new());
            let route = {
                let release = release.clone();
                Route::new(config(), move |socket| {
                    let release = release.clone();
                    async move {
                        // A turn that waits for a statement, say.
                        let message = socket.message().await.unwrap();
                        release.notified().await;
                        socket.send(message).unwrap();
                        assert_eq!(socket.message().await, None);
                    }
                })
            };
            let server = serve(proto, &route).await;
            let mut c = tungstenite(&server).await;
            c.send(Theirs::Text("work".into())).await.unwrap();
            for i in 0..20u8 {
                c.send(Theirs::Ping(vec![i].into())).await.unwrap();
                let pong = within("the pong", c.next()).await.unwrap().unwrap();
                assert_eq!(pong, Theirs::Pong(vec![i].into()), "{proto:?}");
            }
            release.notify_one();
            let done = within("the reply", c.next()).await.unwrap().unwrap();
            assert_eq!(done, Theirs::Text("work".into()));
            c.close(None).await.unwrap();
            route.ended(1).await;
        }
    });
}

#[test]
fn the_server_pings_a_silent_client_and_drops_one_that_does_not_answer() {
    run(async {
        for proto in BOTH {
            let mut config = config();
            config.ping_after = Duration::from_millis(50);
            let route = Route::echo(config);
            let server = serve(proto, &route).await;
            // Tungstenite answers while it is polled. A second ping goes out
            // only when the first was answered.
            let mut c = tungstenite(&server).await;
            for _ in 0..5 {
                let m = within("a ping", c.next()).await.unwrap().unwrap();
                assert_eq!(m, Theirs::Ping(Vec::new().into()), "{proto:?}");
            }
            assert!(route.finished.borrow().is_empty());
            // Another is read from, and says nothing.
            config.pong_within = Duration::from_millis(100);
            let route = Route::echo(config);
            let server = serve(proto, &route).await;
            let mut silent = upgrade(&server).await;
            let (frames, flow) = read_n(&mut silent, 2).await;
            assert_eq!(frames, [Frame::new(PING, "")], "no Close follows");
            assert_ne!(flow, Flow::Open, "the connection is gone");
            let finished = route.ended(1).await;
            assert_eq!(finished.end.cause(), EndCause::Unanswered, "{proto:?}");
            assert_eq!(finished.end.code(), 1006);
        }
    });
}

#[test]
fn a_handler_closes_with_its_code_behind_its_messages() {
    run(async {
        for proto in BOTH {
            let route = Route::new(config(), |socket| async move {
                for i in 0..100 {
                    socket.send(text(&i.to_string())).unwrap();
                }
                socket.close(Close::requested(4321, "done").unwrap());
                assert_eq!(socket.message().await, None);
            });
            let server = serve(proto, &route).await;
            let mut c = tungstenite(&server).await;
            for i in 0..100 {
                let m = within("a message", c.next()).await.unwrap().unwrap();
                assert_eq!(m, Theirs::Text(i.to_string().into()));
            }
            let m = within("the close", c.next()).await.unwrap().unwrap();
            assert_eq!(m, their_close(4321, "done"), "{proto:?}");
            // Tungstenite answers it by itself, and then sees the stream end.
            assert!(within("the end", c.next()).await.is_none());
            assert!(route.ended(1).await.clean, "{proto:?}");
        }
    });
}

#[test]
fn a_client_in_the_middle_of_a_large_message_reads_why_it_was_refused() {
    // The rest of the message is on its way when the server closes: were the
    // connection dropped with it unread, a reset could overtake the Close.
    run(async {
        for proto in BOTH {
            let route = Route::echo(Config::new(1000));
            let server = serve(proto, &route).await;
            for i in 1..=10 {
                let mut c = upgrade(&server).await;
                let message = frame(BIN, &vec![1; 3 << 20]);
                let write = async {
                    // All of it, whatever the server says meanwhile.
                    c.write_all(&message).await.unwrap();
                    c.write_all(&close_frame(1009, "")).await.unwrap();
                    read_n(&mut c, 2).await
                };
                let (frames, flow) = within("the close", write).await;
                assert_eq!(frames, [Frame::close(1009, "")], "{proto:?}");
                assert_eq!(flow, Flow::Ended, "{proto:?}");
                drop(c);
                let finished = route.ended(i).await;
                assert_eq!(
                    finished.end.cause(),
                    EndCause::Server(CloseCause::TooLarge),
                    "{proto:?}"
                );
                assert!(finished.clean, "{proto:?}");
            }
        }
    });
}

#[test]
fn breaches_are_answered_with_their_code_over_both() {
    run(async {
        for proto in BOTH {
            let route = Route::echo(config());
            let server = serve(proto, &route).await;
            for (bytes, code) in [
                (frame(TEXT, b"\xc0\xaf"), 1007),
                (vec![0x81, 0x00], 1002),
                (vec![0xf2, 0x80], 1002),
                (close_frame(1006, ""), 1002),
                (head(0x82, 1 << 40), 1009),
            ] {
                let mut c = upgrade(&server).await;
                c.write_all(&bytes).await.unwrap();
                let (frames, _) = read_n(&mut c, 1).await;
                assert_eq!(frames, [Frame::close(code, "")], "{proto:?} {bytes:x?}");
            }
        }
    });
}

#[test]
fn messages_and_a_close_sent_just_before_leaving_are_all_read() {
    // The end of the stream is there with them: over HTTP/1.1 the exchange's
    // events close before the handler has taken the first.
    run(async {
        for proto in BOTH {
            let seen = Rc::new(Cell::new(0));
            let route = {
                let seen = seen.clone();
                Route::new(config(), move |socket| {
                    let seen = seen.clone();
                    async move {
                        while let Some(m) = socket.message().await {
                            assert_eq!(m, binary([seen.get() as u8; 100]));
                            seen.set(seen.get() + 1);
                            // Turns take time.
                            tokio::time::sleep(Duration::from_micros(200)).await;
                        }
                    }
                })
            };
            let server = serve(proto, &route).await;
            let mut c = upgrade(&server).await;
            let mut bytes: Vec<u8> = (0..200u8).flat_map(|i| frame(BIN, &[i; 100])).collect();
            bytes.extend(close_frame(1001, "off"));
            c.write_all(&bytes).await.unwrap();
            c.shutdown().await.unwrap();
            let finished = route.ended(1).await;
            assert_eq!(seen.get(), 200, "{proto:?}");
            assert_eq!(finished.end.cause(), EndCause::Client, "{proto:?}");
            assert_eq!((finished.end.code(), finished.end.reason()), (1001, "off"));
            let (frames, _) = read_n(&mut c, 1).await;
            assert_eq!(frames, [Frame::close(1001, "")], "{proto:?}");
        }
    });
}

#[test]
fn shutdown_closes_open_sockets_with_1001() {
    run(async {
        for proto in BOTH {
            let route = Route::echo(config());
            let server = serve(proto, &route).await;
            let mut c = tungstenite(&server).await;
            c.send(Theirs::Text("hello".into())).await.unwrap();
            within("the echo", c.next()).await.unwrap().unwrap();
            server.shutdown(Instant::now() + secs(30));
            let m = within("the close", c.next()).await.unwrap().unwrap();
            assert_eq!(m, their_close(1001, ""), "{proto:?}");
            assert!(within("the end", c.next()).await.is_none());
            let finished = route.ended(1).await;
            assert_eq!(
                finished.end.cause(),
                EndCause::Server(CloseCause::Shutdown),
                "{proto:?}"
            );
            assert!(finished.clean, "{proto:?}");
        }
    });
}

/// What an open socket is at when the server shuts down.
#[derive(Clone, Copy, Debug)]
enum At {
    /// Its handler waits for a message.
    Idle,
    /// Its client is in the middle of a message.
    Receiving,
    /// Its handler does not take what the client sends, which waits unread.
    Stalled,
    /// Its client has not read what the handler sent.
    Sending,
    /// Its handler has closed it, and the client has not answered.
    Closing,
}

#[test]
fn shutdown_reaches_a_socket_whatever_it_is_at() {
    run(async {
        for proto in BOTH {
            for at in [
                At::Idle,
                At::Receiving,
                At::Stalled,
                At::Sending,
                At::Closing,
            ] {
                let what = format!("{proto:?}, {at:?}");
                let ready = Rc::new(Cell::new(false));
                let told = Rc::new(Cell::new(None));
                let route = {
                    let (ready, told) = (ready.clone(), told.clone());
                    Route::new(config(), move |socket| {
                        let (ready, told) = (ready.clone(), told.clone());
                        async move {
                            let events = socket.events();
                            match at {
                                At::Sending => {
                                    for _ in 0..200 {
                                        socket.send(binary([1; 10_000])).unwrap();
                                    }
                                }
                                At::Closing => {
                                    socket
                                        .close(Close::new(CloseCause::Finished(CloseCode::NORMAL)));
                                }
                                _ => {}
                            }
                            ready.set(true);
                            // A turn at something else than its messages.
                            told.set(Some(events.shutdown().await));
                            if !matches!(at, At::Closing) {
                                assert!(!events.is_closed());
                            }
                            assert_eq!(socket.message().await, None);
                        }
                    })
                };
                let server = serve(proto, &route).await;
                let mut c = upgrade(&server).await;
                match at {
                    At::Receiving => c.write_all(&unfinished(BIN, &[1; 50_000])).await.unwrap(),
                    At::Stalled => c
                        .write_all(&frame(BIN, &[1; 1000]).repeat(120))
                        .await
                        .unwrap(),
                    _ => {}
                }
                until(&what, || ready.get()).await;
                // What was written has arrived by then, or a slow machine
                // tests an easier case.
                tokio::time::sleep(Duration::from_millis(50)).await;
                let deadline = Instant::now() + secs(30);
                server.shutdown(deadline);
                until(&what, || told.get().is_some()).await;
                assert_eq!(told.get(), Some(deadline), "{what}");
                // The client reads all that was sent before the Close, and
                // answers it.
                let (cause, code) = match at {
                    At::Closing => (CloseCause::Finished(CloseCode::NORMAL), 1000),
                    _ => (CloseCause::Shutdown, 1001),
                };
                let (mut frames, _) = read_to_close(&mut c).await;
                assert_eq!(frames.pop(), Some(Frame::close(code, "")), "{what}");
                let sent = if matches!(at, At::Sending) { 200 } else { 0 };
                assert_eq!(frames, vec![Frame::new(BIN, [1; 10_000]); sent], "{what}");
                c.write_all(&close_frame(code, "")).await.unwrap();
                let (_, flow) = read_n(&mut c, 1).await;
                assert_eq!(flow, Flow::Ended, "{what}");
                drop(c);
                let finished = route.ended(1).await;
                assert_eq!(finished.end.cause(), EndCause::Server(cause), "{what}");
                assert!(finished.clean, "{what}");
            }
        }
    });
}

#[test]
fn a_client_that_reads_nothing_ends_with_1013_and_costs_no_memory() {
    run(async {
        for proto in BOTH {
            let sent = Rc::new(Cell::new(0usize));
            let over = Rc::new(Cell::new(false));
            let route = {
                let (sent, over) = (sent.clone(), over.clone());
                Route::new(config(), move |socket| {
                    let (sent, over) = (sent.clone(), over.clone());
                    async move {
                        // A topic that does not stop.
                        let message = binary(vec![0; 10_000]);
                        loop {
                            match socket.send(message.clone()) {
                                Ok(()) => sent.set(sent.get() + 1),
                                Err(e) => {
                                    assert_eq!(e, SendError::Overflow);
                                    break;
                                }
                            }
                            tokio::task::yield_now().await;
                        }
                        assert_eq!(socket.end().unwrap().code(), 1013);
                        assert!(socket.events().is_closed());
                        over.set(true);
                    }
                })
            };
            let server = serve(proto, &route).await;
            let mut c = upgrade(&server).await;
            until("the overflow", || over.get()).await;
            // It answers a Close it has yet to read, so that nothing waits
            // for its answer; then it reads at last: messages that were under
            // way, and why.
            c.write_all(&close_frame(1013, "")).await.unwrap();
            let (frames, flow) = read_n(&mut c, usize::MAX).await;
            assert_eq!(flow, Flow::Ended, "{proto:?}");
            assert_eq!(frames.last(), Some(&Frame::close(1013, "")), "{proto:?}");
            assert!(frames.len() - 1 <= sent.get() - OUTBOX_MAX, "{proto:?}");
        }
    });
}

/// Numbers that look random, the same in every run.
struct Numbers(u64);

impl Numbers {
    /// One below `n`.
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n as u64) as usize
    }
}

#[test]
fn over_http1_nothing_is_lost_that_comes_with_the_handshake_or_in_pieces() {
    // The request and the first messages in one write, which a client may
    // send without waiting for the answer; then the same cut anywhere. The
    // buffer that held the request is read to its end before the socket is.
    const ALONE: [&[usize]; 7] = [
        &[0],
        &[5, 0, 100],
        &[900, 200],
        &[3000, 3000],
        &[6000],
        &[8192, 1, 20_000],
        &[100_000, 1],
    ];
    const SIZES: [usize; 10] = [0, 1, 125, 126, 1000, 4000, 4096, 5000, 9000, 70_000];
    run(async {
        let taken = Rc::new(RefCell::new(Vec::new()));
        let route = {
            let taken = taken.clone();
            Route::new(config(), move |socket| {
                let taken = taken.clone();
                async move {
                    while let Some(message) = socket.message().await {
                        taken.borrow_mut().push(message);
                    }
                }
            })
        };
        let server = serve(Proto::H1, &route).await;
        let mut numbers = Numbers(0x9e37_79b9_7f4a_7c15);
        let mut streams = Vec::new();
        for lens in ALONE {
            streams.push((lens.to_vec(), 0));
        }
        for _ in 0..60 {
            let lens = (0..1 + numbers.below(12)).map(|_| SIZES[numbers.below(10)]);
            let lens = lens.collect();
            streams.push((lens, numbers.below(9)));
        }
        for (n, (lens, cuts)) in streams.into_iter().enumerate() {
            let messages: Vec<Vec<u8>> = lens
                .iter()
                .enumerate()
                .map(|(i, len)| (0..*len).map(|at| (at / 7 + 31 * i) as u8).collect())
                .collect();
            let mut bytes = handshake_h1();
            for message in &messages {
                bytes.extend(frame(BIN, message));
            }
            bytes.extend(close_frame(1000, ""));
            let mut places: Vec<usize> = (0..cuts).map(|_| numbers.below(bytes.len())).collect();
            places.extend([0, bytes.len()]);
            places.sort();
            let mut c = tokio::net::TcpStream::connect(server.addr).await.unwrap();
            c.set_nodelay(true).unwrap();
            for ends in places.windows(2) {
                c.write_all(&bytes[ends[0]..ends[1]]).await.unwrap();
                if cuts > 0 {
                    // Long enough for the server to come to it alone.
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
            }
            let what = format!("{lens:?}, cut at {places:?}");
            accepted_h1(&mut c).await;
            let (frames, _) = read_to_close(&mut c).await;
            assert_eq!(frames, [Frame::close(1000, "")], "{what}");
            drop(c);
            let finished = route.ended(n + 1).await;
            assert_eq!(finished.end.cause(), EndCause::Client, "{what}");
            let taken = taken.take();
            assert_eq!(taken.len(), messages.len(), "{what}");
            let same = taken.iter().zip(&messages).all(|(t, m)| t.as_bytes() == m);
            assert!(same, "{what}: they differ");
        }
    });
}

#[test]
fn a_burst_passes_over_http1_to_a_client_that_reads() {
    // More than may wait, released at once, without a chance for anything
    // else on the thread to run. The kernel takes them for the client.
    run(async {
        let route = Route::new(config(), |socket| async move {
            socket.message().await.unwrap();
            for i in 0..2000 {
                socket.send(text(&i.to_string())).unwrap();
            }
            socket.close(Close::new(CloseCause::Finished(CloseCode::NORMAL)));
        });
        let server = serve(Proto::H1, &route).await;
        let mut c = tungstenite(&server).await;
        c.send(Theirs::Text("go".into())).await.unwrap();
        for i in 0..2000 {
            let m = within("a message", c.next()).await.unwrap().unwrap();
            assert_eq!(m, Theirs::Text(i.to_string().into()));
        }
        assert_eq!(
            within("the close", c.next()).await.unwrap().unwrap(),
            their_close(1000, "")
        );
    });
}
