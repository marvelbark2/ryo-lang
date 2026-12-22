//! The handler's side of a connection, and the state it shares with the
//! connection's own future.

use std::cell::RefCell;
use std::collections::VecDeque;
use std::fmt;
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use tokio::task::unconstrained;

use super::close::{Close, CloseCause, End};
use super::conn::Wire;
use super::message::Message;
use crate::api::{Events, Signals};

/// Places in the outgoing queue (§16.5(3)).
pub const OUTBOX_MAX: usize = 256;

/// Unread messages stop the reading once they cost this much, in bytes:
/// their payloads, and [`MESSAGE_COST`] for each.
pub const UNREAD_MAX: usize = 64 * 1024;

/// What an unread message counts for beside its payload: about what its
/// place in the queue and its allocation take, so that a client gains
/// nothing by sending empty ones.
pub const MESSAGE_COST: usize = 64;

/// Reading starts again once the unread messages cost less than this.
const UNREAD_LOW: usize = UNREAD_MAX / 2;

/// Places a queue keeps while it is empty.
const IDLE_PLACES: usize = 8;

/// What the two sides share. Borrowed for a few instructions at a time,
/// never while a waker is called, a message dropped or the transport
/// polled: any of these may run code that comes back here.
#[derive(Default)]
struct Shared {
    /// Messages the handler has not taken.
    inbox: VecDeque<Message>,
    /// What they cost.
    unread: usize,
    /// Whether the connection stopped reading because of them.
    stalled: bool,
    /// Messages not yet offered to the transport.
    outbox: VecDeque<Message>,
    /// How the connection ended: set once.
    end: Option<End>,
    /// Whether the ending lets the queued messages out first.
    drain: bool,
    /// The [`Socket`] was dropped.
    released: bool,
    /// The task that waits for a message.
    reader: Option<Waker>,
    /// The task that polls the connection. Taken when it is woken, so a
    /// burst of sends wakes it once.
    connection: Option<Waker>,
}

/// One connection, held by its [`Socket`] and its
/// [`Connection`](super::Connection).
pub(super) struct Inner {
    shared: RefCell<Shared>,
    pub(super) wire: RefCell<Wire>,
    /// The socket's own signals. Outside `shared`: closing them calls
    /// wakers.
    signals: Signals,
}

impl Inner {
    pub(super) fn new(wire: Wire) -> Rc<Inner> {
        Rc::new(Inner {
            shared: RefCell::new(Shared::default()),
            wire: RefCell::new(wire),
            signals: Signals::new().0,
        })
    }

    pub(super) fn signals(&self) -> &Signals {
        &self.signals
    }

    /// Notes who polls the connection.
    pub(super) fn register(&self, waker: &Waker) {
        let mut s = self.shared.borrow_mut();
        if s.connection.as_ref().is_some_and(|w| w.will_wake(waker)) {
            return;
        }
        let displaced = s.connection.replace(waker.clone());
        drop(s);
        drop(displaced);
    }

    fn wake_connection(&self) {
        let waker = self.shared.borrow_mut().connection.take();
        if let Some(w) = waker {
            w.wake();
        }
    }

    fn wake_reader(&self) {
        let waker = self.shared.borrow_mut().reader.take();
        if let Some(w) = waker {
            w.wake();
        }
    }

    /// How the connection ended, if it has.
    pub(super) fn end(&self) -> Option<End> {
        self.shared.borrow().end.clone()
    }

    pub(super) fn has_ended(&self) -> bool {
        self.shared.borrow().end.is_some()
    }

    /// Whether the handler still holds its [`Socket`].
    pub(super) fn has_socket(&self) -> bool {
        !self.shared.borrow().released
    }

    /// Whether queued messages still go out before the Close.
    pub(super) fn drains(&self) -> bool {
        self.shared.borrow().drain
    }

    /// The connection has ended, unless it had before: `queued` messages
    /// still go out, `unread` ones are still given to the handler, or they
    /// are given up. Whether this ended it.
    fn decide(&self, end: End, queued: bool, unread: bool) -> bool {
        let mut s = self.shared.borrow_mut();
        if s.end.is_some() {
            return false;
        }
        s.end = Some(end);
        s.drain = queued;
        s.stalled = false;
        let mut given_up = (VecDeque::new(), VecDeque::new());
        if !queued {
            given_up.0 = std::mem::take(&mut s.outbox);
        }
        if !unread {
            given_up.1 = std::mem::take(&mut s.inbox);
            s.unread = 0;
        }
        drop(s);
        drop(given_up);
        true
    }

    fn wake_both(&self) {
        self.wake_reader();
        self.wake_connection();
    }

    /// The server's own wish to close, from the handler or because of a
    /// shutdown. The socket's signals are left alone.
    pub(super) fn finish(&self, close: Close) {
        if self.decide(End::server(close), true, false) {
            self.wake_both();
        }
    }

    /// The client broke a rule. What was said to it before still reaches it.
    pub(super) fn refuse(&self, cause: CloseCause) {
        if self.decide(End::server(Close::new(cause)), true, true) {
            self.signals.close();
            self.wake_both();
        }
    }

    /// The client takes no more messages.
    fn overflow(&self) {
        if self.decide(End::server(Close::new(CloseCause::Overflow)), false, false) {
            self.signals.close();
            self.wake_both();
        }
    }

    /// The client has left, with a Close or without.
    pub(super) fn leave(&self, end: End) {
        if self.decide(end, false, true) {
            self.signals.close();
            self.wake_both();
        }
    }

    /// Whether messages wait for the handler.
    pub(super) fn has_unread(&self) -> bool {
        !self.shared.borrow().inbox.is_empty()
    }

    /// Gives up the messages queued: there is nobody to read them.
    pub(super) fn drop_queued(&self) {
        let queued = std::mem::take(&mut self.shared.borrow_mut().outbox);
        drop(queued);
    }

    /// Whether to stop reading, because the handler has enough to do. It
    /// holds until [`Socket::poll_message`] has made room, which also wakes
    /// the connection: to end here for less, because the connection happened
    /// to be polled, would leave it with nobody to wake it.
    pub(super) fn stall(&self) -> bool {
        let mut s = self.shared.borrow_mut();
        if s.end.is_none() && s.unread >= UNREAD_MAX {
            s.stalled = true;
        }
        s.stalled
    }

    pub(super) fn is_stalled(&self) -> bool {
        self.shared.borrow().stalled
    }

    /// A message that arrived; given up if the connection has ended.
    pub(super) fn deliver(&self, message: Message) {
        let mut s = self.shared.borrow_mut();
        if s.end.is_some() {
            return;
        }
        s.unread += cost(&message);
        s.inbox.push_back(message);
        drop(s);
        self.wake_reader();
    }

    /// The length of the message that is next to go out.
    pub(super) fn next_queued(&self) -> Option<usize> {
        self.shared.borrow().outbox.front().map(Message::len)
    }

    /// Takes the message that is next to go out.
    pub(super) fn take_queued(&self) -> Option<Message> {
        let mut s = self.shared.borrow_mut();
        let message = s.outbox.pop_front();
        if s.outbox.is_empty() && s.outbox.capacity() > IDLE_PLACES {
            s.outbox = VecDeque::new();
        }
        message
    }

    pub(super) fn queue_is_full(&self) -> bool {
        self.shared.borrow().outbox.len() >= OUTBOX_MAX
    }

    /// Hands queued messages to the transport now, from within
    /// [`Socket::send`], until there is room for one more or the transport
    /// takes nothing. Whether the transport has failed.
    fn offer(&self) -> bool {
        // Only a waker that runs the handler from inside the connection's
        // own poll can find the wire taken.
        let Ok(mut wire) = self.wire.try_borrow_mut() else {
            return false;
        };
        // With no waker noted, the connection is about to be polled, and
        // registers its own then.
        let waker = self.shared.borrow().connection.clone();
        let waker = waker.as_ref().unwrap_or(Waker::noop());
        // Without tokio's budget: a handler that has used its own up would
        // see a transport that takes nothing, and lose its client.
        let write = pin!(unconstrained(std::future::poll_fn(|cx| {
            wire.offer(self, cx);
            Poll::Ready(())
        })));
        let _ = write.poll(&mut Context::from_waker(waker));
        wire.has_failed()
    }
}

fn cost(message: &Message) -> usize {
    message.len() + MESSAGE_COST
}

/// Why a message was not taken for sending.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum SendError {
    /// The connection has ended ([`Socket::end`] says how).
    Closed,
    /// [`OUTBOX_MAX`] messages were waiting for the client. The connection
    /// has ended for it, with [`CloseCause::Overflow`].
    Overflow,
}

impl fmt::Display for SendError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            SendError::Closed => "the connection has ended",
            SendError::Overflow => "too many messages wait for the client",
        })
    }
}

impl std::error::Error for SendError {}

/// The handler's side of a WebSocket connection: messages in, messages out,
/// and the close.
///
/// Nothing here waits for the client but [`Socket::message`]. The network is
/// the [`Connection`](super::Connection)'s, which must be polled meanwhile.
/// Every method takes `&self`, so the tasks of one turn can share a socket in
/// an `Rc`.
///
/// Dropping it without a [`Socket::close`] closes the connection with
/// [`CloseCause::Failed`]: a handler that has vanished is not one that has
/// finished. The exchange lasts, and the connection's future with it, until
/// it is dropped: a handler keeps it for as long as it works for the
/// connection, also after its end, and no longer (see the module's
/// documentation, section The exchange).
pub struct Socket {
    inner: Rc<Inner>,
}

impl Socket {
    pub(super) fn new(inner: Rc<Inner>) -> Socket {
        Socket { inner }
    }

    /// The next message; `None` once the connection has ended and the
    /// messages that arrived before are taken. After the handler's own close,
    /// a shutdown or an overflow there are none left to take.
    ///
    /// Taking messages is what makes room for more: the client is not read
    /// from while [`UNREAD_MAX`] waits here. One task at a time can wait; the
    /// last to ask is the one woken. Dropping the future loses nothing.
    pub async fn message(&self) -> Option<Message> {
        std::future::poll_fn(|cx| self.poll_message(cx)).await
    }

    /// [`Socket::message`] as a poll.
    pub fn poll_message(&self, cx: &mut Context<'_>) -> Poll<Option<Message>> {
        let mut s = self.inner.shared.borrow_mut();
        if let Some(message) = s.inbox.pop_front() {
            s.unread -= cost(&message);
            if s.inbox.is_empty() && s.inbox.capacity() > IDLE_PLACES {
                s.inbox = VecDeque::new();
            }
            let resume = s.stalled && s.unread < UNREAD_LOW;
            if resume {
                s.stalled = false;
            }
            drop(s);
            if resume {
                self.inner.wake_connection();
            }
            return Poll::Ready(Some(message));
        }
        if s.end.is_some() {
            return Poll::Ready(None);
        }
        if s.reader.as_ref().is_some_and(|w| w.will_wake(cx.waker())) {
            return Poll::Pending;
        }
        let displaced = s.reader.replace(cx.waker().clone());
        drop(s);
        drop(displaced);
        Poll::Pending
    }

    /// Queues a message. It goes out when the connection is next polled, in
    /// order, and before the Close if the server closes; it is lost if the
    /// client leaves or takes no more.
    ///
    /// When [`OUTBOX_MAX`] messages are waiting, they are first offered to
    /// the transport, here and now. So a burst of any length passes as long
    /// as the transport takes it. One message too many, because the client
    /// reads nothing or because there are more at once than the transport has
    /// room for (see the module's documentation), ends the connection with
    /// [`CloseCause::Overflow`], the messages waiting are given up, and this
    /// one with them.
    pub fn send(&self, message: Message) -> Result<(), SendError> {
        let inner = &*self.inner;
        if inner.has_ended() {
            return Err(SendError::Closed);
        }
        if inner.queue_is_full() {
            let failed = inner.offer();
            if inner.queue_is_full() {
                if failed {
                    // The connection will say how it ended.
                    inner.wake_connection();
                    return Err(SendError::Closed);
                }
                inner.overflow();
                return Err(SendError::Overflow);
            }
        }
        inner.shared.borrow_mut().outbox.push_back(message);
        inner.wake_connection();
        Ok(())
    }

    /// Closes the connection, once the messages queued before have gone out.
    /// From here on [`Socket::message`] gives `None` and [`Socket::send`]
    /// fails. Does nothing if the connection has already ended: the first
    /// cause stands.
    ///
    /// Returns at once: the closing handshake is the
    /// [`Connection`](super::Connection)'s work. How long that may take has
    /// no bound of its own, only each of its waits has: the Close goes out
    /// behind the messages, however slowly the client takes them. A caller
    /// that must be done by a certain time drops the connection's future
    /// then.
    pub fn close(&self, close: Close) {
        self.inner.finish(close);
    }

    /// How the connection ended, once it has: always there when
    /// [`Socket::message`] has given `None`. Messages that arrived before may
    /// still be waiting.
    pub fn end(&self) -> Option<End> {
        self.inner.end()
    }

    /// The socket's events, for work that is not waiting in
    /// [`Socket::message`] (§11.5(1)): closed as soon as the client is known
    /// to have left, or the connection has failed or broken a rule, even if
    /// messages are still waiting to be taken. The server's shutdown is passed
    /// on with its deadline.
    ///
    /// The server's own endings, [`Socket::close`] and a shutdown, do not
    /// close them: the work that goes on after those was not left by its
    /// client.
    pub fn events(&self) -> Events {
        self.inner.signals.events()
    }
}

impl Drop for Socket {
    fn drop(&mut self) {
        let inner = &*self.inner;
        inner.shared.borrow_mut().released = true;
        inner.finish(Close::new(CloseCause::Failed));
        // A connection that waits for this alone. One that is being polled,
        // by which this may have been reached, may come to wait for it.
        if inner.wire.try_borrow().map_or(true, |wire| wire.is_held()) {
            inner.wake_connection();
        }
    }
}

impl fmt::Debug for Socket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.inner.shared.borrow();
        f.debug_struct("Socket")
            .field("unread", &s.inbox.len())
            .field("queued", &s.outbox.len())
            .field("end", &s.end)
            .finish()
    }
}
