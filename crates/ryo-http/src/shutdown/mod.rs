//! Stopping a server without dropping what it has begun (§11.8): each worker
//! closes its listeners, passes the deadline to its exchanges, waits for them
//! until then, and cancels whatever is left.
//!
//! # The parts
//!
//! - [`ProcessShutdown`] is the process's controller: `Send`, `Sync`, cheap to
//!   clone. [`ProcessShutdown::stop`] asks the process to stop; the grace period
//!   is `server.shutdown_grace` of §25.2 ([`DEFAULT_GRACE`] unless
//!   configured), counted from that request.
//! - Each worker thread makes a [`WorkerShutdown`] with
//!   [`ProcessShutdown::worker`] and runs [`WorkerShutdown::run`] as its main
//!   future. It hands out [`Drain`] handles to the worker's accept loops
//!   ([`crate::listen`]) and connection drivers.
//! - A connection driver holds a [`ConnectionGuard`] for each connection
//!   and opens an [`Exchange`] for each exchange ([`Drain::exchange`]). The
//!   drain owns every exchange's [`Signals`](crate::api::Signals), so the
//!   shutdown reaches each of them, whatever the protocol. The drivers of
//!   this crate do so in [`h1::serve_drained`](crate::h1::serve_drained),
//!   [`h2::serve_drained`](crate::h2::serve_drained) and
//!   [`h2::serve_cleartext_drained`](crate::h2::serve_cleartext_drained),
//!   which [`listen::serve`](crate::listen::serve) chooses among.
//!
//! # The sequence, per worker
//!
//! | Phase | What happens |
//! |---|---|
//! | [`Phase::Running`] | Accepting and serving. |
//! | [`Phase::Stopping`] | §11.8(1): the accept loops return and close their sockets. §11.8(2): every open exchange's events learn the deadline ([`Events::shutdown_deadline`](crate::api::Events::shutdown_deadline)), and so does every exchange opened later (a request already on its way on an open connection); connection drivers see [`Drain::stopping`] complete and begin their protocol's graceful close. Work runs on. |
//! | [`Phase::Cancelling`] | §11.8(4), only if work is left at the deadline: every open exchange's events are closed, which is cancellation for its turn (§11.5(1)); the drain waits for at most the unwind allowance while the turns unwind in place (§11.5(3), obligation 6 of the crate root). |
//! | [`Phase::Stopped`] | The worker returns from its executor. A future still pending is abandoned with it, and only then. |
//!
//! The drain ends early, without cancellation, as soon as every connection
//! and exchange of the worker has ended. §11.8(3) (sockets closed with 1001,
//! streams ended) is the web runtime's answer to the shutdown signal on an
//! open socket's or stream's events, which stay registered for as long as
//! the upgraded connection or stream lasts. §11.8(1)'s jobs and §11.8(5)
//! belong to the job runner (`ryo-jobs`), which may not depend on this
//! crate; it reads the same request to stop from the process.
//!
//! # Time
//!
//! Every deadline is read from and slept on with a [`Clock`]:
//! [`SystemClock`] in a server, [`ManualClock`] in tests and in the
//! conformance harness. [`Signals::shutdown`](crate::api::Signals::shutdown)
//! takes a [`std::time::Instant`], so the manual clock hands out real
//! instants (an origin plus the time advanced) rather than a time line of
//! its own: deadlines reach the handlers unchanged.
//!
//! # Decisions, and the alternatives rejected
//!
//! 1. **The drain owns the exchanges' signals.** A driver opens each
//!    exchange through [`Drain::exchange`] and keeps the [`Exchange`]
//!    handle; the drain keeps the [`Signals`](crate::api::Signals) in a slab
//!    whose slots are reused. Rejected: each driver fanning the shutdown out
//!    to its own exchanges (every driver would repeat it, and one that
//!    forgot would leave turns that never hear of the deadline); and a list
//!    of weak references to each exchange's state (one more allocation per
//!    exchange, and a list that grows until swept).
//! 2. **The drain counts connections as well as exchanges.** An idle
//!    keep-alive connection is not work, but the worker cannot know whether
//!    a request is arriving on it; the drain waits until its driver has
//!    closed it, which a driver does at once for an idle connection when
//!    stopping begins. Counting exchanges alone would let the worker stop
//!    while a request head is half read.
//! 3. **Cancellation is closing the exchange's events.** The transport
//!    interface has one way to tell a turn its exchange is over
//!    ([`Signals::close`](crate::api::Signals::close)), and the web runtime
//!    turns that into the signal of §11.5. A second "cancelled" flag in the
//!    interface was rejected: it would change a frozen contract for no
//!    difference in behaviour.
//! 4. **A bounded wait after cancellation.** Cancellation is delivered at a
//!    task's next suspension point (§11.5(2)) and a task that never suspends
//!    is never interrupted, so waiting for every task to unwind could hang
//!    the process. The worker waits for at most
//!    [`ShutdownConfig::unwind`] ([`DEFAULT_UNWIND`]), counted from the
//!    moment cancellation is sent, and then abandons what is left. §9.6(6)
//!    bounds a cancelled task's deferred work by the grace period itself,
//!    but §11.8(4) sends cancellation only when that period is over: read
//!    together they leave a cancelled turn no time at all, and §25.2 has no
//!    key for more. The allowance is therefore a duration of its own, set
//!    through this interface only. It does not follow the configured grace
//!    period, so it may be longer than a short one or shorter than a second
//!    one would be (SFI-110).
//! 5. **The earliest deadline wins.** A second request to stop may bring
//!    the deadline forward ([`ProcessShutdown::stop_by`], with
//!    [`Clock::now`] for "cancel now"), never push it back, as
//!    [`Signals::shutdown`](crate::api::Signals::shutdown) does for one
//!    exchange. Rejected: a second signal that restarts the grace period
//!    (an operator pressing Ctrl-C twice would wait longer, not shorter).
//! 6. **A `tokio::sync::watch` channel carries the request to the
//!    workers.** It is the one cross-thread part: everything per worker is
//!    `Rc` and `Cell`, with no atomics on the request path (D5). Rejected:
//!    an atomic flag polled by each worker (a poll interval, or a waker
//!    registry of its own).

mod clock;
mod drain;
mod lifecycle;
mod waiters;

use std::fmt;
use std::sync::Arc;
use std::time::{Duration, Instant};

use tokio::sync::watch;

/// `now + duration`, saturating at the latest representable instant.
pub(crate) use clock::saturating_add as later;
pub use clock::{Clock, ManualClock, Sleep, SystemClock};
pub(crate) use drain::LoopConnections;
pub use drain::{
    CancelledFuture, ConnectionGuard, Drain, DrainReport, Exchange, Phase, StoppingFuture,
    WorkerShutdown,
};
pub(crate) use lifecycle::{Handle, Lifecycle, last_look};

/// The grace period when `ryo.toml` sets no `server.shutdown_grace`
/// (§11.8(2), §25.2).
pub const DEFAULT_GRACE: Duration = Duration::from_secs(30);

/// How long a worker waits, after cancellation, for cancelled turns to
/// unwind before it stops (decision 4).
pub const DEFAULT_UNWIND: Duration = Duration::from_secs(5);

/// The durations of a shutdown.
///
/// Fields are public and the struct is `#[non_exhaustive]`: start from
/// [`ShutdownConfig::default`] or [`ShutdownConfig::with_grace`] and assign.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub struct ShutdownConfig {
    /// `server.shutdown_grace`: how long turns in progress run on after the
    /// request to stop (§11.8(2)). Zero cancels at once.
    pub grace: Duration,
    /// The longest wait for cancelled turns to unwind, counted from the
    /// moment cancellation is sent.
    pub unwind: Duration,
}

impl ShutdownConfig {
    /// `grace` as the grace period, and the default unwind allowance.
    pub fn with_grace(grace: Duration) -> ShutdownConfig {
        ShutdownConfig {
            grace,
            unwind: DEFAULT_UNWIND,
        }
    }
}

impl Default for ShutdownConfig {
    fn default() -> ShutdownConfig {
        ShutdownConfig::with_grace(DEFAULT_GRACE)
    }
}

struct Inner {
    config: ShutdownConfig,
    clock: Arc<dyn Clock>,
    deadline: watch::Sender<Option<Instant>>,
}

/// The process's shutdown controller. `Send` and `Sync`; clones share one
/// request to stop.
#[derive(Clone)]
pub struct ProcessShutdown {
    inner: Arc<Inner>,
}

impl ProcessShutdown {
    /// A controller on the system clock.
    pub fn new(config: ShutdownConfig) -> ProcessShutdown {
        ProcessShutdown::with_clock(config, Arc::new(SystemClock))
    }

    /// A controller on `clock`.
    pub fn with_clock(config: ShutdownConfig, clock: Arc<dyn Clock>) -> ProcessShutdown {
        let (deadline, _) = watch::channel(None);
        ProcessShutdown {
            inner: Arc::new(Inner {
                config,
                clock,
                deadline,
            }),
        }
    }

    /// The durations.
    pub fn config(&self) -> &ShutdownConfig {
        &self.inner.config
    }

    /// The clock deadlines are read from.
    pub fn clock(&self) -> &Arc<dyn Clock> {
        &self.inner.clock
    }

    /// Asks the process to stop (§11.8): the grace period ends at the
    /// clock's current time plus [`ShutdownConfig::grace`]. Returns the
    /// deadline in force, which is an earlier one if the process was already
    /// asked to stop sooner.
    pub fn stop(&self) -> Instant {
        let now = self.inner.clock.now();
        self.stop_by(clock::saturating_add(now, self.inner.config.grace))
    }

    /// Asks the process to stop with the grace period ending at `deadline`.
    /// An earlier deadline than the one in force replaces it; a later one is
    /// ignored (decision 5). `stop_by(clock.now())` cancels what is left at
    /// once. Returns the deadline in force.
    pub fn stop_by(&self, deadline: Instant) -> Instant {
        self.inner
            .deadline
            .send_if_modified(|current| match current {
                Some(d) if *d <= deadline => false,
                _ => {
                    *current = Some(deadline);
                    true
                }
            });
        // Just set, or an earlier one kept.
        self.inner.deadline.borrow().unwrap_or(deadline)
    }

    /// The end of the grace period, once the process has been asked to
    /// stop.
    pub fn deadline(&self) -> Option<Instant> {
        *self.inner.deadline.borrow()
    }

    /// Whether the process has been asked to stop.
    pub fn is_stopping(&self) -> bool {
        self.deadline().is_some()
    }

    /// The shutdown of one worker, made on the worker's thread. Each worker
    /// makes exactly one and runs it ([`WorkerShutdown::run`]).
    pub fn worker(&self) -> WorkerShutdown {
        WorkerShutdown::new(self.clone(), self.inner.deadline.subscribe())
    }
}

impl fmt::Debug for ProcessShutdown {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ProcessShutdown")
            .field("config", &self.inner.config)
            .field("clock", &self.inner.clock)
            .field("deadline", &self.deadline())
            .finish()
    }
}
