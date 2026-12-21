//! The cost of one native call through the calling convention of T-RT-01
//! (`fn add(a: int, b: int) -> int`), for the record: T-VM-03's Bench line
//! (a native call in at most 12 ns) is that task's to meet, with its own
//! binding glue. This target reports, and asserts nothing about time.
//!
//! Each line is the best of several runs, in nanoseconds per call:
//!
//! - `bare`: an entry that reads and writes the words itself, called
//!   through [`NativeCx::invoke`]: the floor of the convention.
//! - `run_native, words`: an entry wrapped in [`run_native`] whose body
//!   reads the argument words.
//! - `run_native, typed`: the same with the typed accessors
//!   ([`Args::int`]) and [`Results::put_int`], the way natives are written.
//! - `call_fn`: a native calling a function value of type `(int) -> int`
//!   through the checked path, on the test host.
//!
//! Run it with `cargo bench -p ryo-rt --bench convention`.

use std::hint::black_box;
use std::time::Instant;

use ryo_rt::abi::testing::{TestArena, TestReply};
use ryo_rt::abi::{
    Args, CallArg, Called, NativeCx, NativeSig, NewObj, Outcome, Param, RawStatus, ResultShape,
    Results, Status, Value, run_native,
};
use ryo_rt::desc::{DescBuilder, DescId, Kind, Ret, TyRef};
use ryo_rt::layout::{Scalar, ScalarKind, Slot, Word};

static ADD: NativeSig<'static> = NativeSig::new(
    &[
        Param::new(Slot::scalar(ScalarKind::Int)),
        Param::new(Slot::scalar(ScalarKind::Int)),
    ],
    ResultShape::Value(Slot::scalar(ScalarKind::Int)),
);

/// No checks at all: the words, read and written directly.
unsafe extern "C" fn bare(
    _cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    _nargs: usize,
    out: *mut Word,
    _nout: usize,
) -> RawStatus {
    // SAFETY: the bench passes two argument words and one result word.
    unsafe {
        let (a, b) = ((*args).as_i64(), (*args.add(1)).as_i64());
        *out = Word::from_i64(a.wrapping_add(b));
    }
    Status::Done.raw()
}

unsafe extern "C" fn words(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: the caller follows the native calling convention.
    unsafe {
        run_native(
            cx,
            args,
            nargs,
            out,
            nout,
            &ADD,
            |_, a: &Args<'_, '_>, r| {
                let v = a.words(0)[0].as_i64().wrapping_add(a.words(1)[0].as_i64());
                r.put_scalar(Scalar::Int(v)).expect("an int result");
                Status::Done
            },
        )
    }
}

unsafe extern "C" fn typed(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: the caller follows the native calling convention.
    unsafe {
        run_native(
            cx,
            args,
            nargs,
            out,
            nout,
            &ADD,
            |_, a: &Args<'_, '_>, r: &mut Results<'_, '_>| {
                r.put_int(a.int(0).wrapping_add(a.int(1)))
                    .expect("an int result");
                Status::Done
            },
        )
    }
}

/// The best time per iteration of `f`, over `runs` runs of `n`.
fn best(runs: usize, n: u64, mut f: impl FnMut(u64)) -> f64 {
    (0..runs)
        .map(|_| {
            let start = Instant::now();
            for i in 0..n {
                f(i);
            }
            start.elapsed().as_nanos() as f64 / n as f64
        })
        .fold(f64::INFINITY, f64::min)
}

fn main() {
    // Fewer calls in a debug build (`cargo test --benches`), which only
    // checks that the target runs.
    const N: u64 = if cfg!(debug_assertions) {
        20_000
    } else {
        2_000_000
    };
    const RUNS: usize = 7;
    let mut b = DescBuilder::new();
    let inc = b.add(
        "(int) -> int",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT)].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let env = b.add(
        "env of inc",
        Kind::Closure {
            function: inc,
            captures: Box::new([]),
        },
    );
    let t = b.build().expect("the bench's table builds");
    let arena = TestArena::new();
    let mut host = arena.host(&t).with_call(Box::new(|_, args| {
        TestReply::Done(Value::Scalar(Scalar::Int(args[0].as_i64().wrapping_add(1))))
    }));
    let mut cx = NativeCx::new(&mut host);

    for (name, entry) in [
        ("bare", bare as ryo_rt::abi::NativeEntry),
        ("run_native, words", words),
        ("run_native, typed", typed),
    ] {
        let mut out = [Word::ZERO];
        let ns = best(RUNS, N, |i| {
            let args = [Word::from_i64(black_box(i as i64)), Word::from_i64(1)];
            // SAFETY: two `int` words for an entry of `ADD`, one result word.
            let o = unsafe { cx.invoke(entry, &args, &mut out, None) };
            assert!(matches!(o, Outcome::Done));
            black_box(out[0]);
        });
        assert_eq!(out[0].as_i64(), (N - 1) as i64 + 1, "{name}: the result");
        println!("convention {name}: {ns:.1} ns per call");
    }

    let f = NewObj::closure(&mut cx, &t[env], 0)
        .expect("a closure body")
        .finish()
        .expect("no captures");
    let ns = best(RUNS, N, |i| {
        let r = cx.call_fn(
            CallArg::owned(&f),
            &[CallArg::scalar(Scalar::Int(black_box(i as i64)))],
        );
        assert!(matches!(r, Ok(Called::Done(Value::Scalar(_)))));
    });
    println!("convention call_fn: {ns:.1} ns per call");
}
