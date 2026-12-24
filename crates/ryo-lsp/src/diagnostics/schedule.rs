//! When the next check starts, and of what.
//!
//! A check waits until nobody has typed for a moment, but not for long: a
//! person who never pauses sees the diagnostics too. Nothing here looks at a
//! clock; each call is told what time it is.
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

/// The packages that wait for a check.
#[derive(Debug, Default)]
pub(crate) struct Schedule {
    /// When each was asked for the first time since its last check began.
    waiting: BTreeMap<String, Instant>,
    /// When something was last asked for.
    last: Option<Instant>,
    /// Whether a check is running.
    running: bool,
}

impl Schedule {
    /// Asks for a check of the package at `root`.
    pub(crate) fn ask(&mut self, root: &str, now: Instant) {
        if !self.waiting.contains_key(root) {
            self.waiting.insert(root.to_owned(), now);
        }
        self.last = Some(now);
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
        let first = *self.waiting.values().min()?;
        Some((self.last? + QUIET).min(first + LONGEST))
    }

    /// The package whose check starts now, if one does.
    pub(crate) fn start(&mut self, now: Instant) -> Option<String> {
        self.due().filter(|due| *due <= now)?;
        let longest = self.waiting.iter().min_by_key(|(_, first)| **first)?;
        let root = longest.0.clone();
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
    use super::Schedule;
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
            self.0.ask(root, now);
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
