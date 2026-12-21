//! Shutdown (§11.8) on real loopback sockets, with worker threads, the
//! system clock and a small line protocol standing in for HTTP: a client
//! sends its request number and a newline; the server opens an exchange,
//! works, answers `done <n>` and closes. Each handler starts its work when
//! it hears that shutdown has begun, so every request is in flight at that
//! moment however long the clients took to connect.

mod serving;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::num::NonZeroUsize;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use ryo_http::listen::{AcceptReport, Accepted, ListenConfig, Listeners};
use ryo_http::shutdown::{Drain, DrainReport, Shutdown, ShutdownConfig};
use serving::local;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

/// What the server's handlers counted, across every worker.
#[derive(Default)]
struct Counters {
    opened: AtomicUsize,
    answered: AtomicUsize,
    cancelled: AtomicUsize,
    loops_ended: AtomicUsize,
}

/// How long the handler of request `n` works once shutdown has begun.
type Work = fn(u32) -> Duration;

/// Reads one request line; `None` if the client closed first.
async fn read_request(stream: &mut TcpStream) -> Option<u32> {
    let mut line = Vec::with_capacity(16);
    let mut byte = [0u8; 1];
    loop {
        match stream.read(&mut byte).await {
            Ok(1) if byte[0] == b'\n' => break,
            Ok(1) => line.push(byte[0]),
            _ => return None,
        }
    }
    std::str::from_utf8(&line).ok()?.parse().ok()
}

/// A connection driver, as a protocol driver uses the drain: an idle
/// connection is closed when stopping begins; a request runs as an
/// exchange (which learns the end of the grace period from its events)
/// until it answers, or until cancellation, when it unwinds without
/// answering (§11.5(4)).
async fn drive(accepted: Accepted, drain: Drain, work: Work, counters: Arc<Counters>) {
    let Accepted {
        mut stream, guard, ..
    } = accepted;
    let request = tokio::select! {
        biased;
        r = read_request(&mut stream) => r,
        _ = drain.stopping() => None,
    };
    let Some(n) = request else {
        drop(guard);
        return;
    };
    let (exchange, events) = drain.exchange();
    counters.opened.fetch_add(1, SeqCst);
    let deadline = events.shutdown().await;
    assert_eq!(Some(deadline), drain.deadline());
    tokio::select! {
        _ = tokio::time::sleep(work(n)) => {
            let _ = stream.write_all(format!("done {n}\n").as_bytes()).await;
            let _ = stream.shutdown().await;
            counters.answered.fetch_add(1, SeqCst);
        }
        _ = events.closed() => {
            counters.cancelled.fetch_add(1, SeqCst);
        }
    }
    drop(exchange);
    drop(guard);
}

type Worker = JoinHandle<(DrainReport, AcceptReport)>;

/// Binds `workers` per-worker sockets on loopback and starts a thread for
/// each, with its own single-threaded executor.
fn start(
    shutdown: &Shutdown,
    workers: usize,
    work: Work,
) -> (SocketAddr, Arc<Counters>, Vec<Worker>) {
    let config = ListenConfig::new(
        SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0),
        NonZeroUsize::new(workers).unwrap(),
    );
    let listeners = Listeners::bind(&config).unwrap();
    let addr = listeners.local_addr();
    let counters = Arc::new(Counters::default());
    let threads = listeners
        .into_workers()
        .into_iter()
        .map(|listener| {
            let shutdown = shutdown.clone();
            let counters = counters.clone();
            std::thread::spawn(move || {
                local(async move {
                    let worker = shutdown.worker();
                    let drain = worker.drain();
                    let run = tokio::task::spawn_local(worker.run());
                    let (d, c) = (drain.clone(), counters.clone());
                    let accepted = listener
                        .accept_loop(drain, move |a| {
                            tokio::task::spawn_local(drive(a, d.clone(), work, c.clone()));
                        })
                        .await
                        .unwrap();
                    counters.loops_ended.fetch_add(1, SeqCst);
                    (run.await.unwrap(), accepted)
                })
            })
        })
        .collect();
    (addr, counters, threads)
}

/// Raises this process's soft limit on open descriptors to at least
/// `needed`, if the hard limit allows: each request here holds two.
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

/// Waits (in real time, up to ten seconds) until `cond` holds.
async fn eventually(what: &str, cond: impl Fn() -> bool) {
    for _ in 0..1000 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("timed out waiting until {what}");
}

/// Connects `count` clients, each sending its number; returns their
/// readers, each yielding what the server sent before closing.
async fn send_requests(
    addr: SocketAddr,
    count: u32,
) -> Vec<tokio::task::JoinHandle<std::io::Result<String>>> {
    let mut readers = Vec::with_capacity(count as usize);
    for n in 0..count {
        let mut stream = TcpStream::connect(addr).await.unwrap();
        stream.write_all(format!("{n}\n").as_bytes()).await.unwrap();
        readers.push(tokio::task::spawn_local(async move {
            let mut answer = String::new();
            stream.read_to_string(&mut answer).await.map(|_| answer)
        }));
    }
    readers
}

fn join(workers: Vec<Worker>) -> Vec<(DrainReport, AcceptReport)> {
    workers.into_iter().map(|w| w.join().unwrap()).collect()
}

#[test]
fn a_shutdown_during_1000_requests_in_flight_on_loopback_completes_them_all() {
    const REQUESTS: u32 = 1000;
    raise_descriptor_limit(2 * u64::from(REQUESTS) + 256);
    let grace = Duration::from_secs(20);
    let shutdown = Shutdown::new(ShutdownConfig::with_grace(grace));
    // Work after shutdown has begun: 50 to 850 ms.
    let (addr, counters, workers) = start(&shutdown, 2, |n| {
        Duration::from_millis(50 + u64::from(n % 801))
    });

    let (deadline, all_answered) = local(async {
        let readers = send_requests(addr, REQUESTS).await;
        eventually("every request is in flight", || {
            counters.opened.load(SeqCst) == REQUESTS as usize
        })
        .await;
        assert_eq!(counters.answered.load(SeqCst), 0, "none has finished yet");

        let deadline = shutdown.stop();
        eventually("every accept loop has ended", || {
            counters.loops_ended.load(SeqCst) == 2
        })
        .await;
        let refused = TcpStream::connect(addr).await.unwrap_err();
        assert_eq!(refused.kind(), std::io::ErrorKind::ConnectionRefused);

        for (n, reader) in readers.into_iter().enumerate() {
            assert_eq!(reader.await.unwrap().unwrap(), format!("done {n}\n"));
        }
        (deadline, Instant::now())
    });
    assert!(
        all_answered < deadline,
        "every answer came within the grace period"
    );
    assert_eq!(counters.answered.load(SeqCst), REQUESTS as usize);
    assert_eq!(counters.cancelled.load(SeqCst), 0);

    let reports = join(workers);
    let mut completed = 0;
    let mut accepted = 0;
    for (drain, accept) in &reports {
        assert!(drain.within_grace, "{drain:?}");
        assert!(drain.finished_at <= deadline);
        assert_eq!(drain.deadline, deadline);
        assert_eq!(drain.cancelled, 0);
        assert_eq!(drain.abandoned_exchanges, 0);
        assert_eq!(drain.abandoned_connections, 0);
        assert!(accept.accepted > 0, "the kernel gave each worker a share");
        completed += drain.completed_in_grace;
        accepted += accept.accepted;
    }
    assert_eq!(completed, REQUESTS as usize);
    assert_eq!(accepted, u64::from(REQUESTS));
}

#[test]
fn requests_still_working_when_the_grace_period_ends_are_cancelled_unanswered() {
    let grace = Duration::from_millis(500);
    let shutdown = Shutdown::new(ShutdownConfig::with_grace(grace));
    // Even requests finish quickly; odd ones would take a minute.
    let (addr, counters, workers) = start(&shutdown, 2, |n| {
        if n % 2 == 0 {
            Duration::from_millis(100)
        } else {
            Duration::from_secs(60)
        }
    });
    let (stopped, deadline, ended) = local(async {
        let readers = send_requests(addr, 100).await;
        eventually("every request is in flight", || {
            counters.opened.load(SeqCst) == 100
        })
        .await;
        let stopped = Instant::now();
        let deadline = shutdown.stop();
        for (n, reader) in readers.into_iter().enumerate() {
            let answer = reader.await.unwrap().unwrap_or_default();
            if n % 2 == 0 {
                assert_eq!(answer, format!("done {n}\n"));
            } else {
                assert_eq!(answer, "", "a cancelled request is not answered");
            }
        }
        (stopped, deadline, Instant::now())
    });
    assert!(
        ended >= deadline,
        "cancellation waited for the grace period"
    );
    assert!(
        ended - stopped < Duration::from_secs(5),
        "and came soon after it"
    );
    assert_eq!(counters.answered.load(SeqCst), 50);
    assert_eq!(counters.cancelled.load(SeqCst), 50);

    let reports = join(workers);
    let completed: usize = reports.iter().map(|(d, _)| d.completed_in_grace).sum();
    let cancelled: usize = reports.iter().map(|(d, _)| d.cancelled).sum();
    assert_eq!((completed, cancelled), (50, 50));
    for (drain, _) in &reports {
        if drain.cancelled > 0 {
            assert!(!drain.within_grace);
        }
        assert_eq!(
            drain.abandoned_exchanges, 0,
            "every cancelled request unwound"
        );
        assert!(drain.finished_at >= drain.deadline || drain.cancelled == 0);
    }
}

#[test]
fn idle_connections_are_closed_when_stopping_begins() {
    let shutdown = Shutdown::new(ShutdownConfig::with_grace(Duration::from_secs(30)));
    let (addr, counters, workers) = start(&shutdown, 2, |_| Duration::ZERO);
    let (deadline, closed_at) = local(async {
        let mut idle = Vec::new();
        for _ in 0..20 {
            idle.push(TcpStream::connect(addr).await.unwrap());
        }
        // Let both workers accept them.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let deadline = shutdown.stop();
        for mut client in idle {
            let mut rest = Vec::new();
            let n = client.read_to_end(&mut rest).await.unwrap_or(0);
            assert_eq!(n, 0, "closed without an answer: there was no request");
        }
        (deadline, Instant::now())
    });
    assert!(
        closed_at + Duration::from_secs(25) < deadline,
        "closed at once, not at the end of the grace period"
    );
    assert_eq!(counters.opened.load(SeqCst), 0);
    for (drain, accept) in join(workers) {
        assert!(drain.within_grace);
        assert_eq!(drain.completed_in_grace, 0);
        assert!(drain.finished_at < deadline);
        let _ = accept;
    }
}
