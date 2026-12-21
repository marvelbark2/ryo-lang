//! Upgrades: a request that offers another protocol, the handler's late
//! acceptance, and the upgraded connection as a two-way byte stream.
//!
//! In HTTP/1.1 an upgrade is a `GET` with `Connection: upgrade` and
//! `Upgrade: websocket`, accepted with 101. In HTTP/2 (RFC 8441) and HTTP/3
//! (RFC 9220) it is an extended `CONNECT` with `:protocol`, accepted with
//! 200, and the "connection" is one stream. The handler sees none of that:
//! it receives an [`Upgrade`] when one is offered, may answer anything else
//! instead (§16.4(2): an error, or 204), and accepting gives it an
//! [`Upgraded`] stream of bytes once the driver has written the acceptance.
//!
//! An offer is made in two halves by [`Upgrade::offer`]: the [`Upgrade`] goes
//! to the handler in the [`Request`](super::Request), and the driver keeps
//! the [`UpgradeOffer`]. The driver writes an acceptance only if its offer
//! [answers](UpgradeOffer::answers) it, so a handler cannot upgrade a request
//! that did not ask, nor one exchange with another exchange's offer, nor a
//! refused request: there is no offer to answer.

use std::fmt;
use std::future::Future;
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};

use bytes::Bytes;

use super::fields::HeaderList;
use super::oneshot;
use super::response::Response;

/// A protocol a request can be upgraded to. More may be added (§33), so a
/// `match` keeps a wildcard arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum UpgradeProtocol {
    /// WebSocket (RFC 6455, RFC 8441, RFC 9220), for `ws` routes (§16.4).
    WebSocket,
}

impl UpgradeProtocol {
    /// The protocol's token, as in `Upgrade:` and `:protocol`.
    pub const fn as_str(self) -> &'static str {
        match self {
            UpgradeProtocol::WebSocket => "websocket",
        }
    }
}

/// An offered upgrade, present in a [`Request`](super::Request) exactly when
/// its head offers one. A driver offers only a well-formed upgrade request of
/// a protocol it can complete; the protocol's own checks (for WebSocket, the
/// version and key of RFC 6455 §4.2.1) are the driver's.
#[derive(Debug)]
pub struct Upgrade {
    protocol: UpgradeProtocol,
    token: Rc<()>,
}

impl Upgrade {
    /// An offer, made by the driver for one exchange: the `Upgrade` for the
    /// handler's [`Request`](super::Request), and the [`UpgradeOffer`] the
    /// driver keeps to recognise the acceptance. One small allocation, for
    /// upgrade requests only.
    pub fn offer(protocol: UpgradeProtocol) -> (Upgrade, UpgradeOffer) {
        let token = Rc::new(());
        (
            Upgrade {
                protocol,
                token: token.clone(),
            },
            UpgradeOffer { protocol, token },
        )
    }

    /// The offered protocol.
    pub fn protocol(&self) -> UpgradeProtocol {
        self.protocol
    }

    /// Accepts the upgrade: a response to return from the handler, and a
    /// future of the upgraded stream. `headers` are the application's (for
    /// instance `x-ryo-request-id`, §13.4); the driver adds the protocol's
    /// own (`connection`, `upgrade`, `sec-websocket-accept`) and writes 101,
    /// or 200 in HTTP/2 and HTTP/3.
    pub fn accept(self, headers: HeaderList) -> (Response, PendingUpgrade) {
        let (tx, rx) = oneshot::channel();
        let accepted = UpgradeAccepted {
            protocol: self.protocol,
            token: self.token,
            tx: Some(tx),
        };
        (
            Response::accepted_upgrade(headers, accepted),
            PendingUpgrade { rx },
        )
    }
}

/// The driver's half of an offered upgrade (see [`Upgrade::offer`]).
pub struct UpgradeOffer {
    protocol: UpgradeProtocol,
    token: Rc<()>,
}

impl UpgradeOffer {
    /// The offered protocol.
    pub fn protocol(&self) -> UpgradeProtocol {
        self.protocol
    }

    /// Whether `accepted` is the acceptance of this offer. A driver writes an
    /// [`ResponseBody::Upgrade`](super::ResponseBody::Upgrade) only when the
    /// exchange's own offer answers it; any other (no offer, another
    /// exchange's, one returned from [`Handler::refuse`](super::Handler::refuse))
    /// is refused without writing anything ([`SendFailure::Rejected`](super::SendFailure::Rejected)).
    pub fn answers(&self, accepted: &UpgradeAccepted) -> bool {
        Rc::ptr_eq(&self.token, &accepted.token)
    }
}

impl fmt::Debug for UpgradeOffer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpgradeOffer")
            .field("protocol", &self.protocol)
            .finish()
    }
}

/// Why an accepted upgrade did not produce a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum UpgradeError {
    /// The acceptance head was not written: the client went away, the server
    /// is shutting down, or the driver refused an acceptance that answered no
    /// offer of its exchange.
    NotCompleted,
}

impl fmt::Display for UpgradeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("the upgrade was not completed")
    }
}

impl std::error::Error for UpgradeError {}

/// The driver's side of an accepted upgrade, inside
/// [`ResponseBody::Upgrade`](super::ResponseBody::Upgrade). The driver checks
/// it against its own offer ([`UpgradeOffer::answers`]); after writing the
/// acceptance head it calls [`UpgradeAccepted::complete`]. Dropping it
/// reports [`UpgradeError::NotCompleted`].
pub struct UpgradeAccepted {
    protocol: UpgradeProtocol,
    token: Rc<()>,
    tx: Option<oneshot::Sender<Result<Upgraded, UpgradeError>>>,
}

impl UpgradeAccepted {
    /// The protocol accepted.
    pub fn protocol(&self) -> UpgradeProtocol {
        self.protocol
    }

    /// Hands the upgraded stream to the handler.
    pub fn complete(mut self, io: Upgraded) {
        if let Some(tx) = self.tx.take() {
            tx.send(Ok(io));
        }
    }
}

impl Drop for UpgradeAccepted {
    fn drop(&mut self) {
        if let Some(tx) = self.tx.take() {
            tx.send(Err(UpgradeError::NotCompleted));
        }
    }
}

impl fmt::Debug for UpgradeAccepted {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UpgradeAccepted")
            .field("protocol", &self.protocol)
            .finish()
    }
}

/// The future of [`Upgrade::accept`]: the stream, once the driver has written
/// the acceptance.
#[must_use = "futures do nothing unless polled"]
pub struct PendingUpgrade {
    rx: oneshot::Receiver<Result<Upgraded, UpgradeError>>,
}

impl Future for PendingUpgrade {
    type Output = Result<Upgraded, UpgradeError>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.rx
            .poll_recv(cx)
            .map(|r| r.unwrap_or(Err(UpgradeError::NotCompleted)))
    }
}

impl fmt::Debug for PendingUpgrade {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("PendingUpgrade")
    }
}

/// The driver's side of an upgraded connection: chunks in, chunks out.
///
/// Chunks rather than a caller's buffer, so that HTTP/2 and HTTP/3 DATA
/// frames pass through without a copy and the frame parser of T-HT-06 can
/// keep a large message's payload as the slices that carried it.
pub trait UpgradedIo {
    /// The next chunk from the client; `None` when it has finished sending.
    fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>>;
    /// `Ready(Ok)` while fewer than `ConnectionLimits::send_buffer` bytes are
    /// queued and not yet taken by the client. One chunk may take the queue
    /// past that limit; no further chunk is accepted until it falls back
    /// below, so the queue never exceeds the limit by more than one chunk.
    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    /// Queues a chunk; called only after `poll_ready` gave `Ready(Ok)`.
    fn send(&mut self, chunk: Bytes) -> io::Result<()>;
    /// Writes everything queued.
    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
    /// Flushes, then ends the sending side.
    fn poll_close(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>>;
}

/// An upgraded connection: a two-way stream of bytes. Frames, pings and close
/// codes (§16.4, §16.5) are layered on it by T-HT-06.
pub struct Upgraded {
    io: Box<dyn UpgradedIo>,
}

impl Upgraded {
    /// Wraps the driver's stream.
    pub fn new(io: impl UpgradedIo + 'static) -> Upgraded {
        Upgraded { io: Box::new(io) }
    }

    /// See [`UpgradedIo::poll_recv`].
    pub fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        self.io.poll_recv(cx)
    }

    /// See [`UpgradedIo::poll_ready`].
    pub fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.io.poll_ready(cx)
    }

    /// See [`UpgradedIo::send`].
    pub fn start_send(&mut self, chunk: Bytes) -> io::Result<()> {
        self.io.send(chunk)
    }

    /// See [`UpgradedIo::poll_flush`].
    pub fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.io.poll_flush(cx)
    }

    /// See [`UpgradedIo::poll_close`].
    pub fn poll_close(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        self.io.poll_close(cx)
    }

    /// Receives the next chunk.
    pub async fn recv(&mut self) -> Option<io::Result<Bytes>> {
        std::future::poll_fn(|cx| self.io.poll_recv(cx)).await
    }

    /// Waits for room, queues `chunk` and flushes.
    pub async fn send(&mut self, chunk: Bytes) -> io::Result<()> {
        std::future::poll_fn(|cx| self.io.poll_ready(cx)).await?;
        self.io.send(chunk)?;
        std::future::poll_fn(|cx| self.io.poll_flush(cx)).await
    }

    /// Flushes and ends the sending side.
    pub async fn close(&mut self) -> io::Result<()> {
        std::future::poll_fn(|cx| self.io.poll_close(cx)).await
    }
}

impl fmt::Debug for Upgraded {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Upgraded")
    }
}
