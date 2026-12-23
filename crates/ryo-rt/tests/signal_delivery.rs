//! When a signal is delivered to a task that holds nothing back (§11.5), and
//! what bounds its statements.

mod task_support;

use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use ryo_rt::abi::SignalKind::{self, Cancel, Deadline, Retry};
use ryo_rt::abi::{Completion, Failure, FaultKind, Value};
use ryo_rt::layout::Duration as Micros;
use ryo_rt::signal::{CheckMode, Moment, Monotonic, Signals};
use ryo_rt::task::testing::{Point, TestTime};
use ryo_rt::task::{Checked, Ending, Runtime, Task, TurnEnd, TurnKind};
use ryo_rt::time::TestClock;
use task_support::*;

const ALL: [SignalKind; 3] = [Cancel, Deadline, Retry];

#[test]
fn at_a_wait_the_innermost_frame_fails_first() {
    for kind in ALL {
        for point in [Point::BeforeWait(2), Point::InWait(2)] {
            let s = Script::new();
            let inner = s.add([
                defer(Say("inner deferred 1")),
                defer(Say("inner deferred 2")),
                Pause,
                Say("still there"),
                Sleep(1_000),
                Say("not reached"),
            ]);
            let f = s.add([
                defer(Say("outer deferred")),
                Call(inner),
                Say("not reached"),
            ]);
            let sim = s.sim();
            sim.raise("1", point, kind);
            let turn = sim.runtime().turn(TurnKind::Request);
            let signals = turn.signals();
            assert_eq!(s.run(&sim, turn, f), ended(kind));
            let lines = [
                "still there",
                "inner deferred 2",
                "inner deferred 1",
                "outer deferred",
            ];
            assert_eq!(s.said(), lines);
            assert_eq!(sim.elapsed(), ms(0), "the sleep has not run");
            assert!(sim.reached_all_points());
            assert_eq!(signals.pending(), None);
            assert_eq!(signals.unwinding(), Some(kind));
        }
    }
}

/// Says when it is first polled and when it is dropped, and ends after `time`.
struct Statement {
    script: Rc<Script>,
    sleep: ryo_rt::task::Nap,
    begun: bool,
}

impl Future for Statement {
    type Output = ();

    fn poll(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<()> {
        if !std::mem::replace(&mut self.begun, true) {
            self.script.say("begun");
        }
        std::pin::Pin::new(&mut self.sleep).poll(cx)
    }
}

impl Drop for Statement {
    fn drop(&mut self) {
        self.script.say("dropped");
    }
}

fn statement(s: &Rc<Script>, time: u64) -> Step {
    let script = s.clone();
    waits(move |task| Statement {
        script: script.clone(),
        sleep: task.sleep(ms(time)),
        begun: false,
    })
}

#[test]
fn what_is_in_flight_is_dropped_before_the_deferred_code_runs() {
    for kind in ALL {
        let s = Script::new();
        let f = s.add([defer(Say("deferred")), statement(&s, 10)]);
        let sim = s.sim();
        sim.raise("1", Point::InWait(1), kind);
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        assert_eq!(s.said(), ["begun", "dropped", "deferred"]);
    }
}

#[test]
fn what_has_not_begun_never_does() {
    for kind in ALL {
        let s = Script::new();
        let f = s.add([raises(kind), statement(&s, 10)]);
        assert_eq!(s.end_of(f), ended(kind));
        assert_eq!(s.said(), ["dropped"]);
    }
}

/// *Interim.*
#[test]
fn a_wait_that_is_ready_at_the_same_time_loses() {
    for kind in ALL {
        let s = Script::new();
        let f = s.add([statement(&s, 10), Say("not reached")]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        sim.raise_at(&turn.signals(), ms(10), kind);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        assert_eq!(s.said(), ["begun", "dropped"]);
        assert_eq!(sim.elapsed(), ms(10));
    }
}

#[test]
fn at_the_next_iteration_of_a_loop() {
    for kind in ALL {
        let s = Script::new();
        let f = s.add([
            defer(Say("deferred")),
            Loop(3),
            raises(kind),
            Say("before the loop"),
            Loop(1),
            Say("not reached"),
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        assert_eq!(s.said(), ["before the loop", "deferred"]);
        // The raised signal has spent the word: that check was slow, and the
        // ones before were not.
        assert_eq!(sim.counts("1"), (0, 1));
    }
}

#[test]
fn a_long_loop_yields_and_is_stopped() {
    for kind in ALL {
        let s = Script::new();
        let f = s.add([Loop(1_000), Say("not reached")]);
        let sim = s.sim_builder().runtime(|r| r.budget(100)).build();
        sim.raise("1", Point::AtCheck(3), kind);
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        // Two yields, and then the check that delivers.
        assert_eq!(sim.counts("1"), (2, 3));
        assert_eq!(s.said(), Vec::<String>::new());
    }
}

#[test]
fn a_loop_lets_the_others_run() {
    let s = Script::new();
    let long = s.add([Loop(250), Say("the loop is over")]);
    let short = s.add([Say("one"), Pause, Say("two")]);
    let f = s.add([Parallel(vec![long, short])]);
    let sim = s.sim_builder().runtime(|r| r.budget(100)).build();
    let turn = sim.runtime().turn(TurnKind::Test);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    assert_eq!(s.said(), ["one", "two", "the loop is over"]);
}

#[test]
fn no_signal_interrupts_code_without_waits_and_loops() {
    for kind in ALL {
        let s = Script::new();
        let inner = s.add([Say("inner"), Return(7)]);
        let f = s.add([
            Pause,
            raises(kind),
            // A native without a wait is no place to deliver at either.
            does(|_| {}),
            Call(inner),
            Say("to the end"),
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        let signals = turn.signals();
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(7));
        assert_eq!(s.said(), ["inner", "to the end"]);
        // The signal has found no place, and stays pending to the end.
        assert_eq!(signals.pending(), Some(kind));
        assert!(signals.is_pending(kind));
        assert_eq!(signals.unwinding(), None);
    }
}

/// *Interim:* cancellation, then deadline, then retry.
#[test]
fn of_two_signals_the_first_kind_is_delivered_and_the_other_stays() {
    for a in ALL {
        for b in ALL.into_iter().filter(|&b| b != a) {
            for at_a_loop in [false, true] {
                let s = Script::new();
                let stop = if at_a_loop { Loop(1) } else { Pause };
                let f = s.add([defer(Pause), raises(a), raises(b), stop]);
                let sim = s.sim();
                let turn = sim.runtime().turn(TurnKind::Request);
                let signals = turn.signals();
                let order = |k| ALL.iter().position(|&x| x == k);
                let (first, other) = if order(a) < order(b) { (a, b) } else { (b, a) };
                assert_eq!(s.run(&sim, turn, f), ended(first));
                assert_eq!(signals.pending(), Some(other));
            }
        }
    }
}

#[test]
fn a_native_that_calls_back_fails_after_its_function() {
    for kind in ALL {
        let s = Script::new();
        let inner = s.add([defer(Say("function")), Pause, Pause]);
        let middle = s.add([
            defer(Say("native's caller")),
            s.calls_back(inner, Duration::ZERO),
        ]);
        let f = s.add([defer(Say("outer")), s.calls_back(middle, Duration::ZERO)]);
        let sim = s.sim();
        sim.raise("1", Point::InWait(2), kind);
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        assert_eq!(s.said(), ["function", "native's caller", "outer"]);
    }
}

/// What the wait gave holds frames with deferred code, so the waits around it
/// deliver nothing until those frames have gone on.
#[test]
fn a_wait_around_one_that_has_ended_delivers_nothing() {
    let s = Script::new();
    let inner = s.add([
        defer(Say("function")),
        Pause,
        Say("the function goes on"),
        Pause,
        Say("not reached"),
    ]);
    // It breaks the rule for natives, and waits before it goes on.
    let f = s.add([defer(Say("outer")), s.calls_back(inner, ms(10))]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(5), Cancel);
    assert_eq!(s.run(&sim, turn, f), ended(Cancel));
    assert_eq!(s.said(), ["the function goes on", "function", "outer"]);
    // The native waited after each: the first time nobody delivered, and the
    // second time the task was unwinding.
    assert_eq!(sim.elapsed(), ms(20));
}

/// It is due from the start, and no wait begins.
#[test]
fn a_turn_without_any_time_stops_at_its_first_wait() {
    let s = Script::new();
    let begins = waits(|_| async { unreachable!("nothing begins") });
    let f = s.add([Say("one"), Parallel(vec![s.add([Say("branch")])])]);
    let g = s.add([Say("two"), begins]);
    let h = s.add([Say("three"), Return(3)]);
    for (f, end) in [
        (f, ended(Deadline)),
        (g, ended(Deadline)),
        (h, TurnEnd::Value(3)),
    ] {
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(0));
        assert_eq!(s.run(&sim, turn, f), end);
        assert_eq!(sim.elapsed(), ms(0));
    }
    assert_eq!(s.said(), ["one", "two", "three"]);
}

// ── The deadline ───────────────────────────────────────────────────────────

#[test]
fn a_deadline_wakes_a_task_that_waits() {
    let s = Script::new();
    let f = s.add([defer(Say("deferred")), Sleep(1_000), Say("not reached")]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(20));
    assert_eq!(s.run(&sim, turn, f), ended(Deadline));
    assert_eq!(sim.elapsed(), ms(20));
    assert_eq!(s.said(), ["deferred"]);
}

#[test]
fn a_turn_that_ends_in_time_has_no_deadline_left() {
    let s = Script::new();
    let f = s.add([Sleep(19)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(20));
    let signals = turn.signals();
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    assert_eq!(sim.elapsed(), ms(19));
    assert_eq!(signals.pending(), None);
}

#[test]
fn a_slow_check_reads_the_clock() {
    let s = Script::new();
    let f = s.add([Loop(1_000)]);
    let builder = s.sim_builder();
    let clock = Arc::new(TestClock::with_base(builder.time().clone()));
    let sim = builder
        .runtime(|r| r.budget(100).clock(clock.clone()))
        .build();
    sim.at("1", Point::AtCheck(4), move |_| {
        clock.advance(Micros(20_000)).unwrap();
    });
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(20));
    assert_eq!(s.run(&sim, turn, f), ended(Deadline));
    // The fourth has not waited.
    assert_eq!(sim.counts("1"), (3, 4));
}

/// §11.5(6).
#[test]
fn the_time_left_bounds_what_a_turn_begins() {
    let s = Script::new();
    let seen = Rc::new(Cell::new([None; 4]));
    let look = |i: usize| {
        let seen = seen.clone();
        does(move |cx| {
            let mut all = seen.get();
            all[i] = cx.task().unwrap().signals().time_left();
            seen.set(all);
        })
    };
    let f = s.add([
        look(0),
        Sleep(30),
        look(1),
        // Under a signal: what is left to unwind.
        defer(look(3)),
        defer(Sleep(1_000)),
        defer(look(2)),
        Sleep(1_000),
    ]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(100));
    assert_eq!(s.run(&sim, turn, f), ended(Deadline));
    assert_eq!(
        seen.get(),
        [
            Some(ms(100)),
            Some(ms(70)),
            Some(ms(30_000)),
            Some(ms(29_000))
        ]
    );
    let free = sim.runtime().turn(TurnKind::Test).signals();
    assert_eq!((free.deadline(), free.time_left()), (None, None));
}

/// Deferred code that runs without a signal has the deadline.
#[test]
fn deferred_code_after_an_error_is_bounded_by_the_deadline() {
    let s = Script::new();
    let seen = Rc::new(Cell::new(None));
    let to = seen.clone();
    let f = s.add([
        defer(does(move |cx| {
            to.set(cx.task().unwrap().signals().time_left());
        })),
        FailA,
    ]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(100));
    assert_eq!(s.run(&sim, turn, f), failed("A"));
    assert_eq!(seen.get(), Some(ms(100)));
}

// ── Another thread ─────────────────────────────────────────────────────────

#[test]
fn another_thread_cancels_a_turn_that_waits_or_loops() {
    let s = Script::new();
    let sleeps = s.add([Sleep(1_000)]);
    let loops = s.add([Loop(u32::MAX)]);
    for (f, point) in [
        (sleeps, Point::InWait(1)),
        (sleeps, Point::BeforeWait(1)),
        (loops, Point::AtCheck(3)),
    ] {
        let sim = s.sim_builder().runtime(|r| r.budget(100)).build();
        let turn = sim.runtime().turn(TurnKind::Request);
        let canceller = turn.signals().canceller();
        sim.at("1", point, move |_| {
            std::thread::spawn(move || canceller.cancel())
                .join()
                .unwrap();
        });
        assert_eq!(s.run(&sim, turn, f), ended(Cancel));
        assert_eq!(sim.elapsed(), ms(0));
    }
}

/// A signal that comes up while a wait is polled ends that wait, though nobody
/// wakes it.
#[test]
fn a_signal_raised_in_the_poll_of_a_wait_ends_it() {
    for of_the_body in [false, true] {
        let s = Script::new();
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        let turn = turn.run([], async |task: Task<'_>, []| {
            let (signals, nap) = (task.signals(), task.sleep(ms(50)));
            let waits = async move {
                signals.raise(Cancel);
                nap.await;
            };
            if of_the_body {
                assert_eq!(task.until_signal(waits).await, Err(Cancel));
                return Err::<(), _>(Failure::Signal(Cancel));
            }
            let waits = async move {
                waits.await;
                Completion::Ready(Value::Void)
            };
            match task.wait(Box::pin(waits)).await {
                Completion::Failed(failure) => Err(failure),
                _ => panic!("the signal is due"),
            }
        });
        assert_eq!(sim.block_on(turn), ended(Cancel));
        assert_eq!(sim.elapsed(), ms(0));
    }
}

/// Time that passes between two looks of the worker counts: with a deadline
/// that is over by then, a wait does not begin.
#[test]
fn a_wait_does_not_begin_after_the_deadline() {
    let s = Script::new();
    let base = Arc::new(TestTime::new());
    let clock = Arc::new(TestClock::with_base(base));
    let (script, slow) = (s.clone(), clock.clone());
    let f = s.add([
        does(move |_| slow.advance(Micros(10_000)).unwrap()),
        native(move |cx| {
            let script = script.clone();
            cx.wait(Box::pin(async move {
                script.say("begins".to_owned());
                Completion::Ready(Value::Void)
            }))
        }),
    ]);
    let runtime = Runtime::builder(s.descs().clone(), s.clone()).clock(clock);
    let turn = runtime.build().turn(TurnKind::Request).timeout(ms(5));
    let script = s.clone();
    let mut turn = Box::pin(turn.run([], async move |task: Task<'_>, []| {
        script.call_in(&task, f).await
    }));
    let mut cx = Context::from_waker(Waker::noop());
    let end = turn.as_mut().poll(&mut cx);
    assert_eq!(end, Poll::Ready(ended(Deadline)));
    assert_eq!(s.said(), Vec::<String>::new());
}

/// Where a loop cannot wait, its slow check gives it a whole budget as well.
#[test]
fn a_check_that_cannot_wait_fills_the_word() {
    let s = Script::new();
    let sim = s.sim_builder().runtime(|r| r.budget(100)).build();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async |task: Task<'_>, []| {
        let budget = &task.words().budget;
        let mut slow_ones = Vec::new();
        for i in 1..=350 {
            let (next, slow) = budget.get().step(false);
            budget.set(next);
            if slow {
                slow_ones.push(i);
                let checked = task.slow_check(false, CheckMode::Deliver);
                assert!(matches!(checked, Checked::GoOn));
            }
        }
        Ok(slow_ones)
    });
    let TurnEnd::Value(slow_ones) = sim.block_on(turn) else {
        panic!("it goes on");
    };
    assert_eq!(slow_ones, [100, 200, 300]);
}

/// An endless loop without a place to wait gives the runtime no chance to drop
/// it. So past the limit for unwinding its checks fail (§9.6(6)): in deferred
/// code, in a branch that deferred code starts, and in a turn inside.
#[test]
fn a_loop_of_deferred_code_that_cannot_wait_ends_at_the_limit() {
    /// Where the loop runs.
    #[derive(Clone, Copy)]
    enum Place {
        Here,
        Branch,
        TurnInside,
    }
    /// Counts the slow checks, a second apart, that let it go on.
    fn checks(task: &Task<'_>, clock: &TestClock<Arc<TestTime>>) -> (u32, Option<SignalKind>) {
        for n in 0..1_000 {
            clock.advance(Micros(1_000_000)).unwrap();
            match task.slow_check(false, CheckMode::Deliver) {
                Checked::GoOn => {}
                Checked::Fail(kind) => return (n, Some(kind)),
                Checked::Wait(_) => panic!("it cannot wait"),
            }
        }
        (1_000, None)
    }
    for kind in ALL {
        for place in [Place::Here, Place::Branch, Place::TurnInside] {
            let s = Script::new();
            let builder = s.sim_builder();
            let clock = Arc::new(TestClock::with_base(builder.time().clone()));
            let builder = builder.runtime(|r| r.budget(100).clock(clock.clone()));
            let sim = builder.build();
            let turn = sim.runtime().turn(TurnKind::Test);
            sim.raise_at(&turn.signals(), ms(5_000), kind);
            let seen = Rc::new(Cell::new((0, None)));
            let sees = seen.clone();
            let script = s.clone();
            let turn = turn.run([], async move |task: Task<'_>, []| {
                let ended = task.until_signal(task.sleep(ms(100_000))).await;
                assert_eq!(ended, Err(kind));
                match place {
                    Place::Here => {
                        sees.set(checks(&task, &clock));
                        // The next loop ends at once: its word is spent.
                        assert_eq!(task.words().budget.get().left(), 1);
                        assert_eq!(checks(&task, &clock), (0, Some(kind)));
                    }
                    // Neither of the others hears of a signal, but they have
                    // no more time either.
                    Place::Branch => {
                        let branch = script.add([native(move |cx| {
                            let task = cx.task().unwrap().clone();
                            sees.set(checks(&task, &clock));
                            cx.fail(Failure::Signal(kind))
                        })]);
                        let branches = script.add([Parallel(vec![branch])]);
                        assert!(script.call_in(&task, branches).await.is_err());
                    }
                    Place::TurnInside => {
                        let turn = task.inner_turn(TurnKind::Test);
                        let turn = turn.run([], async move |task: Task<'_>, []| {
                            sees.set(checks(&task, &clock));
                            Ok(())
                        });
                        turn.await;
                    }
                }
                Err::<(), _>(Failure::Signal(kind))
            });
            // A task that waits for its branch is dropped there: it is late.
            let end = match place {
                Place::Branch => TurnEnd::Abandoned,
                Place::Here | Place::TurnInside => ended(kind),
            };
            assert_eq!(sim.block_on(turn), end);
            assert_eq!(seen.get(), (29, Some(kind)));
        }
    }
}

/// A check that holds back delivers nothing, whatever the time.
#[test]
fn a_check_that_holds_back_never_fails() {
    let s = Script::new();
    let builder = s.sim_builder();
    let clock = Arc::new(TestClock::with_base(builder.time().clone()));
    let sim = builder.runtime(|r| r.clock(clock.clone())).build();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        task.signals().raise(Cancel);
        for _ in 0..100 {
            clock.advance(Micros(1_000_000)).unwrap();
            let checked = task.slow_check(false, CheckMode::Hold);
            assert!(matches!(checked, Checked::GoOn));
        }
        let checked = task.slow_check(false, CheckMode::Deliver);
        assert!(matches!(checked, Checked::Fail(Cancel)));
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
}

/// The checks of a turn inside look at the turn around it as well.
#[test]
fn a_loop_of_a_turn_inside_sees_a_cancellation_of_the_turn_around_it() {
    let s = Script::new();
    let message = s.add([Loop(100_000)]);
    let f = s.add([s.turn_inside(message, |t| t), Pause, Say("not reached")]);
    let sim = s.sim_builder().runtime(|r| r.budget(100)).build();
    let turn = sim.runtime().turn(TurnKind::SocketOpening);
    let canceller = turn.signals().canceller();
    sim.at("1/0", Point::AtCheck(3), move |_| canceller.cancel());
    assert_eq!(s.run(&sim, turn, f), ended(Cancel));
    // The first two checks have yielded.
    assert_eq!(sim.counts("1/0"), (2, 3));
    assert_eq!(s.said(), ["the turn inside: Failed(Signal(Cancel))"]);
}

/// Makes checks that cannot wait, a second apart, and calls `third` at the
/// third. Gives how many it took until one failed, and by what.
fn spins(
    task: &Task<'_>,
    clock: &TestClock<Arc<TestTime>>,
    third: impl FnOnce(),
) -> (u32, Option<SignalKind>) {
    let mut third = Some(third);
    for n in 1..100 {
        if n == 3 {
            third.take().unwrap()();
        }
        clock.advance(Micros(1_000_000)).unwrap();
        match task.slow_check(false, CheckMode::Deliver) {
            Checked::GoOn => {}
            Checked::Fail(kind) => return (n, Some(kind)),
            Checked::Wait(_) => panic!("this check cannot wait"),
        }
    }
    (100, None)
}

/// A loop beside the body of its turn that cannot wait keeps the worker, so
/// nobody but its own checks can tell it that the turn is cancelled. Once the
/// body is over that is for the loop as well; while it runs, the loop goes on
/// for as long as the body may.
#[test]
fn a_loop_beside_the_body_sees_what_comes_for_the_turn() {
    #[derive(Clone, Copy, Debug)]
    enum Place {
        First,
        Branch,
        /// In one that another has started, which is over.
        Second,
        /// In a turn inside it.
        Inside,
    }
    for place in [Place::First, Place::Branch, Place::Second, Place::Inside] {
        // Whether there is a turn around the one that is cancelled.
        for (nested, body_waits) in [(false, false), (false, true), (true, false), (true, true)] {
            let s = Script::new();
            let builder = s.sim_builder();
            let clock = Arc::new(TestClock::with_base(builder.time().clone()));
            let sim = builder.runtime(|r| r.clock(clock.clone())).build();
            let seen = Rc::new(Cell::new((0, None)));
            let turn = sim.runtime().turn(TurnKind::SocketOpening);
            let canceller = turn.signals().canceller();
            let (script, sees) = (s.clone(), seen.clone());
            let work = async move |task: &Task<'_>| {
                let looks = move |task: &Task<'_>| {
                    sees.set(spins(task, &clock, || canceller.cancel_within(ms(5_000))));
                };
                task.continuation().start(move |task| async move {
                    match place {
                        Place::First => looks(&task),
                        Place::Branch => {
                            let looks = Cell::new(Some(looks));
                            let branch = script.add([does(move |cx| {
                                looks.take().unwrap()(cx.task().unwrap());
                            })]);
                            let all = script.add([Parallel(vec![branch])]);
                            // The cancellation ends it, or the limit does.
                            let _ = script.call_in(&task, all).await;
                        }
                        Place::Second => {
                            task.continuation().start(move |task| async move {
                                looks(&task);
                                Ok(())
                            });
                        }
                        Place::Inside => {
                            let turn = task.inner_turn(TurnKind::Test);
                            let turn = turn.run([], async move |task: Task<'_>, []| {
                                looks(&task);
                                Ok(())
                            });
                            turn.await;
                        }
                    }
                    Ok(())
                });
                if body_waits {
                    let _ = task.until_signal(task.sleep(ms(3_600_000))).await;
                }
            };
            let turn = turn.run([], async move |task: Task<'_>, []| {
                if nested {
                    let turn = task.inner_turn(TurnKind::SocketMessage);
                    let turn = turn.run([], async move |task: Task<'_>, []| {
                        work(&task).await;
                        Ok(())
                    });
                    turn.await;
                } else {
                    work(&task).await;
                }
                Ok(())
            });
            sim.block_on(turn);
            let checks = if body_waits { 8 } else { 3 };
            let case = format!("{place:?}, nested {nested}, the body waits {body_waits}");
            assert_eq!(seen.get(), (checks, Some(Cancel)), "{case}");
            nothing_is_left(&sim);
        }
    }
}

#[test]
fn another_thread_cancels_a_continuation_turn_alone() {
    let s = Script::new();
    let sleeps = s.add([Say("begins"), Sleep(1_000), Say("not reached")]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let script = s.clone();
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let turn = task
            .continuation()
            .call(script.value(&task, sleeps), vec![]);
        let canceller = turn.signals().canceller();
        task.sleep(ms(5)).await;
        std::thread::spawn(move || canceller.cancel())
            .join()
            .unwrap();
        assert_eq!(turn.ended().await, Ending::Signal(Cancel));
        assert_eq!(task.signals().pending(), None);
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    assert_eq!((s.said(), sim.elapsed()), (vec!["begins".into()], ms(5)));
}

#[test]
fn a_turn_that_was_cancelled_before_it_began_stops_at_its_first_wait() {
    let s = Script::new();
    let f = s.add([Say("begins"), Pause, Say("not reached")]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let canceller = turn.signals().canceller();
    canceller.cancel_within(ms(5));
    assert_eq!(s.run(&sim, turn, f), ended(Cancel));
    assert_eq!(s.said(), ["begins"]);
    // It does nothing to one that has ended.
    canceller.cancel();
}

// ── Without a wait of the task ─────────────────────────────────────────────

#[test]
fn a_future_tells_when_a_signal_is_due() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let signals: Signals = turn.signals();
    let told = sim.spawn({
        let signals = signals.clone();
        async move { signals.until_due().await }
    });
    // One that is asked for while the task unwinds tells of nothing that is
    // held back.
    let held = Rc::new(Cell::new(None));
    let to = held.clone();
    let f = s.add([
        defer(raises(Cancel)),
        defer(does(move |cx| {
            to.set(Some(cx.task().unwrap().signals().until_due()));
        })),
        Sleep(10),
        raises(Deadline),
        Sleep(10),
    ]);
    assert_eq!(told.take(), None);
    assert_eq!(s.run(&sim, turn, f), ended(Deadline));
    // The task has delivered it by now.
    sim.run();
    assert_eq!(told.take(), Some(Deadline));
    let mut held = Box::pin(held.take().unwrap());
    let mut cx = Context::from_waker(Waker::noop());
    assert!(held.as_mut().poll(&mut cx).is_pending());
}

/// So does one that waits when a statement fails with a signal.
#[test]
fn a_future_tells_of_a_signal_that_the_task_fails_with() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let told = turn.signals().until_due();
    let (script, time) = (s.clone(), sim.time().clone());
    sim.spawn(async move {
        let kind = told.await;
        script.say(format!("{kind:?} after {:?}", Monotonic::moment(&*time)));
    });
    let f = s.add([defer(Sleep(5)), Sleep(10), FailWith(Retry)]);
    assert_eq!(s.run(&sim, turn, f), ended(Retry));
    let at = Moment::START.after(ms(10));
    assert_eq!(s.said(), [format!("Retry after {at:?}")]);
}

/// One that is asked for while the task unwinds waits for that to be over,
/// and does not miss what comes then.
#[test]
fn a_future_asked_for_during_an_unwinding_tells_of_the_next_signal() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let signals = task.signals();
        signals.begin_unwinding(Retry);
        let mut told = Box::pin(signals.until_due());
        let mut cx = Context::from_waker(Waker::noop());
        assert!(told.as_mut().poll(&mut cx).is_pending());
        signals.raise(Cancel);
        assert!(told.as_mut().poll(&mut cx).is_pending(), "it is held back");
        assert!(signals.retry_handled());
        // Delivered before anybody has polled the future again.
        assert_eq!(task.until_signal(task.sleep(ms(1))).await, Err(Cancel));
        assert_eq!(told.as_mut().poll(&mut cx), Poll::Ready(Cancel));
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
}

/// One that was asked for before tells of a `Retry` that has come and has been
/// handled since.
#[test]
fn a_future_tells_of_a_signal_that_was_handled_before_it_was_polled() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let turn = turn.run([], async |task: Task<'_>, []| {
        let signals = task.signals();
        let told = signals.until_due();
        signals.raise(Retry);
        assert_eq!(task.until_signal(task.sleep(ms(1))).await, Err(Retry));
        assert!(signals.retry_handled());
        assert_eq!(told.await, Retry);
        assert_eq!(signals.pending(), None);
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
}

/// The body of a turn waits for futures of its own.
#[test]
fn a_signal_ends_a_wait_of_the_body() {
    for kind in ALL {
        let s = Script::new();
        let sim = s.sim();
        let script = s.clone();
        let turn = sim.runtime().turn(TurnKind::Request).run([], {
            async move |task: Task<'_>, []| {
                let sent = task.until_signal(task.sleep(ms(5))).await;
                assert_eq!(sent, Ok(()));
                let sent = task.until_signal(task.sleep(ms(50))).await;
                script.say(format!("{sent:?}"));
                assert_eq!(task.signals().unwinding(), Some(kind));
                // What tidies up may wait: signals are held back.
                assert_eq!(task.until_signal(task.sleep(ms(5))).await, Ok(()));
                Err::<(), _>(Failure::Signal(sent.unwrap_err()))
            }
        });
        sim.raise("1", Point::InWait(2), kind);
        assert_eq!(sim.block_on(turn), ended(kind));
        assert_eq!(s.said(), [format!("Err({kind:?})")]);
        assert_eq!(sim.elapsed(), ms(10));
        nothing_is_left(&sim);
    }
}

/// A call inside such a wait gets the signal in its innermost frame.
#[test]
fn a_call_within_a_wait_of_the_body_fails_from_the_inside() {
    let s = Script::new();
    let f = s.add([defer(Say("deferred")), defer(Pause), Pause, Pause]);
    let sim = s.sim();
    let script = s.clone();
    let turn = sim
        .runtime()
        .turn(TurnKind::Request)
        .run([], async move |task: Task<'_>, []| {
            let call = async { script.call_in(&task, f).await.unwrap_err() };
            let ended = task.until_signal(call).await;
            script.say(format!("{ended:?}"));
            Err::<(), _>(ended.unwrap())
        });
    sim.raise("1", Point::InWait(3), Cancel);
    assert_eq!(sim.block_on(turn), ended(Cancel));
    assert_eq!(s.said(), ["deferred", "Ok(Signal(Cancel))"]);
}

// ── A panic in a poll ──────────────────────────────────────────────────────

#[test]
fn a_panic_in_a_wait_is_a_fault_there() {
    let s = Script::new();
    let f = s.add([
        defer(Say("deferred")),
        defer(Pause),
        waits(|task| {
            let nap = task.sleep(ms(1));
            async move {
                nap.await;
                panic!("a driver has a bug");
            }
        }),
        Say("not reached"),
    ]);
    let end = s.end_of(f);
    let fault = faulted(&end);
    assert_eq!(fault.kind, FaultKind::Internal);
    assert_eq!(fault.message, "a driver has a bug");
    assert_eq!(s.said(), ["deferred"]);
}

/// The one of the drop is logged, since the task has its failure already.
#[test]
fn a_panic_in_the_drop_of_what_was_in_flight_is_logged() {
    struct Bad;
    impl Drop for Bad {
        fn drop(&mut self) {
            panic!("cannot cancel");
        }
    }
    let s = Script::new();
    let f = s.add([
        defer(Say("deferred")),
        native(|cx| {
            let (nap, bad) = (cx.task().unwrap().sleep(ms(5)), Bad);
            cx.wait(Box::pin(async move {
                nap.await;
                std::mem::forget(bad);
                Completion::Ready(Value::Void)
            }))
        }),
    ]);
    let sim = s.sim();
    sim.raise("1", Point::InWait(1), Cancel);
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), ended(Cancel));
    assert_eq!(
        s.said(),
        ["logged fault internal: cannot cancel", "deferred"]
    );
}

#[test]
fn a_panic_in_the_body_ends_the_turn_with_a_fault() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim
        .runtime()
        .turn(TurnKind::Test)
        .run([], async |_: Task<'_>, []| -> Result<(), Failure<'_>> {
            panic!("the body has a bug")
        });
    let end = sim.block_on(turn);
    assert_eq!(faulted(&end).message, "the body has a bug");
    nothing_is_left(&sim);
}
