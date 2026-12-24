//! Functions that are drawn instruction by instruction, against the meaning
//! of each instruction.
//!
//! `model` draws programs of the language, which come to the interpreter as
//! lowering writes them. Here nothing is lowered: any register is an operand
//! that has the type, any handler takes a failure that can, a register is
//! written again and again, and code goes back to where it has been. `draw`
//! takes care that most of it is a function by the rules, `FuncBuilder`
//! refuses the rest, and `eval` says what each instruction does, over plain
//! values. What is seen of a function are its plans, which are given a value,
//! what it logs, and its end.

mod draw;
mod eval;

use std::collections::BTreeSet;
use std::panic::{AssertUnwindSafe, catch_unwind};

use ryo_ir::lir::abi::FaultKind;
use ryo_ir::lir::examples::{End, Run};
use ryo_ir::lir::id::ConstId;
use ryo_ir::lir::inst::Op;
use ryo_rt::abi::SignalKind;
use ryo_rt::signal::MAX_DEPTH;
use ryo_vm::interp::testing::GiveUp;

use crate::harness::{Seen, Way, load};
use crate::interp_cases::{Answer, Case, CaseRun, Reply, Script};
use draw::{Random, World};
use eval::{Expected, Setting, eval};

/// How many plans a run has answers for.
const ANSWERS: usize = 40;

/// The part of [`Seen`] that `eval` says.
fn seen(s: &Seen) -> Expected {
    Expected {
        end: s.end.clone(),
        calls: s.calls.iter().map(|p| p.at.line).collect(),
        logged: s.logged.clone(),
        asked: s.asked.clone(),
        steps: s.steps,
        deepest: s.deepest,
    }
}

/// Draws a program and what it is run with.
fn program(r: &mut Random, tally: &mut Tally) -> Case {
    let mut world = World::new();
    let mut left = 1 + r.below(6);
    let entry = loop {
        let last = left == 0;
        match world.draw(r, last) {
            Ok(id) if last => break id,
            Ok(_) => left -= 1,
            Err(_) => {
                tally.refused += 1;
                continue;
            }
        }
        tally.counts[0] += 1;
    };
    let args = world.params(entry).iter().map(|p| p.ty);
    let args = args.map(|t| r.of(&world.constants_of(t)).expect("a constant"));
    let args: Vec<ConstId> = args.collect();
    let [values, errors] = world.answers();
    let answers = (0..ANSWERS).map(|_| Answer {
        waits: [0, 0, 0, 1, 2][r.below(5)],
        reply: match r.below(12) {
            0 => Reply::Error(r.of(&errors).expect("an error")),
            1 => Reply::Fault(FaultKind::NotUnique),
            _ => Reply::Values(vec![r.of(&values).expect("a value")]),
        },
    });
    let script = Script {
        plans: answers.collect(),
        ..Script::default()
    };
    let run = Run {
        about: "the program",
        args,
        end: End::Done(Vec::new()),
        logged: Vec::new(),
        waits: Vec::new(),
    };
    let image = world.image.finish();
    Case {
        name: "drawn".into(),
        image: image.unwrap_or_else(|e| panic!("{e}")),
        entry,
        runs: vec![CaseRun { run, script }],
    }
}

/// How many functions and runs there were of each kind of [`LEAST`], and the
/// instructions that were run.
#[derive(Clone, Default, Debug)]
struct Tally {
    counts: [usize; LEAST.len()],
    refused: usize,
    ops: BTreeSet<Op>,
}

/// What is counted, and how many there have to be among [`ALL`] programs.
const LEAST: [(&str, usize); 8] = [
    ("functions", 6_000),
    ("runs", 6_000),
    ("runs that end well", 1_000),
    ("runs that fail by themselves", 2_000),
    ("runs that a signal ends", 200),
    ("runs that are too deep", 2_000),
    ("runs that log", 10),
    ("runs that wait", 500),
];

/// Instructions that are drawn, and seldom enough to be missed.
const RARE: [Op; 8] = [
    Op::SetAbsent,
    Op::MapNext,
    Op::CaseIndex,
    Op::AsType,
    Op::ContextGet,
    Op::FailureError,
    Op::FaultMessage,
    Op::JoinFailures,
];

/// Compares some runs of a program with what `eval` says.
fn compare(case: &Case, r: &mut Random, tally: &mut Tally) -> Result<(), String> {
    let run = &case.runs[0];
    let (args, answers) = (&run.run.args, &run.script.plans);
    let plain = Setting {
        at_step: None,
        room: MAX_DEPTH,
    };
    let expect = |setting| eval(&case.image, case.entry, args, answers, setting);
    let Some(whole) = expect(plain) else {
        return Ok(());
    };
    load(case, |l| {
        let mut play = |setting: Setting, budget| -> Result<usize, String> {
            let Some(expected) = expect(setting) else {
                return Ok(0);
            };
            let way = Way {
                budget,
                at_step: setting.at_step.map(|n| (n, SignalKind::Cancel)),
                frames: MAX_DEPTH - setting.room,
                ..Way::PLAIN
            };
            let got = l.play(case.entry, run, &way);
            if seen(&got) != expected {
                return Err(format!(
                    "{setting:?}, {budget:?}\nexpected: {expected:?}\nseen: {got:?}"
                ));
            }
            tally.ops.extend(&got.told.begun);
            let end = match &*got.end {
                "failed Cancel" => 4,
                end if end.starts_with("done") => 2,
                end if end.contains("stack_overflow") => 5,
                _ => 3,
            };
            tally.counts[1] += 1;
            tally.counts[end] += 1;
            tally.counts[6] += usize::from(!got.logged.is_empty());
            tally.counts[7] += usize::from(!got.waits.is_empty());
            Ok(got.waits.len())
        };
        play(plain, None)?;
        let waits = play(plain, Some(1))?;
        for room in 0..whole.deepest.min(3) {
            play(Setting { room, ..plain }, None)?;
        }
        if whole.steps > 0 {
            let at_step = Some(r.below(whole.steps as usize) as u64);
            // A signal that is held back comes with the next wait, and it is
            // the yields of a budget that `eval` does not know.
            play(Setting { at_step, ..plain }, None)?;
        }
        if waits > 0 {
            let n = r.below(waits) as u32;
            for give_up in [GiveUp::Waiting(n), GiveUp::Ended(n)] {
                let way = Way {
                    budget: Some(1),
                    give_up,
                    ..Way::PLAIN
                };
                let got = l.play(case.entry, run, &way);
                if got.end != "given up" || !whole.logged.starts_with(&got.logged) {
                    return Err(format!("{give_up}: {got:?}"));
                }
            }
        }
        Ok(())
    })
}

const FIRST: u64 = 0xd4a7_0000;
/// The programs of a release build.
const ALL: u64 = 2_000;
/// A debug build takes the first half of them, since each takes it ten times
/// as long, and Miri has time for a few.
const PROGRAMS: u64 = if cfg!(miri) {
    2
} else if cfg!(debug_assertions) {
    ALL / 2
} else {
    ALL
};
const THREADS: u64 = if cfg!(miri) { 1 } else { 4 };

fn part(n: u64) -> Result<Tally, String> {
    let mut tally = Tally::default();
    for seed in (FIRST + n..FIRST + PROGRAMS).step_by(THREADS as usize) {
        let mut r = Random(seed);
        let case = program(&mut r, &mut tally);
        let run = AssertUnwindSafe(|| compare(&case, &mut r, &mut tally));
        let what = match catch_unwind(run) {
            Ok(Ok(())) => continue,
            Ok(Err(what)) => what,
            Err(_) => "a panic".into(),
        };
        let mut text = String::new();
        ryo_ir::text::print(&mut text, &case.image).expect("a string takes it");
        return Err(format!("seed {seed:#x}: {what}\n{text}"));
    }
    Ok(tally)
}

#[test]
fn functions_do_what_their_instructions_say() {
    let all: Vec<_> = std::thread::scope(|s| {
        let parts: Vec<_> = (0..THREADS).map(|n| s.spawn(move || part(n))).collect();
        parts
            .into_iter()
            .map(|p| p.join().expect("a thread"))
            .collect()
    });
    let mut sum = Tally::default();
    for t in all {
        let t = t.unwrap_or_else(|e| panic!("{e}"));
        for (n, more) in sum.counts.iter_mut().zip(t.counts) {
            *n += more;
        }
        sum.refused += t.refused;
        sum.ops.extend(t.ops);
    }
    println!("{sum:?}");
    if cfg!(miri) {
        // So few programs need not have anything in particular.
        return;
    }
    for (n, (what, least)) in sum.counts.iter().zip(LEAST) {
        let least = least * PROGRAMS as usize / ALL as usize;
        assert!(*n >= least, "too few {what}: {sum:?}");
    }
    // Most of what is drawn is a function by the rules.
    assert!(sum.refused * 2 < sum.counts[0], "too many refused: {sum:?}");
    for op in RARE {
        assert!(sum.ops.contains(&op), "{op:?} is not drawn");
    }
}
