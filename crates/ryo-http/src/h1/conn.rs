//! One HTTP/1.1 connection: requests one after another, each through the
//! phases idle, head, exchange, response and (when the body was left
//! unread) drain, with the limits of [`ConnectionLimits`] applied in each.
//!
//! [`ConnectionLimits`]: crate::api::ConnectionLimits

use std::future::{Future, poll_fn};
use std::io;
use std::pin::Pin;
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Instant;

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite};

use super::body::{BodyState, Chunked, Source};
use super::io::{INITIAL_BUFFER, Interim, Party, Shared, Wire, with_wire};
use super::message::{self, Framing as BodyFraming, WebSocket};
use super::parse::{self, ParseError, Scan};
use super::upgrade::Stream;
use super::write::{self, Framing, Out, Plan};
use crate::api::{
    Body, ConnectionInfo, Events, Handler, HeadError, HeadParts, Headers, Method, PackedField,
    Refusal, RefusalCause, Request, RequestHead, Response, ResponseBody, SendFailure, Status,
    Upgrade, UpgradeOffer, UpgradeProtocol, Upgraded, Version,
};
use crate::limits::{ConnectionConfig, ConnectionEnd, LINGER, Pump, Timer};
use crate::shutdown::{Handle, Lifecycle};

/// How much the connection reads ahead, beyond what a body reader takes,
/// while a served exchange is in progress, to see the client leave. The
/// bytes read are the body's or the next request's and must be kept, so
/// past this much unread input the client's leaving is seen only once the
/// body is read or a write fails (obligation 6 of `h1`). During a refusal
/// nothing read is kept, and this is only the size of each read.
const WATCH: usize = INITIAL_BUFFER;

/// Most bytes the watch reads and discards in one poll while a refusal
/// runs; then it yields, so that a client sending fast stops neither the
/// refusal nor the worker's other connections. It still slows them.
/// Measured on loopback (macOS, Apple M2; T-HT-03) on a worker made of
/// tokio's current-thread runtime and a `LocalSet`, one connection flooding
/// a suspended refusal raised the median latency of `GET /hello` on another
/// connection of the worker from about 25 µs to about 1 ms in a release
/// build (flooding at about 4 GB/s), and from about 50 µs to about 1.3 ms
/// in a debug build (at about 3.4 GB/s); with 8 KiB here, the release
/// figure was about 0.2 ms. The cost grows with this budget because the
/// refusal wakes itself, and a `LocalSet` polls up to 61 tasks before the
/// runtime looks for new input. Tuning is T-PF-03's.
const DISCARD_PER_POLL: usize = 64 * 1024;

/// The index of field offsets is kept between requests up to this many
/// entries; a larger one is released.
const INDEX_KEPT: usize = 32;

/// Why writing or pulling a response stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Fail {
    PeerGone,
    Timeout,
    /// The grace period is over: nothing more is written.
    Grace,
}

impl Fail {
    fn cause(self) -> SendFailure {
        match self {
            Fail::PeerGone => SendFailure::PeerGone,
            Fail::Timeout => SendFailure::Timeout,
            Fail::Grace => SendFailure::Shutdown,
        }
    }

    fn end(self) -> ConnectionEnd {
        match self {
            Fail::PeerGone => ConnectionEnd::PeerGone,
            Fail::Timeout => ConnectionEnd::SendTimeout,
            Fail::Grace => ConnectionEnd::GraceExpired,
        }
    }
}

/// How a response went.
enum Respond {
    /// Written; the connection persists unless `close`.
    Done { close: bool },
    /// The acceptance head was written and the stream handed over.
    Upgraded,
    /// Nothing was written (an upgrade that answers no offer, or a head
    /// that failed the output check); the connection closes.
    Rejected,
    /// The body failed part way; the connection closes without ending the
    /// response.
    Aborted,
    /// The connection ends.
    End(ConnectionEnd),
}

/// What the exchange knows when it writes the response.
struct Ctx<'o> {
    version: Option<Version>,
    /// The method was read as `HEAD`.
    suppress: bool,
    /// The connection closes after this response whatever happens.
    close: bool,
    /// An HTTP/1.0 client asked for keep-alive.
    keep_alive: bool,
    offer: Option<&'o UpgradeOffer>,
    key: Option<&'o [u8]>,
}

/// How much of a head a refusal offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Read {
    Line,
    Headers,
}

/// How reading a head ended.
enum HeadRead {
    Done(Bytes),
    TooLarge,
    BareLf(Bytes),
    Timeout,
    End(ConnectionEnd),
}

pub(crate) struct Conn<'a, IO, H> {
    wire: Shared<IO>,
    info: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    /// How shutdown reaches the connection, and where its exchanges' events
    /// come from.
    life: Lifecycle<'a>,
    /// The current phase's timer: idle, head, send, drain or linger.
    timer: Timer,
    index: Vec<PackedField>,
    /// The client closed its side or the socket failed.
    peer_gone: bool,
    /// A refusal is in progress. The connection closes after it, and what
    /// the client sends after the refused head is never read as a request,
    /// so the watch discards what it reads rather than keeping it: the end
    /// of the client's stream is then reached however much it sent first.
    refusing: bool,
}

impl<'a, IO, H> Conn<'a, IO, H>
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    pub(crate) fn new(
        io: IO,
        prefix: &[u8],
        info: &'a ConnectionInfo,
        config: &'a ConnectionConfig,
        handler: &'a H,
        life: Lifecycle<'a>,
    ) -> Conn<'a, IO, H> {
        Conn {
            wire: Wire::new(io, prefix),
            info,
            config,
            handler,
            life,
            timer: Timer::new(),
            index: Vec::new(),
            peer_gone: false,
            refusing: false,
        }
    }

    pub(crate) async fn run(mut self) -> ConnectionEnd {
        let end = self.serve_all().await;
        // A body or stream kept past the connection's end reads and writes
        // nothing more.
        with_wire(&self.wire, |w| {
            w.error.get_or_insert(io::ErrorKind::NotConnected);
            w.wake_other(Party::Conn);
        });
        end
    }

    async fn serve_all(&mut self) -> ConnectionEnd {
        loop {
            // On a drain, a request that has already arrived when stopping
            // begins is still served, with `connection: close`; `idle` looks
            // for one. Without a drain the connection closes here.
            if self.life.is_stopping() && self.life.guard().is_none() {
                self.goodbye().await;
                return ConnectionEnd::Shutdown;
            }
            let buffered = with_wire(&self.wire, |w| !w.rbuf.is_empty());
            if !buffered && let Some(end) = self.idle().await {
                if !matches!(end, ConnectionEnd::Io(_)) {
                    self.goodbye().await;
                }
                return end;
            }
            let head = match self.read_head().await {
                Ok(head) => head,
                Err(end) => return end,
            };
            if let Some(end) = self.exchange(head).await {
                return end;
            }
        }
    }

    /// Reads ahead while an exchange is in progress, to see the client go
    /// away; closes the exchange when it does. A served exchange keeps what
    /// is read, up to [`WATCH`] bytes; a refusal discards it, as much as the
    /// client sends, [`DISCARD_PER_POLL`] bytes at a time.
    fn poll_watch(&mut self, cx: &mut Context<'_>, events: &Handle) {
        if self.peer_gone {
            return;
        }
        let refusing = self.refusing;
        let cap = if refusing { usize::MAX } else { WATCH };
        let mut discarded = 0usize;
        loop {
            let read = with_wire(&self.wire, |w| {
                if refusing {
                    // Nothing buffered is borrowed: the refusal's request
                    // line and head were taken out as bytes of their own.
                    w.discard_all();
                }
                w.poll_fill(Party::Conn, cx, WATCH, cap)
            });
            match read {
                Poll::Ready(Ok(0)) | Poll::Ready(Err(_)) => {
                    self.peer_gone = true;
                    events.close();
                    return;
                }
                Poll::Ready(Ok(n)) if refusing => {
                    discarded += n;
                    if discarded >= DISCARD_PER_POLL {
                        // More may be waiting: poll again after the others.
                        cx.waker().wake_by_ref();
                        return;
                    }
                }
                Poll::Ready(Ok(_)) => {}
                Poll::Pending => return,
            }
        }
    }

    /// What every phase of an exchange watches: shutdown (passed on to the
    /// exchange), the end of the grace period, and the client leaving.
    fn poll_guard(&mut self, cx: &mut Context<'_>, events: &Handle) -> Option<Fail> {
        if let Some(deadline) = self.life.poll_stopping(cx) {
            events.shutdown(deadline);
        }
        if self.life.poll_over(cx).is_ready() {
            return Some(Fail::Grace);
        }
        self.poll_watch(cx, events);
        None
    }

    /// Whether what follows an exchange (discarding its body, lingering) is
    /// cut short because a drain's grace period is over.
    fn poll_cut(&mut self, cx: &mut Context<'_>) -> bool {
        self.life.unwinds() && {
            self.life.poll_stopping(cx);
            self.life.poll_over(cx).is_ready()
        }
    }

    /// Waits for the next request's first bytes, holding no read buffer.
    /// Stopping ends the wait, once a last look at the socket has found no
    /// request that had already arrived.
    async fn idle(&mut self) -> Option<ConnectionEnd> {
        with_wire(&self.wire, Wire::release_if_empty);
        self.timer
            .arm(Instant::now() + self.config.limits().idle_timeout);
        let first = poll_fn(|cx| {
            if self.life.poll_stopping(cx).is_some() {
                return Poll::Ready(None);
            }
            if self.timer.poll_expired(cx).is_ready() {
                return Poll::Ready(Some(Err(ConnectionEnd::IdleTimeout)));
            }
            first_bytes(&self.wire, cx).map(Some)
        })
        .await;
        self.timer.disarm();
        let first = match first {
            Some(first) => first,
            None => {
                let late = self.life.last_look(|cx| first_bytes(&self.wire, cx));
                late.await.unwrap_or(Err(ConnectionEnd::Shutdown))
            }
        };
        first.err()
    }

    /// Reads a head to its empty line, within `head_bytes` and
    /// `head_timeout`. A head that fails either, or has a bare line feed, is
    /// refused here and the connection ends.
    async fn read_head(&mut self) -> Result<Bytes, ConnectionEnd> {
        let limits = self.config.limits();
        let max = limits.head_bytes as usize;
        self.timer.arm(Instant::now() + limits.head_timeout);
        let mut from = 0usize;
        let read = poll_fn(|cx| {
            self.life.poll_stopping(cx);
            if self.life.poll_over(cx).is_ready() {
                return Poll::Ready(HeadRead::End(ConnectionEnd::GraceExpired));
            }
            loop {
                if let Some(read) = with_wire(&self.wire, |w| head_step(w, &mut from, max)) {
                    return Poll::Ready(read);
                }
                let want = (max + 1).saturating_sub(from).max(1);
                match with_wire(&self.wire, |w| w.poll_fill(Party::Conn, cx, want, max + 1)) {
                    Poll::Ready(Ok(0)) => return Poll::Ready(HeadRead::End(ConnectionEnd::Closed)),
                    Poll::Ready(Ok(_)) => {}
                    Poll::Ready(Err(e)) => {
                        return Poll::Ready(HeadRead::End(ConnectionEnd::Io(e.kind())));
                    }
                    Poll::Pending if self.timer.poll_expired(cx).is_ready() => {
                        return Poll::Ready(HeadRead::Timeout);
                    }
                    Poll::Pending => return Poll::Pending,
                }
            }
        })
        .await;
        self.timer.disarm();
        match read {
            HeadRead::Done(head) => Ok(head),
            HeadRead::TooLarge => Err(self.refuse_unread(RefusalCause::HeadTooLarge).await),
            HeadRead::Timeout => Err(self.refuse_unread(RefusalCause::HeadTimeout).await),
            HeadRead::BareLf(bytes) => Err(self.refuse_bare_lf(bytes).await),
            HeadRead::End(end) => Err(end),
        }
    }

    /// Refuses a head that was not read to its end (too large, or too
    /// slow): its request line is offered if a whole, well-formed one
    /// arrived, so that a refused `HEAD` gets no body (obligation 4), and
    /// none of its fields. The request line is taken out of the read buffer,
    /// since the connection closes after the answer.
    async fn refuse_unread(&mut self, cause: RefusalCause) -> ConnectionEnd {
        let bytes = with_wire(&self.wire, |w| {
            let n = memchr::memmem::find(&w.rbuf, b"\r\n").map_or(0, |i| i + 2);
            w.take(n)
        });
        let line = parse::partial_line(&bytes);
        let events = self.life.open();
        let mut refusal = Refusal::new(cause, self.info, line.map(|l| l.version), events.events());
        if let Some(line) = line {
            refusal = refusal.with_request(line.method, line.target);
        }
        self.refused(refusal, events).await
    }

    /// Refuses a head with a bare line feed, offering its request line if
    /// that much is well formed.
    async fn refuse_bare_lf(&mut self, bytes: Bytes) -> ConnectionEnd {
        let line = parse::partial_line(&bytes);
        let events = self.life.open();
        let mut refusal = Refusal::new(
            RefusalCause::Malformed,
            self.info,
            line.map(|l| l.version),
            events.events(),
        );
        if let Some(line) = line {
            refusal = refusal.with_request(line.method, line.target);
        }
        self.refused(refusal, events).await
    }

    /// Runs the handler's future to its end, watching the client and
    /// shutdown; `Err` when the connection ends with it. When the grace
    /// period is over first, the drain has closed the exchange's events and
    /// the handler is still polled while it unwinds (obligation 6); without
    /// a drain it is abandoned. A response it returns by then goes to
    /// [`Conn::respond`], which reports it unwritten.
    async fn run_handler<F>(
        &mut self,
        mut fut: Pin<&mut F>,
        events: &Handle,
    ) -> Result<Option<Response>, ConnectionEnd>
    where
        F: Future<Output = Option<Response>> + ?Sized,
    {
        poll_fn(|cx| {
            let over = self.poll_guard(cx, events).is_some();
            if over && !self.life.unwinds() {
                return Poll::Ready(Err(ConnectionEnd::GraceExpired));
            }
            fut.as_mut().poll(cx).map(|answer| match answer {
                None if over => Err(ConnectionEnd::GraceExpired),
                answer => Ok(answer),
            })
        })
        .await
    }

    /// Answers a refusal through the handler, then closes the connection.
    /// From here on the watch discards what the client sends, so that its
    /// leaving reaches the refusal however much it sent (obligation 6): the
    /// discarding lasts as long as the refusal, its answer and the linger
    /// that follows, and holds no more memory than the read buffer.
    async fn refused(&mut self, refusal: Refusal<'_>, events: Handle) -> ConnectionEnd {
        self.refusing = true;
        let cause = refusal.cause;
        let version = refusal.version;
        let suppress = refusal.method.map(Method::parse) == Some(Method::Head);
        let handler = self.handler;
        let mut fut = Box::pin(handler.refuse(refusal));
        let answer = self.run_handler(fut.as_mut(), &events).await;
        drop(fut);
        let refused_end = match cause {
            RefusalCause::HeadTimeout => ConnectionEnd::HeadTimeout,
            other => ConnectionEnd::Refused(other),
        };
        let response = match answer {
            Err(end) => return end,
            Ok(None) => return refused_end,
            Ok(Some(response)) => response,
        };
        let ctx = Ctx {
            version,
            suppress,
            close: true,
            keep_alive: false,
            offer: None,
            key: None,
        };
        match self.respond(response, &events, ctx).await {
            Respond::Done { .. } => {
                drop(events);
                self.linger().await;
                refused_end
            }
            Respond::Rejected | Respond::Aborted | Respond::Upgraded => refused_end,
            Respond::End(end) => end,
        }
    }

    /// One exchange over a complete head. `None` when the connection
    /// persists.
    async fn exchange(&mut self, head: Bytes) -> Option<ConnectionEnd> {
        let mut index = std::mem::take(&mut self.index);
        let mut upgraded = None;
        let end = self.exchange_inner(&head, &mut index, &mut upgraded).await;
        if let Some(events) = upgraded {
            // An upgraded connection may last for days, and reads no other
            // request: it holds neither its head, with the block that was
            // read into, nor the index.
            drop((head, index));
            return Some(self.upgraded(events).await);
        }
        index.clear();
        if index.capacity() > INDEX_KEPT {
            index = Vec::new();
        }
        self.index = index;
        end
    }

    /// [`Conn::exchange`] while the head is needed. An exchange that was
    /// upgraded goes on: its events are left in `upgraded`.
    async fn exchange_inner(
        &mut self,
        head: &Bytes,
        index: &mut Vec<PackedField>,
        upgraded: &mut Option<Handle>,
    ) -> Option<ConnectionEnd> {
        let info = self.info;
        let config = self.config;
        let limits = config.limits();
        let events = self.life.open();
        let line = match parse::head(head, index, limits.headers) {
            Ok(line) => line,
            Err(e) => {
                let (cause, version, request) = match e {
                    ParseError::Line => (RefusalCause::Malformed, None, None),
                    ParseError::Version { method, target } => {
                        (RefusalCause::Malformed, None, Some((method, target)))
                    }
                    ParseError::Field(l) => (
                        RefusalCause::Malformed,
                        Some(l.version),
                        Some((l.method, l.target)),
                    ),
                    ParseError::TooManyFields(l) => (
                        RefusalCause::TooManyHeaders,
                        Some(l.version),
                        Some((l.method, l.target)),
                    ),
                };
                let mut refusal = Refusal::new(cause, info, version, events.events());
                if let Some((method, target)) = request {
                    refusal = refusal.with_request(method, target);
                }
                return Some(self.refused(refusal, events).await);
            }
        };
        let version = line.version;
        let refuse = |cause, read, headers, error, events: &Handle| {
            refusal(cause, info, line, read, headers, error, events.events())
        };
        let Ok(headers) = Headers::from_packed(head, index) else {
            let r = refuse(RefusalCause::Malformed, Read::Line, None, None, &events);
            return Some(self.refused(r, events).await);
        };
        let malformed = |error: Option<HeadError>| (RefusalCause::Malformed, error);
        let method = Method::parse(line.method);
        let checked = (|| {
            let framing = message::framing(headers, version).map_err(|()| malformed(None))?;
            // A tunnel is unsupported (obligation 1), before `Host` matters.
            if method == Method::Connect {
                return Err((RefusalCause::Unsupported, None));
            }
            let ws = match message::websocket(headers, version, method == Method::Get, framing) {
                WebSocket::Malformed => return Err(malformed(None)),
                WebSocket::Unsupported => return Err((RefusalCause::Unsupported, None)),
                WebSocket::NotAsked => None,
                WebSocket::Offer(key) => Some(key),
            };
            // RFC 9112 §3.2: no `Host` in HTTP/1.1 is malformed, even with an
            // absolute-form target; in HTTP/1.0 the authority must come from
            // one of the two (SFI-13).
            let host = headers.get("host");
            if version == Version::Http11 && host.is_none() {
                return Err(malformed(None));
            }
            let target = message::target(line.target);
            let host = match host {
                Some(h) => Some(std::str::from_utf8(h).map_err(|_| malformed(None))?),
                None => None,
            };
            let authority = target.authority.or(host).ok_or(malformed(None))?;
            let mut parts = HeadParts::new(
                line.method,
                target.path,
                target.query,
                version,
                authority,
                headers,
            );
            if ws.is_some() {
                parts = parts.with_upgrade(UpgradeProtocol::WebSocket);
            }
            let head =
                RequestHead::new(parts, info, config.proxies()).map_err(|e| malformed(Some(e)))?;
            Ok((head, framing, ws))
        })();
        let (request_head, framing, ws) = match checked {
            Ok(x) => x,
            Err((cause, error)) => {
                let r = refuse(cause, Read::Headers, Some(headers), error, &events);
                return Some(self.refused(r, events).await);
            }
        };
        let persists = message::persists(headers, version);
        let expects = message::expects_continue(headers, version);
        let body = self.body(framing, expects);
        let (upgrade, offer) = match ws {
            Some(_) => {
                let (u, o) = Upgrade::offer(UpgradeProtocol::WebSocket);
                (Some(u), Some(o))
            }
            None => (None, None),
        };
        let request = match Request::new(request_head, body, events.events(), upgrade) {
            Ok(r) => r,
            Err(e) => {
                let r = refuse(
                    RefusalCause::Malformed,
                    Read::Headers,
                    Some(headers),
                    Some(e),
                    &events,
                );
                return Some(self.refused(r, events).await);
            }
        };
        let handler = self.handler;
        let mut fut = Box::pin(handler.serve(request));
        let answer = self.run_handler(fut.as_mut(), &events).await;
        drop(fut);
        let response = match answer {
            Err(end) => return Some(end),
            // Not answered (§11.5(4)): nothing is written and the
            // connection closes (obligation 5).
            Ok(None) => {
                return Some(if self.peer_gone {
                    ConnectionEnd::PeerGone
                } else {
                    ConnectionEnd::Finished
                });
            }
            Ok(Some(response)) => response,
        };
        let ctx = Ctx {
            version: Some(version),
            suppress: method == Method::Head,
            close: !persists,
            keep_alive: version == Version::Http10 && persists,
            offer: offer.as_ref(),
            key: ws,
        };
        let outcome = self.respond(response, &events, ctx).await;
        // The exchange is over: a body kept past it reads nothing more.
        with_wire(&self.wire, |w| {
            w.generation += 1;
            w.interim = Interim::Off;
        });
        match outcome {
            Respond::Done { close } => {
                drop(events);
                if close {
                    self.linger().await;
                    return Some(self.closed_end());
                }
                if self.drain().await {
                    with_wire(&self.wire, |w| w.body = BodyState::None);
                    return None;
                }
                let failed = with_wire(&self.wire, |w| w.body == BodyState::Failed);
                self.linger().await;
                Some(if failed {
                    ConnectionEnd::ProtocolError
                } else {
                    self.closed_end()
                })
            }
            Respond::Upgraded => {
                *upgraded = Some(events);
                Some(ConnectionEnd::Upgraded)
            }
            Respond::Rejected | Respond::Aborted => Some(ConnectionEnd::Finished),
            Respond::End(end) => Some(end),
        }
    }

    /// Why a connection that closes after a complete exchange ended.
    fn closed_end(&self) -> ConnectionEnd {
        if self.life.is_stopping() {
            ConnectionEnd::Shutdown
        } else {
            ConnectionEnd::Finished
        }
    }

    /// The request body for the handler, with the decoder set up for it.
    fn body(&mut self, framing: BodyFraming, expects: bool) -> Body {
        let limits = self.config.limits();
        let (state, declared) = match framing {
            BodyFraming::None => return Body::empty(),
            BodyFraming::Length(n) => {
                // A body that arrived with its head is handed over whole: no
                // reader, and nothing to invite.
                let whole = with_wire(&self.wire, |w| {
                    usize::try_from(n)
                        .ok()
                        .filter(|&n| n <= w.rbuf.len())
                        .map(|n| w.take(n))
                });
                if let Some(bytes) = whole {
                    return Body::full(bytes);
                }
                (BodyState::Length(n), Some(n))
            }
            BodyFraming::Chunked => (BodyState::Chunked(Chunked::Size), None),
        };
        let generation = with_wire(&self.wire, |w| {
            w.body = state;
            w.interim = if expects {
                Interim::Wanted
            } else {
                Interim::Off
            };
            w.trailer_bytes = limits.head_bytes as usize;
            w.trailer_fields = limits.headers;
            w.generation
        });
        let source = Source::new(self.wire.clone(), generation, limits.read_timeout);
        Body::from_source(declared, source)
    }

    /// Writes a response by obligations 3, 4, 7 and 8 of the crate root.
    async fn respond(&mut self, response: Response, events: &Handle, ctx: Ctx<'_>) -> Respond {
        let limits = self.config.limits();
        let (head, body, notice) = response.into_parts();
        let (mut body, accepted) = match body {
            ResponseBody::Upgrade(a) => (ResponseBody::Empty, Some(a)),
            other => (other, None),
        };
        if let Some(a) = &accepted
            && !ctx.offer.is_some_and(|o| o.answers(a))
        {
            drop(accepted);
            notice.fail(false, 0, SendFailure::Rejected);
            return Respond::Rejected;
        }
        if self.peer_gone {
            notice.fail(false, 0, SendFailure::PeerGone);
            return Respond::End(ConnectionEnd::PeerGone);
        }
        if let Err(f) = self.finish_interim(events).await {
            notice.fail(false, 0, f.cause());
            return Respond::End(f.end());
        }
        // A client that waits for `100 Continue` and was not invited may
        // send its body or not: the connection cannot be reused. Neither can
        // it when more of the body is unread than `unread_drain`.
        let (wanted, unread) = with_wire(&self.wire, |w| {
            let wanted = w.interim == Interim::Wanted && w.body.is_pending();
            w.interim = Interim::Off;
            let unread = match w.body {
                BodyState::Length(r) => r.saturating_sub(w.rbuf.len() as u64),
                _ => 0,
            };
            (wanted, unread)
        });
        let mut close = ctx.close
            || self.life.is_stopping()
            || wanted
            || unread > u64::from(limits.unread_drain);
        if accepted.is_some() {
            let accept = message::accept_key(ctx.key.unwrap_or_default());
            let fields: [(&[u8], &[u8]); 3] = [
                (b"connection", b"upgrade"),
                (b"upgrade", b"websocket"),
                (b"sec-websocket-accept", &accept),
            ];
            return self
                .write_upgrade(head.headers(), &fields, accepted, notice, events)
                .await;
        }
        let status = head.status();
        let code = status.code();
        let framing = if status.is_informational() || code == 204 || code == 304 {
            Framing::None
        } else if code == 205 {
            Framing::Length(0)
        } else if ctx.suppress {
            body.len().map_or(Framing::None, Framing::Length)
        } else {
            match body.len() {
                Some(n) => Framing::Length(n),
                None if ctx.version == Some(Version::Http11) => Framing::Chunked,
                None => Framing::Close,
            }
        };
        close |= framing == Framing::Close;
        let plan = Plan {
            status,
            framing,
            close,
            keep_alive: ctx.keep_alive && !close,
        };
        let mut buf = Vec::with_capacity(256);
        if write::head(&mut buf, &plan, &[], head.headers()).is_err() {
            notice.fail(false, 0, SendFailure::Rejected);
            return Respond::Rejected;
        }
        drop(head);
        if ctx.suppress || plan.framing == Framing::None {
            // `HEAD`: the head alone; the body is dropped unread, before a
            // slow client can hold it (obligation 4).
            body = ResponseBody::Empty;
        }
        // A body that is all there leaves with its head. The head of one
        // that is made or read piece by piece goes first: its client sees it
        // while the first piece is awaited.
        let (first, more, pulled) = match body {
            ResponseBody::Full(bytes) => (bytes, Vec::new(), None),
            ResponseBody::Vectored(slices) => (Bytes::new(), slices.into_slices(), None),
            ResponseBody::File(_) | ResponseBody::Stream(_) => {
                (Bytes::new(), Vec::new(), Some(body))
            }
            ResponseBody::Empty | ResponseBody::Upgrade(_) => (Bytes::new(), Vec::new(), None),
        };
        let mut out = Out::new();
        out.response(buf, first, more);
        if let Err(f) = self.write_out(&mut out, events).await {
            notice.fail(out.head_sent(), out.body_sent(), f.cause());
            return Respond::End(f.end());
        }
        let mut sent = out.body_sent();
        let Some(body) = pulled else {
            notice.complete(sent);
            return Respond::Done { close: plan.close };
        };
        let chunked = plan.framing == Framing::Chunked;
        let mut pump = Pump::new(body, limits.send_buffer as usize);
        loop {
            let next = poll_fn(|cx| {
                if let Some(f) = self.poll_guard(cx, events) {
                    return Poll::Ready(Err(f));
                }
                // The client's departure is seen beside the producer, so a
                // stream waiting for its next item is dropped at once.
                if self.peer_gone {
                    return Poll::Ready(Err(Fail::PeerGone));
                }
                pump.poll_next(cx).map(Ok)
            })
            .await;
            match next {
                Err(f) => {
                    notice.fail(true, sent, f.cause());
                    return Respond::End(f.end());
                }
                Ok(Some(Ok(chunk))) => {
                    if chunked {
                        out.chunk(chunk);
                    } else {
                        out.bytes(chunk);
                    }
                    let written = self.write_out(&mut out, events).await;
                    sent += out.body_sent();
                    if let Err(f) = written {
                        notice.fail(true, sent, f.cause());
                        return Respond::End(f.end());
                    }
                }
                Ok(Some(Err(_))) => {
                    // Ended abruptly: no last chunk, the connection closes
                    // (obligation 7).
                    notice.fail(true, sent, SendFailure::Body);
                    return Respond::Aborted;
                }
                Ok(None) => break,
            }
        }
        if chunked {
            out.last_chunk();
            if let Err(f) = self.write_out(&mut out, events).await {
                notice.fail(true, sent, f.cause());
                return Respond::End(f.end());
            }
        }
        notice.complete(sent);
        Respond::Done { close: plan.close }
    }

    /// Writes `101 Switching Protocols` and hands the connection over.
    async fn write_upgrade(
        &mut self,
        headers: &crate::api::HeaderList,
        fields: &[(&[u8], &[u8])],
        accepted: Option<crate::api::UpgradeAccepted>,
        notice: crate::api::SendNotice,
        events: &Handle,
    ) -> Respond {
        let plan = Plan {
            status: Status::SWITCHING_PROTOCOLS,
            framing: Framing::None,
            close: false,
            keep_alive: false,
        };
        let mut buf = Vec::with_capacity(256);
        if write::head(&mut buf, &plan, fields, headers).is_err() {
            drop(accepted);
            notice.fail(false, 0, SendFailure::Rejected);
            return Respond::Rejected;
        }
        let mut out = Out::new();
        out.response(buf, Bytes::new(), Vec::new());
        if let Err(f) = self.write_out(&mut out, events).await {
            notice.fail(out.head_sent(), 0, f.cause());
            return Respond::End(f.end());
        }
        let limits = self.config.limits();
        if let Some(a) = accepted {
            let stream = Stream::new(self.wire.clone(), limits.send_buffer as usize);
            a.complete(Upgraded::new(stream));
        }
        notice.complete(0);
        Respond::Upgraded
    }

    /// Finishes a `100 Continue` that a body reader began to write.
    async fn finish_interim(&mut self, events: &Handle) -> Result<(), Fail> {
        let writing = with_wire(&self.wire, |w| matches!(w.interim, Interim::Writing(_)));
        if !writing {
            return Ok(());
        }
        let send_timeout = self.config.limits().send_timeout;
        self.timer.arm(Instant::now() + send_timeout);
        let r = poll_fn(|cx| {
            if let Some(f) = self.poll_guard(cx, events) {
                return Poll::Ready(Err(f));
            }
            match with_wire(&self.wire, |w| w.poll_interim(cx)) {
                Poll::Ready(Ok(())) => Poll::Ready(Ok(())),
                Poll::Ready(Err(_)) => Poll::Ready(Err(Fail::PeerGone)),
                Poll::Pending if self.timer.poll_expired(cx).is_ready() => {
                    Poll::Ready(Err(Fail::Timeout))
                }
                Poll::Pending => Poll::Pending,
            }
        })
        .await;
        self.timer.disarm();
        r
    }

    /// Writes `out` and flushes, failing after `send_timeout` without
    /// progress.
    async fn write_out(&mut self, out: &mut Out, events: &Handle) -> Result<(), Fail> {
        let send_timeout = self.config.limits().send_timeout;
        self.timer.disarm();
        let r = poll_fn(|cx| {
            loop {
                if let Some(f) = self.poll_guard(cx, events) {
                    return Poll::Ready(Err(f));
                }
                let step = with_wire(&self.wire, |w| match out.poll_write(&mut w.io, cx) {
                    Poll::Ready(Ok(0)) => Pin::new(&mut w.io).poll_flush(cx).map_ok(|()| 0),
                    other => other,
                });
                match step {
                    Poll::Ready(Ok(0)) => return Poll::Ready(Ok(())),
                    Poll::Ready(Ok(_)) => self.timer.disarm(),
                    Poll::Ready(Err(_)) => {
                        self.peer_gone = true;
                        events.close();
                        return Poll::Ready(Err(Fail::PeerGone));
                    }
                    Poll::Pending => {
                        if self.timer.deadline().is_none() {
                            self.timer.arm(Instant::now() + send_timeout);
                        }
                        if self.timer.poll_expired(cx).is_ready() {
                            return Poll::Ready(Err(Fail::Timeout));
                        }
                        return Poll::Pending;
                    }
                }
            }
        })
        .await;
        self.timer.disarm();
        r
    }

    /// Discards what the handler left of the body, at most `unread_drain`
    /// bytes, so that the connection can be reused. `false` when it cannot.
    async fn drain(&mut self) -> bool {
        let limits = self.config.limits();
        match with_wire(&self.wire, |w| w.body) {
            BodyState::None | BodyState::Done => return true,
            BodyState::Failed => return false,
            BodyState::Length(_) | BodyState::Chunked(_) => {}
        }
        let mut left = u64::from(limits.unread_drain);
        self.timer.arm(Instant::now() + limits.read_timeout);
        let ok = poll_fn(|cx| {
            loop {
                self.life.poll_stopping(cx);
                if self.life.poll_over(cx).is_ready() || self.timer.poll_expired(cx).is_ready() {
                    return Poll::Ready(false);
                }
                match with_wire(&self.wire, |w| w.poll_body(Party::Conn, cx)) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(None) => return Poll::Ready(true),
                    Poll::Ready(Some(Ok(chunk))) => {
                        let n = chunk.len() as u64;
                        if n > left {
                            return Poll::Ready(false);
                        }
                        left -= n;
                    }
                    Poll::Ready(Some(Err(_))) => return Poll::Ready(false),
                }
            }
        })
        .await;
        self.timer.disarm();
        ok
    }

    /// Shuts the write side, within [`LINGER`], which the timer keeps
    /// counting: whether it was shut. Over TLS this tells the client that
    /// nothing was cut off (RFC 9112 §9.8).
    async fn goodbye(&mut self) -> bool {
        self.timer.arm(Instant::now() + LINGER);
        poll_fn(|cx| {
            if self.timer.poll_expired(cx).is_ready() || self.poll_cut(cx) {
                return Poll::Ready(false);
            }
            with_wire(&self.wire, |w| Pin::new(&mut w.io).poll_shutdown(cx)).map(|r| r.is_ok())
        })
        .await
    }

    /// Closes after a response: shuts the write side, then discards what the
    /// client still sends for at most [`LINGER`] and `unread_drain` bytes,
    /// so that unread bytes do not make the kernel reset the connection
    /// before the client has read the response (RFC 9112 §9.6).
    async fn linger(&mut self) {
        if self.peer_gone {
            return;
        }
        let mut left = self.config.limits().unread_drain as usize;
        if self.goodbye().await && left > 0 {
            poll_fn(|cx| {
                loop {
                    if self.timer.poll_expired(cx).is_ready() || self.poll_cut(cx) {
                        return Poll::Ready(());
                    }
                    let r = with_wire(&self.wire, |w| {
                        let buffered = w.rbuf.len();
                        w.discard(buffered);
                        w.poll_fill(Party::Conn, cx, left.min(INITIAL_BUFFER), usize::MAX)
                    });
                    match r {
                        Poll::Pending => return Poll::Pending,
                        Poll::Ready(Ok(0)) | Poll::Ready(Err(_)) => return Poll::Ready(()),
                        Poll::Ready(Ok(n)) if n >= left => return Poll::Ready(()),
                        Poll::Ready(Ok(n)) => left -= n,
                    }
                }
            })
            .await;
        }
        self.timer.disarm();
    }

    /// Keeps an upgraded exchange's events until its stream ends: shutdown
    /// and the client's departure still reach the handler (obligation 6).
    /// On a drain that lasts past the grace period, while whoever holds the
    /// stream unwinds.
    async fn upgraded(&mut self, events: Handle) -> ConnectionEnd {
        poll_fn(|cx| {
            if self.poll_guard(cx, &events).is_some() && !self.life.unwinds() {
                return Poll::Ready(ConnectionEnd::GraceExpired);
            }
            if Rc::strong_count(&self.wire) == 1 {
                return Poll::Ready(ConnectionEnd::Upgraded);
            }
            // The stream's end wakes this.
            with_wire(&self.wire, |w| w.watch(Party::Conn, cx));
            Poll::Pending
        })
        .await
    }
}

/// The first bytes of the next request on an idle connection.
fn first_bytes<IO>(wire: &Shared<IO>, cx: &mut Context<'_>) -> Poll<Result<(), ConnectionEnd>>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    with_wire(wire, |w| {
        w.poll_fill(Party::Conn, cx, INITIAL_BUFFER, INITIAL_BUFFER)
    })
    .map(|read| match read {
        Ok(0) => Err(ConnectionEnd::Closed),
        Ok(_) => Ok(()),
        Err(e) => Err(ConnectionEnd::Io(e.kind())),
    })
}

/// One step of reading a head: skip blank lines before it, then look for
/// its end within `max` bytes. `None` when more bytes are needed.
fn head_step<IO>(w: &mut Wire<IO>, from: &mut usize, max: usize) -> Option<HeadRead> {
    if *from == 0 {
        match parse::leading_blank_lines(&w.rbuf) {
            Some(0) => {}
            Some(n) => w.discard(n),
            None if w.rbuf.len() >= max => return Some(HeadRead::TooLarge),
            None => return None,
        }
    }
    match parse::scan(&w.rbuf, *from) {
        Scan::Complete(len) if len <= max => Some(HeadRead::Done(w.take(len))),
        Scan::Complete(_) => Some(HeadRead::TooLarge),
        Scan::Partial(_) if w.rbuf.len() >= max => Some(HeadRead::TooLarge),
        Scan::Partial(resume) => {
            *from = resume;
            None
        }
        Scan::BareLf => {
            let n = w.rbuf.len();
            Some(HeadRead::BareLf(w.take(n)))
        }
    }
}

/// A refusal of a head whose request line was read, offering what `read`
/// says.
fn refusal<'r>(
    cause: RefusalCause,
    info: &'r ConnectionInfo,
    line: parse::Line<'r>,
    read: Read,
    headers: Option<Headers<'r>>,
    error: Option<HeadError>,
    events: Events,
) -> Refusal<'r> {
    let mut r = Refusal::new(cause, info, Some(line.version), events);
    if read >= Read::Line {
        r = r.with_request(line.method, line.target);
    }
    if read >= Read::Headers
        && let Some(h) = headers
    {
        r = r.with_headers(h);
    }
    if let Some(e) = error {
        r = r.with_error(e);
    }
    r
}
