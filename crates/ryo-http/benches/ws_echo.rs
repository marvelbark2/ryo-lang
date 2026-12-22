//! Messages echoed on loopback, one WebSocket connection over HTTP/1.1: how
//! many text messages of 32 bytes a second, one at a time and 64 under way at
//! once, and how many bytes a second in messages of 1 MiB, which reach the
//! transport in small slices (module `ws`, section Time). The server runs on
//! a thread of its own, as a worker does; the client, which writes and reads
//! bytes made before, on the bench's. Run with `cargo bench -p ryo-http
//! --bench ws_echo`.

use std::net::SocketAddr;
use std::time::{Duration, Instant};

use bytes::Bytes;
use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ryo_http::api::{
    ConnectionInfo, Handler, HeaderList, Refusal, Request, Response, Scheme, Status,
};
use ryo_http::limits::ConnectionConfig;
use ryo_http::ws::{self, Config};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

struct Echo;

impl Handler for Echo {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let events = request.events.clone();
        let (response, upgraded) = request.upgrade?.accept(HeaderList::new());
        tokio::task::spawn_local(async move {
            let Ok(io) = upgraded.await else { return };
            let (socket, connection) = ws::open(io, events, Config::new(1 << 20));
            let echo = async move {
                while let Some(message) = socket.message().await {
                    if socket.send(message).is_err() {
                        return;
                    }
                }
            };
            tokio::join!(echo, connection);
        });
        Some(response)
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        Response::full(Status::BAD_REQUEST, HeaderList::new(), Bytes::new()).ok()
    }
}

fn server() -> SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let local = tokio::task::LocalSet::new();
        local.block_on(&rt, async move {
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
            let addr = listener.local_addr().unwrap();
            tx.send(addr).unwrap();
            let config = std::rc::Rc::new(ConnectionConfig::default());
            loop {
                let (socket, peer) = listener.accept().await.unwrap();
                socket.set_nodelay(true).unwrap();
                let config = config.clone();
                tokio::task::spawn_local(async move {
                    let info = ConnectionInfo::new(1, peer, addr, Scheme::Http);
                    ryo_http::h1::serve(socket, &info, &config, &Echo, std::future::pending())
                        .await;
                });
            }
        });
    });
    rx.recv().unwrap()
}

/// The sample key of RFC 6455 §1.3.
const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

async fn connect(addr: SocketAddr) -> TcpStream {
    let mut stream = TcpStream::connect(addr).await.unwrap();
    stream.set_nodelay(true).unwrap();
    stream
        .write_all(
            format!(
                "GET /ws HTTP/1.1\r\nhost: a\r\nconnection: upgrade\r\nupgrade: websocket\r\n\
              sec-websocket-version: 13\r\nsec-websocket-key: {KEY}\r\n\r\n"
            )
            .as_bytes(),
        )
        .await
        .unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(stream.read_u8().await.unwrap());
    }
    assert!(head.starts_with(b"HTTP/1.1 101"));
    stream
}

/// A binary message of 1 MiB in one frame, its mask zero, and the length of
/// its echo: fragments of 16 KiB, each with a header of 4 bytes.
fn large() -> (Vec<u8>, usize) {
    const LEN: usize = 1 << 20;
    let mut f = vec![0x82, 0x80 | 127];
    f.extend((LEN as u64).to_be_bytes());
    f.resize(f.len() + 4 + LEN, 0);
    (f, LEN + LEN.div_ceil(16 * 1024) * 4)
}

/// A masked frame of 32 bytes of text.
fn message() -> Vec<u8> {
    let mask = [1, 2, 3, 4];
    let mut f = vec![0x81, 0x80 | 32];
    f.extend(mask);
    f.extend((0..32).map(|i| b'm' ^ mask[i % 4]));
    f
}

const ECHO: usize = 2 + 32;

fn echo(c: &mut Criterion) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let addr = server();
    let mut group = c.benchmark_group("ws_echo_32_bytes");
    group.measurement_time(Duration::from_secs(5));
    group.throughput(Throughput::Elements(1));
    for at_once in [1usize, 64] {
        let mut stream = rt.block_on(connect(addr));
        let sent = message().repeat(at_once);
        let mut back = vec![0; ECHO * at_once];
        group.bench_function(format!("{at_once}_at_once"), |b| {
            b.iter_custom(|iters| {
                rt.block_on(async {
                    let start = Instant::now();
                    let mut left = iters as usize;
                    while left > 0 {
                        let n = left.min(at_once);
                        stream
                            .write_all(&sent[..sent.len() / at_once * n])
                            .await
                            .unwrap();
                        stream.read_exact(&mut back[..ECHO * n]).await.unwrap();
                        assert_eq!(back[..2], [0x81, 32]);
                        left -= n;
                    }
                    start.elapsed()
                })
            })
        });
    }
    group.finish();

    let mut group = c.benchmark_group("ws_echo_1_mib");
    group.measurement_time(Duration::from_secs(5));
    group.throughput(Throughput::Bytes(1 << 20));
    let mut stream = rt.block_on(connect(addr));
    let (sent, len) = large();
    let mut back = vec![0; len];
    group.bench_function("1_at_once", |b| {
        b.iter_custom(|iters| {
            rt.block_on(async {
                let start = Instant::now();
                for _ in 0..iters {
                    stream.write_all(&sent).await.unwrap();
                    stream.read_exact(&mut back).await.unwrap();
                    assert_eq!(back[..2], [0x02, 126]);
                }
                start.elapsed()
            })
        })
    });
    group.finish();
}

criterion_group!(benches, echo);
criterion_main!(benches);
