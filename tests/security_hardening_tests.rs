//! End-to-end regression tests for the hardening items added in
//! roadmap items #60–#65.
//!
//! * **#60 — path traversal**: `..`, `.`, `%2e%2e`, backslashes, NUL, and
//!   out-of-root symlinks must all return 403 — never leak a byte off the
//!   declared static root.
//! * **#62/#63 — JSON depth + size**: request bodies over 32 levels deep or
//!   over 512 KiB are rejected before the handler sees them.
//! * **#64 — multipart caps**: bodies that breach file-count / per-file /
//!   total-size / field-count / field-size caps are rejected even when the
//!   route declares no `upload { ... }` block.
//! * **#65 — secret scrubbing**: the structured request log never emits a
//!   `?token=` value verbatim.

mod common;
use common::*;

#[tokio::test(flavor = "current_thread")]
async fn path_traversal_parent_segment_is_blocked() {
    let project = TestDir::new("sec-traversal");
    let prefix = project.route_prefix();
    std::fs::write(project.abs("ok.txt"), b"public-ok").unwrap();

    let src = format!(
        r#"
        server {{
            static "{prefix}"
            get "/health" {{ return text("ok") }}
        }}
        "#
    );

    with_server(&src, false, |addr| async move {
        let good = send_http_request(addr, "GET", &format!("{prefix}/ok.txt"), &[], None).await;
        assert_eq!(good.status, 200);
        assert_eq!(good.body, "public-ok");

        for bad in [
            format!("{prefix}/../Cargo.toml"),
            format!("{prefix}/./ok.txt"),
            format!("{prefix}/%2e%2e/Cargo.toml"),
            format!("{prefix}/sub/..%2fCargo.toml"),
            format!("{prefix}/a\\b"),
        ] {
            let r = send_http_request(addr, "GET", &bad, &[], None).await;
            assert!(
                r.status == 403 || r.status == 404,
                "traversal attempt {bad:?} returned {}",
                r.status
            );
        }
    })
    .await;
}

#[cfg(unix)]
#[tokio::test(flavor = "current_thread")]
async fn path_traversal_symlink_out_of_root_is_blocked() {
    use std::os::unix::fs::symlink;

    let project = TestDir::new("sec-symlink");
    let prefix = project.route_prefix();
    std::fs::write(project.abs("safe.txt"), b"safe").unwrap();

    // Symlink inside the static root that points to Cargo.toml outside.
    let target = std::env::current_dir().unwrap().join("Cargo.toml");
    let link = project.abs("escape");
    let _ = std::fs::remove_file(&link);
    symlink(&target, &link).expect("create symlink");

    let src = format!(
        r#"
        server {{
            static "{prefix}"
            get "/health" {{ return text("ok") }}
        }}
        "#
    );

    with_server(&src, false, |addr| async move {
        let r = send_http_request(addr, "GET", &format!("{prefix}/escape"), &[], None).await;
        assert!(
            r.status == 403 || r.status == 404,
            "symlink escape returned {}, body={}",
            r.status,
            r.body
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn json_body_over_depth_cap_is_rejected() {
    let src = r#"
        server {
            post "/echo" (req) {
                return json({ ok: true })
            }
        }
    "#;

    // 64 levels of nesting — comfortably past the 32 cap.
    let mut payload = String::new();
    for _ in 0..64 {
        payload.push_str("{\"a\":");
    }
    payload.push_str("1");
    for _ in 0..64 {
        payload.push('}');
    }

    with_server(src, false, |addr| async move {
        let r = send_http_request(
            addr,
            "POST",
            "/echo",
            &[("content-type", "application/json")],
            Some(payload.as_str()),
        )
        .await;
        assert!(
            r.status >= 400 && r.status < 500,
            "expected 4xx for overly-deep JSON, got {}",
            r.status
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn json_body_over_size_cap_is_rejected_before_handler() {
    let src = r#"
        server {
            post "/echo" (req) {
                return json({ len: req.body })
            }
        }
    "#;

    // 600 KiB of flat JSON — past the 512 KiB JSON cap but under the 1 MiB
    // body cap, so this exercises specifically the JSON-layer check.
    let filler = "a".repeat(600 * 1024);
    let payload = format!(r#"{{"x":"{filler}"}}"#);

    with_server(src, false, |addr| async move {
        let r = send_http_request(
            addr,
            "POST",
            "/echo",
            &[("content-type", "application/json")],
            Some(payload.as_str()),
        )
        .await;
        assert!(
            r.status == 400 || r.status == 413,
            "expected 400/413 for oversized JSON, got {}",
            r.status
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn multipart_too_many_fields_is_rejected() {
    let src = r#"
        server {
            post "/upload" (req) {
                return text("ok")
            }
        }
    "#;

    let boundary = "----ryo-test";
    let mut body = String::new();
    for i in 0..150 {
        body.push_str(&format!("--{boundary}\r\n"));
        body.push_str(&format!(
            "Content-Disposition: form-data; name=\"field_{i}\"\r\n\r\nv\r\n"
        ));
    }
    body.push_str(&format!("--{boundary}--\r\n"));

    with_server(src, false, |addr| async move {
        let ct = format!("multipart/form-data; boundary={boundary}");
        let r = send_http_request(
            addr,
            "POST",
            "/upload",
            &[("content-type", &ct)],
            Some(body.as_str()),
        )
        .await;
        assert!(
            r.status == 400 || r.status == 413,
            "expected 400/413 for too many fields, got {}",
            r.status
        );
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn request_log_redacts_sensitive_query_params() {
    // The helper is tested directly here rather than end-to-end because the
    // server route log goes through stdout; the helper is the source of truth.
    use ryo::runtime::metrics::sanitize_path_for_log;

    let out = sanitize_path_for_log("/api/me?token=abcd&page=3");
    assert!(
        out.contains("token=REDACTED"),
        "token was not redacted: {out}"
    );
    assert!(out.contains("page=3"), "non-sensitive param dropped: {out}");
}
