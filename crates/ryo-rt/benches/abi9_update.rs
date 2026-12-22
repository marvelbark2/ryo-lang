//! What an updating call costs: `xs.pop()` on an `[int]` with one holder,
//! until the caller has the updated list and the value.
//!
//! Each line is the best of many batches, in nanoseconds per call:
//!
//! - `update pop`: the call through [`NativeCx::invoke_with`] with its type
//!   argument and the types of its results, and [`take_updated`].
//! - `update nothing`: the same call of a native that gives its receiver
//!   back unchanged with `null`: the convention alone.
//! - `update direct`: the pop without a call.
//!
//! The two results travel in the result words. The other shape, one record
//! that holds both, was measured here against it and took 1.2 times as long:
//! the block it allocates and frees costs more than resolving the type of
//! the value.
//!
//! Run it with `cargo bench -p ryo-rt --bench abi9_update`.

#![warn(clippy::undocumented_unsafe_blocks)]

use std::hint::black_box;
use std::time::{Duration, Instant};

use ryo_rt::abi::{
    Args, CallTypes, Native, NativeCx, NativeEntry, NativeSig, NewObj, Outcome, Owned, Param,
    ResultShape, Results, Status, TypeArg, Value, ValueOf, entry, take_updated,
};
use ryo_rt::desc::{DescBuilder, DescId, Kind, Ret, TyRef, TypeDesc};
use ryo_rt::layout::{Scalar, Slot, Word};
use ryo_rt::rc::make_unique;
use ryo_rt::region::{Region, RegionHost};

/// `fn pop(self: [T]) -> T?`, which updates its receiver.
const POP: NativeSig<'static> = NativeSig::new(
    &[Param::moved(Slot::REF)],
    ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(0))),
);

struct Pop;

impl Native for Pop {
    const SIG: NativeSig<'static> = POP;

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let xs = args.take(0).expect("a list");
        let (xs, v) = pop(cx, xs);
        out.put_updated(xs, v).expect("a list and an int");
        Status::Done
    }
}

struct Nothing;

impl Native for Nothing {
    const SIG: NativeSig<'static> = POP;

    fn run<'r>(_: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        out.put_updated(args.take(0).expect("a list"), Value::Null)
            .expect("a list and null");
        Status::Done
    }
}

fn pop<'r>(cx: &mut NativeCx<'_, 'r>, xs: Owned<'r>) -> (Owned<'r>, Value<'r>) {
    let mut xs = make_unique(cx, xs).expect("a list");
    let v = xs.as_mut().pop(cx).expect("a list").unwrap_or(Value::Null);
    (xs.into_owned(), v)
}

/// The elements of the list, and so the pops of one batch.
const LEN: i64 = 4096;

fn list<'r>(cx: &mut NativeCx<'_, 'r>, ty: &'r TypeDesc) -> Owned<'r> {
    let mut xs = NewObj::list(cx, ty, LEN as usize).expect("a list type");
    for i in 0..LEN {
        xs.push_scalar(Scalar::Int(i)).expect("an int");
    }
    xs.finish().expect("a list")
}

fn main() {
    // Fewer batches in a debug build (`cargo test --benches`), which only
    // checks that the target runs.
    let batches = if cfg!(debug_assertions) { 2 } else { 400 };

    let mut b = DescBuilder::new();
    let ints = b.add(
        "[int]",
        Kind::List {
            elem: TyRef::of(DescId::INT),
        },
    );
    let descs = b.build().expect("a valid table");
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();

    let type_args = [Ret::Value(TyRef::of(DescId::INT))];
    let types = CallTypes::new(&type_args).with_result(ints);
    let resolved = POP.resolve(&type_args, &descs).expect("one type argument");
    let shape = resolved.result();
    let types = resolved.types(types, &descs).expect("the types of a pop");

    let mut best = [Duration::MAX; 3];
    for _ in 0..batches {
        for (entry, best) in [entry::<Pop>(), entry::<Nothing>()]
            .into_iter()
            .zip(&mut best)
        {
            let mut xs = list(&mut cx, &descs[ints]);
            let start = Instant::now();
            for _ in 0..LEN {
                xs = call(&mut cx, entry, xs, shape, types);
            }
            *best = start.elapsed().min(*best);
        }
        let mut xs = list(&mut cx, &descs[ints]);
        let start = Instant::now();
        for _ in 0..LEN {
            let (rest, v) = pop(&mut cx, xs);
            black_box(&v);
            xs = rest;
        }
        best[2] = start.elapsed().min(best[2]);
    }
    for (name, best) in ["pop", "nothing", "direct"].into_iter().zip(best) {
        println!(
            "update {name}: {:.1} ns per call",
            best.as_nanos() as f64 / LEN as f64
        );
    }
}

/// One updating call as a caller makes it.
fn call<'r>(
    cx: &mut NativeCx<'_, 'r>,
    entry: NativeEntry,
    xs: Owned<'r>,
    shape: ResultShape,
    types: CallTypes<'_>,
) -> Owned<'r> {
    let args = [xs.into_word()];
    let mut out = [Word::ZERO; 3];
    // SAFETY: the one argument word is a count of a list, moved to the
    // native; `out` has the three words of a list and an `int?`; `types`
    // are the call's.
    let outcome = unsafe { cx.invoke_with(entry, &args, &mut out, types) };
    assert!(matches!(outcome, Outcome::Done), "{outcome:?}");
    // SAFETY: `out` holds the result words of the call that just ended
    // with `Done`, read this once.
    let updated =
        unsafe { take_updated(cx.descs(), "pop", shape, types, &out) }.expect("a list and an int?");
    black_box(&updated.value);
    updated.receiver
}
