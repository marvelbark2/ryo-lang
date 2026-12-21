//! Handlers written against the interface, served by the in-memory
//! transport. The same handler will be served by the HTTP/1.1 and HTTP/2
//! drivers of T-HT-03; until then the heads they present are reproduced here.

mod common;

use std::cell::{Cell, RefCell};
use std::io::Write as _;
use std::pin::pin;
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use common::{ListSource, ListStream, block_on, ok, poll_once};
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{
    BodyError, BodyStream, ConnectionLimits, FileRange, Handler, HeaderList, HeaderName,
    HeaderValue, Method, PendingUpgrade, Refusal, RefusalCause, Request, Response, ResponseBody,
    Scheme, SendFailure, SendOutcome, Sending, Status, StreamError, TrustedProxies,
    UpgradeProtocol, Version,
};

const TEXT_PLAIN: HeaderValue = HeaderValue::from_static("text/plain");
const CONTENT_TYPE: HeaderName = HeaderName::from_static("content-type");

/// A handler that answers every request with the same 200, and every
/// refusal with a 400.
#[derive(Default)]
struct Fixed {
    served: Cell<usize>,
    refused: RefCell<Vec<RefusalCause>>,
}

impl Handler for Fixed {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        self.served.set(self.served.get() + 1);
        assert_eq!(request.head.path(), "/hello");
        let mut headers = HeaderList::new();
        headers.append(CONTENT_TYPE, TEXT_PLAIN).unwrap();
        Some(Response::full(Status::OK, headers, Bytes::from_static(b"hello, world")).unwrap())
    }

    async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
        self.refused.borrow_mut().push(refusal.cause);
        Some(
            Response::full(
                Status::BAD_REQUEST,
                HeaderList::new(),
                Bytes::from_static(b"bad request"),
            )
            .unwrap(),
        )
    }
}

#[test]
fn a_fixed_response_is_served_alike_over_http1_and_http2() {
    let t = MemoryTransport::new();
    let h = Fixed::default();
    let h1 = block_on(t.exchange(
        &h,
        MemoryRequest::get("/hello").header("Host", "example.com"),
    ));
    let h2 = block_on(
        t.exchange(
            &h,
            MemoryRequest::get("/hello")
                .version(Version::Http2)
                .authority("example.com"),
        ),
    );
    for r in [&h1, &h2] {
        assert!(r.answered);
        assert_eq!(r.status, Some(Status::OK));
        assert_eq!(r.headers.get("content-type"), Some(&TEXT_PLAIN));
        assert_eq!(r.body_bytes(), b"hello, world");
        assert_eq!(r.outcome, SendOutcome::Complete { body_bytes: 12 });
    }
    assert_eq!(h.served.get(), 2);
}

/// Walk-through 2: the encoder's buffer is the buffer the driver writes.
#[test]
fn a_ten_byte_json_body_reaches_the_driver_without_a_copy() {
    struct Json {
        address: Cell<usize>,
    }
    impl Handler for Json {
        async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
            let mut buf = BytesMut::with_capacity(64);
            buf.extend_from_slice(b"{\"id\":123}");
            let body = buf.freeze();
            self.address.set(body.as_ptr() as usize);
            let mut headers = HeaderList::new();
            headers
                .append(CONTENT_TYPE, HeaderValue::from_static("application/json"))
                .unwrap();
            Some(Response::full(Status::OK, headers, body).unwrap())
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let h = Json {
        address: Cell::new(0),
    };
    let r =
        block_on(MemoryTransport::new().exchange(&h, MemoryRequest::get("/n").header("host", "a")));
    assert_eq!(r.body.len(), 1);
    assert_eq!(r.body[0].len(), 10);
    assert_eq!(r.body[0].as_ptr() as usize, h.address.get());
}

#[test]
fn head_writes_no_body() {
    let r = block_on(MemoryTransport::new().exchange(
        &Fixed::default(),
        MemoryRequest::new("HEAD", "/hello").header("host", "a"),
    ));
    assert_eq!(r.status, Some(Status::OK));
    assert!(r.body.is_empty());
    assert_eq!(r.outcome, SendOutcome::Complete { body_bytes: 0 });
}

#[test]
fn step_one_refusals_reach_the_handler_not_serve() {
    let mut limits = ConnectionLimits::default();
    limits.headers = 2;
    limits.head_bytes = 128;
    let t = MemoryTransport::new().with_limits(limits).unwrap();
    let h = Fixed::default();
    let cases = [
        (
            MemoryRequest::get("/hello")
                .header("host", "a")
                .header("x", "a\r\nb"),
            RefusalCause::Malformed,
        ),
        (MemoryRequest::get("/hello"), RefusalCause::Malformed),
        (
            MemoryRequest::get("/he llo").header("host", "a"),
            RefusalCause::Malformed,
        ),
        (
            MemoryRequest::get("/hello").header("host", "bad host"),
            RefusalCause::Malformed,
        ),
        (
            MemoryRequest::get("/hello")
                .header("host", "a")
                .header("a", "1")
                .header("b", "2"),
            RefusalCause::TooManyHeaders,
        ),
        (
            MemoryRequest::get("/hello")
                .header("host", "a")
                .header("x", "y".repeat(200)),
            RefusalCause::HeadTooLarge,
        ),
        (
            MemoryRequest::new("CONNECT", "/hello").header("host", "a"),
            RefusalCause::Unsupported,
        ),
    ];
    for (req, cause) in cases {
        let r = block_on(t.exchange(&h, req));
        assert_eq!(r.refused, Some(cause));
        assert_eq!(r.status, Some(Status::BAD_REQUEST));
        assert_eq!(r.body_bytes(), b"bad request");
    }
    assert_eq!(h.served.get(), 0);
    assert_eq!(h.refused.borrow().len(), 7);
}

#[test]
fn not_answering_writes_nothing() {
    struct Silent;
    impl Handler for Silent {
        async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
            None
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let t = MemoryTransport::new();
    let r = block_on(t.exchange(&Silent, MemoryRequest::get("/").header("host", "a")));
    assert!(!r.answered && r.refused.is_none() && r.status.is_none());
    assert_eq!(r.outcome, SendOutcome::Abandoned);
    let r = block_on(t.exchange(&Silent, MemoryRequest::get("/")));
    assert!(!r.answered);
    assert_eq!(r.refused, Some(RefusalCause::Malformed));
}

/// A handler that reads the body under a route limit, as step 3 of §12.5
/// does, and answers with the byte count.
struct Upload;

impl Handler for Upload {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let mut body = request.body;
        if body.limit(8).is_err() {
            return Some(
                Response::full(Status::PAYLOAD_TOO_LARGE, HeaderList::new(), Bytes::new()).unwrap(),
            );
        }
        let mut n = 0;
        while let Some(chunk) = body.chunk().await {
            match chunk {
                Ok(c) => n += c.len(),
                Err(BodyError::TooLarge { .. }) => {
                    return Some(
                        Response::full(Status::PAYLOAD_TOO_LARGE, HeaderList::new(), Bytes::new())
                            .unwrap(),
                    );
                }
                Err(_) => {
                    return Some(
                        Response::full(Status::BAD_REQUEST, HeaderList::new(), Bytes::new())
                            .unwrap(),
                    );
                }
            }
        }
        Some(Response::full(Status::OK, HeaderList::new(), Bytes::from(n.to_string())).unwrap())
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

#[test]
fn bodies_stream_in_under_the_route_limit() {
    let t = MemoryTransport::new();
    let r = block_on(t.exchange(
        &Upload,
        MemoryRequest::post("/u").header("host", "a").body("abcdef"),
    ));
    assert_eq!(r.body_bytes(), b"6");
    let source = ListSource::new(vec![ok("abc"), ok("def")]);
    let r = block_on(
        t.exchange(
            &Upload,
            MemoryRequest::post("/u")
                .header("host", "a")
                .body_source(None, source),
        ),
    );
    assert_eq!(r.body_bytes(), b"6");
    // Declared too large: refused before any chunk is read.
    let source = ListSource::new(vec![ok("abcdefghij")]);
    let polls = source.polls.clone();
    let r = block_on(
        t.exchange(
            &Upload,
            MemoryRequest::post("/u")
                .header("host", "a")
                .body_source(Some(10), source),
        ),
    );
    assert_eq!(r.status, Some(Status::PAYLOAD_TOO_LARGE));
    assert_eq!(polls.get(), 0);
    // Undeclared, too large once read.
    let source = ListSource::new(vec![ok("abcdef"), ok("ghij")]);
    let r = block_on(
        t.exchange(
            &Upload,
            MemoryRequest::post("/u")
                .header("host", "a")
                .body_source(None, source),
        ),
    );
    assert_eq!(r.status, Some(Status::PAYLOAD_TOO_LARGE));
}

#[test]
fn the_proxy_rules_apply_before_the_handler() {
    struct Who;
    impl Handler for Who {
        async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
            let c = request.head.client();
            let text = format!("{} {} {}", c.ip, c.host, c.scheme.as_str());
            Some(Response::full(Status::OK, HeaderList::new(), Bytes::from(text)).unwrap())
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let t = MemoryTransport::new().with_proxies(TrustedProxies::parse(["127.0.0.0/8"]).unwrap());
    let req = MemoryRequest::get("/")
        .header("host", "app.internal")
        .header("x-forwarded-for", "203.0.113.9")
        .header("x-forwarded-host", "shop.example")
        .header("x-forwarded-proto", "https");
    assert_eq!(
        block_on(t.exchange(&Who, req)).body_bytes(),
        b"203.0.113.9 shop.example https"
    );
    let t = MemoryTransport::new().with_scheme(Scheme::Https);
    let req = MemoryRequest::get("/")
        .header("host", "app.internal")
        .header("x-forwarded-for", "203.0.113.9");
    assert_eq!(
        block_on(t.exchange(&Who, req)).body_bytes(),
        b"127.0.0.1 app.internal https"
    );
}

/// A handler that waits for an event, then answers.
struct Waits {
    for_shutdown: bool,
    seen: Cell<Option<Instant>>,
}

impl Handler for Waits {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        if self.for_shutdown {
            self.seen.set(Some(request.events.shutdown().await));
            Some(
                Response::full(Status::SERVICE_UNAVAILABLE, HeaderList::new(), Bytes::new())
                    .unwrap(),
            )
        } else {
            request.events.closed().await;
            None
        }
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

#[test]
fn shutdown_reaches_live_and_later_exchanges() {
    let t = MemoryTransport::new();
    let h = Waits {
        for_shutdown: true,
        seen: Cell::new(None),
    };
    let deadline = Instant::now() + Duration::from_secs(5);
    let mut live = pin!(t.exchange(&h, MemoryRequest::get("/").header("host", "a")));
    assert!(poll_once(live.as_mut()).is_pending());
    t.shutdown(deadline);
    let r = block_on(live);
    assert_eq!(r.status, Some(Status::SERVICE_UNAVAILABLE));
    assert_eq!(h.seen.get(), Some(deadline));
    // An exchange accepted after shutdown began is told at once.
    h.seen.set(None);
    let r = block_on(t.exchange(&h, MemoryRequest::get("/").header("host", "a")));
    assert_eq!(r.status, Some(Status::SERVICE_UNAVAILABLE));
    assert_eq!(h.seen.get(), Some(deadline));
}

#[test]
fn a_disconnect_closes_live_exchanges() {
    let t = MemoryTransport::new();
    let h = Waits {
        for_shutdown: false,
        seen: Cell::new(None),
    };
    let mut live = pin!(t.exchange(&h, MemoryRequest::get("/").header("host", "a")));
    assert!(poll_once(live.as_mut()).is_pending());
    t.disconnect();
    let r = block_on(live);
    assert!(!r.answered);
}

/// A handler whose streamed body fails part-way, and which watches the
/// delivery.
#[derive(Default)]
struct Failing {
    sending: RefCell<Option<Sending>>,
}

impl Handler for Failing {
    async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
        let stream = ListStream::new(vec![
            Ok(Bytes::from_static(b"<ul>")),
            Ok(Bytes::from_static(b"<li>1")),
            Err(StreamError::new("query failed")),
        ]);
        let mut r = Response::new(
            Status::OK,
            HeaderList::new(),
            ResponseBody::Stream(BodyStream::new(stream)),
        )
        .unwrap();
        *self.sending.borrow_mut() = r.watch_send();
        Some(r)
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

#[test]
fn a_failed_stream_ends_the_response_abruptly_and_is_reported() {
    let h = Failing::default();
    let r =
        block_on(MemoryTransport::new().exchange(&h, MemoryRequest::get("/").header("host", "a")));
    let failed = SendOutcome::Failed {
        head_sent: true,
        body_bytes: 9,
        cause: SendFailure::Body,
    };
    assert_eq!(r.outcome, failed);
    assert_eq!(r.body_bytes(), b"<ul><li>1");
    let sending = h.sending.borrow_mut().take().unwrap();
    assert_eq!(block_on(sending), failed);
}

#[test]
fn a_file_range_is_written() {
    struct Serve(std::path::PathBuf);
    impl Handler for Serve {
        async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
            let range = FileRange::new(std::fs::File::open(&self.0).unwrap(), 3, 4).unwrap();
            Some(Response::new(Status::OK, HeaderList::new(), ResponseBody::File(range)).unwrap())
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let dir = std::env::temp_dir().join(format!("ryo-http-memory-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("asset.txt");
    std::fs::File::create(&path)
        .unwrap()
        .write_all(b"0123456789")
        .unwrap();
    let r = block_on(
        MemoryTransport::new().exchange(&Serve(path), MemoryRequest::get("/").header("host", "a")),
    );
    assert_eq!(r.body_bytes(), b"3456");
    assert_eq!(r.outcome, SendOutcome::Complete { body_bytes: 4 });
    std::fs::remove_dir_all(&dir).unwrap();
}

/// A WebSocket-style handler: accepts the offered upgrade, and keeps the
/// pending connection for work that runs after the 101 is written.
#[derive(Default)]
struct Upgrades {
    pending: RefCell<Option<PendingUpgrade>>,
}

impl Handler for Upgrades {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let Some(offer) = request.upgrade else {
            return Some(
                Response::full(Status::UPGRADE_REQUIRED, HeaderList::new(), Bytes::new()).unwrap(),
            );
        };
        assert_eq!(request.head.upgrade(), Some(UpgradeProtocol::WebSocket));
        let (response, pending) = offer.accept(HeaderList::new());
        *self.pending.borrow_mut() = Some(pending);
        Some(response)
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

#[test]
fn an_upgraded_connection_carries_bytes_both_ways() {
    let h = Upgrades::default();
    let t = MemoryTransport::new();
    let r = block_on(
        t.exchange(
            &h,
            MemoryRequest::get("/ws")
                .header("host", "a")
                .upgrade(UpgradeProtocol::WebSocket),
        ),
    );
    assert_eq!(r.status, Some(Status::SWITCHING_PROTOCOLS));
    let peer = r.upgraded.expect("upgraded");
    let pending = h.pending.borrow_mut().take().unwrap();
    let mut io = block_on(pending).expect("completed by the driver");
    // Echo two chunks, then close.
    peer.send(Bytes::from_static(b"ping"));
    peer.send(Bytes::from_static(b"pong"));
    peer.finish();
    block_on(async {
        while let Some(chunk) = io.recv().await {
            io.send(chunk.unwrap()).await.unwrap();
        }
        io.close().await.unwrap();
    });
    assert_eq!(peer.try_recv(), Some(Bytes::from_static(b"ping")));
    assert_eq!(peer.try_recv(), Some(Bytes::from_static(b"pong")));
    assert_eq!(peer.try_recv(), None);
    assert!(peer.handler_finished());
    // Without an offer, the same handler asks for one.
    let r = block_on(t.exchange(&h, MemoryRequest::get("/ws").header("host", "a")));
    assert_eq!(r.status, Some(Status::UPGRADE_REQUIRED));
}

#[test]
fn the_head_is_the_one_the_client_sent() {
    struct Echo;
    impl Handler for Echo {
        async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
            let h = request.head;
            assert_eq!(h.method(), Method::Patch);
            assert_eq!(h.path(), "/a/b");
            assert_eq!(h.query(), Some("x=1&y=2"));
            assert_eq!(h.authority(), "example.com:8080");
            assert_eq!(h.headers().get_all("accept").count(), 2);
            assert_eq!(h.version(), Version::Http2);
            Some(Response::full(Status::NO_CONTENT, HeaderList::new(), Bytes::new()).unwrap())
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let req = MemoryRequest::new("PATCH", "/a/b?x=1&y=2")
        .version(Version::Http2)
        .authority("example.com:8080")
        .header("accept", "text/html")
        .header("Accept", "*/*");
    let r = block_on(MemoryTransport::new().exchange(&Echo, req));
    assert_eq!(r.status, Some(Status::NO_CONTENT));
}

/// An HTTP/3 head needs a TLS connection: on the default clear-text
/// transport it is refused as malformed before any handler runs, and on a
/// TLS one it is served.
#[test]
fn http3_is_served_only_on_a_tls_connection() {
    let h = Fixed::default();
    let request = || {
        MemoryRequest::get("/hello")
            .version(Version::Http3)
            .authority("a")
    };
    let clear = block_on(MemoryTransport::new().exchange(&h, request()));
    assert_eq!(clear.refused, Some(RefusalCause::Malformed));
    assert_eq!(h.served.get(), 0);
    let tls = MemoryTransport::new().with_scheme(Scheme::Https);
    let served = block_on(tls.exchange(&h, request()));
    assert_eq!(served.refused, None);
    assert_eq!(served.status, Some(Status::OK));
    assert_eq!(h.served.get(), 1);
}
