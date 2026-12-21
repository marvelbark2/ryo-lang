//! Listeners on real loopback sockets: one `SO_REUSEPORT` socket per worker,
//! what an accepted connection carries, back-pressure without dropping,
//! stopping (§11.8(1)), `server.trusted_proxies` (§25.2) and the
//! operational listener.

mod serving;

use std::cell::RefCell;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::rc::Rc;
use std::time::Duration;

use bytes::Bytes;
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{
    Handler, HeadParts, HeaderField, HeaderList, Headers, Refusal, RefusalCause, Request,
    RequestHead, Response, Scheme, Status, Version,
};
use ryo_http::listen::ops::{
    DEFAULT_OPS_PORT, OpsConfig, OpsListener, OpsToken, OpsTokenError, RequireToken,
};
use ryo_http::listen::{
    Accepted, Distribution, ListenConfig, Listeners, TRUSTED_PROXIES_KEY, trusted_proxies,
};
use ryo_http::shutdown::{Drain, Shutdown, ShutdownConfig};
use serving::{local, settle};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

fn loopback() -> SocketAddr {
    SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0)
}

fn workers(n: usize) -> NonZeroUsize {
    NonZeroUsize::new(n).unwrap()
}

/// Waits (in real time, up to five seconds) until `cond` holds.
async fn eventually(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..500 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting until {what}");
}

type Kept = Rc<RefCell<Vec<(usize, Accepted)>>>;

/// Starts every worker's accept loop on this thread, keeping what each
/// accepts with the worker's index.
fn serve_here(listeners: Listeners, drain: &Drain) -> (Kept, Vec<tokio::task::JoinHandle<()>>) {
    let kept: Kept = Rc::default();
    let handles = listeners
        .into_workers()
        .into_iter()
        .map(|l| {
            let k = kept.clone();
            let worker = l.worker();
            let drain = drain.clone();
            tokio::task::spawn_local(async move {
                l.accept_loop(drain, move |a| k.borrow_mut().push((worker, a)))
                    .await
                    .expect("accept loop");
            })
        })
        .collect();
    (kept, handles)
}

#[test]
fn each_worker_has_its_own_reuseport_socket_on_one_port() {
    let mut config = ListenConfig::new(loopback(), workers(4));
    config.distribution = Distribution::PerWorker;
    let listeners = Listeners::bind(&config).unwrap();
    let addr = listeners.local_addr();
    assert_ne!(addr.port(), 0, "the system chose a port");
    assert_eq!(listeners.workers().len(), 4);
    for (i, w) in listeners.workers().iter().enumerate() {
        assert_eq!(w.worker(), i);
        assert_eq!(w.local_addr(), addr);
        assert!(w.reuses_port().unwrap());
    }
}

#[test]
fn the_native_distribution_on_linux_is_per_worker() {
    if cfg!(target_os = "linux") {
        assert_eq!(Distribution::native(), Distribution::PerWorker);
        assert_eq!(
            ListenConfig::new(loopback(), workers(1)).distribution,
            Distribution::PerWorker
        );
    }
}

#[test]
fn the_kernel_spreads_connections_over_the_workers() {
    local(async {
        let mut config = ListenConfig::new(loopback(), workers(4));
        config.distribution = Distribution::PerWorker;
        let listeners = Listeners::bind(&config).unwrap();
        let addr = listeners.local_addr();
        let shutdown = Shutdown::new(ShutdownConfig::default());
        let worker = shutdown.worker();
        let (kept, _loops) = serve_here(listeners, &worker.drain());
        let mut clients = Vec::new();
        for _ in 0..200 {
            clients.push(TcpStream::connect(addr).await.unwrap());
        }
        eventually("every connection is accepted", || {
            kept.borrow().len() == 200
        })
        .await;
        let mut per_worker = [0usize; 4];
        for (w, _) in kept.borrow().iter() {
            per_worker[*w] += 1;
        }
        // The kernel hashes each connection's addresses: with 200 random
        // client ports, a worker left without any is a one-in-10^24 event.
        assert!(per_worker.iter().all(|&n| n > 0), "{per_worker:?}");
    });
}

#[test]
fn a_shared_socket_is_cloned_for_each_worker() {
    local(async {
        let mut config = ListenConfig::new(loopback(), workers(3));
        config.distribution = Distribution::Shared;
        let listeners = Listeners::bind(&config).unwrap();
        let addr = listeners.local_addr();
        for w in listeners.workers() {
            assert_eq!(w.local_addr(), addr);
            assert!(!w.reuses_port().unwrap(), "one socket, no port sharing");
        }
        let shutdown = Shutdown::new(ShutdownConfig::default());
        let worker = shutdown.worker();
        let (kept, _loops) = serve_here(listeners, &worker.drain());
        let mut clients = Vec::new();
        for _ in 0..30 {
            clients.push(TcpStream::connect(addr).await.unwrap());
        }
        eventually("every connection is accepted", || kept.borrow().len() == 30).await;
    });
}

#[test]
fn an_address_in_use_is_reported_with_the_address() {
    // A socket without SO_REUSEPORT holds the port.
    let holder = std::net::TcpListener::bind(loopback()).unwrap();
    let taken = holder.local_addr().unwrap();
    for distribution in [Distribution::PerWorker, Distribution::Shared] {
        let mut config = ListenConfig::new(taken, workers(2));
        config.distribution = distribution;
        let err = Listeners::bind(&config).unwrap_err();
        assert_eq!(err.addr, taken);
        assert_eq!(err.source.kind(), std::io::ErrorKind::AddrInUse);
        assert!(err.to_string().contains(&taken.to_string()));
    }
}

#[test]
fn an_address_that_is_not_local_is_refused() {
    // 192.0.2.0/24 is reserved for documentation: never an interface here.
    let addr: SocketAddr = "192.0.2.1:0".parse().unwrap();
    let err = Listeners::bind(&ListenConfig::new(addr, workers(1))).unwrap_err();
    assert_eq!(err.addr, addr);
    assert_eq!(err.source.kind(), std::io::ErrorKind::AddrNotAvailable);
}

#[test]
fn an_accepted_connection_carries_its_id_peer_local_address_and_scheme() {
    local(async {
        let mut config = ListenConfig::new(loopback(), workers(2));
        config.scheme = Scheme::Https;
        let listeners = Listeners::bind(&config).unwrap();
        let addr = listeners.local_addr();
        let shutdown = Shutdown::new(ShutdownConfig::default());
        let worker = shutdown.worker();
        let drain = worker.drain();
        let (kept, _loops) = serve_here(listeners, &drain);
        let mut clients = Vec::new();
        for _ in 0..20 {
            clients.push(TcpStream::connect(addr).await.unwrap());
        }
        eventually("every connection is accepted", || kept.borrow().len() == 20).await;
        assert_eq!(drain.connections(), 20);
        let kept = kept.borrow();
        let mut ids: Vec<u64> = kept.iter().map(|(_, a)| a.info.id).collect();
        let mut peers: Vec<SocketAddr> = kept.iter().map(|(_, a)| a.info.peer).collect();
        for (_, a) in kept.iter() {
            assert_eq!(a.info.local, addr);
            assert_eq!(a.info.scheme, Scheme::Https);
            assert_eq!(a.info.peer, a.stream.peer_addr().unwrap());
            assert!(a.stream.nodelay().unwrap());
            assert!(a.proxies.is_empty());
        }
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), 20, "ids are unique");
        assert!(ids.iter().all(|&id| id != 0));
        let mut client_addrs: Vec<SocketAddr> =
            clients.iter().map(|c| c.local_addr().unwrap()).collect();
        peers.sort_unstable();
        client_addrs.sort_unstable();
        assert_eq!(peers, client_addrs);
    });
}

#[test]
fn nodelay_can_be_turned_off() {
    local(async {
        let mut config = ListenConfig::new(loopback(), workers(1));
        config.nodelay = false;
        let listeners = Listeners::bind(&config).unwrap();
        let addr = listeners.local_addr();
        let shutdown = Shutdown::new(ShutdownConfig::default());
        let worker = shutdown.worker();
        let (kept, _loops) = serve_here(listeners, &worker.drain());
        let _client = TcpStream::connect(addr).await.unwrap();
        eventually("the connection is accepted", || kept.borrow().len() == 1).await;
        assert!(!kept.borrow()[0].1.stream.nodelay().unwrap());
    });
}

#[test]
fn a_wildcard_socket_reports_the_interface_each_connection_reached() {
    local(async {
        let any = SocketAddr::new(IpAddr::V4(Ipv4Addr::UNSPECIFIED), 0);
        let listeners = Listeners::bind(&ListenConfig::new(any, workers(1))).unwrap();
        let port = listeners.local_addr().port();
        let shutdown = Shutdown::new(ShutdownConfig::default());
        let worker = shutdown.worker();
        let (kept, _loops) = serve_here(listeners, &worker.drain());
        let target = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
        let _client = TcpStream::connect(target).await.unwrap();
        eventually("the connection is accepted", || kept.borrow().len() == 1).await;
        assert_eq!(kept.borrow()[0].1.info.local, target);
    });
}

#[test]
fn an_ipv4_client_of_a_dual_stack_socket_is_seen_as_ipv4() {
    local(async {
        let any6: SocketAddr = "[::]:0".parse().unwrap();
        let listeners = match Listeners::bind(&ListenConfig::new(any6, workers(1))) {
            Ok(l) => l,
            Err(e) => {
                // A host without IPv6 cannot run this case; say so.
                eprintln!("no IPv6 socket on this host ({e}); case not run");
                return;
            }
        };
        let port = listeners.local_addr().port();
        let shutdown = Shutdown::new(ShutdownConfig::default());
        let worker = shutdown.worker();
        let (kept, _loops) = serve_here(listeners, &worker.drain());
        let Ok(client) = TcpStream::connect((Ipv4Addr::LOCALHOST, port)).await else {
            eprintln!("the IPv6 socket is not dual-stack on this host; case not run");
            return;
        };
        eventually("the connection is accepted", || kept.borrow().len() == 1).await;
        let info = kept.borrow()[0].1.info.clone();
        assert_eq!(info.peer, client.local_addr().unwrap());
        assert!(info.peer.is_ipv4() && info.local.is_ipv4());
    });
}

#[test]
fn stopping_closes_every_socket_and_refuses_new_connections() {
    local(async {
        let listeners = Listeners::bind(&ListenConfig::new(loopback(), workers(2))).unwrap();
        let addr = listeners.local_addr();
        let shutdown = Shutdown::new(ShutdownConfig::default());
        let worker = shutdown.worker();
        let drain = worker.drain();
        let run = tokio::task::spawn_local(worker.run());
        let (kept, loops) = serve_here(listeners, &drain);
        let before = TcpStream::connect(addr).await.unwrap();
        eventually("the connection is accepted", || kept.borrow().len() == 1).await;

        shutdown.stop();
        for l in loops {
            l.await.unwrap();
        }
        let err = TcpStream::connect(addr).await.unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::ConnectionRefused);
        // The connection accepted before stopping is still open.
        let (_, accepted) = kept.borrow_mut().pop().unwrap();
        let mut server = accepted.stream;
        let mut client = before;
        client.write_all(b"still here").await.unwrap();
        let mut buf = [0u8; 10];
        server.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"still here");
        drop(accepted.guard);
        assert!(run.await.unwrap().within_grace);
    });
}

#[test]
fn a_worker_at_its_limit_leaves_new_connections_waiting_and_drops_none() {
    local(async {
        let mut config = ListenConfig::new(loopback(), workers(1));
        config.max_connections = NonZeroUsize::new(2);
        let listeners = Listeners::bind(&config).unwrap();
        let addr = listeners.local_addr();
        let shutdown = Shutdown::new(ShutdownConfig::default());
        let worker = shutdown.worker();
        let drain = worker.drain();
        let (kept, _loops) = serve_here(listeners, &drain);
        let mut clients = Vec::new();
        for _ in 0..3 {
            clients.push(TcpStream::connect(addr).await.unwrap());
        }
        eventually("two connections are accepted", || kept.borrow().len() == 2).await;
        tokio::time::sleep(Duration::from_millis(200)).await;
        settle().await;
        assert_eq!(
            kept.borrow().len(),
            2,
            "the third waits in the kernel's queue"
        );
        // The third client is connected (the kernel completed its handshake)
        // and its bytes wait for the server.
        clients[2].write_all(b"third").await.unwrap();

        kept.borrow_mut().remove(0);
        eventually("the third connection is accepted", || {
            kept.borrow().len() == 2
        })
        .await;
        eventually("the third connection is accepted", || {
            kept.borrow()
                .iter()
                .any(|(_, a)| a.info.peer == clients[2].local_addr().unwrap())
        })
        .await;
        let (_, mut third) = kept.borrow_mut().pop().unwrap();
        let mut buf = [0u8; 5];
        third.stream.read_exact(&mut buf).await.unwrap();
        assert_eq!(&buf, b"third", "the waiting connection was not reset");
    });
}

#[test]
fn trusted_proxies_reads_the_key_and_names_the_first_bad_entry() {
    let proxies = trusted_proxies(["10.0.0.0/8", "192.0.2.7", "fd00::/8"]).unwrap();
    assert_eq!(proxies.ranges().len(), 3);
    assert!(proxies.contains("10.1.2.3".parse().unwrap()));
    assert!(!proxies.contains("11.0.0.1".parse().unwrap()));
    assert!(trusted_proxies(Vec::<String>::new()).unwrap().is_empty());

    let err = trusted_proxies(["10.0.0.0/8", "10.0.0.1/8", "nonsense"]).unwrap_err();
    assert_eq!(err.index, 1);
    let text = err.to_string();
    assert!(text.contains(TRUSTED_PROXIES_KEY), "{text}");
    assert!(text.contains("entry 2"), "{text}");
    assert!(text.contains("10.0.0.1/8"), "{text}");
    assert_eq!(TRUSTED_PROXIES_KEY, "server.trusted_proxies");
}

/// Answers with the client the head resolved: `ip host scheme`.
struct WhoAmI;

impl Handler for WhoAmI {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let c = request.head.client();
        let body = format!("{} {} {}", c.ip, c.host, c.scheme.as_str());
        Response::full(Status::OK, HeaderList::new(), Bytes::from(body)).ok()
    }
    async fn refuse<'r>(&'r self, _refusal: Refusal<'r>) -> Option<Response> {
        Response::full(Status::BAD_REQUEST, HeaderList::new(), Bytes::new()).ok()
    }
}

fn forwarded_request() -> MemoryRequest {
    MemoryRequest::get("/")
        .header("host", "app.test")
        .header("x-forwarded-for", "203.0.113.5")
        .header("x-forwarded-host", "public.example")
        .header("x-forwarded-proto", "https")
}

#[test]
fn a_forwarded_header_from_outside_the_trusted_ranges_is_ignored() {
    let proxies = trusted_proxies(["10.0.0.0/8"]).unwrap();
    let outside = MemoryTransport::new()
        .with_peer("192.0.2.9:5000".parse().unwrap())
        .with_proxies(proxies.clone());
    let r = futures_block_on(outside.exchange(&WhoAmI, forwarded_request()));
    assert_eq!(r.body_bytes(), b"192.0.2.9 app.test http");
    // Both families from an untrusted peer: still nothing is read, and the
    // request is served, not refused.
    let both = forwarded_request().header("forwarded", "for=198.51.100.1");
    let r = futures_block_on(outside.exchange(&WhoAmI, both));
    assert_eq!(r.refused, None);
    assert_eq!(r.body_bytes(), b"192.0.2.9 app.test http");

    let inside = MemoryTransport::new()
        .with_peer("10.1.2.3:5000".parse().unwrap())
        .with_proxies(proxies);
    let r = futures_block_on(inside.exchange(&WhoAmI, forwarded_request()));
    assert_eq!(r.body_bytes(), b"203.0.113.5 public.example https");
}

#[test]
fn a_real_connection_from_outside_the_ranges_keeps_its_own_address() {
    for (ranges, trusted) in [(&["10.0.0.0/8"][..], false), (&["127.0.0.1"][..], true)] {
        local(async move {
            let mut config = ListenConfig::new(loopback(), workers(1));
            config.proxies = trusted_proxies(ranges).unwrap();
            let listeners = Listeners::bind(&config).unwrap();
            let addr = listeners.local_addr();
            let shutdown = Shutdown::new(ShutdownConfig::default());
            let worker = shutdown.worker();
            let (kept, _loops) = serve_here(listeners, &worker.drain());
            let _client = TcpStream::connect(addr).await.unwrap();
            eventually("the connection is accepted", || kept.borrow().len() == 1).await;
            let (_, accepted) = kept.borrow_mut().pop().unwrap();
            let fields = [
                HeaderField::new("host", b"app.test").unwrap(),
                HeaderField::new("x-forwarded-for", b"203.0.113.5").unwrap(),
            ];
            let parts = HeadParts::new(
                "GET",
                "/",
                None,
                Version::Http11,
                "app.test",
                Headers::from_fields(&fields),
            );
            let head = RequestHead::new(parts, &accepted.info, &accepted.proxies).unwrap();
            let expected: IpAddr = if trusted {
                "203.0.113.5".parse().unwrap()
            } else {
                IpAddr::V4(Ipv4Addr::LOCALHOST)
            };
            assert_eq!(head.client().ip, expected, "ranges {ranges:?}");
            assert_eq!(head.client().forwarded, trusted);
        });
    }
}

/// Polls a future that needs no reactor to completion.
fn futures_block_on<F: std::future::Future>(f: F) -> F::Output {
    let mut f = std::pin::pin!(f);
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    loop {
        if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

const TOKEN: &str = "0123456789abcdefXYZ-._~+/==";

#[test]
fn an_operational_token_is_at_least_sixteen_token68_characters() {
    assert!(OpsToken::new(TOKEN).is_ok());
    assert!(OpsToken::new("abcdefghijklmnop").is_ok());
    assert_eq!(
        OpsToken::new("abcdefghijklmno").unwrap_err(),
        OpsTokenError::TooShort { len: 15 }
    );
    assert_eq!(
        OpsToken::new("").unwrap_err(),
        OpsTokenError::TooShort { len: 0 }
    );
    assert_eq!(
        OpsToken::new("abcdefgh ijklmnopq").unwrap_err(),
        OpsTokenError::Character { position: 8 }
    );
    assert_eq!(
        OpsToken::new("abcdefgh=ijklmnopq").unwrap_err(),
        OpsTokenError::Character { position: 8 },
        "`=` only at the end"
    );
    assert_eq!(
        OpsToken::new("================").unwrap_err(),
        OpsTokenError::Character { position: 0 }
    );
    assert!(OpsToken::new("abcdéfghijklmnopq").is_err());
    let debug = format!("{:?}", OpsToken::new(TOKEN).unwrap());
    assert!(!debug.contains("0123456789"), "{debug}");
}

#[test]
fn the_operational_listener_binds_the_loopback_address_unless_configured() {
    let token = OpsToken::new(TOKEN).unwrap();
    let config = OpsConfig::new(token.clone());
    assert_eq!(
        config.addr,
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), DEFAULT_OPS_PORT)
    );
    let mut config = OpsConfig::new(token);
    config.addr = loopback();
    let ops = OpsListener::bind(&config).unwrap();
    assert!(ops.local_addr().ip().is_loopback());
    assert_ne!(ops.local_addr().port(), 0);
    assert!(
        !ops.reuses_port().unwrap(),
        "no other socket may share its port"
    );
}

#[test]
fn the_operational_listener_accepts_and_stops_like_any_other() {
    local(async {
        let mut config = OpsConfig::new(OpsToken::new(TOKEN).unwrap());
        config.addr = loopback();
        let ops = OpsListener::bind(&config).unwrap();
        let addr = ops.local_addr();
        let shutdown = Shutdown::new(ShutdownConfig::default());
        let worker = shutdown.worker();
        let drain = worker.drain();
        let _run = tokio::task::spawn_local(worker.run());
        let kept: Rc<RefCell<Vec<Accepted>>> = Rc::default();
        let k = kept.clone();
        let accept =
            tokio::task::spawn_local(ops.accept_loop(drain, move |a| k.borrow_mut().push(a)));
        let _client = TcpStream::connect(addr).await.unwrap();
        eventually("the connection is accepted", || kept.borrow().len() == 1).await;
        {
            let kept = kept.borrow();
            assert!(kept[0].proxies.is_empty(), "never trusts a proxy");
            assert_eq!(kept[0].info.scheme, Scheme::Http);
        }
        shutdown.stop();
        let report = accept.await.unwrap().unwrap();
        assert_eq!(report.accepted, 1);
        assert!(TcpStream::connect(addr).await.is_err());
    });
}

/// Counts the requests that reach it.
#[derive(Default)]
struct Counted {
    served: std::cell::Cell<usize>,
}

impl Handler for Counted {
    async fn serve<'r>(&'r self, _request: Request<'r>) -> Option<Response> {
        self.served.set(self.served.get() + 1);
        Response::full(
            Status::OK,
            HeaderList::new(),
            Bytes::from_static(b"metrics"),
        )
        .ok()
    }
    async fn refuse<'r>(&'r self, _refusal: Refusal<'r>) -> Option<Response> {
        Response::full(Status::BAD_REQUEST, HeaderList::new(), Bytes::new()).ok()
    }
}

#[test]
fn every_operational_request_without_the_token_is_answered_401() {
    let guarded = RequireToken::new(Counted::default(), OpsToken::new(TOKEN).unwrap());
    let transport = MemoryTransport::new();
    let get = || MemoryRequest::get("/metrics").header("host", "ops");
    let refused = [
        get(),
        get().header("authorization", "Bearer wrong-token-0000000000"),
        get().header("authorization", format!("Basic {TOKEN}")),
        get().header("authorization", format!("Bearer {TOKEN}x")),
        get().header(
            "authorization",
            format!("Bearer {}", &TOKEN[..TOKEN.len() - 1]),
        ),
        get().header("authorization", format!("Bearer{TOKEN}")),
        get()
            .header("authorization", format!("Bearer {TOKEN}"))
            .header("authorization", format!("Bearer {TOKEN}")),
    ];
    for (i, request) in refused.into_iter().enumerate() {
        let r = futures_block_on(transport.exchange(&guarded, request));
        assert_eq!(r.status.map(|s| s.code()), Some(401), "case {i}");
        assert_eq!(
            r.headers.get("www-authenticate").map(|v| v.as_bytes()),
            Some(&b"Bearer"[..])
        );
        assert_eq!(
            r.headers.get("cache-control").map(|v| v.as_bytes()),
            Some(&b"no-store"[..])
        );
        assert!(r.body.is_empty());
    }
    assert_eq!(
        guarded.inner().served.get(),
        0,
        "the guarded handler never ran"
    );

    for scheme in ["Bearer", "bearer", "BEARER"] {
        let request = get().header("authorization", format!("{scheme} {TOKEN}"));
        let r = futures_block_on(transport.exchange(&guarded, request));
        assert_eq!(r.status, Some(Status::OK), "{scheme}");
        assert_eq!(r.body_bytes(), b"metrics");
    }
    assert_eq!(guarded.inner().served.get(), 3);
}

#[test]
fn an_operational_refusal_goes_to_the_guarded_handler() {
    let guarded = RequireToken::new(Counted::default(), OpsToken::new(TOKEN).unwrap());
    let transport = MemoryTransport::new();
    // No `Host`: refused at step 1 of §12.5, before any credential is read.
    let r = futures_block_on(transport.exchange(&guarded, MemoryRequest::get("/metrics")));
    assert_eq!(r.refused, Some(RefusalCause::Malformed));
    assert_eq!(r.status, Some(Status::BAD_REQUEST));
}

#[test]
fn an_ops_listener_hands_out_its_guard() {
    let mut config = OpsConfig::new(OpsToken::new(TOKEN).unwrap());
    config.addr = loopback();
    let ops = OpsListener::bind(&config).unwrap();
    let guarded = ops.guard(Counted::default());
    let transport = MemoryTransport::new();
    let r = futures_block_on(
        transport.exchange(&guarded, MemoryRequest::get("/").header("host", "ops")),
    );
    assert_eq!(r.status.map(|s| s.code()), Some(401));
    let r = futures_block_on(
        transport.exchange(
            &guarded,
            MemoryRequest::get("/")
                .header("host", "ops")
                .header("authorization", format!("Bearer {TOKEN}")),
        ),
    );
    assert_eq!(r.status, Some(Status::OK));
}
