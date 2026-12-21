//! Per-connection limits are enforced, or reported, as the contract says
//! (brief; plan T-HT-01: "per-connection limits"; plan T-HT-03: "every limit
//! on by default").
//!
//! The expectations come from the documentation of `ConnectionLimits`, which
//! is the contract here: every limit is on, each is within what the
//! protocols allow (RFC 9113 §6.5.2, §6.9.1), and a request head over
//! `head_bytes` or `headers` is refused at step 1 of §12.5 (R-12.5-1) with
//! the matching cause, before any handler runs.

use std::cell::Cell;
use std::time::Duration;

use bytes::Bytes;
use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
use ryo_http::api::{
    Body, BodyError, ConnectionLimits, Handler, HeaderList, Refusal, RefusalCause, Request,
    Response, Status, Version,
};

use crate::support::{Calls, In, ScriptSource, bad_request, run};

/// Every limit is on by default: no duration is zero, no count is zero, and
/// the defaults pass the contract's own check. The HTTP/2 windows lie within
/// RFC 9113 (at least 65,535 for the connection, at most 2^31 − 1).
#[test]
fn every_limit_is_on_by_default() {
    let l = ConnectionLimits::default();
    assert_eq!(l.validate(), Ok(()));
    for (field, d) in [
        ("head_timeout", l.head_timeout),
        ("idle_timeout", l.idle_timeout),
        ("read_timeout", l.read_timeout),
        ("send_timeout", l.send_timeout),
        ("ping_interval", l.ping_interval),
        ("ping_timeout", l.ping_timeout),
    ] {
        assert!(!d.is_zero(), "{field} is off by default");
    }
    for (field, n) in [
        ("head_bytes", l.head_bytes),
        ("headers", l.headers),
        ("send_buffer", l.send_buffer),
        ("streams", l.streams),
        ("stream_window", l.stream_window),
        ("connection_window", l.connection_window),
        ("pending_resets", l.pending_resets),
    ] {
        assert!(n > 0, "{field} is off by default");
    }
    const MAX_WINDOW: u32 = (1 << 31) - 1;
    assert!(l.connection_window >= 65_535);
    assert!(l.stream_window <= MAX_WINDOW && l.connection_window <= MAX_WINDOW);
}

/// A limit switched off (zero), or set beyond what the protocols allow, is
/// reported, naming the field; there is no "unlimited".
#[test]
fn a_limit_that_is_off_or_out_of_range_is_reported() {
    type Set = fn(&mut ConnectionLimits);
    let cases: &[(&str, Set)] = &[
        ("head_bytes", |l| l.head_bytes = 0),
        ("headers", |l| l.headers = 0),
        ("head_timeout", |l| l.head_timeout = Duration::ZERO),
        ("idle_timeout", |l| l.idle_timeout = Duration::ZERO),
        ("read_timeout", |l| l.read_timeout = Duration::ZERO),
        ("send_timeout", |l| l.send_timeout = Duration::ZERO),
        ("send_buffer", |l| l.send_buffer = 0),
        ("streams", |l| l.streams = 0),
        ("stream_window", |l| l.stream_window = 0),
        ("stream_window", |l| l.stream_window = 1 << 31),
        ("connection_window", |l| l.connection_window = 65_534),
        ("connection_window", |l| l.connection_window = 1 << 31),
        ("ping_interval", |l| l.ping_interval = Duration::ZERO),
        ("ping_timeout", |l| l.ping_timeout = Duration::ZERO),
        ("pending_resets", |l| l.pending_resets = 0),
    ];
    for (field, set) in cases {
        let mut l = ConnectionLimits::default();
        set(&mut l);
        let err = l.validate().expect_err(field);
        assert_eq!(err.field(), *field);
        assert!(
            MemoryTransport::new().with_limits(l).is_err(),
            "a transport took limits with {field} off"
        );
    }
    let mut edge = ConnectionLimits::default();
    edge.connection_window = 65_535;
    edge.stream_window = (1 << 31) - 1;
    assert_eq!(edge.validate(), Ok(()));
}

/// A handler that answers 200 to what it serves and 400 to what is refused,
/// counting both.
#[derive(Debug, Default)]
struct Count(Calls);

impl Handler for Count {
    async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
        self.0.serve();
        Response::full(Status::OK, HeaderList::new(), Bytes::from_static(b"ok")).ok()
    }
    async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
        self.0.refuse(&refusal);
        Some(bad_request())
    }
}

fn limits(set: impl FnOnce(&mut ConnectionLimits)) -> MemoryTransport {
    let mut l = ConnectionLimits::default();
    set(&mut l);
    MemoryTransport::new().with_limits(l).expect("valid limits")
}

/// `headers` is the most fields in one head: a head with exactly that many
/// is served; one more is refused at step 1 with `TooManyHeaders`, reaching
/// the handler's refusal and never `serve`. The fields are short, so the
/// head stays far below `head_bytes` and the cause is unambiguous.
#[test]
fn one_header_field_too_many_is_refused_at_step_one() {
    let t = limits(|l| l.headers = 4);
    let at = MemoryRequest::get("/")
        .header("host", "a")
        .header("x-1", "1")
        .header("x-2", "2")
        .header("x-3", "3");
    let h = Count::default();
    let r = run(t.exchange(&h, at));
    assert_eq!(r.status, Some(Status::OK));
    assert_eq!(h.0.served.get(), 1);

    let over = MemoryRequest::get("/")
        .header("host", "a")
        .header("x-1", "1")
        .header("x-2", "2")
        .header("x-3", "3")
        .header("x-4", "4");
    let h = Count::default();
    let r = run(t.exchange(&h, over));
    assert_eq!(h.0.served.get(), 0, "`serve` ran for a head over the limit");
    assert_eq!(*h.0.refused.borrow(), vec![RefusalCause::TooManyHeaders]);
    assert_eq!(r.refused, Some(RefusalCause::TooManyHeaders));
    assert_eq!(r.status, Some(Status::BAD_REQUEST));
}

/// `head_bytes` is the largest head: a head well under it is served; a head
/// whose header bytes alone exceed it is refused at step 1 with
/// `HeadTooLarge`, never served. (How separators are counted is the
/// driver's; neither case depends on it.)
#[test]
fn a_head_over_head_bytes_is_refused_at_step_one() {
    let t = limits(|l| l.head_bytes = 512);
    let h = Count::default();
    let r = run(t.exchange(
        &h,
        MemoryRequest::get("/")
            .header("host", "a")
            .header("x", "short"),
    ));
    assert_eq!(r.status, Some(Status::OK));

    let h = Count::default();
    let big = "v".repeat(2048);
    let r = run(t.exchange(
        &h,
        MemoryRequest::get("/")
            .header("host", "a")
            .header("x-big", &big),
    ));
    assert_eq!(h.0.served.get(), 0);
    assert_eq!(*h.0.refused.borrow(), vec![RefusalCause::HeadTooLarge]);
    assert_eq!(r.refused, Some(RefusalCause::HeadTooLarge));

    let h = Count::default();
    let long_target = format!("/search?q={}", "q".repeat(2048));
    let r = run(t.exchange(&h, MemoryRequest::get(&long_target).header("host", "a")));
    assert_eq!(
        h.0.served.get(),
        0,
        "a 2 KiB request target passed a 512-byte limit"
    );
    assert_eq!(r.refused, Some(RefusalCause::HeadTooLarge));
}

/// `head_bytes` counts "the request line or pseudo-header fields, and every
/// header field" (its documentation), so an HTTP/2 head whose `:authority`
/// alone is four times the limit is refused like any other head over it.
#[test]
fn pseudo_header_fields_count_toward_head_bytes() {
    let t = limits(|l| l.head_bytes = 512);
    let h = Count::default();
    let authority = format!("{}.example", "a".repeat(2048));
    let r = run(t.exchange(
        &h,
        MemoryRequest::get("/")
            .version(Version::Http2)
            .authority(&authority),
    ));
    assert_eq!(
        h.0.served.get(),
        0,
        "a 2 KiB :authority passed a 512-byte head limit"
    );
    assert_eq!(r.refused, Some(RefusalCause::HeadTooLarge));
}

/// A body that stops arriving for `read_timeout` is the driver's to detect;
/// the failure it reports reaches the handler as a timeout (the
/// documentation of `read_timeout`), after the bytes that did arrive.
#[test]
fn a_read_timeout_reported_by_the_driver_reaches_the_handler() {
    let (src, _) = ScriptSource::new(vec![
        In::Chunk(Bytes::from_static(b"partial")),
        In::Fail(BodyError::Timeout),
    ]);
    let mut body = Body::from_source(Some(100), src);
    let first = run(body.chunk());
    assert_eq!(first, Some(Ok(Bytes::from_static(b"partial"))));
    assert_eq!(run(body.chunk()), Some(Err(BodyError::Timeout)));
}

/// Limits a transport was built with apply to every exchange on it (they
/// are per connection, not per request): the second request over the limit
/// is refused just as the first.
#[test]
fn limits_hold_for_every_exchange_of_the_connection() {
    let t = limits(|l| l.headers = 2);
    let served = Cell::new(0usize);
    for _ in 0..3 {
        let h = Count::default();
        let r = run(t.exchange(
            &h,
            MemoryRequest::get("/")
                .header("host", "a")
                .header("x", "1")
                .header("y", "2"),
        ));
        assert_eq!(r.refused, Some(RefusalCause::TooManyHeaders));
        served.set(served.get() + h.0.served.get());
    }
    assert_eq!(served.get(), 0);
}

/// A handler that accepts a socket upgrade and keeps the future of the
/// connection.
#[derive(Default)]
struct Socket {
    pending: std::cell::RefCell<Option<ryo_http::api::PendingUpgrade>>,
}

impl Handler for Socket {
    async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
        let (response, pending) = request.upgrade?.accept(HeaderList::new());
        *self.pending.borrow_mut() = Some(pending);
        Some(response)
    }
    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        None
    }
}

/// `send_buffer` bounds the bytes queued for a client beyond what it has
/// accepted (its documentation): on an upgraded connection whose client
/// reads nothing, the handler is told to wait once the buffer is full, and
/// may send again once the client has taken what was queued. (One chunk
/// larger than the buffer is still queued whole when the buffer is empty;
/// this test does not assert the bound on that first chunk.)
#[test]
fn an_upgraded_connection_applies_back_pressure_once_send_buffer_is_full() {
    let t = limits(|l| l.send_buffer = 8);
    let h = Socket::default();
    let r = run(t.exchange(
        &h,
        MemoryRequest::get("/ws")
            .header("host", "a")
            .upgrade(ryo_http::api::UpgradeProtocol::WebSocket),
    ));
    let client = r.upgraded.expect("upgraded");
    let mut io = run(h.pending.borrow_mut().take().unwrap()).expect("completed");

    let p = crate::support::Poller::new();
    assert!(io.poll_ready(&mut p.cx()).is_ready());
    io.start_send(Bytes::from_static(b"0123456789abcdef"))
        .expect("queued");
    assert!(
        io.poll_ready(&mut p.cx()).is_pending(),
        "more was accepted while 16 bytes sat in an 8-byte send buffer"
    );
    assert_eq!(client.try_recv().as_deref(), Some(&b"0123456789abcdef"[..]));
    assert!(p.woken(), "the handler was not woken when room was made");
    assert!(io.poll_ready(&mut p.cx()).is_ready());
}
