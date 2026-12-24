//! The rules of §15.4, at their edges.

#![forbid(unsafe_code)]

mod form_support;

use form_support::*;
use ryo_codec::form::node_of;
use ryo_codec::text::Shape;
use ryo_plan::codec::{Boundary, Check, Limit, Number};
use ryo_rt::desc::DescId;

#[test]
fn the_example_of_the_order() {
    let line = decl("Line", [req("sku", T::Str), req("qty", T::Int)]);
    let form = decl(
        "Form",
        [
            req("title", T::Str.with([count(1, None)])),
            req("tags", T::Str.list().null()),
            req("lines", T::rec("Line").list()),
            req("gift", T::Bool),
        ],
    );
    let world = World::new(vec![line, form], &[T::rec("Form")], vec![]);
    let text = "title=&lines.10.sku=b&lines.2.sku=a&lines.2.qty=x&tags=&n=1";
    let got = read(&world, 0, BODY, text);
    assert_eq!(
        got.codes(),
        [
            ("title", "length"),
            ("lines.2.qty", "type"),
            ("lines.10.qty", "required")
        ]
    );
    let text = "title=t&lines.10.sku=b&lines.2.sku=a&lines.2.qty=1&lines.10.qty=2&tags=&n=1";
    assert_eq!(
        read(&world, 0, BODY, text).good(),
        r#"{title: "t", tags: null, lines: [{sku: "a", qty: 1}, {sku: "b", qty: 2}], gift: false}"#
    );
}

/// The record `Address { city: str, zip: int }`.
fn address() -> Decl {
    decl("Address", [req("city", T::Str), req("zip", T::Int)])
}

/// The record `Line { sku: str, qty: int }`.
fn line() -> Decl {
    decl("Line", [req("sku", T::Str), req("qty", T::Int)])
}

/// Reads a body with these fields, which may use `Address` and `Line`.
fn form(fields: impl Into<Vec<F>>, text: &str) -> Got {
    in_place(fields, BODY, text)
}

fn in_place(fields: impl Into<Vec<F>>, place: ryo_codec::form::Place<'_>, text: &str) -> Got {
    let decls = vec![address(), line(), decl("Form", fields)];
    let world = World::new(decls, &[T::rec("Form")], vec![]).constants([int(7), yes()]);
    read(&world, 0, place, text)
}

// Rule 1: keys are paths.

#[test]
fn a_name_is_a_field_15_4_1() {
    let fields = [req("a", T::Str), req("b_c", T::Str), req("é", T::Str)];
    let got = form(fields, "b_c=2&%C3%A9=3&a=1");
    assert_eq!(got.good(), r#"{a: "1", b_c: "2", é: "3"}"#);
    // Letter by letter.
    let got = form(
        [req("name", T::Str)],
        "Name=x&name+=x&+name=x&nam=x&names=x&=x",
    );
    assert_eq!(got.codes(), [("name", "required")]);
}

#[test]
fn two_spellings_of_one_key_are_one_15_4_1() {
    let got = form([req("a", T::Str.list())], "a=1&%61=2&a=3");
    assert_eq!(got.good(), r#"{a: ["1", "2", "3"]}"#);
    // Decoded, and then parted.
    let got = form([req("to", T::rec("Address"))], "to%2Ecity=x&%74o.%7aip=1");
    assert_eq!(got.good(), r#"{to: {city: "x", zip: 1}}"#);
}

#[test]
fn a_point_leads_into_a_record_15_4_1() {
    let deep = decl("Deep", [req("inner", T::rec("Address")), req("n", T::Int)]);
    let outer = decl("Outer", [req("deep", T::rec("Deep"))]);
    let world = World::new(vec![address(), deep, outer], &[T::rec("Outer")], vec![]);
    let text = "deep.inner.zip=1&deep.n=2&deep.inner.city=x";
    let got = read(&world, 0, BODY, text);
    assert_eq!(got.good(), r#"{deep: {inner: {city: "x", zip: 1}, n: 2}}"#);
    let got = read(&world, 0, BODY, "deep.inner.zip=x");
    let codes = [
        ("deep.inner.city", "required"),
        ("deep.inner.zip", "type"),
        ("deep.n", "required"),
    ];
    assert_eq!(got.codes(), codes);
}

#[test]
fn a_repeated_key_fills_a_list_as_submitted_15_4_1() {
    let tags = |t: T| [req("tags", t.list())];
    assert_eq!(
        form(tags(T::Int), "tags=3&tags=1&x=9&tags=2").good(),
        "{tags: [3, 1, 2]}"
    );
    assert_eq!(form(tags(T::Int), "tags=3").good(), "{tags: [3]}");
    assert_eq!(
        form(tags(T::Str), "tags=a&tags=a").good(),
        r#"{tags: ["a", "a"]}"#
    );
    let choice = T::Choice(vec!["a", "b"]);
    assert_eq!(
        form(tags(choice), "tags=b&tags=a").good(),
        "{tags: [case 1, case 0]}"
    );
    assert_eq!(
        form(tags(T::Bool), "tags=on&tags=0").good(),
        "{tags: [true, false]}"
    );
    assert_eq!(form(tags(T::Path), "tags=/a").good(), "{tags: [</a>]}");
}

#[test]
fn indices_put_elements_in_order_and_leave_no_holes_15_4_1() {
    let lines = [req("lines", T::rec("Line").list())];
    let line = |i: &str, n: u32| format!("lines.{i}.sku=s{n}&lines.{i}.qty={n}&");
    let text = line("100", 4) + &line("9", 1) + &line("0", 0) + &line("10", 2) + &line("99", 3);
    let shown = |n: u32| format!(r#"{{sku: "s{n}", qty: {n}}}"#);
    let all: Vec<String> = (0..5).map(shown).collect();
    let got = form(lines, &text);
    assert_eq!(got.good(), format!("{{lines: [{}]}}", all.join(", ")));
}

#[test]
fn an_index_has_any_number_of_digits_15_4_1() {
    let lines = [req("lines", T::rec("Line").list())];
    // Around 2^64, and far beyond.
    let long = "1".repeat(400);
    let mut text = String::new();
    let indices = [
        "18446744073709551616",
        "18446744073709551615",
        "2",
        &long,
        "36893488147419103234",
    ];
    for (n, i) in (0..).zip(indices) {
        text += &format!("lines.{i}.sku=a&lines.{i}.qty={n}&");
    }
    let got = form(lines.clone(), &text);
    let order: Vec<String> = [2, 1, 0, 4, 3]
        .map(|n| format!(r#"{{sku: "a", qty: {n}}}"#))
        .into();
    assert_eq!(got.good(), format!("{{lines: [{}]}}", order.join(", ")));
    let got = form(lines, &format!("lines.{long}.sku=a"));
    assert_eq!(got.codes(), [(&*format!("lines.{long}.qty"), "required")]);
}

#[test]
fn an_index_written_otherwise_makes_the_key_unknown_15_4_1() {
    let lines = || [req("lines", T::rec("Line").list().null()), req("n", T::Int)];
    let wrong = [
        "00", "01", "007", "x", "1x", "+1", "-1", "-0", "1e1", "0x1", "%20", "1+", "", "١", "½",
    ];
    for index in wrong {
        let text = format!("lines.{index}.sku=a&lines.{index}.qty=x&n=1");
        assert_eq!(
            form(lines(), &text).good(),
            "{lines: null, n: 1}",
            "{index}"
        );
    }
    assert_eq!(
        form(lines(), "lines.0.qty=x&n=1").codes(),
        [("lines.0.sku", "required"), ("lines.0.qty", "type"),]
    );
}

#[test]
fn paths_use_the_indices_as_submitted_15_4_1() {
    let lines = [req("lines", T::rec("Line").list())];
    let got = form(lines, "lines.7.sku=a&lines.3.qty=1&lines.12.qty=x");
    let codes = [
        ("lines.3.sku", "required"),
        ("lines.7.qty", "required"),
        ("lines.12.sku", "required"),
        ("lines.12.qty", "type"),
    ];
    assert_eq!(got.codes(), codes);
}

#[test]
fn a_list_can_lie_in_an_element_15_4_1() {
    let order = decl(
        "Order",
        [
            req("lines", T::rec("Line").list()),
            req("tags", T::Str.list()),
        ],
    );
    let all = decl("All", [req("orders", T::rec("Order").list())]);
    let world = World::new(vec![line(), order, all], &[T::rec("All")], vec![]);
    let text = "orders.5.tags=z&orders.5.lines.1.sku=c&orders.5.lines.1.qty=3\
        &orders.0.lines.4.sku=b&orders.0.lines.4.qty=2&orders.0.lines.2.sku=a\
        &orders.0.lines.2.qty=1&orders.0.tags=x&orders.0.tags=y";
    let got = read(&world, 0, BODY, text);
    assert_eq!(
        got.good(),
        r#"{orders: [{lines: [{sku: "a", qty: 1}, {sku: "b", qty: 2}], tags: ["x", "y"]}, {lines: [{sku: "c", qty: 3}], tags: ["z"]}]}"#
    );
}

#[test]
fn a_type_can_contain_itself_15_4_1() {
    let tree = decl(
        "Tree",
        [
            req("name", T::Str),
            opt("next", T::rec("Tree")),
            opt("all", T::rec("Tree").list()),
        ],
    );
    let world = World::new(vec![tree], &[T::rec("Tree")], vec![]);
    let got = read(
        &world,
        0,
        BODY,
        "name=a&next.name=b&next.all.3.name=d&next.all.1.name=c",
    );
    let leaf = |n| format!(r#"{{name: "{n}", next: absent, all: absent}}"#);
    let next = format!(
        r#"{{name: "b", next: absent, all: [{}, {}]}}"#,
        leaf('c'),
        leaf('d')
    );
    assert_eq!(
        got.good(),
        format!(r#"{{name: "a", next: {next}, all: absent}}"#)
    );
}

// Rule 2: values are text forms, without blanks around them.

#[test]
fn a_value_is_the_form_of_its_type_15_4_2() {
    for (ty, text, value) in [
        (T::Int, "-5", "-5"),
        (T::Decimal, "1.5", "1500000000000000000e-18"),
        (T::Float, "1e3", "1000"),
        (T::Choice(vec!["a", "b"]), "b", "case 1"),
        (T::Path, "/a", "</a>"),
        (T::Url, "https://a/%3Fb", "<https://a/?b>"),
        (T::IdInt("Year"), "7", "7"),
        (T::Secret, "x", "secret \"x\""),
    ] {
        let got = form([req("a", ty.clone())], &format!("a={text}"));
        assert_eq!(got.good(), format!("{{a: {value}}}"), "{ty:?}");
    }
}

#[test]
fn a_value_that_is_not_the_form_is_of_another_type_15_4_2() {
    for (ty, text) in [
        (T::Int, "01"),
        (T::Int, "%2B1"),
        (T::Int, "1+2"),
        (T::Int, "1,000"),
        (T::Decimal, "1e1"),
        (T::Float, "nan"),
        (T::Date, "2023-02-29"),
        (T::Time, "2023-02-28T24:00:00Z"),
        (T::Duration, "5"),
        (T::Choice(vec!["a"]), "A"),
        (T::Id("Note"), "note_01HZ8Y3N5Q7R9T1V3W5X7Z9ADZ"),
        (T::Path, "a"),
        (T::Url, "ftp://a"),
    ] {
        let got = form([req("a", ty.clone())], &format!("a={text}"));
        assert_eq!(got.codes(), [("a", "type")], "{ty:?} {text}");
    }
}

#[test]
fn blanks_around_a_value_are_removed_15_4_2() {
    // Those of ASCII, and of no other alphabet.
    let blanks = "%20%09%0A%0C%0D+";
    let got = form([req("a", T::Int)], &format!("a={blanks}5{blanks}"));
    assert_eq!(got.good(), "{a: 5}");
    for other in ["%0B", "%00", "%C2%A0", "%E2%80%83", "%1F"] {
        for text in [format!("a={other}5"), format!("a=5{other}")] {
            assert_eq!(
                form([req("a", T::Int)], &text).codes(),
                [("a", "type")],
                "{text}"
            );
        }
    }
    let got = form([req("a", T::Int)], "a=1+2");
    assert_eq!(got.codes(), [("a", "type")], "not within it");
}

#[test]
fn a_str_keeps_its_blanks_15_4_2() {
    let keeps = |ty: T| form([req("a", ty)], "a=+x%0D%0A").value;
    assert_eq!(keeps(T::Str).as_deref(), Some("{a: \" x\\r\\n\"}"));
    // With refinements it is still a `str`, and in a list.
    assert_eq!(
        keeps(T::Str.with([count(1, Some(4))])).as_deref(),
        Some("{a: \" x\\r\\n\"}")
    );
    assert_eq!(keeps(T::Str.null()).as_deref(), Some("{a: \" x\\r\\n\"}"));
    assert_eq!(keeps(T::Str.list()).as_deref(), Some("{a: [\" x\\r\\n\"]}"));
    let got = form([req("a", T::Str.with([count(0, Some(3))]))], "a=+x%0D%0A");
    assert_eq!(got.codes(), [("a", "length")], "they count");
}

#[test]
fn every_other_type_loses_them_15_4_2() {
    let cases = [
        (T::Bool, "on", "true"),
        (T::Choice(vec!["a"]), "a", "case 0"),
        // By the letter of the rule, a `secret` too, and an `id` whose key is
        // a `str`.
        (T::Secret, "pass word", "secret \"pass word\""),
        (T::IdStr("Country"), "fr", "\"fr\""),
        (T::Path, "/a", "</a>"),
        (T::Int.list(), "1", "[1]"),
    ];
    for (ty, text, value) in cases {
        let got = form([req("a", ty.clone())], &format!("a=%09{text}+"));
        assert_eq!(got.good(), format!("{{a: {value}}}"), "{ty:?}");
    }
    let got = form([req("a", T::Secret.with([count(3, None)]))], "a=+ab+");
    assert_eq!(got.codes(), [("a", "length")]);
}

#[test]
fn a_value_keeps_every_character_15_4_2() {
    let got = form([req("a", T::Str)], "a=%00%0D%0A%7F");
    assert_eq!(got.good(), "{a: \"\\0\\r\\n\\u{7f}\"}");
}

// Rule 3: empty values.

#[test]
fn an_empty_value_is_absent_where_it_may_be_15_4_3() {
    for ty in [
        T::Int,
        T::Str,
        T::Date,
        T::Secret,
        T::Choice(vec!["a"]),
        T::Bool,
        T::IdStr("C"),
    ] {
        let got = form([req("a", ty.clone().null()), opt("b", ty.clone())], "a=&b=");
        assert_eq!(got.good(), "{a: null, b: absent}", "{ty:?}");
    }
    let got = form(
        [constant("a", T::Int, 0), constant("b", T::Int.null(), 0)],
        "a=&b=",
    );
    assert_eq!(got.good(), "{a: 7, b: 7}");
    let got = form([opt("a", T::Int.null())], "a=");
    assert_eq!(got.good(), "{a: absent}", "absent before `null`");
}

#[test]
fn an_empty_required_str_is_empty_15_4_3() {
    assert_eq!(form([req("a", T::Str)], "a=").good(), r#"{a: ""}"#);
    assert_eq!(form([req("a", T::Str)], "a").good(), r#"{a: ""}"#);
    let got = form([req("a", T::Str.with([count(1, None)]))], "a=");
    assert_eq!(got.codes(), [("a", "length")]);
    assert_eq!(form([req("a", T::Str)], "").codes(), [("a", "required")]);
}

#[test]
fn an_empty_value_of_another_required_type_is_required_15_4_3() {
    let types = [
        T::Int,
        T::Decimal,
        T::Float,
        T::Bool,
        T::Date,
        T::Time,
        T::Duration,
        T::Secret,
        T::Choice(vec!["a"]),
        T::Id("Note"),
        T::IdStr("Country"),
        T::Path,
        T::Url,
        T::File,
    ];
    for ty in types {
        for text in ["a=", "a", "a=+", "a=%09%0D%0A"] {
            let got = form([req("a", ty.clone())], text);
            assert_eq!(got.codes(), [("a", "required")], "{ty:?} {text}");
        }
    }
}

#[test]
fn what_is_empty_without_its_blanks_is_empty_15_4_3() {
    let got = form(
        [req("a", T::Int.null()), opt("b", T::Secret)],
        "a=+&b=%20%0A",
    );
    assert_eq!(got.good(), "{a: null, b: absent}");
    // A `str` has no blanks removed, so it is not empty.
    let got = form([req("a", T::Str.null()), opt("b", T::Str)], "a=+&b=%0A");
    assert_eq!(got.good(), r#"{a: " ", b: "\n"}"#);
}

#[test]
fn an_empty_value_is_not_checked_15_4_3() {
    let got = form([req("a", T::Int.with([within(1, 9)]).null())], "a=");
    assert_eq!(got.good(), "{a: null}");
    let got = form([opt("a", T::Str.with([count(3, None)]))], "a=");
    assert_eq!(got.good(), "{a: absent}");
}

// Rule 4: `bool`.

#[test]
fn a_bool_has_six_words_15_4_4() {
    for place in [BODY, QUERY] {
        for (text, value) in [
            ("true", true),
            ("on", true),
            ("1", true),
            ("false", false),
            ("off", false),
            ("0", false),
            ("+on+", true),
        ] {
            let got = in_place([req("a", T::Bool)], place, &format!("a={text}"));
            assert_eq!(got.good(), format!("{{a: {value}}}"), "{text}");
        }
        for text in [
            "yes",
            "no",
            "True",
            "ON",
            "2",
            "00",
            "t",
            "null",
            "true,true",
        ] {
            let got = in_place([req("a", T::Bool)], place, &format!("a={text}"));
            assert_eq!(got.codes(), [("a", "type")], "{text}");
        }
    }
}

#[test]
fn an_absent_bool_of_a_body_is_false_15_4_4() {
    assert_eq!(form([req("a", T::Bool)], "").good(), "{a: false}");
    // Whatever its default, which is `true` here.
    assert_eq!(form([constant("a", T::Bool, 1)], "").good(), "{a: false}");
    assert_eq!(
        form([computed("a", T::Bool, 9)], "").good(),
        "{a: false}",
        "not computed"
    );
}

#[test]
fn an_absent_bool_of_a_query_takes_its_default_15_4_4() {
    assert_eq!(
        in_place([constant("a", T::Bool, 1)], QUERY, "").good(),
        "{a: true}"
    );
    assert_eq!(
        in_place([req("a", T::Bool)], QUERY, "").good(),
        "{a: false}"
    );
}

#[test]
fn an_absent_bool_that_may_be_absent_is_so_15_4_4() {
    for place in [BODY, QUERY] {
        let fields = [
            req("a", T::Bool.null()),
            opt("b", T::Bool),
            opt("c", T::Bool.null()),
        ];
        let got = in_place(fields, place, "");
        assert_eq!(got.good(), "{a: null, b: absent, c: absent}");
        let got = in_place([constant("a", T::Bool.null(), 1)], place, "");
        assert_eq!(
            got.good(),
            "{a: true}",
            "it is nullable, so its default holds"
        );
    }
}

#[test]
fn an_empty_bool_follows_the_rule_of_empty_values_15_4_4() {
    for place in [BODY, QUERY] {
        let got = in_place([req("a", T::Bool)], place, "a=");
        assert_eq!(got.codes(), [("a", "required")]);
        let got = in_place(
            [req("a", T::Bool.null()), opt("b", T::Bool)],
            place,
            "a=&b=",
        );
        assert_eq!(got.good(), "{a: null, b: absent}");
    }
    // With a default it counts as absent, and an absent one of a body is
    // `false`.
    assert_eq!(form([constant("a", T::Bool, 1)], "a=").good(), "{a: false}");
    assert_eq!(
        in_place([constant("a", T::Bool, 1)], QUERY, "a=").good(),
        "{a: true}"
    );
}

#[test]
fn an_unticked_box_in_an_element_is_false_15_4_4() {
    let item = decl("Item", [req("n", T::Int), req("done", T::Bool)]);
    let world = World::new(
        vec![item, decl("Form", [req("items", T::rec("Item").list())])],
        &[T::rec("Form")],
        vec![],
    );
    let got = read(&world, 0, BODY, "items.0.n=1&items.1.n=2&items.1.done=on");
    assert_eq!(
        got.good(),
        "{items: [{n: 1, done: false}, {n: 2, done: true}]}"
    );
}

#[test]
fn a_bool_in_a_list_is_never_absent_15_4_4() {
    let got = form([req("a", T::Bool.list())], "");
    assert_eq!(got.codes(), [("a", "required")]);
    let got = form([req("a", T::Bool.list())], "a=&a=1");
    assert_eq!(got.codes(), [("a", "required")]);
}

// Rule 5: a key given twice.

#[test]
fn the_last_value_counts_15_4_5() {
    assert_eq!(form([req("a", T::Int)], "a=1&a=2&a=3").good(), "{a: 3}");
    assert_eq!(form([req("a", T::Int)], "a=x&a=2").good(), "{a: 2}");
    assert_eq!(form([req("a", T::Int)], "a=2&a=x").codes(), [("a", "type")]);
    // The hidden field before a box.
    assert_eq!(form([req("a", T::Bool)], "a=0&a=on").good(), "{a: true}");
    let got = form(
        [req("to", T::rec("Address"))],
        "to.zip=1&to.city=x&to.zip=2&to.city=y",
    );
    assert_eq!(got.good(), r#"{to: {city: "y", zip: 2}}"#);
    let lines = [req("lines", T::rec("Line").list())];
    let got = form(lines, "lines.0.qty=1&lines.0.sku=a&lines.0.qty=2");
    assert_eq!(got.good(), r#"{lines: [{sku: "a", qty: 2}]}"#);
}

#[test]
fn the_last_value_counts_when_it_is_empty_15_4_5() {
    assert_eq!(
        form([req("a", T::Int.null())], "a=1&a=").good(),
        "{a: null}"
    );
    assert_eq!(
        form([req("a", T::Int)], "a=1&a=").codes(),
        [("a", "required")]
    );
    assert_eq!(form([req("a", T::Str)], "a=1&a=").good(), r#"{a: ""}"#);
    assert_eq!(form([constant("a", T::Int, 0)], "a=1&a=").good(), "{a: 7}");
}

// Rule 6: unknown keys.

#[test]
fn a_key_that_leads_nowhere_does_nothing_15_4_6() {
    let got = form(
        [req("a", T::Int)],
        "b=1&a=1&a.b=2&A=3&=4&.=5&a.=6&.a=7&a..=8&_method=put",
    );
    assert_eq!(got.good(), "{a: 1}");
    // They do not count as the field either.
    assert_eq!(
        form([req("a", T::Int)], "a.b=1").codes(),
        [("a", "required")]
    );
}

#[test]
fn a_key_that_names_a_record_is_unknown_15_4_6() {
    let fields = || {
        [
            req("to", T::rec("Address").null()),
            req("lines", T::rec("Line").list().null()),
        ]
    };
    for text in [
        "to=x",
        "to.=x",
        "to.city.x=1",
        "to.0=x",
        "to.town=x",
        "lines=x",
        "lines.0=x",
        "lines.0.=x",
        "lines.=x",
        "lines.sku=x",
        "lines.x.sku=x",
        "lines.00.sku=x",
        "lines.0.name=x",
        "lines.0.sku.x=1",
        "lines.0.0.sku=x",
        "lines..sku=x",
    ] {
        assert_eq!(
            form(fields(), text).good(),
            "{to: null, lines: null}",
            "{text}"
        );
    }
}

#[test]
fn an_index_after_a_list_of_scalars_is_unknown_15_4_6() {
    let fields = || [req("tags", T::Int.list().null())];
    for text in [
        "tags.0=1",
        "tags.=1",
        "tags%5B%5D=1",
        "tags[]=1",
        "tags.x=1",
    ] {
        assert_eq!(form(fields(), text).good(), "{tags: null}", "{text}");
    }
    assert_eq!(form(fields(), "tags.0=x&tags=1").good(), "{tags: [1]}");
}

#[test]
fn an_unknown_key_makes_no_element_15_4_6() {
    let lines = || [req("lines", T::rec("Line").list())];
    let got = form(
        lines(),
        "lines.0.sku=a&lines.0.qty=1&lines.1.extra=x&lines.2=x&lines.03.qty=1",
    );
    assert_eq!(got.good(), r#"{lines: [{sku: "a", qty: 1}]}"#);
    assert_eq!(
        form(lines(), "lines.0.extra=x").codes(),
        [("lines", "required")]
    );
}

#[test]
fn an_unknown_key_is_refused_only_where_the_text_is_not_well_formed_15_4_6() {
    let got = form([req("a", T::Int)], "a=1&nobody=%ff");
    assert_eq!(got.refused.as_deref(), Some("Malformed"));
    assert_eq!(form([req("a", T::Int)], "a=1&nobody=%00").good(), "{a: 1}");
}

/// What a key leads to is what the page of a rejected form may show of it.
#[test]
fn a_key_leads_to_the_node_that_reads_it() {
    let card = decl(
        "Card",
        [
            req("pin", T::Secret),
            opt("old", T::Secret.list()),
            opt("scan", T::File),
            opt("next", T::rec("Card")),
        ],
    );
    let root = decl(
        "Root",
        [
            req("name", T::Str.null()),
            req("card", T::rec("Card")),
            opt("cards", T::rec("Card").list()),
            opt("days", T::Date.list()),
            opt("raw", T::Json),
        ],
    );
    let roots = [T::rec("Root"), T::Secret, T::rec("Card").list()];
    let world = World::new(vec![card, root], &roots, vec![]);
    let of = |n: usize, name: Option<&str>, key: &str| {
        let program = world.program(world.root(n)).unwrap();
        let node = &program[node_of(&program, name, key)?];
        // The values of a list are what its elements are.
        Some(match node.shape {
            Shape::List(elem) => (true, program[elem].desc),
            _ => (false, node.desc),
        })
    };
    let file = world.desc(&T::File);
    let next = |n: usize| "next.".repeat(n);
    for (key, expected) in [
        ("name", Some((false, DescId::STR))),
        ("card.pin", Some((false, DescId::SECRET))),
        ("card.old", Some((true, DescId::SECRET))),
        ("card.scan", Some((false, file))),
        ("card.next.next.pin", Some((false, DescId::SECRET))),
        ("cards.0.pin", Some((false, DescId::SECRET))),
        (
            "cards.99999999999999999999.old",
            Some((true, DescId::SECRET)),
        ),
        ("days", Some((true, DescId::DATE))),
        // As deep as a value may be, and one more.
        (
            &format!("card.{}pin", next(62)),
            Some((false, DescId::SECRET)),
        ),
        (&format!("card.{}pin", next(63)), None),
        // What fills no field.
        ("", None),
        ("nobody", None),
        ("Name", None),
        ("name.", None),
        ("name.x", None),
        ("card", None),
        ("card.", None),
        ("cards", None),
        ("cards.0", None),
        ("cards.00.pin", None),
        ("cards.x.pin", None),
        ("cards.pin", None),
        ("days.0", None),
        ("raw", None),
    ] {
        assert_eq!(of(0, None, key), expected, "{key}");
    }
    // An input with a name of its own.
    let secret = Some((false, DescId::SECRET));
    assert_eq!(of(1, Some("token"), "token"), secret);
    assert_eq!(of(1, Some("token"), "token.x"), None);
    assert_eq!(of(1, Some("token"), "other"), None);
    assert_eq!(of(2, Some("cards"), "cards.3.pin"), secret);
    assert_eq!(of(2, Some("cards"), "cards"), None);
    assert_eq!(of(2, Some("cards"), "3.pin"), None);
}

// Rule 7: what a form cannot carry.

/// All that no form carries.
fn uncarried() -> [T; 9] {
    [
        T::Json,
        T::Map(Box::new(T::Str)),
        T::Sum("Sum".into()),
        T::Bytes,
        T::Html,
        T::Str.list().list(),
        T::Json.list(),
        T::Map(Box::new(T::Str)).list(),
        T::Bytes.list(),
    ]
}

fn with_sum(fields: impl Into<Vec<F>>, place: ryo_codec::form::Place<'_>, text: &str) -> Got {
    let sum = decl("Sum", [req("one", T::Int)]).sum();
    let world = World::new(vec![sum, decl("Form", fields)], &[T::rec("Form")], vec![]);
    read(&world, 0, place, text)
}

#[test]
fn no_key_leads_to_a_map_or_a_payload_15_4_7() {
    for ty in uncarried() {
        for place in [BODY, QUERY] {
            for text in ["", "a=x&b=x", "a.one=1&a.0=1&a.value=1&a.0.0=1", "a=&b="] {
                let fields = [req("a", ty.clone().null()), opt("b", ty.clone())];
                let got = with_sum(fields, place, text);
                assert_eq!(got.good(), "{a: null, b: absent}", "{ty:?} {text}");
            }
        }
    }
}

#[test]
fn a_map_or_a_payload_that_has_to_be_there_is_required_15_4_7() {
    for ty in uncarried() {
        for text in ["", "a=x", "a.one=1", "a.0=1", "a="] {
            let got = with_sum([req("a", ty.clone())], BODY, text);
            assert_eq!(got.codes(), [("a", "required")], "{ty:?} {text}");
        }
    }
}

#[test]
fn the_default_of_a_map_is_used_whatever_was_sent_15_4_7() {
    let sum = decl("Form", [constant("a", T::Map(Box::new(T::Str)).null(), 0)]);
    let world = World::new(vec![sum], &[T::rec("Form")], vec![]).constants([Answer::Null]);
    assert_eq!(read(&world, 0, BODY, "a=x&a.b=1").good(), "{a: null}");
}

#[test]
fn a_record_of_nothing_a_form_carries_is_never_given_15_4_7() {
    let r = decl("R", [opt("data", T::Json)]);
    let fields = [
        req("a", T::rec("R").null()),
        opt("b", T::rec("R")),
        req("c", T::rec("R")),
        req("d", T::rec("R").list().null()),
    ];
    let world = World::new(vec![r, decl("Form", fields)], &[T::rec("Form")], vec![]);
    let got = read(&world, 0, BODY, "a.data=1&b.data=1&c.data=1&d.0.data=1");
    assert_eq!(
        got.good(),
        "{a: null, b: absent, c: {data: absent}, d: null}"
    );
}

// Rule 8: all errors together, in the order of the declaration.

#[test]
fn all_problems_are_told_in_the_order_of_the_declaration_15_4_8() {
    let fields = [
        req("d", T::Int),
        req("to", T::rec("Address")),
        req("c", T::Str.with([count(2, None)])),
        req("b", T::Bool),
        req("a", T::Int.with([within(0, 9)])),
    ];
    let got = form(fields, "a=10&b=x&c=y&to.zip=z&d=w");
    let codes = [
        ("d", "type"),
        ("to.city", "required"),
        ("to.zip", "type"),
        ("c", "length"),
        ("b", "type"),
        ("a", "range"),
    ];
    assert_eq!(got.codes(), codes);
    assert_eq!(got.value, None);
}

#[test]
fn one_good_field_does_not_hide_a_bad_one_15_4_8() {
    let got = form(
        [req("a", T::Int), req("b", T::Int), req("c", T::Int)],
        "a=1&c=x",
    );
    assert_eq!(got.codes(), [("b", "required"), ("c", "type")]);
}

#[test]
fn every_failed_check_is_told_15_4_8() {
    let ty = T::Decimal.with([
        scale(1),
        Check::Limit(Limit::Range {
            low: None,
            high: Some(Number::Decimal(10i128.pow(18))),
            below: false,
        }),
    ]);
    let got = form([req("a", ty)], "a=2.55");
    assert_eq!(got.codes(), [("a", "range"), ("a", "range")]);
    assert_ne!(got.problems[0].2, got.problems[1].2);
}

#[test]
fn a_message_does_not_tell_what_was_submitted_15_4_8() {
    let fields = [
        req("a", T::Int),
        req("b", T::Secret.with([count(20, None)])),
        req("c", T::Choice(vec!["red"])),
        req("d", T::Path),
    ];
    let got = form(fields, "a=hunter2&b=hunter2&c=hunter2&d=hunter2");
    assert_eq!(got.problems.len(), 4);
    for (field, _, message) in got.problems {
        assert!(!message.contains("hunter2") && !message.contains(&format!("`{field}`")));
        assert!(
            message.starts_with("This ") && message.ends_with('.'),
            "{message}"
        );
    }
}

#[test]
fn elements_with_problems_are_told_by_number_15_4_8() {
    let text = "lines.10.qty=x&lines.9.qty=x&lines.10.sku=a&lines.9.sku=a&n=x";
    let got = form(
        [req("n", T::Int), req("lines", T::rec("Line").list())],
        text,
    );
    assert_eq!(
        got.codes(),
        [
            ("n", "type"),
            ("lines.9.qty", "type"),
            ("lines.10.qty", "type")
        ]
    );
}

// Rule 9: refinements and invariants after the fields.

#[test]
fn a_refinement_is_checked_after_the_value_is_read_15_4_9() {
    let ty = || T::Int.with([within(1, 5)]);
    assert_eq!(form([req("a", ty())], "a=+5+").good(), "{a: 5}");
    assert_eq!(form([req("a", ty())], "a=6").codes(), [("a", "range")]);
    assert_eq!(
        form([req("a", ty())], "a=x").codes(),
        [("a", "type")],
        "and only then"
    );
    assert_eq!(
        form([req("a", ty())], "a=9999999999999999999").codes(),
        [("a", "range")]
    );
}

#[test]
fn an_invariant_has_no_field_15_4_9() {
    let inner = address().require(0, "no such place");
    let form = decl("Form", [req("to", T::rec("Address")), req("n", T::Int)]);
    let functions = vec![(Some(T::rec("Address")), T::Bool)];
    let world = World::new(vec![inner, form], &[T::rec("Form")], functions).answers(0, [no()]);
    let got = read(&world, 0, BODY, "to.city=x&to.zip=1&n=x");
    let message = "no such place".to_owned();
    assert_eq!(got.problems[1], (String::new(), "require", message));
    assert_eq!(got.codes(), [("n", "type"), ("", "require")]);
}

#[test]
fn an_invariant_is_not_run_on_a_broken_record_15_4_9() {
    let r = decl(
        "R",
        [req("a", T::Int.with([within(1, 5)])), req("b", T::Int)],
    );
    let functions = vec![(Some(T::rec("R")), T::Bool)];
    let world = World::new(vec![r.require(0, "no")], &[T::rec("R")], functions).answers(0, [no()]);
    for text in ["a=1", "a=9&b=1", "a=x&b=1", ""] {
        let got = read(&world, 0, BODY, text);
        assert!(got.calls.is_empty(), "{text}");
        assert!(got.codes().iter().all(|c| c.1 != "require"));
    }
    let got = read(&world, 0, BODY, "a=1&b=1");
    assert_eq!((got.codes(), got.calls.len()), (vec![("", "require")], 1));
}

#[test]
fn an_invariant_of_an_absent_record_is_not_run_15_4_9() {
    let inner = address().require(0, "no");
    let fields = [
        req("to", T::rec("Address").null()),
        opt("from", T::rec("Address")),
    ];
    let functions = vec![(Some(T::rec("Address")), T::Bool)];
    let world = World::new(
        vec![inner, decl("Form", fields)],
        &[T::rec("Form")],
        functions,
    );
    let got = read(&world, 0, BODY, "");
    assert_eq!(got.good(), "{to: null, from: absent}");
}

#[test]
fn invariants_of_elements_come_in_their_order_15_4_9() {
    let functions = vec![
        (Some(T::rec("Line")), T::Bool),
        (Some(T::rec("Line")), T::Bool),
    ];
    let decls = vec![
        line().require(0, "first").require(1, "second"),
        decl("Form", [req("lines", T::rec("Line").list())]),
    ];
    let world = World::new(decls, &[T::rec("Form")], functions)
        .answers(0, [yes(), no(), no()])
        .answers(1, [no(), yes(), no()]);
    let text =
        "lines.10.sku=c&lines.10.qty=3&lines.2.sku=b&lines.2.qty=2&lines.1.sku=a&lines.1.qty=1";
    let got = read(&world, 0, BODY, text);
    let messages: Vec<&str> = got.problems.iter().map(|p| &*p.2).collect();
    assert_eq!(messages, ["second", "first", "first", "second"]);
    assert_eq!(got.calls, [0, 1, 0, 1, 0, 1]);
}

// What the rules leave open.

#[test]
fn a_nested_record_is_given_if_a_known_key_leads_into_it() {
    let to = |f: fn(&'static str, T) -> F, ty: T| [f("to", ty)];
    let req_ = |n: &'static str, t: T| req(n, t);
    let opt_ = |n: &'static str, t: T| opt(n, t);
    let nullable = to(req_, T::rec("Address").null());
    assert_eq!(form(nullable.clone(), "").good(), "{to: null}");
    assert_eq!(form(nullable.clone(), "to=1&to.x=1").good(), "{to: null}");
    // An empty value gives it too.
    let codes = [("to.zip", "required")];
    assert_eq!(form(nullable.clone(), "to.city=").codes(), codes);
    assert_eq!(
        form(nullable, "to.zip=").codes(),
        [("to.city", "required"), ("to.zip", "required")]
    );
    let optional = to(opt_, T::rec("Address"));
    assert_eq!(form(optional.clone(), "").good(), "{to: absent}");
    assert_eq!(form(optional, "to.city=").codes(), codes);
}

#[test]
fn a_required_record_is_read_with_its_fields_absent() {
    let inner = decl(
        "Inner",
        [
            req("n", T::Int),
            req("b", T::Bool),
            opt("o", T::Int),
            req("m", T::Int.null()),
        ],
    );
    let form = decl("Form", [req("inner", T::rec("Inner"))]);
    let world = World::new(vec![inner, form], &[T::rec("Form")], vec![]);
    assert_eq!(read(&world, 0, BODY, "").codes(), [("inner.n", "required")]);
    let got = read(&world, 0, BODY, "inner.n=1");
    assert_eq!(got.good(), "{inner: {n: 1, b: false, o: absent, m: null}}");
    // One without a need of its own is there.
    let inner = decl("Inner", [req("b", T::Bool), opt("o", T::Int)]);
    let form = decl("Form", [req("inner", T::rec("Inner"))]);
    let world = World::new(vec![inner, form], &[T::rec("Form")], vec![]);
    assert_eq!(
        read(&world, 0, BODY, "").good(),
        "{inner: {b: false, o: absent}}"
    );
}

#[test]
fn a_record_with_a_default_takes_it_when_it_is_not_given() {
    let decls = vec![
        address(),
        decl("Form", [constant("to", T::rec("Address").null(), 0)]),
    ];
    let world = World::new(decls, &[T::rec("Form")], vec![]).constants([Answer::Null]);
    assert_eq!(read(&world, 0, BODY, "to=x").good(), "{to: null}");
    assert_eq!(
        read(&world, 0, BODY, "to.zip=1").codes(),
        [("to.city", "required")]
    );
}

#[test]
fn a_list_that_no_key_gives_is_required_12_4_7() {
    for ty in [T::Int.list(), T::rec("Line").list(), T::File.list()] {
        let got = form([req("a", ty.clone())], "b=1");
        assert_eq!(got.codes(), [("a", "required")]);
        let got = form([req("a", ty.clone().null()), opt("b", ty.clone())], "c=1");
        assert_eq!(got.good(), "{a: null, b: absent}");
    }
    // It is no list with too few elements.
    let got = form([req("a", T::Int.list().with([count(1, None)]))], "");
    assert_eq!(got.codes(), [("a", "required")]);
}

#[test]
fn a_value_of_a_list_is_read_as_a_required_one() {
    let got = form([req("a", T::Str.list())], "a=&a=x&a=");
    assert_eq!(got.good(), r#"{a: ["", "x", ""]}"#);
    let got = form([req("a", T::Int.list())], "a=1&a=&a=x&a=");
    assert_eq!(
        got.codes(),
        [("a", "required"), ("a", "required"), ("a", "type")]
    );
    let got = form([req("a", T::Int.null().list())], "a=1&a=&a=+");
    assert_eq!(got.good(), "{a: [1, null, null]}");
    let got = form([req("a", T::Str.null().list())], "a=&a=+");
    assert_eq!(got.good(), r#"{a: [null, " "]}"#);
}

#[test]
fn a_list_of_nothing_but_empty_values_is_absent_where_it_may_be() {
    for ty in [T::Int, T::Str, T::Str.null()] {
        let fields = || {
            [
                req("a", ty.clone().list().null()),
                opt("b", ty.clone().list()),
            ]
        };
        assert_eq!(
            form(fields(), "a=&a=&b=").good(),
            "{a: null, b: absent}",
            "{ty:?}"
        );
    }
    let got = form([constant("a", T::Int.list().null(), 9)], "a=x&a=");
    assert_eq!(got.codes(), [("a", "type")], "one has something in it");
    let got = form([opt("a", T::Str.list())], "a=&a=x");
    assert_eq!(got.good(), r#"{a: ["x"]}"#);
    let got = form([opt("a", T::Str.list())], "a=+");
    assert_eq!(got.good(), r#"{a: [" "]}"#, "a blank `str` is not empty");
    let got = form([opt("a", T::Int.list())], "a=+");
    assert_eq!(got.good(), "{a: absent}");
}

#[test]
fn an_empty_value_is_no_element_where_the_list_may_be_absent_15_4_3() {
    for ty in [T::Int, T::Int.null(), T::Str, T::Str.null()] {
        let list = || ty.clone().list();
        let of_str = [T::Str, T::Str.null()].contains(&ty);
        let one = if of_str { r#""1""# } else { "1" };
        for place in [BODY, QUERY] {
            for (field, absent) in [
                (req("a", list().null()), "null"),
                (opt("a", list()), "absent"),
                (opt("a", list().null()), "absent"),
                (constant("a", list().null(), 2), "null"),
            ] {
                for (text, expected) in [
                    ("a=&a=1", format!("[{one}]")),
                    ("a=1&a=", format!("[{one}]")),
                    ("a=&a=1&a&a=&a=1&a=", format!("[{one}, {one}]")),
                    ("a=&a=", absent.to_owned()),
                ] {
                    let decls = vec![decl("Form", [field.clone()])];
                    let world = World::new(decls, &[T::rec("Form")], vec![]);
                    let world = world.constants([int(7), yes(), Answer::Null]);
                    let got = read(&world, 0, place, text);
                    let expected = format!("{{a: {expected}}}");
                    assert_eq!(got.good(), expected, "{field:?} {text}");
                }
            }
        }
    }
    // Blanks are nothing for every type but `str`.
    let fields = || [opt("a", T::Int.list()), opt("b", T::Str.list())];
    let got = form(fields(), "a=+&a=1&a=%0A&b=+&b=&b=x");
    assert_eq!(got.good(), r#"{a: [1], b: [" ", "x"]}"#);
    // An element that is not there is not counted, and has no problem.
    let two = || T::Int.with([within(5, 9)]).list().with([count(2, Some(2))]);
    let got = form([opt("a", two())], "a=&a=5&a=&a=6");
    assert_eq!(got.good(), "{a: [5, 6]}");
    let got = form([opt("a", two())], "a=&a=5");
    assert_eq!(got.codes(), [("a", "length")]);
    let got = form([opt("a", two())], "a=&a=x&a=&a=1");
    assert_eq!(got.codes(), [("a", "type"), ("a", "range")]);
    // One that has to be there has them all.
    let got = form([req("a", two())], "a=&a=5&a=6");
    assert_eq!(got.codes(), [("a", "required"), ("a", "length")]);
    // An input of its own follows the same rule.
    let world = World::new(vec![], &[T::Int.list().null(), T::Int.list()], vec![]);
    let got = read(&world, 0, named("a", false), "a=&a=1");
    assert_eq!(got.good(), "[1]");
    let got = read(&world, 1, named("a", true), "a=&a=1");
    assert_eq!(got.good(), "[1]");
    assert!(read(&world, 1, named("a", true), "a=&a=").absent);
    let got = read(&world, 1, named("a", false), "a=&a=1");
    assert_eq!(got.codes(), [("a", "required")]);
}

#[test]
fn a_list_is_counted_also_with_a_bad_element() {
    let ty = T::Int.with([within(0, 9)]).list().with([count(0, Some(2))]);
    let got = form([req("a", ty.clone())], "a=1&a=x&a=99");
    assert_eq!(
        got.codes(),
        [("a", "type"), ("a", "range"), ("a", "length")]
    );
    let got = form([req("a", ty)], "a=1&a=x");
    assert_eq!(got.codes(), [("a", "type")]);
    let ty = T::rec("Line").list().with([count(0, Some(1))]);
    let got = form([req("lines", ty)], "lines.0.sku=a&lines.4.qty=1");
    let codes = [
        ("lines", "length"),
        ("lines.0.qty", "required"),
        ("lines.4.sku", "required"),
    ];
    assert_eq!(got.codes(), codes, "the list before its elements");
}

#[test]
fn several_problems_of_a_list_come_by_code_and_then_by_value() {
    let element = T::Str.with([count(3, None), count(0, Some(1))]);
    let ty = element.list().with([count(4, None), count(0, Some(1))]);
    let got = form([req("a", ty)], "a=xx&a=xxxx&a=yy");
    let messages: Vec<&str> = got.problems.iter().map(|p| &*p.2).collect();
    assert_eq!(
        messages,
        [
            "This must have at least 4 items.",
            "This must have at most 1 item.",
            "This must have at least 3 characters.",
            "This must have at most 1 character.",
            "This must have at most 1 character.",
            "This must have at least 3 characters.",
            "This must have at most 1 character.",
        ]
    );
}

/// Pairs with the file `n` under each of these names.
fn files<'p>(given: &[(&'p str, ryo_codec::form::Given<'p>)]) -> ryo_codec::form::Pairs<'p> {
    let mut pairs = ryo_codec::form::Pairs::new();
    for (name, value) in given {
        pairs.push(*name, value.clone()).unwrap();
    }
    pairs
}

fn upload(fields: impl Into<Vec<F>>, given: &[(&str, ryo_codec::form::Given<'_>)]) -> Got {
    let world = World::new(vec![decl("Form", fields)], &[T::rec("Form")], vec![]);
    read_pairs(&world, world.root(0), BODY, &files(given))
}

#[test]
fn an_upload_takes_the_file_of_its_number() {
    use ryo_codec::form::Given::File;
    let got = upload(
        [req("a", T::File), req("b", T::File)],
        &[("b", File(0)), ("a", File(2))],
    );
    assert_eq!(got.good(), "{a: file 2, b: file 0}");
    let got = upload([req("a", T::File)], &[("a", File(0)), ("a", File(1))]);
    assert_eq!(got.good(), "{a: file 1}", "the last one");
    let got = upload(
        [req("a", T::File.list())],
        &[("a", File(1)), ("a", File(0))],
    );
    assert_eq!(got.good(), "{a: [file 1, file 0]}");
    let got = upload([req("a", T::File)], &[]);
    assert_eq!(got.codes(), [("a", "required")]);
    // Nothing was chosen in the first of three places.
    let some = [("a", "".into()), ("a", File(1)), ("a", File(0))];
    let got = upload([opt("a", T::File.list())], &some);
    assert_eq!(got.good(), "{a: [file 1, file 0]}");
}

#[test]
fn a_file_elsewhere_or_a_text_here_is_of_another_type() {
    use ryo_codec::form::Given::File;
    for ty in [
        T::Str,
        T::Int,
        T::Bool,
        T::Secret,
        T::Str.null(),
        T::Str.list(),
    ] {
        let got = upload([req("a", ty)], &[("a", File(0))]);
        assert_eq!(got.codes(), [("a", "type")]);
    }
    for text in ["x", "0", "/a"] {
        assert_eq!(
            upload([req("a", T::File)], &[("a", text.into())]).codes(),
            [("a", "type")]
        );
    }
    // An empty text is what a form sends for a file that was not chosen.
    for text in ["", " "] {
        let got = upload(
            [req("a", T::File.null()), opt("b", T::File)],
            &[("a", text.into())],
        );
        assert_eq!(got.good(), "{a: null, b: absent}");
        assert_eq!(
            upload([req("a", T::File)], &[("a", text.into())]).codes(),
            [("a", "required")]
        );
    }
}

#[test]
fn a_file_that_the_caller_does_not_have_is_a_fault() {
    use ryo_codec::form::Given::File;
    let got = upload([req("a", T::File)], &[("a", File(99))]);
    assert!(got.refused.is_some(), "{got:?}");
    // One that nobody reads is not asked for.
    let got = upload(
        [req("a", T::File)],
        &[("a", File(99)), ("a", File(1)), ("b", File(98))],
    );
    assert_eq!(got.good(), "{a: file 1}");
}

#[test]
fn one_input_is_read_under_its_name() {
    let world = World::new(
        vec![address(), line()],
        &[
            T::Int.with([within(1, 9)]),
            T::Int.null(),
            T::Str.list(),
            T::Bool,
            T::rec("Address"),
            T::rec("Line").list(),
            T::Str,
            T::Json,
        ],
        vec![],
    );
    let page = |n, text| read(&world, n, named("page", false), text);
    assert_eq!(page(0, "page=3&n=1").good(), "3");
    assert_eq!(page(0, "page=30").codes(), [("page", "range")]);
    assert_eq!(page(0, "Page=3&page.x=3").codes(), [("page", "required")]);
    assert_eq!(page(1, "").good(), "null");
    assert_eq!(page(1, "page=").good(), "null");
    assert_eq!(page(2, "page=a&page=b").good(), r#"["a", "b"]"#);
    assert_eq!(page(3, "").good(), "false");
    assert_eq!(page(3, "page").codes(), [("page", "required")]);
    assert_eq!(
        page(4, "page.city=x&page.zip=1").good(),
        r#"{city: "x", zip: 1}"#
    );
    assert_eq!(
        page(4, "city=x").codes(),
        [("page.city", "required"), ("page.zip", "required")]
    );
    assert_eq!(
        page(5, "page.4.sku=a").codes(),
        [("page.4.qty", "required")]
    );
    assert_eq!(page(6, "page=").good(), r#""""#);
    assert_eq!(page(7, "page=1").codes(), [("page", "required")]);
}

#[test]
fn one_input_with_a_default_is_absent_12_4_7() {
    let world = World::new(
        vec![address()],
        &[
            T::Int,
            T::Int.null(),
            T::Bool,
            T::Str.list(),
            T::rec("Address"),
            T::Str,
            T::Json,
        ],
        vec![],
    );
    let page = |n, text| read(&world, n, named("page", true), text);
    for n in 0..7 {
        let got = page(n, "other=1");
        assert!(got.absent && got.problems.is_empty(), "{n}");
    }
    for n in [0, 1, 2, 3, 5, 6] {
        assert!(
            page(n, "page=").absent,
            "{n}: an empty one counts as absent"
        );
    }
    assert_eq!(page(0, "page=1").good(), "1");
    assert_eq!(page(0, "page=x").codes(), [("page", "type")]);
    assert_eq!(page(4, "page.city=x").codes(), [("page.zip", "required")]);
    // The default is `true`, and nothing was sent (§15.4(4)).
    let place = ryo_codec::form::Place {
        boundary: Boundary::Form,
        ..named("page", true)
    };
    assert_eq!(read(&world, 2, place, "").good(), "false");
}

#[test]
fn each_id_is_told_in_the_order_of_the_declaration() {
    let item = decl("Item", [req("tag", T::IdInt("Tag")), req("n", T::Int)]);
    let form = decl(
        "Form",
        [
            req("author", T::IdStr("Author")),
            req("items", T::rec("Item").list()),
            req("tags", T::IdInt("Tag").list()),
            constant("default", T::IdInt("Tag"), 0),
            opt("none", T::IdInt("Tag")),
        ],
    );
    let world = World::new(vec![item, form], &[T::rec("Form")], vec![]).constants([int(9)]);
    let text = "tags=5&tags=4&items.10.tag=3&items.10.n=1&items.9.tag=2&items.9.n=x&author=me";
    let got = read(&world, 0, BODY, text);
    let (author, tag) = (table("Author").0, table("Tag").0);
    let id = |path: &str, key: &str, of| (path.to_owned(), key.to_owned(), of);
    // Beside a problem too: `not_found` is one of the problems told together.
    assert_eq!(got.codes(), [("items.9.n", "type")]);
    assert_eq!(
        got.ids,
        [
            id("author", "\"me\"", author),
            id("items.9.tag", "2", tag),
            id("items.10.tag", "3", tag),
            id("tags", "5", tag),
            id("tags", "4", tag),
        ]
    );
}

#[test]
fn a_record_whose_nodes_stand_inline_is_the_same() {
    let text = "a.city=x&a.zip=1&b.zip=y&n=1";
    let read_with = |address: Decl| {
        let fields = [
            req("a", T::rec("Address")),
            req("b", T::rec("Address").null()),
            req("c", T::rec("Address").null()),
        ];
        let world = World::new(
            vec![address, decl("Form", fields)],
            &[T::rec("Form")],
            vec![],
        );
        [
            read(&world, 0, BODY, text),
            read(&world, 0, BODY, "a.city=x&a.zip=1"),
        ]
    };
    let there = read_with(address());
    assert_eq!(there, read_with(address().inline()));
    assert_eq!(
        there[0].codes(),
        [("b.city", "required"), ("b.zip", "type")]
    );
    assert_eq!(
        there[1].good(),
        r#"{a: {city: "x", zip: 1}, b: null, c: null}"#
    );
}

#[test]
fn a_program_that_cannot_be_read_is_a_fault() {
    // The keys are the fields of a record, and a list has none.
    let world = World::new(vec![], &[T::Int.list(), T::Int], vec![]);
    for n in 0..2 {
        assert!(read(&world, n, BODY, "a=1").refused.is_some());
    }
}
