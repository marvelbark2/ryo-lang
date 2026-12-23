//! The time that waits are measured by: moments of a source that never goes
//! back, and the timers over it.

use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::sync::Arc;
use std::time::Duration;

/// The bound that keeps [`Monotonic`] to the sources of this crate.
pub(crate) mod sealed {
    /// Implemented by the sources of this crate.
    pub trait Sealed {}
}

/// A point of a [`Monotonic`] source: microseconds since the source began.
/// Moments of two sources have nothing to do with each other.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
pub struct Moment(u64);

impl Moment {
    /// Where the source began.
    pub const START: Moment = Moment(0);

    /// The moment `micros` microseconds after the start.
    pub const fn from_micros(micros: u64) -> Moment {
        Moment(micros)
    }

    /// The microseconds since the start.
    pub const fn as_micros(self) -> u64 {
        self.0
    }

    /// The moment `d` later, a part of a microsecond counted as a whole one,
    /// so that nothing is over too early. At the end of the range it stays
    /// there, some 580,000 years on.
    pub fn after(self, d: Duration) -> Moment {
        let micros = d.as_nanos().div_ceil(1_000);
        Moment(
            self.0
                .saturating_add(u64::try_from(micros).unwrap_or(u64::MAX)),
        )
    }

    /// The time from `earlier` to this moment; none if it is not earlier.
    pub const fn since(self, earlier: Moment) -> Duration {
        Duration::from_micros(self.0.saturating_sub(earlier.0))
    }
}

/// A source of time that never goes back, for sleeps, deadlines and the limit
/// on unwinding. It stands beside a [`crate::time::Clock`], whose time the
/// machine may set back: [`crate::time::SystemClock`] and
/// [`crate::time::TestClock`] are both, and so is the clock of the
/// deterministic executor ([`crate::task::testing::TestTime`]).
///
/// Sealed: only this crate implements it. A timer is a [`Sleep`]; the two
/// functions that take a [`Timer`] are its.
pub trait Monotonic: sealed::Sealed + Send + Sync + fmt::Debug {
    /// The present moment.
    fn moment(&self) -> Moment;

    /// Ready once `at` has come. Until then the waker of `cx` is woken when
    /// it may have, and `timer` keeps what the source needs to tell.
    fn poll_until(&self, at: Moment, timer: &mut Timer, cx: &mut Context<'_>) -> Poll<()>;

    /// Forgets `timer`, whose waker is not woken any more.
    fn forget(&self, timer: &mut Timer);
}

/// What a [`Monotonic`] source keeps for one [`Sleep`].
#[derive(Default)]
pub struct Timer(pub(crate) TimerState);

/// The forms of a [`Timer`].
#[derive(Default)]
pub(crate) enum TimerState {
    /// Nothing is registered.
    #[default]
    Idle,
    /// A timer of tokio's, and the moment it was set to.
    Tokio(Moment, Pin<Box<tokio::time::Sleep>>),
    /// An entry in a list of the source, and the timer of a source under it.
    Listed(u64, Option<Box<Timer>>),
}

impl fmt::Debug for Timer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self.0 {
            TimerState::Idle => "Timer(idle)",
            TimerState::Tokio(..) => "Timer(tokio)",
            TimerState::Listed(..) => "Timer(listed)",
        })
    }
}

/// A future that ends when a moment has come. It takes no memory of its own
/// before it is first polled.
#[derive(Debug)]
pub struct Sleep {
    source: Arc<dyn Monotonic>,
    at: Moment,
    timer: Timer,
}

impl Sleep {
    /// Until `at` has come by `source`.
    pub fn until(source: Arc<dyn Monotonic>, at: Moment) -> Sleep {
        Sleep {
            source,
            at,
            timer: Timer::default(),
        }
    }

    /// For the time `d` from now.
    pub fn lasting(source: Arc<dyn Monotonic>, d: Duration) -> Sleep {
        let at = source.moment().after(d);
        Sleep::until(source, at)
    }

    /// When it ends.
    pub fn at(&self) -> Moment {
        self.at
    }

    /// Sets it to end at another moment.
    pub fn reset(&mut self, at: Moment) {
        if self.at != at {
            self.source.forget(&mut self.timer);
            self.at = at;
        }
    }
}

impl Future for Sleep {
    type Output = ();

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        let this = self.get_mut();
        this.source.poll_until(this.at, &mut this.timer, cx)
    }
}

impl Drop for Sleep {
    fn drop(&mut self) {
        self.source.forget(&mut self.timer);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_moment_is_never_early() {
        let m = Moment::from_micros(5);
        assert_eq!(m.after(Duration::from_nanos(1)).as_micros(), 6);
        assert_eq!(m.after(Duration::from_micros(2)).as_micros(), 7);
        assert_eq!(m.after(Duration::MAX), Moment::from_micros(u64::MAX));
        assert_eq!(m.since(Moment::START), Duration::from_micros(5));
        assert_eq!(Moment::START.since(m), Duration::ZERO);
    }
}
