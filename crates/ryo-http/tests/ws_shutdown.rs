//! Shutdown (§11.8) of a whole server that holds open sockets: the crate's
//! listeners, TLS acceptor, drivers and drain with the WebSocket connection
//! on top, on loopback with the system clock, over HTTP/1.1 and HTTP/2, in
//! clear text and over TLS.

mod serving;
mod ws_support;

use std::cell::{Cell, RefCell};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ryo_http::listen::{ListenConfig, Listeners, serve};
use ryo_http::shutdown::{DrainReport, ProcessShutdown, ShutdownConfig};
use ryo_http::tls::{TlsAcceptor, TlsConfig};
use ryo_http::ws::{Close, CloseCause, CloseCode, Config, EndCause, SendError, Socket};
use serving::http::{Dial, EVERY_KIND, Proto};
use serving::{TestPki, client_config};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::task::JoinHandle;
use ws_support::net::{
    Duplex, Flow, H2Client, Route, Site, read_n, read_to_close, until, upgrade_h1_over, within,
};
use ws_support::*;

/// One worker's server, on the test's own thread.
struct Whole {
    dial: Dial,
    shutdown: ProcessShutdown,
    drained: JoinHandle<DrainReport>,
    /// Keeps the certificates' files.
    _pki: TestPki,
}

impl Whole {
    fn start((proto, tls): (Proto, bool), grace: Duration, route: &Rc<Route>) -> Whole {
        let mut pki = TestPki::new();
        let acceptor = tls.then(|| {
            let files = pki.issue("localhost", &["localhost"]);
            TlsAcceptor::new(&TlsConfig::new(files)).unwrap()
        });
        let alpn: &[u8] = match proto {
            Proto::Http1 => b"http/1.1",
            Proto::Http2 => b"h2",
        };
        let address = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);
        let listeners = Listeners::bind(&ListenConfig::new(address, NonZeroUsize::MIN)).unwrap();
        let dial = Dial {
            addr: listeners.local_addr(),
            proto,
            tls: tls.then(|| client_config(pki.ca_der(), &[alpn])),
        };
        let shutdown = ProcessShutdown::new(ShutdownConfig::with_grace(grace));
        let worker = shutdown.worker();
        let drain = worker.drain();
        let drained = tokio::task::spawn_local(worker.run());
        let listener = listeners.into_workers().remove(0);
        let site = Rc::new(Site(route.clone()));
        tokio::task::spawn_local(listener.accept_loop(drain, move |accepted| {
            let (acceptor, site) = (acceptor.clone(), site.clone());
            tokio::task::spawn_local(async move {
                let _ = serve(accepted, acceptor.as_ref(), &*site).await;
            });
        }));
        Whole {
            dial,
            shutdown,
            drained,
            _pki: pki,
        }
    }

    /// Opens a socket on a connection of its own.
    async fn upgrade(&self) -> Box<dyn Duplex> {
        let wire = self.dial.wire().await;
        match self.dial.proto {
            Proto::Http1 => Box::new(upgrade_h1_over(wire).await),
            Proto::Http2 => Box::new(H2Client::over(wire).await.upgrade().await),
        }
    }

    /// Waits for the drain; what it did.
    async fn report(self) -> DrainReport {
        within("the drain", self.drained).await.unwrap()
    }
}

/// How the client takes the server's Close.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Manners {
    /// Answers it and leaves, as a browser does at once.
    Answers,
    /// Reads it and does nothing.
    Silent,
    /// Reads nothing, so that the Close waits behind what was sent before.
    Deaf,
}

const EVERY_MANNER: [Manners; 3] = [Manners::Answers, Manners::Silent, Manners::Deaf];

/// More than the kernel and the transport take for a client that reads
/// nothing, in messages that fit the outgoing queue.
fn flood(socket: &Socket) {
    for _ in 0..200 {
        socket.send(binary(vec![7; 100_000])).unwrap();
    }
}

/// What the server's bytes are after its Close, up to their end.
async fn rest(io: &mut Box<dyn Duplex>) -> Vec<u8> {
    let mut rest = Vec::new();
    let _ = within("the end", io.read_to_end(&mut rest)).await;
    rest
}

async fn answer(io: &mut Box<dyn Duplex>) {
    io.write_all(&close_frame(1001, "")).await.unwrap();
    let _ = io.shutdown().await;
}

/// What a socket's handler saw.
#[derive(Default)]
struct Seen {
    /// Handlers that have begun.
    open: Cell<usize>,
    /// The end of the grace period, as the socket told it.
    deadline: Cell<Option<Instant>>,
    /// When the turn was cancelled.
    cancelled: Cell<Option<Instant>>,
    /// The turn came to its end, by itself or unwinding.
    ended: Cell<bool>,
    late: RefCell<Option<Result<(), SendError>>>,
}

#[test]
fn a_socket_closes_with_1001_behind_what_was_sent_before() {
    for kind in EVERY_KIND {
        run(async {
            let seen = Rc::new(Seen::default());
            let route = {
                let seen = seen.clone();
                Route::new(Config::new(1 << 20), move |socket| {
                    let seen = seen.clone();
                    async move {
                        for n in 0..20u8 {
                            socket.send(binary(vec![n; 10_000])).unwrap();
                        }
                        seen.open.set(1);
                        assert_eq!(socket.message().await, None);
                        seen.deadline.set(socket.events().shutdown_deadline());
                        *seen.late.borrow_mut() = Some(socket.send(text("late")));
                        assert!(!socket.events().is_closed(), "nobody has left");
                        seen.ended.set(true);
                    }
                })
            };
            let server = Whole::start(kind, secs(30), &route);
            let mut c = server.upgrade().await;
            until("the handler", || seen.open.get() == 1).await;
            let deadline = server.shutdown.stop();

            let (frames, flow) = read_to_close(&mut c).await;
            assert_eq!(flow, Flow::Open, "{kind:?}");
            let (close, before) = frames.split_last().unwrap();
            assert_eq!(*close, Frame::close(1001, ""), "{kind:?}");
            let sent: Vec<Frame> = (0..20u8).map(|n| Frame::new(BIN, [n; 10_000])).collect();
            assert!(before == sent, "{kind:?}: {} messages", before.len());
            answer(&mut c).await;
            assert_eq!(rest(&mut c).await, b"", "{kind:?}");

            let finished = route.ended(1).await;
            assert!(finished.clean, "{kind:?}");
            let cause = EndCause::Server(CloseCause::Shutdown);
            assert_eq!(finished.end.cause(), cause, "{kind:?}");
            assert_eq!(seen.deadline.get(), Some(deadline), "{kind:?}");
            assert_eq!(*seen.late.borrow(), Some(Err(SendError::Closed)));
            drop(c);
            let report = server.report().await;
            assert!(report.within_grace && seen.ended.get(), "{kind:?}");
            assert_eq!(report.completed_in_grace, 1, "{kind:?}: {report:?}");
        });
    }
}

#[test]
fn a_turn_in_progress_runs_on_when_its_client_has_closed() {
    // A browser answers the Close at once. The turn that is still at work
    // then has the rest of the grace period all the same, and the server
    // waits for it.
    for kind in EVERY_KIND {
        run(async {
            let seen = Rc::new(Seen::default());
            let route = {
                let seen = seen.clone();
                Route::new(Config::new(1 << 20), move |socket| {
                    let seen = seen.clone();
                    async move {
                        seen.open.set(1);
                        let events = socket.events();
                        events.shutdown().await;
                        tokio::select! {
                            () = events.closed() => seen.cancelled.set(Some(Instant::now())),
                            () = tokio::time::sleep(Duration::from_millis(500)) => {}
                        }
                        seen.ended.set(true);
                    }
                })
            };
            let server = Whole::start(kind, secs(30), &route);
            let mut c = server.upgrade().await;
            until("the handler", || seen.open.get() == 1).await;
            server.shutdown.stop();
            let (frames, _) = read_to_close(&mut c).await;
            assert_eq!(frames, [Frame::close(1001, "")], "{kind:?}");
            answer(&mut c).await;
            assert_eq!(rest(&mut c).await, b"", "{kind:?}");
            drop(c);
            let report = server.report().await;
            assert!(seen.ended.get(), "{kind:?}: the server did not wait");
            assert_eq!(seen.cancelled.get(), None, "{kind:?}");
            assert!(report.within_grace, "{kind:?}: {report:?}");
            assert_eq!(report.completed_in_grace, 1, "{kind:?}: {report:?}");
        });
    }
}

#[test]
fn a_turn_that_its_client_had_left_before_the_stop_is_waited_for() {
    // The body goes on when its client has closed, or when it has closed the
    // socket itself: what it still does for the connection is work in
    // progress like any other.
    for kind in EVERY_KIND {
        for closes in [false, true] {
            run(async {
                let what = format!("{kind:?}, closes itself: {closes}");
                let seen = Rc::new(Seen::default());
                let route = {
                    let seen = seen.clone();
                    Route::new(Config::new(1 << 20), move |socket| {
                        let seen = seen.clone();
                        async move {
                            seen.open.set(1);
                            if closes {
                                let cause = CloseCause::Finished(CloseCode::NORMAL);
                                socket.close(Close::new(cause));
                            }
                            assert_eq!(socket.message().await, None);
                            let events = socket.events();
                            // The server's own doing cancels nothing.
                            assert_eq!(events.is_closed(), !closes);
                            seen.open.set(2);
                            seen.deadline.set(Some(events.shutdown().await));
                            tokio::time::sleep(Duration::from_millis(300)).await;
                            assert_eq!(events.is_closed(), !closes);
                            seen.ended.set(true);
                        }
                    })
                };
                let server = Whole::start(kind, secs(30), &route);
                let mut c = server.upgrade().await;
                until("the handler", || seen.open.get() >= 1).await;
                c.write_all(&close_frame(1000, "")).await.unwrap();
                let (frames, _) = read_to_close(&mut c).await;
                assert_eq!(frames, [Frame::close(1000, "")], "{what}");
                let _ = c.shutdown().await;
                assert_eq!(rest(&mut c).await, b"", "{what}");
                drop(c);
                until("the end of the messages", || seen.open.get() == 2).await;
                tokio::time::sleep(Duration::from_millis(50)).await;
                let deadline = server.shutdown.stop();
                let report = server.report().await;
                assert!(seen.ended.get(), "{what}: the server did not wait");
                assert_eq!(seen.deadline.get(), Some(deadline), "{what}");
                assert!(report.within_grace, "{what}: {report:?}");
                assert_eq!(report.completed_in_grace, 1, "{what}: {report:?}");
            });
        }
    }
}

/// A route whose turn does nothing for its socket until it is cancelled, and
/// takes a few more polls to unwind.
fn stuck(seen: &Rc<Seen>, floods: bool) -> Rc<Route> {
    let seen = seen.clone();
    Route::new(Config::new(1 << 20), move |socket| {
        let seen = seen.clone();
        async move {
            if floods {
                flood(&socket);
            }
            seen.open.set(seen.open.get() + 1);
            let events = socket.events();
            events.closed().await;
            seen.cancelled.set(Some(Instant::now()));
            seen.deadline.set(events.shutdown_deadline());
            tokio::time::sleep(Duration::from_millis(20)).await;
            seen.ended.set(true);
        }
    })
}

#[test]
fn a_turn_that_does_nothing_is_cancelled_at_the_deadline_and_unwinds() {
    for kind in EVERY_KIND {
        for manners in EVERY_MANNER {
            run(async {
                let what = format!("{kind:?}, {manners:?}");
                let seen = Rc::new(Seen::default());
                let route = stuck(&seen, manners == Manners::Deaf);
                let server = Whole::start(kind, Duration::from_millis(500), &route);
                let mut c = server.upgrade().await;
                until("the handler", || seen.open.get() == 1).await;
                let deadline = server.shutdown.stop();
                if manners != Manners::Deaf {
                    let (frames, _) = read_to_close(&mut c).await;
                    assert_eq!(frames, [Frame::close(1001, "")], "{what}");
                }
                if manners == Manners::Answers {
                    answer(&mut c).await;
                }
                let report = server.report().await;
                assert!(seen.ended.get(), "{what}: not unwound");
                assert_eq!(seen.deadline.get(), Some(deadline), "{what}");
                assert!(seen.cancelled.get().unwrap() >= deadline, "{what}");
                assert_eq!(report.cancelled, 1, "{what}: {report:?}");
                assert_eq!(
                    (report.abandoned_exchanges, report.abandoned_connections),
                    (0, 0),
                    "{what}: {report:?}"
                );
                if manners != Manners::Deaf {
                    assert_eq!(rest(&mut c).await, b"", "{what}: written after the Close");
                }
            });
        }
    }
}

#[test]
fn a_turn_whose_closing_came_to_nothing_before_the_stop_is_waited_for() {
    // The handler closes, its client reads nothing, and the time for that is
    // up when the server is stopped. The turn is still at work: it is told,
    // cancelled at the deadline and counted.
    for kind in EVERY_KIND {
        run(async {
            let seen = Rc::new(Seen::default());
            let route = {
                let seen = seen.clone();
                let mut config = Config::new(1 << 20);
                config.close_within = Duration::from_millis(200);
                Route::new(config, move |socket| {
                    let seen = seen.clone();
                    async move {
                        flood(&socket);
                        let cause = CloseCause::Finished(CloseCode::NORMAL);
                        socket.close(Close::new(cause));
                        seen.open.set(1);
                        let events = socket.events();
                        events.closed().await;
                        seen.cancelled.set(Some(Instant::now()));
                        seen.deadline.set(events.shutdown_deadline());
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        seen.ended.set(true);
                    }
                })
            };
            let server = Whole::start(kind, Duration::from_millis(500), &route);
            let c = server.upgrade().await;
            until("the handler", || seen.open.get() == 1).await;
            tokio::time::sleep(Duration::from_millis(600)).await;
            assert_eq!(seen.cancelled.get(), None, "{kind:?}: by its own closing");
            let deadline = server.shutdown.stop();
            let report = server.report().await;
            assert!(seen.ended.get(), "{kind:?}: not unwound");
            assert_eq!(seen.deadline.get(), Some(deadline), "{kind:?}");
            assert!(seen.cancelled.get().unwrap() >= deadline, "{kind:?}");
            assert_eq!(report.cancelled, 1, "{kind:?}: {report:?}");
            assert_eq!(
                (report.abandoned_exchanges, report.abandoned_connections),
                (0, 0),
                "{kind:?}: {report:?}"
            );
            drop(c);
        });
    }
}

#[test]
fn a_client_that_does_not_do_its_part_holds_the_server_no_longer_than_the_grace_period() {
    // The handler is done as soon as it hears of the shutdown; what is left
    // is the closing handshake, whose own waits are longer.
    for kind in EVERY_KIND {
        for manners in [Manners::Silent, Manners::Deaf] {
            run(async {
                let what = format!("{kind:?}, {manners:?}");
                let open = Rc::new(Cell::new(false));
                let route = {
                    let open = open.clone();
                    Route::new(Config::new(1 << 20), move |socket| {
                        let open = open.clone();
                        async move {
                            if manners == Manners::Deaf {
                                flood(&socket);
                            }
                            open.set(true);
                            assert_eq!(socket.message().await, None);
                        }
                    })
                };
                let server = Whole::start(kind, Duration::from_millis(500), &route);
                let mut c = server.upgrade().await;
                until("the handler", || open.get()).await;
                server.shutdown.stop();
                if manners == Manners::Silent {
                    let (frames, _) = read_n(&mut c, 1).await;
                    assert_eq!(frames, [Frame::close(1001, "")], "{what}");
                }
                let report = server.report().await;
                assert_eq!(report.cancelled, 1, "{what}: {report:?}");
                assert_eq!(
                    (report.abandoned_exchanges, report.abandoned_connections),
                    (0, 0),
                    "{what}: {report:?}"
                );
                let finished = route.ended(1).await;
                assert!(!finished.clean, "{what}");
                let cause = EndCause::Server(CloseCause::Shutdown);
                assert_eq!(finished.end.cause(), cause, "{what}");
            });
        }
    }
}

#[test]
fn a_second_earlier_request_to_stop_reaches_a_turn_whose_client_has_left() {
    for kind in EVERY_KIND {
        run(async {
            let seen = Rc::new(Seen::default());
            let route = stuck(&seen, false);
            let server = Whole::start(kind, secs(60), &route);
            let mut c = server.upgrade().await;
            until("the handler", || seen.open.get() == 1).await;
            let first = server.shutdown.stop();
            let (frames, _) = read_to_close(&mut c).await;
            assert_eq!(frames, [Frame::close(1001, "")], "{kind:?}");
            answer(&mut c).await;
            assert_eq!(rest(&mut c).await, b"", "{kind:?}");
            drop(c);
            settle().await;
            assert_eq!(seen.cancelled.get(), None, "{kind:?}");
            let sooner = Instant::now() + Duration::from_millis(200);
            assert!(sooner < first);
            assert_eq!(server.shutdown.stop_by(sooner), sooner);
            let report = server.report().await;
            assert!(seen.ended.get(), "{kind:?}: not unwound");
            assert!(seen.cancelled.get().unwrap() >= sooner, "{kind:?}");
            assert_eq!(report.cancelled, 1, "{kind:?}: {report:?}");
            assert_eq!(report.abandoned_exchanges, 0, "{kind:?}: {report:?}");
        });
    }
}

#[test]
fn every_socket_of_a_connection_and_of_a_worker_is_closed() {
    for kind in EVERY_KIND {
        run(async {
            let open = Rc::new(Cell::new(0));
            let route = {
                let open = open.clone();
                Route::new(Config::new(1 << 20), move |socket| {
                    let open = open.clone();
                    async move {
                        open.set(open.get() + 1);
                        while let Some(message) = socket.message().await {
                            socket.send(message).unwrap();
                        }
                    }
                })
            };
            let server = Whole::start(kind, secs(30), &route);
            let mut sockets: Vec<Box<dyn Duplex>> = Vec::new();
            for _ in 0..2 {
                let wire = server.dial.wire().await;
                match server.dial.proto {
                    Proto::Http1 => sockets.push(Box::new(upgrade_h1_over(wire).await)),
                    Proto::Http2 => {
                        let c = H2Client::over(wire).await;
                        for _ in 0..30 {
                            sockets.push(Box::new(c.upgrade().await));
                        }
                    }
                }
            }
            let n = sockets.len();
            until("the handlers", || open.get() == n).await;
            server.shutdown.stop();
            for c in &mut sockets {
                let (frames, _) = read_to_close(c).await;
                assert_eq!(frames, [Frame::close(1001, "")], "{kind:?}");
                answer(c).await;
                assert_eq!(rest(c).await, b"", "{kind:?}");
            }
            drop(sockets);
            let report = server.report().await;
            assert!(report.within_grace, "{kind:?}: {report:?}");
            assert_eq!(report.completed_in_grace, n, "{kind:?}: {report:?}");
            assert!(route.finished.borrow().iter().all(|f| f.clean), "{kind:?}");
        });
    }
}
