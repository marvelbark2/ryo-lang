//! Every limit of `ConnectionLimits`, over both protocols: a request that
//! exceeds it is refused with the status of the interim reading (SFI-10),
//! and the connection survives where the protocol allows.

use std::time::Duration;

use bytes::Bytes;
use ryo_http::api::{BodyError, RefusalCause, Version};
use ryo_http::limits::ConnectionEnd;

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
        // Nothing of the head is offered but its version.
        assert_eq!(
            app.refused(),
            vec![Seen {
                cause: RefusalCause::HeadTooLarge,
                version: Some(Version::Http11),
                method: None,
                target: None,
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
        for i in 0..100 {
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

#[test]
fn http2_head_bytes_refuses_a_larger_field_list_with_431_and_the_connection_survives() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|l| l.head_bytes = 1024)).await;
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake().await;
        let big = "p".repeat(2000);
        let block = literal(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/hello"),
            (":authority", "a"),
            ("x", &big),
        ]);
        raw.send(&frame(HEADERS, END_HEADERS | END_STREAM, 1, &block))
            .await;
        assert_eq!(raw.answer(1).await, RawAnswer::Status(431));
        let seen = app.refused();
        assert_eq!(seen.len(), 1, "the refusal reached the handler");
        assert_eq!(
            (
                seen[0].cause,
                seen[0].version,
                seen[0].method.as_deref(),
                seen[0].target.as_deref()
            ),
            (
                RefusalCause::HeadTooLarge,
                Some(Version::Http2),
                Some("GET"),
                Some("/hello")
            )
        );
        let block = literal(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/hello"),
            (":authority", "a"),
        ]);
        raw.send(&frame(HEADERS, END_HEADERS | END_STREAM, 3, &block))
            .await;
        assert_eq!(
            raw.answer(3).await,
            RawAnswer::Status(200),
            "the connection survives"
        );
    });
}

#[test]
fn http2_a_field_block_far_larger_than_head_bytes_closes_the_connection() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|l| l.head_bytes = 1024)).await;
        let mut raw = RawH2::connect(server.addr).await;
        raw.handshake_acked().await;
        // HEADERS and CONTINUATION frames past twice the limit: nothing to
        // answer on, so the connection ends.
        let block = literal(&[
            (":method", "GET"),
            (":scheme", "http"),
            (":path", "/hello"),
            (":authority", "a"),
        ]);
        raw.send(&frame(HEADERS, END_STREAM, 1, &block)).await;
        let filler = vec![0u8; 1024];
        for _ in 0..3 {
            raw.send(&frame(CONTINUATION, 0, 1, &filler)).await;
        }
        assert_eq!(
            raw.answer(1).await,
            RawAnswer::GoAway(0xb),
            "ENHANCE_YOUR_CALM"
        );
        assert_eq!(
            server.ends(1).await,
            vec![ConnectionEnd::Refused(RefusalCause::HeadTooLarge)]
        );
        assert!(app.served().is_empty() && app.refused().is_empty());
    });
}

#[test]
fn http2_a_smaller_stream_window_applies_once_the_client_acknowledges_it() {
    run(async {
        let app = App::new();
        let server =
            Server::start(Proto::H2, app.clone(), config(|l| l.stream_window = 1000)).await;
        let mut raw = RawH2::connect(server.addr).await;
        let echo = literal(&[
            (":method", "POST"),
            (":scheme", "http"),
            (":path", "/echo"),
            (":authority", "a"),
        ]);
        // Before the client has seen the server's SETTINGS, the default
        // window (65,535) holds.
        raw.handshake().await;
        raw.send(&frame(HEADERS, END_HEADERS, 1, &echo)).await;
        raw.send(&frame(DATA, END_STREAM, 1, &[b'a'; 5000])).await;
        assert_eq!(raw.answer(1).await, RawAnswer::Status(200));
        // Reading the answer acknowledged the SETTINGS: 1,000 holds now.
        raw.send(&frame(HEADERS, END_HEADERS, 3, &echo)).await;
        raw.send(&frame(DATA, END_STREAM, 3, &[b'b'; 5000])).await;
        assert_eq!(
            raw.answer(3).await,
            RawAnswer::Reset(0x3),
            "FLOW_CONTROL_ERROR"
        );
        assert!(server.ended().is_empty(), "the connection survives");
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
        assert_eq!(raw.answer(1).await, RawAnswer::Status(200));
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
