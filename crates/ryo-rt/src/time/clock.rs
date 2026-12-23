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
//! for measuring a wait.
//!
//! # The monotonic source beside a clock
//!
//! Sleeps, deadlines and the limit on unwinding go by a source that never
//! goes back ([`Monotonic`]). Each clock here is one too:
//!
//! - [`SystemClock`]: the machine's monotonic clock, from its first reading in
//!   the process on, with the timers of the tokio runtime that the future is
//!   polled in. These go by milliseconds, so a sleep ends up to one late and
//!   never early.
//! - [`TestClock`]: the source of its base, and all that
//!   [`TestClock::advance`] has added. Advancing wakes whoever sleeps, and
//!   those whose moment has come go on.
//!
//! *Interim:* this source cannot go back, so advancing by a negative amount
//! changes only what `now()` says. [`TestClock::freeze`] has no effect on it
//! either: sleeps under a frozen clock end.
//!
//! ## Alternatives rejected
//!
//! - **One reading for both**: a machine that corrects its clock would end
//!   sleeps early or hold them up, and a test that freezes `now()` would hang
//!   in its first `sleep`.
//! - **Timers that a clock hands out as futures of their own**: a
//!   [`TestClock`] is made in a `const`, so it has nothing shared to give them;
//!   the [`crate::signal::Sleep`] keeps the clock instead and asks it when it
//!   is polled.

use std::collections::BTreeMap;
use std::fmt;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll, Waker};
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use super::error::TimeFault;
use super::zone::Zone;
use crate::layout::{Date, Duration, Time};
use crate::signal::{Moment, Monotonic, Timer, TimerState, monotonic_sealed};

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

/// Where the monotonic source of this process begins: at its first reading.
fn start() -> Instant {
    static START: OnceLock<Instant> = OnceLock::new();
    *START.get_or_init(Instant::now)
}

impl monotonic_sealed::Sealed for SystemClock {}

/// Its timers are those of the tokio runtime around the poll.
///
/// # Panics
///
/// [`Monotonic::poll_until`], if a moment has not come yet and there is no
/// tokio runtime with timers.
impl Monotonic for SystemClock {
    fn moment(&self) -> Moment {
        Moment::START.after(start().elapsed())
    }

    fn poll_until(&self, at: Moment, timer: &mut Timer, cx: &mut Context<'_>) -> Poll<()> {
        /// A moment too far off for the machine's clock is this far off.
        const FAR: std::time::Duration = std::time::Duration::from_secs(60 * 60 * 24 * 365);
        loop {
            let now = self.moment();
            if now >= at {
                self.forget(timer);
                return Poll::Ready(());
            }
            let until = || tokio::time::Instant::now() + at.since(now).min(FAR);
            match &mut timer.0 {
                TimerState::Tokio(set_to, _) if *set_to == at => {}
                TimerState::Tokio(set_to, sleep) => {
                    *set_to = at;
                    sleep.as_mut().reset(until());
                }
                idle => {
                    *idle = TimerState::Tokio(at, Box::pin(tokio::time::sleep_until(until())));
                }
            }
            let TimerState::Tokio(set_to, sleep) = &mut timer.0 else {
                unreachable!("set just now")
            };
            if sleep.as_mut().poll(cx).is_pending() {
                return Poll::Pending;
            }
            // It has gone off: at `at`, or short of it by a rounding or by
            // `FAR`, and is then set again.
            *set_to = Moment::START;
        }
    }

    fn forget(&self, timer: &mut Timer) {
        timer.0 = TimerState::Idle;
    }
}

/// The clock of a test (§29.6(3)): real time, read through a base clock,
/// until [`TestClock::freeze`] fixes it; [`TestClock::advance`] moves it,
/// frozen or not.
///
/// It is a [`Monotonic`] source where its base is one (this module's notes).
#[derive(Debug)]
pub struct TestClock<C: Clock = SystemClock> {
    base: C,
    state: Mutex<TestState>,
    sleepers: Mutex<Sleepers>,
}

/// What a test clock adds to the monotonic source of its base, and who waits
/// for a moment of the sum.
#[derive(Debug)]
struct Sleepers {
    /// All that `advance` has added, in microseconds.
    added: u64,
    /// The wakers, in the order in which they came.
    wakers: BTreeMap<u64, Waker>,
    next: u64,
}

impl Sleepers {
    const fn none() -> Mutex<Sleepers> {
        Mutex::new(Sleepers {
            added: 0,
            wakers: BTreeMap::new(),
            next: 0,
        })
    }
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
            sleepers: Sleepers::none(),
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
            sleepers: Sleepers::none(),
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
    ///
    /// The monotonic source goes on by a positive `d` as well, and everyone
    /// who sleeps by it is woken to look whether the moment has come. A
    /// negative one leaves it where it is (this module's notes).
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
        drop(state);
        if let Ok(ahead @ 1..) = u64::try_from(d.0) {
            let woken = {
                let mut sleepers = self.sleepers();
                sleepers.added = sleepers.added.saturating_add(ahead);
                std::mem::take(&mut sleepers.wakers)
            };
            for waker in woken.into_values() {
                waker.wake();
            }
        }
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

    fn sleepers(&self) -> MutexGuard<'_, Sleepers> {
        // Nothing that can panic runs while it is held.
        self.sleepers.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl<C: Clock> sealed::Sealed for TestClock<C> {}

/// The clock of the deterministic executor.
impl sealed::Sealed for crate::task::testing::TestTime {}

/// A clock that is shared, so that it can be the base of another.
impl<C: Clock + ?Sized> sealed::Sealed for Arc<C> {}

impl<C: Clock + ?Sized> Clock for Arc<C> {
    fn now(&self) -> Time {
        (**self).now()
    }
}

impl<C: Monotonic + ?Sized> monotonic_sealed::Sealed for Arc<C> {}

impl<C: Monotonic + ?Sized> Monotonic for Arc<C> {
    fn moment(&self) -> Moment {
        (**self).moment()
    }

    fn poll_until(&self, at: Moment, timer: &mut Timer, cx: &mut Context<'_>) -> Poll<()> {
        (**self).poll_until(at, timer, cx)
    }

    fn forget(&self, timer: &mut Timer) {
        (**self).forget(timer);
    }
}

impl<C: Clock + Monotonic> monotonic_sealed::Sealed for TestClock<C> {}

impl<C: Clock + Monotonic> Monotonic for TestClock<C> {
    fn moment(&self) -> Moment {
        let added = self.sleepers().added;
        Moment::from_micros(self.base.moment().as_micros().saturating_add(added))
    }

    fn poll_until(&self, at: Moment, timer: &mut Timer, cx: &mut Context<'_>) -> Poll<()> {
        let added = {
            let mut sleepers = self.sleepers();
            // The reading and the entry are one step for whoever advances the
            // clock on another thread.
            let now = self
                .base
                .moment()
                .as_micros()
                .saturating_add(sleepers.added);
            if now >= at.as_micros() {
                drop(sleepers);
                self.forget(timer);
                return Poll::Ready(());
            }
            let key = match timer.0 {
                TimerState::Listed(key, _) => key,
                _ => {
                    let key = sleepers.next;
                    sleepers.next += 1;
                    timer.0 = TimerState::Listed(key, None);
                    key
                }
            };
            sleepers.wakers.insert(key, cx.waker().clone());
            sleepers.added
        };
        let TimerState::Listed(_, under) = &mut timer.0 else {
            unreachable!("entered just now")
        };
        let at_base = Moment::from_micros(at.as_micros() - added);
        match self
            .base
            .poll_until(at_base, under.get_or_insert_default(), cx)
        {
            Poll::Ready(()) => {
                self.forget(timer);
                Poll::Ready(())
            }
            Poll::Pending => Poll::Pending,
        }
    }

    fn forget(&self, timer: &mut Timer) {
        if let TimerState::Listed(key, under) = std::mem::take(&mut timer.0) {
            self.sleepers().wakers.remove(&key);
            if let Some(mut under) = under {
                self.base.forget(&mut under);
            }
        }
    }
}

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

    /// A waker that counts how often it is woken.
    struct Count(std::sync::atomic::AtomicU32);

    impl std::task::Wake for Count {
        fn wake(self: std::sync::Arc<Self>) {
            self.0.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[test]
    fn advancing_a_test_clock_wakes_what_has_come_due() {
        use crate::signal::Sleep;
        use crate::task::testing::TestTime;
        use std::sync::atomic::Ordering::Relaxed;

        let clock = Arc::new(TestClock::with_base(TestTime::new()));
        clock.freeze(Time(0)).unwrap();
        assert_eq!(clock.moment(), Moment::START);
        let count = Arc::new(Count(0.into()));
        let waker = count.clone().into();
        let mut cx = Context::from_waker(&waker);
        let mut sleeps =
            [1u64, 2, 3].map(|ms| Sleep::until(clock.clone(), Moment::from_micros(ms * 1_000)));
        let mut ended = |cx: &mut Context<'_>| {
            sleeps
                .iter_mut()
                .map(|s| std::pin::Pin::new(s).poll(cx).is_ready())
                .collect::<Vec<_>>()
        };
        assert_eq!(ended(&mut cx), [false; 3]);
        // Frozen or not, time that is advanced ends sleeps.
        clock.advance(Duration(2_000)).unwrap();
        assert_eq!(clock.moment().as_micros(), 2_000);
        assert_eq!(count.0.load(Relaxed), 3);
        assert_eq!(ended(&mut cx), [true, true, false]);
        // Back: `now()` alone.
        clock.advance(Duration(-5_000)).unwrap();
        assert_eq!(clock.now(), Time(-3_000));
        assert_eq!(clock.moment().as_micros(), 2_000);
        assert_eq!(count.0.load(Relaxed), 3);
        // One that is refused moves neither.
        assert!(clock.advance(Duration::MAX).is_err());
        assert_eq!(clock.moment().as_micros(), 2_000);
        // A sleep that is dropped leaves nothing in the clock or its base.
        assert_eq!(clock.sleepers().wakers.len(), 1);
        drop(sleeps);
        assert_eq!(clock.sleepers().wakers.len(), 0);
        assert_eq!(clock.base.timers(), 0);
    }

    #[test]
    #[cfg_attr(miri, ignore = "runs a tokio runtime")]
    fn the_machines_source_ends_a_sleep_and_not_early() {
        use crate::signal::Sleep;

        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        runtime.block_on(async {
            let clock = Arc::new(TestClock::new());
            let before = clock.moment();
            let nap = std::time::Duration::from_millis(3);
            Sleep::lasting(clock.clone(), nap).await;
            assert!(clock.moment().since(before) >= nap);
            // An hour that a test advances past is over at once.
            let hour = std::time::Duration::from_secs(3_600);
            let sleep = Sleep::lasting(clock.clone(), hour);
            let other = clock.clone();
            let advanced = async move {
                tokio::task::yield_now().await;
                other.advance(Duration::HOUR).unwrap();
            };
            tokio::join!(sleep, advanced);
            assert!(SystemClock.moment() < clock.moment());
        });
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
