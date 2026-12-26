//! When the next check starts, and of what.
//!
//! A check waits until nobody has typed for a moment, but not for long: a
//! person who never pauses sees the diagnostics too. While something else waits
//! that was asked for before, a key has no moment of its own. Nothing here looks
//! at a clock; each call is told what time it is.
//!
//! What has changed itself goes before what only uses it, for the person looks
//! at the first, and one directory can have many users. Of two alike that goes
//! first which was asked for first, also in one moment. A user that has waited
//! for long takes turns with the others, so that it is not put off for ever by
//! somebody who types.
//!
//! Rejected: *a clock for each package*. A key pressed in one file asks for
//! every package that it is below, and checking the first of them while the
//! next key comes makes the second wait for nothing. *Ending a check that has
//! become old*: on a slow machine none would ever get to its end.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

/// How long nothing has to ask before a check starts.
const QUIET: Duration = Duration::from_millis(50);

/// How long a package waits at most, if no check is running.
const LONGEST: Duration = Duration::from_millis(150);

/// How long a user waits before it takes turns with what has changed itself.
const PATIENCE: Duration = Duration::from_secs(1);

/// Why a package has to be checked. The first goes before the second.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Reason {
    /// Something in it has changed.
    Changed,
    /// Something has changed that it uses.
    Uses,
}

/// The packages that wait for a check.
#[derive(Debug, Default)]
pub(crate) struct Schedule {
    /// The best reason for each, when it was asked for the first time since its
    /// last check began, and its number, which grows from one to the next.
    waiting: BTreeMap<String, (Reason, Instant, u64)>,
    /// How many had to wait so far.
    count: u64,
    /// When something was last asked for.
    last: Option<Instant>,
    /// Whether it is the turn of a user that has waited for long.
    turn: bool,
    /// Whether a check is running.
    running: bool,
}

impl Schedule {
    /// Asks for a check of the package at `root`, since something happens now.
    pub(crate) fn ask(&mut self, root: &str, reason: Reason, now: Instant) {
        self.again(root, reason, now);
        self.last = Some(now);
    }

    /// Asks for a check of the package at `root`, since something has happened
    /// before. So there is no need to wait for a pause.
    pub(crate) fn again(&mut self, root: &str, reason: Reason, now: Instant) {
        if let Some((best, ..)) = self.waiting.get_mut(root) {
            *best = reason.min(*best);
        } else {
            self.count += 1;
            let asked = (reason, now, self.count);
            self.waiting.insert(root.to_owned(), asked);
        }
        self.last = self.last.or(Some(now));
    }

    /// Asks for nothing about the package at `root` any more.
    pub(crate) fn forget(&mut self, root: &str) {
        self.waiting.remove(root);
    }

    /// When the next check starts. `None` if nothing waits, or if it waits for
    /// the one that is running.
    pub(crate) fn due(&self) -> Option<Instant> {
        if self.running {
            return None;
        }
        let first = self.waiting.values().map(|(_, since, _)| *since).min()?;
        Some((self.last? + QUIET).min(first + LONGEST))
    }

    /// The package whose check starts now, if one does.
    pub(crate) fn start(&mut self, now: Instant) -> Option<String> {
        self.due().filter(|due| *due <= now)?;
        let is_late = |(reason, since, _): &(Reason, Instant, u64)| {
            *reason == Reason::Uses && now.saturating_duration_since(*since) >= PATIENCE
        };
        let late = self.waiting.iter().filter(|(_, asked)| is_late(asked));
        let late = late.min_by_key(|(_, asked)| **asked);
        let first = self.waiting.iter().min_by_key(|(_, asked)| **asked);
        let (root, asked) = late.filter(|_| self.turn).or(first)?;
        self.turn = asked.0 == Reason::Changed;
        let root = root.clone();
        self.waiting.remove(&root);
        self.running = true;
        Some(root)
    }

    /// The check that was running has ended.
    pub(crate) fn finished(&mut self) {
        self.running = false;
    }
}

#[cfg(test)]
mod tests {
    use super::{Reason, Schedule};
    use std::time::{Duration, Instant};

    /// A schedule with a clock that counts milliseconds.
    struct Clock(Schedule, Instant);

    impl Clock {
        fn new() -> Clock {
            Clock(Schedule::default(), Instant::now())
        }

        fn at(&self, ms: u64) -> Instant {
            self.1 + Duration::from_millis(ms)
        }

        fn ask(&mut self, root: &str, ms: u64) {
            let now = self.at(ms);
            self.0.ask(root, Reason::Changed, now);
        }

        fn uses(&mut self, root: &str, ms: u64) {
            let now = self.at(ms);
            self.0.ask(root, Reason::Uses, now);
        }

        /// The packages that are checked one after the other, from now on.
        fn all(&mut self, ms: u64) -> Vec<String> {
            let mut all = Vec::new();
            while let Some(root) = self.start(ms) {
                self.0.finished();
                all.push(root);
            }
            all
        }

        fn start(&mut self, ms: u64) -> Option<String> {
            let now = self.at(ms);
            self.0.start(now)
        }

        fn due(&self) -> Option<u64> {
            let due = self.0.due()?;
            Some(due.duration_since(self.1).as_millis() as u64)
        }
    }

    #[test]
    fn a_check_starts_when_nothing_has_asked_for_a_moment() {
        let mut clock = Clock::new();
        assert_eq!(clock.due(), None);
        assert_eq!(clock.start(1000), None);
        clock.ask("/a", 0);
        assert_eq!(clock.due(), Some(50));
        clock.ask("/a", 40);
        assert_eq!(clock.due(), Some(90));
        assert_eq!(clock.start(89), None);
        assert_eq!(clock.start(90).as_deref(), Some("/a"));
        clock.0.finished();
        assert_eq!(clock.due(), None);
    }

    #[test]
    fn typing_without_a_pause_does_not_put_it_off() {
        let mut clock = Clock::new();
        let mut started = Vec::new();
        for ms in 0..1000 {
            if ms % 20 == 0 {
                clock.ask("/a", ms);
            }
            if clock.start(ms).is_some() {
                started.push(ms);
                clock.0.finished();
            }
        }
        assert_eq!(started, [150, 310, 470, 630, 790, 950]);
    }

    #[test]
    fn what_another_package_asks_does_not_put_it_off() {
        let mut clock = Clock::new();
        clock.ask("/a", 0);
        clock.ask("/b", 40);
        clock.ask("/c", 80);
        clock.ask("/d", 120);
        assert_eq!(clock.due(), Some(150));
    }

    #[test]
    fn one_check_runs_at_a_time() {
        let mut clock = Clock::new();
        clock.ask("/a", 0);
        clock.ask("/b", 0);
        assert_eq!(clock.start(50).as_deref(), Some("/a"));
        // What is asked for while it runs has not been seen by it.
        clock.ask("/a", 60);
        assert_eq!(clock.due(), None);
        assert_eq!(clock.start(5000), None);
        clock.0.finished();
        assert_eq!(clock.due(), Some(110));
        assert_eq!(clock.start(5000).as_deref(), Some("/b"));
        clock.0.finished();
        assert_eq!(clock.start(5000).as_deref(), Some("/a"));
        clock.0.finished();
        assert_eq!(clock.start(5000), None);
    }

    #[test]
    fn the_package_that_has_waited_longest_is_first() {
        let mut clock = Clock::new();
        clock.ask("/c", 0);
        clock.ask("/b", 1);
        clock.ask("/a", 2);
        // Asking again does not put it behind the others.
        clock.ask("/c", 3);
        for root in ["/c", "/b", "/a"] {
            assert_eq!(clock.start(100).as_deref(), Some(root));
            clock.0.finished();
        }
    }

    #[test]
    fn of_one_moment_the_first_that_was_asked_for_is_first() {
        let mut clock = Clock::new();
        for root in ["/ui", "/a", "/b", "/ui"] {
            clock.ask(root, 0);
        }
        for root in ["/ui", "/a", "/b"] {
            assert_eq!(clock.start(100).as_deref(), Some(root));
            clock.0.finished();
        }
    }

    #[test]
    fn what_has_changed_itself_is_before_its_users() {
        let mut clock = Clock::new();
        clock.uses("/a", 0);
        clock.uses("/b", 0);
        clock.uses("/c", 0);
        clock.ask("/ui", 1);
        // Something in this one has changed as well.
        clock.ask("/c", 2);
        clock.uses("/ui", 3);
        assert_eq!(clock.all(100), ["/c", "/ui", "/a", "/b"]);
    }

    #[test]
    fn a_user_that_has_waited_for_long_takes_turns_with_what_is_typed() {
        let mut clock = Clock::new();
        clock.uses("/a", 0);
        clock.uses("/b", 0);
        let mut started = Vec::new();
        for ms in (0..2000).step_by(10) {
            clock.ask("/ui", ms);
            if let Some(root) = clock.start(ms) {
                clock.0.finished();
                if root != "/ui" {
                    started.push((ms, root));
                }
            }
        }
        let started: Vec<(u64, &str)> = started.iter().map(|(ms, root)| (*ms, &**root)).collect();
        let [(first, "/a"), (second, "/b")] = started[..] else {
            panic!("{started:?}");
        };
        assert!(first >= 1000 && second > first + 10, "{started:?}");
        assert!(second < 1500, "{started:?}");
    }

    #[test]
    fn what_has_happened_before_does_not_wait_for_a_pause() {
        let mut clock = Clock::new();
        clock.ask("/a", 0);
        assert_eq!(clock.start(50).as_deref(), Some("/a"));
        clock.ask("/b", 100);
        clock.0.finished();
        let now = clock.at(300);
        clock.0.again("/a", Reason::Changed, now);
        // Neither for itself, nor for one that waits.
        assert_eq!(clock.due(), Some(150));
        assert_eq!(clock.all(300), ["/b", "/a"]);
        // Even if nothing was ever asked for.
        let mut clock = Clock::new();
        let now = clock.at(10);
        clock.0.again("/a", Reason::Uses, now);
        assert_eq!(clock.due(), Some(60));
    }

    #[test]
    fn a_package_that_is_not_kept_any_more_waits_for_nothing() {
        let mut clock = Clock::new();
        clock.ask("/a", 0);
        clock.ask("/b", 100);
        clock.0.forget("/a");
        assert_eq!(clock.due(), Some(150));
        assert_eq!(clock.start(150).as_deref(), Some("/b"));
        clock.0.finished();
        clock.ask("/b", 200);
        clock.0.forget("/b");
        assert_eq!(clock.due(), None);
    }
}
