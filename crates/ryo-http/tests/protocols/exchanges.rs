//! Complete exchanges: the same handler over every driver, keep-alive,
//! request bodies, and each kind of response body.

use std::rc::Rc;

use bytes::Bytes;
use ryo_http::api::{SendFailure, SendOutcome, Version};
use ryo_http::limits::ConnectionEnd;

use crate::support::*;

/// The handler of `tests/memory.rs::a_fixed_response_is_served_alike_over_http1_and_http2`,
/// over the real drivers: HTTP/1.1, HTTP/2 after TLS-style prior agreement,
/// and both behind the clear-text sniffer.
#[test]
fn a_fixed_response_is_served_alike_over_http1_and_http2() {
    run(async {
        let fixed = Rc::new(Fixed::default());
        let h1 = Server::start(Proto::H1, fixed.clone(), config(|_| {})).await;
        let h2 = Server::start(Proto::H2, fixed.clone(), config(|_| {})).await;
        let both = Server::start(Proto::Cleartext, fixed.clone(), config(|_| {})).await;
        let mut answers = Vec::new();
        for addr in [h1.addr, both.addr] {
            let mut c = H1Client::connect(addr).await;
            c.send(get("/hello").as_bytes()).await;
            let r = c.response().await.unwrap();
            answers.push((
                r.status,
                r.header("content-type").map(str::to_owned),
                r.body.clone(),
            ));
            assert_eq!(r.header("content-length"), Some("12"));
            assert!(r.header("date").is_some());
        }
        for addr in [h2.addr, both.addr] {
            let mut c = H2Client::connect(addr).await;
            let r = c.get("/hello").await.unwrap();
            answers.push((
                r.status,
                r.header("content-type").map(str::to_owned),
                r.body.clone(),
            ));
            assert_eq!(r.header("content-length"), Some("12"));
            assert!(r.header("date").is_some());
        }
        for a in &answers {
            assert_eq!(
                a,
                &(200, Some("text/plain".to_owned()), b"hello, world".to_vec())
            );
        }
        assert_eq!(fixed.served.get(), 4);
    });
}

#[test]
fn delivery_is_reported_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            let server = Server::start(proto, app.clone(), config(|_| {})).await;
            match proto {
                Proto::H1 => {
                    let mut c = H1Client::connect(server.addr).await;
                    c.send(get("/watch").as_bytes()).await;
                    assert_eq!(c.response().await.unwrap().text(), "watched");
                }
                _ => {
                    let mut c = H2Client::connect(server.addr).await;
                    assert_eq!(c.get("/watch").await.unwrap().text(), "watched");
                }
            }
            settle().await;
            assert_eq!(
                app.outcomes.borrow().as_slice(),
                &[SendOutcome::Complete { body_bytes: 7 }],
                "{proto:?}"
            );
        }
    });
}

#[test]
fn http1_serves_pipelined_requests_in_turn_on_one_connection() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(
            b"GET /hello HTTP/1.1\r\nhost: a\r\n\r\n\
              POST /echo HTTP/1.1\r\nhost: a\r\ncontent-length: 3\r\n\r\nabc\
              POST /echo HTTP/1.1\r\nhost: a\r\ntransfer-encoding: chunked\r\n\r\n2\r\nhi\r\n3;x=y\r\n!!!\r\n0\r\nt: 1\r\n\r\n\
              GET /stream?n=2&size=3 HTTP/1.1\r\nhost: a\r\n\r\n",
        )
        .await;
        let r = c.response().await.unwrap();
        assert_eq!((r.status, r.text().as_str()), (200, "hello, world"));
        let r = c.response().await.unwrap();
        assert_eq!(r.text(), "abc");
        let r = c.response().await.unwrap();
        assert_eq!(r.text(), "hi!!!");
        let r = c.response().await.unwrap();
        assert!(r.chunked);
        assert_eq!(r.text(), "xxxxxx");
        assert_eq!(app.served().len(), 4);
        assert_eq!(app.served()[1].declared, Some(3));
        assert_eq!(app.served()[2].declared, None);
        // `connection: close` is honoured after the response.
        c.send(b"GET /hello HTTP/1.1\r\nhost: a\r\nconnection: close\r\n\r\n")
            .await;
        let r = c.response().await.unwrap();
        assert_eq!(r.header("connection"), Some("close"));
        assert!(c.closed().await);
        assert_eq!(server.ends(1).await, vec![ConnectionEnd::Finished]);
    });
}

#[test]
fn http10_closes_unless_keep_alive_is_asked() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(b"GET /hello HTTP/1.0\r\nhost: a\r\nconnection: keep-alive\r\n\r\n")
            .await;
        let r = c.response().await.unwrap();
        assert_eq!(r.header("connection"), Some("keep-alive"));
        // A body of unknown length is delimited by the close for HTTP/1.0.
        c.send(b"GET /stream?n=2&size=2 HTTP/1.0\r\nhost: a\r\n\r\n")
            .await;
        let r = c.response().await.unwrap();
        assert!(!r.chunked);
        assert_eq!(r.text(), "xxxx");
        assert_eq!(app.served()[0].version, Version::Http10);
        assert_eq!(server.ends(1).await, vec![ConnectionEnd::Finished]);
    });
}

#[test]
fn http1_sends_100_continue_on_the_first_poll_of_the_body() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(
            b"POST /echo HTTP/1.1\r\nhost: a\r\ncontent-length: 4\r\nexpect: 100-continue\r\n\r\n",
        )
        .await;
        let interim = c.head().await.unwrap();
        assert_eq!(interim.status, 100);
        c.send(b"body").await;
        let r = c.response().await.unwrap();
        assert_eq!((r.status, r.text().as_str()), (200, "body"));
        // A handler that never reads gets no interim; the client may or may
        // not send its body, so the connection closes.
        c.send(b"POST /ignore HTTP/1.1\r\nhost: a\r\ncontent-length: 4\r\nexpect: 100-continue\r\n\r\n")
            .await;
        let r = c.response().await.unwrap();
        assert_eq!(r.status, 200);
        assert_eq!(r.header("connection"), Some("close"));
        assert!(c.closed().await);
    });
}

#[test]
fn http1_writes_each_kind_of_response_body() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(get("/sized-stream?n=3&size=4").as_bytes()).await;
        let r = c.response().await.unwrap();
        assert_eq!(
            (r.chunked, r.header("content-length"), r.body.len()),
            (false, Some("12"), 12)
        );
        c.send(get("/big?n=300000").as_bytes()).await;
        let r = c.response().await.unwrap();
        assert_eq!(r.body.len(), 300_000);
        assert!(r.body.iter().all(|&b| b == b'b'));
        c.send(get("/file?n=200000").as_bytes()).await;
        let r = c.response().await.unwrap();
        assert_eq!(r.header("content-length"), Some("200000"));
        assert_eq!(r.body.len(), 200_000);
        for code in [204, 304] {
            c.send(get(&format!("/status?c={code}")).as_bytes()).await;
            let r = c.response().await.unwrap();
            assert_eq!(r.status, code);
            assert_eq!(r.header("content-length"), None);
            assert_eq!(r.header("transfer-encoding"), None);
        }
        c.send(get("/status?c=205").as_bytes()).await;
        let r = c.response().await.unwrap();
        assert_eq!((r.status, r.header("content-length")), (205, Some("0")));
        // HEAD: the length the body would have had, and no body: the next
        // response follows the head at once.
        c.send(b"HEAD /hello HTTP/1.1\r\nhost: a\r\n\r\nGET /hello HTTP/1.1\r\nhost: a\r\n\r\n")
            .await;
        let r = c.head().await.unwrap();
        assert_eq!((r.status, r.header("content-length")), (200, Some("12")));
        let r = c.response().await.unwrap();
        assert_eq!(r.text(), "hello, world");
        c.send(b"HEAD /stream HTTP/1.1\r\nhost: a\r\n\r\nGET /hello HTTP/1.1\r\nhost: a\r\n\r\n")
            .await;
        let r = c.head().await.unwrap();
        assert_eq!(
            (r.header("content-length"), r.header("transfer-encoding")),
            (None, None)
        );
        assert_eq!(c.response().await.unwrap().text(), "hello, world");
    });
}

#[test]
fn http1_closes_without_writing_when_not_answered_or_when_a_stream_fails() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(get("/none").as_bytes()).await;
        assert!(c.closed().await);
        assert!(c.pending().is_empty());
        let mut c = H1Client::connect(server.addr).await;
        c.send(get("/fail").as_bytes()).await;
        let r = c.head().await.unwrap();
        assert_eq!(r.header("transfer-encoding"), Some("chunked"));
        assert!(c.closed().await);
        settle().await;
        assert_eq!(
            app.outcomes.borrow().as_slice(),
            &[SendOutcome::Failed {
                head_sent: true,
                body_bytes: 7,
                cause: SendFailure::Body
            }]
        );
        let mut ends = server.ends(2).await;
        ends.sort_by_key(|e| format!("{e:?}"));
        assert_eq!(ends, vec![ConnectionEnd::Finished, ConnectionEnd::Finished]);
    });
}

#[test]
fn http2_writes_each_kind_of_response_body_with_flow_control() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut c = H2Client::connect(server.addr).await;
        let r = c.get("/stream?n=3&size=5").await.unwrap();
        assert_eq!((r.header("content-length"), r.body.len()), (None, 15));
        let r = c.get("/sized-stream?n=3&size=4").await.unwrap();
        assert_eq!((r.header("content-length"), r.body.len()), (Some("12"), 12));
        // Larger than the client's windows (64 KiB): the driver waits for
        // capacity.
        let r = c.get("/big?n=1000000").await.unwrap();
        assert_eq!(r.body.len(), 1_000_000);
        let r = c.get("/file?n=300000").await.unwrap();
        assert_eq!(r.body.len(), 300_000);
        let r = c.get("/status?c=204").await.unwrap();
        assert_eq!(
            (r.status, r.header("content-length"), r.body.len()),
            (204, None, 0)
        );
        let r = c.request(h2_request("HEAD", "/hello"), b"").await.unwrap();
        assert_eq!(
            (r.status, r.header("content-length"), r.body.len()),
            (200, Some("12"), 0)
        );
        assert_eq!(app.served()[0].version, Version::Http2);
    });
}

#[test]
fn http2_streams_run_concurrently_and_a_slow_reader_is_held_by_flow_control() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        // The client's connection window is large, so that only the stream
        // window holds back the response nobody reads yet.
        let mut builder = h2::client::Builder::new();
        builder.initial_connection_window_size(16 << 20);
        let c = H2Client::connect_with(server.addr, builder).await;
        let mut send = c.send.clone().ready().await.unwrap();
        // A large response nobody reads yet, and small ones beside it.
        let (big, _) = send
            .send_request(h2_request("GET", "/big?n=2000000"), true)
            .unwrap();
        let mut small = Vec::new();
        for _ in 0..5 {
            let mut s = send.clone().ready().await.unwrap();
            small.push(s.send_request(h2_request("GET", "/hello"), true).unwrap().0);
        }
        for f in small {
            assert_eq!(h2_read(f).await.unwrap().text(), "hello, world");
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        let r = h2_read(big).await.unwrap();
        assert_eq!(r.body.len(), 2_000_000);
    });
}

#[test]
fn http2_reads_request_bodies_and_gives_the_window_back() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut c = H2Client::connect(server.addr).await;
        let r = c
            .request(h2_request("POST", "/echo"), b"hello body")
            .await
            .unwrap();
        assert_eq!(r.text(), "hello body");
        assert_eq!(app.served()[0].declared, None);
        // More than the stream window (256 KiB) and the connection window:
        // only possible if the driver gives the window back as it reads.
        let big = vec![b'q'; 3 << 20];
        let mut send = c.send.clone().ready().await.unwrap();
        let mut req = h2_request("POST", "/echo");
        req.headers_mut().insert("content-length", big.len().into());
        let (response, mut stream) = send.send_request(req, false).unwrap();
        let mut rest = Bytes::from(big);
        while !rest.is_empty() {
            stream.reserve_capacity(rest.len());
            let n = within(
                "capacity",
                std::future::poll_fn(|cx| stream.poll_capacity(cx)),
            )
            .await
            .unwrap()
            .unwrap();
            let part = rest.split_to(n.min(rest.len()));
            stream.send_data(part, rest.is_empty()).unwrap();
        }
        let r = h2_read(response).await.unwrap();
        assert_eq!(r.body.len(), 3 << 20);
        assert_eq!(app.served()[1].declared, Some(3 << 20));
    });
}

#[test]
fn http2_resets_unanswered_and_failed_streams_and_the_connection_survives() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut c = H2Client::connect(server.addr).await;
        let e = c.get("/none").await.unwrap_err();
        assert_eq!(e.reason(), Some(h2::Reason::CANCEL));
        let e = c.get("/fail").await.unwrap_err();
        assert_eq!(e.reason(), Some(h2::Reason::INTERNAL_ERROR));
        assert_eq!(c.get("/hello").await.unwrap().text(), "hello, world");
        settle().await;
        assert_eq!(
            app.outcomes.borrow().as_slice(),
            &[SendOutcome::Failed {
                head_sent: true,
                body_bytes: 7,
                cause: SendFailure::Body
            }]
        );
        assert!(server.ended().is_empty());
    });
}

#[test]
fn the_cleartext_driver_tells_the_protocols_apart() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::Cleartext, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        // A method that shares the preface's first letter.
        c.send(b"POST /echo HTTP/1.1\r\nhost: a\r\ncontent-length: 2\r\n\r\nok")
            .await;
        assert_eq!(c.response().await.unwrap().text(), "ok");
        let mut c2 = H2Client::connect(server.addr).await;
        assert_eq!(c2.get("/hello").await.unwrap().text(), "hello, world");
        // `PRI` that is not the preface is HTTP/1.1's to refuse or serve.
        let mut c3 = H1Client::connect(server.addr).await;
        c3.send(b"PRI /x HTTP/1.1\r\nhost: a\r\n\r\n").await;
        assert_eq!(c3.response().await.unwrap().status, 404);
        let versions: Vec<_> = app.served().iter().map(|s| s.version).collect();
        assert_eq!(
            versions,
            vec![Version::Http11, Version::Http2, Version::Http11]
        );
    });
}

#[test]
fn http1_a_malformed_chunked_body_fails_the_body_and_closes_the_connection() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(b"POST /echo HTTP/1.1\r\nhost: a\r\ntransfer-encoding: chunked\r\n\r\nzz\r\nhi\r\n0\r\n\r\n")
            .await;
        let r = c.response().await.unwrap();
        assert_eq!((r.status, r.text().as_str()), (400, "bad body"));
        assert!(c.closed().await);
        assert_eq!(
            app.body_errors.borrow().as_slice(),
            &[ryo_http::api::BodyError::Malformed]
        );
        assert_eq!(server.ends(1).await, vec![ConnectionEnd::ProtocolError]);
    });
}

#[test]
fn http2_closes_cleanly_on_a_preface_that_is_not_http2s() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(get("/hello").as_bytes()).await;
        // A close, not a reset: the bytes sent were read and discarded.
        let mut sink = Vec::new();
        let read = within(
            "the close",
            tokio::io::AsyncReadExt::read_to_end(&mut c.stream, &mut sink),
        )
        .await;
        assert_eq!(read.unwrap(), 0);
        assert_eq!(server.ends(1).await, vec![ConnectionEnd::ProtocolError]);
        assert!(app.served().is_empty());
    });
}
