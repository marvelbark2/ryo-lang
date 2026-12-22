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
    BodyStream, ChunkStream, ConnectionInfo, Events, Handler, HeaderList, Refusal, Request,
    Response, ResponseBody, Scheme, Status, StreamError,
};
use ryo_http::limits::ConnectionEnd;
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

/// How many messages [`say`] sends.
fn said(unread: usize) -> usize {
    unread.div_ceil(frame(BIN, &[0; 1000]).len())
}

/// Sends `unread` bytes of messages: no more than the kernel holds of them
/// for a server that has stopped reading.
async fn say(io: &mut (impl AsyncWrite + Unpin), unread: usize) {
    let message = frame(BIN, &[0; 1000]);
    for _ in 0..said(unread) {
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
fn over_http2_the_reset_of_a_socket_nobody_reads_is_seen_at_once() {
    // The reading has stopped for a slow handler, and nothing is written:
    // the driver asks for the stream's state all the same.
    run(async {
        let result = Rc::new(RefCell::new(None));
        let go = Rc::new(Cell::new(false));
        let route = stalled(&result, &go);
        let server = serve(Proto::H2, &route).await;
        let mut c = connected(server.addr, 2 * UNREAD_MAX).await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!route.exchanges.borrow()[0].is_closed());
        let left = Instant::now();
        c.send.send_reset(h2::Reason::CANCEL);
        until("the exchange to be closed", || {
            route.exchanges.borrow()[0].is_closed()
        })
        .await;
        assert!(left.elapsed() < BEFORE_A_PING);
        assert!(result.borrow().is_none(), "with the handler still at work");
        go.set(true);
        route.ended(1).await;
    });
}

/// The site of a route that also has a page.
struct WithAPage(Site);

impl Handler for WithAPage {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        if request.upgrade.is_some() {
            return self.0.serve(request).await;
        }
        Response::full(Status::OK, HeaderList::new(), Bytes::from_static(b"page")).ok()
    }

    async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
        self.0.refuse(refusal).await
    }
}

#[test]
fn over_http2_each_reset_is_seen_by_its_own_socket_and_no_other() {
    // Five sockets of one connection. The handlers of all but the last take
    // nothing, and that of the fourth also waits for its client to make room
    // for a message; the last one's echoes.
    run(async {
        let go = Rc::new(Cell::new(false));
        let opened = Rc::new(Cell::new(0));
        let route = {
            let (go, opened) = (go.clone(), opened.clone());
            Route::new(Config::new(1 << 20), move |socket| {
                let go = go.clone();
                let n = opened.replace(opened.get() + 1);
                async move {
                    if n == 3 {
                        socket.send(text(&"m".repeat(200_000))).unwrap();
                    }
                    while n < 4 && !go.get() {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    while let Some(message) = socket.message().await {
                        let _ = socket.send(message);
                    }
                }
            })
        };
        let site = Rc::new(WithAPage(Site(route.clone())));
        let server = Server::start(Proto::H2, site, limits(|_| {})).await;
        // Room for the fourth's message on its own stream alone, so that it
        // is in nobody else's way.
        let client = TcpStream::connect(server.addr).await.unwrap();
        let client = H2Client::with_window(client, 16 * 1024).await;
        let mut sockets = Vec::new();
        for n in 0..5 {
            let mut c = client.upgrade().await;
            until("the socket", || opened.get() == n + 1).await;
            if n < 4 {
                say(&mut c, 2 * UNREAD_MAX).await;
            }
            sockets.push(c);
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        let closed = || -> Vec<usize> {
            let exchanges = route.exchanges.borrow();
            (0..5).filter(|&n| exchanges[n].is_closed()).collect()
        };
        assert_eq!(closed(), []);
        let mut left = Vec::new();
        for n in [1, 3, 0] {
            sockets[n].send.send_reset(h2::Reason::CANCEL);
            left.push(n);
            left.sort();
            let since = Instant::now();
            until("its exchange to be closed", || closed() == left).await;
            assert!(since.elapsed() < BEFORE_A_PING);
            // The connection goes on with everything else.
            assert_eq!(client.get().await, 200);
            sockets[4].write_all(&frame(TEXT, b"hello")).await.unwrap();
            let (frames, _) = read_n(&mut sockets[4], 1).await;
            assert_eq!(frames, [Frame::new(TEXT, "hello")]);
            assert_eq!(closed(), left);
        }
        // The one that stays has lost nothing.
        go.set(true);
        let (frames, _) = read_n(&mut sockets[2], said(2 * UNREAD_MAX)).await;
        assert!(
            frames
                .iter()
                .all(|f| f.op == BIN && f.payload.len() == 1000)
        );
        assert_eq!(closed(), left);
    });
}

#[test]
fn over_http2_what_came_before_a_reset_is_still_the_handlers() {
    // The client says goodbye and resets the stream at once. The handler is
    // told that it left, and takes what it said when it comes to it.
    run(async {
        let go = Rc::new(Cell::new(false));
        let taken = Rc::new(Cell::new(0));
        let route = {
            let (go, taken) = (go.clone(), taken.clone());
            Route::new(Config::new(1 << 20), move |socket| {
                let (go, taken) = (go.clone(), taken.clone());
                async move {
                    while !go.get() {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                    while socket.message().await.is_some() {
                        taken.set(taken.get() + 1);
                    }
                }
            })
        };
        let server = serve(Proto::H2, &route).await;
        let mut c = connected(server.addr, 2 * UNREAD_MAX).await;
        c.write_all(&frame(CLOSE, &1001u16.to_be_bytes()))
            .await
            .unwrap();
        tokio::time::sleep(Duration::from_millis(50)).await;
        c.send.send_reset(h2::Reason::NO_ERROR);
        until("the exchange to be closed", || {
            route.exchanges.borrow()[0].is_closed()
        })
        .await;
        go.set(true);
        let finished = route.ended(1).await;
        assert_eq!(taken.get(), said(2 * UNREAD_MAX));
        assert_eq!(
            (finished.end.cause(), finished.end.code()),
            (EndCause::Client, 1001)
        );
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

/// Accepts an upgrade, and notes how it went to write a large chunk.
struct Writes(Rc<RefCell<Option<std::io::Result<()>>>>);

impl Handler for Writes {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let (response, upgraded) = request.upgrade?.accept(HeaderList::new());
        let result = self.0.clone();
        tokio::task::spawn_local(async move {
            let mut io = upgraded.await.unwrap();
            let written = io.send(Bytes::from(vec![0; 200_000])).await;
            *result.borrow_mut() = Some(written);
        });
        Some(response)
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

#[test]
fn over_http2_a_stream_that_waits_for_room_hears_of_the_end_of_its_connection() {
    // The driver's future is dropped, as it is when the process gives up on
    // its connections: whoever waits on a stream of it is still woken.
    run(async {
        let result = Rc::new(RefCell::new(None));
        let (theirs, ours) = tokio::net::UnixStream::pair().unwrap();
        let handler = Writes(result.clone());
        let serving = tokio::task::spawn_local(async move {
            let nowhere = SocketAddr::from(([127, 0, 0, 1], 1));
            let info = ConnectionInfo::new(1, nowhere, nowhere, Scheme::Http);
            let config = limits(|_| {});
            ryo_http::h2::serve(ours, &info, &config, &handler, std::future::pending()).await
        });
        let client = H2Client::over(theirs).await;
        let _socket = client.upgrade().await;
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(result.borrow().is_none(), "the client's window is full");
        serving.abort();
        until("the writer to be told", || result.borrow().is_some()).await;
        assert!(result.borrow().as_ref().unwrap().is_err());
    });
}

#[test]
fn over_http2_a_reset_is_seen_after_the_writer_has_waited_for_room() {
    // The writer and the exchange hear of the stream by one waker of the h2
    // crate's. The writer has waited by it, and is done; nobody reads.
    run(async {
        let go = Rc::new(Cell::new(false));
        let route = {
            let go = go.clone();
            Route::new(Config::new(1 << 20), move |socket| {
                let go = go.clone();
                async move {
                    socket.send(binary(vec![7; 200_000])).unwrap();
                    while !go.get() {
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                }
            })
        };
        let server = serve(Proto::H2, &route).await;
        let mut c = connected(server.addr, 2 * UNREAD_MAX).await;
        let mut taken = 0;
        while taken < 200_000 {
            let (frames, _) = read_n(&mut c, 1).await;
            taken += frames.iter().map(|f| f.payload.len()).sum::<usize>();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert!(!route.exchanges.borrow()[0].is_closed());
        let left = Instant::now();
        c.send.send_reset(h2::Reason::CANCEL);
        until("the exchange to be closed", || {
            route.exchanges.borrow()[0].is_closed()
        })
        .await;
        assert!(left.elapsed() < BEFORE_A_PING);
        go.set(true);
        route.ended(1).await;
    });
}

/// Turns that take their time to unwind.
#[derive(Default)]
struct Unwinding {
    begun: Cell<usize>,
    now: Cell<usize>,
    /// The most there were at once.
    most: Cell<usize>,
    /// They come to their end.
    go: Cell<bool>,
}

impl Unwinding {
    /// A route whose turns wait for their client to leave, and are done with
    /// that when they are let go.
    fn route(self: &Rc<Unwinding>) -> Rc<Route> {
        let turns = self.clone();
        Route::new(Config::new(1 << 20), move |socket| {
            let turns = turns.clone();
            async move {
                turns.begun.set(turns.begun.get() + 1);
                turns.now.set(turns.now.get() + 1);
                turns.most.set(turns.most.get().max(turns.now.get()));
                socket.events().closed().await;
                while !turns.go.get() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                turns.now.set(turns.now.get() - 1);
            }
        })
    }
}

#[test]
fn over_http2_a_client_cannot_leave_turns_behind_without_end() {
    // It opens a socket and leaves it, over and over, while no turn has come
    // to its end. The stream's place is free again each time.
    const STREAMS: usize = 5;
    run(async {
        for resets in [true, false] {
            let turns = Rc::new(Unwinding::default());
            let site = Rc::new(Site(turns.route()));
            let limits = limits(|l| l.streams = STREAMS as u32);
            let server = Server::start(Proto::H2, site, limits).await;
            let client = H2Client::connect(server.addr).await;
            let mut left = 0;
            while let Ok(mut c) = client.try_upgrade().await {
                assert!(left < 10 * STREAMS, "{resets}: {left} turns left behind");
                left += 1;
                if resets {
                    c.send.send_reset(h2::Reason::CANCEL);
                } else {
                    // In good order.
                    c.write_all(&close_frame(1000, "")).await.unwrap();
                    let (frames, _) = read_to_close(&mut c).await;
                    assert_eq!(frames, [Frame::close(1000, "")]);
                    c.shutdown().await.unwrap();
                }
            }
            let why = client.closed().await;
            assert_eq!(why, Some(h2::Reason::ENHANCE_YOUR_CALM), "{resets}");
            // As many as may be open, and as many again that were left.
            assert!(left >= 2 * STREAMS, "{resets}: after {left}");
            assert!(turns.most.get() <= 2 * STREAMS + 1, "{resets}");
            assert!(server.ends.borrow().is_empty(), "turns are at work");
            turns.go.set(true);
            until("the turns", || turns.now.get() == 0).await;
            until("the connection", || !server.ends.borrow().is_empty()).await;
            assert_eq!(*server.ends.borrow(), [ConnectionEnd::ResetFlood]);
        }
    });
}

#[test]
fn over_http2_twice_as_many_sockets_may_be_held_as_may_be_open_and_no_more() {
    const STREAMS: usize = 5;
    run(async {
        let turns = Rc::new(Unwinding::default());
        let site = Rc::new(WithAPage(Site(turns.route())));
        let limits = limits(|l| l.streams = STREAMS as u32);
        let server = Server::start(Proto::H2, site, limits).await;
        let client = H2Client::connect(server.addr).await;
        for _ in 0..2 {
            let mut page = Vec::new();
            for _ in 0..STREAMS {
                page.push(client.upgrade().await);
            }
            for c in &mut page {
                c.send.send_reset(h2::Reason::CANCEL);
            }
        }
        until("the turns", || turns.now.get() == 2 * STREAMS).await;
        assert_eq!(client.get().await, 200);
        assert!(server.ends.borrow().is_empty());
        // One more, open or not.
        let _one = client.try_upgrade().await;
        let why = client.closed().await;
        assert_eq!(why, Some(h2::Reason::ENHANCE_YOUR_CALM));
        turns.go.set(true);
        until("the connection", || !server.ends.borrow().is_empty()).await;
        assert_eq!(*server.ends.borrow(), [ConnectionEnd::ResetFlood]);
    });
}

#[test]
fn over_http2_every_socket_of_a_page_may_be_left_at_once() {
    // As many as a connection may have open, by a client that goes from one
    // page to the next and opens as many again before the first have
    // unwound.
    const STREAMS: usize = 100;
    run(async {
        let turns = Rc::new(Unwinding::default());
        let site = Rc::new(WithAPage(Site(turns.route())));
        let server = Server::start(Proto::H2, site, limits(|_| {})).await;
        let client = H2Client::connect(server.addr).await;
        for _ in 0..3 {
            turns.go.set(false);
            let mut page = Vec::new();
            for _ in 0..STREAMS {
                page.push(client.upgrade().await);
            }
            until("the turns", || turns.now.get() == STREAMS).await;
            for c in &mut page {
                c.send.send_reset(h2::Reason::CANCEL);
            }
            let mut next = Vec::new();
            for _ in 0..STREAMS - 1 {
                next.push(client.upgrade().await);
            }
            until("the turns", || turns.now.get() == 2 * STREAMS - 1).await;
            assert_eq!(client.get().await, 200);
            turns.go.set(true);
            drop((page, next));
            until("the turns", || turns.now.get() == 0).await;
        }
        assert_eq!(client.get().await, 200);
        assert_eq!(turns.begun.get(), 3 * (2 * STREAMS - 1));
        assert!(server.ends.borrow().is_empty());
    });
}
