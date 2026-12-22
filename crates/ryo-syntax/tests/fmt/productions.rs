//! Each production of §3, written in every way: with a comment or a line end
//! in every gap, and with names so long that nothing fits.
//!
//! What a line end does where it is put is the word of the parser core
//! (§2.9): one that ends a statement early, or joins two, gives another tree
//! or none, and that gap is passed over.

use std::collections::BTreeSet;

use ryo_syntax::SyntaxKind;
use ryo_syntax::fmt::same;
use ryo_syntax::parse::decl;
use ryo_syntax::tree::{SyntaxNode, WalkEvent};

use super::check::{format, try_format, try_format_loose};
use super::common::decls::{DECLS, all_in_one};
use super::common::shape_of;
use super::grammar::{self, parse, try_parse};
use super::limits::PROGRAM;

/// Programs that hold every production, with no line end after a brace.
pub const SAMPLES: &[&str] = &[
    "/// a\n/// b\npub let a: int = 1; private let b = 2; let c = 3",
    "use a; use b.c; use b.c.{ d, E }",
    "fn f() {}",
    "fn F<A, B>(a: A, b: B? = c(d)) -> map<A, [B]> { a; b }",
    "type T {}",
    "type T<A> { a: A, in?: int = 1, ...U.{ b, c?, d? .{ e, ...F } }, require a > 1 else \"m\" }",
    "type T = (str(1..40, re\"a\", max: 5, ..3, -1..<2.5))?; type U = () -> shop.Order",
    "type T = [int](1..); type V = { a: int, b?: str }; type W = (a.B, { c: d.E }) -> ([int?])",
    "enum E<T> { a, b(c: int, d: T), e }; error F -> 404; error G(a: int, b: str) -> 422",
    "table T as \"t\" { id: id key, a: U = b via c cascade unique, d: int as \"e\", index(a, d), \
     unique(a), policy read = it.a == user.id, require d > 0 else \"m\" }",
    "get \"/a\" { a }; ws \"/b\" () { b }; delete \"/c\" => a.b",
    "post \"/a/{b}\" (b: int, c: C in body.c ?? d = 1) with { timeout: 5s, e: f } { g(b); c }",
    "group \"/a\" with { b: c } { require d else e(); get \"/\" => f; group { put \"/\" { g } } }",
    "context a: B? { c }; job d(e: int = 1) with { every: 5m } { f }; job g() {}",
    "on a.Paid(e) with { b: 1 } { c }; on Paid => d.e; on Paid with { f: 1 } => g",
    "client a with { url: \"b\" } { fn c(d: int) -> E = get \"/{d}\" with { f: 1 }; fn g() = patch \"/\" }",
    "test \"a\" { let b: int = 1; var c: str = d; c = e; c.d[e].f += g; c[h] %= 1 }",
    "fn f() { a -= 1; a *= b != c; a /= b <= c; a = b >= c; a = b > c }; let a = sql\"b\"; let c = sh\"d {e}\"",
    "fn f() { let { a, in: b } = c; let [d, e, ...g] = h; let [i] = j }",
    "fn f() { for a in b { break }; for a, i in b.c() { continue }; while !a && b { c } }",
    "fn f() { return; }; fn g() { return a + b }; fn h() { require a; require b else c; defer d() }",
    "fn f() { parallel { a(); b() }; a }",
    "let a = b => c; let d = (e, f: int?) => { g() }; let h = () => _ => i",
    "let a = b catch e => c; let d = f() catch { .g(h) if i => j, _ => k }",
    "let a = b ?? c ?? d; let e = f || g && h || i; let j = k == l; let n = o in p",
    "let a = b is .c(d: _) | null; let e = 1..5; let f = g..<h; let i = j + k * l - m / -n % !o",
    "let a = b.c?.D(e, f: g, in: h)[i].{ j, k: l + 1, m.n(o), p.{ q }, ...R }.s",
    "let a = b { it.c }; let d = e.f(g) { h, _ => i; j }; let k = l { m => }; let n = o {}",
    "let a = [b, c]; let d = []; let e = [f: g, h: i]; let j = [:]; let k = {}",
    "let a = b({ c: d, e, ...f(g), in: h }); let i = { j; k }; let l = (m)",
    // Records and blocks of a name alone, and what else stands before a `}`.
    "let a = { b }; let c = { d; }; let e = { f, g }; let h = { ; }; let i = { j() }; let k = { ...l }",
    "let a = b({ c }, x => { d; }) ?? [{ e }, { f; }, { g: h }]",
    "let a = if b { c } else if d { e } else { f }; let g = if h { i }",
    "let a = match b { 0 | -1 => c, 1..5 | -2..<-1 => d, \"e\" => f, 'g' | true => h, .i => j, \
     k.L(m, n: [o, ...p]) => q, { r, s: [t] } => u, [...] => v, [] => w, x => y }",
    "let a = \"b {c(d)} e\"; let f = 'g'; let h = sql\"i {j}\"; let k = sh\"l\"; let m = re\"n\"; \
     let o = cron\"0 0 * * *\"; let p = 1 + 2.5 + 1e3f + 5s + 10mb; let q = it; let r = false",
    "let a = throw B(c); let d = .e; let f = - -g",
    "let a = <a.B c d=\"e\" f='g' h={i} j=\"k {l}\" />; let m = <><br><i>n</i></>",
    "let a = <p>b {c} <!-- d --> {for e in f { <i /> }}{g ?? h}</p>",
    "let a = <pre>  b\n {c}  </pre>; let d = <textarea g={h}> {f}</textarea>",
    "let d = <script>\n  e  \n</script>; let f = <style></style>",
];

/// Where the tokens of `root` end and the first begins, but in a literal,
/// which stays as it is (rule 9), and none in a program about `pre`, in which
/// nothing changes (rule 10).
fn gaps(root: &SyntaxNode) -> Vec<u32> {
    let mut gaps = Vec::new();
    let mut literals = 0;
    if root.full_text().contains("<pre>") {
        return gaps;
    }
    for event in root.preorder() {
        if let WalkEvent::Token { kind, gap, .. } = event {
            if literals == 0 {
                gaps.push(gap.start());
            }
            match kind {
                SyntaxKind::STRING_START | SyntaxKind::SQL_START | SyntaxKind::SH_START => {
                    literals += 1;
                }
                SyntaxKind::STRING_END => literals -= 1,
                _ => {}
            }
        }
    }
    gaps
}

/// `text` with `insert` at `at`.
fn with(text: &str, at: u32, insert: &str) -> String {
    let (before, after) = text.split_at(at as usize);
    format!("{before}{insert}{after}")
}

/// Whether `other`, which is the text of `root` and something in a gap, has
/// the same tokens. In the content of an element the author's line ends stay
/// (rule 10), so what adds to a text there does not count.
fn says_the_same(root: &SyntaxNode, other: &str) -> bool {
    let texts = |root: &SyntaxNode| -> Vec<String> {
        root.tokens()
            .filter(|t| t.kind() == SyntaxKind::TEXT)
            .map(|t| t.text().to_owned())
            .collect()
    };
    try_parse(other).is_ok_and(|t| same(root, &t).is_ok() && texts(root) == texts(&t))
}

/// Whether a line end after `before` begins a broken pair (rule 4): directly
/// after its brace, or after the parameters of a block.
fn breaks_a_pair(root: &SyntaxNode, at: u32) -> bool {
    let token = root.tokens().filter(|t| t.text_range().end() <= at).last();
    token.is_some_and(|t| match t.kind() {
        SyntaxKind::L_BRACE | SyntaxKind::DOT_L_BRACE => true,
        SyntaxKind::FAT_ARROW => t.parent().kind() == SyntaxKind::TRAILING_BLOCK,
        _ => false,
    })
}

#[test]
fn the_samples_hold_every_production() {
    let mut found = BTreeSet::new();
    for text in SAMPLES {
        for event in parse(text).preorder() {
            if let WalkEvent::Enter { kind, .. } | WalkEvent::Token { kind, .. } = event {
                found.insert(kind.name());
            }
        }
    }
    // Two are made of what is wrong, two words are in no production, and the
    // samples are on one line each.
    let none = ["ERROR", "ERROR_TOKEN", "CACHED_KW", "STATE_KW", "NEWLINE"];
    let missing: Vec<&str> = SyntaxKind::all()
        .iter()
        .filter(|k| !k.is_abstract())
        .map(|k| k.name())
        .filter(|name| !found.contains(name) && !none.contains(name))
        .collect();
    assert_eq!(missing, [] as [&str; 0]);
}

#[test]
fn a_line_end_in_a_gap_changes_nothing() {
    let (mut tried, mut kept) = (0, 0);
    for text in SAMPLES {
        let root = parse(text);
        let layout = try_format_loose(text).unwrap_or_else(|what| panic!("{what}"));
        for at in gaps(&root) {
            for insert in ["\n", "\r\n\t ", "\t \n"] {
                let other = with(text, at, insert);
                tried += 1;
                if !says_the_same(&root, &other) {
                    continue;
                }
                kept += 1;
                let out = format(&other);
                if !breaks_a_pair(&root, at) && out != layout {
                    panic!("FROM\n{other}\nTO\n{out}\nBUT\n{layout}");
                }
            }
        }
    }
    println!("a line end can stand in {kept} of {tried} gaps");
    assert!(kept * 2 > tried);
}

#[test]
fn a_comment_can_stand_in_every_gap_that_a_line_end_can() {
    const COMMENTS: [&str; 5] = [
        " // after \t\n",
        "\n// own\n",
        "\n\n\n\t// own\n\n\n// and another\n\n",
        "// after\n/// own\n\n",
        " // after\r\n\r\n",
    ];
    let mut checked = 0;
    for text in SAMPLES {
        let root = parse(text);
        for at in gaps(&root) {
            if !says_the_same(&root, &with(text, at, "\n")) {
                continue;
            }
            for comment in COMMENTS {
                let other = with(text, at, comment);
                // In a tag `//` begins no comment.
                if try_parse(&other).is_err() {
                    continue;
                }
                let out = format(&other);
                checked += 1;
                // One that stands after code stays there, and one on its own
                // line stays there (rule 8).
                for line in out.lines().filter(|l| l.contains("// own")) {
                    assert!(line.trim_start().starts_with("//"), "{out}");
                }
                for line in out.lines().filter(|l| l.contains("// after")) {
                    let code = line.split("// after").next().unwrap_or_default();
                    let alone = at == 0;
                    assert!(
                        alone || code.ends_with(' ') && !code.trim().is_empty(),
                        "{out}"
                    );
                    assert!(!code.ends_with("  "), "{out}");
                }
            }
        }
    }
    println!("{checked} programs with a comment");
    assert!(checked > 3000);
}

#[test]
fn nothing_fits() {
    // Every name is longer, by as much as makes the lines break at more and
    // more places; `check` sees that they break only where they must, and
    // everywhere they must.
    for text in SAMPLES {
        let root = parse(text);
        for extra in (0..100).step_by(3) {
            let mut wide = String::new();
            let mut at = 0;
            for event in root.preorder() {
                let WalkEvent::Token { kind, range, .. } = event else {
                    continue;
                };
                let name = &text[range.to_usize()];
                let is_name =
                    matches!(kind, SyntaxKind::LOWER | SyntaxKind::UPPER) && name.len() == 1;
                if is_name {
                    wide.push_str(&text[at..range.end() as usize]);
                    wide.push_str(&"x".repeat(extra));
                    at = range.end() as usize;
                }
            }
            wide.push_str(&text[at..]);
            if let Err(what) = try_format_loose(&wide) {
                panic!("{what}");
            }
        }
    }
}

#[test]
fn the_declarations_of_the_corpus() {
    for decl in DECLS {
        try_format(decl.text).unwrap_or_else(|what| panic!("{}: {what}", decl.name));
    }
    format(&all_in_one().0);
}

/// The grammar of these tests builds the trees that the crate's own does.
#[test]
fn the_trees_are_those_of_the_crate() {
    for decl in DECLS {
        let shape: String = decl.shape.split_whitespace().collect::<Vec<_>>().join(" ");
        let found = shape_of(&parse(decl.text));
        assert_eq!(found, format!("PROGRAM[{shape} EOF]"), "{}", decl.name);
    }
    let mut read = 0;
    let texts = SAMPLES.iter().copied().chain(DECLS.iter().map(|d| d.text));
    let all = texts.clone().count();
    for text in texts {
        // Where a part of the crate's grammar is not there yet, or finds the
        // text wrong, there is nothing to compare.
        let own = decl::parse(text, grammar::file(text));
        if own.diagnostics.is_empty() {
            read += 1;
            assert_eq!(own.syntax().debug_dump(), parse(text).debug_dump());
        }
    }
    println!("the crate's grammar reads {read} of {all} texts without an error");
    // One that has all its parts reads every text.
    let program = decl::parse(PROGRAM, grammar::file(PROGRAM));
    if program.diagnostics.is_empty() {
        assert_eq!(read, all);
    }
}
