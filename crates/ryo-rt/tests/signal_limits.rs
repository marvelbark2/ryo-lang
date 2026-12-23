//! What runs on when the time to unwind is over: a commit, in whichever turn
//! (§11.5(5)), and nothing else.

mod task_support;

use std::cell::{Cell, RefCell};
use std::pin::pin;
use std::rc::Rc;
use std::task::Poll;

use ryo_rt::abi::SignalKind::{Cancel, Deadline, Retry};
use ryo_rt::abi::{Completion, Failure, PlainEffects, Value};
use ryo_rt::signal::{CheckMode, CommitGuard, Moment, Sleep as Nap};
use ryo_rt::task::{Checked, Continuation, Ending, Task, TurnEnd, TurnKind};
use task_support::*;

/// In seconds since the start.
fn now(task: &Task<'_>) -> u64 {
    let now = task.signals().source().moment();
    now.since(Moment::START).as_secs()
}

async fn sleeps(task: &Task<'_>, seconds: u64) {
    task.sleep(ms(1_000 * seconds)).await;
}

/// Writes down when it is dropped, and whether that is before it was over.
struct Watch<'r> {
    script: Rc<Script>,
    task: Task<'r>,
    name: &'static str,
    over: Cell<bool>,
}

impl<'r> Watch<'r> {
    fn new(script: &Rc<Script>, task: &Task<'r>, name: &'static str) -> Watch<'r> {
        Watch {
            script: script.clone(),
            task: task.clone(),
            name,
            over: Cell::new(false),
        }
    }
}

impl Drop for Watch<'_> {
    fn drop(&mut self) {
        let how = if self.over.get() { "over" } else { "dropped" };
        let line = format!("{} {how} at {} s", self.name, now(&self.task));
        self.script.say(line);
    }
}

/// Commits from `begin` on for so long, and then goes on until it waits.
async fn commits_from(task: &Task<'_>, s: &Rc<Script>, begin: u64, lasts: u64) {
    sleeps(task, begin).await;
    let guard = task.signals().commit().expect("no signal has come");
    let watch = Watch::new(s, task, "commit");
    sleeps(task, lasts).await;
    watch.over.set(true);
    drop(watch);
    drop(guard);
}

/// Pays no heed to any signal.
async fn heeds_nothing(task: &Task<'_>, s: &Rc<Script>, name: &'static str) {
    let _watch = Watch::new(s, task, name);
    sleeps(task, 1_000_000).await;
}

/// A step that waits for the future that `work` makes, and gives nothing.
fn runs<W>(s: &Rc<Script>, work: W) -> Step
where
    W: for<'r> AsyncFn(&Task<'r>, &Rc<Script>) + 'static,
{
    let (work, script) = (Rc::new(work), s.clone());
    native(move |cx| {
        let task = cx.task().unwrap().clone();
        let (work, script) = (work.clone(), script.clone());
        cx.wait(Box::pin(async move {
            work(&task, &script).await;
            Completion::Ready(Value::Void)
        }))
    })
}

/// The turn of a body that is over waits for a commit beside it, and so does
/// whoever runs that turn, with all of its own time after it.
#[test]
fn a_commit_beside_the_body_is_waited_for() {
    for body_lasts in [0, 2] {
        for nested in [false, true] {
            let s = Script::new();
            let sim = s.sim();
            let script = s.clone();
            let work = async move |task: &Task<'_>| {
                task.continuation().start(move |task| async move {
                    commits_from(&task, &script, 1, 49).await;
                    Ok(())
                });
                sleeps(task, body_lasts).await;
            };
            let turn = sim.runtime().turn(TurnKind::SocketOpening);
            sim.raise_at(&turn.signals(), ms(5_000), Cancel);
            let turn = turn.run([], async move |task: Task<'_>, []| {
                if !nested {
                    work(&task).await;
                    return Ok(());
                }
                let turn = task.inner_turn(TurnKind::SocketMessage);
                let turn = turn.run([], async move |task: Task<'_>, []| {
                    work(&task).await;
                    Ok(())
                });
                assert_eq!(turn.await, TurnEnd::Value(()));
                assert_eq!(now(&task), 50);
                assert_eq!(task.signals().time_left(), Some(ms(30_000)));
                sleeps(&task, 20).await;
                Ok(())
            });
            assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
            assert_eq!(s.said(), ["commit over at 50 s"]);
            let end = if nested { 70 } else { 50 };
            assert_eq!(sim.elapsed(), ms(1_000 * end));
            nothing_is_left(&sim);
        }
    }
}

/// A body with a branch that pays no heed to signals, and beside it a commit
/// and a continuation turn that does not either.
async fn misses_its_limit<'r>(
    task: Task<'r>,
    script: Rc<Script>,
    (begin, lasts): (u64, u64),
    turns: Rc<RefCell<Vec<Continuation>>>,
) -> Result<(), Failure<'r>> {
    // A signal ends the wait of a function, but not that of deferred code.
    let deaf = runs(&script, async |task, s| {
        heeds_nothing(task, s, "branch").await
    });
    let branch = script.add([defer(deaf), Sleep(1_000_000)]);
    let all = script.add([Parallel(vec![branch])]);
    let s = script.clone();
    let commits = task.continuation().start(move |task| async move {
        commits_from(&task, &s, begin, lasts).await;
        s.say("the rest of the step");
        sleeps(&task, 0).await;
        s.say("not reached");
        Ok(())
    });
    let s = script.clone();
    let other = task.continuation().start(move |task| async move {
        heeds_nothing(&task, &s, "other").await;
        Ok(())
    });
    turns.borrow_mut().extend([commits, other]);
    let _watch = Watch::new(&script, &task, "body");
    script.call_in(&task, all).await.map(drop)
}

/// At the limit of the body it is dropped, and with it all but what commits.
/// The turn is over when that is. It is the same turn inside another one: the
/// commit beside its body puts off the limit around it, and not that of the body.
#[test]
fn past_the_limit_only_a_commit_goes_on() {
    // A commit that begins after the signal has come is no less one.
    for (begin, lasts) in [(1, 60), (10, 51)] {
        for nested in [false, true] {
            let s = Script::new();
            let sim = s.sim();
            let script = s.clone();
            let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
            let to = turns.clone();
            let turn = sim.runtime().turn(TurnKind::SocketOpening);
            sim.raise_at(&turn.signals(), ms(5_000), Cancel);
            let turn = turn.run([], async move |task: Task<'_>, []| {
                if !nested {
                    return misses_its_limit(task, script, (begin, lasts), to).await;
                }
                let turn = task.inner_turn(TurnKind::SocketMessage);
                let turn = turn.run([], async move |task: Task<'_>, []| {
                    misses_its_limit(task, script, (begin, lasts), to).await
                });
                assert_eq!(turn.await, TurnEnd::Abandoned);
                Ok(())
            });
            let end = match (nested, begin) {
                // The turn around it has waited for that commit, and goes on.
                (true, 1) => TurnEnd::Value(()),
                _ => TurnEnd::Abandoned,
            };
            let case = format!("from {begin} s, nested {nested}");
            assert_eq!(sim.block_on(turn), end, "{case}");
            let mut said = s.said();
            said[..3].sort();
            let lines = [
                "body dropped at 35 s",
                "branch dropped at 35 s",
                "other dropped at 35 s",
                "commit over at 61 s",
                "the rest of the step",
            ];
            assert_eq!(said, lines, "{case}");
            assert_eq!(sim.elapsed(), ms(61_000));
            for turn in turns.borrow().iter() {
                assert_eq!(turn.ending(), Some(Ending::Abandoned));
            }
            nothing_is_left(&sim);
        }
    }
}

/// The body of a turn inside does not get rid of that limit by going over to
/// another turn.
#[test]
fn a_turn_inside_that_goes_over_keeps_its_limit() {
    let s = Script::new();
    let sim = s.sim();
    let script = s.clone();
    let turn = sim.runtime().turn(TurnKind::SocketOpening);
    sim.raise_at(&turn.signals(), ms(5_000), Deadline);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let turn = task.inner_turn(TurnKind::SocketMessage);
        let turn = turn.run([], async move |task: Task<'_>, []| {
            let s = script.clone();
            task.continuation().start(move |task| async move {
                commits_from(&task, &s, 1, 60).await;
                Ok(())
            });
            sleeps(&task, 10).await;
            let effects = Box::new(PlainEffects::new());
            task.go_over(TurnKind::SocketClosing, None, effects)
                .unwrap();
            heeds_nothing(&task, &script, "body").await;
            Ok(())
        });
        assert_eq!(turn.await, TurnEnd::Abandoned);
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    assert_eq!(s.said(), ["body dropped at 35 s", "commit over at 61 s"]);
}

/// A signal finds one commit under way, and in a part of it, once that is over,
/// another. The time runs from the end of the second.
#[test]
fn a_commit_within_another_delays_the_limit_as_well() {
    let s = Script::new();
    let commits = runs(&s, async |task, s| commits_from(task, s, 1, 29).await);
    let deaf = runs(&s, async |task, s| {
        heeds_nothing(task, s, "deferred code").await
    });
    let part = s.add([defer(deaf), commits, Pause]);
    let f = s.add([Parallel(vec![part])]);
    let (sim, script) = (s.sim(), s.clone());
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(5_000), Cancel);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let mut guard = Some(task.signals().commit().unwrap());
        let mut work = pin!(script.call_in(&task, f));
        let mut nap = pin!(sleeps(&task, 10));
        std::future::poll_fn(|cx| {
            let ended = work.as_mut().poll(cx);
            if guard.is_some() && nap.as_mut().poll(cx).is_ready() {
                guard = None;
            }
            ended
        })
        .await
        .map(drop)
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Abandoned);
    let lines = ["commit over at 30 s", "deferred code dropped at 60 s"];
    assert_eq!(s.said(), lines);
}

/// So is that of deferred code, and all that is a part of it.
#[test]
fn a_commit_of_deferred_code_is_not_cut_off() {
    let s = Script::new();
    let guard = Rc::new(RefCell::new(None));
    let to = guard.clone();
    let begin = does(move |cx| {
        let signals = cx.task().unwrap().signals();
        to.replace(Some(signals.commit().unwrap()));
    });
    let below = s.add([Sleep(40_000), Say("below")]);
    let part = s.add([Parallel(vec![below]), Say("a part")]);
    let commits = s.add([
        begin,
        Parallel(vec![part, part]),
        Say("committed"),
        does(move |_| drop(guard.take())),
    ]);
    let f = s.add([
        defer(Say("not reached")),
        defer(Pause),
        defer(Call(commits)),
        Pause,
    ]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    turn.signals().raise(Cancel);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Abandoned);
    assert_eq!(
        s.said(),
        ["below", "below", "a part", "a part", "committed"]
    );
    assert_eq!(sim.elapsed(), ms(40_000));
}

/// Of a group whose limit is over nothing but the commit goes on: no branch
/// takes the place of one that was dropped. In deferred code no signal is due
/// that would keep it from that.
#[test]
fn past_the_limit_no_branch_starts() {
    for deferred in [false, true] {
        let s = Script::new();
        let begun = Cell::new(0);
        let begins = runs(&s, async move |task, s| {
            match (begun.replace(begun.get() + 1), deferred) {
                (0, true) => commits_from(task, s, 5, 60).await,
                (1, true) => heeds_nothing(task, s, "branch").await,
                (0 | 1, false) => sleeps(task, 1_000).await,
                _ => s.say("another branch"),
            }
        });
        let stopped = Cell::new(0);
        let tidies_up = runs(&s, async move |task, s| {
            match (stopped.replace(stopped.get() + 1), deferred) {
                (0, false) => commits_from(task, s, 5, 60).await,
                (1, false) => heeds_nothing(task, s, "branch").await,
                _ => {}
            }
        });
        let each = s.add([defer(tidies_up), begins, Return(0)]);
        let all = Map(&[0, 1, 2, 3], 2, each);
        let f = match deferred {
            true => s.add([defer(all), Sleep(1_000_000)]),
            false => s.add([all]),
        };
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        sim.raise_at(&turn.signals(), ms(5_000), Cancel);
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Abandoned);
        let lines = ["branch dropped at 35 s", "commit over at 70 s"];
        assert_eq!(s.said(), lines, "in deferred code: {deferred}");
    }
}

/// Commits past its limit, and tries what it can do after that.
async fn begins_nothing<'r>(task: Task<'r>, s: Rc<Script>) -> Result<(), Failure<'r>> {
    let signals = task.signals();
    let fails = || match task.slow_check(false, CheckMode::Deliver) {
        Checked::GoOn => None,
        Checked::Fail(kind) => Some(kind),
        Checked::Wait(_) => panic!("this check cannot wait"),
    };
    signals.begin_unwinding(Retry);
    let guard = signals.commit().unwrap();
    for _ in 0..6 {
        assert_eq!(fails(), None);
        sleeps(&task, 10).await;
    }
    let another = signals.commit();
    assert!(another.is_ok(), "a part of the one that is under way");
    drop((another, guard));
    assert_eq!(signals.unwinding(), Some(Retry));
    assert_eq!(fails(), Some(Retry));
    assert_eq!(signals.commit().err(), Some(Retry));
    assert!(!signals.retry_handled());
    s.say("all refused");
    let turn = task.inner_turn(TurnKind::Test);
    let not = s.clone();
    let turn = turn.run([], async move |_: Task<'_>, []| {
        not.say("a turn inside");
        Ok(())
    });
    turn.await;
    s.say("not reached");
    Ok(())
}

/// The time of a whole group is over, and one of its branches still commits.
/// That the others are dropped is no failure of theirs: it cancels no sibling.
/// And nobody is told what that one fails with after its commit: it is logged,
/// whether another was dropped before or not.
#[test]
fn a_branch_that_is_dropped_with_its_group_cancels_no_sibling() {
    for others in [0, 1] {
        let s = Script::new();
        let commits = runs(&s, async |task, s| {
            commits_from(task, s, 0, 60).await;
            assert_eq!(task.signals().pending(), None);
            s.say("has heard of nothing");
        });
        let commits = s.add([commits, FailA]);
        let deaf = s.add([Sleep(1_000_000)]);
        let mut branches = vec![deaf; others];
        branches.push(commits);
        let f = s.add([defer(Parallel(branches)), Pause]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        turn.signals().raise(Cancel);
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Abandoned);
        let lines = [
            "commit over at 60 s",
            "has heard of nothing",
            "logged error A",
        ];
        assert_eq!(s.said(), lines, "{others} others");
    }
}

/// While it commits no check of the task fails, whatever the time. After that
/// the next one does, and it begins no other commit, does not run its work
/// again and starts no turn inside.
#[test]
fn a_task_past_its_limit_can_begin_nothing() {
    // Its own signal, or that of the body beside which it runs and which has
    // not come to it.
    for own in [true, false] {
        let s = Script::new();
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        sim.raise_at(&turn.signals(), ms(5_000), Deadline);
        let script = s.clone();
        let turn = turn.run([], async move |task: Task<'_>, []| {
            if own {
                return begins_nothing(task, script).await;
            }
            let s = script.clone();
            task.continuation().start(|task| begins_nothing(task, s));
            heeds_nothing(&task, &script, "body").await;
            Ok(())
        });
        assert_eq!(sim.block_on(turn), TurnEnd::Abandoned);
        let lines: &[&str] = match own {
            true => &["all refused"],
            false => &["body dropped at 35 s", "all refused"],
        };
        assert_eq!(s.said(), lines);
        assert_eq!(sim.elapsed(), ms(60_000));
    }
}

/// Nor does a turn start beside a body that is late.
#[test]
fn past_the_limit_no_continuation_turn_starts() {
    let s = Script::new();
    let sim = s.sim();
    let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
    let (script, to) = (s.clone(), turns.clone());
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(5_000), Cancel);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let s = script.clone();
        task.continuation().start(move |task| async move {
            commits_from(&task, &s, 1, 60).await;
            let turn = task.continuation().start(move |_| async move {
                s.say("not reached");
                Ok(())
            });
            assert_eq!(turn.ending(), Some(Ending::Abandoned));
            to.borrow_mut().push(turn);
            Ok(())
        });
        heeds_nothing(&task, &script, "body").await;
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Abandoned);
    assert_eq!(turns.borrow().len(), 1);
    assert_eq!(s.said(), ["body dropped at 35 s", "commit over at 61 s"]);
}

/// Nor does one that a late task asks for, though the body has all its time: a
/// branch that its sibling has cancelled, a continuation turn past a limit of
/// its own, and a branch of such a turn. Each still commits at its limit, and
/// asks in the step after that.
#[test]
fn a_late_task_starts_no_continuation_turn() {
    for who in ["branch", "turn", "branch of a turn"] {
        let s = Script::new();
        let turns: Rc<RefCell<Vec<Continuation>>> = Rc::default();
        let to = turns.clone();
        let asks = runs(&s, async move |task, s| {
            commits_from(task, s, 0, 60).await;
            let not = s.clone();
            let turn = task.continuation().start(move |_| async move {
                not.say("not reached");
                Ok(())
            });
            to.borrow_mut().push(turn);
        });
        let late = s.add([defer(asks), Sleep(1_000_000)]);
        let fails = s.add([Sleep(5_000), FailA]);
        let group = match who {
            "branch" => s.add([Parallel(vec![late, fails])]),
            "turn" => late,
            _ => s.add([Parallel(vec![late])]),
        };
        let script = s.clone();
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        let turn = turn.run([], async move |task: Task<'_>, []| {
            let s = script.clone();
            if who == "branch" {
                assert!(s.call_in(&task, group).await.is_err());
            } else {
                let beside = task.continuation().timeout(ms(5_000));
                let beside = beside
                    .start(move |task| async move { s.call_in(&task, group).await.map(drop) });
                assert_eq!(beside.ended().await, Ending::Abandoned);
            }
            script.say(format!("goes on at {} s", now(&task)));
            Ok(())
        });
        assert_eq!(sim.block_on(turn), TurnEnd::Value(()), "{who}");
        let endings: Vec<_> = turns.borrow().iter().map(Continuation::ending).collect();
        assert_eq!(endings, [Some(Ending::Abandoned)], "{who}");
        assert_eq!(
            s.said(),
            ["commit over at 65 s", "goes on at 65 s"],
            "{who}"
        );
        assert_eq!(sim.elapsed(), ms(65_000), "{who}");
    }
}

/// Nor one that would have no time from the beginning, though the loop has not
/// yet seen that the time of its turn is over.
#[test]
fn a_turn_without_time_starts_no_continuation_turn() {
    for (left, ending) in [(0, Some(Ending::Abandoned)), (1, None)] {
        let s = Script::new();
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        let script = s.clone();
        let turn = turn.run([], async move |task: Task<'_>, []| {
            task.signals().raise_within(Cancel, ms(left));
            let turn = task.continuation().start(async |_| Ok(()));
            assert_eq!(turn.ending(), ending, "{left} ms");
            script.say("asked");
            Ok(())
        });
        sim.block_on(turn);
        assert_eq!(s.said(), ["asked"]);
    }
}

/// What comes for a turn when its time is over can be read there, and changes
/// nothing for a commit that still runs in it.
#[test]
fn a_signal_after_the_limit_goes_no_further() {
    for beside in [false, true] {
        let s = Script::new();
        let script = s.clone();
        let commits = runs(&s, async move |task, s| {
            commits_from(task, s, 0, 60).await;
            let signals = task.signals();
            let known = (signals.unwinding(), signals.pending());
            assert_eq!(known, (Some(Deadline), None));
            s.say("has heard of nothing");
        });
        let commits = s.add([defer(commits), Sleep(1_000_000)]);
        let around = s.add([Parallel(vec![commits])]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        let signals = turn.signals();
        sim.raise_at(&signals, ms(5_000), Deadline);
        sim.raise_at(&signals, ms(40_000), Cancel);
        let turn = turn.run([], async move |task: Task<'_>, []| {
            if !beside {
                return script.call_in(&task, around).await.map(drop);
            }
            let s = script.clone();
            task.continuation().start(move |task| async move {
                commits_from(&task, &s, 1, 60).await;
                assert_eq!(task.signals().pending(), None);
                s.say("has heard of nothing");
                Ok(())
            });
            heeds_nothing(&task, &script, "body").await;
            Ok(())
        });
        assert_eq!(sim.block_on(turn), TurnEnd::Abandoned);
        assert_eq!(s.said().last().unwrap(), "has heard of nothing");
        assert!(signals.is_pending(Cancel));
    }
}

/// Nor do these come to a commit in it: the deadline of the turn, when that
/// passes after the limit, and the end of a body that has committed as well.
#[test]
fn past_the_limit_neither_the_deadline_nor_the_end_of_the_body_is_heard() {
    let s = Script::new();
    let sim = s.sim();
    let script = s.clone();
    let turn = sim.runtime().turn(TurnKind::Request).timeout(ms(40_000));
    let signals = turn.signals();
    sim.raise_at(&signals, ms(5_000), Cancel);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let s = script.clone();
        task.continuation().start(move |task| async move {
            commits_from(&task, &s, 1, 60).await;
            assert_eq!(task.signals().pending(), None);
            s.say("has heard of nothing");
            Ok(())
        });
        let Err(kind) = task.until_signal(sleeps(&task, 1_000_000)).await else {
            panic!("it is cancelled");
        };
        let guard = task.signals().commit().unwrap();
        sleeps(&task, 45).await;
        assert_eq!(task.signals().pending(), None);
        drop(guard);
        script.say("the body has ended");
        Err::<(), _>(Failure::Signal(kind))
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Abandoned);
    let lines = [
        "the body has ended",
        "commit over at 61 s",
        "has heard of nothing",
    ];
    assert_eq!(s.said(), lines);
    assert_eq!(signals.pending(), None);
}

/// A task whose turn inside still commits stays for that alone. It is dropped
/// when the commit is over, and does not go on after the turn.
#[test]
fn a_task_that_stays_for_a_turn_inside_does_not_go_on() {
    let s = Script::new();
    let sim = s.sim();
    let script = s.clone();
    let turn = sim.runtime().turn(TurnKind::SocketOpening);
    sim.raise_at(&turn.signals(), ms(5_000), Cancel);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let _watch = Watch::new(&script, &task, "around");
        let s = script.clone();
        let turn = task.inner_turn(TurnKind::SocketMessage);
        let turn = turn.run([], async move |task: Task<'_>, []| {
            let script = s.clone();
            task.continuation().start(move |task| async move {
                commits_from(&task, &script, 10, 60).await;
                Ok(())
            });
            heeds_nothing(&task, &s, "inside").await;
            Ok(())
        });
        turn.await;
        script.say("not reached");
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Abandoned);
    let lines = [
        "inside dropped at 35 s",
        "commit over at 70 s",
        "around dropped at 70 s",
    ];
    assert_eq!(s.said(), lines);
    nothing_is_left(&sim);
}

/// Commits past the limit, and then fails with what `fails` does.
async fn fails_late<'r>(task: Task<'r>, s: Rc<Script>, fails: u32) -> Result<(), Failure<'r>> {
    sleeps(&task, 10).await;
    // Its commit delays no limit then.
    task.signals().begin_unwinding(Cancel);
    commits_from(&task, &s, 0, 50).await;
    s.call_in(&task, fails).await.map(drop)
}

/// What such a task fails with in its last step nobody is told: it is logged.
#[test]
fn an_error_after_the_limit_is_logged() {
    for beside in [false, true] {
        let s = Script::new();
        let fails = s.add([FailA]);
        let sim = s.sim();
        let started = Rc::new(Cell::new(None));
        let to = started.clone();
        let script = s.clone();
        let turn = sim.runtime().turn(TurnKind::Request);
        sim.raise_at(&turn.signals(), ms(5_000), Cancel);
        let turn = turn.run([], async move |task: Task<'_>, []| {
            if !beside {
                return fails_late(task, script, fails).await;
            }
            let s = script.clone();
            let turn = task
                .continuation()
                .start(move |task| fails_late(task, s, fails));
            to.set(Some(turn));
            heeds_nothing(&task, &script, "body").await;
            Ok(())
        });
        assert_eq!(sim.block_on(turn), TurnEnd::Abandoned);
        let said = s.said();
        assert!(said.last().unwrap().contains("A"), "{said:?}");
        assert_eq!(said.len(), if beside { 3 } else { 2 }, "{said:?}");
        let turn: Option<Continuation> = started.take();
        let ending = turn.and_then(|turn| turn.ending());
        assert_eq!(ending, beside.then_some(Ending::Abandoned));
    }
}

/// Safe code can keep the guard, or leak it. Nothing waits for that when the
/// task has ended.
#[test]
fn a_guard_that_is_kept_holds_up_no_turn() {
    let s = Script::new();
    let sim = s.sim();
    let kept: Rc<RefCell<Vec<CommitGuard>>> = Rc::default();
    let (script, to) = (s.clone(), kept.clone());
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(5_000), Cancel);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        task.continuation().start(move |task| async move {
            to.borrow_mut().push(task.signals().commit().unwrap());
            sleeps(&task, 40).await;
            Ok(())
        });
        heeds_nothing(&task, &script, "body").await;
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Abandoned);
    assert_eq!(sim.elapsed(), ms(40_000));
    assert_eq!(kept.borrow().len(), 1);
}

/// Whoever drops the future of the turn drops all that is in it.
#[test]
fn the_future_of_a_turn_can_be_dropped_while_it_waits_for_a_commit() {
    let s = Script::new();
    let sim = s.sim();
    let script = s.clone();
    let turn = sim.runtime().turn(TurnKind::Request);
    sim.raise_at(&turn.signals(), ms(5_000), Cancel);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let s = script.clone();
        task.continuation().start(move |task| async move {
            commits_from(&task, &s, 1, 60).await;
            Ok(())
        });
        heeds_nothing(&task, &script, "body").await;
        Ok(())
    });
    let nap = Nap::lasting(sim.time().clone(), ms(50_000));
    sim.block_on(async move {
        let (mut turn, mut nap) = (pin!(turn), pin!(nap));
        std::future::poll_fn(|cx| {
            assert!(turn.as_mut().poll(cx).is_pending());
            match nap.as_mut().poll(cx) {
                Poll::Ready(_) => Poll::Ready(()),
                Poll::Pending => Poll::Pending,
            }
        })
        .await;
    });
    assert_eq!(s.said(), ["body dropped at 35 s", "commit dropped at 50 s"]);
    nothing_is_left(&sim);
}
