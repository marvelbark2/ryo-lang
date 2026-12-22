//! A request body under its route's limit, and the same body read as it
//! arrives.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use bytes::Bytes;

use super::collect::Collect;
use crate::api::{Body, BodyError, ChunkStream, StreamError};

/// A request body admitted under its route's `max_body` (step 3 of §12.5) and
/// not read yet.
///
/// The three ways to read a body each consume it: [`collect`](Incoming::collect)
/// the whole, [`stream`](Incoming::stream) it to a handler, or hand the
/// [`Body`] itself to a parser with [`into_body`](Incoming::into_body). The
/// limit goes with it in every case. Dropping it unread tells the driver that
/// nobody wants the body.
#[derive(Debug)]
pub struct Incoming {
    body: Body,
}

impl Incoming {
    /// Admits `body` under `max_body` bytes, the route's option (§12.8).
    ///
    /// A declared length over the limit fails here with
    /// [`BodyError::TooLarge`], before any byte is read (and, in HTTP/1.1,
    /// before a client that waits for `100 Continue` sends any). A body
    /// without a declared length, or one that declares less than it sends, is
    /// held to the limit while it is read. A body of exactly `max_body` bytes
    /// is accepted.
    ///
    /// `body` is the request's own, which nobody has read from.
    pub fn admit(mut body: Body, max_body: u64) -> Result<Incoming, BodyError> {
        body.limit(max_body)?;
        Ok(Incoming { body })
    }

    /// The length the request declares, if it declares one.
    pub fn declared_length(&self) -> Option<u64> {
        self.body.declared_length()
    }

    /// Reads the body to its end and keeps it whole, for a decoder that needs
    /// all of it and for the runs of a retry (§19.3(3)).
    ///
    /// Dropping the future stops the reading and gives back what was
    /// collected.
    pub fn collect(self) -> Collect {
        Collect::new(self.body)
    }

    /// Reads the body as it arrives, for a `stream<bytes>` parameter
    /// (§12.4(8)).
    pub fn stream(self) -> IncomingStream {
        IncomingStream { body: self.body }
    }

    /// The body itself, its limit set, for a parser that pulls chunks and
    /// needs the body only once.
    pub fn into_body(self) -> Body {
        self.body
    }
}

/// A request body read as it arrives: one reader, one chunk at a time.
///
/// Each chunk is the buffer the driver read into, not a copy. The driver
/// reads from the connection only when a chunk is asked for, so the client is
/// held to the pace of the reader, and one chunk is in memory at a time.
/// Dropping the stream before its end closes it (§16.1(4)): the driver stops
/// reading.
///
/// It is also a [`ChunkStream`], so a body can be sent back as a response, or
/// put through anything that takes a response stream. Read that way, a
/// failure loses its [`BodyError`] and keeps its text.
#[derive(Debug)]
pub struct IncomingStream {
    body: Body,
}

impl IncomingStream {
    /// The next chunk, never empty; `None` at the body's end. A body that
    /// outgrows its limit yields what came before and then
    /// [`BodyError::TooLarge`]. A failure is reported again by every later
    /// read.
    pub fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        self.body.poll_chunk(cx)
    }

    /// A future of the next chunk.
    pub fn chunk(&mut self) -> NextIncoming<'_> {
        NextIncoming { stream: self }
    }

    /// The length the request declares, if it declares one.
    pub fn declared_length(&self) -> Option<u64> {
        self.body.declared_length()
    }

    /// The bytes read so far.
    pub fn received(&self) -> u64 {
        self.body.received()
    }
}

impl ChunkStream for IncomingStream {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, StreamError>>> {
        self.body
            .poll_chunk(cx)
            .map_err(|e| StreamError::new(e.to_string()))
    }
}

/// The future of [`IncomingStream::chunk`].
#[must_use = "futures do nothing unless polled"]
pub struct NextIncoming<'a> {
    stream: &'a mut IncomingStream,
}

impl Future for NextIncoming<'_> {
    type Output = Option<Result<Bytes, BodyError>>;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        self.stream.poll_chunk(cx)
    }
}

impl fmt::Debug for NextIncoming<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("NextIncoming").field(self.stream).finish()
    }
}
