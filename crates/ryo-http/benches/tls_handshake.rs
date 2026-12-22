//! TLS handshakes a second on loopback, through the crate's own listeners
//! and acceptor: per-worker `SO_REUSEPORT` sockets, one thread and one
//! single-threaded executor per worker, and a client on a separate
//! multi-threaded runtime.
//!
//! A handshake counts once the client has read one byte the server wrote
//! after its side of the handshake completed, so both sides' work is in
//! every figure. The certificate is an ECDSA P-256 one made at start-up.
//!
//! - `full`: every handshake is a full one (the client keeps no sessions),
//!   half the machine's threads serving and half driving clients.
//! - `resumed`: the same, the client resuming the server's TLS 1.3
//!   sessions.
//! - `latency`: one full handshake at a time, from connect to that byte.
//! - `full_one_worker`: full handshakes against a single worker, the
//!   clients on every other thread: a lower bound for one server core.
//!
//! Run with `cargo bench -p ryo-http --bench tls_handshake`. The figure the
//! plan bounds is full handshakes a second on the reference machine.

#![forbid(unsafe_code)]

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::time::{Duration, Instant};

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use rcgen::{CertificateParams, KeyPair};
use rustls::client::Resumption;
use rustls::pki_types::ServerName;
use ryo_http::listen::{ListenConfig, Listeners};
use ryo_http::shutdown::{ProcessShutdown, ShutdownConfig};
use ryo_http::tls::{CertificateFiles, TlsAcceptor, TlsConfig};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// Handshakes in flight at once in the throughput cases.
const CONCURRENCY: usize = 64;

/// A server on loopback: its address, the shutdown that stops it, its
/// threads, and the certificate a client must trust.
struct Server {
    addr: SocketAddr,
    shutdown: ProcessShutdown,
    threads: Vec<std::thread::JoinHandle<()>>,
    root: rustls::pki_types::CertificateDer<'static>,
    _dir: tempfile::TempDir,
}

impl Server {
    fn start(workers: usize) -> Server {
        let key = KeyPair::generate().expect("key");
        let cert = CertificateParams::new(vec!["localhost".to_owned()])
            .expect("params")
            .self_signed(&key)
            .expect("certificate");
        let dir = tempfile::tempdir().expect("temporary directory");
        let cert_path = dir.path().join("cert.pem");
        let key_path = dir.path().join("key.pem");
        std::fs::write(&cert_path, cert.pem()).expect("write");
        std::fs::write(&key_path, key.serialize_pem()).expect("write");
        let acceptor =
            TlsAcceptor::new(&TlsConfig::new(CertificateFiles::new(cert_path, key_path)))
                .expect("acceptor");

        let config = ListenConfig::new(
            SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
            NonZeroUsize::new(workers).expect("workers"),
        );
        let listeners = Listeners::bind(&config).expect("bind");
        let addr = listeners.local_addr();
        let shutdown = ProcessShutdown::new(ShutdownConfig::with_grace(Duration::from_secs(1)));
        let threads = listeners
            .into_workers()
            .into_iter()
            .map(|listener| {
                let shutdown = shutdown.clone();
                let acceptor = acceptor.clone();
                std::thread::spawn(move || {
                    let runtime = tokio::runtime::Builder::new_current_thread()
                        .enable_all()
                        .build()
                        .expect("runtime");
                    let set = tokio::task::LocalSet::new();
                    set.block_on(&runtime, async move {
                        let worker = shutdown.worker();
                        let drain = worker.drain();
                        let run = tokio::task::spawn_local(worker.run());
                        listener
                            .accept_loop(drain, move |accepted| {
                                let acceptor = acceptor.clone();
                                tokio::task::spawn_local(async move {
                                    let guard = accepted.guard;
                                    if let Ok(mut tls) = acceptor.accept(accepted.stream).await {
                                        let _ = tls.stream.write_all(b"k").await;
                                        let _ = tls.stream.flush().await;
                                        let mut rest = [0u8; 1];
                                        let _ = tls.stream.read(&mut rest).await;
                                    }
                                    drop(guard);
                                });
                            })
                            .await
                            .expect("accept loop");
                        run.await.expect("drain");
                    });
                })
            })
            .collect();
        Server {
            addr,
            shutdown,
            threads,
            root: cert.der().clone(),
            _dir: dir,
        }
    }

    fn client(&self, resume: bool) -> tokio_rustls::TlsConnector {
        let mut roots = rustls::RootCertStore::empty();
        roots.add(self.root.clone()).expect("root");
        let provider = Arc::new(rustls::crypto::aws_lc_rs::default_provider());
        let mut config = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .expect("versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
        config.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        if !resume {
            config.resumption = Resumption::disabled();
        }
        tokio_rustls::TlsConnector::from(Arc::new(config))
    }

    fn stop(self) {
        self.shutdown.stop();
        for t in self.threads {
            t.join().expect("worker");
        }
    }
}

/// One handshake, complete when the server's byte arrives.
///
/// The client then closes with a reset. An orderly close would keep its port
/// in `TIME_WAIT`, and a run makes more connections than a machine has
/// ephemeral ports (about 16,000 on macOS).
async fn handshake(connector: &tokio_rustls::TlsConnector, addr: SocketAddr) {
    let tcp = TcpStream::connect(addr).await.expect("connect");
    tcp.set_nodelay(true).expect("nodelay");
    let name = ServerName::try_from("localhost").expect("name");
    let mut tls = connector.connect(name, tcp).await.expect("handshake");
    let mut byte = [0u8; 1];
    tls.read_exact(&mut byte).await.expect("server byte");
    tls.get_ref().0.set_zero_linger().expect("linger");
}

/// Runs `total` handshakes, `CONCURRENCY` at a time, and returns how long
/// they took.
fn batch(
    runtime: &tokio::runtime::Runtime,
    connector: &tokio_rustls::TlsConnector,
    addr: SocketAddr,
    total: u64,
) -> Duration {
    runtime.block_on(async {
        let started = Instant::now();
        let remaining = Arc::new(std::sync::atomic::AtomicU64::new(total));
        let mut tasks = Vec::with_capacity(CONCURRENCY);
        for _ in 0..CONCURRENCY {
            let connector = connector.clone();
            let remaining = remaining.clone();
            tasks.push(tokio::spawn(async move {
                while remaining
                    .try_update(
                        std::sync::atomic::Ordering::Relaxed,
                        std::sync::atomic::Ordering::Relaxed,
                        |n| n.checked_sub(1),
                    )
                    .is_ok()
                {
                    handshake(&connector, addr).await;
                }
            }));
        }
        for t in tasks {
            t.await.expect("client task");
        }
        started.elapsed()
    })
}

/// Starts a server of `server_workers` workers and a client runtime of
/// the machine's other threads.
fn setup(cpus: usize, server_workers: usize) -> (Server, tokio::runtime::Runtime) {
    let server = Server::start(server_workers);
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(cpus.saturating_sub(server_workers).max(1))
        .enable_all()
        .build()
        .expect("client runtime");
    (server, runtime)
}

fn handshakes(c: &mut Criterion) {
    const PER_ITER: u64 = 64;
    let cpus = std::thread::available_parallelism().map_or(2, NonZeroUsize::get);
    let mut group = c.benchmark_group("tls_handshake");
    group.sample_size(20);
    group.warm_up_time(Duration::from_secs(1));
    group.measurement_time(Duration::from_secs(5));

    // Half the machine serves and half drives the clients, whose side of a
    // full handshake costs about as much as the server's.
    let (server, runtime) = setup(cpus, (cpus / 2).max(1));
    group.throughput(Throughput::Elements(PER_ITER));
    for (name, resume) in [("full", false), ("resumed", true)] {
        let connector = server.client(resume);
        group.bench_function(name, |b| {
            b.iter_custom(|iters| batch(&runtime, &connector, server.addr, iters * PER_ITER));
        });
    }
    group.throughput(Throughput::Elements(1));
    let connector = server.client(false);
    group.bench_function("latency", |b| {
        b.iter_custom(|iters| {
            runtime.block_on(async {
                let started = Instant::now();
                for _ in 0..iters {
                    handshake(&connector, server.addr).await;
                }
                started.elapsed()
            })
        });
    });
    drop(runtime);
    server.stop();

    // One worker against the rest of the machine: what one server core
    // does, unless the clients are still the limit (a lower bound).
    let (server, runtime) = setup(cpus, 1);
    group.throughput(Throughput::Elements(PER_ITER));
    let connector = server.client(false);
    group.bench_function("full_one_worker", |b| {
        b.iter_custom(|iters| batch(&runtime, &connector, server.addr, iters * PER_ITER));
    });
    drop(runtime);
    server.stop();
    group.finish();
}

criterion_group!(benches, handshakes);
criterion_main!(benches);
