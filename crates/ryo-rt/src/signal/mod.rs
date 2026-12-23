//! Signals, deadlines and the word that a loop counts down (§11.5).
//!
//! A task is stopped by a signal: a cancellation, a deadline that has passed
//! or the wish to run its transaction again. This module holds what a task
//! knows of them ([`Signals`]) and the time that deadlines go by
//! ([`Monotonic`]); [`crate::task`] runs the tasks and delivers.
//!
//! # From raising to the end
//!
//! 1. **Raised.** A signal of the turn reaches every task of it: the first,
//!    the branches of `parallel` at any depth, and the turns that run inside
//!    one of these. A sibling's cancellation reaches one branch and all below
//!    it. A continuation turn has signals of its own, and is cancelled when the
//!    turn that has started it is stopped ([`crate::task`], *interim*).
//! 2. **Due, or held back.** A task holds signals back while it unwinds by
//!    another, while it commits (§11.5(5), but not a `Retry`: a commit that
//!    fails raises one of its own) and while a turn runs inside it, which has
//!    them meanwhile. Of several that are due,
//!    cancellation comes first, then the deadline, then `Retry` (*interim*).
//! 3. **Delivered**, at a wait or at a check of a loop (§11.5(2)). From then
//!    on the task unwinds. It holds back all others to its end, unless a
//!    native runs the transaction again and says so
//!    ([`Signals::retry_handled`]). It can say so of a `Retry` of its own
//!    task; one that was raised for the turn is due again at once.
//!
//! A task that fails with an error or a fault is still open to signals. One
//! that its deferred code gets goes on in place of the error, which is logged
//! (*interim*).
//!
//! Deferred code may use `parallel` under a signal. Its branches are out of
//! reach of the turn's signals, can be cancelled by a sibling's failure, and
//! have to end within the time that their parent has left (*interim*). The
//! branches of a `parallel` that a task starts while it commits are a part of
//! that commit, and so is a turn that it runs inside: what the commit holds
//! back they get when it is over, if they still run then (§11.5(5)).
//!
//! # The limit
//!
//! Unwinding must end in time: within the grace period, which is 30 s unless
//! [`crate::task::RuntimeBuilder::grace`] says otherwise, or sooner if whoever
//! raised the signal asked for that. The time runs from when the signal is
//! due, or from the end of the commits that it finds under way. Raising
//! another signal meanwhile never gives more time. *Interim* in all of these:
//! the tasks of a turn have one limit together, and a turn that misses it is
//! dropped with its region ([`crate::task::TurnEnd::Abandoned`]); a branch that
//! its sibling's failure has cancelled is dropped alone. A task is dropped where
//! it waits; in a function that cannot wait the checks of its loops fail from
//! then on ([`crate::task::Task::slow_check`]).
//!
//! A commit is never dropped at a limit, whether a task of the turn has begun
//! it, one of a turn inside or one of a continuation turn (*interim*). It goes
//! on with all that is a part of it, the tasks that wait for it stay as well,
//! and everything else is dropped in time. When it is over its task gets as far
//! as its next wait, and is dropped there. A task whose time is over begins
//! nothing: no other commit, no other run of a transaction, no branch and no
//! turn. A signal that is raised for a turn only then can be read there and
//! goes no further, but for a `Retry`; and its own deadline is none any more.
//! So a turn lasts longer than its limits say only for commits that were under
//! way; for all other work in it they hold.
//!
//! How long a commit may take is not for the runtime to say. Whoever sends it
//! has to see that a wait for an answer that never comes ends: for a database
//! that is its driver, by what bounds the connection.
//!
//! # What bounds a statement
//!
//! [`Signals::deadline`] is the moment that bounds each statement and outbound
//! call (§11.5(6)). A commit has none. Deferred code and a roll back under a
//! signal are bounded by what is left of the limit instead (*interim*).
//!
//! # Memory and threads
//!
//! All of this belongs to one worker. The exception is a [`Canceller`], which
//! another thread may keep: a flag and a wake-up. Raising a signal allocates
//! a list of the tasks it reaches; asking what is due and delivering allocate
//! nothing.
//!
//! # Alternatives rejected
//!
//! - **One set of pending signals for a turn, which its tasks read**: a
//!   signal is delivered once to each task, and a branch is cancelled alone,
//!   so each task needs a set of its own; reading would then cost a walk up
//!   the tree at each poll, where raising is rare.
//! - **A flag that every check of a loop reads, for other threads**: two
//!   memory reads where one step suffices. A cancellation from another thread
//!   waits for the slow check instead, at most one full budget away.
//! - **A limit for each task**: a turn whose branches are nested deeply could
//!   take the time once for every level.
//! - **Signals as failures that a wait makes up**: a task that waits for
//!   nothing would not learn of them, and nothing could be held back.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod budget;
mod moment;
pub(crate) mod node;

use core::fmt;
use core::future::Future;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

pub use budget::{Budget, CheckMode, Pending, Slow};
pub use moment::{Moment, Monotonic, Sleep, Timer};
pub(crate) use moment::{TimerState, sealed as monotonic_sealed};
pub use node::{MAX_DEPTH, TaskWords};

use crate::abi::SignalKind;
use node::{Node, Remote};

/// The signals of a task: a handle that natives and their futures keep, cheap
/// to clone, `'static`, and bound to the task's worker. What it raises is the
/// turn's. It stays readable when the task has ended: whoever would run the turn
/// again sees there that it was cancelled.
///
/// ```compile_fail,E0277
/// fn sent<T: Send>() {}
/// sent::<ryo_rt::signal::Signals>();
/// ```
#[derive(Clone)]
pub struct Signals {
    pub(crate) node: Rc<Node>,
}

impl Signals {
    pub(crate) fn of(node: &Rc<Node>) -> Signals {
        Signals { node: node.clone() }
    }

    /// Raises `kind` for the turn: it reaches each of its tasks, which have
    /// the grace period to unwind. Raising a signal again can only shorten
    /// that time.
    pub fn raise(&self, kind: SignalKind) {
        self.raise_within(kind, Duration::MAX);
    }

    /// [`Signals::raise`], with `allowed` to unwind if that is less than the
    /// grace period.
    pub fn raise_within(&self, kind: SignalKind, allowed: Duration) {
        self.node.root().raise(kind, allowed);
    }

    /// The signal that the task's next wait or check delivers, if there is
    /// one: the first of those pending that it does not hold back.
    pub fn due(&self) -> Option<SignalKind> {
        self.node.look();
        self.node.due()
    }

    /// The first signal that is pending, held back or not. One that was
    /// delivered is not: it is what the task ended with.
    pub fn pending(&self) -> Option<SignalKind> {
        self.node.look();
        self.node.first_pending()
    }

    /// Whether `kind` is pending, held back or not.
    pub fn is_pending(&self, kind: SignalKind) -> bool {
        self.node.look();
        self.node.is_pending(kind)
    }

    /// The signal that the task unwinds by.
    pub fn unwinding(&self) -> Option<SignalKind> {
        self.node.unwinding()
    }

    /// The moment that bounds a statement or an outbound call begun now
    /// (§11.5(6)): the turn's deadline, or that of a turn around it if it is
    /// sooner; for deferred code and a roll back under a signal, the end of
    /// the time to unwind. None for a commit, and where nothing bounds it.
    pub fn deadline(&self) -> Option<Moment> {
        self.node.bound()
    }

    /// The time left until [`Signals::deadline`].
    pub fn time_left(&self) -> Option<Duration> {
        let now = self.node.turn.source.moment();
        self.deadline().map(|at| at.since(now))
    }

    /// The source by which deadlines go.
    pub fn source(&self) -> &Arc<dyn Monotonic> {
        &self.node.turn.source
    }

    /// Ends when a signal is due and yields it. It delivers nothing: the task
    /// does that at its next wait or check, which may be before this is
    /// polled. It is for code that has to stop something by itself, beside a
    /// wait. What a task holds back while it unwinds is not due, so one that is
    /// asked for then does not end before that unwinding has: when a `Retry`
    /// is handled.
    pub fn until_due(&self) -> UntilDue {
        UntilDue {
            before: self.node.unwindings(),
            node: self.node.clone(),
            place: None,
        }
    }

    /// Begins the turn's commit: until the guard is dropped the task holds
    /// back a cancellation and a deadline, and nothing bounds what it does
    /// (§11.5(5)), no limit either. If a signal is due already, or the time to
    /// unwind is over, the commit must not begin; the caller then fails with
    /// that signal, or waits, which delivers it.
    ///
    /// Until the commit is over the turn is not, and nor are those around it.
    /// So it must not wait for ever: whoever commits bounds that.
    pub fn commit(&self) -> Result<CommitGuard, SignalKind> {
        self.node.look();
        let counts = self.node.begin_commit()?;
        Ok(CommitGuard {
            node: self.node.clone(),
            counts,
        })
    }

    /// Says that the task fails with the signal `kind` by itself, as with a
    /// statement whose transaction must run again: its unwinding begins. A
    /// native that fails with [`crate::abi::Failure::Signal`] without having
    /// waited calls it, or the back end does for it. A wait that yields such
    /// a failure has done so already. It changes nothing while the task
    /// unwinds by a signal.
    pub fn begin_unwinding(&self, kind: SignalKind) {
        self.node.begin_unwinding(kind, None);
    }

    /// Says that the caller handles the `Retry` that the task unwinds by, and
    /// is about to run its block again. What was held back meanwhile is due.
    /// It ends no other unwinding, and none of a task that has missed its limit
    /// and was kept for a commit alone. It says whether it ended one.
    pub fn retry_handled(&self) -> bool {
        self.node.retry_handled()
    }

    /// A handle by which another thread can cancel the turn: its body or, once
    /// that has ended, the continuation turns that still run.
    pub fn canceller(&self) -> Canceller {
        Canceller(self.node.root().turn.remote())
    }
}

impl fmt::Debug for Signals {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Signals").field(&self.node).finish()
    }
}

/// The future of [`Signals::until_due`].
#[derive(Debug)]
#[must_use = "a future does nothing unless it is polled"]
pub struct UntilDue {
    node: Rc<Node>,
    /// The unwindings that the task had begun when this was made.
    before: u32,
    /// Its place among those who watch the task.
    place: Option<u64>,
}

impl Future for UntilDue {
    type Output = SignalKind;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<SignalKind> {
        let this = self.get_mut();
        let delivered = this.node.unwound_since(this.before);
        match delivered.or_else(|| this.node.due()) {
            Some(kind) => Poll::Ready(kind),
            None => {
                this.node.watch(&mut this.place, cx.waker());
                Poll::Pending
            }
        }
    }
}

impl Drop for UntilDue {
    fn drop(&mut self) {
        self.node.unwatch(self.place);
    }
}

/// While it lives, its task commits ([`Signals::commit`]). Once it is dropped,
/// what was held back is due. One that is kept for longer, or leaked, counts
/// until the task has ended.
#[derive(Debug)]
#[must_use = "the commit is over when the guard is dropped"]
pub struct CommitGuard {
    node: Rc<Node>,
    counts: bool,
}

impl Drop for CommitGuard {
    fn drop(&mut self) {
        self.node.end_commit(self.counts);
    }
}

/// Cancels a turn from any thread: it sets a flag and wakes the turn's
/// worker, which raises the signal. It keeps no turn alive, and does nothing
/// to one that has ended, with its continuation turns.
#[derive(Clone)]
pub struct Canceller(Arc<Remote>);

impl Canceller {
    /// Cancels the turn, which has the grace period to unwind.
    pub fn cancel(&self) {
        self.0.raise(None);
    }

    /// Cancels the turn, which has `allowed` to unwind if that is less than
    /// the grace period: how a shutdown stops what its own grace period has
    /// not seen end (*interim:* it allows 5 s). A commit that is under way comes
    /// to its end all the same.
    pub fn cancel_within(&self, allowed: Duration) {
        self.0.raise(Some(allowed));
    }
}

impl fmt::Debug for Canceller {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Canceller(..)")
    }
}
