//! What the tests of lists, maps and ranges (T-RT-07) share: a table with
//! every kind of key, value and element, values made through the safe
//! constructors, and a reader that turns a value into text.

// Compiled into each `coll_*` test, which uses a part of it, and by itself.
#![allow(dead_code)]

use std::fmt::Write;
use std::hash::{DefaultHasher, Hasher};
use std::sync::LazyLock;

use ryo_rt::abi::{Item, NativeCx, NewObj, Owned, Val, Value};
use ryo_rt::cmp;
use ryo_rt::coll::testing::{check_list, check_map};
use ryo_rt::coll::{ListMut, MAP_HOOKS, MapRef, list_with_capacity};
use ryo_rt::desc::{
    DescBuilder, DescId, DescTable, FieldDecl, IdKey, Kind, OwnerBodies, Ret, TyRef,
};
use ryo_rt::layout::{Date, Decimal, Duration, Scalar, Time, Uuid};

/// Runs `$body` with a table, a region and a context, and checks that
/// nothing stays alive.
#[allow(unused_macros)]
macro_rules! with {
    (|$t:ident, $region:ident, $cx:ident| $body:block) => {{
        let $t = $crate::coll_support::types();
        let $region = ::ryo_rt::region::Region::new();
        {
            let mut host = ::ryo_rt::region::RegionHost::new(&$region, &$t.descs);
            #[allow(unused_mut)]
            let mut $cx = host.cx();
            $body
        }
        assert_eq!($region.stats().live(), 0, "a value was not given back");
    }};
}
#[allow(unused_imports)]
pub(crate) use with;

/// A table that grows by the types a test asks for.
#[derive(Default, Debug)]
pub struct Build {
    pub b: DescBuilder,
}

impl Build {
    pub fn new() -> Build {
        Build::default()
    }

    pub fn list(&mut self, elem: TyRef) -> DescId {
        self.b.add(format!("[{elem:?}]"), Kind::List { elem })
    }

    pub fn map(&mut self, key: TyRef, value: TyRef) -> DescId {
        let name = format!("map<{key:?}, {value:?}>");
        let id = self.b.add(name, Kind::Map { key, value });
        self.b.set_hooks(id, &MAP_HOOKS).unwrap();
        id
    }
}

pub const INT: TyRef = TyRef::of(DescId::INT);
pub const STR: TyRef = TyRef::of(DescId::STR);
pub const FLOAT: TyRef = TyRef::of(DescId::FLOAT);

/// The types that most tests use.
#[derive(Debug)]
pub struct Types {
    pub descs: DescTable,
    pub ints: DescId,
    pub maybe_ints: DescId,
    pub strs: DescId,
    pub maybe_strs: DescId,
    pub floats: DescId,
    pub bools: DescId,
    pub dates: DescId,
    pub decimals: DescId,
    pub maybe_bools: DescId,
    pub colors: DescId,
    /// `Colour`, a plain enum of three cases.
    pub colour: DescId,
    /// `Point { x: int, tags: [str]? }`
    pub point: DescId,
    pub points: DescId,
    /// `[[int]]`
    pub lists: DescId,
    pub int_int: DescId,
    pub int_maybe_int: DescId,
    pub str_int: DescId,
    pub maybe_str_int: DescId,
    pub str_str: DescId,
    pub str_maybe_str: DescId,
    pub float_int: DescId,
    pub maybe_float_str: DescId,
    /// `map<[float], int>`
    pub floats_int: DescId,
    /// `map<str, [int]>`
    pub str_ints: DescId,
    /// `map<int, Point?>`
    pub int_point: DescId,
    /// `map<str, map<str, int>>`
    pub str_map: DescId,
    /// `[map<str, int>]`
    pub maps: DescId,
    /// `Holder { items: [int], prices: map<str, int>, rest: [map<str, int>] }`
    pub holder: DescId,
    /// `() -> int`, and a function of the program of that type.
    pub function: DescId,
    pub closure: DescId,
    pub str_function: DescId,
}

/// The one table of a test program: under Miri it takes seconds to make.
pub fn types() -> &'static Types {
    static TYPES: LazyLock<Types> = LazyLock::new(new_types);
    &TYPES
}

/// A table of its own.
pub fn new_types() -> Types {
    let mut t = Build::new();
    let nullable = TyRef::nullable;
    let ints = t.list(INT);
    let strs = t.list(STR);
    let floats = t.list(FLOAT);
    let colour = t.b.add(
        "Colour",
        Kind::PlainEnum {
            cases: ["red", "green", "blue"].map(Into::into).into(),
        },
    );
    let point = t.b.add(
        "Point",
        Kind::Record {
            fields: [
                FieldDecl::new("x", INT),
                FieldDecl::new("tags", nullable(strs)),
            ]
            .into(),
            row_of: None,
        },
    );
    let str_int = t.map(STR, INT);
    let maps = t.list(TyRef::of(str_int));
    let holder = t.b.add(
        "Holder",
        Kind::Record {
            fields: [
                FieldDecl::new("items", TyRef::of(ints)),
                FieldDecl::new("prices", TyRef::of(str_int)),
                FieldDecl::new("rest", TyRef::of(maps)),
            ]
            .into(),
            row_of: None,
        },
    );
    let function = t.b.add(
        "() -> int",
        Kind::Function {
            params: [].into(),
            result: Ret::Value(INT),
        },
    );
    let closure = t.b.add(
        "a lambda",
        Kind::Closure {
            function,
            captures: [FieldDecl::new("n", STR)].into(),
        },
    );
    Types {
        ints,
        strs,
        floats,
        colour,
        point,
        str_int,
        maps,
        holder,
        function,
        closure,
        maybe_ints: t.list(nullable(DescId::INT)),
        maybe_strs: t.list(nullable(DescId::STR)),
        bools: t.list(TyRef::of(DescId::BOOL)),
        dates: t.list(TyRef::of(DescId::DATE)),
        decimals: t.list(TyRef::of(DescId::DECIMAL)),
        maybe_bools: t.list(nullable(DescId::BOOL)),
        colors: t.list(TyRef::of(colour)),
        points: t.list(TyRef::of(point)),
        lists: t.list(TyRef::of(ints)),
        int_int: t.map(INT, INT),
        int_maybe_int: t.map(INT, nullable(DescId::INT)),
        maybe_str_int: t.map(nullable(DescId::STR), INT),
        str_str: t.map(STR, STR),
        str_maybe_str: t.map(STR, nullable(DescId::STR)),
        float_int: t.map(FLOAT, INT),
        maybe_float_str: t.map(nullable(DescId::FLOAT), STR),
        floats_int: t.map(TyRef::of(floats), INT),
        str_ints: t.map(STR, TyRef::of(ints)),
        int_point: t.map(INT, nullable(point)),
        str_map: t.map(STR, TyRef::of(str_int)),
        str_function: t.map(STR, TyRef::of(function)),
        descs: t.b.build().unwrap(),
    }
}

/// The key types of a map (§5.3(2)): every ordered type of §6.3(2), with the
/// kinds of `id` and both widths of a plain enum.
#[derive(Debug)]
pub struct KeyTypes {
    pub all: Vec<DescId>,
}

pub fn key_types(t: &mut Build) -> KeyTypes {
    let cases = |n: usize| -> Kind {
        Kind::PlainEnum {
            cases: (0..n).map(|i| format!("c{i}").into()).collect(),
        }
    };
    let id = |key| Kind::Id {
        table: "things".into(),
        key,
    };
    let mut all = vec![
        DescId::BOOL,
        DescId::INT,
        DescId::DECIMAL,
        DescId::FLOAT,
        DescId::STR,
        DescId::BYTES,
        DescId::TIME,
        DescId::DATE,
        DescId::DURATION,
        t.b.add("Small", cases(3)),
        // Under Miri, making its names takes seconds.
        t.b.add("Wide", cases(sized(300, 9))),
        t.b.add("id<Thing>", id(IdKey::Generated)),
        t.b.add("id<Named>", id(IdKey::Declared(DescId::STR))),
        t.b.add("id<Numbered>", id(IdKey::Declared(DescId::INT))),
    ];
    let ints = t.list(INT);
    let floats = t.list(TyRef::nullable(DescId::FLOAT));
    let strs = t.list(STR);
    all.extend([ints, floats, strs, t.list(TyRef::of(strs))]);
    KeyTypes { all }
}

pub fn int<'r>(v: i64) -> Value<'r> {
    Value::Scalar(Scalar::Int(v))
}

pub fn float<'r>(v: f64) -> Value<'r> {
    Value::Scalar(Scalar::Float(v))
}

pub fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
    bytes(cx, DescId::STR, s.as_bytes())
}

pub fn bytes<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId, s: &[u8]) -> Owned<'r> {
    let descs = cx.descs();
    NewObj::byte_string(cx, &descs[ty], s).unwrap()
}

pub fn str_value<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Value<'r> {
    Value::Obj(text(cx, s))
}

/// A value of `ty` made from `n`: different numbers below 1,000 give
/// different values, but of a type that has fewer, and neighbours do not
/// have neighbouring values.
pub fn sample<'r>(cx: &mut NativeCx<'_, 'r>, ty: DescId, n: u64) -> Value<'r> {
    let descs = cx.descs();
    let mixed = (n * 7_919) % 104_729;
    let signed = mixed as i64 * 1_000_003 - 52_000 * 1_000_003;
    match descs[ty].kind() {
        Kind::Bool => Value::Scalar(Scalar::Bool(n % 2 == 1)),
        Kind::Int => int(signed),
        Kind::Decimal => Value::Scalar(Scalar::Decimal(Decimal(
            i128::from(signed) * (1 << 50) + i128::from(n % 3),
        ))),
        Kind::Float => float(match n % 1_000 {
            0 => f64::NAN,
            1 => -0.0,
            2 => f64::INFINITY,
            3 => f64::NEG_INFINITY,
            _ => signed as f64 / 7.0,
        }),
        Kind::Str => str_value(cx, &format!("{mixed:x}")),
        Kind::Bytes => Value::Obj(bytes(cx, ty, &mixed.to_le_bytes())),
        Kind::Time => Value::Scalar(Scalar::Time(Time(signed))),
        Kind::Date => Value::Scalar(Scalar::Date(Date(signed as i32 % 100_000 + n as i32))),
        Kind::Duration => Value::Scalar(Scalar::Duration(Duration(-signed))),
        Kind::PlainEnum { cases } => {
            Value::Scalar(Scalar::Enum((mixed % cases.len() as u64) as u32))
        }
        Kind::Id {
            key: IdKey::Generated,
            ..
        } => Value::Scalar(Scalar::Uuid(Uuid(
            u128::from(mixed) << 90 | u128::from(n % 5),
        ))),
        Kind::Id {
            key: IdKey::Declared(k),
            ..
        } => sample(cx, *k, n),
        Kind::List { elem } => {
            let elem = *elem;
            let desc = &descs[ty];
            let mut xs = list_with_capacity(cx, desc, 0).unwrap();
            for i in 0..n % 4 {
                let v = if elem.nullable && (n + i).is_multiple_of(5) {
                    Value::Null
                } else {
                    sample(cx, elem.desc, n / 3 + i)
                };
                ListMut::of(cx, &mut xs).unwrap().push(cx, v).unwrap();
            }
            Value::Obj(xs)
        }
        Kind::Record { .. } => {
            let desc = &descs[ty];
            let mut r = NewObj::fields(cx, desc).unwrap();
            r.set_scalar(0, Scalar::Int(signed)).unwrap();
            if n.is_multiple_of(3) {
                r.set_null(1).unwrap();
            } else {
                let Kind::Record { fields, .. } = desc.kind() else {
                    unreachable!()
                };
                let Value::Obj(tags) = sample(cx, fields[1].ty.desc, n) else {
                    unreachable!()
                };
                r.set(1, tags).unwrap();
            }
            Value::Obj(r.finish().unwrap())
        }
        Kind::Map { key, value } => {
            let (key, value) = (*key, *value);
            let desc = &descs[ty];
            let mut b = ryo_rt::coll::MapBuilder::new(cx, desc).unwrap();
            for i in 0..n % 4 {
                let k = sample(cx, key.desc, n + i);
                let v = sample(cx, value.desc, n + i);
                b.push(cx, k, v).unwrap();
            }
            Value::Obj(b.finish())
        }
        Kind::Closure { .. } => {
            let captured = text(cx, &format!("captured {n}"));
            let mut f = NewObj::closure(cx, &descs[ty], n as u32).unwrap();
            f.set(0, captured).unwrap();
            Value::Obj(f.finish().unwrap())
        }
        other => panic!("no sample of {other:?}"),
    }
}

/// A list of these values, which it checks.
pub fn list<'r>(
    cx: &mut NativeCx<'_, 'r>,
    ty: DescId,
    values: impl IntoIterator<Item = Value<'r>>,
) -> Owned<'r> {
    let descs = cx.descs();
    let mut xs = list_with_capacity(cx, &descs[ty], 0).unwrap();
    let mut m = ListMut::of(cx, &mut xs).unwrap();
    for v in values {
        m.push(cx, v).unwrap();
    }
    check_list(xs.val()).unwrap();
    xs
}

pub fn ints<'r>(cx: &mut NativeCx<'_, 'r>, t: &Types, values: &[i64]) -> Owned<'r> {
    list(cx, t.ints, values.iter().map(|&v| int(v)))
}

pub fn strs<'r>(cx: &mut NativeCx<'_, 'r>, t: &Types, values: &[&str]) -> Owned<'r> {
    let values: Vec<_> = values.iter().map(|s| str_value(cx, s)).collect();
    list(cx, t.strs, values)
}

/// A map from texts to numbers, its entries in the order given.
pub fn prices<'r>(cx: &mut NativeCx<'_, 'r>, t: &Types, entries: &[(&str, i64)]) -> Owned<'r> {
    let entries: Vec<_> = entries
        .iter()
        .map(|&(k, v)| (str_value(cx, k), int(v)))
        .collect();
    let m = ryo_rt::coll::map_from_entries(cx, &t.descs[t.str_int], entries).unwrap();
    check_map(m.val()).unwrap();
    m
}

/// A map of numbers to numbers.
pub fn squares<'r>(
    cx: &mut NativeCx<'_, 'r>,
    t: &Types,
    keys: impl IntoIterator<Item = i64>,
) -> Owned<'r> {
    let entries: Vec<_> = keys.into_iter().map(|k| (int(k), int(k * k))).collect();
    let m = ryo_rt::coll::map_from_entries(cx, &t.descs[t.int_int], entries).unwrap();
    check_map(m.val()).unwrap();
    m
}

/// The value as text, close to how a program would write it.
pub fn show(v: Item<'_>) -> String {
    let mut out = String::new();
    write_item(&mut out, v);
    out
}

/// Under Miri most of a test's time goes into this, so it writes into one
/// string, and plain text without a look at each character.
fn write_item(out: &mut String, v: Item<'_>) {
    let v = match v {
        Item::Null => return out.push_str("null"),
        Item::Scalar(s) => {
            match s {
                Scalar::Int(v) => write!(out, "{v}"),
                Scalar::Float(v) => write!(out, "{v:?}"),
                Scalar::Bool(v) => write!(out, "{v}"),
                other => write!(out, "{other:?}"),
            }
            .unwrap();
            return;
        }
        Item::Obj(v) => v,
    };
    let plain = |b: u8| b.is_ascii_alphanumeric() || b == b' ';
    if let Some(s) = v.str() {
        if s.bytes().all(plain) {
            out.extend(["\"", s, "\""]);
        } else {
            write!(out, "{s:?}").unwrap();
        }
    } else if let Some(b) = v.bytes() {
        write!(out, "{b:02x?}").unwrap();
    } else if let Some(n) = v.list_len() {
        out.push('[');
        for i in 0..n {
            if i > 0 {
                out.push_str(", ");
            }
            write_item(out, v.list_get(i).unwrap());
        }
        out.push(']');
    } else if let Ok(m) = MapRef::of(v) {
        out.push('[');
        for (i, (k, v)) in m.iter().enumerate() {
            if i > 0 {
                out.push_str(", ");
            }
            write_item(out, k);
            out.push_str(": ");
            write_item(out, v);
        }
        out.push_str(if m.is_empty() { ":]" } else { "]" });
    } else {
        write!(out, "{}{{", v.desc().name()).unwrap();
        for i in (0..).take_while(|&i| v.field(i).is_some()) {
            if i > 0 {
                out.push_str(", ");
            }
            write_item(out, v.field(i).unwrap());
        }
        out.push('}');
    }
}

pub fn shown(v: &Owned<'_>) -> String {
    show(Item::Obj(v.val()))
}

/// A [`Value`] as [`show`] writes it.
pub fn show_value(v: &Value<'_>) -> String {
    match v {
        Value::Void => "void".to_owned(),
        Value::Null => "null".to_owned(),
        Value::Scalar(s) => show(Item::Scalar(*s)),
        Value::Obj(o) => shown(o),
    }
}

pub fn item<'v>(v: &'v Value<'_>) -> Item<'v> {
    match v {
        Value::Void | Value::Null => Item::Null,
        Value::Scalar(s) => Item::Scalar(*s),
        Value::Obj(o) => Item::Obj(o.val()),
    }
}

pub fn equal(a: Val<'_>, b: Val<'_>) -> bool {
    cmp::eq(&OwnerBodies, Item::Obj(a), Item::Obj(b)).unwrap()
}

pub fn hash(v: Val<'_>) -> u64 {
    let mut h = DefaultHasher::new();
    cmp::hash(&OwnerBodies, Item::Obj(v), &mut h).unwrap();
    h.finish()
}

/// `n` under Miri, which is some hundred times slower, else `full`.
pub const fn sized(full: usize, miri: usize) -> usize {
    if cfg!(miri) { miri } else { full }
}
