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

/// The sending half of an accepted stream, shared by the [`Stream`] that
/// writes to it and the exchange, which asks it whether the client has reset
/// the stream.
///
/// The h2 crate wakes one task for a sending half, for a reset as for room
/// in the client's window: the last that asked. That is always the
/// exchange's, so that a reset is seen whatever the handler is at; a writer
/// that waits for room leaves its waker here, and the exchange passes the
/// wake-up on.
struct Link {
    /// `None` once the stream is gone.
    send: RefCell<Option<SendStream<Bytes>>>,
    /// The exchange's waker, while it watches.
    exchange: RefCell<Option<Waker>>,
    writer: RefCell<Option<Waker>>,
}

impl Link {
    /// Asks for room for `want` bytes: how many may be sent now, or `None`
    /// when the stream takes no more.
    fn poll_room(&self, cx: &Context<'_>, want: usize) -> Poll<Option<Result<usize, h2::Error>>> {
        let watched = self.exchange.borrow().clone();
        let room = {
            let mut send = self.send.borrow_mut();
            let Some(send) = send.as_mut() else {
                return Poll::Ready(None);
            };
            send.reserve_capacity(want);
            let waker = watched.as_ref().unwrap_or(cx.waker());
            send.poll_capacity(&mut Context::from_waker(waker))
        };
        if room.is_pending() && watched.is_some() {
            drop(self.writer.replace(Some(cx.waker().clone())));
        }
        room
    }

    fn send_data(&self, data: Bytes, end: bool) -> Result<(), h2::Error> {
        match self.send.borrow_mut().as_mut() {
            Some(send) => send.send_data(data, end),
            None => Err(Reason::CANCEL.into()),
        }
    }

    /// Wakes whoever left its waker in `slot`.
    fn wake(slot: &RefCell<Option<Waker>>) {
        let waker = slot.borrow_mut().take();
        if let Some(w) = waker {
            w.wake();
        }
    }
}

/// The exchange's side of an accepted stream: sees the client's reset of it
/// at once, though nothing is read or written, and the stream's end.
pub(crate) struct Watch {
    link: Rc<Link>,
}

impl Watch {
    /// Closes `events` when the client has reset the stream, or the
    /// connection has failed; `Ready` once the stream is gone.
    pub(crate) fn poll(&mut self, cx: &mut Context<'_>, events: &StreamHandle) -> Poll<()> {
        let lost = match self.link.send.borrow_mut().as_mut() {
            Some(send) => send.poll_reset(cx).is_ready(),
            None => return Poll::Ready(()),
        };
        drop(self.link.exchange.replace(Some(cx.waker().clone())));
        if lost {
            events.close();
        }
        // It may have been for the writer that this was woken.
        Link::wake(&self.link.writer);
        Poll::Pending
    }
}

impl Drop for Watch {
    fn drop(&mut self) {
        // Nobody passes a wake-up on any more: the writer asks for itself.
        drop(self.link.exchange.take());
        Link::wake(&self.link.writer);
    }
}

/// An accepted extended `CONNECT` stream (RFC 8441, RFC 9220): DATA frames
/// in and out, with flow control, as [`UpgradedIo`].
pub(crate) struct Stream {
    recv: RecvStream,
    link: Rc<Link>,
    queue: VecDeque<Bytes>,
    queued: usize,
    limit: usize,
    shut: bool,
    events: StreamHandle,
}

impl Stream {
    /// The stream, and what its exchange watches it with until it is gone.
    pub(crate) fn new(
        recv: RecvStream,
        send: SendStream<Bytes>,
        limit: usize,
        events: StreamHandle,
    ) -> (Stream, Watch) {
        let link = Rc::new(Link {
            send: RefCell::new(Some(send)),
            exchange: RefCell::default(),
            writer: RefCell::default(),
        });
        let watch = Watch { link: link.clone() };
        let stream = Stream {
            recv,
            link,
            queue: VecDeque::new(),
            queued: 0,
            limit,
            shut: false,
            events,
        };
        (stream, watch)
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
            match ready!(self.link.poll_room(cx, front.len())) {
                Some(Ok(0)) => continue,
                Some(Ok(n)) => {
                    let part = front.split_to(n.min(front.len()));
                    if front.is_empty() {
                        self.queue.pop_front();
                    }
                    self.queued -= part.len();
                    if let Err(e) = self.link.send_data(part, false) {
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
            if let Err(e) = self.link.send_data(Bytes::new(), true) {
                return Poll::Ready(Err(self.failed(e)));
            }
        }
        Poll::Ready(Ok(()))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let send = self.link.send.take();
        if let Some(mut send) = send
            && !self.shut
        {
            // Dropped without being closed: the stream ends abruptly.
            send.send_reset(Reason::CANCEL);
        }
        drop(self.link.writer.take());
        Link::wake(&self.link.exchange);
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
