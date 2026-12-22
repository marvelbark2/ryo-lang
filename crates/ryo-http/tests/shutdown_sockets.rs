//! Shutdown (§11.8) of a whole server on loopback: the crate's listeners,
//! TLS acceptor and protocol drivers on worker threads with the system
//! clock, over HTTP/1.1 and HTTP/2, in clear text and over TLS. A turn
//! starts its work when it hears that shutdown has begun, so every request
//! is in flight at that moment however long the clients took to connect.

mod serving;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Condvar, Mutex};
use std::task::{Context, Poll};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use bytes::Bytes;
use ryo_http::api::{
    BodyStream, ChunkStream, ConnectionLimits, Events, Handler, HeaderList, Refusal, Request,
    Response, ResponseBody, SendFailure, SendOutcome, Status, StreamError,
};
use ryo_http::limits::{ConnectionConfig, ConnectionEnd, LINGER};
use ryo_http::listen::{
    AcceptReport, Distribution, ListenConfig, Listeners, serve, trusted_proxies,
};
use ryo_http::shutdown::{DrainReport, ProcessShutdown, ShutdownConfig};
use ryo_http::tls::{TlsAcceptor, TlsConfig};
use serving::http::{Client, Dial, EVERY_KIND, Ending, Proto, send_apart, send_many};
use serving::wire::{
    http2_bodies, http2_frame, http2_frames, http2_get, http2_next, http2_post, http2_request,
};
use serving::{TestPki, client_config, local, tls_connect};
use tokio::net::TcpStream;

/// What the server's handlers saw, across every worker.
#[derive(Default)]
struct Seen {
    /// Turns and refusals begun that wait for shutdown.
    waiting: AtomicUsize,
    /// Those that heard of it.
    told: AtomicUsize,
    /// Those that heard their cancellation and then ran on to their end.
    unwound: AtomicUsize,
    /// What the driver reported for the responses that asked.
    sent: Mutex<Vec<SendOutcome>>,
    /// Why each connection ended.
    ends: Mutex<Vec<ConnectionEnd>>,
    /// Accept loops that have returned.
    loops_ended: AtomicUsize,
    /// A turn blocks its worker's thread until this opens.
    gate: Gate,
}

#[derive(Default)]
struct Gate {
    open: Mutex<bool>,
    changed: Condvar,
    blocked: AtomicUsize,
}

impl Gate {
    fn block(&self) {
        self.blocked.fetch_add(1, SeqCst);
        let open = self.open.lock().unwrap();
        drop(self.changed.wait_while(open, |open| !*open).unwrap());
    }

    fn open(&self) {
        *self.open.lock().unwrap() = true;
        self.changed.notify_all();
    }
}

/// The turns of these tests, by path:
///
/// - `/now` answers at once.
/// - `/work/<ms>` waits for shutdown, works that long, then answers; when
///   cancelled first it unwinds and does not answer.
/// - `/brief/<ms>` and `/bulk/<ms>` are `/work/<ms>` with an answer of 200
///   bytes, and of [`BULK`]; `/bulk` answers so at once, and the driver's
///   report is kept.
/// - `/stop` stops the server itself, and answers [`BULK`] bytes at once.
/// - `/deaf` waits for cancellation, unwinds, and answers all the same.
/// - `/stream` answers with a body that stops after its first chunk.
/// - `/ws` accepts a WebSocket and holds it until cancelled.
/// - `/block` blocks the worker's thread until the test opens the gate.
///
/// A refusal waits for shutdown and for its cancellation, then unwinds and
/// answers all the same.
struct App {
    seen: Arc<Seen>,
    shutdown: ProcessShutdown,
}

/// Waits for cancellation, then unwinds over a few more polls, as a turn
/// with deferred work does.
async fn unwind(events: &Events, seen: &Seen) {
    events.closed().await;
    tokio::time::sleep(Duration::from_millis(20)).await;
    seen.unwound.fetch_add(1, SeqCst);
}

fn text(body: String) -> Option<Response> {
    Response::full(Status::OK, HeaderList::new(), Bytes::from(body)).ok()
}

/// The size of a `/bulk` answer: within what the driver takes from a turn
/// at once (`send_buffer`), so that the turn ends long before a slow client
/// has its response.
const BULK: usize = 60 * 1024;

/// What the turn of `path` answers, for those that are not cancelled.
fn answer_to(path: &str) -> String {
    let (kind, ms) = path[1..].split_once('/').unwrap_or((&path[1..], ""));
    match kind {
        "now" => "now".to_owned(),
        "work" => format!("done {ms}"),
        "brief" => "0123456789".repeat(20),
        "bulk" | "stop" => "0123456789abcdef".repeat(BULK / 16),
        _ => panic!("no such path: {path}"),
    }
}

/// One chunk, then nothing.
struct Stuck(bool);

impl ChunkStream for Stuck {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        if std::mem::replace(&mut self.0, true) {
            return Poll::Pending;
        }
        Poll::Ready(Some(Ok(Bytes::from_static(b"first"))))
    }
}

impl App {
    async fn told(&self, events: &Events) {
        self.seen.waiting.fetch_add(1, SeqCst);
        events.shutdown().await;
        self.seen.told.fetch_add(1, SeqCst);
    }

    /// Records what the driver reports for `response`.
    fn watched(&self, mut response: Response) -> Option<Response> {
        let sending = response.watch_send()?;
        let seen = self.seen.clone();
        tokio::task::spawn_local(async move {
            let outcome = sending.await;
            seen.sent.lock().unwrap().push(outcome);
        });
        Some(response)
    }
}

impl Handler for App {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let path = request.head.path();
        let work = ["/work/", "/brief/", "/bulk/"];
        if let Some(ms) = work.iter().find_map(|kind| path.strip_prefix(kind)) {
            let work = Duration::from_millis(ms.parse().expect("milliseconds"));
            self.told(&request.events).await;
            return tokio::select! {
                _ = tokio::time::sleep(work) => text(answer_to(path)),
                _ = unwind(&request.events, &self.seen) => None,
            };
        }
        match path {
            "/now" => text(answer_to(path)),
            "/bulk" => self.watched(text(answer_to(path))?),
            "/stop" => {
                self.shutdown.stop();
                self.seen.waiting.fetch_add(1, SeqCst);
                text(answer_to(path))
            }
            "/deaf" => {
                self.told(&request.events).await;
                unwind(&request.events, &self.seen).await;
                self.watched(text("too late".to_owned())?)
            }
            "/stream" => {
                self.seen.waiting.fetch_add(1, SeqCst);
                let body = ResponseBody::Stream(BodyStream::new(Stuck(false)));
                self.watched(Response::new(Status::OK, HeaderList::new(), body).ok()?)
            }
            "/ws" => {
                let (response, pending) = request.upgrade?.accept(HeaderList::new());
                let (events, seen) = (request.events.clone(), self.seen.clone());
                tokio::task::spawn_local(async move {
                    let socket = pending.await.expect("the upgrade completes");
                    seen.waiting.fetch_add(1, SeqCst);
                    events.shutdown().await;
                    seen.told.fetch_add(1, SeqCst);
                    unwind(&events, &seen).await;
                    drop(socket);
                });
                Some(response)
            }
            "/block" => {
                self.seen.gate.block();
                text("unblocked".to_owned())
            }
            other => panic!("no such path: {other}"),
        }
    }

    async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
        self.told(&refusal.events).await;
        unwind(&refusal.events, &self.seen).await;
        self.watched(text("refused too late".to_owned())?)
    }
}

/// A server of the crate's own parts, and how to reach it.
struct Server {
    dial: Dial,
    seen: Arc<Seen>,
    workers: Vec<JoinHandle<(DrainReport, AcceptReport)>>,
    _pki: TestPki,
}

impl Server {
    /// Binds loopback and starts `workers` threads, each with its own
    /// single-threaded executor, serving [`App`].
    fn start(shutdown: &ProcessShutdown, workers: usize, kind: (Proto, bool)) -> Server {
        Server::with_limits(shutdown, workers, kind, ConnectionLimits::default())
    }

    /// [`Server::start`] with connection limits of the test's own.
    fn with_limits(
        shutdown: &ProcessShutdown,
        workers: usize,
        (proto, tls): (Proto, bool),
        limits: ConnectionLimits,
    ) -> Server {
        let mut pki = TestPki::new();
        let acceptor = tls.then(|| {
            let files = pki.issue("localhost", &["localhost"]);
            TlsAcceptor::new(&TlsConfig::new(files)).expect("acceptor")
        });
        let alpn: &[u8] = match proto {
            Proto::Http1 => b"http/1.1",
            Proto::Http2 => b"h2",
        };
        let mut config = ListenConfig::new(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            NonZeroUsize::new(workers).unwrap(),
        );
        let no_proxy = trusted_proxies([""; 0]).unwrap();
        config.connection = ConnectionConfig::new(limits, no_proxy).unwrap();
        let listeners = Listeners::bind(&config).unwrap();
        let dial = Dial {
            addr: listeners.local_addr(),
            proto,
            tls: tls.then(|| client_config(pki.ca_der(), &[alpn])),
        };
        let seen = Arc::new(Seen::default());
        let workers = listeners
            .into_workers()
            .into_iter()
            .map(|listener| {
                let (shutdown, seen) = (shutdown.clone(), seen.clone());
                let acceptor = acceptor.clone();
                std::thread::spawn(move || {
                    local(async move {
                        let worker = shutdown.worker();
                        let drain = worker.drain();
                        let run = tokio::task::spawn_local(worker.run());
                        let app = Rc::new(App {
                            seen: seen.clone(),
                            shutdown,
                        });
                        let s = seen.clone();
                        let accept = listener.accept_loop(drain, move |accepted| {
                            let (acceptor, app, seen) = (acceptor.clone(), app.clone(), s.clone());
                            tokio::task::spawn_local(async move {
                                let end = serve(accepted, acceptor.as_ref(), &*app).await;
                                seen.ends.lock().unwrap().push(end.expect("handshake"));
                            });
                        });
                        let accepted = accept.await.unwrap();
                        seen.loops_ended.fetch_add(1, SeqCst);
                        (run.await.unwrap(), accepted)
                    })
                })
            })
            .collect();
        Server {
            dial,
            seen,
            workers,
            _pki: pki,
        }
    }

    /// Waits until `n` turns or refusals wait for shutdown.
    async fn waiting(&self, n: usize) {
        eventually("every request is in flight", || {
            self.seen.waiting.load(SeqCst) == n
        })
        .await;
    }

    /// Waits for the workers, and adds up what their drains did.
    fn join(self) -> (Total, Arc<Seen>) {
        let mut total = Total::default();
        for worker in self.workers {
            let (drain, accept) = worker.join().unwrap();
            total.completed_in_grace += drain.completed_in_grace;
            total.cancelled += drain.cancelled;
            total.abandoned += drain.abandoned_exchanges + drain.abandoned_connections;
            total.accepted.push(accept.accepted);
            total.finished_at = total.finished_at.max(Some(drain.finished_at));
            total.within_grace.push(drain.within_grace);
        }
        (total, self.seen)
    }
}

/// The reports of every worker, together.
#[derive(Debug, Default)]
struct Total {
    completed_in_grace: usize,
    cancelled: usize,
    abandoned: usize,
    accepted: Vec<u64>,
    finished_at: Option<Instant>,
    within_grace: Vec<bool>,
}

/// Raises this process's soft limit on open descriptors to at least
/// `needed`, if the hard limit allows: a connection here holds two.
fn raise_descriptor_limit(needed: u64) {
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let limit = getrlimit(Resource::Nofile);
    if limit.current.is_none_or(|c| c >= needed) {
        return;
    }
    let target = limit.maximum.map_or(needed, |m| m.min(needed));
    let _ = setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(target),
            maximum: limit.maximum,
        },
    );
    let now = getrlimit(Resource::Nofile).current;
    assert!(
        now.is_none_or(|c| c >= needed),
        "this case needs {needed} open descriptors; the limit is {now:?}"
    );
}

/// Waits (in real time, up to thirty seconds) until `cond` holds.
async fn eventually(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..3000 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting until {what}");
}

fn with_grace(grace: Duration) -> ProcessShutdown {
    ProcessShutdown::new(ShutdownConfig::with_grace(grace))
}

/// The end a request has for its client when its turn was cancelled: no
/// byte of an answer (§11.5(4)), the stream reset over HTTP/2.
fn unanswered(proto: Proto) -> Ending {
    Ending::Unanswered(match proto {
        Proto::Http1 => None,
        Proto::Http2 => Some(h2::Reason::CANCEL),
    })
}

#[test]
fn a_shutdown_during_1000_requests_in_flight_completes_them_all() {
    const REQUESTS: u32 = 1000;
    // The other tests of this file run beside this one.
    raise_descriptor_limit(2 * u64::from(REQUESTS) + 2048);
    for kind in EVERY_KIND {
        let grace = Duration::from_secs(60);
        let shutdown = with_grace(grace);
        let server = Server::start(&shutdown, 2, kind);
        // Work after shutdown has begun: 50 to 850 ms.
        let work = |n: u32| 50 + n % 801;
        let deadline = local(async {
            let requests =
                send_many(&server.dial, REQUESTS, |n| format!("/work/{}", work(n))).await;
            server.waiting(REQUESTS as usize).await;
            let deadline = shutdown.stop();
            eventually("every accept loop has ended", || {
                server.seen.loops_ended.load(SeqCst) == 2
            })
            .await;
            let refused = TcpStream::connect(server.dial.addr).await.unwrap_err();
            assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);
            for (n, request) in requests.into_iter().enumerate() {
                let answer = request.await.unwrap().answer();
                assert_eq!(answer.status, 200);
                assert_eq!(answer.body, format!("done {}", work(n as u32)));
                if kind.0 == Proto::Http1 {
                    assert_eq!(answer.header("connection"), Some("close"));
                }
            }
            deadline
        });
        let (total, seen) = server.join();
        assert_eq!(
            total.completed_in_grace, REQUESTS as usize,
            "{kind:?}: {total:?}"
        );
        assert_eq!((total.cancelled, total.abandoned), (0, 0), "{kind:?}");
        assert!(total.within_grace.iter().all(|w| *w), "{kind:?}: {total:?}");
        assert!(total.finished_at.unwrap() < deadline, "{kind:?}");
        assert_eq!(seen.told.load(SeqCst), REQUESTS as usize);
        assert_eq!(seen.unwound.load(SeqCst), 0);
        if kind.0 == Proto::Http1 {
            assert_eq!(total.accepted.iter().sum::<u64>(), u64::from(REQUESTS));
            // Only where the kernel spreads connections over the workers'
            // sockets; one shared socket promises no worker a share.
            if Distribution::native() == Distribution::PerWorker {
                assert!(total.accepted.iter().all(|&n| n > 0), "{total:?}");
            }
        }
    }
}

#[test]
fn turns_still_working_when_the_grace_period_ends_unwind_and_are_not_answered() {
    for kind in EVERY_KIND {
        let shutdown = with_grace(Duration::from_millis(500));
        let server = Server::start(&shutdown, 2, kind);
        local(async {
            // Even requests finish quickly; odd ones would take a minute.
            let path = |n| format!("/work/{}", if n % 2 == 0 { 100 } else { 60_000 });
            let requests = send_many(&server.dial, 100, path).await;
            server.waiting(100).await;
            let stopped = Instant::now();
            let deadline = shutdown.stop();
            for (n, request) in requests.into_iter().enumerate() {
                let ending = request.await.unwrap();
                if n % 2 == 0 {
                    assert_eq!(ending.answer().body, "done 100", "{kind:?}");
                } else {
                    assert_eq!(ending, unanswered(kind.0), "{kind:?}");
                    assert!(Instant::now() >= deadline, "not before the deadline");
                }
            }
            assert!(stopped.elapsed() < Duration::from_secs(5), "soon after it");
        });
        let (total, seen) = server.join();
        assert_eq!(total.completed_in_grace, 50, "{kind:?}: {total:?}");
        assert_eq!(total.cancelled, 50, "{kind:?}: {total:?}");
        assert_eq!(total.abandoned, 0, "{kind:?}: {total:?}");
        assert_eq!(
            seen.unwound.load(SeqCst),
            50,
            "every cancelled turn unwound"
        );
    }
}

#[test]
fn nothing_is_written_once_the_grace_period_is_over() {
    for kind in EVERY_KIND {
        let shutdown = with_grace(Duration::from_millis(300));
        let server = Server::start(&shutdown, 1, kind);
        local(async {
            // A turn that answers although it was cancelled, and a response
            // whose body is still being produced.
            let mut late = server.dial.connect().await;
            let mut streaming = server.dial.connect().await;
            let late = late.send("/deaf", &[]).await;
            let streaming = streaming.send("/stream", &[]).await;
            server.waiting(2).await;
            shutdown.stop();
            assert_eq!(late.ending().await, unanswered(kind.0), "{kind:?}");
            let Ending::Unanswered(reason) = unanswered(kind.0) else {
                unreachable!()
            };
            assert_eq!(streaming.ending().await, Ending::CutShort(reason));
        });
        let (total, seen) = server.join();
        assert_eq!((total.cancelled, total.abandoned), (2, 0), "{kind:?}");
        assert_eq!(seen.unwound.load(SeqCst), 1);
        let mut sent = seen.sent.lock().unwrap().clone();
        sent.sort_by_key(|o| matches!(o, SendOutcome::Failed { head_sent, .. } if *head_sent));
        let failed = |head_sent, body_bytes| SendOutcome::Failed {
            head_sent,
            body_bytes,
            cause: SendFailure::Shutdown,
        };
        assert_eq!(sent, [failed(false, 0), failed(true, 5)], "{kind:?}");
        let ends = seen.ends.lock().unwrap();
        assert_eq!(*ends, [ConnectionEnd::GraceExpired; 2], "{kind:?}");
    }
}

#[test]
fn a_suspended_refusal_and_an_upgraded_connection_hear_both_events() {
    for kind in EVERY_KIND {
        let shutdown = with_grace(Duration::from_millis(500));
        let server = Server::start(&shutdown, 1, kind);
        local(async {
            let mut refused = server.dial.connect().await;
            // Two hosts (or one that contradicts `:authority`): malformed.
            let refused = refused.send("/now", &[("host", "other.test")]).await;
            let mut upgraded = server.dial.connect().await;
            assert_eq!(upgraded.get("/now").await.answer().status, 200);
            let socket = upgraded.upgrade().await;
            server.waiting(2).await;
            let deadline = shutdown.stop();
            eventually("both heard of the shutdown", || {
                server.seen.told.load(SeqCst) == 2
            })
            .await;
            assert!(Instant::now() < deadline);
            assert_eq!(server.seen.unwound.load(SeqCst), 0, "and run on");
            assert_eq!(refused.ending().await, unanswered(kind.0), "{kind:?}");
            assert!(Instant::now() >= deadline);
            eventually("both unwound", || server.seen.unwound.load(SeqCst) == 2).await;
            drop(socket);
        });
        let (total, _) = server.join();
        assert_eq!(total.cancelled, 2, "{kind:?}: {total:?}");
        assert_eq!(total.abandoned, 0, "{kind:?}: {total:?}");
    }
}

#[test]
fn a_second_earlier_request_to_stop_takes_effect() {
    for kind in EVERY_KIND {
        let shutdown = with_grace(Duration::from_secs(60));
        let server = Server::start(&shutdown, 2, kind);
        let began = Instant::now();
        local(async {
            let requests = send_many(&server.dial, 10, |_| "/work/60000".to_owned()).await;
            server.waiting(10).await;
            let first = shutdown.stop();
            eventually("every turn heard of the first", || {
                server.seen.told.load(SeqCst) == 10
            })
            .await;
            let sooner = Instant::now() + Duration::from_millis(200);
            assert!(sooner < first);
            assert_eq!(shutdown.stop_by(sooner), sooner);
            for request in requests {
                assert_eq!(request.await.unwrap(), unanswered(kind.0), "{kind:?}");
                assert!(Instant::now() >= sooner, "not before the new deadline");
            }
        });
        let (total, seen) = server.join();
        assert!(began.elapsed() < Duration::from_secs(20), "{kind:?}");
        assert_eq!((total.cancelled, total.abandoned), (10, 0), "{kind:?}");
        assert_eq!(seen.unwound.load(SeqCst), 10);
    }
}

#[test]
fn idle_connections_are_closed_when_stopping_begins() {
    for kind in EVERY_KIND {
        let shutdown = with_grace(Duration::from_secs(60));
        let server = Server::start(&shutdown, 2, kind);
        let deadline = local(async {
            let mut idle = Vec::new();
            for n in 0..20 {
                let mut client = server.dial.connect().await;
                // Half have been answered once, half never asked.
                if n % 2 == 0 {
                    assert_eq!(client.get("/now").await.answer().body, "now");
                }
                idle.push(client);
            }
            // Let the workers accept them all.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let deadline = shutdown.stop();
            for client in idle {
                client.closed().await;
            }
            deadline
        });
        let (total, _) = server.join();
        assert!(total.within_grace.iter().all(|w| *w), "{kind:?}: {total:?}");
        assert_eq!(total.completed_in_grace, 0, "{kind:?}: {total:?}");
        assert!(
            total.finished_at.unwrap() + Duration::from_secs(50) < deadline,
            "{kind:?}: closed at once, not at the end of the grace period"
        );
    }
}

/// After a TLS handshake the server's goodbye is due however little the
/// client sent: here not even the HTTP/2 preface.
#[test]
fn a_client_silent_after_its_tls_handshake_is_told_goodbye() {
    for kind in [(Proto::Http1, true), (Proto::Http2, true)] {
        let shutdown = with_grace(Duration::from_secs(60));
        let server = Server::start(&shutdown, 1, kind);
        local(async {
            let config = server.dial.tls.clone().unwrap();
            let silent = tls_connect(config, server.dial.addr, "localhost");
            let silent = silent.await.unwrap();
            tokio::time::sleep(Duration::from_millis(200)).await;
            shutdown.stop();
            Client::Http1(Box::new(silent)).closed().await;
        });
        let (total, seen) = server.join();
        assert_eq!(total.within_grace, [true], "{kind:?}");
        assert_eq!(*seen.ends.lock().unwrap(), [ConnectionEnd::Shutdown]);
    }
}

#[test]
fn a_client_silent_in_its_tls_handshake_does_not_hold_the_drain() {
    let shutdown = with_grace(Duration::from_secs(60));
    let server = Server::start(&shutdown, 1, (Proto::Http1, true));
    let stopped = local(async {
        let silent = TcpStream::connect(server.dial.addr).await.unwrap();
        tokio::time::sleep(Duration::from_millis(200)).await;
        let stopped = Instant::now();
        shutdown.stop();
        Client::Http1(Box::new(silent)).closed().await;
        stopped
    });
    let (total, seen) = server.join();
    assert_eq!(total.accepted, [1]);
    assert!(total.finished_at.unwrap() - stopped < Duration::from_secs(5));
    assert_eq!(*seen.ends.lock().unwrap(), [ConnectionEnd::Shutdown]);
}

#[test]
fn requests_that_arrived_before_the_stop_are_served_though_the_worker_was_busy() {
    for kind in EVERY_KIND {
        let shutdown = with_grace(Duration::from_secs(60));
        let server = Server::start(&shutdown, 1, kind);
        local(async {
            // Connections kept alive after a request, and connections that
            // never carried one.
            let mut clients = Vec::new();
            for n in 0..20 {
                let mut client = server.dial.connect().await;
                if n % 2 == 0 {
                    assert_eq!(client.get("/now").await.answer().body, "now");
                }
                clients.push(client);
            }
            let mut blocking = server.dial.connect().await;
            tokio::time::sleep(Duration::from_millis(200)).await;
            let blocked = blocking.send("/block", &[]).await;
            eventually("the worker is busy", || {
                server.seen.gate.blocked.load(SeqCst) == 1
            })
            .await;

            // The worker's thread now runs nothing: the requests reach its
            // sockets, then the request to stop reaches the process.
            let mut requests = Vec::new();
            for client in &mut clients {
                requests.push(client.send("/now", &[]).await);
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            shutdown.stop();
            server.seen.gate.open();

            assert_eq!(blocked.ending().await.answer().body, "unblocked");
            for (n, request) in requests.into_iter().enumerate() {
                let answer = request.ending().await.answer();
                assert_eq!(answer.body, "now", "{kind:?}, connection {n}");
                if kind.0 == Proto::Http1 {
                    assert_eq!(answer.header("connection"), Some("close"));
                }
            }
            for client in clients {
                client.closed().await;
            }
        });
        let (total, _) = server.join();
        // Each of them after the worker heard of the stop; the turn that
        // blocked it ended in the poll that unblocked it, before.
        assert_eq!(total.completed_in_grace, 20, "{kind:?}: {total:?}");
        assert_eq!((total.cancelled, total.abandoned), (0, 0), "{kind:?}");
    }
}

/// A client that reads slowly: `rate` bytes a second, with a window of
/// `window` bytes.
#[derive(Clone, Copy, Debug)]
struct Reader {
    /// Answers of [`BULK`] bytes whose turns are over when the server stops.
    earlier: usize,
    /// Turns that run then, and what each was asked for.
    streams: usize,
    path: &'static str,
    window: u32,
    rate: usize,
    /// The receive buffer of its socket, unless that is the system's choice.
    buffer: Option<u32>,
}

/// HTTP/2's own window (RFC 9113 §6.9.2), and one that holds every answer.
const NARROW: u32 = 65_535;
const WIDE: u32 = 16 << 20;

/// A receive buffer that soon leaves the rest to the server.
const SMALL: Option<u32> = Some(32 * 1024);

const fn reader(streams: usize, window: u32, kib_a_second: usize) -> Reader {
    Reader {
        earlier: 0,
        streams,
        path: "/bulk/100",
        window,
        rate: kib_a_second * 1024,
        buffer: SMALL,
    }
}

/// `reader`, with the answers of `earlier` turns to read first. The system's
/// receive buffer lets the kernel take more of them from the server.
const fn behind(earlier: usize, reader: Reader) -> Reader {
    Reader {
        earlier,
        buffer: None,
        ..reader
    }
}

/// More than the kernel's buffers hold, so that the socket refuses the
/// server's bytes: at once with the wide window; with the narrow one flow
/// control holds them back as well.
const FILLS_THE_BUFFERS: [Reader; 2] = [reader(50, WIDE, 512), reader(50, NARROW, 512)];

/// So little that the kernel takes it all at once. The server has nothing
/// left to write from then on, and its client gives no sign of reading for
/// longer than [`LINGER`]: its first `WINDOW_UPDATE` comes with half the
/// window read, or never.
const FITS_THE_BUFFERS: [Reader; 3] = [
    reader(1, NARROW, 10),
    reader(3, 256 * 1024, 30),
    reader(1, WIDE, 10),
];

/// Clients that come late to the goodbye, which was sent behind the earlier
/// answers, and later still to the answers of the turns that were running:
/// up to 15 seconds and 30 after the stop.
const COMES_LATE_TO_THE_GOODBYE: [Reader; 8] = [
    // These give back window on their way to it.
    Reader {
        path: "/brief/100",
        ..behind(1, reader(1, NARROW, 5))
    },
    behind(4, reader(1, 320 * 1024, 20)),
    behind(4, reader(2, 384 * 1024, 20)),
    // These give no sign before they acknowledge it.
    behind(1, reader(1, 128 * 1024, 15)),
    behind(1, reader(1, 128 * 1024, 5)),
    behind(2, reader(2, 256 * 1024, 10)),
    behind(5, reader(5, 1024 * 1024, 30)),
    behind(5, reader(5, 1024 * 1024, 20)),
];

/// Runs `case` for each of `cases`, all at once: most of their time is spent
/// waiting.
fn side_by_side<T: Send>(cases: impl IntoIterator<Item = T>, case: impl Fn(T) + Sync) {
    let case = &case;
    std::thread::scope(|scope| {
        for c in cases {
            scope.spawn(move || case(c));
        }
    });
}

/// Counts the whole answers among `requests`, each with its path.
async fn whole(requests: Vec<(&str, tokio::task::JoinHandle<Ending>)>) -> usize {
    let mut whole = 0;
    for (path, request) in requests {
        if let Ending::Answered(answer) = request.await.unwrap() {
            assert!(answer.body == answer_to(path), "the answer to {path}");
            whole += 1;
        }
    }
    whole
}

/// A stop while turns run, whose answers and any earlier ones take their
/// client about six seconds to read, or longer.
fn a_slow_client_gets_every_response(tls: bool, reader: Reader) {
    let shutdown = with_grace(Duration::from_secs(60));
    let server = Server::start(&shutdown, 1, (Proto::Http2, tls));
    let (stopped, read) = local(async {
        let client = server
            .dial
            .connect_slow(reader.rate, reader.window, reader.buffer);
        let client = client.await;
        let earlier = std::iter::repeat_n("/bulk", reader.earlier);
        let mut requests = Vec::new();
        for path in earlier.chain(std::iter::repeat_n(reader.path, reader.streams)) {
            requests.push((path, send_apart(&client, path).await));
        }
        server.waiting(reader.streams).await;
        eventually("the earlier turns have ended", || {
            server.seen.sent.lock().unwrap().len() == reader.earlier
        })
        .await;
        let stopped = Instant::now();
        shutdown.stop();
        let (all, whole) = (requests.len(), whole(requests).await);
        assert_eq!(whole, all, "whole responses, TLS {tls}, {reader:?}");
        client.closed().await;
        (stopped, stopped.elapsed())
    });
    assert!(
        read > 2 * LINGER,
        "the client was not slow enough to tell: {read:?}"
    );
    let (total, seen) = server.join();
    assert_eq!(total.completed_in_grace, reader.streams, "{total:?}");
    assert_eq!((total.cancelled, total.abandoned), (0, 0), "{total:?}");
    assert_eq!(total.within_grace, [true]);
    // Nor longer than the client needed.
    assert!(total.finished_at.unwrap() - stopped < read + LINGER);
    assert_eq!(*seen.ends.lock().unwrap(), [ConnectionEnd::Shutdown]);
}

#[test]
fn a_slow_http2_client_gets_every_response_in_flight_at_the_stop() {
    side_by_side(FILLS_THE_BUFFERS, |reader| {
        a_slow_client_gets_every_response(false, reader);
    });
}

#[test]
fn a_slow_http2_client_gets_every_response_in_flight_at_the_stop_over_tls() {
    side_by_side(FILLS_THE_BUFFERS, |reader| {
        a_slow_client_gets_every_response(true, reader);
    });
}

/// The same with answers that leave the server at once, whose client is no
/// faster at reading them for that.
#[test]
fn a_slow_http2_client_gets_the_responses_the_kernel_took_at_once() {
    side_by_side(FITS_THE_BUFFERS, |reader| {
        a_slow_client_gets_every_response(false, reader);
    });
}

#[test]
fn a_slow_http2_client_gets_the_responses_the_kernel_took_at_once_over_tls() {
    side_by_side(FITS_THE_BUFFERS, |reader| {
        a_slow_client_gets_every_response(true, reader);
    });
}

#[test]
fn a_slow_http2_client_with_earlier_responses_to_read_gets_those_in_flight() {
    side_by_side(COMES_LATE_TO_THE_GOODBYE, |reader| {
        a_slow_client_gets_every_response(false, reader);
    });
}

#[test]
fn a_slow_http2_client_with_earlier_responses_to_read_gets_those_in_flight_over_tls() {
    side_by_side(COMES_LATE_TO_THE_GOODBYE, |reader| {
        a_slow_client_gets_every_response(true, reader);
    });
}

/// The turns are over before the stop: only the connection still knows
/// that their client is owed most of the answers.
#[test]
fn a_slow_http2_client_gets_the_responses_whose_turns_ended_before_the_stop() {
    const STREAMS: usize = 50;
    for tls in [false, true] {
        let shutdown = with_grace(Duration::from_secs(60));
        let server = Server::start(&shutdown, 1, (Proto::Http2, tls));
        local(async {
            let client = server.dial.connect_slow(512 * 1024, WIDE, SMALL).await;
            let mut requests = Vec::new();
            for _ in 0..STREAMS {
                requests.push(("/bulk", send_apart(&client, "/bulk").await));
            }
            eventually("every turn has ended", || {
                server.seen.sent.lock().unwrap().len() == STREAMS
            })
            .await;
            shutdown.stop();
            assert_eq!(whole(requests).await, STREAMS, "TLS {tls}");
            client.closed().await;
        });
        let (total, seen) = server.join();
        assert_eq!((total.cancelled, total.abandoned), (0, 0), "{total:?}");
        assert_eq!(total.within_grace, [true]);
        assert_eq!(*seen.ends.lock().unwrap(), [ConnectionEnd::Shutdown]);
    }
}

/// Nothing passes over the connection while its last turn works on, for
/// longer than the client may take to accept part of an answer: that time
/// runs from the answer, not from the last bytes before it.
#[test]
fn a_turn_that_answers_long_after_the_stop_is_not_too_late_for_its_client() {
    for kind in EVERY_KIND {
        let shutdown = with_grace(Duration::from_secs(60));
        let mut limits = ConnectionLimits::default();
        limits.send_timeout = Duration::from_millis(200);
        let server = Server::with_limits(&shutdown, 1, kind, limits);
        // Longer than `LINGER` too.
        let work = LINGER.as_millis() + 500;
        local(async {
            let requests = send_many(&server.dial, 1, |_| format!("/work/{work}")).await;
            server.waiting(1).await;
            shutdown.stop();
            for request in requests {
                let answer = request.await.unwrap().answer();
                assert_eq!(answer.body, format!("done {work}"), "{kind:?}");
            }
        });
        let (total, seen) = server.join();
        assert_eq!(total.completed_in_grace, 1, "{kind:?}: {total:?}");
        assert_eq!(total.within_grace, [true], "{kind:?}");
        let ends = seen.ends.lock().unwrap();
        assert_eq!(*ends, [ConnectionEnd::Shutdown], "{kind:?}");
    }
}

/// The grace period bounds the wait for a slow client, and nothing after it
/// does: no turn is left to unwind.
#[test]
fn a_client_too_slow_for_the_grace_period_is_cut_off_at_its_end() {
    // About a minute's reading, most of it still with the server; and a
    // second's, all of it with the kernel.
    for (tls, streams) in [(false, 50), (true, 50), (false, 1), (true, 1)] {
        let shutdown = with_grace(Duration::from_millis(500));
        let server = Server::start(&shutdown, 1, (Proto::Http2, tls));
        let deadline = local(async {
            let client = server.dial.connect_slow(50 * 1024, WIDE, SMALL).await;
            let mut requests = Vec::new();
            for _ in 0..streams {
                requests.push(send_apart(&client, "/bulk/0").await);
            }
            server.waiting(streams).await;
            let deadline = shutdown.stop();
            eventually("the connection has ended", || {
                !server.seen.ends.lock().unwrap().is_empty()
            })
            .await;
            assert!(Instant::now() >= deadline, "not before the deadline");
            deadline
        });
        let (total, seen) = server.join();
        // Nor does the goodbye take its `LINGER`.
        let after = total.finished_at.unwrap() - deadline;
        assert!(after < LINGER / 2, "{after:?}");
        assert_eq!(total.within_grace, [false], "{total:?}");
        assert_eq!((total.cancelled, total.abandoned), (0, 0), "{total:?}");
        assert_eq!(*seen.ends.lock().unwrap(), [ConnectionEnd::GraceExpired]);
    }
}

/// What a client does that reads its response and never acknowledges the
/// `PING` that a closing HTTP/2 connection waits for.
#[derive(Clone, Copy, Debug)]
enum Habit {
    Silent,
    /// Gives back window, a byte at a time.
    GivesWindow,
    /// Asks for acknowledgements itself, which the server has to write.
    Pings,
    /// The same, once it has acknowledged a `PING` that nobody sent.
    PingsAfterAFalseAnswer,
}

/// The acknowledgement of a `PING` that the server never sent.
fn false_answer() -> Vec<u8> {
    http2_frame(6, 1, 0, b"whatever")
}

/// How long after the stop the drain ended, and the connection how, with a
/// client that has read everything it was sent and acknowledged nothing:
/// `path` was in flight when the server stopped, or stopped it, and
/// `earlier` was answered before.
fn a_client_that_acknowledges_nothing(
    (tls, habit): (bool, Habit),
    earlier: Option<&str>,
    path: &str,
    (grace, send_timeout): (Duration, Duration),
) -> (Duration, ConnectionEnd) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let shutdown = with_grace(grace);
    let mut limits = ConnectionLimits::default();
    limits.send_timeout = send_timeout;
    let server = Server::with_limits(&shutdown, 1, (Proto::Http2, tls), limits);
    let (stopped, bodies) = local(async {
        let (mut read, mut write) = tokio::io::split(server.dial.wire().await);
        let mut opening = http2_get(earlier.unwrap_or(path));
        if earlier.is_some() {
            opening.extend(http2_request(3, path));
        }
        write.write_all(&opening).await.unwrap();
        write.flush().await.unwrap();
        server.waiting(1).await;
        let stopped = Instant::now();
        // The later of two requests to stop changes nothing.
        shutdown.stop();
        let ping = http2_frame(6, 0, 0, b"are you?");
        let (first, then) = match habit {
            Habit::Silent => (None, None),
            Habit::GivesWindow => (None, Some(http2_frame(8, 0, 0, &[0, 0, 0, 1]))),
            Habit::Pings => (None, Some(ping)),
            Habit::PingsAfterAFalseAnswer => (Some(false_answer()), Some(ping)),
        };
        let nag = async {
            // Until the server has gone.
            for frame in first.iter().chain(then.iter().cycle()) {
                tokio::time::sleep(Duration::from_millis(250)).await;
                if write.write_all(frame).await.is_err() || write.flush().await.is_err() {
                    break;
                }
            }
            std::future::pending::<()>().await;
        };
        let mut answers = Vec::new();
        tokio::select! {
            end = read.read_to_end(&mut answers) => {
                // A server gives up on such a client without a goodbye: TLS
                // reports that, and the kernel a frame left unread.
                if !tls && matches!(habit, Habit::Silent) {
                    end.expect("a clean end");
                }
            }
            () = nag => {}
        }
        (stopped, http2_bodies(&answers))
    });
    let case = format!("TLS {tls}, {habit:?}, {earlier:?}, {path}");
    let expected = earlier.map(answer_to).unwrap_or_default() + &answer_to(path);
    assert!(bodies == expected, "{case}: the responses arrived");
    let (total, seen) = server.join();
    // The turn that stops the server may end before its worker hears of it.
    if path != "/stop" {
        assert_eq!(total.completed_in_grace, 1, "{case}: {total:?}");
    }
    let [end] = seen.ends.lock().unwrap()[..] else {
        panic!("{case}: one connection");
    };
    let in_grace = end != ConnectionEnd::GraceExpired;
    assert_eq!(total.within_grace, [in_grace], "{case}: {total:?}");
    (total.finished_at.unwrap() - stopped, end)
}

fn every_habit() -> impl Iterator<Item = (bool, Habit)> {
    let habits = [
        Habit::Silent,
        Habit::GivesWindow,
        Habit::Pings,
        Habit::PingsAfterAFalseAnswer,
    ];
    [false, true]
        .into_iter()
        .flat_map(move |tls| habits.map(|habit| (tls, habit)))
}

/// Nothing much was sent before the goodbye. Whether the answer behind it is
/// a few bytes, or one that takes a slow client long to read; and whether it
/// follows the goodbye later, or in the same write.
#[test]
fn a_client_that_never_acknowledges_the_goodbye_does_not_hold_the_drain() {
    let paths = ["/work/100", "/bulk/100", "/stop"];
    let cases = every_habit().flat_map(|c| paths.map(|path| (c, path)));
    side_by_side(cases, |(case, path)| {
        let times = (Duration::from_secs(20), Duration::from_secs(30));
        let (took, end) = a_client_that_acknowledges_nothing(case, None, path, times);
        assert_eq!(end, ConnectionEnd::Shutdown, "{case:?}, {path}");
        let soon = LINGER + Duration::from_secs(5);
        assert!(took < soon, "{case:?}, {path}: {took:?}");
    });
}

/// One that was sent much before the goodbye may still be on its way to it,
/// half a minute at the slowest: it is waited for while the socket or its
/// window shows that something moves, and never past the grace period.
#[test]
fn one_that_was_sent_much_before_the_goodbye_is_given_the_time_to_read_it() {
    let (grace, send_timeout) = (Duration::from_secs(12), Duration::from_secs(1));
    side_by_side(every_habit(), |case| {
        let earlier = Some("/bulk");
        let times = (grace, send_timeout);
        let (took, end) = a_client_that_acknowledges_nothing(case, earlier, "/work/100", times);
        if matches!(case.1, Habit::Silent) {
            assert_eq!(end, ConnectionEnd::Shutdown, "{case:?}: {took:?}");
            let least = send_timeout + LINGER;
            assert!(took > least, "{case:?}: {took:?}");
            assert!(took < least + Duration::from_secs(5), "{case:?}: {took:?}");
        } else {
            assert_eq!(end, ConnectionEnd::GraceExpired, "{case:?}: {took:?}");
            assert!(took >= grace, "{case:?}: {took:?}");
        }
    });
}

/// A client that heeds the goodbye as little as it acknowledges it, and goes
/// on asking for as long as the connection lasts. What comes soon after the
/// stop is served, and its answer waited for; the rest is refused, and does
/// not keep the connection, whatever the client says it has acknowledged.
#[test]
fn a_client_that_goes_on_asking_after_the_stop_is_refused_before_long() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    /// RST_STREAM, and its code for a request that nobody began to serve.
    const RESET: u8 = 3;
    const REFUSED: [u8; 4] = [0, 0, 0, 7];
    // A turn that is over at once, and one that is not.
    let cases = [
        (false, "/now", None),
        (true, "/now", None),
        (false, "/work/100", None),
        (true, "/work/100", None),
        (false, "/now", Some(false_answer())),
        (true, "/now", Some(false_answer())),
    ];
    side_by_side(cases, |(tls, path, answer)| {
        let shutdown = with_grace(Duration::from_secs(20));
        let server = Server::start(&shutdown, 1, (Proto::Http2, tls));
        // When stream 1 and each one after it was asked for.
        let mut asked = vec![Duration::ZERO];
        let (stopped, read) = local(async {
            let (mut read, mut write) = tokio::io::split(server.dial.wire().await);
            write.write_all(&http2_get("/work/100")).await.unwrap();
            write.flush().await.unwrap();
            server.waiting(1).await;
            let stopped = Instant::now();
            shutdown.stop();
            let asking = async {
                for stream in (3..=u8::MAX).step_by(2) {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    asked.push(stopped.elapsed());
                    let mut request = http2_request(stream, path);
                    if stream == 3 {
                        request.extend(answer.iter().flatten());
                    }
                    if write.write_all(&request).await.is_err() || write.flush().await.is_err() {
                        break;
                    }
                }
                std::future::pending::<()>().await;
            };
            let mut answers = Vec::new();
            tokio::select! {
                // Not a clean end: nobody answered the goodbye.
                _ = read.read_to_end(&mut answers) => {}
                () = asking => {}
            }
            (stopped, answers)
        });
        let case = format!("TLS {tls}, {path}, {}", answer.is_some());
        let (mut served, mut refused) = (Vec::new(), Vec::new());
        for frame in http2_frames(&read) {
            match frame.kind {
                0 if !frame.payload.is_empty() => served.push(frame.stream),
                RESET => {
                    assert_eq!(frame.payload, REFUSED, "{case}");
                    refused.push(frame.stream);
                }
                _ => {}
            }
        }
        // Every one up to some moment, and none after it.
        let outcomes = served.iter().chain(&refused).copied();
        let streams = (1..=u8::MAX).step_by(2);
        assert!(
            outcomes.eq(streams.take(served.len() + refused.len())),
            "{case}: served {served:?}, refused {refused:?}"
        );
        assert!(served.len() > 1, "{case}: served {served:?}");
        assert!(!refused.is_empty(), "{case}: served {served:?}");
        let answers = answer_to("/work/100") + &answer_to(path).repeat(served.len() - 1);
        assert_eq!(http2_bodies(&read), answers, "{case}");

        let (total, seen) = server.join();
        // No turn began for the others.
        assert_eq!(total.completed_in_grace, served.len(), "{case}: {total:?}");
        assert_eq!(total.within_grace, [true], "{case}: {total:?}");
        assert_eq!(*seen.ends.lock().unwrap(), [ConnectionEnd::Shutdown]);
        let took = total.finished_at.unwrap() - stopped;
        let last = asked[served.len() - 1];
        assert!(took > last + LINGER, "{case}: {last:?}, {took:?}");
        assert!(
            took < 2 * LINGER + Duration::from_secs(5),
            "{case}: {took:?}"
        );
    });
}

/// A client that breaks the protocol after the stop: the connection fails
/// with an upload still being discarded, and nothing more can be written on
/// it. Nobody is owed the rest, so the drain does not wait for it.
#[test]
fn a_connection_that_fails_after_the_stop_does_not_hold_the_drain() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    side_by_side([false, true], |tls| {
        let shutdown = with_grace(Duration::from_secs(12));
        let server = Server::start(&shutdown, 1, (Proto::Http2, tls));
        let (stopped, answers) = local(async {
            let (mut read, mut write) = tokio::io::split(server.dial.wire().await);
            let mut opening = http2_get("/work/100");
            // The server's SETTINGS hold once they are acknowledged: a
            // window with room for the upload below.
            opening.extend(http2_frame(4, 1, 0, &[]));
            write.write_all(&opening).await.unwrap();
            write.flush().await.unwrap();
            server.waiting(1).await;
            let stopped = Instant::now();
            shutdown.stop();
            tokio::time::sleep(Duration::from_millis(300)).await;
            // Answered before its body is read, which is more than one turn
            // of the connection takes. The PING is a byte short.
            let mut broken = http2_post(3, "/now", 80 * 1024);
            broken.extend(http2_frame(6, 0, 0, b"7 bytes"));
            write.write_all(&broken).await.unwrap();
            write.flush().await.unwrap();
            let mut answers = Vec::new();
            // The end of the server's side. This one stays open, and silent.
            let _ = read.read_to_end(&mut answers).await;
            eventually("the connection has ended", || {
                !server.seen.ends.lock().unwrap().is_empty()
            })
            .await;
            (stopped, answers)
        });
        let (total, seen) = server.join();
        // The answer in flight came whole, and then the connection failed.
        let body = http2_bodies(&answers);
        assert!(
            body.starts_with(&answer_to("/work/100")),
            "TLS {tls}: {body}"
        );
        let frames = http2_frames(&answers);
        let goodbye = frames.iter().rfind(|frame| frame.kind == 7);
        let reason = goodbye.map(|frame| &frame.payload[4..8]);
        assert_eq!(reason, Some(&[0, 0, 0, 1][..]), "TLS {tls}: PROTOCOL_ERROR");

        let ends = seen.ends.lock().unwrap();
        assert_eq!(total.within_grace, [true], "TLS {tls}: {total:?}, {ends:?}");
        let took = total.finished_at.unwrap() - stopped;
        assert!(
            took < LINGER + Duration::from_secs(5),
            "TLS {tls}: {took:?}"
        );
    });
}

/// Frames that ask for no stream, sent without a pause from the goodbye on
/// for as long as the connection lasts. The server cannot keep up with them,
/// and still finds the time for the turn in flight, for its answer and for
/// the end of the connection.
#[test]
fn a_client_that_never_stops_sending_does_not_hold_the_drain() {
    use tokio::io::{AsyncWriteExt, BufReader};
    const DATA: u8 = 0;
    const PING: u8 = 6;
    let path = "/work/100";
    let window = http2_frame(8, 0, 0, &[0, 0, 0, 1]);
    let cases = [
        ("SETTINGS", http2_frame(4, 0, 0, &[]), false),
        ("PING", http2_frame(PING, 0, 0, b"are you?"), false),
        ("PRIORITY", http2_frame(2, 0, 3, &[0; 5]), false),
        ("WINDOW_UPDATE", window.clone(), false),
        // Once it has acknowledged the goodbye, what it sends is discarded.
        ("WINDOW_UPDATE", window, true),
    ];
    for (kind, frame, acknowledges) in cases {
        side_by_side([false, true], |tls| {
            let shutdown = with_grace(Duration::from_secs(10));
            let server = Server::start(&shutdown, 1, (Proto::Http2, tls));
            let (stopped, body) = local(async {
                let (read, mut write) = tokio::io::split(server.dial.wire().await);
                let mut read = BufReader::new(read);
                write.write_all(&http2_get(path)).await.unwrap();
                write.flush().await.unwrap();
                server.waiting(1).await;
                let stopped = Instant::now();
                shutdown.stop();
                let goodbye = loop {
                    if let (PING, payload) = http2_next(&mut read).await.unwrap() {
                        break payload;
                    }
                };
                if acknowledges {
                    let answer = http2_frame(PING, 1, 0, &goodbye);
                    write.write_all(&answer).await.unwrap();
                }
                let many = frame.repeat(1000);
                let sending = async { while write.write_all(&many).await.is_ok() {} };
                let reading = async {
                    let mut body = Vec::new();
                    while let Ok((kind, payload)) = http2_next(&mut read).await {
                        if kind == DATA {
                            body.extend(payload);
                        }
                    }
                    String::from_utf8(body).unwrap()
                };
                let (body, ()) = tokio::join!(reading, sending);
                (stopped, body)
            });
            let (total, seen) = server.join();
            let case = format!("{kind}, TLS {tls}, acknowledges: {acknowledges}");
            assert_eq!(total.within_grace, [true], "{case}: {total:?}");
            assert_eq!(body, answer_to(path), "{case}");
            assert_eq!(
                *seen.ends.lock().unwrap(),
                [ConnectionEnd::Shutdown],
                "{case}"
            );
            let took = total.finished_at.unwrap() - stopped;
            assert!(took < LINGER + Duration::from_secs(5), "{case}: {took:?}");
        });
    }
}

/// Nothing is in flight when the server stops, but its client is still
/// reading an earlier answer and asks once more: that answer is waited for
/// like one in flight, though the client takes longer to read it than
/// [`LINGER`].
#[test]
fn a_slow_http2_client_gets_the_answer_to_a_request_sent_just_after_the_stop() {
    side_by_side([false, true], |tls| {
        let shutdown = with_grace(Duration::from_secs(60));
        let server = Server::start(&shutdown, 1, (Proto::Http2, tls));
        let ended = |n| {
            let sent = &server.seen.sent;
            move || sent.lock().unwrap().len() == n
        };
        let (stopped, read) = local(async {
            let client = server.dial.connect_slow(20 * 1024, WIDE, None).await;
            let earlier = send_apart(&client, "/bulk").await;
            eventually("the earlier turn has ended", ended(1)).await;
            // All of it leaves the server, so that nobody is owed any.
            tokio::time::sleep(Duration::from_millis(200)).await;
            let stopped = Instant::now();
            shutdown.stop();
            tokio::time::sleep(LINGER / 4).await;
            let late = send_apart(&client, "/bulk").await;
            let requests = vec![("/bulk", earlier), ("/bulk", late)];
            assert_eq!(whole(requests).await, 2, "whole responses, TLS {tls}");
            client.closed().await;
            (stopped, stopped.elapsed())
        });
        assert!(read > 2 * LINGER, "not slow enough to tell: {read:?}");
        let (total, seen) = server.join();
        assert_eq!(total.completed_in_grace, 1, "{total:?}");
        // The connection was there until its client had read everything.
        let took = total.finished_at.unwrap() - stopped;
        assert!(took + LINGER / 2 > read, "TLS {tls}: {took:?} of {read:?}");
        assert_eq!(*seen.ends.lock().unwrap(), [ConnectionEnd::Shutdown]);
    });
}

/// A connection waits for the acknowledgement of its goodbye with nothing
/// left to write when another request comes: it is served like the first,
/// though its turn takes longer than the connection would have waited.
#[test]
fn a_request_that_comes_while_an_http2_connection_closes_is_served() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    side_by_side([false, true], |tls| {
        let shutdown = with_grace(Duration::from_secs(60));
        let server = Server::start(&shutdown, 1, (Proto::Http2, tls));
        let work = LINGER.as_millis() + 500;
        let late = http2_request(3, &format!("/work/{work}"));
        local(async {
            let mut wire = server.dial.wire().await;
            wire.write_all(&http2_get("/work/0")).await.unwrap();
            wire.flush().await.unwrap();
            server.waiting(1).await;
            shutdown.stop();
            tokio::time::sleep(LINGER / 4).await;
            wire.write_all(&late).await.unwrap();
            wire.flush().await.unwrap();
            let mut read = Vec::new();
            // The end is not a clean one: nobody answered the goodbye.
            let _ = wire.read_to_end(&mut read).await;
            let answers = http2_bodies(&read);
            assert_eq!(answers, format!("done 0done {work}"), "TLS {tls}");
        });
        let (total, seen) = server.join();
        assert_eq!(total.completed_in_grace, 2, "{total:?}");
        assert_eq!(total.within_grace, [true], "{total:?}");
        assert_eq!(*seen.ends.lock().unwrap(), [ConnectionEnd::Shutdown]);
    });
}

/// A request sent right behind the TLS handshake while the worker was busy:
/// when it hears of the stop, the server has not finished the handshake.
#[test]
fn a_request_behind_an_unfinished_tls_handshake_is_served_at_the_stop() {
    for proto in [Proto::Http1, Proto::Http2] {
        let shutdown = with_grace(Duration::from_secs(60));
        let server = Server::start(&shutdown, 1, (proto, true));
        local(async {
            let mut blocking = server.dial.connect().await;
            let (valve, request) = server.dial.behind_the_handshake("/now").await;
            // The server answers the ClientHello.
            tokio::time::sleep(Duration::from_millis(300)).await;
            let blocked = blocking.send("/block", &[]).await;
            eventually("the worker is busy", || {
                server.seen.gate.blocked.load(SeqCst) == 1
            })
            .await;
            // The client finishes its side and asks; none of it is read
            // before the worker has been told to stop.
            valve.open();
            tokio::time::sleep(Duration::from_millis(300)).await;
            shutdown.stop();
            server.seen.gate.open();
            assert_eq!(blocked.ending().await.answer().body, "unblocked");
            assert_eq!(request.await.unwrap().answer().body, "now", "{proto:?}");
        });
        let (total, _) = server.join();
        assert_eq!(total.within_grace, [true], "{proto:?}: {total:?}");
        assert_eq!((total.cancelled, total.abandoned), (0, 0), "{proto:?}");
    }
}
