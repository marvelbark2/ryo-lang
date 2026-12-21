//! Requests per second on loopback, one keep-alive connection, over the
//! HTTP/1.1 and HTTP/2 drivers: one request at a time, and for HTTP/2 also
//! 16 streams at once. The server runs on a thread of its own, as a worker
//! does; the client on the bench's thread. Run with `cargo bench -p
//! ryo-http --bench protocols`.

use std::net::SocketAddr;
use std::rc::Rc;
use std::time::{Duration, Instant};

use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ryo_http::api::{
    ConnectionInfo, Handler, HeaderList, Refusal, Request, Response, Scheme, Status,
};
use ryo_http::limits::ConnectionConfig;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;
use tokio::task::LocalSet;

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

#[derive(Clone, Copy)]
enum Proto {
    H1,
    H2,
}

fn server(proto: Proto) -> SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let local = LocalSet::new();
        local.block_on(&rt, async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tx.send(addr).unwrap();
            let handler = Rc::new(Hello);
            let config = Rc::new(ConnectionConfig::default());
            let mut id = 0;
            loop {
                let (socket, peer) = listener.accept().await.unwrap();
                socket.set_nodelay(true).unwrap();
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

const REQUEST: &[u8] = b"GET /hello HTTP/1.1\r\nhost: example.com\r\n\r\n";

async fn h1_request(stream: &mut TcpStream, buf: &mut Vec<u8>) {
    stream.write_all(REQUEST).await.unwrap();
    buf.clear();
    let mut chunk = [0u8; 4096];
    while !buf.ends_with(b"hello, world") {
        let n = stream.read(&mut chunk).await.unwrap();
        assert!(n > 0);
        buf.extend_from_slice(&chunk[..n]);
    }
}

async fn h2_request(send: &mut h2::client::SendRequest<Bytes>) {
    let mut ready = send.clone().ready().await.unwrap();
    let req = http::Request::get("http://example.com/hello")
        .body(())
        .unwrap();
    let (response, _) = ready.send_request(req, true).unwrap();
    let mut body = response.await.unwrap().into_body();
    while let Some(chunk) = body.data().await {
        let chunk = chunk.unwrap();
        body.flow_control().release_capacity(chunk.len()).unwrap();
    }
}

fn loopback(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let local = LocalSet::new();
    let mut group = c.benchmark_group("loopback");
    group.measurement_time(Duration::from_secs(5));

    group.throughput(Throughput::Elements(1));
    let addr = server(Proto::H1);
    let mut stream = local.block_on(&rt, TcpStream::connect(addr)).unwrap();
    stream.set_nodelay(true).unwrap();
    let mut buf = Vec::with_capacity(4096);
    group.bench_function("http1_request", |b| {
        b.iter_custom(|iters| {
            local.block_on(&rt, async {
                let start = Instant::now();
                for _ in 0..iters {
                    h1_request(&mut stream, &mut buf).await;
                }
                start.elapsed()
            })
        })
    });

    let addr = server(Proto::H2);
    let mut send = local.block_on(&rt, async {
        let stream = TcpStream::connect(addr).await.unwrap();
        stream.set_nodelay(true).unwrap();
        let (send, conn) = h2::client::handshake(stream).await.unwrap();
        tokio::task::spawn_local(conn);
        send
    });
    group.bench_function("http2_request", |b| {
        b.iter_custom(|iters| {
            local.block_on(&rt, async {
                let start = Instant::now();
                for _ in 0..iters {
                    h2_request(&mut send).await;
                }
                start.elapsed()
            })
        })
    });

    const STREAMS: u64 = 16;
    group.throughput(Throughput::Elements(STREAMS));
    group.bench_function("http2_16_streams", |b| {
        b.iter_custom(|iters| {
            local.block_on(&rt, async {
                let start = Instant::now();
                for _ in 0..iters {
                    let mut all = Vec::with_capacity(STREAMS as usize);
                    for _ in 0..STREAMS {
                        let mut s = send.clone();
                        all.push(tokio::task::spawn_local(
                            async move { h2_request(&mut s).await },
                        ));
                    }
                    for t in all {
                        t.await.unwrap();
                    }
                }
                start.elapsed()
            })
        })
    });
    group.finish();
}

criterion_group!(benches, loopback);
criterion_main!(benches);
