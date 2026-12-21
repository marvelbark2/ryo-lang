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
//! | `head_bytes` | 16 KiB | Bytes of the request line and header lines as received, line ends included, from the request's first byte to its empty line | The decoded field list, counted as RFC 9113 §6.5.2 does (32 octets more per field), and advertised as `SETTINGS_MAX_HEADER_LIST_SIZE` | HTTP/1.1: refused, [`RefusalCause::HeadTooLarge`], nothing of the head offered, connection closed after the answer. HTTP/2: refused with the pseudo-header fields only, on the stream; the connection survives. A field block whose encoded size passes twice the limit and 1 KiB more is not decoded further: `GOAWAY(ENHANCE_YOUR_CALM)` |
//! | `headers` | 100 | Fields counted as the head is parsed | Fields after HPACK decoding | Refused, [`RefusalCause::TooManyHeaders`], with the request line or pseudo-header fields. HTTP/1.1 closes after the answer; HTTP/2 answers on the stream and the connection survives |
//! | `head_timeout` | 10 s | From a request's first byte (blank lines before it included) to its empty line | From the first byte of a `HEADERS` frame to the last byte of the frame that ends the field block; also the connection preface and the first `SETTINGS` | HTTP/1.1: refused, [`RefusalCause::HeadTimeout`], connection closed after the answer. HTTP/2: no stream exists to answer on, so the connection is closed |
//! | `idle_timeout` | 60 s | No request in progress | No stream in progress | Closed without an answer (HTTP/2: `GOAWAY` with `NO_ERROR` first) |
//! | `read_timeout` | 30 s | Each wait for the next body bytes | The same, for `DATA` | The body fails with [`BodyError::Timeout`](crate::api::BodyError::Timeout); the handler answers |
//! | `send_timeout` | 30 s | No response byte accepted by the socket | No send capacity granted to the stream | [`SendFailure::Timeout`](crate::api::SendFailure::Timeout). HTTP/1.1 closes; HTTP/2 resets the stream (`CANCEL`) |
//! | `send_buffer` | 64 KiB | A stream is polled for its next chunk once the one before is written; files are read in blocks of at most this size | Most DATA bytes queued for the socket across the connection; a stream gets send capacity again once the queue is below it | Back-pressure, never a failure |
//! | `unread_drain` | 64 KiB | Unread request body discarded after the response to keep the connection | Not used: a body still arriving after the response ends with `RST_STREAM(NO_ERROR)`, its bytes given back to the connection window | Past it, the connection closes after the response (`connection: close` when known in advance) |
//! | `streams` | 100 | Not used | `SETTINGS_MAX_CONCURRENT_STREAMS` | The stream is refused (`REFUSED_STREAM`) |
//! | `stream_window` | 256 KiB | Not used | `SETTINGS_INITIAL_WINDOW_SIZE`; window is given back as the handler takes chunks | Flow control, never a failure |
//! | `connection_window` | 1 MiB | Not used | The connection's receive window | Flow control, never a failure |
//! | `ping_interval` | 30 s | Not used | A `PING` once no frame has arrived for this long | |
//! | `ping_timeout` | 20 s | Not used | Longest wait for the `PING`'s acknowledgement | Connection closed |
//! | `pending_resets` | 20 | Not used | Streams reset by the client whose handlers are still unwinding (a stream reset before its exchange began is never handed to the handler) | Connection closed with `GOAWAY(ENHANCE_YOUR_CALM)` |
//!
//! A refusal ends an HTTP/1.1 connection after its answer, because the rest
//! of the head was not read or cannot be trusted (obligation 1 of the crate
//! root). An HTTP/2 refusal ends only its stream. A body over the route's
//! `max_body` is the handler's to refuse (step 3 of §12.5); the HTTP/1.1
//! connection then survives when no more than `unread_drain` is left
//! unread.
//!
//! # Built-in bounds that are not settable
//!
//! | Bound | Value | Why |
//! |---|---|---|
//! | [`LINGER`] | 2 s | After the last response of an HTTP/1.1 connection that closes, the write side is shut and arriving bytes are discarded for at most this long (and at most `unread_drain` bytes), so that unread request bytes do not make the kernel reset the connection before the client has read the response (RFC 9112 §9.6) |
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
//! - **An HTTP/2 head timeout on field blocks, not only an idle one.**
//!   Rather than accept a field block trickled for as long as the idle
//!   timeout allows, the driver times each field block (and each frame
//!   header) from its first byte and closes a connection whose block takes
//!   longer than `head_timeout`.
//! - **No "unlimited" value.** An `Option` per limit was rejected by the
//!   contract (every limit on, plan T-HT-03).

mod clock;
mod fanout;
mod pump;
mod wire;

pub(crate) use clock::Timer;
pub(crate) use fanout::Exchanges;
pub(crate) use pump::Pump;
pub(crate) use wire::{FieldError, check_field, with_date};

use std::fmt;
use std::io;
use std::time::Duration;

use crate::api::{ConnectionLimits, LimitsError, RefusalCause, TrustedProxies};

/// How long an HTTP/1.1 connection that closes after a response keeps
/// discarding what the client still sends, after shutting its write side.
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
    /// after the answer; or an HTTP/2 field block grew far past
    /// `head_bytes` (twice it and 1 KiB more, encoded), with no stream yet
    /// to answer on.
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
    /// handlers had not finished.
    ResetFlood,
    /// HTTP/2: a `PING` was not acknowledged within `ping_timeout`.
    PingTimeout,
    /// The connection was upgraded, and the upgraded stream has ended.
    Upgraded,
    /// Shutdown began; the connection closed between exchanges or after the
    /// last one.
    Shutdown,
    /// Shutdown's grace period ended with exchanges still in progress; they
    /// were abandoned.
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
            Self::ResetFlood => f.write_str("too many reset streams"),
            Self::PingTimeout => f.write_str("ping timeout"),
            Self::Upgraded => f.write_str("upgraded connection ended"),
            Self::Shutdown => f.write_str("shutdown"),
            Self::GraceExpired => f.write_str("shutdown grace period expired"),
            Self::Io(kind) => write!(f, "socket error: {kind}"),
        }
    }
}
