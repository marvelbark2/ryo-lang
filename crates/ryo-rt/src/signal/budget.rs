//! The word that `signal_check` counts down, and what follows when it is
//! spent.
//!
//! The twin of the module of the same name in `ryo_ir::lir`, which has the
//! notes on the word, the slow path and the steps; `ryo-rt` may not depend on
//! that crate, so the types, the functions and their tests are written twice
//! and `ryo-vm` keeps them equal. The back ends take the steps
//! ([`Budget::step`]). The slow path is [`crate::task::Task::slow_check`],
//! which asks [`Budget::slow`].

use core::fmt;

/// The word of a task that `signal_check` counts down: the steps left in the
/// lower 63 bits, at least 1 between checks, and in the top bit whether a
/// yield is owed.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(transparent)]
pub struct Budget(pub u64);

/// The bit of an owed yield.
const OWED: u64 = 1 << 63;

/// Whether a check delivers a signal, or holds it back.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum CheckMode {
    /// It does: a `for` or a `while` of the program (§11.5(2)).
    Deliver,
    /// It does not: a loop that lowering adds. The check counts all the
    /// same, and yields.
    Hold,
}

impl fmt::Display for CheckMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            CheckMode::Deliver => "deliver",
            CheckMode::Hold => "hold",
        })
    }
}

/// What a signal does at a slow check.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Pending {
    /// There is none.
    None,
    /// There is one, and the task holds it back.
    Held,
    /// There is one to be delivered.
    Due,
}

/// What a slow check does.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Slow {
    /// It fails with the signal.
    Deliver,
    /// It waits until the task's turn comes again.
    Yield,
    /// It goes on.
    GoOn,
}

impl Budget {
    /// A budget of `steps`, at least 1.
    #[inline]
    pub const fn full(steps: u32) -> Budget {
        Budget(if steps == 0 { 1 } else { steps as u64 })
    }

    /// The steps left.
    #[inline]
    pub const fn left(self) -> u64 {
        self.0 & !OWED
    }

    /// Whether a yield is owed.
    #[inline]
    pub const fn is_owed(self) -> bool {
        self.0 & OWED != 0
    }

    /// The word after a signal was raised: the next check is slow.
    #[inline]
    pub const fn spend(self) -> Budget {
        Budget(self.0 & OWED | 1)
    }

    /// One step: the word after it, and whether the check is slow. A slow
    /// check does not store the word that this gives, but the one that
    /// [`Budget::slow`] does.
    #[inline]
    pub const fn step(self, suspending: bool) -> (Budget, bool) {
        let w = self.0.wrapping_sub(1);
        let slow = if suspending {
            w as i64 <= 0
        } else {
            w << 1 == 0
        };
        (Budget(w), slow)
    }

    /// What a slow check does, and the word it leaves. `steps` is a full
    /// budget. It knows no limits: where it says [`Slow::GoOn`] at a check that
    /// delivers, and the task has had its time to unwind, the runtime fails the
    /// check with the signal, and spends the word.
    pub const fn slow(
        steps: u32,
        suspending: bool,
        mode: CheckMode,
        pending: Pending,
    ) -> (Budget, Slow) {
        let full = Budget::full(steps);
        match (pending, mode) {
            (Pending::Due, CheckMode::Deliver) => (full, Slow::Deliver),
            (Pending::Due, CheckMode::Hold) => {
                if suspending {
                    (full.spend(), Slow::Yield)
                } else {
                    (Budget(OWED | 1), Slow::GoOn)
                }
            }
            (Pending::None | Pending::Held, _) => {
                if suspending {
                    (full, Slow::Yield)
                } else {
                    (Budget(OWED | full.0), Slow::GoOn)
                }
            }
        }
    }

    /// The word after a wait, that of a yield too: full, with nothing owed,
    /// and spent if a signal is due that the wait did not deliver.
    pub const fn after_wait(steps: u32, pending: Pending) -> Budget {
        let full = Budget::full(steps);
        match pending {
            Pending::Due => full.spend(),
            Pending::None | Pending::Held => full,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Runs `n` checks and gives the numbers of the slow ones.
    fn slow_ones(word: &mut Budget, suspending: bool, n: u32, steps: u32) -> Vec<u32> {
        (1..=n)
            .filter(|_| {
                let (next, slow) = word.step(suspending);
                *word = if slow {
                    Budget::slow(steps, suspending, CheckMode::Deliver, Pending::None).0
                } else {
                    next
                };
                slow
            })
            .collect()
    }

    #[test]
    fn a_loop_is_slow_once_per_budget() {
        for suspending in [false, true] {
            let mut w = Budget::full(4);
            assert_eq!(slow_ones(&mut w, suspending, 13, 4), [4, 8, 12]);
            assert_eq!(w.left(), 3);
            assert_eq!(w.is_owed(), !suspending);
        }
        let mut w = Budget::full(1);
        assert_eq!(slow_ones(&mut w, true, 3, 1), [1, 2, 3]);
        assert_eq!(slow_ones(&mut w, false, 3, 1), [1, 2, 3]);
    }

    #[test]
    fn an_owed_yield_is_taken_by_the_next_suspending_check() {
        let mut w = Budget::full(100);
        assert_eq!(slow_ones(&mut w, false, 150, 100), [100]);
        assert!(w.is_owed());
        assert_eq!(slow_ones(&mut w, true, 100, 100), [1]);
        assert!(!w.is_owed());
        assert_eq!(Budget::after_wait(100, Pending::None), Budget::full(100));
    }

    #[test]
    fn a_raised_signal_makes_the_next_check_slow() {
        for owed in [0, OWED] {
            for suspending in [false, true] {
                let w = Budget(owed | 77).spend();
                assert_eq!(w.is_owed(), owed != 0);
                assert!(w.step(suspending).1);
            }
        }
    }

    #[test]
    fn a_signal_is_delivered_where_nothing_holds_it() {
        use CheckMode::{Deliver, Hold};
        for suspending in [false, true] {
            let slow = |mode, pending| Budget::slow(9, suspending, mode, pending);
            assert_eq!(slow(Deliver, Pending::Due).1, Slow::Deliver);
            let (w, what) = slow(Hold, Pending::Due);
            assert_eq!(what, if suspending { Slow::Yield } else { Slow::GoOn });
            // The next check finds it at once.
            assert!(w.step(suspending).1);
            assert!(Budget::after_wait(9, Pending::Due).step(suspending).1);
            // The task will spend the word when it stops holding.
            let (w, what) = slow(Deliver, Pending::Held);
            assert_eq!(what, if suspending { Slow::Yield } else { Slow::GoOn });
            assert_eq!(w.left(), 9);
        }
    }
}
