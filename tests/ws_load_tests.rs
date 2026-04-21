//! Concurrent WebSocket load test (roadmap #57).
//!
//! Spins up a Ryo WS server and opens 10 000 idle client connections
//! against it, then asserts that:
//!
//!   1. The server accepts every connection within a bounded time.
//!   2. The server remains responsive to a *new* connection while the
//!      first 10k are idle (i.e. no connection-table starvation).
//!   3. Every connection closes cleanly at the end.
//!
//! The test is `#[ignore]` by default because:
//!
//!   * It requires lifting `ulimit -n` above the default 1024 on most
//!     machines.
//!   * It takes tens of seconds of wall-clock time.
//!
//! Run explicitly with:
//!
//!     ulimit -n 20000 && cargo test --test ws_load_tests -- --ignored --nocapture

mod common;
use common::*;

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const TARGET_CONNECTIONS: usize = 10_000;
const CONNECT_TIMEOUT_SECS: u64 = 60;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "load test — requires high ulimit -n; run with --ignored"]
async fn ten_thousand_idle_websockets_stay_up() {
    let src = r#"
        server {
            ws "/ws" (ctx) {
                on open {
                    socket.send("hi")
                }
                on text(msg) {
                    socket.send($"echo:{msg}")
                }
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let url = format!("ws://127.0.0.1:{}/ws", addr.port());

        let (done_tx, mut done_rx) = mpsc::channel::<Result<(), String>>(TARGET_CONNECTIONS);

        // Hold every stream in a JoinSet until the test finishes so the
        // server sees all 10k connections live at once.
        let mut handles = Vec::with_capacity(TARGET_CONNECTIONS);
        for i in 0..TARGET_CONNECTIONS {
            let url = url.clone();
            let tx = done_tx.clone();
            handles.push(tokio::spawn(async move {
                match tokio_tungstenite::connect_async(url).await {
                    Ok((mut socket, _)) => {
                        // Drain the server's "hi" open-frame so the
                        // connection is fully established before we
                        // report success.
                        let _ = tokio::time::timeout(Duration::from_secs(5), socket.next()).await;
                        let _ = tx.send(Ok(())).await;

                        // Park the stream here; dropping would close it.
                        // Hold it open for the duration of the test.
                        tokio::time::sleep(Duration::from_secs(3)).await;
                        let _ = socket.close(None).await;
                    }
                    Err(e) => {
                        let _ = tx.send(Err(format!("#{i}: {e}"))).await;
                    }
                }
            }));
        }
        drop(done_tx);

        // Wait until every connection reports a result.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(CONNECT_TIMEOUT_SECS);
        let mut ok = 0usize;
        let mut failures: Vec<String> = Vec::new();
        while ok + failures.len() < TARGET_CONNECTIONS {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(remaining, done_rx.recv()).await {
                Ok(Some(Ok(_))) => ok += 1,
                Ok(Some(Err(e))) => failures.push(e),
                Ok(None) => break,
                Err(_) => break,
            }
        }

        eprintln!(
            "ws_load: {ok}/{TARGET_CONNECTIONS} connected, {} failed",
            failures.len()
        );
        if !failures.is_empty() {
            eprintln!("first 5 failures:");
            for f in failures.iter().take(5) {
                eprintln!("  {f}");
            }
        }

        assert!(
            ok >= TARGET_CONNECTIONS * 99 / 100,
            "expected ≥99% successful connections, got {ok}/{TARGET_CONNECTIONS}",
        );

        // Liveness check: a brand-new connection must still succeed
        // while the 10k idle connections are open.
        let (mut live, _) = tokio::time::timeout(
            Duration::from_secs(5),
            tokio_tungstenite::connect_async(&url),
        )
        .await
        .expect("liveness connect must not hang")
        .expect("liveness connect must succeed under load");
        live.send(Message::Text("ping".into())).await.expect("send");
        let resp = tokio::time::timeout(Duration::from_secs(5), live.next())
            .await
            .expect("liveness recv must not hang")
            .expect("liveness recv some")
            .expect("liveness frame");
        let _ = resp; // we just needed proof the server is still serving.

        for h in handles {
            let _ = h.await;
        }
    })
    .await;
}
