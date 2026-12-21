//! Where `now()` and `today(zone)` read the time (§26.5): a [`Clock`].
//!
//! The runtime reads real time through [`SystemClock`]. The test runner
//! gives each test a [`TestClock`], which reads the same real time until
//! `freeze_time(t)` fixes it and which `advance_time(d)` moves (§29.6(3),
//! row "Time"). A test clock starts as a reading of real time, so a test
//! that calls neither function sees what `ryo run` would (§29.6(3): the
//! two differ in exactly the ways listed and no other); the job runner of
//! a test (§29.6(3), row "Jobs and handlers") asks the same clock whether
//! a stored run is due.
//!
//! Reading a clock never allocates. A [`TestClock`] holds its state under
//! a mutex, so one clock may be read from any worker; a server reads
//! [`SystemClock`], which has no state.
//!
//! A clock gives wall-clock time, which the machine may set back. It is not
//! for measuring a wait: timers and deadlines need a monotonic source, which
//! the task that brings them (T-RT-08) adds here, with what a test clock
//! does to it. [`Clock`] is sealed so that this can be done without breaking
//! an implementation elsewhere.

use std::fmt;
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use super::error::TimeFault;
use super::zone::Zone;
use crate::layout::{Date, Duration, Time};

/// The bound that keeps [`Clock`] to the clocks of this crate.
pub(crate) mod sealed {
    /// Implemented by the clocks of this crate.
    pub trait Sealed {}
}

/// A source of the current instant. Sealed: only this crate implements it
/// (see the module's note).
pub trait Clock: sealed::Sealed + Send + Sync + fmt::Debug {
    /// The current instant (§26.5, `now()`), always in the range of
    /// `time` (§6.8(1)).
    fn now(&self) -> Time;

    /// The current date in `zone` (§26.5, `today(zone)`), or the fault
    /// `overflow` if the instant falls outside the range of `date` in that
    /// zone (only within a day of either end of the range).
    fn today(&self, zone: &Zone) -> Result<Date, TimeFault> {
        self.now().date(zone)
    }
}

/// Real time, from the operating system's clock.
///
/// A machine whose clock reads a year outside 0001 to 9999 is read as the
/// nearest end of the range, so that [`Clock::now`] always returns a valid
/// `time`.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl sealed::Sealed for SystemClock {}

impl Clock for SystemClock {
    fn now(&self) -> Time {
        let micros = match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(after) => i64::try_from(after.as_micros()).unwrap_or(i64::MAX),
            Err(before) => {
                // Round towards the past, as for any instant: a reading
                // half a microsecond before the epoch is the microsecond
                // that starts one microsecond before it.
                let nanos = before.duration().as_nanos();
                let micros = nanos.div_ceil(1_000);
                0i64.saturating_sub(i64::try_from(micros).unwrap_or(i64::MAX))
            }
        };
        Time(micros.clamp(Time::MIN.0, Time::MAX.0))
    }
}

/// The clock of a test (§29.6(3)): real time, read through a base clock,
/// until [`TestClock::freeze`] fixes it; [`TestClock::advance`] moves it,
/// frozen or not.
#[derive(Debug)]
pub struct TestClock<C: Clock = SystemClock> {
    base: C,
    state: Mutex<TestState>,
}

/// What a test clock reads.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum TestState {
    /// The base clock's reading plus an offset that `advance` has
    /// accumulated.
    Following(Duration),
    /// A fixed instant, in the range of `time`.
    Frozen(Time),
}

impl TestClock<SystemClock> {
    /// A test clock over the system clock, not yet frozen or moved.
    pub const fn new() -> Self {
        TestClock::with_base(SystemClock)
    }

    /// A test clock frozen at `t` from the start. A word that holds no
    /// valid `time` is refused with the fault `overflow`, as
    /// [`TestClock::freeze`] refuses it.
    pub const fn frozen_at(t: Time) -> Result<Self, TimeFault> {
        if !t.in_range() {
            return Err(TimeFault::Overflow);
        }
        Ok(TestClock {
            base: SystemClock,
            state: Mutex::new(TestState::Frozen(t)),
        })
    }
}

impl Default for TestClock<SystemClock> {
    fn default() -> Self {
        TestClock::new()
    }
}

impl<C: Clock> TestClock<C> {
    /// A test clock that reads `base` until it is frozen or moved.
    pub const fn with_base(base: C) -> Self {
        TestClock {
            base,
            state: Mutex::new(TestState::Following(Duration::ZERO)),
        }
    }

    /// Fixes `now()` at `t` (`freeze_time(t)`). A word that holds no valid
    /// `time` is refused with the fault `overflow` and changes nothing.
    pub fn freeze(&self, t: Time) -> Result<(), TimeFault> {
        if !t.in_range() {
            return Err(TimeFault::Overflow);
        }
        *self.lock() = TestState::Frozen(t);
        Ok(())
    }

    /// Moves `now()` by `d`, forwards or, for a negative `d`, backwards
    /// (`advance_time(d)`): a frozen clock stays frozen at the moved
    /// instant; a clock that follows real time keeps following it, `d`
    /// ahead. The fault `overflow` (§6.8(4)) if `now()` would leave the
    /// range of `time`; the clock is then unchanged.
    pub fn advance(&self, d: Duration) -> Result<(), TimeFault> {
        let mut state = self.lock();
        *state = match *state {
            TestState::Frozen(t) => TestState::Frozen(t.checked_add(d)?),
            TestState::Following(offset) => {
                let offset = offset.checked_add(d)?;
                self.base.now().checked_add(offset)?;
                TestState::Following(offset)
            }
        };
        Ok(())
    }

    /// Whether the clock is frozen.
    pub fn is_frozen(&self) -> bool {
        matches!(*self.lock(), TestState::Frozen(_))
    }

    fn lock(&self) -> MutexGuard<'_, TestState> {
        // The state is a plain value that every write replaces whole, so
        // a panic while the lock was held cannot have left it torn.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<C: Clock> sealed::Sealed for TestClock<C> {}

impl<C: Clock> Clock for TestClock<C> {
    fn now(&self) -> Time {
        match *self.lock() {
            TestState::Frozen(t) => t,
            TestState::Following(offset) => {
                // Real time keeps moving after `advance` checked the
                // range; a clock that drifts past an end of the range
                // reads that end.
                let t = self.base.now().0.saturating_add(offset.0);
                Time(t.clamp(Time::MIN.0, Time::MAX.0))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg_attr(miri, ignore = "reads the system clock")]
    fn system_clock_reads_a_plausible_instant() {
        let t = SystemClock.now();
        // After 2020-01-01T00:00:00Z and in range.
        assert!(t.0 > 1_577_836_800_000_000);
        assert!(t.in_range());
        let u = SystemClock.now();
        assert!(u >= t || t.0 - u.0 < 1_000_000, "the clock went far back");
    }

    #[test]
    fn freeze_and_advance() {
        let clock = TestClock::new();
        assert!(!clock.is_frozen());
        let t = Time(1_700_000_000_000_000);
        clock.freeze(t).unwrap();
        assert!(clock.is_frozen());
        assert_eq!(clock.now(), t);
        assert_eq!(clock.now(), t);
        clock.advance(Duration::HOUR).unwrap();
        assert_eq!(clock.now(), Time(t.0 + Duration::HOUR.0));
        clock.advance(Duration(-2 * Duration::HOUR.0)).unwrap();
        assert_eq!(clock.now(), Time(t.0 - Duration::HOUR.0));
        assert_eq!(clock.freeze(Time(i64::MAX)), Err(TimeFault::Overflow));
        assert_eq!(clock.now(), Time(t.0 - Duration::HOUR.0));
    }

    #[test]
    fn no_clock_is_frozen_outside_the_range() {
        // §6.8(1): both ways to freeze a clock take the same instants.
        for t in [Time::MIN, Time::EPOCH, Time::MAX] {
            let clock = TestClock::frozen_at(t).unwrap();
            assert!(clock.is_frozen());
            assert_eq!(clock.now(), t);
        }
        let clock = TestClock::frozen_at(Time::EPOCH).unwrap();
        for word in [i64::MIN, Time::MIN.0 - 1, Time::MAX.0 + 1, i64::MAX] {
            let refused = TestClock::frozen_at(Time(word));
            assert_eq!(refused.err(), Some(TimeFault::Overflow), "{word}");
            assert_eq!(clock.freeze(Time(word)), Err(TimeFault::Overflow));
            assert_eq!(clock.now(), Time::EPOCH);
        }
    }

    #[test]
    fn advancing_past_the_range_is_refused() {
        let clock = TestClock::frozen_at(Time::MAX).unwrap();
        assert_eq!(clock.advance(Duration(1)), Err(TimeFault::Overflow));
        assert_eq!(clock.now(), Time::MAX);
        assert_eq!(clock.advance(Duration(-1)), Ok(()));
        assert_eq!(clock.now(), Time(Time::MAX.0 - 1));
    }

    #[test]
    fn a_following_clock_moves_with_its_base() {
        // A frozen test clock serves as a base that the test controls.
        let base = TestClock::frozen_at(Time(1_000)).unwrap();
        let clock = TestClock::with_base(base);
        assert_eq!(clock.now(), Time(1_000));
        clock.advance(Duration(500)).unwrap();
        assert_eq!(clock.now(), Time(1_500));
        clock.base.advance(Duration(10)).unwrap();
        assert_eq!(clock.now(), Time(1_510));
        assert!(!clock.is_frozen());
        assert_eq!(clock.advance(Duration::MAX), Err(TimeFault::Overflow));
        assert_eq!(clock.now(), Time(1_510));
        clock.freeze(Time(42)).unwrap();
        clock.base.advance(Duration(10)).unwrap();
        assert_eq!(clock.now(), Time(42));
    }

    #[test]
    fn today_uses_the_zone() {
        // 2024-06-30T23:30:00Z is already 1 July in Paris.
        let t = Time::from_utc(2024, 6, 30, 23, 30, 0, 0).unwrap();
        let clock = TestClock::frozen_at(t).unwrap();
        let paris = Zone::lookup("Europe/Paris").unwrap();
        assert_eq!(clock.today(&Zone::utc()), Date::from_ymd(2024, 6, 30));
        assert_eq!(clock.today(&paris), Date::from_ymd(2024, 7, 1));
    }

    #[test]
    #[cfg_attr(miri, ignore = "reads the system clock")]
    fn clocks_are_usable_as_trait_objects() {
        let frozen = TestClock::frozen_at(Time::EPOCH).unwrap();
        let clocks: [&dyn Clock; 2] = [&SystemClock, &frozen];
        assert!(clocks[0].now().in_range());
        assert_eq!(clocks[1].now(), Time::EPOCH);
    }
}
