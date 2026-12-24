//! One program that several threads use, as the workers of a server do.

use std::fmt::Write;
use std::sync::Barrier;

use ryo_rt::abi::Value;
use ryo_rt::abi::testing::TestHost;
use ryo_rt::layout::Scalar;
use ryo_rt::region::Region;
use ryo_vm::interp::Unwatched;
use ryo_vm::interp::testing::{Ended, GiveUp, ScriptedRuntime, run_chain};

use crate::harness::{PLENTY, load};
use crate::interp_cases::Kit;

/// How often a program is loaded, by how many threads it is used at the same
/// time, and how many functions each of them calls. The numbers do not
/// matter to what is checked, only to how often two threads meet.
const ROUNDS: usize = if cfg!(miri) { 1 } else { 50 };
const THREADS: usize = if cfg!(miri) { 2 } else { 4 };
const FUNCTIONS: i64 = if cfg!(miri) { 3 } else { 40 };

/// All of them call each function for the first time at about the same
/// moment, so they want its translation at once. Each has its own region and
/// its own task, and comes to the same result.
#[test]
fn threads_that_call_a_function_first_share_its_translation() {
    let mut kit = Kit::new("shared");
    let mut code = String::new();
    let (mut regs, mut calls) = (String::new(), String::new());
    for i in 0..FUNCTIONS {
        write!(
            code,
            "fn $add{i} function @2:{i} direct ($int borrow) -> ($int)
              r0: $int
              r1: $int
              r2: $int
            b0:
              r1 = const ${i}
              r2 = int_add r0, r1 @3:{i}
              return (r2)
            "
        )
        .expect("a `String` takes everything");
        regs += &format!("r{}: $int\n", i + 1);
        calls += &format!("r{} = call $add{i}, (r{i}) @1:{}\n", i + 1, i + 1);
    }
    code += &format!(
        "fn $it function @1:0 direct ($int borrow) -> ($int)
          r0: $int
          {regs}
        b0:
          {calls}
          return (r{FUNCTIONS})"
    );
    kit.code(&code);
    let sum = FUNCTIONS * (FUNCTIONS - 1) / 2;
    kit.run("the sum of all numbers", &format!("$0 => ${sum}"));
    let case = kit.finish();
    for _ in 0..ROUNDS {
        load(&case, |l| {
            let start = Barrier::new(THREADS);
            std::thread::scope(|threads| {
                for _ in 0..THREADS {
                    threads.spawn(|| {
                        let region = Region::new();
                        let mut host = TestHost::over(&region, l.program.descs());
                        let runtime = ScriptedRuntime::new(PLENTY);
                        let args = vec![Value::Scalar(Scalar::Int(0))];
                        start.wait();
                        let ended = run_chain(
                            &mut host,
                            l.program,
                            &runtime,
                            Unwatched,
                            case.entry,
                            args,
                            GiveUp::Never,
                        );
                        let Ended::Done(Value::Scalar(Scalar::Int(n))) = ended else {
                            panic!("{ended:?}");
                        };
                        assert_eq!((n, runtime.depth()), (sum, 0));
                    });
                }
            });
        });
    }
}
