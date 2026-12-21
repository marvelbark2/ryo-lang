//! Every limit of `ConnectionLimits`, over both protocols: a request that
//! exceeds it is refused with the status of the interim reading (SFI-10),
//! and the connection survives where the protocol allows.

use std::time::Duration;

use bytes::Bytes;
use ryo_http::api::{BodyError, RefusalCause, Version};
use ryo_http::limits::{ConnectionConfig, ConnectionEnd};

use crate::support::*;

const SHORT: Duration = Duration::from_millis(300);

/// A head of exactly `len` bytes, its empty line included.
fn head_of(len: usize) -> Vec<u8> {
    let base = "GET /hello HTTP/1.1\r\nhost: a\r\nx: \r\n\r\n".len();
    let mut h = b"GET /hello HTTP/1.1\r\nhost: a\r\nx: ".to_vec();
    h.extend(std::iter::repeat_n(b'p', len - base));
    h.extend_from_slice(b"\r\n\r\n");
    assert_eq!(h.len(), len);
    h
}

fn fields(n: usize) -> String {
    (0..n).map(|i| format!("f{i}: v\r\n")).collect()
}

#[test]
fn http1_head_bytes_refuses_a_larger_head_with_431() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|l| l.head_bytes = 1024)).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(&head_of(1024)).await;
        assert_eq!(
            c.response().await.unwrap().status,
            200,
            "a head at the limit is served"
        );
        let mut c = H1Client::connect(server.addr).await;
        c.send(&head_of(1025)).await;
        let r = c.response().await.unwrap();
        assert_eq!((r.status, r.header("connection")), (431, Some("close")));
        assert!(c.closed().await);
        // The request line arrived whole, so it is offered (obligation 4:
        // a refused `HEAD` must get no body); none of the fields is.
        assert_eq!(
            app.refused(),
            vec![Seen {
                cause: RefusalCause::HeadTooLarge,
                version: Some(Version::Http11),
                method: Some("GET".to_owned()),
                target: Some("/hello".to_owned()),
                headers: None,
                error: None,
            }]
        );
        assert_eq!(
            server.ends(1).await,
            vec![ConnectionEnd::Refused(RefusalCause::HeadTooLarge)]
        );
    });
}

#[test]
fn http1_a_refused_head_whose_request_line_arrived_gets_no_body() {
    run(async {
        let app = App::new();
        let server = Server::start(
            Proto::H1,
            app.clone(),
            config(|l| {
                l.head_bytes = 1024;
                l.head_timeout = SHORT;
            }),
        )
        .await;
        // Too large, then too slow, then too large after blank lines (which
        // a server ignores before a request line): the request line
        // `HEAD /hello` arrived each time, so the answer is a head alone
        // (obligation 4).
        let mut large = b"HEAD /hello HTTP/1.1\r\nhost: a\r\nx: ".to_vec();
        large.extend(std::iter::repeat_n(b'p', 2000));
        large.extend_from_slice(b"\r\n\r\n");
        let slow = b"HEAD /hello HTTP/1.1\r\nhost: a\r\n".to_vec();
        let blank_first = [b"\r\n\r\n".as_slice(), &large].concat();
        for (request, status) in [(large, 431), (slow, 408), (blank_first, 431)] {
            let mut c = H1Client::connect(server.addr).await;
            c.send(&request).await;
            let r = c.head().await.unwrap();
            assert_eq!((r.status, r.header("content-length")), (status, Some("7")));
            assert!(c.pending().is_empty(), "no body after the {status} head");
            assert!(c.closed().await);
            assert!(c.pending().is_empty(), "no body after the {status} head");
        }
        let seen: Vec<_> = app
            .refused()
            .into_iter()
            .map(|s| (s.cause, s.method, s.target, s.headers))
            .collect();
        let line = |cause| {
            (
                cause,
                Some("HEAD".to_owned()),
                Some("/hello".to_owned()),
                None,
            )
        };
        assert_eq!(
            seen,
            vec![
                line(RefusalCause::HeadTooLarge),
                line(RefusalCause::HeadTimeout),
                line(RefusalCause::HeadTooLarge),
            ]
        );
    });
}

#[test]
fn http1_headers_refuses_more_fields_with_431() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        let at_limit = format!("GET /hello HTTP/1.1\r\nhost: a\r\n{}\r\n", fields(99));
        c.send(at_limit.as_bytes()).await;
        assert_eq!(
            c.response().await.unwrap().status,
            200,
            "100 fields are served"
        );
        let over = format!("GET /hello HTTP/1.1\r\nhost: a\r\n{}\r\n", fields(100));
        c.send(over.as_bytes()).await;
        let r = c.response().await.unwrap();
        assert_eq!(r.status, 431);
        assert!(c.closed().await);
        let seen = app.refused().pop().unwrap();
        assert_eq!(
            (
                seen.cause,
                seen.method.as_deref(),
                seen.target.as_deref(),
                seen.headers
            ),
            (
                RefusalCause::TooManyHeaders,
                Some("GET"),
                Some("/hello"),
                None
            )
        );
    });
}

#[test]
fn http1_head_timeout_refuses_a_slow_head_with_408() {
    run(async {
        let app = App::new();
        let server =
            Server::start(Proto::H1, app.clone(), config(|l| l.head_timeout = SHORT)).await;
        // Part of a head, then nothing.
        let mut c = H1Client::connect(server.addr).await;
        c.send(b"GET /hello HTTP/1.1\r\nhost: a\r\n").await;
        let r = c.response().await.unwrap();
        assert_eq!((r.status, r.header("connection")), (408, Some("close")));
        assert!(c.closed().await);
        // A head trickled a byte at a time is no faster.
        let mut c = H1Client::connect(server.addr).await;
        let started = tokio::time::Instant::now();
        let trickle = async {
            for b in b"GET /hello HTTP/1.1\r\nhost: a\r\nx-slow: yes\r\n" {
                if c.try_send(std::slice::from_ref(b)).await.is_err() {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        };
        trickle.await;
        let r = c.response().await.unwrap();
        assert_eq!(r.status, 408);
        assert!(started.elapsed() < Duration::from_secs(5));
        // The trickled request line was not complete when the time ran out,
        // so not even the version is offered.
        let causes: Vec<_> = app.refused().iter().map(|s| (s.cause, s.version)).collect();
        assert_eq!(
            causes,
            vec![
                (RefusalCause::HeadTimeout, Some(Version::Http11)),
                (RefusalCause::HeadTimeout, None)
            ]
        );
        assert_eq!(server.ends(2).await, vec![ConnectionEnd::HeadTimeout; 2]);
        assert!(app.served().is_empty());
    });
}

#[test]
fn idle_timeout_closes_an_idle_connection_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            let server =
                Server::start(proto, app.clone(), config(|l| l.idle_timeout = SHORT)).await;
            match proto {
                Proto::H1 => {
                    let mut c = H1Client::connect(server.addr).await;
                    c.send(get("/hello").as_bytes()).await;
                    assert_eq!(c.response().await.unwrap().status, 200);
                    assert!(c.closed().await);
                    // Nothing sent at all.
                    let mut c = H1Client::connect(server.addr).await;
                    assert!(c.closed().await);
                    assert_eq!(server.ends(2).await, vec![ConnectionEnd::IdleTimeout; 2]);
                }
                _ => {
                    let mut c = H2Client::connect(server.addr).await;
                    assert_eq!(c.get("/hello").await.unwrap().status, 200);
                    assert_eq!(server.ends(1).await, vec![ConnectionEnd::IdleTimeout]);
                    // GOAWAY(NO_ERROR), then the close.
                    c.ended().await.unwrap();
                }
            }
        }
    });
}

#[test]
fn read_timeout_fails_a_slow_body_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            let server =
                Server::start(proto, app.clone(), config(|l| l.read_timeout = SHORT)).await;
            let status = match proto {
                Proto::H1 => {
                    let mut c = H1Client::connect(server.addr).await;
                    c.send(b"POST /echo HTTP/1.1\r\nhost: a\r\ncontent-length: 10\r\n\r\nhalf.")
                        .await;
                    c.response().await.unwrap().status
                }
                _ => {
                    let c = H2Client::connect(server.addr).await;
                    let mut send = c.send.clone().ready().await.unwrap();
                    let (response, mut stream) = send
                        .send_request(h2_request("POST", "/echo"), false)
                        .unwrap();
                    stream
                        .send_data(Bytes::from_static(b"half."), false)
                        .unwrap();
                    let r = h2_read(response).await.unwrap();
                    drop(stream);
                    r.status
                }
            };
            assert_eq!(status, 408, "{proto:?}");
            assert_eq!(app.body_errors.borrow().as_slice(), &[BodyError::Timeout]);
        }
    });
}

#[test]
fn http1_send_timeout_ends_a_connection_whose_client_reads_nothing() {
    run(async {
        let app = App::new();
        let server =
            Server::start(Proto::H1, app.clone(), config(|l| l.send_timeout = SHORT)).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(get("/stream?n=100000000&size=1024").as_bytes())
            .await;
        assert_eq!(server.ends(1).await, vec![ConnectionEnd::SendTimeout]);
    });
}

#[test]
fn http2_send_timeout_resets_the_stream_and_the_connection_survives() {
    run(async {
        let app = App::new();
        let server =
            Server::start(Proto::H2, app.clone(), config(|l| l.send_timeout = SHORT)).await;
        let mut builder = h2::client::Builder::new();
        builder.initial_connection_window_size(16 << 20);
        let mut c = H2Client::connect_with(server.addr, builder).await;
        let mut send = c.send.clone().ready().await.unwrap();
        let (response, _) = send
            .send_request(h2_request("GET", "/stream?n=100000000&size=1024"), true)
            .unwrap();
        let response = within("the head", response).await.unwrap();
        let mut body = response.into_body();
        // Read what arrives without giving the window back.
        let reason = loop {
            match within("the reset", body.data()).await {
                Some(Ok(_)) => {}
                Some(Err(e)) => break e.reason(),
                None => panic!("the stream ended normally"),
            }
        };
        assert_eq!(reason, Some(h2::Reason::CANCEL));
        drop(body);
        assert_eq!(c.get("/hello").await.unwrap().status, 200);
        assert!(server.ended().is_empty());
    });
}

#[test]
fn http1_unread_drain_keeps_or_closes_the_connection() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|l| l.unread_drain = 1024)).await;
        let mut c = H1Client::connect(server.addr).await;
        let mut req = b"POST /ignore HTTP/1.1\r\nhost: a\r\ncontent-length: 1000\r\n\r\n".to_vec();
        req.extend(std::iter::repeat_n(b'z', 1000));
        c.send(&req).await;
        let r = c.response().await.unwrap();
        assert_eq!((r.status, r.header("connection")), (200, None));
        // The unread body was discarded; the connection serves the next.
        c.send(get("/hello").as_bytes()).await;
        assert_eq!(c.response().await.unwrap().text(), "hello, world");
        // More unread than `unread_drain`: the response says the connection
        // closes.
        c.send(b"POST /ignore HTTP/1.1\r\nhost: a\r\ncontent-length: 100000\r\n\r\n")
            .await;
        let r = c.response().await.unwrap();
        assert_eq!((r.status, r.header("connection")), (200, Some("close")));
        assert!(c.closed().await);
        assert_eq!(server.ends(1).await, vec![ConnectionEnd::Finished]);
    });
}

#[test]
fn max_body_is_refused_with_413_and_the_connection_survives_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            app.max_body.set(Some(1000));
            let server = Server::start(proto, app.clone(), config(|_| {})).await;
            let body = vec![b'm'; 2000];
            match proto {
                Proto::H1 => {
                    let mut c = H1Client::connect(server.addr).await;
                    // Declared length over the limit.
                    let mut req =
                        b"POST /limit HTTP/1.1\r\nhost: a\r\ncontent-length: 2000\r\n\r\n".to_vec();
                    req.extend_from_slice(&body);
                    c.send(&req).await;
                    assert_eq!(c.response().await.unwrap().status, 413);
                    // Chunked, found while reading.
                    let mut req =
                        b"POST /echo HTTP/1.1\r\nhost: a\r\ntransfer-encoding: chunked\r\n\r\n7d0\r\n".to_vec();
                    req.extend_from_slice(&body);
                    req.extend_from_slice(b"\r\n0\r\n\r\n");
                    c.send(&req).await;
                    assert_eq!(c.response().await.unwrap().status, 413);
                    c.send(get("/hello").as_bytes()).await;
                    assert_eq!(c.response().await.unwrap().status, 200);
                    settle().await;
                    assert!(server.ended().is_empty(), "the connection survives");
                }
                _ => {
                    let mut c = H2Client::connect(server.addr).await;
                    let mut req = h2_request("POST", "/limit");
                    req.headers_mut().insert("content-length", 2000.into());
                    assert_eq!(c.request(req, &body).await.unwrap().status, 413);
                    assert_eq!(
                        c.request(h2_request("POST", "/echo"), &body)
                            .await
                            .unwrap()
                            .status,
                        413
                    );
                    assert_eq!(c.get("/hello").await.unwrap().status, 200);
                    settle().await;
                    assert!(server.ended().is_empty(), "the connection survives");
                }
            }
            assert_eq!(
                app.body_errors.borrow().as_slice(),
                &[
                    BodyError::TooLarge { limit: 1000 },
                    BodyError::TooLarge { limit: 1000 }
                ],
                "{proto:?}"
            );
        }
    });
}

#[test]
fn http2_headers_refuses_more_fields_with_431_and_the_connection_survives() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut c = H2Client::connect(server.addr).await;
        let mut req = h2_request("GET", "/hello");
        // `:authority` is the first of the 100, as HTTP/1.1's `Host` is.
        for i in 0..99 {
            req.headers_mut().append(
                http::HeaderName::from_bytes(format!("f{i}").as_bytes()).unwrap(),
                "v".parse().unwrap(),
            );
        }
        assert_eq!(
            c.request(req.clone(), b"").await.unwrap().status,
            200,
            "100 fields"
        );
        req.headers_mut().append("one-more", "v".parse().unwrap());
        assert_eq!(c.request(req, b"").await.unwrap().status, 431);
        assert_eq!(c.get("/hello").await.unwrap().status, 200);
        let seen = app.refused().pop().unwrap();
        assert_eq!(
            (
                seen.cause,
                seen.version,
                seen.method.as_deref(),
                seen.target.as_deref()
            ),
            (
                RefusalCause::TooManyHeaders,
                Some(Version::Http2),
                Some("GET"),
                Some("/hello")
            )
        );
    });
}

/// A request over HTTP/2 whose head, measured as HTTP/1.1 measures it, is
/// exactly `len` bytes: `GET /hello` with `:authority` example.com and one
/// padding field.
fn h2_head_of(method: &str, len: usize) -> http::Request<()> {
    // "GET /hello HTTP/1.1\r\n" + "host: example.com\r\n" + "x: \r\n" + "\r\n".
    let base = method.len() + " /hello HTTP/1.1\r\n".len() + 19 + 5 + 2;
    let mut req = h2_request(method, "/hello");
    let pad = "p".repeat(len - base);
    req.headers_mut().insert("x", pad.parse().unwrap());
    req
}

#[test]
fn http2_head_bytes_refuses_a_larger_head_through_refuse_and_the_connection_survives() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|l| l.head_bytes = 1024)).await;
        let mut c = H2Client::connect(server.addr).await;
        let r = c.request(h2_head_of("GET", 1024), b"").await.unwrap();
        assert_eq!(r.status, 200, "a head at the limit is served");
        let r = c.request(h2_head_of("GET", 1025), b"").await.unwrap();
        assert_eq!(
            (r.status, r.text().as_str()),
            (431, "refused"),
            "the handler renders the refusal"
        );
        // The block was decoded whole: the request line is offered, not the
        // fields that are too large.
        assert_eq!(
            app.refused(),
            vec![Seen {
                cause: RefusalCause::HeadTooLarge,
                version: Some(Version::Http2),
                method: Some("GET".to_owned()),
                target: Some("/hello".to_owned()),
                headers: None,
                error: None,
            }]
        );
        // A refused `HEAD` gets its head and no body (obligation 4).
        let r = c.request(h2_head_of("HEAD", 1025), b"").await.unwrap();
        assert_eq!((r.status, r.body.len()), (431, 0));
        assert_eq!(app.refused().len(), 2);
        assert_eq!(
            c.get("/hello").await.unwrap().status,
            200,
            "the connection survives"
        );
        assert_eq!(app.served().len(), 2);
        assert!(server.ended().is_empty());
    });
}

#[test]
fn http2_a_head_within_head_bytes_with_one_field_too_many_reaches_refuse() {
    run(async {
        // The corner of the h2 crate's ceiling: a head of exactly
        // `head_bytes`, with `headers` and then `headers` + 1 small fields
        // (each counted by the h2 crate with 32 octets more), is still the
        // driver's to serve or refuse, never the h2 crate's 431.
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|l| l.head_bytes = 1024)).await;
        let mut c = H2Client::connect(server.addr).await;
        let with_fields = |n: usize| {
            let mut req = h2_request("GET", "/hello");
            let mut size = "GET /hello HTTP/1.1\r\nhost: example.com\r\n\r\n".len();
            // `:authority`, the fields below and `x` are the `n`.
            for i in 0..n - 2 {
                let name = format!("f{i}");
                size += name.len() + "v".len() + 4;
                req.headers_mut().append(
                    http::HeaderName::from_bytes(name.as_bytes()).unwrap(),
                    "v".parse().unwrap(),
                );
            }
            let pad = "p".repeat(1024 - size - "x: \r\n".len());
            req.headers_mut().append("x", pad.parse().unwrap());
            req
        };
        assert_eq!(c.request(with_fields(100), b"").await.unwrap().status, 200);
        let r = c.request(with_fields(101), b"").await.unwrap();
        assert_eq!((r.status, r.text().as_str()), (431, "refused"));
        let seen = app.refused();
        assert_eq!(seen.len(), 1);
        assert_eq!(seen[0].cause, RefusalCause::TooManyHeaders);
        assert_eq!(c.get("/hello").await.unwrap().status, 200);
    });
}

/// One request for `/cookies` as each protocol carries it, for the limits
/// that must agree: the host (a `Host` line over HTTP/1.1, `:authority` over
/// HTTP/2, as clients send it), `fields`, and a cookie of `crumbs`, on one
/// line over HTTP/1.1 and as a field each over HTTP/2 (RFC 9113 §8.2.3).
fn cookie_request(fields: &[(String, &str)], crumbs: &[String]) -> (String, http::Request<()>) {
    let mut line = "GET /cookies HTTP/1.1\r\nhost: example.com\r\n".to_owned();
    let mut req = http::Request::builder().uri("http://example.com/cookies");
    for (n, v) in fields {
        line.push_str(&format!("{n}: {v}\r\n"));
        req = req.header(n, *v);
    }
    line.push_str(&format!("cookie: {}\r\n\r\n", crumbs.join("; ")));
    for c in crumbs {
        req = req.header("cookie", c);
    }
    (line, req.body(()).unwrap())
}

/// Sends the same request to the same handler over both protocols, and
/// asserts that both answer `status` with `text`: HTTP/1.1 on one line,
/// HTTP/2 in crumbs.
async fn same_over_both(
    server: [&Server; 2],
    request: &(String, http::Request<()>),
    status: u16,
    text: &str,
) {
    let mut c = H1Client::connect(server[0].addr).await;
    c.send(request.0.as_bytes()).await;
    let one_line = c.response().await.unwrap();
    let mut c = H2Client::connect(server[1].addr).await;
    let crumbs = c.request(request.1.clone(), b"").await.unwrap();
    assert_eq!(
        (one_line.status, one_line.text().as_str()),
        (status, text),
        "over HTTP/1.1, on one line"
    );
    assert_eq!(
        (crumbs.status, crumbs.text().as_str()),
        (status, text),
        "over HTTP/2, in crumbs"
    );
}

#[test]
fn a_cookie_reaches_the_handler_as_one_field_over_both() {
    run(async {
        let app = App::new();
        let h1 = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let h2 = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let crumbs: Vec<String> = ["a=1", "b=2", "c=3"].map(str::to_owned).to_vec();
        same_over_both(
            [&h1, &h2],
            &cookie_request(&[], &crumbs),
            200,
            "1 a=1; b=2; c=3",
        )
        .await;
        same_over_both([&h1, &h2], &cookie_request(&[], &crumbs[..1]), 200, "1 a=1").await;
        // An empty last crumb: white space at the end of a value is no part
        // of it, on one line or joined.
        let ends_empty = ["a=1".to_owned(), String::new()];
        same_over_both([&h1, &h2], &cookie_request(&[], &ends_empty), 200, "1 a=1;").await;
        assert!(app.refused().is_empty());
        // Joining hides no malformed crumb: white space around a value is
        // malformed in HTTP/2 (RFC 9113 §8.2.1), in a crumb as in any field.
        let spaced = ["a=1".to_owned(), " b=2".to_owned(), "c=3".to_owned()];
        let mut c = H2Client::connect(h2.addr).await;
        let r = c
            .request(cookie_request(&[], &spaced).1, b"")
            .await
            .unwrap();
        assert_eq!((r.status, r.text().as_str()), (400, "refused"));
        assert_eq!(app.refused()[0].cause, RefusalCause::Malformed);
    });
}

#[test]
fn a_cookie_in_crumbs_meets_head_bytes_as_the_same_line_does_over_http1() {
    run(async {
        let app = App::new();
        let limits = || config(|l| l.head_bytes = 1024);
        let h1 = Server::start(Proto::H1, app.clone(), limits()).await;
        let h2 = Server::start(Proto::H2, app.clone(), limits()).await;
        // Forty crumbs, padded so that the HTTP/1.1 head is exactly `len`
        // bytes. Counted as a line each, the crumbs would pass `head_bytes`
        // by 8 bytes for each one after the first.
        let of = |len: usize| {
            let mut crumbs: Vec<String> = (0..39).map(|i| format!("c{i}=v")).collect();
            crumbs.push("p=".to_owned());
            let short = len - cookie_request(&[], &crumbs).0.len();
            crumbs[39].push_str(&"x".repeat(short));
            (cookie_request(&[], &crumbs), crumbs.join("; "))
        };
        let (inside, joined) = of(1024);
        assert_eq!(inside.0.len(), 1024);
        same_over_both([&h1, &h2], &inside, 200, &format!("1 {joined}")).await;
        assert!(app.refused().is_empty(), "a head at the limit is served");
        let (over, _) = of(1025);
        assert_eq!(over.0.len(), 1025);
        same_over_both([&h1, &h2], &over, 431, "refused").await;
        let causes: Vec<_> = app.refused().iter().map(|s| s.cause).collect();
        assert_eq!(causes, vec![RefusalCause::HeadTooLarge; 2]);
    });
}

#[test]
fn a_cookie_in_crumbs_is_one_of_headers_as_the_same_line_is_over_http1() {
    run(async {
        let app = App::new();
        let limits = || config(|l| l.headers = 10);
        let h1 = Server::start(Proto::H1, app.clone(), limits()).await;
        let h2 = Server::start(Proto::H2, app.clone(), limits()).await;
        // `host`, `n` fields and a cookie in five crumbs: `n` + 2 fields
        // with the crumbs as one, `n` + 6 with each on its own.
        let crumbs: Vec<String> = (0..5).map(|i| format!("c{i}=v")).collect();
        let joined = crumbs.join("; ");
        let of = |n: usize| {
            let fields: Vec<(String, &str)> = (0..n).map(|i| (format!("f{i}"), "v")).collect();
            cookie_request(&fields, &crumbs)
        };
        same_over_both([&h1, &h2], &of(8), 200, &format!("1 {joined}")).await;
        assert!(app.refused().is_empty(), "ten fields are served");
        same_over_both([&h1, &h2], &of(9), 431, "refused").await;
        let causes: Vec<_> = app.refused().iter().map(|s| s.cause).collect();
        assert_eq!(causes, vec![RefusalCause::TooManyHeaders; 2]);
    });
}

#[test]
fn a_cookie_in_as_many_crumbs_as_headers_is_below_the_h2_crates_ceiling() {
    run(async {
        // The corner that the ceiling must still admit (D-39): `headers`
        // fields, all but the cookie as small as they can be, and a cookie
        // in `headers` crumbs. The h2 crate counts 7,300 bytes and more of
        // it, over twice `head_bytes` plus 32 for each of `headers` + 8
        // fields (5,504), below the ceiling (8,704).
        let app = App::new();
        let limits = || config(|l| l.head_bytes = 1024);
        let h1 = Server::start(Proto::H1, app.clone(), limits()).await;
        let h2 = Server::start(Proto::H2, app.clone(), limits()).await;
        let fields = vec![("f".to_owned(), ""); 98];
        let crumbs = vec!["a".to_owned(); 100];
        let request = cookie_request(&fields, &crumbs);
        assert!(request.0.len() <= 1024);
        same_over_both(
            [&h1, &h2],
            &request,
            200,
            &format!("1 {}", crumbs.join("; ")),
        )
        .await;
    });
}

#[test]
fn http2_a_cookie_in_more_crumbs_than_headers_may_get_the_h2_crates_own_431() {
    run(async {
        // The one case where a cookie's crumbs still decide (D-39): with
        // `headers` 4 the ceiling is 2,560 bytes (twice 1,024 plus 32 for
        // each of 2 × 4 + 8 fields), and the h2 crate counts each of 70
        // crumbs of one letter with 39 bytes. On one line, the cookie is
        // served over HTTP/1.1.
        let app = App::new();
        let limits = || {
            config(|l| {
                l.head_bytes = 1024;
                l.headers = 4;
            })
        };
        let h1 = Server::start(Proto::H1, app.clone(), limits()).await;
        let h2 = Server::start(Proto::H2, app.clone(), limits()).await;
        let crumbs = vec!["a".to_owned(); 70];
        let (line, req) = cookie_request(&[], &crumbs);
        let mut c = H1Client::connect(h1.addr).await;
        c.send(line.as_bytes()).await;
        assert_eq!(c.response().await.unwrap().status, 200);
        let mut c = H2Client::connect(h2.addr).await;
        let r = c.request(req, b"").await.unwrap();
        assert_eq!(
            (r.status, r.body.len()),
            (431, 0),
            "the h2 crate's own answer"
        );
        assert!(app.refused().is_empty(), "the handler saw nothing");
        // The connection survives; as many crumbs as `headers` are served.
        let (_, req) = cookie_request(&[], &crumbs[..4]);
        let r = c.request(req, b"").await.unwrap();
        assert_eq!((r.status, r.text().as_str()), (200, "1 a; a; a; a"));
        assert!(h2.ended().is_empty());
    });
}

/// Limits that put the h2 crate's ceiling at 5,504 bytes: `head_bytes`
/// 1,024 and `headers` 50, so twice 1,024 plus 32 for each of 2 × 50 + 8
/// fields. Low enough that one frame can pass it with room to spare.
fn low_ceiling() -> ConnectionConfig {
    config(|l| {
        l.head_bytes = 1024;
        l.headers = 50;
    })
}

/// A field block of `:method GET`, `:path /hello`, `:authority a` and one
/// field `x` of `len` bytes, as literals without Huffman coding.
fn block_with_x(len: usize) -> Vec<u8> {
    let big = "p".repeat(len);
    literal(&[
        (":method", "GET"),
        (":scheme", "http"),
        (":path", "/hello"),
        (":authority", "a"),
        ("x", &big),
    ])
}

/// `block` as a HEADERS frame (with `END_STREAM`) and `parts` - 1
/// CONTINUATION frames, the last with `END_HEADERS`.
fn split_block(id: u32, block: &[u8], parts: usize) -> Vec<u8> {
    let size = block.len().div_ceil(parts);
    let mut out = Vec::new();
    for (i, piece) in block.chunks(size).enumerate() {
        let last = (i + 1) * size >= block.len();
        let end_headers = if last { END_HEADERS } else { 0 };
        if i == 0 {
            out.extend(frame(HEADERS, END_STREAM | end_headers, id, piece));
        } else {
            out.extend(frame(CONTINUATION, end_headers, id, piece));
        }
    }
    out
}

#[test]
fn http2_head_bytes_reaches_refuse_across_continuation_frames() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|l| l.head_bytes = 1024)).await;
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        // 2000 bytes: over `head_bytes`, below the ceiling (8,704 bytes).
        raw.send(&split_block(1, &block_with_x(2000), 3)).await;
        let reply = raw.reply(1).await.expect("an answer");
        assert_eq!(reply.body, b"refused", "the handler's answer: {reply:?}");
        assert_eq!(app.refused()[0].cause, RefusalCause::HeadTooLarge);
        raw.send(&frame(
            HEADERS,
            END_HEADERS | END_STREAM,
            3,
            &block_with_x(1),
        ))
        .await;
        assert_eq!(
            raw.answer(3).await,
            RawAnswer::Status(8),
            "the connection survives"
        );
    });
}

#[test]
fn http2_a_block_past_the_ceiling_gets_the_h2_crates_own_431() {
    run(async {
        // The one documented exception (D-37): past the ceiling the h2
        // crate answers 431 itself, a head with no body, without the
        // handler; the connection survives.
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), low_ceiling()).await;
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        // 6000 bytes: past the ceiling of 5,504 bytes, in one HEADERS frame,
        // then across HEADERS and two CONTINUATION frames.
        raw.send(&frame(
            HEADERS,
            END_HEADERS | END_STREAM,
            1,
            &block_with_x(6000),
        ))
        .await;
        let reply = raw.reply(1).await.expect("an answer");
        assert!(reply.head_only && reply.reset.is_none(), "{reply:?}");
        raw.send(&split_block(3, &block_with_x(6000), 3)).await;
        let reply = raw.reply(3).await.expect("an answer");
        assert!(reply.head_only && reply.reset.is_none(), "{reply:?}");
        assert!(app.refused().is_empty(), "the handler saw nothing");
        raw.send(&frame(
            HEADERS,
            END_HEADERS | END_STREAM,
            5,
            &block_with_x(1),
        ))
        .await;
        assert_eq!(
            raw.answer(5).await,
            RawAnswer::Status(8),
            "the connection survives"
        );
        assert!(server.ended().is_empty());
    });
}

#[test]
fn http2_a_field_spread_past_the_ceiling_closes_the_connection_with_compression_error() {
    run(async {
        // The third outcome past the ceiling. Once a block is over it, the
        // h2 crate decodes the rest only to keep HPACK in step, and closes
        // the connection when what it could not yet decode (an unfinished
        // field) and the next CONTINUATION frame together pass the ceiling.
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), low_ceiling()).await;
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        // A field `x` of 6,000 bytes puts the block past the ceiling of
        // 5,504 bytes; a field `y` of 9,000 bytes follows. In frames of
        // about 3,000 bytes, `y` is still unfinished when the next frame
        // would make it pass the ceiling.
        let (x, y) = ("p".repeat(6000), "q".repeat(9000));
        let block = literal(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/hello"),
            (":authority", "a"),
            ("x", &x),
            ("y", &y),
        ]);
        raw.send(&split_block(1, &block, 5)).await;
        assert_eq!(
            raw.answer(1).await,
            RawAnswer::GoAway(0x9),
            "COMPRESSION_ERROR"
        );
        assert_eq!(server.ends(1).await, vec![ConnectionEnd::ProtocolError]);
        // The same block in one frame gets the h2 crate's 431, and the
        // connection survives.
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        raw.send(&frame(HEADERS, END_HEADERS | END_STREAM, 1, &block))
            .await;
        let reply = raw.reply(1).await.expect("an answer");
        assert!(reply.head_only && reply.reset.is_none(), "{reply:?}");
        assert!(app.refused().is_empty() && app.served().is_empty());
        assert_eq!(server.ended(), vec![ConnectionEnd::ProtocolError]);
    });
}

#[test]
fn http2_the_h2_crates_own_guards_end_the_connection_as_abuse() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), low_ceiling()).await;
        // A flood of CONTINUATION frames that never ends the field block.
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        let piece = literal(&[("x", "y")]);
        let mut flood = frame(HEADERS, END_STREAM, 1, &block_with_x(1));
        for _ in 0..50 {
            flood.extend(frame(CONTINUATION, 0, 1, &piece));
        }
        raw.send(&flood).await;
        assert_eq!(
            raw.answer(1).await,
            RawAnswer::GoAway(0xb),
            "ENHANCE_YOUR_CALM"
        );
        // A field block more than four times the ceiling.
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        raw.send(&split_block(1, &block_with_x(23_000), 2)).await;
        assert_eq!(
            raw.answer(1).await,
            RawAnswer::GoAway(0xb),
            "ENHANCE_YOUR_CALM"
        );
        assert_eq!(
            server.ends(2).await,
            vec![ConnectionEnd::Abuse; 2],
            "the driver's own count of reset streams is not involved"
        );
        assert!(app.refused().is_empty() && app.served().is_empty());
    });
}

#[test]
fn http2_head_timeout_closes_a_connection_whose_field_block_is_slow() {
    run(async {
        let app = App::new();
        let server =
            Server::start(Proto::H2, app.clone(), config(|l| l.head_timeout = SHORT)).await;
        // A HEADERS frame without END_HEADERS, and no CONTINUATION.
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        let block = literal(&[(":method", "GET"), (":scheme", "http"), (":path", "/hello")]);
        raw.send(&frame(HEADERS, END_STREAM, 1, &block)).await;
        let answer = raw.answer(1).await;
        assert_eq!(answer, RawAnswer::Closed);
        assert!(raw.closed().await);
        // A HEADERS frame trickled a byte at a time.
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        let block = literal(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/hello"),
            (":authority", "a"),
        ]);
        let f = frame(HEADERS, END_STREAM | END_HEADERS, 1, &block);
        for b in &f {
            if raw.stream.try_write(std::slice::from_ref(b)).is_err() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(40)).await;
        }
        assert!(raw.closed().await);
        // No preface at all (and nothing sent in answer to the server's
        // SETTINGS, which would be read as a preface).
        let mut raw = RawH2::connect(server.addr).await;
        let mut sink = Vec::new();
        within(
            "the close",
            tokio::io::AsyncReadExt::read_to_end(&mut raw.stream, &mut sink),
        )
        .await
        .unwrap();
        assert_eq!(server.ends(3).await, vec![ConnectionEnd::HeadTimeout; 3]);
        assert!(app.served().is_empty());
    });
}

#[test]
fn http2_streams_is_advertised_and_held() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|l| l.streams = 2)).await;
        let mut c = H2Client::connect(server.addr).await;
        // One exchange first, so that the client has the server's SETTINGS.
        assert_eq!(c.get("/hello").await.unwrap().status, 200);
        let mut open = Vec::new();
        for _ in 0..2 {
            let mut send = c.send.clone().ready().await.unwrap();
            open.push(
                send.send_request(h2_request("POST", "/echo"), false)
                    .unwrap(),
            );
        }
        // The third waits for one of the two to end.
        let send = c.send.clone();
        let third = tokio::task::spawn_local(async move {
            let mut send = send.ready().await.unwrap();
            let (response, _) = send
                .send_request(h2_request("GET", "/hello"), true)
                .unwrap();
            h2_read(response).await.unwrap().status
        });
        settle().await;
        tokio::time::sleep(Duration::from_millis(100)).await;
        assert_eq!(app.served().len(), 3, "the third stream waits");
        let (response, mut stream) = open.remove(0);
        stream.send_data(Bytes::from_static(b"done"), true).unwrap();
        assert_eq!(h2_read(response).await.unwrap().text(), "done");
        assert_eq!(within("the third stream", third).await.unwrap(), 200);
    });
}

#[test]
fn http2_streams_over_the_limit_are_refused() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|l| l.streams = 2)).await;
        // A client that ignores the setting.
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        for id in [1, 3, 5] {
            let block = literal(&[
                (":method", "POST"),
                (":scheme", "http"),
                (":path", "/echo"),
                (":authority", "a"),
            ]);
            raw.send(&frame(HEADERS, END_HEADERS, id, &block)).await;
        }
        assert_eq!(raw.answer(5).await, RawAnswer::Reset(0x7), "REFUSED_STREAM");
        raw.send(&frame(DATA, END_STREAM, 1, b"one")).await;
        assert_eq!(raw.answer(1).await, RawAnswer::Status(8));
        assert_eq!(app.served().len(), 2);
    });
}

#[test]
fn http2_pending_resets_closes_the_connection_on_a_reset_flood() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|l| l.pending_resets = 2)).await;
        let c = H2Client::connect(server.addr).await;
        // Two resets while their handlers unwind are tolerated.
        let mut futures = Vec::new();
        for _ in 0..2 {
            let mut send = c.send.clone().ready().await.unwrap();
            futures.push(
                send.send_request(h2_request("GET", "/sleep?ms=1500"), true)
                    .unwrap()
                    .0,
            );
        }
        settle().await;
        drop(futures);
        settle().await;
        assert!(server.ended().is_empty());
        // A third is one too many.
        let mut send = c.send.clone().ready().await.unwrap();
        let f = send
            .send_request(h2_request("GET", "/sleep?ms=1500"), true)
            .unwrap()
            .0;
        settle().await;
        drop(f);
        let e = c.ended().await.unwrap_err();
        assert_eq!(e.reason(), Some(h2::Reason::ENHANCE_YOUR_CALM));
        assert_eq!(server.ends(1).await, vec![ConnectionEnd::ResetFlood]);
    });
}

#[test]
fn http2_ping_timeout_closes_a_connection_that_does_not_answer() {
    run(async {
        let app = App::new();
        let server = Server::start(
            Proto::H2,
            app.clone(),
            config(|l| {
                l.ping_interval = Duration::from_millis(200);
                l.ping_timeout = Duration::from_millis(200);
            }),
        )
        .await;
        // A client that answers pings (the h2 crate's) stays connected.
        let mut c = H2Client::connect(server.addr).await;
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!(c.get("/hello").await.unwrap().status, 200);
        assert!(server.ended().is_empty());
        // One that reads nothing does not.
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake().await;
        assert_eq!(server.ends(1).await, vec![ConnectionEnd::PingTimeout]);
        drop(raw);
    });
}

#[test]
fn the_cleartext_driver_waits_idle_timeout_for_a_first_byte_and_head_timeout_for_the_rest() {
    run(async {
        let app = App::new();
        let server = Server::start(
            Proto::Cleartext,
            app.clone(),
            config(|l| {
                l.idle_timeout = SHORT;
                l.head_timeout = SHORT;
            }),
        )
        .await;
        let mut c = H1Client::connect(server.addr).await;
        assert!(c.closed().await);
        // Part of the preface, then nothing.
        let mut c = H1Client::connect(server.addr).await;
        c.send(&PREFACE[..10]).await;
        assert!(c.closed().await);
        assert_eq!(
            server.ends(2).await,
            vec![ConnectionEnd::IdleTimeout, ConnectionEnd::HeadTimeout]
        );
    });
}
