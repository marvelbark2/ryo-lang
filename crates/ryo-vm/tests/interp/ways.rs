//! Every way out of each case and example: a fault wherever the runtime can
//! give one and at every call, a signal at every step and wait, and the
//! chain given up at every wait. [`Loaded::play`] checks each time that
//! nothing is left behind.

use std::cell::Cell;

use ryo_ir::image::ConstValue;
use ryo_ir::lir::abi::FaultKind;
use ryo_ir::lir::id::ConstId;
use ryo_ir::lir::ty::Kind;
use ryo_rt::abi::SignalKind;
use ryo_rt::abi::testing::EffectEvent;
use ryo_rt::signal::MAX_DEPTH;
use ryo_vm::interp::testing::GiveUp;

use crate::harness::{Loaded, Seen, Way, load};
use crate::interp_cases::{Answer, Case, CaseRun, Mark, Reply, Script};
use crate::{examples, interp_cases};

/// The cases that Miri runs in so many ways: those with contexts, plans,
/// readers, branches, savepoints and cleanups, which are cut off in the midst
/// of something. `cases` runs the others once.
const UNDER_MIRI: [&str; 7] = [
    "call_wait",
    "cleanup in catch",
    "context_get_wait",
    "parallel",
    "reader",
    "run_plan_wait",
    "savepoint",
];

/// Runs `check` on every run of every case and example.
fn each(check: impl Fn(&Case, &Loaded<'_, '_>, &CaseRun, &Seen)) {
    let mut all: Vec<_> = interp_cases::all().iter().collect();
    all.extend(examples::cases());
    for name in UNDER_MIRI {
        // Said here too, where Miri does not run.
        assert!(all.iter().any(|c| c.name == name), "no case {name}");
    }
    if cfg!(miri) {
        all.retain(|c| UNDER_MIRI.contains(&&*c.name));
    }
    for case in all {
        load(case, |l| {
            for r in &case.runs {
                let plain = l.play(case.entry, r, &Way::PLAIN);
                check(case, l, r, &plain);
            }
        });
    }
}

/// Whether the script has no signal of its own.
fn plain_script(r: &CaseRun) -> bool {
    r.script.at_steps.is_empty() && r.script.at_waits.is_empty()
}

/// Numbers below `n`: all of them, or the first and last ones and some
/// between.
fn some(n: u64) -> Vec<u64> {
    match n {
        // Each way of a run takes Miri long enough.
        4.. if cfg!(miri) => vec![0, n / 2, n - 1],
        0..=24 => (0..n).collect(),
        _ => (0..8)
            .chain((8..n - 8).step_by((n / 8) as usize))
            .chain(n - 8..n)
            .collect(),
    }
}

/// How long a turn is changes nothing but the waits.
#[test]
fn the_steps_of_a_turn_change_nothing_else() {
    each(|case, l, r, plain| {
        for budget in [1, 2, 3, 7] {
            let way = Way {
                budget: Some(budget),
                ..Way::PLAIN
            };
            let seen = l.play(case.entry, r, &way);
            if !r.script.at_waits.is_empty() {
                // The signal comes at another wait.
                continue;
            }
            let what = format!("{}, {}, {budget} steps", case.name, r.run.about);
            assert_eq!(seen.end, plain.end, "{what}");
            assert_eq!(seen.logged, plain.logged, "{what}");
            assert_eq!(seen.asked, plain.asked, "{what}");
            assert_eq!(seen.effects, plain.effects, "{what}");
            assert_eq!(seen.calls, plain.calls, "{what}");
            assert_eq!(seen.told, plain.told, "{what}");
            assert_eq!(seen.steps, plain.steps, "{what}");
        }
    });
}

/// A signal at each step is delivered there, or at the next that may.
#[test]
fn a_signal_at_every_step() {
    each(|case, l, r, plain| {
        if !plain_script(r) {
            return;
        }
        for budget in [None, Some(1), Some(3)] {
            for step in some(plain.steps) {
                let way = Way {
                    budget,
                    at_step: Some((step, SignalKind::Cancel)),
                    ..Way::PLAIN
                };
                let seen = l.play(case.entry, r, &way);
                let what = format!("{}, {}, {way:?}", case.name, r.run.about);
                let checks = &plain.told.checks[step as usize..];
                match checks.iter().position(|holds| !holds) {
                    Some(n) => {
                        assert_eq!(seen.end, "failed Cancel", "{what}");
                        // Cleanups can take steps after it.
                        assert!(seen.steps > step + n as u64, "{what}");
                    }
                    // It comes too late for this chain, if it does not wait.
                    None if seen.waits.iter().any(|w| w.ends_with("Cancel")) => {
                        assert_eq!(seen.end, "failed Cancel", "{what}");
                    }
                    None => assert_eq!(seen.end, plain.end, "{what}"),
                }
            }
        }
    });
}

/// A signal in each wait is delivered there, and a chain given up in it or
/// right after it does nothing more.
#[test]
fn a_signal_and_the_end_at_every_wait() {
    each(|case, l, r, _| {
        for budget in [None, Some(1), Some(3)] {
            let plain = Way {
                budget,
                ..Way::PLAIN
            };
            let whole = l.play(case.entry, r, &plain);
            for n in some(whole.waits.len() as u64) {
                let what = format!("{}, {}, {budget:?}, wait {n}", case.name, r.run.about);
                if plain_script(r) {
                    let way = Way {
                        at_wait: Some((n as usize, SignalKind::Deadline)),
                        ..plain.clone()
                    };
                    let seen = l.play(case.entry, r, &way);
                    let held = whole.holds[n as usize];
                    if held {
                        assert!(!seen.waits[n as usize].ends_with("Deadline"), "{what}");
                    } else {
                        assert!(seen.waits[n as usize].ends_with("Deadline"), "{what}");
                        assert_eq!(seen.end, "failed Deadline", "{what}");
                        // Nobody holds that the turn has been cut off. What
                        // cleanups ask comes after it.
                        let reports = |all: &[String]| {
                            let is = |a: &&String| a.starts_with("report");
                            all.iter().filter(is).cloned().collect::<Vec<_>>()
                        };
                        let held = reports(&whole.asked);
                        assert!(held.starts_with(&reports(&seen.asked)), "{what}");
                    }
                }
                for give_up in [GiveUp::Waiting(n as u32), GiveUp::Ended(n as u32)] {
                    let way = Way {
                        give_up,
                        ..plain.clone()
                    };
                    let seen = l.play(case.entry, r, &way);
                    assert_eq!(seen.end, "given up", "{what}");
                    // No handler and no cleanup has run.
                    let calls = |s: &Seen| s.told.frames.iter().filter(|f| f.0).count();
                    assert!(calls(&seen) <= calls(&whole), "{what}");
                    assert_eq!(seen.waits.len() as u64, n + 1, "{what}");
                    assert!(whole.logged.starts_with(&seen.logged), "{what}");
                    assert!(whole.asked.starts_with(&cut(seen.asked)), "{what}");
                    assert!(whole.effects.starts_with(&seen.effects), "{what}");
                }
            }
        }
    });
}

/// What was asked, without the contexts whose bodies were cut off.
fn cut(mut asked: Vec<String>) -> Vec<String> {
    asked.retain(|a| !a.starts_with("no report"));
    asked
}

/// A context whose body is cut off is not held, and whoever could have
/// reported it says so, the innermost first.
#[test]
fn a_context_that_is_cut_off_is_not_held() {
    let found = Cell::new(0);
    each(|case, l, r, _| {
        let asked = match (&*case.name, r.run.about) {
            ("context_get_wait", "its body waits") => &["context ctx0", "no report of ctx0"][..],
            ("context_get_wait", "the body that its body reads waits") => &[
                "context ctx3",
                "context ctx0",
                "no report of ctx0",
                "no report of ctx3",
            ],
            _ => return,
        };
        found.set(found.get() + 1);
        let signal = Some((0, SignalKind::Cancel));
        for (at_wait, give_up) in [
            (signal, GiveUp::Never),
            (None, GiveUp::Waiting(0)),
            (None, GiveUp::Ended(0)),
        ] {
            let way = Way {
                at_wait,
                give_up,
                ..Way::PLAIN
            };
            let seen = l.play(case.entry, r, &way);
            assert_eq!(seen.asked, asked, "{give_up}");
        }
    });
    assert_eq!(found.get(), 2);
}

/// Where the limit of frames is, each call can meet it.
#[test]
fn too_deep_at_every_call() {
    each(|case, l, r, plain| {
        if case.name.ends_with("too deep") {
            return;
        }
        for room in 0..plain.deepest {
            let way = Way {
                frames: MAX_DEPTH - room,
                ..Way::PLAIN
            };
            let seen = l.play(case.entry, r, &way);
            let what = format!("{}, {}, {room} frames", case.name, r.run.about);
            assert!(seen.deepest <= room, "{what}");
            if room == 0 {
                assert_eq!(seen.end, "failed stack_overflow at no place", "{what}");
            }
        }
    });
}

/// Each answer of the runtime is a fault or an error instead, at once and
/// after a wait.
#[test]
fn a_failure_in_every_answer() {
    each(|case, l, r, plain| {
        if !plain_script(r) {
            return;
        }
        for (what, scripts) in failing(case, r, plain) {
            let (mut ends, mut waited) = (Vec::new(), Vec::new());
            for script in scripts {
                let mut run = r.clone();
                run.script = script;
                let seen = l.play(case.entry, &run, &Way::PLAIN);
                for n in 0..seen.waits.len() {
                    for give_up in [GiveUp::Waiting(n as u32), GiveUp::Ended(n as u32)] {
                        let way = Way {
                            give_up,
                            ..Way::PLAIN
                        };
                        l.play(case.entry, &run, &way);
                    }
                    let way = Way {
                        at_wait: Some((n, SignalKind::Retry)),
                        ..Way::PLAIN
                    };
                    l.play(case.entry, &run, &way);
                }
                // A site that may not wait fails otherwise.
                waited.push(seen.waits.len() > plain.waits.len() || waited == [true]);
                // Who waits for a context asks again after it.
                let mut asked = seen.asked;
                asked.dedup_by(|a, b| a == b && a.starts_with("context"));
                ends.push((seen.end, seen.logged, asked, seen.effects));
            }
            let what = format!("{}, {}, {what}", case.name, r.run.about);
            assert_ne!(ends[0].0, "given up", "{what}");
            if waited[1] {
                assert_eq!(ends[0], ends[1], "{what}: a wait makes a difference");
            }
        }
    });
}

/// The scripts of a run in each of which one answer is a failure: at once,
/// and after a wait.
fn failing(case: &Case, r: &CaseRun, plain: &Seen) -> Vec<(String, [Script; 2])> {
    let mut all = Vec::new();
    let mut failures = vec![Reply::Fault(FaultKind::NotUnique)];
    failures.extend(some_error(case).map(Reply::Error));
    let of = |script: &Script, list: usize, n: usize, reply: &Reply| {
        [0, 1].map(|waits| {
            let mut script = script.clone();
            let answer = Answer {
                waits,
                reply: reply.clone(),
            };
            match list {
                0 => script.plans[n] = answer,
                1 => script.parallel[n] = answer,
                2 => script.contexts[n].1 = answer,
                _ => script.readers[list - 3][n] = answer,
            }
            script
        })
    };
    let s = &r.script;
    let mut lens = vec![s.plans.len(), s.parallel.len(), s.contexts.len()];
    lens.extend(s.readers.iter().map(|r| r.len()));
    for (list, len) in lens.into_iter().enumerate() {
        for n in 0..len {
            for reply in &failures {
                let what = format!("answer {n} of {list} is {reply:?}");
                all.push((what, of(s, list, n, reply)));
            }
        }
    }
    // Each operation on a mark that the run has done.
    let ops = plain.effects.iter().filter_map(|e| match e {
        EffectEvent::Mark(_) => Some(Mark::Take),
        EffectEvent::Release(_) => Some(Mark::Release),
        EffectEvent::RollBack { .. } => Some(Mark::RollBack),
        _ => None,
    });
    let ops: Vec<_> = ops.collect();
    for (i, op) in ops.iter().enumerate() {
        let nth = ops[..i].iter().filter(|o| *o == op).count();
        let scripts = [0, 1].map(|waits| {
            let mut script = s.clone();
            let end = |waits, reply| Answer { waits, reply };
            let mut ends: Vec<Answer> = Vec::new();
            script.savepoints.retain(|(o, a)| {
                if o == op {
                    ends.push(a.clone());
                }
                o != op
            });
            while ends.len() <= nth {
                ends.push(end(0, Reply::Values(Vec::new())));
            }
            ends[nth] = end(waits, Reply::Fault(FaultKind::NotUnique));
            script.savepoints.extend(ends.into_iter().map(|a| (*op, a)));
            script
        });
        all.push((format!("operation {i} on a mark fails"), scripts));
    }
    all
}

/// A constant that is an error, if the image has one.
fn some_error(case: &Case) -> Option<ConstId> {
    let image = &case.image;
    let error = |k: &ryo_ir::image::Constant| {
        matches!(k.value, ConstValue::Object(_))
            && matches!(image.types().kind(k.ty.ty), Some(Kind::Error { .. }))
    };
    let at = image.constants().iter().position(error)?;
    Some(ConstId(at as u32))
}
