//! What holds a signal back, and how long a task may take to unwind (§9.6(6),
//! §11.5(5)).

mod task_support;

use std::cell::{Cell, RefCell};
use std::pin::pin;
use std::rc::Rc;
use std::task::{Context, Waker};
use std::time::Duration;

use ryo_rt::abi::SignalKind::{self, Cancel, Deadline, Retry};
use ryo_rt::abi::{Completion, Failure, PlainEffects, Value};
use ryo_rt::signal::Signals;
use ryo_rt::task::testing::Point;
use ryo_rt::task::{Task, TurnEnd, TurnKind};
use task_support::*;

const ALL: [SignalKind; 3] = [Cancel, Deadline, Retry];

fn none() -> Vec<String> {
    Vec::new()
}

/// A step that begins a commit, and one that ends it.
fn commit() -> (Step, Step) {
    let begins = Rc::new(RefCell::new(None));
    let ends = begins.clone();
    let begin = does(move |cx| {
        let guard = cx.task().unwrap().signals().commit().unwrap();
        begins.replace(Some(guard));
    });
    (begin, does(move |_| drop(ends.take())))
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
fn deferred_code_that_an_error_runs_can_be_stopped() {
    for kind in ALL {
        let s = Script::new();
        let waits = s.add([Pause, Say("not reached")]);
        let f = s.add([
            defer(Say("deferred")),
            defer(Call(waits)),
            defer(raises(kind)),
            FailA,
        ]);
        // The signal ends a wait of the deferred code. It goes on from there
        // in place of the error (interim).
        assert_eq!(s.end_of(f), ended(kind));
        assert_eq!(s.said(), ["logged error A", "deferred"]);
    }
}

/// So a `catch` around it does not get the error, which would let a turn go on
/// that was told to stop, with every other signal held back.
#[test]
fn no_catch_holds_up_a_signal_that_comes_while_an_error_unwinds() {
    for kind in ALL {
        for fails in [FailA, Fault] {
            let s = Script::new();
            let waits = s.add([Pause, Say("not reached")]);
            let inner = s.add([defer(Call(waits)), defer(raises(kind)), fails.clone()]);
            let f = s.add([
                defer(Say("deferred")),
                s.catches(inner),
                Say("not reached"),
                Sleep(20_000),
            ]);
            let sim = s.sim();
            let turn = sim.runtime().turn(TurnKind::Request);
            let signals = turn.signals();
            assert_eq!(s.run(&sim, turn, f), ended(kind));
            assert_eq!(signals.unwinding(), Some(kind));
            assert_eq!(sim.elapsed(), Duration::ZERO);
            let logged = match fails {
                FailA => "logged error A",
                _ => "logged fault overflow: too much",
            };
            assert_eq!(s.said(), [logged, "deferred"]);
        }
    }
}

/// A second failure that is no signal, or comes after one, is logged.
#[test]
fn of_other_failures_the_first_goes_on() {
    let s = Script::new();
    let f = s.add([defer(FailB), defer(Fault), FailA]);
    assert_eq!(s.end_of(f), failed("A"));
    assert_eq!(
        s.said(),
        ["logged fault overflow: too much", "logged error B"]
    );
    let f = s.add([defer(FailB), defer(FailWith(Cancel)), FailWith(Retry)]);
    assert_eq!(s.end_of(f), ended(Retry));
    assert_eq!(s.said(), ["logged signal Cancel", "logged error B"]);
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

/// So does one whose wait yields the signal, without a word of the native or of
/// the back end.
#[test]
fn a_wait_that_yields_a_retry_begins_an_unwinding() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let turn = turn.run([], async |task: Task<'_>, []| {
        let nap = task.sleep(ms(1));
        let statement = task.wait(Box::pin(async move {
            nap.await;
            Completion::Failed(Failure::Signal(Retry))
        }));
        let yielded = statement.await;
        assert!(matches!(
            yielded,
            Completion::Failed(Failure::Signal(Retry))
        ));
        assert_eq!(task.signals().unwinding(), Some(Retry));
        assert!(task.signals().retry_handled());
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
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

/// Lets a task hold signals back, and gives what ends that.
type Holds = fn(&Task<'_>) -> Box<dyn FnOnce()>;

/// The end of a commit, of the unwinding of a `Retry` or of a turn inside lets
/// a signal in at once, though the same wait or the same loop goes on.
#[test]
fn a_task_that_stops_holding_back_gets_the_signal_at_once() {
    let holds: [Holds; 3] = [
        |task| {
            let guard = task.signals().commit().unwrap();
            Box::new(|| drop(guard))
        },
        |task| {
            let signals = task.signals();
            signals.begin_unwinding(Retry);
            Box::new(move || assert!(signals.retry_handled()))
        },
        |task| {
            let turn = task.inner_turn(TurnKind::SocketMessage);
            let mut turn = Box::pin(turn.run([], async |task: Task<'_>, []| {
                task.sleep(ms(500)).await;
                Ok(())
            }));
            let mut cx = Context::from_waker(Waker::noop());
            assert!(turn.as_mut().poll(&mut cx).is_pending());
            Box::new(|| drop(turn))
        },
    ];
    for hold in holds {
        // In a wait.
        let s = Script::new();
        let f = s.add([native(move |cx| {
            let task = cx.task().unwrap();
            let lets_go = hold(task);
            let (before, after) = (task.sleep(ms(10)), task.sleep(ms(100)));
            cx.wait(Box::pin(async move {
                before.await;
                lets_go();
                after.await;
                Completion::Ready(Value::Void)
            }))
        })]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        sim.raise_at(&turn.signals(), ms(1), Cancel);
        assert_eq!(s.run(&sim, turn, f), ended(Cancel));
        assert_eq!(sim.elapsed(), ms(10));

        // In a loop.
        let s = Script::new();
        let held = Rc::new(RefCell::new(None));
        let lets_go = held.clone();
        let f = s.add([
            does(move |cx| {
                held.replace(Some(hold(cx.task().unwrap())));
            }),
            raises(Cancel),
            Loop(3),
            Say("held back"),
            does(move |_| lets_go.take().unwrap()()),
            Loop(1),
            Say("not reached"),
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), ended(Cancel));
        assert_eq!(s.said(), ["held back"]);
    }
}

/// What a commit does in branches is a part of it (§11.5(5)).
#[test]
fn a_parallel_within_a_commit_goes_on_under_a_signal() {
    for kind in [Cancel, Deadline] {
        let s = Script::new();
        let (begin, end) = commit();
        let below = s.add([Sleep(5), Say("below")]);
        let branch = s.add([Sleep(5), Parallel(vec![below]), Say("branch")]);
        let f = s.add([
            begin,
            Parallel(vec![branch, below]),
            end,
            Say("committed"),
            Pause,
            Say("not reached"),
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        sim.raise_at(&turn.signals(), ms(1), kind);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        assert_eq!(s.said(), ["below", "below", "branch", "committed"]);
    }
}

/// It does not hold a `Retry` back from them either.
#[test]
fn a_retry_reaches_what_runs_within_a_commit() {
    for inside in [false, true] {
        let s = Script::new();
        let (begin, end) = commit();
        let below = s.add([defer(Say("deferred")), Sleep(60_000), Say("not reached")]);
        let work = match inside {
            false => Parallel(vec![below, below]),
            true => s.turn_inside(below, |t| t),
        };
        let f = s.add([begin, work, end, Pause, Say("not reached")]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        sim.raise_at(&turn.signals(), ms(1), Retry);
        assert_eq!(s.run(&sim, turn, f), ended(Retry));
        assert_eq!(sim.elapsed(), ms(1));
        let then = match inside {
            false => "deferred",
            true => "the turn inside: Failed(Signal(Retry))",
        };
        assert_eq!(s.said(), ["deferred", then]);
    }
}

/// The guard can go while they run, before the signal comes or after it. If
/// there are two, the commit is over with the second.
#[test]
fn what_a_commit_held_back_reaches_its_branches_once_it_is_over() {
    for (kind, over) in [(Cancel, 0), (Deadline, 0), (Cancel, 5), (Deadline, 5)] {
        let s = Script::new();
        let below = s.add([defer(Say("below")), Sleep(60_000), Say("not reached")]);
        let branch = s.add([defer(Say("branch")), Parallel(vec![below])]);
        let f = s.add([Parallel(vec![branch])]);
        let (sim, script) = (s.sim(), s.clone());
        let turn = sim.runtime().turn(TurnKind::Request);
        sim.raise_at(&turn.signals(), ms(1), kind);
        let turn = turn.run([], async move |task: Task<'_>, []| {
            let commit = || task.signals().commit().unwrap();
            let mut guards = vec![commit(), commit()];
            let mut work = pin!(script.call_in(&task, f));
            let mut nap = pin!(task.sleep(ms(over)));
            std::future::poll_fn(|cx| {
                let ended = work.as_mut().poll(cx);
                while !guards.is_empty() && nap.as_mut().poll(cx).is_ready() {
                    guards.pop();
                    nap.set(task.sleep(ms(over)));
                }
                ended
            })
            .await
        });
        assert_eq!(sim.block_on(turn), ended(kind));
        assert_eq!(sim.elapsed(), ms((2 * over).max(1)));
        assert_eq!(s.said(), ["below", "branch"]);
        nothing_is_left(&sim);
    }
}

/// A task can commit before its turn is run by another that commits as well.
/// Once both are over nothing delays the limit.
#[test]
fn a_commit_that_began_before_its_turn_is_run_ends_with_its_guard() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(1), Cancel);
    let turn = turn.run([], async |task: Task<'_>, []| {
        let inner = task.inner_turn(TurnKind::SocketMessage);
        let early = inner.signals().commit().unwrap();
        let guard = task.signals().commit().unwrap();
        let mut inner = pin!(inner.run([], async |task: Task<'_>, []| {
            task.sleep(ms(20)).await;
            Ok(())
        }));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(inner.as_mut().poll(&mut cx).is_pending());
        drop(guard);
        // The commit inside delays it, for the task that runs that turn too.
        task.sleep(ms(10)).await;
        drop(early);
        task.sleep(ms(3_600_000)).await;
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::<()>::Abandoned);
    assert_eq!(sim.elapsed(), ms(30_010));
}

/// A part of a commit has no deadline from outside, but one of its own.
#[test]
fn a_turn_inside_a_commit_is_bounded_by_its_own_deadline() {
    for (own, bound) in [(None, None), (Some(20), Some(ms(20)))] {
        let s = Script::new();
        let (begin, end) = commit();
        let left = Rc::new(RefCell::new(Vec::new()));
        let to = left.clone();
        let look = s.add([does(move |cx| {
            let signals = cx.task().unwrap().signals();
            to.borrow_mut().push(signals.time_left());
        })]);
        let message = s.add([Call(look), Parallel(vec![look])]);
        let inside = s.turn_inside(message, move |turn| match own {
            Some(time) => turn.timeout(ms(time)),
            None => turn,
        });
        let f = s.add([begin, inside, Parallel(vec![look]), end, Call(look)]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::SocketOpening);
        s.run(&sim, turn.timeout(ms(50)), f);
        assert_eq!(*left.borrow(), [bound, bound, None, Some(ms(50))]);
    }
}

/// The commit has no limit, but a branch that a sibling's failure stops has
/// its own to unwind in.
#[test]
fn a_branch_of_a_commit_that_is_cancelled_has_a_limit() {
    let s = Script::new();
    let (begin, end) = commit();
    let left = Rc::new(RefCell::new(Vec::new()));
    let to = left.clone();
    let look = s.add([does(move |cx| {
        let signals = cx.task().unwrap().signals();
        to.borrow_mut().push(signals.time_left());
    })]);
    let fails = s.add([Sleep(1), FailA]);
    let other = s.add([Call(look), defer(Call(look)), Sleep(5)]);
    let f = s.add([begin, Parallel(vec![fails, other]), end]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(50));
    assert_eq!(s.run(&sim, turn, f), failed("A"));
    assert_eq!(*left.borrow(), [None, Some(ms(30_000))]);
}

/// Nor does that of the commit stand for the limit of a branch which fails
/// with a signal by itself, though the same is held back above it.
#[test]
fn a_branch_of_a_commit_that_fails_with_a_signal_has_a_limit() {
    let s = Script::new();
    let (begin, end) = commit();
    let fails = s.add([Sleep(5), defer(Sleep(3_600_000)), FailWith(Cancel)]);
    let f = s.add([begin, Parallel(vec![fails]), end]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(1), Cancel);
    assert_eq!(s.run(&sim, turn, f), ended(Cancel));
    assert_eq!(sim.elapsed(), ms(30_005));
}

/// Safe code can leak the guard, or keep it: the commit is over when the task
/// that has begun it has ended.
#[test]
fn a_guard_that_is_never_dropped_ends_with_its_task() {
    // Miri takes no leak for a good end.
    let ways: &[bool] = if cfg!(miri) { &[false] } else { &[false, true] };
    for &leaks in ways {
        let s = Script::new();
        let kept = Rc::new(RefCell::new(Vec::new()));
        let to = kept.clone();
        let branch = s.add([does(move |cx| {
            let guard = cx.task().unwrap().signals().commit().unwrap();
            if leaks {
                std::mem::forget(guard);
            } else {
                to.borrow_mut().push(guard);
            }
        })]);
        let f = s.add([
            Parallel(vec![branch]),
            defer(Sleep(3_600_000)),
            Sleep(3_600_000),
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(1));
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Abandoned);
        assert_eq!(sim.elapsed(), ms(30_001));
        // Later it says nothing any more.
        kept.take();
    }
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

/// The same wait may go on when the turn inside has ended: the native that
/// serves a connection says goodbye.
#[test]
fn a_signal_is_due_as_soon_as_the_turn_inside_has_ended() {
    let s = Script::new();
    let f = s.add([native(|cx| {
        let task = cx.task().unwrap();
        let message = task.inner_turn(TurnKind::SocketMessage);
        let message = message.run([], async |task: Task<'_>, []| {
            let sent = task.until_signal(task.sleep(ms(50))).await;
            assert_eq!(sent, Err(Cancel));
            task.sleep(ms(5)).await;
            Ok(())
        });
        let goodbye = task.sleep(ms(100));
        cx.wait(Box::pin(async move {
            assert_eq!(message.await, TurnEnd::Value(()));
            goodbye.await;
            Completion::Ready(Value::Void)
        }))
    })]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::SocketOpening);
    sim.raise_at(&turn.signals(), ms(10), Cancel);
    assert_eq!(s.run(&sim, turn, f), ended(Cancel));
    assert_eq!(sim.elapsed(), ms(15));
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

/// What the turn around has handed down goes over to the next turn with the
/// task, whatever its own turn is.
#[test]
fn a_turn_inside_that_goes_over_keeps_what_it_was_handed() {
    for kind in ALL {
        let s = Script::new();
        let around = Rc::new(RefCell::new(None));
        let (known, to) = (around.clone(), around.clone());
        let message = s.add([
            does(move |cx| {
                let around: &Option<Signals> = &known.borrow();
                around.as_ref().unwrap().raise(kind);
                let task = cx.task().unwrap();
                task.leave_turn().unwrap();
                let effects = Box::new(PlainEffects::new());
                let next = TurnKind::SocketClosing;
                task.go_over(next, None, effects).unwrap();
            }),
            Pause,
            Say("not reached"),
        ]);
        let f = s.add([
            does(move |cx| {
                to.replace(Some(cx.task().unwrap().signals()));
            }),
            s.turn_inside(message, |t| t),
            Pause,
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::SocketOpening);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        let inside = format!("the turn inside: Failed(Signal({kind:?}))");
        assert_eq!(s.said(), [inside]);
        around.take();
    }
}

/// One that it unwinds by already is not pending again.
#[test]
fn a_turn_inside_that_goes_over_has_a_signal_once() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::SocketOpening);
    let turn = turn.run([], async |task: Task<'_>, []| {
        let around = task.signals();
        let inside = task.inner_turn(TurnKind::SocketMessage);
        let inside = inside.run([], async move |task: Task<'_>, []| {
            around.raise(Cancel);
            assert_eq!(task.until_signal(task.sleep(ms(1))).await, Err(Cancel));
            task.leave_turn().unwrap();
            assert_eq!(task.signals().unwinding(), Some(Cancel));
            assert_eq!(task.signals().pending(), None);
            Ok(())
        });
        assert_eq!(inside.await, TurnEnd::Value(()));
        assert_eq!(task.signals().due(), Some(Cancel));
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
}

// ── A retry that is handled ────────────────────────────────────────────────

/// A commit can end by a `Retry` while its guard is still there. The next run
/// may take longer than the time that the last had to unwind.
#[test]
fn a_retry_that_is_handled_within_a_commit_leaves_no_limit() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let turn = turn.run([], async |task: Task<'_>, []| {
        let signals = task.signals();
        let guard = signals.commit().unwrap();
        signals.begin_unwinding(Retry);
        assert_eq!(signals.time_left(), None);
        assert!(signals.retry_handled());
        task.sleep(ms(40_000)).await;
        drop(guard);
        Ok(())
    });
    let mut turn = pin!(turn);
    let mut polls = 0;
    let end = std::future::poll_fn(|cx| {
        polls += 1;
        assert!(polls < 10, "it is polled for nothing");
        turn.as_mut().poll(cx)
    });
    assert_eq!(sim.block_on(end), TurnEnd::Value(()));
    assert_eq!(sim.elapsed(), ms(40_000));
}

/// The branch has no way to run the whole turn again, and all of it waits for
/// the branch.
#[test]
fn a_transaction_in_a_branch_does_not_handle_the_retry_of_its_turn() {
    let s = Script::new();
    let block = s.add([Say("block"), Sleep(10), Say("not reached")]);
    let branch = s.add([s.transaction(block), Say("not reached")]);
    let f = s.add([Parallel(vec![branch]), Say("not reached")]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(5), Retry);
    assert_eq!(s.run(&sim, turn, f), ended(Retry));
    assert_eq!(s.said(), ["block"]);
    assert_eq!(sim.elapsed(), ms(5));
}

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
    // So for whoever cancels from outside, of whom the least generous counts.
    for (allowed, limit) in [
        (vec![ms(5)], 5),
        (vec![ms(90_000)], 30_000),
        (vec![ms(9), ms(5), ms(7)], 5),
    ] {
        let cancels = move |s: &Signals| {
            let canceller = s.canceller();
            canceller.cancel();
            for allowed in &allowed {
                canceller.cancel_within(*allowed);
            }
        };
        assert_eq!(unwinding(60_000, cancels), (true, ms(limit)));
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
