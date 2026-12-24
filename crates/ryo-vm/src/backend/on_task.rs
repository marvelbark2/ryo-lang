//! A task as the code of one chain sees it.

use core::cell::RefCell;
use core::mem::ManuallyDrop;
use std::rc::Rc;

use ryo_ir::lir::frame::FrameSite;
use ryo_ir::lir::id::{ContextId, PlanId};
use ryo_rt::abi::{
    CallTypes, Completion, Failure, Fault, FaultKind, NativeCx, NativeFuture, Outcome, Owned,
    ResultShape, Results, SignalKind, Status, Val, Value,
};
use ryo_rt::layout::{Repr, Slot, Word};
use ryo_rt::signal::{CheckMode, TaskWords};
use ryo_rt::task::{self, ReadContext, Task};

use super::Listener;
use crate::interp::{Answers, Checked, ContextStep, Held, Operands, Reader, Runtime, Trace};
use crate::native::{code_signals, code_waits};

/// What one chain asks of its task, and what the chain keeps while it waits.
/// Every call from outside makes its own.
pub(super) struct OnTask<'r> {
    task: Task<'r>,
    listener: Option<&'r dyn Listener>,
    /// What the branches of a `parallel` have given, once all have ended. The
    /// instruction empties it.
    joined: Rc<RefCell<Vec<Value<'r>>>>,
    /// Counts of what the caller has lent to a chain that waits. The chain gives
    /// up its frames before it gives up this object, so nothing here goes while
    /// a frame can read it.
    kept: RefCell<Vec<Owned<'r>>>,
}

impl<'r> OnTask<'r> {
    pub(super) fn new(task: Task<'r>, listener: Option<&'r dyn Listener>) -> OnTask<'r> {
        OnTask {
            task,
            listener,
            joined: Rc::default(),
            kept: RefCell::default(),
        }
    }

    /// Keeps the function value and the references among the arguments of the
    /// entry, whose slots are `params`.
    ///
    /// # Safety
    ///
    /// `args` are the words of values of these slots. `function` and every
    /// reference among them is a live object of a region that lives for `'r`,
    /// or of one that outlives it.
    #[cold]
    pub(super) unsafe fn keep(
        &self,
        function: Val<'_>,
        args: &[Word],
        params: impl Iterator<Item = Slot>,
    ) {
        let mut kept = self.kept.borrow_mut();
        // SAFETY: the caller's obligation.
        kept.push(unsafe { count_of(function) });
        let mut args = args.iter();
        for slot in params {
            let word = args.next();
            if slot.repr == Repr::Ref
                && let Some(word) = word
                // SAFETY: the caller's obligation: the word is null or the
                // address of a live object.
                && let Some(v) = unsafe { Val::from_word(*word) }
            {
                // SAFETY: the same.
                kept.push(unsafe { count_of(v) });
            }
            for _ in 1..slot.words() {
                args.next();
            }
        }
    }

    /// Gives the values of the branches to the instruction, once the group has
    /// ended well.
    fn join(&self, group: Outcome<'r>, out: &mut Answers<'_, 'r>) -> Outcome<'r> {
        let values = self.joined.take();
        if !matches!(group, Outcome::Done) {
            return group;
        }
        for v in values {
            // A branch without a result has no place.
            if matches!(v, Value::Void) {
                continue;
            }
            if let Err(e) = out.put(v) {
                return failed(format!("the result of a branch does not fit: {e}"));
            }
        }
        Outcome::Done
    }
}

/// One more count of an object.
///
/// # Safety
///
/// `v` is an object of a region that lives for `'r`, or of one that outlives
/// it.
unsafe fn count_of<'r>(v: Val<'_>) -> Owned<'r> {
    // SAFETY: `v` is alive, and by the caller's obligation its region is there
    // for `'r`. This `Owned` stands for a count that somebody else has, so it
    // is never dropped; only its clone goes out.
    let borrowed = ManuallyDrop::new(unsafe { Owned::from_raw(v.as_ptr()) });
    Owned::clone(&borrowed)
}

#[cold]
fn failed<'r>(what: impl Into<std::borrow::Cow<'static, str>>) -> Outcome<'r> {
    Outcome::Failed(Failure::Fault(Fault::new(FaultKind::Internal, what)))
}

impl<'r> Runtime<'r> for OnTask<'r> {
    fn words(&self) -> &TaskWords {
        self.task.words()
    }

    fn wait(&self, at: FrameSite, future: NativeFuture<'r>) -> NativeFuture<'r> {
        code_waits();
        let future = self.task.wait(future);
        if let Some(listener) = self.listener {
            listener.waits(&self.task, at);
        }
        future
    }

    fn check(&self, at: FrameSite, suspending: bool, mode: CheckMode) -> Checked<'r> {
        match self.task.slow_check(suspending, mode) {
            task::Checked::GoOn => Checked::GoOn,
            task::Checked::Fail(signal) => Checked::Fail(signal),
            // The task has made its wait of it.
            task::Checked::Wait(future) => {
                code_waits();
                if let Some(listener) = self.listener {
                    listener.yields(&self.task, at);
                }
                Checked::Wait(future)
            }
        }
    }

    fn unwinds(&self, signal: SignalKind) {
        code_signals(signal);
        self.task.signals().begin_unwinding(signal);
    }

    fn context(&self, _: &mut NativeCx<'_, 'r>, context: ContextId) -> ContextStep<'r> {
        match self.task.read_context(context.0) {
            ReadContext::Here(outcome) => ContextStep::Here(match outcome {
                Ok(v) => Held::Value(v),
                Err(Failure::Error(e)) => Held::Error(e),
                Err(Failure::Fault(f)) => Held::Fault(f),
                Err(Failure::Signal(_)) => {
                    let what = "a context is held that ended by a signal";
                    Held::Fault(Fault::new(FaultKind::Internal, what))
                }
            }),
            ReadContext::Compute(computing) => {
                ContextStep::Compute(Box::new(move |held| match held {
                    Held::Value(v) => computing.report(Ok(&v)),
                    Held::Error(e) => computing.report(Err(&Failure::Error(e))),
                    Held::Fault(f) => computing.report(Err(&Failure::Fault(f))),
                }))
            }
            ReadContext::Wait(ready) => ContextStep::Wait(Box::pin(async move {
                ready.await;
                Completion::Ready(Value::Void)
            })),
        }
    }

    // The group makes its own wait, which has to be the innermost of the task.
    // So it begins here, and not in a future.
    fn parallel(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        branches: Vec<Owned<'r>>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        debug_assert!(
            self.joined.borrow().is_empty(),
            "a group has not been joined"
        );
        let joined = self.joined.clone();
        let mut none = Results::new(&mut [], ResultShape::Void);
        let status = task::parallel(cx, &mut none, branches, move |_, _, values| {
            joined.replace(values);
            Status::Done
        });
        let group = cx.channel().outcome(status);
        self.join(group, out)
    }

    fn end_parallel(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        completion: Completion<'r>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        let group = cx.complete_with(completion, ResultShape::Void, CallTypes::NONE, &mut []);
        self.join(group, out)
    }

    fn plan(
        &self,
        _: &mut NativeCx<'_, 'r>,
        _: PlanId,
        _: Operands<'_, 'r>,
        _: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        failed(NO_PLANS)
    }

    fn end_plan(
        &self,
        _: &mut NativeCx<'_, 'r>,
        _: PlanId,
        _: Completion<'r>,
        _: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        failed(NO_PLANS)
    }

    fn reader(&self, _: &mut NativeCx<'_, 'r>, _: Owned<'r>) -> Box<dyn Reader<'r> + 'r> {
        Box::new(NoReader)
    }

    fn log(&self, failure: &Failure<'r>, trace: &Trace) {
        self.task.log(failure);
        if let Some(listener) = self.listener {
            listener.logged(&self.task, failure, trace);
        }
    }

    // It is not logged: whoever has entered the chain may handle it.
    fn chain_failed(&self, failure: &Failure<'r>, trace: Trace) {
        if let Some(listener) = self.listener {
            listener.chain_failed(&self.task, failure, &trace);
        }
    }
}

const NO_PLANS: &str = "this back end runs no plans";

/// The reader of any source: nothing opens one yet.
struct NoReader;

impl<'r> Reader<'r> for NoReader {
    fn next(&mut self, _: &mut NativeCx<'_, 'r>, _: &mut Answers<'_, 'r>) -> Outcome<'r> {
        failed(NO_READERS)
    }

    fn end_next(
        &mut self,
        _: &mut NativeCx<'_, 'r>,
        _: Completion<'r>,
        _: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        failed(NO_READERS)
    }
}

const NO_READERS: &str = "this back end reads from no source";
