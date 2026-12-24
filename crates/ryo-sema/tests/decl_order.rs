//! What is said of a program does not depend on the order of its
//! declarations, nor on the names of the files that they stand in: which ones
//! need each other, what else is wrong, and what is left of each.
//!
//! The place of a report about a group does depend on it, so groups are
//! compared by the names of their members.

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use ryo_base::Diagnostic;
use std::collections::BTreeSet;
use support::{Solved, World};

/// Every order of the first numbers.
fn orders(count: usize) -> Vec<Vec<usize>> {
    let mut all = vec![Vec::new()];
    for n in 0..count {
        let longer = all.iter().flat_map(|order| {
            (0..=order.len()).map(|at| {
                let mut order: Vec<usize> = order.clone();
                order.insert(at, n);
                order
            })
        });
        all = longer.collect();
    }
    all
}

/// The name that a line declares.
fn name_of(line: &str) -> &str {
    let rest = line.split(' ').nth(1).expect("a declaration has a name");
    let end = rest.find(|c: char| !c.is_ascii_alphanumeric());
    &rest[..end.unwrap_or(rest.len())]
}

/// What was found out about a program with one declaration on each line, by
/// their names.
fn outcome(solved: &Solved, names: &[&str]) -> Vec<String> {
    let line_of = |one: &Diagnostic| {
        let span = one.span();
        let text = solved.sources.file(span.file).text();
        let before = &text[..span.start() as usize];
        let start = before.rfind('\n').map_or(0, |end| end + 1);
        let line = text[start..].lines().next().unwrap_or_default();
        (name_of(line).to_owned(), before.len() - start)
    };
    let mut all: Vec<String> = Vec::new();
    for one in &solved.diagnostics {
        let (name, column) = line_of(one);
        let own = solved.text(one.span());
        let is_group = matches!(one.rule(), "R-5.1-P2" | "R-6.2-4" | "R-5.9-5") && own == name;
        all.push(if is_group {
            let others = one.related().iter().map(|one| solved.text(one.span));
            let group: BTreeSet<&str> = others.chain([own]).collect();
            format!("{} {group:?}", one.rule())
        } else {
            format!("{} at {name}:{column}", one.rule())
        });
    }
    all.sort();
    for name in names {
        let is_incomplete = solved.answers.is_incomplete(solved.def(name));
        let contents = solved.contents(name);
        all.push(format!("{name} {is_incomplete} {contents}"));
    }
    all
}

/// Reads the declarations in every order, in one file and in one file each,
/// and gives what is always found. No order gives a program that contradicts
/// itself.
#[track_caller]
fn always(lines: &[&str]) -> Vec<String> {
    let names: Vec<&str> = lines.iter().map(|line| name_of(line)).collect();
    let mut expected: Option<Vec<String>> = None;
    for order in orders(lines.len()) {
        let text: String = order.iter().map(|&n| format!("{}\n", lines[n])).collect();
        let files: Vec<(String, String)> = order
            .iter()
            .enumerate()
            .map(|(place, &n)| (format!("f{place}.ryo"), format!("{}\n", lines[n])))
            .collect();
        let files: Vec<(&str, &str)> = files.iter().map(|(a, b)| (&**a, &**b)).collect();
        for world in [World::new(&[("main.ryo", &text)]), World::new(&files)] {
            let solved = world.solve();
            let found = outcome(&solved, &names);
            let expected = expected.get_or_insert_with(|| found.clone());
            assert_eq!(&found, expected, "{text}");
            assert_eq!(solved.broken(), [""; 0], "{text}");
        }
    }
    expected.expect("there is an order")
}

/// The reports among what was found.
fn reports(found: &[String]) -> Vec<&str> {
    let all = found.iter().map(String::as_str);
    all.filter(|one| one.starts_with("R-")).collect()
}

#[test]
fn a_ring_and_one_that_looks_into_it() {
    // `A` and `B` need each other. What `A` would find behind `B` is not
    // known, so it does not need `C`; and `C` has `z` twice by itself.
    let found = always(&[
        "type A { z: int, ...B.{ x.{ y } } }",
        "type B { x: C, ...A }",
        "type C { y: int, z: int, ...A }",
    ]);
    assert_eq!(
        reports(&found),
        ["R-5.1-P2 {\"A\", \"B\"}", "R-5.4-5 at C:28"]
    );
}

#[test]
fn a_projection_of_a_member_of_a_ring() {
    let found = always(&[
        "type D5 = D2.{ a.{ x } }",
        "type D2 = D0.{ a }",
        "type D3 { ...D2, a: D5 }",
        "type D0 { ...D3 }",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"D0\", \"D2\", \"D3\"}"]);
}

#[test]
fn a_look_from_outside_changes_no_group() {
    // `D` needs itself. It looks into `R`, which asks of `M` only what kind of
    // type it is, so `R` and `M` are no part of that. `P` does look into `D`
    // by way of both, and nobody needs `P`.
    let lines = [
        "type M = D",
        "type R { a: [M(1..)] }",
        "type D { x: int, d: D.{ x }, c: R.{ a } }",
        "type P = R.{ a.{ x } }",
    ];
    let expected = ["R-5.1-P2 {\"D\"}", "R-5.5-P1 at R:15"];
    assert_eq!(reports(&always(&lines[..3])), expected);
    let found = always(&lines);
    assert_eq!(reports(&found), expected);
    assert!(found.contains(&"P false { a: [{ x: int }] }".to_owned()));
}

#[test]
fn a_ring_that_shows_only_behind_another_one() {
    // `C` has to look into `A` to find out that it needs `E`.
    let found = always(&[
        "type A { w: E, ...B }",
        "type B { ...A }",
        "type C { w: int, ...A.{ w.{ q } } }",
        "type E { q: int, ...C }",
    ]);
    assert_eq!(
        reports(&found),
        [
            "R-5.1-P2 {\"A\", \"B\"}",
            "R-5.1-P2 {\"C\", \"E\"}",
            "R-5.4-5 at C:20"
        ]
    );
}

#[test]
fn a_ring_behind_an_alias_that_a_ring_looks_through() {
    // `B` cannot look through `M`, which leads back to it. `Z` can, and needs
    // what is found there.
    let found = always(&[
        "type N = { f: A.{ x }, g: W }",
        "type A { x: int, ...B }",
        "type B { y: int, ...M }",
        "type M = N",
        "type W { q: int, ...Z }",
        "type Z { ...M.{ g.{ q } } }",
    ]);
    assert_eq!(
        reports(&found),
        [
            "R-5.1-P2 {\"A\", \"B\", \"M\", \"N\"}",
            "R-5.1-P2 {\"W\", \"Z\"}"
        ]
    );
}

#[test]
fn every_name_between_two_of_a_group_is_of_it() {
    let found = always(&[
        "type A { x: int, ...B }",
        "type B { ...L.{ x } }",
        "type L = M",
        "type M = K",
        "type K = A",
    ]);
    assert_eq!(
        reports(&found),
        ["R-5.1-P2 {\"A\", \"B\", \"K\", \"L\", \"M\"}"]
    );
}

#[test]
fn aliases_in_a_circle_are_reported_with_all_that_belong_to_it() {
    // `A` and `B` lead only to each other. `D` is of the same circle, but only
    // by way of a type argument, which no look goes through.
    let found = always(&[
        "type A<T> = B<[D]>",
        "type B<T> = A<T>",
        "type D = A<int>",
        "type Z { ...A<int> }",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"A\", \"B\", \"D\"}"]);
}

#[test]
fn a_look_that_was_not_denied_at_first_is_denied_too() {
    // `R` only asks what kind of type `M` stands for, and that can be known.
    // But both are of one group, so nothing is said of the answer.
    let found = always(&["type M = D", "type R = M(1..2)", "type D { u: int, ...R }"]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"D\", \"M\", \"R\"}"]);
}

#[test]
fn an_alias_that_reaches_itself_behind_another_one() {
    // `S` reaches itself, and has its report. `T` does so only because
    // nothing is known of `S`: with the `items` of a page in `R` it would
    // not. So there is no report about `T`, and none about what is brought by
    // way of it.
    let found = always(&[
        "type S = Page<S>",
        "type R { ...S, ...Q }",
        "type Q { items: T }",
        "type T = Page<R.{ items }>",
        "type U { a: int, ...T }",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"S\"}"]);
    assert!(found.contains(&"T false <error>".to_owned()), "{found:?}");
    // What is written in both reads as the error type, like the contents.
    let text = "type S = ^Page<S>
type R { ...S, ...Q }
type Q { items: ^T }
type T = ^Page<R.{ items }>
";
    let solved = World::new(&[("main.ryo", text)]).solve();
    assert_eq!(solved.written(), ["<error>", "T", "<error>"]);
}

#[test]
fn an_alias_of_one_whose_ring_is_not_done() {
    // `A` and `B` need each other, and where `B` leads is known before both
    // are done. `C` is asked by `E`, which `A` needs too: so whoever comes to
    // `B` by way of `C` is of the ring, wherever the reading begins.
    let found = always(&[
        "type A { ...B, x: E.{ nope } }",
        "type B = A.{ x }",
        "type C = B",
        "type E { e: C.{ x }, c: int }",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"A\", \"B\", \"C\", \"E\"}"]);
    // `X` is read when `D` asks for it, and has fields. But `X` is of the ring
    // that `D` is asked for by, so `D` is of it.
    let found = always(&[
        "type A { z: int, y: X.{ z }, w: D.{ n } }",
        "type X = { z: int, q: A.{ z } }",
        "type D { n: H.{ m.{ z } } }",
        "type H { m: X }",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"A\", \"D\", \"X\"}"]);
    // `A` asks what `X` is by name, and `D` what is behind its `?`.
    let found = always(&[
        "type A { z: int, y: X.{ z }, w: D.{ n } }",
        "type X = { z: int, q: A.{ z } }?",
        "type D { n: H.{ m.{ z } } }",
        "type H { m: X }",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"A\", \"D\", \"X\"}"]);
    // The same with type arguments, and with a name twice in the last one.
    let found = always(&[
        "type A { ...B<int>, x: E.{ c } }",
        "type B<T> = F.{ d.{ g } }",
        "type F { ...A, c: int }",
        "type C = B<str>",
        "type E { ...C, c: int, c: int }",
    ]);
    assert_eq!(
        reports(&found),
        [
            "R-5.1-P2 {\"A\", \"B\", \"C\", \"E\", \"F\"}",
            "R-5.4-5 at E:23"
        ]
    );
}

#[test]
fn a_name_with_a_question_mark_between_two_of_a_group() {
    // `N` stands for what `K` does, or `null`, and braces go through both.
    let found = always(&[
        "type A { x: int, y: B.{ n.{ x } } }",
        "type B { n: N }",
        "type N = K?",
        "type K = A",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"A\", \"K\", \"N\"}"]);
    // `K` is a type of its own, and needs `A` to be written down.
    let found = always(&[
        "type A { x: int, y: B.{ n.{ x } } }",
        "type B { n: N }",
        "type N = K?",
        "type K = { x: A.{ x } }?",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"A\", \"K\", \"N\"}"]);
    // The same through an alias that stands for its type argument.
    let found = always(&[
        "type A { x: int, y: B.{ n.{ x } } }",
        "type B { n: N }",
        "type N = Same<A>?",
        "type Same<T> = T",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"A\", \"N\"}"]);
    // A list is no name: what is behind it is asked for by itself.
    let found = always(&[
        "type A { x: int, y: B.{ n.{ x } } }",
        "type B { n: L }",
        "type L = [A]",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"A\"}"]);
    let found = always(&[
        "type A { x: int, y: B.{ n.{ x } } }",
        "type B { n: L }",
        "type L = [K]",
        "type K = A?",
    ]);
    assert_eq!(reports(&found), ["R-5.1-P2 {\"A\", \"K\"}"]);
}

#[test]
fn small_rings() {
    let rings: &[&[&str]] = &[
        &[
            "type E = A.{ a.{ x } }",
            "type A { ...B, a: E }",
            "type B { ...A }",
        ],
        &[
            "type A { ...B, a: C }",
            "type B { ...A }",
            "type C { ...A }",
        ],
        &[
            "type A { ...B, x: int }",
            "type B { ...A, x: int }",
            "type C { ...A, ...B }",
        ],
        &[
            "type A { ...B }",
            "type B { ...A, ...C }",
            "type C { ...B }",
        ],
        &[
            "type A = B.{ x.{ y } }",
            "type B { x: C, ...A }",
            "type C { ...A, y: int }",
        ],
        &[
            "type A = B.{ x.{ y } }",
            "type B { x: C, ...A }",
            "type C { ...A, y: int }",
            "type D = C.{ q }",
        ],
        &[
            "type A = [B.{ x }]",
            "type B { x: A, ...C }",
            "type C { ...B }",
        ],
        &[
            "type A { ...B, x: E }",
            "type B { ...A }",
            "type E = A.{ x.{ y } }",
        ],
        &[
            "type A { ...B, ...C, ...D }",
            "type B { ...A }",
            "type C { ...A }",
            "type D { ...B, ...C }",
        ],
        &[
            "type A = B",
            "type B = A",
            "type C { ...A }",
            "type D = C.{ x }",
        ],
        &[
            "type A = B",
            "type B = [C]",
            "type C = B",
            "type D { x: C, ...D }",
        ],
        &[
            "type A { ...B.{ x.{ y } } }",
            "type B { x: C, ...A }",
            "type C { y: int, ...A }",
        ],
        &[
            "type M = P.{ a.{ b } }",
            "type P { a: Q, m: int, ...M }",
            "type Q { b: int, c: M.{ z } }",
        ],
        &[
            "error A(message: B) -> 400",
            "type B = C.{ x }",
            "type C { x: int, ...B }",
        ],
        &[
            "type T { a: int, ...U }",
            "type U { b: int, ...T }",
            "type P = T.{ ...U }",
        ],
        &[
            "table T { a: int, old: T.{ a, b.{ c } } }",
            "type B { c: int, ...T.{ a } }",
        ],
        &[
            "type A { ...B, x: int }",
            "type B { ...C, y: int }",
            "type C { ...A, x: int }",
        ],
        &[
            "type A = B(1..)",
            "type B = C(..9)",
            "type C = A(2..)",
            "type D = B(3..)",
        ],
        // `B` asks the same type twice, behind two names.
        &[
            "type S = B.{ n.{ x } }",
            "type A = [int](2..)",
            "type B { n: S, l: A(3..), ...S }",
            "type C = A(3..)",
        ],
        &[
            "type A { ...B, x: C.{ y } }",
            "type B = A.{ x }",
            "type C = B",
        ],
        &[
            "type A { ...B, x: E.{ y } }",
            "type B = A.{ x }",
            "type C = B",
            "type E { ...C }",
        ],
        &[
            "type A { ...B, c: int, ...E }",
            "type B = A.{ d }",
            "type C = B",
            "type E { e: C.{ d }, c: int }",
        ],
        // Braces go through a `?` and a list.
        &[
            "type N = M?",
            "type M = N?",
            "type R { c: N }",
            "type P = R.{ c.{ a } }",
        ],
        &[
            "type A { b: B, c: B.{ n.{ q } } }",
            "type B { n: N, ...A.{ b } }",
            "type N = L?",
            "type L = [A?](1..)",
        ],
    ];
    for ring in rings {
        let found = always(ring);
        assert!(!reports(&found).is_empty(), "{ring:?}");
    }
}

/// Three declarations at random that look into each other, each program in
/// every order. The programs are the same each time.
#[test]
fn rings_at_random() {
    const TYPES: [&str; 3] = ["A", "B", "C"];
    const FIELDS: [&str; 3] = ["x", "y", "z"];
    let mut state = 7_u64;
    let mut random = |below: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(state >> 33).unwrap() % below
    };
    let mut with_ring = 0;
    for _ in 0..400 {
        let mut lines = Vec::new();
        for name in TYPES {
            let mut looked = || {
                let (of, a, b) = (TYPES[random(3)], FIELDS[random(3)], FIELDS[random(3)]);
                match random(4) {
                    0 => format!("{of}.{{ {a} }}"),
                    1 | 2 => format!("{of}.{{ {a}.{{ {b} }} }}"),
                    _ => of.to_owned(),
                }
            };
            let looks = [looked(), looked()];
            if random(4) == 0 {
                lines.push(format!("type {name} = {}", looks[0]));
                continue;
            }
            let mut parts = vec![format!("...{}", looks[0])];
            if random(4) == 0 {
                parts.push(format!("...{}", looks[1]));
            }
            for field in FIELDS {
                match random(4) {
                    0 => {}
                    1 => parts.push(format!("{field}: int")),
                    _ => parts.insert(0, format!("{field}: {}", TYPES[random(3)])),
                }
            }
            lines.push(format!("type {name} {{ {} }}", parts.join(", ")));
        }
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let found = always(&lines);
        let is_ring = |one: &&str| one.starts_with("R-5.1-P2 {");
        with_ring += usize::from(reports(&found).iter().any(is_ring));
    }
    assert!(with_ring > 100, "{with_ring}");
}
