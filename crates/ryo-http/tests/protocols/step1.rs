//! Step 1 of §12.5: a malformed request is answered through the handler's
//! refusal before any route is consulted. HTTP/1.1 closes the connection
//! after the answer; HTTP/2 answers on the stream and the connection
//! survives.

use ryo_http::api::{HeadError, RefusalCause, Version};
use ryo_http::limits::ConnectionEnd;

use crate::support::*;

/// Sends `request` on a new HTTP/1.1 connection; the answer's status, and
/// whether the connection then closed.
async fn h1_refused(server: &Server, request: &[u8]) -> (u16, Option<String>) {
    let mut c = H1Client::connect(server.addr).await;
    c.send(request).await;
    let r = c.response().await.expect("an answer");
    assert!(c.closed().await, "the connection closes after a refusal");
    (r.status, r.header("connection").map(str::to_owned))
}

#[test]
fn http1_refuses_a_request_without_host_even_with_an_absolute_target() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let close = Some("close".to_owned());
        assert_eq!(
            h1_refused(&server, b"GET /hello HTTP/1.1\r\n\r\n").await,
            (400, close.clone())
        );
        assert_eq!(
            h1_refused(&server, b"GET http://example.com/hello HTTP/1.1\r\n\r\n").await,
            (400, close)
        );
        let seen = app.refused();
        assert_eq!(
            seen[0],
            Seen {
                cause: RefusalCause::Malformed,
                version: Some(Version::Http11),
                method: Some("GET".into()),
                target: Some("/hello".into()),
                headers: Some(0),
                error: None,
            }
        );
        assert_eq!(seen[1].target.as_deref(), Some("http://example.com/hello"));
        assert!(app.served().is_empty(), "no route was consulted");
        let ends = server.ends(2).await;
        assert!(
            ends.iter()
                .all(|e| *e == ConnectionEnd::Refused(RefusalCause::Malformed))
        );
    });
}

#[test]
fn http1_refuses_a_repeated_host() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let (status, _) =
            h1_refused(&server, b"GET / HTTP/1.1\r\nhost: a\r\nhost: b\r\n\r\n").await;
        assert_eq!(status, 400);
        assert_eq!(app.refused()[0].error, Some(HeadError::Host));
        assert_eq!(app.refused()[0].headers, Some(2));
    });
}

#[test]
fn http10_needs_a_host_or_an_absolute_target() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let (status, _) = h1_refused(&server, b"GET /hello HTTP/1.0\r\n\r\n").await;
        assert_eq!(status, 400);
        for request in [
            &b"GET http://example.com/hello HTTP/1.0\r\n\r\n"[..],
            b"GET /hello HTTP/1.0\r\nhost: example.com\r\n\r\n",
        ] {
            let mut c = H1Client::connect(server.addr).await;
            c.send(request).await;
            assert_eq!(c.response().await.unwrap().text(), "hello, world");
        }
        let authorities: Vec<_> = app.served().into_iter().map(|s| s.authority).collect();
        assert_eq!(authorities, vec!["example.com", "example.com"]);
    });
}

#[test]
fn http1_refuses_malformed_heads_before_any_route() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let cases: &[(&[u8], Option<HeadError>)] = &[
            (b"GET  /hello HTTP/1.1\r\nhost: a\r\n\r\n", None),
            (b"GET /hello HTTP/1.1\r\nhost : a\r\n\r\n", None),
            (b"GET /hello HTTP/1.1\r\nhost: a\r\nx-a: b\r\n c\r\n\r\n", None),
            (b"GET /hello HTTP/1.1\nhost: a\n\n", None),
            (b"GET /hello HTTP/1.1\r\nhost: a\r\ncontent-length: 1\r\ntransfer-encoding: chunked\r\n\r\n", None),
            (b"GET /hello HTTP/1.1\r\nhost: a\r\ncontent-length: 1, 2\r\n\r\n", None),
            (b"GET /hello HTTP/1.1\r\nhost: a\r\ncontent-length: -1\r\n\r\n", None),
            (b"POST /hello HTTP/1.1\r\nhost: a\r\ntransfer-encoding: gzip\r\n\r\n", None),
            (b"POST /hello HTTP/1.0\r\nhost: a\r\ntransfer-encoding: chunked\r\n\r\n", None),
            // A major version other than 1 (505 by RFC 9110 is the SF
            // candidate; the driver refuses it as malformed).
            (b"GET /hello HTTP/2.0\r\nhost: a\r\n\r\n", None),
            (b"GET /a#b HTTP/1.1\r\nhost: a\r\n\r\n", Some(HeadError::Path)),
            (b"GET /a HTTP/1.1\r\nhost: a b\r\n\r\n", Some(HeadError::Authority)),
            (b"G(T /a HTTP/1.1\r\nhost: a\r\n\r\n", None),
            (b"\x00\x01\x02\r\n\r\n", None),
        ];
        for (request, error) in cases {
            let (status, connection) = h1_refused(&server, request).await;
            assert_eq!(
                (status, connection.as_deref()),
                (400, Some("close")),
                "{}",
                String::from_utf8_lossy(request)
            );
            let seen = app.refused().pop().unwrap();
            assert_eq!(
                seen.cause,
                RefusalCause::Malformed,
                "{}",
                String::from_utf8_lossy(request)
            );
            if error.is_some() {
                assert_eq!(&seen.error, error);
            }
        }
        assert!(app.served().is_empty(), "no route was consulted");
    });
}

#[test]
fn http1_refuses_a_tunnel_as_unsupported() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let (status, _) = h1_refused(
            &server,
            b"CONNECT example.com:443 HTTP/1.1\r\nhost: example.com:443\r\n\r\n",
        )
        .await;
        assert_eq!(status, 501);
        assert_eq!(app.refused()[0].cause, RefusalCause::Unsupported);
        assert_eq!(app.refused()[0].target.as_deref(), Some("example.com:443"));
    });
}

#[test]
fn http1_a_refused_head_request_gets_no_body() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(b"HEAD /hello HTTP/1.1\r\n\r\n").await;
        let r = c.head().await.unwrap();
        assert_eq!((r.status, r.header("content-length")), (400, Some("7")));
        // Bytes read with the head stay buffered; `closed` discards them.
        assert!(c.pending().is_empty(), "no body after the head");
        assert!(c.closed().await);
        assert!(c.pending().is_empty(), "no body after the head");
    });
}

#[test]
fn http2_requests_the_h2_crate_finds_malformed_are_reset_without_refuse() {
    run(async {
        // RFC 9113 §8.1.1: stream errors the h2 crate raises itself, before
        // the driver sees a stream; the handler's refusal sees none of them
        // and the connection survives (see `limits`).
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        let post = |length: &[&'static str]| {
            let mut fields = vec![
                (":method", "POST"),
                (":scheme", "http"),
                (":path", "/echo"),
                (":authority", "a"),
            ];
            fields.extend(length.iter().map(|v| ("content-length", *v)));
            literal(&fields)
        };
        // Two differing `content-length` values.
        raw.send(&frame(HEADERS, END_HEADERS, 1, &post(&["5", "6"])))
            .await;
        assert_eq!(raw.answer(1).await, RawAnswer::Reset(0x1), "PROTOCOL_ERROR");
        // DATA beyond `content-length`.
        let mut out = frame(HEADERS, END_HEADERS, 3, &post(&["3"]));
        out.extend(frame(DATA, END_STREAM, 3, b"too long"));
        raw.send(&out).await;
        assert_eq!(raw.answer(3).await, RawAnswer::Reset(0x1), "PROTOCOL_ERROR");
        let get = literal(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/hello"),
            (":authority", "a"),
        ]);
        raw.send(&frame(HEADERS, END_HEADERS | END_STREAM, 5, &get))
            .await;
        assert_eq!(
            raw.answer(5).await,
            RawAnswer::Status(8),
            "the connection survives"
        );
        assert!(app.refused().is_empty());
        assert!(server.ended().is_empty());
    });
}

#[test]
fn http2_refuses_a_host_that_contradicts_the_authority_and_the_connection_survives() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut c = H2Client::connect(server.addr).await;
        let mut req = h2_request("GET", "/hello");
        req.headers_mut()
            .insert("host", "other.example".parse().unwrap());
        let r = c.request(req, b"").await.unwrap();
        assert_eq!(r.status, 400);
        let mut req = h2_request("GET", "/hello");
        req.headers_mut()
            .append("host", "example.com".parse().unwrap());
        req.headers_mut()
            .append("host", "example.com".parse().unwrap());
        assert_eq!(c.request(req, b"").await.unwrap().status, 400);
        // The same connection serves the next request.
        assert_eq!(c.get("/hello").await.unwrap().text(), "hello, world");
        let seen = app.refused();
        assert_eq!(seen.len(), 2);
        for s in &seen {
            assert_eq!(
                (s.cause, s.version, s.error),
                (
                    RefusalCause::Malformed,
                    Some(Version::Http2),
                    Some(HeadError::Host)
                )
            );
            assert_eq!(
                (s.method.as_deref(), s.target.as_deref()),
                (Some("GET"), Some("/hello"))
            );
        }
        assert_eq!(app.served().len(), 1);
        assert!(server.ended().is_empty());
    });
}

#[test]
fn http2_refuses_a_stream_with_neither_authority_nor_host() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake().await;
        let block = literal(&[(":method", "GET"), (":scheme", "http"), (":path", "/hello")]);
        raw.send(&frame(HEADERS, END_HEADERS | END_STREAM, 1, &block))
            .await;
        assert_eq!(raw.answer(1).await, RawAnswer::Status(12), "400");
        // `Host` stands in for `:authority` (RFC 9113 §8.3.1).
        let block = literal(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/hello"),
            ("host", "example.org"),
        ]);
        raw.send(&frame(HEADERS, END_HEADERS | END_STREAM, 3, &block))
            .await;
        assert_eq!(raw.answer(3).await, RawAnswer::Status(8), "200");
        assert_eq!(app.served()[0].authority, "example.org");
        assert_eq!(app.refused()[0].cause, RefusalCause::Malformed);
        // What the h2 crate finds malformed it resets itself; the
        // connection survives that too.
        let block = literal(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/hello"),
            (":authority", "a"),
            ("connection", "keep-alive"),
        ]);
        raw.send(&frame(HEADERS, END_HEADERS | END_STREAM, 5, &block))
            .await;
        assert_eq!(raw.answer(5).await, RawAnswer::Reset(0x1), "PROTOCOL_ERROR");
        let block = literal(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/hello"),
            (":authority", "a"),
        ]);
        raw.send(&frame(HEADERS, END_HEADERS | END_STREAM, 7, &block))
            .await;
        assert_eq!(raw.answer(7).await, RawAnswer::Status(8));
    });
}

#[test]
fn http2_refuses_a_tunnel_and_other_protocols_as_unsupported() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut c = H2Client::connect(server.addr).await;
        let tunnel = http::Request::builder()
            .method("CONNECT")
            .uri("example.com:443")
            .body(())
            .unwrap();
        assert_eq!(c.request(tunnel, b"").await.unwrap().status, 501);
        let mut other = h2_request("CONNECT", "/chat");
        other
            .extensions_mut()
            .insert(h2::ext::Protocol::from_static("foo"));
        assert_eq!(c.request(other, b"").await.unwrap().status, 501);
        let causes: Vec<_> = app.refused().iter().map(|s| s.cause).collect();
        assert_eq!(
            causes,
            vec![RefusalCause::Unsupported, RefusalCause::Unsupported]
        );
        assert_eq!(c.get("/hello").await.unwrap().status, 200);
    });
}

#[test]
fn http2_a_refused_head_request_gets_no_body() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut c = H2Client::connect(server.addr).await;
        let mut req = h2_request("HEAD", "/hello");
        req.headers_mut()
            .insert("host", "other.example".parse().unwrap());
        let r = c.request(req, b"").await.unwrap();
        assert_eq!(
            (r.status, r.header("content-length"), r.body.len()),
            (400, Some("7"), 0)
        );
    });
}
