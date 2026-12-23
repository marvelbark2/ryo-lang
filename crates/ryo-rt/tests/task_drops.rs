//! What becomes of a task that is dropped, and of code that panics where
//! something is given back: the rest goes on, and nothing is left.

mod task_support;

use std::cell::RefCell;
use std::panic::panic_any;
use std::pin::Pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::{Context, Poll, Waker};

use ryo_rt::abi::{
    Completion, Failure, FaultKind, NativeCx, NativeFuture, NewObj, Owned, PlainEffects,
    ResultShape, Results, SignalKind, Status, Value,
};
use ryo_rt::desc::{DescId, DescTable, Kind, Ret, TyRef};
use ryo_rt::handle::{Resource, new_object};
use ryo_rt::region::RegionHost;
use ryo_rt::task::testing::{Program, Sim};
use ryo_rt::task::{ReadContext, Task, TaskMark, TurnEnd, TurnKind, parallel};
use task_support::*;

/// Says so when it is dropped.
struct Tells(Rc<Script>, &'static str);

impl Drop for Tells {
    fn drop(&mut self) {
        self.0.say(self.1);
    }
}

/// Waits for long, and says when what waits is dropped.
fn holds(s: &Rc<Script>, what: &'static str) -> Step {
    let s = s.clone();
    waits(move |task| {
        let (nap, tells) = (task.sleep(ms(1_000)), Tells(s.clone(), what));
        async move {
            let _tells = tells;
            nap.await
        }
    })
}

fn poll_once<F: Future>(future: Pin<&mut F>) -> Poll<F::Output> {
    future.poll(&mut Context::from_waker(Waker::noop()))
}

/// Starts a group of `branches` and gives its wait.
fn grouped<'r>(cx: &mut NativeCx<'_, 'r>, branches: Vec<Owned<'r>>) -> NativeFuture<'r> {
    let mut out = Results::new(&mut [], ResultShape::Void);
    let status = parallel(cx, &mut out, branches, |_, _, _| Status::Done);
    assert_eq!(status, Status::Waiting);
    cx.channel().take_pending().unwrap()
}

/// So whatever a future holds around a `parallel` outlives the branches.
#[test]
fn the_branches_of_a_turn_that_is_dropped_go_before_what_is_around_them() {
    let s = Script::new();
    let [one, two] = ["one", "two"].map(|what| s.add([holds(&s, what)]));
    let both = s.add([Parallel(vec![one, two])]);
    let last = s.add([holds(&s, "last")]);
    let f = s.add([Parallel(vec![both, last])]);
    let sim = s.sim();
    let script = s.clone();
    let turn = sim.runtime().turn(TurnKind::Test);
    let mut turn = Box::pin(turn.run([], async move |task: Task<'_>, []| {
        let _around = Tells(script.clone(), "around");
        script.call_in(&task, f).await
    }));
    while sim.time().timers() < 3 {
        assert!(poll_once(turn.as_mut()).is_pending());
    }
    drop(turn);
    nothing_is_left(&sim);
    assert_eq!(s.said(), ["one", "two", "last", "around"]);
}

/// Safe code can keep the wait of a group from being dropped, but not the
/// branches from ending with their parent.
#[test]
fn the_branches_of_a_wait_that_is_kept_end_with_their_parent() {
    let s = Script::new();
    let below = s.add([Say("below"), Sleep(10), Say("not reached")]);
    let branch = s.add([Parallel(vec![below])]);
    let block = s.ids.block;
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        // Until the end of the turn: longer than the task whose wait it is.
        let kept = Rc::new(RefCell::new(None));
        let keeps = kept.clone();
        let beside = task.continuation().start(|task| async move {
            task.with_cx(|cx| {
                let branch = closure(cx, block, branch);
                keeps.replace(Some(grouped(cx, vec![branch])));
            });
            task.sleep(ms(1)).await;
            Ok(())
        });
        beside.ended().await;
        assert_eq!(task.runtime().live_tasks(), 1);
        task.sleep(ms(100)).await;
        assert!(kept.take().is_some());
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    assert_eq!(s.said(), ["below"]);
}

/// Starts a continuation turn when it is dropped.
struct Starts<'r>(Task<'r>, Rc<Script>);

impl Drop for Starts<'_> {
    fn drop(&mut self) {
        let (nap, script) = (self.0.sleep(ms(5)), self.1.clone());
        let turn = self.0.continuation().start(|_| async move {
            nap.await;
            script.say("not reached");
            Ok(())
        });
        // It has ended before it began.
        assert!(poll_once(std::pin::pin!(turn.ended())).is_ready());
    }
}

#[test]
fn a_drop_starts_no_turn_once_the_turn_is_dropped() {
    let s = Script::new();
    let sim = s.sim();
    let script = s.clone();
    let turn = sim.runtime().turn(TurnKind::Test);
    let mut turn = Box::pin(turn.run([], async move |task: Task<'_>, []| {
        let _starts = Starts(task.clone(), script);
        task.sleep(ms(1_000)).await;
        Ok(())
    }));
    assert!(poll_once(turn.as_mut()).is_pending());
    drop(turn);
    nothing_is_left(&sim);
    assert!(s.said().is_empty());
}

/// What a dropped task held starts no branches in its name, which would then
/// belong to nobody.
#[test]
fn a_drop_starts_no_branches_for_a_task_that_is_gone() {
    struct Starts<'r>(Task<'r>, Rc<Script>, u32);
    impl Drop for Starts<'_> {
        fn drop(&mut self) {
            self.0.with_cx(|cx| {
                let branches = vec![closure(cx, self.1.ids.block, self.2)];
                let mut out = Results::new(&mut [], ResultShape::Void);
                let status = parallel(cx, &mut out, branches, |_, _, _| Status::Done);
                assert_eq!(status, Status::Failed);
                let failure = cx.channel().take_failure().unwrap();
                self.1.say(format!("{failure:?}"));
            });
        }
    }
    let s = Script::new();
    let below = s.add([Say("not reached")]);
    let script = s.clone();
    let branch = s.add([native(move |cx| {
        let task = cx.task().unwrap();
        let nap = task.sleep(ms(1_000));
        let starts = Starts(task.clone(), script.clone(), below);
        cx.wait(Box::pin(async move {
            let _starts = starts;
            nap.await;
            Completion::Ready(Value::Void)
        }))
    })]);
    let block = s.ids.block;
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let wait = task.with_cx(|cx| {
            let branch = closure(cx, block, branch);
            grouped(cx, vec![branch])
        });
        task.sleep(ms(1)).await;
        drop(wait);
        assert_eq!(task.runtime().live_tasks(), 1);
        task.sleep(ms(1)).await;
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    let said = s.said();
    assert_eq!(said.len(), 1);
    assert!(said[0].contains("a task that has ended"), "{said:?}");
}

/// Nor when the parent is itself dropped with what is around it.
#[test]
#[cfg_attr(miri, ignore = "it leaks")]
fn the_branches_of_a_leaked_wait_go_with_what_is_around_their_parent() {
    let s = Script::new();
    let below = s.add([Say("below"), Sleep(10), Say("not reached")]);
    let block = s.ids.block;
    let leaks = does(move |cx| {
        let branch = closure(cx, block, below);
        std::mem::forget(grouped(cx, vec![branch]));
    });
    let branch = s.add([leaks, Sleep(10), Say("not reached")]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let group = task.with_cx(|cx| {
            let branch = closure(cx, block, branch);
            grouped(cx, vec![branch])
        });
        task.sleep(ms(1)).await;
        assert_eq!(task.runtime().live_tasks(), 3);
        drop(group);
        assert_eq!(task.runtime().live_tasks(), 1);
        task.sleep(ms(100)).await;
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    assert_eq!(s.said(), ["below"]);
}

/// The state of a task holds that of its parent. It takes no stack to drop
/// all of them, from the deepest there is.
#[test]
fn the_signals_of_the_deepest_task_can_be_kept() {
    let kept = Rc::new(RefCell::new(None));
    let to = kept.clone();
    let s = Script::new();
    let deepest = if cfg!(miri) { 60 } else { 1_999 };
    let deeper = native(move |cx| {
        let task = cx.task().unwrap();
        to.replace(Some(task.signals()));
        match task.words().depth.get() < deepest {
            true => Status::Done,
            false => cx.fault(FaultKind::Internal, "deep enough"),
        }
    });
    s.add([deeper, Parallel(vec![0])]);
    assert_eq!(faulted(&s.end_of(0)).message, "deep enough");
    assert!(kept.take().is_some());
}

// ── Panics where something is given back ───────────────────────────────────

/// A handle whose hook panics.
struct Breaks(Rc<Script>);

impl Resource for Breaks {
    fn close(self: Box<Self>) {
        self.0.say("closed");
        panic!("a hook that panics")
    }
}

fn breaking<'r>(task: &Task<'r>, ty: DescId, s: &Rc<Script>) -> Owned<'r> {
    let host = RegionHost::new(task.region(), task.descs());
    let handle = Box::new(Breaks(s.clone()));
    new_object(&host, &task.descs()[ty], handle).unwrap()
}

/// A group of two: the first gives a handle whose hook panics; the second
/// fails with a fault 10 ms later. `wait` goes on with the wait of the group.
fn a_group_with_a_breaking_value(
    s: &Rc<Script>,
    wait: impl for<'r> AsyncFn(&Task<'r>, NativeFuture<'r>) -> Result<(), Failure<'r>> + 'static,
) -> TurnEnd<()> {
    let mut b = DescTable::builder();
    let item = TyRef::of(DescId::INT);
    let stream = b.add("stream<int>", Kind::Stream { item });
    let params = Box::new([]);
    let result = Ret::Value(TyRef::of(stream));
    let function = b.add("() -> stream<int>", Kind::Function { params, result });
    let captures = Box::new([]);
    let block = b.add("block", Kind::Closure { function, captures });
    let program = Rc::new(Program::new(Arc::new(b.build().unwrap())));
    let script = s.clone();
    let gives = program.function(move |cx, _, out| {
        let handle = breaking(cx.task().unwrap(), stream, &script);
        out.put_value(Value::Obj(handle)).unwrap();
        Status::Done
    });
    let script = s.clone();
    let fails = program.function(move |cx, _, _| {
        let nap = cx.task().unwrap().sleep(ms(10));
        let tells = Tells(script.clone(), "the other is gone");
        cx.wait(Box::pin(async move {
            nap.await;
            drop(tells);
            Completion::Finish(Box::new(|cx, _| cx.fault(FaultKind::Overflow, "the first")))
        }))
    });
    let sim = Sim::new(program.clone());
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let group = task.with_cx(|cx| {
            let branches = [gives, fails].map(|f| program.value(cx, block, f));
            grouped(cx, branches.into())
        });
        wait(&task, group).await
    });
    let end = sim.block_on(turn);
    nothing_is_left(&sim);
    end
}

#[test]
fn a_value_that_breaks_does_not_take_the_place_of_the_failure() {
    let s = Script::new();
    let end = a_group_with_a_breaking_value(&s, async |_, group| match group.await {
        Completion::Failed(failure) => Err(failure),
        _ => panic!("the group has failed"),
    });
    assert_eq!(faulted(&end).message, "the first");
    assert_eq!(s.said(), ["the other is gone", "closed"]);
}

#[test]
fn a_value_that_breaks_does_not_keep_the_other_branches() {
    let s = Script::new();
    let end = a_group_with_a_breaking_value(&s, async |task, mut group| {
        std::future::poll_fn(|cx| {
            assert!(group.as_mut().poll(cx).is_pending());
            Poll::Ready(())
        })
        .await;
        task.sleep(ms(1)).await;
        drop(group);
        assert_eq!(task.runtime().live_tasks(), 1);
        Ok(())
    });
    assert_eq!(end, TurnEnd::Value(()));
    assert_eq!(s.said(), ["the other is gone", "closed"]);
}

/// Holds `value` as the context 1.
fn hold<'r>(task: &Task<'r>, value: Owned<'r>) {
    let ReadContext::Compute(computing) = task.read_context(1) else {
        panic!("nothing is held yet");
    };
    computing.report(Ok(&Value::Obj(value)));
}

/// What the first task of a turn, or of a continuation turn, held is given
/// back when it ends.
#[test]
fn a_held_context_that_breaks_does_not_break_the_turn() {
    for beside in [false, true] {
        let s = Script::new();
        let (sim, script, ty) = (s.sim(), s.clone(), s.ids.stream);
        let turn = sim.runtime().turn(TurnKind::Test);
        let turn = turn.run([], async move |task: Task<'_>, []| {
            let value = breaking(&task, ty, &script);
            if beside {
                let turn = task.continuation().start(|task| async move {
                    hold(&task, value);
                    Ok(())
                });
                turn.ended().await;
                assert_eq!(task.runtime().live_tasks(), 1);
            } else {
                hold(&task, value);
            }
            Ok(5)
        });
        assert_eq!(sim.block_on(turn), TurnEnd::Value(5));
        nothing_is_left(&sim);
        assert_eq!(
            s.said(),
            ["closed", "logged fault internal: a hook that panics"]
        );
    }
}

/// Fails after so many milliseconds, whatever is raised meanwhile, with an
/// error that holds such a handle.
fn fails_with_a_breaking_error(s: &Rc<Script>, after: u64) -> Step {
    let (script, ids) = (s.clone(), s.ids);
    native(move |cx| {
        let task = cx.task().unwrap();
        let (guard, nap) = (task.signals().commit().unwrap(), task.sleep(ms(after)));
        let script = script.clone();
        cx.wait(Box::pin(async move {
            nap.await;
            drop(guard);
            Completion::Finish(Box::new(move |cx, _| breaking_error(cx, ids, &script)))
        }))
    })
}

fn breaking_error(cx: &mut NativeCx<'_, '_>, ids: Ids, s: &Rc<Script>) -> Status {
    let handle = breaking(cx.task().unwrap(), ids.stream, s);
    let mut error = NewObj::fields(cx, &cx.descs()[ids.c]).unwrap();
    error.set(0, handle).unwrap();
    let error = error.finish().unwrap();
    cx.fail(Failure::Error(error))
}

fn fails_with_a_breaking_error_at_once(s: &Rc<Script>) -> Step {
    let (script, ids) = (s.clone(), s.ids);
    native(move |cx| breaking_error(cx, ids, &script))
}

/// What a back end has left before it panics may break as well when it is
/// dropped: a failure, or a future. The call fails with the first panic.
#[test]
fn what_a_broken_back_end_leaves_breaks_no_call() {
    for (waits, lines) in [
        (
            false,
            ["closed", "logged fault internal: a hook that panics"],
        ),
        (
            true,
            [
                "dropped",
                "logged fault internal: the payload breaks as well",
            ],
        ),
    ] {
        let s = Script::new();
        let script = s.clone();
        let step = match waits {
            false => fails_with_a_breaking_error_at_once(&s),
            true => native(move |cx| {
                let held = (Tells(script.clone(), "dropped"), Bomb);
                cx.wait(Box::pin(async move {
                    let _held = held;
                    std::future::pending().await
                }))
            }),
        };
        let f = s.add([step]);
        s.breaks_after.set(Some(f));
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Test);
        let end = s.run(&sim, turn, f);
        assert_eq!(faulted(&end).message, "a back end that panics late");
        assert_eq!(s.said(), lines);
        nothing_is_left(&sim);
    }
}

/// A failure of a group that is not its outcome: it comes after the first, a
/// signal prevails over it, or nobody waits for the group any more.
#[test]
fn an_error_that_breaks_changes_no_outcome() {
    let logs = "logged fault internal: a hook that panics";
    // The error is the second failure.
    let s = Script::new();
    let error = s.add([fails_with_a_breaking_error(&s, 5)]);
    let first = s.add([Sleep(1), Fault]);
    let f = s.add([Parallel(vec![error, first])]);
    assert_eq!(faulted(&s.end_of(f)).message, "too much");
    assert_eq!(s.said(), ["logged error C", "closed", logs]);

    // The turn is cancelled while the other branch commits.
    let s = Script::new();
    let error = s.add([fails_with_a_breaking_error(&s, 1)]);
    let f = s.add([Parallel(vec![error, s.add([commits(5)])])]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    sim.raise_at(&turn.signals(), ms(3), SignalKind::Cancel);
    assert_eq!(s.run(&sim, turn, f), ended(SignalKind::Cancel));
    assert_eq!(s.said(), ["logged error C", "closed", logs]);

    // The wait of the group is dropped before the other branch has ended.
    let s = Script::new();
    let error = s.add([fails_with_a_breaking_error(&s, 1)]);
    let other = s.add([defer(Sleep(1_000)), Sleep(1_000)]);
    let block = s.ids.block;
    let (sim, script) = (s.sim(), s.clone());
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let wait = task.with_cx(|cx| {
            let branches = [error, other].map(|f| closure(cx, block, f));
            grouped(cx, branches.into())
        });
        task.sleep(ms(5)).await;
        drop(wait);
        script.say("goes on");
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    assert_eq!(s.said(), ["closed", logs, "goes on"]);
}

/// Runs `lets_go` in a turn whose context 1 is the last count of such a handle,
/// computed since the mark that it is given. The task goes on as if the hook
/// had not panicked.
fn with_a_breaking_context(lets_go: impl for<'r> AsyncFnOnce(&Task<'r>, TaskMark<'r>) + 'static) {
    let s = Script::new();
    let (sim, script, ty) = (s.sim(), s.clone(), s.ids.stream);
    let turn = sim.runtime().turn(TurnKind::SocketOpening);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let mark = task.mark();
        hold(&task, breaking(&task, ty, &script));
        lets_go(&task, mark).await;
        script.say("goes on");
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    nothing_is_left(&sim);
    let logged = "logged fault internal: a hook that panics";
    assert_eq!(s.said(), ["closed", logged, "goes on"]);
}

#[test]
fn a_held_context_that_breaks_does_not_keep_a_task_from_going_over() {
    with_a_breaking_context(async |task, _| {
        let effects = Box::new(PlainEffects::new());
        let next = TurnKind::SocketClosing;
        task.go_over(next, Some(ms(50)), effects).unwrap();
        assert_eq!(task.kind(), next);
        assert_eq!(task.signals().time_left(), Some(ms(50)));
    });
}

#[test]
fn a_held_context_that_breaks_does_not_keep_a_block_from_running_again() {
    with_a_breaking_context(async |task, mark| {
        mark.take_back().await;
        let ReadContext::Compute(_) = task.read_context(1) else {
            panic!("it is still held");
        };
    });
}

#[test]
fn a_value_that_breaks_with_its_scope_changes_nothing() {
    let s = Script::new();
    let (sim, script, ty) = (s.sim(), s.clone(), s.ids.stream);
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let value = Value::Obj(breaking(&task, ty, &script));
        drop(task.with_contexts(vec![(1, value)]));
        script.say("goes on");
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    let logged = "logged fault internal: a hook that panics";
    assert_eq!(s.said(), ["closed", logged, "goes on"]);
}

/// The signal is delivered, though the future that it ends breaks.
#[test]
fn a_future_that_breaks_when_a_signal_ends_it_changes_nothing() {
    struct Panics;
    impl Drop for Panics {
        fn drop(&mut self) {
            panic!("a future that breaks")
        }
    }
    for kind in [SignalKind::Cancel, SignalKind::Deadline] {
        let s = Script::new();
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Test);
        sim.raise_at(&turn.signals(), ms(1), kind);
        let turn = turn.run([], async |task: Task<'_>, []| {
            let nap = task.sleep(ms(5));
            let breaks = Panics;
            let ended = task.until_signal(async move {
                let _breaks = breaks;
                nap.await;
            });
            Ok(ended.await)
        });
        assert_eq!(sim.block_on(turn), TurnEnd::Value(Err(kind)));
        assert_eq!(s.said(), ["logged fault internal: a future that breaks"]);
    }
}

/// A handle that nobody has given back is closed with the region, whether the
/// turn has ended or is dropped.
#[test]
fn a_handle_that_breaks_at_the_end_of_the_region_does_not_break_the_turn() {
    for dropped in [false, true] {
        let s = Script::new();
        let (sim, script, ty) = (s.sim(), s.clone(), s.ids.stream);
        let turn = sim.runtime().turn(TurnKind::Test);
        let turn = turn.run([], async move |task: Task<'_>, []| {
            std::mem::forget(breaking(&task, ty, &script));
            task.sleep(ms(5)).await;
            Ok(5)
        });
        if dropped {
            let mut turn = Box::pin(turn);
            sim.block_on(std::future::poll_fn(|cx| {
                assert!(turn.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            }));
            drop(turn);
        } else {
            assert_eq!(sim.block_on(turn), TurnEnd::Value(5));
        }
        assert_eq!(
            s.said(),
            ["closed", "logged fault internal: a hook that panics"]
        );
    }
}

/// What a panic carries. Its `Drop` panics as well.
struct Bomb;

impl Drop for Bomb {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            panic!("the payload breaks as well")
        }
    }
}

#[test]
fn a_panic_whose_payload_breaks_is_a_fault_like_any() {
    // In a wait: the deferred code runs.
    let s = Script::new();
    let f = s.add([defer(Say("deferred")), waits(|_| async { panic_any(Bomb) })]);
    assert_eq!(faulted(&s.end_of(f)).kind, FaultKind::Internal);
    assert_eq!(s.said(), ["deferred"]);
    // In the body of a turn.
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async |task: Task<'_>, []| {
        task.sleep(ms(1)).await;
        if task.runtime().live_tasks() == 1 {
            panic_any(Bomb);
        }
        Ok(())
    });
    assert_eq!(faulted(&sim.block_on(turn)).kind, FaultKind::Internal);
}
