//! Held contexts: computed at most once in a turn, by one of the tasks that
//! read them (§11.3(1), §11.6(5)).

mod task_support;

use std::cell::Cell;
use std::rc::Rc;

use ryo_rt::abi::SignalKind::{Cancel, Retry};
use ryo_rt::abi::{Failure, FaultKind, Value};
use ryo_rt::layout::Scalar;
use ryo_rt::task::testing::{Point, every_order};
use ryo_rt::task::{ReadContext, Task, TurnEnd, TurnKind};
use task_support::*;

#[test]
fn a_context_is_computed_on_its_first_read_and_then_held() {
    let s = Script::new();
    let user = s.add([Pause, Return(7)]);
    let f = s.add([
        Say("before"),
        Read(1, user),
        Read(1, user),
        Pause,
        Read(1, user),
    ]);
    assert_eq!(s.end_of(f), TurnEnd::Value(7));
    let lines = [
        "before",
        "computes context 1",
        "context 1 is 7",
        "context 1 is 7",
    ];
    assert_eq!(s.said(), lines);
}

#[test]
fn a_context_that_reads_another() {
    let s = Script::new();
    let session = s.add([Return(1)]);
    let user = s.add([Read(1, session), Pause, Return(2)]);
    let f = s.add([Read(2, user), Read(1, session)]);
    assert_eq!(s.end_of(f), TurnEnd::Value(1));
    let lines = ["computes context 2", "computes context 1", "context 1 is 1"];
    assert_eq!(s.said(), lines);
}

/// The same error object, and a fault too (*interim*).
#[test]
fn a_failure_is_held_like_a_value() {
    let s = Script::new();
    let runs = Rc::new(Cell::new(0));
    let count = || {
        let runs = runs.clone();
        does(move |_| runs.set(runs.get() + 1))
    };
    let bad = s.add([count(), FailA]);
    let broken = s.add([count(), Fault]);
    let [reads_bad, reads_broken] = [(1, bad), (2, broken)].map(|(n, f)| s.add([Read(n, f)]));
    let sim = s.sim();
    let script = s.clone();
    let turn = sim
        .runtime()
        .turn(TurnKind::Request)
        .run([], async move |task: Task<'_>, []| {
            let mut errors = Vec::new();
            for _ in 0..3 {
                match script.read(&task, reads_bad).await {
                    Failure::Error(e) => errors.push(e),
                    other => panic!("{other:?}"),
                }
            }
            assert!(errors.windows(2).all(|e| e[0].val().ptr_eq(e[1].val())));
            for _ in 0..3 {
                match script.read(&task, reads_broken).await {
                    Failure::Fault(f) => assert_eq!(f.kind, FaultKind::Overflow),
                    other => panic!("{other:?}"),
                }
            }
            Ok(())
        });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    assert_eq!(runs.get(), 2);
}

impl Script {
    async fn read<'r>(&self, task: &Task<'r>, function: u32) -> Failure<'r> {
        let value = self.value(task, function);
        task.call(&value, vec![]).await.unwrap_err()
    }
}

/// §11.6(5), over every order.
#[test]
fn branches_that_read_a_context_at_once_compute_it_once() {
    let runs = every_order(5_000, |orders| {
        let s = Script::new();
        let user = s.add([Pause, Pause, Return(7)]);
        let a = s.add([Read(1, user), Say("a has it")]);
        let b = s.add([Pause, Read(1, user), Say("b has it")]);
        let c = s.add([Read(1, user), Say("c has it")]);
        let f = s.add([Parallel(vec![a, b, c]), SayGiven, Read(1, user)]);
        let sim = s.sim_with(orders);
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(7));
        let said = s.said();
        let computed = said.iter().filter(|l| *l == "computes context 1").count();
        assert_eq!(computed, 1, "{said:?}");
        assert!(said.contains(&"[7, 7, 7]".into()), "{said:?}");
    });
    assert!(runs > 3);
}

#[test]
fn branches_that_wait_for_a_context_get_its_error() {
    let s = Script::new();
    let user = s.add([Pause, FailA]);
    let a = s.add([Read(1, user)]);
    let f = s.add([Parallel(vec![a, a])]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), failed("A"));
    // The other was woken by the outcome and cancelled in the same moment:
    // its wait lost.
    assert_eq!(s.said(), ["computes context 1", "waits for context 1"]);
}

/// *Interim:* nothing is held then, and one that waits computes.
#[test]
fn a_computation_that_a_signal_stops_is_taken_over() {
    let s = Script::new();
    let user = s.add([defer(Say("stopped or done")), Sleep(10), Return(7)]);
    let reads = s.add([Read(1, user), Say("has it")]);
    let bad = s.add([Pause, FailA]);
    let stopped = s.add([Parallel(vec![reads, bad])]);
    let handles = s.add([defer(Say("the group has failed")), Call(stopped)]);
    // The group's cancellation stops the first reader, not the second.
    let first = s.add([s.catches(handles)]);
    let second = s.add([Pause, Call(reads)]);
    let f = s.add([Parallel(vec![first, second])]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    let said = s.said();
    let lines = [
        "computes context 1",
        "waits for context 1",
        "stopped or done",
        "computes context 1",
        "the group has failed",
        "caught Error(..)",
        "stopped or done",
        "has it",
    ];
    assert_eq!(said, lines);
}

#[test]
fn a_context_that_reads_itself_is_a_fault() {
    let s = Script::new();
    let itself = s.add([Read(1, 0)]);
    let f = s.add([Read(1, itself)]);
    assert_eq!(faulted(&s.end_of(f)).kind, FaultKind::Internal);
    // Through a branch too, which its parent waits for.
    let s = Script::new();
    let branch = s.add([Read(1, 1)]);
    let itself = s.add([Parallel(vec![branch])]);
    let f = s.add([Read(1, itself)]);
    assert_eq!(faulted(&s.end_of(f)).kind, FaultKind::Internal);
}

#[test]
fn a_fresh_table_stands_until_its_scope_ends() {
    let s = Script::new();
    let sim = s.sim();
    let script = s.clone();
    let compute = s.add([Return(1)]);
    let read = s.add([Read(1, compute), Read(2, compute)]);
    // A branch reads its parent's table.
    let in_branch = s.add([Parallel(vec![read])]);
    let turn = sim
        .runtime()
        .turn(TurnKind::Test)
        .run([], async move |task: Task<'_>, []| {
            script.held(&task, read).await;
            script.say("with 5");
            let five = Value::Scalar(Scalar::Int(5));
            let scope = task.with_contexts(vec![(1, five)]);
            script.held(&task, in_branch).await;
            script.held(&task, read).await;
            drop(scope);
            script.say("as before");
            script.held(&task, read).await;
            Ok(())
        });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    let lines = [
        "computes context 1",
        "computes context 2",
        "with 5",
        "context 1 is 5",
        "computes context 2",
        "context 1 is 5",
        "context 2 is 1",
        "as before",
        "context 1 is 1",
        "context 2 is 1",
    ];
    assert_eq!(s.said(), lines);
}

impl Script {
    /// Calls `function`, which may leave held contexts behind.
    async fn held(&self, task: &Task<'_>, function: u32) {
        let value = self.value(task, function);
        task.call(&value, vec![]).await.unwrap();
    }
}

#[test]
fn a_task_that_is_dropped_leaves_nothing_being_computed() {
    let s = Script::new();
    let slow = s.add([Sleep(1_000), Return(1)]);
    let read = s.add([Read(1, slow)]);
    let sim = s.sim();
    let script = s.clone();
    let turn = sim
        .runtime()
        .turn(TurnKind::Test)
        .run([], async move |task: Task<'_>, []| {
            {
                let function = script.value(&task, read);
                let mut call = Box::pin(task.call(&function, vec![]));
                let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
                assert!(call.as_mut().poll(&mut cx).is_pending());
            }
            // Its frames are gone, and with them the computation.
            assert!(matches!(task.read_context(1), ReadContext::Compute(_)));
            assert!(matches!(task.read_context(1), ReadContext::Compute(_)));
            Ok(())
        });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    nothing_is_left(&sim);
}

// ── A block that runs again ────────────────────────────────────────────────

/// §11.3(4): what the block has computed is forgotten, and what was held
/// before it is not.
#[test]
fn a_retry_forgets_what_its_block_has_computed() {
    let s = Script::new();
    let one = s.add([Return(1)]);
    let again = Rc::new(Cell::new(true));
    let first = again.clone();
    let branch = s.add([Read(3, one)]);
    let block = s.add([
        Say("the block runs"),
        Read(1, one),
        Read(2, one),
        Parallel(vec![branch, branch]),
        native(move |cx| match first.replace(false) {
            true => cx.fail(Failure::Signal(Retry)),
            false => ryo_rt::abi::Status::Done,
        }),
    ]);
    let f = s.add([Read(1, one), s.transaction(block), Read(2, one)]);
    assert_eq!(s.end_of(f), TurnEnd::Value(1));
    let mut said = s.said();
    said.retain(|l| !l.starts_with("context 3"));
    let lines = [
        "computes context 1",
        "the block runs",
        "context 1 is 1",
        "computes context 2",
        "computes context 3",
        "the block runs",
        "context 1 is 1",
        "computes context 2",
        "computes context 3",
        "context 2 is 1",
    ];
    assert_eq!(said, lines);
}

/// What a sibling computed meanwhile stays.
#[test]
fn a_retry_in_a_branch_leaves_the_contexts_of_its_siblings() {
    let s = Script::new();
    let one = s.add([Return(1)]);
    let again = Rc::new(Cell::new(true));
    let first = again.clone();
    let block = s.add([
        Read(1, one),
        Pause,
        Pause,
        native(move |cx| match first.replace(false) {
            true => cx.fail(Failure::Signal(Retry)),
            false => ryo_rt::abi::Status::Done,
        }),
    ]);
    let a = s.add([s.transaction(block)]);
    let b = s.add([Pause, Read(2, one)]);
    let f = s.add([Parallel(vec![a, b]), Read(1, one), Read(2, one)]);
    assert_eq!(s.end_of(f), TurnEnd::Value(1));
    let lines = [
        "computes context 1",
        "computes context 2",
        "computes context 1",
        "context 1 is 1",
        "context 2 is 1",
    ];
    assert_eq!(s.said(), lines);
}

/// The parent that is dropped while a child computes.
#[test]
fn an_abandoned_turn_gives_back_what_it_held() {
    let s = Script::new();
    let slow = s.add([defer(Sleep(60_000)), Sleep(1), Return(1)]);
    let f = s.add([Read(1, slow)]);
    let sim = s.sim();
    sim.raise("1", Point::InWait(1), Cancel);
    let turn = sim.runtime().turn(TurnKind::Test);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Abandoned);
}
