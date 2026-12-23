//! What a turn's recorder is told.

mod task_support;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use ryo_rt::abi::SignalKind::{Cancel, Retry};
use ryo_rt::task::{
    CallEnded, Ending, JobAttemptEnded, JobId, LoggedFailure, NoRecorder, OperationId, Recorder,
    RequestEnded, RouteId, StatementEnded, StatementId, Task, TurnEnd, TurnKind,
};
use task_support::*;

#[derive(Default)]
struct All(RefCell<Vec<String>>);

impl All {
    fn add(&self, line: String) {
        self.0.borrow_mut().push(line);
    }
}

impl Recorder for All {
    fn request_ended(&self, r: &RequestEnded) {
        self.add(format!(
            "request {:?} {:?} {:?}",
            r.route, r.status, r.ending
        ));
    }

    fn statement_ended(&self, s: &StatementEnded) {
        self.add(format!(
            "statement {:?} {:?} {:?}",
            s.statement, s.took, s.waited
        ));
    }

    fn connection_leased(&self, waited: Duration) {
        self.add(format!("leased {waited:?}"));
    }

    fn transaction_again(&self, runs: u32) {
        self.add(format!("again {runs}"));
    }

    fn job_attempt_ended(&self, a: &JobAttemptEnded) {
        self.add(format!(
            "attempt {} of {:?} {:?}",
            a.attempt, a.job, a.ending
        ));
    }

    fn call_begun(&self, call: OperationId) -> Option<String> {
        self.add(format!("call {call:?}"));
        Some("00-trace".to_owned())
    }

    fn call_ended(&self, c: &CallEnded) {
        self.add(format!("answered {:?} {:?}", c.status, c.ending));
    }

    fn failure_logged(&self, f: &LoggedFailure<'_>) {
        let which = (f.error().is_some(), f.fault().is_some());
        self.add(format!("failure {f} {which:?}"));
    }
}

/// Every method can be called through the trait object, and does nothing as
/// provided.
fn tell(r: &dyn Recorder) -> Option<String> {
    let took = ms(3);
    r.request_ended(
        &RequestEnded::new(Ending::Done, took)
            .of_route(RouteId(1))
            .answered(200),
    );
    r.statement_ended(&StatementEnded::new(
        StatementId(2),
        Ending::Error,
        took,
        ms(1),
    ));
    r.connection_leased(took);
    r.job_attempt_ended(&JobAttemptEnded::new(
        JobId(4),
        2,
        Ending::Signal(Cancel),
        took,
    ));
    let trace = r.call_begun(OperationId(5));
    r.call_ended(&CallEnded::new(OperationId(5), Ending::Done, took).answered(503));
    trace
}

#[test]
fn a_recorder_is_told_of_everything_and_one_of_nothing_is_no_work() {
    let all = All::default();
    assert_eq!(tell(&all).as_deref(), Some("00-trace"));
    let lines = [
        "request Some(RouteId(1)) Some(200) Done",
        "statement StatementId(2) 3ms 1ms",
        "leased 3ms",
        "attempt 2 of JobId(4) Signal(Cancel)",
        "call OperationId(5)",
        "answered Some(503) Done",
    ];
    assert_eq!(*all.0.borrow(), lines);
    assert_eq!(tell(&NoRecorder), None);
}

/// Natives reach it through their task, in branches, continuation turns and
/// turns inside too; a turn can have one of its own.
#[test]
fn a_turn_carries_its_recorder() {
    let s = Script::new();
    let tells = does(|cx| {
        let recorder = cx.task().unwrap().recorder().clone();
        recorder.connection_leased(ms(1));
    });
    let leaf = s.add([tells.clone()]);
    let f = s.add([
        tells,
        Parallel(vec![leaf]),
        s.turn_inside(leaf, |t| t),
        s.turn_inside(leaf, |t| t.recorder(Rc::new(NoRecorder))),
    ]);
    let all = Rc::new(All::default());
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test).recorder(all.clone());
    s.run(&sim, turn, f);
    assert_eq!(*all.0.borrow(), ["leased 1ms"; 3]);
}

/// An error by its type, a fault by its kind and message.
#[test]
fn what_is_logged_shows_no_value() {
    let s = Script::new();
    let later = s.add([defer(FailB), defer(Fault), FailA]);
    let block = s.add([FailWith(Retry)]);
    let f = s.add([s.transaction(block)]);
    let all = Rc::new(All::default());
    let sim = s.sim();
    let run = |f| {
        let turn = sim.runtime().turn(TurnKind::Test).recorder(all.clone());
        s.run(&sim, turn, f)
    };
    assert_eq!(run(later), failed("A"));
    assert_eq!(run(f), ended(Retry));
    let lines = [
        "failure fault overflow: too much (false, true)",
        "failure error B (true, false)",
        "again 1",
        "again 2",
        "again 3",
        "again 4",
    ];
    assert_eq!(*all.0.borrow(), lines);
}

#[test]
fn how_a_failure_ended_a_unit_of_work() {
    let s = Script::new();
    let sim = s.sim();
    let script = s.clone();
    let functions = [FailA, Fault, FailWith(Cancel)].map(|step| s.add([step]));
    let turn = sim
        .runtime()
        .turn(TurnKind::Test)
        .run([], async move |task: Task<'_>, []| {
            let mut endings = Vec::new();
            for f in functions {
                let failure = script.call_in(&task, f).await.unwrap_err();
                endings.push(Ending::of(&failure));
            }
            Ok(endings)
        });
    let endings = vec![Ending::Error, Ending::Fault, Ending::Signal(Cancel)];
    assert_eq!(sim.block_on(turn), TurnEnd::Value(endings));
}

/// It is told of failures while the task unwinds, and where something is
/// dropped.
#[test]
fn a_recorder_that_panics_changes_nothing() {
    struct Breaks;
    impl Recorder for Breaks {
        fn failure_logged(&self, _: &LoggedFailure<'_>) {
            panic!("the log is full")
        }
    }
    let s = Script::new();
    let fails = s.add([FailB]);
    let branch = s.add([defer(Say("deferred")), defer(Call(fails)), FailA]);
    let f = s.add([Parallel(vec![branch, fails]), Say("not reached")]);
    let sim = s.sim_builder().runtime(|r| r.recorder(Rc::new(Breaks)));
    let sim = sim.build();
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), failed("A"));
    assert_eq!(s.said(), ["deferred"]);
}
