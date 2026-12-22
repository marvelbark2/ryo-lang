//! What an idle keep-alive connection holds, and what a suspended refusal
//! adds while its client keeps sending, in heap bytes, measured by a
//! counting allocator: shared by the test `idle_memory` and the bench of
//! the same name.
//!
//! The server of a measurement runs on a thread of its own (a
//! current-thread runtime and a local set, as a worker does), and only that
//! thread's allocations and frees are counted, in a counter of its own, so
//! that measurements may run side by side.
//!
//! [`idle`]: a first connection warms up what is made once per
//! worker (timer wheel, `date` cache). Then `n` clients connect, each makes
//! one request and reads the answer, and stays connected; once the server
//! is idle again the bytes it holds, less those it held before, are divided
//! by `n`. That covers everything an idle connection holds on the heap: its
//! task (the driver's future), the socket's registration, the driver's
//! state and buffers, and its timers. Kernel socket buffers are not counted.
//!
//! The same bytes are also split by the size of the block that holds them
//! ([`CLASSES`]), which shows the large fixed buffers apart from the many
//! small blocks of state.
//!
//! [`flooded_refusal`]: one HTTP/1.1 connection sends a head that is refused,
//! the refusal waits for its client to leave, and the client sends on. What
//! is measured is the most the server thread held at once meanwhile, over
//! what it held when the refusal had begun.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::net::SocketAddr;
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::mpsc::Sender;
use std::time::Duration;

use bytes::Bytes;
use ryo_http::api::{
    ConnectionInfo, Handler, HeaderList, Refusal, Request, Response, Scheme, Status,
};
use ryo_http::limits::ConnectionConfig;
use ryo_http::listen::{ListenConfig, Listeners};
use ryo_http::shutdown::{ProcessShutdown, ShutdownConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// The global allocator of a measurement: `System`, with what each counted
/// thread takes and gives back noted in that thread's [`Counter`].
pub struct Counting;

/// The block-size classes of the breakdown: a block of `size` bytes falls
/// in the first class whose bound exceeds it.
pub const CLASSES: [(usize, &str); 5] = [
    (1024, "under 1 KiB"),
    (4096, "1 to 4 KiB"),
    (8192, "4 to 8 KiB"),
    (16384, "8 to 16 KiB"),
    (usize::MAX, "16 KiB and over"),
];

/// The heap bytes one counted thread holds.
struct Counter {
    held: AtomicIsize,
    /// The most held at once since [`Counter::mark`].
    peak: AtomicIsize,
    /// `held`, by block-size class.
    by_class: [AtomicIsize; CLASSES.len()],
}

impl Counter {
    /// A counter for one server thread, kept for the life of the process
    /// (the thread is never joined).
    fn leaked() -> &'static Counter {
        Box::leak(Box::new(Counter {
            held: AtomicIsize::new(0),
            peak: AtomicIsize::new(0),
            by_class: [const { AtomicIsize::new(0) }; CLASSES.len()],
        }))
    }

    /// Notes `size` bytes taken (`sign` 1) or given back (`sign` -1).
    fn note(&self, size: usize, sign: isize) {
        let delta = sign * size as isize;
        let held = self.held.fetch_add(delta, Ordering::Relaxed) + delta;
        self.peak.fetch_max(held, Ordering::Relaxed);
        let i = CLASSES
            .iter()
            .position(|&(bound, _)| size < bound)
            .unwrap_or(CLASSES.len() - 1);
        self.by_class[i].fetch_add(delta, Ordering::Relaxed);
    }

    fn held(&self) -> isize {
        self.held.load(Ordering::Relaxed)
    }

    fn by_class(&self) -> [isize; CLASSES.len()] {
        std::array::from_fn(|i| self.by_class[i].load(Ordering::Relaxed))
    }

    /// Starts a new high-water mark at what is held now, and returns that.
    fn mark(&self) -> isize {
        let held = self.held();
        self.peak.store(held, Ordering::Relaxed);
        held
    }

    fn peak(&self) -> isize {
        self.peak.load(Ordering::Relaxed)
    }
}

thread_local! {
    /// The counter of this thread, when it is counted.
    static COUNTER: Cell<Option<&'static Counter>> = const { Cell::new(None) };
}

fn counter() -> Option<&'static Counter> {
    COUNTER.try_with(Cell::get).unwrap_or(None)
}

// SAFETY: every method forwards to `System` with the caller's arguments
// unchanged, so `System`'s guarantees are this allocator's; the counter
// beside it touches no memory the caller owns.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract for `alloc` is passed on unchanged.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null()
            && let Some(c) = counter()
        {
            c.note(layout.size(), 1);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract for `dealloc` is passed on unchanged.
        unsafe { System.dealloc(ptr, layout) };
        if let Some(c) = counter() {
            c.note(layout.size(), -1);
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract for `realloc` is passed on unchanged.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null()
            && let Some(c) = counter()
        {
            c.note(layout.size(), -1);
            c.note(new_size, 1);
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

/// Answers `hello, world`.
struct Hello;

impl Handler for Hello {
    async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
        Response::full(
            Status::OK,
            HeaderList::new(),
            Bytes::from_static(b"hello, world"),
        )
        .ok()
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        Response::full(Status::BAD_REQUEST, HeaderList::new(), Bytes::new()).ok()
    }
}

/// How a measured server runs its connections.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Path {
    /// The protocol's driver alone, without a drain.
    Driver,
    /// As in production: [`ryo_http::listen::serve`] on a worker's drain.
    Drain,
}

/// Starts a counted server thread, which makes its handler; its address
/// and its counter.
fn server<H: Handler + 'static>(
    proto: Proto,
    path: Path,
    handler: impl FnOnce() -> H + Send + 'static,
) -> (SocketAddr, &'static Counter) {
    let counter = Counter::leaked();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        COUNTER.with(|c| c.set(Some(counter)));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async move {
            if path == Path::Drain {
                return worker(tx, Rc::new(handler())).await;
            }
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tx.send(addr).unwrap();
            let handler = Rc::new(handler());
            let config = Rc::new(ConnectionConfig::default());
            let mut id = 0;
            loop {
                let (socket, peer) = listener.accept().await.unwrap();
                id += 1;
                let (handler, config) = (handler.clone(), config.clone());
                tokio::task::spawn_local(async move {
                    let info = ConnectionInfo::new(id, peer, addr, Scheme::Http);
                    let never = std::future::pending();
                    match proto {
                        Proto::H1 => {
                            ryo_http::h1::serve(socket, &info, &config, &*handler, never).await
                        }
                        Proto::H2 => {
                            ryo_http::h2::serve(socket, &info, &config, &*handler, never).await
                        }
                    };
                });
            }
        });
    });
    (rx.recv().unwrap(), counter)
}

/// Serves on a listener and a drain of the crate's own, for ever; sends the
/// address to `at`. The first bytes tell the protocol.
async fn worker<H: Handler + 'static>(at: Sender<SocketAddr>, handler: Rc<H>) {
    let config = ListenConfig::new("127.0.0.1:0".parse().unwrap(), NonZeroUsize::MIN);
    let listeners = Listeners::bind(&config).unwrap();
    at.send(listeners.local_addr()).unwrap();
    let worker = ProcessShutdown::new(ShutdownConfig::default()).worker();
    for listener in listeners.into_workers() {
        let handler = handler.clone();
        tokio::task::spawn_local(listener.accept_loop(worker.drain(), move |accepted| {
            let handler = handler.clone();
            tokio::task::spawn_local(async move {
                ryo_http::listen::serve(accepted, None, &*handler).await
            });
        }));
    }
    worker.run().await;
}

/// A client connection, held open while the server is measured.
#[allow(
    dead_code,
    reason = "the fields are held, never read: they keep the connections open"
)]
enum Client {
    H1(tokio::net::TcpStream),
    H2(
        h2::client::SendRequest<Bytes>,
        tokio::task::JoinHandle<Result<(), h2::Error>>,
    ),
}

async fn connect(proto: Proto, addr: SocketAddr) -> Client {
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    match proto {
        Proto::H1 => {
            stream
                .write_all(b"GET /hello HTTP/1.1\r\nhost: example.com\r\n\r\n")
                .await
                .unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 1024];
            while !got.ends_with(b"hello, world") {
                let n = stream.read(&mut buf).await.unwrap();
                assert!(n > 0, "closed early");
                got.extend_from_slice(&buf[..n]);
            }
            Client::H1(stream)
        }
        Proto::H2 => {
            let (send, conn) = h2::client::handshake(stream).await.unwrap();
            let conn = tokio::task::spawn_local(conn);
            let mut send = send.ready().await.unwrap();
            let req = http::Request::get("http://example.com/hello")
                .body(())
                .unwrap();
            let (response, _) = send.send_request(req, true).unwrap();
            let mut body = response.await.unwrap().into_body();
            while let Some(chunk) = body.data().await {
                let chunk = chunk.unwrap();
                body.flow_control().release_capacity(chunk.len()).unwrap();
            }
            Client::H2(send, conn)
        }
    }
}

/// What an idle keep-alive connection holds on the server, in heap bytes.
#[derive(Clone, Copy, Debug)]
pub struct Idle {
    /// All of it.
    pub bytes: isize,
    /// The same bytes by the size of the blocks holding them, in the order
    /// of [`CLASSES`].
    pub by_class: [isize; CLASSES.len()],
}

impl std::fmt::Display for Idle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{} bytes (", self.bytes)?;
        for (i, ((_, label), bytes)) in CLASSES.iter().zip(self.by_class).enumerate() {
            let sep = if i == 0 { "" } else { ", " };
            write!(f, "{sep}{label}: {bytes}")?;
        }
        f.write_str(")")
    }
}

/// What an idle keep-alive connection holds on the server, averaged over
/// `n` connections.
pub fn idle(proto: Proto, n: usize) -> Idle {
    idle_over(proto, Path::Driver, n)
}

/// [`idle`] on the path a server takes in production: accepted by the
/// crate's listener and served on its worker's drain.
#[allow(
    dead_code,
    reason = "the bench of the same name measures the drivers alone"
)]
pub fn idle_on_a_drain(proto: Proto, n: usize) -> Idle {
    idle_over(proto, Path::Drain, n)
}

fn idle_over(proto: Proto, path: Path, n: usize) -> Idle {
    let (addr, counter) = server(proto, path, || Hello);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = tokio::task::LocalSet::new();
    local.block_on(&rt, async move {
        // Warm-up: what the worker makes once.
        let warm = connect(proto, addr).await;
        drop(warm);
        tokio::time::sleep(Duration::from_millis(200)).await;
        let before = (counter.held(), counter.by_class());
        let mut clients = Vec::with_capacity(n);
        for _ in 0..n {
            clients.push(connect(proto, addr).await);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let after = (counter.held(), counter.by_class());
        drop(clients);
        let per = |after: isize, before: isize| (after - before) / n as isize;
        Idle {
            bytes: per(after.0, before.0),
            by_class: std::array::from_fn(|i| per(after.1[i], before.1[i])),
        }
    })
}

/// Answers `hello, world`; a refusal waits for its client to leave.
struct Suspended {
    /// Set once a refusal has begun.
    refusing: Arc<AtomicBool>,
    /// Set once the refusal has been told that its client left.
    left: Arc<AtomicBool>,
}

impl Handler for Suspended {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        Hello.serve(request).await
    }

    async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
        self.refusing.store(true, Ordering::Relaxed);
        refusal.events.closed().await;
        self.left.store(true, Ordering::Relaxed);
        None
    }
}

/// What a suspended refusal held while its client sent on.
#[derive(Clone, Copy, Debug)]
pub struct Flood {
    /// Bytes the client sent after the refused head.
    pub sent: usize,
    /// The most the server thread held at once while they arrived, over
    /// what it held when the refusal had begun.
    pub grown: isize,
}

/// Waits until `flag` is set, or fails after ten seconds.
async fn until(what: &str, flag: &AtomicBool) {
    let set = async {
        while !flag.load(Ordering::Relaxed) {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    };
    if tokio::time::timeout(Duration::from_secs(10), set)
        .await
        .is_err()
    {
        panic!("timed out waiting for {what}");
    }
}

/// Sends a head without `Host`, which is refused, to an HTTP/1.1 server
/// whose refusal waits for the client to leave, then at least `bytes` more
/// while it waits; the most the server held meanwhile. Fails if the client
/// cannot send them all, or if the refusal does not see it leave after:
/// either would mean that the server had stopped reading.
pub fn flooded_refusal(bytes: usize) -> Flood {
    let refusing = Arc::new(AtomicBool::new(false));
    let left = Arc::new(AtomicBool::new(false));
    let (r, l) = (refusing.clone(), left.clone());
    let (addr, counter) = server(Proto::H1, Path::Driver, move || Suspended {
        refusing: r,
        left: l,
    });
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        // Warm-up: what the worker makes once.
        let warm = connect(Proto::H1, addr).await;
        drop(warm);
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        stream
            .write_all(b"POST /hello HTTP/1.1\r\ncontent-length: 99999999\r\n\r\n")
            .await
            .unwrap();
        until("the refusal", &refusing).await;
        // The worker settles: the warm-up's connection is gone and the
        // refusal has read what there was.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let before = counter.mark();
        let chunk = vec![b'b'; 64 * 1024];
        let mut sent = 0;
        let send = async {
            while sent < bytes {
                stream.write_all(&chunk).await.unwrap();
                sent += chunk.len();
            }
            // What the kernel still holds.
            tokio::time::sleep(Duration::from_millis(200)).await;
        };
        if tokio::time::timeout(Duration::from_secs(30), send)
            .await
            .is_err()
        {
            panic!("the server stopped reading after {sent} bytes");
        }
        let grown = counter.peak() - before;
        assert!(!left.load(Ordering::Relaxed), "the refusal still waits");
        drop(stream);
        until("the refusal to see its client leave", &left).await;
        Flood { sent, grown }
    })
}
