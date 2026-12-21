//! The HTTP/2 driver (T-HT-03): streams of one connection (RFC 9113) handed
//! to an [`api::Handler`](crate::api::Handler) concurrently, with every
//! limit of [`ConnectionLimits`](crate::api::ConnectionLimits) applied, over
//! TLS (ALPN `h2`, [`serve`]) and in clear text by prior knowledge
//! ([`serve_cleartext`], which hands HTTP/1.1 to [`crate::h1`]). Later
//! owner: T-HT-07 (HTTP/2 at scale and the seam for HTTP/3).
//!
//! The framing, HPACK, flow control and stream states are the `h2` crate's.
//! The driver configures it from the limits, checks each stream's head
//! (step 1 of §12.5), runs the handler, writes the answer, and holds the
//! limits the crate has no notion of.
//!
//! Both entry points take any `AsyncRead + AsyncWrite` byte stream: a tokio
//! type in a signature on the drivers' side of the boundary, outside the
//! contract of [`api`](crate::api), which names none.
//!
//! # What the driver does, by the obligations of the crate root
//!
//! 1. **Step 1 of §12.5.** A stream with more fields than `headers`, a field
//!    the contract cannot hold, neither `:authority` nor `Host`, a `Host`
//!    that contradicts `:authority` or is repeated, a `CONNECT` tunnel or an
//!    extended `CONNECT` for a protocol other than WebSocket, a malformed
//!    WebSocket bootstrap, or a head that [`RequestHead::new`] refuses, goes
//!    to [`Handler::refuse`] with what was read; its answer is written on
//!    the stream and the connection survives. What the h2 crate itself finds
//!    malformed (pseudo-header fields, connection-specific fields, a
//!    `content-length` that DATA contradicts) it resets with
//!    `PROTOCOL_ERROR` before the driver sees it; a field block larger than
//!    `head_bytes` it answers with its own 431, without calling `refuse`.
//! 2. **Bodies** are read only when the handler polls them; the window is
//!    given back as each chunk is taken, so a slow handler holds the client
//!    to `stream_window` (and the connection to `connection_window`).
//!    `100 Continue` goes out on the first poll. A request body left unread
//!    is ended by the h2 crate with `RST_STREAM(NO_ERROR)` once the response
//!    is complete (RFC 9113 §8.1).
//! 3. **Responses** carry `content-length` when the length is known, `date`
//!    when the handler gave none, and every field checked for control
//!    characters on its way out; values are shared with the handler's
//!    buffers ([`http::HeaderValue::from_maybe_shared`]), not copied. A body
//!    is pulled one chunk at a time and handed to the stream as flow control
//!    grants capacity, under `send_buffer`.
//! 4. **`HEAD`**, served or refused, gets its head with the length the body
//!    would have had, and no body.
//! 5. **`None`** resets the stream with `CANCEL`.
//! 6. **Events.** A stream reset by the client, or the connection's end,
//!    closes the exchange's events; the handler's future is still polled to
//!    its end. Shutdown sends `GOAWAY` and tells every exchange; at the end
//!    of the grace period whatever runs is abandoned. Streams reset by the
//!    client while their handlers still run count against `pending_resets`;
//!    past it the connection is closed with `GOAWAY(ENHANCE_YOUR_CALM)`.
//! 7. **Delivery** is reported through [`SendNotice`] once the last DATA
//!    frame is handed to the h2 crate, or on failure; a body that fails part
//!    way resets the stream with `INTERNAL_ERROR`, and one that gets no send
//!    capacity for `send_timeout` with `CANCEL`.
//! 8. **Upgrades.** An extended `CONNECT` with `:protocol` `websocket` and
//!    `sec-websocket-version: 13` (RFC 8441) is offered as a WebSocket
//!    upgrade. An acceptance that answers the exchange's own offer is
//!    written as `200`, and the stream's DATA frames become the [`Upgraded`]
//!    stream, which keeps the exchange's events until it ends; any other is
//!    rejected without writing and the stream reset with `INTERNAL_ERROR`.
//!
//! # Connection-wide limits
//!
//! `streams`, `stream_window`, `connection_window`, `head_bytes` and
//! `send_buffer` are settings of the h2 crate. The others are held around
//! it: `idle_timeout` (no stream in progress; `GOAWAY` then close),
//! `head_timeout` (the preface and first `SETTINGS`, then each field block
//! from its first frame's first byte to the end of the frame with
//! `END_HEADERS`, watched as bytes are read), `ping_interval` and
//! `ping_timeout` (a `PING` once nothing has arrived for the interval), and
//! `pending_resets` (also the h2 crate's limit on reset streams not yet
//! accepted, against rapid resets).
//!
//! # Memory
//!
//! An idle connection holds the h2 crate's connection state: its frame
//! reader's buffer, its frame writer's buffer, the HPACK tables (4 KiB each
//! way by default) and the stream store. The bench and the test
//! `idle_memory` measure it; it exceeds the 8 KiB that an idle HTTP/1.1
//! connection meets, because the h2 crate keeps its write buffer allocated
//! (reported). Each stream allocates its exchange's future, its events
//! (`Rc<Signals>`), the h2 crate's request and its header map, the field
//! index handed to the handler, and the response's header map.
//!
//! # Design notes, and the alternatives rejected
//!
//! - **The h2 crate, driven directly, not hyper's HTTP/2 server.** hyper
//!   spawns each stream's service future as a task of its own, so the
//!   future must own everything it uses: the contract's handler borrows the
//!   driver's head for the exchange (`Request<'r>`). hyper also answers some
//!   refusals itself, counts no reset streams against unwinding handlers,
//!   has no head timeout for HTTP/2, and would build a header map to be
//!   converted again.
//! - **All the exchanges of a connection in the connection's own task**, as
//!   boxed futures in one [`FuturesUnordered`], not a task spawned per
//!   stream. They may borrow the handler and the configuration, need not be
//!   `Send` or `'static`, and are dropped with the connection when the
//!   grace period ends. One task drives frames and exchanges alike, so a
//!   handler that never yields stalls its connection's other streams (not
//!   other connections); handlers yield at every suspension.
//! - **A head timeout from the frames, not from the h2 crate**, which
//!   assembles field blocks without a time limit: the byte stream is
//!   watched as it is read (frame headers only), and a field block slower
//!   than `head_timeout` closes the connection, since no stream exists yet
//!   to answer on.
//! - **Events through `Rc<Signals>`**, so that the connection can reach
//!   every live exchange with a weak handle; the contract's own weak link is
//!   private to the `api` module (reported).
//! - **Prior knowledge by the first 24 bytes, not an `h2c` upgrade.**
//!   [`serve_cleartext`] compares what arrives with the connection preface
//!   and hands the connection to HTTP/1.1 at the first byte that differs.
//!   The upgrade from HTTP/1.1 (removed by RFC 9113) is not offered.
//!
//! [`RequestHead::new`]: crate::api::RequestHead::new
//! [`Handler::refuse`]: crate::api::Handler::refuse
//! [`SendNotice`]: crate::api::SendNotice
//! [`Upgraded`]: crate::api::Upgraded
//! [`FuturesUnordered`]: futures_util::stream::FuturesUnordered

#![warn(missing_docs)]

mod body;
mod conn;
mod exchange;
mod track;

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::Poll;
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

use crate::api::{ConnectionInfo, Handler};
use crate::limits::{ConnectionConfig, ConnectionEnd, LINGER, Timer};
use track::PREFACE;

/// The shutdown signal as the drivers take it: boxed once per connection.
type ShutdownSignal<'a> = Pin<Box<dyn Future<Output = Instant> + 'a>>;

/// What the first bytes of a connection were.
enum Sniff {
    /// The HTTP/2 connection preface, all 24 bytes.
    Preface,
    /// Something else: the first `n` bytes in the buffer, the last of which
    /// differs from the preface.
    Other(usize),
    /// The connection ended first.
    End(ConnectionEnd),
}

/// Reads the first bytes of a connection until they are the preface or
/// differ from it: the first byte within `idle` when it is given (the
/// connection is idle until then), and all of them within `head_timeout`
/// from the first byte, or from the start without `idle`. A shutdown that
/// begins before the first byte ends the connection; one that begins later
/// is passed on through `shutdown`.
async fn sniff<IO: AsyncRead + Unpin>(
    io: &mut IO,
    buf: &mut [u8; PREFACE.len()],
    shutdown: &mut ShutdownSignal<'_>,
    idle: Option<Duration>,
    head_timeout: Duration,
) -> Sniff {
    let mut stopping = None;
    let mut n = 0;
    let mut timer = Timer::new();
    timer.arm(Instant::now() + idle.unwrap_or(head_timeout));
    let sniffed = loop {
        let read = poll_fn(|cx| {
            if stopping.is_none()
                && let Poll::Ready(deadline) = shutdown.as_mut().poll(cx)
            {
                stopping = Some(deadline);
                if n == 0 {
                    return Poll::Ready(Err(ConnectionEnd::Shutdown));
                }
            }
            if timer.poll_expired(cx).is_ready() {
                return Poll::Ready(Err(if n == 0 && idle.is_some() {
                    ConnectionEnd::IdleTimeout
                } else {
                    ConnectionEnd::HeadTimeout
                }));
            }
            let mut rb = ReadBuf::new(&mut buf[n..]);
            match Pin::new(&mut *io).poll_read(cx, &mut rb) {
                Poll::Ready(Ok(())) => Poll::Ready(Ok(rb.filled().len())),
                Poll::Ready(Err(e)) => Poll::Ready(Err(ConnectionEnd::Io(e.kind()))),
                Poll::Pending => Poll::Pending,
            }
        })
        .await;
        let got = match read {
            Ok(0) => break Sniff::End(ConnectionEnd::Closed),
            Ok(got) => got,
            Err(end) => break Sniff::End(end),
        };
        if n == 0 && idle.is_some() {
            timer.arm(Instant::now() + head_timeout);
        }
        n += got;
        if buf[..n] != PREFACE[..n] {
            break Sniff::Other(n);
        }
        if n == PREFACE.len() {
            break Sniff::Preface;
        }
    };
    // A shutdown seen while the first bytes arrived is passed on.
    if let Some(deadline) = stopping {
        *shutdown = Box::pin(std::future::ready(deadline));
    }
    sniffed
}

/// Closes a connection whose client still sends: the write side is shut,
/// and what arrives is discarded for at most [`LINGER`] and `limit` bytes,
/// so that unread bytes do not make the kernel reset the connection before
/// the client has seen it close.
async fn linger<IO: AsyncRead + AsyncWrite + Unpin>(io: &mut IO, limit: u32) {
    let _ = tokio::time::timeout(LINGER, async {
        if io.shutdown().await.is_err() {
            return;
        }
        let mut left = limit as usize;
        let mut sink = [0u8; 1024];
        while left > 0 {
            match io.read(&mut sink).await {
                Ok(0) | Err(_) => return,
                Ok(n) => left = left.saturating_sub(n),
            }
        }
    })
    .await;
}

/// Serves one HTTP/2 connection until it ends, and says why it ended: a
/// connection on which TLS negotiated `h2`, so that the client's first
/// bytes are the connection preface.
///
/// The preface arrives within `head_timeout`; a connection that sends
/// anything else is closed as a protocol error (RFC 9113 §3.4). `shutdown`
/// completes, with the end of the grace period, when the server begins to
/// stop (§11.8): the connection sends `GOAWAY`, every exchange is told, and
/// the connection closes when the last one ends. The future returned is not
/// `Send`: it runs on the worker that accepted the connection (D5).
///
/// ```no_run
/// use std::future::pending;
/// use std::time::Instant;
///
/// use ryo_http::api::{ConnectionInfo, Handler, Scheme};
/// use ryo_http::limits::ConnectionConfig;
///
/// async fn after_tls(
///     socket: tokio::net::TcpStream,
///     info: &ConnectionInfo,
///     handler: &impl Handler,
/// ) {
///     // `socket` stands for a TLS stream whose ALPN protocol is `h2`.
///     let config = ConnectionConfig::default();
///     let end = ryo_http::h2::serve(socket, info, &config, handler, pending::<Instant>()).await;
///     println!("{end}");
/// }
/// ```
pub async fn serve<'a, IO, H>(
    mut io: IO,
    conn: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    shutdown: impl Future<Output = Instant> + 'a,
) -> ConnectionEnd
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    let limits = config.limits();
    let mut shutdown: ShutdownSignal<'a> = Box::pin(shutdown);
    let mut buf = [0u8; PREFACE.len()];
    match sniff(&mut io, &mut buf, &mut shutdown, None, limits.head_timeout).await {
        Sniff::Preface => conn::run(io, PREFACE, conn, config, handler, shutdown).await,
        Sniff::Other(_) => {
            linger(&mut io, limits.unread_drain).await;
            ConnectionEnd::ProtocolError
        }
        Sniff::End(end) => end,
    }
}

/// Serves one clear-text connection, HTTP/2 with prior knowledge (RFC 9113
/// §3.3) or HTTP/1.1, until it ends.
///
/// The first bytes decide: a connection whose first 24 bytes are the
/// HTTP/2 connection preface is served by [`serve`]'s driver, any other by
/// [`crate::h1::serve`]'s, from the first byte that differs. The first byte
/// is awaited for `idle_timeout`; the rest of the preface arrives within
/// `head_timeout`. `shutdown` is as for [`serve`]; before the first byte it
/// closes the connection at once.
pub async fn serve_cleartext<'a, IO, H>(
    mut io: IO,
    conn: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    shutdown: impl Future<Output = Instant> + 'a,
) -> ConnectionEnd
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    let limits = config.limits();
    let mut shutdown: ShutdownSignal<'a> = Box::pin(shutdown);
    let mut buf = [0u8; PREFACE.len()];
    let idle = Some(limits.idle_timeout);
    match sniff(&mut io, &mut buf, &mut shutdown, idle, limits.head_timeout).await {
        Sniff::Preface => conn::run(io, PREFACE, conn, config, handler, shutdown).await,
        Sniff::Other(n) => {
            crate::h1::serve_with_prefix(io, &buf[..n], conn, config, handler, shutdown).await
        }
        Sniff::End(end) => end,
    }
}
