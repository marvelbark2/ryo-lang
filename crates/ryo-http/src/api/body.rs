//! The request body: a declared length and a pull interface over chunks the
//! driver owns.
//!
//! Chunks are [`Bytes`]: reference-counted slices of the buffers the driver
//! read into. A chunk reaches the handler as the same allocation the driver
//! filled; nothing here copies it. A body that is needed whole (by a decoder,
//! or for the retry of §19.3(3)) is gathered above this interface into one
//! contiguous buffer: [`Incoming::collect`](crate::body::Incoming::collect).

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;

/// The driver's side of a request body: one exchange's chunks as they
/// arrive.
///
/// Rules for implementers:
///
/// - `poll_chunk` yields `Some(Ok(chunk))` for each chunk, `None` at the
///   end, or `Some(Err(e))` once on failure, after which it is not polled
///   again. Empty chunks are allowed and skipped by [`Body`].
/// - The end is the source's to say, also for a declared length: once the
///   declared bytes have been taken, [`Body`] polls the source once more,
///   when the handler asks again, and anything but the end (bytes, or a
///   failure) is reported. An HTTP/1.1 source answers `None` at once from
///   its own count and never reads into the next request; an HTTP/2 or
///   HTTP/3 source answers at the end of the stream (`END_STREAM`, or the
///   QUIC stream's FIN), so DATA beyond `content-length` becomes
///   [`BodyError::Malformed`] (RFC 9113 §8.1.1, RFC 9114 §4.1.2). A source
///   with a declared length of 0 is polled the same way; for it the driver
///   need not send `100 Continue` (RFC 9110 §10.1.1). An HTTP/1.1 request
///   that has no body at all is given [`Body::empty`], without a source.
/// - It applies back-pressure: it reads from the connection only when polled
///   (HTTP/1.1), or releases flow-control capacity only for chunks it has
///   yielded (HTTP/2, HTTP/3). A body nobody reads costs at most the
///   driver's read buffer or one stream window.
/// - The first poll is what sends `100 Continue` to a client that asked for
///   it, so a request refused from its declared length is never invited to
///   send its body.
/// - Dropping the source means the rest is unwanted: an HTTP/1.1 driver
///   discards at most `ConnectionLimits::unread_drain` bytes and otherwise
///   closes the connection after the response; HTTP/2 and HTTP/3 reset the
///   stream once the response is complete.
/// - A wait longer than `ConnectionLimits::read_timeout` yields
///   [`BodyError::Timeout`].
pub trait BodySource {
    /// The next chunk, the end, or the failure.
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>>;
}

impl<S: BodySource + ?Sized> BodySource for Box<S> {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        (**self).poll_chunk(cx)
    }
}

/// Why a body could not be read to its end. More reasons may be added, so
/// a `match` keeps a wildcard arm.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum BodyError {
    /// The body is longer than the limit the handler set (`max_body`,
    /// §12.5(3), `PayloadTooLarge`). Reported before any chunk is read when
    /// the declared length already exceeds it.
    TooLarge {
        /// The limit.
        limit: u64,
    },
    /// The framing is broken: a bad chunked encoding, or more bytes than the
    /// declared length.
    Malformed,
    /// The client stopped before the end: the connection closed, the stream
    /// was reset, or fewer bytes than declared arrived.
    Incomplete,
    /// No byte arrived for `ConnectionLimits::read_timeout`.
    Timeout,
}

impl fmt::Display for BodyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TooLarge { limit } => write!(f, "the body is larger than {limit} bytes"),
            Self::Malformed => f.write_str("the body's framing is malformed"),
            Self::Incomplete => f.write_str("the body ended before its end"),
            Self::Timeout => f.write_str("the body stopped arriving"),
        }
    }
}

impl std::error::Error for BodyError {}

enum Repr {
    Empty,
    Full(Option<Bytes>),
    Source(Box<dyn BodySource>),
}

enum State {
    Open,
    Done,
    Failed(BodyError),
}

/// A request body, as the handler reads it.
///
/// `Body` enforces, whatever the driver: the declared length (more bytes is
/// [`BodyError::Malformed`], fewer is [`BodyError::Incomplete`]); the limit
/// set by [`Body::limit`]; that no chunk is empty; and that a failure is
/// sticky. On any failure the source is dropped at once, which tells the
/// driver to stop reading.
///
/// A body with a declared length ends when its source says so, not when the
/// count is reached: the read after the last declared byte polls the source
/// once more, so that bytes beyond the declared length are reported rather
/// than ignored. A handler that stops reading at the declared length never
/// makes that read; the driver still refuses the excess on its side (an
/// HTTP/2 or HTTP/3 stream is reset).
pub struct Body {
    repr: Repr,
    declared: Option<u64>,
    received: u64,
    limit: Option<u64>,
    state: State,
}

impl Body {
    /// A request without a body (declared length 0).
    pub fn empty() -> Body {
        Body {
            repr: Repr::Empty,
            declared: Some(0),
            received: 0,
            limit: None,
            state: State::Done,
        }
    }

    /// A body that arrived whole with the head, as one chunk.
    ///
    /// Its [`declared_length`](Body::declared_length) is the chunk's length,
    /// whether or not the request declared one: the driver has already read
    /// the whole body and checked it against any declared length (a body
    /// sent chunked, or in DATA frames without `content-length`, is known
    /// complete here). A driver that has not read to the end uses
    /// [`Body::from_source`], which keeps the declared length as received.
    pub fn full(bytes: Bytes) -> Body {
        let declared = Some(bytes.len() as u64);
        let (repr, state) = if bytes.is_empty() {
            (Repr::Empty, State::Done)
        } else {
            (Repr::Full(Some(bytes)), State::Open)
        };
        Body {
            repr,
            declared,
            received: 0,
            limit: None,
            state,
        }
    }

    /// A body that arrives from `source`. `declared` is the length the
    /// request states (`Content-Length`), or `None` when it states none
    /// (chunked, or HTTP/2 and HTTP/3 without the field).
    ///
    /// The source is polled to its end even when `declared` is `Some(0)`, so
    /// that bytes sent against a declared length of 0 are reported
    /// ([`BodyError::Malformed`]); a request known to have no body at all is
    /// given [`Body::empty`] instead.
    pub fn from_source(declared: Option<u64>, source: impl BodySource + 'static) -> Body {
        Body {
            repr: Repr::Source(Box::new(source)),
            declared,
            received: 0,
            limit: None,
            state: State::Open,
        }
    }

    /// The length the request declares, if it declares one.
    pub fn declared_length(&self) -> Option<u64> {
        self.declared
    }

    /// Bytes delivered to the handler so far.
    pub fn received(&self) -> u64 {
        self.received
    }

    /// The limit in force, if one was set.
    pub fn current_limit(&self) -> Option<u64> {
        self.limit
    }

    /// Whether the body has ended or failed: true only once a read has
    /// returned the end or a failure (or [`Body::limit`] failed). A body
    /// whose declared bytes have all arrived is not finished until the read
    /// that asks the source for its end.
    pub fn is_finished(&self) -> bool {
        !matches!(self.state, State::Open)
    }

    /// Sets the largest body accepted (step 3 of §12.5). A second call can
    /// only lower it. If the declared length, or what was already received,
    /// exceeds the limit, the body fails now with
    /// [`BodyError::TooLarge`] and nothing more is read.
    pub fn limit(&mut self, max: u64) -> Result<(), BodyError> {
        let max = self.limit.map_or(max, |old| old.min(max));
        self.limit = Some(max);
        let err = BodyError::TooLarge { limit: max };
        if let State::Failed(e) = self.state {
            return Err(e);
        }
        if self.declared.is_some_and(|d| d > max) || self.received > max {
            self.fail(err);
            return Err(err);
        }
        Ok(())
    }

    fn fail(&mut self, e: BodyError) {
        self.state = State::Failed(e);
        self.repr = Repr::Empty;
    }

    /// The next chunk: never empty, at most the declared length and the limit
    /// in total. `None` at the end, which for a declared length is the
    /// source's end once every declared byte has arrived; after a failure,
    /// the same failure again.
    pub fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        match self.state {
            State::Done => return Poll::Ready(None),
            State::Failed(e) => return Poll::Ready(Some(Err(e))),
            State::Open => {}
        }
        loop {
            let next = match &mut self.repr {
                Repr::Empty => None,
                Repr::Full(b) => b.take().map(Ok),
                Repr::Source(s) => match s.poll_chunk(cx) {
                    Poll::Pending => return Poll::Pending,
                    Poll::Ready(r) => r,
                },
            };
            match next {
                None => {
                    if self.declared.is_some_and(|d| self.received < d) {
                        self.fail(BodyError::Incomplete);
                        return Poll::Ready(Some(Err(BodyError::Incomplete)));
                    }
                    self.state = State::Done;
                    self.repr = Repr::Empty;
                    return Poll::Ready(None);
                }
                Some(Err(e)) => {
                    self.fail(e);
                    return Poll::Ready(Some(Err(e)));
                }
                Some(Ok(chunk)) if chunk.is_empty() => continue,
                Some(Ok(chunk)) => {
                    let total = self.received.saturating_add(chunk.len() as u64);
                    if self.declared.is_some_and(|d| total > d) {
                        self.fail(BodyError::Malformed);
                        return Poll::Ready(Some(Err(BodyError::Malformed)));
                    }
                    if let Some(limit) = self.limit
                        && total > limit
                    {
                        let e = BodyError::TooLarge { limit };
                        self.fail(e);
                        return Poll::Ready(Some(Err(e)));
                    }
                    // At the declared total the body stays open: the next
                    // read asks the source for its end, and more bytes then
                    // are `Malformed` (the check above).
                    self.received = total;
                    return Poll::Ready(Some(Ok(chunk)));
                }
            }
        }
    }

    /// A future of the next chunk; see [`Body::poll_chunk`].
    pub fn chunk(&mut self) -> NextChunk<'_> {
        NextChunk { body: self }
    }
}

impl fmt::Debug for Body {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let state = match self.state {
            State::Open => "open",
            State::Done => "done",
            State::Failed(_) => "failed",
        };
        f.debug_struct("Body")
            .field("declared", &self.declared)
            .field("received", &self.received)
            .field("limit", &self.limit)
            .field("state", &state)
            .finish()
    }
}

/// The future of [`Body::chunk`].
#[derive(Debug)]
#[must_use = "futures do nothing unless polled"]
pub struct NextChunk<'a> {
    body: &'a mut Body,
}

impl Future for NextChunk<'_> {
    type Output = Option<Result<Bytes, BodyError>>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.body.poll_chunk(cx)
    }
}
