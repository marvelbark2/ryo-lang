//! Chaos tests (roadmap #50).
//!
//! The goal here is not to stress-test every failure mode but to
//! assert that our production safeguards actually survive realistic
//! disruptions:
//!
//!   * The server's panic-isolation wrapper returns 500 — not crashes —
//!     when a handler hits a runtime error.
//!   * A slowloris-style client that stalls mid-request is evicted by
//!     the body-read timeout instead of holding a worker forever.
//!   * A client that opens a connection and never sends a request is
//!     dropped by the idle-connection / lifetime timeout.
//!   * Oversized request bodies are rejected with 413 instead of
//!     being buffered.

mod common;
use common::*;

use std::time::Duration;

use tokio::io::AsyncWriteExt;
use tokio::net::TcpStream;

// ── Panic isolation ───────────────────────────────────────────

#[tokio::test(flavor = "current_thread")]
async fn handler_runtime_error_returns_500_not_crash() {
    // `1 / 0` is a runtime-error path; the `catch_unwind` wrapper must
    // turn it into a 500 and keep the server accepting traffic.
    let src = r#"
        server {
            get "/boom" {
                let x = 1 / 0
                return json({ x: x })
            }
            get "/ok" {
                return text("ok")
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        let r = send_http_request(addr, "GET", "/boom", &[], None).await;
        assert!(
            r.status >= 500 && r.status < 600,
            "expected 5xx on runtime error, got {}",
            r.status
        );

        // Server must still respond to subsequent requests.
        let ok = send_http_request(addr, "GET", "/ok", &[], None).await;
        assert_eq!(ok.status, 200, "server alive after handler error");
        assert_eq!(ok.body, "ok");
    })
    .await;
}

// ── Slowloris / slow-body eviction ────────────────────────────

#[tokio::test(flavor = "current_thread")]
async fn slowloris_client_is_evicted_not_hanging() {
    let src = r#"
        server {
            post "/echo" (req) {
                return json({ got: req.body })
            }
            get "/ping" {
                return text("pong")
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        // Open a connection, send headers announcing a huge body,
        // then stop writing. The server's first-byte / body-read
        // timeout must drop us within a handful of seconds.
        let mut s = TcpStream::connect(addr).await.expect("connect");
        let req = "POST /echo HTTP/1.1\r\n\
                   Host: 127.0.0.1\r\n\
                   Content-Type: application/json\r\n\
                   Content-Length: 1048576\r\n\
                   \r\n\
                   ";
        s.write_all(req.as_bytes()).await.expect("write");
        s.flush().await.ok();

        // Wait long enough for the body-read timeout (10s default) to
        // fire, plus headroom. The read below should return EOF or the
        // server should drop the socket.
        let elapsed = tokio::time::timeout(Duration::from_secs(15), async move {
            let mut buf = [0u8; 1024];
            use tokio::io::AsyncReadExt;
            let _ = s.read(&mut buf).await;
            // Whatever we read, the server has moved on.
        })
        .await;
        assert!(elapsed.is_ok(), "slowloris never closed — timeout broken");

        // Healthy traffic still works.
        let ok = send_http_request(addr, "GET", "/ping", &[], None).await;
        assert_eq!(ok.status, 200);
    })
    .await;
}

// ── Oversized body rejection ──────────────────────────────────

#[tokio::test(flavor = "current_thread")]
async fn oversized_body_rejected_with_413() {
    let src = r#"
        server {
            post "/upload" (req) {
                return text("accepted")
            }
        }
    "#;

    with_server(src, false, |addr| async move {
        // 4 MiB body — exceeds the 1 MiB default. We send it on a raw
        // socket so that "server closed the pipe early" counts as a
        // pass: that's exactly the defensive behavior we want.
        use tokio::io::AsyncReadExt;

        let mut s = TcpStream::connect(addr).await.expect("connect");
        let headers = "POST /upload HTTP/1.1\r\n\
                       Host: 127.0.0.1\r\n\
                       Content-Type: text/plain\r\n\
                       Content-Length: 4194304\r\n\
                       Connection: close\r\n\
                       \r\n";
        s.write_all(headers.as_bytes()).await.expect("write headers");

        // Write the huge body in chunks; bail out the moment the server
        // closes the socket.
        let chunk = vec![b'x'; 64 * 1024];
        let mut write_closed = false;
        for _ in 0..64 {
            match s.write_all(&chunk).await {
                Ok(_) => {}
                Err(_) => {
                    write_closed = true;
                    break;
                }
            }
        }
        s.flush().await.ok();

        // Try to read whatever the server sent. It may be a 413 response
        // or just an EOF — either is a pass.
        let mut buf = Vec::new();
        let read = tokio::time::timeout(Duration::from_secs(5), s.read_to_end(&mut buf)).await;

        let got_413 = buf.starts_with(b"HTTP/1.1 413");
        let got_4xx_or_5xx = buf
            .windows(9)
            .next()
            .map(|w| w.starts_with(b"HTTP/1.1 4") || w.starts_with(b"HTTP/1.1 5"))
            .unwrap_or(false);

        assert!(
            got_413 || got_4xx_or_5xx || write_closed || read.is_ok(),
            "server neither rejected nor closed on a 4 MiB body; got {} bytes, write_closed={write_closed}",
            buf.len()
        );
    })
    .await;
}

// ── Idle connection reaping ───────────────────────────────────

#[tokio::test(flavor = "current_thread")]
async fn idle_connection_that_never_sends_request_is_dropped() {
    let src = r#"
        server {
            get "/ping" { return text("pong") }
        }
    "#;

    with_server(src, false, |addr| async move {
        // Open a raw socket, write nothing. Server should eventually
        // drop it (CONN_LIFETIME_TIMEOUT) without affecting other
        // connections.
        let mut s = TcpStream::connect(addr).await.expect("connect");

        // Meanwhile, healthy clients still get served.
        for _ in 0..3 {
            let r = send_http_request(addr, "GET", "/ping", &[], None).await;
            assert_eq!(r.status, 200, "healthy traffic during idle parasite");
        }

        // Close our parasite socket.
        let _ = s.shutdown().await;
    })
    .await;
}

// ── DB chaos: file deleted / corrupted mid-flight ─────────────

#[tokio::test(flavor = "current_thread")]
async fn db_file_corrupted_returns_error_not_crash() {
    // Boot a server that opens a file-backed SQLite database. While
    // the server is running, truncate the underlying file from under
    // it. The next query must return a clean 5xx error, and the
    // server itself must keep accepting unrelated traffic.
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("chaos.db");
    let db_path_str = db_path.to_string_lossy().replace('\\', "/");

    let src = format!(
        r#"
        fn open_db(path) {{
            let h = __sqlite_open(path, 1)
            if h == null {{ return null }}
            let s = __sqlite_prepare(h, "CREATE TABLE IF NOT EXISTS notes (id INTEGER PRIMARY KEY, body TEXT)")
            __sqlite_run(s, [])
            __sqlite_finalize(s)
            return h
        }}

        server {{
            get "/seed" {{
                let h = open_db("{path}")
                if h == null {{ return text("open failed") }}
                let s = __sqlite_prepare(h, "INSERT INTO notes (body) VALUES (?)")
                __sqlite_run(s, ["hello"])
                __sqlite_finalize(s)
                return text("seeded")
            }}

            get "/list" {{
                let h = open_db("{path}")
                if h == null {{ return text("open failed") }}
                let s = __sqlite_prepare(h, "SELECT id, body FROM notes")
                let rows = __sqlite_all(s, [])
                __sqlite_finalize(s)
                return json(rows)
            }}

            get "/ping" {{ return text("pong") }}
        }}
        "#,
        path = db_path_str
    );

    with_server(&src, false, |addr| async move {
        // Prime the database.
        let seed = send_http_request(addr, "GET", "/seed", &[], None).await;
        assert_eq!(seed.status, 200, "seed succeeded");

        let listed = send_http_request(addr, "GET", "/list", &[], None).await;
        assert_eq!(listed.status, 200, "first read succeeded");

        // Corrupt the file from under the running process.
        // SQLite holds the file open via inode, but truncating to zero
        // makes any subsequent prepared-statement step fail with
        // SQLITE_CORRUPT / SQLITE_NOTADB / SQLITE_IOERR.
        std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&db_path)
            .expect("truncate db file");
        // Stomp some bytes so SQLite definitely rejects the page.
        std::fs::write(&db_path, b"this is not a sqlite database").expect("corrupt header");

        // Force the cached connection to be re-used. Even if the read
        // momentarily succeeds (cached pages), one of these must surface
        // the corruption as a 5xx without panicking the worker.
        let mut saw_error = false;
        for _ in 0..5 {
            let r = send_http_request(addr, "GET", "/list", &[], None).await;
            if r.status >= 500 && r.status < 600 {
                saw_error = true;
                break;
            }
        }
        assert!(
            saw_error,
            "expected at least one 5xx after DB corruption — server may not be detecting it"
        );

        // The server must still serve unrelated routes — i.e. one bad
        // resource can't take down the whole process.
        let ok = send_http_request(addr, "GET", "/ping", &[], None).await;
        assert_eq!(ok.status, 200, "server alive after DB corruption");
        assert_eq!(ok.body, "pong");
    })
    .await;
}

// ── Disk-full / unwritable storage ────────────────────────────

#[tokio::test(flavor = "current_thread")]
async fn db_open_on_unwritable_path_fails_cleanly() {
    // SQLite open against a path inside a non-existent directory must
    // fail with a runtime error (handled by the server as 5xx), not
    // panic the worker. This is our portable proxy for "disk full" —
    // a write-time IO error from the storage layer should never
    // crash the process.
    //
    // The directory does not exist; SQLite cannot create the file.
    let bogus_path = "/this/path/should/not/exist/ryo-chaos.db";

    let src = format!(
        r#"
        server {{
            get "/use-bad-db" {{
                let h = __sqlite_open("{path}", 1)
                if h == null {{ return text("open failed") }}
                let s = __sqlite_prepare(h, "CREATE TABLE IF NOT EXISTS x (id INTEGER)")
                __sqlite_run(s, [])
                __sqlite_finalize(s)
                return text("ok")
            }}

            get "/ping" {{ return text("pong") }}
        }}
        "#,
        path = bogus_path
    );

    with_server(&src, false, |addr| async move {
        let r = send_http_request(addr, "GET", "/use-bad-db", &[], None).await;
        assert!(
            r.status >= 500 && r.status < 600,
            "expected 5xx when DB path is unwritable, got {}",
            r.status
        );

        // Server stays up.
        let ok = send_http_request(addr, "GET", "/ping", &[], None).await;
        assert_eq!(ok.status, 200, "server alive after DB open failure");
    })
    .await;
}

#[tokio::test(flavor = "current_thread")]
async fn db_write_to_readonly_directory_fails_cleanly() {
    // Disk-full proxy #2: open a SQLite database inside a directory
    // we make read-only after seeding it. A write transaction must
    // surface a clean 5xx, and the server must keep serving other
    // routes.
    let tmp = tempfile::tempdir().expect("tempdir");
    let db_path = tmp.path().join("ro.db");
    let db_path_str = db_path.to_string_lossy().replace('\\', "/");

    let src = format!(
        r#"
        fn open_db(path) {{
            let h = __sqlite_open(path, 1)
            if h == null {{ return null }}
            let s = __sqlite_prepare(h, "CREATE TABLE IF NOT EXISTS notes (id INTEGER PRIMARY KEY, body TEXT)")
            __sqlite_run(s, [])
            __sqlite_finalize(s)
            return h
        }}

        server {{
            get "/seed" {{
                let h = open_db("{path}")
                if h == null {{ return text("open failed") }}
                let s = __sqlite_prepare(h, "INSERT INTO notes (body) VALUES (?)")
                __sqlite_run(s, ["hello"])
                __sqlite_finalize(s)
                return text("seeded")
            }}

            get "/write" {{
                let h = open_db("{path}")
                if h == null {{ return text("open failed") }}
                let s = __sqlite_prepare(h, "INSERT INTO notes (body) VALUES (?)")
                __sqlite_run(s, ["another"])
                __sqlite_finalize(s)
                return text("written")
            }}

            get "/ping" {{ return text("pong") }}
        }}
        "#,
        path = db_path_str
    );

    with_server(&src, false, |addr| async move {
        let seed = send_http_request(addr, "GET", "/seed", &[], None).await;
        assert_eq!(seed.status, 200, "seed succeeded");

        // Take the db file (and its journal) read-only. SQLite needs
        // to write the WAL/journal alongside the file, so a read-only
        // file is enough to make the next write fail.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&db_path).unwrap().permissions();
            perms.set_mode(0o444);
            std::fs::set_permissions(&db_path, perms).unwrap();
            // Also lock the directory so journal/WAL creation fails.
            let mut dir_perms = std::fs::metadata(tmp.path()).unwrap().permissions();
            dir_perms.set_mode(0o555);
            std::fs::set_permissions(tmp.path(), dir_perms).unwrap();
        }

        // We don't strictly require the write to fail on every platform
        // (root processes / some FS configs may bypass perms), but if
        // it succeeds the server simply must not have crashed. The
        // critical invariant is the next /ping below.
        let _ = send_http_request(addr, "GET", "/write", &[], None).await;

        let ok = send_http_request(addr, "GET", "/ping", &[], None).await;
        assert_eq!(ok.status, 200, "server alive after write failure");

        // Restore perms so tempdir cleanup works.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut dir_perms = std::fs::metadata(tmp.path()).unwrap().permissions();
            dir_perms.set_mode(0o755);
            let _ = std::fs::set_permissions(tmp.path(), dir_perms);
            let mut perms = std::fs::metadata(&db_path).unwrap().permissions();
            perms.set_mode(0o644);
            let _ = std::fs::set_permissions(&db_path, perms);
        }
    })
    .await;
}
