//! A `Callee` answers as `NativeCx::call_fn` does, whatever it is given and
//! whoever calls it.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use ryo_rt::abi::testing::{TestCall, TestHost, TestReply};
use ryo_rt::abi::{
    Args, CallArg, CallTypes, Called, Callee, Completion, Failure, Fault, FaultKind, Moved, Native,
    NativeCx, NativeSig, NewObj, Owned, Param, PendingCall, ResultShape, Results, Resumed, Status,
    Value, WriteError,
};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, Kind, Ret, TyRef};
use ryo_rt::layout::{Decimal, Scalar, ScalarKind, Slot};
use ryo_rt::region::Region;

const INT: TyRef = TyRef::of(DescId::INT);
const STR: TyRef = TyRef::of(DescId::STR);
const BIG: TyRef = TyRef::of(DescId::DECIMAL);

/// The environments of the function types of these tests.
struct Types {
    descs: DescTable,
    /// `(int, str, decimal?, str?) -> str`.
    many: DescId,
    /// `() -> int`.
    none: DescId,
    /// Seventeen `decimal`s, which are 34 words, and no result.
    wide: DescId,
    /// `(int) -> int`.
    adds: DescId,
    /// `[int]`.
    ints: DescId,
}

fn types() -> Types {
    let mut b = DescBuilder::new();
    let mut env = |name: &str, params: &[TyRef], result| {
        let params = params.into();
        let function = b.add(name, Kind::Function { params, result });
        let captures = [].into();
        b.add("an environment", Kind::Closure { function, captures })
    };
    let big = TyRef::nullable(DescId::DECIMAL);
    let text = TyRef::nullable(DescId::STR);
    let many = env("many", &[INT, STR, big, text], Ret::Value(STR));
    let none = env("none", &[], Ret::Value(INT));
    let wide = env("wide", &[BIG; 17], Ret::Void);
    let adds = env("adds", &[INT], Ret::Value(INT));
    let ints = b.add("[int]", Kind::List { elem: INT });
    Types {
        descs: b.build().expect("a table"),
        many,
        none,
        wide,
        adds,
        ints,
    }
}

fn function<'r>(cx: &mut NativeCx<'_, 'r>, env: DescId) -> Owned<'r> {
    let desc = &cx.descs()[env];
    let new = NewObj::closure(cx, desc, 7).expect("an environment");
    new.finish().expect("it captures nothing")
}

fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
    let desc = &cx.descs()[DescId::STR];
    NewObj::byte_string(cx, desc, s.as_bytes()).expect("a text")
}

fn decimal(n: i64) -> Scalar {
    Scalar::Decimal(n.to_string().parse::<Decimal>().expect("a number"))
}

fn show(called: Result<Called<'_>, WriteError>) -> String {
    match called {
        Ok(Called::Done(Value::Obj(o))) => format!("the text {}", o.val().str().unwrap()),
        other => format!("{other:?}"),
    }
}

/// The calls that a host has been asked for: the bits of each word.
type Calls = Rc<RefCell<Vec<Vec<u64>>>>;

/// Notes each call, and answers it by the next one of `replies`.
fn noting<'r>(calls: &Calls, mut reply: impl FnMut() -> TestReply<'r> + 'r) -> TestCall<'r> {
    let calls = calls.clone();
    Box::new(move |f, words| {
        assert_eq!(f.closure_function(), Some(7));
        let words = words.iter().map(|w| w.bits()).collect();
        calls.borrow_mut().push(words);
        reply()
    })
}

/// Both ways to call `f` give the same, and ask the same of the host.
fn both<'r>(
    cx: &mut NativeCx<'_, 'r>,
    calls: &Calls,
    f: &Owned<'r>,
    args: &[CallArg<'_, 'r>],
) -> String {
    let plain = show(cx.call_fn(CallArg::owned(f), args));
    let asked = calls.take();
    let callee = Callee::new(cx, f.clone()).expect("a function value");
    // The second call by one handle is as the first.
    for _ in 0..2 {
        assert_eq!(show(callee.call(cx, args)), plain);
        assert_eq!(calls.take(), asked);
    }
    plain
}

#[test]
fn arguments_that_fit_or_not() {
    let t = types();
    let region = Region::new();
    let calls = Calls::default();
    {
        let reply = || TestReply::Failed(Failure::Fault(Fault::new(FaultKind::Index, "called")));
        let mut host = TestHost::over(&region, &t.descs).with_call(noting(&calls, reply));
        let mut cx = NativeCx::new(&mut host);
        let f = function(&mut cx, t.many);
        let s = text(&mut cx, "s");
        let (s, other) = (CallArg::owned(&s), CallArg::owned(&f));
        let (one, big) = (CallArg::scalar(Scalar::Int(1)), CallArg::scalar(decimal(2)));
        let null = CallArg::null();
        for (args, fits) in [
            (&[one, s, big, s][..], true),
            (&[one, s, null, null], true),
            (&[one, s, null, s], true),
            // Null, a scalar of another kind, an object, for each kind of slot.
            (&[null, s, null, null], false),
            (&[big, s, null, null], false),
            (&[s, s, null, null], false),
            (&[one, null, null, null], false),
            (&[one, one, null, null], false),
            (&[one, s, one, null], false),
            (&[one, s, s, null], false),
            (&[one, s, null, one], false),
            // An object of another type.
            (&[one, other, null, null], false),
            (&[one, s, null, other], false),
            // Another number.
            (&[], false),
            (&[one, s, null], false),
            (&[one, s, null, null, null], false),
        ] {
            let answer = both(&mut cx, &calls, &f, args);
            assert_eq!(answer.contains("called"), fits, "{args:?}: {answer}");
        }
    }
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn each_way_that_a_call_ends() {
    let t = types();
    let region = Region::new();
    let calls = Calls::default();
    {
        let mut next = 0;
        let reply = move || {
            // Each question is asked three times.
            next += 1;
            match (next - 1) / 3 {
                0 => TestReply::Done(Value::Scalar(Scalar::Int(-5))),
                1 => TestReply::Done(Value::Void),
                2 => TestReply::Failed(Failure::Fault(Fault::new(FaultKind::Overflow, "far"))),
                n => panic!("question {n}"),
            }
        };
        let mut host = TestHost::over(&region, &t.descs).with_call(noting(&calls, reply));
        let mut cx = NativeCx::new(&mut host);
        let none = function(&mut cx, t.none);
        assert!(both(&mut cx, &calls, &none, &[]).contains("-5"));
        // More words than lie on the stack.
        let wide = function(&mut cx, t.wide);
        let args: Vec<_> = (0..17).map(|n| CallArg::scalar(decimal(n))).collect();
        assert!(both(&mut cx, &calls, &wide, &args).contains("Void"));
        let answer = both(&mut cx, &calls, &none, &[]);
        assert!(answer.contains("far"), "{answer}");
    }
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn what_is_no_function_value_of_the_table() {
    let (t, other) = (types(), types());
    let region = Region::new();
    let calls = Calls::default();
    {
        let reply = || TestReply::Done(Value::Scalar(Scalar::Int(0)));
        let mut far = TestHost::over(&region, &other.descs).with_call(noting(&calls, reply));
        let mut far = NativeCx::new(&mut far);
        let foreign = function(&mut far, other.none);
        let theirs = Callee::new(&far, foreign.clone()).expect("a function value of theirs");

        let mut host = TestHost::over(&region, &t.descs).with_call(noting(&calls, reply));
        let mut cx = NativeCx::new(&mut host);
        for f in [text(&mut cx, "a text"), foreign] {
            let plain = cx.call_fn(CallArg::owned(&f), &[]).map(|_| ());
            assert_eq!(plain, Err(WriteError::WrongType));
            assert_eq!(Callee::new(&cx, f).map(|_| ()), plain);
        }
        let called = theirs.call(&mut cx, &[]).map(|_| ());
        assert_eq!(called, Err(WriteError::WrongType));
        assert!(calls.borrow().is_empty());
        assert_eq!(show(theirs.call(&mut far, &[])), "Ok(Done(Scalar(Int(0))))");
    }
    assert_eq!(region.stats().live(), 0);
}

/// A handle has a count of its function value, and says what it is.
#[test]
fn a_handle_holds_its_function_value() {
    let t = types();
    let region = Region::new();
    let mut host = TestHost::over(&region, &t.descs);
    let mut cx = NativeCx::new(&mut host);
    let f = function(&mut cx, t.many);
    let callee = Callee::new(&cx, f).expect("a function value");
    assert_eq!(region.stats().live(), 1);
    assert_eq!(callee.function().val().closure_function(), Some(7));
    assert_eq!(callee.arity(), 4);
    assert!(format!("{callee:?}").contains("arity: 4"));
    drop(callee);
    assert_eq!(region.stats().live(), 0);
}

// ---- natives that have a handle ----

/// `fn sums<T>(f: (int) -> int, n: int) -> int`: calls `f` with 0, 1 and so
/// on, `n` times, and gives the sum. The handle goes along through each wait.
struct Sums;

/// `fn each(var xs: [int], f: (int) -> int, n: int)`: the same calls, by a
/// native that updates a receiver.
struct Each;

impl Native for Sums {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[
            Param::new(Slot::REF),
            Param::new(Slot::scalar(ScalarKind::Int)),
        ],
        ResultShape::Value(Slot::scalar(ScalarKind::Int)),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        assert_eq!(cx.type_args().len(), 1);
        let f = Callee::new(cx, args.own(0).unwrap()).unwrap();
        go_on(cx, out, f, 0..args.int(1), 0)
    }
}

fn go_on<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    f: Callee<'r>,
    mut left: std::ops::Range<i64>,
    mut sum: i64,
) -> Status {
    while let Some(n) = left.next() {
        match f.call(cx, &[CallArg::scalar(Scalar::Int(n))]).unwrap() {
            Called::Done(v) => sum += int(&v),
            Called::Failed(failure) => return cx.fail(failure),
            Called::Waiting(call) => {
                return cx.wait(Box::pin(async move {
                    let resumed = call.wait().await;
                    Completion::Finish(Box::new(move |cx, out| {
                        // The types of this native are there again.
                        assert_eq!(cx.type_args().len(), 1);
                        match cx.resume(resumed) {
                            Called::Done(v) => go_on(cx, out, f, left, sum + int(&v)),
                            Called::Failed(failure) => cx.fail(failure),
                            Called::Waiting(_) => unreachable!("each call waits once"),
                        }
                    }))
                }));
            }
        }
    }
    out.put_int(sum).unwrap();
    Status::Done
}

impl Native for Each {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[
            Param::receiver(),
            Param::new(Slot::REF),
            Param::new(Slot::scalar(ScalarKind::Int)),
        ],
        ResultShape::Receiver,
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let list = args.take(0).unwrap();
        let f = Callee::new(cx, args.own(1).unwrap()).unwrap();
        for n in 0..args.int(2) {
            match f.call(cx, &[CallArg::scalar(Scalar::Int(n))]).unwrap() {
                Called::Done(v) => assert_eq!(int(&v), 3),
                Called::Failed(failure) => return cx.fail(failure),
                Called::Waiting(_) => unreachable!("not asked to"),
            }
        }
        out.put_updated(list, Value::Void).unwrap();
        Status::Done
    }
}

fn int(v: &Value<'_>) -> i64 {
    match v {
        Value::Scalar(Scalar::Int(n)) => *n,
        other => panic!("{other:?} is no `int`"),
    }
}

fn wait<'r>(call: PendingCall<'r>) -> Resumed<'r> {
    let mut future = Box::pin(call.wait());
    let mut cx = Context::from_waker(Waker::noop());
    match future.as_mut().poll(&mut cx) {
        Poll::Ready(resumed) => resumed,
        Poll::Pending => panic!("nothing here is waited for"),
    }
}

/// The function sees no type argument of the native that calls it, at once or
/// in its own last step after a wait. The handle is all that still holds it when
/// the native goes on.
#[test]
fn called_by_a_generic_native() {
    let t = types();
    let region = Region::new();
    let calls = Calls::default();
    {
        let mut n = 0;
        let reply = move || {
            n += 1;
            let v = n * 10;
            if n % 2 == 1 {
                return TestReply::Done(Value::Scalar(Scalar::Int(v)));
            }
            TestReply::Waiting(Box::pin(async move {
                Completion::Finish(Box::new(move |cx, out| {
                    assert!(cx.type_args().is_empty(), "{:?}", cx.type_args());
                    out.put_int(v).unwrap();
                    Status::Done
                }))
            }))
        };
        let mut host = TestHost::over(&region, &t.descs).with_call(noting(&calls, reply));
        let mut cx = NativeCx::new(&mut host);
        let f = function(&mut cx, t.adds);
        let types = [Ret::Value(STR)];
        let args = [CallArg::owned(&f), CallArg::scalar(Scalar::Int(5))];
        let mut called = cx
            .call_native_with::<Sums>(&args, CallTypes::new(&types))
            .unwrap();
        // The native has a count of its own by now: the caller's can go.
        assert!(matches!(called, Called::Waiting(_)));
        drop(f);
        let mut waits = 0;
        let sum = loop {
            match called {
                Called::Done(v) => break int(&v),
                Called::Failed(failure) => panic!("{failure:?}"),
                Called::Waiting(call) => {
                    waits += 1;
                    let resumed = wait(call);
                    called = cx.resume(resumed);
                }
            }
        };
        assert_eq!((sum, waits), (10 + 20 + 30 + 40 + 50, 2));
        let asked: Vec<_> = calls.take().concat();
        assert_eq!(asked, [0, 1, 2, 3, 4]);
    }
    assert_eq!(region.stats().live(), 0);
}

/// A native that updates its receiver calls the function too, and an argument
/// can be a count that is to be moved, as long as nobody has taken it.
#[test]
fn called_by_an_updating_native() {
    let t = types();
    let region = Region::new();
    let calls = Calls::default();
    {
        let reply = || TestReply::Done(Value::Scalar(Scalar::Int(3)));
        let mut host = TestHost::over(&region, &t.descs).with_call(noting(&calls, reply));
        let mut cx = NativeCx::new(&mut host);
        let f = function(&mut cx, t.adds);
        let list = NewObj::list(&mut cx, &t.descs[t.ints], 0).unwrap();
        let list = Moved::new(list.finish().unwrap());
        let args = [
            CallArg::moved(&list),
            CallArg::owned(&f),
            CallArg::scalar(Scalar::Int(2)),
        ];
        let called = cx.call_native::<Each>(&args, Some(t.ints)).unwrap();
        assert!(matches!(called, Called::Done(Value::Obj(_))), "{called:?}");
        assert_eq!(calls.take(), [[0], [1]]);

        assert!(list.is_taken());
        let many = function(&mut cx, t.many);
        let (one, null) = (CallArg::scalar(Scalar::Int(1)), CallArg::null());
        let kept = Moved::new(text(&mut cx, "kept"));
        for (cell, asked) in [(&kept, 1), (&list, 0)] {
            let args = [one, CallArg::moved(cell), null, null];
            let plain = show(cx.call_fn(CallArg::owned(&many), &args));
            assert_eq!(calls.take().len(), asked, "{plain}");
            let callee = Callee::new(&cx, many.clone()).unwrap();
            assert_eq!(show(callee.call(&mut cx, &args)), plain);
            assert_eq!(calls.take().len(), asked);
        }
        assert!(!kept.is_taken());
    }
    assert_eq!(region.stats().live(), 0);
}
