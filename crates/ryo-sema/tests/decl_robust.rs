//! Damaged programs, deep ones, long ones, and the order of files.

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use ryo_sema::decl::{Meaning, Meanings, Order, Tree, order};
use ryo_sema::names::Builtin;
use ryo_sema::ty::{Ty, TyKind};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::tree::GreenBuilder;
use std::fmt::Write as _;
use support::{World, accepted, solve};

/// Programs with everything that this task reads.
const PROGRAMS: &[&str] = &[
    "type A { a: int, b?: str, c: [A]?, d: str = \"x\" }
type B = A.{ a, b, d? }
type C<T> { ...A, x: T, y: map<str, T>, z: (T, int) -> T?
 require a < 3 && len(d) > 2 else \"no\" }
enum E { one, two(a: int, b: int = 3) }
error F(a: int(1..), message: str(re\"a+\")) -> 409
table User as \"users\" { name: str key, posts: [Post], at: time as \"x\" unique
 index(name, at) }
table Post { by: User? cascade, title: str = \"a\"
 policy read = true
 require title != \"\" else \"no\" }
type P = User.{ id, posts.{ title, by.{ name } } }
type Q { ...C<int>, x2: A }
fn f<T>(a: T, b: { x: int = 3 }) -> [T] { let x: { y: int = 3, q: C<T> } = 1 }
",
    "type A { ...B, x: int }
type B { ...C2, y: int }
type C2 = D
type D = B.{ y }
type N { n: N }
type M { m: [M](1..), n: N }
type Nest<T> { below: Nest<[T]>? }
type U { n: Nest<int>.{ below.{ below } }, m: map<int(1..3), id<T>> }
table T { u: U, t: T?, ts: [T], n: M? }
type R = int(1..)
type R2 = R(..5)
type X = X(..3)
enum G { a(g: G), b(x: { g: G }) }
",
    "type V { a: int = 1, b?: str }
job sweep(a: int = 1) with { every: 5m, retries: 3 } { }
get \"/a/{id}\" (id: int in who.x, q: str = \"a\") with { public: true } { 1 }
context who: V? { null }
group \"/b\" with { limit: 1 } {
  require who != null else 3
  get \"/c\" (a: int = 1) => h
  group \"/d\" { require true else 4
    get \"/e\" { let z: str = \"\" }
  }
}
fn h() { }
client c with { base: \"x\" } {
  fn a(x: int = 1) -> V = get \"/a\" with { timeout: 1s }
}
on V(u) with { retries: 1 } { }
",
];

/// Checks what has to hold of any program.
#[track_caller]
fn holds(text: &str) {
    assert_eq!(solve(text).broken(), [""; 0], "{text}");
}

#[test]
fn programs_that_are_cut_short() {
    for text in PROGRAMS {
        assert!(text.is_ascii());
        for end in 0..text.len() {
            holds(&text[..end]);
        }
    }
}

#[test]
fn programs_without_one_piece() {
    for text in PROGRAMS {
        let mut start = 0;
        for piece in text.split_inclusive(|c: char| !c.is_ascii_alphanumeric()) {
            let end = start + piece.len();
            // The word, and the sign behind it.
            holds(&format!("{}{}", &text[..start], &text[end - 1..]));
            holds(&format!("{}{}", &text[..end - 1], &text[end..]));
            start = end;
        }
    }
}

#[test]
fn programs_with_other_names() {
    // Every word that is a name takes the place of others, so that types
    // reach others in every way.
    let names = [
        "A", "B", "C<A>", "E", "F", "User", "Post", "int", "T", "[P]", "Page<Q>",
    ];
    for text in PROGRAMS {
        for (at, _) in text.match_indices(": ") {
            let from = at + 2;
            let is_part = |c: char| c.is_ascii_alphanumeric();
            let len = text[from..].find(|c| !is_part(c)).unwrap_or(0);
            for name in names {
                holds(&format!("{}{name}{}", &text[..from], &text[from + len..]));
            }
        }
    }
}

#[test]
fn the_order_of_files_changes_nothing() {
    let files = [
        ("a.ryo", "type A { ...B, a: int }\ntype L = M\n"),
        (
            "b.ryo",
            "type B { b: C?, d: Page }\ntable T { us: [U], x: A }\n",
        ),
        (
            "c.ryo",
            "type C { ...A, c: int = f() }\ntable U { t: T, z: Nope }\n",
        ),
        (
            "d.ryo",
            "type M = [L]\nfn f() -> int { let a: map<json, int> = 1 }\n",
        ),
    ];
    let expected = World::new(&files).solve().dump();
    assert!(expected.contains("R-5.1-P2"), "{expected}");
    for turn in 1..files.len() {
        let mut turned = files;
        turned.rotate_left(turn);
        assert_eq!(World::new(&turned).solve().dump(), expected);
    }
    let mut turned = files;
    turned.reverse();
    assert_eq!(World::new(&turned).solve().dump(), expected);
}

/// How many declarations a chain has. Each needs the one before it, and the
/// first is written last.
const DEEP: usize = 10_000;

fn chain(first: &str, line: impl Fn(&mut String, usize)) -> String {
    let mut text = String::new();
    for n in (1..=DEEP).rev() {
        line(&mut text, n);
    }
    text.push_str(first);
    text
}

#[test]
fn a_long_chain_of_aliases() {
    let text = chain("type A0 { a: int }\n", |text, n| {
        let _ = writeln!(text, "type A{n} = A{}", n - 1);
    });
    let text = format!("{text}type B {{ ...A{DEEP} }}\ntype C = A{DEEP}.{{ a }}\n");
    let solved = accepted(&text);
    assert_eq!(solved.contents("B"), "{ a: int }");
    assert_eq!(solved.contents("C"), "{ a: int }");
}

#[test]
fn a_long_chain_of_spreads_and_projections() {
    let text = chain("type A0 { a: int = 1 }\n", |text, n| {
        let _ = if n % 2 == 0 {
            writeln!(text, "type A{n} {{ ...A{} }}", n - 1)
        } else {
            writeln!(text, "type A{n} = A{}.{{ a }}", n - 1)
        };
    });
    let solved = accepted(&text);
    assert_eq!(solved.contents(&format!("A{DEEP}")), "{ a: int = A0.a }");
}

#[test]
fn a_long_chain_of_records_and_refinements() {
    let solved = solve(&chain("type A0 { a: int }\n", |text, n| {
        let _ = writeln!(text, "type A{n} {{ a: A{}, b: [A{}]? }}", n - 1, n / 2);
    }));
    assert!(solved.diagnostics.is_empty());
    // An identity has every condition below it, so this one is shorter.
    let mut text = "type A0 = int\n".to_owned();
    for n in 1..500 {
        let _ = writeln!(text, "type A{n} = A{}({n}..)", n - 1);
    }
    accepted(&text);
}

#[test]
fn one_long_cycle() {
    let last = DEEP;
    for (first, step) in [
        (format!("type A0 = A{last}\n"), "type A# = A%\n"),
        (format!("type A0 {{ ...A{last} }}\n"), "type A# { ...A% }\n"),
        (format!("type A0 {{ a: A{last} }}\n"), "type A# { a: A% }\n"),
        (
            format!("enum A0 {{ a(a: A{last}) }}\n"),
            "enum A# { a(a: A%) }\n",
        ),
    ] {
        let text = chain(&first, |text, n| {
            let step = step.replace('#', &n.to_string());
            text.push_str(&step.replace('%', &(n - 1).to_string()));
        });
        let solved = solve(&text);
        assert_eq!(solved.diagnostics.len(), 1, "{step}");
        assert_eq!(solved.diagnostics[0].related().len(), DEEP, "{step}");
    }
}

#[test]
fn a_type_that_is_written_deep() {
    // Beyond its limit the parser reports the depth, and nothing falls over.
    let forms = [
        ("[", "]"),
        ("(", ")"),
        ("{ a: ", " }"),
        ("Page<", ">"),
        ("() -> ", ""),
    ];
    for (open, close) in forms {
        for depth in [100, 400, 600, 2_000] {
            let text = format!(
                "type A = {}int{}\n",
                open.repeat(depth),
                close.repeat(depth)
            );
            assert_eq!(solve(&text).broken(), [""; 0]);
        }
    }
}

/// Names of a tree that has only `int`.
struct Int;

impl Meanings for Int {
    fn meaning(&self, _: u32, _: &str) -> Meaning {
        Meaning::Builtin(Builtin::Int)
    }
}

#[test]
fn a_tree_that_is_deeper_than_the_parser_makes_any() {
    let deep = 300_000;
    let mut builder = GreenBuilder::new();
    for _ in 0..deep {
        builder.start_node(SyntaxKind::LIST_TYPE);
        builder.token(SyntaxKind::L_BRACK, "", "[");
    }
    builder.token(SyntaxKind::LOWER, "", "int");
    for _ in 0..deep {
        builder.token(SyntaxKind::R_BRACK, "", "]");
        builder.finish_node();
    }
    let green = builder.finish();
    let mut solved = accepted("");
    let text = green.text().to_owned();
    let file = solved.sources.add("deep", text.clone()).expect("it fits");
    let tree = Tree::new(&green, &text, file, 0);
    let types = solved.program.types_mut();
    let mut reader = solved.answers.reader();
    let read = reader.read(types, &solved.sources, &tree, 0, &Int, false);
    let read = read.expect("a type begins there");
    assert!(read.diagnostics.is_empty());
    let (mut ty, mut lists) = (read.written.ty.ty, 0);
    while let TyKind::List(part) = types.kind(ty) {
        (ty, lists) = (part, lists + 1);
    }
    assert_eq!((ty, lists), (Ty::INT, deep));
    assert_eq!(order(types, read.written.ty.ty), Order::Yes);
    assert_eq!(solved.answers.fault(types, read.written.ty.ty), None);
}

#[test]
fn a_wide_program() {
    // A field, a case or a column more costs the same each time.
    let mut fields = String::new();
    for n in 0..DEEP {
        let _ = write!(fields, "f{n}: int, ");
    }
    let solved = accepted(&format!(
        "type A {{ {fields} }}
type B {{ x: int, ...A }}
table T {{ {fields} }}
type C = A.{{ {} }}
type D = B.{{ ...A }}
enum E {{ {} }}
",
        fields.replace(": int", ""),
        fields.replace(": int", ""),
    ));
    assert!(solved.contents("B").starts_with("{ x: int, f0: int, "));
}
