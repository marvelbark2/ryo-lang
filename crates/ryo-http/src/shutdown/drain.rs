//! One worker's part of a shutdown: its connections, its exchanges, and the
//! sequence of §11.8 run over them.

use std::cell::{Cell, RefCell};
use std::fmt;
use std::future::Future;
use std::pin::{Pin, pin};
use std::rc::Rc;
use std::task::{Context, Poll, Waker};
use std::time::Instant;

use tokio::sync::watch;

use super::ProcessShutdown;
use super::clock::saturating_add;
use super::waiters::Waiters;
use crate::api::{Events, Signals};

/// Where a worker is in the shutdown sequence of §11.8.
///
/// Consumers match it case by case, so it is exhaustive (D-20): a phase
/// added later is a compile error at every `match`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Phase {
    /// Accepting and serving.
    Running,
    /// §11.8(1) and (2): accepting has stopped, every exchange has been told
    /// the grace period ends at `deadline`, and work in progress runs on.
    Stopping {
        /// The end of the grace period.
        deadline: Instant,
    },
    /// §11.8(4): the grace period has passed and every remaining exchange
    /// has received cancellation; the worker waits, for at most the unwind
    /// allowance, for them to unwind (§11.5(3)).
    Cancelling,
    /// The drain is over. Exchanges opened from now on are cancelled at
    /// once.
    Stopped,
}

/// The state shared by a worker's [`Drain`] handles.
struct State {
    phase: Phase,
    /// The deadline in force once stopping began.
    deadline: Option<Instant>,
    /// The exchanges' signals, a slab indexed by [`Exchange::key`]. A slot
    /// is reused once its exchange ends, so a worker that serves the same
    /// number of exchanges at a time stops allocating after the first ones.
    exchanges: Vec<Option<Signals>>,
    free: Vec<usize>,
    live_exchanges: usize,
    connections: usize,
    /// Exchanges that ended while stopping, before the deadline.
    completed_in_grace: usize,
    /// Exchanges that received cancellation at the deadline, or on opening
    /// after it.
    cancelled: usize,
    stopping: Waiters,
    cancelled_waiters: Waiters,
    idle: Waiters,
}

/// What an exchange's events are told.
#[derive(Clone, Copy)]
enum Tell {
    /// Stopping began: the end of the grace period.
    Shutdown(Instant),
    /// Cancellation.
    Close,
}

/// The connections one accept loop has open, for its own limit: a loop is
/// held back by the connections it accepted, never by those of another
/// listener on the same worker.
#[derive(Default)]
pub(crate) struct LoopConnections {
    open: Cell<usize>,
    /// The loop, waiting at its limit.
    waiting: Cell<Option<Waker>>,
}

impl LoopConnections {
    /// `Ready` once fewer than `limit` of the loop's connections are open.
    /// The loop polls its [`StoppingFuture`] beside this, so that stopping
    /// ends the wait too.
    pub(crate) fn poll_below(&self, limit: usize, cx: &Context<'_>) -> Poll<()> {
        if self.open.get() < limit {
            return Poll::Ready(());
        }
        let displaced = self.waiting.replace(Some(cx.waker().clone()));
        drop(displaced);
        Poll::Pending
    }

    /// The loop has ended: forgets its waker.
    pub(crate) fn finish(&self) {
        drop(self.waiting.take());
    }

    fn end(&self) {
        self.open.set(self.open.get() - 1);
        if let Some(w) = self.waiting.take() {
            w.wake();
        }
    }
}

struct Inner {
    shutdown: ProcessShutdown,
    state: RefCell<State>,
}

/// A worker's handle to its drain: what its accept loops and connection
/// drivers use. Cheap to clone; not `Send` (a worker's connections never
/// leave it, D5).
///
/// Made by [`WorkerShutdown::drain`]. Every handle of one worker sees the
/// same [`Phase`].
#[derive(Clone)]
pub struct Drain {
    inner: Rc<Inner>,
}

impl Drain {
    /// The worker's phase.
    pub fn phase(&self) -> Phase {
        self.inner.state.borrow().phase
    }

    /// Whether stopping has begun (any phase but [`Phase::Running`]).
    pub fn is_stopping(&self) -> bool {
        self.phase() != Phase::Running
    }

    /// The end of the grace period, once stopping has begun. It may move
    /// earlier (a second request to stop, [`ProcessShutdown::stop_by`]), never
    /// later.
    pub fn deadline(&self) -> Option<Instant> {
        self.inner.state.borrow().deadline
    }

    /// The process's shutdown controller.
    pub fn shutdown(&self) -> &ProcessShutdown {
        &self.inner.shutdown
    }

    /// Connections open on this worker.
    pub fn connections(&self) -> usize {
        self.inner.state.borrow().connections
    }

    /// Exchanges open on this worker.
    pub fn exchanges(&self) -> usize {
        self.inner.state.borrow().live_exchanges
    }

    /// Counts a connection until the guard is dropped. The drain is over
    /// only when every connection and every exchange has ended (or the
    /// unwind allowance has passed).
    pub fn connection(&self) -> ConnectionGuard {
        self.inner.state.borrow_mut().connections += 1;
        ConnectionGuard {
            drain: self.clone(),
            accepted_by: None,
        }
    }

    /// As [`Drain::connection`], counted by the accept loop too.
    pub(crate) fn connection_of(&self, accepted_by: &Rc<LoopConnections>) -> ConnectionGuard {
        accepted_by.open.set(accepted_by.open.get() + 1);
        let mut guard = self.connection();
        guard.accepted_by = Some(accepted_by.clone());
        guard
    }

    /// Opens an exchange: the driver keeps the [`Exchange`] for as long as
    /// the exchange lasts (obligation 6 of the crate root: until its future
    /// completes, and for an accepted upgrade until the upgraded connection
    /// closes) and hands the [`Events`] to the handler in its request or
    /// refusal.
    ///
    /// The drain owns the exchange's [`Signals`], so that shutdown reaches
    /// every exchange open on the worker: when stopping begins (or at once,
    /// if it already has) the events learn the deadline, and when the grace
    /// period passes (or at once, if it already has) they are closed, which
    /// is the handler's cancellation (§11.5(1)).
    ///
    /// Allocates the events' shared state ([`Signals::new`]); the drain's
    /// slot is reused once an exchange ends.
    pub fn exchange(&self) -> (Exchange, Events) {
        let (signals, events) = Signals::new();
        let (phase, deadline) = {
            let s = self.inner.state.borrow();
            (s.phase, s.deadline)
        };
        if let Some(d) = deadline {
            signals.shutdown(d);
        }
        let cancel = matches!(phase, Phase::Cancelling | Phase::Stopped);
        if cancel {
            signals.close();
        }
        let key = {
            let mut s = self.inner.state.borrow_mut();
            s.live_exchanges += 1;
            if cancel {
                s.cancelled += 1;
            }
            match s.free.pop() {
                Some(i) => {
                    s.exchanges[i] = Some(signals);
                    i
                }
                None => {
                    s.exchanges.push(Some(signals));
                    s.exchanges.len() - 1
                }
            }
        };
        (
            Exchange {
                drain: self.clone(),
                key,
            },
            events,
        )
    }

    /// A future that completes with the deadline once stopping begins:
    /// the accept loops stop accepting (§11.8(1)) and connection drivers
    /// begin their protocol's graceful close (HTTP/1.1: no further request
    /// on the connection; HTTP/2: `GOAWAY`).
    pub fn stopping(&self) -> StoppingFuture {
        StoppingFuture {
            drain: self.clone(),
            slot: Cell::new(None),
        }
    }

    /// A future that completes once the grace period has passed and
    /// cancellation has been sent (§11.8(4)). The drain has already closed
    /// every exchange's events; a connection driver keeps polling the
    /// handlers it holds, which unwind in place (obligation 6).
    pub fn cancelled(&self) -> CancelledFuture {
        CancelledFuture {
            drain: self.clone(),
            slot: Cell::new(None),
        }
    }

    pub(crate) fn poll_stopping(
        &self,
        slot: &Cell<Option<usize>>,
        cx: &Context<'_>,
    ) -> Poll<Instant> {
        let displaced = {
            let mut s = self.inner.state.borrow_mut();
            if let Some(d) = s.deadline {
                return Poll::Ready(d);
            }
            s.stopping.register(slot, cx.waker())
        };
        drop(displaced);
        Poll::Pending
    }

    fn poll_cancelled(&self, slot: &Cell<Option<usize>>, cx: &Context<'_>) -> Poll<()> {
        let displaced = {
            let mut s = self.inner.state.borrow_mut();
            if matches!(s.phase, Phase::Cancelling | Phase::Stopped) {
                return Poll::Ready(());
            }
            s.cancelled_waiters.register(slot, cx.waker())
        };
        drop(displaced);
        Poll::Pending
    }

    fn poll_idle(&self, slot: &Cell<Option<usize>>, cx: &Context<'_>) -> Poll<()> {
        let displaced = {
            let mut s = self.inner.state.borrow_mut();
            if s.connections == 0 && s.live_exchanges == 0 {
                return Poll::Ready(());
            }
            s.idle.register(slot, cx.waker())
        };
        drop(displaced);
        Poll::Pending
    }

    fn release(&self, which: Kind, slot: &Cell<Option<usize>>) {
        if slot.get().is_none() {
            return;
        }
        let displaced = {
            let mut s = self.inner.state.borrow_mut();
            match which {
                Kind::Stopping => s.stopping.release(slot),
                Kind::Cancelled => s.cancelled_waiters.release(slot),
                Kind::Idle => s.idle.release(slot),
            }
        };
        drop(displaced);
    }

    /// Enters stopping with `deadline`, or moves an earlier deadline in.
    /// Tells every open exchange, then wakes the waiters.
    fn begin_stopping(&self, deadline: Instant) {
        let wake = {
            let mut s = self.inner.state.borrow_mut();
            match s.deadline {
                Some(d) if d <= deadline => return,
                _ => {}
            }
            s.deadline = Some(deadline);
            if s.phase == Phase::Running {
                s.phase = Phase::Stopping { deadline };
            } else if let Phase::Stopping { .. } = s.phase {
                s.phase = Phase::Stopping { deadline };
            }
            s.stopping.take_all()
        };
        self.tell_all(Tell::Shutdown(deadline));
        for w in wake {
            w.wake();
        }
    }

    /// §11.8(4): cancellation for every exchange still open.
    fn begin_cancelling(&self) {
        let wake = {
            let mut s = self.inner.state.borrow_mut();
            s.phase = Phase::Cancelling;
            s.cancelled += s.live_exchanges;
            s.cancelled_waiters.take_all()
        };
        self.tell_all(Tell::Close);
        for w in wake {
            w.wake();
        }
    }

    /// Tells every open exchange. The slab is not borrowed while an exchange
    /// is told: that wakes the exchange's waiters, and a waker may do
    /// anything, including open or end another exchange. One opened during
    /// the walk already knows (the phase was set first), and being told
    /// twice changes nothing.
    fn tell_all(&self, what: Tell) {
        let mut key = 0;
        while key < self.inner.state.borrow().exchanges.len() {
            self.tell(key, what);
            key += 1;
        }
    }

    /// Tells the exchange in slot `key`, if one is open, through a weak
    /// handle taken out of the slab first.
    fn tell(&self, key: usize, what: Tell) {
        let link = self.inner.state.borrow().exchanges[key]
            .as_ref()
            .map(Signals::link);
        if let Some(link) = link {
            match what {
                Tell::Shutdown(deadline) => link.shutdown(deadline),
                Tell::Close => link.close(),
            }
        }
    }

    fn end_exchange(&self, key: usize) {
        let (signals, wake) = {
            let mut s = self.inner.state.borrow_mut();
            let signals = s.exchanges[key].take();
            s.free.push(key);
            s.live_exchanges -= 1;
            if matches!(s.phase, Phase::Stopping { .. }) {
                s.completed_in_grace += 1;
            }
            let wake = if s.live_exchanges == 0 && s.connections == 0 {
                s.idle.take_all()
            } else {
                Default::default()
            };
            (signals, wake)
        };
        // Dropped outside the borrow: dropping `Signals` closes the events
        // and wakes the handler's waiters.
        drop(signals);
        for w in wake {
            w.wake();
        }
    }

    fn end_connection(&self) {
        let wake = {
            let mut s = self.inner.state.borrow_mut();
            s.connections -= 1;
            if s.live_exchanges == 0 && s.connections == 0 {
                s.idle.take_all()
            } else {
                Default::default()
            }
        };
        for w in wake {
            w.wake();
        }
    }

    fn idle(&self) -> IdleFuture {
        IdleFuture {
            drain: self.clone(),
            slot: Cell::new(None),
        }
    }
}

impl fmt::Debug for Drain {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.inner.state.borrow();
        f.debug_struct("Drain")
            .field("phase", &s.phase)
            .field("connections", &s.connections)
            .field("exchanges", &s.live_exchanges)
            .finish()
    }
}

#[derive(Clone, Copy)]
enum Kind {
    Stopping,
    Cancelled,
    Idle,
}

/// The future of [`Drain::stopping`].
#[must_use = "futures do nothing unless polled"]
pub struct StoppingFuture {
    drain: Drain,
    slot: Cell<Option<usize>>,
}

impl Future for StoppingFuture {
    type Output = Instant;
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Instant> {
        self.drain.poll_stopping(&self.slot, cx)
    }
}

impl Drop for StoppingFuture {
    fn drop(&mut self) {
        self.drain.release(Kind::Stopping, &self.slot);
    }
}

impl fmt::Debug for StoppingFuture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StoppingFuture").finish_non_exhaustive()
    }
}

/// The future of [`Drain::cancelled`].
#[must_use = "futures do nothing unless polled"]
pub struct CancelledFuture {
    drain: Drain,
    slot: Cell<Option<usize>>,
}

impl Future for CancelledFuture {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.drain.poll_cancelled(&self.slot, cx)
    }
}

impl Drop for CancelledFuture {
    fn drop(&mut self) {
        self.drain.release(Kind::Cancelled, &self.slot);
    }
}

impl fmt::Debug for CancelledFuture {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("CancelledFuture").finish_non_exhaustive()
    }
}

struct IdleFuture {
    drain: Drain,
    slot: Cell<Option<usize>>,
}

impl Future for IdleFuture {
    type Output = ();
    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        self.drain.poll_idle(&self.slot, cx)
    }
}

impl Drop for IdleFuture {
    fn drop(&mut self) {
        self.drain.release(Kind::Idle, &self.slot);
    }
}

/// One open connection, counted by its worker's drain until dropped.
///
/// The connection's driver holds it for the connection's life and reaches
/// the drain through it: [`Drain::stopping`] to begin a graceful close,
/// [`Drain::exchange`] for each exchange.
pub struct ConnectionGuard {
    drain: Drain,
    /// The accept loop that counts the connection against its limit.
    accepted_by: Option<Rc<LoopConnections>>,
}

impl ConnectionGuard {
    /// The worker's drain.
    pub fn drain(&self) -> &Drain {
        &self.drain
    }
}

impl Drop for ConnectionGuard {
    fn drop(&mut self) {
        if let Some(accepted_by) = self.accepted_by.take() {
            accepted_by.end();
        }
        self.drain.end_connection();
    }
}

impl fmt::Debug for ConnectionGuard {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectionGuard")
            .field("drain", &self.drain)
            .finish()
    }
}

/// One open exchange, registered with its worker's drain until dropped.
///
/// The drain owns the exchange's [`Signals`]; this handle is the driver's
/// side of them. Dropping it ends the exchange, which closes its events
/// (as dropping `Signals` does).
pub struct Exchange {
    drain: Drain,
    key: usize,
}

impl Exchange {
    /// The client went away (connection closed, stream reset): closes the
    /// exchange's events. Idempotent.
    pub fn close(&self) {
        self.drain.tell(self.key, Tell::Close);
    }

    /// Another handler-side handle to the exchange's events.
    pub fn events(&self) -> Events {
        let s = self.drain.inner.state.borrow();
        match &s.exchanges[self.key] {
            Some(signals) => signals.events(),
            // The slot is emptied only by this handle's drop.
            None => unreachable!("an open exchange always has its signals"),
        }
    }

    /// The exchange's slot in the drain: unique among the worker's open
    /// exchanges, reused after this one ends.
    pub fn key(&self) -> usize {
        self.key
    }
}

impl Drop for Exchange {
    fn drop(&mut self) {
        self.drain.end_exchange(self.key);
    }
}

impl fmt::Debug for Exchange {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Exchange").field("key", &self.key).finish()
    }
}

/// What a worker's drain did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct DrainReport {
    /// The end of the grace period in force when the drain ended.
    pub deadline: Instant,
    /// When the drain ended, by the shutdown's clock.
    pub finished_at: Instant,
    /// Whether every connection and exchange ended before the deadline,
    /// so that no cancellation was sent.
    pub within_grace: bool,
    /// Exchanges that ended after stopping began and before the deadline.
    ///
    /// An exchange ends when its driver has the whole response, which a slow
    /// HTTP/2 client may still have to read. Its connection stays open for
    /// that (module [`h2`](crate::h2), section Closing), so with
    /// [`within_grace`](DrainReport::within_grace) nothing was cut off by
    /// the deadline; without it, a connection that ended as
    /// [`GraceExpired`](crate::limits::ConnectionEnd::GraceExpired) may have
    /// cut off a response counted here.
    pub completed_in_grace: usize,
    /// Exchanges that received cancellation: open at the deadline, or
    /// opened after it.
    pub cancelled: usize,
    /// Exchanges still open when the unwind allowance ran out; the worker
    /// abandons them when it stops.
    pub abandoned_exchanges: usize,
    /// Connections still open when the unwind allowance ran out.
    pub abandoned_connections: usize,
}

/// A worker's shutdown: made on the worker's thread by
/// [`ProcessShutdown::worker`], it hands out [`Drain`] handles and runs the
/// sequence of §11.8 once.
///
/// ```no_run
/// # async fn worker(shutdown: ryo_http::shutdown::ProcessShutdown) {
/// let worker = shutdown.worker();
/// let drain = worker.drain();
/// // give `drain` to the accept loop and the connection drivers, then:
/// let report = worker.run().await;
/// # let _ = (drain, report);
/// # }
/// ```
pub struct WorkerShutdown {
    drain: Drain,
    requests: watch::Receiver<Option<Instant>>,
}

impl WorkerShutdown {
    pub(super) fn new(
        shutdown: ProcessShutdown,
        requests: watch::Receiver<Option<Instant>>,
    ) -> Self {
        let state = State {
            phase: Phase::Running,
            deadline: None,
            exchanges: Vec::new(),
            free: Vec::new(),
            live_exchanges: 0,
            connections: 0,
            completed_in_grace: 0,
            cancelled: 0,
            stopping: Waiters::default(),
            cancelled_waiters: Waiters::default(),
            idle: Waiters::default(),
        };
        WorkerShutdown {
            drain: Drain {
                inner: Rc::new(Inner {
                    shutdown,
                    state: RefCell::new(state),
                }),
            },
            requests,
        }
    }

    /// A handle to this worker's drain.
    pub fn drain(&self) -> Drain {
        self.drain.clone()
    }

    /// Runs the sequence of §11.8 on this worker and returns what it did:
    ///
    /// 1. waits for the process to be asked to stop ([`ProcessShutdown::stop`]);
    /// 2. enters [`Phase::Stopping`]: the accept loops stop accepting
    ///    (§11.8(1)), every open exchange is told the end of the grace
    ///    period (a later one learns it when it opens) and connection
    ///    drivers begin their graceful close; work in progress runs on
    ///    (§11.8(2));
    /// 3. waits until every connection and exchange has ended, or the
    ///    deadline passes (a second request may move it earlier);
    /// 4. if the deadline passed, enters [`Phase::Cancelling`]: every open
    ///    exchange receives cancellation, its events closed (§11.8(4)), and
    ///    the worker waits for at most the unwind allowance, counted from
    ///    that moment, for them to unwind (§11.5(3));
    /// 5. enters [`Phase::Stopped`].
    ///
    /// The worker then returns from its executor; any future still pending
    /// is abandoned with it, and only then (obligation 6 of the crate root).
    pub async fn run(mut self) -> DrainReport {
        let shutdown = self.drain.inner.shutdown.clone();
        let clock = shutdown.clock().clone();
        let mut deadline = loop {
            if let Some(d) = *self.requests.borrow_and_update() {
                break d;
            }
            if self.requests.changed().await.is_err() {
                // Unreachable while this worker holds a `ProcessShutdown`, which
                // keeps the sender alive; treated as never being asked.
                std::future::pending::<()>().await;
            }
        };
        self.drain.begin_stopping(deadline);

        // Stopping: until idle, or the deadline. A request to stop sooner
        // (an earlier deadline) restarts the wait.
        let mut requests_open = true;
        let within_grace = loop {
            let outcome = {
                let mut idle = pin!(self.drain.idle());
                let mut sleep = clock.sleep_until(deadline);
                let mut changed = pin!(self.requests.changed());
                std::future::poll_fn(|cx| {
                    if idle.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(Wake::Idle);
                    }
                    if sleep.as_mut().poll(cx).is_ready() {
                        return Poll::Ready(Wake::Deadline);
                    }
                    if requests_open && let Poll::Ready(r) = changed.as_mut().poll(cx) {
                        // An error means every sender is gone, which cannot
                        // happen while this worker holds a `ProcessShutdown`; the
                        // finished future is never polled again.
                        return Poll::Ready(match r {
                            Ok(()) => Wake::Request,
                            Err(_) => Wake::Closed,
                        });
                    }
                    Poll::Pending
                })
                .await
            };
            match outcome {
                Wake::Idle => break true,
                Wake::Deadline => break false,
                Wake::Closed => requests_open = false,
                Wake::Request => {
                    if let Some(d) = *self.requests.borrow_and_update()
                        && d < deadline
                    {
                        deadline = d;
                        self.drain.begin_stopping(d);
                    }
                }
            }
        };

        if !within_grace {
            self.drain.begin_cancelling();
            // From now, not from the deadline: a worker that reaches the
            // deadline late (a blocking call, a suspended machine) still
            // gives the turns the whole allowance.
            let unwind_end = saturating_add(clock.now(), shutdown.config().unwind);
            let mut idle = pin!(self.drain.idle());
            let mut sleep = clock.sleep_until(unwind_end);
            std::future::poll_fn(|cx| {
                if idle.as_mut().poll(cx).is_ready() || sleep.as_mut().poll(cx).is_ready() {
                    return Poll::Ready(());
                }
                Poll::Pending
            })
            .await;
        }

        let mut s = self.drain.inner.state.borrow_mut();
        s.phase = Phase::Stopped;
        let wake = s.cancelled_waiters.take_all();
        let report = DrainReport {
            deadline,
            finished_at: clock.now(),
            within_grace,
            completed_in_grace: s.completed_in_grace,
            cancelled: s.cancelled,
            abandoned_exchanges: s.live_exchanges,
            abandoned_connections: s.connections,
        };
        drop(s);
        for w in wake {
            w.wake();
        }
        report
    }
}

impl fmt::Debug for WorkerShutdown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WorkerShutdown")
            .field("drain", &self.drain)
            .finish()
    }
}

enum Wake {
    Idle,
    Deadline,
    Request,
    Closed,
}
