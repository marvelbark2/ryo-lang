//! Connection events: the exchange closing, and the server shutting down.
//!
//! A driver holds one [`Signals`] for each exchange and the handler holds its
//! [`Events`]. Both are flags with wakers on one worker thread (D5). The
//! flags can be read without polling, which is what a `signal_check` of the
//! runtime does (plan ch. 4.7), and waited on while the handler is neither
//! reading nor writing, which is what a turn suspended on a statement needs.
//!
//! Every waiter owns one waker slot: each [`Events`] handle has one, used by
//! [`Events::poll_closed`] and [`Events::poll_shutdown`], and each
//! [`Closed`] or [`Shutdown`] future has its own. A slot is given back when
//! its owner is dropped, so the wakers held are bounded by the waiters alive
//! now, not by every task that ever waited (a socket whose message turns
//! wait on its events, connection after connection, holds no more than the
//! turns in progress).

use std::cell::{Cell, RefCell};
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::rc::{Rc, Weak};
use std::task::{Context, Poll, Waker};
use std::time::Instant;

use smallvec::SmallVec;

/// The waker slots of one exchange. A slot index is owned by exactly one
/// handle or future; freed indices are reused.
#[derive(Default)]
struct Waiters {
    slots: SmallVec<[Option<Waker>; 2]>,
    free: SmallVec<[usize; 2]>,
}

impl Waiters {
    /// Stores `waker` in the slot `slot` names, allocating one if it names
    /// none. Returns the waker it displaced, to be dropped by the caller once
    /// the borrow has ended (dropping a waker can drop a task, which can drop
    /// a handle of this same exchange).
    fn register(&mut self, slot: &Cell<Option<usize>>, waker: &Waker) -> Option<Waker> {
        let i = match slot.get() {
            Some(i) => i,
            None => {
                let i = self.free.pop().unwrap_or_else(|| {
                    self.slots.push(None);
                    self.slots.len() - 1
                });
                slot.set(Some(i));
                i
            }
        };
        if self.slots[i].as_ref().is_some_and(|w| w.will_wake(waker)) {
            None
        } else {
            self.slots[i].replace(waker.clone())
        }
    }

    /// Gives back the slot `slot` names; returns its waker, as `register`.
    fn release(&mut self, slot: &Cell<Option<usize>>) -> Option<Waker> {
        let i = slot.take()?;
        self.free.push(i);
        self.slots[i].take()
    }

    fn take_all(&mut self) -> SmallVec<[Waker; 2]> {
        self.slots.iter_mut().filter_map(Option::take).collect()
    }
}

#[derive(Default)]
struct State {
    closed: Cell<bool>,
    shutdown: Cell<Option<Instant>>,
    waiters: RefCell<Waiters>,
}

impl State {
    fn wake_all(&self) {
        let wakers = self.waiters.borrow_mut().take_all();
        for w in wakers {
            w.wake();
        }
    }

    fn register(&self, slot: &Cell<Option<usize>>, cx: &Context<'_>) {
        let displaced = self.waiters.borrow_mut().register(slot, cx.waker());
        drop(displaced);
    }

    fn release(&self, slot: &Cell<Option<usize>>) {
        if slot.get().is_some() {
            let displaced = self.waiters.borrow_mut().release(slot);
            drop(displaced);
        }
    }

    fn close(&self) {
        if !self.closed.replace(true) {
            self.wake_all();
        }
    }

    fn shutdown(&self, deadline: Instant) {
        match self.shutdown.get() {
            Some(old) if old <= deadline => {}
            _ => {
                self.shutdown.set(Some(deadline));
                self.wake_all();
            }
        }
    }

    fn poll_closed(&self, slot: &Cell<Option<usize>>, cx: &Context<'_>) -> Poll<()> {
        if self.closed.get() {
            return Poll::Ready(());
        }
        self.register(slot, cx);
        Poll::Pending
    }

    fn poll_shutdown(&self, slot: &Cell<Option<usize>>, cx: &Context<'_>) -> Poll<Instant> {
        if let Some(d) = self.shutdown.get() {
            return Poll::Ready(d);
        }
        self.register(slot, cx);
        Poll::Pending
    }
}

/// The driver's side of one exchange's events.
///
/// Dropping it closes the exchange: an [`Events`] never waits forever on a
/// driver that has gone.
pub struct Signals {
    state: Rc<State>,
}

impl Signals {
    /// A new pair: the driver keeps the `Signals`, the handler receives the
    /// `Events` in its [`Request`](super::Request). One allocation, shared by
    /// both sides.
    pub fn new() -> (Signals, Events) {
        let state = Rc::new(State::default());
        let events = Events::of(state.clone());
        (Signals { state }, events)
    }

    /// The exchange is closed: the client went away (connection closed,
    /// stream reset) or the driver ended the exchange. Idempotent.
    pub fn close(&self) {
        self.state.close();
    }

    /// The server is shutting down (§11.8): accepted work may run until
    /// `deadline`, the end of the grace period. A later call with an earlier
    /// deadline (a second request to stop) moves it; a later deadline is
    /// ignored.
    pub fn shutdown(&self, deadline: Instant) {
        self.state.shutdown(deadline);
    }

    /// Another handler-side handle to the same events.
    pub fn events(&self) -> Events {
        Events::of(self.state.clone())
    }

    pub(crate) fn link(&self) -> SignalLink {
        SignalLink {
            state: Rc::downgrade(&self.state),
        }
    }
}

impl Drop for Signals {
    fn drop(&mut self) {
        self.state.close();
    }
}

impl fmt::Debug for Signals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Signals")
            .field("closed", &self.state.closed.get())
            .field("shutdown", &self.state.shutdown.get())
            .finish()
    }
}

/// A weak handle a driver keeps to fan a connection-wide or process-wide
/// event out to every live exchange.
pub(crate) struct SignalLink {
    state: Weak<State>,
}

impl SignalLink {
    pub(crate) fn is_live(&self) -> bool {
        self.state.strong_count() > 0
    }

    pub(crate) fn close(&self) {
        if let Some(s) = self.state.upgrade() {
            s.close();
        }
    }

    pub(crate) fn shutdown(&self, deadline: Instant) {
        if let Some(s) = self.state.upgrade() {
            s.shutdown(deadline);
        }
    }
}

/// The handler's side of one exchange's events. Cloning it is cheap.
///
/// `Events` describes one exchange. Once the exchange has ended, normally or
/// not, it reports closed: closed means the exchange is over, which is a
/// cancellation (§11.5) only while its response is still being produced.
/// Work that outlives the exchange (a continuation turn) learns of a later
/// shutdown from the process, not from here.
///
/// A handle holds one waker slot for [`Events::poll_closed`] and
/// [`Events::poll_shutdown`]: the last task to poll through a handle is the
/// one woken. Work that waits from two tasks at once uses a clone in each
/// (a clone has a slot of its own), or the futures of [`Events::closed`] and
/// [`Events::shutdown`], which have one each.
pub struct Events {
    state: Rc<State>,
    slot: Cell<Option<usize>>,
}

impl Events {
    fn of(state: Rc<State>) -> Events {
        Events {
            state,
            slot: Cell::new(None),
        }
    }

    /// Whether the exchange is closed.
    pub fn is_closed(&self) -> bool {
        self.state.closed.get()
    }

    /// The end of the grace period, once shutdown has begun.
    pub fn shutdown_deadline(&self) -> Option<Instant> {
        self.state.shutdown.get()
    }

    /// `Ready` once the exchange is closed. While pending, the waker is kept
    /// in this handle's slot, replacing the one before it.
    pub fn poll_closed(&self, cx: &mut Context<'_>) -> Poll<()> {
        self.state.poll_closed(&self.slot, cx)
    }

    /// `Ready` with the deadline once shutdown has begun. While pending, the
    /// waker is kept in this handle's slot, replacing the one before it.
    pub fn poll_shutdown(&self, cx: &mut Context<'_>) -> Poll<Instant> {
        self.state.poll_shutdown(&self.slot, cx)
    }

    /// A future that completes when the exchange is closed, with a waker
    /// slot of its own, given back when it is dropped.
    pub fn closed(&self) -> Closed<'_> {
        Closed {
            events: self,
            slot: Cell::new(None),
        }
    }

    /// A future that completes with the deadline when shutdown begins, with
    /// a waker slot of its own, given back when it is dropped.
    pub fn shutdown(&self) -> Shutdown<'_> {
        Shutdown {
            events: self,
            slot: Cell::new(None),
        }
    }
}

impl Clone for Events {
    fn clone(&self) -> Events {
        Events::of(self.state.clone())
    }
}

impl Drop for Events {
    fn drop(&mut self) {
        self.state.release(&self.slot);
    }
}

impl fmt::Debug for Events {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Events")
            .field("closed", &self.state.closed.get())
            .field("shutdown", &self.state.shutdown.get())
            .finish()
    }
}

/// The future of [`Events::closed`].
#[must_use = "futures do nothing unless polled"]
pub struct Closed<'a> {
    events: &'a Events,
    slot: Cell<Option<usize>>,
}

impl Future for Closed<'_> {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.events.state.poll_closed(&self.slot, cx)
    }
}

impl Drop for Closed<'_> {
    fn drop(&mut self) {
        self.events.state.release(&self.slot);
    }
}

impl fmt::Debug for Closed<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Closed")
            .field("events", self.events)
            .finish()
    }
}

/// The future of [`Events::shutdown`].
#[must_use = "futures do nothing unless polled"]
pub struct Shutdown<'a> {
    events: &'a Events,
    slot: Cell<Option<usize>>,
}

impl Future for Shutdown<'_> {
    type Output = Instant;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Instant> {
        self.events.state.poll_shutdown(&self.slot, cx)
    }
}

impl Drop for Shutdown<'_> {
    fn drop(&mut self) {
        self.events.state.release(&self.slot);
    }
}

impl fmt::Debug for Shutdown<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shutdown")
            .field("events", self.events)
            .finish()
    }
}
