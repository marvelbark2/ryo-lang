//! The Bench line of T-RT-03: equality, order and hash around a record of
//! eight scalars, through the generic routines of `ryo_rt::cmp`.
//!
//! Records have no order (§6.3(2)), so the order part measures the
//! nearest ordered value of the same size, a `[int]` of 8 elements, and
//! the refusal to order a record. Every pair is two distinct objects, so
//! no comparison is answered by sharing.
//!
//! `baseline/` is a yardstick for the machine: hand-written code comparing
//! the same 64 bytes. `cargo bench -p ryo-rt --bench cmp_record8` runs it
//! all with criterion.

use core::hash::Hasher;
use std::hash::DefaultHasher;
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use rustc_hash::FxHasher;

use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{Item, NativeCx, NewObj, Owned};
use ryo_rt::cmp::{self, NoBodies};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, Kind, TyRef};
use ryo_rt::layout::{Date, Duration, Scalar, Time};

const NAMES: [&str; 8] = ["a", "b", "c", "d", "e", "f", "g", "h"];

/// The kinds of the mixed record's fields, in declaration order.
const MIXED: [DescId; 8] = [
    DescId::BOOL,
    DescId::INT,
    DescId::FLOAT,
    DescId::TIME,
    DescId::DATE,
    DescId::DURATION,
    DescId::INT,
    DescId::FLOAT,
];

struct Descs {
    table: DescTable,
    /// Eight `int` fields.
    plain: DescId,
    /// Eight scalar fields of six kinds, half nullable, half optional.
    mixed: DescId,
    /// `[int]`.
    ints: DescId,
}

fn descs() -> Descs {
    let mut b = DescBuilder::new();
    let record = |fields: Vec<FieldDecl>| Kind::Record {
        fields: fields.into(),
        row_of: None,
    };
    let plain = b.add(
        "Eight",
        record(
            NAMES
                .iter()
                .map(|n| FieldDecl::new(*n, TyRef::of(DescId::INT)))
                .collect(),
        ),
    );
    let mixed = b.add(
        "EightMixed",
        record(
            NAMES
                .iter()
                .zip(MIXED)
                .enumerate()
                .map(|(i, (n, d))| {
                    if i % 2 == 0 {
                        FieldDecl::new(*n, TyRef::nullable(d))
                    } else {
                        FieldDecl::optional(*n, TyRef::of(d))
                    }
                })
                .collect(),
        ),
    );
    let ints = b.add(
        "[int]",
        Kind::List {
            elem: TyRef::of(DescId::INT),
        },
    );
    Descs {
        table: b.build().expect("the table builds"),
        plain,
        mixed,
        ints,
    }
}

fn scalar(kind: DescId, i: i64) -> Scalar {
    match kind {
        DescId::BOOL => Scalar::Bool(i % 2 == 0),
        DescId::FLOAT => Scalar::Float(i as f64 / 3.0),
        DescId::TIME => Scalar::Time(Time(i * 1_000_000)),
        DescId::DATE => Scalar::Date(Date(i as i32)),
        DescId::DURATION => Scalar::Duration(Duration(i)),
        _ => Scalar::Int(i),
    }
}

/// A record of 8 `int`s, `base + i` in field `i`, the last one `last`.
fn plain<'r>(cx: &mut NativeCx<'_, 'r>, d: &Descs, base: i64, last: i64) -> Owned<'r> {
    let desc = &cx.descs()[d.plain];
    let mut o = NewObj::fields(cx, desc).expect("a record body");
    for i in 0..8 {
        let v = if i == 7 { last } else { base + i as i64 };
        o.set_scalar(i, Scalar::Int(v)).expect("an int field");
    }
    o.finish().expect("every field set")
}

/// The mixed record: one null and one absent field, the rest values.
fn mixed<'r>(cx: &mut NativeCx<'_, 'r>, d: &Descs) -> Owned<'r> {
    let desc = &cx.descs()[d.mixed];
    let mut o = NewObj::fields(cx, desc).expect("a record body");
    for (i, kind) in MIXED.into_iter().enumerate() {
        match i {
            2 => o.set_null(i),
            5 => o.set_absent(i),
            _ => o.set_scalar(i, scalar(kind, 40 + i as i64)),
        }
        .expect("a field");
    }
    o.finish().expect("every field set")
}

fn ints<'r>(cx: &mut NativeCx<'_, 'r>, d: &Descs) -> Owned<'r> {
    let desc = &cx.descs()[d.ints];
    let mut o = NewObj::list(cx, desc, 8).expect("a list body");
    for i in 0..8 {
        o.push_scalar(Scalar::Int(1_000 + i)).expect("an element");
    }
    o.finish().expect("a list")
}

fn item<'a>(o: &'a Owned<'_>) -> Item<'a> {
    Item::Obj(o.val())
}

fn hash_fx(a: Item<'_>) -> u64 {
    let mut h = FxHasher::default();
    cmp::hash(&NoBodies, a, &mut h).expect("hashable");
    h.finish()
}

fn hash_sip(a: Item<'_>) -> u64 {
    let mut h = DefaultHasher::new();
    cmp::hash(&NoBodies, a, &mut h).expect("hashable");
    h.finish()
}

fn record8(c: &mut Criterion) {
    let d = descs();
    let arena = TestArena::new();
    let mut host = arena.host(&d.table);
    let mut cx = NativeCx::new(&mut host);
    let (p1, p2, p3) = (
        plain(&mut cx, &d, 1, 99),
        plain(&mut cx, &d, 1, 99),
        plain(&mut cx, &d, 1, 100),
    );
    let (m1, m2) = (mixed(&mut cx, &d), mixed(&mut cx, &d));
    let (l1, l2) = (ints(&mut cx, &d), ints(&mut cx, &d));
    let (p1, p2, p3, m1, m2, l1, l2) = (
        item(&p1),
        item(&p2),
        item(&p3),
        item(&m1),
        item(&m2),
        item(&l1),
        item(&l2),
    );
    // What is measured is right.
    assert_eq!(cmp::eq(&NoBodies, p1, p2), Ok(true));
    assert_eq!(cmp::eq(&NoBodies, p1, p3), Ok(false));
    assert_eq!(cmp::eq(&NoBodies, m1, m2), Ok(true));
    assert_eq!(hash_fx(p1), hash_fx(p2));
    assert_eq!(hash_fx(m1), hash_fx(m2));
    assert_eq!(cmp::cmp(&NoBodies, l1, l2), Ok(core::cmp::Ordering::Equal));
    assert!(cmp::cmp(&NoBodies, p1, p2).is_err());

    let mut g = c.benchmark_group("record8");
    g.bench_function("eq/int8 equal", |b| {
        b.iter(|| cmp::eq(&NoBodies, black_box(p1), black_box(p2)))
    });
    g.bench_function("eq/int8 last field differs", |b| {
        b.iter(|| cmp::eq(&NoBodies, black_box(p1), black_box(p3)))
    });
    g.bench_function("eq/mixed equal", |b| {
        b.iter(|| cmp::eq(&NoBodies, black_box(m1), black_box(m2)))
    });
    g.bench_function("hash/int8 fx", |b| b.iter(|| hash_fx(black_box(p1))));
    g.bench_function("hash/int8 sip", |b| b.iter(|| hash_sip(black_box(p1))));
    g.bench_function("hash/mixed fx", |b| b.iter(|| hash_fx(black_box(m1))));
    g.bench_function("cmp/[int] of 8 equal", |b| {
        b.iter(|| cmp::cmp(&NoBodies, black_box(l1), black_box(l2)))
    });
    g.bench_function("cmp/int8 record refused", |b| {
        b.iter(|| cmp::cmp(&NoBodies, black_box(p1), black_box(p2)))
    });
    // A yardstick for the machine: the same 64 bytes compared by
    // hand-written code that knows the type.
    let (w1, w2) = ([7i64; 8], [7i64; 8]);
    g.bench_function("baseline/[i64; 8] ==", |b| {
        b.iter(|| black_box(&w1) == black_box(&w2))
    });
    g.finish();
}

criterion_group!(benches, record8);
criterion_main!(benches);
