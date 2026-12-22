//! A client's departure over the real drivers, whatever its handler is doing
//! (§11.5(1)): waiting on something else, reading the request's body,
//! streaming the response, refusing the request, holding an open socket.
//! `tests/protocols/events.rs` covers a client that closes while `serve`
//! waits and while `refuse` does; here are the other ways of leaving, and
//! the other things a handler may be at.

mod ws_support;

use std::cell::{Cell, RefCell};
use std::net::SocketAddr;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use bytes::Bytes;
use ryo_http::api::{
    BodyStream, ChunkStream, Events, Handler, HeaderList, Refusal, Request, Response, ResponseBody,
    Status, StreamError,
};
use ryo_http::ws::{Config, EndCause, SendError, UNREAD_MAX};
use tokio::io::{AsyncWrite, AsyncWriteExt};
use tokio::net::TcpStream;
use ws_support::net::*;
use ws_support::*;

/// What the handler is at when its client leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Work {
    /// Waiting on something that is not its exchange.
    Elsewhere,
    /// Waiting for more of the request's body.
    Body,
    /// Answered, its response's stream waiting for its next chunk.
    Stream,
    /// Waiting in `refuse`.
    Refuse,
}

/// How a client leaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leaving {
    /// Closes its connection in good order.
    Closes,
    /// Its connection is reset.
    Reset,
    /// Resets the exchange's stream and keeps the connection (HTTP/2).
    ResetsStream,
}

/// A handler at some work, and what became of it.
struct Busy {
    work: Work,
    /// It has got as far as `work` says.
    busy: Rc<Cell<bool>>,
    /// Its exchange's events closed, as a task of their own saw it.
    told: Rc<Cell<bool>>,
    /// The body's reader was told of a failure.
    body_failed: Cell<bool>,
    /// The response's stream was dropped.
    stream_dropped: Rc<Cell<bool>>,
}

impl Busy {
    fn new(work: Work) -> Rc<Busy> {
        Rc::new(Busy {
            work,
            busy: Rc::default(),
            told: Rc::default(),
            body_failed: Cell::new(false),
            stream_dropped: Rc::default(),
        })
    }

    /// What the web runtime will do for a turn: something waits on the
    /// events while the turn is at its work.
    fn watch(&self, events: Events) {
        let told = self.told.clone();
        tokio::task::spawn_local(async move {
            events.closed().await;
            told.set(true);
        });
    }
}

/// One chunk, and then nothing more.
struct Waiting {
    begun: bool,
    busy: Rc<Cell<bool>>,
    dropped: Rc<Cell<bool>>,
}

impl ChunkStream for Waiting {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        if self.begun {
            self.busy.set(true);
            return Poll::Pending;
        }
        self.begun = true;
        Poll::Ready(Some(Ok(Bytes::from_static(b"first"))))
    }
}

impl Drop for Waiting {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

impl Handler for Busy {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let mut body = request.body;
        self.watch(request.events);
        match self.work {
            Work::Elsewhere => {
                self.busy.set(true);
                while !self.told.get() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                None
            }
            Work::Body => {
                while let Some(chunk) = body.chunk().await {
                    if chunk.is_err() {
                        self.body_failed.set(true);
                        return None;
                    }
                    self.busy.set(true);
                }
                panic!("the body did not end");
            }
            Work::Stream => {
                let stream = BodyStream::new(Waiting {
                    begun: false,
                    busy: self.busy.clone(),
                    dropped: self.stream_dropped.clone(),
                });
                Response::new(Status::OK, HeaderList::new(), ResponseBody::Stream(stream)).ok()
            }
            Work::Refuse => panic!("not refused"),
        }
    }

    async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
        self.watch(refusal.events.clone());
        self.busy.set(true);
        std::future::pending().await
    }
}

/// Sends the request that brings a handler to `work`, waits until it is
/// there, and leaves.
async fn request_and_leave(server: &Server, busy: &Busy, leaving: Leaving) {
    let malformed = busy.work == Work::Refuse;
    match server.proto {
        Proto::H1 => {
            let mut c = TcpStream::connect(server.addr).await.unwrap();
            let request: &[u8] = match busy.work {
                Work::Refuse => b"GET / HTTP/1.1\r\n\r\n",
                Work::Body => b"POST / HTTP/1.1\r\nhost: a\r\ncontent-length: 100\r\n\r\npart",
                _ => b"GET / HTTP/1.1\r\nhost: a\r\n\r\n",
            };
            c.write_all(request).await.unwrap();
            until("the handler", || busy.busy.get()).await;
            assert!(!busy.told.get());
            if leaving == Leaving::Reset {
                c.set_zero_linger().unwrap();
            }
        }
        Proto::H2 => {
            let c = TcpStream::connect(server.addr).await.unwrap();
            if leaving == Leaving::Reset {
                c.set_zero_linger().unwrap();
            }
            let (send, connection) = h2::client::handshake(c).await.unwrap();
            let connection = tokio::task::spawn_local(async move {
                let _ = connection.await;
            });
            let mut send = send.ready().await.unwrap();
            let mut request = http::Request::get("http://a/");
            if malformed {
                request = request.header("host", "other");
            }
            let ends = busy.work != Work::Body;
            let (response, mut body) = send.send_request(request.body(()).unwrap(), ends).unwrap();
            if !ends {
                body.send_data(Bytes::from_static(b"part"), false).unwrap();
            }
            until("the handler", || busy.busy.get()).await;
            assert!(!busy.told.get());
            match leaving {
                Leaving::ResetsStream => {
                    body.send_reset(h2::Reason::CANCEL);
                    until("the handler to be told", || busy.told.get()).await;
                    assert!(!connection.is_finished());
                }
                _ => {
                    connection.abort();
                    let _ = connection.await;
                }
            }
            drop((response, body, send));
        }
    }
}

#[test]
fn a_departure_is_seen_whatever_the_handler_is_at() {
    run(async {
        for proto in BOTH {
            for work in [Work::Elsewhere, Work::Body, Work::Stream, Work::Refuse] {
                for leaving in [Leaving::Closes, Leaving::Reset, Leaving::ResetsStream] {
                    if proto == Proto::H1 && leaving == Leaving::ResetsStream {
                        continue;
                    }
                    let what = format!("{proto:?}, {work:?}, {leaving:?}");
                    let busy = Busy::new(work);
                    let server = Server::start(proto, busy.clone(), limits(|_| {})).await;
                    request_and_leave(&server, &busy, leaving).await;
                    until(&what, || busy.told.get()).await;
                    match work {
                        Work::Body => until(&what, || busy.body_failed.get()).await,
                        Work::Stream => until(&what, || busy.stream_dropped.get()).await,
                        Work::Elsewhere | Work::Refuse => {}
                    }
                }
            }
        }
    });
}

// ---------------------------------------------------------------------------
// Open sockets

/// Seen sooner than this, a departure was seen without a ping's help, which
/// goes out after 30 seconds; and a loaded machine has time enough.
const BEFORE_A_PING: Duration = Duration::from_secs(15);

/// Opens a socket whose handler does not come back for its messages, leaves
/// as `leaving` says, and gives how long it took the handler to be told.
async fn leave_a_socket(proto: Proto, leaving: Leaving, words: &[u8]) -> (Duration, Rc<Route>) {
    let told = Rc::new(Cell::new(None));
    let working = Rc::new(Cell::new(false));
    let route = {
        let (told, working) = (told.clone(), working.clone());
        Route::new(Config::new(1 << 20), move |socket| {
            let (told, working) = (told.clone(), working.clone());
            async move {
                let events = socket.events();
                working.set(true);
                // A statement that would take an hour.
                tokio::select! {
                    () = tokio::time::sleep(secs(3600)) => panic!("not told"),
                    () = events.closed() => told.set(Some(Instant::now())),
                }
                while socket.message().await.is_some() {}
            }
        })
    };
    let server = serve(proto, &route).await;
    let left = match proto {
        Proto::H1 => {
            let mut c = upgrade_h1(server.addr).await;
            c.write_all(words).await.unwrap();
            until("the handler", || working.get()).await;
            if leaving == Leaving::Reset {
                c.set_zero_linger().unwrap();
            }
            Instant::now()
        }
        Proto::H2 => {
            let mut c = upgrade_h2(server.addr).await;
            c.write_all(words).await.unwrap();
            until("the handler", || working.get()).await;
            if leaving == Leaving::ResetsStream {
                c.send.send_reset(h2::Reason::CANCEL);
                let left = Instant::now();
                until("the handler to be told", || told.get().is_some()).await;
                left
            } else {
                c.connection.abort();
                Instant::now()
            }
        }
    };
    until("the handler to be told", || told.get().is_some()).await;
    route.ended(1).await;
    let told: Instant = told.get().unwrap();
    (told.saturating_duration_since(left), route)
}

#[test]
fn a_departure_is_seen_by_the_handler_of_an_open_socket() {
    run(async {
        for (proto, leaving) in [
            (Proto::H1, Leaving::Closes),
            (Proto::H1, Leaving::Reset),
            (Proto::H2, Leaving::Closes),
            (Proto::H2, Leaving::ResetsStream),
        ] {
            let (took, route) = leave_a_socket(proto, leaving, b"").await;
            assert!(took < BEFORE_A_PING, "{proto:?}, {leaving:?}: {took:?}");
            let finished = route.finished.borrow()[0].clone();
            assert_eq!(
                (finished.end.cause(), finished.end.code()),
                (EndCause::Lost, 1006),
                "{proto:?}, {leaving:?}"
            );
            assert!(route.exchanges.borrow()[0].is_closed());
        }
    });
}

#[test]
fn a_departure_behind_unread_messages_is_seen_too() {
    // They fit in what the connection reads for its handler.
    run(async {
        for proto in BOTH {
            let words = frame(TEXT, b"never read by a busy handler").repeat(500);
            let (took, _) = leave_a_socket(proto, Leaving::Closes, &words).await;
            assert!(took < BEFORE_A_PING, "{proto:?}: {took:?}");
        }
    });
}

/// A route whose handler takes nothing until it is let go, then sends.
fn stalled(result: &Rc<RefCell<Option<Result<(), SendError>>>>, go: &Rc<Cell<bool>>) -> Rc<Route> {
    let (result, go) = (result.clone(), go.clone());
    Route::new(Config::new(1 << 20), move |socket| {
        let (result, go) = (result.clone(), go.clone());
        async move {
            while !go.get() {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            let sent = socket.send(text("anybody there?"));
            *result.borrow_mut() = Some(sent);
            socket.events().closed().await;
        }
    })
}

/// Sends `unread` bytes of messages: no more than the kernel holds of them
/// for a server that has stopped reading.
async fn say(io: &mut (impl AsyncWrite + Unpin), unread: usize) {
    let message = frame(BIN, &[0; 1000]);
    for _ in 0..unread.div_ceil(message.len()) {
        within("room for a message", io.write_all(&message))
            .await
            .unwrap();
    }
}

async fn connected(addr: SocketAddr, unread: usize) -> H2Stream {
    let mut c = upgrade_h2(addr).await;
    say(&mut c, unread).await;
    c
}

#[test]
fn a_departure_behind_more_than_is_read_is_seen_by_the_next_pings() {
    // The handler has more than enough to do and does not come back for it,
    // so that nobody reads as far as the client's end. The pings go on.
    run(async {
        for (proto, leaving) in [
            (Proto::H1, Leaving::Closes),
            (Proto::H1, Leaving::Reset),
            (Proto::H2, Leaving::Closes),
            (Proto::H2, Leaving::ResetsStream),
        ] {
            let mut config = Config::new(1 << 20);
            config.ping_after = Duration::from_millis(100);
            let opened = Rc::new(RefCell::new(None));
            let route = {
                let opened = opened.clone();
                Route::new(config, move |socket| {
                    let opened = opened.clone();
                    async move {
                        let events = socket.events();
                        *opened.borrow_mut() = Some(socket);
                        events.closed().await;
                        opened.take();
                    }
                })
            };
            let what = format!("the handler to be told: {proto:?}, {leaving:?}");
            let server = serve(proto, &route).await;
            match proto {
                Proto::H1 => {
                    let mut c = upgrade_h1(server.addr).await;
                    say(&mut c, 3 * UNREAD_MAX).await;
                    // It is there and waits: that alone is no reason to let
                    // it go, however long it lasts.
                    let (frames, _) = read_n(&mut c, 5).await;
                    assert!(frames.iter().all(|f| *f == Frame::new(PING, "")));
                    if leaving == Leaving::Reset {
                        c.set_zero_linger().unwrap();
                    }
                }
                Proto::H2 => {
                    let mut c = connected(server.addr, 2 * UNREAD_MAX).await;
                    let (frames, _) = read_n(&mut c, 5).await;
                    assert!(frames.iter().all(|f| *f == Frame::new(PING, "")));
                    if leaving == Leaving::ResetsStream {
                        c.send.send_reset(h2::Reason::CANCEL);
                    } else {
                        c.connection.abort();
                    }
                    until(&what, || opened.borrow().is_none()).await;
                }
            }
            until(&what, || opened.borrow().is_none()).await;
            let finished = route.ended(1).await;
            assert!(!finished.clean, "{proto:?}, {leaving:?}");
        }
    });
}

#[test]
fn over_http2_the_reset_of_a_socket_nobody_reads_is_seen_by_the_next_write() {
    // The known exception (module `disconnect`): with the reading stopped
    // for a slow handler, nothing asks the stream whether it was reset, until
    // something is sent: here by the handler, else by the next ping.
    run(async {
        let result = Rc::new(RefCell::new(None));
        let go = Rc::new(Cell::new(false));
        let route = stalled(&result, &go);
        let server = serve(Proto::H2, &route).await;
        let mut c = connected(server.addr, 2 * UNREAD_MAX).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        c.send.send_reset(h2::Reason::CANCEL);
        tokio::time::sleep(Duration::from_millis(50)).await;
        go.set(true);
        until("the send", || result.borrow().is_some()).await;
        until("the exchange to be closed", || {
            route.exchanges.borrow()[0].is_closed()
        })
        .await;
    });
}

#[test]
fn over_http2_the_loss_of_the_connection_is_seen_though_nobody_reads() {
    run(async {
        let result = Rc::new(RefCell::new(None));
        let go = Rc::new(Cell::new(false));
        let route = stalled(&result, &go);
        let server = serve(Proto::H2, &route).await;
        let c = connected(server.addr, 2 * UNREAD_MAX).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!route.exchanges.borrow()[0].is_closed());
        c.connection.abort();
        until("the exchange to be closed", || {
            route.exchanges.borrow()[0].is_closed()
        })
        .await;
        assert!(result.borrow().is_none(), "with the handler still at work");
        go.set(true);
    });
}
