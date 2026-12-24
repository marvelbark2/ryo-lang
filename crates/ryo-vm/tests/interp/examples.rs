//! The examples of `ryo_ir`: seven of the ten. The others need function
//! values and natives.

use std::sync::LazyLock;

use ryo_ir::lir::examples;

use crate::harness::{Way, load};
use crate::interp_cases::Case;

/// Those that run without function values and natives.
pub fn cases() -> &'static [Case] {
    static CASES: LazyLock<Vec<Case>> = LazyLock::new(made);
    &CASES
}

fn made() -> Vec<Case> {
    let all = examples::all();
    let ours = all
        .iter()
        .filter(|e| !e.needs.closures && e.needs.natives.is_empty() && !e.needs.tasks);
    let ours: Vec<Case> = ours.map(Case::from).collect();
    let names: Vec<_> = ours.iter().map(|c| &c.name[..]).collect();
    let wanted = [
        "digit_sum",
        "find_name",
        "describe",
        "count_words",
        "parse_or_zero",
        "close_in_order",
        "store_or_skip",
    ];
    assert_eq!(names, wanted);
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
