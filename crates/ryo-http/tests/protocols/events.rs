//! Events over the real drivers (obligation 6 of the crate root, mirroring
//! `tests/refusal.rs`): a client that leaves closes the exchange's events,
//! a suspended `refuse` included, and shutdown reaches every exchange with
//! the end of the grace period.

use std::time::{Duration, Instant};

use ryo_http::api::{RefusalCause, SendFailure, SendOutcome};
use ryo_http::limits::ConnectionEnd;

use crate::support::*;

/// A request refused as malformed over HTTP/2: `Host` contradicts
/// `:authority`.
fn h2_malformed() -> http::Request<()> {
    let mut req = h2_request("GET", "/hello");
    req.headers_mut()
        .insert("host", "other.example".parse().unwrap());
    req
}

#[test]
fn a_disconnect_reaches_a_suspended_refusal_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            app.suspend_refusals.set(true);
            let server = Server::start(proto, app.clone(), config(|_| {})).await;
            match proto {
                Proto::H1 => {
                    let mut c = H1Client::connect(server.addr).await;
                    c.send(b"GET /hello HTTP/1.1\r\n\r\n").await;
                    until("the refusal", || app.refused().len() == 1).await;
                    drop(c);
                    until("the close", || app.closed.get() == 1).await;
                    assert_eq!(server.ends(1).await, vec![ConnectionEnd::PeerGone]);
                }
                _ => {
                    // The client resets the stream: that exchange is closed,
                    // and the connection survives.
                    let c = H2Client::connect(server.addr).await;
                    let mut send = c.send.clone().ready().await.unwrap();
                    let (response, _) = send.send_request(h2_malformed(), true).unwrap();
                    until("the refusal", || app.refused().len() == 1).await;
                    drop(response);
                    until("the close", || app.closed.get() == 1).await;
                    assert!(server.ended().is_empty());
                    // The connection goes: every exchange is closed.
                    let mut send = c.send.clone().ready().await.unwrap();
                    let _pending = send.send_request(h2_malformed(), true).unwrap();
                    until("the refusal", || app.refused().len() == 2).await;
                    c.conn.abort();
                    drop(c.send);
                    until("the close", || app.closed.get() == 2).await;
                    assert_eq!(server.ends(1).await, vec![ConnectionEnd::PeerGone]);
                }
            }
            // The answer made after the close is not written.
            settle().await;
            assert!(
                app.outcomes.borrow().iter().all(|o| *o
                    == SendOutcome::Failed {
                        head_sent: false,
                        body_bytes: 0,
                        cause: SendFailure::PeerGone
                    }),
                "{proto:?}: {:?}",
                app.outcomes.borrow()
            );
        }
    });
}

#[test]
fn shutdown_reaches_a_suspended_refusal_which_still_answers_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            app.suspend_refusals.set(true);
            let server = Server::start(proto, app.clone(), config(|_| {})).await;
            let deadline = Instant::now() + Duration::from_secs(30);
            match proto {
                Proto::H1 => {
                    let mut c = H1Client::connect(server.addr).await;
                    c.send(b"GET /hello HTTP/1.1\r\n\r\n").await;
                    until("the refusal", || app.refused().len() == 1).await;
                    server.shutdown(deadline);
                    let r = c.response().await.unwrap();
                    assert_eq!((r.status, r.text().as_str()), (400, "refused"));
                    assert!(c.closed().await);
                    assert_eq!(
                        server.ends(1).await,
                        vec![ConnectionEnd::Refused(RefusalCause::Malformed)]
                    );
                }
                _ => {
                    let mut c = H2Client::connect(server.addr).await;
                    let mut send = c.send.clone().ready().await.unwrap();
                    let (response, _) = send.send_request(h2_malformed(), true).unwrap();
                    until("the refusal", || app.refused().len() == 1).await;
                    server.shutdown(deadline);
                    let r = h2_read(response).await.unwrap();
                    assert_eq!((r.status, r.text().as_str()), (400, "refused"));
                    assert_eq!(server.ends(1).await, vec![ConnectionEnd::Shutdown]);
                    c.send = c.send.clone();
                    c.ended().await.unwrap();
                }
            }
            assert_eq!(app.shutdowns.borrow().as_slice(), &[deadline], "{proto:?}");
            assert_eq!(app.closed.get(), 0);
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
fn a_refusal_begun_during_shutdown_learns_the_deadline_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            app.suspend_refusals.set(true);
            let server = Server::start(proto, app.clone(), config(|_| {})).await;
            let deadline = Instant::now() + Duration::from_secs(30);
            match proto {
                Proto::H1 => {
                    // The head has begun when shutdown begins.
                    let mut c = H1Client::connect(server.addr).await;
                    c.send(b"GET /hello HTTP/1.1\r\n").await;
                    settle().await;
                    server.shutdown(deadline);
                    settle().await;
                    c.send(b"\r\n").await;
                    assert_eq!(c.response().await.unwrap().status, 400);
                }
                _ => {
                    // A stream that reaches the server after its GOAWAY was
                    // sent, before the client could know.
                    let mut raw = RawH2::connect(server.addr).await;
                    raw.handshake_acked().await;
                    server.shutdown(deadline);
                    settle().await;
                    let block =
                        literal(&[(":method", "GET"), (":scheme", "http"), (":path", "/hello")]);
                    raw.send(&frame(HEADERS, END_HEADERS | END_STREAM, 1, &block))
                        .await;
                    assert_eq!(raw.answer(1).await, RawAnswer::Status(12), "400");
                }
            }
            assert_eq!(app.shutdowns.borrow().as_slice(), &[deadline], "{proto:?}");
        }
    });
}

#[test]
fn a_disconnect_closes_a_served_exchange_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            let server = Server::start(proto, app.clone(), config(|_| {})).await;
            match proto {
                Proto::H1 => {
                    let mut c = H1Client::connect(server.addr).await;
                    c.send(get("/wait").as_bytes()).await;
                    until("the exchange", || app.served().len() == 1).await;
                    drop(c);
                    until("the close", || app.closed.get() == 1).await;
                    assert_eq!(server.ends(1).await, vec![ConnectionEnd::PeerGone]);
                }
                _ => {
                    let mut c = H2Client::connect(server.addr).await;
                    let mut send = c.send.clone().ready().await.unwrap();
                    let (response, _) =
                        send.send_request(h2_request("GET", "/wait"), true).unwrap();
                    until("the exchange", || app.served().len() == 1).await;
                    drop(response);
                    until("the close", || app.closed.get() == 1).await;
                    assert_eq!(c.get("/hello").await.unwrap().status, 200);
                    assert!(server.ended().is_empty());
                }
            }
        }
    });
}

#[test]
fn a_disconnect_drops_a_waiting_response_stream_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            let server = Server::start(proto, app.clone(), config(|_| {})).await;
            match proto {
                Proto::H1 => {
                    let mut c = H1Client::connect(server.addr).await;
                    c.send(get("/stall").as_bytes()).await;
                    let r = c.head().await.unwrap();
                    assert_eq!(r.status, 200);
                    drop(c);
                }
                _ => {
                    let c = H2Client::connect(server.addr).await;
                    let mut send = c.send.clone().ready().await.unwrap();
                    let (response, _) = send
                        .send_request(h2_request("GET", "/stall"), true)
                        .unwrap();
                    let response = within("the head", response).await.unwrap();
                    let mut body = response.into_body();
                    assert_eq!(
                        &within("a chunk", body.data()).await.unwrap().unwrap()[..],
                        b"first"
                    );
                    drop(body);
                }
            }
            until("the stream's drop", || app.stall_dropped.get()).await;
            settle().await;
            assert_eq!(
                app.outcomes.borrow().as_slice(),
                &[SendOutcome::Failed {
                    head_sent: true,
                    body_bytes: 5,
                    cause: SendFailure::PeerGone
                }],
                "{proto:?}"
            );
        }
    });
}

#[test]
fn shutdown_reaches_a_served_exchange_then_the_connection_closes_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            let server = Server::start(proto, app.clone(), config(|_| {})).await;
            let deadline = Instant::now() + Duration::from_secs(30);
            match proto {
                Proto::H1 => {
                    let mut c = H1Client::connect(server.addr).await;
                    c.send(get("/shutdown").as_bytes()).await;
                    until("the exchange", || app.served().len() == 1).await;
                    server.shutdown(deadline);
                    let r = c.response().await.unwrap();
                    assert_eq!(
                        (r.text().as_str(), r.header("connection")),
                        ("bye", Some("close"))
                    );
                    assert!(c.closed().await);
                }
                _ => {
                    let c = H2Client::connect(server.addr).await;
                    let mut send = c.send.clone().ready().await.unwrap();
                    let (response, _) = send
                        .send_request(h2_request("GET", "/shutdown"), true)
                        .unwrap();
                    until("the exchange", || app.served().len() == 1).await;
                    server.shutdown(deadline);
                    assert_eq!(h2_read(response).await.unwrap().text(), "bye");
                    c.ended().await.unwrap();
                }
            }
            assert_eq!(
                server.ends(1).await,
                vec![ConnectionEnd::Shutdown],
                "{proto:?}"
            );
            assert_eq!(app.shutdowns.borrow().as_slice(), &[deadline]);
        }
    });
}

#[test]
fn an_idle_connection_closes_at_once_on_shutdown() {
    run(async {
        for proto in [Proto::H1, Proto::H2, Proto::Cleartext] {
            let app = App::new();
            let server = Server::start(proto, app.clone(), config(|_| {})).await;
            match proto {
                Proto::H2 => {
                    let mut c = H2Client::connect(server.addr).await;
                    assert_eq!(c.get("/hello").await.unwrap().status, 200);
                    server.shutdown(Instant::now() + Duration::from_secs(30));
                    c.ended().await.unwrap();
                }
                _ => {
                    let mut c = H1Client::connect(server.addr).await;
                    settle().await;
                    server.shutdown(Instant::now() + Duration::from_secs(30));
                    assert!(c.closed().await);
                }
            }
            assert_eq!(
                server.ends(1).await,
                vec![ConnectionEnd::Shutdown],
                "{proto:?}"
            );
        }
    });
}

#[test]
fn the_grace_period_abandons_what_still_runs_over_both() {
    run(async {
        for proto in BOTH {
            let app = App::new();
            let server = Server::start(proto, app.clone(), config(|_| {})).await;
            let _client = match proto {
                Proto::H1 => {
                    let mut c = H1Client::connect(server.addr).await;
                    c.send(get("/sleep?ms=30000").as_bytes()).await;
                    Box::new(c) as Box<dyn std::any::Any>
                }
                _ => {
                    let c = H2Client::connect(server.addr).await;
                    let mut send = c.send.clone().ready().await.unwrap();
                    let pending = send
                        .send_request(h2_request("GET", "/sleep?ms=30000"), true)
                        .unwrap();
                    Box::new((c, pending)) as Box<dyn std::any::Any>
                }
            };
            until("the exchange", || app.served().len() == 1).await;
            let started = Instant::now();
            server.shutdown(Instant::now() + Duration::from_millis(200));
            assert_eq!(
                server.ends(1).await,
                vec![ConnectionEnd::GraceExpired],
                "{proto:?}"
            );
            assert!(started.elapsed() < Duration::from_secs(5));
        }
    });
}
