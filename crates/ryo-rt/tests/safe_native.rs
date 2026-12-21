//! Natives written and run without `unsafe`, as the standard library must
//! write and test them: `ryo-std` forbids `unsafe` and may depend only on
//! `ryo-rt`. A native is a [`Native`] (a signature and a safe body); its
//! entry comes from [`entry`]; [`NativeCx::call_native`] runs it with typed
//! arguments. The raw-word side ([`NativeCx::invoke`]) belongs to the
//! interpreter and is tested in `tests/abi.rs`.

#![forbid(unsafe_code)]

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{
    Args, CallArg, Called, Completion, Failure, FaultKind, Native, NativeCx, NativeEntry,
    NativeSig, NewObj, Param, ResultShape, Results, Status, Value, WriteError, entry,
};
use ryo_rt::desc::{DescBuilder, DescId};
use ryo_rt::layout::{Scalar, ScalarKind, Slot};

const INT: Slot = Slot::scalar(ScalarKind::Int);

/// `fn add(a: int, b: int) -> int`, with the `overflow` fault.
struct Add;

impl Native for Add {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[Param::new(INT), Param::new(INT)], ResultShape::Value(INT));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        match args.int(0).checked_add(args.int(1)) {
            Some(v) => {
                out.put_int(v).unwrap();
                Status::Done
            }
            None => cx.fault(FaultKind::Overflow, "int addition"),
        }
    }
}

/// `fn greet(name: str) -> str`: a new object as the result.
struct Greet;

impl Native for Greet {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[Param::new(Slot::REF)], ResultShape::Value(Slot::REF));

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let name = args.val(0).unwrap().str().unwrap();
        let text = format!("hello, {name}");
        let descs = cx.descs();
        let s = NewObj::byte_string(cx, &descs[DescId::STR], text.as_bytes()).unwrap();
        out.put(s).unwrap();
        Status::Done
    }
}

/// `fn keep(s: str) -> str` with `s` moved: the count it is given is its
/// result.
struct Keep;

impl Native for Keep {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[Param::moved(Slot::REF)], ResultShape::Value(Slot::REF));

    fn run<'r>(_: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        let s = args.take(0).unwrap();
        assert!(s.val().count() >= 2, "a moved count is never the only one");
        out.put(s).unwrap();
        Status::Done
    }
}

/// `fn later() -> int`: waits, then yields 7.
struct Later;

impl Native for Later {
    const SIG: NativeSig<'static> = NativeSig::new(&[], ResultShape::Value(INT));

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        cx.wait(Box::pin(async {
            Completion::Ready(Value::Scalar(Scalar::Int(7)))
        }))
    }
}

/// `fn lazy() -> int` that finishes without its result.
struct Lazy;

impl Native for Lazy {
    const SIG: NativeSig<'static> = NativeSig::new(&[], ResultShape::Value(INT));

    fn run<'r>(_: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        Status::Done
    }
}

/// `fn boom() -> void` that panics.
struct Boom;

impl Native for Boom {
    const SIG: NativeSig<'static> = NativeSig::new(&[], ResultShape::Void);

    fn run<'r>(_: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        panic!("boom")
    }
}

/// What a binding table holds: the entries are made in constant context.
static BINDINGS: [(&str, NativeEntry); 3] = [
    ("add", entry::<Add>()),
    ("greet", entry::<Greet>()),
    ("keep", entry::<Keep>()),
];

fn fault(c: Result<Called<'_>, WriteError>) -> (FaultKind, String) {
    match c {
        Ok(Called::Failed(Failure::Fault(f))) => (f.kind, f.message.into_owned()),
        other => panic!("expected a fault, got {other:?}"),
    }
}

#[test]
fn a_native_runs_without_unsafe() {
    assert_eq!(BINDINGS.map(|(name, _)| name), ["add", "greet", "keep"]);
    let descs = DescBuilder::new().build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&descs);
    let mut cx = NativeCx::new(&mut host);
    let int = |v| CallArg::scalar(Scalar::Int(v));

    assert!(matches!(
        cx.call_native::<Add>(&[int(1), int(2)], None),
        Ok(Called::Done(Value::Scalar(Scalar::Int(3))))
    ));
    assert_eq!(
        fault(cx.call_native::<Add>(&[int(i64::MAX), int(1)], None)).0,
        FaultKind::Overflow
    );

    let name = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"Aiko").unwrap();
    match cx.call_native::<Greet>(&[CallArg::owned(&name)], Some(DescId::STR)) {
        Ok(Called::Done(Value::Obj(s))) => {
            assert_eq!(s.val().str(), Some("hello, Aiko"));
            assert_eq!(s.val().count(), 1, "a new result carries its one count");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(name.val().count(), 1, "a borrowed argument keeps its count");
}

#[test]
fn a_moved_argument_is_given_a_count_of_its_own() {
    let descs = DescBuilder::new().build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&descs);
    let mut cx = NativeCx::new(&mut host);
    let s = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"s").unwrap();
    match cx.call_native::<Keep>(&[CallArg::owned(&s)], Some(DescId::STR)) {
        Ok(Called::Done(Value::Obj(r))) => {
            assert!(r.val().ptr_eq(s.val()));
            assert_eq!(s.val().count(), 2, "the caller's count and the result's");
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn arguments_that_do_not_fit_call_nothing() {
    let descs = DescBuilder::new().build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&descs);
    let mut cx = NativeCx::new(&mut host);
    let s = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"s").unwrap();
    let int = CallArg::scalar(Scalar::Int(1));
    assert_eq!(
        cx.call_native::<Add>(&[int], None).unwrap_err(),
        WriteError::Arity {
            expected: 2,
            given: 1
        }
    );
    assert_eq!(
        cx.call_native::<Add>(&[int, CallArg::scalar(Scalar::Bool(true))], None)
            .unwrap_err(),
        WriteError::WrongKind
    );
    assert_eq!(
        cx.call_native::<Add>(&[int, CallArg::null()], None)
            .unwrap_err(),
        WriteError::NotNullable
    );
    assert_eq!(
        cx.call_native::<Add>(&[int, CallArg::owned(&s)], None)
            .unwrap_err(),
        WriteError::WrongKind
    );
    assert_eq!(
        cx.call_native::<Keep>(&[int], Some(DescId::STR))
            .unwrap_err(),
        WriteError::WrongKind
    );
    assert_eq!(
        s.val().count(),
        1,
        "nothing was retained for a refused call"
    );
}

#[test]
fn defects_of_a_native_are_the_fault_internal() {
    let descs = DescBuilder::new().build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&descs);
    let mut cx = NativeCx::new(&mut host);
    let (kind, message) = fault(cx.call_native::<Boom>(&[], None));
    assert_eq!((kind, message.as_str()), (FaultKind::Internal, "boom"));
    let (kind, message) = fault(cx.call_native::<Lazy>(&[], None));
    assert_eq!(kind, FaultKind::Internal);
    assert!(message.contains("without its result"), "{message}");
    // A reference result needs the call's static result type.
    let s = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"x").unwrap();
    assert_eq!(
        fault(cx.call_native::<Greet>(&[CallArg::owned(&s)], None)).0,
        FaultKind::Internal
    );
    assert!(
        cx.channel().is_empty(),
        "nothing is left in the caller's channel"
    );
}

#[test]
fn a_native_that_waits_resumes() {
    let descs = DescBuilder::new().build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&descs);
    let mut cx = NativeCx::new(&mut host);
    let Ok(Called::Waiting(pending)) = cx.call_native::<Later>(&[], None) else {
        panic!("the native waits");
    };
    assert!(cx.channel().is_empty());
    let mut wait = pin!(pending.wait());
    let Poll::Ready(resumed) = wait.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("the future is ready");
    };
    assert!(matches!(
        cx.resume(resumed),
        Called::Done(Value::Scalar(Scalar::Int(7)))
    ));
}
