//! From values back to pairs, and from those to the same values.

#![forbid(unsafe_code)]

mod form_support;

use form_support::random::{Choose, Dice, records, world};
use form_support::*;
use proptest::prelude::*;
use proptest::test_runner::Config;
use ryo_codec::form::{Given, Keys, Pairs, Place, pairs_of};
use ryo_codec::text::Program;
use ryo_codec::text::location::Location;
use ryo_plan::codec::{Boundary, Presence};
use ryo_rt::abi::{FaultKind, Item, NativeCx, NewObj, Owned, StrBuilder, Value};
use ryo_rt::desc::TypeDesc;
use ryo_rt::layout::{Date, Decimal, Duration, Scalar, Time, Uuid};
use ryo_rt::text::value::new_str;

/// A value of a random type, apart from any region.
#[derive(Clone, PartialEq, Debug)]
enum V {
    Null,
    Absent,
    Scalar(Scalar),
    Text(String),
    Items(Vec<V>),
}

fn open(ty: &T) -> (&T, bool) {
    match ty {
        T::Null(t) => (open(t).0, true),
        T::With(t, _) => open(t),
        t => (t, false),
    }
}

/// The object or the scalar of a value.
fn make<'r>(cx: &mut NativeCx<'_, 'r>, world: &World, ty: &T, v: &V) -> Value<'r> {
    let ty = open(ty).0;
    let desc: &'r TypeDesc = cx.descs().get(world.desc(ty)).unwrap();
    let obj: Owned<'r> = match (ty, v) {
        (_, V::Null) => return Value::Null,
        (_, V::Scalar(s)) => return Value::Scalar(*s),
        (T::Secret, V::Text(s)) => {
            let mut body = StrBuilder::new(cx, desc, s.len()).unwrap();
            body.push_str(cx, s).unwrap();
            body.finish(cx)
        }
        (T::Path, V::Text(s)) => Location::Path.check(s).unwrap().make(cx, desc).unwrap(),
        (T::Url, V::Text(s)) => Location::Url.check(s).unwrap().make(cx, desc).unwrap(),
        (_, V::Text(s)) => new_str(cx, s).unwrap(),
        (T::Rec(name), V::Items(parts)) => {
            let fields = world.fields(name);
            let parts: Vec<Option<Value<'r>>> = fields
                .iter()
                .zip(parts)
                .map(|(f, v)| (*v != V::Absent).then(|| make(cx, world, &f.ty, v)))
                .collect();
            let mut new = NewObj::fields(cx, desc).unwrap();
            for (i, v) in parts.into_iter().enumerate() {
                match v {
                    None => new.set_absent(i),
                    Some(Value::Scalar(s)) => new.set_scalar(i, s),
                    Some(Value::Obj(o)) => new.set(i, o),
                    Some(_) => new.set_null(i),
                }
                .unwrap();
            }
            new.finish().unwrap()
        }
        (T::List(elem), V::Items(items)) => {
            let items: Vec<_> = items.iter().map(|v| make(cx, world, elem, v)).collect();
            let mut new = NewObj::list(cx, desc, items.len()).unwrap();
            for v in items {
                match v {
                    Value::Scalar(s) => new.push_scalar(s),
                    Value::Obj(o) => new.push(o),
                    _ => new.push_null(),
                }
                .unwrap();
            }
            new.finish().unwrap()
        }
        (ty, v) => panic!("{v:?} is no {ty:?}"),
    };
    Value::Obj(obj)
}

/// The pairs of a value, as one query string.
fn query_of(world: &World, root: usize, name: Option<&str>, ty: &T, v: &V) -> String {
    let program = world.program(world.root(root)).unwrap();
    within_region_of(world, &program, |cx, program| {
        let value = make(cx, world, ty, v);
        back(world, program, name, &value)
    })
}

fn back(world: &World, program: &Program, name: Option<&str>, value: &Value<'_>) -> String {
    let item = match value {
        Value::Scalar(s) => Item::Scalar(*s),
        Value::Obj(o) => Item::Obj(o.val()),
        _ => Item::Null,
    };
    let pairs = pairs_of(&world.descs, program, name, item);
    pairs.unwrap().to_query()
}

fn text(s: &str) -> V {
    V::Text(s.to_owned())
}

fn n(n: i64) -> V {
    V::Scalar(Scalar::Int(n))
}

fn one(fields: impl Into<Vec<F>>, values: impl Into<Vec<V>>) -> String {
    let world = World::new(vec![decl("R", fields)], &[T::rec("R")], vec![]);
    query_of(&world, 0, None, &T::rec("R"), &V::Items(values.into()))
}

#[test]
fn a_value_is_written_as_its_form_24_2() {
    let hundred = Scalar::Decimal(Decimal(15 * 10i128.pow(17)));
    for (ty, v, expected) in [
        (T::Bool, V::Scalar(Scalar::Bool(false)), "a=false"),
        (T::Int, n(-5), "a=-5"),
        (T::Decimal, V::Scalar(hundred), "a=1.5"),
        (T::Decimal.with([scale(2)]), V::Scalar(hundred), "a=1.50"),
        (T::Float, V::Scalar(Scalar::Float(1e21)), "a=1e%2B21"),
        (T::Str, text("a b&é"), "a=a%20b%26%C3%A9"),
        (T::Str, text(""), "a="),
        (T::Date, V::Scalar(Scalar::Date(Date(0))), "a=1970-01-01"),
        (
            T::Time,
            V::Scalar(Scalar::Time(Time(1))),
            "a=1970-01-01T00%3A00%3A00.000001Z",
        ),
        (
            T::Duration,
            V::Scalar(Scalar::Duration(Duration(0))),
            "a=PT0S",
        ),
        (
            T::Id("a.MyNote"),
            V::Scalar(Scalar::Uuid(Uuid(1))),
            "a=my_note_00000000000000000000000001",
        ),
        (T::IdStr("Country"), text("fr"), "a=fr"),
        (T::Choice(vec!["x", "y"]), V::Scalar(Scalar::Enum(1)), "a=y"),
        (T::Path, text("/a?b=c"), "a=%2Fa%3Fb%3Dc"),
        (T::Url, text("tel:1"), "a=tel%3A1"),
    ] {
        assert_eq!(one([req("a", ty.clone())], [v]), expected, "{ty:?}");
    }
}

#[test]
fn what_is_absent_or_null_is_left_out() {
    let fields = [
        req("a", T::Int.null()),
        opt("b", T::Int),
        opt("c", T::Int.null()),
        req("d", T::Int),
    ];
    let values = [V::Null, V::Absent, V::Null, n(1)];
    assert_eq!(one(fields, values), "d=1");
    let got = one(
        [req("a", T::Int.null().list())],
        [V::Items(vec![n(1), V::Null, n(2)])],
    );
    assert_eq!(got, "a=1&a=2");
}

#[test]
fn a_secret_and_a_list_of_lists_are_left_out() {
    let fields = [
        req("a", T::Secret),
        req("b", T::Str.list().list()),
        req("c", T::Secret.list()),
        req("d", T::Int),
    ];
    let lists = V::Items(vec![V::Items(vec![text("x")])]);
    let values = [text("hush"), lists, V::Items(vec![text("hush")]), n(1)];
    assert_eq!(one(fields, values), "d=1");
}

#[test]
fn a_file_is_left_out() {
    let world = World::new(
        vec![decl("R", [req("a", T::File), req("b", T::Int)])],
        &[T::rec("R")],
        vec![],
    );
    let mut pairs = Pairs::new();
    pairs.push("a", Given::File(2)).unwrap();
    pairs.push("b", "1").unwrap();
    let got = read_and(&world, world.root(0), BODY, &pairs, |program, finished| {
        assert_eq!(
            back(&world, program, None, finished.value.as_ref().unwrap()),
            "b=1"
        );
    });
    assert_eq!(got.good(), "{a: file 2, b: 1}");
}

#[test]
fn lists_repeat_their_key_or_number_their_records_15_4_1() {
    let line = decl("Line", [req("sku", T::Str), req("tags", T::Int.list())]);
    let form = decl(
        "Form",
        [
            req("lines", T::rec("Line").list()),
            req("to", T::rec("Line")),
        ],
    );
    let world = World::new(vec![line, form], &[T::rec("Form")], vec![]);
    let line = |sku: &str, tags: &[i64]| {
        V::Items(vec![
            text(sku),
            V::Items(tags.iter().map(|t| n(*t)).collect()),
        ])
    };
    let v = V::Items(vec![
        V::Items(vec![line("a", &[1, 2]), line("b", &[])]),
        line("c", &[3]),
    ]);
    assert_eq!(
        query_of(&world, 0, None, &T::rec("Form"), &v),
        "lines.0.sku=a&lines.0.tags=1&lines.0.tags=2&lines.1.sku=b&to.sku=c&to.tags=3"
    );
}

#[test]
fn a_value_has_the_name_of_its_input() {
    let world = World::new(
        vec![decl("R", [req("a", T::Int)])],
        &[T::Int, T::Int.list(), T::rec("R")],
        vec![],
    );
    let r = V::Items(vec![n(1)]);
    assert_eq!(query_of(&world, 0, Some("page"), &T::Int, &n(3)), "page=3");
    let list = V::Items(vec![n(3), n(4)]);
    assert_eq!(
        query_of(&world, 1, Some("ids"), &T::Int.list(), &list),
        "ids=3&ids=4"
    );
    assert_eq!(query_of(&world, 2, Some("r"), &T::rec("R"), &r), "r.a=1");
    assert_eq!(query_of(&world, 2, None, &T::rec("R"), &r), "a=1");
    // One without fields has no key of its own.
    let program = world.program(world.root(0)).unwrap();
    assert!(pairs_of(&world.descs, &program, None, Item::Scalar(Scalar::Int(1))).is_err());
}

#[test]
fn a_default_that_breaks_its_own_refinement_does_not_come_back() {
    // It is not checked when it is taken, but it is when it is read.
    let fields = [
        constant("count", T::Int.with([within(1, 9)]), 0),
        constant("price", T::Decimal.with([scale(2)]), 1),
    ];
    let world = World::new(vec![decl("R", fields)], &[T::rec("R")], vec![]).constants([
        int(0),
        Answer::Scalar(Scalar::Decimal(Decimal(1_239_000_000_000_000_000))),
    ]);
    let pairs = Pairs::strict(b"").unwrap();
    let mut text = String::new();
    let got = read_and(&world, world.root(0), QUERY, &pairs, |program, finished| {
        text = back(&world, program, None, finished.value.as_ref().unwrap());
    });
    assert_eq!(got.good(), "{count: 0, price: 1239000000000000000e-18}");
    assert_eq!(text, "count=0&price=1.24");
    let got = read(&world, 0, QUERY, &text);
    assert_eq!(got.codes(), [("count", "range")]);
}

#[test]
fn a_value_of_another_type_is_a_fault() {
    let world = World::new(
        vec![decl("R", [req("a", T::Int)])],
        &[T::Int, T::Path, T::Int.list(), T::rec("R")],
        vec![],
    );
    for (root, item) in [
        (0, Scalar::Bool(true)),
        (1, Scalar::Int(1)),
        (2, Scalar::Int(1)),
        (3, Scalar::Int(1)),
    ] {
        let program = world.program(world.root(root)).unwrap();
        let pairs = pairs_of(&world.descs, &program, Some("x"), Item::Scalar(item));
        assert!(pairs.is_err(), "{root}");
    }
}

/// The value of root number `value` by the program of root number `program`,
/// under the name `x`: the pairs, or the message of the fault.
fn by_the_program_of(program: usize, value: usize, roots: &[(T, V)]) -> Result<String, String> {
    let decls = vec![
        decl("Input", [req("project", T::Str), req("title", T::Str)]),
        decl("Stored", [req("title", T::Str), req("body", T::Str)]),
        decl("Few", [req("title", T::Str)]),
        decl("Maybe", [req("project", T::Str), opt("title", T::Str)]),
        decl("Draft", [req("title", T::Str), req("project", T::Str)]),
        decl("Copy", [req("project", T::Str), req("title", T::Str)]),
        decl("Of", [req("n", T::Int), req("in", T::rec("Input"))]),
        decl("Also", [req("in", T::rec("Draft")), req("n", T::Int)]),
    ];
    let types: Vec<T> = roots.iter().map(|(ty, _)| ty.clone()).collect();
    let world = World::new(decls, &types, vec![]);
    let program = world.program(world.root(program)).unwrap();
    let (ty, value) = &roots[value];
    within_region_of(&world, &program, |cx, program| {
        let value = make(cx, &world, ty, value);
        let Value::Obj(object) = &value else {
            panic!("no object")
        };
        match pairs_of(&world.descs, program, Some("x"), Item::Obj(object.val())) {
            Ok(pairs) => Ok(pairs.to_query()),
            Err(fault) => {
                assert_eq!(fault.kind, FaultKind::Internal);
                Err(fault.message.into_owned())
            }
        }
    })
}

#[test]
fn an_object_of_another_type_is_a_fault() {
    let two = || V::Items(vec![text("a"), text("b")]);
    let few = || V::Items(vec![text("a")]);
    let list = |v: V| V::Items(vec![v]);
    let roots = [
        (T::rec("Input"), two()),
        // As many fields, and each of a type that would fit.
        (T::rec("Stored"), two()),
        (T::rec("Few"), few()),
        (T::rec("Maybe"), two()),
        (T::rec("Input").list(), list(two())),
        (T::rec("Stored").list(), list(two())),
        (T::rec("Few").list(), list(few())),
        (T::Str.list(), two()),
        (T::Str.null().list(), two()),
        (T::IdStr("Input").list(), two()),
        (T::Int.list(), list(n(1))),
        // No element says what it was to be.
        (T::Int.null().list(), V::Items(vec![])),
        // Both are texts, and each would pass for the other.
        (T::Path, text("/a")),
        (T::Url, text("https://a.test")),
    ];
    for (program, (ty, _)) in roots.iter().enumerate() {
        for (value, (of, _)) in roots.iter().enumerate() {
            let got = by_the_program_of(program, value, &roots);
            assert_eq!(got.is_ok(), program == value, "{ty:?}, {of:?}: {got:?}");
        }
    }
}

/// Types are compared by their fields (§5.4(1)), and each descriptor of one
/// keeps the order in which it was written.
#[test]
fn the_same_type_under_another_name_or_in_another_order_is_none() {
    let two = |a, b| V::Items(vec![text(a), text(b)]);
    let list = |v: V| V::Items(vec![v]);
    let roots = [
        (T::rec("Input"), two("p", "t")),
        (T::rec("Copy"), two("p", "t")),
        (T::rec("Draft"), two("t", "p")),
        (T::rec("Input").list(), list(two("p", "t"))),
        (T::rec("Draft").list(), list(two("t", "p"))),
        (T::rec("Of"), V::Items(vec![n(1), two("p", "t")])),
        (T::rec("Also"), V::Items(vec![two("t", "p"), n(1)])),
    ];
    // The keys come in the order of the program, whatever the value's is.
    let input = "x.project=p&x.title=t";
    let draft = "x.title=t&x.project=p";
    for (program, value, expected) in [
        (0, 0, input),
        (0, 1, input),
        (0, 2, input),
        (2, 0, draft),
        (2, 2, draft),
        (3, 4, "x.0.project=p&x.0.title=t"),
        (4, 3, "x.0.title=t&x.0.project=p"),
        (5, 5, "x.n=1&x.in.project=p&x.in.title=t"),
        (5, 6, "x.n=1&x.in.project=p&x.in.title=t"),
        (6, 5, "x.in.title=t&x.in.project=p&x.n=1"),
    ] {
        let got = by_the_program_of(program, value, &roots);
        assert_eq!(got.as_deref(), Ok(expected), "{program} {value}");
    }
}

/// Leaves of every type that comes back, and some that do not where they need
/// not be.
const LEAVES: Choose = Choose {
    leaves: |d| match d.below(17) {
        0 => T::Int,
        1 | 2 => T::Str,
        3 => T::Bool,
        4 => T::Decimal,
        5 => T::Float,
        6 => T::Date,
        7 => T::Time,
        8 => T::Duration,
        9 => T::Choice(vec!["draft", "a b", "ü"]),
        10 => T::Id("blog.PostEntry"),
        11 => T::IdInt("Tag"),
        12 => T::IdStr("Country"),
        13 => T::Path,
        14 => T::Url,
        15 => T::Secret,
        _ => T::Str.list(),
    },
    rules: false,
};

fn value(d: &mut Dice<'_>, records: &[Decl], ty: &T, depth: u32) -> V {
    let (inner, nullable) = open(ty);
    if nullable && (depth > 5 || d.below(3) == 0) {
        return V::Null;
    }
    let shift = d.below(64) as u32;
    let mut int = || (d.wide() as i64) >> shift;
    V::Scalar(match inner {
        T::Bool => Scalar::Bool(int() & 1 == 1),
        T::Int | T::IdInt(_) => Scalar::Int(int()),
        T::Duration => Scalar::Duration(Duration(int())),
        T::Decimal => Scalar::Decimal(Decimal(i128::from(int()) * i128::from(int()))),
        T::Float => Scalar::Float(f64::from_bits(int() as u64)),
        T::Date => {
            let days = Date::MIN.0.abs_diff(Date::MAX.0) + 1;
            Scalar::Date(Date(Date::MIN.0 + (int() as u32 % days) as i32))
        }
        T::Time => {
            let span = Time::MIN.0.abs_diff(Time::MAX.0) + 1;
            Scalar::Time(Time(Time::MIN.0.wrapping_add_unsigned(int() as u64 % span)))
        }
        T::Id(_) => Scalar::Uuid(Uuid(int() as u128)),
        T::Choice(cases) => Scalar::Enum(d.below(cases.len()) as u32),
        T::Path => return text(d.pick(&["/", "/a/b?c=d&e", "/%2F+"])),
        T::Url => return text(d.pick(&["https://a:80/?b#c", "mailto:a@b", "tel:+1"])),
        T::Str | T::IdStr(_) | T::Secret => {
            return text(d.pick(&["", " ", " a ", "a", "é\r\n", "\0", "x.y=z&%", "+", "\u{a0}"]));
        }
        T::Rec(name) => {
            let r = records.iter().find(|r| r.name == *name).unwrap();
            let field = |f: &F| match f.presence {
                Presence::Optional if depth > 5 || d.below(3) == 0 => V::Absent,
                _ => value(d, records, &f.ty, depth + 1),
            };
            return V::Items(r.fields.iter().map(field).collect());
        }
        T::List(elem) => {
            let len = if depth > 3 { 0 } else { d.below(4) };
            return V::Items(
                (0..len)
                    .map(|_| value(d, records, elem, depth + 1))
                    .collect(),
            );
        }
        ty => panic!("no values of {ty:?}"),
    })
}

/// What reading the pairs of a value gives, by the notes of `ryo_codec::form`:
/// the value written out, or nothing if it is as if it were absent. `Err` if
/// that cannot be.
struct Back<'a> {
    records: &'a [Decl],
}

impl Back<'_> {
    /// How many pairs a value has.
    fn pairs(&self, ty: &T, v: &V) -> usize {
        match (open(ty).0, v) {
            (_, V::Null | V::Absent) | (T::Secret, _) => 0,
            (T::Rec(name), V::Items(parts)) => {
                let r = self.records.iter().find(|r| r.name == *name).unwrap();
                r.fields
                    .iter()
                    .zip(parts)
                    .map(|(f, v)| self.pairs(&f.ty, v))
                    .sum()
            }
            (T::List(elem), V::Items(_)) if matches!(open(elem).0, T::List(_)) => 0,
            (T::List(elem), V::Items(items)) => items.iter().map(|v| self.pairs(elem, v)).sum(),
            _ => 1,
        }
    }

    fn blank(ty: &T, v: &V) -> bool {
        match (open(ty).0, v) {
            (T::IdStr(_), V::Text(s)) => s.trim_matches([' ', '\t', '\n', '\r', '\x0c']).is_empty(),
            (_, V::Text(s)) => s.is_empty(),
            _ => false,
        }
    }

    fn absent(&self, ty: &T, presence: Presence) -> Result<String, ()> {
        let (inner, nullable) = open(ty);
        match inner {
            _ if presence == Presence::Optional => Ok("absent".into()),
            _ if nullable => Ok("null".into()),
            T::Bool => Ok("false".into()),
            T::Rec(name) => self.record(name, None),
            _ => Err(()),
        }
    }

    fn record(&self, name: &str, parts: Option<&[V]>) -> Result<String, ()> {
        let r = self.records.iter().find(|r| r.name == *name).unwrap();
        let mut fields = Vec::new();
        for (i, f) in r.fields.iter().enumerate() {
            let v = parts.map_or(&V::Absent, |p| &p[i]);
            fields.push(format!("{}: {}", f.name, self.value(&f.ty, f.presence, v)?));
        }
        Ok(format!("{{{}}}", fields.join(", ")))
    }

    fn value(&self, ty: &T, presence: Presence, v: &V) -> Result<String, ()> {
        let (inner, nullable) = open(ty);
        let may_be_absent = nullable || presence != Presence::Required;
        if self.pairs(ty, v) == 0 {
            return self.absent(ty, presence);
        }
        match (inner, v) {
            (T::Rec(name), V::Items(parts)) => self.record(name, Some(parts)),
            (T::List(elem), V::Items(items)) => {
                let mut written: Vec<&V> = items.iter().collect();
                written.retain(|v| self.pairs(elem, v) > 0);
                if may_be_absent {
                    written.retain(|v| !Self::blank(elem, v));
                }
                if written.is_empty() {
                    return self.absent(ty, presence);
                }
                let item = |v: &&V| self.value(elem, Presence::Required, v);
                let items: Result<Vec<_>, ()> = written.iter().map(item).collect();
                Ok(format!("[{}]", items?.join(", ")))
            }
            (T::IdStr(_), V::Text(s)) => {
                let s = s.trim_matches([' ', '\t', '\n', '\r', '\x0c']);
                match s.is_empty() {
                    true if may_be_absent => self.absent(ty, presence),
                    true => Err(()),
                    false => Ok(format!("{s:?}")),
                }
            }
            (T::Str, V::Text(s)) if s.is_empty() && may_be_absent => self.absent(ty, presence),
            (T::Path | T::Url, V::Text(s)) => Ok(format!("<{s}>")),
            (_, V::Text(s)) => Ok(format!("{s:?}")),
            (_, V::Scalar(Scalar::Float(0.0))) => Ok("0".into()),
            (_, V::Scalar(Scalar::Float(x))) if x.is_nan() => Ok("NaN".into()),
            (_, V::Scalar(s)) => Ok(show(Item::Scalar(*s))),
            (ty, v) => panic!("{v:?} is no {ty:?}"),
        }
    }
}

fn config() -> Config {
    Config {
        cases: 12_000,
        failure_persistence: None,
        ..Config::default()
    }
}

/// Reads the pairs of a random value and compares; tells whether it came back
/// without a problem.
fn comes_back(types: &[u8], values: &[u8], named: bool) -> Result<bool, TestCaseError> {
    let d = &mut Dice(types);
    let records = records(d, LEAVES);
    let root = T::rec(&*records.last().unwrap().name);
    let v = value(&mut Dice(values), &records, &root, 0);
    let world = world(&records, std::slice::from_ref(&root), &[]);
    let name = named.then_some("it");
    let text = query_of(&world, 0, name, &root, &v);
    let place = Place {
        input: 0,
        boundary: Boundary::Query,
        keys: name.map_or(Keys::Fields, |name| Keys::Named {
            name,
            default: false,
        }),
    };
    let got = read(&world, 0, place, &text);
    prop_assert_eq!(&got.refused, &None);
    let expected = Back { records: &records }.value(&root, Presence::Required, &v);
    prop_assert_eq!(
        got.value.clone().ok_or(()),
        expected,
        "{:?}\n{:#?}\n{}",
        got,
        records,
        text
    );
    Ok(got.value.is_some())
}

proptest! {
    #![proptest_config(config())]

    #[test]
    fn the_pairs_of_a_value_read_back(
        types in proptest::collection::vec(any::<u8>(), 0..60),
        values in proptest::collection::vec(any::<u8>(), 0..300),
        named in any::<bool>(),
    ) {
        comes_back(&types, &values, named)?;
    }

    #[test]
    fn arbitrary_bytes_never_panic(
        types in proptest::collection::vec(any::<u8>(), 0..60),
        bytes in prop_oneof![
            proptest::collection::vec(any::<u8>(), 0..200),
            proptest::collection::vec(
                prop::sample::select(b"ab01.=&%+2 e".to_vec()), 0..200),
        ],
        named in any::<bool>(),
        body in any::<bool>(),
    ) {
        let records = records(&mut Dice(&types), LEAVES);
        let root = T::rec(&*records.last().unwrap().name);
        let world = world(&records, std::slice::from_ref(&root), &[]);
        let keys = match named {
            true => Keys::Named { name: "a", default: false },
            false => Keys::Fields,
        };
        let boundary = if body { Boundary::Form } else { Boundary::Query };
        let place = Place { input: 0, boundary, keys };
        let lossy = Pairs::lossy(&bytes);
        let got = read_pairs(&world, world.root(0), place, &lossy);
        prop_assert!(got.refused.is_none());
        prop_assert_eq!(got.value.is_some(), got.problems.is_empty());
        if let Ok(strict) = Pairs::strict(&bytes) {
            prop_assert_eq!(strict, lossy);
        }
    }
}

#[test]
fn most_random_values_do_come_back() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let bytes = |n| proptest::collection::vec(any::<u8>(), 0..n);
    let mut good = 0;
    for _ in 0..1000 {
        let types = bytes(60).new_tree(&mut runner).unwrap().current();
        let values = bytes(300).new_tree(&mut runner).unwrap().current();
        good += u32::from(comes_back(&types, &values, false).unwrap());
    }
    assert!(good > 500, "{good}");
}
