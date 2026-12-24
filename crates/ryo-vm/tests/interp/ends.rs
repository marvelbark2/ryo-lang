//! A runtime whose plans end as the calls of natives do: their futures yield
//! a value, a failure or something to finish, and `Answers::complete` takes
//! it. The scripted runtime puts its answers one by one instead.

use std::cell::Cell;
use std::future::ready;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use ryo_ir::lir::frame::FrameSite;
use ryo_ir::lir::id::{ContextId, PlanId};
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{
    CallTypes, Completion, Failure, Fault, FaultKind, NativeCx, NativeFuture, Outcome, Owned,
    ResultShape, SignalKind, Status, Value,
};
use ryo_rt::layout::{Scalar, ScalarKind, Slot, Word};
use ryo_rt::region::{FrozenHeap, Region};
use ryo_rt::signal::{CheckMode, TaskWords};
use ryo_vm::interp::testing::{ScriptedRuntime, constants, descs};
use ryo_vm::interp::{
    Answers, Checked, ContextStep, Lets, Operands, Program, Reader, Runtime, Trace, call,
};
use ryo_vm::native::Natives;

use crate::harness::{PLENTY, fresh};
use crate::interp_cases::Kit;

/// The end of a plan, given its operand.
type End = for<'r> fn(Owned<'r>) -> Completion<'r>;

/// The scripted runtime, but for plans: each waits once, and ends so.
struct AsNatives<'r> {
    scripted: ScriptedRuntime<'r>,
    end: End,
    waits: Cell<usize>,
}

impl<'r> Runtime<'r> for AsNatives<'r> {
    fn words(&self) -> &TaskWords {
        self.scripted.words()
    }

    fn wait(&self, _: FrameSite, future: NativeFuture<'r>) -> NativeFuture<'r> {
        self.waits.set(self.waits.get() + 1);
        future
    }

    fn check(&self, at: FrameSite, suspending: bool, mode: CheckMode) -> Checked<'r> {
        self.scripted.check(at, suspending, mode)
    }

    fn unwinds(&self, signal: SignalKind) {
        self.scripted.unwinds(signal);
    }

    fn context(&self, _: &mut NativeCx<'_, 'r>, _: ContextId) -> ContextStep<'r> {
        unreachable!("there are no contexts")
    }

    fn parallel(
        &self,
        _: &mut NativeCx<'_, 'r>,
        _: Vec<Owned<'r>>,
        _: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        unreachable!("there is no `parallel`")
    }

    fn end_parallel(
        &self,
        _: &mut NativeCx<'_, 'r>,
        _: Completion<'r>,
        _: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        unreachable!("there is no `parallel`")
    }

    fn plan(
        &self,
        _: &mut NativeCx<'_, 'r>,
        _: PlanId,
        operands: Operands<'_, 'r>,
        _: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        let operand = operands.own(0).expect("an operand with a count");
        Outcome::Waiting(Box::pin(ready((self.end)(operand))))
    }

    fn end_plan(
        &self,
        cx: &mut NativeCx<'_, 'r>,
        _: PlanId,
        completion: Completion<'r>,
        out: &mut Answers<'_, 'r>,
    ) -> Outcome<'r> {
        out.complete(cx, completion)
    }

    fn reader(&self, _: &mut NativeCx<'_, 'r>, _: Owned<'r>) -> Box<dyn Reader<'r> + 'r> {
        unreachable!("there are no readers")
    }

    fn log(&self, failure: &Failure<'r>, trace: &Trace) {
        self.scripted.log(failure, trace);
    }

    fn chain_failed(&self, failure: &Failure<'r>, trace: Trace) {
        self.scripted.chain_failed(failure, trace);
    }
}

fn is_the_operand(o: Owned<'_>) -> Completion<'_> {
    Completion::Ready(Value::Obj(o))
}

fn is_null(_: Owned<'_>) -> Completion<'_> {
    Completion::Ready(Value::Null)
}

fn is_nothing(_: Owned<'_>) -> Completion<'_> {
    Completion::Ready(Value::Void)
}

fn is_seven(_: Owned<'_>) -> Completion<'_> {
    Completion::Ready(Value::Scalar(Scalar::Int(7)))
}

fn is_put_later(o: Owned<'_>) -> Completion<'_> {
    Completion::Finish(Box::new(move |_, out| {
        out.put_value(Value::Obj(o)).expect("the result");
        Status::Done
    }))
}

fn waits_again(o: Owned<'_>) -> Completion<'_> {
    Completion::Finish(Box::new(move |cx, _| {
        cx.wait(Box::pin(ready(is_put_later(o))))
    }))
}

fn fails(_: Owned<'_>) -> Completion<'_> {
    let fault = Fault::new(FaultKind::NotUnique, "as the test says");
    Completion::Failed(Failure::Fault(fault))
}

fn throws_no_error(o: Owned<'_>) -> Completion<'_> {
    Completion::Failed(Failure::Error(o))
}

/// How `it` ends if its plan, whose result is a `result`, ends so: with the
/// `int` that it makes of the result, 9 after an error, or a fault. It waits
/// `waits` times.
fn ends(result: &str, end: End, waits: usize) -> String {
    let mut kit = Kit::new("ends");
    kit.plan("ask", 4, "$strs", result, true);
    let (reg, dst, then) = match result {
        "" => ("", "", "r2 = const $0"),
        "$strs" => ("r1: own $strs", "r1 = ", "r2 = len r1\n release r1"),
        "$int" => ("r1: $int", "r1 = ", "r2 = copy r1"),
        t => panic!("{t}"),
    };
    let reg = if reg.is_empty() { "r1: $int" } else { reg };
    kit.code(&format!(
        "fn $it function @1:0 suspending ($strs move) -> ($int)
          r0: own $strs
          {reg}
          r2: $int
          r3: own failure
          h0: catch b1 r3
        b0:
          {dst}run_plan_wait $ask, (r0) @1:1 h0
          {then}
          release r0
          return (r2)
        b1:
          release r3
          release r0
          r2 = const $9
          return (r2)"
    ));
    kit.list("ab", "$strs", "$\"a\", $\"b\"");
    kit.run("this", "$ab => $0");
    let case = kit.finish();
    let image = &case.image;
    let table = descs(image, &[]);
    let heap = FrozenHeap::new(&table);
    let constants = constants(image, &table, &heap, &[]);
    let (lets, natives) = (Lets::new(0), Natives::default());
    // SAFETY: `FuncBuilder` has made the function.
    let program = unsafe { Program::new(image, &table, &constants, &lets, &natives) };
    let region = Region::new();
    let mut host = TestHost::over(&region, &table);
    let runtime = Rc::new(AsNatives {
        scripted: ScriptedRuntime::new(PLENTY),
        end,
        waits: Cell::new(0),
    });
    let list = program.constant(case.runs[0].run.args[0]);
    let list = list.expect("a value").item();
    let mut out = [Word::ZERO];
    let mut outcome = {
        let mut cx = NativeCx::new(&mut host);
        // One of the region, whose counts are seen.
        let Value::Obj(list) = fresh(&mut cx, list) else {
            panic!("a list");
        };
        let args = [list.into_word()];
        let runtime = runtime.clone();
        // SAFETY: the word is a list of texts with a count, as the parameter
        // wants it, of a region with the descriptors of the program.
        let status = unsafe { call(&mut cx, &program, runtime, case.entry, &args, &mut out) };
        cx.channel().outcome(status)
    };
    let shown = loop {
        let mut future = match outcome {
            Outcome::Done => break format!("{}", out[0].as_i64()),
            Outcome::Failed(Failure::Fault(f)) => break f.kind.name().into(),
            Outcome::Failed(f) => panic!("{f:?}"),
            Outcome::Waiting(future) => future,
        };
        let polled = future
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        let Poll::Ready(completion) = polled else {
            panic!("a future that is ready");
        };
        drop(future);
        let int = ResultShape::Value(Slot::scalar(ScalarKind::Int));
        let mut cx = NativeCx::new(&mut host);
        outcome = cx.complete_with(completion, int, CallTypes::NONE, &mut out);
    };
    assert_eq!(runtime.waits.get(), waits, "waits");
    assert_eq!(runtime.scripted.depth(), 0);
    runtime.scripted.clear();
    drop(host);
    assert_eq!(region.stats().live(), 0, "objects are left");
    shown
}

#[test]
fn a_plan_ends_as_a_native_does() {
    for (result, end, waits, shown) in [
        ("$strs", is_the_operand as End, 1, "2"),
        ("$strs", is_put_later, 1, "2"),
        ("$strs", waits_again, 2, "2"),
        ("$strs", fails, 1, "not_unique"),
        ("$int", is_seven, 1, "7"),
        ("", is_nothing, 1, "0"),
        // Something else than the plan gives.
        ("$strs", is_null, 1, "internal"),
        ("$strs", is_seven, 1, "internal"),
        ("$int", is_the_operand, 1, "internal"),
        ("", is_the_operand, 1, "internal"),
        // What fails so throws a list, which is no error for a handler either.
        ("$strs", throws_no_error, 1, "internal"),
    ] {
        assert_eq!(ends(result, end, waits), shown, "{result} {shown}");
    }
}
