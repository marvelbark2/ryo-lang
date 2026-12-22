//! Checks of the grammar by one of its functions, a text, and the tree or
//! the rules that §3 gives the text.
//!
//! A test is written once, with the final tree. While a part of the grammar
//! has not landed, a function of it leaves its production as one `ERROR` node
//! with a report of its own ([`UNLANDED`]). [`compare`] then checks that the
//! production has the expected extent, compares everything around it, and
//! says how many productions it did not look into; [`rules`] and [`errors`]
//! leave such reports out. When every part has landed there is nothing left
//! to excuse, and the same tests compare whole trees.

use super::{build, shape_of};
use ryo_base::{Diagnostic, FileId, SourceDb};
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::lex::Lexer;
use ryo_syntax::parse::recover::unlanded::UNLANDED;
use ryo_syntax::parse::{Parse, Parser, decl, recover};
use ryo_syntax::token::LexContext;
use ryo_syntax::tree::{SyntaxElement, SyntaxNode};
use std::collections::BTreeSet;

/// The parser of a source text.
pub type P<'a> = Parser<Lexer<'a>>;

/// A function of the grammar.
pub type Rule = fn(&mut P<'_>) -> bool;

/// A way to parse a text: [`parse_file`], or [`parse_as`] with a function of
/// the grammar.
pub type Read = fn(&str) -> Parse;

fn file(text: &str) -> FileId {
    SourceDb::new().add("a.ryo", text).expect("a source file")
}

/// Parses `text` with one function of the grammar, as the whole of a
/// `PROGRAM`. What the function leaves is one more error, unless it stopped
/// at an error of its own.
pub fn parse_as(text: &str, f: impl FnOnce(&mut P<'_>) -> bool) -> Parse {
    let mut p = Parser::new(Lexer::new(text), file(text), recover::CONFIG);
    let root = p.start();
    f(&mut p);
    p.set_context(LexContext::Code);
    if !p.at_eof() {
        recover::expected(&mut p, "the end of the text");
        let rest = p.start();
        while !p.at_eof() {
            p.bump();
        }
        rest.complete(&mut p, K::ERROR);
    }
    p.bump();
    root.complete(&mut p, K::PROGRAM);
    p.finish()
}

/// Parses `text` as a file.
pub fn parse_file(text: &str) -> Parse {
    decl::parse(text, file(text))
}

fn is_unlanded(d: &Diagnostic) -> bool {
    d.message().starts_with(UNLANDED)
}

/// The errors of the text in order, each as its rule and the text it covers.
pub fn errors(parse: &Parse) -> Vec<(&'static str, String)> {
    let text = parse.syntax().full_text().to_owned();
    let mut out: Vec<_> = parse
        .diagnostics
        .iter()
        .filter(|d| d.is_error() && !is_unlanded(d))
        .map(|d| {
            let range = d.span().range;
            (range.start(), d.rule(), text[range.to_usize()].to_owned())
        })
        .collect();
    out.sort_by_key(|(at, ..)| *at);
    out.into_iter()
        .map(|(_, rule, text)| (rule, text))
        .collect()
}

/// The rules that reject the text: what a conformance case compares.
pub fn rules(parse: &Parse) -> BTreeSet<&'static str> {
    errors(parse).into_iter().map(|(rule, _)| rule).collect()
}

/// A form that nests, for [`assert_depth`]: the text `before`, then `open` as
/// often as it nests, then `inside`, then `close` as often.
#[derive(Clone, Copy, Debug)]
pub struct Nest {
    /// What parses the text.
    pub read: Read,
    /// How many levels one `open` adds.
    pub levels: usize,
    pub before: &'static str,
    pub open: &'static str,
    pub inside: &'static str,
    pub close: &'static str,
}

/// Asserts that texts are rejected, each by its one rule and no other, and
/// kept whole. Prints the texts whose mistake is reported more than once
/// under that rule, which is not wrong, but better avoided.
pub fn assert_rules(table: &[(Read, &str, &str)]) {
    let mut wrong = String::new();
    for (read, text, rule) in table {
        let parse = read(text);
        assert_eq!(parse.syntax().full_text(), *text, "the text is kept");
        let found = errors(&parse);
        if rules(&parse) != BTreeSet::from([*rule]) {
            wrong.push_str(&format!("{text:?}\n    {rule} expected: {found:?}\n"));
        } else if found.len() > 1 {
            println!("{} reports of {rule} for {text:?}", found.len());
        }
    }
    assert!(wrong.is_empty(), "{wrong}");
}

/// Asserts §1.4 for each form: at least 256 levels are read without an error,
/// and 3,000 repetitions give one report in all, under the rule on limits.
pub fn assert_depth(table: &[Nest]) {
    for nest in table {
        let text = |n: usize| {
            let (open, close) = (nest.open.repeat(n), nest.close.repeat(n));
            format!("{}{open}{}{close}", nest.before, nest.inside)
        };
        let enough = (nest.read)(&text(256usize.div_ceil(nest.levels)));
        assert_eq!(errors(&enough), [], "{nest:?}");
        let deep = text(3_000);
        let parse = (nest.read)(&deep);
        assert_eq!(parse.syntax().full_text(), deep, "the text is kept");
        let found: Vec<_> = errors(&parse).into_iter().map(|(rule, _)| rule).collect();
        assert_eq!(found, ["R-1.4-P1"], "{nest:?}");
    }
}

/// Compares a parse without errors with the tree of `shape` (see
/// [`super::build`]). Returns how many productions were not looked into, or
/// what differs.
fn compare(parse: &Parse, shape: &str) -> Result<usize, String> {
    let found = parse.syntax();
    let text = found.full_text().to_owned();
    if let Some((rule, at)) = errors(parse).first() {
        return Err(format!("{rule} at {at:?} in {}", shape_of(&found)));
    }
    let excused: Vec<u32> = parse
        .diagnostics
        .iter()
        .filter(|d| is_unlanded(d))
        .map(|d| d.span().start())
        .collect();
    let mut not_seen = 0;
    let mut pairs = vec![(SyntaxNode::new_root(build(&text, shape)), found)];
    while let Some((expected, found)) = pairs.pop() {
        let mut left = expected.children_with_tokens();
        let mut right = found.children_with_tokens();
        loop {
            match (left.next(), right.next()) {
                (None, None) => break,
                (Some(e), Some(f)) if e.text_range() == f.text_range() => {
                    if f.kind() == K::ERROR && excused.contains(&f.text_range().start()) {
                        not_seen += 1;
                    } else if e.kind() != f.kind() {
                        return Err(format!("{:?} where {:?} belongs", f.kind(), e.kind()));
                    } else if let (SyntaxElement::Node(e), SyntaxElement::Node(f)) = (e, f) {
                        pairs.push((e, f));
                    }
                }
                (e, f) => {
                    let show = |x: Option<SyntaxElement>| match x {
                        Some(x) => {
                            format!("{:?} {:?}", x.kind(), &text[x.text_range().to_usize()])
                        }
                        None => "nothing".to_owned(),
                    };
                    return Err(format!("{} where {} belongs", show(f), show(e)));
                }
            }
        }
    }
    if not_seen != excused.len() {
        return Err(format!(
            "{} parts have not landed, and {not_seen} are where the tree has one",
            excused.len()
        ));
    }
    Ok(not_seen)
}

/// Asserts the trees of texts, each with the function that parses it and the
/// shape (see [`super::build`]) of what that function builds. Prints how many
/// were compared whole.
pub fn assert_trees(table: &[(Rule, &str, &str)]) {
    assert_all(
        table
            .iter()
            .map(|(f, text, shape)| (*text, parse_as(text, f), *shape)),
    );
}

/// Asserts the trees of files, each with the shape of what its `PROGRAM`
/// holds before the `EOF`. Prints how many were compared whole.
pub fn assert_files(table: &[(&str, &str)]) {
    assert_all(
        table
            .iter()
            .map(|(text, shape)| (*text, parse_file(text), *shape)),
    );
}

fn assert_all<'a>(cases: impl Iterator<Item = (&'a str, Parse, &'a str)>) {
    let (mut all, mut whole) = (0, 0);
    let mut wrong = String::new();
    for (text, parse, shape) in cases {
        all += 1;
        match compare(&parse, &format!("PROGRAM[{shape} EOF]")) {
            Ok(0) => whole += 1,
            Ok(_) => {}
            Err(e) => wrong.push_str(&format!("{text}\n    {e}\n")),
        }
    }
    println!("{whole} of {all} trees compared whole");
    assert!(wrong.is_empty(), "{wrong}");
}
