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
//! These run on a task, and are medians:
//!
//! - `native`: what the iteration takes more if it calls a native that adds two
//!   `int`s, in place of an instruction that copies one: the bound is 12 ns;
//! - `caught`: what the iteration takes more if its call, which can fail and does
//!   not, stands in a `catch`. Both programs are lowered from their sources. The
//!   code of the call is the same (`tests/lower/no_cost.rs` of `ryo-ir` compares
//!   them), so it is what brings the value to where all ways join;
//! - `call_value`: what a call of a function value takes more than one of its
//!   function;
//! - `call_fn` and `callee`: one of the many calls of a function value that a
//!   native makes, looked at each time or once ([`Callee`]);
//! - `turn`: the bytes that a turn has while it sleeps, in 1, 10 and 100 small
//!   frames.
//!
//! The name of one of the first four with a number behind it runs that one so
//! often and nothing else, for a count of its instructions from outside; so do
//! `copy` and `call`, which two of them are compared with.
//!
//! The figures are of one machine and one day. The comparison with the
//! interpreter of 0.1 is that of T-CF-02.
//!
//! Run it with `cargo bench -p ryo-vm --bench interp`.

#[path = "../tests/interp_cases/mod.rs"]
mod interp_cases;
#[allow(dead_code, reason = "the test of memory uses the rest")]
#[path = "../tests/interp_cost/mod.rs"]
mod interp_cost;
#[path = "../tests/on_task/mod.rs"]
mod on_task;
#[path = "../../ryo-ir/tests/lower/programs/mod.rs"]
mod programs;

use std::future::{Future, poll_fn};
use std::hint::black_box;
use std::task::Poll;
use std::time::Instant;

use ryo_ir::image::{ConstValue, Constant};
use ryo_ir::lir::abi::{NativeDecl, NativeParam, ResultShape as Gives, SlotType, ValueOf as Takes};
use ryo_ir::lir::id::{FuncId, TypeId};
use ryo_ir::lir::ty::TyRef;
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{
    CallArg, Called, Callee, NativeFn, Param, ResultShape, Status, Value, WriteError,
};
use ryo_rt::layout::{Scalar, ScalarKind, Slot};
use ryo_rt::region::Region;
use ryo_vm::interp::testing::with_program;
use ryo_vm::native::Record;

use interp_cost::{Alone, CALLS, CATCHES, COUNT, Counting, EMPTY, WAITS, held, image, run, taken};
use on_task::{RECORDS, Setup, World, begin, kit, native, of_turns};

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

const INT: Slot = Slot::scalar(ScalarKind::Int);

/// Adds what `n` calls give.
fn sum<'r>(n: i64, mut call: impl FnMut() -> Result<Called<'r>, WriteError>) -> i64 {
    let mut sum = 0;
    for _ in 0..n {
        match call() {
            Ok(Called::Done(Value::Scalar(Scalar::Int(v)))) => sum += v,
            other => panic!("{other:?}"),
        }
    }
    sum
}

native! {
    /// Calls its function value so often, each time by [`NativeCx::call_fn`].
    ByCallFn(&[Param::new(Slot::REF), Param::new(INT)]) -> ResultShape::Value(INT),
    |cx, args, out| {
        let f = args.own(0).unwrap();
        let sum = sum(args.int(1), || cx.call_fn(CallArg::owned(&f), &[]));
        out.put_int(sum).unwrap();
        Status::Done
    }
}

native! {
    /// The same by one [`Callee`].
    ByCallee(&[Param::new(Slot::REF), Param::new(INT)]) -> ResultShape::Value(INT),
    |cx, args, out| {
        let f = Callee::new(cx, args.own(0).unwrap()).unwrap();
        let sum = sum(args.int(1), || f.call(cx, &[]));
        out.put_int(sum).unwrap();
        Status::Done
    }
}

static CALLERS: [Record; 2] = [
    Record::new(NativeFn::new::<ByCallFn>("b_call_fn"), false),
    Record::new(NativeFn::new::<ByCallee>("b_callee"), false),
];

/// A program that does `what` so often, on a task.
fn world(what: &str, n: i64) -> World {
    let mut k = kit("bench");
    let gives_int = k.ty_ref("$gives_int").ty;
    for name in ["call_fn", "callee"] {
        let params = [gives_int, TypeId::INT].map(|t| NativeParam::ordinary(Takes::fixed(t)));
        let decl = NativeDecl {
            symbol: format!("b_{name}").into(),
            params: params.into(),
            result: Gives::Value(SlotType::Fixed(TyRef::of(TypeId::INT))),
            waits: false,
        };
        k.native(name, decl);
    }
    k.constant("times", TypeId::INT, ConstValue::Int(n));
    k.code(
        "fn $one lambda @3:0 direct ($gives_int.env borrow) -> ($int)
           r0: ref $gives_int.env
           r1: $int
         b0:
           r1 = const $1
           return (r1)",
    );
    k.value_of("one", "$gives_int.env");
    // The loop is in the native.
    let inside = ["call_fn", "callee"].contains(&what);
    let body = match what {
        "copy" => "r5 = copy r3",
        "native" => "r5 = call_native $add, <-> $int>, (r3, r3) @2:1",
        "call" => "r5 = call $one, (r1) @2:1",
        "call_value" => "r5 = call_value r2, () @2:1",
        "call_fn" => "r5 = call_native_wait $call_fn, <-> $int>, (r2, r4) @2:1",
        "callee" => "r5 = call_native_wait $callee, <-> $int>, (r2, r4) @2:1",
        _ => panic!("`{what}` is not measured here"),
    };
    let limit = if inside { 1 } else { n };
    k.constant("limit", TypeId::INT, ConstValue::Int(limit));
    begin(
        &mut k,
        "$int",
        "r1: ref $gives_int.env
         r2: ref $gives_int
         r3: $int
         r4: $int
         r5: $int
         r6: $int
         r7: $int
         r8: $bool",
        &format!(
            "b0:
               r1 = const $one_value
               r2 = const $one_value
               r3 = const $1
               r4 = const $times
               r5 = const $0
               r6 = const $0
               r7 = const $limit
               jump b1
             b1:
               r8 = lt r6, r7
               branch r8, b2, b3
             b2:
               signal_check deliver @2:3
               {body}
               r6 = int_add r6, r3 @2:2
               jump b1
             b3:
               return (r6)"
        ),
    );
    World::with_records(k, &[&RECORDS, &of_turns(), &CALLERS])
}

/// Loops whose call can fail and does not, one of them in a `catch`.
const LOWERED: &str = "error Gone -> 410

fn next(n: int) -> int { if n < 0 { throw Gone() } n + 1 }

fn bare(times: int) -> int {
  var i = 0
  while i < times { i = next(i) }
  i
}

fn caught(times: int) -> int {
  var i = 0
  while i < times { i = next(i) catch _ => 0 }
  i
}
";

/// One of [`LOWERED`], on a task.
fn lowered(what: &str, n: i64) -> World {
    let program = programs::program("caught", LOWERED);
    let (mut image, missing) = programs::lower(&program).expect("an image");
    assert_eq!(missing, []);
    let times = Constant::new(TyRef::of(TypeId::INT), ConstValue::Int(n));
    let times = image.add_constant(times);
    let image = image.finish().expect("an image");
    let place = image.functions().iter().position(|f| f.name() == what);
    let func = FuncId(place.expect("one of the program") as u32);
    World::with_natives(image, func, &[times], &[&RECORDS])
}

/// The median time of some runs, in nanoseconds for one of `n`.
fn median(what: &str, n: u64) -> f64 {
    let world = match what {
        "bare" | "caught" => lowered(what, n as i64),
        _ => world(what, n as i64),
    };
    let run = || {
        let sim = world.sim();
        let turn = world.turn(&sim, &Setup::default());
        let start = Instant::now();
        let end = sim.block_on(turn);
        let time = start.elapsed();
        assert!(matches!(end, ryo_rt::task::TurnEnd::Value(_)), "{end:?}");
        time.as_nanos() as f64 / n as f64
    };
    run();
    let mut times = [(); 5].map(|()| run());
    times.sort_by(f64::total_cmp);
    times[2]
}

/// The bytes that a turn has while it sleeps in so many frames.
fn asleep(frames: u32) -> isize {
    let mut k = kit("asleep");
    let mut of = "call_native_wait $sleep, <>, (r0) @2:1".to_string();
    for n in 1..frames {
        k.code(&format!(
            "fn $f{n} function @3:0 suspending ($duration borrow) -> ()
               r0: $duration
             b0:
               {of}
               return ()"
        ));
        of = format!("call_wait $f{n}, (r0) @2:1");
    }
    begin(
        &mut k,
        "",
        "r1: $duration",
        &format!(
            "b0:\n r1 = const $ms10\n {}\n return ()",
            of.replace("r0", "r1")
        ),
    );
    let world = World::new(k);
    let bytes = || {
        let sim = world.sim();
        let before = held();
        let turn = world.turn(&sim, &Setup::default());
        let mut turn = std::pin::pin!(turn);
        let mut bytes = 0;
        sim.block_on(poll_fn(|cx| {
            assert!(turn.as_mut().poll(cx).is_pending());
            bytes = held() - before;
            Poll::Ready(())
        }));
        bytes
    };
    // The first time, functions are translated.
    bytes();
    bytes()
}

fn on_a_task() {
    let n = N;
    let [copy, native, call, value, call_fn, callee] =
        ["copy", "native", "call", "call_value", "call_fn", "callee"].map(|w| median(w, n));
    println!(
        "task native: {:.1} ns more than {copy:.1} ns",
        native - copy
    );
    let [bare, caught] = ["bare", "caught"].map(|w| median(w, n));
    println!(
        "task caught: {:.1} ns more than {bare:.1} ns",
        caught - bare
    );
    println!(
        "task call_value: {:.1} ns more than {call:.1} ns",
        value - call
    );
    println!("task call_fn: {call_fn:.1} ns, callee: {callee:.1} ns");
    let bytes = [1, 10, 100].map(asleep);
    println!("turn asleep: {bytes:?} bytes in 1, 10 and 100 frames");
}

fn main() {
    let mut args = std::env::args().skip(1);
    if let (Some(what), Some(Ok(n))) = (args.next(), args.next().map(|n| n.parse::<i64>())) {
        let end = world(&what, n).undisturbed().end;
        println!("{what}: {end}");
        return;
    }
    on_a_task();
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
