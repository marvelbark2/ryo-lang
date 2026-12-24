//! Deferred code, and the signals and failures that come before it, in it and
//! instead of it.

use ryo_rt::abi::EffectPoint;
use ryo_rt::abi::SignalKind::{self, Cancel, Deadline, Retry};
use ryo_rt::abi::testing::EffectEvent::{Kept, Mark, Release, RollBack};
use ryo_rt::abi::testing::{MarkOp, TestEnd};
use ryo_rt::task::testing::Point;

use crate::interp_cases::Kit;
use crate::on_task::{MarkEnd, Out, Setup, World, begin, kit, ms, waits};

/// A function value `name` without a result, whose places are in the line
/// `line`. It does `first`, and in deferred code it says so, sleeps for 10 ms,
/// says so again and does `last`.
pub fn tidies(k: &mut Kit, name: &str, line: u32, first: &str, last: &str) {
    let last = match last {
        "" => "jump b2",
        last => last,
    };
    k.code(&format!(
        "fn ${name} lambda @{line}:0 suspending ($gives_none.env borrow) -> ()
           r0: ref $gives_none.env
           r1: $duration
           r2: ref $str
           r3: own failure
           r4: own failure
           r5: own $other
           r6: own $oops
           r7: own $str
           r8: $duration
           r9: mark
           h0: cleanup b1 r3
           h1: cleanup b3 r4
         b0:
           r1 = const $ms10
           r8 = const $ms100
           r2 = const $\"why\"
           {first}
         b1:
           r2 = const $\"tidy {name}\"
           call_native $say, <>, (r2) @{line}:11 h1
           call_native_wait $sleep, <>, (r1) @{line}:12 h1
           r2 = const $\"tidied {name}\"
           call_native $say, <>, (r2) @{line}:13 h1
           {last}
         b2:
           rethrow r3 @{line}:19
         b3:
           r3 = join_failures r3, r4
           jump b2"
    ));
}

/// Sleeps for 10 ms.
pub const ASLEEP: &str = "call_native_wait $sleep, <>, (r1) @1:1 h0
    return ()";

/// Throws the error `other`.
pub const IN_ERROR: &str = "r5 = new_object $other, {}
    throw r5 @1:2 h0";

/// Throws the error `oops`, at the end of the deferred code.
pub const THROWS_LAST: &str = "r7 = retain r2
    r6 = new_object $oops, {r7}
    throw r6 @1:3 h1";

fn world(first: &str, last: &str) -> World {
    let mut k = kit("deferred");
    tidies(&mut k, "it", 1, first, last);
    World::new(k)
}

const BOTH: [&str; 2] = ["tidy it", "tidied it"];

/// The turn is cancelled 5 ms after its begin.
fn cancelled(w: &World, setup: &Setup) -> Out {
    let sim = w.sim();
    let turn = w.turn(&sim, setup);
    sim.raise_at(turn.signals(), ms(5), Cancel);
    let end = sim.block_on(turn);
    w.end(&sim, end)
}

/// Deferred code that runs because of a signal is not cut off by another one.
#[test]
fn a_signal_after_a_signal() {
    let w = world(ASLEEP, "");
    for second in [Point::BeforeWait(2), Point::InWait(2)] {
        for kind in [Cancel, Deadline, Retry] {
            let sim = w.sim();
            sim.raise("1", Point::InWait(1), Retry);
            sim.raise("1", second, kind);
            let out = w.run(&sim, &Setup::default());
            assert_eq!(out.said, BOTH, "{second:?} {kind:?}");
            assert_eq!(out.end, "signal Retry", "the first one goes on");
            assert!(sim.reached_all_points() && out.recorded.is_empty());
            assert_eq!((w.waits(), w.left.get()), (waits(2, 0), (0, 0)));
        }
    }
}

/// An error in the deferred code gives way to the signal, and is logged.
#[test]
fn an_error_after_a_signal() {
    let w = world(ASLEEP, THROWS_LAST);
    let sim = w.sim();
    sim.raise("1", Point::InWait(1), Cancel);
    let out = w.run(&sim, &Setup::default());
    assert_eq!(out.end, "signal Cancel");
    assert_eq!(out.logged, ["error oops at it:1:3"]);
    assert_eq!(out.recorded, ["error oops"]);
    assert_eq!(w.left.get(), (0, 0));
}

/// Deferred code that runs because of an error is cut off by a signal. The
/// signal goes on, and the error is logged.
#[test]
fn a_signal_after_an_error() {
    let w = world(IN_ERROR, "");
    let sim = w.sim();
    sim.raise("1", Point::InWait(1), Cancel);
    let out = w.run(&sim, &Setup::default());
    assert_eq!(
        (out.end.as_str(), &out.said[..]),
        ("signal Cancel", &BOTH.map(String::from)[..1])
    );
    assert_eq!(out.logged, ["error other at it:1:2"]);
    assert_eq!(out.recorded, ["error other"]);
    assert_eq!(w.left.get(), (0, 0));
}

/// A native fails with a signal that nobody has sent. It unwinds the task as
/// any other, so a cancellation during its deferred code has to wait.
#[test]
fn a_signal_from_a_native() {
    for (call, made) in [
        ("call_native $retry, <>, () @1:1 h0", 1),
        ("call_native_wait $retry_late, <>, () @1:1 h0", 2),
        ("call_native_wait $retry_last, <>, () @1:1 h0", 2),
    ] {
        let w = world(&format!("{call}\n return ()"), "");
        let out = cancelled(&w, &Setup::default());
        assert_eq!(out.said, BOTH, "{call}");
        assert_eq!(
            (out.end.as_str(), out.recorded.len()),
            ("signal Retry", 0),
            "{call}"
        );
        assert_eq!(
            (w.waits(), w.left.get()),
            (waits(made, 0), (0, 0)),
            "{call}"
        );
    }
}

/// The same where a savepoint operation fails so, at once or after a wait.
#[test]
fn a_signal_from_a_savepoint() {
    let first = "r9 = savepoint @1:1 h0
        release_savepoint r9 @1:2 h0
        return ()";
    let w = world(first, "");
    for op in [MarkOp::Mark, MarkOp::Release] {
        for (end, made) in [
            (MarkEnd::Signal(op, Retry), 1),
            (MarkEnd::LateSignal(op, Retry), 2),
        ] {
            let what = format!("{end:?}");
            let setup = Setup {
                marks: Some(vec![end]),
                ..Setup::default()
            };
            let out = cancelled(&w, &setup);
            assert_eq!(out.said, BOTH, "{what}");
            assert_eq!(
                (out.end.as_str(), out.recorded.len()),
                ("signal Retry", 0),
                "{what}"
            );
            assert_eq!(
                (w.waits(), w.left.get()),
                (waits(made, 0), (0, 0)),
                "{what}"
            );
        }
    }
}

/// A native panics: the fault `internal`, by which the task unwinds like by
/// any other.
#[test]
fn a_panic_is_the_fault_internal() {
    let w = world("call_native $panics, <>, () @1:1 h0\n return ()", "");
    let out = w.undisturbed();
    assert!(out.end.starts_with("fault internal"), "{}", out.end);
    assert_eq!(out.said, BOTH);
    assert_eq!((w.waits(), w.left.get()), (waits(1, 0), (0, 0)));
}

/// Records a job, sets a mark, and records another one. It throws then or
/// not: an error is caught and what is behind the mark is rolled back.
fn savepoint(fails: bool) -> World {
    let mut k = kit("savepoint");
    let then = match fails {
        true => "r5 = new_object $other, {}\n throw r5 @2:4 h0",
        false => "jump b2",
    };
    begin(
        &mut k,
        "$int",
        "r1: mark
         r2: ref $str
         r3: own failure
         r4: $int
         r5: own $other
         h0: catch b1 r3",
        &format!(
            "b0:
               r2 = const $\"one\"
               call_native $job, <>, (r2) @2:1
               r1 = savepoint @2:2
               r2 = const $\"two\"
               call_native $job, <>, (r2) @2:3 h0
               {then}
             b1:
               rollback r1, r3 @2:5
               release r3
               r2 = const $\"three\"
               call_native $job, <>, (r2) @2:6
               r4 = const $1
               return (r4)
             b2:
               release_savepoint r1 @2:7
               r4 = const $2
               return (r4)"
        ),
    );
    World::new(k)
}

#[test]
fn marks_are_released_or_undone() {
    let job = Kept(EffectPoint::WithCommit);
    let (thrown, kept) = (savepoint(true), savepoint(false));
    for wait in [false, true] {
        let ends = |ops: [MarkOp; 2]| {
            let end = if wait { TestEnd::Wait } else { TestEnd::Done };
            let ends = ops.map(|op| MarkEnd::Plain(op, end.clone()));
            Setup {
                marks: Some(ends.into()),
                ..Setup::default()
            }
        };
        let made = waits(if wait { 2 } else { 0 }, 0);

        let out = thrown.run(&thrown.sim(), &ends([MarkOp::Mark, MarkOp::RollBack]));
        assert_eq!((out.end.as_str(), thrown.waits()), ("1", made));
        let back = RollBack {
            mark: 2,
            dropped: 1,
        };
        let events = [job.clone(), Mark(2), job.clone(), back, job.clone()];
        assert_eq!(thrown.effects.borrow().events, events);
        assert!(thrown.effects.borrow().open.is_empty());

        let out = kept.run(&kept.sim(), &ends([MarkOp::Mark, MarkOp::Release]));
        assert_eq!((out.end.as_str(), kept.waits()), ("2", made));
        let events = [job.clone(), Mark(2), job.clone(), Release(2)];
        assert_eq!(kept.effects.borrow().events, events);
    }
    // A signal in one of the two waits: the program rolls nothing back.
    let ops = [MarkOp::Mark, MarkOp::Release];
    let setup = Setup {
        marks: Some(ops.map(|op| MarkEnd::Plain(op, TestEnd::Wait)).into()),
        ..Setup::default()
    };
    for n in [1, 2] {
        let sim = kept.sim();
        sim.raise("1", Point::InWait(n), SignalKind::Cancel);
        assert_eq!(kept.run(&sim, &setup).end, "signal Cancel");
        let rolled = |e: &_| matches!(e, RollBack { .. });
        assert!(!kept.effects.borrow().events.iter().any(rolled));
        assert_eq!(kept.left.get(), (0, 0));
    }
}
