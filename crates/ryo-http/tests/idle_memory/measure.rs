//! What an idle keep-alive connection holds, in heap bytes, measured by a
//! counting allocator: shared by the test `idle_memory` and the bench of
//! the same name.
//!
//! The server runs on a thread of its own (a current-thread runtime and a
//! local set, as a worker does), and only that thread's allocations and
//! frees are counted. A first connection warms up what is made once per
//! worker (timer wheel, `date` cache). Then `n` clients connect, each makes
//! one request and reads the answer, and stays connected; once the server
//! is idle again the bytes it holds, less those it held before, are divided
//! by `n`. That covers everything an idle connection holds on the heap: its
//! task (the driver's future), the socket's registration, the driver's
//! state and buffers, and its timers. Kernel socket buffers are not counted.

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::net::SocketAddr;
use std::rc::Rc;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::time::Duration;

use bytes::Bytes;
use ryo_http::api::{
    ConnectionInfo, Handler, HeaderList, Refusal, Request, Response, Scheme, Status,
};
use ryo_http::limits::ConnectionConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Counts the heap bytes held by threads that opted in.
pub struct Counting;

static HELD: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static COUNTED: Cell<bool> = const { Cell::new(false) };
}

fn counted() -> bool {
    COUNTED.try_with(Cell::get).unwrap_or(false)
}

// SAFETY: every method forwards to `System` with the caller's arguments
// unchanged, so `System`'s guarantees are this allocator's; the counter
// beside it touches no memory the caller owns.
unsafe impl GlobalAlloc for Counting {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // SAFETY: the caller's contract for `alloc` is passed on unchanged.
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() && counted() {
            HELD.fetch_add(layout.size() as isize, Ordering::Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller's contract for `dealloc` is passed on unchanged.
        unsafe { System.dealloc(ptr, layout) };
        if counted() {
            HELD.fetch_sub(layout.size() as isize, Ordering::Relaxed);
        }
    }

    unsafe fn realloc(&self, ptr: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        // SAFETY: the caller's contract for `realloc` is passed on unchanged.
        let p = unsafe { System.realloc(ptr, layout, new_size) };
        if !p.is_null() && counted() {
            HELD.fetch_add(
                new_size as isize - layout.size() as isize,
                Ordering::Relaxed,
            );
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

/// Starts a counted server thread; its address.
fn server(proto: Proto) -> SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        COUNTED.with(|c| c.set(true));
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tx.send(addr).unwrap();
            let handler = Rc::new(Hello);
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
    rx.recv().unwrap()
}

/// A client connection, held open while the server is measured.
#[allow(dead_code)]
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

/// The heap bytes an idle keep-alive connection holds on the server, over
/// `n` connections.
pub fn idle_bytes(proto: Proto, n: usize) -> isize {
    let addr = server(proto);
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
        let before = HELD.load(Ordering::Relaxed);
        let mut clients = Vec::with_capacity(n);
        for _ in 0..n {
            clients.push(connect(proto, addr).await);
        }
        tokio::time::sleep(Duration::from_millis(300)).await;
        let after = HELD.load(Ordering::Relaxed);
        drop(clients);
        (after - before) / n as isize
    })
}
