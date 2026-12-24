//! Whether the cases have every instruction, and each fault of its row.

use ryo_ir::lir::inst::{INSTRUCTIONS, Op};

use crate::harness::{Told, Way, load};
use crate::{examples, interp_cases};

/// The instructions that no case has yet, for the task that adds one without a
/// case to it.
const LATER: [Op; 0] = [];

/// The faults that no case has, each with its reason.
const UNREACHED: [(Op, &str, &str); 8] = [
    (
        Op::TimeDiff,
        "overflow",
        "two times in range are never as far apart as the largest duration",
    ),
    (Op::Concat, "overflow", "a text near the limit of §1.4"),
    (Op::TextBuild, "overflow", "a text near the limit of §1.4"),
    (
        Op::TextBuild,
        "internal",
        "an opaque type without a text form, which `odd` has: no image says that",
    ),
    (Op::Store, "overflow", "a map near the limit of §1.4"),
    (Op::ListAppend, "overflow", "a list near the limit of §1.4"),
    (
        Op::CallNative,
        "stack_overflow",
        "a function value that the native calls has it, which takes a task: `backend::depth`",
    ),
    (Op::CallNativeWait, "stack_overflow", "as `call_native`"),
];

#[test]
#[cfg_attr(miri, ignore = "it counts what `cases` runs, and runs it again")]
fn the_cases_have_every_instruction_and_fault() {
    let mut told = Told::default();
    for case in interp_cases::all().iter().chain(examples::cases()) {
        load(case, |l| {
            for r in &case.runs {
                let seen = l.play(case.entry, r, &Way::PLAIN).told;
                told.begun.extend(seen.begun);
                told.faults.extend(seen.faults);
            }
        });
    }
    let without = Op::ALL.iter().copied();
    let without: Vec<_> = without.filter(|op| !told.begun.contains(op)).collect();
    assert_eq!(without, LATER, "the instructions that no case has");

    let rows = INSTRUCTIONS.iter().filter(|i| !LATER.contains(&i.op));
    let faults = rows.flat_map(|i| i.faults.iter().map(|f| (i.op, f.name())));
    let without: Vec<_> = faults.filter(|f| !told.faults.contains(f)).collect();
    let known: Vec<_> = UNREACHED
        .iter()
        .map(|(op, fault, _)| (*op, *fault))
        .collect();
    assert_eq!(without, known, "the faults that no case has");
}
