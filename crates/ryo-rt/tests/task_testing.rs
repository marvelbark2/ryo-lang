//! The deterministic executor: its policies, its time, and how it fails.

mod task_support;

use std::cell::Cell;
use std::future::{Future, poll_fn};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::pin::pin;
use std::rc::Rc;
use std::sync::Arc;
use std::task::Poll;

use ryo_rt::abi::SignalKind::{Cancel, Deadline};
use ryo_rt::abi::{
    CallArg, Called, Completion, Failure, FaultKind, NativeCx, NewObj, Owned, Results, Status,
    Value,
};
use ryo_rt::desc::{DescId, DescTable, FieldDecl, Kind, Ret, TyRef};
use ryo_rt::layout::Duration;
use ryo_rt::signal::{Moment, Sleep as Timer};
use ryo_rt::task::testing::{Orders, Point, Program, Sim, every_order};
use ryo_rt::task::{Task, TurnEnd, TurnKind};
use ryo_rt::time::{Clock, TestClock};
use task_support::*;

/// What a panic of `f` says.
fn panics(f: impl FnOnce()) -> String {
    let payload = catch_unwind(AssertUnwindSafe(f)).unwrap_err();
    match payload.downcast_ref::<String>() {
        Some(message) => message.clone(),
        None => (*payload.downcast_ref::<&str>().unwrap()).to_owned(),
    }
}

/// Three branches that write their names twice.
fn letters(orders: &Orders) -> String {
    letters_of(&["a", "b", "c"], orders)
}

fn letters_of(names: &[&'static str], orders: &Orders) -> String {
    let s = Script::new();
    let branches = names.iter().map(|n| s.add([Say(n), Pause, Say(n)]));
    let branches = branches.collect();
    let f = s.add([Parallel(branches)]);
    let sim = s.sim_with(orders);
    let turn = sim.runtime().turn(TurnKind::Test);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    s.said().concat()
}

#[test]
fn first_come_first_served_or_by_a_list() {
    assert_eq!(letters(&Orders::first()), "abcabc");
    let orders = Orders::given(vec![2, 0, 1]);
    // `c` first; then `a` before `b`; then `a`, which has come after `b`…
    let said = letters(&orders);
    assert_eq!(said, letters(&Orders::given(orders.taken())), "repeated");
    assert!(said.starts_with("ca"), "{said}");
    assert_ne!(said, "abcabc");
}

/// The names of the tests over every order, how many orders there are, and one
/// of them. Each letter can be anywhere before its second: 6! / 2³, or 4! / 2²
/// under Miri, where the orders of three take minutes.
const NAMES: &[&str] = if cfg!(miri) {
    &["a", "b"]
} else {
    &["a", "b", "c"]
};
const ORDERS: usize = if cfg!(miri) { 6 } else { 90 };
const ONE: &str = if cfg!(miri) { "baab" } else { "bcabac" };

#[test]
fn every_order_is_run_once() {
    let mut seen = std::collections::BTreeSet::new();
    let runs = every_order(10_000, |orders| {
        let said = letters_of(NAMES, orders);
        assert!(seen.insert((orders.taken(), said, orders.taken())));
    });
    let said: std::collections::BTreeSet<_> = seen.iter().map(|(_, s, _)| s).collect();
    assert_eq!(said.len(), ORDERS);
    assert_eq!(runs, ORDERS, "no order twice");
    assert_eq!(every_order(1, |_| {}), 1);
}

#[test]
fn a_bound_that_is_reached_fails_the_test() {
    let ran = Cell::new(0);
    let message = panics(|| {
        every_order(ORDERS - 1, |orders| {
            ran.set(ran.get() + 1);
            letters_of(NAMES, orders);
        });
    });
    let bound = ORDERS - 1;
    assert_eq!(message, format!("there are more than {bound} orders"));
    assert_eq!(ran.get(), bound);
}

#[test]
fn a_list_of_another_run_is_refused() {
    let message = panics(|| {
        letters(&Orders::given(vec![3]));
    });
    assert!(message.contains("the list is of another run"), "{message}");
}

/// The list of the run that fails is what [`Orders`] prints, and repeats it.
#[test]
fn a_failing_run_shows_the_list_that_repeats_it() {
    let fails = |orders: &Orders| assert_ne!(letters_of(NAMES, orders), ONE);
    let list = Cell::new(None);
    panics(|| {
        every_order(ORDERS, |orders| {
            let shown = orders.clone();
            if catch_unwind(AssertUnwindSafe(|| fails(orders))).is_err() {
                list.set(Some(shown.taken()));
                panic!("found");
            }
        });
    });
    let list = list.take().unwrap();
    let orders = Orders::given(list.clone());
    assert_eq!(letters_of(NAMES, &orders), ONE);
    assert_eq!(
        format!("{orders:?}"),
        format!("Orders::given(vec!{list:?})")
    );
}

#[test]
fn a_run_that_is_stuck_names_who_waits() {
    let s = Script::new();
    let forever = s.add([waits(|_| std::future::pending())]);
    let done = s.add([Pause]);
    let inside = s.add([s.turn_inside(forever, |t| t)]);
    let f = s.add([Parallel(vec![forever, done, inside])]);
    let sim = s.sim();
    let message = panics(|| {
        let turn = sim.runtime().turn(TurnKind::Test);
        s.run(&sim, turn, f);
    });
    let expected = "nothing is ready and no timer runs; \
                    these tasks wait: 1.0, 1.2, 1.2/0";
    assert_eq!(message, expected);
    // A deadline would end it.
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test).timeout(ms(10));
    assert_eq!(s.run(&sim, turn, f), ended(Deadline));
}

#[test]
fn time_jumps_to_the_next_timer() {
    let s = Script::new();
    let sim = s.sim();
    assert_eq!(sim.elapsed(), ms(0));
    let log = Rc::new(std::cell::RefCell::new(Vec::new()));
    for (name, time) in [("late", 50), ("early", 10), ("late too", 50)] {
        let (log, runtime) = (log.clone(), sim.runtime().clone());
        let turn = runtime
            .turn(TurnKind::Test)
            .run([], async move |task: Task<'_>, []| {
                task.sleep(ms(time)).await;
                let now = task.runtime().clock().now();
                log.borrow_mut().push((name, now.0));
                Ok(())
            });
        let ended = sim.spawn(turn);
        assert!(ended.take().is_none());
    }
    sim.run();
    let expected = [("early", 10_000), ("late", 50_000), ("late too", 50_000)];
    assert_eq!(*log.borrow(), expected);
    assert_eq!(sim.elapsed(), ms(50));
    nothing_is_left(&sim);
}

/// A clock that the test moves, over the executor's.
#[test]
fn a_test_clock_over_the_executors_time() {
    let s = Script::new();
    let builder = s.sim_builder();
    let clock = Arc::new(TestClock::with_base(builder.time().clone()));
    let sim = builder.runtime(|r| r.clock(clock.clone())).build();
    // A frozen clock lets a sleep end (interim).
    clock.freeze(ryo_rt::layout::Time(5)).unwrap();
    let f = s.add([
        Sleep(30),
        Say("awake"),
        does({
            let clock = clock.clone();
            move |_| clock.advance(Duration(30_000)).unwrap()
        }),
        Sleep(30),
    ]);
    let other = s.add([Sleep(90), Say("the other")]);
    let both = s.add([Parallel(vec![f, other])]);
    let turn = sim.runtime().turn(TurnKind::Test);
    assert_eq!(s.run(&sim, turn, both), TurnEnd::Value(0));
    assert_eq!(s.said(), ["awake", "the other"]);
    // 30 of the 90 were skipped.
    assert_eq!(sim.elapsed(), ms(60));
}

/// What advances the clock wakes whoever has come due by it.
#[test]
fn advancing_the_clock_wakes_a_sleep_and_a_deadline() {
    let s = Script::new();
    let builder = s.sim_builder();
    let clock = Arc::new(TestClock::with_base(builder.time().clone()));
    let sim = builder.runtime(|r| r.clock(clock.clone())).build();
    let sleeps = s.add([Sleep(1_000), Say("awake"), Sleep(10_000)]);
    let moves = s.add([
        Pause,
        does(move |_| clock.advance(Duration(1_000_000)).unwrap()),
        Pause,
        Say("the next step"),
    ]);
    let f = s.add([Parallel(vec![sleeps, moves])]);
    let turn = sim.runtime().turn(TurnKind::Test).timeout(ms(5_000));
    assert_eq!(s.run(&sim, turn, f), ended(Deadline));
    assert_eq!(s.said(), ["awake", "the next step"]);
    assert_eq!(sim.elapsed(), ms(4_000));
}

#[test]
fn a_point_that_is_not_reached_is_known() {
    let s = Script::new();
    let f = s.add([Pause]);
    let sim = s.sim();
    sim.raise("1", Point::InWait(2), Cancel);
    let turn = sim.runtime().turn(TurnKind::Test);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    assert!(!sim.reached_all_points());
    assert_eq!((sim.counts("1"), sim.counts("2")), ((1, 0), (0, 0)));
}

/// The turns of one executor have the names 1, 2, …, in the order made.
#[test]
fn turns_and_their_parts_have_names() {
    let s = Script::new();
    let leaf = s.add([Pause]);
    let f = s.add([
        s.turn_inside(leaf, |t| t),
        Map(&[1, 2], 1, leaf),
        Parallel(vec![leaf]),
    ]);
    let sim = s.sim();
    for _ in 0..2 {
        let turn = sim.runtime().turn(TurnKind::Test);
        s.run(&sim, turn, f);
    }
    for name in ["1", "2"] {
        assert_eq!(sim.counts(name), (1, 0), "the turn inside");
        assert_eq!(sim.counts(&format!("{name}/0")), (1, 0));
        // Both groups: the names are those of the places.
        assert_eq!(sim.counts(&format!("{name}.0")), (2, 0));
        assert_eq!(sim.counts(&format!("{name}.1")), (1, 0));
    }
}

#[test]
fn with_a_budget_of_one_step_every_check_is_slow() {
    for steps in [0, 1] {
        let s = Script::new();
        let f = s.add([Loop(5)]);
        let sim = s.sim_builder().runtime(|r| r.budget(steps)).build();
        let turn = sim.runtime().turn(TurnKind::Test);
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
        assert_eq!(sim.counts("1"), (5, 5));
    }
}

/// Every wait that is made counts, those around another one too, and the one
/// that a `parallel` makes for itself. [`Sim::counts`] has neither.
#[test]
fn waits_inside_each_other_are_all_counted_as_made() {
    let run = |steps: Vec<Step>| {
        let s = Script::new();
        let f = s.add(steps);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Test);
        assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
        (sim.counts("1").0, sim.waits_made("1"))
    };
    let again = |cx: &mut NativeCx<'_, '_>| {
        let task = cx.task().unwrap().clone();
        let once = task.wait(Box::pin(async { Completion::Ready(Value::Void) }));
        cx.wait(once)
    };
    assert_eq!(run(vec![]), (0, 0));
    assert_eq!(run(vec![Pause, Pause]), (2, 2));
    assert_eq!(run(vec![Loop(0), Pause]), (1, 1));
    assert_eq!(run(vec![native(again)]), (1, 2), "wrapped twice");
    let s = Script::new();
    let leaf = s.add([Pause]);
    let f = s.add([Parallel(vec![leaf, leaf])]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    assert_eq!((sim.counts("1").0, sim.waits_made("1")), (0, 2));
    assert_eq!((sim.counts("1.1").0, sim.waits_made("1.1")), (1, 1));
}

// ── The safe back end ──────────────────────────────────────────────────────

fn program() -> (Rc<Program>, DescId, DescId) {
    let mut b = DescTable::builder();
    let (int, text) = (TyRef::of(DescId::INT), TyRef::of(DescId::STR));
    let function = b.add(
        "(int, str) -> str",
        Kind::Function {
            params: [int, text].into(),
            result: Ret::Value(text),
        },
    );
    let plain = b.add(
        "plain",
        Kind::Closure {
            function,
            captures: [].into(),
        },
    );
    let captures = [FieldDecl::new("sep", text)].into();
    let capturing = b.add("capturing", Kind::Closure { function, captures });
    let program = Program::new(Arc::new(b.build().unwrap()));
    (Rc::new(program), plain, capturing)
}

fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
    let desc = &cx.descs()[DescId::STR];
    NewObj::byte_string(cx, desc, s.as_bytes()).unwrap()
}

/// Its closures get arguments and captured values, wait, and call back.
#[test]
fn a_program_runs_rust_closures() {
    let (program, _, capturing) = program();
    let repeat = program.function(|cx, given, _| {
        let n = given.int(0);
        let sep = given.captured(0);
        let Value::Obj(word) = &given.args[1] else {
            panic!("no text");
        };
        let word = word.clone();
        let nap = cx.task().unwrap().sleep(ms(1));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Finish(Box::new(move |cx, out| {
                if n <= 1 {
                    return put(out, Value::Obj(word));
                }
                // The same function again, with one word less.
                let args = [
                    CallArg::scalar(ryo_rt::layout::Scalar::Int(n - 1)),
                    CallArg::owned(&word),
                ];
                let called = cx.call_fn(CallArg::owned(&given.function), &args);
                joined(cx, called.unwrap(), word, sep, out)
            }))
        }))
    });
    let sim = Sim::new(program.clone());
    let turn = sim
        .runtime()
        .turn(TurnKind::Test)
        .run([], async |task: Task<'_>, []| {
            let (f, word) = task.with_cx(|cx| {
                let sep = text(cx, "-");
                let f = program.capturing(cx, capturing, repeat, vec![sep]);
                (f, text(cx, "ryo"))
            });
            let three = Value::Scalar(ryo_rt::layout::Scalar::Int(3));
            let given = task.call(&f, vec![three, Value::Obj(word)]).await?;
            let Value::Obj(given) = given else {
                panic!("no text");
            };
            Ok(given.val().str().unwrap().to_owned())
        });
    assert_eq!(sim.block_on(turn), TurnEnd::Value("ryo-ryo-ryo".into()));
    assert_eq!(sim.elapsed(), ms(3));
    nothing_is_left(&sim);
}

fn put<'r>(out: &mut Results<'_, 'r>, v: Value<'r>) -> Status {
    out.put_value(v).unwrap();
    Status::Done
}

fn joined<'r>(
    cx: &mut NativeCx<'_, 'r>,
    called: Called<'r>,
    word: Owned<'r>,
    sep: Owned<'r>,
    out: &mut Results<'_, 'r>,
) -> Status {
    match called {
        Called::Done(Value::Obj(rest)) => {
            let all = [&word, &sep, &rest].map(|o| o.val().str().unwrap());
            let all = text(cx, &all.concat());
            put(out, Value::Obj(all))
        }
        Called::Done(other) => panic!("{other:?}"),
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(move |cx, out| {
                let called = cx.resume(resumed);
                joined(cx, called, word, sep, out)
            }))
        })),
    }
}

/// A result that does not fit its function, and a number without code.
#[test]
fn a_program_that_is_wrong_ends_with_a_fault() {
    let (program, plain, _) = program();
    let wrong = program.function(|_, given, out| {
        let refused = out.put_int(given.int(0));
        assert!(refused.is_err());
        Status::Done
    });
    let sim = Sim::new(program.clone());
    for function in [wrong, wrong + 1] {
        let turn = sim
            .runtime()
            .turn(TurnKind::Test)
            .run([], async |task: Task<'_>, []| {
                let (f, word) =
                    task.with_cx(|cx| (program.value(cx, plain, function), text(cx, "ryo")));
                let one = Value::Scalar(ryo_rt::layout::Scalar::Int(1));
                task.call(&f, vec![one, Value::Obj(word)]).await.map(|_| ())
            });
        assert_eq!(faulted(&sim.block_on(turn)).kind, FaultKind::Internal);
    }
}

/// A function that has waited and then fails with a signal begins the
/// unwinding, as one does that has not.
#[test]
fn a_programs_last_step_that_fails_with_a_signal_unwinds() {
    let mut b = DescTable::builder();
    let (params, result) = ([].into(), Ret::Void);
    let function = b.add("()", Kind::Function { params, result });
    let captures = [].into();
    let block = b.add("block", Kind::Closure { function, captures });
    let program = Rc::new(Program::new(Arc::new(b.build().unwrap())));
    let fails = program.function(|cx, _, _| {
        let nap = cx.task().unwrap().sleep(ms(1));
        cx.wait(Box::pin(async move {
            nap.await;
            Completion::Finish(Box::new(|cx, _| cx.fail(Failure::Signal(Cancel))))
        }))
    });
    let seen = Rc::new(Cell::new(None));
    // The program holds its functions.
    let (p, to) = (Rc::downgrade(&program), seen.clone());
    let calls = program.function(move |cx, _, _| {
        let f = p.upgrade().unwrap().value(cx, block, fails);
        let called = cx.call_fn(CallArg::owned(&f), &[]).unwrap();
        let Called::Waiting(call) = called else {
            panic!("it waits")
        };
        let to = to.clone();
        cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(move |cx, _| {
                let Called::Failed(failure) = cx.resume(resumed) else {
                    panic!("it fails")
                };
                to.set(cx.task().unwrap().signals().unwinding());
                cx.fail(failure)
            }))
        }))
    });
    let sim = Sim::new(program.clone());
    let turn = sim.runtime().turn(TurnKind::Test);
    let p = program.clone();
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let f = task.with_cx(|cx| p.value(cx, block, calls));
        task.call(&f, vec![]).await.map(|_| ())
    });
    assert_eq!(sim.block_on(turn), ended(Cancel));
    assert_eq!(seen.get(), Some(Cancel));
}

/// A turn may end before the moment for which a signal was asked.
#[test]
fn a_signal_whose_time_never_comes_keeps_nothing() {
    let s = Script::new();
    let f = s.add([Return(1)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    sim.raise_at(&turn.signals(), ms(5), Cancel);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(1));
    let time = Arc::downgrade(sim.time());
    drop(sim);
    assert!(time.upgrade().is_none(), "the executor is gone");
}

/// Code that panics fails its call, and whoever has called it goes on.
#[test]
fn a_function_that_panics_is_a_fault_of_its_call() {
    let s = Script::new();
    let ids = s.ids;
    let program = Rc::new(Program::new(s.descs().clone()));
    let panics = program.function(|_, _, _| panic!("a function that panics"));
    let sim = Sim::new(program.clone());
    let turn = sim.runtime().turn(TurnKind::Test);
    let turn = turn.run([], async move |task: Task<'_>, []| {
        let failed = task.with_cx(|cx| {
            let f = program.value(cx, ids.block, panics);
            cx.call_fn(CallArg::owned(&f), &[]).unwrap()
        });
        let Called::Failed(Failure::Fault(fault)) = failed else {
            panic!("it panics");
        };
        assert_eq!(fault.kind, FaultKind::Internal);
        Ok(fault.message.to_string())
    });
    let message = "a function that panics".to_owned();
    assert_eq!(sim.block_on(turn), TurnEnd::Value(message));
}

/// A back end that panics itself takes no more than the call with it.
#[test]
fn a_back_end_that_panics_is_a_fault_of_the_call() {
    let s = Script::new();
    let ids = s.ids;
    let calls = does(move |cx| {
        let f = closure(cx, ids.block, BREAKS);
        let called = cx.call_fn(CallArg::owned(&f), &[]).unwrap();
        let Called::Failed(Failure::Fault(fault)) = called else {
            panic!("it panics");
        };
        assert_eq!(fault.kind, FaultKind::Internal);
        assert_eq!(fault.message, "a back end that panics");
    });
    let f = s.add([calls, Say("goes on")]);
    assert_eq!(s.end_of(f), TurnEnd::Value(0));
    assert_eq!(s.said(), ["goes on"]);
}

/// A timer that is set to another moment rings then.
#[test]
fn a_timer_can_be_set_to_an_earlier_and_to_a_later_moment() {
    for (first, then) in [(10, 5), (5, 10)] {
        let sim = Script::new().sim();
        let nap = Timer::lasting(sim.time().clone(), ms(first));
        sim.block_on(async {
            let mut nap = pin!(nap);
            poll_fn(|cx| {
                assert!(nap.as_mut().poll(cx).is_pending());
                Poll::Ready(())
            })
            .await;
            nap.reset(Moment::START.after(ms(then)));
            nap.await;
        });
        assert_eq!(sim.elapsed(), ms(then));
    }
}
