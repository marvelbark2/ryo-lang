//! The functions of `interp_cases`: each run comes out as it says, however
//! the runtime cuts it into turns.

use crate::harness::{Way, load};
use crate::interp_cases::all;

#[test]
fn every_case_gives_what_it_says() {
    let mut wrong = Vec::new();
    for case in all() {
        load(&case, |l| {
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
                    let (end, logged, waits) = l.expected(r);
                    if (&seen.end, &seen.logged, &seen.waits) != (&end, &logged, &waits) {
                        wrong.push(format!(
                            "{}, {}, fresh: {fresh}\n  {end}; {logged:?}; {waits:?}\n  {}; {:?}; {:?}",
                            case.name, r.run.about, seen.end, seen.logged, seen.waits
                        ));
                    }
                }
            }
        });
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
