//! Upgrades over the real drivers (obligation 8 of the crate root): an
//! offer only where the protocol allows one, an acceptance written only
//! when it answers the exchange's own offer, and the upgraded stream.

use std::time::Duration;

use bytes::Bytes;
use ryo_http::api::{Method, RefusalCause, SendFailure, SendOutcome, UpgradeProtocol};
use ryo_http::limits::ConnectionEnd;
use tokio::io::AsyncWriteExt;

use crate::support::*;

const KEY: &str = "dGhlIHNhbXBsZSBub25jZQ==";

fn handshake(method: &str, path: &str, version: &str, extra: &str) -> String {
    format!(
        "{method} {path} HTTP/{version}\r\nhost: a\r\nconnection: Upgrade\r\nupgrade: websocket\r\n\
         sec-websocket-key: {KEY}\r\n{extra}\r\n"
    )
}

const REJECTED: SendOutcome = SendOutcome::Failed {
    head_sent: false,
    body_bytes: 0,
    cause: SendFailure::Rejected,
};

#[test]
fn http1_writes_an_accepted_upgrade_and_hands_the_socket_over() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let mut c = H1Client::connect(server.addr).await;
        c.send(handshake("GET", "/ws", "1.1", "sec-websocket-version: 13\r\n").as_bytes())
            .await;
        let r = c.head().await.unwrap();
        assert_eq!(r.status, 101);
        assert_eq!(r.header("upgrade"), Some("websocket"));
        assert_eq!(r.header("connection"), Some("upgrade"));
        // RFC 6455 §1.3's example key and answer.
        assert_eq!(
            r.header("sec-websocket-accept"),
            Some("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
        );
        c.send(b"raw bytes").await;
        assert_eq!(c.exact(9).await.unwrap(), b"raw bytes");
        c.stream.shutdown().await.unwrap();
        assert!(c.closed().await);
        assert_eq!(server.ends(1).await, vec![ConnectionEnd::Upgraded]);
        assert_eq!(app.upgrades.borrow().as_slice(), &[Ok(())]);
        assert_eq!(app.served()[0].upgrade, Some(UpgradeProtocol::WebSocket));
    });
}

#[test]
fn http1_writes_no_acceptance_that_answers_another_offer() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        // With an offer of its own, and without any.
        for request in [
            handshake("GET", "/foreign", "1.1", "sec-websocket-version: 13\r\n"),
            get("/foreign"),
        ] {
            let mut c = H1Client::connect(server.addr).await;
            c.send(request.as_bytes()).await;
            assert!(c.closed().await);
            assert!(c.pending().is_empty(), "nothing was written");
        }
        // A refusal answered with an acceptance.
        app.refuse_with_upgrade.set(true);
        let mut c = H1Client::connect(server.addr).await;
        c.send(b"GET /hello HTTP/1.1\r\n\r\n").await;
        assert!(c.closed().await);
        assert!(c.pending().is_empty());
        settle().await;
        assert_eq!(
            app.outcomes.borrow().as_slice(),
            &[REJECTED, REJECTED, REJECTED]
        );
        assert_eq!(app.upgrades.borrow().len(), 3);
        assert!(app.upgrades.borrow().iter().all(Result::is_err));
    });
}

#[test]
fn http1_offers_no_upgrade_on_http10_or_on_a_method_other_than_get() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        for request in [
            handshake("GET", "/ws", "1.0", "sec-websocket-version: 13\r\n"),
            handshake(
                "POST",
                "/ws",
                "1.1",
                "sec-websocket-version: 13\r\ncontent-length: 0\r\n",
            ),
            handshake("HEAD", "/ws", "1.1", "sec-websocket-version: 13\r\n"),
        ] {
            let mut c = H1Client::connect(server.addr).await;
            c.send(request.as_bytes()).await;
            let r = c.head().await.unwrap();
            assert_eq!(r.status, 400, "{request}");
        }
        let served = app.served();
        assert_eq!(served.len(), 3);
        assert!(served.iter().all(|s| s.upgrade.is_none()));
        assert!(app.upgrades.borrow().is_empty());
    });
}

#[test]
fn http1_refuses_a_malformed_or_unsupported_handshake() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H1, app.clone(), config(|_| {})).await;
        let cases = [
            (handshake("GET", "/ws", "1.1", "sec-websocket-version: 8\r\n"), 501),
            (handshake("GET", "/ws", "1.1", ""), 400),
            (
                "GET /ws HTTP/1.1\r\nhost: a\r\nconnection: upgrade\r\nupgrade: websocket\r\nsec-websocket-version: 13\r\nsec-websocket-key: short\r\n\r\n"
                    .to_owned(),
                400,
            ),
            (handshake("GET", "/ws", "1.1", "sec-websocket-version: 13\r\ncontent-length: 2\r\n"), 400),
        ];
        for (request, status) in cases {
            let mut c = H1Client::connect(server.addr).await;
            c.send(request.as_bytes()).await;
            assert_eq!(c.response().await.unwrap().status, status, "{request}");
            assert!(c.closed().await);
        }
        let causes: Vec<_> = app.refused().iter().map(|s| s.cause).collect();
        assert_eq!(
            causes,
            vec![
                RefusalCause::Unsupported,
                RefusalCause::Malformed,
                RefusalCause::Malformed,
                RefusalCause::Malformed
            ]
        );
        assert!(app.served().is_empty());
    });
}

/// An extended CONNECT for WebSocket (RFC 8441).
fn h2_websocket(path: &str, version: &str) -> http::Request<()> {
    let mut req = h2_request("CONNECT", path);
    req.extensions_mut()
        .insert(h2::ext::Protocol::from_static("websocket"));
    req.headers_mut()
        .insert("sec-websocket-version", version.parse().unwrap());
    req
}

#[test]
fn http2_accepts_an_extended_connect_and_carries_the_stream() {
    run(async {
        let app = App::new();
        // A short idle timeout: an open upgraded stream keeps the connection.
        let server = Server::start(
            Proto::H2,
            app.clone(),
            config(|l| l.idle_timeout = Duration::from_millis(300)),
        )
        .await;
        let mut c = H2Client::connect(server.addr).await;
        assert_eq!(c.get("/hello").await.unwrap().status, 200);
        assert!(c.send.is_extended_connect_protocol_enabled());
        let mut send = c.send.clone().ready().await.unwrap();
        let (response, mut stream) = send.send_request(h2_websocket("/ws", "13"), false).unwrap();
        let response = within("the acceptance", response).await.unwrap();
        assert_eq!(response.status(), 200);
        let mut body = response.into_body();
        tokio::time::sleep(Duration::from_secs(1)).await;
        stream
            .send_data(Bytes::from_static(b"over h2"), false)
            .unwrap();
        let echoed = within("the echo", body.data()).await.unwrap().unwrap();
        body.flow_control().release_capacity(echoed.len()).unwrap();
        assert_eq!(&echoed[..], b"over h2");
        stream.send_data(Bytes::new(), true).unwrap();
        // The end of the stream, perhaps on an empty DATA frame.
        loop {
            match within("the end", body.data()).await {
                None => break,
                Some(Ok(b)) if b.is_empty() => {}
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(app.upgrades.borrow().as_slice(), &[Ok(())]);
        let ws = &app.served()[1];
        assert_eq!(
            (Method::parse(&ws.method), ws.upgrade),
            (Method::Connect, Some(UpgradeProtocol::WebSocket))
        );
        assert!(server.ended().is_empty());
    });
}

#[test]
fn http2_writes_no_acceptance_that_answers_another_offer() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut c = H2Client::connect(server.addr).await;
        assert_eq!(c.get("/hello").await.unwrap().status, 200);
        let e = c
            .request(h2_websocket("/foreign", "13"), b"")
            .await
            .unwrap_err();
        assert_eq!(e.reason(), Some(h2::Reason::INTERNAL_ERROR));
        let e = c.get("/foreign").await.unwrap_err();
        assert_eq!(e.reason(), Some(h2::Reason::INTERNAL_ERROR));
        app.refuse_with_upgrade.set(true);
        let mut req = h2_request("GET", "/hello");
        req.headers_mut()
            .insert("host", "other.example".parse().unwrap());
        let e = c.request(req, b"").await.unwrap_err();
        assert_eq!(e.reason(), Some(h2::Reason::INTERNAL_ERROR));
        // The connection survives.
        app.refuse_with_upgrade.set(false);
        assert_eq!(c.get("/hello").await.unwrap().status, 200);
        settle().await;
        assert_eq!(
            app.outcomes.borrow().as_slice(),
            &[REJECTED, REJECTED, REJECTED]
        );
    });
}

#[test]
fn http2_refuses_an_unsupported_websocket_version() {
    run(async {
        let app = App::new();
        let server = Server::start(Proto::H2, app.clone(), config(|_| {})).await;
        let mut c = H2Client::connect(server.addr).await;
        assert_eq!(c.get("/hello").await.unwrap().status, 200);
        assert_eq!(
            c.request(h2_websocket("/ws", "8"), b"")
                .await
                .unwrap()
                .status,
            501
        );
        assert_eq!(
            c.request(h2_websocket("/ws", "x"), b"")
                .await
                .unwrap()
                .status,
            400
        );
        let causes: Vec<_> = app.refused().iter().map(|s| s.cause).collect();
        assert_eq!(
            causes,
            vec![RefusalCause::Unsupported, RefusalCause::Malformed]
        );
    });
}
