//! `parallel` and `parallel_map` by the rules of §11.6, over every order in
//! which the ready tasks can go.

mod task_support;

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use ryo_rt::abi::FaultKind;
use ryo_rt::abi::SignalKind::{self, Cancel, Deadline, Retry};
use ryo_rt::task::testing::{Orders, Point, every_order};
use ryo_rt::task::{TurnEnd, TurnKind};
use task_support::*;

const ALL: [SignalKind; 3] = [Cancel, Deadline, Retry];

/// Runs the function that `build` makes in every order. `look` sees how each
/// run ended and what it said. Gives the different ends of all runs, and how
/// many runs there were.
fn every(
    bound: usize,
    build: impl Fn(&Rc<Script>) -> u32,
    mut look: impl FnMut(&TurnEnd<i64>, &[String]),
) -> (BTreeSet<String>, usize) {
    let mut seen = BTreeSet::new();
    let runs = every_order(bound, |orders| {
        let s = Script::new();
        let f = build(&s);
        let sim = s.sim_with(orders);
        let turn = sim.runtime().turn(TurnKind::Test);
        let end = s.run(&sim, turn, f);
        let said = s.said();
        look(&end, &said);
        seen.insert(format!("{end:?} {said:?}"));
    });
    (seen, runs)
}

/// Where the line `line` stands.
fn at(said: &[String], line: &str) -> usize {
    said.iter()
        .position(|l| l == line)
        .unwrap_or_else(|| panic!("no `{line}` in {said:?}"))
}

// ── Rules (1) and (2) ──────────────────────────────────────────────────────

#[test]
fn branches_run_at_the_same_time_and_the_statement_waits_for_all() {
    let (seen, runs) = every(
        1_000,
        |s| {
            let a = s.add([Say("a1"), Pause, Say("a2"), Pause, Say("a3"), Return(1)]);
            let b = s.add([Say("b1"), Pause, Say("b2"), Pause, Say("b3"), Return(2)]);
            s.add([Parallel(vec![a, b]), SayGiven, Return(9)])
        },
        |end, said| {
            assert_eq!(*end, TurnEnd::Value(9));
            assert_eq!(said.len(), 7);
            assert_eq!(said[6], "[1, 2]", "the values in the order written");
            for name in ["a", "b"] {
                let own: Vec<_> = said.iter().filter(|l| l.starts_with(name)).collect();
                let whole = [1, 2, 3].map(|n| format!("{name}{n}"));
                assert_eq!(own, whole.iter().collect::<Vec<_>>());
            }
        },
    );
    // Every way to weave three steps with three: 6! / (3! · 3!).
    assert_eq!(seen.len(), 20);
    assert!(runs >= 20);
}

/// Under Miri, where the orders of three take minutes, the first two alone; so
/// in the other test over every order of three.
#[test]
fn three_branches_in_every_order() {
    const PAIRS: &[(&str, &str)] = match cfg!(miri) {
        true => &[("a1", "a2"), ("b1", "b2")],
        false => &[("a1", "a2"), ("b1", "b2"), ("c1", "c2")],
    };
    let (seen, _) = every(
        20_000,
        |s| {
            let branches = (1..)
                .zip(PAIRS)
                .map(|(n, &(one, two))| s.add([Say(one), Pause, Say(two), Return(n)]));
            let branches = branches.collect();
            s.add([Parallel(branches), SayGiven])
        },
        |end, said| {
            assert_eq!(*end, TurnEnd::Value(0));
            assert_eq!(
                said[2 * PAIRS.len()],
                ["[1, 2]", "[1, 2, 3]"][PAIRS.len() - 2]
            );
            for (one, two) in PAIRS {
                assert!(at(said, one) < at(said, two));
            }
        },
    );
    // 6! / (2! · 2! · 2!), or 4! / (2! · 2!).
    assert_eq!(seen.len(), if cfg!(miri) { 6 } else { 90 });
}

#[test]
fn branches_become_ready_in_the_order_written() {
    let s = Script::new();
    let [a, b, c] = ["a", "b", "c"].map(|name| s.add([Say(name), Pause, Say(name)]));
    let f = s.add([Say("before"), Parallel(vec![a, b, c]), Say("after")]);
    assert_eq!(s.end_of(f), TurnEnd::Value(0));
    let lines = ["before", "a", "b", "c", "a", "b", "c", "after"];
    assert_eq!(s.said(), lines);
}

#[test]
fn they_take_as_long_as_the_longest() {
    let s = Script::new();
    let branches = [30, 10, 20].map(|n| s.add([Sleep(n)]));
    let f = s.add([Parallel(branches.into())]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Value(0));
    assert_eq!(sim.elapsed(), ms(30));
}

#[test]
fn a_parallel_in_a_branch_and_one_without_branches() {
    let s = Script::new();
    let leaf = s.add([Pause, Return(4)]);
    let nested = s.add([Parallel(vec![leaf, leaf]), SayGiven, Return(5)]);
    let f = s.add([
        Parallel(vec![nested, leaf]),
        SayGiven,
        Parallel(vec![]),
        SayGiven,
        Map(&[], 1, leaf),
        SayGiven,
    ]);
    assert_eq!(s.end_of(f), TurnEnd::Value(0));
    assert_eq!(s.said(), ["[4, 4]", "[5, 4]", "[]", "[]"]);
}

// ── Rule (4) ───────────────────────────────────────────────────────────────

/// The first failure in time decides; the others are cancelled; the statement
/// fails when all have stopped.
#[test]
fn a_failure_cancels_the_others_and_propagates_when_all_have_stopped() {
    for (fail, name) in [(FailA, "Error(\"A\")"), (Fault, "Fault")] {
        let mut late = 0;
        let (_, runs) = every(
            2_000,
            |s| {
                let bad = s.add([
                    defer(Say("bad deferred")),
                    Pause,
                    Say("fails"),
                    fail.clone(),
                ]);
                let other = s.add([
                    Say("other starts"),
                    defer(Say("other deferred")),
                    defer(Pause),
                    Pause,
                    Pause,
                    Say("other ends"),
                ]);
                s.add([
                    defer(Say("parent deferred")),
                    Parallel(vec![bad, other]),
                    Say("not reached"),
                ])
            },
            |end, said| {
                assert!(format!("{end:?}").contains(name), "{end:?}");
                assert!(!said.contains(&"not reached".into()));
                assert_eq!(at(said, "parent deferred"), said.len() - 1);
                // Its deferred code has run to the end, if it has begun.
                if said.contains(&"other starts".into()) {
                    at(said, "other deferred");
                }
                late += u32::from(said.contains(&"other ends".into()));
                assert!(!said.iter().any(|l| l.starts_with("logged")), "{said:?}");
            },
        );
        // In some orders the other branch was done before.
        assert!(late > 0 && (late as usize) < runs, "{late} of {runs}");
    }
}

#[test]
fn of_two_failures_the_first_in_time_propagates_and_the_other_is_logged() {
    let (seen, _) = every(
        2_000,
        |s| {
            let a = s.add([Pause, Say("A fails"), FailA]);
            // In deferred code nobody interrupts it, so it fails always.
            let b = s.add([defer(FailB), defer(Say("B fails")), defer(Pause), Pause]);
            s.add([Parallel(vec![a, b])])
        },
        |end, said| {
            let started = said.contains(&"B fails".into());
            let first = match said.first().map(String::as_str) {
                Some("A fails") => "A",
                _ => "B",
            };
            assert_eq!(*end, failed(first), "{said:?}");
            let logged: Vec<_> = said.iter().filter(|l| l.starts_with("logged")).collect();
            match first {
                "B" => assert!(logged.is_empty() || logged == ["logged error A"]),
                // Cancelled, it fails with its first failure, the signal; the
                // later one of its deferred code is logged.
                _ if started => assert_eq!(logged, ["logged error B"]),
                _ => assert!(logged.is_empty()),
            }
        },
    );
    assert!(seen.iter().any(|s| s.contains("Error(\"A\")")));
    assert!(seen.iter().any(|s| s.contains("Error(\"B\")")));
}

#[test]
fn three_branches_of_which_one_fails_in_every_order() {
    let (seen, _) = every(
        60_000,
        |s| {
            let bad = s.add([Say("fails"), FailA]);
            let one = s.add([Say("one starts"), defer(Say("one ends")), Pause]);
            let two = s.add([Say("two starts"), defer(Say("two ends")), Pause]);
            s.add([Parallel(match cfg!(miri) {
                true => vec![one, bad],
                false => vec![one, bad, two],
            })])
        },
        |end, said| {
            assert_eq!(*end, failed("A"));
            let failed_at = at(said, "fails");
            for (starts, ends) in [("one starts", "one ends"), ("two starts", "two ends")] {
                // What has not started when it fails never does (interim).
                match said.iter().position(|l| l == starts) {
                    Some(started) => {
                        assert!(started < failed_at);
                        assert!(at(said, ends) > started);
                    }
                    None => assert!(!said.contains(&ends.into())),
                }
            }
        },
    );
    assert!(
        seen.iter()
            .any(|s| !s.contains("one starts") && !s.contains("two starts"))
    );
    assert!(
        seen.iter()
            .any(|s| s.contains("one starts") && (s.contains("two starts") || cfg!(miri)))
    );
}

/// *Interim:* a sibling that ends by its cancellation is no failure.
#[test]
fn a_branch_that_is_cancelled_is_not_logged() {
    let s = Script::new();
    let bad = s.add([Pause, FailA]);
    let other = s.add([Sleep(1_000)]);
    let f = s.add([Parallel(vec![other, bad, other])]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    let signals = turn.signals();
    assert_eq!(s.run(&sim, turn, f), failed("A"));
    assert_eq!(s.said(), Vec::<String>::new());
    assert_eq!(sim.elapsed(), ms(0));
    // The cancellation was the siblings' alone.
    assert_eq!((signals.pending(), signals.unwinding()), (None, None));
}

/// It reaches the children of the branch, and not those of the parent's
/// siblings.
#[test]
fn a_cancellation_of_a_branch_reaches_what_is_below_it() {
    let s = Script::new();
    let leaf = s.add([defer(Say("leaf deferred")), Sleep(1_000)]);
    let nested = s.add([defer(Say("nested deferred")), Parallel(vec![leaf, leaf])]);
    let bad = s.add([Sleep(5), FailA]);
    let group = s.add([Parallel(vec![nested, bad])]);
    let aside = s.add([Sleep(20), Say("aside")]);
    let guarded = s.add([defer(Say("group deferred")), Call(group)]);
    let f = s.add([Parallel(vec![aside, guarded])]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    // The outer group fails in its turn, and then `aside` is cancelled.
    assert_eq!(s.run(&sim, turn, f), failed("A"));
    let lines = [
        "leaf deferred",
        "leaf deferred",
        "nested deferred",
        "group deferred",
    ];
    assert_eq!(s.said(), lines);
    assert_eq!(sim.elapsed(), ms(5));
}

#[test]
fn a_branch_that_does_not_stop_in_time_is_dropped_and_the_parent_goes_on() {
    let s = Script::new();
    let slow = s.add([defer(Say("not reached")), defer(Sleep(60_000)), Sleep(1)]);
    let bad = s.add([FailA]);
    let f = s.add([
        defer(Say("the parent goes on")),
        defer(Sleep(5)),
        Parallel(vec![slow, bad]),
    ]);
    let sim = s.sim_builder().runtime(|r| r.grace(ms(100))).build();
    let turn = sim.runtime().turn(TurnKind::Test);
    // The slow branch runs first, so it has begun.
    assert_eq!(s.run(&sim, turn, f), failed("A"));
    assert_eq!(s.said(), ["the parent goes on"]);
    assert_eq!(sim.elapsed(), ms(105));
}

#[test]
fn the_values_of_a_group_that_fails_are_given_back() {
    // `Script::call_in` compares what is alive in the region.
    let s = Script::new();
    let done = s.add([Return(1)]);
    let bad = s.add([Pause, FailA]);
    let f = s.add([Parallel(vec![done, bad, done]), SayGiven]);
    assert_eq!(s.end_of(f), failed("A"));
}

// ── Signals ────────────────────────────────────────────────────────────────

#[test]
fn a_signal_of_the_turn_goes_to_the_children_first() {
    for kind in ALL {
        let run = |orders: &Orders| {
            let s = Script::new();
            let a = s.add([defer(Say("a deferred")), defer(Pause), Sleep(100)]);
            let b = s.add([defer(Say("b deferred")), Sleep(100)]);
            let f = s.add([
                defer(Say("parent deferred")),
                Parallel(vec![a, b]),
                Say("not reached"),
            ]);
            let sim = s.sim_with(orders);
            let turn = sim.runtime().turn(TurnKind::Request);
            sim.raise_at(&turn.signals(), ms(10), kind);
            assert_eq!(s.run(&sim, turn, f), ended(kind));
            let said = s.said();
            assert_eq!(said.len(), 3);
            assert_eq!(said[2], "parent deferred");
            assert_eq!(sim.elapsed(), ms(10));
        };
        every_order(500, run);
    }
}

/// Also when a branch had failed before: that error is logged (*interim*).
#[test]
fn a_signal_of_the_turn_prevails_over_an_earlier_error() {
    for kind in ALL {
        let s = Script::new();
        let bad = s.add([FailA]);
        let slow = s.add([defer(Say("slow deferred")), defer(Sleep(10)), Pause]);
        let f = s.add([Parallel(vec![slow, bad])]);
        let sim = s.sim();
        let turn = sim.runtime().turn(TurnKind::Request);
        // While the slow one unwinds by its sibling's cancellation.
        sim.raise_at(&turn.signals(), ms(5), kind);
        assert_eq!(s.run(&sim, turn, f), ended(kind));
        assert_eq!(s.said(), ["slow deferred", "logged error A"]);
        assert_eq!(sim.elapsed(), ms(10));
    }
}

#[test]
fn a_retry_of_a_branch_cancels_the_others_and_is_the_outcome() {
    every(
        2_000,
        |s| {
            let again = s.add([Pause, FailWith(Retry)]);
            let other = s.add([defer(Say("other deferred")), Pause, Pause, Pause]);
            s.add([
                defer(Say("parent deferred")),
                Parallel(vec![again, other]),
                Say("not reached"),
            ])
        },
        |end, said| {
            assert_eq!(*end, ended(Retry));
            assert_eq!(said.last().unwrap(), "parent deferred");
            assert!(!said.contains(&"not reached".into()));
        },
    );
}

#[test]
fn a_retry_of_a_branch_prevails_over_an_error_but_not_over_the_turns_signal() {
    let s = Script::new();
    let retry_late = s.add([
        defer(Sleep(10)),
        defer(Say("unwinds")),
        Sleep(5),
        FailWith(Retry),
    ]);
    // An error follows while the other tidies up: it is logged.
    let bad = s.add([defer(FailA), defer(Pause), Sleep(100)]);
    let f = s.add([Parallel(vec![retry_late, bad])]);
    assert_eq!(s.end_of(f), ended(Retry));
    assert_eq!(s.said(), ["unwinds", "logged error A"]);
    // A cancellation of the turn while the retry unwinds.
    let g = s.add([Parallel(vec![retry_late])]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let signals = turn.signals();
    sim.raise_at(&signals, ms(10), Cancel);
    assert_eq!(s.run(&sim, turn, g), ended(Cancel));
    assert_eq!(s.said(), ["unwinds"]);
}

/// A transaction around the group runs it again.
#[test]
fn a_retry_of_a_branch_is_handled_by_the_transaction_around() {
    let s = Script::new();
    let runs = Rc::new(RefCell::new(0));
    let count = runs.clone();
    let branch = s.add([
        Pause,
        native(move |cx| {
            *count.borrow_mut() += 1;
            if *count.borrow() < 3 {
                return cx.fail(ryo_rt::abi::Failure::Signal(Retry));
            }
            ryo_rt::abi::Status::Done
        }),
        Return(1),
    ]);
    let other = s.add([Pause, Pause, Return(2)]);
    let block = s.add([Say("runs"), Parallel(vec![branch, other]), SayGiven]);
    let f = s.add([s.transaction(block), Pause, Return(7)]);
    assert_eq!(s.end_of(f), TurnEnd::Value(7));
    assert_eq!(s.said(), ["runs", "runs", "runs", "[1, 2]"]);
}

#[test]
fn nothing_starts_when_a_signal_is_due() {
    for kind in ALL {
        let s = Script::new();
        let branch = s.add([Say("not reached")]);
        let f = s.add([
            defer(Say("deferred")),
            raises(kind),
            Parallel(vec![branch, branch]),
        ]);
        assert_eq!(s.end_of(f), ended(kind));
        assert_eq!(s.said(), ["deferred"]);
    }
}

/// *Interim:* the children of deferred code get no signal of the turn, and
/// have what is left of the time.
#[test]
fn a_parallel_in_deferred_code_goes_on_under_a_signal() {
    let s = Script::new();
    let branch = s.add([Pause, Loop(3), Sleep(10), Say("tidied up"), Return(1)]);
    let tidy = s.add([Parallel(vec![branch, branch]), SayGiven]);
    let f = s.add([defer(Call(tidy)), Sleep(1_000)]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let signals = turn.signals();
    sim.raise_at(&signals, ms(1), Cancel);
    sim.raise_at(&signals, ms(5), Deadline);
    assert_eq!(s.run(&sim, turn, f), ended(Cancel));
    assert_eq!(s.said(), ["tidied up", "tidied up", "[1, 1]"]);

    // A sibling's failure still cancels.
    let bad = s.add([Pause, FailB]);
    let slow = s.add([defer(Say("slow deferred")), Sleep(500)]);
    let tidy = s.add([Parallel(vec![slow, bad])]);
    let f = s.add([defer(Call(tidy)), raises(Cancel), Pause]);
    assert_eq!(s.end_of(f), ended(Cancel));
    assert_eq!(s.said(), ["slow deferred", "logged error B"]);

    // The time is that of the turn.
    let slow = s.add([Sleep(60_000)]);
    let tidy = s.add([Parallel(vec![slow])]);
    let f = s.add([defer(Call(tidy)), raises(Cancel), Pause]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    assert_eq!(s.run(&sim, turn, f), TurnEnd::Abandoned);
    assert_eq!(sim.elapsed(), ms(30_000));
}

// ── Rule (7) ───────────────────────────────────────────────────────────────

#[test]
fn a_map_gives_the_results_in_the_order_of_the_list() {
    let (_, runs) = every(
        5_000,
        |s| {
            let double = s.add([
                SayArg("starts"),
                Pause,
                SayArg("ends"),
                native(|_| ryo_rt::abi::Status::Done),
            ]);
            s.add([Map(&[3, 1, 2], 2, double), SayGiven])
        },
        |end, said| {
            assert_eq!(*end, TurnEnd::Value(0));
            assert_eq!(said.last().unwrap(), "[0, 0, 0]");
            // At most two at once, and they start in the order of the list.
            let (mut running, mut started) = (0, Vec::new());
            for line in &said[..6] {
                match line.split_once(' ').unwrap() {
                    ("starts", n) => {
                        running += 1;
                        started.push(n.to_owned());
                    }
                    _ => running -= 1,
                }
                assert!((0..=2).contains(&running), "{said:?}");
            }
            // The third becomes ready when one of the first two has ended.
            assert_ne!(started[0], "2", "{said:?}");
            let third = at(said, "starts 2");
            assert!(said[..third].iter().any(|l| l.starts_with("ends")));
        },
    );
    assert!(runs > 1);
}

/// Whatever the limit is, and whichever of them is over first.
#[test]
fn a_map_gives_each_result_in_its_place() {
    for limit in [1, 2, 3, 4, 100, i64::MAX] {
        let s = Script::new();
        // The later in the list, the sooner over.
        let time = Cell::new(4);
        let wait = waits(move |task| {
            time.set(time.get() - 1);
            task.sleep(ms(time.get()))
        });
        let each = s.add([wait, ReturnArg(100)]);
        let f = s.add([Map(&[7, 5, 9, 6], limit, each), SayGiven]);
        assert_eq!(s.end_of(f), TurnEnd::Value(0));
        assert_eq!(s.said(), ["[107, 105, 109, 106]"], "limit {limit}");
    }
}

#[test]
fn a_limit_of_one_runs_them_one_after_the_other() {
    let s = Script::new();
    let each = s.add([SayArg("starts"), Pause, SayArg("ends")]);
    let f = s.add([Map(&[1, 2, 3], 1, each)]);
    assert_eq!(s.end_of(f), TurnEnd::Value(0));
    let lines = [
        "starts 1", "ends 1", "starts 2", "ends 2", "starts 3", "ends 3",
    ];
    assert_eq!(s.said(), lines);
}

/// The same rules: the first failure cancels, and what has not started never
/// does (*interim*).
#[test]
fn a_failure_in_a_map_stops_it() {
    let s = Script::new();
    let each = s.add([SayArg("starts"), Pause, FailA]);
    let f = s.add([Map(&[1, 2, 3, 4], 2, each)]);
    assert_eq!(s.end_of(f), failed("A"));
    assert_eq!(s.said(), ["starts 1", "starts 2"]);
}

/// *Interim.*
#[test]
fn a_limit_below_one_is_a_fault_before_anything_starts() {
    let s = Script::new();
    let each = s.add([Say("not reached")]);
    for limit in [0, -1, i64::MIN] {
        for items in [&[1i64, 2][..], &[]] {
            let f = s.add([Map(items, limit, each)]);
            let end = s.end_of(f);
            assert_eq!(faulted(&end).kind, FaultKind::Refinement);
        }
    }
    let f = s.add([Map(&[1, 2], i64::MAX, each)]);
    assert_eq!(s.end_of(f), TurnEnd::Value(0));
    assert_eq!(s.said(), ["not reached", "not reached"]);
}

// ── No child outlives its group ────────────────────────────────────────────

#[test]
fn the_children_go_with_a_parent_that_is_dropped() {
    let s = Script::new();
    let leaf = s.add([defer(Say("not reached")), Sleep(1_000)]);
    let nested = s.add([Parallel(vec![leaf, leaf])]);
    let f = s.add([Parallel(vec![nested, leaf])]);
    let sim = s.sim();
    let script = s.clone();
    let turn = sim.runtime().turn(TurnKind::Test).run(
        [],
        async move |task: ryo_rt::task::Task<'_>, []| {
            let before = task.region().stats().live();
            {
                let function = script.value(&task, f);
                let mut call = Box::pin(task.call(&function, vec![]));
                let mut nap = Box::pin(task.sleep(ms(10)));
                std::future::poll_fn(|cx| {
                    assert!(call.as_mut().poll(cx).is_pending());
                    nap.as_mut().poll(cx)
                })
                .await;
                assert_eq!(task.runtime().live_tasks(), 5);
            }
            assert_eq!(task.runtime().live_tasks(), 1);
            assert_eq!(task.region().stats().live(), before);
            assert_eq!(task.words().depth.get(), 0);
            Ok(())
        },
    );
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    nothing_is_left(&sim);
    assert_eq!(s.said(), Vec::<String>::new());
}

#[test]
fn a_turn_that_is_dropped_takes_its_tasks_along() {
    let s = Script::new();
    let leaf = s.add([Sleep(1_000)]);
    let f = s.add([Parallel(vec![leaf, leaf])]);
    let sim = s.sim();
    let turn = sim.runtime().turn(TurnKind::Test);
    let script = s.clone();
    let mut turn = Box::pin(turn.run([], async move |task: ryo_rt::task::Task<'_>, []| {
        script.call_in(&task, f).await
    }));
    let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
    while sim.time().timers() < 2 {
        assert!(turn.as_mut().poll(&mut cx).is_pending());
    }
    assert_eq!(sim.runtime().live_tasks(), 3);
    drop(turn);
    nothing_is_left(&sim);
}

// ── Depth ──────────────────────────────────────────────────────────────────

/// *Interim:* a child counts on from its parent.
#[test]
#[cfg_attr(miri, ignore = "2,000 levels take minutes")]
fn recursion_through_parallel_ends_with_a_fault() {
    let s = Script::new();
    let f = s.add([Parallel(vec![0])]);
    assert_eq!(f, 0);
    let end = s.end_of(f);
    assert_eq!(faulted(&end).kind, FaultKind::StackOverflow);

    // Beside each other they do not add up.
    let leaf = s.add([Pause]);
    let wide = s.add([Map(&[0; 40], 40, leaf)]);
    assert_eq!(s.end_of(wide), TurnEnd::Value(0));
}

#[test]
fn a_raise_in_a_branch_is_one_of_the_turn() {
    for point in [Point::BeforeWait(1), Point::InWait(1)] {
        let s = Script::new();
        let a = s.add([defer(Say("a")), Pause]);
        let b = s.add([defer(Say("b")), Sleep(10)]);
        let f = s.add([Parallel(vec![a, b])]);
        let sim = s.sim();
        sim.raise("1.0", point, Deadline);
        let turn = sim.runtime().turn(TurnKind::Request);
        assert_eq!(s.run(&sim, turn, f), ended(Deadline));
    }
}
