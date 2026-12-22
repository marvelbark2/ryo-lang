//! The limits every connection is held to, and the machinery the HTTP/1.1
//! ([`crate::h1`]) and HTTP/2 ([`crate::h2`]) drivers share to hold them
//! (T-HT-03).
//!
//! Every limit of [`ConnectionLimits`] is on by default and has no
//! "unlimited" setting. They are the implementation's documented limits in
//! the sense of §1.4. None is read from `ryo.toml`: §25.2 names no key for
//! them, so they are settable through [`ConnectionConfig`] only (SFI-15).
//!
//! # Each limit, where it is enforced, and what exceeding it does
//!
//! A refusal at step 1 of §12.5 goes to
//! [`Handler::refuse`](crate::api::Handler::refuse), which renders the
//! answer. The status is the handler's choice. The interim reading (SFI-10)
//! is 400 for [`RefusalCause::Malformed`], 431 for
//! [`RefusalCause::HeadTooLarge`] and [`RefusalCause::TooManyHeaders`], and
//! 408 for [`RefusalCause::HeadTimeout`]. The drivers' tests answer with
//! these statuses.
//!
//! | Limit | Default | HTTP/1.1 | HTTP/2 | When exceeded |
//! |---|---|---|---|---|
//! | `head_bytes` | 16 KiB | Bytes of the request line and header lines as received, line ends included, from the request's first byte to its empty line | The same request as an HTTP/1.1 head in origin form would take, counted by the driver once the h2 crate has decoded the block (the request line, `:authority` as a `host` line, `:protocol` as an `upgrade` line, each field as `name: value` and CRLF, the crumbs of a split `cookie` as the one line they make joined with `; `, the empty line; `:scheme` not counted). The h2 crate holds a higher ceiling, which it also advertises as `SETTINGS_MAX_HEADER_LIST_SIZE`: twice `head_bytes`, plus 32 octets for each of 2 × `headers` + 8 fields (39,424 bytes by default) | Refused, [`RefusalCause::HeadTooLarge`]. HTTP/1.1: the request line is offered when it arrived whole, the connection closes after the answer. HTTP/2: the request line (`:method`, `:path`) is offered, the answer goes on the stream and the connection survives; a block past the ceiling is answered 431 by the h2 crate itself (see the note below) |
//! | `headers` | 100 | Fields counted as the head is parsed | Fields after HPACK decoding, the crumbs of a split `cookie` (RFC 9113 §8.2.3) counted as one, and `:authority` counted as the `Host` line it stands for unless `host` is sent as well; the other pseudo-header fields are not counted | Refused, [`RefusalCause::TooManyHeaders`], with the request line or pseudo-header fields. HTTP/1.1 closes after the answer; HTTP/2 answers on the stream and the connection survives. Exception: HTTP/2 fields so many that the h2 crate's count (32 octets each besides name and value, each cookie crumb included) passes the ceiling of `head_bytes` before the driver counts them get the h2 crate's own 431 (see the note below): by default about twelve times `headers` in fields with one-letter names and empty values |
//! | `head_timeout` | 10 s | From a request's first byte (blank lines before it included) to its empty line | From the first byte of a `HEADERS` frame to the last byte of the frame that ends the field block; also the connection preface and the first `SETTINGS` | HTTP/1.1: refused, [`RefusalCause::HeadTimeout`], connection closed after the answer. HTTP/2: no stream exists to answer on, so the connection is closed |
//! | `idle_timeout` | 60 s | No request in progress | No stream in progress | Closed without an answer (HTTP/2: `GOAWAY` with `NO_ERROR` first) |
//! | `read_timeout` | 30 s | Each wait for the next body bytes | The same, for `DATA` | The body fails with [`BodyError::Timeout`](crate::api::BodyError::Timeout); the handler answers |
//! | `send_timeout` | 30 s | No response byte accepted by the socket | No send capacity granted to the stream. After the last exchange of a connection that a shutdown closes: no byte accepted by the socket, no window given back and no `PING` acknowledged | [`SendFailure::Timeout`](crate::api::SendFailure::Timeout). HTTP/1.1 closes; HTTP/2 resets the stream (`CANCEL`). A connection that a shutdown closes ends: as [`ConnectionEnd::SendTimeout`] while bytes are still to be written, and otherwise [`LINGER`] later, as [`ConnectionEnd::Shutdown`] |
//! | `send_buffer` | 64 KiB | A stream is polled for its next chunk once the one before is written; files are read in blocks of at most this size | The h2 crate's per-stream send buffer; a stream is polled again once the buffer is below it | Back-pressure, never a failure |
//! | `unread_drain` | 64 KiB | Unread request body discarded after the response to keep the connection | Not used: the h2 crate ends the stream with `RST_STREAM(NO_ERROR)` | Past it, the connection closes after the response (`connection: close` when known in advance) |
//! | `streams` | 100 | Not used | `SETTINGS_MAX_CONCURRENT_STREAMS` | The h2 crate refuses the stream (`REFUSED_STREAM`). Upgraded streams still held, those the client has left included: at most twice this; past it `GOAWAY(ENHANCE_YOUR_CALM)`, [`ConnectionEnd::ResetFlood`] |
//! | `stream_window` | 256 KiB | Not used | `SETTINGS_INITIAL_WINDOW_SIZE`; window is given back as the handler takes chunks | Flow control, never a failure |
//! | `connection_window` | 1 MiB | Not used | The connection's receive window | Flow control, never a failure |
//! | `ping_interval` | 30 s | Not used | A `PING` once no frame has arrived for this long | |
//! | `ping_timeout` | 20 s | Not used | Longest wait for the `PING`'s acknowledgement | Connection closed |
//! | `pending_resets` | 20 | Not used | Streams reset by the client whose handlers are still unwinding; also the h2 crate's limit on reset streams not yet accepted | Connection closed with `GOAWAY(ENHANCE_YOUR_CALM)`: [`ConnectionEnd::ResetFlood`] for the driver's count, [`ConnectionEnd::Abuse`] for the h2 crate's |
//!
//! A refusal ends an HTTP/1.1 connection after its answer, because the rest
//! of the head was not read or cannot be trusted (obligation 1 of the crate
//! root). An HTTP/2 refusal ends only its stream. A body over the route's
//! `max_body` is the handler's to refuse (step 3 of §12.5); the HTTP/1.1
//! connection then survives when no more than `unread_drain` is left
//! unread.
//!
//! Note on `head_bytes` over HTTP/2 (D-37): the driver checks `head_bytes`
//! itself, by HTTP/1.1's measure, so that an oversized head reaches
//! [`Handler::refuse`](crate::api::Handler::refuse) like every other step-1
//! failure. The limit the h2 crate both advertises and enforces is the
//! higher ceiling of the table, chosen so that every head within
//! `head_bytes` and `headers`, its cookie split into at most `headers`
//! crumbs, stays below it. A block past the ceiling ends in one of three
//! ways, none of which reaches the handler:
//!
//! - the h2 crate answers 431 itself (no body, no header of §13.4) and the
//!   connection survives; that 431 is the one refusal the handler does not
//!   render;
//! - at four times the ceiling, the h2 crate closes the connection with
//!   `GOAWAY(ENHANCE_YOUR_CALM)` ([`ConnectionEnd::Abuse`]);
//! - once a block is past the ceiling, the h2 crate decodes the rest only
//!   to keep HPACK in step, and if what it could not yet decode (a field
//!   still unfinished) and the next `CONTINUATION` frame together pass the
//!   ceiling, it closes the connection with `GOAWAY(COMPRESSION_ERROR)`
//!   ([`ConnectionEnd::ProtocolError`]). A field larger than the ceiling,
//!   sent across `CONTINUATION` frames after the block is past it, ends so.
//!
//! Because the h2 crate decodes a block up to the ceiling before the driver
//! measures it, what one stream's head may hold in memory is bounded by the
//! ceiling, not by `head_bytes`.
//!
//! The driver's measure is HTTP/1.1's, so a head means the same size over
//! both protocols, cookies included (D-39): a client may split `cookie`
//! into crumbs over HTTP/2 (RFC 9113 §8.2.3), each a field of its own, and
//! the driver counts them as the one field and the one line that HTTP/1.1
//! carries, their values joined with `; `. The handler gets that joined
//! value as one `cookie` field, over HTTP/2 as over HTTP/1.1. One case
//! still differs: a cookie in more crumbs than `headers`, within both
//! limits, may pass the ceiling, because the h2 crate counts every crumb
//! with 38 octets besides its value. The request then ends in one of the
//! ways above, as a rule the h2 crate's own 431, where the same cookie on
//! one line is served over HTTP/1.1. By default that takes from about 560
//! crumbs in a head with many other fields to about 640 in one with few.
//!
//! A `#fragment` in `:path`, which RFC 9113 §8.3.1 has no place for, is
//! dropped by the http crate before the driver sees the target, so over
//! HTTP/2 it is neither counted nor refused; HTTP/1.1 refuses it as
//! malformed. The ceiling bounds its bytes, and the handler never sees them.
//!
//! The h2 crate also resets, with `PROTOCOL_ERROR` and before any stream
//! reaches the driver, a request that RFC 9113 §8.1.1 calls malformed: a
//! pseudo-header field missing, repeated or after a regular field,
//! a connection-specific field (`connection`, `keep-alive`,
//! `proxy-connection`, `transfer-encoding`, `upgrade`, `te` other than
//! `trailers`), differing or unparsable `content-length` values, or DATA
//! that contradicts `content-length`. These are stream errors, which RFC
//! 9113 lets a server answer without a response; they are resets, not
//! answers, and the handler sees none of them. (An unknown pseudo-header
//! field is a connection error in the h2 crate: `GOAWAY(PROTOCOL_ERROR)`.)
//!
//! # Built-in bounds that are not settable
//!
//! | Bound | Value | Why |
//! |---|---|---|
//! | [`LINGER`] | 2 s | After the last response of an HTTP/1.1 connection that closes, the write side is shut and arriving bytes are discarded for at most this long (and at most `unread_drain` bytes), so that unread request bytes do not make the kernel reset the connection before the client has read the response (RFC 9112 §9.6). HTTP/2: what a closing connection gives its client to acknowledge the `PING` or to close, after a shutdown beyond the time that reading its responses may take; and how long after the `GOAWAY` of a shutdown new streams are served, those read later without the `PING` acknowledged being reset with `REFUSED_STREAM` (module [`h2`](crate::h2), section Closing) |
//! | Slowest reader | 2 KiB/s | HTTP/2: how fast a client is taken to read, at the least, when a connection that a shutdown closes reckons how long to wait for it. Once the kernel has the last byte, nothing but time tells a slow client from one that has stopped reading |
//! | One turn's reading | 64 KiB, or 32 reads | HTTP/2: after how much one turn of a connection's loop stops reading, until the worker's other tasks have had their turn, so that a client that sends without a pause holds up neither the exchanges, nor the timers behind these limits, nor what is to be written |
//! | [`CHUNK_LINE_MAX`] | 4 KiB | Longest chunk-size line, extensions included, and longest trailer line, of a chunked request body |
//! | [`BODY_READ`] | 64 KiB | Most bytes read from an HTTP/1.1 socket at once while a body is read: the size of the chunks the handler receives |
//!
//! # Design notes, and the alternatives rejected
//!
//! - **One configuration value, validated once.** [`ConnectionConfig`]
//!   holds the limits and the trusted proxies, checked when it is made, so a
//!   driver never meets a limit of zero. Passing the two separately to every
//!   driver call was rejected: each driver would validate again.
//! - **Limits as built-in defaults, not keys.** The plan promised a
//!   `ryo.toml` key for each limit. §25.2 names none and refuses unknown
//!   keys, so inventing keys was rejected (SFI-15). The keys the
//!   specification should add are reported by T-HT-03.
//! - **An HTTP/2 head timeout from the frames, not from the h2 crate.** The
//!   h2 crate assembles field blocks without a time limit. Rather than
//!   accept a field block trickled for as long as the idle timeout allows,
//!   the driver watches frame boundaries as bytes are read (nine-byte frame
//!   headers only, nothing decoded twice) and closes a connection whose field
//!   block takes longer than `head_timeout`.
//! - **No "unlimited" value.** An `Option` per limit was rejected by the
//!   contract (every limit on, plan T-HT-03).

mod clock;
mod fanout;
mod pump;
mod wire;

pub(crate) use clock::Timer;
pub(crate) use fanout::Exchanges;
pub(crate) use pump::Pump;
pub(crate) use wire::{FieldError, check_field, date_value, with_date};

use std::fmt;
use std::io;
use std::time::Duration;

use crate::api::{ConnectionLimits, LimitsError, RefusalCause, TrustedProxies};

/// How long an HTTP/1.1 connection that closes after a response keeps
/// discarding what the client still sends, after shutting its write side.
///
/// Over HTTP/2, how long a closing connection waits for its client, after a
/// shutdown beyond the time that reading its responses may take; and how
/// long after the `GOAWAY` of a shutdown new streams are served (module
/// [`h2`](crate::h2), section Closing).
pub const LINGER: Duration = Duration::from_secs(2);

/// Longest chunk-size line (with extensions) and longest trailer line of a
/// chunked HTTP/1.1 request body.
pub const CHUNK_LINE_MAX: usize = 4 * 1024;

/// Most bytes read from an HTTP/1.1 socket at once while a request body is
/// read.
pub const BODY_READ: usize = 64 * 1024;

/// The limits and the trusted proxies of the connections a listener accepts,
/// checked once.
///
/// ```
/// use std::time::Duration;
/// use ryo_http::api::{ConnectionLimits, TrustedProxies};
/// use ryo_http::limits::ConnectionConfig;
///
/// let mut limits = ConnectionLimits::default();
/// limits.head_timeout = Duration::from_secs(5);
/// let config = ConnectionConfig::new(limits, TrustedProxies::none()).unwrap();
/// assert_eq!(config.limits().head_timeout, Duration::from_secs(5));
///
/// let mut zero = ConnectionLimits::default();
/// zero.streams = 0;
/// assert!(ConnectionConfig::new(zero, TrustedProxies::none()).is_err());
/// ```
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConnectionConfig {
    limits: ConnectionLimits,
    proxies: TrustedProxies,
}

impl ConnectionConfig {
    /// A configuration, once every limit has been checked
    /// ([`ConnectionLimits::validate`]).
    pub fn new(
        limits: ConnectionLimits,
        proxies: TrustedProxies,
    ) -> Result<ConnectionConfig, LimitsError> {
        limits.validate()?;
        Ok(ConnectionConfig { limits, proxies })
    }

    /// The limits.
    pub fn limits(&self) -> &ConnectionLimits {
        &self.limits
    }

    /// `server.trusted_proxies`.
    pub fn proxies(&self) -> &TrustedProxies {
        &self.proxies
    }
}

/// Why a connection ended: what a driver returns, for the listener's logs
/// and counters. More reasons may be added, so a `match` keeps a wildcard
/// arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum ConnectionEnd {
    /// The client closed the connection while no exchange was in progress.
    Closed,
    /// No request was in progress for `idle_timeout`.
    IdleTimeout,
    /// A request head did not arrive in full within `head_timeout`. Over
    /// HTTP/1.1 the refusal was answered first.
    HeadTimeout,
    /// An HTTP/1.1 request was refused at step 1 and the connection closed
    /// after the answer.
    Refused(RefusalCause),
    /// The connection closed after a complete exchange because the exchange
    /// required it: the client asked (`connection: close`, or HTTP/1.0
    /// without keep-alive), more than `unread_drain` of a body was left
    /// unread, the response was delimited by the close, or the handler did
    /// not answer.
    Finished,
    /// The client went away while an exchange was in progress.
    PeerGone,
    /// The client accepted no response bytes for `send_timeout`.
    SendTimeout,
    /// The client broke the protocol: a malformed chunked body, or an HTTP/2
    /// connection error.
    ProtocolError,
    /// HTTP/2: the client reset more than `pending_resets` streams whose
    /// handlers had not finished, or left more upgraded streams behind than
    /// twice `streams` allows (the driver's own counts).
    ResetFlood,
    /// HTTP/2: one of the h2 crate's own guards closed the connection with
    /// `GOAWAY(ENHANCE_YOUR_CALM)`: more than `pending_resets` streams reset
    /// before they were accepted, too many streams the client made fail, a
    /// flood of `CONTINUATION` frames, or a field block far past the h2
    /// crate's ceiling. The crate does not say which.
    Abuse,
    /// HTTP/2: a `PING` was not acknowledged within `ping_timeout`.
    PingTimeout,
    /// The connection was upgraded, and the upgraded stream has ended.
    Upgraded,
    /// Shutdown began; the connection closed between exchanges or after the
    /// last one.
    Shutdown,
    /// Shutdown's grace period ended with exchanges still in progress, or,
    /// over HTTP/2, while the client might still have to read part of a
    /// response that was incomplete when stopping began, or to a request
    /// accepted after that. On a worker's drain the exchanges were cancelled
    /// and left to unwind; without one they were abandoned.
    GraceExpired,
    /// The socket failed.
    Io(io::ErrorKind),
}

impl fmt::Display for ConnectionEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Closed => f.write_str("closed by the client"),
            Self::IdleTimeout => f.write_str("idle timeout"),
            Self::HeadTimeout => f.write_str("request head timeout"),
            Self::Refused(c) => write!(f, "request refused ({c:?})"),
            Self::Finished => f.write_str("closed after the exchange"),
            Self::PeerGone => f.write_str("the client went away during an exchange"),
            Self::SendTimeout => f.write_str("send timeout"),
            Self::ProtocolError => f.write_str("protocol error"),
            Self::ResetFlood => f.write_str("too many streams left behind"),
            Self::Abuse => f.write_str("closed by the HTTP/2 library's abuse guard"),
            Self::PingTimeout => f.write_str("ping timeout"),
            Self::Upgraded => f.write_str("upgraded connection ended"),
            Self::Shutdown => f.write_str("shutdown"),
            Self::GraceExpired => f.write_str("shutdown grace period expired"),
            Self::Io(kind) => write!(f, "socket error: {kind}"),
        }
    }
}
