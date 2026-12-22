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
//! A server runs its connections on the worker's drain
//! ([`crate::shutdown`]), with [`serve_drained`] and
//! [`serve_cleartext_drained`]; [`serve`] and [`serve_cleartext`] are for a
//! caller without one. They differ only in how shutdown reaches the
//! connection (obligation 6). All four take any `AsyncRead + AsyncWrite`
//! byte stream: a tokio type in a signature on the drivers' side of the
//! boundary, outside the contract of [`api`](crate::api), which names none.
//!
//! # What the driver does, by the obligations of the crate root
//!
//! 1. **Step 1 of §12.5.** A head larger than `head_bytes` (measured as the
//!    same request's HTTP/1.1 head, so that the limit means the same over both
//!    protocols), a stream with more fields than `headers` (the crumbs of a
//!    split `cookie`, RFC 9113 §8.2.3, count as one field, and as one line of
//!    `head_bytes`, their values joined with `; ` as HTTP/1.1 sends them; the
//!    handler gets that one field), a field the contract cannot hold, neither
//!    `:authority` nor `Host`, a `Host` that contradicts `:authority` or is
//!    repeated, a `CONNECT` tunnel or an extended `CONNECT` for a protocol
//!    other than WebSocket, a malformed WebSocket bootstrap, or a head that
//!    [`RequestHead::new`] refuses, goes to [`Handler::refuse`] with what was
//!    read; its answer is written on the stream and the connection survives.
//!    The h2 crate's own limit on a field block is a higher ceiling (twice
//!    `head_bytes`, plus 32 octets for each of 2 × `headers` + 8 fields),
//!    which no head within `head_bytes` and `headers` reaches while its cookie
//!    comes in at most `headers` crumbs. A block past it never reaches
//!    `refuse`: the h2 crate answers it with its own 431, the one refusal the
//!    handler does not render (D-37), or closes the connection, with
//!    `GOAWAY(ENHANCE_YOUR_CALM)` at four times the ceiling
//!    ([`ConnectionEnd::Abuse`]) or with `GOAWAY(COMPRESSION_ERROR)` when a
//!    field still unfinished and the next `CONTINUATION` frame together pass
//!    the ceiling ([`ConnectionEnd::ProtocolError`]); the note on `head_bytes`
//!    in [`crate::limits`] gives each case. A block of fields many times more
//!    numerous than `headers` meets the ceiling too, however small each field
//!    is, and so may a cookie in more crumbs than `headers`, which the h2
//!    crate counts one by one (D-39). What the h2 crate finds malformed (RFC
//!    9113 §8.1.1: pseudo-header fields, connection-specific fields, differing
//!    `content-length` values, DATA that contradicts `content-length`) it
//!    resets with `PROTOCOL_ERROR` before the driver sees it: a stream error,
//!    not an answer.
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
//!    its end. Streams reset by the client while their handlers still run
//!    count against `pending_resets`; past it the connection is closed with
//!    `GOAWAY(ENHANCE_YOUR_CALM)` ([`ConnectionEnd::ResetFlood`]). Upgraded
//!    streams have a bound of their own, with the same end: twice `streams`
//!    of them may be held at once, those the client has left included, by a
//!    reset or in good order. For a client that goes from one page to the
//!    next leaves all it has open at once, up to `streams`, and opens as many
//!    again before the first have unwound, which is no flood. The same GOAWAY
//!    sent by one of the h2 crate's own guards ends the connection as
//!    [`ConnectionEnd::Abuse`]. Shutdown sends `GOAWAY`;
//!    streams the client opens before it has read that are served, and told,
//!    for [`LINGER`], and later ones reset with `REFUSED_STREAM` (see
//!    *Closing* below).
//!    - *On a drain* ([`serve_drained`], [`serve_cleartext_drained`]) every
//!      exchange, refusals and upgrades included, is opened by the drain,
//!      which tells it of the deadline and of cancellation. Once the grace
//!      period is over a response not yet complete is reset with `CANCEL`
//!      (reported as
//!      [`SendFailure::Shutdown`](crate::api::SendFailure::Shutdown)), a new
//!      stream is reset with `REFUSED_STREAM`, and every handler is polled to
//!      its end while it unwinds (§11.5(3)); an upgraded stream keeps its
//!      exchange until it is dropped. Only the worker, leaving at the end of
//!      its unwind allowance, abandons them.
//!
//!      The connection outlives its last exchange for as long as the client
//!      is owed part of a response (see *Closing* below).
//!    - *Without one* ([`serve`], [`serve_cleartext`]) nobody waits for the
//!      connection past the grace period, so whatever still runs then is
//!      abandoned.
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
//!    The exchange goes on asking for the stream's state itself, so that the
//!    client's reset closes its events at once, though nothing is read from
//!    the stream or written to it.
//!
//! # Connection-wide limits
//!
//! `streams`, `stream_window`, `connection_window` and `send_buffer` are
//! settings of the h2 crate, and so is the ceiling above `head_bytes`. The
//! others are held around it: `head_bytes` (checked on each decoded head),
//! `idle_timeout` (no stream in progress; `GOAWAY` then close),
//! `head_timeout` (the preface and first `SETTINGS`, then each field block
//! from its first frame's first byte to the end of the frame with
//! `END_HEADERS`, watched as bytes are read), `ping_interval` and
//! `ping_timeout` (a `PING` once nothing has arrived for the interval), and
//! `pending_resets` (also the h2 crate's limit on reset streams not yet
//! accepted, against rapid resets), and twice `streams` for the upgraded
//! streams somebody still holds (obligation 6).
//!
//! A client may send frames faster than they are handled. One turn of the
//! connection's loop therefore stops reading once it has read 64 KiB, or 32
//! times, and the next waits until the worker's other tasks have had theirs,
//! so that the exchanges, the timers behind these limits and what is to be
//! written are always attended to.
//!
//! # Closing
//!
//! An exchange ends when the h2 crate has the last bytes of its response, up
//! to `send_buffer` of them for each stream still to be sent, and the kernel
//! may hold them for long after that. A socket closed meanwhile is reset by
//! the next frame its client sends (a `WINDOW_UPDATE` for what it has just
//! read), and what the kernel held for it is lost. A connection that a
//! shutdown closes therefore stays after its last exchange:
//!
//! 1. While the h2 crate, or the TLS stream, holds bytes to send, unless the
//!    client shows no sign of progress, as in 2, for `send_timeout`
//!    ([`ConnectionEnd::SendTimeout`]). Once the h2 crate has ended the
//!    connection for an error, what it still held can no longer be sent.
//! 2. Then, if a response was incomplete when stopping began, or was to a
//!    request accepted after that, until the client closes its side. Nothing
//!    tells a slow client from one that has stopped reading, so it has until
//!    [`LINGER`] after the earlier of two times:
//!    - When a reader of 2 KiB a second, the slowest waited for, has read
//!      what the client was sent and is not known to have read. The `PING`
//!      sent with the first `GOAWAY` says what that is: until the client
//!      acknowledges it, everything written up to it, and nothing that the
//!      client sends meanwhile moves this time; afterwards, what was written
//!      behind it, however much the connection had carried before. Only an
//!      acknowledgement that repeats what this `PING` carried counts, as for
//!      the h2 crate.
//!    - `send_timeout` after the last sign of progress: the socket took
//!      bytes, or the client gave back window or, while it had a `PING` to
//!      acknowledge, acknowledged any.
//!
//!    Once the client has acknowledged the `PING`, the write side is shut
//!    and what it still sends is discarded.
//! 3. If every response was in the kernel's hands before stopping began, for
//!    [`LINGER`], or until the client acknowledges the `PING`.
//!
//! Each of these times runs from the end of the last exchange at the
//! earliest. The grace period bounds them all, whether the drain or, without
//! one, the driver keeps it; a connection it ends in 1 or 2 is reported as
//! [`ConnectionEnd::GraceExpired`]. So is one whose exchanges it cancels on a
//! drain, which stays until they have unwound, and then for up to [`LINGER`]
//! more while the h2 crate says goodbye.
//!
//! A client may send requests until it has come to the `GOAWAY`. A request
//! that the driver reads within [`LINGER`] of sending it is served, and the
//! wait begins anew after its answer. A later one is refused with
//! `REFUSED_STREAM`, as after the grace period: the client knows that nothing
//! was done for it, and may send it again elsewhere. (Once the `PING` is
//! acknowledged the h2 crate passes over new requests: its second `GOAWAY`
//! tells the client which was the last to be read.) The `GOAWAY` is sent as
//! soon as the connection hears of the stop, or, if part of the preface is
//! still to come then, once that has arrived.
//!
//! So a client that never acknowledges the `PING` holds the worker's drain
//! for about [`LINGER`] after its last answer is written if it was sent
//! little before the `PING`, whatever else it sends and however fast. One
//! that vanished with much unread looks the same as a slow one: it holds the
//! drain until `send_timeout` and [`LINGER`] have passed without progress, or
//! to the end of the grace period. One that has read its responses and
//! acknowledged the `PING`, but does not close, holds it for as long as
//! reading what followed the `PING` might have taken, within the same bounds.
//!
//! What the h2 crate answers to a client's own `PING` and `SETTINGS` frames
//! is sent to it like a response, and counts like one. So a client that sends
//! such frames without a pause may hold the connection until the grace period
//! ends:
//!
//! - with those sent before the closing `PING` is written, whose answers are
//!   ahead of it;
//! - with those sent once it has acknowledged that `PING`, while a response
//!   is still in progress;
//! - when it reads the answers slowly, since what is written after them has
//!   to wait.
//!
//! What a stop may still cut off, within the grace period, is the rest of a
//! response to
//!
//! - a client that reads less than 2 KiB a second;
//! - one that gives no sign of progress for `send_timeout` while it empties
//!   large buffers of the kernel, also where the grace period is longer;
//! - one that has more than [`LINGER`] of reading left when every response
//!   was in the kernel's hands before stopping began, as on any HTTP/1.1
//!   connection that closes.
//!
//! A connection closed for idleness or by a limit has [`LINGER`] in all.
//!
//! # Memory
//!
//! The plan's bound of 8 KiB for an idle keep-alive connection binds
//! HTTP/1.1 (D-37(2)). An idle HTTP/2 connection, after one exchange, held
//! about 39 KiB on the heap when measured with the test and the bench
//! `idle_memory` (39,084 bytes in a debug build and 39,060 in a release
//! build, on macOS). Served by [`crate::listen::serve`] under a worker's
//! drain, measured the same way, it held 39,591 bytes in both builds: the
//! task there owns what the listener handed over. Split by the size of the
//! blocks that hold it:
//!
//! | Bytes | What holds them | Settable |
//! |---|---|---|
//! | 16,384 | The h2 crate's frame writer buffer (`DEFAULT_BUFFER_CAPACITY` of its `FramedWrite`), allocated with the connection and kept | No |
//! | 8,192 | tokio-util's frame reader buffer (`INITIAL_CAPACITY` of the `FramedRead` the h2 crate reads frames with), likewise | No |
//! | 4,096 | The h2 crate's HPACK decoder buffer, likewise | No |
//! | 4,200 to 4,900 | The connection's task, with the driver's future inline. A task that may run either driver ([`crate::listen::serve`], [`serve_cleartext`]) is sized by the larger: in a debug build, over a TCP socket, the future of [`crate::h1::serve`] is 4,032 bytes when made and that of [`serve`] 3,920 | The driver's |
//! | about 6,000 | Blocks under 4 KiB: the h2 crate's connection state (stream store, HPACK tables, frame queues), the driver's set of exchanges and its fan-out, and the socket's registration | Partly the driver's |
//!
//! The first three, 28,672 bytes, are fixed in the h2 crate (0.4) and in
//! tokio-util, and no setting of `h2::server::Builder` reaches them. The
//! settings measured (the stream and connection windows, the stream count,
//! the header list size, the send buffer size and the HPACK table size,
//! each set far below and far above the driver's value, and the frame size
//! raised to its maximum) allocate nothing up front: the measurement was
//! the same, to the byte. The HPACK
//! tables grow with the entries the peers index, to at most 4 KiB of
//! entries each way (the decoder's by `SETTINGS_HEADER_TABLE_SIZE`, left at
//! 4096 so that request headers keep their compression; the encoder's by
//! the h2 crate's own maximum), so a long-lived connection may hold up to
//! about 8 KiB more than the figure above. The driver keeps no buffer of
//! its own between exchanges, and drops the handles of finished exchanges
//! once none is in progress. Reaching 8 KiB needs a change in the h2 crate
//! (buffers allocated on demand and released when idle) or a fork: a
//! follow-up for T-PF. The test `idle_memory` holds HTTP/2 to a regression
//! ceiling of 40 KiB so that the figure cannot grow unnoticed.
//!
//! Each stream allocates its exchange's future, its events and the shared
//! handle to them, the h2 crate's request and its header map, the field
//! index handed to the handler, and the response's header map. A stream's
//! head may hold up to the ceiling above `head_bytes` before the driver
//! measures it (obligation 1).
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
//!   `Send` or `'static`, and end with the connection's task: without a
//!   drain that is when the grace period ends, on one only when each has
//!   unwound. One task drives frames and exchanges alike, so a
//!   handler that never yields stalls its connection's other streams (not
//!   other connections); handlers yield at every suspension.
//! - **A head timeout from the frames, not from the h2 crate**, which
//!   assembles field blocks without a time limit: the byte stream is
//!   watched as it is read (frame headers only), and a field block slower
//!   than `head_timeout` closes the connection, since no stream exists yet
//!   to answer on.
//! - **Events through an `Rc`**, so that the connection's end can reach
//!   every live exchange with a weak handle: to the drain's
//!   [`Exchange`](crate::shutdown::Exchange), or to the driver's own
//!   `Signals`, whose weak link in the contract is private to the `api`
//!   module (reported). A shutdown needs no such list on a drain, which
//!   tells its exchanges itself.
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
mod live;
mod track;

use std::future::{Future, poll_fn};
use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};

use crate::api::{ConnectionInfo, Handler};
use crate::limits::{ConnectionConfig, ConnectionEnd, LINGER, Timer};
use crate::shutdown::{ConnectionGuard, Lifecycle};
use track::PREFACE;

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

/// Reads what has arrived into `buf`: how many bytes, none at the end of the
/// stream.
fn read_some<IO: AsyncRead + Unpin>(
    io: &mut IO,
    buf: &mut [u8],
    cx: &mut Context<'_>,
) -> Poll<Result<usize, ConnectionEnd>> {
    let mut rb = ReadBuf::new(buf);
    Pin::new(io).poll_read(cx, &mut rb).map(|read| match read {
        Ok(()) => Ok(rb.filled().len()),
        Err(e) => Err(ConnectionEnd::Io(e.kind())),
    })
}

/// Reads the first bytes of a connection until they are the preface or
/// differ from it: the first byte within `idle` when it is given (the
/// connection is idle until then), and all of them within `head_timeout`
/// from the first byte, or from the start without `idle`. A shutdown that
/// begins before the first byte ends the connection, unless `life` finds
/// that bytes had already arrived; one that begins later is the driver's to
/// act on.
async fn sniff<IO: AsyncRead + Unpin>(
    io: &mut IO,
    buf: &mut [u8; PREFACE.len()],
    life: &mut Lifecycle<'_>,
    idle: Option<Duration>,
    head_timeout: Duration,
) -> Sniff {
    let mut n = 0;
    let mut timer = Timer::new();
    timer.arm(Instant::now() + idle.unwrap_or(head_timeout));
    loop {
        let read = poll_fn(|cx| {
            if life.poll_stopping(cx).is_some() && n == 0 {
                return Poll::Ready(None);
            }
            if life.poll_over(cx).is_ready() {
                return Poll::Ready(Some(Err(ConnectionEnd::GraceExpired)));
            }
            if timer.poll_expired(cx).is_ready() {
                return Poll::Ready(Some(Err(if n == 0 && idle.is_some() {
                    ConnectionEnd::IdleTimeout
                } else {
                    ConnectionEnd::HeadTimeout
                })));
            }
            read_some(io, &mut buf[n..], cx).map(Some)
        })
        .await;
        let read = match read {
            Some(read) => read,
            None => {
                let late = life.last_look(|cx| read_some(io, &mut buf[n..], cx));
                late.await.unwrap_or(Err(ConnectionEnd::Shutdown))
            }
        };
        let got = match read {
            Ok(0) => return Sniff::End(ConnectionEnd::Closed),
            Ok(got) => got,
            Err(end) => return Sniff::End(end),
        };
        if n == 0 && idle.is_some() {
            timer.arm(Instant::now() + head_timeout);
        }
        n += got;
        if buf[..n] != PREFACE[..n] {
            return Sniff::Other(n);
        }
        if n == PREFACE.len() {
            return Sniff::Preface;
        }
    }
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
/// the connection closes when the last one ends. What still runs when the
/// grace period is over is abandoned; on a worker with a drain,
/// [`serve_drained`] lets it unwind instead. The future returned is not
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
    io: IO,
    conn: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    shutdown: impl Future<Output = Instant> + 'a,
) -> ConnectionEnd
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    after_tls(io, conn, config, handler, Lifecycle::own(shutdown)).await
}

/// Serves one HTTP/2 connection on its worker's drain until it ends, and
/// says why it ended: [`serve`], with shutdown as [`crate::shutdown`] runs
/// it (obligation 6 of the module).
///
/// `guard` counts the connection until the future completes. When stopping
/// begins the connection sends `GOAWAY` and closes after its last exchange;
/// a connection that had received nothing closes at once. Once the grace
/// period is over nothing more is answered, and the future completes when
/// every handler has unwound.
pub fn serve_drained<'a, IO, H>(
    io: IO,
    conn: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    guard: ConnectionGuard,
) -> impl Future<Output = ConnectionEnd> + 'a
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    after_tls(io, conn, config, handler, Lifecycle::drained(guard))
}

/// An HTTP/2 connection from its first byte, which must begin the preface.
async fn after_tls<'a, IO, H>(
    mut io: IO,
    conn: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    mut life: Lifecycle<'a>,
) -> ConnectionEnd
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    let limits = config.limits();
    let mut buf = [0u8; PREFACE.len()];
    match sniff(&mut io, &mut buf, &mut life, None, limits.head_timeout).await {
        Sniff::Preface => conn::run(io, PREFACE, conn, config, handler, life).await,
        Sniff::Other(_) => {
            linger(&mut io, limits.unread_drain).await;
            ConnectionEnd::ProtocolError
        }
        Sniff::End(end) => {
            // Over TLS an end without a goodbye looks like an attack.
            linger(&mut io, 0).await;
            end
        }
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
    io: IO,
    conn: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    shutdown: impl Future<Output = Instant> + 'a,
) -> ConnectionEnd
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    cleartext(io, conn, config, handler, Lifecycle::own(shutdown)).await
}

/// Serves one clear-text connection on its worker's drain until it ends:
/// [`serve_cleartext`]'s choice between HTTP/2 and HTTP/1.1, then
/// [`serve_drained`]'s driver or [`crate::h1::serve_drained`]'s.
pub fn serve_cleartext_drained<'a, IO, H>(
    io: IO,
    conn: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    guard: ConnectionGuard,
) -> impl Future<Output = ConnectionEnd> + 'a
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    cleartext(io, conn, config, handler, Lifecycle::drained(guard))
}

/// A clear-text connection from its first byte, which chooses the driver.
async fn cleartext<'a, IO, H>(
    mut io: IO,
    conn: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    mut life: Lifecycle<'a>,
) -> ConnectionEnd
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    let limits = config.limits();
    let mut buf = [0u8; PREFACE.len()];
    let idle = Some(limits.idle_timeout);
    match sniff(&mut io, &mut buf, &mut life, idle, limits.head_timeout).await {
        Sniff::Preface => conn::run(io, PREFACE, conn, config, handler, life).await,
        Sniff::Other(n) => {
            crate::h1::serve_with_prefix(io, &buf[..n], conn, config, handler, life).await
        }
        Sniff::End(end) => end,
    }
}
