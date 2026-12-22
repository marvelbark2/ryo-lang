//! An HTTP/1.1 connection after `101 Switching Protocols`: the socket as a
//! two-way stream of chunks ([`UpgradedIo`]), for T-HT-06's WebSocket frames.
//!
//! Bytes the client sent after its handshake, already in the read buffer,
//! are the stream's first bytes. A chunk read is a view of the read buffer,
//! which is used again once the chunk is dropped: 4 KiB, or 64 KiB while so
//! much arrives (`Wire::poll_read_upgraded`). Outgoing chunks queue up to
//! `send_buffer` bytes (one chunk may pass it, as the trait allows) and are
//! written with vectored writes, without a copy.

use std::collections::VecDeque;
use std::io;
use std::pin::Pin;
use std::task::{Context, Poll, ready};

use bytes::Bytes;
use tokio::io::{AsyncRead, AsyncWrite};

use super::io::{Party, Shared, Wire, with_wire};
use super::write::Out;
use crate::api::UpgradedIo;
use crate::limits::BODY_READ;

/// The upgraded stream of one HTTP/1.1 connection.
pub(crate) struct Stream<IO> {
    wire: Shared<IO>,
    queue: VecDeque<Bytes>,
    out: Out,
    /// Bytes queued or being written, not yet accepted by the socket.
    queued: usize,
    limit: usize,
    shut: bool,
}

impl<IO> Stream<IO> {
    pub(crate) fn new(wire: Shared<IO>, limit: usize) -> Stream<IO> {
        with_wire(&wire, Wire::upgrade);
        Stream {
            wire,
            queue: VecDeque::new(),
            out: Out::new(),
            queued: 0,
            limit,
            shut: false,
        }
    }
}

impl<IO: AsyncWrite + Unpin> Stream<IO> {
    /// Writes queued chunks until the queue is empty (`all`) or below the
    /// limit.
    fn poll_drain(&mut self, cx: &mut Context<'_>, all: bool) -> Poll<io::Result<()>> {
        loop {
            if !all && self.queued < self.limit {
                return Poll::Ready(Ok(()));
            }
            if self.out.is_empty() {
                match self.queue.pop_front() {
                    Some(chunk) => self.out.bytes(chunk),
                    None => return Poll::Ready(Ok(())),
                }
            }
            let out = &mut self.out;
            let n = ready!(with_wire(&self.wire, |w| {
                if let Some(kind) = w.error {
                    return Poll::Ready(Err(io::Error::from(kind)));
                }
                out.poll_write(&mut w.io, cx)
            }))?;
            self.queued -= n;
        }
    }
}

impl<IO: AsyncRead + AsyncWrite + Unpin> UpgradedIo for Stream<IO> {
    fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        with_wire(&self.wire, |w| {
            loop {
                if !w.rbuf.is_empty() {
                    let n = w.rbuf.len();
                    return Poll::Ready(Some(Ok(w.take(n))));
                }
                match ready!(w.poll_fill(Party::Reader, cx, BODY_READ, BODY_READ)) {
                    Ok(0) => return Poll::Ready(None),
                    Ok(_) => {}
                    Err(e) => return Poll::Ready(Some(Err(e))),
                }
            }
        })
    }

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if self.shut {
            return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
        }
        self.poll_drain(cx, false)
    }

    fn send(&mut self, chunk: Bytes) -> io::Result<()> {
        if self.shut {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        if !chunk.is_empty() {
            self.queued += chunk.len();
            self.queue.push_back(chunk);
        }
        Ok(())
    }

    fn poll_flush(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        ready!(self.poll_drain(cx, true))?;
        with_wire(&self.wire, |w| Pin::new(&mut w.io).poll_flush(cx))
    }

    fn poll_close(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.shut {
            ready!(self.poll_flush(cx))?;
            ready!(with_wire(&self.wire, |w| Pin::new(&mut w.io).poll_shutdown(cx)))?;
            self.shut = true;
        }
        Poll::Ready(Ok(()))
    }
}

impl<IO> Drop for Stream<IO> {
    fn drop(&mut self) {
        // The connection waits for this: it ends the exchange once the
        // stream is gone.
        with_wire(&self.wire, |w| w.leave(Party::Reader));
    }
}

impl<IO> std::fmt::Debug for Stream<IO> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stream")
            .field("queued", &self.queued)
            .field("shut", &self.shut)
            .finish()
    }
}
