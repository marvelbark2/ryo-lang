//! The in-memory transport: a driver over values instead of sockets.
//!
//! It plays the driver's part of the contract exactly (step-1 checks against
//! [`ConnectionLimits`], `Host` and the proxy rules, refusals with what was
//! read and events of their own, events, the order head-then-body, delivery
//! reports, `HEAD` for served and refused requests alike, upgrades and the
//! check that an acceptance answers the exchange's own offer) with no wire
//! format, so a handler can be tested before, and independently of, the
//! protocol drivers of T-HT-03.
//! A response body is collected as the chunks the driver was given, so a
//! test can check that a chunk arrived as the very allocation the handler
//! produced.

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read, Seek, SeekFrom};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Instant;

use bytes::Bytes;

use super::body::{Body, BodySource};
use super::events::{SignalLink, Signals};
use super::fields::{HeaderList, Status};
use super::handler::{Handler, Refusal, RefusalCause, Request};
use super::head::{
    ConnectionInfo, HeadParts, HeaderField, Headers, Method, RequestHead, Scheme, Version,
};
use super::limits::{ConnectionLimits, LimitsError};
use super::proxy::TrustedProxies;
use super::response::{Response, ResponseBody, SendFailure, SendOutcome};
use super::upgrade::{Upgrade, UpgradeOffer, UpgradeProtocol, Upgraded, UpgradedIo};

enum MemoryBody {
    Empty,
    Full(Bytes),
    Source(Option<u64>, Box<dyn BodySource>),
}

/// A request for the in-memory transport, as a client would send it.
pub struct MemoryRequest {
    method: String,
    target: String,
    version: Version,
    authority: Option<String>,
    headers: Vec<(String, Vec<u8>)>,
    body: MemoryBody,
    upgrade: Option<UpgradeProtocol>,
}

impl MemoryRequest {
    /// A request with this method and target (`/path?query`, or `*`), over
    /// HTTP/1.1, with no header and no body.
    pub fn new(method: &str, target: &str) -> MemoryRequest {
        MemoryRequest {
            method: method.to_owned(),
            target: target.to_owned(),
            version: Version::Http11,
            authority: None,
            headers: Vec::new(),
            body: MemoryBody::Empty,
            upgrade: None,
        }
    }

    /// A `GET`.
    pub fn get(target: &str) -> MemoryRequest {
        MemoryRequest::new("GET", target)
    }

    /// A `POST`.
    pub fn post(target: &str) -> MemoryRequest {
        MemoryRequest::new("POST", target)
    }

    /// The protocol version the head is presented with. HTTP/3 needs a
    /// transport whose scheme is `https` ([`MemoryTransport::with_scheme`]);
    /// on a clear-text one the head is refused as malformed
    /// ([`HeadError::Version`](super::HeadError::Version)).
    pub fn version(mut self, version: Version) -> MemoryRequest {
        self.version = version;
        self
    }

    /// The authority: `:authority` in HTTP/2 and HTTP/3, or in HTTP/1.x an
    /// absolute-form target's authority, which overrides `host` (RFC 9112
    /// §3.2.2). Without it, the `host` field is the authority. An HTTP/1.1
    /// request still needs its `host` field (RFC 9112 §3.2): without one it
    /// is refused as malformed.
    pub fn authority(mut self, authority: &str) -> MemoryRequest {
        self.authority = Some(authority.to_owned());
        self
    }

    /// Adds a header field, as sent (not checked until the exchange).
    pub fn header(mut self, name: &str, value: impl AsRef<[u8]>) -> MemoryRequest {
        self.headers
            .push((name.to_owned(), value.as_ref().to_vec()));
        self
    }

    /// A body that arrives whole, with its length declared.
    pub fn body(mut self, body: impl Into<Bytes>) -> MemoryRequest {
        self.body = MemoryBody::Full(body.into());
        self
    }

    /// A body that arrives from `source`, with `declared` as its declared
    /// length.
    pub fn body_source(
        mut self,
        declared: Option<u64>,
        source: impl BodySource + 'static,
    ) -> MemoryRequest {
        self.body = MemoryBody::Source(declared, Box::new(source));
        self
    }

    /// Offers an upgrade. Only a `GET` in HTTP/1.1, or a `CONNECT` in HTTP/2
    /// and HTTP/3, can carry one. A protocol driver never offers one on any
    /// other request: it ignores the `Upgrade` field of an HTTP/1.0 request
    /// (RFC 9110 §7.8), and on an HTTP/1.1 request other than a `GET` it
    /// ignores the field or refuses the handshake with 400 (RFC 6455
    /// §4.2.1). This transport hands the offer on as given, so that a test
    /// reaches the safety net behind that rule: the head is refused as
    /// malformed ([`HeadError::Upgrade`](super::HeadError::Upgrade)).
    pub fn upgrade(mut self, protocol: UpgradeProtocol) -> MemoryRequest {
        self.upgrade = Some(protocol);
        self
    }
}

impl fmt::Debug for MemoryRequest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryRequest")
            .field("method", &self.method)
            .field("target", &self.target)
            .field("version", &self.version)
            .field("headers", &self.headers.len())
            .finish()
    }
}

/// What the in-memory transport did with a request.
#[derive(Debug)]
#[non_exhaustive]
pub struct MemoryResponse {
    /// Whether a response was written (`false` for "not answered").
    pub answered: bool,
    /// Why the request was refused at step 1, if it was.
    pub refused: Option<RefusalCause>,
    /// The status written.
    pub status: Option<Status>,
    /// The header fields written.
    pub headers: HeaderList,
    /// The body, as the chunks the driver was handed.
    pub body: Vec<Bytes>,
    /// What the driver reported for the delivery.
    pub outcome: SendOutcome,
    /// The client's end of an upgraded connection.
    pub upgraded: Option<MemoryPeer>,
}

impl MemoryResponse {
    fn unanswered(refused: Option<RefusalCause>) -> MemoryResponse {
        MemoryResponse {
            answered: false,
            refused,
            status: None,
            headers: HeaderList::new(),
            body: Vec::new(),
            // No response exists, so nothing was sent and nothing failed.
            outcome: SendOutcome::Abandoned,
            upgraded: None,
        }
    }

    /// The body's bytes, joined (a copy, for assertions).
    pub fn body_bytes(&self) -> Vec<u8> {
        self.body.concat()
    }
}

/// The in-memory transport: one simulated connection.
pub struct MemoryTransport {
    conn: ConnectionInfo,
    proxies: TrustedProxies,
    limits: ConnectionLimits,
    shutdown: Cell<Option<Instant>>,
    links: RefCell<Vec<SignalLink>>,
}

impl Default for MemoryTransport {
    fn default() -> MemoryTransport {
        MemoryTransport::new()
    }
}

impl MemoryTransport {
    /// A clear-text connection from 127.0.0.1, with default limits and no
    /// trusted proxy.
    pub fn new() -> MemoryTransport {
        let peer = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 40_000);
        let local = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 8080);
        MemoryTransport {
            conn: ConnectionInfo::new(1, peer, local, Scheme::Http),
            proxies: TrustedProxies::none(),
            limits: ConnectionLimits::default(),
            shutdown: Cell::new(None),
            links: RefCell::new(Vec::new()),
        }
    }

    /// The socket's peer.
    pub fn with_peer(mut self, peer: SocketAddr) -> MemoryTransport {
        self.conn.peer = peer;
        self
    }

    /// The connection's scheme.
    pub fn with_scheme(mut self, scheme: Scheme) -> MemoryTransport {
        self.conn.scheme = scheme;
        self
    }

    /// `server.trusted_proxies`.
    pub fn with_proxies(mut self, proxies: TrustedProxies) -> MemoryTransport {
        self.proxies = proxies;
        self
    }

    /// The connection's limits, once checked.
    pub fn with_limits(mut self, limits: ConnectionLimits) -> Result<MemoryTransport, LimitsError> {
        limits.validate()?;
        self.limits = limits;
        Ok(self)
    }

    /// The connection.
    pub fn connection(&self) -> &ConnectionInfo {
        &self.conn
    }

    /// Begins shutdown: every live exchange, and every later one, is told the
    /// grace period ends at `deadline`.
    pub fn shutdown(&self, deadline: Instant) {
        if self.shutdown.get().is_none_or(|d| deadline < d) {
            self.shutdown.set(Some(deadline));
        }
        for link in self.links.borrow().iter() {
            link.shutdown(deadline);
        }
    }

    /// The client goes away: every live exchange, refusals included, is
    /// closed.
    pub fn disconnect(&self) {
        for link in self.links.borrow().iter() {
            link.close();
        }
    }

    /// Answers a refusal through the handler, as an exchange of its own:
    /// `signals` are the exchange's, linked for disconnect and shutdown like
    /// any other; a refusal whose method was read as `HEAD` gets its head
    /// and no body; and an upgrade acceptance is rejected, because a refused
    /// request has no offer.
    async fn refuse<H: Handler>(
        &self,
        handler: &H,
        refusal: Refusal<'_>,
        signals: Signals,
    ) -> MemoryResponse {
        let cause = refusal.cause;
        let suppress_body = refusal.method.map(Method::parse) == Some(Method::Head);
        match handler.refuse(refusal).await {
            None => MemoryResponse::unanswered(Some(cause)),
            Some(response) => {
                let mut out = self
                    .write(response, suppress_body, signals, None, None)
                    .await;
                out.refused = Some(cause);
                out
            }
        }
    }

    /// Runs one exchange: step 1, the handler, then the response, head first.
    pub async fn exchange<H: Handler>(
        &self,
        handler: &H,
        request: MemoryRequest,
    ) -> MemoryResponse {
        let version = request.version;
        // The exchange's events exist from its first byte, so that a refusal
        // learns of a disconnect or shutdown like a served request.
        let (signals, events) = Signals::new();
        if let Some(deadline) = self.shutdown.get() {
            signals.shutdown(deadline);
        }
        {
            let mut links = self.links.borrow_mut();
            links.retain(SignalLink::is_live);
            links.push(signals.link());
        }
        let refusal = |cause| Refusal::new(cause, &self.conn, Some(version), signals.events());
        // The request line or pseudo-header fields (`:method`, `:path` with
        // its query, `:authority`), and every header field.
        let head_len = request.method.len()
            + request.target.len()
            + request.authority.as_ref().map_or(0, String::len)
            + request
                .headers
                .iter()
                .map(|(n, v)| n.len() + v.len())
                .sum::<usize>();
        // A head over the limit was not read to its end: nothing of it is
        // offered.
        if head_len > self.limits.head_bytes as usize {
            let r = refusal(RefusalCause::HeadTooLarge);
            return self.refuse(handler, r, signals).await;
        }
        // From here on the request line has been read.
        let line = |cause| refusal(cause).with_request(&request.method, &request.target);
        if request.headers.len() > self.limits.headers as usize {
            let r = line(RefusalCause::TooManyHeaders);
            return self.refuse(handler, r, signals).await;
        }
        let mut fields = Vec::with_capacity(request.headers.len());
        for (name, value) in &request.headers {
            match HeaderField::new(name, value) {
                Ok(f) => fields.push(f),
                Err(_) => {
                    let r = line(RefusalCause::Malformed);
                    return self.refuse(handler, r, signals).await;
                }
            }
        }
        let headers = Headers::from_fields(&fields);
        let read = |cause| line(cause).with_headers(headers);
        let method = Method::parse(&request.method);
        // A tunnel is refused as unsupported before the head is built
        // (obligation 1). `RequestHead::new` would refuse it too, but as
        // malformed (`HeadError::Upgrade`), the safety net.
        if method == Method::Connect && request.upgrade.is_none() {
            let r = read(RefusalCause::Unsupported);
            return self.refuse(handler, r, signals).await;
        }
        // RFC 9112 §3.2: an HTTP/1.1 request without `Host` is malformed,
        // even when an absolute-form target names the authority.
        if version == Version::Http11 && headers.get("host").is_none() {
            let r = read(RefusalCause::Malformed);
            return self.refuse(handler, r, signals).await;
        }
        let host = headers
            .get("host")
            .and_then(|h| std::str::from_utf8(h).ok());
        let Some(authority) = request.authority.as_deref().or(host) else {
            let r = read(RefusalCause::Malformed);
            return self.refuse(handler, r, signals).await;
        };
        let (path, query) = match request.target.split_once('?') {
            Some((p, q)) => (p, Some(q)),
            None => (request.target.as_str(), None),
        };
        let parts = HeadParts {
            method: &request.method,
            path,
            query,
            version,
            authority,
            headers,
            upgrade: request.upgrade,
        };
        let head = match RequestHead::new(parts, &self.conn, &self.proxies) {
            Ok(head) => head,
            Err(e) => {
                let r = read(RefusalCause::Malformed).with_error(e);
                return self.refuse(handler, r, signals).await;
            }
        };
        let body = match request.body {
            MemoryBody::Empty => Body::empty(),
            MemoryBody::Full(b) => Body::full(b),
            MemoryBody::Source(declared, s) => Body::from_source(declared, s),
        };
        let (upgrade, offer) = match request.upgrade.map(Upgrade::offer) {
            Some((upgrade, offer)) => (Some(upgrade), Some(offer)),
            None => (None, None),
        };
        let req = match Request::new(head, body, events, upgrade) {
            Ok(req) => req,
            Err(e) => {
                let r = read(RefusalCause::Malformed).with_error(e);
                return self.refuse(handler, r, signals).await;
            }
        };
        let suppress_body = method == Method::Head;
        match handler.serve(req).await {
            None => MemoryResponse::unanswered(None),
            Some(response) => {
                self.write(
                    response,
                    suppress_body,
                    signals,
                    offer.as_ref(),
                    Some(version),
                )
                .await
            }
        }
    }

    /// Writes a response: refuses an upgrade acceptance that does not answer
    /// `offer`, then writes the head, then the body. `version` is the
    /// exchange's protocol (`None` for a refusal, which never upgrades): an
    /// accepted upgrade is written as 101 in HTTP/1.1 and as 200 in HTTP/2
    /// and HTTP/3 (RFC 8441 §5, RFC 9220 §3; obligation 8).
    async fn write(
        &self,
        response: Response,
        suppress_body: bool,
        signals: Signals,
        offer: Option<&UpgradeOffer>,
        version: Option<Version>,
    ) -> MemoryResponse {
        let watch = signals.events();
        let (head, body, notice) = response.into_parts();
        // Before anything is written, and before the `HEAD` shortcut: an
        // acceptance that answers no offer of this exchange (none was made,
        // it is another exchange's, or this is a refusal) is never written.
        // Dropping it resolves the handler's `PendingUpgrade` as not
        // completed.
        if let ResponseBody::Upgrade(accepted) = &body
            && !offer.is_some_and(|o| o.answers(accepted))
        {
            drop(body);
            let cause = SendFailure::Rejected;
            notice.fail(false, 0, cause);
            return MemoryResponse {
                outcome: SendOutcome::Failed {
                    head_sent: false,
                    body_bytes: 0,
                    cause,
                },
                ..MemoryResponse::unanswered(None)
            };
        }
        let mut out = MemoryResponse {
            answered: true,
            refused: None,
            status: Some(written_status(head.status(), &body, version)),
            headers: head.headers().clone(),
            body: Vec::new(),
            outcome: SendOutcome::Complete { body_bytes: 0 },
            upgraded: None,
        };
        if watch.is_closed() {
            let outcome = SendFailure::PeerGone;
            out.outcome = SendOutcome::Failed {
                head_sent: false,
                body_bytes: 0,
                cause: outcome,
            };
            notice.fail(false, 0, outcome);
            return out;
        }
        if suppress_body {
            notice.complete(0);
            return out;
        }
        let mut sent = 0u64;
        let failure = match body {
            ResponseBody::Empty => None,
            ResponseBody::Full(b) => {
                sent = b.len() as u64;
                out.body.push(b);
                None
            }
            ResponseBody::Vectored(v) => {
                sent = v.len();
                out.body.extend(v.into_slices());
                None
            }
            ResponseBody::File(range) => match read_range(range) {
                Ok(b) => {
                    sent = b.len() as u64;
                    out.body.push(b);
                    None
                }
                Err(_) => Some(SendFailure::Body),
            },
            // The client's going away is waited on beside the producer, so a
            // stream waiting for its next item is dropped (cancelling its
            // producer) as soon as the exchange closes, not after the item.
            ResponseBody::Stream(mut stream) => loop {
                let next = std::future::poll_fn(|cx| {
                    if watch.poll_closed(cx).is_ready() {
                        return Poll::Ready(None);
                    }
                    stream.poll_chunk(cx).map(Some)
                })
                .await;
                match next {
                    None => break Some(SendFailure::PeerGone),
                    Some(Some(Ok(chunk))) => {
                        sent += chunk.len() as u64;
                        out.body.push(chunk);
                    }
                    Some(Some(Err(_))) => break Some(SendFailure::Body),
                    Some(None) => break None,
                }
            },
            ResponseBody::Upgrade(accepted) => {
                let (io, peer) = duplex(self.limits.send_buffer as usize, signals);
                accepted.complete(Upgraded::new(io));
                out.upgraded = Some(peer);
                notice.complete(0);
                return out;
            }
        };
        match failure {
            None => {
                out.outcome = SendOutcome::Complete { body_bytes: sent };
                notice.complete(sent);
            }
            Some(cause) => {
                out.outcome = SendOutcome::Failed {
                    head_sent: true,
                    body_bytes: sent,
                    cause,
                };
                notice.fail(true, sent, cause);
            }
        }
        out
    }
}

impl fmt::Debug for MemoryTransport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryTransport")
            .field("conn", &self.conn)
            .field("proxies", &self.proxies)
            .field("limits", &self.limits)
            .field("shutdown", &self.shutdown.get())
            .finish()
    }
}

/// Reads a file range through a buffer of its own: one copy, as a driver
/// under TLS would make.
fn read_range(range: super::FileRange) -> io::Result<Bytes> {
    let (mut file, offset, len) = range.into_parts();
    let len = usize::try_from(len).map_err(|_| io::Error::from(io::ErrorKind::OutOfMemory))?;
    file.seek(SeekFrom::Start(offset))?;
    let mut buf = vec![0; len];
    file.read_exact(&mut buf)?;
    Ok(Bytes::from(buf))
}

#[derive(Default)]
struct Pipe {
    chunks: VecDeque<Bytes>,
    queued: usize,
    closed: bool,
    reader: Option<Waker>,
    writer: Option<Waker>,
}

impl Pipe {
    fn wake_reader(&mut self) {
        if let Some(w) = self.reader.take() {
            w.wake();
        }
    }

    fn wake_writer(&mut self) {
        if let Some(w) = self.writer.take() {
            w.wake();
        }
    }

    fn close(&mut self) {
        self.closed = true;
        self.wake_reader();
        self.wake_writer();
    }
}

type Shared = Rc<RefCell<Pipe>>;

fn duplex(capacity: usize, signals: Signals) -> (MemoryIo, MemoryPeer) {
    let to_handler: Shared = Rc::default();
    let to_client: Shared = Rc::default();
    let io = MemoryIo {
        inbound: to_handler.clone(),
        outbound: to_client.clone(),
        capacity,
    };
    let peer = MemoryPeer {
        inbound: to_client,
        outbound: to_handler,
        _signals: signals,
    };
    (io, peer)
}

/// The handler's end of an in-memory upgraded connection.
struct MemoryIo {
    inbound: Shared,
    outbound: Shared,
    capacity: usize,
}

impl UpgradedIo for MemoryIo {
    fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        let mut p = self.inbound.borrow_mut();
        if let Some(chunk) = p.chunks.pop_front() {
            return Poll::Ready(Some(Ok(chunk)));
        }
        if p.closed {
            return Poll::Ready(None);
        }
        p.reader = Some(cx.waker().clone());
        Poll::Pending
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        let mut p = self.outbound.borrow_mut();
        if p.closed {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        if p.queued < self.capacity {
            return Poll::Ready(Ok(()));
        }
        p.writer = Some(cx.waker().clone());
        Poll::Pending
    }

    fn send(&mut self, chunk: Bytes) -> io::Result<()> {
        let mut p = self.outbound.borrow_mut();
        if p.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        p.queued += chunk.len();
        p.chunks.push_back(chunk);
        p.wake_reader();
        Ok(())
    }

    fn poll_flush(&mut self, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        Poll::Ready(Ok(()))
    }

    fn poll_close(&mut self, _cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.outbound.borrow_mut().close();
        Poll::Ready(Ok(()))
    }
}

/// The client's end of an in-memory upgraded connection. Dropping it closes
/// the connection both ways and closes the exchange's events.
pub struct MemoryPeer {
    inbound: Shared,
    outbound: Shared,
    _signals: Signals,
}

impl MemoryPeer {
    /// Sends a chunk to the handler.
    pub fn send(&self, chunk: impl Into<Bytes>) {
        let mut p = self.outbound.borrow_mut();
        p.chunks.push_back(chunk.into());
        p.wake_reader();
    }

    /// Ends the client's sending side.
    pub fn finish(&self) {
        self.outbound.borrow_mut().close();
    }

    /// The next chunk the handler sent, if one is waiting.
    pub fn try_recv(&self) -> Option<Bytes> {
        let mut p = self.inbound.borrow_mut();
        let chunk = p.chunks.pop_front()?;
        p.queued -= chunk.len();
        p.wake_writer();
        Some(chunk)
    }

    /// Whether the handler has ended its sending side.
    pub fn handler_finished(&self) -> bool {
        let p = self.inbound.borrow();
        p.closed && p.chunks.is_empty()
    }
}

impl Drop for MemoryPeer {
    fn drop(&mut self) {
        self.inbound.borrow_mut().close();
        self.outbound.borrow_mut().close();
    }
}

impl fmt::Debug for MemoryPeer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MemoryPeer")
            .field("handler_finished", &self.handler_finished())
            .finish()
    }
}

/// The status a driver puts on the wire: the head's, except that an accepted
/// upgrade over HTTP/2 or HTTP/3 (extended `CONNECT`) is answered with 200,
/// since those protocols have no 101 (obligation 8).
fn written_status(status: Status, body: &ResponseBody, version: Option<Version>) -> Status {
    match (body, version) {
        (ResponseBody::Upgrade(_), Some(Version::Http2 | Version::Http3)) => Status::OK,
        _ => status,
    }
}
