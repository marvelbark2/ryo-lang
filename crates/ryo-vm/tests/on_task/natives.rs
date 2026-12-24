//! The natives of the tests, and what they tell. None needs `unsafe`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use ryo_ir::lir::abi::{NativeDecl, NativeParam, ResultShape as Gives, SlotType, ValueOf as Takes};
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::TyRef;
use ryo_rt::abi::testing::TestJob;
use ryo_rt::abi::{
    Args, CallArg, Called, Completion, Effect, Failure, Native, NativeCx, NativeFn, Param,
    ResultShape, Results, SignalKind, Status, Value,
};
use ryo_rt::layout::{ScalarKind, Slot};
use ryo_vm::native::Record;

use crate::interp_cases::Kit;

/// What the program and its natives have said, in order: a service of the
/// runtime.
#[derive(Clone, Default)]
pub struct Says(pub Rc<RefCell<Vec<String>>>);

impl Says {
    fn of(cx: &NativeCx<'_, '_>) -> Says {
        cx.service::<Says>().expect("somebody who listens").clone()
    }

    pub fn say(&self, what: impl Into<String>) {
        self.0.borrow_mut().push(what.into());
    }
}

const INT: Slot = Slot::scalar(ScalarKind::Int);
const REF: Param = Param::new(Slot::REF);
const RETRY: Failure<'static> = Failure::Signal(SignalKind::Retry);

/// A native: its parameters, its result and its body.
macro_rules! native {
    (
        $(#[$doc:meta])*
        $name:ident($params:expr) -> $result:expr, |$cx:ident, $args:ident, $out:ident| $body:expr
    ) => {
        $(#[$doc])*
        struct $name;

        impl ryo_rt::abi::Native for $name {
            const SIG: ryo_rt::abi::NativeSig<'static> =
                ryo_rt::abi::NativeSig::new($params, $result);

            fn run<'r>(
                $cx: &mut ryo_rt::abi::NativeCx<'_, 'r>,
                $args: &ryo_rt::abi::Args<'_, 'r>,
                $out: &mut ryo_rt::abi::Results<'_, 'r>,
            ) -> ryo_rt::abi::Status {
                $body
            }
        }
    };
}

native! {
    Add(&[Param::new(INT), Param::new(INT)]) -> ResultShape::Value(INT), |_cx, args, out| {
        out.put_int(args.int(0) + args.int(1)).unwrap();
        Status::Done
    }
}

native! {
    Say(&[REF]) -> ResultShape::Void, |cx, args, _out| {
        Says::of(cx).say(args.val(0).unwrap().str().unwrap());
        Status::Done
    }
}

/// Sleeps for a second. Its future says so when it goes.
struct Hold;

impl Native for Hold {
    const SIG: ryo_rt::abi::NativeSig<'static> =
        ryo_rt::abi::NativeSig::new(&[REF], ResultShape::Void);

    fn run<'r>(
        cx: &mut ryo_rt::abi::NativeCx<'_, 'r>,
        args: &ryo_rt::abi::Args<'_, 'r>,
        _: &mut ryo_rt::abi::Results<'_, 'r>,
    ) -> ryo_rt::abi::Status {
        struct Goes(Says, String);
        impl Drop for Goes {
            fn drop(&mut self) {
                self.0.say(format!("gone {}", self.1));
            }
        }
        let goes = Goes(Says::of(cx), args.val(0).unwrap().str().unwrap().into());
        let nap = cx.task().unwrap().sleep(Duration::from_secs(1));
        cx.wait(Box::pin(async move {
            let _goes = goes;
            nap.await;
            Completion::Ready(Value::Void)
        }))
    }
}

pub(crate) use native;

/// What a function value has given is the result of the native. `catches`
/// turns an error into -1.
fn give<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    called: Called<'r>,
    catches: bool,
) -> Status {
    match called {
        Called::Done(v) => {
            out.put_value(v).unwrap();
            Status::Done
        }
        Called::Failed(Failure::Error(_)) if catches => {
            out.put_int(-1).unwrap();
            Status::Done
        }
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(move |cx, out| {
                let called = cx.resume(resumed);
                give(cx, out, called, catches)
            }))
        })),
    }
}

fn call<'r>(
    cx: &mut NativeCx<'_, 'r>,
    args: &Args<'_, 'r>,
    out: &mut Results<'_, 'r>,
    catches: bool,
) -> Status {
    let f = args.own(0).unwrap();
    let called = cx.call_fn(CallArg::owned(&f), &[]).unwrap();
    give(cx, out, called, catches)
}

native! {
    /// Says how many counts each of two objects has.
    Holders(&[REF, REF]) -> ResultShape::Void, |cx, args, _out| {
        let [a, b] = [0, 1].map(|i| args.val(i).unwrap().count());
        Says::of(cx).say(format!("{a} {b}"));
        Status::Done
    }
}

native! {
    /// Gives what a function value gives.
    Call(&[REF]) -> ResultShape::Value(INT), |cx, args, out| call(cx, args, out, false)
}

native! {
    /// The same, but it catches errors, and gives -1 then.
    Try(&[REF]) -> ResultShape::Value(INT), |cx, args, out| call(cx, args, out, true)
}

native! {
    /// Calls a function value without a result.
    Run(&[REF]) -> ResultShape::Void, |cx, args, out| call(cx, args, out, false)
}

native! {
    /// Fails with a signal of its own, at once.
    RetryNow(&[]) -> ResultShape::Void, |cx, _args, _out| cx.fail(RETRY)
}

native! {
    /// Its future yields the signal.
    RetryLate(&[]) -> ResultShape::Void, |cx, _args, _out| {
        let nap = cx.task().unwrap().sleep(Duration::from_millis(1));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Failed(RETRY)
        }))
    }
}

native! {
    /// It waits first, and the step after that has the signal.
    RetryLast(&[]) -> ResultShape::Void, |cx, _args, _out| {
        let nap = cx.task().unwrap().sleep(Duration::from_millis(1));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Finish(Box::new(|cx, _| cx.fail(RETRY)))
        }))
    }
}

native! {
    /// Records a job, to be sent with the commit.
    Job(&[REF]) -> ResultShape::Void, |cx, args, _out| {
        let job = TestJob(args.val(0).unwrap().str().unwrap().into());
        let effects = cx.held_effects().expect("the effects of a turn");
        match effects.record(Effect::WithCommit(Box::new(job))) {
            Ok(_) => Status::Done,
            Err(fault) => cx.fail(Failure::Fault(fault)),
        }
    }
}

native! {
    /// How deep the task is.
    Depth(&[]) -> ResultShape::Value(INT), |cx, _args, out| {
        let depth = cx.task().unwrap().words().depth.get();
        out.put_int(depth as i64).unwrap();
        Status::Done
    }
}

native! {
    Panics(&[]) -> ResultShape::Void, |_cx, _args, _out| panic!("a native of a test panics")
}

thread_local! {
    /// The lowest address that the stack had in `t_stack`.
    static LOWEST: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

/// Runs `f`, and says how many bytes of stack there were from here to the
/// deepest call of the native `stack`.
#[inline(never)]
pub fn stack_of(f: impl FnOnce()) -> usize {
    LOWEST.set(usize::MAX);
    let here = 0u8;
    f();
    (&raw const here).addr().saturating_sub(LOWEST.get())
}

native! {
    /// Notes where the stack is.
    Stack(&[]) -> ResultShape::Void, |_cx, _args, _out| {
        let here = 0u8;
        LOWEST.set(LOWEST.get().min((&raw const here).addr()));
        Status::Done
    }
}

/// Those that wait on their own are marked so.
pub static RECORDS: [Record; 14] = [
    Record::new(NativeFn::new::<Add>("t_add"), false),
    Record::new(NativeFn::new::<Say>("t_say"), false),
    Record::new(NativeFn::new::<Hold>("t_hold"), true),
    Record::new(NativeFn::new::<Call>("t_call"), false),
    Record::new(NativeFn::new::<Try>("t_try"), false),
    Record::new(NativeFn::new::<Run>("t_run"), false),
    Record::new(NativeFn::new::<RetryNow>("t_retry"), false),
    Record::new(NativeFn::new::<RetryLate>("t_retry_late"), true),
    Record::new(NativeFn::new::<RetryLast>("t_retry_last"), true),
    Record::new(NativeFn::new::<Job>("t_job"), false),
    Record::new(NativeFn::new::<Depth>("t_depth"), false),
    Record::new(NativeFn::new::<Panics>("t_panics"), false),
    Record::new(NativeFn::new::<Stack>("t_stack"), false),
    Record::new(NativeFn::new::<Holders>("t_holders"), false),
];

/// The natives of `std.turns`, marked as the library marks them.
pub fn of_turns() -> Vec<Record> {
    let all = ryo_rt::atom::natives::FUNCTIONS.iter();
    all.map(|f| Record::new(*f, f.symbol() == "std_turns_sleep"))
        .collect()
}

/// Tells a kit of these natives, each by its symbol without `t_`, and of
/// `sleep`. The kit knows `$gives_int` and `$gives_none`.
pub fn declare(kit: &mut Kit) {
    let [gives_int, gives_none] = ["$gives_int", "$gives_none"].map(|t| kit.ty_ref(t).ty);
    let int = Gives::Value(SlotType::Fixed(TyRef::of(TypeId::INT)));
    let (ints, str) = ([TypeId::INT; 2], [TypeId::STR]);
    for (symbol, params, result, waits) in [
        ("t_add", &ints[..], int, false),
        ("t_say", &str, Gives::Void, false),
        ("t_hold", &str, Gives::Void, true),
        ("t_call", &[gives_int], int, false),
        ("t_try", &[gives_int], int, false),
        ("t_run", &[gives_none], Gives::Void, false),
        ("t_retry", &[], Gives::Void, false),
        ("t_retry_late", &[], Gives::Void, true),
        ("t_retry_last", &[], Gives::Void, true),
        ("t_job", &str, Gives::Void, false),
        ("t_depth", &[], int, false),
        ("t_panics", &[], Gives::Void, false),
        ("t_stack", &[], Gives::Void, false),
        ("std_turns_sleep", &[TypeId::DURATION], Gives::Void, true),
    ] {
        let name = symbol
            .trim_start_matches("t_")
            .trim_start_matches("std_turns_");
        let params = params
            .iter()
            .map(|t| NativeParam::ordinary(Takes::fixed(*t)));
        let decl = NativeDecl {
            symbol: symbol.into(),
            params: params.collect(),
            result,
            waits,
        };
        kit.native(name, decl);
    }
    let any = NativeParam::ordinary(Takes::OPEN);
    let decl = NativeDecl {
        symbol: "t_holders".into(),
        params: [any, any].into(),
        result: Gives::Void,
        waits: false,
    };
    kit.native("holders", decl);
}
