//! A refusal at step 1 of §12.5 reaches `Handler::refuse` with what the
//! driver read, so the web runtime can apply the rules of §13.6 before any
//! route is matched (§13.6(4)): the `Accept` field chooses between a page and
//! a problem document, and the target's path chooses the `error_page`. The
//! answer is a future, because an `error_page` is a continuation turn that
//! may suspend (§13.6(3)). Being able to suspend, a refusal is an exchange
//! like any other: a disconnect and shutdown reach it through its events
//! (§11.5, §11.8), and its answer follows the driver's rules for responses
//! (no body for `HEAD`, a stream closed when the client leaves).

mod common;

use std::cell::{Cell, RefCell};
use std::future::Future;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

use bytes::Bytes;
use common::{Flag, block_on};
use ryo_http::api::memory::{MemoryRequest, MemoryResponse, MemoryTransport};
use ryo_http::api::{
    BodyStream, ChunkStream, ConnectionLimits, ForwardingError, Handler, HeadError, HeaderList,
    Refusal, RefusalCause, Request, Response, ResponseBody, SendFailure, SendOutcome, Status,
    StreamError, TrustedProxies, Version,
};

/// What `refuse` saw, owned.
#[derive(Clone, Debug, PartialEq, Eq)]
struct Seen {
    cause: RefusalCause,
    version: Option<Version>,
    method: Option<String>,
    target: Option<String>,
    accept: Option<Option<Vec<u8>>>,
    error: Option<HeadError>,
}

/// Suspends once (waking itself) before it completes, as an `error_page`
/// turn that waits on something would.
struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            return Poll::Ready(());
        }
        self.0 = true;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

/// Never serves; answers each refusal after suspending, with a page when the
/// client asked for HTML and plain text otherwise.
#[derive(Default)]
struct Renderer {
    seen: RefCell<Vec<Seen>>,
}

impl Renderer {
    fn only(&self) -> Seen {
        let seen = self.seen.borrow();
        assert_eq!(seen.len(), 1, "{seen:?}");
        seen[0].clone()
    }
}

impl Handler for Renderer {
    async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
        panic!("a refused request reached serve")
    }

    async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
        self.seen.borrow_mut().push(Seen {
            cause: refusal.cause,
            version: refusal.version,
            method: refusal.method.map(str::to_owned),
            target: refusal.target.map(str::to_owned),
            accept: refusal.headers.map(|h| h.get("accept").map(<[u8]>::to_vec)),
            error: refusal.error,
        });
        YieldOnce(false).await;
        let html = refusal
            .headers
            .and_then(|h| h.get("accept"))
            .is_some_and(|a| a.starts_with(b"text/html"));
        let body: &'static [u8] = if html {
            b"<p>bad request</p>"
        } else {
            b"bad request"
        };
        Some(
            Response::full(
                Status::BAD_REQUEST,
                HeaderList::new(),
                Bytes::from_static(body),
            )
            .unwrap(),
        )
    }
}

fn refuse(t: &MemoryTransport, request: MemoryRequest) -> (Seen, Vec<u8>) {
    let h = Renderer::default();
    let r = block_on(t.exchange(&h, request));
    assert_eq!(r.status, Some(Status::BAD_REQUEST));
    assert!(matches!(r.outcome, SendOutcome::Complete { .. }));
    (h.only(), r.body_bytes())
}

#[test]
fn a_refusal_whose_target_and_fields_were_read_carries_them() {
    // Two `Host` fields: the head is refused, yet the target and `Accept`
    // were read and shape the answer.
    let (seen, body) = refuse(
        &MemoryTransport::new(),
        MemoryRequest::get("/shop/cart?x=1")
            .header("host", "a.example")
            .header("host", "b.example")
            .header("accept", "text/html,*/*;q=0.8"),
    );
    assert_eq!(
        seen,
        Seen {
            cause: RefusalCause::Malformed,
            version: Some(Version::Http11),
            method: Some("GET".into()),
            target: Some("/shop/cart?x=1".into()),
            accept: Some(Some(b"text/html,*/*;q=0.8".to_vec())),
            error: Some(HeadError::Host),
        }
    );
    assert_eq!(body, b"<p>bad request</p>");
}

#[test]
fn each_cause_carries_what_the_driver_read() {
    let t = MemoryTransport::new();
    // An HTTP/2 `Host` that names another authority than `:authority`.
    let (seen, _) = refuse(
        &t,
        MemoryRequest::get("/")
            .version(Version::Http2)
            .authority("a.example")
            .header("host", "b.example"),
    );
    assert_eq!(seen.error, Some(HeadError::Host));
    assert_eq!(seen.accept, Some(None));
    // A field that cannot be read: the request line, no fields.
    let (seen, body) = refuse(
        &t,
        MemoryRequest::get("/p")
            .header("host", "a")
            .header("accept", "text/html")
            .header("x bad", "1"),
    );
    assert_eq!(
        (
            seen.method.as_deref(),
            seen.target.as_deref(),
            &seen.accept,
            seen.error
        ),
        (Some("GET"), Some("/p"), &None, None)
    );
    assert_eq!(body, b"bad request");
    // No authority at all: the fields were read.
    let (seen, body) = refuse(&t, MemoryRequest::get("/p").header("accept", "text/html"));
    assert_eq!(seen.accept, Some(Some(b"text/html".to_vec())));
    assert_eq!(seen.error, None);
    assert_eq!(body, b"<p>bad request</p>");
    // A tunnel: unsupported, with everything read.
    let (seen, _) = refuse(
        &t,
        MemoryRequest::new("CONNECT", "/").header("host", "a:443"),
    );
    assert_eq!(seen.cause, RefusalCause::Unsupported);
    assert_eq!(seen.method.as_deref(), Some("CONNECT"));
    assert_eq!(seen.accept, Some(None));
}

#[test]
fn a_head_over_the_limits_offers_only_what_was_read() {
    let mut limits = ConnectionLimits::default();
    limits.head_bytes = 64;
    limits.headers = 2;
    let t = MemoryTransport::new().with_limits(limits).unwrap();
    let (seen, _) = refuse(
        &t,
        MemoryRequest::get("/p")
            .header("host", "a")
            .header("x-long", "v".repeat(100)),
    );
    assert_eq!(
        seen,
        Seen {
            cause: RefusalCause::HeadTooLarge,
            version: Some(Version::Http11),
            method: None,
            target: None,
            accept: None,
            error: None,
        }
    );
    let (seen, _) = refuse(
        &t,
        MemoryRequest::get("/p")
            .header("host", "a")
            .header("a", "1")
            .header("b", "2"),
    );
    assert_eq!(seen.cause, RefusalCause::TooManyHeaders);
    assert_eq!(
        (seen.method.as_deref(), seen.target.as_deref(), &seen.accept),
        (Some("GET"), Some("/p"), &None)
    );
}

#[test]
fn forwarding_headers_that_cannot_be_believed_are_refused_as_malformed() {
    let t = MemoryTransport::new()
        .with_peer(SocketAddr::new(
            IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5)),
            4000,
        ))
        .with_proxies(TrustedProxies::parse(["10.0.0.0/8"]).unwrap());
    let (seen, _) = refuse(
        &t,
        MemoryRequest::get("/")
            .header("host", "a")
            .header("x-forwarded-for", "203.0.113.9")
            .header("forwarded", "for=unknown"),
    );
    assert_eq!(seen.cause, RefusalCause::Malformed);
    assert_eq!(
        seen.error,
        Some(HeadError::Forwarding(ForwardingError::BothFamilies))
    );
    let (seen, _) = refuse(
        &t,
        MemoryRequest::get("/")
            .header("host", "a")
            .header("forwarded", "for=\"")
            .header("forwarded", "for=203.0.113.9"),
    );
    assert_eq!(
        seen.error,
        Some(HeadError::Forwarding(ForwardingError::MalformedForwarded))
    );
}

/// A request with two `Host` fields: refused at step 1 as malformed once
/// its request line and fields were read.
fn two_hosts(method: &str) -> MemoryRequest {
    MemoryRequest::new(method, "/")
        .header("host", "a.example")
        .header("host", "b.example")
}

/// Polls a future by hand, with a waker that records whether it was woken.
struct Hand {
    flag: std::sync::Arc<Flag>,
    waker: Waker,
}

impl Hand {
    fn new() -> Hand {
        let (flag, waker) = Flag::new();
        Hand { flag, waker }
    }

    fn poll<F: Future + ?Sized>(&self, fut: Pin<&mut F>) -> Poll<F::Output> {
        self.flag.take();
        fut.poll(&mut Context::from_waker(&self.waker))
    }

    fn woken(&self) -> bool {
        self.flag.take()
    }
}

/// What a suspended refusal saw of its events.
#[derive(Default)]
struct Watched {
    closed: Cell<bool>,
    deadline: Cell<Option<Instant>>,
    closed_at_shutdown: Cell<Option<bool>>,
}

/// Answers refusals only once its events say so: on a close (an
/// `error_page` turn cancelled by the client's departure) it notes the close
/// and, if `answer_after_close`, still returns a page; on shutdown it notes
/// the deadline and answers.
struct Suspends {
    seen: Rc<Watched>,
    answer_after_close: bool,
}

impl Suspends {
    fn new(answer_after_close: bool) -> Suspends {
        Suspends {
            seen: Rc::default(),
            answer_after_close,
        }
    }
}

fn page(status: Status) -> Option<Response> {
    Response::full(status, HeaderList::new(), Bytes::from_static(b"refused")).ok()
}

impl Handler for Suspends {
    async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
        panic!("a refused request reached serve")
    }

    async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
        let events = &refusal.events;
        let closed = std::future::poll_fn(|cx| {
            if events.poll_closed(cx).is_ready() {
                return Poll::Ready(None);
            }
            events.poll_shutdown(cx).map(Some)
        })
        .await;
        match closed {
            None => {
                self.seen.closed.set(true);
                if self.answer_after_close {
                    page(Status::BAD_REQUEST)
                } else {
                    None
                }
            }
            Some(deadline) => {
                self.seen.deadline.set(Some(deadline));
                self.seen.closed_at_shutdown.set(Some(events.is_closed()));
                page(Status::BAD_REQUEST)
            }
        }
    }
}

fn finish<F: Future<Output = MemoryResponse>>(hand: &Hand, mut fut: Pin<&mut F>) -> MemoryResponse {
    for _ in 0..4 {
        if let Poll::Ready(r) = hand.poll(fut.as_mut()) {
            return r;
        }
    }
    panic!("the refusal did not complete")
}

/// A client that goes away while its refusal is being answered (an
/// `error_page` turn waiting on the database) cancels that turn like any
/// other (§11.5(1), §11.5(3)): the refusal's events are closed and the
/// suspended `refuse` is woken. Nothing is written.
#[test]
fn a_disconnect_reaches_a_suspended_refusal() {
    let t = MemoryTransport::new();
    let h = Suspends::new(false);
    let hand = Hand::new();
    let mut exchange = pin!(t.exchange(&h, two_hosts("GET")));
    assert!(hand.poll(exchange.as_mut()).is_pending());
    assert!(!hand.woken());
    t.disconnect();
    assert!(hand.woken(), "the disconnect did not wake the refusal");
    let r = finish(&hand, exchange);
    assert!(h.seen.closed.get());
    assert_eq!(r.refused, Some(RefusalCause::Malformed));
    assert!(!r.answered);
    assert_eq!(r.status, None);
    assert!(r.body.is_empty());
}

/// An answer the refusal produces after the client left is not written,
/// and the delivery is reported as failed before the head.
#[test]
fn a_refusal_answered_after_the_close_is_not_written() {
    let t = MemoryTransport::new();
    let h = Suspends::new(true);
    let hand = Hand::new();
    let mut exchange = pin!(t.exchange(&h, two_hosts("GET")));
    assert!(hand.poll(exchange.as_mut()).is_pending());
    t.disconnect();
    let r = finish(&hand, exchange);
    assert!(h.seen.closed.get());
    assert_eq!(r.refused, Some(RefusalCause::Malformed));
    assert!(r.body.is_empty());
    assert_eq!(
        r.outcome,
        SendOutcome::Failed {
            head_sent: false,
            body_bytes: 0,
            cause: SendFailure::PeerGone,
        }
    );
}

/// Shutdown reaches a suspended refusal with the end of the grace period
/// (§11.8(2)); the exchange stays open and its answer is written in full.
#[test]
fn shutdown_reaches_a_suspended_refusal_which_still_answers() {
    let t = MemoryTransport::new();
    let h = Suspends::new(false);
    let hand = Hand::new();
    let deadline = Instant::now() + Duration::from_secs(30);
    let mut exchange = pin!(t.exchange(&h, two_hosts("GET")));
    assert!(hand.poll(exchange.as_mut()).is_pending());
    t.shutdown(deadline);
    assert!(hand.woken(), "shutdown did not wake the refusal");
    let r = finish(&hand, exchange);
    assert_eq!(h.seen.deadline.get(), Some(deadline));
    assert_eq!(h.seen.closed_at_shutdown.get(), Some(false));
    assert_eq!(r.status, Some(Status::BAD_REQUEST));
    assert_eq!(r.body_bytes(), b"refused");
    assert_eq!(r.outcome, SendOutcome::Complete { body_bytes: 7 });
}

/// A refusal that begins after shutdown began learns the deadline at once,
/// whatever stage of step 1 refused it (here a head over the limit, of which
/// nothing was read).
#[test]
fn a_refusal_begun_during_shutdown_learns_the_deadline() {
    let mut limits = ConnectionLimits::default();
    limits.head_bytes = 64;
    let t = MemoryTransport::new().with_limits(limits).unwrap();
    let deadline = Instant::now() + Duration::from_secs(5);
    t.shutdown(deadline);
    for request in [
        two_hosts("GET"),
        MemoryRequest::get("/")
            .header("host", "a")
            .header("x", "v".repeat(100)),
    ] {
        let h = Suspends::new(false);
        let r = block_on(t.exchange(&h, request));
        assert_eq!(h.seen.deadline.get(), Some(deadline));
        assert_eq!(r.status, Some(Status::BAD_REQUEST));
    }
}

/// A response stream that produces one chunk and then waits, noting its
/// polls and its drop.
struct Stall {
    polls: Rc<Cell<usize>>,
    dropped: Rc<Cell<bool>>,
}

impl Stall {
    fn new() -> (Stall, Rc<Cell<usize>>, Rc<Cell<bool>>) {
        let polls = Rc::new(Cell::new(0));
        let dropped = Rc::new(Cell::new(false));
        let stall = Stall {
            polls: polls.clone(),
            dropped: dropped.clone(),
        };
        (stall, polls, dropped)
    }
}

impl ChunkStream for Stall {
    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        self.polls.set(self.polls.get() + 1);
        if self.polls.get() == 1 {
            Poll::Ready(Some(Ok(Bytes::from_static(b"<p>refused"))))
        } else {
            Poll::Pending
        }
    }
}

impl Drop for Stall {
    fn drop(&mut self) {
        self.dropped.set(true);
    }
}

/// Answers every refusal with the stream it holds.
struct Streams(RefCell<Option<Stall>>);

impl Handler for Streams {
    async fn serve<'r>(&'r self, _: Request<'r>) -> Option<Response> {
        panic!("a refused request reached serve")
    }

    async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
        let stall = self.0.borrow_mut().take()?;
        Response::new(
            Status::BAD_REQUEST,
            HeaderList::new(),
            ResponseBody::Stream(BodyStream::new(stall)),
        )
        .ok()
    }
}

/// A refusal's streamed answer is closed when the client goes away, as any
/// response stream is (§16.3(5)): the stream waiting for its next item is
/// dropped, and the delivery fails after the head.
#[test]
fn a_disconnect_closes_a_streamed_refusal() {
    let t = MemoryTransport::new();
    let (stall, polls, dropped) = Stall::new();
    let h = Streams(RefCell::new(Some(stall)));
    let hand = Hand::new();
    let mut exchange = pin!(t.exchange(&h, two_hosts("GET")));
    assert!(hand.poll(exchange.as_mut()).is_pending());
    assert_eq!(polls.get(), 2, "the first chunk was not taken");
    assert!(!dropped.get());
    t.disconnect();
    assert!(hand.woken(), "the disconnect did not wake the writer");
    let r = finish(&hand, exchange);
    assert!(dropped.get(), "the stream was not dropped");
    assert_eq!(r.body_bytes(), b"<p>refused");
    assert_eq!(
        r.outcome,
        SendOutcome::Failed {
            head_sent: true,
            body_bytes: 10,
            cause: SendFailure::PeerGone,
        }
    );
}

/// No response to `HEAD` carries content (RFC 9110 §9.3.2), refusals
/// included: when the method was read as `HEAD`, the answer's head is
/// written and its body dropped unread, over HTTP/1.1 and HTTP/2 alike.
#[test]
fn a_refused_head_gets_its_head_and_no_body() {
    let requests = [
        two_hosts("HEAD"),
        MemoryRequest::new("HEAD", "/")
            .version(Version::Http2)
            .authority("a.example")
            .header("host", "b.example"),
        MemoryRequest::new("HEAD", "/")
            .header("x bad", "1")
            .header("host", "a"),
    ];
    for request in requests {
        let h = Renderer::default();
        let r = block_on(MemoryTransport::new().exchange(&h, request));
        assert_eq!(h.only().method.as_deref(), Some("HEAD"));
        assert_eq!(r.refused, Some(RefusalCause::Malformed));
        assert_eq!(r.status, Some(Status::BAD_REQUEST));
        assert!(r.body.is_empty(), "a refused HEAD was written with a body");
        assert_eq!(r.outcome, SendOutcome::Complete { body_bytes: 0 });
    }
    // A streamed answer is never polled, and is dropped.
    let (stall, polls, dropped) = Stall::new();
    let h = Streams(RefCell::new(Some(stall)));
    let r = block_on(MemoryTransport::new().exchange(&h, two_hosts("HEAD")));
    assert_eq!(r.status, Some(Status::BAD_REQUEST));
    assert!(r.body.is_empty());
    assert_eq!(polls.get(), 0);
    assert!(dropped.get());
    assert_eq!(r.outcome, SendOutcome::Complete { body_bytes: 0 });
}

/// When the method was never read (a head over the limit), the driver
/// cannot know it was `HEAD`: the refusal's body is written, and the
/// HTTP/1.1 connection closes after it.
#[test]
fn a_refusal_whose_method_was_not_read_keeps_its_body() {
    let mut limits = ConnectionLimits::default();
    limits.head_bytes = 64;
    let t = MemoryTransport::new().with_limits(limits).unwrap();
    let h = Renderer::default();
    let r = block_on(
        t.exchange(
            &h,
            MemoryRequest::new("HEAD", "/")
                .header("host", "a")
                .header("x", "v".repeat(100)),
        ),
    );
    assert_eq!(h.only().method, None);
    assert_eq!(r.refused, Some(RefusalCause::HeadTooLarge));
    assert_eq!(r.body_bytes(), b"bad request");
}

/// An HTTP/1.1 request without `Host` is malformed (RFC 9112 §3.2), even
/// when an absolute-form target names the authority; it never reaches
/// `serve`. HTTP/1.0 does not require `Host`, so there an absolute-form
/// authority is enough.
#[test]
fn an_http11_request_without_host_is_refused_even_with_an_absolute_form_target() {
    let (seen, _) = refuse(
        &MemoryTransport::new(),
        MemoryRequest::get("/").authority("a.example"),
    );
    assert_eq!(seen.cause, RefusalCause::Malformed);
    assert_eq!(seen.error, None);
    assert_eq!(seen.target.as_deref(), Some("/"));

    struct Ok200;
    impl Handler for Ok200 {
        async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
            assert_eq!(request.head.authority(), "a.example");
            page(Status::OK)
        }
        async fn refuse<'r>(&'r self, _: Refusal<'r>) -> Option<Response> {
            panic!("an HTTP/1.0 request with an absolute-form authority was refused")
        }
    }
    let r = block_on(
        MemoryTransport::new().exchange(
            &Ok200,
            MemoryRequest::get("/")
                .version(Version::Http10)
                .authority("a.example"),
        ),
    );
    assert_eq!(r.status, Some(Status::OK));
}
