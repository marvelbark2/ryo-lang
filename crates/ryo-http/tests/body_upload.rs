//! What the server's process holds at its peak while it streams in 1 GiB
//! (§12.4(8)), for each driver. The client is another process: this same test
//! binary, run again.

#[path = "body_net.rs"]
mod net;

use std::io::{Read, Write};
use std::net::SocketAddr;
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use bytes::Bytes;
use net::{Proto, run_for, serve, text};
use ryo_http::api::{Handler, Refusal, Request, Response, Status};
use ryo_http::body::Incoming;

const GIB: u64 = 1 << 30;
const CEILING_KIB: u64 = 64 * 1024;
/// Names what the client process has to do: `<kind> <address>`.
const ROLE: &str = "RYO_BODY_UPLOAD_CLIENT";

/// Reads the body as it arrives, checks both ends of each chunk against the
/// pattern, and answers the length.
struct Count;

impl Handler for Count {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let mut stream = Incoming::admit(request.body, 2 * GIB).ok()?.stream();
        let mut at = 0;
        while let Some(chunk) = stream.chunk().await {
            let chunk = chunk.ok()?;
            let last = chunk.len() - 1;
            assert_eq!(chunk[0], pattern(at));
            assert_eq!(chunk[last], pattern(at + last as u64));
            at += chunk.len() as u64;
        }
        assert_eq!(at, stream.received());
        Some(text(Status::OK, at.to_string()))
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        Some(text(Status::BAD_REQUEST, "refused"))
    }
}

const BLOCK: usize = 64 * 1024;

/// Byte `at` of the upload.
fn pattern(at: u64) -> u8 {
    (at % BLOCK as u64 % 251) as u8
}

fn block() -> Vec<u8> {
    (0..BLOCK as u64).map(pattern).collect()
}

/// Resident memory of this process in KiB, now.
fn resident_kib() -> u64 {
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps runs");
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

/// The most resident memory this process ever had, in KiB: Linux keeps it.
fn peak_kib() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    line.split_whitespace().nth(1)?.parse().ok()
}

/// Samples resident memory on a thread of its own, for systems that do not
/// keep the peak.
struct Sampler {
    stop: Arc<AtomicBool>,
    most: Arc<AtomicU64>,
    thread: std::thread::JoinHandle<()>,
}

impl Sampler {
    fn start() -> Sampler {
        let (stop, most) = (
            Arc::new(AtomicBool::new(false)),
            Arc::new(AtomicU64::new(0)),
        );
        let (s, m) = (stop.clone(), most.clone());
        let thread = std::thread::spawn(move || {
            while !s.load(Ordering::Relaxed) {
                m.fetch_max(resident_kib(), Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(20));
            }
        });
        Sampler { stop, most, thread }
    }

    fn finish(self) -> u64 {
        self.stop.store(true, Ordering::Relaxed);
        self.thread.join().unwrap();
        self.most.load(Ordering::Relaxed)
    }
}

fn client(kind: &str, addr: SocketAddr) -> Child {
    Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "the_client_process", "--ignored", "--nocapture"])
        .env(ROLE, format!("{kind} {addr}"))
        .stdout(Stdio::piped())
        .spawn()
        .unwrap()
}

/// One upload; the peak of this process so far, in KiB.
fn upload(kind: &'static str, proto: Proto) -> u64 {
    let sampler = peak_kib().is_none().then(Sampler::start);
    let start = Instant::now();
    run_for(Duration::from_secs(300), async {
        let addr = serve(proto, Rc::new(Count));
        let mut child = client(kind, addr);
        let output = tokio::task::spawn_blocking(move || {
            let mut out = String::new();
            child
                .stdout
                .take()
                .unwrap()
                .read_to_string(&mut out)
                .unwrap();
            assert!(child.wait().unwrap().success());
            out
        })
        .await
        .unwrap();
        assert!(
            output.contains(&format!("answer: {GIB}\n")),
            "{kind}: {output}"
        );
    });
    let peak = match sampler {
        Some(sampler) => sampler.finish(),
        None => peak_kib().unwrap(),
    };
    println!("{kind}: 1 GiB in {:.1?}, peak {peak} KiB", start.elapsed());
    peak
}

#[test]
fn an_upload_of_1_gib_stays_below_64_mib() {
    // In one test, one after another: the peak is the process's.
    for (kind, proto) in [
        ("h1-declared", Proto::H1),
        ("h1-chunked", Proto::H1),
        ("h2", Proto::H2),
    ] {
        let peak = upload(kind, proto);
        assert!(peak < CEILING_KIB, "{kind}: {peak} KiB");
    }
}

/// Not a test by itself: does nothing unless the test above started it.
#[test]
#[ignore = "the client process of the upload test, which starts it itself"]
fn the_client_process() {
    let Ok(role) = std::env::var(ROLE) else {
        return;
    };
    let (kind, addr) = role.split_once(' ').unwrap();
    let addr: SocketAddr = addr.parse().unwrap();
    let answer = match kind {
        "h1-declared" => h1_client(addr, false),
        "h1-chunked" => h1_client(addr, true),
        "h2" => h2_client(addr),
        other => panic!("unknown client {other}"),
    };
    println!("answer: {answer}");
}

fn h1_client(addr: SocketAddr, chunked: bool) -> String {
    let mut stream = std::net::TcpStream::connect(addr).unwrap();
    let framing = if chunked {
        "transfer-encoding: chunked".to_owned()
    } else {
        format!("content-length: {GIB}")
    };
    let head =
        format!("POST / HTTP/1.1\r\nhost: example.com\r\nconnection: close\r\n{framing}\r\n\r\n");
    stream.write_all(head.as_bytes()).unwrap();
    let mut piece = block();
    if chunked {
        piece.splice(0..0, *b"10000\r\n");
        piece.extend_from_slice(b"\r\n");
    }
    for _ in 0..GIB / BLOCK as u64 {
        stream.write_all(&piece).unwrap();
    }
    if chunked {
        stream.write_all(b"0\r\n\r\n").unwrap();
    }
    let mut response = String::new();
    stream.read_to_string(&mut response).unwrap();
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    response.split_once("\r\n\r\n").unwrap().1.to_owned()
}

fn h2_client(addr: SocketAddr) -> String {
    run_for(Duration::from_secs(300), async {
        let stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let (requests, connection) = h2::client::handshake(stream).await.unwrap();
        tokio::task::spawn_local(connection);
        let request = http::Request::post("http://example.com/").body(()).unwrap();
        let mut requests = requests.ready().await.unwrap();
        let (response, mut body) = requests.send_request(request, false).unwrap();
        let block = Bytes::from(block());
        let mut left = GIB;
        let mut rest = block.clone();
        while left > 0 {
            body.reserve_capacity(rest.len());
            let room = std::future::poll_fn(|cx| body.poll_capacity(cx)).await;
            let n = room.unwrap().unwrap().min(rest.len());
            left -= n as u64;
            body.send_data(rest.split_to(n), left == 0).unwrap();
            if rest.is_empty() {
                rest = block.clone();
            }
        }
        let mut body = response.await.unwrap().into_body();
        let mut answer = Vec::new();
        while let Some(data) = body.data().await {
            answer.extend_from_slice(&data.unwrap());
        }
        String::from_utf8(answer).unwrap()
    })
}
