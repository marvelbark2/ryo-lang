//! The test host answers calls of function values from safe code only
//! (T-RT-01 review): a callee's answer is typed ([`TestReply`]) and the
//! host writes it through `Results`, checked against the result type of
//! the function's type. Safe code has no way to hand a caller a word that
//! is not a value: a forged pointer or an argument's word presented as a
//! count of its own cannot be expressed. What safe code can get wrong
//! becomes the fault `internal`.
//!
//! No `unsafe` here: these are the conditions under which `ryo-std`, which
//! forbids it, tests its natives.

#![forbid(unsafe_code)]

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use ryo_rt::abi::testing::{TestArena, TestCall, TestReply};
use ryo_rt::abi::{
    CallArg, Called, Completion, Failure, FaultKind, NativeCx, NewObj, Owned, Value,
};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, Kind, Ret, TyRef};
use ryo_rt::layout::Scalar;

/// The function types called here, each with the environment of one
/// lambda of that type.
struct Fns {
    /// `() -> str`.
    to_str: DescId,
    /// `() -> str?`.
    to_str_n: DescId,
    /// `() -> int`.
    to_int: DescId,
    /// `() -> void`.
    to_void: DescId,
    /// `() -> never`.
    to_never: DescId,
    /// `(str) -> str`.
    echo: DescId,
}

fn table() -> (DescTable, Fns) {
    let mut b = DescBuilder::new();
    let env = |b: &mut DescBuilder, name: &str, params: Vec<TyRef>, result: Ret| {
        let f = b.add(
            name,
            Kind::Function {
                params: params.into(),
                result,
            },
        );
        b.add(
            format!("env of {name}"),
            Kind::Closure {
                function: f,
                captures: Box::new([]),
            },
        )
    };
    let fns = Fns {
        to_str: env(
            &mut b,
            "() -> str",
            vec![],
            Ret::Value(TyRef::of(DescId::STR)),
        ),
        to_str_n: env(
            &mut b,
            "() -> str?",
            vec![],
            Ret::Value(TyRef::nullable(DescId::STR)),
        ),
        to_int: env(
            &mut b,
            "() -> int",
            vec![],
            Ret::Value(TyRef::of(DescId::INT)),
        ),
        to_void: env(&mut b, "() -> void", vec![], Ret::Void),
        to_never: env(&mut b, "() -> never", vec![], Ret::Never),
        echo: env(
            &mut b,
            "(str) -> str",
            vec![TyRef::of(DescId::STR)],
            Ret::Value(TyRef::of(DescId::STR)),
        ),
    };
    let _ = b.add(
        "unused record",
        Kind::Record {
            fields: vec![FieldDecl::new("a", TyRef::of(DescId::INT))].into(),
            row_of: None,
        },
    );
    (b.build().unwrap(), fns)
}

fn internal(c: Result<Called<'_>, ryo_rt::abi::WriteError>) -> String {
    match c {
        Ok(Called::Failed(Failure::Fault(f))) if f.kind == FaultKind::Internal => {
            f.message.into_owned()
        }
        other => panic!("expected the fault `internal`, got {other:?}"),
    }
}

/// Calls the closure of environment `env` with no arguments on a host
/// that answers with `call`.
fn call_with<'r>(
    t: &'r DescTable,
    arena: &'r TestArena,
    env: DescId,
    call: TestCall<'r>,
) -> String {
    let mut host = arena.host(t).with_call(call);
    let mut cx = NativeCx::new(&mut host);
    let f = NewObj::closure(&mut cx, &t[env], 0)
        .unwrap()
        .finish()
        .unwrap();
    internal(cx.call_fn(CallArg::owned(&f), &[]))
}

/// A closure object of environment `env`.
fn closure<'r>(cx: &mut NativeCx<'_, 'r>, t: &'r DescTable, env: DescId) -> Owned<'r> {
    NewObj::closure(cx, &t[env], 0).unwrap().finish().unwrap()
}

/// The review's probe, as far as safe code can express it: an answer that
/// is not a value of the result type is refused, whatever it is.
#[test]
fn an_answer_that_is_not_a_value_of_the_result_type_is_internal() {
    let (t, x) = table();
    let arena = TestArena::new();
    // An object of another type: a `bytes` for a `str` result.
    let bytes = {
        let mut host = arena.host(&t);
        let mut cx = NativeCx::new(&mut host);
        NewObj::byte_string(&mut cx, &t[DescId::BYTES], b"\xFF").unwrap()
    };
    let wrong = bytes.clone();
    let m = call_with(
        &t,
        &arena,
        x.to_str,
        Box::new(move |_, _| TestReply::Done(Value::Obj(wrong.clone()))),
    );
    assert!(m.contains("does not fit"), "{m}");
    // `null` for a result that is not nullable.
    let m = call_with(
        &t,
        &arena,
        x.to_str,
        Box::new(|_, _| TestReply::Done(Value::Null)),
    );
    assert!(m.contains("does not fit"), "{m}");
    // A scalar for a reference, a reference for a scalar.
    let m = call_with(
        &t,
        &arena,
        x.to_str,
        Box::new(|_, _| TestReply::Done(Value::Scalar(Scalar::Int(0x10)))),
    );
    assert!(m.contains("does not fit"), "{m}");
    let wrong = bytes.clone();
    let m = call_with(
        &t,
        &arena,
        x.to_int,
        Box::new(move |_, _| TestReply::Done(Value::Obj(wrong.clone()))),
    );
    assert!(m.contains("does not fit"), "{m}");
    // No value for an `int`; a value for `void`; finishing a `never`.
    let m = call_with(
        &t,
        &arena,
        x.to_int,
        Box::new(|_, _| TestReply::Done(Value::Void)),
    );
    assert!(m.contains("does not fit"), "{m}");
    let m = call_with(
        &t,
        &arena,
        x.to_void,
        Box::new(|_, _| TestReply::Done(Value::Scalar(Scalar::Int(1)))),
    );
    assert!(m.contains("does not fit"), "{m}");
    let m = call_with(
        &t,
        &arena,
        x.to_never,
        Box::new(|_, _| TestReply::Done(Value::Void)),
    );
    assert!(m.contains("does not fit"), "{m}");
    // A thrown value that is not an error.
    let wrong = bytes.clone();
    let m = call_with(
        &t,
        &arena,
        x.to_int,
        Box::new(move |_, _| TestReply::Failed(Failure::Error(wrong.clone()))),
    );
    assert!(m.contains("not an error"), "{m}");
    // A panic.
    let m = call_with(
        &t,
        &arena,
        x.to_int,
        Box::new(|_, _| panic!("a test callee")),
    );
    assert!(m.contains("panicked"), "{m}");
    // The object refused above was given away with its count: it is
    // still live, and still a `bytes`.
    assert_eq!(bytes.val().bytes(), Some(&b"\xFF"[..]));
}

/// What a callee may answer, it answers: a value of the result type,
/// `null` for a nullable one, `void`, a failure, or a future, whose value
/// is checked the same way when it completes.
#[test]
fn a_typed_answer_reaches_the_caller() {
    let (t, x) = table();
    let arena = TestArena::new();
    let kept = {
        let mut host = arena.host(&t);
        let mut cx = NativeCx::new(&mut host);
        NewObj::byte_string(&mut cx, &t[DescId::STR], b"kept").unwrap()
    };
    let given = kept.clone();
    assert_eq!(kept.val().count(), 2);
    let mut host = arena
        .host(&t)
        .with_call(Box::new(move |f, _| match f.desc().name() {
            "env of () -> str" => TestReply::Done(Value::Obj(given.clone())),
            "env of () -> str?" => TestReply::Done(Value::Null),
            "env of () -> void" => TestReply::Done(Value::Void),
            "env of () -> int" => TestReply::Waiting(Box::pin(async {
                Completion::Ready(Value::Scalar(Scalar::Int(5)))
            })),
            "env of (str) -> str" => TestReply::Waiting(Box::pin(async {
                Completion::Ready(Value::Scalar(Scalar::Int(5)))
            })),
            _ => TestReply::Failed(Failure::Signal(ryo_rt::abi::SignalKind::Cancel)),
        }));
    let mut cx = NativeCx::new(&mut host);
    let f = closure(&mut cx, &t, x.to_str);
    match cx.call_fn(CallArg::owned(&f), &[]) {
        Ok(Called::Done(Value::Obj(o))) => {
            assert!(o.val().ptr_eq(kept.val()));
            assert_eq!(o.val().count(), 3, "the answer carried a count of its own");
        }
        other => panic!("{other:?}"),
    }
    let f = closure(&mut cx, &t, x.to_str_n);
    assert!(matches!(
        cx.call_fn(CallArg::owned(&f), &[]),
        Ok(Called::Done(Value::Null))
    ));
    let f = closure(&mut cx, &t, x.to_void);
    assert!(matches!(
        cx.call_fn(CallArg::owned(&f), &[]),
        Ok(Called::Done(Value::Void))
    ));
    let f = closure(&mut cx, &t, x.to_never);
    assert!(matches!(
        cx.call_fn(CallArg::owned(&f), &[]),
        Ok(Called::Failed(Failure::Signal(
            ryo_rt::abi::SignalKind::Cancel
        )))
    ));
    // A future whose value fits, and one whose value does not.
    for (env, fits) in [(x.to_int, true), (x.echo, false)] {
        let f = closure(&mut cx, &t, env);
        let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"s").unwrap();
        let args = if env == x.echo {
            vec![CallArg::owned(&s)]
        } else {
            vec![]
        };
        let Ok(Called::Waiting(pending)) = cx.call_fn(CallArg::owned(&f), &args) else {
            panic!("the callee waits");
        };
        let mut wait = pin!(pending.wait());
        let Poll::Ready(resumed) = wait.as_mut().poll(&mut Context::from_waker(Waker::noop()))
        else {
            panic!("the future is ready");
        };
        let called = cx.resume(resumed);
        if fits {
            assert!(matches!(
                called,
                Called::Done(Value::Scalar(Scalar::Int(5)))
            ));
        } else {
            let m = internal(Ok(called));
            assert!(m.contains("does not fit"), "{m}");
        }
    }
}

/// A table whose descriptor 13 is a function type `(int) -> int`, with the
/// environment of a lambda of that type at 14: the same ids as `table()`'s
/// `() -> str` and its environment, describing other words.
fn other_table() -> DescTable {
    let mut b = DescBuilder::new();
    let f = b.add(
        "(int) -> int",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT)].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let env = b.add(
        "env of (int) -> int",
        Kind::Closure {
            function: f,
            captures: Box::new([]),
        },
    );
    assert_eq!((f.index(), env.index()), (13, 14));
    b.build().unwrap()
}

/// The review's probe: a closure made with one table and called through a
/// context of another, with arguments that fit the other table's function
/// of the same id. `call_fn` refuses it before reading anything through
/// the closure's ids, and the host is never asked.
#[test]
fn a_closure_of_another_table_is_refused_before_any_call() {
    let (ta, x) = table();
    let tb = other_table();
    assert_eq!(x.to_str.index(), 14, "the closure's environment id");
    let arena = TestArena::new();
    let reached = std::rc::Rc::new(std::cell::Cell::new(false));
    let flag = reached.clone();
    let mut host_a = arena.host(&ta);
    let mut cx_a = NativeCx::new(&mut host_a);
    let f = closure(&mut cx_a, &ta, x.to_str);
    let mut host_b = arena.host(&tb).with_call(Box::new(move |_, _| {
        flag.set(true);
        TestReply::Done(Value::Scalar(Scalar::Int(0)))
    }));
    let mut cx_b = NativeCx::new(&mut host_b);
    let one = CallArg::scalar(Scalar::Int(1));
    assert_eq!(
        cx_b.call_fn(CallArg::owned(&f), &[one]).unwrap_err(),
        ryo_rt::abi::WriteError::WrongType
    );
    assert!(!reached.get(), "the host was never asked");
    // The closure's own context calls it as usual (and fails only for
    // want of an answer, this host having no callee).
    assert!(internal(cx_a.call_fn(CallArg::owned(&f), &[])).contains("cannot call"));
}

/// A call that waited is resumed only with a context of the table it was
/// made with: its result type is an id of that table.
#[test]
fn a_call_resumed_with_another_table_is_internal() {
    let (ta, x) = table();
    let tb = other_table();
    let arena = TestArena::new();
    let mut host_a = arena.host(&ta).with_call(Box::new(|_, _| {
        TestReply::Waiting(Box::pin(async {
            Completion::Ready(Value::Scalar(Scalar::Int(5)))
        }))
    }));
    let mut cx_a = NativeCx::new(&mut host_a);
    let f = closure(&mut cx_a, &ta, x.to_int);
    let Ok(Called::Waiting(pending)) = cx_a.call_fn(CallArg::owned(&f), &[]) else {
        panic!("the callee waits");
    };
    let mut wait = pin!(pending.wait());
    let Poll::Ready(resumed) = wait.as_mut().poll(&mut Context::from_waker(Waker::noop())) else {
        panic!("the future is ready");
    };
    let mut host_b = arena.host(&tb);
    let mut cx_b = NativeCx::new(&mut host_b);
    let m = internal(Ok(cx_b.resume(resumed)));
    assert!(m.contains("another image"), "{m}");
}
