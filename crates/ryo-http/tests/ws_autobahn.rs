//! The Autobahn test suite against the WebSocket connection over the
//! HTTP/1.1 driver, when the environment variable `AUTOBAHN` names its
//! `wstest` program (it is not part of the build):
//!
//! ```text
//! AUTOBAHN=path/to/wstest cargo test -p ryo-http --test ws_autobahn -- --ignored --nocapture
//! ```
//!
//! The suite is the client (its mode `fuzzingclient`) and the server under
//! test an echo. Sections 12 and 13 are left out: they test compression,
//! which is an extension, and this server negotiates none. The test passes
//! only if every other case ran and passed, in its behaviour and in the way
//! its connection closed; the result is printed by section. Run under
//! `--ignored` without `AUTOBAHN`, it fails rather than pass without
//! running.
//!
//! `AUTOBAHN_CASES` narrows the run, as in `AUTOBAHN_CASES=6.*,7.1.5`, and
//! `AUTOBAHN_REPORTS` names a directory to keep the suite's reports in.

mod ws_support;

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::Command;

use ryo_http::ws::Config;
use serde_json::{Value, json};
use ws_support::net::{Proto, Route, serve};
use ws_support::run;

/// The cases of the sections run, in version 25.10.1 of the suite.
const CASES: usize = 301;

const SECTIONS: [(u32, &str); 9] = [
    (1, "framing"),
    (2, "pings and pongs"),
    (3, "reserved bits"),
    (4, "opcodes"),
    (5, "fragmentation"),
    (6, "UTF-8"),
    (7, "closing"),
    (9, "limits and performance"),
    (10, "autofragmentation"),
];

/// An echo on a loopback port, on its own thread, until the process ends.
fn server() -> SocketAddr {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        run_for_ever(async move {
            // The largest message of section 9 is 16 MiB.
            let route = Route::echo(Config::new(64 << 20));
            let server = serve(Proto::H1, &route).await;
            tx.send(server.addr).unwrap();
            std::future::pending::<()>().await;
        });
    });
    rx.recv().unwrap()
}

/// Like [`run`], which ends a test after a minute, for a server that lasts.
fn run_for_ever(f: impl Future<Output = ()>) {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    tokio::task::LocalSet::new().block_on(&rt, f);
}

/// A directory for the suite's files, removed with it unless it was named.
struct Reports {
    dir: PathBuf,
    kept: bool,
}

impl Reports {
    fn new() -> Reports {
        let (dir, kept) = match std::env::var_os("AUTOBAHN_REPORTS") {
            Some(dir) => (PathBuf::from(dir), true),
            None => {
                let name = format!("ryo-autobahn-{}", std::process::id());
                (std::env::temp_dir().join(name), false)
            }
        };
        std::fs::create_dir_all(&dir).unwrap();
        Reports { dir, kept }
    }
}

impl Drop for Reports {
    fn drop(&mut self) {
        if !self.kept {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
}

/// `1.2.10` as numbers, so that cases sort as they are numbered.
fn number(case: &str) -> Vec<u32> {
    case.split('.').map(|n| n.parse().unwrap_or(0)).collect()
}

#[test]
#[ignore = "needs the Autobahn test suite, its program named by AUTOBAHN"]
fn autobahn_passes() {
    let bin = std::env::var_os("AUTOBAHN")
        .expect("AUTOBAHN names the suite's wstest program: without it the suite cannot run");
    let only = std::env::var("AUTOBAHN_CASES").ok();
    let cases: Vec<&str> = only.as_deref().unwrap_or("*").split(',').collect();
    let addr = server();
    let reports = Reports::new();
    let spec = json!({
        "outdir": reports.dir.join("servers"),
        "servers": [{ "agent": "ryo", "url": format!("ws://{addr}/ws") }],
        "cases": cases,
        "exclude-cases": ["12.*", "13.*"],
        "exclude-agent-cases": {},
    });
    let spec_file = reports.dir.join("fuzzingclient.json");
    std::fs::write(&spec_file, spec.to_string()).unwrap();
    let out = Command::new(bin)
        .args(["--mode", "fuzzingclient", "--spec"])
        .arg(&spec_file)
        .output()
        .expect("the suite runs");
    let log = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(out.status.success(), "wstest failed:\n{log}");
    let index = std::fs::read_to_string(reports.dir.join("servers").join("index.json"))
        .unwrap_or_else(|e| panic!("the suite wrote no index ({e}):\n{log}"));
    let index: Value = serde_json::from_str(&index).unwrap();
    let results: BTreeMap<Vec<u32>, (&str, &str, &str)> = index["ryo"]
        .as_object()
        .expect("the results of the one server tested")
        .iter()
        .map(|(case, r)| {
            let what = |key: &str| r[key].as_str().unwrap_or("missing");
            (
                number(case),
                (case.as_str(), what("behavior"), what("behaviorClose")),
            )
        })
        .collect();

    // A case that only informs has no right answer; a case answered later
    // than it could be (NON-STRICT) is not passed.
    let passed = |r: &str| matches!(r, "OK" | "INFORMATIONAL");
    let mut failures = Vec::new();
    for (section, title) in SECTIONS {
        let mut count: BTreeMap<&str, usize> = BTreeMap::new();
        for (case, behavior, close) in results
            .iter()
            .filter(|(n, _)| n[0] == section)
            .map(|(_, r)| r)
        {
            *count.entry(behavior).or_default() += 1;
            if !passed(behavior) || !passed(close) {
                failures.push(format!("{case}: {behavior}, closing {close}"));
            }
        }
        let count: Vec<String> = count.iter().map(|(r, n)| format!("{n} {r}")).collect();
        println!(
            "autobahn section {section:>2} ({title}): {}",
            count.join(", ")
        );
    }
    println!(
        "autobahn: {} cases, {} failed",
        results.len(),
        failures.len()
    );
    assert!(failures.is_empty(), "failed cases: {failures:#?}");
    if only.is_none() {
        assert_eq!(results.len(), CASES, "not every case ran:\n{log}");
    }
}

#[test]
fn cases_sort_as_they_are_numbered() {
    // The report by section relies on it.
    let mut cases = vec!["10.1.1", "9.8.6", "1.1.10", "1.1.2"];
    cases.sort_by_key(|c| number(c));
    assert_eq!(cases, ["1.1.2", "1.1.10", "9.8.6", "10.1.1"]);
    // The server under test is one that echoes.
    run(async {
        use tokio::io::AsyncWriteExt;
        let route = Route::echo(Config::new(100));
        let server = serve(Proto::H1, &route).await;
        let mut c = ws_support::net::upgrade(&server).await;
        c.write_all(&ws_support::frame(ws_support::TEXT, b"?"))
            .await
            .unwrap();
        let (frames, _) = ws_support::net::read_n(&mut c, 1).await;
        assert_eq!(frames, [ws_support::Frame::text("?")]);
    });
}
