//! h2spec against the HTTP/2 driver, when the environment variable
//! `H2SPEC` names the binary (it is not part of the build):
//!
//! ```text
//! H2SPEC=path/to/h2spec cargo test -p ryo-http --test h2spec -- --ignored --nocapture
//! ```
//!
//! The test passes only if h2spec ran and passed: every group it runs
//! (generic, HPACK and HTTP/2, which holds the framing of RFC 9113 §4,
//! streams in §5 and flow control in §6.9) with no failure and no case
//! skipped, as its exit status and its summary line both say. Run under
//! `--ignored` without `H2SPEC`, it fails rather than pass without
//! running. Every failure is printed by group and section first.

use std::net::SocketAddr;
use std::process::Command;
use std::rc::Rc;

use bytes::Bytes;
use ryo_http::api::{
    ConnectionInfo, Handler, HeaderList, Refusal, Request, Response, Scheme, Status,
};
use ryo_http::limits::ConnectionConfig;

/// Reads the body and answers 200, or the refusal's 400.
struct Echo;

impl Handler for Echo {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let mut body = request.body;
        let mut n = 0;
        while let Some(chunk) = body.chunk().await {
            match chunk {
                Ok(c) => n += c.len(),
                Err(_) => {
                    return Response::full(Status::BAD_REQUEST, HeaderList::new(), Bytes::new())
                        .ok();
                }
            }
        }
        Response::full(
            Status::OK,
            HeaderList::new(),
            Bytes::from(format!("read {n}")),
        )
        .ok()
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        Response::full(
            Status::BAD_REQUEST,
            HeaderList::new(),
            Bytes::from_static(b"refused"),
        )
        .ok()
    }
}

/// Serves HTTP/2 with prior knowledge on a loopback port, on its own
/// thread, until the process ends.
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
            let handler = Rc::new(Echo);
            let config = Rc::new(ConnectionConfig::default());
            let mut id = 0;
            loop {
                let (socket, peer) = listener.accept().await.unwrap();
                id += 1;
                let (handler, config) = (handler.clone(), config.clone());
                tokio::task::spawn_local(async move {
                    let info = ConnectionInfo::new(id, peer, addr, Scheme::Http);
                    ryo_http::h2::serve(socket, &info, &config, &*handler, std::future::pending())
                        .await;
                });
            }
        });
    });
    rx.recv().unwrap()
}

#[test]
#[ignore = "needs the h2spec binary, named by H2SPEC"]
fn h2spec_passes() {
    let bin = std::env::var_os("H2SPEC")
        .expect("H2SPEC names the h2spec binary: without it h2spec cannot run");
    let addr = server();
    let out = Command::new(bin)
        .args([
            "-h",
            "127.0.0.1",
            "-p",
            &addr.port().to_string(),
            "--timeout",
            "3",
        ])
        .output()
        .expect("h2spec runs");
    let text = String::from_utf8_lossy(&out.stdout);
    if std::env::var_os("H2SPEC_VERBOSE").is_some() {
        println!("{text}");
    }
    // The summary after "Failures:" repeats the outline down to each
    // failed case: a group heading at the margin ("Hypertext Transfer
    // Protocol Version 2 (HTTP/2)"), numbered sections indented under it
    // ("    6.9.1. The Flow-Control Window"), and "× n: description". It
    // is parsed only to print the failures.
    let summary = text.split("Failures:").nth(1).unwrap_or("");
    let (mut group, mut section) = ("", String::new());
    let mut failures = Vec::new();
    for line in summary.lines() {
        let t = line.trim();
        if !line.starts_with(' ') && !t.is_empty() {
            group = if t.starts_with("Generic") {
                "generic"
            } else if t.starts_with("HPACK") {
                "hpack"
            } else if t.starts_with("Hypertext") {
                "http2"
            } else {
                group
            };
        } else if t.starts_with(|c: char| c.is_ascii_digit()) {
            section = t
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_end_matches('.')
                .to_owned();
        } else if let Some(rest) = t.strip_prefix('×') {
            failures.push(format!("{group}/{section}: {}", rest.trim()));
        }
    }
    // "146 tests, 146 passed, 0 skipped, 0 failed".
    let totals = text
        .lines()
        .rev()
        .find(|l| l.contains("tests,"))
        .unwrap_or("")
        .trim();
    println!("h2spec: {totals}");
    for f in &failures {
        println!("  failed: {f}");
    }
    let count = |what: &str| -> Option<u64> {
        totals
            .split(',')
            .map(str::trim)
            .find_map(|part| part.strip_suffix(what)?.trim().parse().ok())
    };
    let (tests, failed, skipped) = (count("tests"), count("failed"), count("skipped"));
    assert!(
        tests.is_some_and(|n| n > 0),
        "h2spec ran no test, or printed no summary (exit {:?}):\n{text}\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(failed, Some(0), "h2spec failures: {failures:#?}");
    // A skipped case is one whose precondition the server did not meet, so
    // it tested nothing: none is accepted.
    assert_eq!(
        skipped,
        Some(0),
        "h2spec skipped cases (run with H2SPEC_VERBOSE=1 to see which):\n{totals}"
    );
    assert!(
        out.status.success(),
        "h2spec exited with {:?}: {failures:#?}\n{}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
}
