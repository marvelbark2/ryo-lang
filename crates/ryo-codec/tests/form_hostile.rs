//! What a client may send to do harm: bodies of 1 MiB that would be dear to
//! read if anything were quadratic, or recursive, or without a limit.

#![forbid(unsafe_code)]

mod form_support;

use std::time::{Duration, Instant};

use form_support::*;
use ryo_codec::form::{self, MAX_DEPTH, MAX_PAIRS, Pairs};
use ryo_codec::text::Findings;

const MIB: usize = 1 << 20;

/// A program for `Form { lines: [Line], tags: [str]?, name: str? }` and one
/// for `Tree { name: str?, next: Tree?, all: [Tree]?, tags: [int]? }`.
fn world() -> World {
    let line = decl("Line", [opt("sku", T::Str), opt("quantity", T::Int)]);
    let form = decl(
        "Form",
        [
            req("lines", T::rec("Line").list()),
            opt("tags", T::Str.list()),
            opt("name", T::Str),
        ],
    );
    let tree = decl(
        "Tree",
        [
            opt("name", T::Str),
            opt("next", T::rec("Tree")),
            opt("all", T::rec("Tree").list()),
            opt("tags", T::Int.list()),
        ],
    );
    World::new(
        vec![line, form, tree],
        &[T::rec("Form"), T::rec("Tree")],
        vec![],
    )
}

const FORM: usize = 0;
const TREE: usize = 1;

/// Runs `f` on a thread with little stack. What recurses by the depth or the
/// length of the input ends there.
fn on_little_stack(f: impl FnOnce() + Send + 'static) {
    let thread = std::thread::Builder::new().stack_size(256 << 10);
    thread.spawn(f).unwrap().join().unwrap();
}

/// The shortest of some runs.
fn time(world: &World, root: usize, text: &str) -> Duration {
    let run = || {
        let start = Instant::now();
        let got = read(world, root, BODY, text);
        assert!(got.refused.is_none(), "{:?}", got.refused);
        start.elapsed()
    };
    (0..3).map(|_| run()).min().unwrap()
}

/// Reads bodies of some 64 KiB, 256 KiB and 1 MiB, and tells whether the time
/// grows about as they do. Something quadratic takes 16 times as long for 4
/// times the input; a busy machine gets some room below that.
#[track_caller]
fn grows_as_claimed(root: usize, body: impl Fn(usize) -> String) {
    let world = world();
    let sizes = [MIB / 16, MIB / 4, MIB];
    let mut told = String::new();
    // Once more if the machine was busy at the wrong time.
    for _ in 0..4 {
        let times = sizes.map(|n| {
            let text = body(n);
            assert!(
                text.len() > n / 2 && text.len() < n * 5 / 4,
                "{}",
                text.len()
            );
            time(&world, root, &text)
        });
        let ratio = times[2].as_secs_f64() / times[0].as_secs_f64().max(1e-6);
        // 16 times the input; quadratic were 256.
        if ratio < 64.0 && times[2] < Duration::from_secs(10) {
            return;
        }
        told += &format!("{times:?} ");
    }
    panic!("too slow: {told}");
}

#[test]
fn many_elements_in_any_order() {
    grows_as_claimed(FORM, |n| {
        // Each once, in an order that no sorting likes, with long names.
        let count = n / 105;
        let mut out = String::new();
        for i in 0..count {
            let index = (i * 7919) % count;
            out += &format!("lines.{index:0>1}.sku={:x<85}&", "");
        }
        out
    });
}

#[test]
fn many_long_indices_that_differ_at_their_ends() {
    grows_as_claimed(FORM, |n| {
        let prefix = "7".repeat(200);
        let count = n / 218;
        (0..count)
            .map(|i| format!("lines.{prefix}{:05}.sku=&", count - i))
            .collect()
    });
}

#[test]
fn few_indices_that_are_very_long() {
    let half = "9".repeat(MIB / 2 - 20);
    let text = format!("lines.{half}2.sku=b&lines.{half}1.sku=a");
    let got = read(&world(), FORM, BODY, &text);
    let element = |s| format!(r#"{{sku: "{s}", quantity: absent}}"#);
    let lines = format!("[{}, {}]", element('a'), element('b'));
    assert_eq!(
        got.good(),
        format!("{{lines: {lines}, tags: absent, name: absent}}")
    );
    grows_as_claimed(FORM, |n| {
        // A hundred, each longer than the last.
        let index = |i: usize| "8".repeat(1 + i * (n / 5000));
        (0..100)
            .map(|i| format!("lines.{}.sku=&", index(i)))
            .collect()
    });
}

#[test]
fn problems_in_many_elements_with_long_indices() {
    grows_as_claimed(FORM, |n| {
        let prefix = "5".repeat(90);
        let count = n / 118;
        (0..count)
            .map(|i| format!("lines.{prefix}{:05}.quantity=x&", (i * 31) % count))
            .collect()
    });
}

#[test]
fn many_values_of_one_list() {
    grows_as_claimed(FORM, |n| {
        let value = "v".repeat(100);
        let tags: String = (0..n / 106).map(|_| format!("tags={value}&")).collect();
        tags + "lines.0.sku="
    });
}

#[test]
fn a_key_given_ten_thousand_times() {
    grows_as_claimed(FORM, |n| {
        let value = "v".repeat(100);
        let names: String = (0..n / 106).map(|_| format!("name={value}&")).collect();
        names + "lines.0.sku="
    });
}

#[test]
fn unknown_keys_with_a_long_common_prefix() {
    grows_as_claimed(FORM, |n| {
        let prefix = "lines.0.sku".to_owned() + &"x".repeat(85);
        let keys: String = (0..n / 110).map(|i| format!("{prefix}{i:012}=&")).collect();
        keys + "lines.0.sku="
    });
}

#[test]
fn trees_that_share_their_beginning() {
    grows_as_claimed(TREE, |n| {
        // Two dozen levels each, all in the same tree, parted at the last.
        let way = "next.".repeat(20);
        let keys = (0..n / 118).map(|i| format!("{way}all.{i}.name=x&"));
        keys.collect()
    });
}

#[test]
fn trees_with_an_element_at_every_step() {
    grows_as_claimed(TREE, |n| {
        let count = n / 184;
        let key = |i: usize| format!("{}name=&", format!("all.{}.", i % 10).repeat(30));
        (0..count).map(key).collect()
    });
}

#[test]
fn a_text_of_nothing_but_escapes() {
    let world = world();
    let text = "lines.0.sku=&name=".to_owned() + &"%41".repeat(MIB / 3);
    let got = read(&world, FORM, BODY, &text);
    assert!(got.good().len() > MIB / 3);
    for raw in [
        "%".repeat(MIB),
        "%C3".repeat(MIB / 3),
        "+".repeat(MIB) + "%",
    ] {
        assert_eq!(
            read(&world, FORM, BODY, &raw).refused.as_deref(),
            Some("Malformed")
        );
        assert_eq!(Pairs::lossy(raw.as_bytes()).len(), 1);
    }
    assert!(
        Pairs::strict("&".repeat(MIB).as_bytes())
            .unwrap()
            .is_empty()
    );
}

#[test]
fn one_key_of_a_mebibyte() {
    on_little_stack(|| {
        let world = world();
        let start = Instant::now();
        // Unknown from the first step on, or at some step, or at the end.
        for key in [
            "x".repeat(MIB),
            ".".repeat(MIB),
            "x.".repeat(MIB / 2),
            "name.".repeat(MIB / 5),
            "next.".repeat(MIB / 5),
            "next.".repeat(MIB / 5) + "nobody",
            "all.0.".repeat(MIB / 6),
            "all.".to_owned() + &"0".repeat(MIB),
            "all.".to_owned() + &"1".repeat(MIB),
        ] {
            let got = read(&world, TREE, BODY, &format!("{key}=1&name=x"));
            assert!(got.good().starts_with(r#"{name: "x", next: absent"#));
        }
        // Known, and too deep.
        for key in [
            "next.".repeat(MIB / 5) + "name",
            "all.0.".repeat(MIB / 6) + "tags",
        ] {
            let got = read(&world, TREE, BODY, &format!("{key}=1"));
            assert_eq!(got.refused.as_deref(), Some("TooDeep"));
        }
        assert!(start.elapsed() < Duration::from_secs(20));
    });
}

#[test]
fn more_pairs_than_allowed() {
    let world = world();
    let text = |n: usize| "lines.0.sku=a&".repeat(n);
    assert!(read(&world, FORM, BODY, &text(MAX_PAIRS)).value.is_some());
    let got = read(&world, FORM, BODY, &text(MAX_PAIRS + 1));
    assert_eq!(got.refused.as_deref(), Some("TooManyPairs"));
    // Also when nobody reads them.
    let got = read(&world, FORM, BODY, &"x&".repeat(MAX_PAIRS + 1));
    assert_eq!(got.refused.as_deref(), Some("TooManyPairs"));
    // Without an end to them either.
    let got = read(&world, FORM, BODY, &"x&".repeat(MIB / 2));
    assert_eq!(got.refused.as_deref(), Some("TooManyPairs"));
}

/// How many parts the draft of a body has.
fn parts(world: &World, body: &str) -> String {
    with_program(world, world.root(0), |cx, _, _, program| {
        let pairs = Pairs::strict(body.as_bytes()).unwrap();
        let mut findings = Findings::new();
        let read = form::read(cx, program, BODY, &pairs, &mut |_| None, &mut findings);
        format!("{:?}", read.unwrap().unwrap())
    })
}

#[test]
fn fields_that_nobody_gave_are_no_parts() {
    // Each line names one field of a record with a hundred.
    let lines: String = (0..1000).map(|i| format!("lines.{i}.f0=1&")).collect();
    let fields = |make: &dyn Fn(String) -> F| -> Vec<F> {
        (0..100).map(|i| make(format!("f{i}"))).collect()
    };
    let world = |fields: Vec<F>| {
        let wide = decl("Wide", fields);
        let form = decl("Form", [req("lines", T::rec("Wide").list())]);
        World::new(vec![wide, form], &[T::rec("Form")], vec![])
    };
    // A value and a record for each line, the list, the whole, and one part
    // that stands for all that is not there.
    for make in [
        &|name| opt(name, T::Int) as F,
        &|name| req(name, T::Int.null()),
        &|name| constant(name, T::Int, 0),
        &|name| req(name, T::Int),
    ] as [&dyn Fn(String) -> F; 4]
    {
        assert_eq!(parts(&world(fields(make)), &lines), "Draft(2003 parts)");
    }
    // Neither are the boxes that nobody ticked.
    let boxes = world(fields(&|name| req(name, T::Bool)));
    assert_eq!(parts(&boxes, &lines), "Draft(2003 parts)");
}

#[test]
fn a_value_is_at_most_sixty_four_deep() {
    assert_eq!(MAX_DEPTH, 64);
    let world = world();
    let tree = |key: String| read(&world, TREE, BODY, &(key + "=1"));
    let next = |n: usize| "next.".repeat(n);
    // The whole is the first.
    assert!(tree(next(63) + "name").value.is_some());
    assert_eq!(tree(next(64) + "name").refused.as_deref(), Some("TooDeep"));
    // A list is a level, of records and of scalars.
    assert!(tree(next(62) + "tags").value.is_some());
    assert_eq!(tree(next(63) + "tags").refused.as_deref(), Some("TooDeep"));
    assert!(tree(next(61) + "all.0.name").value.is_some());
    assert_eq!(
        tree(next(62) + "all.0.name").refused.as_deref(),
        Some("TooDeep")
    );
    let all = |n: usize| "all.7.".repeat(n);
    assert!(tree(all(31) + "name").value.is_some());
    assert_eq!(tree(all(32) + "name").refused.as_deref(), Some("TooDeep"));
    // One of an input with a name is counted alike.
    let world = World::new(
        vec![decl(
            "Tree",
            [opt("name", T::Str), opt("next", T::rec("Tree"))],
        )],
        &[T::rec("Tree")],
        vec![],
    );
    let place = || named("t", false);
    let key = |n| format!("t.{}name=x", next(n));
    assert!(read(&world, 0, place(), &key(63)).value.is_some());
    assert_eq!(
        read(&world, 0, place(), &key(64)).refused.as_deref(),
        Some("TooDeep")
    );
}

#[test]
fn records_that_have_to_be_there_count_too() {
    // Seventy types, each in the one before it, and nothing submitted.
    let chain = |n: usize| {
        let last = decl("R0", [req("a", T::Bool)]);
        let next = |i: usize| decl(format!("R{i}"), [req("r", T::rec(format!("R{}", i - 1)))]);
        let decls = std::iter::once(last).chain((1..n).map(next)).collect();
        World::new(decls, &[T::rec(format!("R{}", n - 1))], vec![])
    };
    assert!(read(&chain(64), 0, BODY, "").value.is_some());
    assert_eq!(
        read(&chain(65), 0, BODY, "").refused.as_deref(),
        Some("TooDeep")
    );
}

#[test]
fn a_deep_and_wide_value_needs_little_stack() {
    on_little_stack(|| {
        let world = world();
        let way = "next.".repeat(60);
        let text: String = (0..5000).map(|i| format!("{way}all.{i}.name=x&")).collect();
        let got = read(&world, TREE, BODY, &text);
        assert!(got.value.is_some());
        let text: String = (0..5000).map(|i| format!("{way}tags=x{i}&")).collect();
        let got = read(&world, TREE, BODY, &text);
        assert_eq!(got.problems.len(), 5000);
        assert!(
            got.problems
                .iter()
                .all(|p| p.0 == format!("{way}tags") && p.1 == "type")
        );
    });
}

#[test]
fn a_recursive_type_that_needs_itself_is_no_type() {
    let r = decl("R", [req("r", T::rec("R"))]);
    let world = World::new(vec![r], &[T::rec("R")], vec![]);
    let got = read(&world, 0, BODY, "");
    assert!(got.refused.is_some_and(|m| m.contains("has no value")));
}
