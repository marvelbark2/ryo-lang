//! The Bench line of T-RT-03: equality, order and hash around a record of
//! eight scalars, through the generic routines of `ryo_rt::cmp`.
//!
//! The bound of the Bench line, 15 ns, is for two records with the same
//! bytes and for two that differ, in the first word or only in the last.
//! The two rows of `float`s that are equal although their bits are not, in
//! one field and in all eight, are the slower outcome: the only one that
//! looks at the fields. Each such field adds to it, and with several the
//! bound does not hold.
//!
//! It is not for two records of one type under two descriptors either (the
//! same fields declared in another order), which has a row of its own: their
//! layouts are compared first, and then every field.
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
    /// The type of `plain`, its fields declared in the opposite order.
    twin: DescId,
    /// Eight scalar fields of six kinds, half nullable, half optional.
    mixed: DescId,
    /// Eight `float` fields.
    floats: DescId,
    /// `[int]`.
    ints: DescId,
}

fn descs() -> Descs {
    let mut b = DescBuilder::new();
    let record = |fields: Vec<FieldDecl>| Kind::Record {
        fields: fields.into(),
        row_of: None,
    };
    let eight_of = |d: DescId| {
        record(
            NAMES
                .iter()
                .map(|n| FieldDecl::new(*n, TyRef::of(d)))
                .collect(),
        )
    };
    let plain = b.add("Eight", eight_of(DescId::INT));
    let twin = b.add(
        "EightTwin",
        record(
            NAMES
                .iter()
                .rev()
                .map(|n| FieldDecl::new(*n, TyRef::of(DescId::INT)))
                .collect(),
        ),
    );
    let floats = b.add("EightFloats", eight_of(DescId::FLOAT));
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
        twin,
        mixed,
        floats,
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

/// A record of the eight `values`.
fn eight<'r>(cx: &mut NativeCx<'_, 'r>, desc: DescId, values: [Scalar; 8]) -> Owned<'r> {
    let desc = &cx.descs()[desc];
    let mut o = NewObj::fields(cx, desc).expect("a record body");
    for (i, v) in values.into_iter().enumerate() {
        o.set_scalar(i, v).expect("a field of this kind");
    }
    o.finish().expect("every field set")
}

/// The mixed record: one null and one absent field, the rest values. Its
/// `bool`, `flag`, is placed last, in the last word.
fn mixed<'r>(cx: &mut NativeCx<'_, 'r>, d: &Descs, flag: bool) -> Owned<'r> {
    let desc = &cx.descs()[d.mixed];
    let mut o = NewObj::fields(cx, desc).expect("a record body");
    for (i, kind) in MIXED.into_iter().enumerate() {
        match i {
            0 => o.set_scalar(i, Scalar::Bool(flag)),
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
    let int8 = |first, last| [first, 2, 3, 4, 5, 6, 7, last].map(Scalar::Int);
    let float8 = |x: f64, last: f64| [x, x, x, x, x, x, x, last].map(Scalar::Float);
    let objs = [
        eight(&mut cx, d.plain, int8(1, 99)),
        eight(&mut cx, d.plain, int8(1, 99)),
        eight(&mut cx, d.plain, int8(1, 100)),
        eight(&mut cx, d.plain, int8(0, 99)),
        // The fields of `p1`, given in the twin's own order.
        eight(&mut cx, d.twin, {
            let mut values = int8(1, 99);
            values.reverse();
            values
        }),
        mixed(&mut cx, &d, true),
        mixed(&mut cx, &d, true),
        mixed(&mut cx, &d, false),
        eight(&mut cx, d.floats, float8(0.0, 0.0)),
        eight(&mut cx, d.floats, float8(0.0, 1.5)),
        eight(&mut cx, d.floats, float8(0.0, -0.0)),
        eight(&mut cx, d.floats, float8(-0.0, -0.0)),
        ints(&mut cx, &d),
        ints(&mut cx, &d),
    ];
    let [
        p1,
        p2,
        p_last,
        p_first,
        p_twin,
        m1,
        m2,
        m_last,
        f1,
        f_last,
        f_zero,
        f_zeros,
        l1,
        l2,
    ] = objs.each_ref().map(item);

    let mut g = c.benchmark_group("record8");
    for (name, a, b, equal) in [
        ("eq/int8 equal", p1, p2, true),
        ("eq/int8 first field differs", p1, p_first, false),
        ("eq/int8 last field differs", p1, p_last, false),
        ("eq/int8 equal, two descriptors", p1, p_twin, true),
        ("eq/mixed equal", m1, m2, true),
        ("eq/mixed last word differs", m1, m_last, false),
        ("eq/float8 last field differs", f1, f_last, false),
        (
            "eq/float8 equal, one zero of the other sign",
            f1,
            f_zero,
            true,
        ),
        (
            "eq/float8 equal, eight zeros of the other sign",
            f1,
            f_zeros,
            true,
        ),
    ] {
        // What is measured is right.
        assert_eq!(cmp::eq(&NoBodies, a, b), Ok(equal), "{name}");
        assert_eq!(hash_fx(a) == hash_fx(b), equal, "{name}");
        g.bench_function(name, |t| {
            t.iter(|| cmp::eq(&NoBodies, black_box(a), black_box(b)))
        });
    }
    assert_eq!(cmp::cmp(&NoBodies, l1, l2), Ok(core::cmp::Ordering::Equal));
    assert!(cmp::cmp(&NoBodies, p1, p2).is_err());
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
