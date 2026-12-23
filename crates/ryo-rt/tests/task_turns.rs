//! The kinds of turns (§11.3): what each starts with, how a task goes over to
//! another, continuation turns, and turns inside a turn.

mod task_support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ryo_rt::abi::SignalKind::{Cancel, Deadline, Retry};
use ryo_rt::abi::{
    Completion, Effect, Failure, Fault, FaultKind, HeldEffects, NativeCx, NewObj, Owned,
    PlainEffects, Status, Value,
};
use ryo_rt::handle::{Resource, new_object};
use ryo_rt::layout::Scalar;
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::signal::{Sleep as Nap, TaskWords};
use ryo_rt::task::testing::Point;
use ryo_rt::task::{
    Continuation, Ending, LoggedFailure, ReadContext, Recorder, Task, TurnEnd, TurnFailure,
    TurnKind,
};
use task_support::*;

const KINDS: [TurnKind; 7] = [
    TurnKind::Request,
    TurnKind::SocketOpening,
    TurnKind::SocketMessage,
    TurnKind::SocketClosing,
    TurnKind::JobAttempt,
    TurnKind::Test,
    TurnKind::Continuation,
];

#[test]
fn a_turn_knows_its_kind() {
    let s = Script::new();
    let sim = s.sim();
    for kind in KINDS {
        let turn = sim
            .runtime()
            .turn(kind)
            .run([], async |task: Task<'_>, []| Ok(task.kind()));
        assert_eq!(sim.block_on(turn), TurnEnd::Value(kind));
    }
    nothing_is_left(&sim);
}

#[test]
fn the_end_of_a_turn_says_how_it_ended() {
    let s = Script::new();
    assert_eq!(s.end_of(s.add([Return(4)])), TurnEnd::Value(4));
    assert_eq!(s.end_of(s.add([FailA])), failed("A"));
    let end = s.end_of(s.add([Fault]));
    assert!(matches!(end, TurnEnd::Failed(TurnFailure::Fault(_))));
}

/// The body calls one function value after another, with arguments.
#[test]
fn a_body_calls_function_values_with_arguments() {
    let s = Script::new();
    let guard = s.add([Say("guard"), Pause]);
    let handler = s.add([SayArg("handler of"), Pause, Return(3)]);
    let sim = s.sim();
    let script = s.clone();
    let turn = sim
        .runtime()
        .turn(TurnKind::Request)
        .run([], async move |task: Task<'_>, []| {
            script.call_in(&task, guard).await?;
            let handler = task.with_cx(|cx| closure(cx, script.ids.mapper, handler));
            let eight = || Value::Scalar(ryo_rt::layout::Scalar::Int(8));
            let given = task.call(&handler, vec![eight()]).await?;
            // Arguments that do not fit.
            for args in [vec![], vec![Value::Null], vec![eight(), eight()]] {
                let end = task.call(&handler, args).await;
                assert!(matches!(end, Err(Failure::Fault(_))));
            }
            Ok(int(&given))
        });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(3));
    assert_eq!(s.said(), ["guard", "handler of 8"]);
}

/// What a turn carries is found by natives, in branches and in turns inside.
#[test]
fn a_native_finds_the_services_of_its_turn() {
    #[derive(Debug, PartialEq)]
    struct Name(&'static str);
    let s = Script::new();
    let look = {
        let script = s.clone();
        does(move |cx| {
            script.say(cx.service::<Name>().unwrap().0);
            assert_eq!(cx.service::<u32>(), Some(&7));
            assert_eq!(cx.service::<i8>(), None);
        })
    };
    let leaf = s.add([look.clone()]);
    let f = s.add([
        look,
        Parallel(vec![leaf]),
        s.turn_inside(leaf, |t| t),
        s.turn_inside(leaf, |t| t.service(Name("the message's"))),
    ]);
    let sim = s
        .sim_builder()
        .runtime(|r| r.service(Name("the worker's")).service(7u32))
        .build();
    let turn = sim.runtime().turn(TurnKind::Test);
    s.run(&sim, turn, f);
    let turn = sim.runtime().turn(TurnKind::Test);
    s.run(&sim, turn.service(Name("the turn's")), f);
    let mut said = s.said();
    said.retain(|l| !l.starts_with("the turn inside"));
    let lines = [
        "the worker's",
        "the worker's",
        "the worker's",
        "the message's",
        "the turn's",
        "the turn's",
        "the turn's",
        "the message's",
    ];
    assert_eq!(said, lines);
}

// ── Running again ──────────────────────────────────────────────────────────

/// Each run of a request has a turn, a region and a table of its own.
#[test]
fn a_caller_runs_a_request_again() {
    let s = Script::new();
    let user = s.add([Return(1)]);
    let left = Rc::new(Cell::new(2));
    let conflicts = left.clone();
    let f = s.add([
        Read(1, user),
        native(move |cx| match conflicts.get() {
            0 => Status::Done,
            n => {
                conflicts.set(n - 1);
                cx.fail(Failure::Signal(Retry))
            }
        }),
        Return(8),
    ]);
    let sim = s.sim();
    let mut runs = 0;
    let end = loop {
        runs += 1;
        let turn = sim.runtime().turn(TurnKind::Request);
        let signals = turn.signals();
        match s.run(&sim, turn, f) {
            TurnEnd::Failed(TurnFailure::Signal(Retry))
                if runs < 5 && !signals.is_pending(Cancel) => {}
            end => break end,
        }
    };
    assert_eq!((end, runs), (TurnEnd::Value(8), 3));
    let once = ["computes context 1"];
    assert_eq!(s.said(), once.repeat(3));
}

/// §11.3(4), and what the cancellation of the turn does to it.
#[test]
fn a_retry_with_a_cancellation_pending_is_not_run_again() {
    let s = Script::new();
    let f = s.add([defer(raises(Cancel)), FailWith(Retry)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let signals = turn.signals();
    assert_eq!(s.run(&sim, turn, f), ended(Retry));
    assert!(signals.is_pending(Cancel));
}

// ── Going over ─────────────────────────────────────────────────────────────

/// A socket: its opening, its messages in a turn each, and its closing.
#[test]
fn a_task_goes_over_from_opening_to_closing() {
    let s = Script::new();
    let user = s.add([Return(1)]);
    let reads = s.add([Read(1, user), Read(1, user)]);
    let sim = s.sim();
    let script = s.clone();
    let turn = sim.runtime().turn(TurnKind::SocketOpening).timeout(ms(10));
    let turn = turn.run([], async move |task: Task<'_>, []| {
        script.call_in(&task, reads).await?;
        let kept = task.with_effects(|e| e.record(Effect::Collected(Box::new(1u8))));
        assert!(kept.unwrap().is_ok());
        task.leave_turn().unwrap();
        assert_eq!(task.signals().deadline(), None);
        // The deadline of the opening does not end the connection.
        task.until_signal(task.sleep(ms(50))).await.unwrap();
        for _ in 0..2 {
            let message = task.inner_turn(TurnKind::SocketMessage).timeout(ms(10));
            let end = message.run([], async |task: Task<'_>, []| {
                script.say(format!("{:?}", task.kind()));
                script.call_in(&task, reads).await
            });
            assert_eq!(end.await, TurnEnd::Value(1));
        }
        let before = task
            .go_over(
                TurnKind::SocketClosing,
                Some(ms(20)),
                Box::new(PlainEffects::new()),
            )
            .unwrap();
        script.say(format!("{:?}", task.kind()));
        let mut before = before;
        let collected = ryo_rt::abi::take_collected::<u8>(&mut *before).unwrap();
        assert_eq!(collected, [1], "the effects of the opening");
        assert_eq!(task.signals().time_left(), Some(ms(20)));
        script.call_in(&task, reads).await?;
        let slept = task.until_signal(task.sleep(ms(50))).await;
        slept.map_err(Failure::Signal)?;
        Ok(())
    });
    assert_eq!(sim.block_on(turn), ended(Deadline));
    assert_eq!(sim.elapsed(), ms(70));
    let (computes, has) = ("computes context 1", "context 1 is 1");
    let lines = [
        computes,
        has,
        "SocketMessage",
        computes,
        has,
        "SocketMessage",
        computes,
        has,
        "SocketClosing",
        computes,
        has,
    ];
    assert_eq!(s.said(), lines);
    nothing_is_left(&sim);
}

/// Which pending signals a task takes along (*interim*).
#[test]
fn the_next_turn_begins_without_the_deadline_and_the_retry_of_the_last_one() {
    for (kind, stays) in [(Cancel, true), (Deadline, false), (Retry, false)] {
        let s = Script::new();
        let sim = s.sim();
        let turn =
            sim.runtime()
                .turn(TurnKind::SocketOpening)
                .run([], async move |task: Task<'_>, []| {
                    let signals = task.signals();
                    signals.raise(kind);
                    task.leave_turn().unwrap();
                    assert_eq!(signals.pending(), stays.then_some(Cancel));
                    let effects = Box::new(PlainEffects::new());
                    task.go_over(TurnKind::SocketClosing, None, effects)
                        .unwrap();
                    assert_eq!(signals.due(), stays.then_some(Cancel));
                    Ok(())
                });
        assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    }
}

/// A task unwinds until it ends, so a body that is stopped has no other turn
/// before it: it holds signals back there too, and its time runs on.
#[test]
fn a_task_that_unwinds_does_so_in_the_next_turn_too() {
    for (sleeps, whole) in [(100, true), (40_000, false)] {
        let s = Script::new();
        let sim = s.sim();
        let turn = sim
            .runtime()
            .turn(TurnKind::SocketOpening)
            .timeout(ms(10))
            .run([], async move |task: Task<'_>, []| {
                let signals = task.signals();
                assert_eq!(task.until_signal(task.sleep(ms(20))).await, Err(Deadline));
                let effects = Box::new(PlainEffects::new());
                task.go_over(TurnKind::SocketClosing, Some(ms(5)), effects)
                    .unwrap();
                assert_eq!(signals.unwinding(), Some(Deadline));
                assert_eq!(signals.time_left(), Some(ms(30_000)));
                assert_eq!(task.until_signal(task.sleep(ms(sleeps))).await, Ok(()));
                // It is not stopped by the same signal twice.
                assert_eq!(signals.due(), None);
                Ok(())
            });
        let end = if whole {
            TurnEnd::Value(())
        } else {
            TurnEnd::Abandoned
        };
        assert_eq!(sim.block_on(turn), end);
        nothing_is_left(&sim);
    }
}

#[test]
fn a_branch_does_not_go_over() {
    let s = Script::new();
    let branch = s.add([does(|cx| {
        let task = cx.task().unwrap();
        assert!(task.leave_turn().is_err());
        let effects = Box::new(PlainEffects::new());
        assert!(
            task.go_over(TurnKind::SocketClosing, None, effects)
                .is_err()
        );
    })]);
    let f = s.add([Parallel(vec![branch])]);
    assert_eq!(s.end_of(f), TurnEnd::Value(0));
}

/// The effects are not there while a native has them in hand.
#[test]
fn a_task_that_cannot_go_over_stays_what_it_was() {
    let s = Script::new();
    let user = s.add([Return(7)]);
    let f = s.add([Read(1, user)]);
    let script = s.clone();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::SocketOpening).timeout(ms(5));
    let turn = turn.run([], async move |task: Task<'_>, []| {
        script.call_in(&task, f).await?;
        task.with_effects(|_| {
            let effects = Box::new(PlainEffects::new());
            let next = task.go_over(TurnKind::SocketClosing, None, effects);
            assert_eq!(next.err().unwrap().kind, FaultKind::Internal);
        });
        assert_eq!(task.kind(), TurnKind::SocketOpening);
        assert_eq!(task.signals().time_left(), Some(ms(5)));
        script.call_in(&task, f).await
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(7));
    assert_eq!(s.said(), ["computes context 1", "context 1 is 7"]);
}

/// A back end keeps their address in a register.
#[test]
fn the_words_of_a_task_stay_where_they_are() {
    assert_eq!(std::mem::offset_of!(TaskWords, budget), 0);
    assert_eq!(std::mem::offset_of!(TaskWords, depth), 8);
    fn address(cx: &NativeCx<'_, '_>) -> usize {
        std::ptr::from_ref(cx.task().unwrap().words()).addr()
    }
    let s = Script::new();
    let of = Rc::new(RefCell::new(Vec::new()));
    let note = |to: &Rc<RefCell<Vec<usize>>>| {
        let to = to.clone();
        does(move |cx| to.borrow_mut().push(address(cx)))
    };
    let below = Rc::new(RefCell::new(Vec::new()));
    let branch = s.add([note(&below), Pause, note(&below)]);
    let inner = s.add([note(&of), Pause, note(&of)]);
    let f = s.add([
        note(&of),
        Call(inner),
        Parallel(vec![branch; 40]),
        note(&of),
        s.calls_back(inner, ms(0)),
        Loop(3),
        note(&of),
    ]);
    assert_eq!(s.end_of(f), TurnEnd::Value(0));
    let own = of.take();
    assert_eq!(own, vec![own[0]; 7]);
    // Each branch has words of its own.
    let mut below = below.take();
    assert!(!below.contains(&own[0]));
    below.sort_unstable();
    below.dedup();
    assert_eq!(below.len(), 40);
}

// ── Turns inside a turn ────────────────────────────────────────────────────

/// Each has a region of its own, gone when it has ended.
#[test]
fn a_turn_inside_has_a_region_of_its_own() {
    let s = Script::new();
    let message = s.add([does(|cx| {
        // An object that nobody gives back.
        let ty = &cx.descs()[cx.task().unwrap().descs().id_of_str()];
        std::mem::forget(NewObj::byte_string(cx, ty, b"left behind").unwrap());
    })]);
    let sizes = Rc::new(RefCell::new(Vec::new()));
    let measure = {
        let sizes = sizes.clone();
        does(move |cx| {
            let stats = cx.task().unwrap().region().stats();
            sizes.borrow_mut().push(stats.live());
        })
    };
    let turn = s.turn_inside(message, |t| t);
    let f = s.add([measure.clone(), turn.clone(), turn.clone(), turn, measure]);
    assert_eq!(s.end_of(f), TurnEnd::Value(0));
    let sizes = sizes.borrow();
    assert_eq!(sizes[0], sizes[1]);
    assert_eq!(s.said(), ["the turn inside: Value(0)"; 3]);
}

trait StrId {
    fn id_of_str(&self) -> ryo_rt::desc::DescId;
}

impl StrId for ryo_rt::desc::DescTable {
    fn id_of_str(&self) -> ryo_rt::desc::DescId {
        ryo_rt::desc::DescId::STR
    }
}

/// The block of a socket's messages, which has captured a handle of the
/// connection: no copy can be made of it, so each message is given a count.
#[test]
fn a_turn_inside_is_given_a_count_of_what_cannot_be_copied() {
    let s = Script::new();
    let closed = Rc::new(Cell::new(0));
    let block = s.add([Say("a message"), Pause, Return(1)]);
    let sim = s.sim();
    let script = s.clone();
    let on_close = closed.clone();
    let turn =
        sim.runtime()
            .turn(TurnKind::SocketOpening)
            .run([], async move |task: Task<'_>, []| {
                let closed = on_close.clone();
                let host = RegionHost::new(task.region(), task.descs());
                let ty = &task.descs()[script.ids.stream];
                let stream = new_object(&host, ty, Box::new(Closes(closed))).unwrap();
                let holder = task.with_cx(|cx| {
                    let ty = &cx.descs()[script.ids.holder];
                    let mut holder = NewObj::closure(cx, ty, block).unwrap();
                    holder.set(0, stream).unwrap();
                    holder.finish().unwrap()
                });
                for _ in 0..2 {
                    let message = task.inner_turn(TurnKind::SocketMessage);
                    let end = message
                        .run([holder.clone()], async |task: Task<'_>, [block]| {
                            // It is no object of this region, and works like one.
                            assert_eq!(task.region().stats().live(), 0);
                            assert!(not_copied(&task, &block));
                            let v = task.call(&block, vec![]).await?;
                            Ok(int(&v))
                        })
                        .await;
                    assert_eq!(end, TurnEnd::Value(1));
                    assert_eq!(on_close.get(), 0, "the connection still holds it");
                }
                drop(holder);
                assert_eq!(on_close.get(), 1);
                Ok(())
            });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    assert_eq!(s.said(), ["a message", "a message"]);
    nothing_is_left(&sim);
}

struct Closes(Rc<Cell<u32>>);

impl Resource for Closes {
    fn close(self: Box<Self>) {
        self.0.set(self.0.get() + 1);
    }
}

fn not_copied<'r>(task: &Task<'r>, value: &Owned<'r>) -> bool {
    let to = Region::new();
    let host = RegionHost::new(&to, task.descs());
    ryo_rt::rc::copy_out(value.val(), &host, &[]).is_err()
}

/// *Interim:* it counts on from the depth of the task around it.
#[test]
#[cfg_attr(miri, ignore = "2,000 levels take minutes")]
fn recursion_through_turns_ends_with_a_fault() {
    on_a_large_stack(turns_in_turns);
}

fn turns_in_turns() {
    let s = Script::new();
    let deepest = Rc::new(Cell::new(0));
    let to = deepest.clone();
    let look = does(move |cx| {
        let depth = cx.task().unwrap().words().depth.get();
        to.set(depth.max(to.get()));
    });
    s.add([look, s.turn_inside(0, |t| t)]);
    assert_eq!(s.end_of(0), TurnEnd::Value(0));
    assert_eq!(deepest.get(), 2_000);
    let said = s.said();
    assert_eq!(said.len(), 2_000);
    assert!(said[0].contains("StackOverflow"), "{}", said[0]);
    assert!(said[1..].iter().all(|l| l == "the turn inside: Value(0)"));
}

// ── Continuation turns ─────────────────────────────────────────────────────

/// Starts the function `function` in a continuation turn, and keeps it in
/// `to`.
fn starts(s: &Rc<Script>, function: u32, to: &Rc<RefCell<Vec<Continuation>>>) -> Step {
    let (block, to) = (s.ids.block, to.clone());
    does(move |cx| {
        let function = closure(cx, block, function);
        let task = cx.task().unwrap();
        let turn = task.continuation().timeout(ms(100)).call(function, vec![]);
        to.borrow_mut().push(turn);
    })
}

/// The same without a deadline of its own.
fn starts_unbounded(s: &Rc<Script>, function: u32, to: &Rc<RefCell<Vec<Continuation>>>) -> Step {
    let (block, to) = (s.ids.block, to.clone());
    does(move |cx| {
        let function = closure(cx, block, function);
        let turn = cx.task().unwrap().continuation().call(function, vec![]);
        to.borrow_mut().push(turn);
    })
}

/// §11.3(2): it starts with what its creator holds then, and computes the
/// rest by itself.
#[test]
fn a_continuation_starts_with_what_its_creator_holds() {
    let s = Script::new();
    let one = s.add([Return(1)]);
    let turns = Rc::default();
    let later = s.add([
        Say("later"),
        Read(1, one),
        Read(2, one),
        Pause,
        Pause,
        Read(3, one),
    ]);
    let f = s.add([
        Read(1, one),
        starts(&s, later, &turns),
        // Not held at that moment.
        Read(2, one),
        Say("the creator goes on"),
        Pause,
        Pause,
        // Nor does the creator get what the other has computed.
        Read(3, one),
        Return(5),
    ]);
    assert_eq!(s.end_of(f), TurnEnd::Value(5));
    let lines = [
        "computes context 1",
        "computes context 2",
        "the creator goes on",
        "later",
        "context 1 is 1",
        "computes context 2",
        "computes context 3",
        "computes context 3",
    ];
    assert_eq!(s.said(), lines);
}

/// The turn's future ends when both have; the region lasts as long.
#[test]
fn a_continuation_goes_on_when_its_creator_has_ended() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let later = s.add([Sleep(20), Say("later")]);
    let f = s.add([starts(&s, later, &turns), Say("done"), Return(5)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(10));
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(5));
    assert_eq!(s.said(), ["done", "later"]);
    assert_eq!(sim.elapsed(), ms(20));
    assert_eq!(turns.borrow()[0].ending(), Some(Ending::Done));
}

#[test]
fn a_continuation_has_a_deadline_and_effects_of_its_own() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let later = s.add([
        does(|cx| {
            assert_eq!(cx.task().unwrap().kind(), TurnKind::Continuation);
            assert!(cx.take_collected::<u8>().unwrap().is_empty());
            cx.record_effect(Effect::Collected(Box::new(2u8))).unwrap();
        }),
        defer(Say("later deferred")),
        Sleep(1_000),
    ]);
    let f = s.add([
        does(|cx| {
            cx.record_effect(Effect::Collected(Box::new(1u8))).unwrap();
        }),
        starts(&s, later, &turns),
        Sleep(10),
        does(|cx| assert_eq!(cx.take_collected::<u8>().unwrap(), [1])),
        Return(5),
    ]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(50));
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(5));
    assert_eq!(sim.elapsed(), ms(100));
    assert_eq!(s.said(), ["later deferred"]);
    let turn = turns.borrow()[0].clone();
    assert_eq!(turn.ending(), Some(Ending::Signal(Deadline)));
    assert_eq!(turn.signals().unwinding(), Some(Deadline));
}

#[test]
fn whoever_started_it_cancels_it() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let later = s.add([defer(Say("later deferred")), Sleep(1_000)]);
    let stop = {
        let turns = turns.clone();
        native(move |cx| {
            let turn = turns.borrow()[0].clone();
            turn.cancel();
            cx.wait(Box::pin(async move {
                assert_eq!(turn.ended().await, Ending::Signal(Cancel));
                Completion::Ready(Value::Void)
            }))
        })
    };
    let f = s.add([starts(&s, later, &turns), Pause, stop, Say("stopped")]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let signals = turn.signals();
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    assert_eq!(s.said(), ["later deferred", "stopped"]);
    assert_eq!(signals.pending(), None, "the creator goes on");
}

/// *Interim:* they go on after any other end of the body, but not after this
/// one.
#[test]
fn the_continuations_of_a_body_that_ends_by_a_signal_are_cancelled() {
    for (step, end, whole) in [
        (raises(Cancel), ended(Cancel), false),
        (FailA, failed("A"), true),
    ] {
        let s = Script::new();
        let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
        let later = s.add([defer(Say("later deferred")), Sleep(20), Say("later")]);
        let f = s.add([starts(&s, later, &turns), Pause, step, Pause]);
        assert_eq!(s.end_of(f), end);
        let said = s.said();
        assert_eq!(said.contains(&"later".into()), whole, "{said:?}");
        assert!(said.contains(&"later deferred".into()));
    }
}

/// Starts one that sleeps for so long unless it is stopped.
fn sleeper(s: &Rc<Script>, seconds: u64, to: &Rc<RefCell<Vec<Continuation>>>) -> Step {
    let (script, to) = (s.clone(), to.clone());
    does(move |cx| {
        let task = cx.task().unwrap();
        let script = script.clone();
        let turn = task.continuation().start(move |task| async move {
            let begun = task.signals().source().moment();
            let ended = task.until_signal(task.sleep(ms(1_000 * seconds))).await;
            let now = task.signals().source().moment();
            let left = task.signals().time_left().map(|t| t.as_secs());
            let slept = now.since(begun).as_secs();
            script.say(format!("{ended:?} after {slept} s, {left:?} s left"));
            ended.map_err(Failure::Signal)
        });
        to.borrow_mut().push(turn);
    })
}

/// The cancellation of a turn whose body has ended goes to those that still
/// run, in its time. Its body has ended well all the same.
#[test]
fn a_cancellation_after_the_body_reaches_the_continuations() {
    for (allowed, left) in [(None, 30), (Some(5), 5), (Some(90), 30)] {
        let s = Script::new();
        let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
        let f = s.add([
            sleeper(&s, 10_000, &turns),
            sleeper(&s, 10_000, &turns),
            Return(5),
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        let signals = turn.signals().clone();
        let canceller = signals.canceller();
        let nap = Nap::lasting(sim.time().clone(), ms(7_000));
        sim.spawn(async move {
            nap.await;
            match allowed {
                None => canceller.cancel(),
                Some(s) => canceller.cancel_within(ms(1_000 * s)),
            }
        });
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(5));
        assert_eq!(sim.elapsed(), ms(7_000));
        let line = format!("Err(Cancel) after 7 s, Some({left}) s left");
        assert_eq!(s.said(), [line.as_str(), line.as_str()]);
        assert_eq!(signals.pending(), Some(Cancel));
        for turn in turns.borrow().iter() {
            assert_eq!(turn.ending(), Some(Ending::Signal(Cancel)));
        }
    }
}

/// One that does not unwind is dropped at the end of that time, and the turn
/// is over: a worker that is told to stop can stop.
#[test]
fn a_cancelled_turn_is_over_in_time_after_its_body_as_well() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let later = s.add([defer(Sleep(1_000_000)), Sleep(1_000_000)]);
    let f = s.add([starts_unbounded(&s, later, &turns), Return(5)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(7_000), Cancel);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(5));
    assert_eq!(sim.elapsed(), ms(37_000));
    assert_eq!(turns.borrow()[0].ending(), Some(Ending::Abandoned));
}

/// Being told a second time shortens the time that is left, and does not
/// lengthen it.
#[test]
fn a_second_cancellation_after_the_body_can_only_shorten_the_time() {
    for (first, second, over) in [(20, 2, 10), (2, 20, 9), (20, 13, 21)] {
        let s = Script::new();
        let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
        let later = s.add([defer(Sleep(1_000_000)), Sleep(1_000_000)]);
        let f = s.add([starts_unbounded(&s, later, &turns), Return(5)]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        let (canceller, time) = (turn.signals().canceller(), sim.time().clone());
        sim.spawn(async move {
            Nap::lasting(time.clone(), ms(7_000)).await;
            canceller.cancel_within(ms(1_000 * first));
            Nap::lasting(time, ms(1_000)).await;
            canceller.cancel_within(ms(1_000 * second));
        });
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(5));
        assert_eq!(sim.elapsed(), ms(1_000 * over));
    }
}

/// A `Retry` asks for another run of a body that is over, and its deadline has
/// nothing left to end.
#[test]
fn no_other_signal_of_the_turn_reaches_them_after_the_body() {
    for kind in [Deadline, Retry] {
        let s = Script::new();
        let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
        let f = s.add([sleeper(&s, 60, &turns), Return(5)]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        sim.raise_at(&turn.signals(), ms(7_000), kind);
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(5));
        assert_eq!(s.said(), ["Ok(()) after 60 s, None s left"]);
    }
}

/// A commit that held the cancellation back was the last thing that the body
/// did: it has ended well, and they are told then.
#[test]
fn a_cancellation_that_a_commit_held_back_reaches_the_continuations() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let f = s.add([sleeper(&s, 10_000, &turns), commits(9_000)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(4_000), Cancel);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    assert_eq!(sim.elapsed(), ms(9_000));
    // The commit has delayed the limit.
    assert_eq!(s.said(), ["Err(Cancel) after 9 s, Some(30) s left"]);
}

/// Whatever stops the turn around it does that, before its body has ended and
/// after.
#[test]
fn a_signal_of_the_turn_around_reaches_the_continuations_of_a_turn_inside() {
    for kind in [Cancel, Deadline, Retry] {
        for (body, at) in [(0, 4_000), (9_000, 4_000), (2_000, 4_000)] {
            let s = Script::new();
            let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
            let inner = s.add([
                defer(Say("the body is over")),
                sleeper(&s, 10_000, &turns),
                Sleep(body),
            ]);
            let f = s.add([
                defer(Say("deferred")),
                s.turn_inside(inner, |turn| turn),
                Pause,
                Say("not reached"),
            ]);
            let sim = s.sim();
            let turn = sim.runtime().turn(TurnKind::Request);
            sim.raise_at(&turn.signals(), ms(at), kind);
            assert_eq!(s.run(&sim, turn, f), ended(kind));
            assert_eq!(sim.elapsed(), ms(at));
            let inside = match body > at {
                true => format!("the turn inside: Failed(Signal({kind:?}))"),
                false => "the turn inside: Value(0)".to_owned(),
            };
            let told = "Err(Cancel) after 4 s, Some(30) s left";
            let lines = ["the body is over", told, inside.as_str(), "deferred"];
            assert_eq!(s.said(), lines);
        }
    }
}

/// What a turn that is stopped starts would otherwise go on without a limit,
/// and the turn around it with it.
#[test]
fn what_a_stopped_turn_starts_is_cancelled_from_the_beginning() {
    // The turn itself: 2 of its 30 seconds are over, and it goes on for 4.
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let f = s.add([
        defer(Sleep(4_000)),
        defer(sleeper(&s, 10_000, &turns)),
        defer(Sleep(2_000)),
        Sleep(60_000),
    ]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(5_000));
    assert_eq!(s.run(&sim, turn, f), ended(Deadline));
    assert_eq!(sim.elapsed(), ms(11_000));
    assert_eq!(s.said(), ["Err(Cancel) after 0 s, Some(28) s left"]);

    // A continuation turn, after the body and by a branch of its deferred code.
    let s = Script::new();
    let branch = s.add([sleeper(&s, 10_000, &turns), Sleep(4_000)]);
    let later = s.add([
        defer(Parallel(vec![branch])),
        defer(Sleep(2_000)),
        Sleep(60_000),
    ]);
    let f = s.add([starts_unbounded(&s, later, &turns)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(5_000), Cancel);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    assert_eq!(sim.elapsed(), ms(11_000));
    assert_eq!(s.said(), ["Err(Cancel) after 0 s, Some(28) s left"]);
}

/// A branch that its group stops is not a turn that is stopped.
#[test]
fn what_a_stopped_branch_starts_is_not_cancelled() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let stopped = s.add([defer(sleeper(&s, 60, &turns)), Sleep(60_000)]);
    let fails = s.add([Sleep(10), FailA]);
    let f = s.add([Parallel(vec![stopped, fails])]);
    assert_eq!(s.end_of(f), failed("A"));
    assert_eq!(s.said(), ["Ok(()) after 60 s, None s left"]);
}

/// A continuation turn is a turn like any: at its end by a signal those that it
/// has started are cancelled, also by way of one that has ended, and also when
/// it was dropped.
#[test]
fn a_continuation_that_is_stopped_stops_what_it_has_started() {
    for (naps, ended, at) in [
        (0, Ending::Signal(Cancel), 5_000),
        (1_000_000, Ending::Abandoned, 35_000),
    ] {
        let s = Script::new();
        let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
        let between = s.add([sleeper(&s, 10_000, &turns)]);
        let later = s.add([
            defer(Sleep(naps)),
            starts_unbounded(&s, between, &turns),
            Sleep(1_000_000),
        ]);
        let stop = {
            let turns = turns.clone();
            does(move |_| turns.borrow()[0].cancel())
        };
        let f = s.add([
            starts_unbounded(&s, later, &turns),
            sleeper(&s, 60, &turns),
            Sleep(5_000),
            stop,
        ]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
        assert_eq!(turns.borrow()[0].ending(), Some(ended));
        let told = format!("Err(Cancel) after {} s, Some(30) s left", at / 1_000);
        // The body and what it has started beside go on.
        let whole = "Ok(()) after 60 s, None s left";
        assert_eq!(s.said(), [told.as_str(), whole]);
    }
}

/// What a turn carries can be replaced for one of its continuation turns, as
/// for a transaction of its own. The contexts stay held, and the rest is the
/// creator's.
#[test]
fn a_continuation_can_have_services_and_a_recorder_of_its_own() {
    struct Database(&'static str);
    struct Request(&'static str);
    struct Lines(Rc<Script>);
    impl Recorder for Lines {
        fn failure_logged(&self, failure: &LoggedFailure<'_>) {
            let fault = failure.fault().unwrap();
            self.0.say(format!("its own recorder: {}", fault.message));
        }
    }
    fn carries(task: &Task<'_>) -> String {
        task.with_cx(|cx| {
            let database = cx.service::<Database>().unwrap().0;
            format!("{database}, {}", cx.service::<Request>().unwrap().0)
        })
    }
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let turn = turn.service(Database("the turn's"));
    let turn = turn.service(Request("a request"));
    let script = s.clone();
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let ReadContext::Compute(computing) = task.read_context(1) else {
            panic!("nothing is held yet");
        };
        computing.report(Ok(&Value::Scalar(Scalar::Int(7))));
        let (says, below) = (script.clone(), script.clone());
        let own = task
            .continuation()
            .service(Database("given first"))
            .service(Database("its own"))
            .recorder(Rc::new(Lines(script.clone())))
            .start(move |task| async move {
                says.say(carries(&task));
                assert!(matches!(
                    task.read_context(1),
                    ReadContext::Here(Ok(Value::Scalar(Scalar::Int(7))))
                ));
                // One that it starts has what it has.
                let turn = task.continuation().start(move |task| async move {
                    below.say(format!("below: {}", carries(&task)));
                    Err(Failure::Fault(Fault::new(FaultKind::Internal, "a bug")))
                });
                turn.ended().await;
                Ok(())
            });
        own.ended().await;
        let says = script.clone();
        let other = task.continuation().start(move |task| async move {
            says.say(format!("the other: {}", carries(&task)));
            Ok(())
        });
        other.ended().await;
        script.say(format!("the turn: {}", carries(&task)));
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    let lines = [
        "its own, a request",
        "below: its own, a request",
        "its own recorder: a bug",
        "the other: the turn's, a request",
        "the turn: the turn's, a request",
    ];
    assert_eq!(s.said(), lines);
}

/// Each deadline passes at its own time, and that of a turn which has ended
/// before wakes nobody.
#[test]
fn many_turns_have_a_deadline_each() {
    let s = Script::new();
    let (sim, script) = (s.sim(), s.clone());
    let turn = sim.runtime().turn(TurnKind::Request);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let begun = task.signals().source().moment();
        // The later it starts, the sooner its deadline; every third turn has
        // ended before that.
        let turns = (1..=9).rev().map(|n| {
            let script = script.clone();
            let turn = task.continuation().timeout(ms(10 * n));
            turn.start(move |task| async move {
                let work = ms(if n % 3 == 0 { n } else { 3_600_000 });
                let ended = task.until_signal(task.sleep(work)).await;
                let at = task.signals().source().moment().since(begun);
                script.say(format!("{n}: {ended:?} at {} ms", at.as_millis()));
                Ok(())
            })
        });
        for turn in turns.collect::<Vec<_>>() {
            turn.ended().await;
        }
        task.sleep(ms(100)).await;
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    let ended = [3, 6, 9].map(|n| format!("{n}: Ok(()) at {n} ms"));
    let late = [1, 2, 4, 5, 7, 8].map(|n| format!("{n}: Err(Deadline) at {} ms", 10 * n));
    assert_eq!(s.said(), [&ended[..], &late[..]].concat());
}

/// The one that misses its limit is dropped; the turn that has started it goes
/// on, and so does the region of both.
#[test]
fn a_continuation_that_does_not_unwind_is_dropped_alone() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let later = s.add([
        defer(Say("not reached")),
        defer(Sleep(60_000)),
        Sleep(1_000),
    ]);
    let f = s.add([starts(&s, later, &turns), Sleep(40_000), Say("the creator")]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    assert_eq!(s.said(), ["the creator"]);
    assert_eq!(turns.borrow()[0].ending(), Some(Ending::Abandoned));
}

#[test]
fn a_failure_of_a_continuation_is_logged() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let bad = s.add([Pause, FailB]);
    let f = s.add([starts(&s, bad, &turns), Return(1)]);
    assert_eq!(s.end_of(f), TurnEnd::Value(1));
    assert_eq!(s.said(), ["logged error B"]);
    assert_eq!(turns.borrow()[0].ending(), Some(Ending::Error));
}

/// One of a Rust future, with effects that it is given.
#[test]
fn a_rust_future_is_a_continuation_too() {
    let s = Script::new();
    let one = s.add([Return(1)]);
    let sim = s.sim();
    let script = s.clone();
    let turn = sim
        .runtime()
        .turn(TurnKind::Request)
        .run([], async move |task: Task<'_>, []| {
            let mut effects = PlainEffects::new();
            effects
                .record(Effect::Collected(Box::new(9u8)))
                .map_err(Failure::Fault)?;
            let turn = task
                .continuation()
                .effects(Box::new(effects))
                .start(|task| async move {
                    let given = task
                        .with_effects(ryo_rt::abi::take_collected::<u8>)
                        .unwrap();
                    assert_eq!(given.unwrap(), [9]);
                    script.say("runs beside");
                    let function = script.value(&task, one);
                    task.call(&function, vec![]).await?;
                    Err(Failure::Fault(Fault::new(
                        FaultKind::Internal,
                        "a producer has a bug",
                    )))
                });
            assert_eq!(turn.ending(), None);
            assert_eq!(turn.ended().await, Ending::Fault);
            Ok(())
        });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    let lines = ["runs beside", "logged fault internal: a producer has a bug"];
    assert_eq!(s.said(), lines);
    nothing_is_left(&sim);
}

#[test]
fn a_continuation_of_a_branch_outlives_the_group() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let later = s.add([Sleep(10), Say("later")]);
    let branch = s.add([starts(&s, later, &turns)]);
    let bad = s.add([Pause, FailA]);
    let f = s.add([Parallel(vec![branch, bad])]);
    assert_eq!(s.end_of(f), failed("A"));
    assert_eq!(s.said(), ["later"]);
}

// ── Marks ──────────────────────────────────────────────────────────────────

/// Those that the block and its branches have started are cancelled before it
/// runs again; those from before it, and a sibling's, are not.
#[test]
fn a_retry_cancels_the_continuations_that_its_block_has_started() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let named = |start: &'static str, end: &'static str, stopped: &'static str| {
        s.add([Say(start), defer(Say(stopped)), Sleep(50), Say(end)])
    };
    let before = named("before starts", "before ends", "before is over");
    let own = named("own starts", "own ends", "own is over");
    let childs = named("child's starts", "child's ends", "child's is over");
    let siblings = named("sibling's starts", "sibling's ends", "sibling's is over");
    let child = s.add([starts(&s, childs, &turns)]);
    let again = Rc::new(Cell::new(true));
    let block = s.add([
        Say("the block runs"),
        starts(&s, own, &turns),
        Parallel(vec![child]),
        Sleep(10),
        native(move |cx| match again.replace(false) {
            true => cx.fail(Failure::Signal(Retry)),
            false => Status::Done,
        }),
    ]);
    let a = s.add([s.transaction(block)]);
    let b = s.add([starts(&s, siblings, &turns)]);
    let f = s.add([starts(&s, before, &turns), Parallel(vec![a, b])]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    let said = s.said();
    let count = |line: &str| said.iter().filter(|l| *l == line).count();
    assert_eq!(count("before starts"), 1);
    assert_eq!(count("before ends"), 1);
    assert_eq!(count("sibling's ends"), 1);
    assert_eq!((count("own starts"), count("own ends")), (2, 1));
    assert_eq!((count("child's starts"), count("child's ends")), (2, 1));
    // They have ended before the block runs again.
    let second = said.iter().rposition(|l| l == "the block runs").unwrap();
    for over in ["own is over", "child's is over"] {
        assert!(said[..second].iter().any(|l| l == over), "{said:?}");
    }
}

/// With them go those that they have started, at any depth: one whose creator
/// runs, one whose creator has ended, and one that is started while the block
/// is taken back.
#[test]
fn a_retry_cancels_what_the_continuations_of_its_block_have_started() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let runs_on = s.add([sleeper(&s, 10_000, &turns), Sleep(1_000_000)]);
    let ends = s.add([sleeper(&s, 10_000, &turns)]);
    let own = s.add([
        defer(sleeper(&s, 10_000, &turns)),
        defer(Sleep(3_000)),
        starts_unbounded(&s, runs_on, &turns),
        starts_unbounded(&s, ends, &turns),
        Sleep(1_000_000),
    ]);
    let run = Rc::new(Cell::new(0));
    let (counts, all) = (run.clone(), turns.clone());
    let block = s.add([
        does(move |_| {
            counts.set(counts.get() + 1);
            let left = all.borrow().iter().filter(|t| t.ending().is_none()).count();
            assert_eq!(left, 1, "only the one from before the block");
        }),
        starts_unbounded(&s, own, &turns),
        Sleep(2_000),
        FailWith(Retry),
    ]);
    let f = s.add([sleeper(&s, 60, &turns), s.transaction(block)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    // Its fifth run is the last.
    assert_eq!(s.run(&sim, turn, f), ended(Retry));
    assert_eq!(run.get(), 5);
    let mut said = s.said();
    said.sort();
    let count = |line: &str| said.iter().filter(|l| *l == line).count();
    assert_eq!(
        count("Err(Cancel) after 0 s, Some(27) s left"),
        5,
        "{said:?}"
    );
    assert_eq!(
        count("Err(Cancel) after 2 s, Some(30) s left"),
        10,
        "{said:?}"
    );
    // The turn has ended by the signal, and so has the one from before.
    assert_eq!(
        count("Err(Cancel) after 22 s, Some(30) s left"),
        1,
        "{said:?}"
    );
    assert_eq!(said.len(), 16);
}

#[test]
fn a_raise_at_a_wait_of_a_turn_inside_and_of_a_continuation() {
    let s = Script::new();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let inner = s.add([Pause, Say("not reached")]);
    let f = s.add([
        starts(&s, inner, &turns),
        s.turn_inside(inner, |t| t),
        Say("the creator goes on"),
    ]);
    let sim = s.sim();
    sim.raise("1+0", Point::InWait(1), Cancel);
    sim.raise("1/1", Point::BeforeWait(1), Deadline);
    let turn = sim.runtime().turn(TurnKind::Test);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    assert!(sim.reached_all_points());
    let lines = [
        "the turn inside: Failed(Signal(Deadline))",
        "the creator goes on",
    ];
    assert_eq!(s.said(), lines);
}
