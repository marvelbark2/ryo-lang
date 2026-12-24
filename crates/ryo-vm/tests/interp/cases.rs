//! The functions of `interp_cases`: each run comes out as it says, however
//! the runtime cuts it into turns.

use ryo_rt::signal::MAX_DEPTH;

use crate::harness::{Way, load};
use crate::interp_cases::all;

#[test]
fn every_case_gives_what_it_says() {
    let mut wrong = Vec::new();
    for case in all() {
        // The least depth that Miri can bear shows the limit as well.
        let frames = match cfg!(miri) && case.name.ends_with("too deep") {
            true => MAX_DEPTH - 20,
            false => 0,
        };
        load(case, |l| {
            for (n, r) in case.runs.iter().enumerate() {
                for fresh in [true, false] {
                    // Miri takes one of the two for each run, by turns.
                    if cfg!(miri) && fresh != (n % 2 == 0) {
                        continue;
                    }
                    let way = Way {
                        fresh,
                        frames,
                        ..Way::PLAIN
                    };
                    let seen = l.play(case.entry, r, &way);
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
