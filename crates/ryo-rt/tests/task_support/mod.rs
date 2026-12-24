//! A back end over scripts: its functions are lists of steps, and it keeps
//! frames of its own, as an interpreter does. It writes down what happens in
//! the order in which it does, so that a test can compare the whole of it.

// Compiled into each `task_*` and `signal_*` test binary, and each uses only
// some of it.
#![allow(dead_code)]

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use ryo_rt::abi::{
    CallArg, CallTypes, Called, Channel, Completion, Failure, Fault, FaultKind, Host, NativeCx,
    NativeFuture, NewObj, Outcome, Owned, ResultShape, Results, SignalKind, Status, Val, Value,
};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, Kind, Ret, TyRef};
use ryo_rt::layout::{Scalar, ScalarKind, Slot, Word};
use ryo_rt::signal::CheckMode;
use ryo_rt::task::testing::{Orders, Sim, SimBuilder};
use ryo_rt::task::{
    Backend, Checked, Computing, LoggedFailure, ReadContext, Recorder, Task, TaskMark, TurnBuilder,
    TurnEnd, TurnFailure, TurnKind, parallel, parallel_map,
};

/// The types of the scripts' image.
#[derive(Clone, Copy, Debug)]
pub struct Ids {
    /// A function value `() -> int`.
    pub block: DescId,
    /// A function value `(int) -> int`.
    pub mapper: DescId,
    /// A function value `() -> int` that has captured a handle.
    pub holder: DescId,
    /// `stream<int>`: a handle.
    pub stream: DescId,
    pub ints: DescId,
    /// The error types `A` and `B`, each with an `int`.
    pub a: DescId,
    pub b: DescId,
    /// The error type `C`, which holds a handle.
    pub c: DescId,
}

fn types() -> (DescTable, Ids) {
    let mut b = DescBuilder::new();
    let int = TyRef::of(DescId::INT);
    let mut function = |name: &str, params: &[TyRef]| {
        b.add(
            name,
            Kind::Function {
                params: params.into(),
                result: Ret::Value(int),
            },
        )
    };
    let of_block = function("() -> int", &[]);
    let of_mapper = function("(int) -> int", &[int]);
    let stream = b.add("stream<int>", Kind::Stream { item: int });
    let mut closure = |name: &str, function, captures: Vec<FieldDecl>| {
        b.add(
            name,
            Kind::Closure {
                function,
                captures: captures.into(),
            },
        )
    };
    let block = closure("block", of_block, vec![]);
    let mapper = closure("mapper", of_mapper, vec![]);
    let handle = || vec![FieldDecl::new("s", TyRef::of(stream))];
    let holder = closure("holder", of_block, handle());
    let ints = b.add("[int]", Kind::List { elem: int });
    let mut error = |name: &str, fields: Vec<FieldDecl>| {
        b.add(
            name,
            Kind::Error {
                status: 400,
                fields: fields.into(),
                default_message: "".into(),
            },
        )
    };
    let code = || vec![FieldDecl::new("code", int)];
    let (ea, eb) = (error("A", code()), error("B", code()));
    let ec = error("C", handle());
    let ids = Ids {
        block,
        mapper,
        holder,
        stream,
        ints,
        a: ea,
        b: eb,
        c: ec,
    };
    (b.build().unwrap(), ids)
}

/// A step that a test writes in Rust: a native without a result.
pub type Native = Rc<dyn for<'c, 'r> Fn(&mut NativeCx<'c, 'r>) -> Status>;

/// One step of a function.
#[derive(Clone)]
pub enum Step {
    /// Writes a line down.
    Say(&'static str),
    /// Writes down the parameter after this word.
    SayArg(&'static str),
    /// Writes down the values that the last `Parallel` or `Map` gave.
    SayGiven,
    /// Waits for as little as there is.
    Pause,
    /// Waits for so many milliseconds.
    Sleep(u64),
    /// Runs a loop of so many iterations that do nothing.
    Loop(u32),
    /// The same with checks that hold signals back.
    HoldLoop(u32),
    Call(u32),
    /// Reads the context of the first number, which the function of the second
    /// computes, and writes it down.
    Read(u32, u32),
    /// Calls each function in a branch of its own.
    Parallel(Vec<u32>),
    /// Calls the function with each of the numbers, so many at once.
    Map(&'static [i64], i64, u32),
    /// Fails with an error of the type `A` or `B`.
    FailA,
    FailB,
    Fault,
    /// Fails with a signal without having waited, as a statement does.
    FailWith(SignalKind),
    Native(Native),
    Defer(Box<Step>),
    Return(i64),
    /// Returns the parameter and this.
    ReturnArg(i64),
}

pub use Step::*;

/// Runs `f` as a step.
pub fn native(f: impl for<'c, 'r> Fn(&mut NativeCx<'c, 'r>) -> Status + 'static) -> Step {
    Native(Rc::new(f))
}

/// Runs `f` as a step that cannot fail.
pub fn does(f: impl for<'c, 'r> Fn(&mut NativeCx<'c, 'r>) + 'static) -> Step {
    native(move |cx| {
        f(cx);
        Status::Done
    })
}

pub fn defer(step: Step) -> Step {
    Defer(Box::new(step))
}

/// The number of a function at whose call the back end panics.
pub const BREAKS: u32 = u32::MAX - 1;

/// The code of an image, and what its functions have written down.
pub struct Script {
    descs: Arc<DescTable>,
    pub ids: Ids,
    functions: RefCell<Vec<Rc<[Step]>>>,
    said: Rc<RefCell<Vec<String>>>,
    /// The number of a function after whose call the back end panics, when it
    /// has given its failure or its future already.
    pub breaks_after: Cell<Option<u32>>,
}

/// What a test holds of something that would hold itself, until the test ends.
pub struct Held<T: Ends>(Rc<T>);

pub trait Ends {
    /// Lets go of whatever may hold a count of this.
    fn end(&self);
}

impl<T: Ends> std::ops::Deref for Held<T> {
    type Target = Rc<T>;

    fn deref(&self) -> &Rc<T> {
        &self.0
    }
}

impl<T: Ends> Drop for Held<T> {
    fn drop(&mut self) {
        self.0.end();
    }
}

impl Ends for Script {
    /// Its functions mostly hold the script.
    fn end(&self) {
        let functions = self.functions.take();
        drop(functions);
    }
}

impl Script {
    pub fn new() -> Held<Script> {
        let (descs, ids) = types();
        Held(Rc::new(Script {
            descs: Arc::new(descs),
            ids,
            functions: RefCell::default(),
            said: Rc::default(),
            breaks_after: Cell::new(None),
        }))
    }

    /// Adds a function, and gives its number.
    pub fn add(&self, steps: impl Into<Vec<Step>>) -> u32 {
        let mut functions = self.functions.borrow_mut();
        functions.push(steps.into().into());
        functions.len() as u32 - 1
    }

    pub fn say(&self, line: impl Into<String>) {
        self.said.borrow_mut().push(line.into());
    }

    /// Takes the lines.
    pub fn said(&self) -> Vec<String> {
        self.said.take()
    }

    pub fn descs(&self) -> &Arc<DescTable> {
        &self.descs
    }

    /// An executor for these scripts, which logs failures among the lines.
    pub fn sim_builder(self: &Rc<Script>) -> SimBuilder {
        let recorder = Rc::new(Logs(self.said.clone()));
        Sim::builder(self.descs.clone(), self.clone()).runtime(|r| r.recorder(recorder))
    }

    pub fn sim(self: &Rc<Script>) -> Sim {
        self.sim_builder().build()
    }

    pub fn sim_with(self: &Rc<Script>, orders: &Orders) -> Sim {
        self.sim_builder().orders(orders).build()
    }

    /// The function value of number `function`.
    pub fn value<'r>(&self, task: &Task<'r>, function: u32) -> Owned<'r> {
        task.with_cx(|cx| closure(cx, self.ids.block, function))
    }

    /// Runs `turn` with a call of `function`, and looks whether anything is
    /// left in the region when it has ended.
    pub fn run(self: &Rc<Script>, sim: &Sim, turn: TurnBuilder, function: u32) -> TurnEnd<i64> {
        let script = self.clone();
        let turn = turn.run([], async move |task: Task<'_>, []| {
            script.call_in(&task, function).await
        });
        let end = sim.block_on(turn);
        nothing_is_left(sim);
        end
    }

    /// Calls `function` in the body of a turn.
    pub async fn call_in<'r>(&self, task: &Task<'r>, function: u32) -> Result<i64, Failure<'r>> {
        let live = || task.region().stats().live();
        let before = live();
        let value = self.value(task, function);
        let result = task.call(&value, vec![]).await;
        drop(value);
        let kept = u64::from(matches!(result, Err(Failure::Error(_))));
        if task.runtime().live_tasks() == 1 {
            // No turn runs beside it that has objects of its own.
            assert_eq!(live(), before + kept, "every count is given back");
        }
        assert_eq!(task.words().depth.get(), 0, "every frame is counted off");
        result.map(|v| int(&v))
    }

    /// Runs `function` in a turn of its own, first come, first served.
    pub fn end_of(self: &Rc<Script>, function: u32) -> TurnEnd<i64> {
        let sim = self.sim();
        let turn = sim.runtime().turn(TurnKind::Test);
        self.run(&sim, turn, function)
    }
}

/// Looks whether a task or a timer is left.
pub fn nothing_is_left(sim: &Sim) {
    assert_eq!(sim.runtime().live_tasks(), 0, "a task is left");
    assert_eq!(sim.time().timers(), 0, "a timer is left");
}

pub fn int(v: &Value<'_>) -> i64 {
    match v {
        Value::Scalar(Scalar::Int(n)) => *n,
        other => panic!("{other:?}"),
    }
}

pub fn closure<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId, function: u32) -> Owned<'r> {
    let desc = &cx.descs()[ty];
    let value = NewObj::closure(cx, desc, function).unwrap();
    value.finish().unwrap()
}

pub fn ended<T>(kind: SignalKind) -> TurnEnd<T> {
    TurnEnd::Failed(TurnFailure::Signal(kind))
}

pub fn failed<T>(error: &str) -> TurnEnd<T> {
    TurnEnd::Failed(TurnFailure::Error(error.into()))
}

pub fn faulted<T: std::fmt::Debug>(end: &TurnEnd<T>) -> &Fault {
    match end {
        TurnEnd::Failed(TurnFailure::Fault(fault)) => fault,
        other => panic!("{other:?}"),
    }
}

/// Runs `f` on a thread with the stack of a worker.
pub fn on_a_large_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(ryo_rt::task::STACK_SIZE)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap();
}

pub const fn ms(n: u64) -> Duration {
    Duration::from_millis(n)
}

/// Writes the failures that are logged down with the other lines.
pub struct Logs(Rc<RefCell<Vec<String>>>);

impl Recorder for Logs {
    fn failure_logged(&self, failure: &LoggedFailure<'_>) {
        self.0.borrow_mut().push(format!("logged {failure}"));
    }
}

// ── The interpreter ────────────────────────────────────────────────────────

/// One frame, counted in the depth of its task.
struct Frame<'r> {
    steps: Rc<[Step]>,
    at: usize,
    arg: i64,
    /// What was deferred, the last one last.
    deferred: Vec<Step>,
    /// How the function ends, once it does: its deferred steps run then.
    ending: Option<Result<i64, Failure<'r>>>,
    /// A step to go on with before the next one.
    again: Option<Step>,
    /// What the last step gave.
    value: i64,
    given: Rc<RefCell<Vec<i64>>>,
    /// The context that the function computes.
    computes: Option<Computing<'r>>,
    task: Task<'r>,
}

impl Drop for Frame<'_> {
    fn drop(&mut self) {
        self.task.words().leave();
    }
}

/// What a step does.
enum Flow<'r> {
    Next,
    Ended(Outcome<'r>),
    /// Waits for a future that is a wait already.
    Checked(NativeFuture<'r>),
    Enter(Rc<[Step]>, Option<Computing<'r>>),
}

/// The frames of one call from outside.
struct Chain<'r> {
    script: Rc<ScriptCode>,
    task: Task<'r>,
    frames: Vec<Frame<'r>>,
}

/// What a chain needs of its script.
struct ScriptCode {
    functions: Vec<Rc<[Step]>>,
    said: Rc<RefCell<Vec<String>>>,
    ids: Ids,
}

impl<'r> Chain<'r> {
    fn enter(
        &mut self,
        steps: Rc<[Step]>,
        arg: i64,
        computes: Option<Computing<'r>>,
    ) -> Result<(), Failure<'r>> {
        if let Err(fault) = self.task.words().enter() {
            let failure = Failure::Fault(fault);
            if let Some(computing) = computes {
                computing.report(Err(&failure));
            }
            return Err(failure);
        }
        self.frames.push(Frame {
            steps,
            at: 0,
            arg,
            deferred: Vec::new(),
            ending: None,
            again: None,
            value: 0,
            given: Rc::default(),
            computes,
            task: self.task.clone(),
        });
        Ok(())
    }

    /// Runs until the outermost frame has ended or the innermost waits.
    fn run(mut self, cx: &mut NativeCx<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        loop {
            let frame = self.frames.last_mut().expect("a frame to run");
            let step = if let Some(step) = frame.again.take() {
                step
            } else if frame.ending.is_some() {
                match frame.deferred.pop() {
                    Some(step) => step,
                    None => {
                        let mut frame = self.frames.pop().expect("the frame above");
                        let ended = frame.ending.take().expect("its end");
                        if let Some(computing) = frame.computes.take() {
                            let value = ended.as_ref().map(|&v| Value::Scalar(Scalar::Int(v)));
                            match &value {
                                Ok(v) => computing.report(Ok(v)),
                                Err(f) => computing.report(Err(f)),
                            }
                        }
                        drop(frame);
                        if self.frames.is_empty() {
                            return match ended {
                                Ok(v) => {
                                    out.put_int(v).unwrap();
                                    Status::Done
                                }
                                Err(failure) => cx.fail(failure),
                            };
                        }
                        self.step_ended(ended);
                        continue;
                    }
                }
            } else if let Some(step) = frame.steps.get(frame.at) {
                frame.at += 1;
                step.clone()
            } else {
                frame.ending = Some(Ok(frame.value));
                continue;
            };
            match self.step(step, cx) {
                Flow::Next => {}
                Flow::Ended(Outcome::Done) => {}
                Flow::Ended(Outcome::Failed(failure)) => {
                    if let Failure::Signal(kind) = failure {
                        // A step that has waited has done so already.
                        self.task.signals().begin_unwinding(kind);
                    }
                    self.step_ended(Err(failure));
                }
                Flow::Ended(Outcome::Waiting(future)) => {
                    let future = self.task.wait(future);
                    return self.suspend(future, cx);
                }
                Flow::Checked(future) => return self.suspend(future, cx),
                Flow::Enter(steps, computes) => {
                    if let Err(failure) = self.enter(steps, 0, computes) {
                        self.step_ended(Err(failure));
                    }
                }
            }
        }
    }

    /// The step of the innermost frame has ended.
    fn step_ended(&mut self, result: Result<i64, Failure<'r>>) {
        let frame = self.frames.last_mut().expect("the frame of the step");
        match (result, &mut frame.ending) {
            (Ok(v), None) => frame.value = v,
            (Ok(_), Some(_)) => {}
            (Err(failure), ending @ (None | Some(Ok(_)))) => {
                frame.again = None;
                *ending = Some(Err(failure));
            }
            // The first failure goes on (§9.6(5)), but a signal comes before
            // an error or a fault (interim): a `catch` would hold it up.
            (Err(failure), Some(Err(first))) => {
                frame.again = None;
                let is_signal = |f: &Failure<'_>| matches!(f, Failure::Signal(_));
                let logged = if is_signal(&failure) && !is_signal(first) {
                    std::mem::replace(first, failure)
                } else {
                    failure
                };
                self.task.log(&logged);
            }
        }
    }

    fn suspend(mut self, future: NativeFuture<'r>, cx: &mut NativeCx<'_, 'r>) -> Status {
        cx.wait(Box::pin(async move {
            let completion = future.await;
            Completion::Finish(Box::new(move |cx, out| {
                let none = CallTypes::NONE;
                match cx.complete_with(completion, ResultShape::Void, none, &mut []) {
                    Outcome::Done => {}
                    Outcome::Failed(failure) => self.step_ended(Err(failure)),
                    Outcome::Waiting(future) => {
                        let future = self.task.wait(future);
                        return self.suspend(future, cx);
                    }
                }
                self.run(cx, out)
            }))
        }))
    }

    fn step(&mut self, step: Step, cx: &mut NativeCx<'_, 'r>) -> Flow<'r> {
        let frame = self.frames.last_mut().expect("the frame of the step");
        let say = |line: String| self.script.said.borrow_mut().push(line);
        let ids = self.script.ids;
        let done = |status: Status, cx: &mut NativeCx<'_, 'r>| {
            Flow::Ended(match status {
                Status::Done => Outcome::Done,
                Status::Failed => Outcome::Failed(cx.channel().take_failure().unwrap()),
                Status::Waiting => Outcome::Waiting(cx.channel().take_pending().unwrap()),
            })
        };
        match step {
            Say(line) => say(line.to_owned()),
            SayArg(word) => say(format!("{word} {}", frame.arg)),
            SayGiven => say(format!("{:?}", frame.given.borrow())),
            Pause => return self.nap(0),
            Sleep(time) => return self.nap(time),
            Loop(n) | HoldLoop(n) => {
                let hold = matches!(step, HoldLoop(_));
                return self.checks(n, hold);
            }
            Call(function) => {
                let steps = self.script.functions[function as usize].clone();
                return Flow::Enter(steps, None);
            }
            Read(number, function) => match self.task.read_context(number) {
                ReadContext::Here(Ok(v)) => {
                    frame.value = int(&v);
                    say(format!("context {number} is {}", frame.value));
                }
                ReadContext::Here(Err(failure)) => {
                    return Flow::Ended(Outcome::Failed(failure));
                }
                ReadContext::Compute(computing) => {
                    say(format!("computes context {number}"));
                    let steps = self.script.functions[function as usize].clone();
                    return Flow::Enter(steps, Some(computing));
                }
                ReadContext::Wait(ready) => {
                    say(format!("waits for context {number}"));
                    frame.again = Some(Read(number, function));
                    return Flow::Ended(Outcome::Waiting(Box::pin(async move {
                        ready.await;
                        Completion::Ready(Value::Void)
                    })));
                }
            },
            Parallel(functions) => {
                let branches = functions.iter().map(|&f| closure(cx, ids.block, f));
                let branches = branches.collect();
                let given = frame.given.clone();
                let mut out = Results::new(&mut [], ResultShape::Void);
                let status = parallel(cx, &mut out, branches, move |_, _, values| {
                    given.replace(values.iter().map(int).collect());
                    Status::Done
                });
                return done(status, cx);
            }
            Map(items, limit, function) => {
                let desc = &cx.descs()[ids.ints];
                let mut list = NewObj::list(cx, desc, items.len()).unwrap();
                for &n in items {
                    list.push_scalar(Scalar::Int(n)).unwrap();
                }
                let list = list.finish().unwrap();
                let function = closure(cx, ids.mapper, function);
                let given = frame.given.clone();
                let mut out = Results::new(&mut [], ResultShape::Void);
                let last = move |_: &mut NativeCx<'_, 'r>,
                                 _: &mut Results<'_, 'r>,
                                 values: Vec<Value<'r>>| {
                    given.replace(values.iter().map(int).collect());
                    Status::Done
                };
                let status = parallel_map(cx, &mut out, list, limit, function, last);
                return done(status, cx);
            }
            FailA => return Flow::Ended(Outcome::Failed(error(cx, ids.a))),
            FailB => return Flow::Ended(Outcome::Failed(error(cx, ids.b))),
            Fault => {
                let fault = ryo_rt::abi::Fault::new(FaultKind::Overflow, "too much");
                return Flow::Ended(Outcome::Failed(Failure::Fault(fault)));
            }
            FailWith(kind) => return Flow::Ended(Outcome::Failed(Failure::Signal(kind))),
            Native(f) => {
                let status = f(cx);
                return done(status, cx);
            }
            Defer(step) => frame.deferred.push(*step),
            Return(v) => frame.ending = Some(Ok(v)),
            ReturnArg(more) => frame.ending = Some(Ok(frame.arg + more)),
        }
        Flow::Next
    }

    fn nap(&self, time: u64) -> Flow<'r> {
        let nap = self.task.sleep(ms(time));
        Flow::Ended(Outcome::Waiting(Box::pin(async move {
            nap.await;
            Completion::Ready(Value::Void)
        })))
    }

    /// `n` iterations, each with a check at its start.
    fn checks(&mut self, n: u32, hold: bool) -> Flow<'r> {
        let mode = if hold {
            CheckMode::Hold
        } else {
            CheckMode::Deliver
        };
        for left in (0..n).rev() {
            let budget = &self.task.words().budget;
            let (next, slow) = budget.get().step(true);
            if !slow {
                budget.set(next);
                continue;
            }
            match self.task.slow_check(true, mode) {
                Checked::GoOn => {}
                Checked::Fail(kind) => {
                    return Flow::Ended(Outcome::Failed(Failure::Signal(kind)));
                }
                Checked::Wait(future) => {
                    let frame = self.frames.last_mut().expect("the frame of the loop");
                    frame.again = Some(if hold { HoldLoop(left) } else { Loop(left) });
                    return Flow::Checked(future);
                }
            }
        }
        Flow::Next
    }
}

pub fn error<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId) -> Failure<'r> {
    let desc = &cx.descs()[ty];
    let mut error = NewObj::fields(cx, desc).unwrap();
    error.set_scalar(0, Scalar::Int(1)).unwrap();
    Failure::Error(error.finish().unwrap())
}

// SAFETY: `call` compares the closure with the script's table, its number with
// the functions and the words with those of the two types there are, before
// anything runs. `NativeCx::complete_with` writes `out`, and only with an
// `int`; a failure or a future goes to `channel` with its status. Arguments
// are read before the call returns.
unsafe impl Backend for Script {
    unsafe fn call<'r>(
        &'r self,
        task: &Task<'r>,
        host: &mut dyn Host<'r>,
        function: Val<'_>,
        args: &[Word],
        out: &mut [Word],
        channel: &mut Channel<'r>,
    ) -> Status {
        let ty = function.desc();
        let is = |id: DescId| std::ptr::eq(ty, &task.descs()[id]);
        let ids = self.ids;
        let known = is(ids.block) || is(ids.holder) || is(ids.mapper);
        let number = function.closure_function().unwrap_or(u32::MAX) as usize;
        if number == BREAKS as usize {
            out.fill(Word::from_i64(1));
            panic!("a back end that panics");
        }
        let steps = self.functions.borrow().get(number).cloned();
        let words = usize::from(is(ids.mapper));
        let (true, Some(steps), true) = (known, steps, args.len() == words && out.len() == 1)
        else {
            let fault = ryo_rt::abi::Fault::new(FaultKind::Internal, "no such function");
            return channel.fail(Failure::Fault(fault));
        };
        let mut chain = Chain {
            script: Rc::new(ScriptCode {
                functions: self.functions.borrow().clone(),
                said: self.said.clone(),
                ids,
            }),
            task: task.clone(),
            frames: Vec::new(),
        };
        let arg = args.first().map_or(0, |w| w.as_i64());
        if let Err(failure) = chain.enter(steps, arg, None) {
            return channel.fail(failure);
        }
        let outcome = NativeCx::new(host).complete_with(
            Completion::Finish(Box::new(move |cx, out| chain.run(cx, out))),
            ResultShape::Value(Slot::scalar(ScalarKind::Int)),
            CallTypes::NONE,
            out,
        );
        let status = match outcome {
            Outcome::Done => Status::Done,
            Outcome::Failed(failure) => channel.fail(failure),
            Outcome::Waiting(future) => channel.wait(future),
        };
        if self.breaks_after.get() == Some(number as u32) {
            panic!("a back end that panics late");
        }
        status
    }
}

// ── Steps in Rust ──────────────────────────────────────────────────────────

/// Waits for the future that `make` makes.
pub fn waits<F>(make: impl for<'r> Fn(&Task<'r>) -> F + 'static) -> Step
where
    F: Future<Output = ()> + 'static,
{
    native(move |cx| {
        let future = make(cx.task().unwrap());
        cx.wait(Box::pin(async move {
            future.await;
            Completion::Ready(Value::Void)
        }))
    })
}

/// Raises `kind` for the turn.
pub fn raises(kind: SignalKind) -> Step {
    does(move |cx| cx.task().unwrap().signals().raise(kind))
}

/// Commits for so many milliseconds.
pub fn commits(time: u64) -> Step {
    native(move |cx| {
        let task = cx.task().unwrap().clone();
        match task.signals().commit() {
            Err(kind) => cx.fail(Failure::Signal(kind)),
            Ok(guard) => cx.wait(Box::pin(async move {
                task.sleep(ms(time)).await;
                drop(guard);
                Completion::Ready(Value::Void)
            })),
        }
    })
}

impl Script {
    /// Calls the function `function` from a native, which waits for `then` as
    /// well when that call has waited, before it goes on with it.
    pub fn calls_back(self: &Rc<Script>, function: u32, then: Duration) -> Step {
        let block = self.ids.block;
        native(move |cx| {
            let function = closure(cx, block, function);
            let called = cx.call_fn(CallArg::owned(&function), &[]).unwrap();
            back(cx, called, then)
        })
    }
}

impl Script {
    /// Calls the function `function` and writes an error down instead of
    /// failing with it, as `catch` does.
    pub fn catches(self: &Rc<Script>, function: u32) -> Step {
        let script = self.clone();
        native(move |cx| {
            let function = closure(cx, script.ids.block, function);
            let called = cx.call_fn(CallArg::owned(&function), &[]).unwrap();
            script.caught(cx, called)
        })
    }

    fn caught<'r>(self: &Rc<Script>, cx: &mut NativeCx<'_, 'r>, called: Called<'r>) -> Status {
        match called {
            Called::Done(_) => Status::Done,
            Called::Failed(Failure::Signal(kind)) => cx.fail(Failure::Signal(kind)),
            Called::Failed(Failure::Fault(fault)) => cx.fail(Failure::Fault(fault)),
            Called::Failed(Failure::Error(_)) => {
                self.say("caught Error(..)");
                Status::Done
            }
            Called::Waiting(call) => {
                let script = self.clone();
                cx.wait(Box::pin(async move {
                    let resumed = call.wait().await;
                    Completion::Finish(Box::new(move |cx, _| {
                        let called = cx.resume(resumed);
                        script.caught(cx, called)
                    }))
                }))
            }
        }
    }
}

fn back<'r>(cx: &mut NativeCx<'_, 'r>, called: Called<'r>, then: Duration) -> Status {
    match called {
        Called::Done(_) => Status::Done,
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => {
            let task = cx.task().unwrap().clone();
            cx.wait(Box::pin(async move {
                let resumed = call.wait().await;
                if !then.is_zero() {
                    task.sleep(then).await;
                }
                Completion::Finish(Box::new(move |cx, _| {
                    let called = cx.resume(resumed);
                    back(cx, called, then)
                }))
            }))
        }
    }
}

impl Script {
    /// Runs the function `function` in a turn inside this one, with a region
    /// of its own, and writes down how it has ended. `change` changes the turn
    /// first.
    pub fn turn_inside(
        self: &Rc<Script>,
        function: u32,
        change: impl Fn(TurnBuilder) -> TurnBuilder + 'static,
    ) -> Step {
        let script = self.clone();
        native(move |cx| {
            let function = closure(cx, script.ids.block, function);
            let turn = change(cx.task().unwrap().inner_turn(TurnKind::SocketMessage));
            let turn = turn.run([function], async |task: Task<'_>, [function]| {
                task.call(&function, vec![]).await.map(|v| int(&v))
            });
            let script = script.clone();
            cx.wait(Box::pin(async move {
                let end = turn.await;
                script.say(format!("the turn inside: {end:?}"));
                Completion::Ready(Value::Void)
            }))
        })
    }

    /// Runs the function `function` as an explicit transaction does its block:
    /// again, when it unwinds by a `Retry` that is its to handle, at most five
    /// times.
    pub fn transaction(self: &Rc<Script>, function: u32) -> Step {
        let script = self.clone();
        native(move |cx| {
            let function = closure(cx, script.ids.block, function);
            script.runs(cx, function, 1)
        })
    }

    fn runs<'r>(
        self: &Rc<Script>,
        cx: &mut NativeCx<'_, 'r>,
        function: Owned<'r>,
        run: u32,
    ) -> Status {
        let mark = cx.task().unwrap().mark();
        let called = cx.call_fn(CallArg::owned(&function), &[]).unwrap();
        self.ran(cx, function, run, mark, called)
    }

    fn ran<'r>(
        self: &Rc<Script>,
        cx: &mut NativeCx<'_, 'r>,
        function: Owned<'r>,
        run: u32,
        mark: TaskMark<'r>,
        called: Called<'r>,
    ) -> Status {
        let task = cx.task().unwrap().clone();
        let script = self.clone();
        match called {
            Called::Done(_) => Status::Done,
            Called::Failed(Failure::Signal(SignalKind::Retry))
                if run < 5 && task.signals().retry_handled() =>
            {
                task.recorder().transaction_again(run);
                let gone = mark.take_back();
                cx.wait(Box::pin(async move {
                    gone.await;
                    Completion::Finish(Box::new(move |cx, _| script.runs(cx, function, run + 1)))
                }))
            }
            Called::Failed(failure) => cx.fail(failure),
            Called::Waiting(call) => cx.wait(Box::pin(async move {
                let resumed = call.wait().await;
                Completion::Finish(Box::new(move |cx, _| {
                    let called = cx.resume(resumed);
                    script.ran(cx, function, run, mark, called)
                }))
            })),
        }
    }
}
