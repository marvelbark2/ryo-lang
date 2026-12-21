//! The state an HTTP/2 connection shares with its exchanges: the output
//! queue, the connection's flow-control windows, and each stream's state.
//!
//! Everything runs on the connection's task (or, for an upgraded stream,
//! on a task of the same thread), so the state is behind `RefCell`s and no
//! borrow is held across a suspension. The connection loop reads frames
//! and changes the state; an exchange reads its request body, waits for
//! send capacity and queues its response frames; the loop writes what is
//! queued.
//!
//! Rejected: `Arc` and `Mutex`, or channels between the connection and its
//! exchanges. Nothing here crosses threads (each worker runs its own
//! connections), so plain `Rc` and `RefCell` serve, and a stream's state is
//! read and written in place rather than sent as messages.

use std::cell::{RefCell, RefMut};
use std::collections::VecDeque;
use std::task::{Context, Poll, Waker};

use bytes::Bytes;

use super::frame::{DEFAULT_WINDOW, MAX_FRAME, Out, Reason, kind};
use super::hpack::Encoder;
use crate::api::{BodyError, ConnectionLimits};

/// The stream can no longer be written to: the client reset it, the driver
/// reset it, or the connection ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Closed;

/// Replaces `slot`'s waker with `cx`'s unless it would wake the same task.
fn keep(slot: &mut Option<Waker>, cx: &Context<'_>) {
    if !slot.as_ref().is_some_and(|w| w.will_wake(cx.waker())) {
        *slot = Some(cx.waker().clone());
    }
}

fn wake(slot: &mut Option<Waker>) {
    if let Some(w) = slot.take() {
        w.wake();
    }
}

/// The connection's side of the shared state.
#[derive(Debug)]
pub(crate) struct Core {
    pub(crate) out: Out,
    pub(crate) encoder: Encoder,
    /// What the client lets the driver send on the connection.
    pub(crate) send_window: i64,
    /// What the client may still send on the connection.
    pub(crate) recv_window: i64,
    /// Bytes taken by handlers or discarded, not yet given back.
    recv_unacked: u32,
    /// The connection window the driver keeps open (`connection_window`).
    recv_target: u32,
    /// The stream window the driver advertises (`stream_window`).
    stream_window: u32,
    /// The client's `SETTINGS_INITIAL_WINDOW_SIZE`.
    pub(crate) peer_window: u32,
    /// The client's `SETTINGS_MAX_FRAME_SIZE`.
    pub(crate) peer_frame: u32,
    /// The most bytes of DATA queued for the socket (`send_buffer`).
    out_limit: usize,
    /// Exchanges waiting for the connection window or for room in the
    /// output queue.
    waiting: Vec<Waker>,
    /// The connection has ended: exchanges write nothing more.
    pub(crate) gone: bool,
    /// The connection's task, woken when something is queued from outside
    /// its own poll (an upgraded stream driven by another task).
    task: Option<Waker>,
    in_poll: bool,
}

/// The state shared by a connection and its exchanges.
#[derive(Debug)]
pub(crate) struct Conn {
    core: RefCell<Core>,
}

/// How a stream's receiving half stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Recv {
    /// The client may send more.
    Open,
    /// `END_STREAM` arrived, and everything queued is the rest of the body.
    Ended,
    /// The body cannot be read to its end.
    Failed(BodyError),
}

/// One stream's state.
#[derive(Debug)]
pub(crate) struct StreamState {
    pub(crate) id: u32,
    /// DATA received and not yet taken.
    queue: VecDeque<Bytes>,
    queued: usize,
    pub(crate) recv: Recv,
    /// What the client may still send on the stream.
    pub(crate) recv_window: i64,
    recv_unacked: u32,
    /// The request's `content-length`, and the DATA received so far.
    pub(crate) declared: Option<u64>,
    pub(crate) received: u64,
    recv_waker: Option<Waker>,
    /// What the client lets the driver send on the stream.
    pub(crate) send_window: i64,
    /// `END_STREAM` or `RST_STREAM` was sent: nothing more is written.
    pub(crate) sent_end: bool,
    /// The driver sent `RST_STREAM`.
    pub(crate) we_reset: bool,
    /// The client sent `RST_STREAM`, with this code.
    pub(crate) peer_reset: Option<Reason>,
    send_waker: Option<Waker>,
    gone_waker: Option<Waker>,
}

/// One stream, shared by the connection loop and the stream's exchange.
#[derive(Debug)]
pub(crate) struct Stream {
    state: RefCell<StreamState>,
}

impl Stream {
    pub(crate) fn new(id: u32, send_window: u32, recv_window: u32, ended: bool) -> Stream {
        Stream {
            state: RefCell::new(StreamState {
                id,
                queue: VecDeque::new(),
                queued: 0,
                recv: if ended { Recv::Ended } else { Recv::Open },
                recv_window: i64::from(recv_window),
                recv_unacked: 0,
                declared: None,
                received: 0,
                recv_waker: None,
                send_window: i64::from(send_window),
                sent_end: false,
                we_reset: false,
                peer_reset: None,
                send_waker: None,
                gone_waker: None,
            }),
        }
    }

    pub(crate) fn state(&self) -> RefMut<'_, StreamState> {
        self.state.borrow_mut()
    }

    pub(crate) fn id(&self) -> u32 {
        self.state.borrow().id
    }

    /// Whether the stream is closed for the protocol: reset either way, or
    /// ended both ways. A closed stream no longer counts against the
    /// concurrent stream limit.
    pub(crate) fn is_closed(&self) -> bool {
        let s = self.state.borrow();
        s.we_reset || s.peer_reset.is_some() || (s.sent_end && s.recv != Recv::Open)
    }
}

impl StreamState {
    /// Queues a DATA payload and wakes the body.
    pub(crate) fn push(&mut self, data: Bytes) {
        if !data.is_empty() {
            self.queued += data.len();
            self.queue.push_back(data);
        }
        wake(&mut self.recv_waker);
    }

    /// Ends the body (`Ended` or a failure) and wakes it.
    pub(crate) fn end(&mut self, recv: Recv) {
        if self.recv == Recv::Open {
            self.recv = recv;
        }
        wake(&mut self.recv_waker);
    }

    /// Ends the body with `e` unless it was received in full and taken, and
    /// empties the queue: the bytes, which the connection window must give
    /// back. A body cut short never reads as complete.
    fn cut(&mut self, e: BodyError) -> usize {
        if self.recv == Recv::Open || self.queued > 0 {
            self.recv = Recv::Failed(e);
        }
        self.discard()
    }

    /// Empties the queue: its bytes, which the connection window must give
    /// back.
    fn discard(&mut self) -> usize {
        let n = self.queued;
        self.queue = VecDeque::new();
        self.queued = 0;
        n
    }

    /// Whether the body has ended with nothing left to take: the request
    /// had no body, or it was empty.
    pub(crate) fn is_drained(&self) -> bool {
        self.recv == Recv::Ended && self.queue.is_empty()
    }

    /// Wakes whoever waits on the stream.
    pub(crate) fn wake_all(&mut self) {
        wake(&mut self.recv_waker);
        wake(&mut self.send_waker);
        wake(&mut self.gone_waker);
    }

    /// Wakes the sender (the stream's window grew).
    pub(crate) fn wake_send(&mut self) {
        wake(&mut self.send_waker);
    }
}

impl Conn {
    pub(crate) fn new(limits: &ConnectionLimits) -> Conn {
        Conn {
            core: RefCell::new(Core {
                out: Out::default(),
                encoder: Encoder::default(),
                send_window: i64::from(DEFAULT_WINDOW),
                recv_window: i64::from(limits.connection_window.max(DEFAULT_WINDOW)),
                recv_unacked: 0,
                recv_target: limits.connection_window.max(DEFAULT_WINDOW),
                stream_window: limits.stream_window,
                peer_window: DEFAULT_WINDOW,
                peer_frame: MAX_FRAME,
                out_limit: (limits.send_buffer as usize).max(1),
                waiting: Vec::new(),
                gone: false,
                task: None,
                in_poll: false,
            }),
        }
    }

    pub(crate) fn core(&self) -> RefMut<'_, Core> {
        self.core.borrow_mut()
    }

    /// The connection's task begins (`true`) or ends (`false`) a poll.
    pub(crate) fn polling(&self, cx: &Context<'_>, polling: bool) {
        let mut core = self.core.borrow_mut();
        core.in_poll = polling;
        if polling {
            keep(&mut core.task, cx);
        }
    }

    /// Something was queued: the connection's task writes it.
    fn queued(core: &mut Core) {
        if !core.in_poll
            && let Some(w) = &core.task
        {
            w.wake_by_ref();
        }
    }

    /// Queues a response head (`HEADERS`, and `CONTINUATION` when the block
    /// exceeds the client's frame size). `write` encodes the fields after
    /// `:status`; an error from it queues nothing.
    pub(crate) fn send_head<E>(
        &self,
        stream: &Stream,
        status: u16,
        end: bool,
        write: impl FnOnce(&Encoder, &mut Vec<u8>) -> Result<(), E>,
    ) -> Result<Result<(), E>, Closed> {
        let mut core = self.core.borrow_mut();
        let mut s = stream.state();
        if core.gone || s.sent_end || s.peer_reset.is_some() {
            return Err(Closed);
        }
        let core = &mut *core;
        let mut block = Vec::new();
        core.encoder.begin(&mut block);
        core.encoder.status(&mut block, status);
        if let Err(e) = write(&core.encoder, &mut block) {
            return Ok(Err(e));
        }
        let max = core.peer_frame as usize;
        let mut first = true;
        let mut rest = &block[..];
        loop {
            let n = rest.len().min(max);
            let last = n == rest.len();
            let mut flags = 0;
            if first && end {
                flags |= super::frame::flag::END_STREAM;
            }
            if last {
                flags |= super::frame::flag::END_HEADERS;
            }
            let k = if first {
                kind::HEADERS
            } else {
                kind::CONTINUATION
            };
            core.out.head(n, k, flags, s.id);
            core.out.copy(&rest[..n]);
            rest = &rest[n..];
            first = false;
            if last {
                break;
            }
        }
        if end {
            s.sent_end = true;
        }
        Self::queued(core);
        Ok(Ok(()))
    }

    /// How many bytes of DATA the stream may send now, up to `want`: the
    /// least of both windows, the client's frame size and the room left in
    /// the output queue. `Pending` while that is zero.
    pub(crate) fn poll_capacity(
        &self,
        stream: &Stream,
        cx: &mut Context<'_>,
        want: usize,
    ) -> Poll<Result<usize, Closed>> {
        let mut core = self.core.borrow_mut();
        let mut s = stream.state();
        if core.gone || s.sent_end || s.peer_reset.is_some() {
            return Poll::Ready(Err(Closed));
        }
        if want == 0 {
            return Poll::Ready(Ok(0));
        }
        let room = core.out_limit.saturating_sub(core.out.len());
        let n = (want as i64)
            .min(s.send_window)
            .min(core.send_window)
            .min(i64::from(core.peer_frame))
            .min(room as i64);
        if n > 0 {
            return Poll::Ready(Ok(n as usize));
        }
        if s.send_window <= 0 {
            keep(&mut s.send_waker, cx);
        } else if !core.waiting.iter().any(|w| w.will_wake(cx.waker())) {
            core.waiting.push(cx.waker().clone());
        }
        Poll::Pending
    }

    /// Queues one DATA frame of at most the capacity just granted; `end`
    /// sets `END_STREAM`.
    pub(crate) fn send_data(&self, stream: &Stream, data: Bytes, end: bool) -> Result<(), Closed> {
        let mut core = self.core.borrow_mut();
        let mut s = stream.state();
        if core.gone || s.sent_end || s.peer_reset.is_some() {
            return Err(Closed);
        }
        let n = data.len();
        s.send_window -= n as i64;
        core.send_window -= n as i64;
        let flags = if end {
            super::frame::flag::END_STREAM
        } else {
            0
        };
        core.out.head(n, kind::DATA, flags, s.id);
        core.out.chunk(data);
        if end {
            s.sent_end = true;
        }
        Self::queued(&mut core);
        Ok(())
    }

    /// Resets the stream, unless it is closed already or the client reset
    /// it (RFC 9113 §5.4.2: no reset answers a reset).
    pub(crate) fn send_reset(&self, stream: &Stream, reason: Reason) {
        let mut core = self.core.borrow_mut();
        let mut s = stream.state();
        let done = s.sent_end && s.recv != Recv::Open;
        if core.gone || s.we_reset || s.peer_reset.is_some() || done {
            return;
        }
        Self::reset_locked(&mut core, &mut s, reason);
    }

    /// Resets `s`: the frame, the stream's end, and its queued body given
    /// back to the connection window.
    pub(crate) fn reset_locked(core: &mut Core, s: &mut StreamState, reason: Reason) {
        core.out.reset(s.id, reason);
        s.we_reset = true;
        s.sent_end = true;
        let failed = if reason == Reason::PROTOCOL_ERROR {
            BodyError::Malformed
        } else {
            BodyError::Incomplete
        };
        let n = s.cut(failed);
        core.give_back(n);
        s.wake_all();
        Self::queued(core);
    }

    /// The client reset the stream with `code`: the body is cut short and
    /// whoever waits on the stream is woken.
    pub(crate) fn peer_reset(&self, stream: &Stream, code: Reason) {
        let mut core = self.core.borrow_mut();
        let mut s = stream.state();
        if s.peer_reset.is_some() {
            return;
        }
        s.peer_reset = Some(code);
        let n = s.cut(BodyError::Incomplete);
        core.give_back(n);
        s.wake_all();
    }

    /// The exchange has finished. A request body still arriving after a
    /// complete response is cut short with `RST_STREAM(NO_ERROR)` (RFC 9113
    /// §8.1); one never answered is reset with `CANCEL`.
    pub(crate) fn finish(&self, stream: &Stream) {
        let mut core = self.core.borrow_mut();
        let mut s = stream.state();
        if core.gone || s.we_reset || s.peer_reset.is_some() {
            return;
        }
        if !s.sent_end {
            Self::reset_locked(&mut core, &mut s, Reason::CANCEL);
        } else if s.recv == Recv::Open {
            core.out.reset(s.id, Reason::NO_ERROR);
            s.we_reset = true;
            s.recv = Recv::Failed(BodyError::Incomplete);
            let n = s.discard();
            core.give_back(n);
            Self::queued(&mut core);
        } else {
            let n = s.discard();
            core.give_back(n);
        }
    }

    /// The next chunk of the stream's body. The window is given back as
    /// each chunk is taken.
    pub(crate) fn poll_data(
        &self,
        stream: &Stream,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Bytes, BodyError>>> {
        let mut core = self.core.borrow_mut();
        let mut s = stream.state();
        if let Some(chunk) = s.queue.pop_front() {
            s.queued -= chunk.len();
            let n = chunk.len();
            let open = s.recv == Recv::Open && !s.we_reset && s.peer_reset.is_none();
            if open {
                s.recv_unacked += n as u32;
                if s.recv_unacked >= core.stream_window / 2 {
                    let inc = std::mem::take(&mut s.recv_unacked);
                    s.recv_window += i64::from(inc);
                    core.out.window_update(s.id, inc);
                    Self::queued(&mut core);
                }
            }
            if s.queue.is_empty() {
                s.queue = VecDeque::new();
            }
            core.give_back(n);
            return Poll::Ready(Some(Ok(chunk)));
        }
        match s.recv {
            Recv::Ended => Poll::Ready(None),
            Recv::Failed(e) => Poll::Ready(Some(Err(e))),
            Recv::Open if core.gone || s.peer_reset.is_some() => {
                Poll::Ready(Some(Err(BodyError::Incomplete)))
            }
            Recv::Open => {
                keep(&mut s.recv_waker, cx);
                Poll::Pending
            }
        }
    }

    /// `Ready` once the stream can no longer be answered: the client reset
    /// it, the driver reset it for the client's error, or the connection
    /// ended.
    pub(crate) fn poll_gone(&self, stream: &Stream, cx: &mut Context<'_>) -> Poll<()> {
        let core = self.core.borrow();
        let mut s = stream.state();
        if core.gone || s.peer_reset.is_some() || s.we_reset {
            return Poll::Ready(());
        }
        keep(&mut s.gone_waker, cx);
        Poll::Pending
    }
}

impl Core {
    /// Gives `n` bytes back to the connection window, with a
    /// `WINDOW_UPDATE` once half the window is owed.
    pub(crate) fn give_back(&mut self, n: usize) {
        if n == 0 {
            return;
        }
        self.recv_unacked = self.recv_unacked.saturating_add(n as u32);
        if self.recv_unacked >= self.recv_target / 2 && !self.gone {
            let inc = std::mem::take(&mut self.recv_unacked);
            self.recv_window += i64::from(inc);
            self.out.window_update(0, inc);
            Conn::queued(self);
        }
    }

    /// Wakes every exchange waiting for the connection window or for room.
    pub(crate) fn wake_waiting(&mut self) {
        for w in self.waiting.drain(..) {
            w.wake();
        }
        if self.waiting.capacity() > 0 {
            self.waiting = Vec::new();
        }
    }

    /// Whether the output queue has room for DATA.
    pub(crate) fn has_room(&self) -> bool {
        self.out.len() < self.out_limit
    }

    /// The output limit, for back-pressure on reading.
    pub(crate) fn out_limit(&self) -> usize {
        self.out_limit
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cx() -> Context<'static> {
        Context::from_waker(Waker::noop())
    }

    #[test]
    fn capacity_is_the_least_of_the_windows_the_frame_and_the_room() {
        let limits = ConnectionLimits::default();
        let conn = Conn::new(&limits);
        let s = Stream::new(1, 10, 100, true);
        let mut cx = cx();
        assert_eq!(conn.poll_capacity(&s, &mut cx, 1000), Poll::Ready(Ok(10)));
        conn.send_data(&s, Bytes::from_static(&[0; 10]), false)
            .unwrap();
        assert!(conn.poll_capacity(&s, &mut cx, 1000).is_pending());
        s.state().send_window += 5;
        assert_eq!(conn.poll_capacity(&s, &mut cx, 3), Poll::Ready(Ok(3)));
        conn.send_data(&s, Bytes::new(), true).unwrap();
        assert!(s.is_closed());
        assert_eq!(conn.poll_capacity(&s, &mut cx, 3), Poll::Ready(Err(Closed)));
    }

    #[test]
    fn taking_the_body_gives_the_windows_back() {
        let limits = ConnectionLimits {
            stream_window: 8,
            ..ConnectionLimits::default()
        };
        let conn = Conn::new(&limits);
        let s = Stream::new(1, 100, 8, false);
        s.state().recv_window -= 6;
        s.state().push(Bytes::from_static(b"abcdef"));
        let mut cx = cx();
        assert!(matches!(
            conn.poll_data(&s, &mut cx),
            Poll::Ready(Some(Ok(_)))
        ));
        assert_eq!(s.state().recv_window, 8, "the stream's window is back");
        assert!(conn.poll_data(&s, &mut cx).is_pending());
        s.state().end(Recv::Ended);
        assert_eq!(conn.poll_data(&s, &mut cx), Poll::Ready(None));
    }

    #[test]
    fn a_finished_exchange_cuts_a_body_still_arriving() {
        let conn = Conn::new(&ConnectionLimits::default());
        let s = Stream::new(1, 100, 100, false);
        conn.send_data(&s, Bytes::new(), true).unwrap();
        assert!(!s.is_closed());
        conn.finish(&s);
        assert!(s.is_closed());
        let out = conn.core().out.len();
        assert_eq!(out, 9 + 9 + 4, "DATA, then RST_STREAM");
    }
}
