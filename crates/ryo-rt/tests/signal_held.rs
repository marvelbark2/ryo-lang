//! What holds a signal back, and how long a task may take to unwind (§9.6(6),
//! §11.5(5)).

mod task_support;

use std::cell::Cell;
use std::rc::Rc;
use std::time::Duration;

use ryo_rt::abi::Failure;
use ryo_rt::abi::SignalKind::{self, Cancel, Deadline, Retry};
use ryo_rt::task::testing::Point;
use ryo_rt::task::{Task, TurnEnd, TurnKind};
use task_support::*;

const ALL: [SignalKind; 3] = [Cancel, Deadline, Retry];

fn none() -> Vec<String> {
    Vec::new()
}

// ── While the task unwinds ─────────────────────────────────────────────────

#[test]
fn deferred_code_holds_back_every_other_signal() {
    for first in ALL {
        for second in ALL.into_iter().filter(|&k| k != first) {
            let s = Script::new();
            let waits = s.add([Pause, Loop(3), Say("deferred code goes on")]);
            let f = s.add([
                defer(Call(waits)),
                defer(raises(second)),
                Sleep(1_000),
                Say("not reached"),
            ]);
            let sim = s.sim();
            sim.raise("1", Point::InWait(1), first);
            let turn = sim.runtime().turn(TurnKind::Request);
            let signals = turn.signals();
            assert_eq!(s.run(&sim, turn, f), ended(first));
            assert_eq!(s.said(), ["deferred code goes on"]);
            assert_eq!(signals.pending(), Some(second));
            assert_eq!(signals.due(), None, "held back until the end");
        }
    }
}

#[test]
fn an_error_that_unwinds_holds_nothing_back() {
    for kind in ALL {
        let s = Script::new();
        let waits = s.add([Pause, Say("not reached")]);
        let f = s.add([
            defer(Say("deferred")),
            defer(Call(waits)),
            defer(raises(kind)),
            FailA,
        ]);
        // The first failure goes on (§9.6(5)); the signal ended a wait.
        assert_eq!(s.end_of(f), failed("A"));
        let logged = format!("logged signal {kind:?}");
        assert_eq!(s.said(), [logged.as_str(), "deferred"]);
    }
}

/// A statement asks for another run of its transaction by failing.
#[test]
fn a_retry_that_a_statement_fails_with_begins_an_unwinding() {
    let s = Script::new();
    let f = s.add([
        defer(Say("deferred")),
        defer(Pause),
        defer(raises(Cancel)),
        FailWith(Retry),
    ]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let signals = turn.signals();
    assert_eq!(s.run(&sim, turn, f), ended(Retry));
    assert_eq!(s.said(), ["deferred"]);
    assert_eq!(signals.unwinding(), Some(Retry));
    assert_eq!(signals.pending(), Some(Cancel));
}

#[test]
fn a_check_that_holds_back_leaves_the_signal_to_the_next() {
    for kind in ALL {
        let s = Script::new();
        let f = s.add([
            raises(kind),
            HoldLoop(250),
            Say("held back"),
            Loop(1),
            Say("not reached"),
        ]);
        let sim = s.sim_builder().runtime(|r| r.budget(100)).build();
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        assert_eq!(s.said(), ["held back"]);
    }
}

// ── While it commits ───────────────────────────────────────────────────────

#[test]
fn a_commit_holds_back_a_cancellation_and_a_deadline() {
    for kind in [Cancel, Deadline] {
        let s = Script::new();
        let f = s.add([commits(10), Say("committed"), Pause, Say("not reached")]);
        let sim = s.sim();
        sim.raise("1", Point::InWait(1), kind);
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        assert_eq!(s.said(), ["committed"]);
        assert_eq!(sim.elapsed(), ms(10));
    }
}

#[test]
fn a_deadline_that_passes_during_a_commit_is_due_after_it() {
    let s = Script::new();
    let f = s.add([commits(10), Say("committed"), Loop(1)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(5));
    assert_eq!(s.run(&sim, turn, f), ended(Deadline));
    assert_eq!(s.said(), ["committed"]);
    assert_eq!(sim.elapsed(), ms(10));
}

#[test]
fn a_commit_does_not_hold_back_a_retry() {
    let s = Script::new();
    let f = s.add([commits(10), Say("not reached")]);
    let sim = s.sim();
    sim.raise("1", Point::InWait(1), Retry);
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), ended(Retry));
    assert_eq!(s.said(), none());
    assert_eq!(sim.elapsed(), ms(0));
}

#[test]
fn a_commit_does_not_begin_when_a_signal_is_due() {
    for kind in ALL {
        let s = Script::new();
        let f = s.add([raises(kind), commits(10)]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        assert_eq!(sim.elapsed(), ms(0));
    }
}

#[test]
fn a_turn_that_ends_with_its_commit_ends_well_and_knows_of_the_signal() {
    let s = Script::new();
    let f = s.add([commits(10), Return(3)]);
    let sim = s.sim();
    sim.raise("1", Point::InWait(1), Cancel);
    let turn = sim.runtime().turn(TurnKind::Request);
    let signals = turn.signals();
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(3));
    assert_eq!(signals.pending(), Some(Cancel));
}

#[test]
fn nothing_bounds_a_commit() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(50)).run(
        [],
        async |task: Task<'_>, []| {
            let signals = task.signals();
            assert_eq!(signals.time_left(), Some(ms(50)));
            let guard = signals.commit().unwrap();
            assert_eq!(signals.time_left(), None);
            // The turn is late when it is over.
            task.sleep(ms(60)).await;
            assert_eq!(signals.due(), None);
            assert_eq!(signals.pending(), Some(Deadline));
            drop(guard);
            assert_eq!(signals.due(), Some(Deadline));
            Ok(())
        },
    );
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
}

// ── While a turn runs inside it ────────────────────────────────────────────

#[test]
fn a_turn_inside_gets_the_signals_first() {
    for kind in ALL {
        let s = Script::new();
        let message = s.add([
            defer(Say("message deferred")),
            defer(Sleep(5)),
            Sleep(50),
            Say("not reached"),
        ]);
        let f = s.add([
            defer(Say("connection deferred")),
            s.turn_inside(message, |t| t),
            Say("the connection goes on"),
            Pause,
            Say("not reached"),
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::SocketOpening);
        sim.raise_at(&turn.signals(), ms(10), kind);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        let inside = format!("the turn inside: Failed(Signal({kind:?}))");
        let lines = [
            "message deferred",
            inside.as_str(),
            "the connection goes on",
            "connection deferred",
        ];
        assert_eq!(s.said(), lines);
        assert_eq!(sim.elapsed(), ms(15));
    }
}

/// What the turn inside takes to unwind is taken from the task around it.
#[test]
fn a_turn_inside_shares_the_limit_of_what_it_was_handed() {
    for (outer, whole) in [(4, true), (6, false)] {
        let s = Script::new();
        let message = s.add([defer(Sleep(5)), Sleep(50)]);
        let f = s.add([
            defer(Say("the connection has tidied up")),
            defer(Sleep(outer)),
            s.turn_inside(message, |t| t),
            Pause,
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::SocketOpening);
        let signals = turn.signals();
        sim.at("1/0", Point::InWait(1), move |_| {
            signals.raise_within(Cancel, ms(10));
        });
        let end = s.run(&sim, turn, f);
        let said = s.said();
        if whole {
            assert_eq!(end, ended(Cancel));
            assert_eq!(said.len(), 2);
            assert_eq!(sim.elapsed(), ms(9));
        } else {
            assert_eq!(end, TurnEnd::Abandoned);
            assert_eq!(said, ["the turn inside: Failed(Signal(Cancel))"]);
            assert_eq!(sim.elapsed(), ms(10));
        }
    }
}

#[test]
fn a_signal_of_a_turn_inside_is_not_one_of_the_turn_around_it() {
    let s = Script::new();
    let message = s.add([Sleep(50)]);
    let f = s.add([
        s.turn_inside(message, |t| t.timeout(ms(10))),
        Pause,
        Say("the connection goes on"),
    ]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::SocketOpening);
    let signals = turn.signals();
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    let lines = [
        "the turn inside: Failed(Signal(Deadline))",
        "the connection goes on",
    ];
    assert_eq!(s.said(), lines);
    assert_eq!(signals.pending(), None);
}

/// The deadline around it bounds what it begins, if that is sooner.
#[test]
fn a_turn_inside_is_bounded_by_the_turn_around_it() {
    let s = Script::new();
    let left = Rc::new(Cell::new(None));
    let to = left.clone();
    let message = s.add([does(move |cx| {
        to.set(cx.task().unwrap().signals().time_left());
    })]);
    for (own, least) in [(20, 20), (200, 90)] {
        let f = s.add([
            Sleep(10),
            s.turn_inside(message, move |t| t.timeout(ms(own))),
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::SocketOpening);
        s.run(&sim, turn.timeout(ms(100)), f);
        assert_eq!(left.get(), Some(ms(least)));
    }
}

// ── A retry that is handled ────────────────────────────────────────────────

#[test]
fn what_was_held_back_is_due_when_the_retry_is_handled() {
    let s = Script::new();
    let block = s.add([
        Say("the block runs"),
        Pause,
        defer(raises(Cancel)),
        FailWith(Retry),
    ]);
    let f = s.add([defer(Say("deferred")), s.transaction(block)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), ended(Cancel));
    assert_eq!(s.said(), ["the block runs", "deferred"]);
}

#[test]
fn a_block_that_asks_for_it_runs_five_times() {
    let s = Script::new();
    let block = s.add([Say("the block runs"), Pause, FailWith(Retry)]);
    let f = s.add([s.transaction(block)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let signals = turn.signals();
    assert_eq!(s.run(&sim, turn, f), ended(Retry));
    assert_eq!(s.said(), ["the block runs"; 5]);
    // It ends no other unwinding.
    assert!(signals.retry_handled());
    assert!(!signals.retry_handled());
    signals.begin_unwinding(Cancel);
    assert!(!signals.retry_handled());
    assert_eq!(signals.unwinding(), Some(Cancel));
}

// ── The limit ──────────────────────────────────────────────────────────────

/// Runs a turn whose deferred code takes `takes` milliseconds.
fn unwinding(takes: u64, raise: impl Fn(&ryo_rt::signal::Signals) + 'static) -> (bool, Duration) {
    let s = Script::new();
    let f = s.add([
        defer(Say("the end")),
        defer(Sleep(takes)),
        does(move |cx| raise(&cx.task().unwrap().signals())),
        Pause,
    ]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let abandoned = match s.run(&sim, turn, f) {
        TurnEnd::Abandoned => true,
        TurnEnd::Failed(_) => false,
        TurnEnd::Value(_) => panic!("nothing was raised"),
    };
    assert_eq!(s.said().is_empty(), abandoned);
    (abandoned, sim.elapsed())
}

#[test]
fn a_turn_that_does_not_unwind_in_time_is_dropped() {
    for kind in ALL {
        assert_eq!(
            unwinding(29_999, move |s| s.raise(kind)),
            (false, ms(29_999))
        );
        assert_eq!(
            unwinding(60_000, move |s| s.raise(kind)),
            (true, ms(30_000))
        );
        let within = move |s: &ryo_rt::signal::Signals| s.raise_within(kind, ms(5));
        assert_eq!(unwinding(4, within), (false, ms(4)));
        assert_eq!(unwinding(6, within), (true, ms(5)));
        // Nobody can allow more than the grace period.
        let more = move |s: &ryo_rt::signal::Signals| s.raise_within(kind, ms(90_000));
        assert_eq!(unwinding(60_000, more), (true, ms(30_000)));
    }
}

#[test]
fn a_retry_of_a_statement_has_the_same_limit() {
    let s = Script::new();
    let f = s.add([defer(Sleep(60_000)), FailWith(Retry)]);
    let sim = s.sim_builder().runtime(|r| r.grace(ms(700))).build();
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Abandoned);
    assert_eq!(sim.elapsed(), ms(700));
}

#[test]
fn a_signal_raised_while_a_task_unwinds_can_only_shorten_the_time() {
    let again = |kind, allowed: u64| {
        let s = Script::new();
        let f = s.add([
            defer(Sleep(100)),
            defer(does(move |cx| {
                let signals = cx.task().unwrap().signals();
                signals.raise_within(kind, ms(allowed));
            })),
            defer(Sleep(10)),
            does(|cx| {
                let signals = cx.task().unwrap().signals();
                signals.raise_within(Cancel, ms(50));
            }),
            Pause,
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Abandoned);
        sim.elapsed()
    };
    for kind in ALL {
        assert_eq!(again(kind, 5), ms(15));
        assert_eq!(again(kind, 1_000), ms(50));
    }
}

#[test]
fn a_commit_delays_the_limit() {
    for (takes, whole) in [(4, true), (6, false)] {
        let s = Script::new();
        let f = s.add([defer(Sleep(takes)), commits(10), Pause]);
        let sim = s.sim();
        sim.at("1", Point::InWait(1), |signals| {
            signals.raise_within(Cancel, ms(5));
        });
        let turn = sim.runtime().turn(TurnKind::Request);
        let end = s.run(&sim, turn, f);
        if whole {
            assert_eq!((end, sim.elapsed()), (ended(Cancel), ms(14)));
        } else {
            assert_eq!((end, sim.elapsed()), (TurnEnd::Abandoned, ms(15)));
        }
    }
}

#[test]
fn a_commit_in_a_branch_delays_the_limit_of_the_turn() {
    let s = Script::new();
    let branch = s.add([commits(10), Say("committed"), defer(Sleep(4)), Pause]);
    let f = s.add([Parallel(vec![branch])]);
    let sim = s.sim();
    sim.at("1.0", Point::InWait(1), |signals| {
        signals.raise_within(Cancel, ms(5));
    });
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), ended(Cancel));
    assert_eq!(s.said(), ["committed"]);
    assert_eq!(sim.elapsed(), ms(14));
}

#[test]
fn the_time_begins_anew_when_a_handled_retry_lets_a_signal_through() {
    let s = Script::new();
    let block = s.add([
        defer(Sleep(4)),
        defer(does(|cx| {
            let signals = cx.task().unwrap().signals();
            signals.raise_within(Cancel, ms(5));
        })),
        FailWith(Retry),
    ]);
    let f = s.add([defer(Sleep(4)), s.transaction(block)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), ended(Cancel));
    assert_eq!(sim.elapsed(), ms(8));
}

/// A body that pays no heed to its signals is dropped too.
#[test]
fn the_body_of_a_turn_has_the_limit_as_well() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(10)).run(
        [],
        async |task: Task<'_>, []| -> Result<(), Failure<'_>> {
            loop {
                task.sleep(ms(1_000)).await;
            }
        },
    );
    let signals = turn.signals().clone();
    assert_eq!(sim.block_on(turn), TurnEnd::Abandoned);
    assert_eq!(sim.elapsed(), ms(30_010));
    assert_eq!(signals.pending(), Some(Deadline));
    nothing_is_left(&sim);
}
