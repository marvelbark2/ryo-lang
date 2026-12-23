//! Values that a block sets for its own time ([`Task::with_value`]): who has
//! them, and until when.

mod task_support;

use std::rc::Rc;

use ryo_rt::abi::{CallArg, Called, Completion, NativeCx, PlainEffects, Status};
use ryo_rt::task::{Task, TurnEnd, TurnKind, ValueScope};
use task_support::*;

/// What a block like `sudo` sets.
struct Policies(&'static str);

fn policies(task: &Task<'_>) -> &'static str {
    task.value::<Policies>().map_or("on", |p| p.0)
}

/// Writes down what `who` finds.
fn finds(s: &Rc<Script>, who: &'static str) -> Step {
    let s = s.clone();
    does(move |cx| s.say(format!("{who}: {}", policies(cx.task().unwrap()))))
}

/// Calls `function` in a block that sets `value`, as a native does which gets
/// a block.
fn within(s: &Rc<Script>, value: &'static str, function: u32) -> Step {
    let block = s.ids.block;
    native(move |cx| {
        let scope = cx.task().unwrap().with_value(Policies(value));
        let function = closure(cx, block, function);
        let called = cx.call_fn(CallArg::owned(&function), &[]).unwrap();
        goes_on(cx, called, scope)
    })
}

fn goes_on<'r>(cx: &mut NativeCx<'_, 'r>, called: Called<'r>, scope: ValueScope<'r>) -> Status {
    let status = match called {
        Called::Done(_) => Status::Done,
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => {
            return cx.wait(Box::pin(async move {
                let resumed = call.wait().await;
                Completion::Finish(Box::new(move |cx, _| {
                    let called = cx.resume(resumed);
                    goes_on(cx, called, scope)
                }))
            }));
        }
    };
    drop(scope);
    status
}

/// The branches within the block have the value, also those of deferred code
/// and below another. A sibling that runs at the same time does not, and nor
/// does what runs later than the block or in a region of its own: with `sudo`
/// it would see what it must not (§21.5(1)).
#[test]
fn only_the_branches_within_a_block_have_its_value() {
    let s = Script::new();
    let below = s.add([Sleep(1), finds(&s, "a branch below")]);
    let branch = s.add([finds(&s, "a branch"), Parallel(vec![below])]);
    let late = s.add([Sleep(5), finds(&s, "a branch of deferred code")]);
    let beside = s.add([
        finds(&s, "a continuation turn"),
        Sleep(100),
        finds(&s, "a continuation turn, later"),
    ]);
    let inner = s.add([finds(&s, "a turn inside")]);
    let starts = {
        let block = s.ids.block;
        does(move |cx| {
            let function = closure(cx, block, beside);
            let _ = cx.task().unwrap().continuation().call(function, vec![]);
        })
    };
    let code = s.add([
        defer(Parallel(vec![late])),
        finds(&s, "the block"),
        starts,
        Parallel(vec![branch]),
        s.turn_inside(inner, |turn| turn),
        Sleep(10),
        finds(&s, "the block, later"),
    ]);
    let one = s.add([
        within(&s, "off", code),
        finds(&s, "after the block"),
        Sleep(50),
    ]);
    let sibling = s.add([Sleep(3), finds(&s, "the sibling"), Sleep(50)]);
    let f = s.add([
        finds(&s, "before"),
        Parallel(vec![one, sibling]),
        finds(&s, "after"),
    ]);
    assert_eq!(s.end_of(f), TurnEnd::Value(0));
    let mut said = s.said();
    said.sort();
    assert_eq!(
        said,
        [
            "a branch below: off",
            "a branch of deferred code: off",
            "a branch: off",
            "a continuation turn, later: on",
            "a continuation turn: on",
            "a turn inside: on",
            "after the block: on",
            "after: on",
            "before: on",
            "the block, later: off",
            "the block: off",
            "the sibling: on",
            "the turn inside: Value(0)",
        ]
    );
}

/// The block that began last counts, in a branch too; what a branch sets is
/// its own. A block that fails ends like any.
#[test]
fn blocks_can_be_within_one_another() {
    let s = Script::new();
    let fails = s.add([finds(&s, "third"), Pause, FailA]);
    let sets = s.add([
        finds(&s, "a branch"),
        s.catches(s.add([within(&s, "3", fails)])),
        finds(&s, "the branch after it"),
    ]);
    let waits = s.add([Pause, finds(&s, "the other branch")]);
    let second = s.add([Parallel(vec![sets, waits]), finds(&s, "second")]);
    let first = s.add([
        finds(&s, "first"),
        within(&s, "2", second),
        finds(&s, "first again"),
    ]);
    let f = s.add([within(&s, "1", first), finds(&s, "after")]);
    assert_eq!(s.end_of(f), TurnEnd::Value(0));
    let mut said = s.said();
    said.sort();
    assert_eq!(
        said,
        [
            "a branch: 2",
            "after: on",
            "caught Error(..)",
            "first again: 1",
            "first: 1",
            "second: 2",
            "the branch after it: 2",
            "the other branch: 2",
            "third: 3",
        ]
    );
}

/// Values are found by their type, and a service of the same type is another
/// thing. Scopes may end in any order.
#[test]
fn a_value_is_found_by_its_type_until_its_scope_ends() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.service(Policies("a service"));
    let turn = turn.run([], async |task: Task<'_>, []| {
        assert_eq!(policies(&task), "on");
        let (one, two) = (task.with_value(Policies("1")), task.with_value(7u32));
        let three = task.with_value(Policies("3"));
        assert_eq!(
            (policies(&task), task.value::<u32>().as_deref()),
            ("3", Some(&7))
        );
        drop(one);
        assert_eq!(policies(&task), "3");
        drop(three);
        assert_eq!(
            (policies(&task), task.value::<u32>().as_deref()),
            ("on", Some(&7))
        );
        drop(two);
        assert!(task.value::<u32>().is_none());
        task.with_cx(|cx| assert_eq!(cx.service::<Policies>().unwrap().0, "a service"));
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
}

/// A block may go over to another turn, or leave one, in its middle: what it
/// has set is there until its scope ends, and not after it.
#[test]
fn a_value_outlasts_the_turn_in_which_its_block_began() {
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::SocketOpening);
    let turn = turn.run([], async |task: Task<'_>, []| {
        let block = task.with_value(Policies("off"));
        task.leave_turn().unwrap();
        assert_eq!(policies(&task), "off");
        for kind in [TurnKind::SocketMessage, TurnKind::SocketClosing] {
            let effects = Box::new(PlainEffects::new());
            task.go_over(kind, None, effects).unwrap();
            assert_eq!(policies(&task), "off");
        }
        let inside = task.with_value(Policies("inside"));
        drop(block);
        assert_eq!(policies(&task), "inside");
        drop(inside);
        assert_eq!(policies(&task), "on");
        Ok(5)
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(5));
}

/// A value that breaks when its scope ends is logged, and the task goes on.
#[test]
fn a_value_that_breaks_is_logged() {
    struct Breaks;
    impl Drop for Breaks {
        fn drop(&mut self) {
            panic!("a value that breaks")
        }
    }
    let s = Script::new();
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::SocketOpening);
    let turn = turn.run([], async |task: Task<'_>, []| {
        drop(task.with_value(Breaks));
        Ok(5)
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(5));
    assert_eq!(s.said(), ["logged fault internal: a value that breaks"]);
}
