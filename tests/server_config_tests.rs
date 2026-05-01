mod common;
use common::*;

use ryo::compiler::lexer::lex_all;
use ryo::compiler::parser::Parser;
use ryo::server::server::resolve_listen_addr;

#[test]
fn server_config_block_parses_into_server_decl() {
    let (program, _) = compile_source(
        r#"
        server {
            config {
                request_timeout: 5s
                max_body_size: 16mb
                rate_limit { enabled: false }
            }

            get "/ping" { return text("pong") }
        }
        "#,
    );

    assert_eq!(program.server.config.len(), 3);
}

#[test]
fn duplicate_server_config_block_is_rejected() {
    let tokens = lex_all(
        r#"
        server {
            config { request_timeout: 5s }
            config { max_body_size: 16mb }
        }
        "#,
    )
    .expect("lex ok");

    let mut parser = Parser::new(tokens);
    let err = parser
        .parse_program()
        .expect_err("duplicate config should fail");
    assert!(err.message.contains("only one `config { ... }` block"));
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_rate_limit_config_can_tighten_and_disable_limiter() {
    let limited = r#"
        server {
            config {
                rate_limit {
                    max_requests: 1
                    window: 60s
                }
            }

            get "/ping" { return text("pong") }
        }
    "#;

    with_server(limited, false, |addr| async move {
        let first = send_http_request(addr, "GET", "/ping", &[], None).await;
        let second = send_http_request(addr, "GET", "/ping", &[], None).await;

        assert_eq!(first.status, 200);
        assert_eq!(second.status, 429);
    })
    .await;

    let disabled = r#"
        server {
            config {
                rate_limit { enabled: false }
            }

            get "/ping" { return text("pong") }
        }
    "#;

    with_server(disabled, false, |addr| async move {
        for _ in 0..3 {
            let resp = send_http_request(addr, "GET", "/ping", &[], None).await;
            assert_eq!(resp.status, 200);
        }
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_global_request_timeout_comes_from_config() {
    let src = r#"
        server {
            config {
                request_timeout: 100ms
            }

            get "/slow" {
                sleep(250)
                return text("done")
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let resp = send_http_request(addr, "GET", "/slow", &[], None).await;
        assert_eq!(resp.status, 504);
        assert!(resp.body.contains("Request timed out"));
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_security_config_controls_headers_and_cookie_defaults() {
    let src = r#"
        server {
            security {
                cors {
                    enabled: true
                    allow_origins: ["https://app.example.com"]
                }

                security_headers {
                    x_frame_options: "SAMEORIGIN"
                }

                cookies {
                    same_site: "strict"
                    http_only: true
                    path: "/"
                }
            }

            get "/data" {
                return json({ ok: true })
            }

            get "/login" {
                cookies {
                    session: "tok"
                }
                return json({ ok: true })
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let bootstrap = send_http_request(
            addr,
            "GET",
            "/data",
            &[
                ("Origin", "https://app.example.com"),
                ("X-Request-Id", "upstream-123"),
            ],
            None,
        )
        .await;

        assert_eq!(bootstrap.status, 200);
        // V2 §5.4: inbound X-Request-Id is never trusted.
        assert_ne!(bootstrap.header("x-request-id"), Some("upstream-123"));
        assert!(bootstrap.header("x-request-id").is_some());
        assert_eq!(
            bootstrap.header("access-control-allow-origin"),
            Some("https://app.example.com")
        );
        assert_eq!(bootstrap.header("x-frame-options"), Some("SAMEORIGIN"));

        let csrf_cookie = bootstrap
            .header_values("set-cookie")
            .into_iter()
            .find(|value| value.starts_with("__csrf="))
            .expect("csrf bootstrap cookie");
        let cookie_header = csrf_cookie
            .split(';')
            .next()
            .expect("cookie pair")
            .to_string();

        let login = send_http_request(
            addr,
            "GET",
            "/login",
            &[("Cookie", cookie_header.as_str())],
            None,
        )
        .await;

        assert_eq!(login.status, 200);
        let session_cookie = login
            .header_values("set-cookie")
            .into_iter()
            .find(|value| value.starts_with("session=tok"))
            .expect("session cookie");
        assert!(session_cookie.contains("SameSite=Strict"));
        assert!(session_cookie.contains("HttpOnly"));
        assert!(session_cookie.contains("Path=/"));
    })
    .await;
}

#[test]
fn invalid_csrf_cookie_name_is_rejected_at_boot() {
    let (program, _) = compile_source(
        r#"
        server {
            security {
                csrf {
                    cookie_name: "bad cookie"
                }
            }

            get "/ping" { return text("pong") }
        }
        "#,
    );

    let err = resolve_listen_addr(&program, None, None).expect_err("boot validation should fail");
    assert!(
        err.contains("csrf.cookie_name"),
        "expected csrf.cookie_name error, got: {err}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_cors_multiple_origins_echoes_matching_origin() {
    let src = r#"
        server {
            security {
                mode: "api"
                cors {
                    enabled: true
                    allow_origins: ["https://app.example.com", "https://admin.example.com"]
                    allow_credentials: true
                }
            }

            get "/data" { return json({ ok: true }) }
            post "/submit" { return json({ ok: true }) }
        }
    "#;

    with_server(src, false, |addr| async move {
        let get_resp = send_http_request(
            addr,
            "GET",
            "/data",
            &[("Origin", "https://admin.example.com")],
            None,
        )
        .await;

        assert_eq!(get_resp.status, 200);
        assert_eq!(
            get_resp.header("access-control-allow-origin"),
            Some("https://admin.example.com")
        );
        assert_eq!(
            get_resp.header("access-control-allow-credentials"),
            Some("true")
        );

        let preflight = send_http_request(
            addr,
            "OPTIONS",
            "/submit",
            &[
                ("Origin", "https://app.example.com"),
                ("Access-Control-Request-Method", "POST"),
            ],
            None,
        )
        .await;

        assert_eq!(preflight.status, 204);
        assert_eq!(
            preflight.header("access-control-allow-origin"),
            Some("https://app.example.com")
        );
        assert_eq!(
            preflight.header("access-control-allow-credentials"),
            Some("true")
        );
        // V2 §5.1 rule 5: preflight emits Vary for all negotiation headers.
        let vary_values: Vec<String> = preflight
            .header_values("vary")
            .into_iter()
            .flat_map(|v| {
                v.split(',')
                    .map(|s| s.trim().to_string())
                    .collect::<Vec<_>>()
            })
            .collect();
        assert!(vary_values.iter().any(|v| v.eq_ignore_ascii_case("Origin")));
        assert!(
            vary_values
                .iter()
                .any(|v| v.eq_ignore_ascii_case("Access-Control-Request-Method"))
        );
        assert!(
            vary_values
                .iter()
                .any(|v| v.eq_ignore_ascii_case("Access-Control-Request-Headers"))
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_csrf_safe_methods_stay_exempt_even_when_listed() {
    let src = r#"
        server {
            security {
                csrf {
                    protect_methods: ["GET", "POST"]
                }
            }

            get "/data" { return json({ ok: true }) }
        }
    "#;

    with_server(src, false, |addr| async move {
        let first = send_http_request(addr, "GET", "/data", &[], None).await;
        assert_eq!(first.status, 200);

        let cookie_header = first
            .header_values("set-cookie")
            .into_iter()
            .find(|value| value.starts_with("__csrf="))
            .expect("csrf bootstrap cookie")
            .split(';')
            .next()
            .expect("cookie pair")
            .to_string();

        let second = send_http_request(
            addr,
            "GET",
            "/data",
            &[("Cookie", cookie_header.as_str())],
            None,
        )
        .await;

        assert_eq!(second.status, 200);
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn live_server_bad_json_keeps_security_headers() {
    let src = r#"
        server {
            security {
                cors {
                    enabled: true
                    allow_origins: ["https://app.example.com", "https://admin.example.com"]
                }
                security_headers {
                    x_frame_options: "SAMEORIGIN"
                }
            }

            post "/submit" (req) {
                return json({ ok: true, body: req.body })
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let resp = send_http_request(
            addr,
            "POST",
            "/submit",
            &[
                ("Origin", "https://admin.example.com"),
                ("X-Request-Id", "upstream-json-1"),
                ("Content-Type", "application/json"),
            ],
            Some("{"),
        )
        .await;

        assert_eq!(resp.status, 400);
        assert!(resp.header("x-request-id").is_some());
        assert_eq!(
            resp.header("access-control-allow-origin"),
            Some("https://admin.example.com")
        );
        assert_eq!(resp.header("x-frame-options"), Some("SAMEORIGIN"));
        assert!(
            resp.header_values("set-cookie")
                .iter()
                .any(|value| value.starts_with("__csrf="))
        );
    })
    .await;
}

// V2 §4: presets, duplicate blocks, and moved keys.

#[test]
fn security_block_preset_api_requires_origins() {
    let (program, _) = compile_source(
        r#"
        server {
            security {
                mode: "api"
                cors { enabled: true }
            }

            get "/ping" { return text("pong") }
        }
        "#,
    );

    let err = resolve_listen_addr(&program, None, None).expect_err("must fail with no origins");
    assert!(
        err.contains("E_SERVER_SECURITY_CORS_REQUIRES_ORIGINS"),
        "expected origins error, got: {err}"
    );
}

#[test]
fn security_block_invalid_mode_rejected() {
    let (program, _) = compile_source(
        r#"
        server {
            security {
                mode: "strict"
            }

            get "/ping" { return text("pong") }
        }
        "#,
    );

    let err = resolve_listen_addr(&program, None, None).expect_err("invalid mode");
    assert!(err.contains("E_SERVER_SECURITY_INVALID_MODE"), "{err}");
}

#[test]
fn security_block_duplicate_rejected_at_parse() {
    let tokens = lex_all(
        r#"
        server {
            security { mode: "web_app" }
            security { mode: "api" }
        }
        "#,
    )
    .expect("lex ok");

    let mut parser = Parser::new(tokens);
    let err = parser
        .parse_program()
        .expect_err("duplicate security block must fail");
    assert!(
        err.message.contains("E_SERVER_SECURITY_DUPLICATE"),
        "{}",
        err.message
    );
}

#[test]
fn security_sub_blocks_in_config_are_rejected() {
    let (program, _) = compile_source(
        r#"
        server {
            config {
                cors { enabled: false }
            }

            get "/ping" { return text("pong") }
        }
        "#,
    );

    let err = resolve_listen_addr(&program, None, None).expect_err("cors in config should fail");
    assert!(
        err.contains("moved to `server { security"),
        "expected migration error, got: {err}"
    );
}

#[test]
fn security_request_id_trust_inbound_removed() {
    let (program, _) = compile_source(
        r#"
        server {
            security {
                request_id { trust_inbound: true }
            }

            get "/ping" { return text("pong") }
        }
        "#,
    );

    let err = resolve_listen_addr(&program, None, None).expect_err("trust_inbound removed");
    assert!(err.contains("trust_inbound"), "{err}");
}

#[test]
fn security_x_xss_protection_removed() {
    let (program, _) = compile_source(
        r#"
        server {
            security {
                security_headers { x_xss_protection: "0" }
            }

            get "/ping" { return text("pong") }
        }
        "#,
    );

    let err = resolve_listen_addr(&program, None, None).expect_err("x_xss_protection removed");
    assert!(err.contains("x_xss_protection"), "{err}");
}

#[test]
fn security_invalid_origin_rejected() {
    let (program, _) = compile_source(
        r#"
        server {
            security {
                cors {
                    enabled: true
                    allow_origins: ["app.example.com"]
                }
            }

            get "/ping" { return text("pong") }
        }
        "#,
    );

    let err = resolve_listen_addr(&program, None, None).expect_err("origin must be absolute");
    assert!(err.contains("E_SERVER_SECURITY_INVALID_ORIGIN"), "{err}");
}

#[test]
fn security_csrf_exempt_path_must_be_absolute() {
    let (program, _) = compile_source(
        r#"
        server {
            security {
                csrf {
                    exempt_paths: ["api/webhooks"]
                }
            }

            get "/ping" { return text("pong") }
        }
        "#,
    );

    let err = resolve_listen_addr(&program, None, None).expect_err("exempt_paths must be absolute");
    assert!(err.contains("E_SERVER_SECURITY_CSRF_EXEMPT_PATH"), "{err}");
}

#[test]
fn server_v2_duplicate_fallback_rejected() {
    let (program, _) = compile_source(
        r#"
        server { get "/a" { return text("a") } }
        server { get "/b" { return text("b") } }
        "#,
    );

    let err = resolve_listen_addr(&program, None, None).expect_err("duplicate fallback must fail");
    assert!(err.contains("RYO_SRV_002"), "{err}");
}

#[test]
fn server_v2_duplicate_host_after_normalization_rejected() {
    let (program, _) = compile_source(
        r#"
        server "EXAMPLE.com" { get "/a" { return text("a") } }
        server "example.com." { get "/b" { return text("b") } }
        "#,
    );

    let err =
        resolve_listen_addr(&program, None, None).expect_err("duplicate normalized host must fail");
    assert!(err.contains("RYO_SRV_001"), "{err}");
}

#[test]
fn server_v2_invalid_host_and_wildcard_rejected() {
    let (program_bad_literal, _) = compile_source(
        r#"
        server "https://example.com" { get "/" { return text("x") } }
        "#,
    );
    let err = resolve_listen_addr(&program_bad_literal, None, None)
        .expect_err("scheme in host should be rejected");
    assert!(err.contains("RYO_SRV_003"), "{err}");

    let (program_bad_wildcard, _) = compile_source(
        r#"
        server "api.*.example.com" { get "/" { return text("x") } }
        "#,
    );
    let err = resolve_listen_addr(&program_bad_wildcard, None, None)
        .expect_err("invalid wildcard should be rejected");
    assert!(err.contains("RYO_SRV_005"), "{err}");
}

#[test]
fn server_v2_empty_host_array_rejected() {
    let (program, _) = compile_source(
        r#"
        server [] { get "/" { return text("x") } }
        "#,
    );
    let err = resolve_listen_addr(&program, None, None).expect_err("empty host array should fail");
    assert!(err.contains("RYO_SRV_004"), "{err}");
}

#[tokio::test(flavor = "current_thread")]
async fn server_v2_host_matching_exact_wildcard_and_fallback() {
    let src = r#"
        server "api.example.com" {
            get "/who" { return text("api") }
        }

        server "*.tenant.example.com" {
            get "/who" { return text("tenant") }
        }

        server {
            get "/who" { return text("fallback") }
        }
    "#;

    with_server(src, false, |addr| async move {
        let api =
            send_http_request(addr, "GET", "/who", &[("Host", "api.example.com")], None).await;
        assert_eq!(api.status, 200);
        assert_eq!(api.body, "api");

        let tenant = send_http_request(
            addr,
            "GET",
            "/who",
            &[("Host", "acme.tenant.example.com")],
            None,
        )
        .await;
        assert_eq!(tenant.status, 200);
        assert_eq!(tenant.body, "tenant");

        let fallback = send_http_request(
            addr,
            "GET",
            "/who",
            &[("Host", "unknown.example.net")],
            None,
        )
        .await;
        assert_eq!(fallback.status, 200);
        assert_eq!(fallback.body, "fallback");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn server_v2_unknown_host_without_fallback_returns_unknown_host_404() {
    let src = r#"
        server "api.example.com" {
            get "/who" { return text("api") }
        }
    "#;

    with_server(src, false, |addr| async move {
        let resp = send_http_request(
            addr,
            "GET",
            "/who",
            &[("Host", "unknown.example.net")],
            None,
        )
        .await;
        assert_eq!(resp.status, 404);
        assert_eq!(resp.body, "unknown host");
    })
    .await;
}
