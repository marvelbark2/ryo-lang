mod common;
use common::*;

use std::fs;
use std::time::Duration;

// ── Scheduler tests ───────────────────────────────────────────────────────────

#[tokio::test(flavor = "current_thread")]
async fn live_server_scheduler_emits_events_on_interval() {
    let project = TestDir::new("live-scheduler");
    let log_path = project.abs("ticks.log");
    fs::write(&log_path, "").expect("seed scheduler log");
    let log_path = log_path.to_string_lossy().replace('\\', "/");

    let src = format!(
        r#"
        event Tick {{
            path: str,
            msg: str

            on (t) {{
                __file_append(t.path, t.msg)
            }}
        }}

        schedule {{
            every 50ms => emit Tick {{
                path: "{log_path}",
                msg: "x"
            }}
        }}

        server {{
            get "/health" {{
                return text("ok")
            }}
        }}
    "#
    );

    with_server(&src, false, |addr| async move {
        let health = send_http_request(addr, "GET", "/health", &[], None).await;
        assert_eq!(health.status, 200);
        assert_eq!(health.body, "ok");

        tokio::time::sleep(Duration::from_millis(220)).await;
        let ticks = fs::read_to_string(&log_path).expect("read scheduler log");
        assert!(
            ticks.len() >= 2,
            "expected scheduled writes, got: {ticks:?}"
        );
    })
    .await;
}
