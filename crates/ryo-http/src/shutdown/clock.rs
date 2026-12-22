//! The time a shutdown is measured in: the system's, or a manual clock that
//! tests (and the conformance harness) advance by hand.
//!
//! [`Signals::shutdown`](crate::api::Signals::shutdown) takes a
//! [`std::time::Instant`], so a virtual clock cannot be a separate time
//! line: [`ManualClock`] hands out real `Instant`s, an origin taken when it
//! is made plus the time advanced since, and its sleeps complete only when
//! it is advanced past their deadline. Deadlines computed from it are
//! ordinary `Instant`s and reach the exchanges' events unchanged.

use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};

/// A sleep of a [`Clock`]: completes once the clock reaches its deadline.
/// Boxed: a shutdown sleeps a few times, once per phase, never per request.
pub type Sleep = Pin<Box<dyn Future<Output = ()>>>;

/// A source of time for shutdown: the deadlines of §11.8 are read from it
/// and slept on with it.
///
/// Shared by every worker of a process, so `Send` and `Sync`; its sleeps
/// are polled on one worker and need not be `Send`.
pub trait Clock: Send + Sync + fmt::Debug {
    /// The current time.
    fn now(&self) -> Instant;

    /// A future that completes once [`Clock::now`] is at or past `deadline`.
    fn sleep_until(&self, deadline: Instant) -> Sleep;
}

/// The system's monotonic clock, with sleeps on the tokio timer of the
/// worker that polls them (a worker runs a tokio runtime with time enabled).
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Instant {
        Instant::now()
    }

    fn sleep_until(&self, deadline: Instant) -> Sleep {
        Box::pin(tokio::time::sleep_until(tokio::time::Instant::from_std(
            deadline,
        )))
    }
}

/// `now + duration`, or the latest instant this platform can represent
/// below it: a configured grace period far beyond the platform's range
/// (more than about 584 years where `Instant` counts nanoseconds in 64 bits)
/// means "never", not a panic.
pub(crate) fn saturating_add(now: Instant, duration: Duration) -> Instant {
    let mut d = duration;
    loop {
        if let Some(t) = now.checked_add(d) {
            return t;
        }
        d /= 2;
    }
}

struct ManualState {
    now: Instant,
    sleepers: Vec<Option<(Instant, Waker)>>,
    free: Vec<usize>,
}

/// A clock that moves only when told to.
///
/// [`ManualClock::now`] starts at the `Instant` the clock was made and moves
/// by [`ManualClock::advance`]; a sleep completes when the clock is advanced
/// to or past its deadline, and wakes its task then. Clones share one time
/// line. Advancing wakes tasks but runs none: the executor that polls them
/// does, at its next turn.
#[derive(Clone)]
pub struct ManualClock {
    state: Arc<Mutex<ManualState>>,
}

impl ManualClock {
    /// A clock reading the current system time, frozen there.
    pub fn new() -> ManualClock {
        ManualClock::starting_at(Instant::now())
    }

    /// A clock frozen at `origin`.
    pub fn starting_at(origin: Instant) -> ManualClock {
        ManualClock {
            state: Arc::new(Mutex::new(ManualState {
                now: origin,
                sleepers: Vec::new(),
                free: Vec::new(),
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, ManualState> {
        // A panic while the lock is held leaves the state consistent (every
        // update is a single assignment), so a poisoned lock is still usable.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The current time of this clock.
    pub fn now(&self) -> Instant {
        self.lock().now
    }

    /// Moves the clock forward by `by` and wakes every sleep whose deadline
    /// is now reached.
    pub fn advance(&self, by: Duration) {
        let target = saturating_add(self.now(), by);
        self.advance_to(target);
    }

    /// Moves the clock to `to`, if that is later than now, and wakes every
    /// sleep whose deadline is reached. An earlier `to` changes nothing: the
    /// clock never runs backwards.
    pub fn advance_to(&self, to: Instant) {
        let due: Vec<Waker> = {
            let mut s = self.lock();
            if to > s.now {
                s.now = to;
            }
            let now = s.now;
            s.sleepers
                .iter_mut()
                .filter(|e| e.as_ref().is_some_and(|(d, _)| *d <= now))
                .filter_map(|e| e.take().map(|(_, w)| w))
                .collect()
        };
        for w in due {
            w.wake();
        }
    }

    /// How many sleeps are waiting for the clock to advance.
    pub fn sleepers(&self) -> usize {
        self.lock().sleepers.iter().flatten().count()
    }
}

impl Default for ManualClock {
    fn default() -> ManualClock {
        ManualClock::new()
    }
}

impl fmt::Debug for ManualClock {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let s = self.lock();
        f.debug_struct("ManualClock")
            .field("now", &s.now)
            .field("sleepers", &s.sleepers.iter().flatten().count())
            .finish()
    }
}

impl Clock for ManualClock {
    fn now(&self) -> Instant {
        ManualClock::now(self)
    }

    fn sleep_until(&self, deadline: Instant) -> Sleep {
        Box::pin(ManualSleep {
            clock: self.clone(),
            deadline,
            slot: None,
        })
    }
}

/// A sleep of a [`ManualClock`]; owns one slot of the clock's sleepers while
/// pending, given back when it completes or is dropped.
struct ManualSleep {
    clock: ManualClock,
    deadline: Instant,
    slot: Option<usize>,
}

impl Future for ManualSleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        let mut s = this.clock.lock();
        if s.now >= this.deadline {
            if let Some(i) = this.slot.take() {
                s.sleepers[i] = None;
                s.free.push(i);
            }
            return Poll::Ready(());
        }
        let entry = Some((this.deadline, cx.waker().clone()));
        match this.slot {
            Some(i) => s.sleepers[i] = entry,
            None => {
                let i = match s.free.pop() {
                    Some(i) => {
                        s.sleepers[i] = entry;
                        i
                    }
                    None => {
                        s.sleepers.push(entry);
                        s.sleepers.len() - 1
                    }
                };
                this.slot = Some(i);
            }
        }
        Poll::Pending
    }
}

impl Drop for ManualSleep {
    fn drop(&mut self) {
        if let Some(i) = self.slot.take() {
            let mut s = self.clock.lock();
            s.sleepers[i] = None;
            s.free.push(i);
        }
    }
}
