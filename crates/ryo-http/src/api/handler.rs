//! The handler: what the web runtime implements and every driver calls.

use std::future::Future;

use super::body::Body;
use super::events::Events;
use super::head::{ConnectionInfo, HeadError, Headers, RequestHead, Version};
use super::response::Response;
use super::upgrade::Upgrade;

/// One request, as a driver hands it to the handler.
///
/// The head borrows from the driver for `'r`; the body, the events and the
/// upgrade offer are owned and may move into work that outlives the borrow.
#[derive(Debug)]
#[non_exhaustive]
pub struct Request<'r> {
    /// The head.
    pub head: RequestHead<'r>,
    /// The body.
    pub body: Body,
    /// The exchange's events.
    pub events: Events,
    /// The upgrade offered, exactly when `head.upgrade()` is `Some`. Its
    /// acceptance is written only for this exchange (see
    /// [`UpgradeOffer`](super::UpgradeOffer)).
    pub upgrade: Option<Upgrade>,
}

impl<'r> Request<'r> {
    /// A request. Fails unless `upgrade` is present exactly when the head
    /// offers one, and for the same protocol. The driver keeps the
    /// [`UpgradeOffer`](super::UpgradeOffer) made with `upgrade`.
    pub fn new(
        head: RequestHead<'r>,
        body: Body,
        events: Events,
        upgrade: Option<Upgrade>,
    ) -> Result<Request<'r>, HeadError> {
        if head.upgrade() != upgrade.as_ref().map(Upgrade::protocol) {
            return Err(HeadError::Upgrade);
        }
        Ok(Request {
            head,
            body,
            events,
            upgrade,
        })
    }
}

/// Why a driver refused a request before any handler saw it (step 1 of
/// §12.5). More causes may be added (a status for each is the web runtime's
/// choice, reported as an SF candidate), so a `match` keeps a wildcard arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum RefusalCause {
    /// The request line or a header field could not be parsed, a required
    /// part (the authority) is missing, or [`RequestHead::new`] refused it
    /// (the proxy rules included; see [`Refusal::error`]).
    Malformed,
    /// The head is longer than `ConnectionLimits::head_bytes`.
    HeadTooLarge,
    /// The head has more fields than `ConnectionLimits::headers`.
    TooManyHeaders,
    /// The head did not arrive within `ConnectionLimits::head_timeout`.
    HeadTimeout,
    /// A request form this server never serves: a `CONNECT` tunnel, or an
    /// upgrade to a protocol the driver cannot complete.
    Unsupported,
}

/// What a driver knows of a request it refused, borrowed from the driver
/// like a [`RequestHead`], with the exchange's [`Events`].
///
/// The head was not accepted, so nothing in it is verified: no proxy rule
/// has run and `Host` was not checked, so nothing here is `req.ip`,
/// `req.host` or `req.scheme`. What was read is still offered, so that the
/// web runtime can answer by the rules of §13.6 when they can be applied: the
/// `Accept` field decides between a page and a problem document, and the
/// target's path picks the `error_page` of §13.6(4). Each part is present
/// only when the driver read that far; a driver that read nothing (a head
/// too large, or too slow) gives only the cause, the connection and the
/// version.
///
/// A refusal is an exchange like any other: answering it may suspend (an
/// `error_page` turn), so it has [`Events`] of its own, which the driver
/// closes when the client goes away and signals on shutdown, exactly as for
/// [`Handler::serve`] (obligation 6 of the crate root). Like [`Request`], it
/// is neither `Copy` nor `Clone`.
#[derive(Debug)]
#[non_exhaustive]
pub struct Refusal<'r> {
    /// Why.
    pub cause: RefusalCause,
    /// The connection.
    pub conn: &'r ConnectionInfo,
    /// The exchange's events: closed when the client goes away, signalled
    /// on shutdown.
    pub events: Events,
    /// The protocol version, when the driver got that far.
    pub version: Option<Version>,
    /// The method token as received (the request line's, or `:method`),
    /// when read. Unchecked.
    pub method: Option<&'r str>,
    /// The request target as received: `/path?query` (or `:path`), `*`, or
    /// an authority-form or absolute-form target, when read. Unchecked.
    pub target: Option<&'r str>,
    /// The header fields, when every field could be read as one (each meets
    /// [`HeaderField::new`](super::HeaderField::new)); `None` when one could
    /// not, or the fields were not reached. Pseudo-header fields are not
    /// among them. Unverified, as above.
    pub headers: Option<Headers<'r>>,
    /// Why [`RequestHead::new`] refused the head, when that is the cause.
    pub error: Option<HeadError>,
}

impl<'r> Refusal<'r> {
    /// A refusal of which only the cause, the connection and the version
    /// are known, with the events of its exchange (the driver keeps their
    /// [`Signals`](super::Signals)).
    pub fn new(
        cause: RefusalCause,
        conn: &'r ConnectionInfo,
        version: Option<Version>,
        events: Events,
    ) -> Refusal<'r> {
        Refusal {
            cause,
            conn,
            events,
            version,
            method: None,
            target: None,
            headers: None,
            error: None,
        }
    }

    /// The same refusal, with the method and target as read.
    pub fn with_request(self, method: &'r str, target: &'r str) -> Refusal<'r> {
        Refusal {
            method: Some(method),
            target: Some(target),
            ..self
        }
    }

    /// The same refusal, with the header fields as read.
    pub fn with_headers(self, headers: Headers<'r>) -> Refusal<'r> {
        Refusal {
            headers: Some(headers),
            ..self
        }
    }

    /// The same refusal, with the reason [`RequestHead::new`] gave.
    pub fn with_error(self, error: HeadError) -> Refusal<'r> {
        Refusal {
            error: Some(error),
            ..self
        }
    }
}

/// The web runtime's side of the boundary.
///
/// A driver calls [`Handler::serve`] once for each accepted request and
/// [`Handler::refuse`] for each refused one. Both return futures: the
/// answer to a refusal may run an `error_page` function, which can suspend
/// (§13.6(3), (4)). Neither the trait nor its futures need `Send`: a
/// connection, its exchanges and their handlers stay on the worker that
/// accepted the connection (D5, plan ch. 4.7).
///
/// # The exchange
///
/// 1. The driver builds the head, applying the proxy rules
///    ([`RequestHead::new`]), and calls `serve`. The head's borrow lasts until
///    the returned future completes. That is before the response is written,
///    so a borrowed head never holds an HTTP/1.1 connection past its
///    response; work that reads the head later copies it first
///    ([`RequestHead::to_owned_head`]).
/// 2. The future yields `Some(response)`, which the driver writes: head, then
///    body. Or it yields `None`: the request is not answered (§11.5(4)), and
///    the driver closes the connection (HTTP/1.1) or resets the stream
///    (HTTP/2, HTTP/3).
/// 3. If the client goes away, the driver closes the request's
///    [`Events`] and keeps polling the future until it completes, keeping
///    the head's storage alive meanwhile: the handler sees the close as the
///    cancellation of §11.5 and unwinds in place (§11.5(3): `defer`s run, the
///    transaction rolls back) while it still borrows the head, then yields
///    `None` or a response the driver discards. In HTTP/2 and HTTP/3 the
///    reset stream counts toward `ConnectionLimits::pending_resets` until
///    then. An upgraded stream counts for as long as it is held, against
///    twice `ConnectionLimits::streams`. A driver drops an unfinished future
///    only when the process stops, after the shutdown grace period
///    (§11.8(4)) has passed.
/// 4. On shutdown (§11.8) the driver signals every live exchange's
///    [`Events`] with the end of the grace period, keeps serving the
///    exchanges in progress until then, and closes connections after it.
/// 5. A refused request is an exchange too: steps 2 to 4 apply to the future
///    of `refuse` and to its response, through [`Refusal::events`]. A
///    `refuse` that never looks at its events is not cancelled, exactly as a
///    `serve` that never does.
///
/// # Example
///
/// ```
/// use std::future::Future;
///
/// use bytes::Bytes;
/// use ryo_http::api::memory::{MemoryRequest, MemoryTransport};
/// use ryo_http::api::{
///     Handler, HeaderList, HeaderName, HeaderValue, Refusal, Request, Response, Status,
/// };
///
/// struct Hello;
///
/// impl Handler for Hello {
///     // `async fn` implements the trait's `impl Future + 'r`.
///     async fn serve<'r>(&'r self, request: Request<'r>) -> Option<Response> {
///         let mut headers = HeaderList::new();
///         headers
///             .append(HeaderName::from_static("content-type"), HeaderValue::from_static("text/plain"))
///             .ok()?;
///         let text = format!("hello from {}", request.head.client().ip);
///         Response::full(Status::OK, headers, Bytes::from(text)).ok()
///     }
///
///     async fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> Option<Response> {
///         // What was read is unverified; it only shapes the answer (§13.6).
///         let html = refusal
///             .headers
///             .and_then(|h| h.get("accept"))
///             .is_some_and(|a| a.starts_with(b"text/html"));
///         let body: &'static [u8] = if html { b"<p>bad request</p>" } else { b"bad request" };
///         Response::full(Status::BAD_REQUEST, HeaderList::new(), Bytes::from_static(body)).ok()
///     }
/// }
///
/// # fn block_on<F: Future>(f: F) -> F::Output {
/// #     let mut f = std::pin::pin!(f);
/// #     let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
/// #     loop {
/// #         if let std::task::Poll::Ready(v) = f.as_mut().poll(&mut cx) { return v; }
/// #     }
/// # }
/// let transport = MemoryTransport::new();
/// let response = block_on(transport.exchange(&Hello, MemoryRequest::get("/").header("host", "a")));
/// assert_eq!(response.body_bytes(), b"hello from 127.0.0.1");
/// ```
///
/// The head cannot outlive the exchange; work that needs it later copies it
/// with [`RequestHead::to_owned_head`]:
///
/// ```compile_fail
/// use ryo_http::api::{Request, RequestHead};
///
/// fn keep(request: Request<'_>) -> RequestHead<'static> {
///     request.head
/// }
/// ```
pub trait Handler {
    /// Serves one request.
    fn serve<'r>(&'r self, request: Request<'r>) -> impl Future<Output = Option<Response>> + 'r;

    /// Answers a request the driver refused at step 1 of §12.5, or `None` to
    /// close without an answer. The response is the web runtime's to render
    /// (§13.6(4) applies before a route is matched, and §13.4's headers to
    /// every response), from what [`Refusal`] says was read; the driver
    /// closes an HTTP/1.1 connection after writing it. The driver keeps the
    /// refusal's storage alive until the future completes, closes
    /// [`Refusal::events`] if the client goes away and signals shutdown on
    /// them, as for `serve`. When the method was read as `HEAD`, the driver
    /// writes the response's head and drops its body unread, as for `serve`;
    /// when the method was not read, the body is written (an HTTP/1.1
    /// connection closes after it anyway). An upgrade acceptance returned
    /// from here is never written: a refused request has no offer.
    fn refuse<'r>(&'r self, refusal: Refusal<'r>) -> impl Future<Output = Option<Response>> + 'r;
}
