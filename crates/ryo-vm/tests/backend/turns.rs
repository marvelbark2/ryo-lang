//! What a turn has for all of its code: its contexts, and the atoms of the
//! program, which other turns have too.

use ryo_ir::lir::abi::{NativeDecl, NativeParam, ResultShape, SlotType, TypeArg, ValueOf};
use ryo_ir::lir::id::TypeId;
use ryo_ir::lir::ty::{Kind, OpaqueClass, Ret, TyRef};
use ryo_rt::abi::SignalKind::Cancel;
use ryo_rt::task::testing::{Point, every_order};

use crate::drops::drop_at_each_wait;
use crate::on_task::{Setup, World, begin, kit, ms, waits};

/// Two branches that read one context twice each. Its body says so, sleeps for
/// 10 ms and does `end`. An error is caught, and the context read again.
fn contexts(end: &str) -> World {
    let mut k = kit("contexts");
    k.code(&format!(
        "fn $body context @5:0 suspending () -> ($int)
           r0: $int
           r1: ref $str
           r2: $duration
           r3: own $other
         b0:
           r1 = const $\"computes\"
           call_native $say, <>, (r1) @5:1
           r2 = const $ms10
           call_native_wait $sleep, <>, (r2) @5:2
           {end}"
    ));
    k.context("ctx", "$int", Some("body"));
    k.code(
        "fn $reads lambda @3:0 suspending ($gives_int.env borrow) -> ($int)
           r0: ref $gives_int.env
           r1: $int
           r2: $int
           r3: own failure
           r4: ref $str
           h0: catch b1 r3
         b0:
           r1 = context_get_wait $ctx @3:1 h0
           r2 = context_get_wait $ctx @3:2 h0
           r1 = int_add r1, r2 @3:3
           return (r1)
         b1:
           release r3
           r4 = const $\"caught\"
           call_native $say, <>, (r4) @3:4
           r1 = context_get_wait $ctx @3:5
           return (r1)",
    );
    k.value_of("reads", "$gives_int.env");
    begin(
        &mut k,
        "$int",
        "r1: ref $gives_int
         r2: $int
         r3: $int",
        "b0:
           r1 = const $reads_value
           parallel [r2 = r1, r3 = r1] @2:1
           r2 = int_add r2, r3 @2:2
           return (r2)",
    );
    World::new(k)
}

/// One branch computes it, and the other waits for that.
#[test]
fn two_branches_share_a_context() {
    let w = contexts("r0 = const $7\n return (r0)");
    let orders = every_order(1_000, |orders| {
        let sim = w.sim_with(orders, |b| b);
        let out = w.run(&sim, &Setup::default());
        assert_eq!(
            (out.end.as_str(), out.said),
            ("28", vec!["computes".into()])
        );
        assert_eq!((sim.elapsed(), w.left.get()), (ms(10), (0, 0)));
        // The sleep, the other branch, and the group.
        assert_eq!(w.waits().futures, 3);
    });
    assert!(orders > 1);
    assert!(drop_at_each_wait(&w, &Setup::default(), 100) >= 2);
}

/// The first branch catches the error and reads again. It gets the same error,
/// whose body does not run again, and fails with it. The other one is stopped.
#[test]
fn a_context_fails_once() {
    let w = contexts("r3 = new_object $other, {}\n throw r3 @5:3");
    let out = w.undisturbed();
    assert_eq!(out.end, "error other");
    assert_eq!(out.said, ["computes", "caught"]);
    assert_eq!(out.traces[0], "error other at reads:3:5");
    drop_at_each_wait(&w, &Setup::default(), 100);
}

/// A signal ends the computation of a context. No value and no failure comes of
/// that, so nothing is held.
#[test]
fn a_context_is_stopped() {
    let w = contexts("r0 = const $7\n return (r0)");
    let sim = w.sim();
    sim.raise("1.0", Point::InWait(1), Cancel);
    let out = w.run(&sim, &Setup::default());
    assert_eq!((out.end.as_str(), w.left.get()), ("signal Cancel", (0, 0)));
    assert!(out.recorded.is_empty() && !out.said.contains(&"caught".into()));
}

/// Two branches update one atom, by functions that yield in the middle, so
/// that each finds another value than the one that it began with.
fn counter() -> World {
    let mut k = kit("counter");
    let int = TyRef::of(TypeId::INT);
    let class = OpaqueClass::Function;
    let atom = k.ty("atom", Kind::Opaque { class });
    let step = Kind::Function {
        params: [int].into(),
        result: Ret::Value(int),
    };
    let step = k.ty("step", step);
    k.env("adds", "$step", &[("n", "$int")]);
    let held = TypeArg::new(0);
    let of = |t: TypeId| NativeParam::ordinary(ValueOf::fixed(t));
    let arg = NativeParam::ordinary(ValueOf::Arg(held));
    let made = ResultShape::Value(SlotType::Fixed(TyRef::of(atom)));
    for (name, params, result) in [
        ("atom", vec![arg], made),
        ("get", vec![of(atom)], ResultShape::Arg(held)),
        ("set", vec![of(atom), arg], ResultShape::Void),
        ("update", vec![of(atom), of(step)], ResultShape::Arg(held)),
    ] {
        let decl = NativeDecl {
            symbol: format!("std_turns_app_{name}").into(),
            params: params.into(),
            result,
            waits: false,
        };
        k.native(&format!("app_{name}"), decl);
    }
    k.code(
        "fn $first let @7:0 direct () -> ($atom)
           r0: $int
           r1: own $atom
         b0:
           r0 = const $4
           r1 = call_native $app_atom, <$int -> $atom>, (r0) @7:1
           r0 = const $5
           call_native $app_set, <$int>, (r1, r0) @7:2
           return (r1)
         fn $plus lambda @6:0 suspending ($adds borrow, $int borrow) -> ($int)
           r0: ref $adds
           r1: $int
           r2: $int
           r3: $int
           r4: $int
           r5: $bool
         b0:
           r2 = field_get r0, .0
           r3 = const $0
           r4 = const $1
           jump b1
         b1:
           r5 = lt r3, r2
           branch r5, b2, b3
         b2:
           signal_check deliver @6:1
           r3 = int_add r3, r4 @6:2
           r1 = int_add r1, r4 @6:3
           jump b1
         b3:
           return (r1)",
    );
    k.top_let("counter", "$atom", "first");
    for (name, line, n) in [("one", 3, 10), ("two", 4, 7)] {
        k.code(&format!(
            "fn ${name} lambda @{line}:0 suspending ($gives_int.env borrow) -> ($int)
               r0: ref $gives_int.env
               r1: ref $atom
               r2: $int
               r3: own $adds
             b0:
               r1 = let_get $counter
               r2 = const ${n}
               r3 = new_closure $plus, $adds, (r2)
               r2 = call_native_wait $app_update, <$int -> $int>, (r1, r3) @{line}:1
               release r3
               return (r2)"
        ));
        k.value_of(name, "$gives_int.env");
    }
    begin(
        &mut k,
        "$int",
        "r1: ref $gives_int
         r2: ref $gives_int
         r3: $int
         r4: $int
         r5: ref $atom",
        "b0:
           r1 = const $one_value
           r2 = const $two_value
           parallel [r3 = r1, r4 = r2] @2:1
           r5 = let_get $counter
           r3 = call_native $app_get, <$int -> $int>, (r5) @2:2
           return (r3)",
    );
    World::new(k)
}

#[test]
fn an_update_begins_again() {
    let w = counter();
    // It holds what the turns before have left.
    for (turns, budget) in [(1, 100), (2, 2), (3, 3)] {
        let sim = w.sim_of(budget);
        let out = w.run(&sim, &Setup::default());
        assert_eq!(out.end, (5 + turns * 17).to_string());
        assert_eq!((w.left.get(), out.recorded.len()), ((0, 0), 0));
        let yields = w.waits().yields;
        assert_eq!(yields > 0, budget < 100, "{yields}");
        // One of them has begun again, with the value of the other.
        assert!(budget == 100 || yields > (10 + 7) / budget, "{yields}");
    }
    assert!(drop_at_each_wait(&w, &Setup::default(), 2) > 4);
}

/// The yield of a check, of either mode, with an object in a register.
#[test]
fn a_turn_is_dropped_in_a_yield() {
    for mode in ["deliver", "hold"] {
        let mut k = kit("yields");
        begin(
            &mut k,
            "",
            "r1: ref $str
             r2: own $str",
            &format!(
                "b0:
                   r1 = const $\"a\"
                   r2 = text_build [r1, r1] @2:1
                   signal_check {mode} @2:2
                   signal_check {mode} @2:3
                   call_native $say, <>, (r2) @2:4
                   release r2
                   return ()"
            ),
        );
        let w = World::new(k);
        assert_eq!(drop_at_each_wait(&w, &Setup::default(), 1), 2, "{mode}");
        assert_eq!(w.run(&w.sim_of(1), &Setup::default()).said, ["aa"]);
        assert_eq!(w.waits(), waits(0, 2));
    }
}
