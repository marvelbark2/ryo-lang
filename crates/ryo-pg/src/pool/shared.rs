//! What the workers of a pool share: the queue behind its lock, and what is
//! read without it.

use std::fmt;
use std::future::Future;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::Waker;
use std::time::Instant;

use tokio::runtime;
use tokio::sync::Notify;

use super::counts::Counts;
use super::plans::Cache;
use super::queue::{Effects, End, Homed, Pauses, Place, Queue};
use super::{Limits, PoolStats};
use crate::conn::{Conn, Connector};

/// A connection's home: the runtime that its socket is registered with. (Two
/// workers in one runtime, a test's say, are one home.)
pub(crate) type Home = runtime::Id;

/// An open connection with what goes with it.
pub(crate) struct Held {
    pub conn: Conn,
    pub plans: Cache,
    pub home: Home,
}

impl Homed for Box<Held> {
    type Home = Home;
    fn home(&self) -> Home {
        self.home
    }
}

pub(crate) type PoolQueue = Queue<Box<Held>, Waker>;
pub(crate) type PoolEffects = Effects<Box<Held>, Waker>;

/// How far [`Pool::close`](super::Pool::close) has come.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Phase {
    Open,
    /// Nobody is served any more; what runs may finish.
    Closing,
    /// The deadline of the closing has passed: what runs is broken off.
    Forced,
}

/// A worker, as the others see it.
#[derive(Debug, Default)]
pub(crate) struct Link {
    /// Wakes the worker's task.
    waker: Mutex<Option<Waker>>,
    /// Connections that the task is to open, and has not begun to.
    pub(crate) openers: AtomicU32,
    /// Whether the task is there. Changes under the lock of the pool.
    pub(crate) alive: AtomicBool,
    pub(crate) counts: Counts,
}

impl Link {
    pub(crate) fn wake(&self) {
        let waker = lock(&self.waker).clone();
        if let Some(waker) = waker {
            waker.wake();
        }
    }

    /// Wakes the task, for its own thread, which mostly finds nobody else at
    /// the lock.
    pub(crate) fn set_waker(&self, waker: &Waker) {
        let mut slot = lock(&self.waker);
        match &mut *slot {
            Some(old) => old.clone_from(waker),
            None => *slot = Some(waker.clone()),
        }
    }
}

pub(crate) struct State {
    pub queue: PoolQueue,
    /// The workers whose task is there.
    pub links: Vec<(Home, Arc<Link>)>,
    /// Those whose task has ended, and of which a lease is still there, say:
    /// they go on counting.
    pub ended: Vec<Arc<Link>>,
    /// What the workers that are gone had counted.
    pub retired: Counts,
}

pub(crate) struct Shared {
    pub(crate) connector: Connector,
    pub(crate) limits: Limits,
    state: Mutex<State>,
    /// How many wait whom a free connection would serve. A lane looks at it
    /// for each statement, and asks no lock for that.
    wanted: AtomicU32,
    /// How often a prepared statement was found out of date; see
    /// [`plans`](super::plans).
    schema: AtomicU64,
    phase: AtomicU8,
    /// Told of every change once the pool is being closed, and before that
    /// when a connection should be opened and there is no worker to do it.
    pub(crate) changed: Notify,
    /// Tells one who pauses before an attempt to ask the queue again.
    pub(crate) sooner: Notify,
}

/// The lock is held for a few steps of bookkeeping that do not panic; if one
/// did, going on is still better than a pool that is dead for every worker.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Shared {
    pub(crate) fn new(connector: Connector, bound: u32, limits: Limits) -> Shared {
        let pauses = Pauses {
            // Without a pause a refused attempt would be made again at once.
            first: limits.first_pause.max(std::time::Duration::from_millis(1)),
            longest: limits.longest_pause,
            patience: limits.patience,
        };
        Shared {
            connector,
            limits,
            state: Mutex::new(State {
                queue: Queue::new(bound, pauses),
                links: Vec::new(),
                ended: Vec::new(),
                retired: Counts::default(),
            }),
            wanted: AtomicU32::new(0),
            schema: AtomicU64::new(0),
            phase: AtomicU8::new(0),
            changed: Notify::new(),
            sooner: Notify::new(),
        }
    }

    /// Works on the queue, and does what follows from it once the lock is
    /// released. Every change of the queue goes through here. `me` is the
    /// worker that is to open what has to be opened, if it is there.
    pub(crate) fn with<R>(
        &self,
        me: Option<&Arc<Link>>,
        change: impl FnOnce(&mut PoolQueue, Instant, &mut PoolEffects) -> R,
    ) -> R {
        self.with_state(me, |state, now, fx| change(&mut state.queue, now, fx))
    }

    pub(crate) fn with_state<R>(
        &self,
        me: Option<&Arc<Link>>,
        change: impl FnOnce(&mut State, Instant, &mut PoolEffects) -> R,
    ) -> R {
        let mut fx = Effects::default();
        let mut state = lock(&self.state);
        // Under the lock: so the queue never sees the time go back, and
        // nobody is granted a connection by an old clock.
        let result = change(&mut state, Instant::now(), &mut fx);
        // Whether somebody waits, there is room, and no worker can open.
        let mut orphaned = false;
        let opens = match fx.openers {
            0 => None,
            openers => {
                let alive = |link: &&Arc<Link>| link.alive.load(Ordering::Relaxed);
                let others = state.links.first().map(|(_, link)| link);
                match me.filter(alive).or(others) {
                    Some(link) => {
                        link.openers.fetch_add(openers, Ordering::Relaxed);
                        Some(Arc::clone(link))
                    }
                    None => {
                        state.queue.decline(openers);
                        orphaned = true;
                        None
                    }
                }
            }
        };
        self.wanted.store(state.queue.servable(), Ordering::Relaxed);
        drop(state);
        for waker in fx.wake {
            waker.wake();
        }
        if let Some(link) = opens {
            link.wake();
        }
        if fx.sooner {
            self.sooner.notify_waiters();
        }
        if orphaned || self.phase() != Phase::Open {
            self.changed.notify_waiters();
        }
        // The connections to close, if any, go here: not under the lock.
        drop(fx.close);
        result
    }

    /// How many wait whom a free connection would serve.
    pub(crate) fn wanted(&self) -> u32 {
        self.wanted.load(Ordering::Relaxed)
    }

    pub(crate) fn schema(&self) -> u64 {
        self.schema.load(Ordering::Relaxed)
    }

    /// A prepared statement of a cache that began under `began` was out of
    /// date. All flights of a pipe can say so of the same old plan, and only
    /// the first of them counts.
    pub(crate) fn schema_changed(&self, began: u64) {
        let _ =
            self.schema
                .compare_exchange(began, began + 1, Ordering::Relaxed, Ordering::Relaxed);
    }

    pub(crate) fn phase(&self) -> Phase {
        match self.phase.load(Ordering::SeqCst) {
            0 => Phase::Open,
            1 => Phase::Closing,
            _ => Phase::Forced,
        }
    }

    /// Goes on to `phase`, never back, and has every worker look.
    pub(crate) fn advance(&self, phase: Phase) {
        self.phase.fetch_max(phase as u8, Ordering::SeqCst);
        let links = self.links();
        for link in &links {
            link.wake();
        }
        self.changed.notify_waiters();
    }

    /// Completes once the pool has come to `phase`.
    pub(crate) async fn reached(&self, phase: Phase) {
        loop {
            // Counts every change from here on.
            let changed = self.changed.notified();
            if self.phase() >= phase {
                return;
            }
            changed.await;
        }
    }

    pub(crate) fn links(&self) -> Vec<Arc<Link>> {
        let state = lock(&self.state);
        state
            .links
            .iter()
            .map(|(_, link)| Arc::clone(link))
            .collect()
    }

    /// Whether nothing of the pool is at work: no worker's task, and nobody
    /// who opens, describes or says goodbye outside of one.
    pub(crate) fn is_quiet(&self) -> bool {
        let state = lock(&self.state);
        let queue = &state.queue;
        state.links.is_empty()
            && queue.openers() == 0
            && queue.held(super::queue::Role::Description) == 0
            && queue.readying() == 0
    }

    pub(crate) fn stats(&self) -> PoolStats {
        use super::queue::Role;
        let sum = Counts::default();
        let state = lock(&self.state);
        sum.add_all(&state.retired);
        let links = state.links.iter().map(|(_, link)| link);
        for link in links.chain(&state.ended) {
            sum.add_all(&link.counts);
        }
        let queue = &state.queue;
        let totals = queue.totals();
        PoolStats {
            bound: queue.bound(),
            open: queue.open(),
            opening: queue.opening(),
            free: queue.free(),
            leased: queue.held(Role::Lease),
            lanes: queue.held(Role::Lane),
            describing: queue.held(Role::Description),
            readying: queue.readying(),
            waiting: queue.waiting(),
            leases_granted: totals.leases,
            waits_expired: totals.late + sum.late.get(),
            opened: totals.opened,
            attempts_failed: totals.failed,
            lost: totals.lost,
            closed_at_return: totals.closed_at_return,
            discards: sum.discards.get(),
            cancel_requests: sum.cancels.get(),
            shared_statements: sum.shared.get(),
            shared_abandoned: sum.abandoned.get(),
            sent_again: sum.again.get(),
            statements_prepared: sum.prepared.get(),
            statements_found: sum.found.get(),
            statements_dropped: sum.dropped.get(),
            overtakings: totals.overtakings,
        }
    }

    /// Says goodbye with a connection that the queue has handed out for that.
    pub(crate) fn goodbye(self: Arc<Self>, held: Box<Held>) -> impl Future<Output = ()> + Send {
        /// Tells the queue, also if the goodbye is broken off, or never
        /// begins: the future has this before its first poll.
        struct Leaving(Arc<Shared>);
        impl Drop for Leaving {
            fn drop(&mut self) {
                self.0.with(None, |queue, now, fx| {
                    queue.gone(Place::Readying, End::Over, now, fx);
                });
            }
        }
        let leaving = Leaving(self);
        async move {
            let grace = leaving.0.limits.grace;
            let Held { conn, .. } = *held;
            let _ = tokio::time::timeout(grace, conn.close()).await;
            drop(leaving);
        }
    }
}

impl fmt::Debug for Shared {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Shared")
            .field("queue", &lock(&self.state).queue)
            .field("phase", &self.phase())
            .finish_non_exhaustive()
    }
}
