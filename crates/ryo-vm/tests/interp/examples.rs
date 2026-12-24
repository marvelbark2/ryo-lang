//! The examples of `ryo_ir`, all ten. One of them starts branches, which the
//! scripted runtime does not do. That one, and those that call function values
//! or natives, run on a task.

use std::sync::LazyLock;

use ryo_ir::image::ConstValue;
use ryo_ir::lir::examples::{self, End, Example, Fails, Run};
use ryo_ir::lir::func::Pos;
use ryo_rt::task::testing::{Point, every_order};
use ryo_vm::native::Natives;

use crate::harness::{Way, load, signal};
use crate::interp_cases::Case;
use crate::natives;
use crate::on_task::{Out, Setup, World, waits};

/// Those that run without branches.
pub fn cases() -> &'static [Case] {
    static CASES: LazyLock<Vec<Case>> = LazyLock::new(made);
    &CASES
}

/// The example with a `parallel`.
const BRANCHES: &str = "load_both";

fn made() -> Vec<Case> {
    let all = examples::all();
    let ours = all.iter().filter(|e| e.name != BRANCHES);
    let ours: Vec<Case> = ours.map(Case::from).collect();
    let names: Vec<_> = ours.iter().map(|c| &c.name[..]).collect();
    let wanted = [
        "digit_sum",
        "find_name",
        "describe",
        "count_words",
        "make_and_call",
        "parse_or_zero",
        "close_in_order",
        "store_or_skip",
        "drain_slowly",
    ];
    assert_eq!(names, wanted);
    assert_eq!(all.len(), wanted.len() + 1);
    ours
}

#[test]
fn the_examples_give_what_they_say() {
    for case in cases() {
        load(case, |l| {
            for r in &case.runs {
                for fresh in [true, false] {
                    let seen = l.play(
                        case.entry,
                        r,
                        &Way {
                            fresh,
                            ..Way::PLAIN
                        },
                    );
                    let what = format!("{}, {}, fresh: {fresh}", case.name, r.run.about);
                    let (end, logged, waits) = l.expected(r);
                    assert_eq!(seen.end, end, "{what}");
                    assert_eq!(seen.logged, logged, "{what}");
                    assert_eq!(seen.waits, waits, "{what}");
                }
            }
        });
    }
}

/// The world of one run of an example.
fn world(e: &Example, r: &Run) -> World {
    World::with_natives(e.image.clone(), e.entry, &r.args, &[&natives::RECORDS])
}

/// Holds the end of a turn against that of the run. A failure that began at a
/// place has it in the first trace of all.
fn ends_as_it_says(e: &Example, r: &Run, out: &Out) {
    let what = format!("{}, {}", e.name, r.about);
    let constant = |id: &ryo_ir::lir::id::ConstId| &e.image.constants()[id.index()];
    let (end, at): (String, Option<Pos>) = match &r.end {
        End::Done(values) => {
            let shown = values.iter().map(|id| match &constant(id).value {
                ConstValue::Int(n) => n.to_string(),
                ConstValue::Str(s) => s.to_string(),
                other => panic!("{what}: {other:?} is not shown"),
            });
            let shown = shown.collect::<Vec<_>>().join(", ");
            (shown, None)
        }
        End::Failed(Fails::Error { error, at }) => {
            let entry = e.image.types().get(constant(error).ty.ty).expect("a type");
            (format!("error {}", entry.name), Some(*at))
        }
        End::Failed(Fails::Fault { kind, at }) => (format!("fault {}", kind.name()), Some(*at)),
        End::Failed(Fails::Signal(kind)) => (format!("signal {kind:?}"), None),
    };
    assert_eq!(out.end, end, "{what}");
    if let Some(at) = at {
        let first = out.traces.first().expect("a trace");
        let first = first.split_once(" at ").expect("a place").1;
        let first = first.split(", ").next().expect("a place");
        let place = format!(":{}:{}", at.at.line, at.at.column);
        assert!(first.ends_with(&place), "{what}: {first}, not {place}");
    }
}

/// Function values, on a task.
#[test]
fn make_and_call_on_a_task() {
    let e = example("make_and_call");
    for r in &e.runs {
        let w = world(&e, r);
        let out = w.undisturbed();
        ends_as_it_says(&e, r, &out);
        assert_eq!((w.waits(), w.left.get().0), (waits(0, 0), 0));
    }
}

/// Two branches, whichever goes first.
#[test]
fn load_both_on_a_task() {
    let e = example(BRANCHES);
    assert!(e.needs.tasks && !e.runs.is_empty());
    let mut failed = 0;
    for r in &e.runs {
        let w = world(&e, r);
        every_order(100, |orders| {
            let sim = w.sim_with(orders, |b| b);
            let out = w.run(&sim, &Setup::default());
            ends_as_it_says(&e, r, &out);
            let waits = w.waits();
            assert_eq!((waits.futures, waits.groups, waits.yields), (1, 1, 0));
            // An error is itself what is alive.
            let live = u64::from(matches!(r.end, End::Failed(_)));
            assert_eq!(w.left.get(), (0, live), "{}", r.about);
            failed += live;
        });
    }
    assert!(failed > 0, "a branch fails in one of the runs");
}

/// The real `sleep`, and the signals that the runs ask for.
#[test]
fn drain_slowly_on_a_task() {
    let e = example("drain_slowly");
    for r in &e.runs {
        let w = world(&e, r);
        let sim = w.sim();
        for (i, wait) in r.waits.iter().enumerate() {
            if let Some(kind) = wait.signal {
                sim.raise("1", Point::InWait(i as u32 + 1), signal(kind));
            }
        }
        let out = w.run(&sim, &Setup::default());
        ends_as_it_says(&e, r, &out);
        assert!(sim.reached_all_points(), "{}", r.about);
        assert_eq!(w.waits(), waits(r.waits.len() as u32, 0), "{}", r.about);
        assert_eq!(w.left.get(), (0, 0), "{}", r.about);
    }
}

fn example(name: &str) -> Example {
    let found = examples::all().into_iter().find(|e| e.name == name);
    found.unwrap_or_else(|| panic!("no example is called `{name}`"))
}

/// What the image of an example says of its natives fits the ones that stand
/// for them here.
#[test]
fn the_examples_are_linked() {
    let calls = |e: &&Example| !e.needs.natives.is_empty();
    let mut n = 0;
    for e in examples::all().iter().filter(calls) {
        let linked = Natives::link(&e.image, &[&natives::RECORDS]);
        n += linked.unwrap_or_else(|errors| panic!("{errors:?}")).len();
    }
    assert_eq!(n, 2);
}
