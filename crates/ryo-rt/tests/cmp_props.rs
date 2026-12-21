//! Property tests of T-RT-03 (§6.3): random types, and random values of
//! each.
//!
//! Each case generates a type (nested lists, maps, records with optional
//! and nullable fields, enums with payloads, values of static type `Error`
//! drawn from error types that may share a name), builds its descriptors,
//! and generates a few values from small domains, so that many pairs are
//! equal. Now and then the type is a record or a list with more presence
//! bits than one word holds, and its values are copies of one with a part
//! or two changed. Every value is built twice: once with the type's descriptors and
//! once with a second set that declares every record's fields in reverse
//! order (one type, other descriptors, §5.4(1)). Then, over all the values:
//!
//! - `eq` is reflexive, symmetric and transitive (§6.3(2));
//! - for an ordered type, `cmp` is antisymmetric and transitive, compares
//!   every pair, and answers `Equal` exactly when `eq` holds; for any
//!   other type it refuses (§6.3(3));
//! - two values that `eq` holds equal give equal hashes (§6.3(4));
//! - `eq` and `cmp` give what a separate model of §6.3 gives: strings as
//!   sequences of `char`s, floats through a rank, maps as sets of entries,
//!   errors by declaration (SFI-16's interim reading).

use core::cmp::Ordering;
use core::hash::Hasher;
use std::hash::DefaultHasher;

use proptest::prelude::*;
use proptest::sample::{select, subsequence};
use proptest::test_runner::RngSeed;

use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{Item, NativeCx, NewObj, Value};
use ryo_rt::cmp::testing::TestBodies;
use ryo_rt::cmp::{self, CmpError};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, IdKey, Kind, TyRef};
use ryo_rt::layout::{Date, Decimal, Duration, Scalar, ScalarKind, Time, Uuid};

// ── Generated types ────────────────────────────────────────────────────────

#[derive(Clone, Debug)]
enum Shape {
    Bool,
    Int,
    Decimal,
    Float,
    Str,
    Bytes,
    Time,
    Date,
    Duration,
    Uuid,
    IdInt,
    IdStr,
    Secret,
    Plain(u32),
    List(Box<Use>),
    Map(Box<Use>, Box<Use>),
    Record(Vec<Field>),
    Enum(Vec<Vec<Field>>),
    /// The standard type `Error`, whose values are of these error types.
    Errors(Vec<ErrDecl>),
}

#[derive(Clone, Debug)]
struct Use {
    shape: Shape,
    nullable: bool,
}

#[derive(Clone, Debug)]
struct Field {
    name: String,
    ty: Use,
    optional: bool,
}

#[derive(Clone, Debug)]
struct ErrDecl {
    name: &'static str,
    fields: Vec<Field>,
}

/// Whether a type has the order of §6.3.
fn ordered(s: &Shape) -> bool {
    match s {
        Shape::Bool
        | Shape::Int
        | Shape::Decimal
        | Shape::Float
        | Shape::Str
        | Shape::Bytes
        | Shape::Time
        | Shape::Date
        | Shape::Duration
        | Shape::Uuid
        | Shape::IdInt
        | Shape::IdStr
        | Shape::Plain(_) => true,
        Shape::List(e) => ordered(&e.shape),
        Shape::Secret | Shape::Map(..) | Shape::Record(_) | Shape::Enum(_) | Shape::Errors(_) => {
            false
        }
    }
}

fn ordered_leaf() -> BoxedStrategy<Shape> {
    prop_oneof![
        Just(Shape::Bool),
        Just(Shape::Int),
        Just(Shape::Decimal),
        Just(Shape::Float),
        Just(Shape::Str),
        Just(Shape::Bytes),
        Just(Shape::Time),
        Just(Shape::Date),
        Just(Shape::Duration),
        Just(Shape::Uuid),
        Just(Shape::IdInt),
        Just(Shape::IdStr),
        select(vec![2u32, 3, 300]).prop_map(Shape::Plain),
    ]
    .boxed()
}

fn leaf() -> BoxedStrategy<Shape> {
    prop_oneof![9 => ordered_leaf(), 1 => Just(Shape::Secret)].boxed()
}

fn use_of(s: BoxedStrategy<Shape>) -> BoxedStrategy<Use> {
    (s, prop::bool::weighted(0.3))
        .prop_map(|(shape, nullable)| Use { shape, nullable })
        .boxed()
}

/// An ordered type, for map keys: ordered leaves and lists of them.
fn ordered_shape() -> BoxedStrategy<Shape> {
    ordered_leaf()
        .prop_recursive(2, 4, 1, |inner| {
            use_of(inner).prop_map(|u| Shape::List(Box::new(u)))
        })
        .boxed()
}

/// Up to four fields with distinct names (none reserved by §5.6 or §5.7).
fn fields(u: BoxedStrategy<Use>) -> BoxedStrategy<Vec<Field>> {
    (
        subsequence(vec!["a", "b", "c", "d", "e"], 0..=4),
        prop::collection::vec((u, any::<bool>()), 5),
    )
        .prop_map(|(names, tys)| {
            names
                .into_iter()
                .zip(tys)
                .map(|(name, (ty, optional))| Field {
                    name: name.to_owned(),
                    ty,
                    optional,
                })
                .collect()
        })
        .boxed()
}

fn shape() -> BoxedStrategy<Shape> {
    leaf()
        .prop_recursive(3, 24, 4, |inner| {
            let u = use_of(inner);
            prop_oneof![
                u.clone().prop_map(|e| Shape::List(Box::new(e))),
                (use_of(ordered_shape()), u.clone())
                    .prop_map(|(k, v)| Shape::Map(Box::new(k), Box::new(v))),
                fields(u.clone()).prop_map(Shape::Record),
                prop::collection::vec(fields(u.clone()), 1..=3).prop_map(Shape::Enum),
                prop::collection::vec((select(vec!["Oops", "Gone"]), fields(u)), 1..=3).prop_map(
                    |ds| Shape::Errors(
                        ds.into_iter()
                            .map(|(name, fields)| ErrDecl { name, fields })
                            .collect()
                    )
                ),
            ]
        })
        .boxed()
}

// ── The model ──────────────────────────────────────────────────────────────

/// A value, as the model of §6.3 sees it.
#[derive(Clone, Debug)]
enum M {
    Null,
    Bool(bool),
    Int(i64),
    Dec(i128),
    Float(f64),
    Str(String),
    Bytes(Vec<u8>),
    Time(i64),
    Date(i32),
    Dur(i64),
    Uuid([u8; 16]),
    Enum(u32),
    Secret(String),
    List(Vec<M>),
    /// Entries with keys unique by [`m_eq`].
    Map(Vec<(M, M)>),
    /// Fields by position in the shape; `None` is absent.
    Rec(Vec<Option<M>>),
    Case(usize, Vec<Option<M>>),
    /// An error of the declaration at this position of `Shape::Errors`.
    Err(usize, Vec<Option<M>>),
}

fn fields_eq(a: &[Option<M>], b: &[Option<M>]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|(x, y)| match (x, y) {
            (None, None) => true,
            (Some(x), Some(y)) => m_eq(x, y),
            _ => false,
        })
}

/// Equality as §6.3(2) gives it, written apart from the code under test.
fn m_eq(a: &M, b: &M) -> bool {
    match (a, b) {
        (M::Null, M::Null) => true,
        (M::Bool(x), M::Bool(y)) => x == y,
        (M::Int(x), M::Int(y)) => x == y,
        (M::Dec(x), M::Dec(y)) => x == y,
        // §6.3(2) and §6.6(2).
        (M::Float(x), M::Float(y)) => x == y || (x.is_nan() && y.is_nan()),
        (M::Str(x), M::Str(y)) => x.chars().eq(y.chars()),
        (M::Bytes(x), M::Bytes(y)) => x == y,
        (M::Time(x), M::Time(y)) => x == y,
        (M::Date(x), M::Date(y)) => x == y,
        (M::Dur(x), M::Dur(y)) => x == y,
        (M::Uuid(x), M::Uuid(y)) => x == y,
        (M::Enum(x), M::Enum(y)) => x == y,
        (M::Secret(x), M::Secret(y)) => x == y,
        (M::List(x), M::List(y)) => x.len() == y.len() && x.iter().zip(y).all(|(p, q)| m_eq(p, q)),
        // §6.3(2): as sets of entries.
        (M::Map(x), M::Map(y)) => {
            x.len() == y.len()
                && x.iter()
                    .all(|(k, v)| y.iter().any(|(k2, v2)| m_eq(k, k2) && m_eq(v, v2)))
        }
        (M::Rec(x), M::Rec(y)) => fields_eq(x, y),
        (M::Case(i, x), M::Case(j, y)) => i == j && fields_eq(x, y),
        (M::Err(i, x), M::Err(j, y)) => i == j && fields_eq(x, y),
        _ => false,
    }
}

/// A float's rank in the order of §6.3(2) and §6.6(2).
fn rank(x: f64) -> (u8, f64) {
    if x.is_nan() { (1, 0.0) } else { (0, x + 0.0) }
}

/// Order as §6.3(2) and §6.3(3) give it, `null` included.
fn m_cmp(a: &M, b: &M) -> Ordering {
    match (a, b) {
        (M::Null, M::Null) => Ordering::Equal,
        (M::Null, _) => Ordering::Less,
        (_, M::Null) => Ordering::Greater,
        (M::Bool(x), M::Bool(y)) => x.cmp(y),
        (M::Int(x), M::Int(y)) => x.cmp(y),
        (M::Dec(x), M::Dec(y)) => x.cmp(y),
        (M::Float(x), M::Float(y)) => {
            let ((rx, vx), (ry, vy)) = (rank(*x), rank(*y));
            rx.cmp(&ry).then(vx.total_cmp(&vy))
        }
        // §6.3(2): as sequences of `char`s.
        (M::Str(x), M::Str(y)) => x.chars().cmp(y.chars()),
        (M::Bytes(x), M::Bytes(y)) => x.iter().cmp(y.iter()),
        (M::Time(x), M::Time(y)) => x.cmp(y),
        (M::Date(x), M::Date(y)) => x.cmp(y),
        (M::Dur(x), M::Dur(y)) => x.cmp(y),
        (M::Uuid(x), M::Uuid(y)) => x.iter().cmp(y.iter()),
        (M::Enum(x), M::Enum(y)) => x.cmp(y),
        (M::List(x), M::List(y)) => x
            .iter()
            .zip(y)
            .map(|(p, q)| m_cmp(p, q))
            .find(|o| *o != Ordering::Equal)
            .unwrap_or(x.len().cmp(&y.len())),
        _ => panic!("the model orders only ordered types: {a:?} and {b:?}"),
    }
}

// ── Generated values ───────────────────────────────────────────────────────

fn values_of(u: &Use) -> BoxedStrategy<M> {
    let v = values(&u.shape);
    if u.nullable {
        prop_oneof![1 => Just(M::Null), 3 => v].boxed()
    } else {
        v
    }
}

fn field_values(fs: &[Field]) -> BoxedStrategy<Vec<Option<M>>> {
    let parts: Vec<BoxedStrategy<Option<M>>> = fs.iter().map(field_value).collect();
    parts.boxed()
}

fn field_value(f: &Field) -> BoxedStrategy<Option<M>> {
    let v = values_of(&f.ty);
    if f.optional {
        prop_oneof![1 => Just(None), 3 => v.prop_map(Some)].boxed()
    } else {
        v.prop_map(Some).boxed()
    }
}

fn values(s: &Shape) -> BoxedStrategy<M> {
    match s {
        Shape::Bool => any::<bool>().prop_map(M::Bool).boxed(),
        Shape::Int | Shape::IdInt => select(vec![i64::MIN, -1, 0, 1, 7, i64::MAX])
            .prop_map(M::Int)
            .boxed(),
        Shape::Decimal => select(vec![
            i128::MIN,
            -(1 << 64),
            -1,
            0,
            1,
            (1 << 64) - 1,
            1 << 64,
            1_000_000_000_000_000_000,
            i128::MAX,
        ])
        .prop_map(M::Dec)
        .boxed(),
        Shape::Float => select(vec![
            f64::NAN,
            -f64::NAN,
            f64::from_bits(0x7ff0_0000_0000_0001),
            -0.0,
            0.0,
            5e-324,
            -1.0,
            1.0,
            f64::MAX,
            f64::INFINITY,
            f64::NEG_INFINITY,
        ])
        .prop_map(M::Float)
        .boxed(),
        Shape::Str | Shape::IdStr => prop::collection::vec(
            select(vec![
                'a',
                'b',
                'z',
                'é',
                '\u{7ff}',
                '\u{800}',
                '\u{ffff}',
                '\u{10000}',
                '\u{10ffff}',
            ]),
            0..=3,
        )
        .prop_map(|cs| M::Str(cs.into_iter().collect()))
        .boxed(),
        Shape::Bytes => prop::collection::vec(select(vec![0u8, 1, 0x7f, 0x80, 0xff]), 0..=3)
            .prop_map(M::Bytes)
            .boxed(),
        Shape::Time => select(vec![Time::MIN.0, -1, 0, 1, Time::MAX.0])
            .prop_map(M::Time)
            .boxed(),
        Shape::Date => select(vec![Date::MIN.0, -1, 0, 1, Date::MAX.0])
            .prop_map(M::Date)
            .boxed(),
        Shape::Duration => select(vec![i64::MIN, -1, 0, 1, i64::MAX])
            .prop_map(M::Dur)
            .boxed(),
        Shape::Uuid => (
            select(vec![0u8, 0x7f, 0x80, 0xff]),
            select(vec![0u8, 1, 0xff]),
        )
            .prop_map(|(first, last)| {
                let mut b = [0u8; 16];
                b[0] = first;
                b[15] = last;
                M::Uuid(b)
            })
            .boxed(),
        Shape::Secret => select(vec!["", "pw", "pW", "pw2"])
            .prop_map(|s| M::Secret(s.to_owned()))
            .boxed(),
        Shape::Plain(n) if *n > 3 => select(vec![0u32, 1, 255, 256, n - 1])
            .prop_map(M::Enum)
            .boxed(),
        Shape::Plain(n) => (0..*n).prop_map(M::Enum).boxed(),
        Shape::List(e) => prop::collection::vec(values_of(e), 0..=3)
            .prop_map(M::List)
            .boxed(),
        Shape::Map(k, v) => prop::collection::vec((values_of(k), values_of(v)), 0..=3)
            .prop_map(|entries| {
                // Later entries replace earlier ones with an equal key.
                let mut kept: Vec<(M, M)> = Vec::new();
                for (k, v) in entries {
                    kept.retain(|(k2, _)| !m_eq(k2, &k));
                    kept.push((k, v));
                }
                M::Map(kept)
            })
            .boxed(),
        Shape::Record(fs) => field_values(fs).prop_map(M::Rec).boxed(),
        Shape::Enum(cases) => {
            let per: Vec<BoxedStrategy<M>> = cases
                .iter()
                .enumerate()
                .map(|(i, fs)| field_values(fs).prop_map(move |v| M::Case(i, v)).boxed())
                .collect();
            (0..per.len())
                .prop_flat_map(move |i| per[i].clone())
                .boxed()
        }
        Shape::Errors(decls) => {
            let per: Vec<BoxedStrategy<M>> = decls
                .iter()
                .enumerate()
                .map(|(i, d)| {
                    field_values(&d.fields)
                        .prop_map(move |v| M::Err(i, v))
                        .boxed()
                })
                .collect();
            (0..per.len())
                .prop_flat_map(move |i| per[i].clone())
                .boxed()
        }
    }
}

// ── Descriptors for a shape ────────────────────────────────────────────────

/// A shape with its descriptors: `[d, twin]` where the twin declares every
/// record's fields in reverse order (and uses the twins of its parts).
#[derive(Debug)]
enum T {
    Scalar(DescId),
    Text(DescId),
    List([DescId; 2], Box<U>),
    Map([DescId; 2], Box<U>, Box<U>),
    Record([DescId; 2], Vec<(U, bool)>),
    Enum(Vec<(DescId, Vec<(U, bool)>)>),
    Errors(Vec<(DescId, Vec<(U, bool)>)>),
}

#[derive(Debug)]
struct U {
    t: T,
    nullable: bool,
}

fn reg_use(b: &mut DescBuilder, u: &Use) -> (U, [TyRef; 2]) {
    let (t, [d, twin]) = reg(b, &u.shape);
    let r = |desc| TyRef {
        desc,
        nullable: u.nullable,
    };
    (
        U {
            t,
            nullable: u.nullable,
        },
        [r(d), r(twin)],
    )
}

fn reg_fields(b: &mut DescBuilder, fs: &[Field]) -> (Vec<(U, bool)>, [Vec<FieldDecl>; 2]) {
    let mut us = Vec::new();
    let mut decls = [Vec::new(), Vec::new()];
    for f in fs {
        let (u, [o, t]) = reg_use(b, &f.ty);
        let decl = |ty| FieldDecl {
            name: f.name.as_str().into(),
            ty,
            optional: f.optional,
        };
        decls[0].push(decl(o));
        decls[1].push(decl(t));
        us.push((u, f.optional));
    }
    decls[1].reverse();
    (us, decls)
}

fn reg(b: &mut DescBuilder, s: &Shape) -> (T, [DescId; 2]) {
    let one = |d: DescId| [d, d];
    match s {
        Shape::Bool => (T::Scalar(DescId::BOOL), one(DescId::BOOL)),
        Shape::Int => (T::Scalar(DescId::INT), one(DescId::INT)),
        Shape::Decimal => (T::Scalar(DescId::DECIMAL), one(DescId::DECIMAL)),
        Shape::Float => (T::Scalar(DescId::FLOAT), one(DescId::FLOAT)),
        Shape::Time => (T::Scalar(DescId::TIME), one(DescId::TIME)),
        Shape::Date => (T::Scalar(DescId::DATE), one(DescId::DATE)),
        Shape::Duration => (T::Scalar(DescId::DURATION), one(DescId::DURATION)),
        Shape::Str => (T::Text(DescId::STR), one(DescId::STR)),
        Shape::Bytes => (T::Text(DescId::BYTES), one(DescId::BYTES)),
        Shape::Secret => (T::Text(DescId::SECRET), one(DescId::SECRET)),
        Shape::Uuid | Shape::IdInt | Shape::IdStr => {
            let key = match s {
                Shape::Uuid => IdKey::Generated,
                Shape::IdInt => IdKey::Declared(DescId::INT),
                _ => IdKey::Declared(DescId::STR),
            };
            let d = b.add(
                "id<T>",
                Kind::Id {
                    table: "t".into(),
                    key,
                },
            );
            let t = if matches!(s, Shape::IdStr) {
                T::Text(DescId::STR)
            } else {
                T::Scalar(d)
            };
            (t, one(d))
        }
        Shape::Plain(n) => {
            let d = b.add(
                "P",
                Kind::PlainEnum {
                    cases: (0..*n).map(|i| format!("c{i}").into()).collect(),
                },
            );
            (T::Scalar(d), one(d))
        }
        Shape::List(e) => {
            let (u, [o, t]) = reg_use(b, e);
            let d = [
                b.add("[T]", Kind::List { elem: o }),
                b.add("[T]'", Kind::List { elem: t }),
            ];
            (T::List(d, Box::new(u)), d)
        }
        Shape::Map(k, v) => {
            let (ku, [ko, kt]) = reg_use(b, k);
            let (vu, [vo, vt]) = reg_use(b, v);
            let d = [
                b.add("map", Kind::Map { key: ko, value: vo }),
                b.add("map'", Kind::Map { key: kt, value: vt }),
            ];
            (T::Map(d, Box::new(ku), Box::new(vu)), d)
        }
        Shape::Record(fs) => {
            let (us, [o, t]) = reg_fields(b, fs);
            let d = [
                b.add(
                    "R",
                    Kind::Record {
                        fields: o.into(),
                        row_of: None,
                    },
                ),
                b.add(
                    "R'",
                    Kind::Record {
                        fields: t.into(),
                        row_of: None,
                    },
                ),
            ];
            (T::Record(d, us), d)
        }
        Shape::Enum(cases) => {
            let e = b.reserve("E");
            let mut ids = Vec::new();
            let mut cs = Vec::new();
            for (i, fs) in cases.iter().enumerate() {
                let (us, [o, _]) = reg_fields(b, fs);
                let c = b.add(
                    format!("E.c{i}"),
                    Kind::Case {
                        parent: e,
                        index: i as u32,
                        fields: o.into(),
                    },
                );
                ids.push(c);
                cs.push((c, us));
            }
            b.define(e, Kind::Enum { cases: ids.into() }).unwrap();
            (T::Enum(cs), one(e))
        }
        Shape::Errors(decls) => {
            let mut ds = Vec::new();
            for (i, decl) in decls.iter().enumerate() {
                let (us, [o, _]) = reg_fields(b, &decl.fields);
                let d = b.add(
                    decl.name,
                    Kind::Error {
                        status: 400 + i as u16,
                        fields: o.into(),
                        default_message: "failed".into(),
                    },
                );
                ds.push((d, us));
            }
            (T::Errors(ds), one(DescId::ERROR))
        }
    }
}

// ── Building values ────────────────────────────────────────────────────────

fn scalar(m: &M, kind: ScalarKind) -> Scalar {
    let s = match *m {
        M::Bool(v) => Scalar::Bool(v),
        M::Int(v) => Scalar::Int(v),
        M::Dec(v) => Scalar::Decimal(Decimal(v)),
        M::Float(v) => Scalar::Float(v),
        M::Time(v) => Scalar::Time(Time(v)),
        M::Date(v) => Scalar::Date(Date(v)),
        M::Dur(v) => Scalar::Duration(Duration(v)),
        M::Uuid(v) => Scalar::Uuid(Uuid::from_bytes(v)),
        M::Enum(v) => Scalar::Enum(v),
        _ => panic!("not a scalar: {m:?}"),
    };
    assert!(s.is_of(kind), "{s:?} is not a {kind:?}");
    s
}

fn build_fields<'r>(
    cx: &mut NativeCx<'_, 'r>,
    bodies: &mut TestBodies<'r>,
    desc: DescId,
    us: &[(U, bool)],
    ms: &[Option<M>],
    reversed: bool,
    twin: bool,
) -> Value<'r> {
    let d = &cx.descs()[desc];
    let mut parts = Vec::with_capacity(us.len());
    for ((u, _), m) in us.iter().zip(ms) {
        parts.push(m.as_ref().map(|m| build(cx, bodies, u, m, twin)));
    }
    let mut o = NewObj::fields(cx, d).unwrap();
    let n = us.len();
    for (j, part) in parts.into_iter().enumerate() {
        let i = if reversed { n - 1 - j } else { j };
        match part {
            None => o.set_absent(i),
            Some(Value::Null) => o.set_null(i),
            Some(Value::Scalar(s)) => o.set_scalar(i, s),
            Some(Value::Obj(x)) => o.set(i, x),
            Some(Value::Void) => unreachable!(),
        }
        .unwrap();
    }
    Value::Obj(o.finish().unwrap())
}

fn build<'r>(
    cx: &mut NativeCx<'_, 'r>,
    bodies: &mut TestBodies<'r>,
    u: &U,
    m: &M,
    twin: bool,
) -> Value<'r> {
    if let M::Null = m {
        assert!(u.nullable);
        return Value::Null;
    }
    let pick = |d: &[DescId; 2]| d[usize::from(twin)];
    match &u.t {
        T::Scalar(d) => {
            let kind = cx.descs()[*d].scalar().unwrap();
            Value::Scalar(scalar(m, kind))
        }
        T::Text(d) => {
            let bytes: &[u8] = match m {
                M::Str(s) | M::Secret(s) => s.as_bytes(),
                M::Bytes(b) => b,
                _ => panic!("not text: {m:?}"),
            };
            let desc = &cx.descs()[*d];
            Value::Obj(NewObj::byte_string(cx, desc, bytes).unwrap())
        }
        T::List(d, e) => {
            let M::List(items) = m else { panic!() };
            let built: Vec<Value<'r>> = items
                .iter()
                .map(|x| build(cx, bodies, e, x, twin))
                .collect();
            let desc = &cx.descs()[pick(d)];
            let mut o = NewObj::list(cx, desc, built.len()).unwrap();
            for v in built {
                match v {
                    Value::Null => o.push_null(),
                    Value::Scalar(s) => o.push_scalar(s),
                    Value::Obj(x) => o.push(x),
                    Value::Void => unreachable!(),
                }
                .unwrap();
            }
            Value::Obj(o.finish().unwrap())
        }
        T::Map(d, k, v) => {
            let M::Map(entries) = m else { panic!() };
            let built: Vec<(Value<'r>, Value<'r>)> = entries
                .iter()
                .map(|(km, vm)| {
                    (
                        build(cx, bodies, k, km, twin),
                        build(cx, bodies, v, vm, twin),
                    )
                })
                .collect();
            let desc = &cx.descs()[pick(d)];
            Value::Obj(bodies.map(cx, desc, built).unwrap())
        }
        T::Record(d, us) => {
            let M::Rec(ms) = m else { panic!() };
            build_fields(cx, bodies, pick(d), us, ms, twin, twin)
        }
        T::Enum(cases) => {
            let M::Case(i, ms) = m else { panic!() };
            build_fields(cx, bodies, cases[*i].0, &cases[*i].1, ms, false, twin)
        }
        T::Errors(decls) => {
            let M::Err(i, ms) = m else { panic!() };
            build_fields(cx, bodies, decls[*i].0, &decls[*i].1, ms, false, twin)
        }
    }
}

fn item<'a>(v: &'a Value<'_>) -> Item<'a> {
    match v {
        Value::Void | Value::Null => Item::Null,
        Value::Scalar(s) => Item::Scalar(*s),
        Value::Obj(o) => Item::Obj(o.val()),
    }
}

// ── The properties ─────────────────────────────────────────────────────────

fn case() -> BoxedStrategy<(Use, Vec<M>)> {
    let any_type = use_of(shape()).prop_flat_map(|u| {
        let v = prop::collection::vec(values_of(&u), 2..=5);
        (Just(u), v)
    });
    prop_oneof![14 => any_type, 1 => wide_record(), 1 => long_list()].boxed()
}

/// A record whose presence bits, two for a scalar field `f?: T?`, fill the
/// header's 32, a further word, and part of a third.
fn wide_record() -> BoxedStrategy<(Use, Vec<M>)> {
    let field = (
        leaf(),
        prop::bool::weighted(0.95),
        prop::bool::weighted(0.95),
    );
    prop::collection::vec(field, 64..=80)
        .prop_flat_map(|tys| {
            let fs: Vec<Field> = tys
                .into_iter()
                .enumerate()
                .map(|(i, (shape, nullable, optional))| Field {
                    name: format!("f{i:02}"),
                    ty: Use { shape, nullable },
                    optional,
                })
                .collect();
            let parts = fs.iter().map(field_value).collect();
            let shape = Shape::Record(fs);
            let u = Use {
                shape,
                nullable: false,
            };
            (Just(u), near_copies(parts, M::Rec))
        })
        .boxed()
}

/// A list with a bitmap of two or three words.
fn long_list() -> BoxedStrategy<(Use, Vec<M>)> {
    (leaf(), 65..=140usize)
        .prop_flat_map(|(shape, n)| {
            let elem = Use {
                shape,
                nullable: true,
            };
            let parts = vec![values_of(&elem).prop_map(Some).boxed(); n];
            let list = |parts: Vec<Option<M>>| M::List(parts.into_iter().flatten().collect());
            let values = near_copies(parts, list);
            let u = Use {
                shape: Shape::List(Box::new(elem)),
                nullable: false,
            };
            (Just(u), values)
        })
        .boxed()
}

/// Two to four values, each the same random `parts` with up to two of them
/// drawn again. Values this wide drawn apart would never be equal, nor
/// differ in one place.
fn near_copies(
    parts: Vec<BoxedStrategy<Option<M>>>,
    make: impl Fn(Vec<Option<M>>) -> M + 'static,
) -> BoxedStrategy<Vec<M>> {
    let n = parts.len();
    let places = prop::collection::vec(prop::collection::vec(0..n, 0..=2), 2..=4);
    (parts.clone(), parts, places)
        .prop_map(move |(base, other, places)| {
            places
                .into_iter()
                .map(|at| {
                    let mut v = base.clone();
                    for i in at {
                        v[i] = other[i].clone();
                    }
                    make(v)
                })
                .collect()
        })
        .boxed()
}

/// At least 512 cases. Under Miri, which checks the unsafe reads and is
/// slow, a few, the same ones each time, and no file of past failures
/// (`proptest` finds it from the current directory, which Miri's isolation
/// refuses).
fn config() -> ProptestConfig {
    let default = ProptestConfig::default();
    if cfg!(miri) {
        ProptestConfig {
            cases: 4,
            failure_persistence: None,
            rng_seed: RngSeed::Fixed(0),
            ..default
        }
    } else {
        ProptestConfig {
            cases: default.cases.max(512),
            ..default
        }
    }
}

fn run(u: &Use, ms: &[M]) -> Result<(), TestCaseError> {
    let mut b = DescBuilder::new();
    let (ty, _) = reg_use(&mut b, u);
    let table: DescTable = b.build().expect("a valid table");
    let arena = TestArena::new();
    let mut host = arena.host(&table);
    let mut cx = NativeCx::new(&mut host);
    let mut bodies = TestBodies::new();
    // Every value twice: with the type's descriptors and with the twins.
    let mut built: Vec<(Value<'_>, &M)> = Vec::new();
    for m in ms {
        for twin in [false, true] {
            built.push((build(&mut cx, &mut bodies, &ty, m, twin), m));
        }
    }
    let bodies = &bodies;
    let is_ordered = ordered(&u.shape);
    let hash = |x: Item<'_>| {
        let mut s = DefaultHasher::new();
        cmp::hash(bodies, x, &mut s).map(|()| s.finish())
    };
    let items: Vec<(Item<'_>, &M)> = built.iter().map(|(v, m)| (item(v), *m)).collect();
    let mut eqs = vec![vec![false; items.len()]; items.len()];
    let mut ords = vec![vec![Ordering::Equal; items.len()]; items.len()];
    for (i, &(x, mx)) in items.iter().enumerate() {
        let hx = hash(x);
        prop_assert!(hx.is_ok(), "hash of {mx:?}: {hx:?}");
        for (j, &(y, my)) in items.iter().enumerate() {
            let e = cmp::eq(bodies, x, y);
            prop_assert_eq!(e, Ok(m_eq(mx, my)), "{:?} == {:?}", mx, my);
            let e = e.unwrap();
            eqs[i][j] = e;
            if i == j {
                prop_assert!(e, "reflexive: {:?}", mx);
            }
            if e {
                prop_assert_eq!(hx, hash(y), "equal values hash alike: {:?}, {:?}", mx, my);
            }
            let o = cmp::cmp(bodies, x, y);
            if is_ordered {
                prop_assert_eq!(o, Ok(m_cmp(mx, my)), "{:?} <=> {:?}", mx, my);
                let o = o.unwrap();
                prop_assert_eq!(o == Ordering::Equal, e, "order agrees with equality");
                ords[i][j] = o;
            } else if matches!((mx, my), (M::Null, M::Null)) {
                prop_assert_eq!(o, Ok(Ordering::Equal));
            } else {
                prop_assert!(
                    matches!(o, Err(CmpError::NotOrdered { .. })),
                    "no order for {:?}: {:?}",
                    mx,
                    o
                );
            }
        }
    }
    let n = items.len();
    for i in 0..n {
        for j in 0..n {
            prop_assert_eq!(eqs[i][j], eqs[j][i], "symmetric");
            prop_assert_eq!(ords[i][j], ords[j][i].reverse(), "antisymmetric");
            for k in 0..n {
                if eqs[i][j] && eqs[j][k] {
                    prop_assert!(eqs[i][k], "transitive equality");
                }
                if ords[i][j] != Ordering::Greater && ords[j][k] != Ordering::Greater {
                    prop_assert!(ords[i][k] != Ordering::Greater, "transitive order");
                }
            }
        }
    }
    Ok(())
}

proptest! {
    #![proptest_config(config())]

    /// The four properties of the module's note, over random types and
    /// values.
    #[test]
    fn random_types_and_values((u, ms) in case()) {
        run(&u, &ms)?;
    }
}

/// The generator reaches every kind of type, nullable and twin-declared
/// records included, and produces equal pairs often, also of the values
/// whose presence bits go past one word: a guard against a generator that
/// tests nothing.
#[test]
#[cfg_attr(miri, ignore)] // checks the generator only: no unsafe code runs
fn the_generator_covers_the_types_and_finds_equal_pairs() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;

    let mut runner = TestRunner::deterministic();
    let strategy = case();
    let mut seen = [false; 9];
    let mut equal_pairs = 0usize;
    let mut pairs = 0usize;
    // Pairs of two wide records, then of two long lists: equal, unequal.
    let mut wide = [[0usize; 2]; 2];
    let rounds = 2_000;
    for _ in 0..rounds {
        let (u, ms) = strategy.new_tree(&mut runner).unwrap().current();
        fn walk(s: &Shape, seen: &mut [bool; 9]) {
            let i = match s {
                Shape::List(e) => {
                    walk(&e.shape, seen);
                    0
                }
                Shape::Map(k, v) => {
                    walk(&k.shape, seen);
                    walk(&v.shape, seen);
                    1
                }
                Shape::Record(fs) => {
                    fs.iter().for_each(|f| walk(&f.ty.shape, seen));
                    2
                }
                Shape::Enum(cs) => {
                    cs.iter().flatten().for_each(|f| walk(&f.ty.shape, seen));
                    3
                }
                Shape::Errors(ds) => {
                    ds.iter()
                        .flat_map(|d| &d.fields)
                        .for_each(|f| walk(&f.ty.shape, seen));
                    4
                }
                Shape::Float => 5,
                Shape::Str | Shape::IdStr => 6,
                Shape::Secret => 7,
                _ => 8,
            };
            seen[i] = true;
        }
        walk(&u.shape, &mut seen);
        let kind = match &u.shape {
            Shape::Record(fs) if presence_bits(fs) > 32 + 64 => Some(0),
            Shape::List(e) if e.nullable && !is_text(&e.shape) => Some(1),
            _ => None,
        };
        for (i, a) in ms.iter().enumerate() {
            for (j, b) in ms.iter().enumerate() {
                pairs += 1;
                equal_pairs += usize::from(m_eq(a, b));
                let long = !matches!(a, M::List(x) if x.len() <= 64);
                if let (Some(k), true, true) = (kind, long, i < j) {
                    wide[k][usize::from(!m_eq(a, b))] += 1;
                }
            }
        }
    }
    assert!(wide.iter().flatten().all(|n| *n >= 20), "{wide:?}");
    assert!(seen.iter().all(|s| *s), "kinds reached: {seen:?}");
    // Reflexive pairs alone are about a quarter; require more than that.
    assert!(equal_pairs * 3 > pairs, "{equal_pairs} equal of {pairs}");
}

/// Whether a leaf type is stored as a reference to its bytes, which has no
/// bit for `null`.
fn is_text(s: &Shape) -> bool {
    matches!(s, Shape::Str | Shape::Bytes | Shape::IdStr | Shape::Secret)
}

/// The presence bits of a record of leaves: one for `?` before the colon,
/// and one for a nullable scalar.
fn presence_bits(fs: &[Field]) -> usize {
    fs.iter()
        .map(|f| usize::from(f.optional) + usize::from(f.ty.nullable && !is_text(&f.ty.shape)))
        .sum()
}

/// Hashes are fed, not computed: a hasher that records its writes shows
/// that a record's descriptors in two orders feed the same writes.
#[test]
fn twin_descriptors_feed_identical_writes() {
    #[derive(Default)]
    struct Tape(Vec<u8>);
    impl Hasher for Tape {
        fn finish(&self) -> u64 {
            0
        }
        fn write(&mut self, bytes: &[u8]) {
            self.0.extend_from_slice(bytes);
        }
    }
    let u = Use {
        shape: Shape::Record(vec![
            Field {
                name: "a".to_owned(),
                ty: Use {
                    shape: Shape::Float,
                    nullable: true,
                },
                optional: true,
            },
            Field {
                name: "b".to_owned(),
                ty: Use {
                    shape: Shape::List(Box::new(Use {
                        shape: Shape::Str,
                        nullable: true,
                    })),
                    nullable: false,
                },
                optional: false,
            },
            Field {
                name: "c".to_owned(),
                ty: Use {
                    shape: Shape::Date,
                    nullable: false,
                },
                optional: false,
            },
        ]),
        nullable: false,
    };
    let m = M::Rec(vec![
        Some(M::Float(-0.0)),
        Some(M::List(vec![M::Null, M::Str("é".into())])),
        Some(M::Date(-1)),
    ]);
    let mut b = DescBuilder::new();
    let (ty, _) = reg_use(&mut b, &u);
    let table = b.build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&table);
    let mut cx = NativeCx::new(&mut host);
    let mut bodies = TestBodies::new();
    let x = build(&mut cx, &mut bodies, &ty, &m, false);
    let y = build(&mut cx, &mut bodies, &ty, &m, true);
    let (mut tx, mut ty2) = (Tape::default(), Tape::default());
    cmp::hash(&bodies, item(&x), &mut tx).unwrap();
    cmp::hash(&bodies, item(&y), &mut ty2).unwrap();
    assert!(!tx.0.is_empty());
    assert_eq!(tx.0, ty2.0);
}
