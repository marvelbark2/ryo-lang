//! What branches record, and how it joins what their turn holds back.

mod task_support;

use std::any::{Any, TypeId};
use std::cell::RefCell;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use ryo_rt::abi::testing::RecordingEffects;
use ryo_rt::abi::{
    CallArg, Called, Completion, Due, Effect, Failure, Fault, FaultKind, HeldEffects, HeldStep,
    Mark, Message, NativeCx, Owned, PlainEffects, Recorded, Status,
};
use ryo_rt::task::testing::every_order;
use ryo_rt::task::{Task, TurnEnd, TurnKind};
use task_support::*;

/// Records a value that the turn collects.
fn collects(name: &'static str) -> Step {
    does(move |cx| {
        let effect = Effect::Collected(Box::new(name));
        assert!(matches!(cx.record_effect(effect), Ok(Recorded::Kept)));
    })
}

/// Records a block that is due after the commit.
fn after_commit(s: &Rc<Script>, function: u32) -> Step {
    let block = s.ids.block;
    does(move |cx| {
        let effect = Effect::AfterCommit(closure(cx, block, function));
        cx.record_effect(effect).unwrap();
    })
}

/// A message that is sent at the commit.
struct Says(&'static str, Rc<Script>);

impl Message for Says {
    fn run<'r>(self: Box<Self>, _: &mut NativeCx<'_, 'r>) -> HeldStep<'r, ()> {
        self.1.say(self.0);
        HeldStep::Done(())
    }
}

fn sends(s: &Rc<Script>, what: &'static str) -> Step {
    let script = s.clone();
    does(move |cx| {
        let effect = Effect::AtCommit(Box::new(Says(what, script.clone())));
        let kept = cx.record_effect(effect).unwrap();
        assert!(matches!(kept, Recorded::Kept));
    })
}

/// What the turn that runs `f` has collected.
fn collected(s: &Rc<Script>, sim: &ryo_rt::task::testing::Sim, f: u32) -> Vec<&'static str> {
    let script = s.clone();
    let turn = sim
        .runtime()
        .turn(TurnKind::Request)
        .run([], async move |task: Task<'_>, []| {
            let end = script.call_in(&task, f).await;
            script.say(format!("{}", end.is_ok()));
            Ok(task
                .with_effects(ryo_rt::abi::take_collected::<&'static str>)
                .unwrap()
                .unwrap())
        });
    let end = sim.block_on(turn);
    nothing_is_left(sim);
    match end {
        TurnEnd::Value(v) => v,
        other => panic!("{other:?}"),
    }
}

/// Whatever the order in which the branches run.
#[test]
fn the_effects_of_branches_are_joined_in_the_order_written() {
    let runs = every_order(5_000, |orders| {
        let s = Script::new();
        let nested = s.add([Pause, collects("b2")]);
        let a = s.add([collects("a1"), Pause, collects("a2")]);
        let b = s.add([collects("b1"), Parallel(vec![nested]), collects("b3")]);
        let f = s.add([collects("before"), Parallel(vec![a, b]), collects("after")]);
        let all = collected(&s, &s.sim_with(orders), f);
        assert_eq!(all, ["before", "a1", "a2", "b1", "b2", "b3", "after"]);
    });
    assert!(runs > 3);
}

/// Those of the branch that fails and of those that are cancelled too.
#[test]
fn a_group_that_fails_joins_what_was_recorded() {
    let s = Script::new();
    let bad = s.add([collects("bad"), Pause, FailA]);
    let other = s.add([collects("other"), Sleep(10), collects("not reached")]);
    let f = s.add([Parallel(vec![other, bad])]);
    assert_eq!(collected(&s, &s.sim(), f), ["other", "bad"]);
    assert_eq!(s.said(), ["false"]);
}

/// Of a branch that is dropped past its time as well.
#[test]
fn a_branch_that_is_dropped_leaves_what_it_recorded() {
    let s = Script::new();
    let slow = s.add([collects("slow"), defer(Sleep(60_000)), Sleep(1)]);
    let bad = s.add([FailA]);
    let f = s.add([Parallel(vec![slow, bad])]);
    assert_eq!(collected(&s, &s.sim(), f), ["slow"]);
}

/// Runs `f` in a turn with a transaction, commits, and runs what is due.
fn with_a_transaction(s: &Rc<Script>, f: u32) -> TurnEnd<()> {
    let sim = s.sim();
    let script = s.clone();
    let turn = sim
        .runtime()
        .turn(TurnKind::Request)
        .run([], async move |task: Task<'_>, []| {
            let effects = RecordingEffects::new();
            let _plain = task.replace_effects(Box::new(effects.clone()));
            script.call_in_transaction(&task, f).await?;
            effects.commit();
            while let Some(due) = task.with_effects(|e| e.next_after_commit()).unwrap() {
                match due {
                    Due::Message(message) => {
                        assert!(matches!(
                            task.with_cx(|cx| message.run(cx)),
                            HeldStep::Done(())
                        ));
                    }
                    Due::Block(block) => {
                        task.call(&block, vec![]).await?;
                    }
                }
            }
            Ok(())
        });
    let end = sim.block_on(turn);
    nothing_is_left(&sim);
    end
}

impl Script {
    /// Calls `function`, which may leave blocks behind.
    async fn call_in_transaction<'r>(
        &self,
        task: &Task<'r>,
        function: u32,
    ) -> Result<(), Failure<'r>> {
        let value = self.value(task, function);
        task.call(&value, vec![]).await.map(|_| ())
    }
}

/// Rolls back what the function `function` has recorded.
fn rolls_back(s: &Rc<Script>, function: u32) -> Step {
    let block = s.ids.block;
    native(move |cx| {
        let function = closure(cx, block, function);
        let HeldStep::Done(mark) = cx.take_mark() else {
            panic!("the mark waits");
        };
        let called = cx.call_fn(ryo_rt::abi::CallArg::owned(&function), &[]);
        match called.unwrap() {
            ryo_rt::abi::Called::Done(_) => match cx.roll_back(mark) {
                HeldStep::Done(()) => Status::Done,
                other => panic!("{other:?}"),
            },
            ryo_rt::abi::Called::Waiting(call) => cx.wait(Box::pin(async move {
                let resumed = call.wait().await;
                Completion::Finish(Box::new(move |cx, _| {
                    assert!(matches!(cx.resume(resumed), ryo_rt::abi::Called::Done(_)));
                    match cx.roll_back(mark) {
                        HeldStep::Done(()) => Status::Done,
                        other => panic!("{other:?}"),
                    }
                }))
            })),
            other => panic!("{other:?}"),
        }
    })
}

/// *Interim:* a roll back in one branch leaves what the others recorded.
#[test]
fn a_roll_back_in_a_branch_leaves_its_siblings_alone() {
    let s = Script::new();
    let [one, two, three] = [Say("block 1"), Say("block 2"), Say("block 3")].map(|b| s.add([b]));
    let undone = s.add([sends(&s, "undone"), after_commit(&s, two), Pause]);
    let a = s.add([
        sends(&s, "a's message"),
        after_commit(&s, one),
        rolls_back(&s, undone),
        sends(&s, "a's last"),
    ]);
    let b = s.add([
        sends(&s, "b's first"),
        Pause,
        sends(&s, "b's last"),
        after_commit(&s, three),
    ]);
    let f = s.add([Parallel(vec![a, b])]);
    assert_eq!(with_a_transaction(&s, f), TurnEnd::Value(()));
    let lines = [
        "a's message",
        "a's last",
        "b's first",
        "b's last",
        "block 1",
        "block 3",
    ];
    assert_eq!(s.said(), lines);
}

/// The marks of a branch reach the turn's value, which may keep savepoints of
/// a database for them; effects only at the end.
#[test]
fn a_branch_passes_its_marks_on() {
    let s = Script::new();
    let nothing = s.add([Pause]);
    let nested = s.add([rolls_back(&s, nothing)]);
    let branch = s.add([
        collects("x"),
        rolls_back(&s, nothing),
        Parallel(vec![nested]),
        does(|cx| {
            let HeldStep::Done(mark) = cx.take_mark() else {
                panic!("the mark waits");
            };
            assert!(matches!(cx.release_mark(mark), HeldStep::Done(())));
        }),
    ]);
    let f = s.add([Parallel(vec![branch])]);
    let sim = s.sim();
    let (script, log) = (s.clone(), Rc::new(RefCell::new(Vec::new())));
    let effects = Watched(log.clone());
    let turn = sim
        .runtime()
        .turn(TurnKind::Request)
        .run([], async move |task: Task<'_>, []| {
            let _plain = task.replace_effects(Box::new(effects));
            script.call_in(&task, f).await
        });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(0));
    let lines = [
        "mark",
        "roll back 1",
        "mark",
        "roll back 2",
        "mark",
        "release 3",
        "record Collected",
    ];
    assert_eq!(*log.borrow(), lines);
}

/// Writes down what it is asked, and refuses numbers.
struct Watched(Rc<RefCell<Vec<String>>>);

impl Watched {
    fn log(&self, line: String) {
        self.0.borrow_mut().push(line);
    }
}

impl<'r> HeldEffects<'r> for Watched {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        self.log("mark".into());
        let marks = self.0.borrow().iter().filter(|l| *l == "mark").count();
        HeldStep::Done(Mark::new(marks as u64))
    }

    fn release(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        self.log(format!("release {}", mark.id()));
        HeldStep::Done(())
    }

    fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        self.log(format!("roll back {}", mark.id()));
        HeldStep::Done(())
    }

    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        self.log(format!("record {:?}", effect.point()));
        match effect {
            Effect::WithCommit(_) => Err(Fault::new(FaultKind::Internal, "of no known type")),
            _ => Ok(Recorded::Kept),
        }
    }

    fn commit_to_come(&self) -> bool {
        true
    }

    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        None
    }

    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        None
    }

    fn take_collected(&mut self, _: TypeId) -> Vec<Box<dyn Any>> {
        Vec::new()
    }
}

/// It joins the rest all the same.
#[test]
fn what_the_turn_refuses_at_the_join_is_a_fault() {
    let s = Script::new();
    let refused = s.add([does(|cx| {
        let effect = Effect::WithCommit(Box::new(1u8));
        assert!(matches!(cx.record_effect(effect), Ok(Recorded::Kept)));
    })]);
    let fine = s.add([collects("x")]);
    let f = s.add([Parallel(vec![refused, fine]), Say("not reached")]);
    let sim = s.sim();
    let (script, log) = (s.clone(), Rc::new(RefCell::new(Vec::new())));
    let effects = Watched(log.clone());
    let turn = sim
        .runtime()
        .turn(TurnKind::Request)
        .run([], async move |task: Task<'_>, []| {
            let _plain = task.replace_effects(Box::new(effects));
            script.call_in(&task, f).await
        });
    let end = sim.block_on(turn);
    let fault = faulted(&end);
    assert_eq!(fault.kind, FaultKind::Internal);
    assert!(fault.message.contains("of no known type"), "{fault:?}");
    assert_eq!(*log.borrow(), ["record WithCommit", "record Collected"]);
}

/// Without a transaction an effect of the commit is given back to the native
/// at once, in a branch as elsewhere, and a roll back undoes nothing.
#[test]
fn a_branch_of_a_turn_without_a_transaction() {
    let s = Script::new();
    let undone = s.add([collects("kept")]);
    let branch = s.add([
        does(|cx| {
            let effect = Effect::WithCommit(Box::new(1u8));
            let given = cx.record_effect(effect);
            assert!(matches!(given, Ok(Recorded::GivenBack(_))));
            assert!(!cx.held_effects().unwrap().commit_to_come());
            assert!(cx.next_after_commit().is_none());
            assert!(cx.next_after_response().is_none());
        }),
        rolls_back(&s, undone),
    ]);
    let f = s.add([Parallel(vec![branch])]);
    assert_eq!(collected(&s, &s.sim(), f), ["kept"]);
}

/// The siblings of a branch do not see what a native of it has replaced.
#[test]
fn a_native_replaces_the_effects_of_its_branch_alone() {
    let s = Script::new();
    let own = s.add([collects("inner"), Pause]);
    let block = s.ids.block;
    let replaces = native(move |cx| {
        let function = closure(cx, block, own);
        let before = cx.replace_held_effects(Box::new(PlainEffects::new()));
        let before = before.ok().unwrap();
        let called = cx.call_fn(ryo_rt::abi::CallArg::owned(&function), &[]);
        let ryo_rt::abi::Called::Waiting(call) = called.unwrap() else {
            panic!("it waits");
        };
        cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(move |cx, _| {
                assert!(matches!(cx.resume(resumed), ryo_rt::abi::Called::Done(_)));
                assert_eq!(cx.take_collected::<&'static str>().unwrap(), ["inner"]);
                let own = cx.replace_held_effects(before);
                assert!(own.is_ok());
                Status::Done
            }))
        }))
    });
    let a = s.add([collects("a1"), replaces, collects("a2")]);
    let b = s.add([collects("b1"), Pause, collects("b2")]);
    let f = s.add([Parallel(vec![a, b])]);
    assert_eq!(collected(&s, &s.sim(), f), ["a1", "a2", "b1", "b2"]);
}

/// A step that has asked for the effects has them until it ends.
#[test]
fn the_body_gets_at_the_effects_between_its_calls() {
    let s = Script::new();
    let f = s.add([does(|cx| {
        let task = cx.task().unwrap().clone();
        assert!(cx.held_effects().is_ok());
        assert!(task.with_effects(|_| ()).is_none());
        let refused = task.replace_effects(Box::new(PlainEffects::new()));
        assert!(refused.is_err());
        cx.record_effect(Effect::Collected(Box::new("x"))).unwrap();
    })]);
    assert_eq!(collected(&s, &s.sim(), f), ["x"]);
}

#[test]
fn a_native_that_panics_leaves_the_effects_to_its_task() {
    let s = Script::new();
    for steps in [
        vec![collects("x"), native(|_| panic!("a bug"))],
        vec![collects("x"), Pause, native(|_| panic!("a bug"))],
    ] {
        let f = s.add(steps);
        assert_eq!(collected(&s, &s.sim(), f), ["x"]);
        assert_eq!(s.said(), ["false"]);
    }
}

/// The body catches a panic itself.
#[test]
fn a_panic_with_the_effects_in_hand_leaves_them_to_their_task() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let panics = AssertUnwindSafe(|| task.with_effects(|_| panic!("in hand")));
        assert!(catch_unwind(panics).is_err());
        assert!(task.with_effects(|_| ()).is_some(), "they are back");
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
}

#[test]
fn what_was_recorded_below_a_branch_that_is_dropped_is_joined() {
    let s = Script::new();
    let ended = s.add([collects("ended")]);
    let runs = s.add([collects("runs"), Sleep(3_600_000)]);
    let branch = s.add([
        collects("branch"),
        defer(Parallel(vec![ended, runs])),
        Sleep(1),
    ]);
    let fails = s.add([Pause, Pause, FailA]);
    let f = s.add([Parallel(vec![branch, fails])]);
    assert_eq!(collected(&s, &s.sim(), f), ["branch", "ended", "runs"]);
}

/// A native can give a call up in a step that has asked for the effects. What
/// the call has recorded is joined when that step is over.
#[test]
fn what_a_call_has_recorded_that_is_given_up_in_a_step_is_joined() {
    let s = Script::new();
    let branch = s.add([collects("branch"), Sleep(1_000)]);
    let calls = s.add([Parallel(vec![branch])]);
    let block = s.ids.block;
    let gives_up = native(move |cx| {
        let f = closure(cx, block, calls);
        let Called::Waiting(call) = cx.call_fn(CallArg::owned(&f), &[]).unwrap() else {
            panic!("it waits");
        };
        let nap = cx.task().unwrap().sleep(ms(1));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Finish(Box::new(move |cx, _| {
                let own = Effect::Collected(Box::new("own"));
                cx.record_effect(own).unwrap();
                drop(call);
                Status::Done
            }))
        }))
    });
    let f = s.add([gives_up, collects("after")]);
    assert_eq!(collected(&s, &s.sim(), f), ["own", "after", "branch"]);
}

/// Refuses every effect of its branches with a panic.
struct Breaks;

impl<'r> HeldEffects<'r> for Breaks {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        HeldStep::Done(Mark::new(0))
    }

    fn release(&mut self, _: Mark) -> HeldStep<'r, ()> {
        HeldStep::Done(())
    }

    fn roll_back(&mut self, _: Mark) -> HeldStep<'r, ()> {
        HeldStep::Done(())
    }

    fn record(&mut self, _: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        panic!("effects that break")
    }

    fn commit_to_come(&self) -> bool {
        true
    }

    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        None
    }

    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        None
    }

    fn take_collected(&mut self, _: TypeId) -> Vec<Box<dyn Any>> {
        Vec::new()
    }
}

/// The step in which the call is given up panics itself. That stays its
/// failure, and the panic of the effects is told of in the log.
#[test]
fn effects_that_break_while_a_step_unwinds_are_logged() {
    let s = Script::new();
    let branch = s.add([collects("branch"), Sleep(1_000)]);
    let calls = s.add([Parallel(vec![branch])]);
    let block = s.ids.block;
    let gives_up = native(move |cx| {
        let f = closure(cx, block, calls);
        let Called::Waiting(call) = cx.call_fn(CallArg::owned(&f), &[]).unwrap() else {
            panic!("it waits");
        };
        let nap = cx.task().unwrap().sleep(ms(1));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Finish(Box::new(move |cx, _| {
                assert!(cx.held_effects().is_ok());
                drop(call);
                panic!("a bug")
            }))
        }))
    });
    let f = s.add([gives_up]);
    let (sim, script) = (s.sim(), s.clone());
    let turn = sim.runtime().turn(TurnKind::Request);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let _plain = task.replace_effects(Box::new(Breaks));
        script.call_in(&task, f).await
    });
    let end = sim.block_on(turn);
    assert!(faulted(&end).message.contains("a bug"), "{end:?}");
    assert_eq!(s.said(), ["logged fault internal: effects that break"]);
}
