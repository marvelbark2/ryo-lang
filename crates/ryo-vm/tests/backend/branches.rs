//! `parallel`: branches that take turns, that fail and that are stopped.

use ryo_rt::abi::SignalKind::{Cancel, Deadline, Retry};
use ryo_rt::task::testing::{Point, every_order};

use crate::deferred::{THROWS_LAST, tidies};
use crate::interp_cases::Kit;
use crate::on_task::{Setup, Waits, World, begin, kit, ms};

/// The waits of a turn with one `parallel`: those of its instructions, that
/// one included, and its yields.
fn with_group(futures: u32, yields: u32) -> Waits {
    Waits {
        futures,
        groups: 1,
        yields,
    }
}

/// `it` runs the function values `one` and `two`, and gives the difference of
/// what they give.
fn difference(k: &mut Kit) {
    k.value_of("one", "$gives_int.env");
    k.value_of("two", "$gives_int.env");
    begin(
        k,
        "$int",
        "r1: ref $gives_int
         r2: ref $gives_int
         r3: $int
         r4: $int",
        "b0:
           r1 = const $one_value
           r2 = const $two_value
           parallel [r3 = r1, r4 = r2] @2:1
           r3 = int_sub r3, r4 @2:2
           return (r3)",
    );
}

/// The function value `name`, which gives `n` after as many rounds of two
/// checks, each of `mode`, and then sleeps for 1 ms.
fn counts(k: &mut Kit, name: &str, line: u32, n: u32, mode: &str) {
    k.code(&format!(
        "fn ${name} lambda @{line}:0 suspending ($gives_int.env borrow) -> ($int)
           r0: ref $gives_int.env
           r1: $int
           r2: $int
           r3: $int
           r4: $bool
           r5: ref $str
           r6: $duration
         b0:
           r1 = const $0
           r2 = const $1
           r3 = const ${n}
           r5 = const $\"{name}\"
           r6 = const $ms1
           jump b1
         b1:
           r4 = lt r1, r3
           branch r4, b2, b3
         b2:
           signal_check {mode} @{line}:1
           call_native $say, <>, (r5) @{line}:2
           signal_check {mode} @{line}:3
           r1 = int_add r1, r2 @{line}:4
           jump b1
         b3:
           signal_check deliver @{line}:5
           call_native_wait $sleep, <>, (r6) @{line}:6
           return (r1)"
    ));
}

fn two_that_count(mode: &str, rounds: [u32; 2]) -> World {
    let mut k = kit("counting");
    counts(&mut k, "one", 3, rounds[0], mode);
    counts(&mut k, "two", 4, rounds[1], mode);
    difference(&mut k);
    World::new(k)
}

/// Each branch has a budget of its own, and they run in turn.
#[test]
fn each_branch_has_its_steps() {
    let w = two_that_count("deliver", [5, 3]);
    let sim = w.sim_of(4);
    let out = w.run(&sim, &Setup::default());
    assert_eq!(out.end, "2");
    let said: Vec<_> = out.said.iter().map(|s| &s[..1]).collect();
    assert_eq!(said.concat(), "oottooto");
    // 11 checks and 7, of which every fourth yields; two sleeps.
    assert_eq!((w.waits(), sim.elapsed()), (with_group(3, 3), ms(1)));
    assert_eq!(w.left.get(), (0, 0));
}

/// A signal of the turn, sent at any check and in any wait of either branch:
/// it is delivered at the next place that delivers, and nothing is left. A
/// signal that comes once a branch has ended meets the others alone.
#[test]
fn a_signal_at_each_point_of_a_branch() {
    let (last, budgets) = if cfg!(miri) { (2, 1) } else { (6, 3) };
    for mode in ["deliver", "hold"] {
        let w = two_that_count(mode, [3, 3]);
        for budget in 1..=budgets {
            let mut met = 0;
            for task in ["1.0", "1.1"] {
                for n in 1..=last {
                    for point in [Point::AtCheck(n), Point::BeforeWait(n), Point::InWait(n)] {
                        for kind in [Cancel, Deadline, Retry] {
                            let sim = w.sim_of(budget);
                            sim.raise(task, point, kind);
                            let out = w.run(&sim, &Setup::default());
                            let end = match sim.reached_all_points() {
                                true => format!("signal {kind:?}"),
                                false => "0".into(),
                            };
                            let what = format!("{mode} {budget} {task} {point:?} {kind:?}");
                            assert_eq!(out.end, end, "{what}");
                            assert_eq!(w.left.get(), (0, 0), "{what}");
                            // Where checks hold signals back every round ends.
                            let all = out.said.iter().filter(|s| *s == "one").count();
                            assert!(mode == "deliver" || all == 3, "{what}: {all}");
                            met += u32::from(sim.reached_all_points());
                        }
                    }
                }
            }
            assert!(met > 0);
        }
    }
}

/// Whatever ready branch goes first, the sum of the waits and the result are
/// the same.
#[test]
fn every_order_of_two_that_yield() {
    let n = if cfg!(miri) { 1 } else { 2 };
    let w = two_that_count("hold", [n, n]);
    let orders = every_order(20_000, |orders| {
        let sim = w.sim_with(orders, |b| b.budget(2));
        assert_eq!(w.run(&sim, &Setup::default()).end, "0");
        assert_eq!(w.waits(), with_group(3, 2 * n));
    });
    assert!(orders > 1, "{orders}");
}

/// One branch sleeps and throws, the other holds something. It is let go, and
/// the error goes on from the `parallel`.
#[test]
fn the_first_error_ends_the_group() {
    let mut k = kit("fails");
    k.code(
        "fn $one lambda @3:0 suspending ($gives_int.env borrow) -> ($int)
           r0: ref $gives_int.env
           r1: $duration
           r2: own $other
         b0:
           r1 = const $ms10
           call_native_wait $sleep, <>, (r1) @3:1
           r2 = new_object $other, {}
           throw r2 @3:2
         fn $two lambda @4:0 suspending ($gives_int.env borrow) -> ($int)
           r0: ref $gives_int.env
           r1: ref $str
           r2: $int
         b0:
           r1 = const $\"two\"
           call_native_wait $hold, <>, (r1) @4:1
           r2 = const $5
           return (r2)",
    );
    difference(&mut k);
    let w = World::new(k);
    let orders = every_order(100, |orders| {
        let sim = w.sim_with(orders, |b| b);
        let out = w.run(&sim, &Setup::default());
        assert_eq!(
            (out.end.as_str(), out.said),
            ("error other", vec!["gone two".into()])
        );
        assert_eq!((sim.elapsed(), out.recorded.len()), (ms(10), 0));
        let traces = [
            "error other at one:3:2",
            "signal Cancel at two:4:1",
            "error other at it:2:1",
        ];
        assert_eq!(out.traces, traces);
        // The error itself is alive.
        assert_eq!((w.waits(), w.left.get()), (with_group(3, 0), (0, 1)));
    });
    assert!(orders > 1, "{orders}");
}

/// The turn is cancelled while both branches wait.
#[test]
fn a_signal_stops_both() {
    let mut k = kit("stopped");
    for (name, line) in [("one", 3), ("two", 4)] {
        k.code(&format!(
            "fn ${name} lambda @{line}:0 suspending ($gives_int.env borrow) -> ($int)
               r0: ref $gives_int.env
               r1: ref $str
               r2: $int
             b0:
               r1 = const $\"{name}\"
               call_native_wait $hold, <>, (r1) @{line}:1
               r2 = const $5
               return (r2)"
        ));
    }
    difference(&mut k);
    let w = World::new(k);
    let sim = w.sim();
    let turn = w.turn(&sim, &Setup::default());
    sim.raise_at(turn.signals(), ms(5), Cancel);
    let end = sim.block_on(turn);
    let out = w.end(&sim, end);
    assert_eq!(
        (out.end.as_str(), out.said),
        ("signal Cancel", vec!["gone one".into(), "gone two".into()])
    );
    assert_eq!((sim.elapsed(), w.left.get()), (ms(5), (0, 0)));
    assert_eq!(w.waits(), with_group(3, 0));
}

/// `it` runs `one` and `two`, which give nothing.
pub fn both(k: &mut Kit) {
    k.value_of("one", "$gives_none.env");
    k.value_of("two", "$gives_none.env");
    begin(
        k,
        "",
        "r1: ref $gives_none
         r2: ref $gives_none",
        "b0:
           r1 = const $one_value
           r2 = const $two_value
           parallel [r1, r2] @2:1
           return ()",
    );
}

const FAILS: &str = "call_native_wait $sleep, <>, (r1) @3:1 h0
    r5 = new_object $other, {}
    throw r5 @3:2 h0";

/// A branch that fails and one that is stopped by it both do their deferred
/// code to its end. If that fails as well, it is logged.
#[test]
fn deferred_code_of_branches() {
    for (last, logged) in [("", 0), (THROWS_LAST, 1)] {
        let mut k = kit("deferred");
        tidies(&mut k, "one", 3, FAILS, "");
        let sleeps = "call_native_wait $sleep, <>, (r8) @4:1 h0\n return ()";
        tidies(&mut k, "two", 4, sleeps, last);
        both(&mut k);
        let w = World::new(k);
        let sim = w.sim();
        let out = w.run(&sim, &Setup::default());
        assert_eq!(out.end, "error other");
        // `one` has its error after 10 ms and ends after 20: then `two` is stopped.
        assert_eq!(
            out.said,
            ["tidy one", "tidied one", "tidy two", "tidied two"]
        );
        assert_eq!(sim.elapsed(), ms(30));
        assert_eq!((out.logged.len(), out.recorded.len()), (logged, logged));
        assert_eq!((w.waits(), w.left.get()), (with_group(5, 0), (0, 1)));
    }
}

/// Both fail, the second one where it holds back the signal that stops it. The
/// first one decides, and the other failure is logged. The runtime does that,
/// so the code is not told.
#[test]
fn both_fail() {
    let mut k = kit("both");
    k.code(
        "fn $one lambda @3:0 suspending ($gives_none.env borrow) -> ()
           r0: ref $gives_none.env
           r1: own $other
         b0:
           signal_check hold @3:1
           r1 = new_object $other, {}
           throw r1 @3:2
         fn $two lambda @4:0 suspending ($gives_none.env borrow) -> ()
           r0: ref $gives_none.env
           r1: ref $str
           r2: own $str
           r3: own $oops
         b0:
           signal_check hold @4:1
           r1 = const $\"why\"
           r2 = retain r1
           r3 = new_object $oops, {r2}
           throw r3 @4:2",
    );
    both(&mut k);
    let w = World::new(k);
    let out = w.run(&w.sim_of(1), &Setup::default());
    assert_eq!(
        (out.end.as_str(), out.recorded),
        ("error other", vec!["error oops".into()])
    );
    assert!(out.logged.is_empty());
    let traces = [
        "error other at one:3:2",
        "error oops at two:4:2",
        "error other at it:2:1",
    ];
    assert_eq!(out.traces, traces);
    assert_eq!((w.waits(), w.left.get()), (with_group(1, 2), (0, 1)));
}
