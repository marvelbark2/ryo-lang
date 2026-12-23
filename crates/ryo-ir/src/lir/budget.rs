//! `signal_check`: the word that it counts down, and what follows when the
//! word is spent.
//!
//! Every `for` and `while` begins each iteration with a check, after its
//! condition or its step to the next item and before anything else in the
//! body (§11.5(2)). The check serves two ends: a signal reaches a loop that
//! never waits, and such a loop lets the other tasks of its worker run.
//!
//! # The word
//!
//! A task has one [`Budget`]: the steps left, at least 1 between checks, in
//! the lower 63 bits, and in the top bit whether a yield is *owed*. A check
//! takes one step and branches:
//!
//! - in a suspending function it is slow if the word, read as a signed
//!   number, is now 0 or less: no step is left, or a yield is owed;
//! - in a direct function it is slow if the lower 63 bits are now 0.
//!
//! Each is one subtraction and one branch, on a word that both back ends
//! reach from the task's context.
//!
//! Raising a signal *spends* the word: it sets the steps left to 1, so that
//! the next check, of whichever kind, is slow. Only the worker that runs a
//! task writes the word. A signal from elsewhere is handed to that worker,
//! or waits for the next slow check.
//!
//! # The slow path
//!
//! It begins with a look at the clock: if the turn is past its deadline, the
//! signal is raised now. Then [`Budget::slow`] decides:
//!
//! 1. A signal that nothing holds back, at a check that delivers: the check
//!    fails with it.
//! 2. Otherwise a suspending function yields: the check is a site that
//!    waits, and the task goes on when its turn comes again.
//! 3. Otherwise, in a direct function, the word is filled again with the
//!    yield owed, for the first check that is in a suspending one.
//!
//! *A direct function cannot yield* (interim, [`super`]). It cannot wait at
//! all, since its caller called it in the form that has no third return.
//! Filling the word keeps its loop from taking the slow path at every
//! iteration.
//!
//! A wait of any kind lets other tasks run, so after it the word is full
//! and nothing is owed ([`Budget::after_wait`]).
//!
//! A signal that a check may not deliver now, because its mode is
//! [`super::operand::CheckMode::Hold`], leaves the word spent, so that the
//! next check that may is slow. One that the *task* holds back, while it
//! runs deferred work (§9.6(6)) or commits (§11.5(5)), does not: every
//! check until the end of that would be slow. The task spends the word
//! again when it stops holding.
//!
//! # Steps
//!
//! A *step* is one executed check. The two back ends agree on how many steps
//! a run has taken when it is suspended, and at which site: checks are where
//! the code has them, both execute each, and both fill the word by the rules
//! above. An optimiser may not remove a check or move one out of its loop.
//!
//! ## Alternatives rejected
//!
//! - **Two words**, a count and a flag: two loads and two branches in every
//!   iteration of every loop.
//! - **A flag beside the count in its lowest bit**: counting by two then,
//!   and a direct function would have to mask it off before its branch; at
//!   the top it falls off with the sign.
//! - **A yield owed told by a small count** (say, under 100 steps left): a
//!   direct loop would come to it by itself.
//! - **A timer that raises a yield**: the steps at a suspension would differ
//!   from run to run, and between the back ends.
//! - **A check in every function's prologue** too, for recursion: a depth is
//!   bounded, by the fault `stack_overflow`, and §11.5(2) names the loops.

use super::operand::CheckMode;

/// The word of a task that `signal_check` counts down (this module's
/// notes).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(transparent)]
pub struct Budget(pub u64);

/// The bit of an owed yield.
const OWED: u64 = 1 << 63;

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
    /// A budget of `steps`, at least 1. How many is the runtime's to
    /// choose, and one number for a process.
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
