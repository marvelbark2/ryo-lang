//! Natives, function values, loops and branches in a turn, and the signals that
//! come meanwhile.

use std::rc::Rc;

use ryo_ir::image::ConstValue;
use ryo_ir::lir::frame::FrameSite;
use ryo_rt::abi::SignalKind::{Cancel, Deadline, Retry};
use ryo_rt::task::testing::{Point, Sim};
use ryo_rt::task::{Task, TurnEnd, TurnFailure};
use ryo_vm::backend::{Listener, Vm};

use crate::interp_cases::Kit;
use crate::on_task::{Setup, World, begin, kit, ms, waits};

/// One native that ends at once, before and after one that waits.
#[test]
fn at_once_and_after_a_wait() {
    let mut k = kit("natives");
    begin(
        &mut k,
        "$int",
        "r1: $int
         r2: $int
         r3: $duration",
        "b0:
           r1 = const $3
           r2 = call_native $add, <-> $int>, (r1, r1) @2:1
           r3 = const $ms10
           call_native_wait $sleep, <>, (r3) @2:2
           r2 = call_native $add, <-> $int>, (r2, r1) @2:3
           return (r2)",
    );
    let w = World::new(k);
    let sim = w.sim();
    let out = w.run(&sim, &Setup::default());
    assert_eq!(out.end, "9");
    assert_eq!((sim.elapsed(), sim.counts("1")), (ms(10), (1, 0)));
    assert_eq!((w.waits(), w.left.get()), (waits(1, 0), (0, 0)));
}

/// A closure of three captures that sleeps, reads them, and is called by the
/// program or by a native.
#[test]
fn a_function_value_that_waits() {
    for call in [
        "r6 = call_value r4, () @2:1",
        "r6 = call_native_wait $call, <-> $int>, (r4) @2:1",
    ] {
        let mut k = kit("captures");
        let captures = [("n", "$int"), ("s", "$str"), ("d", "$duration?")];
        k.env("adds", "$gives_int", &captures);
        let absent = k.ty_ref("$duration?");
        k.constant("absent", absent, ConstValue::Null);
        k.code(
            "fn $sum lambda @5:0 suspending ($adds borrow) -> ($int)
               r0: ref $adds
               r1: $int
               r2: ref $str
               r3: $int
               r4: $duration
               r5: $duration?
               r6: $bool
             b0:
               r4 = const $ms10
               call_native_wait $sleep, <>, (r4) @5:1
               r1 = field_get r0, .0
               r2 = field_get r0, .1
               r5 = field_get r0, .2
               call_native $say, <>, (r2) @5:2
               r3 = len r2
               r1 = int_add r1, r3 @5:3
               r6 = is_null r5
               branch r6, b1, b2
             b1:
               return (r1)
             b2:
               return (r3)",
        );
        begin(
            &mut k,
            "$int",
            "r1: $int
             r2: ref $str
             r3: own $str
             r4: own $adds
             r5: $duration?
             r6: $int",
            &format!(
                "b0:
                   r1 = const $40
                   r2 = const $\"ab\"
                   r3 = text_build [r2] @2:0
                   r5 = const $absent
                   r4 = new_closure $sum, $adds, (r1, r3, r5)
                   {call}
                   release r4
                   return (r6)"
            ),
        );
        let w = World::new(k);
        // The one that sleeps, and that of the native that has called it.
        let made = if call.contains("native") { 2 } else { 1 };
        let sim = w.sim();
        let out = w.run(&sim, &Setup::default());
        assert_eq!(
            (out.end.as_str(), out.said),
            ("42", vec!["ab".into()]),
            "{call}"
        );
        assert_eq!(
            (sim.elapsed(), sim.waits_made("1")),
            (ms(10), made),
            "{call}"
        );
        assert_eq!(w.left.get(), (0, 0), "{call}");
        for point in [Point::BeforeWait(1), Point::InWait(1)] {
            for kind in [Cancel, Deadline, Retry] {
                let sim = w.sim();
                sim.raise("1", point, kind);
                let out = w.run(&sim, &Setup::default());
                assert_eq!(out.end, format!("signal {kind:?}"), "{call} {point:?}");
                assert!(out.said.is_empty() && sim.reached_all_points());
                assert_eq!(w.left.get(), (0, 0), "{call}");
            }
        }
    }
}

/// A loop in a function of its own, which says a word in each round.
fn rounds(k: &mut Kit, mode: &str, form: &str) {
    k.code(&format!(
        "fn $rounds function @9:0 {form} ($int borrow, $str borrow) -> ($int)
           r0: $int
           r1: ref $str
           r2: $int
           r3: $int
           r4: $bool
         b0:
           r2 = const $0
           r3 = const $1
           jump b1
         b1:
           r4 = lt r2, r0
           branch r4, b2, b3
         b2:
           signal_check {mode} @9:1
           r2 = int_add r2, r3 @9:2
           call_native $say, <>, (r1) @9:3
           jump b1
         b3:
           return (r2)"
    ));
}

const ROUNDS: &str = "r1: $int
    r2: ref $str
    r3: $int";

/// Whenever a loop has no steps left it yields. A signal ends it in that yield
/// or at the check after it.
#[test]
fn a_loop_yields() {
    let mut k = kit("loop");
    rounds(&mut k, "deliver", "suspending");
    begin(
        &mut k,
        "$int",
        ROUNDS,
        "b0:
           r1 = const $10
           r2 = const $\"x\"
           r3 = call_wait $rounds, (r1, r2) @2:1
           return (r3)",
    );
    let w = World::new(k);
    let sim = w.sim_of(3);
    let out = w.run(&sim, &Setup::default());
    assert_eq!(out.end, "10");
    // One check in three is slow, and all of those yield.
    assert_eq!((sim.counts("1"), w.waits()), ((3, 3), waits(0, 3)));
    for (point, before) in [
        (Point::AtCheck(2), 5),
        (Point::BeforeWait(2), 5),
        (Point::InWait(2), 5),
        (Point::InWait(3), 8),
    ] {
        for kind in [Cancel, Deadline, Retry] {
            let sim = w.sim_of(3);
            sim.raise("1", point, kind);
            let out = w.run(&sim, &Setup::default());
            assert_eq!(out.end, format!("signal {kind:?}"), "{point:?}");
            assert_eq!(out.said.len(), before, "{point:?}");
            assert_eq!(
                out.traces,
                [format!("signal {kind:?} at rounds:9:1, it:2:1")]
            );
            assert!(sim.reached_all_points());
            assert_eq!(w.left.get(), (0, 0));
        }
    }
}

/// The deadline of the turn passes while the program sleeps.
#[test]
fn a_turn_runs_out_of_time() {
    let mut k = kit("deadline");
    begin(
        &mut k,
        "",
        "r1: $duration
         r2: ref $str",
        "b0:
           r1 = const $ms10
           r2 = const $\"round\"
           jump b1
         b1:
           signal_check deliver @2:1
           call_native_wait $sleep, <>, (r1) @2:2
           call_native $say, <>, (r2) @2:3
           jump b1",
    );
    let w = World::new(k);
    let sim = w.sim();
    let setup = Setup {
        timeout: Some(ms(35)),
        ..Setup::default()
    };
    let out = w.run(&sim, &setup);
    assert_eq!(out.end, "signal Deadline");
    assert_eq!((out.said.len(), sim.elapsed()), (3, ms(35)));
    assert_eq!((w.waits(), w.left.get()), (waits(4, 0), (0, 0)));
}

/// A loop in a direct function cannot yield. The next check of its caller does
/// it instead.
#[test]
fn a_direct_loop_leaves_its_yield_to_the_caller() {
    let mut k = kit("direct");
    rounds(&mut k, "deliver", "direct");
    begin(
        &mut k,
        "$int",
        ROUNDS,
        "b0:
           r1 = const $10
           r2 = const $\"x\"
           r3 = call $rounds, (r1, r2) @2:1
           signal_check deliver @2:2
           signal_check deliver @2:3
           return (r3)",
    );
    let w = World::new(k);
    let sim = w.sim_of(4);
    let out = w.run(&sim, &Setup::default());
    assert_eq!(out.end, "10");
    // The check that yields, and the two of the loop that owe it.
    assert_eq!((sim.counts("1"), w.waits()), ((1, 3), waits(0, 1)));
    let sim = w.sim_of(4);
    sim.raise("1", Point::AtCheck(2), Cancel);
    let out = w.run(&sim, &Setup::default());
    assert_eq!((out.end.as_str(), out.said.len()), ("signal Cancel", 7));
}

/// A listener that panics is a defect of the host, and ends the call like one
/// of a native.
#[test]
fn a_listener_panics() {
    struct Panics;

    impl Listener for Panics {
        fn waits(&self, _: &Task<'_>, _: FrameSite) {
            panic!("a listener of a test panics");
        }
    }

    let mut k = kit("listener");
    begin(
        &mut k,
        "",
        "r1: $duration",
        "b0:
           r1 = const $ms10
           call_native_wait $sleep, <>, (r1) @2:1
           return ()",
    );
    let w = World::new(k);
    let vm = Vm::new(w.loaded.clone()).with_listener(Rc::new(Panics));
    let sim = Sim::builder(w.loaded.descs().clone(), Rc::new(vm)).build();
    let end = sim.block_on(w.turn(&sim, &Setup::default()));
    let TurnEnd::Failed(TurnFailure::Fault(fault)) = end else {
        panic!("{end:?}");
    };
    assert_eq!(fault.kind.name(), "internal");
    assert!(
        fault.message.contains("a listener of a test panics"),
        "{}",
        fault.message
    );
    assert_eq!((sim.runtime().live_tasks(), sim.time().timers()), (0, 0));
}
