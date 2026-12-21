//! What a WebSocket connection holds, in heap bytes: idle, on real sockets,
//! and in the worst cases a client can bring about, on a transport made of
//! memory. Shared by the test `ws_idle_memory` and the bench `ws_idle`.
//!
//! The method is that of `tests/idle_memory/measure.rs`: a counting
//! allocator notes what the threads that ask for it take and give back.
//!
//! [`idle`]: the server runs on a thread of its own, which is counted. A
//! first connection warms up what is made once per worker. Then `n` clients
//! open a socket each, whose handler waits for a message; when the server is
//! idle again, what it holds more is divided by `n`: the driver's future and
//! buffers, the socket's registration, the task of the handler and the
//! connection, their state and timer. Then every client has 64 KiB of small
//! messages echoed, and the same is measured again.
//!
//! [`alone`]: the same without a driver, for what is the socket's own.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use bytes::Bytes;
use ryo_http::api::{
    ConnectionInfo, Handler, HeaderList, Refusal, Request, Response, Scheme, Signals, Status,
    Upgraded, UpgradedIo,
};
use ryo_http::limits::ConnectionConfig;
use ryo_http::ws::{self, Config, Socket};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// The global allocator of a measurement: `System`, and a [`Counter`] beside
/// it for each thread that is counted.
pub struct Counting;

/// The heap bytes one thread holds, and the most it held.
struct Counter {
    held: AtomicIsize,
    peak: AtomicIsize,
}

impl Counter {
    /// A counter for one thread, kept for the life of the process.
    fn leaked() -> &'static Counter {
        Box::leak(Box::new(Counter {
            held: AtomicIsize::new(0),
            peak: AtomicIsize::new(0),
        }))
    }

    fn note(&self, delta: isize) {
        let held = self.held.fetch_add(delta, Ordering::Relaxed) + delta;
        self.peak.fetch_max(held, Ordering::Relaxed);
    }

    fn held(&self) -> isize {
        self.held.load(Ordering::Relaxed)
    }
}

thread_local! {
    static COUNTER: Cell<Option<&'static Counter>> = const { Cell::new(None) };
}

fn note(delta: isize) {
    if let Ok(Some(c)) = COUNTER.try_with(Cell::get) {
        c.note(delta);
    }
}

// SAFETY: every method forwards to `System` with the caller's arguments
// unchanged, so `System`'s guarantees are this allocator's; the counter
// beside it touches no memory the caller owns.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract for `alloc` is passed on unchanged.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            note(layout.size() as isize);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract for `dealloc` is passed on unchanged.
        unsafe { System.dealloc(ptr, layout) };
        note(-(layout.size() as isize));
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract for `realloc` is passed on unchanged.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() {
            note(new_size as isize - layout.size() as isize);
        }
        p
    }
}

/// The protocol of a measurement.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Proto {
    H1,
    H2,
}

const MAX_MESSAGE: usize = 1 << 20;

async fn echo(socket: Socket) {
    while let Some(message) = socket.message().await {
        if socket.send(message).is_err() {
            return;
        }
    }
}

struct Echo;

impl Handler for Echo {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let events = request.events.clone();
        let (response, upgraded) = request.upgrade?.accept(HeaderList::new());
        tokio::task::spawn_local(async move {
            if let Ok(io) = upgraded.await {
                let (socket, connection) = ws::open(io, events, Config::new(MAX_MESSAGE));
                tokio::join!(echo(socket), connection);
            }
        });
        Some(response)
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        Response::full(Status::BAD_REQUEST, HeaderList::new(), Bytes::new()).ok()
    }
}

/// Starts a server on a thread of its own; its address and its counter.
fn server(proto: Proto) -> (SocketAddr, &'static Counter) {
    let counter = Counter::leaked();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        COUNTER.set(Some(counter));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tx.send(addr).unwrap();
            let config = Rc::new(ConnectionConfig::default());
            let mut id = 0;
            loop {
                let (socket, peer) = listener.accept().await.unwrap();
                id += 1;
                let config = config.clone();
                tokio::task::spawn_local(async move {
                    let info = ConnectionInfo::new(id, peer, addr, Scheme::Http);
                    let never = std::future::pending();
                    match proto {
                        Proto::H1 => {
                            ryo_http::h1::serve(socket, &info, &config, &Echo, never).await
                        }
                        Proto::H2 => {
                            ryo_http::h2::serve(socket, &info, &config, &Echo, never).await
                        }
                    };
                });
            }
        });
    });
    (rx.recv().unwrap(), counter)
}

/// A client's text frame of 32 bytes, its mask zero, and the echo of it.
const MASKED: [u8; 38] = message(0x80 | 32, 6);
const PLAIN: [u8; 34] = message(32, 2);

const fn message<const N: usize>(second: u8, at: usize) -> [u8; N] {
    let mut f = [b'm'; N];
    f[0] = 0x81;
    f[1] = second;
    let mut i = 2;
    while i < at {
        f[i] = 0;
        i += 1;
    }
    f
}

/// A client with an open socket.
enum Client {
    H1(TcpStream),
    H2 {
        send: h2::SendStream<Bytes>,
        recv: h2::RecvStream,
        /// Held, never read: with them the connection stays open.
        _connection: (h2::client::SendRequest<Bytes>, tokio::task::JoinHandle<()>),
    },
}

/// The sample key of RFC 6455 §1.3.
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

impl Client {
    async fn open(proto: Proto, addr: SocketAddr) -> Client {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.set_nodelay(true).unwrap();
        match proto {
            Proto::H1 => {
                stream
                    .write_all(
                        format!("GET /ws HTTP/1.1\r\nhost: a\r\nconnection: upgrade\r\nupgrade: websocket\r\n\
                          sec-websocket-version: 13\r\nsec-websocket-key: {KEY}\r\n\r\n").as_bytes(),
                    )
                    .await
                    .unwrap();
                let mut got = Vec::new();
                while !got.ends_with(b"\r\n\r\n") {
                    got.push(stream.read_u8().await.unwrap());
                }
                assert!(got.starts_with(b"HTTP/1.1 101"));
                Client::H1(stream)
            }
            Proto::H2 => {
                let (mut handle, connection) = h2::client::handshake(stream).await.unwrap();
                let connection = tokio::task::spawn_local(async move {
                    let _ = connection.await;
                });
                while !handle.is_extended_connect_protocol_enabled() {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                }
                let mut request = http::Request::builder()
                    .method("CONNECT")
                    .uri(format!("http://{addr}/ws"))
                    .header("sec-websocket-version", "13")
                    .body(())
                    .unwrap();
                request
                    .extensions_mut()
                    .insert(h2::ext::Protocol::from_static("websocket"));
                let (response, send) = handle.send_request(request, false).unwrap();
                let response = response.await.unwrap();
                assert_eq!(response.status(), 200);
                Client::H2 {
                    send,
                    recv: response.into_body(),
                    _connection: (handle, connection),
                }
            }
        }
    }

    /// Sends at least `bytes` of small messages, a few at a time, and reads
    /// their echoes.
    async fn echoes(&mut self, bytes: usize) {
        const AT_ONCE: usize = 10;
        let burst = MASKED.repeat(AT_ONCE);
        for _ in 0..bytes.div_ceil(burst.len()) {
            match self {
                Client::H1(stream) => {
                    stream.write_all(&burst).await.unwrap();
                    let mut back = [0; PLAIN.len() * AT_ONCE];
                    stream.read_exact(&mut back).await.unwrap();
                    assert_eq!(back[..PLAIN.len()], PLAIN);
                }
                Client::H2 { send, recv, .. } => {
                    send.send_data(Bytes::from(burst.clone()), false).unwrap();
                    let mut left = PLAIN.len() * AT_ONCE;
                    while left > 0 {
                        let chunk = recv.data().await.unwrap().unwrap();
                        recv.flow_control().release_capacity(chunk.len()).unwrap();
                        left -= chunk.len();
                    }
                }
            }
        }
    }
}

/// What an idle socket holds on the server, in heap bytes.
#[derive(Clone, Copy, Debug)]
pub struct Idle {
    /// After its handshake.
    pub opened: isize,
    /// After 64 KiB of small messages, once they are all answered.
    pub used: isize,
}

/// What an idle socket holds, averaged over `n`.
pub fn idle(proto: Proto, n: usize) -> Idle {
    let (addr, counter) = server(proto);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async move {
        let mut warm = Client::open(proto, addr).await;
        warm.echoes(1000).await;
        drop(warm);
        // Past the time the server waits for the end of a stream.
        tokio::time::sleep(Duration::from_millis(300)).await;
        let before = counter.held();
        let mut clients = Vec::with_capacity(n);
        for _ in 0..n {
            clients.push(Client::open(proto, addr).await);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let opened = (counter.held() - before) / n as isize;
        for client in &mut clients {
            client.echoes(64 * 1024).await;
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let used = (counter.held() - before) / n as isize;
        Idle { opened, used }
    })
}

// ---------------------------------------------------------------------------
// Without a driver

/// A transport whose input is made as it is read, `chunk` bytes at a time,
/// and whose output goes nowhere.
struct Tap {
    next: Rc<RefCell<VecDeque<Bytes>>>,
    waker: Rc<RefCell<Option<Waker>>>,
}

impl UpgradedIo for Tap {
    fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        if let Some(chunk) = self.next.borrow_mut().pop_front() {
            return Poll::Ready(Some(Ok(chunk)));
        }
        *self.waker.borrow_mut() = Some(cx.waker().clone());
        Poll::Pending
    }

    fn poll_ready(&mut self, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn send(&mut self, _: Bytes) -> io::Result<()> {
        Ok(())
    }

    fn poll_flush(&mut self, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(&mut self, _: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }
}

/// What a socket holds by itself.
#[derive(Clone, Copy, Debug)]
pub struct Alone {
    /// At rest, after what it was fed.
    pub held: isize,
    /// At the most, while it was fed.
    pub peak: isize,
}

/// Feeds `chunk`, `times` over, to a connection with a handler that takes
/// its messages and echoes them, or takes none; what the socket, the
/// connection and what they hold come to. The chunks are the client's, made
/// before.
pub fn alone(chunk: Vec<u8>, times: usize, takes: bool) -> Alone {
    let counter = Counter::leaked();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async move {
        // Held here to the end: it was made before the count began, and must
        // not be freed within it.
        let chunk = Bytes::from(chunk);
        let next = Rc::new(RefCell::new(VecDeque::from(vec![chunk.clone(); times])));
        let waker = Rc::new(RefCell::new(None));
        let tap = Tap {
            next: next.clone(),
            waker,
        };
        // tokio's own memory for the clock and the tasks is there before.
        tokio::time::sleep(Duration::from_millis(1)).await;
        COUNTER.set(Some(counter));
        let (_signals, events) = Signals::new();
        let (socket, connection) = ws::open(Upgraded::new(tap), events, Config::new(MAX_MESSAGE));
        let socket = Rc::new(socket);
        let mut connection = std::pin::pin!(connection);
        let mut handler = std::pin::pin!(async {
            if takes {
                while let Some(message) = socket.message().await {
                    let _ = socket.send(message);
                }
            }
            std::future::pending::<()>().await;
        });
        for _ in 0..4 * times + 100 {
            std::future::poll_fn(|cx| {
                let _ = connection.as_mut().poll(cx);
                let _ = handler.as_mut().poll(cx);
                Poll::Ready(())
            })
            .await;
        }
        COUNTER.set(None);
        assert_eq!(takes, next.borrow().is_empty());
        drop(chunk);
        Alone {
            held: counter.held(),
            peak: counter.peak.load(Ordering::Relaxed),
        }
    })
}
