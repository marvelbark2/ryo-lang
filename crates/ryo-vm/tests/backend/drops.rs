//! Turns that are dropped in the middle: none of their code runs any more, and
//! no byte is left.

use ryo_rt::abi::testing::{MarkOp, TestEnd};
use ryo_rt::task::TurnEnd;

use crate::branches::both;
use crate::deferred::tidies;
use crate::interp_cost::held;
use crate::on_task::{MarkEnd, Setup, World, begin, given_up, kit};

/// Drops the turn of a program at its first suspension, then at its second, and
/// so on until it comes to its end. Gives the number of its suspensions.
///
/// The tasks and the timers are gone each time, and so are all bytes that were
/// allocated since.
pub fn drop_at_each_wait(w: &World, setup: &Setup, budget: u32) -> u32 {
    let once = |n: u32| {
        let sim = w.sim_of(budget);
        let end = sim.block_on(given_up(w.turn(&sim, setup), n));
        assert_eq!(sim.runtime().live_tasks(), 0, "dropped at {n}");
        assert_eq!(sim.time().timers(), 0, "dropped at {n}");
        let said = w.says.0.borrow().len();
        drop(sim);
        w.clear();
        // Of a value nothing is left either.
        (end.map(|end| matches!(end, TurnEnd::Abandoned)), said)
    };
    // The first time each function is translated, and some buffers stay.
    let last = (0..).find(|n| once(*n).0.is_some()).expect("an end");
    let mut before = 0;
    for n in 0..=last {
        let bytes = held();
        let (end, said) = once(n);
        assert_eq!(held(), bytes, "bytes are left by a turn dropped at {n}");
        assert_eq!(end, (n == last).then_some(false));
        // What has been said until then, and nothing at the drop.
        assert!(said >= before, "{n}");
        before = said;
    }
    last
}

/// Branches with deferred code, in it and before it.
#[test]
fn deferred_code_does_not_run() {
    let mut k = kit("dropped");
    let fails = "call_native_wait $sleep, <>, (r1) @3:1 h0
        r5 = new_object $other, {}
        throw r5 @3:2 h0";
    tidies(&mut k, "one", 3, fails, "");
    let sleeps = "call_native_wait $sleep, <>, (r8) @4:1 h0\n return ()";
    tidies(&mut k, "two", 4, sleeps, "");
    both(&mut k);
    let w = World::new(k);
    let sim = w.sim();
    let end = sim.block_on(given_up(w.turn(&sim, &Setup::default()), 0));
    assert!(end.is_none() && w.says.0.borrow().is_empty());
    drop(sim);
    assert!(drop_at_each_wait(&w, &Setup::default(), 100) >= 3);
}

/// Each operation of a savepoint, where it waits.
#[test]
fn savepoints_are_left_open() {
    for fails in [false, true] {
        let mut k = kit("marks");
        let then = match fails {
            true => "r5 = new_object $other, {}\n throw r5 @2:4 h0",
            false => "jump b2",
        };
        begin(
            &mut k,
            "",
            "r1: mark
             r2: ref $str
             r3: own failure
             r4: own $str
             r5: own $other
             h0: catch b1 r3",
            &format!(
                "b0:
                   r2 = const $\"one\"
                   r4 = text_build [r2, r2] @2:1
                   r1 = savepoint @2:2
                   call_native $job, <>, (r4) @2:3 h0
                   {then}
                 b1:
                   rollback r1, r3 @2:5
                   release r3
                   release r4
                   return ()
                 b2:
                   release_savepoint r1 @2:7
                   release r4
                   return ()"
            ),
        );
        let w = World::new(k);
        let ops = [MarkOp::Mark, MarkOp::Release, MarkOp::RollBack];
        let setup = Setup {
            marks: Some(ops.map(|op| MarkEnd::Plain(op, TestEnd::Wait)).into()),
            ..Setup::default()
        };
        assert_eq!(drop_at_each_wait(&w, &setup, 100), 2, "{fails}");
    }
}
