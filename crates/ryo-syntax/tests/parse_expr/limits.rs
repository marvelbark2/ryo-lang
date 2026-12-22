//! Depth, long chains and time (§1.4): what nests is bounded and reported
//! once, what only repeats is a loop, and a long text costs what its length
//! is worth.

use std::cell::Cell;
use std::time::{Duration, Instant};

use crate::common::check::{Nest, assert_depth, errors};
use crate::common::texts::EXPR_NESTS;
use crate::{as_block, as_expr};
use ryo_base::SourceDb;
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::lex::Lexer;
use ryo_syntax::parse::{Parse, Parser, expr, recover, stmt};
use ryo_syntax::token::{LexContext, Token, TokenSource};

#[test]
fn depth_is_bounded_and_reported_once() {
    assert_depth(EXPR_NESTS);
}

/// A head that begins with the next `if` or `match`, with no bracket and no
/// block between the two.
#[test]
fn heads_directly_in_heads_are_bounded() {
    let nest = |open, close| Nest {
        read: as_expr,
        before: "",
        open,
        inside: "a",
        close,
        levels: 1,
    };
    assert_depth(&[nest("if ", " {}"), nest("match ", " { _ => 1 }")]);
}

/// How many nodes of `kind` a tree without errors has.
fn count(parse: &Parse, kind: K) -> usize {
    assert_eq!(errors(parse), []);
    parse
        .syntax()
        .descendants()
        .filter(|n| n.kind() == kind)
        .count()
}

/// Chains that nest in the tree without nesting in the parser.
#[test]
fn long_chains_do_not_recurse() {
    const N: usize = 20_000;
    let of = |before: &str, unit: &str, after: &str| {
        as_expr(&format!("{before}{}{after}", unit.repeat(N)))
    };
    assert_eq!(count(&of("a", " ?? a", ""), K::COALESCE), N);
    for op in ["- ", "!", "throw "] {
        assert_eq!(count(&of("", op, "a"), K::UNARY), N, "{op}");
    }
    assert_eq!(count(&of("a", " + a", ""), K::ADDITIVE), N);
    assert_eq!(count(&of("a", ".b", ""), K::POSTFIX), N);
    let conditions = of("if a {}", " else if a {}", " else {}");
    assert_eq!(count(&conditions, K::IF_EXPR), 1);
    assert_eq!(count(&conditions, K::HEAD_EXPR), N + 1);
    assert_eq!(count(&conditions, K::BLOCK), N + 2);
}

/// In a chain of `??` each operator holds the rest of the chain.
#[test]
fn a_long_chain_of_defaults_nests_to_the_right() {
    let parse = as_expr(&format!("a{}", " ?? a".repeat(50)));
    let mut node = parse.syntax().first_child().expect("an operator");
    for left in (1..50).rev() {
        assert_eq!(node.kind(), K::COALESCE);
        assert_eq!(node.children().count(), 1, "{left}");
        node = node.first_child().expect("the rest of the chain");
        let rest = u32::try_from(1 + 5 * left).expect("a length");
        assert_eq!(node.text_range().end() - node.text_range().start(), rest);
    }
}

/// A lexer that counts the tokens it is asked for.
struct Counting<'a> {
    lexer: Lexer<'a>,
    reads: &'a Cell<usize>,
}

impl<'a> TokenSource for Counting<'a> {
    type Checkpoint = <Lexer<'a> as TokenSource>::Checkpoint;

    fn text(&self) -> &str {
        self.lexer.text()
    }

    fn next_token(&mut self, ctx: LexContext) -> Token {
        self.reads.set(self.reads.get() + 1);
        self.lexer.next_token(ctx)
    }

    fn checkpoint(&self) -> Self::Checkpoint {
        TokenSource::checkpoint(&self.lexer)
    }

    fn rewind(&mut self, checkpoint: Self::Checkpoint) {
        TokenSource::rewind(&mut self.lexer, checkpoint);
    }
}

/// The function that reads a text, and the text: what stands before and
/// after the repeated part.
type Repeated = (Part, &'static str, &'static str, &'static str);

#[derive(Clone, Copy, PartialEq)]
enum Part {
    Expr,
    Block,
}

/// Parses a text; returns the tokens read, the tokens and nodes there are, and
/// the time.
fn measure(part: Part, text: &str) -> (usize, usize, Duration) {
    let file = SourceDb::new().add("a.ryo", text).expect("a source file");
    let reads = Cell::new(0);
    let source = Counting {
        lexer: Lexer::new(text),
        reads: &reads,
    };
    let from = Instant::now();
    let mut p = Parser::new(source, file, recover::CONFIG);
    let root = p.start();
    let read = match part {
        Part::Expr => expr::expr(&mut p),
        Part::Block => stmt::block(&mut p),
    };
    assert!(read && p.at_eof(), "the text is read to its end");
    p.bump();
    root.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    let time = from.elapsed();
    (reads.get(), parse.tree.element_count() as usize, time)
}

/// Asserts that 1 MiB of a repeated construct costs what its length is
/// worth: so many tokens read for each element of the tree, which is the same
/// on any machine. The time tells what the count of tokens does not. It is about
/// a second in a debug build, and some tens of seconds on a machine that is
/// swapping, so the bound is one that only a square of the length passes.
fn assert_linear(table: &[Repeated]) {
    for &case in table {
        let (part, before, unit, after) = case;
        let text = format!("{before}{}{after}", unit.repeat((1 << 20) / unit.len() + 1));
        let (reads, elements, time) = measure(part, &text);
        // A token is read again in another context, and by each probe.
        assert!(
            reads <= 3 * elements,
            "{case:?}: {reads} tokens read for {elements} elements"
        );
        assert!(time < Duration::from_secs(120), "{case:?}: {time:?}");
    }
}

impl std::fmt::Debug for Part {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Part::Expr => "expr",
            Part::Block => "block",
        })
    }
}

#[test]
fn time_is_linear_in_operators() {
    assert_linear(&[
        (Part::Expr, "a", " + a", ""),
        (Part::Expr, "a", " ?? a", ""),
        (Part::Expr, "a", " || a < a && a * a", ""),
        (Part::Expr, "", "- ", "a"),
        (Part::Expr, "a", " is b || a", ""),
        // One chain, one report.
        (Part::Expr, "a", " < a", ""),
        (Part::Expr, "a", "..a", ""),
    ]);
}

#[test]
fn time_is_linear_in_suffixes() {
    assert_linear(&[
        (Part::Expr, "a", ".b", ""),
        (Part::Expr, "a", "(b)", ""),
        (Part::Expr, "a", "[b]", ""),
        (Part::Expr, "a(b)", ".c { b }", ""),
        (Part::Expr, "a", ".{ b }", ""),
        (Part::Expr, "a.{ b", ".b", " }"),
    ]);
}

#[test]
fn time_is_linear_in_lists() {
    assert_linear(&[
        (Part::Expr, "f(", "a, ", ")"),
        (Part::Expr, "f(", "a: b, ", ")"),
        (Part::Expr, "[", "a, ", "]"),
        (Part::Expr, "[", "a: b, ", "]"),
        (Part::Expr, "{ a, ", "a: b, ", "}"),
        (Part::Expr, "a.{ ", "b, ", "}"),
        (Part::Expr, "\"", "{a}b", "\""),
        (Part::Expr, "[", "(a), ", "]"),
        (Part::Expr, "[", "{ a }, ", "]"),
        (Part::Expr, "[", "f { a, b => c }, ", "]"),
    ]);
}

#[test]
fn time_is_linear_in_heads_and_arms() {
    assert_linear(&[
        (Part::Expr, "(", "a, ", ") => a"),
        (Part::Expr, "f { a", ", a", " => a }"),
        (Part::Expr, "if a {}", " else if a {}", ""),
        (Part::Expr, "match a { ", "b => c, ", "}"),
        (Part::Expr, "a catch { ", "b => c, ", "}"),
        (Part::Expr, "a is b", " | b", ""),
        (Part::Expr, "a is .b(", "c, ", ")"),
        (Part::Expr, "a is { b", ", b", " }"),
        (Part::Expr, "a is [b", ", b", "]"),
    ]);
}

#[test]
fn time_is_linear_in_statements() {
    assert_linear(&[
        (Part::Block, "{ ", "a\n", "}"),
        (Part::Block, "{ ", "a = b; ", "}"),
        (Part::Block, "{ ", "let a = b\n", "}"),
        (Part::Block, "{ a", ".b", " = c }"),
        (Part::Block, "{ a", "[b]", " = c }"),
        (Part::Block, "{ a", "[b]", " }"),
        (Part::Block, "{ let { a", ", a", " } = b }"),
        (Part::Block, "{ let [a", ", a", "] = b }"),
        (Part::Block, "{ ", "for a in b { c }\n", "}"),
        // A mistake in each statement.
        (Part::Block, "{ ", "a b; ", "}"),
    ]);
}

/// A statement whose place holds a block: the probe for an assignment reads
/// what is in the brackets once more for each level around it, and no more.
#[test]
fn nested_places_are_read_once_more_for_each_level() {
    for n in [1, 10, 100] {
        let text = format!("{}a{}", "{ a[".repeat(n), "] = b }".repeat(n));
        assert_eq!(count(&as_block(&text), K::ASSIGN_STMT), n);
        let (reads, elements, _) = measure(Part::Block, &text);
        assert!(
            reads <= (n + 3) * elements,
            "{n} levels: {reads} tokens read for {elements} elements"
        );
    }
}
