//! Equality, order and hashing by descriptor (T-RT-03): the rows of the
//! table of §6.3(2) one by one, the rules of §6.3(1), (3), (5) and (6),
//! the values without equality of §6.1, SFI-16's interim reading for
//! values of static type `Error`, slot words, and values nested deeper
//! than any native stack would allow.

use core::cmp::Ordering;
use core::hash::Hasher;
use std::hash::DefaultHasher;

use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{Fault, FaultKind, Item, NativeCx, NewObj, Owned, Val, Value, WriteError};
use ryo_rt::cmp::testing::{TestBodies, owner_object};
use ryo_rt::cmp::{self, Bodies, CmpError, MapCursor, NoBodies};
use ryo_rt::desc::{
    DescBuilder, DescId, DescTable, FieldDecl, IdKey, Kind, OpaqueClass, Ret, TyRef,
};
use ryo_rt::handle::{self, Resource};
use ryo_rt::layout::{Date, Decimal, Duration, HEADER_SIZE, Scalar, Time, Uuid, Word};
use ryo_rt::region::{Region, RegionHost};

// ── Helpers ────────────────────────────────────────────────────────────────

fn h<B: Bodies + ?Sized>(bodies: &B, a: Item<'_>) -> u64 {
    let mut s = DefaultHasher::new();
    cmp::hash(bodies, a, &mut s).expect("hashable");
    s.finish()
}

/// `a` and `b` are equal both ways, hash alike, and (if `ordered`) are
/// `Equal` in the order both ways.
fn same<B: Bodies + ?Sized>(bodies: &B, a: Item<'_>, b: Item<'_>, ordered: bool) {
    assert_eq!(cmp::eq(bodies, a, b), Ok(true), "{a:?} == {b:?}");
    assert_eq!(cmp::eq(bodies, b, a), Ok(true), "{b:?} == {a:?}");
    assert_eq!(h(bodies, a), h(bodies, b), "hash of {a:?} and {b:?}");
    if ordered {
        assert_eq!(cmp::cmp(bodies, a, b), Ok(Ordering::Equal));
        assert_eq!(cmp::cmp(bodies, b, a), Ok(Ordering::Equal));
    }
}

/// `a` and `b` are not equal, either way.
fn differ<B: Bodies + ?Sized>(bodies: &B, a: Item<'_>, b: Item<'_>) {
    assert_eq!(cmp::eq(bodies, a, b), Ok(false), "{a:?} != {b:?}");
    assert_eq!(cmp::eq(bodies, b, a), Ok(false), "{b:?} != {a:?}");
}

/// Each item is strictly below the next, both ways, and unequal to it.
fn ascending<B: Bodies + ?Sized>(bodies: &B, items: &[Item<'_>]) {
    for (i, &a) in items.iter().enumerate() {
        for &b in &items[i + 1..] {
            assert_eq!(cmp::cmp(bodies, a, b), Ok(Ordering::Less), "{a:?} < {b:?}");
            assert_eq!(
                cmp::cmp(bodies, b, a),
                Ok(Ordering::Greater),
                "{b:?} > {a:?}"
            );
            differ(bodies, a, b);
        }
    }
}

fn sc(s: Scalar) -> Item<'static> {
    Item::Scalar(s)
}

fn obj<'a>(o: &'a Owned<'_>) -> Item<'a> {
    Item::Obj(o.val())
}

fn record(fields: Vec<FieldDecl>) -> Kind {
    Kind::Record {
        fields: fields.into(),
        row_of: None,
    }
}

fn list_of(elem: TyRef) -> Kind {
    Kind::List { elem }
}

/// One field or element to write.
enum F<'r> {
    S(Scalar),
    Null,
    Absent,
    O(Owned<'r>),
}

fn text<'r>(cx: &mut NativeCx<'_, 'r>, desc: DescId, s: &[u8]) -> Owned<'r> {
    let d = &cx.descs()[desc];
    NewObj::byte_string(cx, d, s).expect("a byte string")
}

fn s<'r>(cx: &mut NativeCx<'_, 'r>, t: &str) -> Owned<'r> {
    text(cx, DescId::STR, t.as_bytes())
}

/// An object of fields, given in the descriptor's order.
fn fields<'r>(cx: &mut NativeCx<'_, 'r>, desc: DescId, values: Vec<F<'r>>) -> Owned<'r> {
    let d = &cx.descs()[desc];
    let mut o = NewObj::fields(cx, d).expect("a body of fields");
    for (i, v) in values.into_iter().enumerate() {
        match v {
            F::S(x) => o.set_scalar(i, x),
            F::Null => o.set_null(i),
            F::Absent => o.set_absent(i),
            F::O(x) => o.set(i, x),
        }
        .expect("a field");
    }
    o.finish().expect("every required field")
}

fn list<'r>(cx: &mut NativeCx<'_, 'r>, desc: DescId, values: Vec<F<'r>>) -> Owned<'r> {
    list_cap(cx, desc, values.len(), values)
}

/// A list with room for `cap` elements, so that its bitmap moves.
fn list_cap<'r>(
    cx: &mut NativeCx<'_, 'r>,
    desc: DescId,
    cap: usize,
    values: Vec<F<'r>>,
) -> Owned<'r> {
    let d = &cx.descs()[desc];
    let mut o = NewObj::list(cx, d, cap).expect("a list");
    for v in values {
        match v {
            F::S(x) => o.push_scalar(x),
            F::Null => o.push_null(),
            F::O(x) => o.push(x),
            F::Absent => panic!("no absent element"),
        }
        .expect("an element");
    }
    o.finish().expect("a list")
}

/// Two descriptors of one record type (§5.4(1)): the fields `decls`, and
/// the same in reverse order.
fn two_orders(b: &mut DescBuilder, decls: &[FieldDecl]) -> [DescId; 2] {
    let mut reversed = decls.to_vec();
    reversed.reverse();
    [
        b.add("R", record(decls.to_vec())),
        b.add("R'", record(reversed)),
    ]
}

/// One record built with each of the descriptors `d` of [`two_orders`]:
/// two of them compare through one descriptor or through two, which are
/// two paths. `value(cx, i)` is field `i` of `n`, in the first's order.
fn twins<'r>(
    cx: &mut NativeCx<'_, 'r>,
    d: [DescId; 2],
    n: usize,
    value: impl Fn(&mut NativeCx<'_, 'r>, usize) -> F<'r>,
) -> [Owned<'r>; 2] {
    let forward = (0..n).map(|i| value(cx, i)).collect();
    let backward = (0..n).rev().map(|i| value(cx, i)).collect();
    [fields(cx, d[0], forward), fields(cx, d[1], backward)]
}

/// Runs `body` with a context over a fresh arena for `table`.
fn with<R>(table: &DescTable, body: impl for<'r> FnOnce(&mut NativeCx<'_, 'r>) -> R) -> R {
    let arena = TestArena::new();
    let mut host = arena.host(table);
    let mut cx = NativeCx::new(&mut host);
    body(&mut cx)
}

// ── §6.3(2), the table, row by row ────────────────────────────────────────

#[test]
fn bool_6_3_2() {
    same(
        &NoBodies,
        sc(Scalar::Bool(true)),
        sc(Scalar::Bool(true)),
        true,
    );
    ascending(
        &NoBodies,
        &[sc(Scalar::Bool(false)), sc(Scalar::Bool(true))],
    );

    let mut b = DescBuilder::new();
    let bools = b.add("[bool]", list_of(TyRef::of(DescId::BOOL)));
    let t = b.build().unwrap();
    with(&t, |cx| {
        let f = list(cx, bools, vec![F::S(Scalar::Bool(false))]);
        let t1 = list(cx, bools, vec![F::S(Scalar::Bool(true))]);
        ascending(&NoBodies, &[obj(&f), obj(&t1)]);
    });
}

#[test]
fn int_and_decimal_6_3_2() {
    let ints = [i64::MIN, -1, 0, 1, i64::MAX].map(|v| sc(Scalar::Int(v)));
    ascending(&NoBodies, &ints);
    same(&NoBodies, sc(Scalar::Int(-7)), sc(Scalar::Int(-7)), true);

    // Signed, and across the boundary of the low word.
    let decs = [
        i128::MIN,
        -(1 << 64),
        -1,
        0,
        1,
        (1 << 64) - 1,
        1 << 64,
        i128::MAX,
    ]
    .map(|v| sc(Scalar::Decimal(Decimal(v))));
    ascending(&NoBodies, &decs);

    // The same orders in memory: list elements and record fields.
    let mut b = DescBuilder::new();
    let li = b.add("[int]", list_of(TyRef::of(DescId::INT)));
    let ld = b.add("[decimal]", list_of(TyRef::of(DescId::DECIMAL)));
    let rd = b.add(
        "{ d: decimal }",
        record(vec![FieldDecl::new("d", TyRef::of(DescId::DECIMAL))]),
    );
    let t = b.build().unwrap();
    with(&t, |cx| {
        let is: Vec<_> = [i64::MIN, -1, 0, i64::MAX]
            .iter()
            .map(|&v| list(cx, li, vec![F::S(Scalar::Int(v))]))
            .collect();
        ascending(&NoBodies, &is.iter().map(obj).collect::<Vec<_>>());
        let ds: Vec<_> = [i128::MIN, -(1 << 64), -1, (1 << 64) - 1, 1 << 64]
            .iter()
            .map(|&v| list(cx, ld, vec![F::S(Scalar::Decimal(Decimal(v)))]))
            .collect();
        ascending(&NoBodies, &ds.iter().map(obj).collect::<Vec<_>>());
        let r1 = fields(cx, rd, vec![F::S(Scalar::Decimal(Decimal(1 << 64)))]);
        let r2 = fields(cx, rd, vec![F::S(Scalar::Decimal(Decimal(1 << 64)))]);
        let r3 = fields(cx, rd, vec![F::S(Scalar::Decimal(Decimal(1)))]);
        same(&NoBodies, obj(&r1), obj(&r2), false);
        differ(&NoBodies, obj(&r1), obj(&r3));
    });
}

#[test]
fn float_6_3_2_and_6_6_2() {
    let nans = [
        f64::NAN,
        -f64::NAN,
        f64::from_bits(0x7ff0_0000_0000_0001),
        f64::from_bits(0xfff8_dead_beef_0001),
    ];
    for &a in &nans {
        for &b in &nans {
            same(&NoBodies, sc(Scalar::Float(a)), sc(Scalar::Float(b)), true);
        }
    }
    same(
        &NoBodies,
        sc(Scalar::Float(-0.0)),
        sc(Scalar::Float(0.0)),
        true,
    );
    let chain = [
        f64::NEG_INFINITY,
        f64::MIN,
        -1.0,
        -5e-324,
        0.0,
        5e-324,
        1.0,
        f64::MAX,
        f64::INFINITY,
        f64::NAN,
    ]
    .map(|v| sc(Scalar::Float(v)));
    ascending(&NoBodies, &chain);
    assert!(cmp::float_eq(-0.0, 0.0) && cmp::float_eq(f64::NAN, -f64::NAN));
    assert_eq!(cmp::float_hash_bits(-0.0), cmp::float_hash_bits(0.0));
    assert_eq!(
        cmp::float_hash_bits(f64::NAN),
        cmp::float_hash_bits(f64::from_bits(0xfff0_0000_0000_0003))
    );

    // In memory: lists, nullable lists and record fields.
    let mut b = DescBuilder::new();
    let lf = b.add("[float]", list_of(TyRef::of(DescId::FLOAT)));
    let lnf = b.add("[float?]", list_of(TyRef::nullable(DescId::FLOAT)));
    let rf = b.add(
        "{ x: float, y: float? }",
        record(vec![
            FieldDecl::new("x", TyRef::of(DescId::FLOAT)),
            FieldDecl::new("y", TyRef::nullable(DescId::FLOAT)),
        ]),
    );
    let t = b.build().unwrap();
    with(&t, |cx| {
        let a = list(
            cx,
            lf,
            vec![F::S(Scalar::Float(f64::NAN)), F::S(Scalar::Float(-0.0))],
        );
        let c = list(
            cx,
            lf,
            vec![
                F::S(Scalar::Float(f64::from_bits(0x7ff0_0000_0000_0009))),
                F::S(Scalar::Float(0.0)),
            ],
        );
        same(&NoBodies, obj(&a), obj(&c), true);
        let inf = list(cx, lf, vec![F::S(Scalar::Float(f64::INFINITY))]);
        let nan = list(cx, lf, vec![F::S(Scalar::Float(f64::NAN))]);
        ascending(&NoBodies, &[obj(&inf), obj(&nan)]);

        // `null` first, then by value; `null` is not `0.0`.
        let null = list(cx, lnf, vec![F::Null]);
        let zero = list(cx, lnf, vec![F::S(Scalar::Float(0.0))]);
        let nzero = list(cx, lnf, vec![F::S(Scalar::Float(-0.0))]);
        let nan2 = list(cx, lnf, vec![F::S(Scalar::Float(-f64::NAN))]);
        ascending(&NoBodies, &[obj(&null), obj(&zero), obj(&nan2)]);
        same(&NoBodies, obj(&zero), obj(&nzero), true);

        let r1 = fields(
            cx,
            rf,
            vec![F::S(Scalar::Float(f64::NAN)), F::S(Scalar::Float(-0.0))],
        );
        let r2 = fields(
            cx,
            rf,
            vec![F::S(Scalar::Float(-f64::NAN)), F::S(Scalar::Float(0.0))],
        );
        let r3 = fields(cx, rf, vec![F::S(Scalar::Float(f64::NAN)), F::Null]);
        same(&NoBodies, obj(&r1), obj(&r2), false);
        differ(&NoBodies, obj(&r1), obj(&r3));
    });
}

#[test]
fn str_6_3_2() {
    let t = DescBuilder::new().build().unwrap();
    with(&t, |cx| {
        // 'z' (U+007A) before 'é' (U+00E9); U+FFFF before U+10000 even
        // though the second has the larger first byte only in UTF-8 terms
        // consistent with scalar values; a proper prefix first.
        let order: Vec<Owned<'_>> = [
            "",
            "a",
            "ab",
            "b",
            "z",
            "é",
            "\u{7ff}",
            "\u{800}",
            "\u{ffff}",
            "\u{10000}",
            "\u{10000}a",
            "\u{10ffff}",
        ]
        .iter()
        .map(|t| s(cx, t))
        .collect();
        ascending(&NoBodies, &order.iter().map(obj).collect::<Vec<_>>());
        let a1 = s(cx, "héllo");
        let a2 = s(cx, "héllo");
        same(&NoBodies, obj(&a1), obj(&a2), true);
        // Compared as written: no Unicode normalisation.
        let composed = s(cx, "\u{e9}");
        let decomposed = s(cx, "e\u{301}");
        differ(&NoBodies, obj(&composed), obj(&decomposed));
    });
}

#[test]
fn bytes_6_3_2() {
    let t = DescBuilder::new().build().unwrap();
    with(&t, |cx| {
        let order: Vec<Owned<'_>> = [
            &b""[..],
            &[0x00],
            &[0x00, 0x00],
            &[0x00, 0xff],
            &[0x01],
            &[0x7f],
            &[0x80],
            &[0xff],
            &[0xff, 0x00],
        ]
        .iter()
        .map(|b| text(cx, DescId::BYTES, b))
        .collect();
        ascending(&NoBodies, &order.iter().map(obj).collect::<Vec<_>>());
        let a = text(cx, DescId::BYTES, &[1, 2, 3]);
        let b = text(cx, DescId::BYTES, &[1, 2, 3]);
        same(&NoBodies, obj(&a), obj(&b), true);
    });
}

#[test]
fn time_date_duration_6_3_2() {
    ascending(
        &NoBodies,
        &[Time::MIN, Time(-1), Time(0), Time::MAX].map(|v| sc(Scalar::Time(v))),
    );
    ascending(
        &NoBodies,
        &[Date::MIN, Date(-1), Date(0), Date::MAX].map(|v| sc(Scalar::Date(v))),
    );
    ascending(
        &NoBodies,
        &[i64::MIN, -1, 0, i64::MAX].map(|v| sc(Scalar::Duration(Duration(v)))),
    );
    // A `date` is stored in four bytes: signed in memory too.
    let mut b = DescBuilder::new();
    let ld = b.add("[date]", list_of(TyRef::of(DescId::DATE)));
    let lt = b.add("[time?]", list_of(TyRef::nullable(DescId::TIME)));
    let t = b.build().unwrap();
    with(&t, |cx| {
        let ds: Vec<_> = [Date::MIN, Date(-1), Date(0), Date::MAX]
            .iter()
            .map(|&d| list(cx, ld, vec![F::S(Scalar::Date(d))]))
            .collect();
        ascending(&NoBodies, &ds.iter().map(obj).collect::<Vec<_>>());
        let ts: Vec<_> = [None, Some(Time::MIN), Some(Time(0)), Some(Time::MAX)]
            .iter()
            .map(|t| match t {
                None => list(cx, lt, vec![F::Null]),
                Some(t) => list(cx, lt, vec![F::S(Scalar::Time(*t))]),
            })
            .collect();
        ascending(&NoBodies, &ts.iter().map(obj).collect::<Vec<_>>());
    });
}

#[test]
fn ids_6_3_2() {
    let k = |first: u8, last: u8| {
        let mut b = [0u8; 16];
        b[0] = first;
        b[15] = last;
        Uuid::from_bytes(b)
    };
    let keys = [
        k(0, 0),
        k(0, 1),
        k(0, 0xff),
        k(0x7f, 0xff),
        k(0x80, 0),
        k(0xff, 0),
    ];
    ascending(&NoBodies, &keys.map(|u| sc(Scalar::Uuid(u))));

    let mut b = DescBuilder::new();
    let gen_id = b.add(
        "id<User>",
        Kind::Id {
            table: "users".into(),
            key: IdKey::Generated,
        },
    );
    let int_id = b.add(
        "id<Order>",
        Kind::Id {
            table: "orders".into(),
            key: IdKey::Declared(DescId::INT),
        },
    );
    let str_id = b.add(
        "id<Tag>",
        Kind::Id {
            table: "tags".into(),
            key: IdKey::Declared(DescId::STR),
        },
    );
    let lg = b.add("[id<User>]", list_of(TyRef::of(gen_id)));
    let ls = b.add("[id<Tag>]", list_of(TyRef::of(str_id)));
    let t = b.build().unwrap();
    assert!(t[int_id].ordered() && t[str_id].ordered() && t[gen_id].ordered());
    with(&t, |cx| {
        // Generated keys in memory: unsigned, most significant byte first.
        let gs: Vec<_> = keys
            .iter()
            .map(|&u| list(cx, lg, vec![F::S(Scalar::Uuid(u))]))
            .collect();
        ascending(&NoBodies, &gs.iter().map(obj).collect::<Vec<_>>());
        // A declared `str` key is a `str`: its order.
        let a = s(cx, "alpha");
        let b2 = s(cx, "beta");
        let la = list(cx, ls, vec![F::O(a.clone())]);
        let lb = list(cx, ls, vec![F::O(b2.clone())]);
        ascending(&NoBodies, &[obj(&a), obj(&b2)]);
        ascending(&NoBodies, &[obj(&la), obj(&lb)]);
    });
}

#[test]
fn plain_enums_6_3_2() {
    ascending(&NoBodies, &[0, 1, 2].map(|i| sc(Scalar::Enum(i))));
    let mut b = DescBuilder::new();
    let small = b.add(
        "Status",
        Kind::PlainEnum {
            cases: vec!["zeta".into(), "alpha".into()].into(),
        },
    );
    let big = b.add(
        "Big",
        Kind::PlainEnum {
            cases: (0..300).map(|i| format!("c{i}").into()).collect(),
        },
    );
    let ls = b.add("[Status]", list_of(TyRef::of(small)));
    let lb = b.add("[Big]", list_of(TyRef::of(big)));
    let t = b.build().unwrap();
    with(&t, |cx| {
        // `zeta` is declared first: it sorts first, whatever its name.
        let z = list(cx, ls, vec![F::S(Scalar::Enum(0))]);
        let a = list(cx, ls, vec![F::S(Scalar::Enum(1))]);
        ascending(&NoBodies, &[obj(&z), obj(&a)]);
        // Two bytes of storage beyond 256 cases.
        let bs: Vec<_> = [0u32, 1, 255, 256, 299]
            .iter()
            .map(|&i| list(cx, lb, vec![F::S(Scalar::Enum(i))]))
            .collect();
        ascending(&NoBodies, &bs.iter().map(obj).collect::<Vec<_>>());
    });
}

/// An enum with payloads: `enum Shape { circle(r: float), square(r: float),
/// none }`.
fn shape_table() -> (DescTable, DescId, [DescId; 3]) {
    let mut b = DescBuilder::new();
    let e = b.reserve("Shape");
    let r = || vec![FieldDecl::new("r", TyRef::of(DescId::FLOAT))].into();
    let circle = b.add(
        "Shape.circle",
        Kind::Case {
            parent: e,
            index: 0,
            fields: r(),
        },
    );
    let square = b.add(
        "Shape.square",
        Kind::Case {
            parent: e,
            index: 1,
            fields: r(),
        },
    );
    let none = b.add(
        "Shape.none",
        Kind::Case {
            parent: e,
            index: 2,
            fields: Box::new([]),
        },
    );
    b.define(
        e,
        Kind::Enum {
            cases: vec![circle, square, none].into(),
        },
    )
    .unwrap();
    (b.build().unwrap(), e, [circle, square, none])
}

#[test]
fn enums_with_payloads_6_3_2() {
    let (t, e, [circle, square, none]) = shape_table();
    assert!(!t[e].ordered());
    with(&t, |cx| {
        let c1 = fields(cx, circle, vec![F::S(Scalar::Float(1.0))]);
        let c2 = fields(cx, circle, vec![F::S(Scalar::Float(1.0))]);
        let c3 = fields(cx, circle, vec![F::S(Scalar::Float(2.0))]);
        let s1 = fields(cx, square, vec![F::S(Scalar::Float(1.0))]);
        let n1 = fields(cx, none, vec![]);
        let n2 = fields(cx, none, vec![]);
        same(&NoBodies, obj(&c1), obj(&c2), false);
        same(&NoBodies, obj(&n1), obj(&n2), false);
        differ(&NoBodies, obj(&c1), obj(&c3));
        // Another case is a value that is not equal, even with an equal
        // payload: not a type error.
        differ(&NoBodies, obj(&c1), obj(&s1));
        differ(&NoBodies, obj(&c1), obj(&n1));
        assert_eq!(
            cmp::cmp(&NoBodies, obj(&c1), obj(&c2)),
            Err(CmpError::NotOrdered { desc: circle })
        );
    });
}

#[test]
fn lists_6_3_2() {
    let mut b = DescBuilder::new();
    let li = b.add("[int]", list_of(TyRef::of(DescId::INT)));
    let lli = b.add("[[int]]", list_of(TyRef::of(li)));
    let lni = b.add("[int?]", list_of(TyRef::nullable(DescId::INT)));
    let ls = b.add("[str?]", list_of(TyRef::nullable(DescId::STR)));
    let rec = b.add(
        "{ a: int }",
        record(vec![FieldDecl::new("a", TyRef::of(DescId::INT))]),
    );
    let lr = b.add("[{ a: int }]", list_of(TyRef::of(rec)));
    let t = b.build().unwrap();
    let ints = |cx: &mut NativeCx<'_, '_>, xs: &[i64]| -> Vec<F<'_>> {
        let _ = cx;
        xs.iter().map(|&x| F::S(Scalar::Int(x))).collect()
    };
    with(&t, |cx| {
        let v: Vec<_> = [&[][..], &[0], &[1, 2], &[1, 2, 0], &[1, 3], &[2]]
            .iter()
            .map(|xs| {
                let e = ints(cx, xs);
                list(cx, li, e)
            })
            .collect();
        ascending(&NoBodies, &v.iter().map(obj).collect::<Vec<_>>());
        let e = ints(cx, &[1, 2]);
        let again = list_cap(cx, li, 9, e);
        same(&NoBodies, obj(&v[2]), obj(&again), true);

        // Nested lists.
        let a1 = list(cx, li, vec![F::S(Scalar::Int(1))]);
        let a2 = list(cx, li, vec![F::S(Scalar::Int(2))]);
        let a20 = list(cx, li, vec![F::S(Scalar::Int(2)), F::S(Scalar::Int(0))]);
        let x = list(cx, lli, vec![F::O(a1.clone()), F::O(a2.clone())]);
        let y = list(cx, lli, vec![F::O(a1.clone()), F::O(a20)]);
        let z = list(cx, lli, vec![F::O(a1), F::O(a2)]);
        ascending(&NoBodies, &[obj(&x), obj(&y)]);
        same(&NoBodies, obj(&x), obj(&z), true);

        // A list that begins another comes first, also when the elements
        // are objects: lists here, texts below.
        let b1 = list(cx, li, vec![F::S(Scalar::Int(1))]);
        let b2 = list(cx, li, vec![F::S(Scalar::Int(2))]);
        let none = list(cx, lli, vec![]);
        let one = list(cx, lli, vec![F::O(b1.clone())]);
        let two = list(cx, lli, vec![F::O(b1), F::O(b2)]);
        ascending(&NoBodies, &[obj(&none), obj(&one), obj(&two)]);
        let (a, a_again, b) = (s(cx, "a"), s(cx, "a"), s(cx, "b"));
        let one = list(cx, ls, vec![F::O(a)]);
        let two = list(cx, ls, vec![F::O(a_again), F::O(b)]);
        ascending(&NoBodies, &[obj(&one), obj(&two)]);

        // `null` first; bitmaps at different places (capacities).
        let n = list_cap(cx, lni, 70, vec![F::Null]);
        let m = list(cx, lni, vec![F::S(Scalar::Int(i64::MIN))]);
        ascending(&NoBodies, &[obj(&n), obj(&m)]);
        let mut long = Vec::new();
        let mut long2 = Vec::new();
        for i in 0..130 {
            long.push(if i % 3 == 0 {
                F::Null
            } else {
                F::S(Scalar::Int(i))
            });
            long2.push(if i % 3 == 0 {
                F::Null
            } else {
                F::S(Scalar::Int(i))
            });
        }
        let p = list_cap(cx, lni, 130, long);
        let q = list_cap(cx, lni, 200, long2);
        same(&NoBodies, obj(&p), obj(&q), true);

        let sa = s(cx, "a");
        let sb = s(cx, "a");
        let l1 = list(cx, ls, vec![F::Null, F::O(sa)]);
        let l2 = list(cx, ls, vec![F::Null, F::O(sb)]);
        let l3 = list(cx, ls, vec![F::Null, F::Null]);
        same(&NoBodies, obj(&l1), obj(&l2), true);
        ascending(&NoBodies, &[obj(&l3), obj(&l1)]);

        // A list of an unordered type has equality but no order.
        let r1 = fields(cx, rec, vec![F::S(Scalar::Int(1))]);
        let r2 = fields(cx, rec, vec![F::S(Scalar::Int(1))]);
        let x1 = list(cx, lr, vec![F::O(r1)]);
        let x2 = list(cx, lr, vec![F::O(r2)]);
        same(&NoBodies, obj(&x1), obj(&x2), false);
        assert_eq!(
            cmp::cmp(&NoBodies, obj(&x1), obj(&x2)),
            Err(CmpError::NotOrdered { desc: lr })
        );
    });
}

fn map_table() -> (DescTable, DescId, DescId) {
    let mut b = DescBuilder::new();
    let m = b.add(
        "map<str, int>",
        Kind::Map {
            key: TyRef::of(DescId::STR),
            value: TyRef::of(DescId::INT),
        },
    );
    let mf = b.add(
        "map<float, int?>",
        Kind::Map {
            key: TyRef::of(DescId::FLOAT),
            value: TyRef::nullable(DescId::INT),
        },
    );
    (b.build().unwrap(), m, mf)
}

#[test]
fn maps_6_3_2_and_6_3_6() {
    let (t, m, mf) = map_table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let mut bodies = TestBodies::new();
    let cx = &mut cx;
    let int = |v: i64| Value::Scalar(Scalar::Int(v));
    fn kv<'r>(cx: &mut NativeCx<'_, 'r>, k: &str, v: i64) -> (Value<'r>, Value<'r>) {
        (Value::Obj(s(cx, k)), Value::Scalar(Scalar::Int(v)))
    }
    let e1 = vec![kv(cx, "a", 1), kv(cx, "b", 2)];
    let e2 = vec![kv(cx, "b", 2), kv(cx, "a", 1)];
    let e3 = vec![kv(cx, "a", 1), kv(cx, "b", 3)];
    let e4 = vec![kv(cx, "a", 1), kv(cx, "c", 2)];
    let e5 = vec![kv(cx, "a", 1)];
    let e6 = vec![kv(cx, "b", 9), kv(cx, "a", 1), kv(cx, "b", 2)];
    let m1 = bodies.map(cx, &t[m], e1).unwrap();
    let m2 = bodies.map(cx, &t[m], e2).unwrap();
    let m3 = bodies.map(cx, &t[m], e3).unwrap();
    let m4 = bodies.map(cx, &t[m], e4).unwrap();
    let m5 = bodies.map(cx, &t[m], e5).unwrap();
    let m6 = bodies.map(cx, &t[m], e6).unwrap();
    let empty1 = bodies.map(cx, &t[m], vec![]).unwrap();
    let empty2 = bodies.map(cx, &t[m], vec![]).unwrap();
    assert_eq!(m6.val().aux(), 2, "the last of equal keys is kept");
    // The order entries are given in does not matter (§5.3(2)).
    same(&bodies, obj(&m1), obj(&m2), false);
    same(&bodies, obj(&m1), obj(&m6), false);
    same(&bodies, obj(&empty1), obj(&empty2), false);
    for other in [&m3, &m4, &m5, &empty1] {
        differ(&bodies, obj(&m1), obj(other));
    }
    assert_eq!(
        cmp::cmp(&bodies, obj(&m1), obj(&m2)),
        Err(CmpError::NotOrdered { desc: m })
    );
    // Without a reader of map bodies, a map cannot be compared.
    assert_eq!(
        cmp::eq(&NoBodies, obj(&m1), obj(&m2)),
        Err(CmpError::NoBody { desc: m })
    );
    let mut sink = DefaultHasher::new();
    assert_eq!(
        cmp::hash(&NoBodies, obj(&m1), &mut sink),
        Err(CmpError::NoBody { desc: m })
    );

    // §6.3(6): as a key, −0 is +0; NaN is one key.
    let f = |v: f64| Value::Scalar(Scalar::Float(v));
    let z1 = bodies
        .map(cx, &t[mf], vec![(f(-0.0), Value::Null)])
        .unwrap();
    let z2 = bodies.map(cx, &t[mf], vec![(f(0.0), Value::Null)]).unwrap();
    let n2 = bodies
        .map(
            cx,
            &t[mf],
            vec![(f(f64::NAN), int(1)), (f(-f64::NAN), int(2))],
        )
        .unwrap();
    let n1 = bodies
        .map(cx, &t[mf], vec![(f(-f64::NAN), int(2))])
        .unwrap();
    same(&bodies, obj(&z1), obj(&z2), false);
    same(&bodies, obj(&n1), obj(&n2), false);
    let mut at = MapCursor::START;
    let (k, _) = bodies.next_entry(z1.val(), &mut at).unwrap();
    let Some(Scalar::Float(k)) = k.as_scalar() else {
        panic!("a float key")
    };
    assert!(
        k == 0.0 && k.is_sign_positive(),
        "the key −0 reads back as +0"
    );
    // `null` and `0` are two values.
    let zn = bodies.map(cx, &t[mf], vec![(f(1.0), Value::Null)]).unwrap();
    let z0 = bodies.map(cx, &t[mf], vec![(f(1.0), int(0))]).unwrap();
    differ(&bodies, obj(&zn), obj(&z0));
    assert_eq!(bodies.maps(), 14);
}

/// A reader gives a map's entries once each, by ascending key, whatever
/// order they were put in; a cursor that no walk made gives an entry or
/// none.
#[test]
fn a_cursor_walks_the_entries_in_key_order() {
    let (t, m, _) = map_table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let mut bodies = TestBodies::new();
    let mut entries = Vec::new();
    for (k, v) in [("c", 3), ("a", 1), ("d", 4), ("b", 2)] {
        entries.push((Value::Obj(s(&mut cx, k)), Value::Scalar(Scalar::Int(v))));
    }
    let map = bodies.map(&mut cx, &t[m], entries).unwrap();
    let mut at = MapCursor::START;
    let mut seen = Vec::new();
    while let Some((k, v)) = bodies.next_entry(map.val(), &mut at) {
        let (Item::Obj(k), Item::Scalar(Scalar::Int(v))) = (k, v) else {
            panic!("a str and an int: {k:?}, {v:?}")
        };
        seen.push((k.bytes().unwrap().to_vec(), v));
    }
    let expect = [("a", 1), ("b", 2), ("c", 3), ("d", 4)];
    assert_eq!(seen, expect.map(|(k, v)| (k.as_bytes().to_vec(), v)));
    for state in [[4, 0], [u64::MAX, u64::MAX]] {
        let mut at = MapCursor { state };
        assert!(bodies.next_entry(map.val(), &mut at).is_none());
    }
    let text = s(&mut cx, "a");
    let mut at = MapCursor::START;
    assert!(bodies.next_entry(text.val(), &mut at).is_none());
}

/// Maps inside keys' lists and inside values: what a key leaves to read
/// and what its value does are both read.
#[test]
fn maps_with_composite_keys_and_values() {
    let mut b = DescBuilder::new();
    let key = b.add("[str]", list_of(TyRef::of(DescId::STR)));
    let m = b.add(
        "map<[str], [str]>",
        Kind::Map {
            key: TyRef::of(key),
            value: TyRef::of(key),
        },
    );
    let t = b.build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let mut bodies = TestBodies::new();
    let given = [
        [(["a", "b"], ["x", "y"]), (["a", "c"], ["x", "z"])],
        [(["a", "c"], ["x", "z"]), (["a", "b"], ["x", "y"])],
        // The last string of a key, then of a value, is another.
        [(["a", "b"], ["x", "y"]), (["a", "d"], ["x", "z"])],
        [(["a", "b"], ["x", "w"]), (["a", "c"], ["x", "z"])],
        // The same strings, a value where a key was.
        [(["x", "y"], ["a", "b"]), (["a", "c"], ["x", "z"])],
    ];
    let maps = given.map(|entries| {
        let entries = entries.map(|(k, v)| {
            [k, v].map(|texts| {
                let parts = texts.map(|x| F::O(s(&mut cx, x)));
                Value::Obj(list(&mut cx, key, parts.into()))
            })
        });
        let entries = entries.into_iter().map(|[k, v]| (k, v)).collect();
        bodies.map(&mut cx, &t[m], entries).unwrap()
    });
    same(&bodies, obj(&maps[0]), obj(&maps[1]), false);
    for other in &maps[2..] {
        differ(&bodies, obj(&maps[0]), obj(other));
        assert_ne!(h(&bodies, obj(&maps[0])), h(&bodies, obj(other)));
    }
}

#[test]
fn records_6_3_2() {
    let mut b = DescBuilder::new();
    let fields_ab = || {
        vec![
            FieldDecl::new("a", TyRef::of(DescId::INT)),
            FieldDecl::optional("b", TyRef::nullable(DescId::STR)),
            FieldDecl::optional("c", TyRef::nullable(DescId::BOOL)),
            FieldDecl::optional("d", TyRef::of(DescId::DATE)),
        ]
    };
    let r = b.add("R", record(fields_ab()));
    // The same type declared in another order (§5.4(1)).
    let mut rev = fields_ab();
    rev.reverse();
    let r2 = b.add("R'", record(rev));
    let other = b.add(
        "{ a: int }",
        record(vec![FieldDecl::new("a", TyRef::of(DescId::INT))]),
    );
    let t = b.build().unwrap();
    assert!(t.same_type(r, r2) && !t[r].ordered());
    with(&t, |cx| {
        fn one<'r>(cx: &mut NativeCx<'_, 'r>) -> F<'r> {
            F::O(s(cx, "x"))
        }
        fn full<'r>(cx: &mut NativeCx<'_, 'r>) -> Vec<F<'r>> {
            vec![
                F::S(Scalar::Int(1)),
                one(cx),
                F::S(Scalar::Bool(true)),
                F::S(Scalar::Date(Date(-3))),
            ]
        }
        let v = full(cx);
        let x = fields(cx, r, v);
        let v = full(cx);
        let y = fields(cx, r, v);
        same(&NoBodies, obj(&x), obj(&y), false);
        // Fields in the other declared order: one type, equal value.
        let rv = vec![
            F::S(Scalar::Date(Date(-3))),
            F::S(Scalar::Bool(true)),
            one(cx),
            F::S(Scalar::Int(1)),
        ];
        let x2 = fields(cx, r2, rv);
        same(&NoBodies, obj(&x), obj(&x2), false);

        // `b?: str?`: absent, present and `null`, present with a value.
        let absent = fields(
            cx,
            r,
            vec![F::S(Scalar::Int(1)), F::Absent, F::Absent, F::Absent],
        );
        let null = fields(
            cx,
            r,
            vec![F::S(Scalar::Int(1)), F::Null, F::Absent, F::Absent],
        );
        let value = vec![F::S(Scalar::Int(1)), one(cx), F::Absent, F::Absent];
        let value = fields(cx, r, value);
        differ(&NoBodies, obj(&absent), obj(&null));
        differ(&NoBodies, obj(&absent), obj(&value));
        differ(&NoBodies, obj(&null), obj(&value));
        // `c?: bool?` and `d?: date`, scalars: the same three states.
        let c_null = fields(
            cx,
            r,
            vec![F::S(Scalar::Int(1)), F::Absent, F::Null, F::Absent],
        );
        let c_false = fields(
            cx,
            r,
            vec![
                F::S(Scalar::Int(1)),
                F::Absent,
                F::S(Scalar::Bool(false)),
                F::Absent,
            ],
        );
        let d_zero = fields(
            cx,
            r,
            vec![
                F::S(Scalar::Int(1)),
                F::Absent,
                F::Absent,
                F::S(Scalar::Date(Date(0))),
            ],
        );
        for (i, a) in [&absent, &c_null, &c_false, &d_zero].iter().enumerate() {
            for b in [&absent, &c_null, &c_false, &d_zero].iter().skip(i + 1) {
                differ(&NoBodies, obj(a), obj(b));
            }
        }
        let c_false2 = fields(
            cx,
            r,
            vec![
                F::S(Scalar::Int(1)),
                F::Absent,
                F::S(Scalar::Bool(false)),
                F::Absent,
            ],
        );
        same(&NoBodies, obj(&c_false), obj(&c_false2), false);
        let int_differs = fields(
            cx,
            r,
            vec![F::S(Scalar::Int(2)), F::Absent, F::Absent, F::Absent],
        );
        differ(&NoBodies, obj(&absent), obj(&int_differs));

        assert_eq!(
            cmp::cmp(&NoBodies, obj(&x), obj(&y)),
            Err(CmpError::NotOrdered { desc: r })
        );
        // §6.3(1): records of different types are not compared.
        let o = fields(cx, other, vec![F::S(Scalar::Int(1))]);
        assert_eq!(
            cmp::eq(&NoBodies, obj(&absent), obj(&o)),
            Err(CmpError::Mismatch)
        );
    });
}

/// Records with more presence bits than the header holds (32) and than one
/// more word does, since a scalar field `f?: T?` has two (§5.4(3)). Each
/// field in turn is the only difference, and only by its state: absent,
/// `null`, or a value whose bytes are zero as those of the others are.
#[test]
fn records_with_presence_bits_beyond_the_header() {
    wide_records(56, 9);
    if !cfg!(miri) {
        wide_records(200, 1);
    }
}

/// `n` fields, of which every `step`th and the last are changed in turn.
fn wide_records(n: usize, step: usize) {
    let kinds = [
        (DescId::INT, Scalar::Int(0)),
        (DescId::BOOL, Scalar::Bool(false)),
        (DescId::FLOAT, Scalar::Float(0.0)),
        (DescId::DECIMAL, Scalar::Decimal(Decimal(0))),
        (DescId::DATE, Scalar::Date(Date(0))),
    ];
    let mut decls: Vec<FieldDecl> = (0..n)
        .map(|i| FieldDecl::optional(format!("f{i:03}"), TyRef::nullable(kinds[i % 5].0)))
        .collect();
    let mut b = DescBuilder::new();
    let flat = two_orders(&mut b, &decls);
    // With a reference field, a pair is compared part by part.
    decls.push(FieldDecl::new("s", TyRef::of(DescId::STR)));
    let with_ref = two_orders(&mut b, &decls);
    let t = b.build().unwrap();
    for (d, len) in [(flat, n), (with_ref, n + 1)] {
        let layout = t[d[0]].fields_layout().unwrap();
        assert!(layout.bitmap_words() >= 2, "{} bits", layout.bit_count());
        let states = [0u8, 1, 2];
        for rest in states {
            with(&t, |cx| {
                let base = twins(cx, d, len, |cx, k| state(cx, &kinds, n, k, rest));
                let again = twins(cx, d, len, |cx, k| state(cx, &kinds, n, k, rest));
                same(&NoBodies, obj(&base[0]), obj(&again[0]), false);
                same(&NoBodies, obj(&base[0]), obj(&again[1]), false);
                for i in (0..n).step_by(step).chain([n - 1]) {
                    for other in states.into_iter().filter(|s| *s != rest) {
                        let x = twins(cx, d, len, |cx, k| {
                            state(cx, &kinds, n, k, if k == i { other } else { rest })
                        });
                        same(&NoBodies, obj(&x[0]), obj(&x[1]), false);
                        differ(&NoBodies, obj(&base[0]), obj(&x[0]));
                        differ(&NoBodies, obj(&base[0]), obj(&x[1]));
                        // No rule asks for it, but a hash that skips a
                        // presence bit is a poor one.
                        assert_ne!(h(&NoBodies, obj(&base[0])), h(&NoBodies, obj(&x[0])));
                    }
                }
            });
        }
    }

    /// Field `k`: absent (0), `null` (1) or zero (2); `"x"` from `n` on.
    fn state<'r>(
        cx: &mut NativeCx<'_, 'r>,
        kinds: &[(DescId, Scalar); 5],
        n: usize,
        k: usize,
        state: u8,
    ) -> F<'r> {
        match state {
            _ if k >= n => F::O(s(cx, "x")),
            0 => F::Absent,
            1 => F::Null,
            _ => F::S(kinds[k % 5].1),
        }
    }
}

/// Fields whose stored words differ but are equal when read as `float`s,
/// the sign bit alone or two NaN patterns: equal values of a `float`
/// (§6.6(2)), unequal ones of every other type, wherever the field lies
/// among fields of one word, of two and of half a word or less.
#[test]
fn words_that_only_floats_hold_equal() {
    const TOP: u64 = 1 << 63;
    let int = |v: u64| Scalar::Int(v as i64);
    let dec = |hi: u64, lo: u64| Scalar::Decimal(Decimal((hi as i128) << 64 | lo as i128));
    let uuid = |hi: u64, lo: u64| Scalar::Uuid(Uuid((hi as u128) << 64 | lo as u128));
    let float = |v: u64| Scalar::Float(f64::from_bits(v));
    let (nan1, nan2) = (0x7ff0_0000_0000_0001, 0xfff8_0000_0000_0002);
    // The type of a field, two values of it, and whether they are equal.
    let mut of: Vec<(DescId, Scalar, Scalar, bool)> = vec![
        (DescId::FLOAT, float(0), float(TOP), true),
        (DescId::DECIMAL, dec(0, 0), dec(0, TOP), false),
        (DescId::INT, int(0), int(TOP), false),
        (DescId::FLOAT, float(nan1), float(nan2), true),
        (DescId::DECIMAL, dec(0, 0), dec(TOP, 0), false),
        (
            DescId::DURATION,
            Scalar::Duration(Duration(0)),
            Scalar::Duration(Duration(i64::MIN)),
            false,
        ),
        (DescId::FLOAT, float(TOP), float(0), true),
        (DescId::DECIMAL, dec(nan1, 5), dec(nan2, 5), false),
        (DescId::INT, int(nan1), int(nan2), false),
        (DescId::DECIMAL, dec(5, nan1), dec(5, nan2), false),
        // Two dates share a word: −1 and −2 fill its upper half with the
        // patterns of two NaNs.
        (
            DescId::DATE,
            Scalar::Date(Date(-1)),
            Scalar::Date(Date(-2)),
            false,
        ),
        (
            DescId::DATE,
            Scalar::Date(Date(-2)),
            Scalar::Date(Date(-1)),
            false,
        ),
        (DescId::BOOL, Scalar::Bool(true), Scalar::Bool(false), false),
        (DescId::FLOAT, float(nan2), float(nan1), true),
    ];
    let mut b = DescBuilder::new();
    let id = b.add(
        "id<User>",
        Kind::Id {
            table: "users".into(),
            key: IdKey::Generated,
        },
    );
    of.push((id, uuid(0, 0), uuid(0, TOP), false));
    of.push((id, uuid(0, 0), uuid(TOP, 0), false));
    of.push((id, uuid(nan1, nan1), uuid(nan2, nan1), false));
    let n = of.len();
    // Fields are placed by size, then name: names in this order, and names
    // in another, so that each kind of field comes before and after others.
    // With `optional`, a word of presence bits comes before them.
    let mut pairs = Vec::new();
    for optional in [false, true] {
        for stride in [1, 5] {
            let decls: Vec<FieldDecl> = (0..2 * n)
                .map(|i| FieldDecl {
                    name: format!("f{:02}", (i * stride) % (2 * n)).into(),
                    ty: TyRef {
                        desc: of[i % n].0,
                        nullable: optional,
                    },
                    optional,
                })
                .collect();
            pairs.push(two_orders(&mut b, &decls));
        }
    }
    let t = b.build().unwrap();
    for d in pairs {
        with(&t, |cx| {
            let base = twins(cx, d, 2 * n, |_, k| F::S(of[k % n].1));
            // Every float in its other form at once: still equal. Then one
            // field more in its second value.
            let mut changed = |also: Option<usize>| {
                twins(cx, d, 2 * n, |_, k| {
                    let (_, one, two, equal) = of[k % n];
                    F::S(if equal || Some(k) == also { two } else { one })
                })
            };
            let floats = changed(None);
            for y in &floats {
                same(&NoBodies, obj(&base[0]), obj(y), false);
            }
            for i in (0..2 * n).filter(|i| !of[i % n].3) {
                for y in &changed(Some(i)) {
                    differ(&NoBodies, obj(&base[0]), obj(y));
                    differ(&NoBodies, obj(&floats[0]), obj(y));
                }
            }
        });
    }
}

/// A record of very many `float`s that differ in every word and are equal
/// takes one pass, not a search among the fields per word.
#[test]
fn many_equal_floats_with_different_bits() {
    let n = if cfg!(miri) { 12 } else { 16_000 };
    let decls: Vec<FieldDecl> = (0..n)
        .map(|i| FieldDecl::new(format!("f{i:05}"), TyRef::of(DescId::FLOAT)))
        .collect();
    let mut b = DescBuilder::new();
    let d = b.add("R", record(decls));
    let t = b.build().unwrap();
    with(&t, |cx| {
        let mut make = |zero: f64, last: f64| {
            let mut v: Vec<F<'_>> = (1..n).map(|_| F::S(Scalar::Float(zero))).collect();
            v.push(F::S(Scalar::Float(last)));
            fields(cx, d, v)
        };
        let (x, y, z) = (make(0.0, 0.0), make(-0.0, -0.0), make(-0.0, 1.0));
        same(&NoBodies, obj(&x), obj(&y), false);
        differ(&NoBodies, obj(&x), obj(&z));
    });
}

/// Lists longer than one word of their bitmap: `null` at one place, or a
/// zero there, is all that tells two of them apart (§6.3(2)), for `==`,
/// for `<` (`null` first, §6.3(3)) and for the hash.
#[test]
fn nullable_lists_longer_than_a_bitmap_word() {
    long_nullable_lists(70, 23);
    if !cfg!(miri) {
        long_nullable_lists(200, 1);
    }
}

/// `n` elements, of which every `step`th and the last are changed in turn.
fn long_nullable_lists(n: usize, step: usize) {
    let kinds = [
        (DescId::INT, Scalar::Int(0)),
        (DescId::BOOL, Scalar::Bool(false)),
        (DescId::FLOAT, Scalar::Float(0.0)),
        (DescId::DECIMAL, Scalar::Decimal(Decimal(0))),
    ];
    let mut b = DescBuilder::new();
    let lists = kinds.map(|(d, _)| b.add("[T?]", list_of(TyRef::nullable(d))));
    let t = b.build().unwrap();
    for (d, (_, zero)) in lists.into_iter().zip(kinds) {
        with(&t, |cx| {
            // `null` in the places `nulls`, or everywhere else.
            let mut make = |cap: usize, inverted: bool, null_at: Option<usize>| {
                let part = |i| match (Some(i) == null_at) != inverted {
                    true => F::Null,
                    false => F::S(zero),
                };
                list_cap(cx, d, cap, (0..n).map(part).collect())
            };
            let zeros = make(n, false, None);
            let nulls = make(n, true, None);
            ascending(&NoBodies, &[obj(&nulls), obj(&zeros)]);
            for i in (0..n).step_by(step).chain([n - 1]) {
                let null = make(n, false, Some(i));
                // More capacity: the bitmap lies elsewhere.
                let null2 = make(n + 77, false, Some(i));
                same(&NoBodies, obj(&null), obj(&null2), true);
                ascending(&NoBodies, &[obj(&null), obj(&zeros)]);
                assert_ne!(h(&NoBodies, obj(&null)), h(&NoBodies, obj(&zeros)));
                let zero = make(n + 77, true, Some(i));
                ascending(&NoBodies, &[obj(&nulls), obj(&zero)]);
                assert_ne!(h(&NoBodies, obj(&nulls)), h(&NoBodies, obj(&zero)));
                // The same place in the word before or after.
                let j = if i >= 64 { i - 64 } else { i + 64 };
                if j < n {
                    let moved = make(n, false, Some(j));
                    let (first, second) = if i < j {
                        (&null, &moved)
                    } else {
                        (&moved, &null)
                    };
                    ascending(&NoBodies, &[obj(first), obj(second)]);
                }
            }
        });
    }
}

/// The rule the word-wise passes rest on: a scalar without a value has
/// zero bytes. A writer that breaks it is found by the first comparison in
/// a debug build.
#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "broke the layout")]
fn a_null_field_with_other_bytes_is_found_in_debug_builds() {
    let mut b = DescBuilder::new();
    let r = b.add(
        "{ x: int? }",
        record(vec![FieldDecl::new("x", TyRef::nullable(DescId::INT))]),
    );
    let t = b.build().unwrap();
    with(&t, |cx| {
        let x = fields(cx, r, vec![F::Null]);
        let y = fields(cx, r, vec![F::Null]);
        same(&NoBodies, obj(&x), obj(&y), false);
        // SAFETY: the object is live and 24 bytes long: its header, then
        // the 8-aligned word of its one field. Nothing else reads it now.
        unsafe {
            let field = x.val().as_ptr().as_ptr().cast::<u8>().add(HEADER_SIZE);
            field.cast::<u64>().write(1);
        }
        let _ = cmp::eq(&NoBodies, obj(&x), obj(&y));
    });
}

#[test]
fn rows_6_3_5() {
    let mut b = DescBuilder::new();
    let id = b.add(
        "id<User>",
        Kind::Id {
            table: "users".into(),
            key: IdKey::Generated,
        },
    );
    let row = |table: &str| Kind::Record {
        fields: vec![
            FieldDecl::new("id", TyRef::of(id)),
            FieldDecl::new("name", TyRef::of(DescId::STR)),
        ]
        .into(),
        row_of: Some(table.into()),
    };
    let user = b.add("User", row("users"));
    let other_table = b.add("Admin", row("admins"));
    let t = b.build().unwrap();
    with(&t, |cx| {
        let key = Scalar::Uuid(Uuid(42));
        let n1 = s(cx, "Ada");
        let n2 = s(cx, "Ada");
        let n3 = s(cx, "Grace");
        let a = fields(cx, user, vec![F::S(key), F::O(n1)]);
        let b2 = fields(cx, user, vec![F::S(key), F::O(n2)]);
        let c = fields(cx, user, vec![F::S(key), F::O(n3)]);
        // Two loads of one row with equal stored fields are equal; a
        // changed field makes them unequal although the `id` is the same.
        same(&NoBodies, obj(&a), obj(&b2), false);
        differ(&NoBodies, obj(&a), obj(&c));
        let n4 = s(cx, "Ada");
        let d = fields(cx, other_table, vec![F::S(key), F::O(n4)]);
        assert_eq!(
            cmp::eq(&NoBodies, obj(&a), obj(&d)),
            Err(CmpError::Mismatch)
        );
    });
}

/// Two declared error types with one name, as two modules may declare.
fn error_table() -> (DescTable, [DescId; 3], DescId) {
    let mut b = DescBuilder::new();
    let err = |status| Kind::Error {
        status,
        fields: vec![FieldDecl::new("what", TyRef::of(DescId::STR))].into(),
        default_message: "not found".into(),
    };
    let nf1 = b.add("NotFound", err(404));
    let nf2 = b.add("NotFound", err(404));
    let gone = b.add("Gone", err(410));
    let errors = b.add("[Error]", list_of(TyRef::of(DescId::ERROR)));
    (b.build().unwrap(), [nf1, nf2, gone], errors)
}

#[test]
fn errors_sfi_16() {
    let (t, [nf1, nf2, gone], errors) = error_table();
    with(&t, |cx| {
        fn mk<'r>(cx: &mut NativeCx<'_, 'r>, d: DescId, w: &str) -> Owned<'r> {
            let w = s(cx, w);
            fields(cx, d, vec![F::O(w)])
        }
        let a = mk(cx, nf1, "user");
        let a2 = mk(cx, nf1, "user");
        let a3 = mk(cx, nf1, "order");
        let b = mk(cx, nf2, "user");
        let g = mk(cx, gone, "user");
        same(&NoBodies, obj(&a), obj(&a2), false);
        differ(&NoBodies, obj(&a), obj(&a3));
        // Same name, status and fields, another declaration: not equal.
        differ(&NoBodies, obj(&a), obj(&b));
        differ(&NoBodies, obj(&a), obj(&g));
        assert_eq!(
            cmp::cmp(&NoBodies, obj(&a), obj(&a2)),
            Err(CmpError::NotOrdered { desc: nf1 })
        );
        // Values of static type `Error`, in a list.
        let l1 = list(cx, errors, vec![F::O(a.clone()), F::O(b.clone())]);
        let l2 = list(cx, errors, vec![F::O(a2.clone()), F::O(b.clone())]);
        let l3 = list(cx, errors, vec![F::O(b.clone()), F::O(a.clone())]);
        same(&NoBodies, obj(&l1), obj(&l2), false);
        differ(&NoBodies, obj(&l1), obj(&l3));
    });
}

/// An error type with a field that is not data: an open point of the
/// specification (SFI-119). Until it is settled such a pair is refused
/// when it is read, and only then: a part that both sides share, or a
/// difference before it, answers first. The hash reads every part.
#[test]
fn an_error_holding_a_function_is_refused_when_read() {
    let mut b = DescBuilder::new();
    let f = b.add(
        "() -> int",
        Kind::Function {
            params: Box::new([]),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let env = b.add(
        "λ1",
        Kind::Closure {
            function: f,
            captures: Box::new([]),
        },
    );
    let odd = b.add(
        "Odd",
        Kind::Error {
            status: 400,
            fields: vec![FieldDecl::new("f", TyRef::of(f))].into(),
            default_message: "odd".into(),
        },
    );
    let errors = b.add("[Error]", list_of(TyRef::of(DescId::ERROR)));
    let t = b.build().unwrap();
    with(&t, |cx| {
        let d = &cx.descs()[env];
        let c = NewObj::closure(cx, d, 0).unwrap().finish().unwrap();
        let x = fields(cx, odd, vec![F::O(c.clone())]);
        let copy = fields(cx, odd, vec![F::O(c)]);
        let not = CmpError::NotData { desc: odd };
        assert_eq!(cmp::eq(&NoBodies, obj(&x), obj(&x)), Err(not));
        let one = list(cx, errors, vec![F::O(x.clone())]);
        let shares = list(cx, errors, vec![F::O(x.clone())]);
        let copies = list(cx, errors, vec![F::O(copy)]);
        let longer = list(cx, errors, vec![F::O(x.clone()), F::O(x)]);
        assert_eq!(cmp::eq(&NoBodies, obj(&one), obj(&shares)), Ok(true));
        assert_eq!(cmp::eq(&NoBodies, obj(&one), obj(&copies)), Err(not));
        assert_eq!(cmp::eq(&NoBodies, obj(&one), obj(&longer)), Ok(false));
        let mut sink = DefaultHasher::new();
        assert_eq!(cmp::hash(&NoBodies, obj(&one), &mut sink), Err(not));
    });
}

#[test]
fn nullable_6_3_2() {
    same(&NoBodies, Item::Null, Item::Null, true);
    differ(&NoBodies, Item::Null, sc(Scalar::Int(0)));
    ascending(&NoBodies, &[Item::Null, sc(Scalar::Int(i64::MIN))]);
    ascending(
        &NoBodies,
        &[Item::Null, sc(Scalar::Float(f64::NEG_INFINITY))],
    );
    let t = DescBuilder::new().build().unwrap();
    with(&t, |cx| {
        let e = s(cx, "");
        ascending(&NoBodies, &[Item::Null, obj(&e)]);
        assert_ne!(h(&NoBodies, Item::Null), h(&NoBodies, sc(Scalar::Int(0))));
    });
}

/// Answers equality of owner-bodied values with a fixed verdict and
/// counts the calls, to show they reach the owning module.
struct Owner {
    equal: bool,
    calls: core::cell::Cell<u32>,
}

impl Bodies for Owner {
    fn next_entry<'v>(&'v self, _: Val<'v>, _: &mut MapCursor) -> Option<(Item<'v>, Item<'v>)> {
        None
    }
    fn eq_owned<'v>(&'v self, _: Val<'v>, _: Val<'v>) -> Option<bool> {
        self.calls.set(self.calls.get() + 1);
        Some(self.equal)
    }
    fn hash_owned(&self, _: Val<'_>, h: &mut dyn Hasher) -> bool {
        h.write_u8(7);
        true
    }
}

#[test]
fn json_html_and_opaque_6_3_2() {
    let mut b = DescBuilder::new();
    let path = b.add(
        "Path",
        Kind::Opaque {
            class: OpaqueClass::Data {
                encodable: true,
                constant_time: false,
            },
        },
    );
    let password = b.add(
        "Password",
        Kind::Opaque {
            class: OpaqueClass::Data {
                encodable: false,
                constant_time: true,
            },
        },
    );
    let t = b.build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    // Objects of each type with empty bodies: only their owners read them.
    let mut objs = Vec::new();
    for d in [DescId::JSON, DescId::HTML, path, password] {
        let pair = (
            owner_object(&mut cx, &t[d]).unwrap(),
            owner_object(&mut cx, &t[d]).unwrap(),
        );
        objs.push((d, pair));
    }
    for (d, (x, y)) in objs.iter().map(|(d, o)| (*d, (o.0.val(), o.1.val()))) {
        let yes = Owner {
            equal: true,
            calls: Default::default(),
        };
        let no = Owner {
            equal: false,
            calls: Default::default(),
        };
        assert_eq!(cmp::eq(&yes, Item::Obj(x), Item::Obj(y)), Ok(true));
        assert_eq!(cmp::eq(&no, Item::Obj(x), Item::Obj(y)), Ok(false));
        assert_eq!(yes.calls.get() + no.calls.get(), 2, "{}", t[d].name());
        assert_eq!(h(&yes, Item::Obj(x)), h(&yes, Item::Obj(y)));
        assert_eq!(
            cmp::eq(&NoBodies, Item::Obj(x), Item::Obj(y)),
            Err(CmpError::NoBody { desc: d })
        );
        assert_eq!(
            cmp::cmp(&yes, Item::Obj(x), Item::Obj(y)),
            Err(CmpError::NotOrdered { desc: d })
        );
        // One object is equal to itself without asking its owner.
        assert_eq!(cmp::eq(&NoBodies, Item::Obj(x), Item::Obj(x)), Ok(true));
    }
}

#[test]
fn secret_6_3_2() {
    let t = DescBuilder::new().build().unwrap();
    with(&t, |cx| {
        let a = text(cx, DescId::SECRET, b"hunter2");
        let a2 = text(cx, DescId::SECRET, b"hunter2");
        let b = text(cx, DescId::SECRET, b"hunter3");
        let c = text(cx, DescId::SECRET, b"hunter22");
        same(&NoBodies, obj(&a), obj(&a2), false);
        differ(&NoBodies, obj(&a), obj(&b));
        differ(&NoBodies, obj(&a), obj(&c));
        assert_eq!(
            cmp::cmp(&NoBodies, obj(&a), obj(&a2)),
            Err(CmpError::NotOrdered {
                desc: DescId::SECRET
            })
        );
        // A secret's hash says nothing about its text.
        assert_eq!(h(&NoBodies, obj(&a)), h(&NoBodies, obj(&b)));
    });
}

// ── §6.3(1), §6.1 and §6.3(3): what has no comparison ──────────────────────

#[test]
fn operands_of_two_types_6_3_1() {
    let pairs = [
        (Scalar::Int(1), Scalar::Float(1.0)),
        (Scalar::Int(1), Scalar::Time(Time(1))),
        (Scalar::Int(1), Scalar::Duration(Duration(1))),
        (Scalar::Date(Date(1)), Scalar::Time(Time(1))),
        (Scalar::Enum(1), Scalar::Int(1)),
        (Scalar::Decimal(Decimal(1)), Scalar::Int(1)),
        (Scalar::Uuid(Uuid(1)), Scalar::Decimal(Decimal(1))),
        (Scalar::Bool(true), Scalar::Int(1)),
    ];
    for (a, b) in pairs {
        assert_eq!(cmp::eq(&NoBodies, sc(a), sc(b)), Err(CmpError::Mismatch));
        assert_eq!(cmp::cmp(&NoBodies, sc(b), sc(a)), Err(CmpError::Mismatch));
        assert_eq!(cmp::scalar_eq(a, b), Err(CmpError::Mismatch));
    }
    let t = DescBuilder::new().build().unwrap();
    with(&t, |cx| {
        let st = s(cx, "a");
        let by = text(cx, DescId::BYTES, b"a");
        assert_eq!(
            cmp::eq(&NoBodies, obj(&st), obj(&by)),
            Err(CmpError::Mismatch)
        );
        assert_eq!(
            cmp::eq(&NoBodies, obj(&st), sc(Scalar::Int(1))),
            Err(CmpError::Mismatch)
        );
    });
}

#[test]
fn functions_6_1() {
    let mut b = DescBuilder::new();
    let f = b.add(
        "() -> int",
        Kind::Function {
            params: Box::new([]),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let env = b.add(
        "λ1",
        Kind::Closure {
            function: f,
            captures: Box::new([]),
        },
    );
    let holder = b.add(
        "{ f: () -> int }",
        record(vec![FieldDecl::new("f", TyRef::of(f))]),
    );
    let t = b.build().unwrap();
    assert!(!t[holder].hashable());
    with(&t, |cx| {
        let d = &cx.descs()[env];
        let c = NewObj::closure(cx, d, 0).unwrap().finish().unwrap();
        let c2 = NewObj::closure(cx, d, 0).unwrap().finish().unwrap();
        let r = fields(cx, holder, vec![F::O(c.clone())]);
        for (x, d) in [(&c, env), (&r, holder)] {
            let not = Err(CmpError::NotData { desc: d });
            assert_eq!(cmp::eq(&NoBodies, obj(x), obj(x)), not);
            assert_eq!(
                cmp::cmp(&NoBodies, obj(x), obj(x)),
                not.map(|_| Ordering::Equal)
            );
            assert_eq!(cmp::eq(&NoBodies, Item::Null, obj(x)), not);
            let mut sink = DefaultHasher::new();
            assert_eq!(cmp::hash(&NoBodies, obj(x), &mut sink), not.map(|_| ()));
        }
        assert_eq!(
            cmp::eq(&NoBodies, obj(&c), obj(&c2)),
            Err(CmpError::NotData { desc: env })
        );
    });
}

/// What a handle of these tests holds.
struct Nothing;

impl Resource for Nothing {
    fn close(self: Box<Self>) {}
}

/// `Socket`, `stream<int>`, `query<int>` and `[Socket]`.
fn handle_table() -> (DescTable, [DescId; 4]) {
    let mut b = DescBuilder::new();
    let socket = b.add(
        "Socket",
        Kind::Opaque {
            class: OpaqueClass::Handle,
        },
    );
    let stream = b.add(
        "stream<int>",
        Kind::Stream {
            item: TyRef::of(DescId::INT),
        },
    );
    let query = b.add(
        "query<int>",
        Kind::Query {
            row: TyRef::of(DescId::INT),
        },
    );
    let held = b.add("[Socket]", list_of(TyRef::of(socket)));
    (b.build().unwrap(), [socket, stream, query, held])
}

#[test]
fn handles_streams_and_queries_6_1() {
    let (t, [socket, stream, query, held]) = handle_table();
    let region = Region::new();
    let handles = RegionHost::new(&region, &t);
    let mut host = RegionHost::new(&region, &t);
    let mut cx = host.cx();
    for d in [socket, stream, query] {
        assert!(!t[d].hashable());
        let mut make = || {
            if d == query {
                owner_object(&mut cx, &t[d]).expect("a query's body is its module's")
            } else {
                handle::new_object(&handles, &t[d], Box::new(Nothing)).expect("a handle")
            }
        };
        let (x, y) = (make(), make());
        let not = Err(CmpError::NotData { desc: d });
        // Not even an object with itself, nor with `null`.
        assert_eq!(cmp::eq(&NoBodies, obj(&x), obj(&x)), not);
        assert_eq!(cmp::eq(&NoBodies, obj(&x), obj(&y)), not);
        assert_eq!(cmp::eq(&NoBodies, obj(&x), Item::Null), not);
        assert_eq!(
            cmp::cmp(&NoBodies, obj(&x), obj(&y)),
            not.map(|_| Ordering::Equal)
        );
        let mut sink = DefaultHasher::new();
        assert_eq!(cmp::hash(&NoBodies, obj(&x), &mut sink), not.map(|_| ()));
    }
    // A list of handles is not data either (§6.1(1)).
    let s1 = handle::new_object(&handles, &t[socket], Box::new(Nothing)).unwrap();
    let l = list(&mut cx, held, vec![F::O(s1)]);
    assert_eq!(
        cmp::eq(&NoBodies, obj(&l), obj(&l)),
        Err(CmpError::NotData { desc: held })
    );
    drop(l);
    assert_eq!(region.open_handles(), 0, "each handle was closed");
}

/// `owner_object` makes no object whose body this crate reads: releasing
/// one that was made without that body would free its neighbours' memory.
#[test]
fn an_object_with_an_empty_body_is_no_handle_and_no_map() {
    let (t, [socket, stream, query, held]) = handle_table();
    let (maps, m, _) = map_table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t);
    let mut cx = host.cx();
    for d in [socket, stream, held, DescId::STR, DescId::INT] {
        assert_eq!(
            owner_object(&mut cx, &t[d]).unwrap_err(),
            WriteError::WrongBody,
            "{}",
            t[d].name()
        );
    }
    let map_region = Region::new();
    let mut map_host = RegionHost::new(&map_region, &maps);
    assert_eq!(
        owner_object(&mut map_host.cx(), &maps[m]).unwrap_err(),
        WriteError::WrongBody
    );
    // The ones it does make are released without touching what lies next
    // to them.
    for d in [DescId::JSON, DescId::HTML, query] {
        let before = s(&mut cx, "before");
        let x = owner_object(&mut cx, &t[d]).unwrap();
        let after = s(&mut cx, "after");
        drop(x);
        assert_eq!(before.val().count(), 1);
        assert_eq!(after.val().count(), 1);
        assert_eq!(before.val().bytes(), Some(&b"before"[..]));
        assert_eq!(after.val().bytes(), Some(&b"after"[..]));
    }
}

#[test]
fn order_6_3_3() {
    // Every scalar type is ordered; every object type that is not is
    // refused, `null` against it included.
    let (t, m, _) = map_table();
    let arena = TestArena::new();
    let mut bodies = TestBodies::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let x = bodies.map(&mut cx, &t[m], vec![]).unwrap();
    let not = Err(CmpError::NotOrdered { desc: m });
    assert_eq!(cmp::cmp(&bodies, Item::Null, obj(&x)), not);
    assert_eq!(cmp::cmp(&bodies, obj(&x), Item::Null), not);
    assert_eq!(cmp::cmp(&bodies, obj(&x), obj(&x)), not);
    assert_eq!(cmp::eq(&bodies, Item::Null, obj(&x)), Ok(false));
}

// ── Slot words ─────────────────────────────────────────────────────────────

#[test]
fn slot_words_become_items() {
    let mut b = DescBuilder::new();
    let rec = b.add("{}", record(vec![]));
    let t = b.build().unwrap();
    let w = Word::from_bits;
    let item = |d: DescId, nullable: bool, words: &[Word]| {
        // SAFETY: no reference words here but those of live objects made
        // below, or null.
        unsafe { cmp::slot_item(&t[d], nullable, words) }.map(|i| format!("{i:?}"))
    };
    let m = |d: DescId| Err(CmpError::Malformed { desc: d });
    assert_eq!(
        item(DescId::INT, false, &[w(5)]),
        Ok("Scalar(Int(5))".into())
    );
    assert_eq!(item(DescId::INT, true, &[w(0), w(0)]), Ok("Null".into()));
    assert_eq!(
        item(DescId::INT, true, &[w(5), w(1)]),
        Ok("Scalar(Int(5))".into())
    );
    assert_eq!(item(DescId::INT, true, &[w(5), w(2)]), m(DescId::INT));
    assert_eq!(item(DescId::INT, true, &[w(5)]), m(DescId::INT));
    assert_eq!(item(DescId::INT, false, &[]), m(DescId::INT));
    assert_eq!(item(DescId::BOOL, false, &[w(2)]), m(DescId::BOOL));
    let d = Decimal(-(1 << 70)).to_words();
    assert_eq!(
        item(DescId::DECIMAL, true, &[d[0], d[1], w(1)]),
        Ok(format!(
            "{:?}",
            Item::Scalar(Scalar::Decimal(Decimal(-(1 << 70))))
        ))
    );
    assert_eq!(
        item(DescId::DECIMAL, true, &[w(0), w(0), w(0)]),
        Ok("Null".into())
    );
    assert_eq!(item(DescId::STR, true, &[Word::ZERO]), Ok("Null".into()));
    assert_eq!(item(rec, false, &[Word::ZERO]), m(rec));
    with(&t, |cx| {
        let a = s(cx, "w");
        let a2 = s(cx, "w");
        let words = [a.val().word(), a2.val().word()];
        // SAFETY: both words hold live `str` objects of this arena.
        let (x, y) = unsafe {
            (
                cmp::slot_item(&t[DescId::STR], false, &words[..1]).unwrap(),
                cmp::slot_item(&t[DescId::STR], false, &words[1..]).unwrap(),
            )
        };
        same(&NoBodies, x, y, true);
    });
}

// ── Depth, sharing and the helpers ─────────────────────────────────────────

/// Nesting far deeper than a recursive walk could survive on a test
/// thread's stack: the walks keep their stack on the heap.
#[test]
fn values_nested_a_hundred_thousand_deep() {
    let depth: usize = if cfg!(miri) { 40 } else { 100_000 };
    let mut b = DescBuilder::new();
    let node = b.reserve("Node");
    b.define(
        node,
        record(vec![
            FieldDecl::new("v", TyRef::of(DescId::INT)),
            FieldDecl::new("next", TyRef::nullable(node)),
        ]),
    )
    .unwrap();
    let li = b.reserve("L");
    b.define(li, list_of(TyRef::of(li))).unwrap();
    let t = b.build().unwrap();
    with(&t, |cx| {
        fn chain<'r>(
            cx: &mut NativeCx<'_, 'r>,
            node: DescId,
            depth: usize,
            bottom: i64,
        ) -> Owned<'r> {
            let mut next: Option<Owned<'r>> = None;
            for i in 0..depth {
                let v = if i == 0 { bottom } else { i as i64 };
                let tail = match next.take() {
                    Some(n) => F::O(n),
                    None => F::Null,
                };
                next = Some(fields(cx, node, vec![F::S(Scalar::Int(v)), tail]));
            }
            next.expect("at least one node")
        }
        let a = chain(cx, node, depth, 0);
        let b2 = chain(cx, node, depth, 0);
        let c = chain(cx, node, depth, 1);
        same(&NoBodies, obj(&a), obj(&b2), false);
        differ(&NoBodies, obj(&a), obj(&c));

        fn nest<'r>(cx: &mut NativeCx<'_, 'r>, li: DescId, depth: usize, extra: bool) -> Owned<'r> {
            let mut l = list(cx, li, vec![]);
            if extra {
                let e = list(cx, li, vec![]);
                l = list(cx, li, vec![F::O(e)]);
            }
            for _ in 0..depth {
                l = list(cx, li, vec![F::O(l)]);
            }
            l
        }
        let x = nest(cx, li, depth, false);
        let y = nest(cx, li, depth, false);
        let z = nest(cx, li, depth, true);
        same(&NoBodies, obj(&x), obj(&y), true);
        // The deepest difference decides: [[]] after [].
        ascending(&NoBodies, &[obj(&x), obj(&z)]);
    });
}

#[test]
fn one_object_equals_itself_and_shared_parts_are_not_read() {
    let mut b = DescBuilder::new();
    let lf = b.add("[float]", list_of(TyRef::of(DescId::FLOAT)));
    let r = b.add(
        "{ xs: [float], tag: str }",
        record(vec![
            FieldDecl::new("xs", TyRef::of(lf)),
            FieldDecl::new("tag", TyRef::of(DescId::STR)),
        ]),
    );
    let t = b.build().unwrap();
    with(&t, |cx| {
        let nan = list(cx, lf, vec![F::S(Scalar::Float(f64::NAN))]);
        same(&NoBodies, obj(&nan), obj(&nan), true);
        let t1 = s(cx, "a");
        let t2 = s(cx, "b");
        let x = fields(cx, r, vec![F::O(nan.clone()), F::O(t1)]);
        let y = fields(cx, r, vec![F::O(nan.clone()), F::O(t2)]);
        differ(&NoBodies, obj(&x), obj(&y));
        same(&NoBodies, obj(&x), obj(&x), false);
    });
}

#[test]
fn stored_keys_and_faults() {
    let Scalar::Float(z) = cmp::stored_key(Scalar::Float(-0.0)) else {
        panic!("a float")
    };
    assert!(z == 0.0 && z.is_sign_positive());
    let Scalar::Float(n) = cmp::stored_key(Scalar::Float(-f64::NAN)) else {
        panic!("a float")
    };
    assert_eq!(n.to_bits(), (-f64::NAN).to_bits());
    assert_eq!(cmp::stored_key(Scalar::Int(-0)), Scalar::Int(0));
    assert_eq!(cmp::stored_key(Scalar::Float(-1.5)), Scalar::Float(-1.5));

    let f: Fault = CmpError::NotData { desc: DescId(20) }.into();
    assert_eq!(f.kind, FaultKind::Internal);
    for e in [
        CmpError::NotData { desc: DescId(1) },
        CmpError::NotOrdered { desc: DescId(1) },
        CmpError::Mismatch,
        CmpError::NoBody { desc: DescId(1) },
        CmpError::Malformed { desc: DescId(1) },
    ] {
        assert!(!e.to_string().is_empty());
    }
}
