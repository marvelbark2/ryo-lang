//! What running code takes from the allocator, counted for the thread of
//! each test: nothing for an iteration, a call and an entry, and while a
//! chain waits no more than its frames need.

mod interp_cost;

use std::rc::Rc;

use ryo_ir::lir::id::FuncId;
use ryo_rt::abi::testing::TestHost;
use ryo_rt::region::Region;
use ryo_vm::frame::{FIRST_WORDS, MAX_DEPTH};
use ryo_vm::interp::Program;
use ryo_vm::interp::testing::with_program;

use interp_cost::{
    Alone, CALLS, COUNT, Counting, DEEP_THEN_WAIT, EMPTY, WAITS, held, image, run, taken,
};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The iterations of a long run.
const LONG: i64 = if cfg!(miri) { 200 } else { 10_000 };

fn with(then: impl for<'r> FnOnce(&mut TestHost<'r>, &'r Program<'_>)) {
    with_program(&image(), &[], |program, _| {
        let region = Region::new();
        let mut host = TestHost::over(&region, program.descs());
        then(&mut host, program);
    });
}

/// How often a run to `n` allocates.
fn cost<'r>(
    host: &mut TestHost<'r>,
    program: &'r Program<'_>,
    runtime: &Rc<Alone>,
    func: FuncId,
    n: Option<i64>,
) -> u64 {
    let before = taken();
    let result = run(host, program, runtime, func, n, || true);
    let took = taken() - before;
    assert_eq!(result, Some(n.unwrap_or(0)));
    took
}

#[test]
fn an_entry_an_iteration_and_a_call_take_nothing() {
    with(|host, program| {
        let runtime = Alone::new(LONG as u32 + 1);
        for (func, n) in [(EMPTY, None), (COUNT, Some(LONG)), (CALLS, Some(LONG))] {
            // The first run translates the functions and makes a segment.
            assert!(cost(host, program, &runtime, func, n) > 0);
            assert_eq!(cost(host, program, &runtime, func, n), 0, "{func}");
        }
    });
}

/// The slow path of a check in a direct function takes nothing either.
#[test]
fn a_spent_budget_takes_nothing() {
    with(|host, program| {
        let runtime = Alone::new(1);
        cost(host, program, &runtime, CALLS, Some(1));
        assert_eq!(cost(host, program, &runtime, CALLS, Some(LONG)), 0);
    });
}

/// A wait takes the futures of the runtime and of the chain and what the
/// latter yields. Once a chain waits it moves out of the stack, once.
#[test]
fn every_wait_takes_the_same() {
    with(|host, program| {
        let runtime = Alone::new(1);
        cost(host, program, &runtime, WAITS, Some(1));
        for n in [1, 2, LONG / 10] {
            assert_eq!(
                cost(host, program, &runtime, WAITS, Some(n)),
                1 + 3 * n as u64
            );
        }
    });
}

/// Runs [`DEEP_THEN_WAIT`] once, for what only a first run takes.
fn warm<'r>(host: &mut TestHost<'r>, program: &'r Program<'_>) {
    cost(host, program, &Alone::new(1), DEEP_THEN_WAIT, Some(1));
}

/// What the chain of [`DEEP_THEN_WAIT`] holds in its two waits, beside its
/// first segment, which the thread keeps.
fn in_waits<'r>(host: &mut TestHost<'r>, program: &'r Program<'_>, deep: i64) -> [isize; 2] {
    let runtime = Alone::new(1);
    let (mut seen, mut n) = ([0; 2], 0);
    let before = held();
    let result = run(host, program, &runtime, DEEP_THEN_WAIT, Some(deep), || {
        seen[n] = held() - before;
        n += 1;
        true
    });
    assert_eq!(result, Some(deep));
    assert_eq!(held(), before, "something is left");
    seen
}

#[test]
fn a_chain_that_waits_holds_what_its_frames_need() {
    with(|host, program| {
        warm(host, program);
        let [few, _] = in_waits(host, program, 1);
        assert!(few < 512, "{few} bytes beside the first segment");
        let most = MAX_DEPTH as i64 - 2;
        let [all, after] = in_waits(host, program, most);
        // A frame of `deep` has two words of its own, a result, a parameter
        // and three registers.
        let need = 7 * 8 * most as isize;
        let first = 8 * FIRST_WORDS as isize;
        assert!(all > need - first, "{all} bytes for {need}");
        // The last segment is at most twice what it has to be.
        assert!(all < 2 * need + few + first, "{all} bytes for {need}");
        // When those frames have gone, so has their memory.
        assert!(after < few + 512, "{after} bytes, with few frames {few}");
    });
}

#[test]
fn a_chain_that_is_given_up_leaves_nothing() {
    with(|host, program| {
        warm(host, program);
        let runtime = Alone::new(1);
        for deep in [1, MAX_DEPTH as i64 - 2] {
            let before = held();
            let result = run(host, program, &runtime, DEEP_THEN_WAIT, Some(deep), || {
                false
            });
            assert_eq!(result, None);
            assert_eq!(held(), before, "something is left");
            assert_eq!(runtime.depth(), 0);
        }
    });
}
