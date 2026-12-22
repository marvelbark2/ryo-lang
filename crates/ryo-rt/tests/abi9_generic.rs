//! Natives of generic functions, written and called without `unsafe`: one
//! entry for every type it is used with (§5.8), the types travelling with
//! the call.

#![forbid(unsafe_code)]

use core::future::{Future, poll_fn};
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use std::panic::{AssertUnwindSafe, catch_unwind};

use ryo_rt::abi::testing::{TestHost, TestReply};
use ryo_rt::abi::{
    Args, CallArg, CallTypes, Called, Completion, Failure, FaultKind, Moved, Native, NativeCx,
    NativeSig, NewObj, Owned, Param, ResultShape, Results, SigError, Status, TypeArg, Value,
    ValueOf, WriteError,
};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, Kind, Ret, TyRef};
use ryo_rt::layout::{Decimal, Repr, Scalar, ScalarKind, Slot};
use ryo_rt::region::{Region, RegionHost};

const T: TypeArg = TypeArg::new(0);
const U: TypeArg = TypeArg::new(1);

/// `fn identity<T>(x: T) -> T`.
struct Identity;

impl Native for Identity {
    const SIG: NativeSig<'static> = NativeSig::new(&[Param::of(T)], ResultShape::Arg(T));

    fn run<'r>(_: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        out.put_value(args.value(0)).unwrap();
        Status::Done
    }
}

/// `fn consume<T>(x: T, n: int) -> T`, with `x` moved. The offset of `n`
/// depends on `T`.
struct Consume;

impl Native for Consume {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[
            Param::moved_of(T),
            Param::new(Slot::scalar(ScalarKind::Int)),
        ],
        ResultShape::Arg(T),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        match args.int(1) {
            7 => {
                out.put_value(args.value(0)).unwrap();
                Status::Done
            }
            // The count of `x` is not taken: it is given back.
            _ => cx.fault(FaultKind::Index, "not seven"),
        }
    }
}

/// `fn with<T, U>(x: T, block: (T) -> U) -> U`.
struct With;

impl Native for With {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[Param::of(T), Param::block()], ResultShape::Arg(U));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        match cx.call_fn(args.pass(1), &[args.pass(0)]).unwrap() {
            Called::Done(v) => {
                out.put_value(v).unwrap();
                Status::Done
            }
            Called::Failed(f) => cx.fail(f),
            Called::Waiting(call) => cx.wait(Box::pin(async move {
                let resumed = call.wait().await;
                Completion::Finish(Box::new(move |cx, out| match cx.resume(resumed) {
                    Called::Done(v) => {
                        out.put_value(v).unwrap();
                        Status::Done
                    }
                    Called::Failed(f) => cx.fail(f),
                    Called::Waiting(_) => cx.fault(FaultKind::Internal, "waited twice"),
                }))
            })),
        }
    }
}

/// `fn or_null<T>(x: T, keep: bool) -> T?`.
struct OrNull;

impl Native for OrNull {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::of(T), Param::new(Slot::scalar(ScalarKind::Bool))],
        ResultShape::Arg(TypeArg::nullable(0)),
    );

    fn run<'r>(_: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        let v = if args.bool(1) {
            args.value(0)
        } else {
            Value::Null
        };
        out.put_value(v).unwrap();
        Status::Done
    }
}

/// `fn later<T>(x: T) -> T`: waits, then checks that the last step runs with
/// the type arguments of the call.
struct Later;

impl Native for Later {
    const SIG: NativeSig<'static> = NativeSig::new(&[Param::of(T)], ResultShape::Arg(T));

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        let v = args.value(0);
        let types = cx.type_args().to_vec();
        cx.wait(Box::pin(async move {
            pause().await;
            Completion::Finish(Box::new(move |cx, out| {
                assert_eq!(cx.type_args(), types);
                out.put_value(v).unwrap();
                Status::Done
            }))
        }))
    }
}

/// `fn count<T>() -> int`: the number of type arguments it sees, and calls
/// itself by the plain form, which passes none.
struct Count;

impl Native for Count {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[], ResultShape::Value(Slot::scalar(ScalarKind::Int)));

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        let mine = cx.type_args().to_vec();
        if !mine.is_empty() {
            for native in [
                NativeCx::call_native::<Count>,
                NativeCx::call_native::<Broken>,
            ] {
                match native(cx, &[], None).unwrap() {
                    Called::Done(Value::Scalar(Scalar::Int(0))) | Called::Failed(_) => {}
                    other => panic!("{other:?}"),
                }
                assert_eq!(cx.type_args(), mine, "put back after the inner call");
            }
        }
        out.put_int(mine.len() as i64).unwrap();
        Status::Done
    }
}

/// `fn broken() -> int`, which panics.
struct Broken;

impl Native for Broken {
    const SIG: NativeSig<'static> = Count::SIG;

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        panic!("{} type arguments", cx.type_args().len())
    }
}

/// Waits once.
async fn pause() {
    let mut waited = false;
    poll_fn(|task| {
        if waited {
            return Poll::Ready(());
        }
        waited = true;
        task.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

struct Types {
    descs: DescTable,
    /// `(T) -> U` for each argument type of the tests, with its closure.
    functions: Vec<(TyRef, Ret, DescId)>,
    nothing: DescId,
}

fn types() -> Types {
    let mut b = DescBuilder::new();
    let int = TyRef::of(DescId::INT);
    let nothing = b.add_placeholder("nothing");
    let mut functions = Vec::new();
    for x in tested() {
        for u in [Ret::Void, Ret::Value(int), Ret::Value(x)] {
            let f = b.add(
                "f",
                Kind::Function {
                    params: [x].into(),
                    result: u,
                },
            );
            let env = b.add(
                "env of f",
                Kind::Closure {
                    function: f,
                    captures: [].into(),
                },
            );
            functions.push((x, u, env));
        }
    }
    Types {
        descs: b.build().unwrap(),
        functions,
        nothing,
    }
}

/// The types whose slots differ in words, in presence, and in kind.
fn tested() -> [TyRef; 6] {
    [
        TyRef::of(DescId::INT),
        TyRef::of(DescId::DECIMAL),
        TyRef::nullable(DescId::INT),
        TyRef::nullable(DescId::DECIMAL),
        TyRef::of(DescId::STR),
        TyRef::nullable(DescId::STR),
    ]
}

fn decimal() -> Decimal {
    "-12345678901234567890.0625".parse().unwrap()
}

/// The values of `ty` the tests pass, `null` where it is nullable.
fn values<'r>(cx: &mut NativeCx<'_, 'r>, ty: TyRef) -> Vec<Value<'r>> {
    let mut found = match ty.desc {
        DescId::INT => vec![Value::Scalar(Scalar::Int(-41))],
        DescId::DECIMAL => vec![Value::Scalar(Scalar::Decimal(decimal()))],
        _ => vec![Value::Obj(text(cx, "a text"))],
    };
    if ty.nullable {
        found.push(Value::Null);
    }
    found
}

fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
    let descs = cx.descs();
    NewObj::byte_string(cx, &descs[DescId::STR], s.as_bytes()).unwrap()
}

/// Whether two values are one value: the same object for a reference.
fn same(a: &Value<'_>, b: &Value<'_>) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) | (Value::Void, Value::Void) => true,
        (Value::Scalar(a), Value::Scalar(b)) => a == b,
        (Value::Obj(a), Value::Obj(b)) => a.val().ptr_eq(b.val()),
        _ => false,
    }
}

fn done(called: Result<Called<'_>, WriteError>) -> Value<'_> {
    match called.unwrap() {
        Called::Done(v) => v,
        other => panic!("not done: {other:?}"),
    }
}

/// The message of the fault `internal` that a call ended with.
fn internal(called: Result<Called<'_>, WriteError>) -> String {
    match called.unwrap() {
        Called::Failed(Failure::Fault(f)) if f.kind == FaultKind::Internal => f.message.into(),
        other => panic!("not the fault `internal`: {other:?}"),
    }
}

/// Runs `test` on a fresh region, and checks that nothing is left in it.
fn in_region(descs: &DescTable, test: impl for<'r> FnOnce(&mut TestHost<'r>)) {
    let region = Region::new();
    test(&mut TestHost::over(&region, descs));
    assert_eq!(region.stats().live(), 0, "every count was given back");
}

#[test]
fn a_value_of_a_type_argument_passes_through_at_every_width() {
    let t = types();
    in_region(&t.descs, |host| {
        let mut cx = NativeCx::new(host);
        for ty in tested() {
            let args = [Ret::Value(ty)];
            for v in values(&mut cx, ty) {
                let back = done(
                    cx.call_native_with::<Identity>(&[CallArg::value(&v)], CallTypes::new(&args)),
                );
                assert!(same(&v, &back), "{ty:?}: {back:?}");
            }
        }
    });
}

#[test]
fn a_block_yields_void_an_int_or_the_argument_itself() {
    let t = types();
    for &(x, u, env) in &t.functions {
        let region = Region::new();
        {
            let echo = matches!(u, Ret::Value(r) if r == x);
            let mut host =
                TestHost::over(&region, &t.descs).with_call(Box::new(move |_, words| {
                    TestReply::Done(match u {
                        Ret::Value(TyRef {
                            desc: DescId::INT, ..
                        }) => Value::Scalar(Scalar::Int(words.len() as i64)),
                        Ret::Value(TyRef { nullable: true, .. }) => Value::Null,
                        Ret::Value(TyRef {
                            desc: DescId::DECIMAL,
                            ..
                        }) => Value::Scalar(Scalar::Decimal(decimal())),
                        Ret::Value(_) => {
                            return TestReply::Failed(Failure::Fault(ryo_rt::abi::Fault::new(
                                FaultKind::Index,
                                "no text here",
                            )));
                        }
                        _ => Value::Void,
                    })
                }));
            let mut cx = NativeCx::new(&mut host);
            let f = NewObj::closure(&mut cx, &t.descs[env], 0)
                .unwrap()
                .finish()
                .unwrap();
            for v in values(&mut cx, x) {
                let args = [Ret::Value(x), u];
                let called = cx
                    .call_native_with::<With>(
                        &[CallArg::value(&v), CallArg::owned(&f)],
                        CallTypes::new(&args),
                    )
                    .unwrap();
                let words = t.descs[x.desc].slot(x.nullable).words() as i64;
                match (u, called) {
                    (Ret::Void, Called::Done(Value::Void)) => {}
                    (Ret::Value(r), Called::Done(Value::Scalar(Scalar::Int(n))))
                        if r.desc == DescId::INT =>
                    {
                        assert_eq!(n, words, "the block gets the slot of {x:?}")
                    }
                    (Ret::Value(_), Called::Done(Value::Null | Value::Scalar(_))) if echo => {}
                    (Ret::Value(_), Called::Failed(Failure::Fault(f)))
                        if x == TyRef::of(DescId::STR) =>
                    {
                        assert_eq!(f.kind, FaultKind::Index)
                    }
                    (u, called) => panic!("{x:?} -> {u:?}: {called:?}"),
                }
            }
        }
        assert_eq!(region.stats().live(), 0);
    }
}

#[test]
fn the_nullable_form_of_a_type_argument_adds_null() {
    let t = types();
    in_region(&t.descs, |host| {
        let mut cx = NativeCx::new(host);
        for ty in tested() {
            let args = [Ret::Value(ty)];
            for v in values(&mut cx, ty) {
                for keep in [true, false] {
                    let back = done(cx.call_native_with::<OrNull>(
                        &[CallArg::value(&v), CallArg::scalar(Scalar::Bool(keep))],
                        CallTypes::new(&args),
                    ));
                    let want = if keep { &v } else { &Value::Null };
                    assert!(same(want, &back), "{ty:?}: {back:?}");
                }
            }
        }
        // Where the type is nullable already, its nullable form is the type
        // (§5.2(2)); `void` and `never` have none.
        let sig = OrNull::SIG;
        let plain = |ty| sig.resolve(&[Ret::Value(ty)], &t.descs).unwrap().result();
        assert_eq!(
            plain(TyRef::nullable(DescId::INT)),
            plain(TyRef::of(DescId::INT))
        );
        for r in [Ret::Void, Ret::Never] {
            assert!(matches!(
                sig.resolve(&[r], &t.descs),
                Err(SigError::NoNullable { index: 0 })
            ));
        }
    });
}

#[test]
fn void_and_never_take_no_word() {
    let t = types();
    let params = [Param::of(T), Param::of(U), Param::block()];
    let sig = NativeSig::new(&params, ResultShape::Arg(T));
    let decimal = Ret::Value(TyRef::nullable(DescId::DECIMAL));
    for (args, words, offsets, result) in [
        ([Ret::Void, decimal], 4, [0, 0, 3], ResultShape::Void),
        ([Ret::Never, Ret::Void], 1, [0, 0, 0], ResultShape::Never),
        (
            [decimal, Ret::Void],
            4,
            [0, 3, 3],
            ResultShape::Value(Slot::new(Repr::Scalar(ScalarKind::Decimal), true)),
        ),
    ] {
        let r = sig.resolve(&args, &t.descs).unwrap();
        assert_eq!(r.sig().arg_words(), words);
        assert_eq!([0, 1, 2].map(|i| r.sig().arg_offset(i)), offsets);
        assert_eq!(r.result(), result);
    }

    in_region(&t.descs, |host| {
        let mut cx = NativeCx::new(host);
        let args = [Ret::Void];
        for nothing in [CallArg::null(), CallArg::value(&Value::Void)] {
            let back = done(cx.call_native_with::<Identity>(&[nothing], CallTypes::new(&args)));
            assert!(same(&back, &Value::Void));
        }
        // A value where there is none to pass.
        let seven = CallArg::scalar(Scalar::Int(7));
        assert!(matches!(
            cx.call_native_with::<Identity>(&[seven], CallTypes::new(&args)),
            Err(WriteError::NoValue)
        ));
        // A `never` result: the native returned although it must not.
        let args = [Ret::Never];
        internal(cx.call_native_with::<Identity>(&[CallArg::null()], CallTypes::new(&args)));
    });
}

#[test]
fn a_call_that_lacks_its_types_is_refused_and_takes_no_count() {
    let t = types();
    in_region(&t.descs, |host| {
        let mut cx = NativeCx::new(host);
        let s = Moved::new(text(&mut cx, "kept"));
        let seven = CallArg::scalar(Scalar::Int(7));
        let int = [Ret::Value(TyRef::of(DescId::INT))];
        let strs = [Ret::Value(TyRef::of(DescId::STR))];

        // By the form that passes none, and by the one that does.
        let m = internal(cx.call_native::<Consume>(&[CallArg::moved(&s), seven], None));
        assert!(m.contains("type argument 0"), "{m}");
        internal(cx.call_native_with::<Consume>(&[CallArg::moved(&s), seven], CallTypes::NONE));
        // A second one that is missing.
        internal(cx.call_native_with::<With>(&[CallArg::moved(&s), seven], CallTypes::new(&int)));
        // A result type that is not the type argument's.
        internal(cx.call_native_with::<Consume>(
            &[CallArg::moved(&s), seven],
            CallTypes::new(&strs).with_result(DescId::BYTES),
        ));
        // An argument that is no value of the type argument.
        assert!(matches!(
            cx.call_native_with::<Consume>(&[CallArg::moved(&s), seven], CallTypes::new(&int)),
            Err(WriteError::WrongKind)
        ));
        assert!(!s.is_taken(), "no refused call took the count");

        // With its types stated twice and alike, it runs.
        let back = done(cx.call_native_with::<Consume>(
            &[CallArg::moved(&s), seven],
            CallTypes::new(&strs).with_result(DescId::STR),
        ));
        assert!(s.is_taken());
        assert!(matches!(back, Value::Obj(o) if o.val().str() == Some("kept")));
    });
}

/// The panic of a future goes to whoever polls it, as the notes of
/// `PendingCall::wait` say, with every count given back on the way.
#[test]
fn a_panic_while_a_block_waits_reaches_the_poller_and_costs_no_count() {
    let t = types();
    let region = Region::new();
    let (x, u, env) = t.functions[t.functions.len() - 1];
    {
        let (on, descs) = (&region, &t.descs);
        let mut host = TestHost::over(on, descs).with_call(Box::new(move |_, _| {
            let held = text(&mut RegionHost::new(on, descs).cx(), "held");
            TestReply::Waiting(Box::pin(async move {
                pause().await;
                if held.val().count() == 1 {
                    panic!("while it waits");
                }
                Completion::Ready(Value::Null)
            }))
        }));
        let mut cx = NativeCx::new(&mut host);
        let f = NewObj::closure(&mut cx, &t.descs[env], 0).unwrap();
        let f = f.finish().unwrap();
        let v = Value::Obj(text(&mut cx, "an argument"));
        let args = [Ret::Value(x), u];
        let called = cx.call_native_with::<With>(
            &[CallArg::value(&v), CallArg::owned(&f)],
            CallTypes::new(&args),
        );
        let Ok(Called::Waiting(call)) = called else {
            panic!("it waits")
        };
        let polled = catch_unwind(AssertUnwindSafe(|| block_on(call.wait())));
        assert!(polled.is_err());
        assert_eq!(region.stats().live(), 2, "the function and the argument");
        assert!(cx.channel().is_empty());
    }
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_moved_type_argument_not_taken_is_given_back() {
    let t = types();
    in_region(&t.descs, |host| {
        let mut cx = NativeCx::new(host);
        for ty in tested() {
            let args = [Ret::Value(ty)];
            for v in values(&mut cx, ty) {
                for n in [7, 8] {
                    let called = cx
                        .call_native_with::<Consume>(
                            &[CallArg::value(&v), CallArg::scalar(Scalar::Int(n))],
                            CallTypes::new(&args),
                        )
                        .unwrap();
                    match called {
                        Called::Done(back) if n == 7 => assert!(same(&v, &back)),
                        Called::Failed(Failure::Fault(f)) if n == 8 => {
                            assert_eq!(f.kind, FaultKind::Index)
                        }
                        other => panic!("{other:?}"),
                    }
                    if let Value::Obj(o) = &v {
                        assert_eq!(o.val().count(), 1, "back to the test's own");
                    }
                }
            }
        }
    });
}

#[test]
fn a_call_that_waited_goes_on_with_its_type_arguments() {
    let t = types();
    in_region(&t.descs, |host| {
        let mut cx = NativeCx::new(host);
        for ty in tested() {
            // The caller's own list may be gone while the call waits.
            let args = vec![Ret::Value(ty), Ret::Void];
            for v in values(&mut cx, ty) {
                let args = args.clone();
                let Called::Waiting(call) = cx
                    .call_native_with::<Later>(&[CallArg::value(&v)], CallTypes::new(&args))
                    .unwrap()
                else {
                    panic!("it waits")
                };
                drop(args);
                let resumed = block_on(call.wait());
                let back = done(Ok(cx.resume(resumed)));
                assert!(same(&v, &back), "{ty:?}: {back:?}");
                assert!(cx.type_args().is_empty());
            }
            // One that is never awaited gives its value back.
            for v in values(&mut cx, ty) {
                drop(cx.call_native_with::<Later>(&[CallArg::value(&v)], CallTypes::new(&args)));
            }
        }
    });
}

#[test]
fn a_block_that_waits_ends_the_generic_call_by_its_types() {
    let t = types();
    let int = Ret::Value(TyRef::of(DescId::INT));
    let &(x, u, env) = t.functions.iter().find(|(_, u, _)| *u == int).unwrap();
    let region = Region::new();
    {
        let mut host = TestHost::over(&region, &t.descs).with_call(Box::new(|_, _| {
            TestReply::Waiting(Box::pin(async {
                pause().await;
                Completion::Ready(Value::Scalar(Scalar::Int(5)))
            }))
        }));
        let mut cx = NativeCx::new(&mut host);
        let f = NewObj::closure(&mut cx, &t.descs[env], 0)
            .unwrap()
            .finish()
            .unwrap();
        let v = values(&mut cx, x).remove(0);
        let args = [Ret::Value(x), u];
        let Called::Waiting(call) = cx
            .call_native_with::<With>(
                &[CallArg::value(&v), CallArg::owned(&f)],
                CallTypes::new(&args),
            )
            .unwrap()
        else {
            panic!("it waits")
        };
        let resumed = block_on(call.wait());
        assert!(matches!(
            cx.resume(resumed),
            Called::Done(Value::Scalar(Scalar::Int(5)))
        ));
    }
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn a_call_without_types_does_not_see_those_around_it() {
    let t = types();
    in_region(&t.descs, |host| {
        let mut cx = NativeCx::new(host);
        let args = [Ret::Void, Ret::Value(TyRef::of(DescId::STR)), Ret::Never];
        assert!(matches!(
            done(cx.call_native_with::<Count>(&[], CallTypes::new(&args))),
            Value::Scalar(Scalar::Int(3))
        ));
        assert!(matches!(
            done(cx.call_native::<Count>(&[], None)),
            Value::Scalar(Scalar::Int(0))
        ));
    });
}

/// `fn first_or<T>(x: T? = null) -> T?`: a call can leave out every argument
/// that would say what `T` is.
struct FirstOr;

impl Native for FirstOr {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::of(TypeArg::nullable(0))],
        ResultShape::Arg(TypeArg::nullable(0)),
    );

    fn run<'r>(_: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        assert!(args.is_null(0));
        out.put_value(args.value(0)).unwrap();
        Status::Done
    }
}

#[test]
fn a_type_argument_that_nothing_binds_is_the_placeholder() {
    let t = types();
    let desc = &t.descs[t.nothing];
    assert!(desc.hooks().is_none());
    assert!(matches!(
        desc.kind(),
        Kind::Opaque {
            class: ryo_rt::desc::OpaqueClass::Data {
                encodable: true,
                constant_time: false
            }
        }
    ));
    in_region(&t.descs, |host| {
        let mut cx = NativeCx::new(host);
        let args = [Ret::Value(TyRef::of(t.nothing))];
        let types = CallTypes::new(&args);
        let back = done(cx.call_native_with::<FirstOr>(&[CallArg::null()], types));
        assert!(same(&back, &Value::Null));
        // The type itself has no value: `null` is none of it.
        assert!(matches!(
            cx.call_native_with::<Identity>(&[CallArg::null()], types),
            Err(WriteError::NotNullable)
        ));
    });
}

#[test]
fn a_signature_says_what_it_leaves_open() {
    let params = [Param::of(T), Param::moved_of(U), Param::new(Slot::REF)];
    let sig = NativeSig::new(&params, ResultShape::ReceiverAnd(ValueOf::Arg(T)));
    assert!(sig.is_generic());
    assert_eq!(sig.params[0].type_arg(), Some(T));
    assert_eq!(sig.params[1].type_arg(), Some(U));
    assert_eq!(sig.params[2].type_arg(), None);
    assert_eq!(sig.result.type_arg(), Some(T));
    assert!(!Count::SIG.is_generic());
    let t = types();
    let unknown = DescId(u32::MAX - 1);
    assert_eq!(
        sig.resolve(&[Ret::Value(TyRef::of(unknown))], &t.descs)
            .unwrap_err(),
        SigError::UnknownType {
            index: 0,
            desc: unknown
        }
    );
    assert_eq!(
        sig.resolve(&[Ret::Void], &t.descs).unwrap_err(),
        SigError::MissingTypeArg { index: 1, given: 1 }
    );
}
