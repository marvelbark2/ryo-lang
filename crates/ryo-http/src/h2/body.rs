//! An HTTP/2 stream's request body ([`Source`]) and, after an extended
//! `CONNECT` was accepted, the stream as a two-way byte stream
//! ([`Stream`]).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::io;
use std::rc::Rc;
use std::task::{Context, Poll, Waker, ready};
use std::time::{Duration, Instant};

use bytes::Bytes;
use h2::{Reason, RecvStream, SendStream};

use super::live::StreamHandle;
use crate::api::{BodyError, BodySource, UpgradedIo};
use crate::limits::Timer;

/// The `100 Continue` of one exchange, asked for by the body's first poll
/// and sent by the exchange, which holds the stream's response handle.
#[derive(Debug, Default)]
pub(crate) struct Interim {
    asked: Cell<bool>,
    sent: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl Interim {
    /// The body's first poll: ask once, and wake the exchange.
    fn ask(&self) {
        if !self.asked.replace(true) {
            let waker = self.waker.borrow_mut().take();
            if let Some(w) = waker {
                w.wake();
            }
        }
    }

    /// The exchange's side: `true` once, when the interim should be sent
    /// now. Keeps the exchange's waker otherwise.
    pub(crate) fn poll_due(&self, cx: &Context<'_>) -> bool {
        if self.sent.get() {
            return false;
        }
        if self.asked.get() {
            self.sent.set(true);
            return true;
        }
        let mut w = self.waker.borrow_mut();
        if !w.as_ref().is_some_and(|old| old.will_wake(cx.waker())) {
            let old = w.replace(cx.waker().clone());
            drop(w);
            drop(old);
        }
        false
    }

    /// Too late for an interim (the final response is being written).
    pub(crate) fn close(&self) {
        self.sent.set(true);
    }
}

/// The handler's side of an HTTP/2 request body.
pub(crate) struct Source {
    recv: RecvStream,
    timer: Timer,
    read_timeout: Duration,
    interim: Option<Rc<Interim>>,
}

impl Source {
    pub(crate) fn new(
        recv: RecvStream,
        read_timeout: Duration,
        interim: Option<Rc<Interim>>,
    ) -> Source {
        Source {
            recv,
            timer: Timer::new(),
            read_timeout,
            interim,
        }
    }
}

impl BodySource for Source {
    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Bytes, BodyError>>> {
        if let Some(interim) = &self.interim {
            interim.ask();
        }
        match self.recv.poll_data(cx) {
            Poll::Ready(r) => {
                self.timer.disarm();
                Poll::Ready(r.map(|r| match r {
                    Ok(chunk) => {
                        // The window is given back as each chunk is taken,
                        // so the client is never more than `stream_window`
                        // ahead of the handler.
                        let _ = self.recv.flow_control().release_capacity(chunk.len());
                        Ok(chunk)
                    }
                    // The h2 crate resets a stream whose DATA breaks its
                    // `content-length` or the protocol; the client's own
                    // reset, or the connection's end, leaves the body short.
                    Err(e) if e.is_library() => Err(BodyError::Malformed),
                    Err(_) => Err(BodyError::Incomplete),
                }))
            }
            Poll::Pending => {
                if self.timer.deadline().is_none() {
                    self.timer.arm(Instant::now() + self.read_timeout);
                }
                if self.timer.poll_expired(cx).is_ready() {
                    self.timer.disarm();
                    return Poll::Ready(Some(Err(BodyError::Timeout)));
                }
                Poll::Pending
            }
        }
    }
}

impl std::fmt::Debug for Source {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Source")
            .field("stream", &self.recv.stream_id().as_u32())
            .finish()
    }
}

/// Tells the exchange that its upgraded stream has ended.
#[derive(Debug, Default)]
pub(crate) struct Gone {
    gone: Cell<bool>,
    waker: RefCell<Option<Waker>>,
}

impl Gone {
    /// `Ready` once the stream is gone.
    pub(crate) fn poll(&self, cx: &Context<'_>) -> Poll<()> {
        if self.gone.get() {
            return Poll::Ready(());
        }
        let old = self.waker.borrow_mut().replace(cx.waker().clone());
        drop(old);
        Poll::Pending
    }

    fn set(&self) {
        self.gone.set(true);
        let waker = self.waker.borrow_mut().take();
        if let Some(w) = waker {
            w.wake();
        }
    }
}

/// An accepted extended `CONNECT` stream (RFC 8441, RFC 9220): DATA frames
/// in and out, with flow control, as [`UpgradedIo`].
pub(crate) struct Stream {
    recv: RecvStream,
    send: SendStream<Bytes>,
    queue: VecDeque<Bytes>,
    queued: usize,
    limit: usize,
    shut: bool,
    events: StreamHandle,
    gone: Rc<Gone>,
}

impl Stream {
    pub(crate) fn new(
        recv: RecvStream,
        send: SendStream<Bytes>,
        limit: usize,
        events: StreamHandle,
        gone: Rc<Gone>,
    ) -> Stream {
        Stream {
            recv,
            send,
            queue: VecDeque::new(),
            queued: 0,
            limit,
            shut: false,
            events,
            gone,
        }
    }

    fn failed(&self, e: h2::Error) -> io::Error {
        // A reset or the connection's end: the client has gone.
        self.events.close();
        io::Error::other(e)
    }

    /// Hands queued chunks to the stream as flow control allows, until the
    /// queue is empty (`all`) or below the limit.
    fn poll_drain(&mut self, cx: &mut Context<'_>, all: bool) -> Poll<io::Result<()>> {
        loop {
            if !all && self.queued < self.limit {
                return Poll::Ready(Ok(()));
            }
            let Some(front) = self.queue.front_mut() else {
                return Poll::Ready(Ok(()));
            };
            self.send.reserve_capacity(front.len());
            match ready!(self.send.poll_capacity(cx)) {
                Some(Ok(0)) => continue,
                Some(Ok(n)) => {
                    let part = front.split_to(n.min(front.len()));
                    if front.is_empty() {
                        self.queue.pop_front();
                    }
                    self.queued -= part.len();
                    if let Err(e) = self.send.send_data(part, false) {
                        return Poll::Ready(Err(self.failed(e)));
                    }
                }
                Some(Err(e)) => return Poll::Ready(Err(self.failed(e))),
                None => {
                    self.events.close();
                    return Poll::Ready(Err(io::ErrorKind::BrokenPipe.into()));
                }
            }
        }
    }
}

impl UpgradedIo for Stream {
    fn poll_recv(&mut self, cx: &mut Context<'_>) -> Poll<Option<io::Result<Bytes>>> {
        match ready!(self.recv.poll_data(cx)) {
            Some(Ok(chunk)) => {
                let _ = self.recv.flow_control().release_capacity(chunk.len());
                Poll::Ready(Some(Ok(chunk)))
            }
            Some(Err(e)) => Poll::Ready(Some(Err(self.failed(e)))),
            None => Poll::Ready(None),
        }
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
        self.poll_drain(cx, true)
    }

    fn poll_close(&mut self, cx: &mut Context<'_>) -> Poll<io::Result<()>> {
        if !self.shut {
            ready!(self.poll_drain(cx, true))?;
            self.shut = true;
            if let Err(e) = self.send.send_data(Bytes::new(), true) {
                return Poll::Ready(Err(self.failed(e)));
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        if !self.shut {
            // Dropped without being closed: the stream ends abruptly.
            self.send.send_reset(Reason::CANCEL);
        }
        self.gone.set();
    }
}

impl std::fmt::Debug for Stream {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Stream")
            .field("queued", &self.queued)
            .field("shut", &self.shut)
            .finish()
    }
}
