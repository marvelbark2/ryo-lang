//! The HTTP/1.1 driver (T-HT-03): requests read from a byte stream, handed
//! to an [`api::Handler`](crate::api::Handler), and their responses written
//! back, one after another on one connection (RFC 9112), with every limit of
//! [`ConnectionLimits`](crate::api::ConnectionLimits) applied. Later owner:
//! T-PF-03 (the request path).
//!
//! [`serve`] runs one connection, TLS or clear text alike: it takes any
//! `AsyncRead + AsyncWrite` byte stream (a tokio type in a signature
//! outside the contract of [`api`](crate::api), which names none). A
//! clear-text connection that may also speak HTTP/2 with prior knowledge
//! goes to [`crate::h2::serve_cleartext`] instead, which looks at the first
//! bytes and hands HTTP/1.1 here.
//!
//! A server runs its connections with [`serve_drained`], on the worker's
//! drain ([`crate::shutdown`]); [`serve`] is for a caller without one. The
//! two differ only in how shutdown reaches the connection (obligation 6).
//!
//! # What the driver does, by the obligations of the crate root
//!
//! 1. **Step 1 of §12.5.** The head is read within `head_bytes` and
//!    `head_timeout` and parsed in place: the request line, then each field
//!    line recorded as offsets ([`Headers::from_packed`]), with no copy. A
//!    head that is too large or too slow, a malformed request line or field
//!    line (line folding, white space before a colon, a bare line feed),
//!    too many fields, a framing that cannot be trusted (RFC 9112 §6.3), a
//!    missing `Host` (even with an absolute-form target; in HTTP/1.0 when
//!    neither names the authority, SFI-13), a `CONNECT` tunnel, a malformed
//!    WebSocket handshake, or a head that [`RequestHead::new`] refuses, goes
//!    to [`Handler::refuse`] with what was read; its answer is written and
//!    the connection closes. No route is consulted.
//! 2. **Bodies** are read only when the handler polls them; `100 Continue`
//!    goes out on the first poll. A body that arrived whole with its head is
//!    handed over as one chunk ([`Body::full`]), with no reader allocated.
//!    After the response, at most `unread_drain` unread bytes are discarded
//!    to keep the connection; past that it closes.
//! 3. **Responses** are written head first, with `content-length` when the
//!    length is known, the chunked coding when it is not (close-delimited
//!    for an HTTP/1.0 client), `date` when the handler gave none, and
//!    `connection: close` when the connection will not persist. Every name
//!    and value is checked for control characters as it is written. A body
//!    that is all there, in one buffer or in slices, leaves with its head:
//!    one of at most 4 KiB is copied behind it, and a longer one is written
//!    from its own buffers, each vectored write taking up to 1024 slices. A
//!    socket with room for the whole response gets it in one system call.
//!    The head of a file or a stream goes first, by itself.
//! 4. **`HEAD`**, served or refused, gets its head with the length the body
//!    would have had, and no body.
//! 5. **`None`** closes the connection without writing.
//! 6. **Events.** The connection reads ahead while an exchange runs, so a
//!    client that closes is seen and the exchange's events closed; the
//!    handler's future is still polled to its end.
//!    - *During a refusal* what is read is discarded, for as long as the
//!      refusal, its answer and the linger after it last: the connection
//!      closes after the answer, and nothing after the refused head is read
//!      as a request. A client that leaves therefore reaches a suspended
//!      `refuse` however much it sent first. The discarding holds no more
//!      memory than the read buffer, and yields after 64 KiB in one poll,
//!      which bounds what a flood costs the worker's other connections (the
//!      cost measured is given with `DISCARD_PER_POLL` in `h1/conn.rs`).
//!    - *During a served exchange* what is read belongs to the body or to
//!      the next request and is kept, so the read-ahead stops once 8 KiB of
//!      the client's input wait unread in the buffer (a body the handler has
//!      not read, or a pipelined request). Past that, the end of the
//!      client's stream lies behind bytes nobody reads: its leaving is seen
//!      only once the handler reads the body that far, or a write fails. A
//!      handler that leaves a large upload unread may thus not learn that
//!      its client left (§11.5(1); reported with the half-close below).
//!
//!    The end of the client's byte stream counts as the client gone
//!    (§11.5(1)), whether it closed the socket or only shut its sending
//!    side (a TCP half-close): the exchange is closed and, if the handler
//!    had not yet answered, nothing is written (§11.5(4)). A request sent
//!    whole before a half-close is therefore answered only if its response
//!    is ready before the end of the stream is read. What happens to a
//!    response already being written depends on its body: one that is all
//!    there goes out to its last byte, because the client may still be
//!    reading and nothing more has to be made for it; a stream or a file is
//!    cut after the piece under way, which releases its producer. For a
//!    refusal the watch runs before `refuse` is first polled and reads
//!    through what the client sent, 64 KiB per poll, so a refused request
//!    whose half-close has already arrived is answered only if more than
//!    that precedes the end and `refuse` answers before the watch reaches
//!    it. RFC 9112 does not forbid a half-close, and reading it as a
//!    departure is a choice on a point the specification leaves open
//!    (reported as an SF candidate); the alternative would watch for a
//!    failed write instead.
//!    Shutdown is passed to the exchange in progress, whose response then
//!    closes the connection; an idle connection closes at once. Whenever
//!    an idle connection is closed its write side is shut first, which over
//!    TLS tells the client that nothing was cut off (RFC 9112 §9.8).
//!    - *On a drain* ([`serve_drained`]) every exchange, refusals and
//!      upgrades included, is opened by the drain, which tells it of the
//!      deadline and of cancellation. A request that had already arrived on
//!      an idle connection when stopping began is served first, with
//!      `connection: close`. Once the grace period is over nothing more is
//!      written (a response under way ends abruptly, reported as
//!      [`SendFailure::Shutdown`](crate::api::SendFailure::Shutdown)), and
//!      the handler is polled to its end while it unwinds (§11.5(3)); an
//!      upgraded connection lasts until its stream is dropped. Only the
//!      worker, leaving at the end of its unwind allowance, abandons them.
//!    - *Without one* ([`serve`]) nobody waits for the connection past the
//!      grace period, so whatever still runs then is abandoned.
//! 7. **Delivery** is reported through [`SendNotice`] once the last byte is
//!    handed to the socket, or on failure, with the bytes of the body that
//!    the socket took until then; a stream that fails part way closes the
//!    connection without the last chunk.
//! 8. **Upgrades.** A WebSocket opening handshake (RFC 6455 §4.2.1) is
//!    offered only on a `GET` in HTTP/1.1. An acceptance that answers the
//!    exchange's own offer is written as `101` with `Sec-WebSocket-Accept`,
//!    and the socket becomes the [`Upgraded`] stream; any other is rejected
//!    without writing and the connection closes.
//!
//! # Memory
//!
//! An idle connection holds no read buffer: the first bytes of the next
//! request are read into the stack, and an 8 KiB buffer is allocated only
//! once they arrive. Between requests it keeps the socket, the shared state
//! of the connection, the idle timer, and the index of field offsets of the
//! last request (released past 32 fields). The handler's future is boxed
//! per exchange so that it does not size the connection's own future; that
//! and the response head's buffer are the driver's allocations per request,
//! and for a body of more than about 60 slices the list given to each write.
//! A body still arriving allocates its reader and, on its first wait, a
//! timer. The bench and the test `idle_memory` measure what an idle
//! keep-alive connection holds.
//!
//! An upgraded connection lets the head of its request go, and what was read
//! with it. It holds no read buffer until the first message, and after that
//! one of 4 KiB, which small messages use again and again. While more than
//! that arrives at once it reads 64 KiB at a time; the large buffer goes when
//! the socket has nothing more and all of it was taken. The bench `ws_idle`
//! and the test `ws_idle_memory` measure what an idle WebSocket holds.
//!
//! # Design notes, and the alternatives rejected
//!
//! - **An offset-recording parser of its own, not hyper.** hyper answers its
//!   own parse errors (400, 431, 414, 505) without calling the service, so
//!   the web runtime could not render the 400 of step 1 (decision 9 of the
//!   crate root); it ties the head limit to a read buffer of at least
//!   8 KiB, has no head timeout distinct from the idle one, keeps its read
//!   buffer on an idle connection, cannot bound what it discards of an
//!   unread body, and builds a header map that would be copied again into
//!   [`Headers`]. The parser is the driver's own, and T-PF-03 inherits it.
//!   The parser is strict where RFC 9112 lets a server choose:
//!   bare line feeds, line folding and white space before a colon are
//!   refused rather than repaired. It holds the framing grammar exactly,
//!   so that it never finds a body's end where a stricter peer would not:
//!   a chunk-size line is `1*HEXDIG` and extensions of exact grammar (no
//!   trailing white space, terminated quoted strings), and
//!   `Content-Length` is a number or identical repetitions of one, with no
//!   empty list element.
//! - **One shared state for the socket, not a split reader and writer.** A
//!   body reader, the connection's own watch for the client leaving, and an
//!   upgraded stream all read from one buffer; sharing it through an `Rc`
//!   on one worker (D5) costs no atomics. Splitting the socket was rejected:
//!   the body's bytes and the next request's share the read buffer, and the
//!   `100 Continue` written by the body reader shares the write side with
//!   the response.
//! - **A body that arrived with its head handed over whole.** It avoids the
//!   reader and its allocation for most small requests. Its declared length
//!   is the same, so the handler sees no difference.
//! - **Close after every refusal.** The rest of a refused head was not read
//!   or cannot be trusted, so the next request's first byte is unknown.
//! - **A refusal discards what follows it, for as long as it runs.** Nothing
//!   after a refused head is needed, and only by reading through it is the
//!   end of the client's stream seen. Two alternatives were rejected:
//!   keeping the read-ahead of a served exchange (a client that left with
//!   more than 8 KiB unread was never seen, and the refusal waited until
//!   shutdown), and discarding at most `unread_drain` bytes (past it, either
//!   the leaving goes unseen again or the refusal is told the client left
//!   when it has not). The cost is the bytes a client sends while its
//!   refusal runs, read at the rate it sends them, and nothing held.
//! - **No `h2c` upgrade.** HTTP/2 in clear text is by prior knowledge only
//!   (plan T-HT-03); an `Upgrade: h2c` field is left to the handler like any
//!   other and the request is served over HTTP/1.1, as RFC 9110 §7.8 allows.
//!
//! [`Headers::from_packed`]: crate::api::Headers::from_packed
//! [`Headers`]: crate::api::Headers
//! [`RequestHead::new`]: crate::api::RequestHead::new
//! [`Handler::refuse`]: crate::api::Handler::refuse
//! [`Body::full`]: crate::api::Body::full
//! [`SendNotice`]: crate::api::SendNotice
//! [`Upgraded`]: crate::api::Upgraded

#![warn(missing_docs)]

mod body;
mod conn;
mod io;
mod message;
mod parse;
mod upgrade;
mod write;

use std::future::Future;
use std::time::Instant;

use tokio::io::{AsyncRead, AsyncWrite};

use crate::api::{ConnectionInfo, Handler};
use crate::limits::{ConnectionConfig, ConnectionEnd};
use crate::shutdown::{ConnectionGuard, Lifecycle};

/// Serves one HTTP/1.1 connection until it ends, and says why it ended.
///
/// `shutdown` completes, with the end of the grace period, when the server
/// begins to stop (§11.8): an idle connection then closes at once, and the
/// exchange in progress is told and closes the connection after its
/// response. What still runs when the grace period is over is abandoned; on
/// a worker with a drain, [`serve_drained`] lets it unwind instead. The
/// future returned is not `Send`: it runs on the worker that accepted the
/// connection (D5).
///
/// ```no_run
/// use std::future::pending;
/// use std::time::Instant;
///
/// use ryo_http::api::{ConnectionInfo, Handler, Scheme};
/// use ryo_http::limits::ConnectionConfig;
///
/// async fn accept(listener: tokio::net::TcpListener, handler: &impl Handler) {
///     let config = ConnectionConfig::default();
///     let (socket, peer) = listener.accept().await.unwrap();
///     let info = ConnectionInfo::new(1, peer, socket.local_addr().unwrap(), Scheme::Http);
///     let end = ryo_http::h1::serve(socket, &info, &config, handler, pending::<Instant>()).await;
///     println!("{end}");
/// }
/// ```
pub fn serve<'a, IO, H>(
    io: IO,
    conn: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    shutdown: impl Future<Output = Instant> + 'a,
) -> impl Future<Output = ConnectionEnd> + 'a
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    serve_with_prefix(io, &[], conn, config, handler, Lifecycle::own(shutdown))
}

/// Serves one HTTP/1.1 connection on its worker's drain until it ends, and
/// says why it ended: [`serve`], with shutdown as [`crate::shutdown`] runs
/// it (obligation 6 of the module).
///
/// `guard` counts the connection until the future completes. When stopping
/// begins an idle connection closes, after any request that had already
/// arrived; the exchange in progress runs on and closes the connection. Once
/// the grace period is over no answer is written, and the future completes
/// when the handler has unwound.
///
/// ```no_run
/// use ryo_http::api::{ConnectionInfo, Handler};
/// use ryo_http::limits::ConnectionConfig;
/// use ryo_http::shutdown::ConnectionGuard;
///
/// async fn after_accept(
///     socket: tokio::net::TcpStream,
///     info: &ConnectionInfo,
///     handler: &impl Handler,
///     guard: ConnectionGuard,
/// ) {
///     let config = ConnectionConfig::default();
///     let end = ryo_http::h1::serve_drained(socket, info, &config, handler, guard).await;
///     println!("{end}");
/// }
/// ```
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
    serve_with_prefix(io, &[], conn, config, handler, Lifecycle::drained(guard))
}

/// Serves a connection whose first bytes, `prefix`, were already read from
/// `io` (to tell HTTP/1.1 from HTTP/2), and which may already have heard of
/// a shutdown.
pub(crate) fn serve_with_prefix<'a, IO, H>(
    io: IO,
    prefix: &[u8],
    conn: &'a ConnectionInfo,
    config: &'a ConnectionConfig,
    handler: &'a H,
    life: Lifecycle<'a>,
) -> impl Future<Output = ConnectionEnd> + 'a
where
    IO: AsyncRead + AsyncWrite + Unpin + 'static,
    H: Handler,
{
    conn::Conn::new(io, prefix, conn, config, handler, life).run()
}
