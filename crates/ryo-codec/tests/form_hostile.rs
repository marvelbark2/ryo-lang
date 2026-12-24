//! What a client may send to do harm: bodies of 1 MiB that would be dear to
//! read if anything were quadratic, or recursive, or without a limit.

#![forbid(unsafe_code)]

mod form_support;

use std::hint::black_box;
use std::time::Duration;

use form_support::*;
use rustix::time::{ClockId, clock_gettime};
use ryo_codec::form::{
    self, BadRequest, MAX_DEPTH, MAX_FIELDS, MAX_PAIRS, MAX_PATHS, Pairs, Place, Refused,
};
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

/// The processor time that this thread took for `work`. Time in which the
/// machine did something else is not in it.
fn cost(work: impl FnOnce()) -> Duration {
    let now = || {
        let t = clock_gettime(ClockId::ThreadCPUTime);
        Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
    };
    let start = now();
    work();
    now() - start
}

/// Whether `work` for one input of 1 MiB costs about what it does for 16 of
/// 64 KiB, which are as many bytes. Something quadratic costs 16 times that. A
/// sort, and caches that hold only the short ones, have some room below.
///
/// The least of several rounds counts, on both sides, and one good round is
/// enough: what is quadratic has none.
#[track_caller]
fn costs_what_its_bytes_do(work: impl Fn(usize)) {
    let [mut short, mut long] = [Duration::MAX; 2];
    for _ in 0..6 {
        short = short.min(cost(|| (0..16).for_each(|_| work(MIB / 16))));
        long = long.min(cost(|| work(MIB)));
        if long < short * 5 {
            return;
        }
    }
    panic!("16 short ones cost {short:?}, and a long one {long:?}");
}

#[test]
#[should_panic(expected = "16 short ones cost")]
fn what_is_quadratic_is_seen() {
    costs_what_its_bytes_do(|n| {
        let steps = (n / 1024).pow(2);
        black_box((0..steps).fold(0, |a, b| black_box(a ^ b)));
    });
}

/// Reads bodies of some 64 KiB and 1 MiB, and tells whether the work grows as
/// they do.
#[track_caller]
fn grows_as_claimed(root: usize, body: impl Fn(usize) -> String) {
    let world = world();
    let bodies = [MIB / 16, MIB].map(|n| {
        let text = body(n);
        let len = text.len();
        assert!(len > n / 2 && len < n * 5 / 4, "{len}");
        (n, text)
    });
    costs_what_its_bytes_do(|n| {
        let (_, text) = bodies.iter().find(|b| b.0 == n).unwrap();
        let got = read(&world, root, BODY, text);
        assert!(got.refused.is_none(), "{:?}", got.refused);
    });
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
        costs_what_its_bytes_do(|n| {
            // Unknown from the first step on, or at some step, or at the end.
            for key in [
                "x".repeat(n),
                ".".repeat(n),
                "x.".repeat(n / 2),
                "name.".repeat(n / 5),
                "next.".repeat(n / 5),
                "next.".repeat(n / 5) + "nobody",
                "all.0.".repeat(n / 6),
                "all.".to_owned() + &"0".repeat(n),
                "all.".to_owned() + &"1".repeat(n),
            ] {
                let got = read(&world, TREE, BODY, &format!("{key}=1&name=x"));
                assert!(got.good().starts_with(r#"{name: "x", next: absent"#));
            }
            // Known, and too deep.
            for key in [
                "next.".repeat(n / 5) + "name",
                "all.0.".repeat(n / 6) + "tags",
            ] {
                let got = read(&world, TREE, BODY, &format!("{key}=1"));
                assert_eq!(got.refused.as_deref(), Some("TooDeep"));
            }
        });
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
    let lines: String = (0..900).map(|i| format!("lines.{i}.f0=1&")).collect();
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
        assert_eq!(parts(&world(fields(make)), &lines), "Draft(1803 parts)");
    }
    // Neither are the boxes that nobody ticked.
    let boxes = world(fields(&|name| req(name, T::Bool)));
    assert_eq!(parts(&boxes, &lines), "Draft(1803 parts)");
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
fn the_records_of_a_value_have_so_many_fields_together() {
    assert_eq!(MAX_FIELDS, 100_000);
    let wide =
        |make: &dyn Fn(String) -> F| -> Vec<F> { (0..99).map(|i| make(format!("f{i}"))).collect() };
    // The whole has two fields, and each line a hundred.
    let form = || {
        let lines = T::rec("Line").list();
        decl("Form", [req("lines", lines), opt("name", T::Str)])
    };
    let world = |decls: Vec<_>| World::new(decls, &[T::rec("Form")], vec![]);
    let lines = |n: usize| -> String { (0..n).map(|i| format!("lines.{i}.f0=1&")).collect() };
    let refused = |world: &World, body: &str| read(world, 0, BODY, body).refused;

    // All of them in records that the keys open.
    let mut line = wide(&|name| opt(name, T::Int));
    line.push(opt("last", T::Int));
    let opened = world(vec![decl("Line", line), form()]);
    assert_eq!(refused(&opened, &lines(999)), None);
    let got = refused(&opened, &lines(1000));
    assert_eq!(got.as_deref(), Some("TooManyFields"));
    // Another value in a line that is there already opens none, and neither
    // does a key that is not known.
    let more = lines(999) + "lines.0.f1=1&lines.7.last=1&lines.1000.nobody=1&name=x";
    assert_eq!(refused(&opened, &more), None);

    // Most of them in records that have to be there and are not. The line has
    // one field and the record in it, which makes a hundred and one.
    let inner = decl("Inner", wide(&|name| opt(name, T::Int)));
    let line = decl("Line", [opt("f0", T::Int), req("inner", T::rec("Inner"))]);
    let absent = world(vec![inner, line, form()]);
    assert_eq!(refused(&absent, &lines(990)), None);
    let got = refused(&absent, &lines(991));
    assert_eq!(got.as_deref(), Some("TooManyFields"));
}

/// `Tree { f0: int, .., all: [Tree]? }` with so many numbers that have to be
/// there.
fn needy(numbers: usize) -> World {
    let mut fields: Vec<F> = (0..numbers).map(|i| req(format!("f{i}"), T::Int)).collect();
    fields.push(opt("all", T::rec("Tree").list()));
    World::new(vec![decl("Tree", fields)], &[T::rec("Tree")], vec![])
}

/// The number of problems and the length of all their paths, or why the body
/// is refused.
fn paths(world: &World, place: Place<'static>, body: &str) -> Result<(usize, usize), BadRequest> {
    with_program(world, world.root(0), |cx, _, _, program| {
        let pairs = Pairs::strict(body.as_bytes()).unwrap();
        let mut findings = Findings::new();
        let read = form::read(cx, program, place, &pairs, &mut |_| None, &mut findings);
        match read {
            Ok(_) => {}
            Err(Refused::BadRequest(reason)) => return Err(reason),
            Err(Refused::Fault(fault)) => panic!("{}", fault.message),
        }
        let problems = findings.problems.in_order();
        let text = problems.iter().map(|p| p.field().len()).sum();
        Ok((problems.len(), text))
    })
}

#[test]
fn a_long_index_is_not_repeated_without_end() {
    // 31 trees in one another, the second with an index of so many digits:
    // each number that is not there has a path with all of them.
    let world = needy(20);
    let body = |digits: usize| {
        let deep = "all.0.".repeat(29);
        format!("all.{}.{deep}f0=1", "9".repeat(digits))
    };
    let (count, text) = paths(&world, BODY, &body(1)).unwrap();
    assert_eq!(count, 31 * 20 - 1);
    // Without a bound this body of 200 KB gives 124 MB.
    let refused = paths(&world, BODY, &body(200_000));
    assert_eq!(refused, Err(BadRequest::PathsTooLong));
    // As many digits as there may be: 30 trees have 21 fields each.
    let most = 1 + (MAX_PATHS - text) / (30 * 21);
    let mut told = 0;
    for digits in (most - 50..most + 50).step_by(5) {
        if let Ok((n, text)) = paths(&world, BODY, &body(digits)) {
            assert_eq!(n, count);
            told = told.max(text);
        }
    }
    assert!(told > MAX_PATHS * 9 / 10 && told <= MAX_PATHS, "{told}");
}

#[test]
fn the_fields_of_a_value_have_so_much_text_in_their_paths() {
    assert_eq!(MAX_PATHS, 8 << 20);
    // `lines` and `n` of the whole, and `a` and `bcd` of each line.
    let line = decl("Line", [opt("a", T::Int), opt("bcd", T::Int)]);
    let form = decl(
        "Form",
        [req("lines", T::rec("Line").list()), opt("n", T::Int)],
    );
    let world = World::new(vec![line, form], &[T::rec("Form")], vec![]);
    // `lines.` and the index and a point are before each of the two.
    let line = |digits: usize| 2 * ("lines..".len() + digits) + "abcd".len();
    let body = |digits: &[usize]| -> String {
        let index = |(i, n): (usize, &usize)| format!("lines.{}{i}.a=1&", "7".repeat(n - 1));
        digits.iter().enumerate().map(index).collect()
    };
    let whole = "linesn".len();
    let half = (MAX_PATHS - whole - 2 * line(0)) / 2;
    assert_eq!(whole + line(half - 3) + line(3), MAX_PATHS);
    assert_eq!(paths(&world, BODY, &body(&[half - 3, 3])), Ok((0, 0)));
    let more = paths(&world, BODY, &body(&[half - 2, 3]));
    assert_eq!(more, Err(BadRequest::PathsTooLong));
    let more = paths(&world, QUERY, &body(&[half - 3, 4]));
    assert_eq!(more, Err(BadRequest::PathsTooLong));
    // What is not known is in no path.
    let more = body(&[half - 3, 3]) + "lines." + &"7".repeat(half) + ".nobody=1";
    assert_eq!(paths(&world, BODY, &more), Ok((0, 0)));
    // An input with a name has it in all its paths: here before four fields
    // and once more after the first of them.
    let form = || {
        let line = decl("Line", [opt("a", T::Int), opt("bcd", T::Int)]);
        World::new(vec![line], &[T::rec("Line").list()], vec![])
    };
    let line = |digits: usize| 2 * ("it..".len() + digits) + "abcd".len();
    let half = (MAX_PATHS - 2 * line(0)) / 2;
    assert_eq!(line(half - 3) + line(3), MAX_PATHS);
    let body = |digits: &[usize]| body(digits).replace("lines", "it");
    let of = |digits: &[usize]| paths(&form(), named("it", false), &body(digits));
    assert_eq!(of(&[half - 3, 3]), Ok((0, 0)));
    assert_eq!(of(&[half - 2, 3]), Err(BadRequest::PathsTooLong));
}

#[test]
fn records_that_nobody_gave_have_paths_too() {
    // Each line has a record that has to be there, with 99 fields of its own.
    let inner: Vec<F> = (0..99).map(|i| req(format!("f{i:02}"), T::Int)).collect();
    let line = decl("Line", [opt("a", T::Int), req("inner", T::rec("Inner"))]);
    let form = decl("Form", [req("lines", T::rec("Line").list())]);
    let decls = vec![decl("Inner", inner), line, form];
    let world = World::new(decls, &[T::rec("Form")], vec![]);
    let body = |digits: usize| format!("lines.{}.a=1", "3".repeat(digits));
    let of = |digits: usize| {
        let line = "lines..".len() + digits;
        let inner = line + "inner.".len();
        "lines".len() + 2 * line + "ainner".len() + 99 * (inner + "f00".len())
    };
    let most = (MAX_PATHS - of(0)) / 101;
    assert!(of(most) <= MAX_PATHS && of(most + 1) > MAX_PATHS);
    let (count, text) = paths(&world, BODY, &body(most)).unwrap();
    assert_eq!(count, 99);
    assert_eq!(text, 99 * (most + "lines..inner.f00".len()));
    let more = paths(&world, BODY, &body(most + 1));
    assert_eq!(more, Err(BadRequest::PathsTooLong));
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
