//! Per-connection limits: what a driver enforces on every connection before
//! and while a handler runs.
//!
//! Every limit is on by default (plan T-HT-03); there is no "unlimited". The
//! defaults are the transport's starting values: T-HT-03 enforces them in
//! `limits/` and may tune them by measurement, recording the change. The
//! route's `max_body` (§12.8) is not here: it is known only once a route has
//! matched, and is set on the body with [`Body::limit`](super::Body::limit).
//! §25.2 names no key for any of these, and unknown keys are errors there, so
//! none is read from `ryo.toml` until the specification names one.

use std::fmt;
use std::time::Duration;

/// The limits of one connection.
///
/// Fields are public and the struct is `#[non_exhaustive]`: start from
/// [`ConnectionLimits::default`] and assign, so that a limit added later
/// changes no caller.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ConnectionLimits {
    /// Largest request head, in bytes: the request line and every header
    /// field line, as HTTP/1.1 carries them. Over HTTP/2 the driver measures
    /// the decoded head the same way (pseudo-header fields as the request
    /// line and a `host` line, a `cookie` in crumbs as one line). HTTP/2's
    /// `SETTINGS_MAX_HEADER_LIST_SIZE` is not this limit but a higher
    /// ceiling derived from it and from `headers` (see [`crate::limits`]).
    pub head_bytes: u32,
    /// Most header fields in one request head.
    pub headers: u32,
    /// Longest time from a request's first byte to the end of its head: the
    /// guard against a request trickled in byte by byte.
    pub head_timeout: Duration,
    /// Longest time an idle connection (no request in progress) stays open.
    pub idle_timeout: Duration,
    /// Longest wait for the next bytes of a body the handler is reading
    /// ([`BodyError::Timeout`](super::BodyError::Timeout)).
    pub read_timeout: Duration,
    /// Longest time a client may accept no response bytes before the
    /// connection is dropped ([`SendFailure::Timeout`](super::SendFailure::Timeout)).
    pub send_timeout: Duration,
    /// Response bytes buffered for one exchange beyond what the client has
    /// accepted; a stream is not polled again until there is room.
    pub send_buffer: u32,
    /// Unread request body an HTTP/1.1 connection discards after the
    /// response to stay open; past this it closes.
    pub unread_drain: u32,
    /// Most concurrent streams of an HTTP/2 or HTTP/3 connection
    /// (`SETTINGS_MAX_CONCURRENT_STREAMS`). Over HTTP/2, twice as many
    /// upgraded streams may be held at once, those the client has left
    /// included; past that the connection is closed.
    pub streams: u32,
    /// Initial receive window of each HTTP/2 stream, in bytes: how much body a
    /// client may send ahead of the handler's reading.
    pub stream_window: u32,
    /// Receive window of an HTTP/2 connection, in bytes.
    pub connection_window: u32,
    /// Interval of keep-alive pings on an idle HTTP/2 or HTTP/3 connection.
    pub ping_interval: Duration,
    /// Longest wait for a ping's answer before the connection is closed.
    pub ping_timeout: Duration,
    /// Streams a client may reset before their handlers finish (`serve` or
    /// `refuse` alike), on one connection, before the connection is closed
    /// (the rapid-reset flood).
    pub pending_resets: u32,
}

impl Default for ConnectionLimits {
    fn default() -> ConnectionLimits {
        ConnectionLimits {
            head_bytes: 16 * 1024,
            headers: 100,
            head_timeout: Duration::from_secs(10),
            idle_timeout: Duration::from_secs(60),
            read_timeout: Duration::from_secs(30),
            send_timeout: Duration::from_secs(30),
            send_buffer: 64 * 1024,
            unread_drain: 64 * 1024,
            streams: 100,
            stream_window: 256 * 1024,
            connection_window: 1024 * 1024,
            ping_interval: Duration::from_secs(30),
            ping_timeout: Duration::from_secs(20),
            pending_resets: 20,
        }
    }
}

/// A limit that cannot be enforced as set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LimitsError {
    field: &'static str,
    rule: &'static str,
}

impl LimitsError {
    /// The field at fault.
    pub fn field(&self) -> &'static str {
        self.field
    }
}

impl fmt::Display for LimitsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "connection limit `{}` {}", self.field, self.rule)
    }
}

impl std::error::Error for LimitsError {}

/// RFC 9113 §6.5.2 and §6.9.1: the smallest connection window, and the
/// largest window of all.
const MIN_WINDOW: u32 = 65_535;
const MAX_WINDOW: u32 = (1 << 31) - 1;

impl ConnectionLimits {
    /// Checks that every limit is on and within what the protocols allow.
    pub fn validate(&self) -> Result<(), LimitsError> {
        let err = |field, rule| Err(LimitsError { field, rule });
        let durations = [
            ("head_timeout", self.head_timeout),
            ("idle_timeout", self.idle_timeout),
            ("read_timeout", self.read_timeout),
            ("send_timeout", self.send_timeout),
            ("ping_interval", self.ping_interval),
            ("ping_timeout", self.ping_timeout),
        ];
        if let Some((field, _)) = durations.iter().find(|(_, d)| d.is_zero()) {
            return err(field, "must be longer than zero");
        }
        let counts = [
            ("head_bytes", self.head_bytes),
            ("headers", self.headers),
            ("send_buffer", self.send_buffer),
            ("streams", self.streams),
            ("stream_window", self.stream_window),
            ("pending_resets", self.pending_resets),
        ];
        if let Some((field, _)) = counts.iter().find(|(_, n)| *n == 0) {
            return err(field, "must be at least 1");
        }
        if self.stream_window > MAX_WINDOW {
            return err("stream_window", "must be at most 2^31 - 1");
        }
        if !(MIN_WINDOW..=MAX_WINDOW).contains(&self.connection_window) {
            return err("connection_window", "must be between 65,535 and 2^31 - 1");
        }
        Ok(())
    }
}
