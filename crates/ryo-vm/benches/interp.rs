//! The cost of an iteration, of a call, of an entry, of a wait and of a failure
//! in the interpreter, for the record: this target reports, and asserts nothing
//! about time. It does assert that none of the first three allocates.
//!
//! Each line is the best of several runs, in nanoseconds for one, with the
//! number of allocations:
//!
//! - `iteration`: `while i < n { i += 1 }`, with its `signal_check`;
//! - `call`: what the iteration takes more if `next(i)` stands for `i + 1`:
//!   a frame made and gone, an argument, a result, and the two instructions
//!   that the callee has beside the addition;
//! - `entry`: [`call`](ryo_vm::interp::call) of a function that returns a
//!   constant, from outside;
//! - `wait`: what the iteration takes more if its check yields and the task
//!   goes on at once. The yield is the simplest one that there is;
//! - `failure`: what the iteration takes more if it makes two texts and calls
//!   a function that makes two more and fails, and catches that.
//!
//! The figures are of one machine and one day. The comparison with the
//! interpreter of 0.1 is that of T-CF-02.
//!
//! Run it with `cargo bench -p ryo-vm --bench interp`.

#[allow(dead_code, reason = "the test of memory uses the rest")]
#[path = "../tests/interp_cost/mod.rs"]
mod interp_cost;

use std::hint::black_box;
use std::time::Instant;

use ryo_rt::abi::testing::TestHost;
use ryo_rt::region::Region;
use ryo_vm::interp::testing::with_program;

use interp_cost::{Alone, CALLS, CATCHES, COUNT, Counting, EMPTY, WAITS, image, run, taken};

#[global_allocator]
static ALLOCATOR: Counting = Counting;

/// The iterations of a run. A debug build (`cargo test --benches`) only
/// checks that the target works.
const N: u64 = if cfg!(debug_assertions) {
    2_000
} else {
    2_000_000
};
const RUNS: usize = 7;

/// The best time of `n` runs of what `f` does so often, in nanoseconds for
/// one, and how often one allocates.
fn best(n: u64, mut f: impl FnMut()) -> (f64, f64) {
    f();
    let before = taken();
    let times = (0..RUNS).map(|_| {
        let start = Instant::now();
        f();
        start.elapsed().as_nanos() as f64 / n as f64
    });
    let time = times.fold(f64::INFINITY, f64::min);
    let allocations = (taken() - before) as f64 / (RUNS as u64 * n) as f64;
    (time, allocations)
}

fn main() {
    with_program(&image(), &[], |program, _| {
        let region = Region::new();
        let mut host = TestHost::over(&region, program.descs());
        let mut count = |func, budget| {
            let runtime = Alone::new(budget);
            let n = black_box(N as i64);
            best(N, || {
                let result = run(&mut host, program, &runtime, func, Some(n), || true);
                assert_eq!(result, Some(N as i64));
            })
        };
        let iteration = count(COUNT, 10_000);
        let called = count(CALLS, 10_000);
        let waited = count(WAITS, 1);
        let caught = count(CATCHES, 10_000);
        let runtime = Alone::new(10_000);
        let entry = best(N, || {
            for _ in 0..N {
                let result = run(&mut host, program, &runtime, EMPTY, None, || true);
                assert_eq!(black_box(result), Some(0));
            }
        });
        let call = (called.0 - iteration.0, called.1);
        let wait = (waited.0 - iteration.0, waited.1);
        let failure = (caught.0 - iteration.0, caught.1);
        for (what, (time, allocations)) in [
            ("iteration", iteration),
            ("call", call),
            ("entry", entry),
            ("wait", wait),
            ("failure", failure),
        ] {
            println!("interp {what}: {time:.1} ns, {allocations:.2} allocations");
        }
        for (what, allocations) in [
            ("an iteration", iteration.1),
            ("a call", call.1),
            ("an entry", entry.1),
        ] {
            assert_eq!(allocations, 0.0, "{what} allocates");
        }
    });
}
