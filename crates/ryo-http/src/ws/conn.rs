//! The connection's own future: the only code that touches the transport,
//! the clock and the codec.

use std::fmt;
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll};
use std::time::Duration;

use bytes::{Buf, Bytes, BytesMut};
use tokio::task::unconstrained;
use tokio::time::{Instant, Sleep};

use super::Config;
use super::close::{Close, CloseCause, ClosePayload, End, EndCause};
use super::frame::{
    Decoder, Event, Part, encode_close, encode_data, encode_message, encode_ping, encode_pong,
};
use super::message::Message;
use super::socket::Inner;
use crate::api::{Events, Upgraded};

/// Bytes read in one poll before the thread's other tasks get their turn.
const READ_BUDGET: usize = 64 * 1024;

/// What a chunk takes from the budget at least, however short.
const CHUNK_COST: usize = 256;

/// Bytes written in one poll, likewise.
const WRITE_BUDGET: usize = 256 * 1024;

/// Most payload in one frame, and about what is handed to the transport at
/// once: small messages are joined up to it, a larger one goes out in
/// fragments of this size, with pongs, pings or a Close between them.
const FRAGMENT: usize = 16 * 1024;

/// A write buffer no larger than this is kept for the next write.
const SMALL_WRITE: usize = 1024;

/// Pongs that wait for the transport, in bytes. Beyond it only the last is
/// kept, which answers for the others (RFC 6455 §5.5.3).
const PONGS_MAX: usize = 4 * 1024;

/// Bytes read and discarded once the connection has ended.
const DISCARD_MAX: usize = 16 * 1024 * 1024;

/// Polls a breach is held back for while messages that came before it wait
/// for the handler: `tokio::join!` polls its futures in turns, so in the
/// second at the latest the handler is polled before the connection.
const BREACH_HELD: u8 = 2;

/// How long the client's end of the stream is awaited after the server's.
const LINGER: Duration = Duration::from_secs(2);

/// The shortest time between two pings, a tick of tokio's clock: with less,
/// one could follow another within one poll, without end.
const PING_AFTER_MIN: Duration = Duration::from_millis(1);

/// How far the closing handshake has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Stage {
    /// Not begun.
    Open,
    /// The server's Close waits behind what is queued.
    Closing,
    /// It was handed to the transport.
    Sent,
    /// It is on its way; the client's is awaited.
    Waiting,
    /// Both are through, or nothing more is expected: the sending side is
    /// being ended.
    Ending,
    /// The client's end of the stream is awaited, so that no byte of its is
    /// left unread when the transport is dropped.
    Lingering,
    /// Over; the transport is gone.
    Done,
}

/// A ping that was not answered yet.
#[derive(Clone, Copy, Debug)]
struct Probe {
    /// Whether the transport has taken it all.
    out: bool,
    /// Since when the client owes an answer: since the ping went out, or,
    /// until then, since the transport last took anything.
    since: Instant,
}

/// A message going out in fragments.
#[derive(Debug)]
struct Fragments {
    text: bool,
    rest: Bytes,
    begun: bool,
}

/// The transport's side of a connection.
pub(super) struct Wire {
    config: Config,
    /// `None` once done.
    io: Option<Upgraded>,
    /// The exchange's events: departure and shutdown.
    events: Events,

    // Reading.
    decoder: Decoder,
    /// What was read and not decoded.
    input: Bytes,
    budget: usize,
    /// The client's bytes have ended, or reading failed.
    ended: bool,
    /// Reading was stopped for the handler's sake.
    stalled: bool,
    /// The exchange's events have closed.
    gone: bool,
    /// The client's Close was read, valid or not.
    client_closed: bool,
    discarded: usize,
    /// A breach that was read and not acted on, and for how many polls.
    breach: Option<(CloseCause, u8)>,

    // Writing.
    /// Pongs that wait; then what is being assembled.
    out: BytesMut,
    fragments: Option<Fragments>,
    /// Something was handed over and not yet flushed.
    unflushed: bool,
    /// Writing failed.
    failed: bool,
    /// What the server's Close says.
    farewell: Option<ClosePayload>,
    stage: Stage,
    /// Whether both sides' Close made it.
    clean: bool,

    // Time.
    /// When the client was last heard.
    heard: Instant,
    /// When what is waited for (not a ping's answer) began, or last moved.
    since: Instant,
    ping_due: bool,
    probe: Option<Probe>,
    /// The time for an answer is up; one more look is taken.
    suspected: bool,
    /// `None` once done: a timer that is left would wake the handler's task.
    sleep: Option<Pin<Box<Sleep>>>,
    /// When `sleep` ends. Never later than the deadline in force; an earlier
    /// one is moved only when it is met, so that traffic costs no timer.
    armed: Instant,
}

impl Wire {
    pub(super) fn new(io: Upgraded, events: Events, mut config: Config) -> Wire {
        config.ping_after = config.ping_after.max(PING_AFTER_MIN);
        let now = Instant::now();
        // A period too long for the clock is one that never ends.
        let armed = now.checked_add(config.ping_after).unwrap_or(now);
        Wire {
            decoder: Decoder::new(config.max_message),
            config,
            io: Some(io),
            events,
            input: Bytes::new(),
            budget: 0,
            ended: false,
            stalled: false,
            gone: false,
            client_closed: false,
            discarded: 0,
            breach: None,
            out: BytesMut::new(),
            fragments: None,
            unflushed: false,
            failed: false,
            farewell: None,
            stage: Stage::Open,
            clean: false,
            heard: now,
            since: now,
            ping_due: false,
            probe: None,
            suspected: false,
            sleep: Some(Box::pin(tokio::time::sleep_until(armed))),
            armed,
        }
    }

    pub(super) fn has_failed(&self) -> bool {
        self.failed
    }

    /// Everything that can be done now. `Ready` when the connection is over.
    fn poll(&mut self, inner: &Inner, cx: &mut Context<'_>) -> Poll<()> {
        let now = Instant::now();
        self.budget = READ_BUDGET;
        self.observe(inner, cx, now);
        loop {
            self.begin_close(inner, now);
            self.read(inner, cx, now);
            self.begin_close(inner, now);
            self.write(inner, cx, now, false);
            if self.settle(inner, cx, now) {
                continue;
            }
            if self.stage == Stage::Done {
                return Poll::Ready(());
            }
            if !self.is_due(cx) || !self.time_is_up(inner, cx, now) {
                return Poll::Pending;
            }
        }
    }

    /// Looks at the exchange's events.
    fn observe(&mut self, inner: &Inner, cx: &mut Context<'_>, now: Instant) {
        if !self.gone && self.events.poll_closed(cx).is_ready() {
            self.gone = true;
            if !inner.has_ended() {
                // Known at once to whoever waits; how it ended is known when
                // the client's last bytes are read, and there may be a Close
                // among them.
                self.since = now;
                inner.signals().close();
            }
        }
        // One slot serves both events of a handle, and closing uses it too.
        if let Some(deadline) = self.events.shutdown_deadline() {
            inner.signals().shutdown(deadline);
            if !self.gone {
                inner.finish(Close::new(CloseCause::Shutdown));
            }
        }
    }

    /// Starts on the server's Close, once the connection has ended.
    fn begin_close(&mut self, inner: &Inner, now: Instant) {
        if self.stage != Stage::Open {
            return;
        }
        let Some(end) = inner.end() else {
            return;
        };
        self.probe = None;
        self.ping_due = false;
        self.stalled = false;
        self.since = now;
        self.decoder.skip();
        if !inner.drains() {
            self.fragments = None;
        }
        match end.frame() {
            Some(farewell) => {
                self.farewell = farewell;
                self.stage = Stage::Closing;
            }
            None => self.finish(),
        }
    }

    /// Reads and decodes until the transport has nothing, the handler has
    /// too much, or the budget is spent.
    fn read(&mut self, inner: &Inner, cx: &mut Context<'_>, now: Instant) {
        if self.stalled && !inner.is_stalled() {
            // What the client owes, it owes from here on: its answer may
            // have been waiting behind what was not read.
            self.stalled = false;
            self.heard = now;
            self.since = now;
            if let Some(probe) = &mut self.probe {
                probe.since = now;
            }
        }
        while !self.ended {
            if let Some((cause, held)) = self.breach {
                // Messages that came in one piece with the breach are the
                // handler's to answer, as they would be had they come in
                // two: what the client sees is not to hang on that.
                if held < BREACH_HELD && inner.has_unread() && !self.client_closed {
                    self.breach = Some((cause, held + 1));
                    cx.waker().wake_by_ref();
                    return;
                }
                self.breach = None;
                inner.refuse(cause);
                // Messages are skipped from here on.
                self.begin_close(inner, now);
            }
            if inner.stall() {
                self.stalled = true;
                return;
            }
            if !self.input.is_empty() {
                self.decode(inner);
                continue;
            }
            if self.discarded >= DISCARD_MAX {
                return;
            }
            let Some(io) = &mut self.io else {
                return;
            };
            if self.budget == 0 {
                cx.waker().wake_by_ref();
                return;
            }
            match io.poll_recv(cx) {
                Poll::Pending => return,
                Poll::Ready(Some(Ok(chunk))) => {
                    self.budget = self.budget.saturating_sub(chunk.len().max(CHUNK_COST));
                    if !chunk.is_empty() {
                        self.heard = now;
                        self.probe = None;
                        self.ping_due = false;
                        self.suspected = false;
                    }
                    if inner.has_ended() {
                        self.discarded += chunk.len();
                    }
                    self.input = chunk;
                }
                Poll::Ready(None | Some(Err(_))) => {
                    self.ended = true;
                    self.give_up_queued(inner);
                    // Whatever came before, a Close among it, was read.
                    inner.leave(End::abnormal(EndCause::Lost));
                }
            }
        }
    }

    /// Decodes up to the next event.
    fn decode(&mut self, inner: &Inner) {
        if self.decoder.is_broken() || self.client_closed {
            self.input = Bytes::new();
            return;
        }
        let mut rest = &self.input[..];
        match self.decoder.decode(&mut rest) {
            Ok(None) => {}
            Ok(Some(Event::Message(message))) => inner.deliver(message),
            Ok(Some(Event::Ping(payload))) => {
                // Nothing follows the server's own Close.
                if self.stage <= Stage::Closing {
                    if self.out.len() > PONGS_MAX {
                        // With its buffer, which would outlast the flood.
                        self.out = BytesMut::new();
                    }
                    encode_pong(payload, &mut self.out);
                }
            }
            // It was heard; that is all a pong is for.
            Ok(Some(Event::Pong(_))) => {}
            Ok(Some(Event::Close(payload))) => {
                self.client_closed = true;
                inner.leave(End::client(payload));
            }
            Err(violation) => {
                self.client_closed = self.decoder.is_closed();
                self.breach = Some((violation.cause(), 0));
            }
        }
        // Let go of the transport's buffer as soon as it is used up, so that
        // it can be filled again rather than replaced.
        let used = self.input.len() - rest.len();
        if used == self.input.len() {
            self.input = Bytes::new();
        } else {
            self.input.advance(used);
        }
        if self.client_closed {
            self.give_up_queued(inner);
        }
    }

    /// There is nobody left to read what is queued.
    fn give_up_queued(&mut self, inner: &Inner) {
        self.fragments = None;
        inner.drop_queued();
    }

    /// [`Wire::write`] from within a `send`: until there is room for one
    /// more message.
    pub(super) fn offer(&mut self, inner: &Inner, cx: &mut Context<'_>) {
        self.write(inner, cx, Instant::now(), true);
    }

    /// Hands what there is to the transport. At rest the transport has one
    /// chunk at a time, so that a pong or a Close does not wait behind many;
    /// an offer fills it as far as it allows.
    fn write(&mut self, inner: &Inner, cx: &mut Context<'_>, now: Instant, offer: bool) {
        let mut budget = WRITE_BUDGET;
        while !self.failed {
            let Some(io) = &mut self.io else {
                return;
            };
            if self.unflushed {
                match io.poll_flush(cx) {
                    Poll::Ready(Ok(())) => self.flushed(now),
                    Poll::Ready(Err(_)) => {
                        self.failed = true;
                        return;
                    }
                    Poll::Pending if offer => {}
                    Poll::Pending => return,
                }
            }
            if offer {
                if !inner.queue_is_full() {
                    return;
                }
            } else if budget == 0 {
                cx.waker().wake_by_ref();
                return;
            }
            if !self.has_output(inner) {
                return;
            }
            let Some(io) = &mut self.io else {
                return;
            };
            match io.poll_ready(cx) {
                Poll::Ready(Ok(())) => {}
                Poll::Ready(Err(_)) => {
                    self.failed = true;
                    return;
                }
                Poll::Pending => return,
            }
            let chunk = self.assemble(inner);
            budget = budget.saturating_sub(chunk.len());
            self.unflushed = true;
            if let Some(io) = &mut self.io
                && io.start_send(chunk).is_err()
            {
                self.failed = true;
            }
        }
    }

    fn has_output(&self, inner: &Inner) -> bool {
        match self.stage {
            Stage::Open => {
                self.ping_due
                    || !self.out.is_empty()
                    || self.fragments.is_some()
                    || inner.next_queued().is_some()
            }
            Stage::Closing => true,
            _ => false,
        }
    }

    /// The next chunk: pongs, a ping, a fragment or as many messages as fit,
    /// and the Close when nothing is left before it. Copies the payloads,
    /// into a buffer that is used again as long as it stays small.
    fn assemble(&mut self, inner: &Inner) -> Bytes {
        if self.ping_due {
            self.ping_due = false;
            encode_ping(&mut self.out);
        }
        loop {
            if let Some(f) = &mut self.fragments {
                let last = f.rest.len() <= FRAGMENT;
                let part = match (f.begun, last) {
                    (false, _) => Part::First,
                    (true, false) => Part::Middle,
                    (true, true) => Part::Last,
                };
                let payload = f.rest.split_to(f.rest.len().min(FRAGMENT));
                f.begun = true;
                encode_data(f.text, part, &payload, &mut self.out);
                if last {
                    self.fragments = None;
                }
                break;
            }
            let Some(len) = inner.next_queued() else {
                break;
            };
            if !self.out.is_empty() && self.out.len() + len > FRAGMENT {
                break;
            }
            let Some(message) = inner.take_queued() else {
                break;
            };
            if len <= FRAGMENT {
                encode_message(&message, &mut self.out);
            } else {
                self.fragments = Some(Fragments {
                    text: matches!(message, Message::Text(_)),
                    rest: message.as_bytes().clone(),
                    begun: false,
                });
            }
        }
        if self.stage == Stage::Closing && self.fragments.is_none() && inner.next_queued().is_none()
        {
            encode_close(self.farewell.as_ref(), &mut self.out);
            self.stage = Stage::Sent;
        }
        let chunk = self.out.split().freeze();
        if chunk.len() > SMALL_WRITE {
            self.out = BytesMut::new();
        }
        chunk
    }

    /// The transport has taken all it was given.
    fn flushed(&mut self, now: Instant) {
        self.unflushed = false;
        self.since = now;
        if let Some(probe) = &mut self.probe
            && !probe.out
        {
            probe.since = now;
            probe.out = !self.ping_due;
            self.suspected = false;
        }
        if self.stage == Stage::Sent {
            self.stage = Stage::Waiting;
        }
    }

    /// Moves the closing on as far as it can go. Whether it moved.
    fn settle(&mut self, inner: &Inner, cx: &mut Context<'_>, now: Instant) -> bool {
        if self.failed {
            if self.stage == Stage::Open {
                // The client is gone, though its last words may still be
                // there to read.
                if !self.gone {
                    self.gone = true;
                    self.since = now;
                    self.give_up_queued(inner);
                    inner.signals().close();
                }
            } else if self.stage != Stage::Done {
                self.finish();
                return true;
            }
        }
        // Nothing more is read once this holds.
        let deaf = self.ended || self.discarded >= DISCARD_MAX;
        match self.stage {
            Stage::Open => inner.has_ended(),
            Stage::Waiting if self.client_closed || self.decoder.is_broken() || deaf => {
                self.clean = self.client_closed;
                self.stage = Stage::Ending;
                self.since = now;
                true
            }
            Stage::Ending => {
                let closed = match &mut self.io {
                    Some(io) => io.poll_close(cx),
                    None => Poll::Ready(Ok(())),
                };
                match closed {
                    Poll::Pending => return false,
                    Poll::Ready(Ok(())) if !deaf => {
                        self.stage = Stage::Lingering;
                        self.since = now;
                    }
                    Poll::Ready(_) => self.finish(),
                }
                true
            }
            Stage::Lingering if deaf => {
                self.finish();
                true
            }
            _ => false,
        }
    }

    /// When the wait in progress is up; `None` while there is none.
    fn deadline(&self) -> Option<Instant> {
        let (since, within) = match self.stage {
            // The client's last bytes wait for the handler.
            Stage::Open if self.gone && self.stalled => return None,
            Stage::Open if self.gone => (self.since, self.config.close_within),
            Stage::Open => match self.probe {
                // Not an answer's time but the next ping's.
                Some(probe) if self.stalled => (probe.since, self.config.ping_after),
                Some(probe) => (probe.since, self.config.pong_within),
                None => (self.heard, self.config.ping_after),
            },
            Stage::Closing | Stage::Sent | Stage::Waiting | Stage::Ending => {
                (self.since, self.config.close_within)
            }
            Stage::Lingering => (self.since, LINGER),
            Stage::Done => return None,
        };
        since.checked_add(within)
    }

    /// Whether the deadline has passed. The timer says so and not the clock:
    /// timers end after the thread has looked for input, so a thread that
    /// was busy for a minute does not find its clients silent for it.
    fn is_due(&mut self, cx: &mut Context<'_>) -> bool {
        let Some(deadline) = self.deadline() else {
            return false;
        };
        if deadline < self.armed {
            self.arm(deadline);
        }
        while let Some(sleep) = &mut self.sleep
            && sleep.as_mut().poll(cx).is_ready()
        {
            if self.armed >= deadline {
                return true;
            }
            self.arm(deadline);
        }
        false
    }

    fn arm(&mut self, deadline: Instant) {
        self.armed = deadline;
        if let Some(sleep) = &mut self.sleep {
            sleep.as_mut().reset(deadline);
        }
    }

    /// What follows from a wait that is over. Whether there is anything to
    /// do now.
    fn time_is_up(&mut self, inner: &Inner, cx: &mut Context<'_>, now: Instant) -> bool {
        match self.stage {
            Stage::Open if self.gone => {
                self.ended = true;
                inner.leave(End::abnormal(EndCause::Lost));
            }
            // A client that is not being read from is sent one ping after
            // another and owes no answer: that writing fails is all there is
            // to tell that it has left. A ping that the transport has not
            // taken yet stands for the next.
            Stage::Open if self.stalled || self.probe.is_none() => {
                self.ping_due |= self.probe.is_none_or(|probe| probe.out);
                self.probe = Some(Probe {
                    out: false,
                    since: now,
                });
            }
            Stage::Open if !self.suspected => {
                // Over HTTP/2 another task brings the bytes in: let it run
                // before the last look.
                self.suspected = true;
                cx.waker().wake_by_ref();
                return false;
            }
            Stage::Open => inner.leave(End::abnormal(EndCause::Unanswered)),
            Stage::Waiting => {
                self.stage = Stage::Ending;
                self.since = now;
            }
            Stage::Closing | Stage::Sent | Stage::Ending | Stage::Lingering | Stage::Done => {
                self.finish();
            }
        }
        true
    }

    /// Lets go of the transport and of everything held for it.
    fn finish(&mut self) {
        self.stage = Stage::Done;
        self.io = None;
        self.sleep = None;
        self.input = Bytes::new();
        self.out = BytesMut::new();
        self.fragments = None;
    }
}

/// How a connection's future completes.
#[derive(Clone, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct Finished {
    /// How the connection ended, as [`Socket::end`](super::Socket::end) gives
    /// it.
    pub end: End,
    /// Whether the closing handshake was completed: the server's Close
    /// written, and the client's read.
    pub clean: bool,
}

/// The connection's own work, as a future to be polled beside the handler
/// until it completes. See [`open`](super::open).
///
/// It completes after the closing handshake, when the transport is gone.
/// Dropping it earlier ends the connection there and then, without one.
#[must_use = "a connection does nothing unless it is polled"]
pub struct Connection {
    inner: Rc<Inner>,
}

impl Connection {
    pub(super) fn new(inner: Rc<Inner>) -> Connection {
        Connection { inner }
    }
}

impl Future for Connection {
    type Output = Finished;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Finished> {
        let inner = &*self.inner;
        inner.register(cx.waker());
        let mut wire = inner.wire.borrow_mut();
        // The budgets above stand in for tokio's: with that one spent, by a
        // handler polled in the same task, a transport full of bytes looks
        // silent.
        let polled = pin!(unconstrained(std::future::poll_fn(
            |cx| wire.poll(inner, cx)
        )))
        .poll(cx);
        let clean = wire.clean;
        polled.map(|()| Finished {
            // Nothing is done before it has ended.
            end: inner.end().unwrap_or_else(|| End::abnormal(EndCause::Lost)),
            clean,
        })
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.inner.leave(End::abnormal(EndCause::Lost));
        // Only this future borrows the wire for longer than a call.
        if let Ok(mut wire) = self.inner.wire.try_borrow_mut() {
            wire.finish();
        }
    }
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut s = f.debug_struct("Connection");
        if let Ok(wire) = self.inner.wire.try_borrow() {
            s.field("stage", &wire.stage);
        }
        s.finish_non_exhaustive()
    }
}
