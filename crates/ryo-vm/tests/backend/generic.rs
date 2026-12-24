//! Calls of natives whose type arguments, receiver and value come with the
//! call.

use std::time::Duration;

use ryo_ir::image::ConstValue;
use ryo_ir::lir::abi::{
    NativeDecl, NativeParam, ParamForm, ResultShape as Gives, TypeArg as Arg, ValueOf as Takes,
};
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::{Kind, TyRef};
use ryo_rt::abi::{
    CallArg, Called, Callee, Completion, Failure, NativeCx, NativeFn, Param, ResultShape, Results,
    Status, TypeArg, Value, ValueOf,
};
use ryo_rt::coll::ListMut;
use ryo_rt::layout::{Scalar, ScalarKind, Slot};
use ryo_vm::native::Record;

use crate::interp_cases::Kit;
use crate::on_task::{RECORDS, Says, World, begin, kit, native, of_turns, waits};

const T: TypeArg = TypeArg::new(0);
const U: TypeArg = TypeArg::new(1);

native! {
    /// `fn second<T, U>(a: T, b: U) -> U`.
    Second(&[Param::of(T), Param::of(U)]) -> ResultShape::Arg(U), |_cx, args, out| {
        out.put_value(args.value(1)).unwrap();
        Status::Done
    }
}

native! {
    /// The same after a wait, from its last step.
    SecondLater(&[Param::of(T), Param::of(U)]) -> ResultShape::Arg(U), |cx, args, _out| {
        later(cx, args.value(1))
    }
}

/// Waits, and gives `v` when that is over.
fn later<'r>(cx: &mut NativeCx<'_, 'r>, v: Value<'r>) -> Status {
    let types = cx.type_args().to_vec();
    let nap = cx.task().unwrap().sleep(Duration::from_millis(1));
    cx.wait(Box::pin(async move {
        nap.await;
        Completion::Finish(Box::new(move |cx, out| {
            assert_eq!(cx.type_args(), types);
            out.put_value(v).unwrap();
            Status::Done
        }))
    }))
}

/// A parameter for each of five type arguments.
const FIVE: [Param; 5] = [
    Param::of(T),
    Param::of(U),
    Param::of(TypeArg::new(2)),
    Param::of(TypeArg::new(3)),
    Param::of(FIFTH),
];
const FIFTH: TypeArg = TypeArg::new(4);

native! {
    /// Gives the last one.
    Fifth(&FIVE) -> ResultShape::Arg(FIFTH), |cx, args, out| {
        assert_eq!(cx.type_args().len(), 5);
        out.put_value(args.value(4)).unwrap();
        Status::Done
    }
}

native! {
    /// The same after a wait.
    FifthLater(&FIVE) -> ResultShape::Arg(FIFTH), |cx, args, _out| later(cx, args.value(4))
}

native! {
    /// `fn take_last<T>(var xs: [T]) -> T?`: null for a list without elements.
    TakeLast(&[Param::receiver()]) -> ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(0))),
    |cx, args, out| {
        let mut list = args.take(0).unwrap();
        let last = ListMut::of(cx, &mut list).and_then(|mut l| l.pop(cx));
        match last {
            Ok(last) => {
                out.put_updated(list, last.unwrap_or(Value::Null)).unwrap();
                Status::Done
            }
            Err(e) => cx.fail(Failure::Fault(e.fault())),
        }
    }
}

native! {
    /// `fn show<T>(v: T) -> void`: says a text, an `int` or that there is none.
    Show(&[Param::of(T)]) -> ResultShape::Void, |cx, args, _out| {
        let what = match args.value(0) {
            Value::Null => "null".to_owned(),
            Value::Scalar(Scalar::Int(n)) => n.to_string(),
            Value::Obj(o) => o.val().str().unwrap().to_owned(),
            other => panic!("{other:?}"),
        };
        cx.service::<Says>().unwrap().say(what);
        Status::Done
    }
}

native! {
    /// `fn twice<T>(f: () -> T) -> T`: calls it twice, and gives the second one.
    Twice(&[Param::block()]) -> ResultShape::Arg(T), |cx, args, out| {
        let f = Callee::new(cx, args.own(0).unwrap()).unwrap();
        calls(cx, out, f, 2)
    }
}

fn calls<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    f: Callee<'r>,
    left: u32,
) -> Status {
    let called = f.call(cx, &[] as &[CallArg<'_, 'r>]).unwrap();
    went(cx, out, f, left, called)
}

/// Goes on after a call, of which `left` have not ended before it.
fn went<'r>(
    cx: &mut NativeCx<'_, 'r>,
    out: &mut Results<'_, 'r>,
    f: Callee<'r>,
    left: u32,
    called: Called<'r>,
) -> Status {
    match called {
        Called::Done(_) if left > 1 => calls(cx, out, f, left - 1),
        Called::Done(v) => {
            out.put_value(v).unwrap();
            Status::Done
        }
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(move |cx, out| {
                let called = cx.resume(resumed);
                went(cx, out, f, left, called)
            }))
        })),
    }
}

native! {
    /// `fn remove_at<T>(var xs: [T], i: int) -> T`.
    RemoveAt(&[Param::receiver(), Param::new(Slot::scalar(ScalarKind::Int))])
        -> ResultShape::ReceiverAnd(ValueOf::Arg(T)),
    |cx, args, out| {
        let mut list = args.take(0).unwrap();
        let taken = ListMut::of(cx, &mut list).and_then(|mut l| l.remove_at(cx, args.int(1)));
        match taken {
            Ok(item) => {
                out.put_updated(list, item).unwrap();
                Status::Done
            }
            Err(e) => cx.fail(Failure::Fault(e.fault())),
        }
    }
}

static OWN: [Record; 8] = [
    Record::new(NativeFn::new::<Second>("g_second"), false),
    Record::new(NativeFn::new::<SecondLater>("g_second_later"), true),
    Record::new(NativeFn::new::<Twice>("g_twice"), false),
    Record::new(NativeFn::new::<RemoveAt>("g_remove_at"), false),
    Record::new(NativeFn::new::<TakeLast>("g_take_last"), false),
    Record::new(NativeFn::new::<Show>("g_show"), false),
    Record::new(NativeFn::new::<Fifth>("g_fifth"), false),
    Record::new(NativeFn::new::<FifthLater>("g_fifth_later"), true),
];

fn declare(k: &mut Kit) {
    let (t, u) = (Arg::new(0), Arg::new(1));
    let arg = |a| NativeParam::ordinary(Takes::Arg(a));
    let pair = || vec![arg(t), arg(u)];
    let block = NativeParam::of_form(ParamForm::Block);
    let int = NativeParam::ordinary(Takes::fixed(TypeId::INT));
    let updated = Gives::ReceiverAnd(Takes::Arg(t));
    let last = Gives::ReceiverAnd(Takes::Arg(Arg::nullable(0)));
    let five = || (0..5).map(|n| arg(Arg::new(n))).collect::<Vec<_>>();
    for (name, params, result, waits) in [
        ("second", pair(), Gives::Arg(u), false),
        ("second_later", pair(), Gives::Arg(u), true),
        ("twice", vec![block], Gives::Arg(t), false),
        (
            "remove_at",
            vec![NativeParam::RECEIVER, int],
            updated,
            false,
        ),
        ("take_last", vec![NativeParam::RECEIVER], last, false),
        ("show", vec![arg(t)], Gives::Void, false),
        ("fifth", five(), Gives::Arg(Arg::new(4)), false),
        ("fifth_later", five(), Gives::Arg(Arg::new(4)), true),
    ] {
        let decl = NativeDecl {
            symbol: format!("g_{name}").into(),
            params: params.into(),
            result,
            waits,
        };
        k.native(name, decl);
    }
}

fn world(k: Kit) -> World {
    World::with_records(k, &[&RECORDS, &of_turns(), &OWN])
}

/// Types of one word, of two, and of an object: the place of the second
/// argument depends on the first type, and the result on the second.
#[test]
fn two_type_arguments() {
    for (call, made) in [
        ("call_native $second,", 0),
        ("call_native_wait $second_later,", 1),
    ] {
        let mut k = kit("second");
        declare(&mut k);
        // More than one word of it is not zero.
        k.constant("big", TypeId::DECIMAL, ConstValue::Decimal(5 << 70));
        begin(
            &mut k,
            "$int",
            "r1: $int
             r2: ref $str
             r3: $decimal
             r4: own $str
             r5: $decimal
             r6: $int
             r7: own $str",
            &format!(
                "b0:
                   r1 = const $7
                   r2 = const $\"a text\"
                   r3 = const $big
                   r4 = {call} <$int, $str -> $str>, (r1, r2) @2:1
                   call_native $say, <>, (r4) @2:2
                   r5 = {call} <$str, $decimal -> $decimal>, (r4, r3) @2:3
                   r6 = {call} <$decimal, $int -> $int>, (r5, r1) @2:4
                   r7 = {call} <$decimal, $str -> $str>, (r5, r4) @2:5
                   call_native $say, <>, (r7) @2:6
                   release r4
                   release r7
                   return (r6)"
            ),
        );
        let w = world(k);
        let out = w.undisturbed();
        assert_eq!(
            (out.end.as_str(), out.said),
            ("7", vec!["a text".into(), "a text".into()])
        );
        assert_eq!(
            (w.waits(), w.left.get()),
            (waits(4 * made, 0), (0, 0)),
            "{call}"
        );
    }
}

/// More type arguments than most natives have: the place of the last argument is
/// behind values of four types, and its type is that of the result.
#[test]
fn five_type_arguments() {
    for (call, made) in [
        ("call_native $fifth,", 0),
        ("call_native_wait $fifth_later,", 1),
    ] {
        let mut k = kit("fifth");
        declare(&mut k);
        k.constant("big", TypeId::DECIMAL, ConstValue::Decimal(3 << 66));
        k.constant("none", TyRef::nullable(TypeId::INT), ConstValue::Null);
        begin(
            &mut k,
            "$int",
            "r1: $int
             r2: ref $str
             r3: $decimal
             r4: $int?
             r5: own $str
             r6: $int",
            &format!(
                "b0:
                   r1 = const $11
                   r2 = const $\"the last\"
                   r3 = const $big
                   r4 = const $none
                   r5 = {call} <$decimal, $int, $int?, $decimal, $str -> $str>, \
                        (r3, r1, r4, r3, r2) @2:1
                   call_native $say, <>, (r5) @2:2
                   r6 = {call} <$str, $int?, $decimal, $str, $int -> $int>, \
                        (r5, r4, r3, r2, r1) @2:3
                   release r5
                   return (r6)"
            ),
        );
        let w = world(k);
        let out = w.undisturbed();
        assert_eq!(
            (out.end.as_str(), out.said),
            ("11", vec!["the last".into()])
        );
        assert_eq!(
            (w.waits(), w.left.get()),
            (waits(2 * made, 0), (0, 0)),
            "{call}"
        );
    }
}

/// `void` for a type argument is a result without a word, at once and in a last
/// step.
#[test]
fn a_type_argument_is_void() {
    for sleeps in [false, true] {
        let mut k = kit("void");
        declare(&mut k);
        let sleep = match sleeps {
            true => "call_native_wait $sleep, <>, (r1) @3:1",
            false => "",
        };
        k.code(&format!(
            "fn $nothing lambda @3:0 suspending ($gives_none.env borrow) -> ()
               r0: ref $gives_none.env
               r1: $duration
               r2: ref $str
             b0:
               r1 = const $ms1
               r2 = const $\"none\"
               {sleep}
               call_native $say, <>, (r2) @3:2
               return ()
             fn $eight lambda @4:0 suspending ($gives_int.env borrow) -> ($int)
               r0: ref $gives_int.env
               r1: $duration
               r2: $int
             b0:
               r1 = const $ms1
               {sleep}
               r2 = const $8
               return (r2)"
        ));
        k.value_of("nothing", "$gives_none.env");
        k.value_of("eight", "$gives_int.env");
        begin(
            &mut k,
            "$int",
            "r1: ref $gives_none
             r2: ref $gives_int
             r3: $int",
            "b0:
               r1 = const $nothing_value
               r2 = const $eight_value
               call_native_wait $twice, <void>, (r1) @2:1
               r3 = call_native_wait $twice, <$int -> $int>, (r2) @2:2
               return (r3)",
        );
        let w = world(k);
        let out = w.undisturbed();
        assert_eq!(
            (out.end.as_str(), out.said),
            ("8", vec!["none".into(), "none".into()])
        );
        let made = if sleeps { 8 } else { 0 };
        assert_eq!((w.waits(), w.left.get()), (waits(made, 0), (0, 0)));
    }
}

/// What an updating native gives beside its receiver can be null: as an element
/// that is, and because there is none.
#[test]
fn an_updating_native_gives_null() {
    for (elem, own, one, gives_up) in [
        (TypeId::INT, "", ConstValue::Int(6), ""),
        (
            TypeId::STR,
            "own ",
            ConstValue::Str("six".into()),
            "release",
        ),
    ] {
        let mut k = kit("null");
        declare(&mut k);
        let elem = TyRef::nullable(elem);
        k.ty("maybe", Kind::List { elem });
        k.constant("six", elem, one);
        k.constant("none", elem, ConstValue::Null);
        k.list("both", "$maybe", "$six, $none");
        let name = if own.is_empty() { "$int?" } else { "$str?" };
        // From the end of the list: null, the value, and nothing more.
        let mut steps = String::new();
        for n in 0..3 {
            let (from, to, v) = (2 + n, 3 + n, 6 + n);
            steps.push_str(&format!(
                "r{to}, r{v} = call_native $take_last, <{name} -> $maybe & {name}>, \
                 (move r{from}) @2:{from}
                 call_native $show, <{name}>, (r{v}) @3:{from}\n"
            ));
            if !gives_up.is_empty() {
                steps.push_str(&format!("{gives_up} r{v}\n"));
            }
        }
        begin(
            &mut k,
            "",
            &format!(
                "r1: ref $maybe
                 r2: own $maybe
                 r3: own $maybe
                 r4: own $maybe
                 r5: own $maybe
                 r6: {own}{name}
                 r7: {own}{name}
                 r8: {own}{name}"
            ),
            &format!("b0:\n r1 = const $both\n r2 = retain r1\n {steps} release r5\n return ()"),
        );
        let w = world(k);
        let out = w.undisturbed();
        let value = if own.is_empty() { "6" } else { "six" };
        assert_eq!(
            (out.end.as_str(), out.said),
            (
                "nothing",
                ["null", value, "null"].map(String::from).to_vec()
            ),
            "{name}"
        );
        assert_eq!((w.waits(), w.left.get()), (waits(0, 0), (0, 0)), "{name}");
    }
}

/// The count of a receiver goes with the call, also with one that fails; the
/// one that stays behind is the only one then, and is updated in its place.
#[test]
fn a_receiver_is_given_away() {
    let mut k = kit("receiver");
    declare(&mut k);
    k.list("three", "$strs", "$\"a\", $\"b\", $\"c\"");
    begin(
        &mut k,
        "$int",
        "r1: ref $strs
         r2: own $strs
         r3: own $strs
         r4: own $str
         r5: $int
         r6: own $strs
         r7: own $strs
         r8: own $str
         r9: own failure
         r10: $int
         h0: catch faults b1 r9",
        "b0:
           r1 = const $three
           r2 = retain r1
           r5 = const $0
           r3, r4 = call_native $remove_at, <$str -> $strs & $str>, (move r2, r5) @2:1
           call_native $say, <>, (r4) @2:2
           release r4
           r6 = retain r3
           call_native $holders, <>, (r3, r3) @2:6
           r10 = const $5
           r7, r8 = call_native $remove_at, <$str -> $strs & $str>, (move r6, r10) @2:3 h0
           release r7
           release r8
           release r3
           return (r5)
         b1:
           release r9
           call_native $holders, <>, (r3, r3) @2:7
           r7, r8 = call_native $remove_at, <$str -> $strs & $str>, (move r3, r5) @2:4
           call_native $say, <>, (r8) @2:5
           release r7
           release r8
           return (r10)",
    );
    let w = world(k);
    let out = w.undisturbed();
    assert_eq!(
        (out.end.as_str(), out.said),
        (
            "5",
            // Two hold the list before the call that fails, and one after it.
            ["a", "2 2", "1 1", "b"].map(String::from).to_vec()
        )
    );
    assert_eq!((w.waits(), w.left.get()), (waits(0, 0), (0, 0)));
}
