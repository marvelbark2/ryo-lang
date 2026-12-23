//! Turns, the tasks that they run on, and `parallel` (§11.3 to §11.6).
//!
//! A worker has a [`Runtime`]; [`Runtime::turn`] makes the future of one turn,
//! which the embedder polls or gives to [`Worker::give`]. Its body is Rust and
//! gets a [`Task`], with which it calls function values, commits, starts
//! continuation turns and runs turns inside its own. What a signal is, and
//! when it is due, is in [`crate::signal`]; how a turn is tested, in
//! [`testing`].
//!
//! # A turn is one future
//!
//! A [`Turn`] owns its [`Region`]. The region is made at the first poll, and
//! the same future holds and polls whatever has the region's lifetime: the
//! body, the branches of `parallel` at any depth, the continuation turns, the
//! held contexts and the effects. So no lifetime is erased, and nothing of a
//! turn is ever given to tokio but the turn. The region is dropped after the
//! last of them; when a signal has stopped the body, the continuation turns
//! are cancelled (*interim*).
//!
//! Its tasks are in one table with one queue of those that are ready, first
//! come, first served. A poll runs a round: each task that is ready when it
//! begins, once. It goes on with the next round until none is ready, a task
//! has yielded, or a few rounds or some steps have run; then the worker goes
//! round its other turns, and the rest of the round comes after. So a yield is
//! behind all that is ready on the worker, a turn with thousands of branches
//! that are ready holds up nobody for longer than one that has a few, and a
//! `parallel` whose branches wait for nothing needs no other poll. One timer
//! serves the deadlines and limits of all the tasks.
//!
//! A turn inside another ([`Task::inner_turn`]) has a region of its own, which
//! ends before that of the turn around it, and is polled by the native that
//! runs it. While it runs, the task around it holds its signals back and hands
//! them on.
//!
//! # Calls and waits
//!
//! The [`Backend`] runs Ryo code and knows its frames; this module knows
//! neither. A call that waits leaves one future for its whole chain of frames.
//! The future runs no Ryo code of its task: when it is ready, the task is
//! entered again with a fresh context, innermost frame first, and may wait
//! again. So all waits of a task are made anew each time it suspends, from the
//! inside out, and the one made first is the innermost.
//!
//! [`Task::wait`] is where all of them pass. For whoever writes a native that
//! waits, it follows that:
//!
//! - **It resumes a function value that it has called before it waits for
//!   anything else.** The callback's frames may have deferred code, which has
//!   to run before the native fails. So the waits further out are deaf to
//!   signals from the end of an inner one until the task suspends again, and a
//!   native that went on waiting could not be stopped.
//! - Its future is dropped when a signal is delivered, so its `Drop` cancels
//!   what is in flight.
//! - It does not have to look for signals. A future that wants to know of one
//!   without being dropped asks [`crate::signal::Signals::until_due`].
//!
//! # Children
//!
//! [`parallel`] and [`parallel_map`] are natives like others, except that their
//! wait is not dropped by a signal: the signal goes to the branches, and the
//! wait ends when they have. A branch has waits, words, signals and effects of
//! its own, and its parent's region, contexts and turn. Which failure is the
//! outcome is said at [`parallel`].
//!
//! # Readings that are open
//!
//! What the documentation of this module, of [`crate::signal`] and of
//! [`crate::atom`] calls *interim* is a reading of a point that the
//! specification leaves open, and may change with it.
//!
//! # Memory
//!
//! A suspended child takes some 1.5 KiB of the heap, with the frames of the
//! back end of the tests, and a turn some 4 KiB beside the chunks of its region
//! (`benches/task.rs`). Polls, checks and signals that are not raised allocate
//! nothing. These do: each wait takes a box, as the calling convention gives
//! futures as boxes; a `parallel` takes its group, its values and its wait; and
//! a child takes its state and its future. A branch that records no effect has
//! no value for them.
//!
//! # Alternatives rejected
//!
//! - **A task of tokio's for each child** (`spawn_local`): it asks for
//!   `'static`, which a region does not give, and its order could not be
//!   chosen by a test.
//! - **A group that polls its own children**: a child at depth 2,000 would be
//!   polled through 2,000 futures each time it wakes, on a stack as deep, and
//!   "ready behind all that is ready" could not be said across groups. In one
//!   queue each wake costs the same, and dropping a deep tree of groups is a
//!   loop too.
//! - **Wakers without a count, or made by hand from a pointer**: they save an
//!   allocation and need `unsafe`. The wakers are `Arc`s by
//!   [`std::task::Wake`], and are used again by later tasks of the turn.
//! - **A poll that ends after each round**: simplest, but a parent whose
//!   branches have ended would then wait until the worker has gone round all
//!   its turns, for a step that is ready.
//! - **The body as a trait of the embedder's** with a step for each phase of a
//!   request: sockets, jobs and requests have different phases. An
//!   [`AsyncFnOnce`] over the [`Task`] says them in the order in which they
//!   happen, and may borrow from the region.
//! - **Contexts given to futures**, so that a native could run Ryo code in the
//!   middle of its own: the host would be borrowed across a wait, and the
//!   frames above it could not fail in order.
//! - **Delivery at every wait of a chain**: the outermost native would be told
//!   first, and drop frames whose deferred code has not run.
//! - **A recorder with one function and an event enum**: a new event would
//!   break every `match` on it. The functions of [`Recorder`] are empty by
//!   default, and what they are given can grow.

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod contexts;
mod drive;
mod effects;
mod group;
mod host;
pub(crate) mod ready;
mod recorder;
mod runtime;
pub mod testing;
mod turn;
mod wait;
mod workers;

use core::any::Any;
use core::cell::{Cell, RefCell};
use core::fmt;
use core::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::rc::{Rc, Weak};

pub use contexts::{Computing, ContextReady, ContextScope, ReadContext};
pub use group::{parallel, parallel_map};
pub use host::Backend;
pub use recorder::{
    CallEnded, Ending, JobAttemptEnded, JobId, LoggedFailure, NoRecorder, OperationId, Recorder,
    RequestEnded, RouteId, StatementEnded, StatementId,
};
pub use runtime::{FULL_BUDGET, GRACE, Runtime, RuntimeBuilder};
pub use turn::{
    Continuation, ContinuationBuilder, Turn, TurnBuilder, TurnEnd, TurnFailure, TurnKind,
};
pub use wait::{Checked, Nap};
pub use workers::{STACK_SIZE, Worker, WorkerPanicked, Workers, start_workers};

use crate::abi::{CallArg, Called, Failure, Fault, HeldEffects, Owned, Value};
use crate::desc::DescTable;
use crate::region::Region;
use crate::signal::node::Node;
use crate::signal::{Signals, TaskWords};
use contexts::{Table, Tables};
use drive::Drive;
use effects::{Boxed, EffectsCell};
use host::Services;
use turn::Started;

/// One task of a turn, as the turn's body, natives and the back end hold it: a
/// handle, cheap to clone, that stays on its worker and within the region.
#[derive(Clone)]
pub struct Task<'r>(pub(crate) Rc<Inner<'r>>);

pub(crate) struct Inner<'r> {
    pub(crate) node: Rc<Node>,
    pub(crate) drive: Rc<Drive<'r>>,
    pub(crate) turn: Rc<TurnData>,
    pub(crate) effects: EffectsCell<'r>,
    pub(crate) contexts: RefCell<Tables<'r>>,
    /// What a mark takes back, while there is one.
    trail: RefCell<Trail<'r>>,
    /// The marks of this task that are alive; one more if its parent had any.
    recording: Cell<u32>,
    /// The turns that it has started, for their names in a test.
    named: Cell<u32>,
}

/// What a turn's tasks share beside their signals.
pub(crate) struct TurnData {
    kind: Cell<TurnKind>,
    recorder: Rc<dyn Recorder>,
    services: Rc<Services>,
}

/// What a task has done, in order, and how much that is in all.
#[derive(Default)]
pub(crate) struct Trail<'r> {
    done: Vec<(u64, Trace<'r>)>,
    next: u64,
}

impl<'r> Trail<'r> {
    fn add(&mut self, trace: Trace<'r>) {
        self.done.push((self.next, trace));
        self.next += 1;
    }

    /// Adds what a child has done.
    fn extend(&mut self, child: Trail<'r>) {
        for (_, trace) in child.done {
            self.add(trace);
        }
    }

    /// Takes what was done since there was `at` in all.
    fn since(&mut self, at: u64) -> Vec<(u64, Trace<'r>)> {
        let first = self.done.partition_point(|&(n, _)| n < at);
        self.done.split_off(first)
    }
}

/// Something that a task has done, which a mark takes back.
pub(crate) enum Trace<'r> {
    /// It has computed the context of this number, in the computation of the
    /// second.
    Computed(Weak<Table<'r>>, u32, u64),
    /// It has started a continuation turn.
    Started(Rc<Started>),
}

impl<'r> Task<'r> {
    pub(crate) fn new(
        node: Rc<Node>,
        drive: Rc<Drive<'r>>,
        turn: Rc<TurnData>,
        effects: EffectsCell<'r>,
        contexts: Tables<'r>,
    ) -> Task<'r> {
        Task(Rc::new(Inner {
            node,
            drive,
            turn,
            effects,
            contexts: RefCell::new(contexts),
            trail: RefCell::default(),
            recording: Cell::new(0),
            named: Cell::new(0),
        }))
    }

    /// The turn's region.
    pub fn region(&self) -> &'r Region {
        self.0.drive.region
    }

    /// The image's descriptors.
    pub fn descs(&self) -> &'r DescTable {
        self.0.drive.descs
    }

    /// What the turn is.
    pub fn kind(&self) -> TurnKind {
        self.0.turn.kind.get()
    }

    /// What the worker's turns share.
    pub fn runtime(&self) -> &Runtime {
        &self.0.drive.runtime
    }

    /// The signals of this task.
    pub fn signals(&self) -> Signals {
        Signals::of(&self.0.node)
    }

    /// The two words that the back end reads and writes. Their address stays
    /// while this task or a handle of its signals lives.
    pub fn words(&self) -> &TaskWords {
        &self.0.node.words
    }

    /// The turn's recorder.
    pub fn recorder(&self) -> &Rc<dyn Recorder> {
        &self.0.turn.recorder
    }

    /// Logs a failure that nothing is told of otherwise.
    pub fn log(&self, failure: &Failure<'_>) {
        log(&*self.0.turn.recorder, failure);
    }

    /// Puts `effects` in place of the task's and gives back those it had: how
    /// a turn with a transaction begins, and how its body gets at what was
    /// recorded. It is for the body, between its calls: `effects` come back
    /// as the error if a step of this task is under way that has asked for the
    /// ones there are.
    pub fn replace_effects(&self, effects: Boxed<'r>) -> Result<Boxed<'r>, Boxed<'r>> {
        match self.0.effects.take() {
            Some(before) => {
                self.0.effects.put(effects);
                Ok(before)
            }
            None => Err(effects),
        }
    }

    /// Runs `f` with the task's effects. None if a step of this task is under
    /// way that has asked for them; a native has them in its context
    /// ([`crate::abi::NativeCx::held_effects`]).
    pub fn with_effects<T>(
        &self,
        f: impl FnOnce(&mut (dyn HeldEffects<'r> + 'r)) -> T,
    ) -> Option<T> {
        self.0.effects.with(f)
    }

    /// Calls the function value `function` with `args` and awaits its end: the
    /// way from the turn's body, or from a turn inside a native, to Ryo code.
    /// A signal is delivered to the frames of the call, at their waits and
    /// checks; the body then gets it as the failure. Arguments that do not fit
    /// are the fault `internal`.
    pub async fn call(
        &self,
        function: &Owned<'r>,
        args: Vec<Value<'r>>,
    ) -> Result<Value<'r>, Failure<'r>> {
        self.run_call(function.clone(), &args).await
    }

    async fn run_call(
        &self,
        function: Owned<'r>,
        args: &[Value<'r>],
    ) -> Result<Value<'r>, Failure<'r>> {
        let mut called = self.with_cx(|cx| {
            let called = match args {
                [] => cx.call_fn(CallArg::owned(&function), &[]),
                [one] => cx.call_fn(CallArg::owned(&function), &[CallArg::value(one)]),
                more => {
                    let args: Vec<_> = more.iter().map(CallArg::value).collect();
                    cx.call_fn(CallArg::owned(&function), &args)
                }
            };
            called.unwrap_or_else(|e| {
                Called::Failed(Failure::Fault(Fault::internal(format!(
                    "a call from outside does not fit its function: {e}"
                ))))
            })
        });
        loop {
            match called {
                Called::Done(v) => return Ok(v),
                Called::Failed(failure) => {
                    if let Failure::Signal(kind) = failure {
                        self.0.node.begin_unwinding(kind, None);
                    }
                    return Err(failure);
                }
                Called::Waiting(call) => {
                    let resumed = call.wait().await;
                    called = self.with_cx(|cx| cx.resume(resumed));
                }
            }
        }
    }

    // ── Marks ──────────────────────────────────────────────────────────

    /// Marks this point of the task, for a block that may have to run again
    /// within the turn: an explicit `transaction` (§19.3).
    pub fn mark(&self) -> TaskMark<'r> {
        self.0.recording.set(self.0.recording.get() + 1);
        TaskMark {
            at: self.0.trail.borrow().next,
            task: self.clone(),
        }
    }

    fn trace(&self, trace: impl FnOnce() -> Trace<'r>) {
        if self.0.recording.get() > 0 {
            self.0.trail.borrow_mut().add(trace());
        }
    }

    pub(crate) fn has_computed(&self, table: &Rc<Table<'r>>, number: u32, stamp: u64) {
        self.trace(|| Trace::Computed(Rc::downgrade(table), number, stamp));
    }

    pub(crate) fn has_started(&self, started: &Rc<Started>) {
        self.trace(|| Trace::Started(started.clone()));
    }

    /// The name of the next turn that this task starts, in a test.
    pub(crate) fn next_label(&self, mark: char) -> String {
        let number = self.0.named.get();
        self.0.named.set(number + 1);
        format!("{}{mark}{number}", self.0.node.path())
    }
}

impl fmt::Debug for Task<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Task")
            .field("kind", &self.kind())
            .field("signals", &self.0.node)
            .finish_non_exhaustive()
    }
}

/// A point of a task to go back to ([`Task::mark`]). Dropping it keeps
/// everything.
#[must_use = "a mark does nothing unless it is taken back"]
pub struct TaskMark<'r> {
    task: Task<'r>,
    /// How much the task had done.
    at: u64,
}

impl<'r> TaskMark<'r> {
    /// Goes back: forgets the contexts that the task and its children have
    /// computed since, and cancels the continuation turns that they have
    /// started since, both before it returns. What a sibling has done stays.
    /// The future ends when those turns have, for which they have the grace
    /// period.
    ///
    /// It takes back no effects: those have marks of their own
    /// ([`HeldEffects::roll_back`]).
    pub fn take_back(self) -> impl Future<Output = ()> + use<'r> {
        let since = self.task.0.trail.borrow_mut().since(self.at);
        let mut turns = Vec::new();
        for (_, trace) in since {
            match trace {
                Trace::Computed(table, number, stamp) => {
                    if let Some(table) = table.upgrade() {
                        self.task.0.drive.drop_logged(table.forget(number, stamp));
                    }
                }
                Trace::Started(started) => {
                    let turn = Continuation(started);
                    if turn.ending().is_none() {
                        turn.cancel();
                        turns.push(turn);
                    }
                }
            }
        }
        drop(self);
        async move {
            for turn in turns {
                turn.ended().await;
            }
        }
    }
}

impl Drop for TaskMark<'_> {
    fn drop(&mut self) {
        let left = self.task.0.recording.get() - 1;
        self.task.0.recording.set(left);
        if left == 0 {
            self.task.0.trail.borrow_mut().done.clear();
        }
    }
}

impl fmt::Debug for TaskMark<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TaskMark")
            .field("at", &self.at)
            .finish_non_exhaustive()
    }
}

/// One count more of the value `v`.
pub(crate) fn another<'r>(v: &Value<'r>) -> Value<'r> {
    match v {
        Value::Void => Value::Void,
        Value::Null => Value::Null,
        Value::Scalar(s) => Value::Scalar(*s),
        Value::Obj(o) => Value::Obj(o.clone()),
    }
}

/// What `f` yields, or the fault `internal` if it panics.
///
/// `f` may leave what it changes half done. What is guarded so is a future
/// that is not polled again, a call whose results are wiped, or a value that
/// is being dropped.
pub(crate) fn caught<T>(f: impl FnOnce() -> T) -> Result<T, Fault> {
    panic::catch_unwind(AssertUnwindSafe(f)).map_err(|payload| {
        let fault = panic_fault(&*payload);
        // What was thrown may panic when it is dropped, and so may what that
        // throws. Whoever goes on like this is let go in the end.
        let mut thrown = payload;
        for _ in 0..4 {
            match panic::catch_unwind(AssertUnwindSafe(|| drop(thrown))) {
                Ok(()) => return fault,
                Err(again) => thrown = again,
            }
        }
        std::mem::forget(thrown);
        fault
    })
}

#[cold]
fn panic_fault(payload: &(dyn Any + Send)) -> Fault {
    let message = payload
        .downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| payload.downcast_ref::<String>().cloned());
    Fault::internal(message.unwrap_or_else(|| "a task panicked".to_owned()))
}

/// Logs `failure`. A recorder that panics changes nothing for the task.
fn log(recorder: &dyn Recorder, failure: &Failure<'_>) {
    // There is nobody else to tell.
    let _ = caught(|| recorder.failure_logged(&LoggedFailure::of(failure)));
}

/// Logs a fault that nothing is told of otherwise.
pub(crate) fn log_fault(recorder: &dyn Recorder, fault: Fault) {
    log(recorder, &Failure::Fault(fault));
}

/// Drops `v`; a panic in it is logged.
pub(crate) fn drop_logged<T>(recorder: &dyn Recorder, v: T) {
    if let Err(fault) = caught(|| drop(v)) {
        log_fault(recorder, fault);
    }
}
