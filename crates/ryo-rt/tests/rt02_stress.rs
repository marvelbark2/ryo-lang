//! The Done-when lines of T-RT-02: ten million mixed values made and dropped
//! with no leak, and a million pushes onto a list in a loop allocating a
//! number of times logarithmic in its length. Under Miri the counts are cut
//! down so that it runs in reasonable time; the code paths are the same.

#![forbid(unsafe_code)]

mod rt02_support;

use rt02_support::*;
use ryo_rt::abi::{
    Args, CallArg, Called, Failure, Moved, Native, NativeCx, NativeSig, Owned, Param, ResultShape,
    Results, Status, Value,
};
use ryo_rt::layout::{Scalar, ScalarKind, Slot};
use ryo_rt::rc::{make_unique, make_unique_reserving};
use ryo_rt::region::{Region, RegionHost};

/// How many values the first test makes.
const VALUES: u64 = if cfg!(miri) { 2_000 } else { 10_000_000 };
/// How many elements the second pushes.
const PUSHES: usize = if cfg!(miri) { 1_000 } else { 1_000_000 };

/// Values of five shapes in turn: a string, a record holding a string, a
/// list of scalars, a record sharing one string twice, and a list of two
/// strings. Each lives in a window of 64 slots for a while (so blocks are
/// freed in an order other than the one they were made in), then is
/// dropped. At the end nothing is left, and the region never grew past a
/// few chunks, because freed blocks were reused.
#[test]
fn ten_million_mixed_values_are_made_and_dropped_without_a_leak() {
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();
    let texts: Vec<String> = (0..40).map(|n| "v".repeat(n)).collect();
    let scalars: Vec<i64> = (0..8).collect();
    let mut window: Vec<Option<Owned<'_>>> = (0..64).map(|_| None).collect();
    for i in 0..VALUES {
        let n = i as usize;
        let v = match i % 5 {
            0 => s(&mut cx, &texts[n % 40]),
            1 => line(&mut cx, &ids, &texts[n % 40], i as i64),
            2 => ints(&mut cx, ids.ints, &scalars[..n % 8]),
            3 => {
                let a = s(&mut cx, &texts[n % 40]);
                pair(&mut cx, &ids, a.clone(), a)
            }
            _ => strs(&mut cx, ids.strs, &[Some(&texts[n % 40]), Some("x")]),
        };
        // A slot chosen by a multiplicative step, so values die out of
        // order.
        window[(n.wrapping_mul(37)) % 64] = Some(v);
    }
    let live = region.stats().live();
    assert!(live > 0 && live <= 64 * 3, "{live}");
    drop(window);
    let st = region.stats();
    assert_eq!(st.live(), 0, "every object was freed: {st:?}");
    assert!(st.allocated >= VALUES, "{st:?}");
    assert!(
        st.chunk_bytes <= 256 * 1024,
        "freed blocks were reused: {st:?}"
    );
    assert_eq!(st.large, 0);
}

/// `push(xs: [int], x: int) -> [int]` with a moved receiver.
struct Push;

impl Native for Push {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[
            Param::moved(Slot::REF),
            Param::new(Slot::scalar(ScalarKind::Int)),
        ],
        ResultShape::Value(Slot::REF),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let xs = args.take(0).expect("not null");
        let x = args.int(1);
        let mut u = match make_unique_reserving(cx, xs, 1) {
            Ok(u) => u,
            Err(e) => return cx.fail(Failure::Fault(e.to_fault())),
        };
        if let Err(e) = u.as_mut().push(cx, Value::Scalar(Scalar::Int(x))) {
            return cx.fail(Failure::Fault(e.to_fault()));
        }
        out.put(u.into_owned()).unwrap();
        Status::Done
    }
}

/// The number of times a loop of `n` pushes onto an empty list may
/// allocate: the list doubles from [`ryo_rt::rc::MIN_LIST_CAP`], so
/// ⌈log₂(n ÷ 4)⌉ + 1.
fn growths(n: usize) -> u64 {
    let mut cap = ryo_rt::rc::MIN_LIST_CAP;
    let mut k = 1;
    while cap < n {
        cap *= 2;
        k += 1;
    }
    k
}

/// Annex B.1 `xs.push(x)` in a loop, as the plan's ch. 4.5 asks: linear
/// in total, because the list held once changes in place and grows by
/// doubling.
#[test]
fn a_million_pushes_allocate_a_logarithmic_number_of_times() {
    assert_eq!(growths(1_000_000), 19);
    let (descs, ids) = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &descs);
    let mut cx = host.cx();

    // Through the update operations directly.
    let empty = ints(&mut cx, ids.ints, &[]);
    let mut u = make_unique(&mut cx, empty).unwrap();
    let before = region.stats().allocated;
    for i in 0..PUSHES {
        u.as_mut()
            .push(&mut cx, Value::Scalar(Scalar::Int(i as i64)))
            .unwrap();
    }
    let allocations = region.stats().allocated - before;
    assert_eq!(allocations, growths(PUSHES));
    assert!(allocations as f64 <= (PUSHES as f64).log2() + 1.0);
    let v = u.val();
    assert_eq!(v.list_len(), Some(PUSHES));
    assert_eq!(
        v.list_get(PUSHES - 1).unwrap().as_scalar(),
        Some(Scalar::Int(PUSHES as i64 - 1))
    );
    assert_eq!(
        region.stats().live(),
        1,
        "each old buffer was freed when the list moved"
    );
    drop(u);

    // Through a native whose receiver is moved, one call per element, as
    // the interpreter runs `xs.push(x)`.
    let mut xs = ints(&mut cx, ids.ints, &[]);
    let before = region.stats().allocated;
    for i in 0..PUSHES {
        let m = Moved::new(xs);
        xs = match cx.call_native::<Push>(
            &[CallArg::moved(&m), CallArg::scalar(Scalar::Int(i as i64))],
            Some(ids.ints),
        ) {
            Ok(Called::Done(Value::Obj(o))) => o,
            other => panic!("{other:?}"),
        };
    }
    assert_eq!(region.stats().allocated - before, growths(PUSHES));
    assert_eq!(read_ints(xs.val()).len(), PUSHES);
    drop(xs);
    assert_eq!(region.stats().live(), 0);
}
