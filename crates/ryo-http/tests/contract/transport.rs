//! A handler written against the interface, served by the in-memory
//! transport (`api::memory`), which plays a driver's part.
//!
//! The done-when condition of T-HT-01 ("a handler written against the
//! interface serves a fixed response under both protocol implementations of
//! T-HT-03 without change") cannot run until T-HT-03 exists (level-4 brief);
//! `one_handler_serves_alike_over_every_protocol_head` is its stand-in and
//! names the handler T-HT-03 must serve again over its drivers.

use std::cell::Cell;

use bytes::Bytes;
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{
    BodyStream, Handler, HeaderList, HeaderValue, Method, Refusal, RefusalCause, Request, Response,
    ResponseBody, Scheme, SendOutcome, Status, Version,
};

use crate::support::{Calls, Out, ScriptStream, bad_request, name, run, value};

/// A handler that knows nothing of protocols: one fixed 200 for every
/// request, and the web runtime's 400 for every refusal. This is the handler
/// the done-when condition names; T-HT-03 serves it over HTTP/1.1 and HTTP/2.
#[derive(Debug, Default)]
pub struct Fixed {
    pub calls: Calls,
}

impl Handler for Fixed {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        self.calls.serve();
        assert_eq!(request.head.method(), Method::Get);
        assert_eq!(request.head.path(), "/hello");
        assert_eq!(request.head.client().host, "shop.example");
        let mut headers = HeaderList::new();
        headers
            .append(name("content-type"), value("text/plain; charset=utf-8"))
            .ok()?;
        headers
            .append(name("x-content-type-options"), value("nosniff"))
            .ok()?;
        Response::full(Status::OK, headers, Bytes::from_static(b"hello, world")).ok()
    }

    async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
        self.calls.refuse(&refusal);
        Some(bad_request())
    }
}

fn header_list(h: &HeaderList) -> Vec<(String, Vec<u8>)> {
    h.iter()
        .map(|(n, v)| (n.as_str().to_owned(), v.as_bytes().to_vec()))
        .collect()
}

/// The stand-in for the done-when condition: one handler, unchanged, serves
/// a request presented as HTTP/1.1 (authority from `Host`), as HTTP/2
/// (`:authority`), and as HTTP/3 (`:authority`, over TLS), and the status,
/// the header fields, the body and the delivery are the same each time.
/// Plan T-HT-01 (done when); plan ch. 4.8 (HTTP/3 behind the same types).
#[test]
fn one_handler_serves_alike_over_every_protocol_head() {
    let fixed = Fixed::default();
    let clear = MemoryTransport::new();
    let tls = MemoryTransport::new().with_scheme(Scheme::Https);
    let h1 = run(clear.exchange(
        &fixed,
        MemoryRequest::get("/hello")
            .header("Host", "shop.example")
            .header("Accept", "*/*"),
    ));
    let h2 = run(clear.exchange(
        &fixed,
        MemoryRequest::get("/hello")
            .version(Version::Http2)
            .authority("shop.example")
            .header("accept", "*/*"),
    ));
    let h3 = run(tls.exchange(
        &fixed,
        MemoryRequest::get("/hello")
            .version(Version::Http3)
            .authority("shop.example")
            .header("accept", "*/*"),
    ));
    assert_eq!(fixed.calls.served.get(), 3);
    assert!(fixed.calls.refused.borrow().is_empty());
    for r in [&h2, &h3] {
        assert_eq!(r.status, h1.status);
        assert_eq!(header_list(&r.headers), header_list(&h1.headers));
        assert_eq!(r.body_bytes(), h1.body_bytes());
        assert_eq!(r.outcome, h1.outcome);
    }
    assert_eq!(h1.status, Some(Status::OK));
    assert_eq!(h1.body_bytes(), b"hello, world");
    assert_eq!(h1.outcome, SendOutcome::Complete { body_bytes: 12 });
}

/// Step 1 of §12.5 (R-12.5-1): a malformed request gets a 400 before any
/// route is consulted. The request reaches the handler's refusal, which
/// renders the answer, and never `serve`; the answer is written. Plan
/// T-HT-01 (boundary of the network and the web runtime).
#[test]
fn a_malformed_request_is_refused_before_any_handler_runs() {
    let cases: Vec<(&str, MemoryRequest)> = vec![
        ("no authority", MemoryRequest::get("/hello")),
        (
            "header name with a space",
            MemoryRequest::get("/hello")
                .header("host", "shop.example")
                .header("X Bad", "1"),
        ),
        (
            "header value with CR LF",
            MemoryRequest::get("/hello")
                .header("host", "shop.example")
                .header("x-a", "1\r\nx-injected: 2"),
        ),
        (
            "header value with NUL",
            MemoryRequest::get("/hello")
                .header("host", "shop.example")
                .header("x-a", "1\u{0}"),
        ),
        (
            "path without a slash",
            MemoryRequest::get("hello").header("host", "shop.example"),
        ),
        (
            "path with a space",
            MemoryRequest::get("/hel lo").header("host", "shop.example"),
        ),
        (
            "fragment in the target",
            MemoryRequest::get("/hello#top").header("host", "shop.example"),
        ),
        (
            "method that is not a token",
            MemoryRequest::new("GE T", "/hello").header("host", "shop.example"),
        ),
        (
            "authority with user information",
            MemoryRequest::get("/hello").header("host", "user@shop.example"),
        ),
        (
            "authority with a port that is not a number",
            MemoryRequest::get("/hello").header("host", "shop.example:https"),
        ),
    ];
    for (what, request) in cases {
        let fixed = Fixed::default();
        let r = run(MemoryTransport::new().exchange(&fixed, request));
        assert_eq!(fixed.calls.served.get(), 0, "{what}: `serve` ran");
        assert_eq!(
            *fixed.calls.refused.borrow(),
            vec![RefusalCause::Malformed],
            "{what}"
        );
        assert_eq!(r.refused, Some(RefusalCause::Malformed), "{what}");
        assert_eq!(
            r.status,
            Some(Status::BAD_REQUEST),
            "{what}: the refusal was not written"
        );
        assert_eq!(r.body_bytes(), b"bad request", "{what}");
    }
}

/// A `CONNECT` tunnel is a request form this server never serves (the
/// documentation of `RefusalCause::Unsupported` and of `Method::Connect`;
/// the specification names no tunnel): it is refused before any handler
/// runs, and the cause says it is unsupported rather than malformed.
#[test]
fn a_tunnel_request_is_refused_before_any_handler_runs() {
    let fixed = Fixed::default();
    let r = run(MemoryTransport::new().exchange(
        &fixed,
        MemoryRequest::new("CONNECT", "/").header("host", "shop.example:443"),
    ));
    assert_eq!(fixed.calls.served.get(), 0);
    assert_eq!(
        *fixed.calls.refused.borrow(),
        vec![RefusalCause::Unsupported]
    );
    assert_eq!(r.refused, Some(RefusalCause::Unsupported));
}

/// When the handler declines to answer a refused request, nothing is
/// written.
#[test]
fn a_refusal_without_an_answer_writes_nothing() {
    struct Mute;
    impl Handler for Mute {
        async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
            panic!("a refused request was served")
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let r = run(MemoryTransport::new().exchange(&Mute, MemoryRequest::get("/")));
    assert!(!r.answered);
    assert_eq!(r.status, None);
    assert!(r.body.is_empty());
    assert_eq!(r.refused, Some(RefusalCause::Malformed));
}

/// A cancelled request gets no answer at all (§11.5(4), R-11.5-4): `None`
/// from the handler writes no status and no body.
#[test]
fn a_request_not_answered_gets_nothing() {
    struct Cancelled(Cell<usize>);
    impl Handler for Cancelled {
        async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
            self.0.set(self.0.get() + 1);
            None
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let h = Cancelled(Cell::new(0));
    let r = run(MemoryTransport::new().exchange(&h, MemoryRequest::get("/").header("host", "a")));
    assert_eq!(h.0.get(), 1);
    assert!(!r.answered);
    assert_eq!(r.status, None);
    assert!(r.headers.is_empty());
    assert!(r.body.is_empty());
}

/// `HEAD` is served like a `get` of that path, minus the body (§12.13(1),
/// R-12.13-1): the handler's status and header fields are
/// written; no body byte is, a streamed body is never even pulled, and the
/// delivery is complete with no body bytes.
#[test]
fn head_writes_the_head_and_no_body() {
    struct Page;
    impl Handler for Page {
        async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
            assert_eq!(request.head.method(), Method::Head);
            let mut h = HeaderList::new();
            h.append(name("content-type"), value("text/html")).ok()?;
            Response::full(Status::OK, h, Bytes::from_static(b"<p>page</p>")).ok()
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let r = run(MemoryTransport::new().exchange(
        &Page,
        MemoryRequest::new("HEAD", "/page").header("host", "a.example"),
    ));
    assert_eq!(r.status, Some(Status::OK));
    assert_eq!(
        r.headers.get("content-type").map(HeaderValue::as_bytes),
        Some(&b"text/html"[..])
    );
    assert!(r.body_bytes().is_empty(), "a body was sent for HEAD");
    assert_eq!(r.outcome, SendOutcome::Complete { body_bytes: 0 });

    struct Streamed(Cell<Option<ScriptStream>>);
    impl Handler for Streamed {
        async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
            let stream = self.0.take()?;
            Response::new(
                Status::OK,
                HeaderList::new(),
                ResponseBody::Stream(BodyStream::new(stream)),
            )
            .ok()
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let (stream, probe) = ScriptStream::new(vec![Out::Chunk(Bytes::from_static(b"never"))]);
    let h = Streamed(Cell::new(Some(stream)));
    let r = run(MemoryTransport::new().exchange(
        &h,
        MemoryRequest::new("HEAD", "/feed").header("host", "a.example"),
    ));
    assert_eq!(r.status, Some(Status::OK));
    assert!(r.body_bytes().is_empty(), "a body was sent for HEAD");
    assert_eq!(probe.polls(), 0, "the body of a HEAD response was pulled");
    assert!(probe.dropped(), "the unsent body was kept");
}

/// The handler sees the head the client sent: method, path and query as
/// received, header fields by name without regard to case, the version, and
/// `req.ip` as the socket's peer when no proxy is trusted (§12.7(4)).
#[test]
fn the_handler_sees_the_head_the_client_sent() {
    struct Look(Cell<bool>);
    impl Handler for Look {
        async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
            let h = request.head;
            assert_eq!(h.method_str(), "POST");
            assert_eq!(h.path(), "/orders/17");
            assert_eq!(h.query(), Some("expand=lines&x=%2F"));
            assert_eq!(h.version(), Version::Http11);
            assert_eq!(h.headers().get("x-trace"), Some(&b"abc"[..]));
            assert_eq!(h.headers().get("X-TRACE"), Some(&b"abc"[..]));
            assert_eq!(h.client().ip.to_string(), "127.0.0.1");
            assert_eq!(h.client().host, "shop.example");
            assert_eq!(h.client().scheme, Scheme::Http);
            assert!(!h.client().forwarded);
            self.0.set(true);
            Response::full(Status::NO_CONTENT, HeaderList::new(), Bytes::new()).ok()
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            None
        }
    }
    let look = Look(Cell::new(false));
    let r = run(MemoryTransport::new().exchange(
        &look,
        MemoryRequest::post("/orders/17?expand=lines&x=%2F")
            .header("Host", "shop.example")
            .header("X-Trace", "abc"),
    ));
    assert!(look.0.get());
    assert_eq!(r.status, Some(Status::NO_CONTENT));
}
