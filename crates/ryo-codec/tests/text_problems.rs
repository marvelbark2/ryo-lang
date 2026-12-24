//! Problems: their codes, their order and their texts (§24.6).

#![forbid(unsafe_code)]

mod form_support;

use std::cmp::Ordering;

use form_support::*;
use proptest::prelude::*;
use ryo_codec::text::{Code, Detail, Expected, Position, Problem, Problems, Unit};
use ryo_plan::codec::{Limit, Number};

fn at(position: &Position<'static>, code: Code) -> Problem<'static> {
    Problem::new(position.clone(), code)
}

fn list(problems: &mut Problems<'_>) -> Vec<(String, &'static str)> {
    let told = told(problems).into_iter();
    told.map(|(field, code, _)| (field, code)).collect()
}

/// Whatever the order in which these are added, they come out as they stand.
#[track_caller]
fn in_this_order(problems: &[Problem<'static>]) {
    let expected: Vec<_> = problems.iter().map(|p| (p.field(), p.code())).collect();
    let mut order: Vec<usize> = (0..problems.len()).collect();
    for turn in 0..60 {
        // Some mixed-up orders, always the same ones.
        let n = order.len();
        order.rotate_left(turn % n);
        order.swap(turn * 7 % n, turn * 3 % n);
        let mut all = Problems::new();
        for &i in &order {
            all.add(problems[i].clone());
        }
        assert_eq!(all.len(), problems.len());
        let told: Vec<_> = all
            .in_order()
            .iter()
            .map(|p| (p.field(), p.code()))
            .collect();
        assert_eq!(told, expected, "added as {order:?}");
        assert_eq!(all.in_order(), problems, "added as {order:?}");
    }
}

#[test]
fn the_codes_are_those_of_the_table_24_6_2() {
    let names = Code::ALL.map(Code::name);
    assert_eq!(
        names,
        [
            "required",
            "type",
            "range",
            "length",
            "pattern",
            "unknown",
            "not_found",
            "unique",
            "require",
            "custom"
        ]
    );
    assert!(Code::ALL.is_sorted());
    for (i, code) in Code::ALL.into_iter().enumerate() {
        assert_eq!(code as usize, i);
    }
}

#[test]
fn a_path_is_written_as_a_key_is_24_6_1() {
    let body = Position::whole(0);
    let line = body.field(3, "lines").element("10");
    for (position, path) in [
        (body.field(0, "email"), "email"),
        (body.field(1, "address").field(0, "city"), "address.city"),
        (line.field(0, "sku"), "lines.10.sku"),
        (line.clone(), "lines.10"),
        (body.member(0, "extra"), "extra"),
        (Position::named(1, "page"), "page"),
        (Position::named(1, "filter").field(0, "from"), "filter.from"),
        (body.field(2, "tags").value(4), "tags"),
        (body.clone(), ""),
    ] {
        assert_eq!(position.path(), path);
        assert_eq!(position.has_path(), !path.is_empty());
        assert_eq!(format!("{position:?}"), format!("Position({path:?})"));
    }
}

#[test]
fn a_way_can_be_longer_than_the_native_stack_is_deep() {
    let run = || {
        let start = Position::whole(0);
        let way = |last: u32| {
            let steps = (0..100_000).map(|i| if i == 99_999 { last } else { i % 2 });
            steps.fold(start.clone(), |at, i| at.field(i, "f"))
        };
        let (a, b) = (way(0), way(1));
        assert_eq!(a.cmp(&b), Ordering::Less);
        assert_eq!(a.path().len(), 199_999);
        // One that another way goes through is kept as long as that is.
        let longer = a.field(0, "f");
        drop(a);
        drop(b);
        assert_eq!(longer.path().len(), 200_001);
    };
    let thread = std::thread::Builder::new().stack_size(256 << 10);
    thread.spawn(run).unwrap().join().unwrap();
}

#[test]
fn what_belongs_to_no_field_has_no_path_24_6_1() {
    let body = Position::whole(0);
    let nested = body.field(1, "address");
    // An invariant of a nested record too (§15.4(9)).
    assert_eq!(at(&nested, Code::Require).field(), "");
    assert_eq!(at(&body, Code::Type).field(), "");
    assert_eq!(at(&nested, Code::Required).field(), "address");
}

#[test]
fn fields_come_as_declared_depth_first_24_6_4() {
    let body = Position::whole(0);
    let (b, a) = (body.field(0, "b"), body.field(1, "a"));
    in_this_order(&[
        at(&b, Code::Required),
        at(&b.field(0, "z"), Code::Type),
        at(&b.field(1, "y").field(0, "x"), Code::Type),
        at(&b.field(1, "y").field(5, "a"), Code::Required),
        at(&b.field(2, "x"), Code::Range),
        at(&a, Code::Type),
        at(&a.field(0, "a"), Code::Type),
        at(&body.field(2, "0"), Code::Length),
    ]);
}

#[test]
fn elements_come_by_their_index_as_a_number_24_6_4() {
    let body = Position::whole(0);
    let lines = body.field(0, "lines");
    let sku = |i: &str| at(&lines.element(i).field(0, "sku"), Code::Required);
    let qty = |i: &str| at(&lines.element(i).field(1, "qty"), Code::Type);
    in_this_order(&[
        at(&lines, Code::Length),
        sku("0"),
        qty("0"),
        qty("2"),
        sku("10"),
        qty("10"),
        sku("99999999999999999999999999998"),
        sku("99999999999999999999999999999"),
        sku("100000000000000000000000000000"),
        at(&body.field(1, "after"), Code::Required),
    ]);
}

#[test]
fn a_list_and_a_record_come_before_what_lies_in_them_24_6_4() {
    let body = Position::whole(0);
    let list = body.field(0, "list");
    in_this_order(&[
        at(&list, Code::Length),
        at(&list.element("0"), Code::Type),
        at(&list.element("1"), Code::Required),
        at(&list.element("1").field(0, "a"), Code::Required),
    ]);
}

#[test]
fn several_at_one_field_come_by_code_24_6_4() {
    let field = Position::whole(0).field(0, "a");
    let all: Vec<_> = Code::ALL
        .into_iter()
        .filter(|c| *c != Code::Require)
        .map(|c| at(&field, c))
        .collect();
    in_this_order(&all);
}

#[test]
fn the_values_of_a_list_are_one_place_24_6_4() {
    let tags = Position::whole(0).field(0, "tags");
    in_this_order(&[
        at(&tags.value(1), Code::Required),
        at(&tags.value(0), Code::Type),
        at(&tags.value(3), Code::Type),
        // The list's own first, then by value, then by check.
        at(&tags, Code::Length).of_check(5),
        at(&tags.value(0), Code::Length).of_check(2),
        at(&tags.value(0), Code::Length).of_check(4),
        at(&tags.value(2), Code::Length).of_check(1),
        at(&tags.value(0), Code::Pattern),
        at(&Position::whole(0).field(1, "next"), Code::Required),
    ]);
}

#[test]
fn unknown_members_follow_the_fields_of_their_record_24_6_4() {
    let body = Position::whole(0);
    let inner = body.field(0, "inner");
    in_this_order(&[
        at(&inner.field(0, "z"), Code::Required),
        at(&inner.field(9, "y"), Code::Required),
        at(&inner.member(0, "b"), Code::Unknown),
        at(&inner.member(1, "a"), Code::Unknown),
        at(&body.field(1, "last"), Code::Type),
        at(&body.member(0, "zz"), Code::Unknown),
        at(&body.member(7, "aa"), Code::Unknown),
        at(&body, Code::Require),
    ]);
}

#[test]
fn those_without_a_field_come_last_24_6_4() {
    let (query, body) = (Position::whole(0), Position::whole(1));
    let line = |i: &str| body.field(3, "lines").element(i);
    in_this_order(&[
        at(&Position::named(0, "page"), Code::Type),
        at(&body.field(9, "z"), Code::Required),
        at(&query, Code::Type),
        at(&body.field(0, "a"), Code::Require),
        at(&line("2"), Code::Require).of_check(0),
        at(&line("2"), Code::Require).of_check(1),
        at(&line("10"), Code::Require),
    ]);
}

#[test]
fn inputs_come_by_their_number() {
    let named = |i, name| at(&Position::named(i, name), Code::Type);
    in_this_order(&[
        named(0, "z"),
        named(1, "a"),
        at(&Position::whole(2).field(0, "m"), Code::Required),
        at(&Position::whole(2).field(1, "b"), Code::NotFound),
        named(3, "a"),
        named(10, "a"),
    ]);
    // Two lists joined.
    let mut body = Problems::new();
    body.add(at(&Position::whole(1).field(0, "a"), Code::Type));
    let mut query = Problems::new();
    query.add(named(0, "q"));
    body.append(query);
    assert_eq!(
        list(&mut body),
        [("q".into(), "type"), ("a".into(), "type")]
    );
}

#[test]
fn a_problem_added_later_finds_its_place() {
    let body = Position::whole(0);
    let mut all = Problems::new();
    assert!(all.is_empty());
    all.add(at(&body.field(1, "b"), Code::Type));
    all.add(at(&body.field(0, "a"), Code::Length));
    assert_eq!(all.in_order().len(), 2);
    all.add(at(&body.field(0, "a"), Code::NotFound));
    all.add(at(&body.field(0, "a"), Code::Range));
    let expected = ["range", "length", "not_found", "type"];
    assert_eq!(
        list(&mut all).iter().map(|p| p.1).collect::<Vec<_>>(),
        expected
    );
}

fn message(code: Code, detail: Detail<'_>) -> String {
    let problem = Problem::new(Position::whole(0).field(0, "secret_name"), code).with(detail);
    problem.message().into_owned()
}

#[test]
fn a_message_may_name_the_bound() {
    let range = |low, high, below| Limit::Range { low, high, below };
    let int = |n| Some(Number::Int(n));
    let one_and_a_half = Some(Number::Decimal(15 * 10i128.pow(17)));
    for (limit, unit, text) in [
        (
            range(int(1), int(5), false),
            Unit::Items,
            "This must be between 1 and 5.",
        ),
        (
            range(int(1), int(5), true),
            Unit::Items,
            "This must be at least 1 and less than 5.",
        ),
        (
            range(int(-3), None, false),
            Unit::Items,
            "This must be at least -3.",
        ),
        (
            range(None, int(5), false),
            Unit::Items,
            "This must be at most 5.",
        ),
        (
            range(None, int(5), true),
            Unit::Items,
            "This must be less than 5.",
        ),
        (range(int(5), int(5), false), Unit::Items, "This must be 5."),
        (
            range(one_and_a_half, None, false),
            Unit::Items,
            "This must be at least 1.5.",
        ),
        (
            range(Some(Number::Float(0.5f64.to_bits())), None, false),
            Unit::Items,
            "This must be at least 0.5.",
        ),
        (
            range(None, Some(Number::Duration(90_000_000)), false),
            Unit::Items,
            "This must be at most PT1M30S.",
        ),
        (
            Limit::Scale(0),
            Unit::Items,
            "This must have no decimal places.",
        ),
        (
            Limit::Scale(1),
            Unit::Items,
            "This must have at most 1 decimal place.",
        ),
        (
            Limit::Scale(2),
            Unit::Items,
            "This must have at most 2 decimal places.",
        ),
        (
            Limit::Count {
                low: 2,
                high: Some(4),
            },
            Unit::Characters,
            "This must have 2 to 4 characters.",
        ),
        (
            Limit::Count { low: 1, high: None },
            Unit::Characters,
            "This must have at least 1 character.",
        ),
        (
            Limit::Count {
                low: 0,
                high: Some(1),
            },
            Unit::Items,
            "This must have at most 1 item.",
        ),
        (
            Limit::Count {
                low: 3,
                high: Some(3),
            },
            Unit::Bytes,
            "This must have exactly 3 bytes.",
        ),
        (
            Limit::Count { low: 2, high: None },
            Unit::Entries,
            "This must have at least 2 entries.",
        ),
    ] {
        assert_eq!(message(Code::Range, Detail::Limit(&limit, unit)), text);
    }
}

#[test]
fn every_message_is_a_sentence() {
    let expected = [
        Expected::Bool,
        Expected::Int,
        Expected::Decimal,
        Expected::Float,
        Expected::Date,
        Expected::Time,
        Expected::Duration,
        Expected::Id,
        Expected::Choice,
        Expected::Path,
        Expected::Url,
        Expected::Text,
        Expected::File,
        Expected::Bytes,
        Expected::List,
        Expected::Object,
    ];
    for code in Code::ALL {
        for detail in expected
            .map(Detail::Expected)
            .into_iter()
            .chain([Detail::None])
        {
            let text = message(code, detail);
            assert!(
                text.starts_with("This ") || text.starts_with("These "),
                "{text}"
            );
            assert!(text.ends_with('.') && text.len() < 70, "{text}");
            assert!(!text.contains("secret_name"), "{text}");
        }
    }
}

#[test]
fn the_program_says_what_it_says_24_6_3() {
    assert_eq!(message(Code::Require, Detail::Message("no dot")), "no dot");
    assert_eq!(message(Code::Custom, Detail::Made("made".into())), "made");
}

#[test]
fn the_field_errors_are_a_list_of_records_24_6() {
    // In another order than the specification's, which only a table of
    // descriptors could have.
    for names in [["field", "code", "message"], ["message", "field", "code"]] {
        let error = decl("FieldError", names.map(|n| req(n, T::Str)));
        let world = World::new(vec![error], &[T::rec("FieldError").list()], vec![]);
        let list = &world.descs[world.desc(&T::rec("FieldError").list())];
        let errors = within_region_of(&world, &(), |cx, ()| {
            let mut all = Problems::new();
            let body = Position::whole(0);
            all.add(at(&body, Code::Require).with(Detail::Message("no")));
            all.add(at(&body.field(0, "a").element("3"), Code::Required));
            let mut empty = Problems::new();
            let empty = empty
                .field_errors(cx, cx.descs().get(list.id()).unwrap())
                .unwrap();
            assert_eq!(empty.val().list_len(), Some(0));
            let list = cx.descs().get(list.id()).unwrap();
            show_value(&ryo_rt::abi::Value::Obj(
                all.field_errors(cx, list).unwrap(),
            ))
        });
        let record = |field: &str, code: &str, message: &str| {
            let value = |n: &str| match n {
                "field" => format!("field: {field:?}"),
                "code" => format!("code: {code:?}"),
                _ => format!("message: {message:?}"),
            };
            format!("{{{}}}", names.map(value).join(", "))
        };
        let expected = [
            record("a.3", "required", "This is required."),
            record("", "require", "no"),
        ];
        assert_eq!(errors, format!("[{}]", expected.join(", ")));
    }
}

#[test]
fn field_errors_of_another_type_are_a_fault() {
    let names = ["field", "code", "message"];
    let wrong = [
        decl(
            "E",
            names[..2]
                .iter()
                .map(|n| req(*n, T::Str))
                .collect::<Vec<_>>(),
        ),
        decl(
            "E",
            [
                req("field", T::Str),
                req("code", T::Int),
                req("message", T::Str),
            ],
        ),
        decl(
            "E",
            ["field", "code", "message", "more"].map(|n| req(n, T::Str)),
        ),
    ];
    for error in wrong {
        let world = World::new(vec![error], &[T::rec("E").list()], vec![]);
        for ty in [T::rec("E").list(), T::rec("E")] {
            let id = world.desc(&ty);
            within_region_of(&world, &(), |cx, ()| {
                let desc = cx.descs().get(id).unwrap();
                assert!(Problems::new().field_errors(cx, desc).is_err());
            });
        }
    }
}

/// A way by its steps: the input, then fields, elements and members.
#[derive(Clone, Debug)]
enum S {
    Field(u32),
    Element(u64),
    Member(u32),
}

fn position(input: u32, steps: &[S]) -> Position<'static> {
    let start = Position::whole(input);
    steps.iter().fold(start, |at, step| match step {
        S::Field(i) => at.field(*i, "f"),
        S::Element(i) => at.element(&i.to_string()),
        S::Member(i) => at.member(*i, "m"),
    })
}

/// The same way as numbers that are compared one after the other.
fn numbers(input: u32, steps: &[S]) -> Vec<(u8, u64)> {
    let step = |s: &S| match s {
        S::Field(i) => (0, u64::from(*i)),
        S::Element(i) => (1, *i),
        S::Member(i) => (2, u64::from(*i)),
    };
    let first = (0, u64::from(input));
    std::iter::once(first)
        .chain(steps.iter().map(step))
        .collect()
}

fn way() -> impl Strategy<Value = (u32, Vec<S>)> {
    let step = prop_oneof![
        (0..3u32).prop_map(S::Field),
        prop_oneof![0..3u64, 9..12u64, any::<u64>()].prop_map(S::Element),
        (0..2u32).prop_map(S::Member),
    ];
    (0..2u32, proptest::collection::vec(step, 0..5))
}

proptest! {
    #![proptest_config(ProptestConfig {
        cases: 4096,
        failure_persistence: None,
        ..ProptestConfig::default()
    })]

    #[test]
    fn positions_are_ordered_step_by_step(a in way(), b in way(), shared in 0..5usize) {
        // Two ways that part somewhere, one of them made from the other.
        let start = &a.1[..shared.min(a.1.len())];
        let base = position(a.0, start);
        let rest = b.1.iter().fold(base, |at, step| match step {
            S::Field(i) => at.field(*i, "f"),
            S::Element(i) => at.element(&i.to_string()),
            S::Member(i) => at.member(*i, "m"),
        });
        let steps: Vec<S> = start.iter().chain(&b.1).cloned().collect();
        let expected = numbers(a.0, &a.1).cmp(&numbers(a.0, &steps));
        prop_assert_eq!(position(a.0, &a.1).cmp(&rest), expected);
        prop_assert_eq!(position(b.0, &b.1).cmp(&position(a.0, &a.1)),
            numbers(b.0, &b.1).cmp(&numbers(a.0, &a.1)));
        prop_assert_eq!(rest.cmp(&rest.clone()), Ordering::Equal);
        prop_assert_eq!(rest.clone().value(0).cmp(&rest), Ordering::Greater);
    }
}
