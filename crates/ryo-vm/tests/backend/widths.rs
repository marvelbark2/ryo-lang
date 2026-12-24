//! Calls of natives by the number of their words: fewer than fit on the stack
//! of the interpreter, as many, and more, with what comes before and after.

use std::time::Duration;

use ryo_ir::lir::abi::{NativeDecl, NativeParam, ResultShape as Gives, SlotType, ValueOf as Takes};
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::TyRef;
use ryo_rt::abi::{
    Args, CallArg, Called, Completion, FaultKind, NativeFn, Param, ResultShape, Status, Value,
};
use ryo_rt::layout::{Scalar, ScalarKind, Slot};
use ryo_vm::native::Record;

use crate::interp_cases::Kit;
use crate::on_task::{RECORDS, World, begin, kit, native, of_turns};

const INT: Slot = Slot::scalar(ScalarKind::Int);
const P: Param = Param::new(INT);
const GIVES: ResultShape = ResultShape::Value(INT);

/// The arguments from `from` on, read as the digits of a number.
fn digits(args: &Args<'_, '_>, from: usize, to: usize) -> i64 {
    (from..to).fold(0, |n, i| n * 10 + args.int(i))
}

native! { Six(&[P; 6]) -> GIVES, |_cx, args, out| { out.put_int(digits(args, 0, 6)).unwrap(); Status::Done } }
native! { Seven(&[P; 7]) -> GIVES, |_cx, args, out| { out.put_int(digits(args, 0, 7)).unwrap(); Status::Done } }
native! { Eight(&[P; 8]) -> GIVES, |_cx, args, out| { out.put_int(digits(args, 0, 8)).unwrap(); Status::Done } }
native! { Nine(&[P; 9]) -> GIVES, |_cx, args, out| { out.put_int(digits(args, 0, 9)).unwrap(); Status::Done } }

native! {
    /// The digits of nine, after a wait.
    Later(&[P; 9]) -> GIVES, |cx, args, _out| {
        let n = digits(args, 0, 9);
        let nap = cx.task().unwrap().sleep(Duration::from_millis(1));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Ready(Value::Scalar(Scalar::Int(n)))
        }))
    }
}

native! { Fails(&[P]) -> GIVES, |cx, _args, _out| cx.fault(FaultKind::Index, "few") }
native! { FailsWide(&[P; 9]) -> GIVES, |cx, _args, _out| cx.fault(FaultKind::Index, "many") }

native! {
    /// Calls a function value, and adds what it gives to its own digits, which
    /// it reads after that.
    Calls(&[Param::new(Slot::REF), P, P, P, P, P, P, P, P]) -> GIVES, |cx, args, out| {
        let f = args.own(0).unwrap();
        let Called::Done(Value::Scalar(Scalar::Int(n))) =
            cx.call_fn(CallArg::owned(&f), &[]).unwrap()
        else {
            panic!("it gives an `int` at once")
        };
        out.put_int(digits(args, 1, 9) + n).unwrap();
        Status::Done
    }
}

static OWN: [Record; 8] = [
    Record::new(NativeFn::new::<Six>("w_six"), false),
    Record::new(NativeFn::new::<Seven>("w_seven"), false),
    Record::new(NativeFn::new::<Eight>("w_eight"), false),
    Record::new(NativeFn::new::<Nine>("w_nine"), false),
    Record::new(NativeFn::new::<Later>("w_later"), true),
    Record::new(NativeFn::new::<Fails>("w_fails"), false),
    Record::new(NativeFn::new::<FailsWide>("w_fails_wide"), false),
    Record::new(NativeFn::new::<Calls>("w_calls"), false),
];

fn declared() -> Kit {
    let mut k = kit("widths");
    let f = k.ty_ref("$gives_int").ty;
    for (name, function, ints, waits) in [
        ("six", false, 6, false),
        ("seven", false, 7, false),
        ("eight", false, 8, false),
        ("nine", false, 9, false),
        ("later", false, 9, true),
        ("fails", false, 1, false),
        ("fails_wide", false, 9, false),
        ("calls", true, 8, false),
    ] {
        let params = function.then_some(f).into_iter();
        let params = params.chain(std::iter::repeat_n(TypeId::INT, ints));
        let decl = NativeDecl {
            symbol: format!("w_{name}").into(),
            params: params
                .map(|t| NativeParam::ordinary(Takes::fixed(t)))
                .collect(),
            result: Gives::Value(SlotType::Fixed(TyRef::of(TypeId::INT))),
            waits,
        };
        k.native(name, decl);
    }
    k
}

fn world(k: Kit) -> World {
    World::with_records(k, &[&RECORDS, &of_turns(), &OWN])
}

/// Every argument arrives at its place and the result at its own, for 7 words
/// up to 10 and after a wait. A function value that is made after a wide call
/// has its own captures only, and a native that calls it still has its words.
#[test]
fn every_word_arrives() {
    let mut k = declared();
    k.env("adds", "$gives_int", &[("n", "$int"), ("m", "$int")]);
    k.code(
        "fn $wide lambda @5:0 suspending ($adds borrow) -> ($int)
           r0: ref $adds
           r1: $int
           r2: $int
           r3: $int
         b0:
           r1 = field_get r0, .0
           r2 = field_get r0, .1
           r3 = call_native $nine, <-> $int>, (r2, r2, r2, r2, r2, r2, r2, r2, r2) @5:1
           r3 = int_add r3, r1 @5:2
           return (r3)",
    );
    let calls = [
        ("call_native $six", "r1, r2, r3, r4, r5, r6"),
        ("call_native $seven", "r1, r2, r3, r4, r5, r6, r7"),
        ("call_native $eight", "r1, r2, r3, r4, r5, r6, r7, r8"),
        ("call_native $nine", "r1, r2, r3, r4, r5, r6, r7, r8, r9"),
        (
            "call_native_wait $later",
            "r9, r8, r7, r6, r5, r4, r3, r2, r1",
        ),
        (
            "call_native_wait $calls",
            "r30, r1, r2, r3, r4, r5, r6, r7, r8",
        ),
        ("call_native $seven", "r1, r2, r3, r4, r5, r6, r7"),
    ];
    let mut registers = String::new();
    let mut code = String::from("b0:\n");
    for r in 1..10 {
        registers += &format!("r{r}: $int\n");
        code += &format!("r{r} = const ${r}\n");
    }
    for (i, (call, args)) in calls.iter().enumerate() {
        let (n, text) = (10 + i, 20 + i);
        if i == 5 {
            code += &format!("r30 = new_closure $wide, $adds, (r{}, r1)\n", n - 9);
        }
        code += &format!("r{n} = {call}, <-> $int>, ({args}) @2:{n}\n");
        code += &format!("r{text} = text_build [r{n}] @3:{n}\n");
        code += &format!("call_native $say, <>, (r{text}) @4:{n}\nrelease r{text}\n");
    }
    code += "release r30\nreturn (r1)";
    for r in 10..20 {
        registers += &format!("r{r}: $int\n");
    }
    for r in 20..30 {
        registers += &format!("r{r}: own $str\n");
    }
    registers += "r30: own $adds";
    begin(&mut k, "$int", &registers, &code);
    let w = world(k);
    let out = w.undisturbed();
    let said = [
        "123456".to_owned(),
        "1234567".to_owned(),
        "12345678".to_owned(),
        "123456789".to_owned(),
        "987654321".to_owned(),
        (12_345_678 + 111_111_111 + 6).to_string(),
        "1234567".to_owned(),
    ];
    assert_eq!((out.end.as_str(), &out.said[..]), ("1", &said[..]));
    assert_eq!(w.left.get(), (0, 0));
}

/// A function value that is made right after a call with more words than fit on
/// the stack: nothing of the call is left in the buffer that both use.
#[test]
fn a_function_value_after_a_wide_call() {
    let mut k = declared();
    k.env("adds", "$gives_int", &[("n", "$int")]);
    k.code(
        "fn $one lambda @5:0 suspending ($adds borrow) -> ($int)
           r0: ref $adds
           r1: $int
         b0:
           r1 = field_get r0, .0
           return (r1)",
    );
    begin(
        &mut k,
        "$int",
        "r1: $int
         r2: $int
         r3: own $adds",
        "b0:
           r1 = const $4
           r2 = call_native $nine, <-> $int>, (r1, r1, r1, r1, r1, r1, r1, r1, r1) @2:1
           r3 = new_closure $one, $adds, (r2)
           r2 = call_value r3, () @2:2
           release r3
           return (r2)",
    );
    let w = world(k);
    assert_eq!(w.undisturbed().end, "444444444");
    assert_eq!(w.left.get(), (0, 0));
}

/// A native that fails gives back what it was called with, few words or many:
/// the handler reads its own registers, and a function value that is made there
/// has its own captures only.
#[test]
fn a_function_value_after_a_failure() {
    for (call, args) in [
        ("fails", "r1"),
        ("fails_wide", "r1, r1, r1, r1, r1, r1, r1, r1, r1"),
    ] {
        let mut k = declared();
        k.env("adds", "$gives_int", &[("n", "$int")]);
        k.code(
            "fn $one lambda @5:0 suspending ($adds borrow) -> ($int)
               r0: ref $adds
               r1: $int
             b0:
               r1 = field_get r0, .0
               return (r1)",
        );
        begin(
            &mut k,
            "$int",
            "r1: $int
             r2: $int
             r3: own failure
             r4: own $adds
             h0: catch faults b1 r3",
            &format!(
                "b0:
                   r1 = const $3
                   r2 = call_native ${call}, <-> $int>, ({args}) @2:1 h0
                   return (r2)
                 b1:
                   release r3
                   r4 = new_closure $one, $adds, (r1)
                   r2 = call_value r4, () @2:2
                   release r4
                   return (r2)"
            ),
        );
        let w = world(k);
        assert_eq!(w.undisturbed().end, "3", "{call}");
        assert_eq!(w.left.get(), (0, 0), "{call}");
    }
}
