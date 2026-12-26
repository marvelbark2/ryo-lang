//! Natives and the marks of their records: which may wait, and what a native
//! owes that calls function values.

use std::time::Duration;

use ryo_ir::lir::abi::{NativeDecl, NativeParam, ResultShape as Gives, SlotType, ValueOf as Takes};
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::TyRef;
use ryo_rt::abi::SignalKind::{Cancel, Deadline, Retry};
use ryo_rt::abi::{
    CallArg, Called, Completion, Failure, NativeCx, NativeFn, NativeFuture, Owned, Param,
    PendingCall, ResultShape, Results, Status, Value, ValueOf,
};
use ryo_rt::layout::{Scalar, ScalarKind, Slot};
use ryo_rt::task::testing::Point;
use ryo_vm::native::Record;

use crate::interp_cases::Kit;
use crate::on_task::{RECORDS, Says, Setup, World, begin, kit, ms, native, of_turns, waits};

const INT: ResultShape = ResultShape::Value(Slot::scalar(ScalarKind::Int));
const REF: Param = Param::new(Slot::REF);

fn nap<'r>(cx: &NativeCx<'_, 'r>, ms: u64) -> NativeFuture<'r> {
    let nap = cx.task().unwrap().sleep(Duration::from_millis(ms));
    Box::pin(async move {
        nap.await;
        Completion::Ready(Value::Void)
    })
}

native! {
    /// Waits, whatever its record says.
    Naps(&[]) -> ResultShape::Void, |cx, _args, _out| {
        let nap = nap(cx, 1);
        cx.wait(nap)
    }
}

native! {
    /// Calls a function value, and waits by itself in its last step.
    CallsAndNaps(&[REF]) -> ResultShape::Void, |cx, args, _out| {
        let f = args.own(0).unwrap();
        match cx.call_fn(CallArg::owned(&f), &[]).unwrap() {
            Called::Waiting(call) => cx.wait(Box::pin(async move {
                let resumed = call.wait().await;
                Completion::Finish(Box::new(move |cx, _| match cx.resume(resumed) {
                    Called::Done(_) => {
                        let nap = nap(cx, 1);
                        cx.wait(nap)
                    }
                    Called::Failed(failure) => cx.fail(failure),
                    Called::Waiting(_) => unreachable!("one round"),
                }))
            })),
            _ => unreachable!("its function value waits"),
        }
    }
}

/// Calls the function value `f` as often as `left` says, one call after the
/// other, and gives the sum.
fn sums<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    f: Owned<'r>,
    left: u32,
    sum: i64,
) -> Status {
    let mut now = (left, sum);
    while now.0 > 0 {
        match cx.call_fn(CallArg::owned(&f), &[]).unwrap() {
            Called::Done(v) => now = (now.0 - 1, now.1 + int(&v)),
            Called::Failed(failure) => return cx.fail(failure),
            Called::Waiting(call) => return goes_on(cx, f, call, now),
        }
    }
    out.put_int(now.1).unwrap();
    Status::Done
}

fn int(v: &Value<'_>) -> i64 {
    match v {
        Value::Scalar(Scalar::Int(n)) => *n,
        other => panic!("{other:?} is no `int`"),
    }
}

fn goes_on<'r>(
    cx: &mut NativeCx<'_, 'r>,
    f: Owned<'r>,
    call: PendingCall<'r>,
    (left, sum): (u32, i64),
) -> Status {
    cx.wait(Box::pin(async move {
        let resumed = call.wait().await;
        Completion::Finish(Box::new(move |cx, out| match cx.resume(resumed) {
            Called::Done(v) => sums(cx, out, f, left - 1, sum + int(&v)),
            Called::Failed(failure) => cx.fail(failure),
            Called::Waiting(call) => goes_on(cx, f, call, (left, sum)),
        }))
    }))
}

native! {
    /// Calls a function value three times.
    Thrice(&[REF]) -> INT, |cx, args, out| sums(cx, out, args.own(0).unwrap(), 3, 0)
}

native! {
    /// Takes every failure of its function value for an end, signals too.
    Swallows(&[REF]) -> INT, |cx, args, _out| {
        let f = args.own(0).unwrap();
        match cx.call_fn(CallArg::owned(&f), &[]).unwrap() {
            Called::Waiting(call) => cx.wait(Box::pin(async move {
                let resumed = call.wait().await;
                Completion::Finish(Box::new(move |cx, out| {
                    let called = cx.resume(resumed);
                    assert!(matches!(called, Called::Failed(Failure::Signal(_))));
                    out.put_int(0).unwrap();
                    Status::Done
                }))
            })),
            _ => unreachable!("its function value waits"),
        }
    }
}

native! {
    /// Updates its receiver, and gives what a function value gives.
    UpdatesAndCalls(&[Param::receiver(), REF])
        -> ResultShape::ReceiverAnd(ValueOf::Slot(Slot::scalar(ScalarKind::Int))),
    |cx, args, out| {
        let list = args.take(0).unwrap();
        let f = args.own(1).unwrap();
        match cx.call_fn(CallArg::owned(&f), &[]).unwrap() {
            Called::Done(v) => {
                out.put_updated(list, v).unwrap();
                Status::Done
            }
            Called::Failed(failure) => cx.fail(failure),
            Called::Waiting(call) => cx.wait(Box::pin(async move {
                let resumed = call.wait().await;
                Completion::Finish(Box::new(move |cx, _| match cx.resume(resumed) {
                    Called::Failed(failure) => cx.fail(failure),
                    _ => unreachable!("no native with two results gets here"),
                }))
            })),
        }
    }
}

native! {
    /// Calls its function value until that does not fail with a signal, and says
    /// each time whether the task could go on.
    Insists(&[REF]) -> INT, |cx, args, out| {
        let f = args.own(0).unwrap();
        loop {
            match cx.call_fn(CallArg::owned(&f), &[]).unwrap() {
                Called::Done(v) => {
                    out.put_value(v).unwrap();
                    return Status::Done;
                }
                Called::Failed(Failure::Signal(_)) => {
                    let goes_on = cx.task().unwrap().signals().retry_handled();
                    say(cx, format!("goes on: {goes_on}"));
                }
                other => unreachable!("{other:?}"),
            }
        }
    }
}

native! {
    /// Fails with a signal the first time that it is called in a turn: with a
    /// `Retry` for 0, for any other number as if the time were over.
    Hiccups(&[Param::new(Slot::scalar(ScalarKind::Int))]) -> ResultShape::Void,
    |cx, args, _out| {
        let says = cx.service::<Says>().unwrap().clone();
        if says.0.borrow().iter().any(|s| s == "hiccup") {
            return Status::Done;
        }
        says.say("hiccup");
        let kind = if args.int(0) == 0 { Retry } else { Deadline };
        cx.fail(Failure::Signal(kind))
    }
}

fn say(cx: &NativeCx<'_, '_>, what: String) {
    cx.service::<Says>().unwrap().say(what);
}

static MARKED: [Record; 2] = [
    Record::new(NativeFn::new::<Naps>("m_naps"), true),
    Record::new(NativeFn::new::<CallsAndNaps>("m_calls_and_naps"), true),
];
static UNMARKED: [Record; 2] = [
    Record::new(NativeFn::new::<Naps>("m_naps"), false),
    Record::new(NativeFn::new::<CallsAndNaps>("m_calls_and_naps"), false),
];
static OTHERS: [Record; 5] = [
    Record::new(NativeFn::new::<Insists>("m_insists"), false),
    Record::new(NativeFn::new::<Hiccups>("m_hiccups"), false),
    Record::new(NativeFn::new::<Thrice>("m_thrice"), false),
    Record::new(NativeFn::new::<Swallows>("m_swallows"), false),
    Record::new(
        NativeFn::new::<UpdatesAndCalls>("m_updates_and_calls"),
        false,
    ),
];

/// Adds the natives of this module to a kit. `naps` says whether the image says
/// that the two that wait on their own do.
fn declare(k: &mut Kit, naps: bool) {
    let int = Gives::Value(SlotType::Fixed(TyRef::of(TypeId::INT)));
    let of = |t| NativeParam::ordinary(Takes::fixed(t));
    let [gives_int, gives_none] = ["$gives_int", "$gives_none"].map(|t| k.ty_ref(t).ty);
    let both = Gives::ReceiverAnd(Takes::fixed(TypeId::INT));
    for (name, params, result, waits) in [
        ("naps", vec![], Gives::Void, naps),
        ("calls_and_naps", vec![of(gives_none)], Gives::Void, naps),
        ("thrice", vec![of(gives_int)], int, false),
        ("swallows", vec![of(gives_int)], int, false),
        ("insists", vec![of(gives_int)], int, false),
        ("hiccups", vec![of(TypeId::INT)], Gives::Void, false),
        (
            "updates_and_calls",
            vec![NativeParam::RECEIVER, of(gives_int)],
            both,
            false,
        ),
    ] {
        let decl = NativeDecl {
            symbol: format!("m_{name}").into(),
            params: params.into(),
            result,
            waits,
        };
        k.native(name, decl);
    }
}

/// The function value `sleeps`, which gives 5 after two sleeps of 10 ms.
fn sleeps(k: &mut Kit) {
    k.code(
        "fn $sleeps lambda @3:0 suspending ($gives_int.env borrow) -> ($int)
           r0: ref $gives_int.env
           r1: $duration
           r2: $int
         b0:
           r1 = const $ms10
           call_native_wait $sleep, <>, (r1) @3:1
           call_native_wait $sleep, <>, (r1) @3:2
           r2 = const $5
           return (r2)
         fn $sleeps_too lambda @4:0 suspending ($gives_none.env borrow) -> ()
           r0: ref $gives_none.env
           r1: $duration
         b0:
           r1 = const $ms10
           call_native_wait $sleep, <>, (r1) @4:1
           return ()",
    );
    k.value_of("sleeps", "$gives_int.env");
    k.value_of("sleeps_too", "$gives_none.env");
}

/// A program whose `it` does `body`, linked with these records for the two
/// natives that wait on their own.
fn world(naps: bool, records: &[Record], result: &str, body: &str) -> World {
    let mut k = kit("marks");
    declare(&mut k, naps);
    sleeps(&mut k);
    begin(
        &mut k,
        result,
        "r1: ref $gives_int
         r2: ref $gives_none
         r3: $int",
        &format!("b0:\n r1 = const $sleeps_value\n r2 = const $sleeps_too_value\n {body}"),
    );
    World::with_records(k, &[&RECORDS, &of_turns(), &OTHERS, records])
}

/// One that waits on its own has to have the mark. A debug build finds the one
/// that has not, wherever in its call it waits.
#[test]
fn a_native_waits_by_itself() {
    for (name, call, made) in [
        ("m_naps", "call_native_wait $naps, <>, () @2:1", 1),
        // The sleep of the function value, and its caller's two.
        (
            "m_calls_and_naps",
            "call_native_wait $calls_and_naps, <>, (r2) @2:1",
            3,
        ),
    ] {
        let body = format!("{call}\n return ()");
        let w = world(true, &MARKED, "", &body);
        assert_eq!(w.undisturbed().end, "nothing", "{name}");
        assert_eq!(
            (w.waits(), w.left.get()),
            (waits(made, 0), (0, 0)),
            "{name}"
        );

        let w = world(false, &UNMARKED, "", &body);
        let end = w.undisturbed().end;
        if cfg!(debug_assertions) {
            assert!(end.starts_with("fault internal"), "{name}: {end}");
            assert!(
                end.contains(name) && end.contains("waits by itself"),
                "{end}"
            );
        } else {
            assert_eq!(end, "nothing", "{name}");
        }
    }
}

/// One without the mark waits while its function value does: twice in one
/// call of that, and in three calls, of which the later ones begin in a last
/// step.
#[test]
fn a_native_waits_for_its_function_value() {
    for (call, end, sleeps) in [
        ("r3 = call_native_wait $call, <-> $int>, (r1) @2:1", "5", 2),
        (
            "r3 = call_native_wait $thrice, <-> $int>, (r1) @2:1",
            "15",
            6,
        ),
    ] {
        let w = world(false, &UNMARKED, "$int", &format!("{call}\n return (r3)"));
        let sim = w.sim();
        assert_eq!(w.run(&sim, &Setup::default()).end, end);
        assert_eq!(sim.elapsed(), ms(10) * sleeps);
        // Each sleep is a wait of the function value and one of the native.
        assert_eq!(sim.waits_made("1"), 2 * sleeps, "{call}");
        assert_eq!((w.waits(), w.left.get()), (waits(2 * sleeps, 0), (0, 0)));
    }
}

/// A call in the direct form cannot wait. In every build that is a fault at the
/// call, though the record has the mark.
#[test]
fn a_direct_call_waits() {
    let w = world(
        false,
        &MARKED,
        "",
        "call_native $naps, <>, () @2:1\n return ()",
    );
    let out = w.undisturbed();
    assert!(out.end.starts_with("fault internal"), "{}", out.end);
    assert!(out.traces[0].ends_with("it:2:1"), "{:?}", out.traces);
    assert_eq!((w.waits(), w.left.get()), (waits(0, 0), (0, 0)));
}

/// One native, which the value decides whether it waits: the image has it
/// twice, once for each form, and one record is that of both.
#[test]
fn one_native_in_both_forms() {
    let mut k = kit("both");
    let [direct, waiting] = [false, true].map(|waits| NativeDecl {
        symbol: "t_hold".into(),
        params: [NativeParam::ordinary(Takes::fixed(TypeId::STR))].into(),
        result: Gives::Void,
        waits,
    });
    k.native("held_directly", direct);
    k.native("held", waiting);
    begin(
        &mut k,
        "",
        "r1: ref $str",
        "b0:
           r1 = const $\"a\"
           call_native_wait $held, <>, (r1) @2:1
           call_native $held_directly, <>, (r1) @2:2
           return ()",
    );
    let w = World::new(k);
    let out = w.undisturbed();
    assert!(out.end.starts_with("fault internal"), "{}", out.end);
    assert!(out.traces[0].ends_with("it:2:2"), "{:?}", out.traces);
    assert_eq!((w.waits(), w.left.get()), (waits(1, 0), (0, 0)));
}

/// What a native catches of its function value is no failure of the turn: the
/// listener is told, the log is not.
#[test]
fn a_native_handles_an_error() {
    let mut k = kit("handled");
    k.code(
        "fn $bad lambda @3:0 suspending ($gives_int.env borrow) -> ($int)
           r0: ref $gives_int.env
           r1: own $other
           r2: $duration
         b0:
           r2 = const $ms10
           call_native_wait $sleep, <>, (r2) @3:1
           r1 = new_object $other, {}
           throw r1 @3:2",
    );
    k.value_of("bad", "$gives_int.env");
    begin(
        &mut k,
        "$int",
        "r1: ref $gives_int
         r2: $int",
        "b0:
           r1 = const $bad_value
           r2 = call_native_wait $try, <-> $int>, (r1) @2:1
           return (r2)",
    );
    let w = World::new(k);
    let out = w.undisturbed();
    assert_eq!(out.end, "-1");
    assert!(out.logged.is_empty() && out.recorded.is_empty());
    assert_eq!(out.traces, ["error other at bad:3:2"]);
    assert_eq!((w.waits(), w.left.get()), (waits(2, 0), (0, 0)));
}

/// No native handles a signal. A debug build finds the one that ends well after
/// its function value was stopped by one.
#[test]
fn a_native_swallows_a_signal() {
    let body = "r3 = call_native_wait $swallows, <-> $int>, (r1) @2:1\n return (r3)";
    let w = world(false, &UNMARKED, "$int", body);
    let sim = w.sim();
    sim.raise("1", Point::InWait(1), Cancel);
    let end = w.run(&sim, &Setup::default()).end;
    if cfg!(debug_assertions) {
        assert!(
            end.contains("m_swallows") && end.contains("after a signal"),
            "{end}"
        );
    } else {
        assert_eq!(end, "0");
    }
}

/// Nor does a `Retry` go away by itself: a native that has not said that it
/// handles it is found as well.
#[test]
fn a_native_swallows_a_retry() {
    let mut k = kit("retry");
    declare(&mut k, false);
    k.code(
        "fn $late lambda @3:0 suspending ($gives_int.env borrow) -> ($int)
           r0: ref $gives_int.env
           r1: $duration
           r2: $int
         b0:
           r1 = const $ms10
           call_native_wait $sleep, <>, (r1) @3:1
           r2 = const $0
           call_native $hiccups, <>, (r2) @3:2
           return (r2)",
    );
    k.value_of("late", "$gives_int.env");
    begin(
        &mut k,
        "$int",
        "r1: ref $gives_int
         r2: $int",
        "b0:
           r1 = const $late_value
           r2 = call_native_wait $swallows, <-> $int>, (r1) @2:1
           return (r2)",
    );
    let w = World::with_records(k, &[&RECORDS, &of_turns(), &OTHERS, &UNMARKED]);
    let out = w.undisturbed();
    assert_eq!(out.said, ["hiccup"]);
    if cfg!(debug_assertions) {
        assert!(out.end.contains("m_swallows"), "{}", out.end);
        assert!(out.end.contains("after a signal"), "{}", out.end);
    } else {
        assert_eq!(out.end, "0");
    }
}

/// A native can get past a `Retry` of its function value, and past nothing else.
/// In deferred code after a cancellation the task goes on unwinding by that,
/// whether the native has got past a `Retry` there or not, so a debug build has
/// nothing to object to. Another signal is one that the native keeps to itself.
#[test]
fn a_native_calls_again_after_a_signal() {
    for (kind, cancelled, says, end) in [
        (0, false, "goes on: true", "5"),
        (0, true, "goes on: false", "signal Cancel"),
        (1, false, "goes on: false", "5"),
        (1, true, "goes on: false", "signal Cancel"),
    ] {
        if cfg!(miri) && (kind, cancelled) == (1, true) {
            // What a debug build has to say is a panic in deferred code. The
            // signal that was caught is in its register, and is lost with it
            // (the notes of `ryo_vm::interp`): Miri reports that.
            continue;
        }
        let mut k = kit("again");
        declare(&mut k, false);
        k.code(&format!(
            "fn $flaky lambda @3:0 suspending ($gives_int.env borrow) -> ($int)
               r0: ref $gives_int.env
               r1: $int
             b0:
               r1 = const ${kind}
               call_native $hiccups, <>, (r1) @3:1
               r1 = const $5
               return (r1)"
        ));
        k.value_of("flaky", "$gives_int.env");
        begin(
            &mut k,
            "$int",
            "r1: ref $gives_int
             r2: $duration
             r3: $int
             r4: ref $str
             r5: own failure
             h0: cleanup b1 r5",
            "b0:
               r1 = const $flaky_value
               r2 = const $ms10
               r4 = const $\"end\"
               call_native_wait $sleep, <>, (r2) @2:1 h0
               r3 = call_native_wait $insists, <-> $int>, (r1) @2:2
               call_native $say, <>, (r4) @2:3
               return (r3)
             b1:
               r3 = call_native_wait $insists, <-> $int>, (r1) @2:4
               call_native $say, <>, (r4) @2:5
               rethrow r5 @2:6",
        );
        let w = World::with_records(k, &[&RECORDS, &of_turns(), &OTHERS, &UNMARKED]);
        let sim = w.sim();
        if cancelled {
            sim.raise("1", Point::InWait(1), Cancel);
        }
        let out = w.run(&sim, &Setup::default());
        let what = format!("{kind}, cancelled: {cancelled}: {}", out.end);
        if kind != 0 && cfg!(debug_assertions) {
            assert!(out.end.contains("m_insists"), "{what}");
            assert!(out.end.contains("after a signal"), "{what}");
            assert_eq!(out.said, ["hiccup", says], "{what}");
        } else {
            assert_eq!(out.end, end, "{what}");
            assert_eq!(out.said, ["hiccup", says, "end"], "{what}");
            assert_eq!((w.waits(), w.left.get()), (waits(1, 0), (0, 0)), "{what}");
        }
    }
}

/// A native that updates its receiver and gives a value besides cannot wait,
/// not for a function value either. The receiver is given up.
#[test]
fn an_updating_native_waits() {
    let mut k = kit("updating");
    declare(&mut k, false);
    sleeps(&mut k);
    k.list("two", "$strs", "$\"a\", $\"b\"");
    begin(
        &mut k,
        "$int",
        "r1: ref $gives_int
         r2: ref $strs
         r3: own $strs
         r4: own $strs
         r5: $int",
        "b0:
           r1 = const $sleeps_value
           r2 = const $two
           r3 = retain r2
           r4, r5 = call_native $updates_and_calls, <-> $strs & $int>, (move r3, r1) @2:1
           release r4
           return (r5)",
    );
    let w = World::with_records(k, &[&RECORDS, &of_turns(), &OTHERS, &UNMARKED]);
    let out = w.undisturbed();
    assert!(out.end.starts_with("fault internal"), "{}", out.end);
    assert_eq!((w.waits(), w.left.get()), (waits(1, 0), (0, 0)));
}
