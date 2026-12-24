//! A runtime that does what its script says: [`ScriptedRuntime`].

use core::cell::{Cell, RefCell};
use core::fmt;
use core::pin::Pin;
use core::task::{Context, Poll};
use std::collections::{BTreeMap, VecDeque};
use std::rc::Rc;

use ryo_ir::lir::abi::FailureClass;
use ryo_ir::lir::frame::FrameSite;
use ryo_ir::lir::id::{ContextId, PlanId};
use ryo_rt::abi::{
    CallTypes, Completion, Failure, Fault, NativeCx, NativeFuture, Outcome, Owned, ResultShape,
    SignalKind, Status, Value,
};
use ryo_rt::signal::{Budget, CheckMode, Pending, Slow, TaskWords};

use crate::interp::regs;
use crate::interp::{Answers, Checked, ContextStep, Held, Operands, Reader, Runtime, Trace};

/// How something that is asked of the runtime ends.
#[derive(Debug)]
pub enum Reply<'r> {
    /// With these values, in order. A reader that has none is at its end.
    Values(Vec<Value<'r>>),
    /// With this error.
    Error(Owned<'r>),
    /// With this fault.
    Fault(Fault),
}

/// What the runtime answers to one question.
#[derive(Debug)]
pub struct Answer<'r> {
    /// How often it waits before it ends.
    pub waits: u32,
    /// How it ends.
    pub reply: Reply<'r>,
}

impl<'r> Answer<'r> {
    /// These values, at once.
    pub fn values(values: impl IntoIterator<Item = Value<'r>>) -> Answer<'r> {
        Reply::Values(values.into_iter().collect()).into()
    }

    /// The same, after so many waits.
    pub fn after(self, waits: u32) -> Answer<'r> {
        Answer { waits, ..self }
    }
}

impl<'r> From<Reply<'r>> for Answer<'r> {
    fn from(reply: Reply<'r>) -> Self {
        Answer { waits: 0, reply }
    }
}

/// Something that is asked of a [`ScriptedRuntime`], as it came.
#[derive(Debug)]
pub enum Asked<'r> {
    /// To run a plan with these operands.
    Plan(PlanId, Vec<Value<'r>>),
    /// To run these function values.
    Parallel(Vec<Owned<'r>>),
    /// To read this source.
    Reader(Owned<'r>),
    /// The value of a context.
    Context(ContextId),
    /// The body of a context has ended, and somebody has reported how: with
    /// a value, or with a failure of this class.
    Reported(ContextId, Option<FailureClass>),
    /// It has ended without a report.
    Unreported(ContextId),
}

/// A wait as the runtime has seen it begin.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SeenWait {
    /// Where the innermost function stands.
    pub at: FrameSite,
    /// The steps that `signal_check` has taken before.
    pub steps: u64,
    /// The signal that is delivered instead of what is waited for.
    pub signal: Option<SignalKind>,
    /// The frames of the task.
    pub depth: u64,
}

/// What a context has.
#[derive(Default)]
struct ContextState<'r> {
    /// How often who asks has to wait first.
    waits: u32,
    held: Option<Held<'r>>,
}

/// Answers that are given one after another.
#[derive(Default)]
struct Queue<'r> {
    answers: VecDeque<Answer<'r>>,
    /// Somebody has asked for the first one, and has waited for it.
    begun: bool,
}

impl<'r> Queue<'r> {
    /// Somebody asks for the next one. If the one before was waited for and
    /// is still there, a signal has ended that wait: nobody comes for it.
    fn ask(&mut self, state: &Rc<State<'r>>, out: &mut Answers<'_, 'r>) -> Outcome<'r> {
        if self.begun {
            self.answers.pop_front();
        }
        self.go_on(state, out)
    }

    /// The next step of the first one. Without one, nothing is given.
    fn go_on(&mut self, state: &Rc<State<'r>>, out: &mut Answers<'_, 'r>) -> Outcome<'r> {
        let Some(answer) = self.answers.front_mut() else {
            return Outcome::Done;
        };
        self.begun = answer.waits > 0;
        if self.begun {
            answer.waits -= 1;
            return Outcome::Waiting(turn(state));
        }
        match self.answers.pop_front().expect("the one just seen").reply {
            Reply::Values(values) => {
                for v in values {
                    out.put(v).unwrap_or_else(|e| panic!("{e}"));
                }
                Outcome::Done
            }
            Reply::Error(e) => Outcome::Failed(Failure::Error(e)),
            Reply::Fault(f) => Outcome::Failed(Failure::Fault(f)),
        }
    }
}

struct State<'r> {
    words: TaskWords,
    /// The steps of a turn on the worker.
    budget: u32,
    /// The steps taken before the word was last written by the runtime, and
    /// those that it was given then.
    taken: Cell<u64>,
    given: Cell<u64>,
    /// The signals that will come, by the number of a step or of a wait.
    at_steps: RefCell<BTreeMap<u64, SignalKind>>,
    at_waits: RefCell<BTreeMap<usize, SignalKind>>,
    /// The signal that has come and is not delivered yet.
    signal: Cell<Option<SignalKind>>,
    /// What [`Runtime::unwinds`] was told, in order.
    unwinds: RefCell<Vec<SignalKind>>,
    waits: RefCell<Vec<SeenWait>>,
    plans: RefCell<Queue<'r>>,
    parallel: RefCell<Queue<'r>>,
    readers: RefCell<VecDeque<VecDeque<Answer<'r>>>>,
    contexts: RefCell<BTreeMap<u32, ContextState<'r>>>,
    asked: RefCell<Vec<Asked<'r>>>,
    logged: RefCell<Vec<(Failure<'r>, Trace)>>,
    failed: RefCell<Vec<(Failure<'r>, Trace)>>,
    open_readers: Cell<usize>,
    given_up: RefCell<Vec<u64>>,
}

/// A [`Runtime`] with a script. Its clones are the same runtime.
///
/// What it answers it is told before the chain begins, in the order in which
/// it will be asked. An answer that a signal comes before is lost. What it is
/// asked and told it keeps, and with it counts of values:
/// [`ScriptedRuntime::clear`] gives them back.
#[derive(Clone)]
pub struct ScriptedRuntime<'r>(Rc<State<'r>>);

impl<'r> ScriptedRuntime<'r> {
    /// One that gives the task `budget` steps at a time.
    pub fn new(budget: u32) -> ScriptedRuntime<'r> {
        let full = Budget::full(budget);
        ScriptedRuntime(Rc::new(State {
            words: TaskWords {
                budget: Cell::new(full),
                depth: Cell::new(0),
            },
            budget,
            taken: Cell::new(0),
            given: Cell::new(full.left()),
            at_steps: RefCell::default(),
            at_waits: RefCell::default(),
            signal: Cell::new(None),
            unwinds: RefCell::default(),
            waits: RefCell::default(),
            plans: RefCell::default(),
            parallel: RefCell::default(),
            readers: RefCell::default(),
            contexts: RefCell::default(),
            asked: RefCell::default(),
            logged: RefCell::default(),
            failed: RefCell::default(),
            open_readers: Cell::new(0),
            given_up: RefCell::default(),
        }))
    }

    /// A signal comes at the `n`th step, from 0: the check that takes it is
    /// slow, and delivers it if it may.
    pub fn signal_at_step(self, n: u64, signal: SignalKind) -> Self {
        self.0.at_steps.borrow_mut().insert(n, signal);
        self.0.fill(self.0.steps(), self.0.word());
        self
    }

    /// A signal comes in the `n`th wait, from 0, and is delivered by it,
    /// unless it is the yield of a check that holds signals back.
    pub fn signal_at_wait(self, n: usize, signal: SignalKind) -> Self {
        self.0.at_waits.borrow_mut().insert(n, signal);
        self
    }

    /// The answer to the next plan that has none.
    pub fn plan(self, answer: Answer<'r>) -> Self {
        self.0.plans.borrow_mut().answers.push_back(answer);
        self
    }

    /// The answer to the next `parallel` that has none.
    pub fn parallel(self, answer: Answer<'r>) -> Self {
        self.0.parallel.borrow_mut().answers.push_back(answer);
        self
    }

    /// What the next reader that has none gives, item by item. After them it
    /// is at its end.
    pub fn reader(self, items: impl IntoIterator<Item = Answer<'r>>) -> Self {
        let items = items.into_iter().collect();
        self.0.readers.borrow_mut().push_back(items);
        self
    }

    /// The turn has this context, after somebody else has computed it for as
    /// many waits as the answer says. A context that is not set is computed
    /// by whoever asks first.
    pub fn context(self, id: ContextId, answer: Answer<'r>) -> Self {
        let held = match answer.reply {
            Reply::Values(v) => Held::Value(v.into_iter().next().unwrap_or(Value::Void)),
            Reply::Error(e) => Held::Error(e),
            Reply::Fault(f) => Held::Fault(f),
        };
        let state = ContextState {
            waits: answer.waits,
            held: Some(held),
        };
        self.0.contexts.borrow_mut().insert(id.0, state);
        self
    }

    /// The waits so far.
    pub fn waits(&self) -> Vec<SeenWait> {
        self.0.waits.borrow().clone()
    }

    /// The steps that `signal_check` has taken.
    pub fn steps(&self) -> u64 {
        self.0.steps()
    }

    /// The signals that it was told to unwind by ([`Runtime::unwinds`]), one
    /// for each instruction that has failed so.
    pub fn unwinds_seen(&self) -> Vec<SignalKind> {
        self.0.unwinds.borrow().clone()
    }

    /// The frames that the task has.
    pub fn depth(&self) -> u64 {
        self.0.words.depth.get()
    }

    /// The readers that are open.
    pub fn open_readers(&self) -> usize {
        self.0.open_readers.get()
    }

    /// The frames that the task had each time that it was given up in a wait,
    /// or after one, before the instruction was ended. What waits goes before
    /// the frames, so they were all there.
    pub fn given_up(&self) -> Vec<u64> {
        self.0.given_up.borrow().clone()
    }

    /// What it was asked, but for waits. It forgets it.
    pub fn take_asked(&self) -> Vec<Asked<'r>> {
        self.0.asked.take()
    }

    /// The failures that were logged, in order. It forgets them.
    pub fn take_logged(&self) -> Vec<(Failure<'r>, Trace)> {
        self.0.logged.take()
    }

    /// The failures with which chains have ended. It forgets them.
    pub fn take_failed(&self) -> Vec<(Failure<'r>, Trace)> {
        self.0.failed.take()
    }

    /// Gives back every value that it has: what was asked, the values of
    /// contexts, the answers that nobody has asked for.
    pub fn clear(&self) {
        let state = &self.0;
        state.asked.take();
        state.logged.take();
        state.failed.take();
        state.contexts.take();
        state.plans.take();
        state.parallel.take();
        state.readers.take();
    }
}

impl fmt::Debug for ScriptedRuntime<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScriptedRuntime")
            .field("steps", &self.steps())
            .field("depth", &self.depth())
            .field("waits", &self.0.waits.borrow())
            .finish_non_exhaustive()
    }
}

impl<'r> State<'r> {
    fn word(&self) -> Budget {
        self.words.budget.get()
    }

    fn steps(&self) -> u64 {
        self.taken.get() + self.given.get() - self.word().left()
    }

    /// Writes the word after `taken` steps. If a signal comes in one of its
    /// steps, it is spent so far that the check of that step is slow.
    fn fill(&self, taken: u64, word: Budget) {
        let mut word = word;
        if let Some((&n, _)) = self.at_steps.borrow().first_key_value() {
            let until = n.saturating_sub(taken) + 1;
            if until < word.left() {
                word = Budget(word.0 - word.left() + until);
            }
        }
        self.taken.set(taken);
        self.given.set(word.left());
        self.words.budget.set(word);
    }

    fn note_given_up(&self) {
        let depth = self.words.depth.get();
        self.given_up.borrow_mut().push(depth);
    }

    fn pending(&self) -> Pending {
        match self.signal.get() {
            Some(_) => Pending::Due,
            None => Pending::None,
        }
    }
}

/// A second one, with a count of its own.
fn copy<'r>(f: &Failure<'r>) -> Failure<'r> {
    match f {
        Failure::Error(e) => Failure::Error(e.clone()),
        Failure::Fault(f) => Failure::Fault(f.clone()),
        Failure::Signal(s) => Failure::Signal(*s),
    }
}

impl<'r> ScriptedRuntime<'r> {
    /// A wait of the task. If it does not deliver, a signal that comes in it
    /// stays due.
    fn waits_for(
        &self,
        at: FrameSite,
        future: NativeFuture<'r>,
        delivers: bool,
    ) -> NativeFuture<'r> {
        let state = &self.0;
        let n = state.waits.borrow().len();
        if let Some(signal) = state.at_waits.borrow_mut().remove(&n) {
            state.signal.set(Some(signal));
        }
        let signal = match delivers {
            true => state.signal.take(),
            false => None,
        };
        state.waits.borrow_mut().push(SeenWait {
            at,
            steps: state.steps(),
            signal,
            depth: self.depth(),
        });
        Box::pin(Watched {
            future: Some(future),
            signal,
            state: state.clone(),
            ended: false,
        })
    }
}

impl<'r> Runtime<'r> for ScriptedRuntime<'r> {
    fn words(&self) -> &TaskWords {
        &self.0.words
    }

    fn wait(&self, at: FrameSite, future: NativeFuture<'r>) -> NativeFuture<'r> {
        self.waits_for(at, future, true)
    }

    fn unwinds(&self, signal: SignalKind) {
        self.0.unwinds.borrow_mut().push(signal);
    }

    fn check(&self, at: FrameSite, suspending: bool, mode: CheckMode) -> Checked<'r> {
        let state = &self.0;
        let n = state.steps();
        if let Some(signal) = state.at_steps.borrow_mut().remove(&n) {
            state.signal.set(Some(signal));
        }
        let (word, slow) = Budget::slow(state.budget, suspending, mode, state.pending());
        state.fill(n + 1, word);
        match slow {
            Slow::GoOn => Checked::GoOn,
            Slow::Deliver => Checked::Fail(state.signal.take().expect("a signal that is due")),
            Slow::Yield => {
                let delivers = mode == CheckMode::Deliver;
                Checked::Wait(self.waits_for(at, turn(state), delivers))
            }
        }
    }

    fn context(&self, _: &mut NativeCx<'_, 'r>, id: ContextId) -> ContextStep<'r> {
        let state = &self.0;
        state.asked.borrow_mut().push(Asked::Context(id));
        let mut contexts = state.contexts.borrow_mut();
        let context = contexts.entry(id.0).or_default();
        if context.waits > 0 {
            context.waits -= 1;
            return ContextStep::Wait(turn(state));
        }
        match &context.held {
            Some(Held::Value(v)) => ContextStep::Here(Held::Value(regs::again(v))),
            Some(Held::Error(e)) => ContextStep::Here(Held::Error(e.clone())),
            Some(Held::Fault(f)) => ContextStep::Here(Held::Fault(f.clone())),
            None => {
                let right = Reporting {
                    state: state.clone(),
                    id,
                    done: false,
                };
                ContextStep::Compute(Box::new(move |held| right.report(held)))
            }
        }
    }

    fn parallel(
        &self,
        _: &mut NativeCx<'_, 'r>,
        branches: Vec<Owned<'r>>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        self.0.asked.borrow_mut().push(Asked::Parallel(branches));
        self.0.parallel.borrow_mut().ask(&self.0, out)
    }

    fn end_parallel(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        completion: Completion<'r>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        over(cx, completion);
        self.0.parallel.borrow_mut().go_on(&self.0, out)
    }

    fn plan(
        &self,
        _: &mut NativeCx<'_, 'r>,
        plan: PlanId,
        operands: Operands<'_, 'r>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        let kept = (0..operands.len()).map(|i| match operands.own(i) {
            Some(o) => Value::Obj(o),
            None => match operands.item(i).and_then(|v| v.as_scalar()) {
                Some(s) => Value::Scalar(s),
                None => Value::Null,
            },
        });
        let asked = Asked::Plan(plan, kept.collect());
        self.0.asked.borrow_mut().push(asked);
        self.0.plans.borrow_mut().ask(&self.0, out)
    }

    fn end_plan(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        _: PlanId,
        completion: Completion<'r>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        over(cx, completion);
        self.0.plans.borrow_mut().go_on(&self.0, out)
    }

    fn reader(&self, _: &mut NativeCx<'_, 'r>, source: Owned<'r>) -> Box<dyn Reader<'r> + 'r> {
        let state = &self.0;
        state.asked.borrow_mut().push(Asked::Reader(source));
        state.open_readers.set(state.open_readers.get() + 1);
        let items = state.readers.borrow_mut().pop_front();
        Box::new(ScriptedReader {
            items: Queue {
                answers: items.unwrap_or_default(),
                begun: false,
            },
            state: state.clone(),
        })
    }

    fn log(&self, failure: &Failure<'r>, trace: &Trace) {
        let logged = (copy(failure), trace.clone());
        self.0.logged.borrow_mut().push(logged);
    }

    fn chain_failed(&self, failure: &Failure<'r>, trace: Trace) {
        self.0.failed.borrow_mut().push((copy(failure), trace));
    }
}

/// The right to report how the body of a context has ended.
struct Reporting<'r> {
    state: Rc<State<'r>>,
    id: ContextId,
    done: bool,
}

impl<'r> Reporting<'r> {
    fn report(mut self, held: Held<'r>) {
        self.done = true;
        let class = match &held {
            Held::Value(_) => None,
            Held::Error(_) => Some(FailureClass::Error),
            Held::Fault(_) => Some(FailureClass::Fault),
        };
        let mut contexts = self.state.contexts.borrow_mut();
        contexts.entry(self.id.0).or_default().held = Some(held);
        let mut asked = self.state.asked.borrow_mut();
        asked.push(Asked::Reported(self.id, class));
    }
}

impl Drop for Reporting<'_> {
    fn drop(&mut self) {
        if !self.done {
            let mut asked = self.state.asked.borrow_mut();
            asked.push(Asked::Unreported(self.id));
        }
    }
}

struct ScriptedReader<'r> {
    items: Queue<'r>,
    state: Rc<State<'r>>,
}

impl<'r> Reader<'r> for ScriptedReader<'r> {
    fn next(&mut self, _: &mut NativeCx<'_, 'r>, item: &mut Answers<'_, 'r>) -> Outcome<'r> {
        self.items.ask(&self.state, item)
    }

    fn end_next(
        &mut self,
        cx: &mut NativeCx<'_, 'r>,
        completion: Completion<'r>,
        item: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        over(cx, completion);
        self.items.go_on(&self.state, item)
    }
}

impl Drop for ScriptedReader<'_> {
    fn drop(&mut self) {
        let open = &self.state.open_readers;
        open.set(open.get() - 1);
    }
}

/// What a turn yields. If nobody ends the instruction with it, the chain has
/// been given up, and it notes the frames.
struct Yielded<'r> {
    state: Rc<State<'r>>,
    ended: bool,
}

impl Yielded<'_> {
    fn end(mut self) {
        self.ended = true;
    }
}

impl Drop for Yielded<'_> {
    fn drop(&mut self) {
        if !self.ended {
            self.state.note_given_up();
        }
    }
}

/// Yields nothing, once the task has its turn again.
fn turn<'r>(state: &Rc<State<'r>>) -> NativeFuture<'r> {
    let state = state.clone();
    let mut begun = false;
    Box::pin(core::future::poll_fn(move |cx| {
        if core::mem::replace(&mut begun, true) {
            let yielded = Yielded {
                state: state.clone(),
                ended: false,
            };
            return Poll::Ready(Completion::Finish(Box::new(move |_, _| {
                yielded.end();
                Status::Done
            })));
        }
        cx.waker().wake_by_ref();
        Poll::Pending
    }))
}

/// Ends what waited for a turn, which has no result.
fn over<'r>(cx: &mut NativeCx<'_, 'r>, completion: Completion<'r>) {
    let ended = cx.complete_with(completion, ResultShape::Void, CallTypes::NONE, &mut []);
    assert!(matches!(ended, Outcome::Done), "a turn ends with {ended:?}");
}

/// A future that the runtime watches.
struct Watched<'r> {
    future: Option<NativeFuture<'r>>,
    signal: Option<SignalKind>,
    state: Rc<State<'r>>,
    ended: bool,
}

impl Drop for Watched<'_> {
    fn drop(&mut self) {
        if !self.ended {
            self.state.note_given_up();
        }
    }
}

impl<'r> Future for Watched<'r> {
    type Output = Completion<'r>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Completion<'r>> {
        let this = self.get_mut();
        let completion = match this.signal {
            Some(signal) => Completion::Failed(Failure::Signal(signal)),
            None => {
                let future = this.future.as_mut().expect("a wait that has not ended");
                match future.as_mut().poll(cx) {
                    Poll::Ready(completion) => completion,
                    Poll::Pending => return Poll::Pending,
                }
            }
        };
        // What waited goes before anything else happens.
        this.future = None;
        this.ended = true;
        let state = &this.state;
        let word = Budget::after_wait(state.budget, state.pending());
        state.fill(state.steps(), word);
        Poll::Ready(completion)
    }
}
