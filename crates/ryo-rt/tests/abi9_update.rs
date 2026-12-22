//! Calls that update their receiver (Annex B.1): the changed receiver and
//! the call's value both reach the caller, and a failed call changes nothing
//! for a caller that held a second count (§6.2(1)). Written and called
//! without `unsafe`.

#![forbid(unsafe_code)]

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use ryo_rt::abi::testing::{TestHost, TestReply};
use ryo_rt::abi::{
    Args, CallArg, CallTypes, Called, CalledUpdating, Completion, Failure, Fault, FaultKind, Moved,
    Native, NativeCx, NativeSig, NewObj, Owned, Param, ResultShape, Results, Status, TypeArg,
    Updated, Value, ValueOf, WriteError,
};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, Kind, Ret, TyRef};
use ryo_rt::layout::{Decimal, Scalar, ScalarKind, Slot};
use ryo_rt::rc::{UpdateError, make_unique};
use ryo_rt::region::Region;

const INT: Slot = Slot::scalar(ScalarKind::Int);
const T: TypeArg = TypeArg::new(0);

/// `fn clear<T>(var xs: [T]) -> void`.
struct Clear;

impl Native for Clear {
    const SIG: NativeSig<'static> = NativeSig::new(&[Param::receiver()], ResultShape::Receiver);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let mut xs = make_unique(cx, args.take(0).unwrap()).unwrap();
        xs.as_mut().clear(cx).unwrap();
        out.put_updated(xs.into_owned(), Value::Void).unwrap();
        Status::Done
    }
}

/// `fn pop<T>(var xs: [T]) -> T?`.
struct Pop;

impl Native for Pop {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::receiver()],
        ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(0))),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let mut xs = make_unique(cx, args.take(0).unwrap()).unwrap();
        let v = xs.as_mut().pop(cx).unwrap().unwrap_or(Value::Null);
        out.put_updated(xs.into_owned(), v).unwrap();
        Status::Done
    }
}

/// `fn remove_at<T>(var xs: [T], i: int) -> T`, with the fault `index`.
struct RemoveAt;

impl Native for RemoveAt {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::receiver(), Param::new(INT)],
        ResultShape::ReceiverAnd(ValueOf::Arg(T)),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let mut xs = make_unique(cx, args.take(0).unwrap()).unwrap();
        match xs.as_mut().remove_at(cx, args.int(1) as usize) {
            Ok(v) => {
                out.put_updated(xs.into_owned(), v).unwrap();
                Status::Done
            }
            Err(UpdateError::Index { index, len }) => {
                cx.fault(FaultKind::Index, format!("index {index} of {len}"))
            }
            Err(e) => panic!("{e}"),
        }
    }
}

/// `fn drop_last<T>(var xs: [T], n: int) -> int`: how many were removed, a
/// value of a fixed slot. `n` below zero misbehaves: −1 fails after the
/// results are put, −2 panics after it, −3 waits.
struct DropLast;

impl Native for DropLast {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::receiver(), Param::new(INT)],
        ResultShape::ReceiverAnd(ValueOf::Slot(INT)),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let mut xs = make_unique(cx, args.take(0).unwrap()).unwrap();
        let len = xs.val().list_len().unwrap();
        let n = args.int(1);
        let keep = len.saturating_sub(n.unsigned_abs() as usize);
        xs.as_mut().truncate(cx, keep).unwrap();
        let xs = xs.into_owned();
        if n == -3 {
            return cx.wait(Box::pin(async move {
                drop(xs);
                Completion::Ready(Value::Scalar(Scalar::Int(0)))
            }));
        }
        let removed = Value::Scalar(Scalar::Int((len - keep) as i64));
        out.put_updated(xs, removed).unwrap();
        match n {
            -1 => cx.fault(FaultKind::Overflow, "after the put"),
            -2 => panic!("after the put"),
            _ => Status::Done,
        }
    }
}

/// `fn pop_then<T>(var xs: [T], n: int) -> T?`: puts the last element and
/// then does not finish. By `n` it fails (0), panics (1) or waits (2).
struct PopThen;

impl Native for PopThen {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::receiver(), Param::new(INT)],
        ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(0))),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let mut xs = make_unique(cx, args.take(0).unwrap()).unwrap();
        let v = xs.as_mut().pop(cx).unwrap().unwrap_or(Value::Null);
        out.put_updated(xs.into_owned(), v).unwrap();
        match args.int(1) {
            0 => cx.fault(FaultKind::Overflow, "after the put"),
            1 => panic!("after the put"),
            _ => cx.wait(Box::pin(async { Completion::Ready(Value::Null) })),
        }
    }
}

/// `fn swap_ends<T>(var xs: [T], ready: () -> int) -> void`: changes the
/// list, calls `ready`, and changes it again; the call may wait.
struct SwapEnds;

impl Native for SwapEnds {
    const SIG: NativeSig<'static> =
        NativeSig::new(&[Param::receiver(), Param::block()], ResultShape::Receiver);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let mut xs = make_unique(cx, args.take(0).unwrap()).unwrap();
        let last = xs.val().list_len().unwrap() - 1;
        xs.as_mut().swap(cx, 0, last).unwrap();
        match cx.call_fn(args.pass(1), &[]).unwrap() {
            Called::Done(_) => {
                xs.as_mut().truncate(cx, last).unwrap();
                out.put_updated(xs.into_owned(), Value::Void).unwrap();
                Status::Done
            }
            // The list changed half way goes with the call.
            Called::Failed(f) => cx.fail(f),
            Called::Waiting(call) => cx.wait(Box::pin(async move {
                let resumed = call.wait().await;
                Completion::Finish(Box::new(move |cx, out| match cx.resume(resumed) {
                    Called::Done(_) => {
                        xs.as_mut().truncate(cx, last).unwrap();
                        out.put_updated(xs.into_owned(), Value::Void).unwrap();
                        Status::Done
                    }
                    Called::Failed(f) => cx.fail(f),
                    Called::Waiting(_) => panic!("it waits once"),
                }))
            })),
        }
    }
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

struct Table {
    descs: DescTable,
    /// The list type of each element type.
    lists: Vec<(TyRef, DescId)>,
    ready: DescId,
}

fn table() -> Table {
    let mut b = DescBuilder::new();
    let lists = [
        TyRef::of(DescId::INT),
        TyRef::of(DescId::DECIMAL),
        TyRef::of(DescId::STR),
        TyRef::nullable(DescId::STR),
    ]
    .into_iter()
    .map(|elem| (elem, b.add("a list", Kind::List { elem })))
    .collect();
    let f = b.add(
        "() -> int",
        Kind::Function {
            params: [].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let ready = b.add(
        "ready",
        Kind::Closure {
            function: f,
            captures: [].into(),
        },
    );
    Table {
        descs: b.build().unwrap(),
        lists,
        ready,
    }
}

/// The `i`-th element that the lists of these tests hold.
fn elem<'r>(cx: &mut NativeCx<'_, 'r>, ty: TyRef, i: i64) -> Value<'r> {
    match ty.desc {
        DescId::INT => Value::Scalar(Scalar::Int(i)),
        DescId::DECIMAL => Value::Scalar(Scalar::Decimal(Decimal::from_int(i))),
        _ => {
            let descs = cx.descs();
            let s = format!("text {i}");
            Value::Obj(NewObj::byte_string(cx, &descs[DescId::STR], s.as_bytes()).unwrap())
        }
    }
}

fn list<'r>(cx: &mut NativeCx<'_, 'r>, (ty, id): (TyRef, DescId), len: i64) -> Owned<'r> {
    let descs = cx.descs();
    let mut xs = NewObj::list(cx, &descs[id], len as usize).unwrap();
    for i in 0..len {
        match elem(cx, ty, i) {
            Value::Scalar(s) => xs.push_scalar(s).unwrap(),
            Value::Obj(o) => xs.push(o).unwrap(),
            _ => unreachable!(),
        }
    }
    xs.finish().unwrap()
}

/// A list or a value as text, to compare contents.
fn show(v: &Value<'_>) -> String {
    match v {
        Value::Obj(o) if o.val().str().is_some() => o.val().str().unwrap().to_owned(),
        Value::Obj(o) => shown(o),
        Value::Scalar(s) => format!("{s:?}"),
        Value::Null => "null".to_owned(),
        Value::Void => "void".to_owned(),
    }
}

fn shown(xs: &Owned<'_>) -> String {
    let v = xs.val();
    let all: Vec<String> = (0..v.list_len().unwrap())
        .map(|i| match v.list_get(i).unwrap() {
            ryo_rt::abi::Item::Obj(o) => o.str().unwrap().to_owned(),
            ryo_rt::abi::Item::Scalar(s) => format!("{s:?}"),
            ryo_rt::abi::Item::Null => "null".to_owned(),
        })
        .collect();
    all.join(", ")
}

fn done(called: Result<CalledUpdating<'_>, WriteError>) -> Updated<'_> {
    match called.unwrap() {
        CalledUpdating::Done(u) => u,
        other => panic!("not done: {other:?}"),
    }
}

fn fault(called: Result<CalledUpdating<'_>, WriteError>) -> Fault {
    match called.unwrap() {
        CalledUpdating::Failed(Failure::Fault(f)) => f,
        other => panic!("no fault: {other:?}"),
    }
}

/// Runs `test` on a fresh region, and checks that nothing is left in it.
fn in_region(t: &Table, test: impl for<'r> FnOnce(&mut NativeCx<'_, 'r>)) {
    let region = Region::new();
    test(&mut NativeCx::new(&mut TestHost::over(&region, &t.descs)));
    assert_eq!(region.stats().live(), 0, "every count was given back");
}

#[test]
fn a_call_that_yields_void_gives_the_receiver_alone() {
    let t = table();
    in_region(&t, |cx| {
        for &row in &t.lists {
            let args = [Ret::Value(row.0)];
            let types = CallTypes::new(&args).with_result(row.1);
            for shared in [false, true] {
                let xs = list(cx, row, 3);
                let before = shown(&xs);
                let kept = shared.then(|| xs.clone());
                let xs = Moved::new(xs);
                let Updated { receiver, value } =
                    done(cx.call_updating::<Clear>(&[CallArg::moved(&xs)], types));
                assert!(matches!(value, Value::Void));
                assert_eq!(receiver.val().list_len(), Some(0));
                if let Some(kept) = kept {
                    assert_eq!(shown(&kept), before, "the shared value did not change");
                }
                // The same through the form that yields one value.
                let xs = list(cx, row, 1);
                let called = cx.call_native_with::<Clear>(&[CallArg::owned(&xs)], types);
                assert!(
                    matches!(called, Ok(Called::Done(Value::Obj(o))) if o.val().list_len() == Some(0))
                );
                assert_eq!(xs.val().list_len(), Some(1));
            }
        }
    });
}

#[test]
fn a_call_that_yields_a_value_gives_both() {
    let t = table();
    in_region(&t, |cx| {
        for &row in &t.lists {
            let args = [Ret::Value(row.0)];
            let types = CallTypes::new(&args).with_result(row.1);
            for shared in [false, true] {
                let five = list(cx, row, 5);
                let kept = shared.then(|| five.clone());
                let place = Moved::new(five);

                // The nullable form of the type argument.
                let u = done(cx.call_updating::<Pop>(&[CallArg::moved(&place)], types));
                assert_eq!(show(&u.value), show(&elem(cx, row.0, 4)));
                assert_eq!(shown(&u.receiver), shown(&list(cx, row, 4)));

                // The type argument itself.
                let place = Moved::new(u.receiver);
                let zero = CallArg::scalar(Scalar::Int(0));
                let u = done(cx.call_updating::<RemoveAt>(&[CallArg::moved(&place), zero], types));
                assert_eq!(show(&u.value), show(&elem(cx, row.0, 0)));
                assert_eq!(u.receiver.val().list_len(), Some(3));

                // A fixed slot.
                let place = Moved::new(u.receiver);
                let two = CallArg::scalar(Scalar::Int(2));
                let types = CallTypes::NONE.updating(row.1, Ret::Value(TyRef::of(DescId::INT)));
                let u = done(cx.call_updating::<DropLast>(&[CallArg::moved(&place), two], types));
                assert_eq!(show(&u.value), "Int(2)");
                assert_eq!(u.receiver.val().list_len(), Some(1));

                if let Some(kept) = kept {
                    assert_eq!(shown(&kept), shown(&list(cx, row, 5)));
                }
            }
            // `null` for an empty list.
            let place = Moved::new(list(cx, row, 0));
            let u = done(cx.call_updating::<Pop>(&[CallArg::moved(&place)], types));
            assert!(matches!(u.value, Value::Null));
        }
    });
}

#[test]
fn after_a_failure_a_kept_count_finds_the_old_value() {
    let t = table();
    let region = Region::new();
    {
        let mut host = TestHost::over(&region, &t.descs).with_call(Box::new(|_, _| {
            TestReply::Failed(Failure::Fault(Fault::new(FaultKind::Expectation, "thrown")))
        }));
        let mut cx = NativeCx::new(&mut host);
        let cx = &mut cx;
        let ready = NewObj::closure(cx, &t.descs[t.ready], 0)
            .unwrap()
            .finish()
            .unwrap();
        for &row in &t.lists {
            let args = [Ret::Value(row.0)];
            let types = CallTypes::new(&args).with_result(row.1);
            let kept = list(cx, row, 3);
            let before = shown(&kept);
            let nine = CallArg::scalar(Scalar::Int(9));

            let place = Moved::new(kept.clone());
            let f = fault(cx.call_updating::<RemoveAt>(&[CallArg::moved(&place), nine], types));
            assert_eq!(f.kind, FaultKind::Index);
            assert!(place.is_taken(), "the call has used up its receiver");
            assert_eq!(shown(&kept), before);

            // The function it calls fails when half of the change is made.
            let place = Moved::new(kept.clone());
            let f = fault(cx.call_updating::<SwapEnds>(
                &[CallArg::moved(&place), CallArg::owned(&ready)],
                types,
            ));
            assert_eq!(f.kind, FaultKind::Expectation);
            assert_eq!(shown(&kept), before);

            // After the put, by a fault and by a panic: both counts back.
            let types = CallTypes::NONE.updating(row.1, Ret::Value(TyRef::of(DescId::INT)));
            for (n, kind) in [(-1, FaultKind::Overflow), (-2, FaultKind::Internal)] {
                let place = Moved::new(kept.clone());
                let n = CallArg::scalar(Scalar::Int(n));
                let f = fault(cx.call_updating::<DropLast>(&[CallArg::moved(&place), n], types));
                assert_eq!(f.kind, kind);
                assert_eq!(shown(&kept), before);
            }
            assert_eq!(kept.val().count(), 1);

            // Held once, the list goes with the call.
            let place = Moved::new(list(cx, row, 3));
            fault(cx.call_updating::<RemoveAt>(&[CallArg::moved(&place), nine], types));
        }
    }
    assert_eq!(region.stats().live(), 0);
}

/// The count of the value is given back with that of the receiver, however
/// the call ends after both were put.
#[test]
fn a_value_put_before_a_failure_is_given_back() {
    let t = table();
    let region = Region::new();
    let mut host = TestHost::over(&region, &t.descs);
    let mut cx = NativeCx::new(&mut host);
    let cx = &mut cx;
    for &row in &t.lists {
        let args = [Ret::Value(row.0)];
        let types = CallTypes::new(&args).with_result(row.1);
        for (n, kind) in [
            (0, FaultKind::Overflow),
            (1, FaultKind::Internal),
            (2, FaultKind::Internal),
        ] {
            // No element too: the value put is then `null`.
            for (shared, len) in [(false, 3), (true, 3), (false, 0)] {
                let xs = list(cx, row, len);
                let (before, live) = (shown(&xs), region.stats().live());
                let kept = shared.then(|| xs.clone());
                let place = Moved::new(xs);
                let n = CallArg::scalar(Scalar::Int(n));
                let f = fault(cx.call_updating::<PopThen>(&[CallArg::moved(&place), n], types));
                assert_eq!(f.kind, kind);
                assert!(place.is_taken());
                if let Some(kept) = kept {
                    assert_eq!(region.stats().live(), live, "only what was there before");
                    assert_eq!(kept.val().count(), 1);
                    assert_eq!(shown(&kept), before);
                }
                assert_eq!(region.stats().live(), 0);
            }
        }
    }
}

#[test]
fn a_call_that_yields_a_value_never_waits() {
    let t = table();
    in_region(&t, |cx| {
        let row = t.lists[2];
        let types = CallTypes::NONE.updating(row.1, Ret::Value(TyRef::of(DescId::INT)));
        let wait = CallArg::scalar(Scalar::Int(-3));
        for shared in [false, true] {
            let xs = list(cx, row, 3);
            let kept = shared.then(|| xs.clone());
            let place = Moved::new(xs);
            let f = fault(cx.call_updating::<DropLast>(&[CallArg::moved(&place), wait], types));
            assert_eq!(f.kind, FaultKind::Internal);
            assert!(f.message.contains("wait"), "{}", f.message);
            if let Some(kept) = kept {
                assert_eq!(shown(&kept), shown(&list(cx, row, 3)));
            }
        }
    });
}

#[test]
fn the_receiver_alone_may_wait() {
    let t = table();
    let region = Region::new();
    {
        let mut host = TestHost::over(&region, &t.descs).with_call(Box::new(|_, _| {
            TestReply::Waiting(Box::pin(async {
                Completion::Ready(Value::Scalar(Scalar::Int(1)))
            }))
        }));
        let mut cx = NativeCx::new(&mut host);
        let cx = &mut cx;
        let ready = NewObj::closure(cx, &t.descs[t.ready], 0)
            .unwrap()
            .finish()
            .unwrap();
        let row = t.lists[2];
        let args = [Ret::Value(row.0)];
        let types = CallTypes::new(&args).with_result(row.1);
        for awaited in [true, false] {
            let place = Moved::new(list(cx, row, 3));
            let called = cx
                .call_updating::<SwapEnds>(&[CallArg::moved(&place), CallArg::owned(&ready)], types)
                .unwrap();
            let CalledUpdating::Waiting(call) = called else {
                panic!("{called:?}")
            };
            if !awaited {
                continue;
            }
            let resumed = block_on(call.wait());
            let Called::Done(Value::Obj(xs)) = cx.resume(resumed) else {
                panic!("the updated list")
            };
            assert_eq!(shown(&xs), "text 2, text 1");
        }
    }
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn types_that_disagree_are_refused_before_the_receiver_is_taken() {
    let t = table();
    in_region(&t, |cx| {
        let row = t.lists[0];
        let (int, text) = (
            Ret::Value(TyRef::of(DescId::INT)),
            Ret::Value(TyRef::of(DescId::STR)),
        );
        let ints = [int];
        let place = Moved::new(list(cx, row, 2));
        let args = [CallArg::moved(&place)];
        for types in [
            // No type argument; none for the receiver; no such descriptor.
            CallTypes::NONE,
            CallTypes::new(&ints),
            CallTypes::new(&ints).with_result(DescId(u32::MAX)),
        ] {
            let f = fault(cx.call_updating::<Pop>(&args, types));
            assert_eq!(f.kind, FaultKind::Internal);
        }
        let one = CallArg::scalar(Scalar::Int(1));
        for types in [
            // A value of another type than the slot's, and none at all.
            CallTypes::NONE.updating(row.1, text),
            CallTypes::NONE.updating(row.1, Ret::Void),
            CallTypes::NONE.with_result(row.1),
        ] {
            let f = fault(cx.call_updating::<DropLast>(&[args[0], one], types));
            assert_eq!(f.kind, FaultKind::Internal);
        }
        // A value for a call that yields none.
        let f = fault(cx.call_updating::<Clear>(&args, CallTypes::NONE.updating(row.1, int)));
        assert_eq!(f.kind, FaultKind::Internal);
        // The form that yields one value cannot return two.
        let types = CallTypes::new(&ints).with_result(row.1);
        assert!(matches!(
            cx.call_native_with::<Pop>(&args, types),
            Ok(Called::Failed(Failure::Fault(f))) if f.kind == FaultKind::Internal
        ));
        assert!(!place.is_taken());
        done(cx.call_updating::<Pop>(&args, types));
    });
}

/// `fn wrong<T>(var xs: [T], n: int) -> T?` that puts what does not fit.
struct Wrong;

impl Native for Wrong {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::receiver(), Param::new(INT)],
        ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(0))),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let xs = args.take(0).unwrap();
        let text = || TyRef::of(DescId::STR);
        let e = match args.int(1) {
            // The two exchanged.
            0 => {
                let Value::Obj(s) = elem(cx, text(), 0) else {
                    unreachable!()
                };
                out.put_updated(s, Value::Obj(xs))
            }
            // A value of another type, of another kind, and none.
            1 => out.put_updated(xs.clone(), Value::Obj(xs)),
            2 => out.put_updated(xs, Value::Scalar(Scalar::Int(0))),
            3 => out.put_updated(xs, Value::Void),
            // One value where there are two.
            4 => out.put(xs),
            // A receiver of another type, beside a value that fits.
            6 => {
                let Value::Obj(s) = elem(cx, text(), 0) else {
                    unreachable!()
                };
                out.put_updated(s, Value::Null)
            }
            // Twice.
            _ => {
                out.put_updated(xs.clone(), Value::Null).unwrap();
                out.put_updated(xs, Value::Null)
            }
        };
        let e = e.unwrap_err();
        cx.fault(FaultKind::Expectation, e.to_string())
    }
}

#[test]
fn results_that_do_not_fit_are_dropped() {
    let t = table();
    in_region(&t, |cx| {
        let row = t.lists[2];
        let args = [Ret::Value(row.0)];
        let types = CallTypes::new(&args).with_result(row.1);
        for (n, why) in [
            (0, WriteError::WrongType),
            (1, WriteError::WrongType),
            (2, WriteError::WrongKind),
            (3, WriteError::WrongKind),
            (4, WriteError::ReceiverAndValue),
            (5, WriteError::AlreadySet),
            (6, WriteError::WrongType),
        ] {
            let place = Moved::new(list(cx, row, 1));
            let n = CallArg::scalar(Scalar::Int(n));
            let f = fault(cx.call_updating::<Wrong>(&[CallArg::moved(&place), n], types));
            assert_eq!(f.message, why.to_string());
        }
    });
}
