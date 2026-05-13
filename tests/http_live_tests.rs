mod common;
use common::*;

use std::{fs, time::Instant};

use futures_util::future::join_all;
use serde_json::Value as JsonValue;

// ── Live HTTP server tests ────────────────────────────────────────────────────

#[tokio::test(flavor = "current_thread")]
async fn live_server_middleware_short_circuits_and_allows_pass_through() {
    let src = r#"
        fn auth_middleware(req) {
            if req.query.token == null {
                return json({ error: "missing token" }, 401)
            }
        }
        server {
            use 

            get "/secure?token" (req) {
                return json({ ok: true, token: req.query.token })
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let unauthorized = send_http_request(addr, "GET", "/secure", &[], None).await;
        println!("Unauthorized response: {}", unauthorized.body);
        assert_eq!(unauthorized.status, 401);
        assert_eq!(
            serde_json::from_str::<JsonValue>(&unauthorized.body).expect("unauthorized json")
                ["error"],
            "missing token"
        );

        let authorized = send_http_request(addr, "GET", "/secure?token=abc123", &[], None).await;
        println!("Authorized response: {}", authorized.body);

        assert_eq!(authorized.status, 200);
        let body = serde_json::from_str::<JsonValue>(&authorized.body).expect("authorized json");
        assert_eq!(body["ok"], true);
        assert_eq!(body["token"], "abc123");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_injects_typed_headers() {
    let src = r#"
        type RequestHeaders { x_user_id: string, x_role: string }

        server {
            get "/whoami" headers: RequestHeaders {
                return json({
                    user_id: headers.x_user_id,
                    role: headers.x_role
                })
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let response = send_http_request(
            addr,
            "GET",
            "/whoami",
            &[("x-user-id", "42"), ("x-role", "admin")],
            None,
        )
        .await;

        assert_eq!(response.status, 200);
        let body = serde_json::from_str::<JsonValue>(&response.body).expect("whoami json");
        assert_eq!(body["user_id"], "42");
        assert_eq!(body["role"], "admin");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_reads_request_cookies_and_writes_set_cookie_headers() {
    let src = r#"
        type SessionCookies { session: string }

        server {
            get "/refresh" cookies: SessionCookies {
                cookies {
                    session: "rotated-token" (http_only: true, max_age: 3600, path: "/")
                }

                return json({ previous: cookies.session })
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let response = send_http_request(
            addr,
            "GET",
            "/refresh",
            &[("Cookie", "session=abc123")],
            None,
        )
        .await;

        assert_eq!(response.status, 200);
        let body = serde_json::from_str::<JsonValue>(&response.body).expect("refresh json");
        assert_eq!(body["previous"], "abc123");

        let set_cookie = response.header_values("set-cookie");
        assert_eq!(set_cookie.len(), 1);
        assert!(set_cookie[0].contains("session=rotated-token"));
        assert!(set_cookie[0].contains("HttpOnly"));
        assert!(set_cookie[0].contains("Max-Age=3600"));
        assert!(set_cookie[0].contains("Path=/"));
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_serves_static_files_and_blocks_path_traversal() {
    let project = TestDir::new("live-static");
    let static_file = project.abs("app.css");
    fs::write(&static_file, "body { color: teal; }\n").expect("write static file");

    let prefix = project.route_prefix();
    let src = format!(
        r#"
        server {{
            static "{prefix}"

            get "/health" {{
                return text("ok")
            }}
        }}
    "#
    );

    with_server(&src, false, |addr| async move {
        let asset = send_http_request(addr, "GET", &format!("{prefix}/app.css"), &[], None).await;
        assert_eq!(asset.status, 200);
        assert_eq!(
            asset.header("content-type"),
            Some("text/css; charset=utf-8")
        );
        assert_eq!(asset.body, "body { color: teal; }\n");

        let forbidden =
            send_http_request(addr, "GET", &format!("{prefix}/../Cargo.toml"), &[], None).await;
        assert_eq!(forbidden.status, 403);
        assert_eq!(forbidden.body, "Forbidden");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_honors_prebuilt_routes_with_headers() {
    let src = r#"
        server {
            get prebuilt "/plaintext" {
                headers {
                    "X-Mode": "prebuilt"
                }

                return text("Hello, World!")
            }
        }
    "#;

    let (program, _) = compile_source(src);
    assert!(program.server.routes[0].prebuilt);

    with_server(src, true, |addr| async move {
        let response = send_http_request(addr, "GET", "/plaintext", &[], None).await;

        assert_eq!(response.status, 200);
        assert_eq!(response.header("x-mode"), Some("prebuilt"));
        assert_eq!(response.body, "Hello, World!");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_handles_parallel_request_burst() {
    let src = r#"
        server {
            get "/echo?id" (req) {
                return text(req.query.id ?? "missing")
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let requests = (0..32).map(|i| {
            let target = format!("/echo?id={i}");
            async move {
                let response = send_http_request(addr, "GET", &target, &[], None).await;
                (i, response)
            }
        });

        let responses = join_all(requests).await;
        for (expected, response) in responses {
            assert_eq!(response.status, 200);
            assert_eq!(response.body, expected.to_string());
        }
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_serializes_store_actions_under_parallel_requests() {
    let src = r#"
        store ClientCounter {
            let remaining = 32

            action connected() {
                remaining = remaining - 1
                return remaining
            }
        }

        server {
            state {
                clients = ClientCounter()
            }

            get "/connect" {
                return json({ remaining: state.clients.connected() })
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let requests = (0..32)
            .map(|_| async move { send_http_request(addr, "GET", "/connect", &[], None).await });

        let responses = join_all(requests).await;
        let mut remaining_values = Vec::with_capacity(responses.len());
        for response in responses {
            assert_eq!(response.status, 200);
            let body = serde_json::from_str::<JsonValue>(&response.body).expect("counter json");
            remaining_values.push(
                body["remaining"]
                    .as_i64()
                    .expect("remaining should be numeric"),
            );
        }

        remaining_values.sort_unstable();
        assert_eq!(remaining_values, (0..32).collect::<Vec<_>>());
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_runs_store_queries_concurrently() {
    let src = r#"
        store ReadModel {
            let count = 7

            query slow_count() {
                let i = 0
                let total = 0
                while i < 300_000 {
                    total = total + i
                    i = i + 1
                }
                return count
            }
        }

        server {
            state {
                model = ReadModel()
            }

            get "/count" {
                return json({ count: state.model.slow_count() })
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let baseline_started = Instant::now();
        let baseline = send_http_request(addr, "GET", "/count", &[], None).await;
        let baseline_elapsed = baseline_started.elapsed();
        assert_eq!(baseline.status, 200);

        let started = Instant::now();
        let requests = (0..4)
            .map(|_| async move { send_http_request(addr, "GET", "/count", &[], None).await });

        let responses = join_all(requests).await;
        let elapsed = started.elapsed();

        for response in responses {
            assert_eq!(response.status, 200);
            let body = serde_json::from_str::<JsonValue>(&response.body).expect("count json");
            assert_eq!(body["count"], 7);
        }

        assert!(
            elapsed.as_nanos() < baseline_elapsed.as_nanos() * 3,
            "store queries should overlap; baseline={baseline_elapsed:?} concurrent={elapsed:?}"
        );
    })
    .await;
}
