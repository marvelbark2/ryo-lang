//! The parser core (task T-FE-01): the §2.9 decision, `NEWLINE` and `DOC`
//! synthesis, re-reading on a change of context, markers, lookahead,
//! recovery and finishing, driven by a small code-mode lexer written for
//! the test (the modal lexer is task T-FE-02).

#![forbid(unsafe_code)]

mod common;

use ryo_base::{FileId, SourceDb, TextRange, codes};
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::kinds::{KindClass, TokenClass, TokenSet};
use ryo_syntax::parse::{
    Before, Bracket, CompletedMarker, Marker, ParseConfig, Parser, ends_statement,
};
use ryo_syntax::token::{LexContext, LexError, Token, TokenFlags, TokenSource};
use ryo_syntax::tree::{SyntaxNode, TriviaKind, WalkEvent};

/// A code-mode lexer: names, words, integers, strings without holes,
/// operators by longest match, `@` as an error token (and `$` as a `STRING`
/// with two errors). In `Type` context `>` stands alone; in `Operand`
/// context `<` before a letter is `TAG_START`.
#[derive(Debug)]
struct Lexer {
    text: String,
    pos: usize,
    ops: Vec<(&'static str, K)>,
}

impl Lexer {
    fn new(text: &str) -> Lexer {
        let mut ops: Vec<_> = K::all()
            .iter()
            .filter(|k| k.class() == KindClass::Token(TokenClass::Punct))
            .map(|k| (k.fixed_text().expect("text"), *k))
            .collect();
        ops.sort_by_key(|(t, _)| std::cmp::Reverse(t.len()));
        Lexer {
            text: text.to_string(),
            pos: 0,
            ops,
        }
    }
}

impl TokenSource for Lexer {
    type Checkpoint = usize;

    fn text(&self) -> &str {
        &self.text
    }

    fn next_token(&mut self, ctx: LexContext) -> Token {
        let b = self.text.as_bytes();
        let start = self.pos;
        let mut i = start;
        loop {
            match b.get(i) {
                Some(b' ' | b'\t' | b'\n') => i += 1,
                Some(b'\r') if b.get(i + 1) == Some(&b'\n') => i += 2,
                Some(b'/') if b.get(i + 1) == Some(&b'/') => {
                    while i < b.len() && b[i] != b'\n' && b[i] != b'\r' {
                        i += 1;
                    }
                }
                _ => break,
            }
        }
        let gap = TextRange::new(start as u32, i as u32);
        let rest = &self.text[i..];
        let (kind, len) = match rest.as_bytes().first() {
            None => (K::EOF, 0),
            Some(c) if c.is_ascii_alphabetic() || *c == b'_' => {
                let n = rest
                    .bytes()
                    .take_while(|c| c.is_ascii_alphanumeric() || *c == b'_')
                    .count();
                let word = &rest[..n];
                let kind = if word == "_" {
                    K::UNDERSCORE
                } else if let Some(k) = K::reserved_word(word) {
                    k
                } else if c.is_ascii_uppercase() {
                    K::UPPER
                } else {
                    K::LOWER
                };
                (kind, n)
            }
            Some(c) if c.is_ascii_digit() => {
                (K::INT, rest.bytes().take_while(u8::is_ascii_digit).count())
            }
            Some(b'"') => (K::STRING, rest[1..].find('"').map_or(rest.len(), |e| e + 2)),
            Some(b'@') => (K::ERROR_TOKEN, 1),
            Some(b'$') => (K::STRING, 1),
            Some(b'<')
                if ctx == LexContext::Operand
                    && rest.as_bytes().get(1).is_some_and(u8::is_ascii_alphabetic) =>
            {
                (K::TAG_START, 1)
            }
            Some(b'>') if ctx == LexContext::Type => (K::GT, 1),
            Some(_) => match self.ops.iter().find(|(t, _)| rest.starts_with(t)) {
                Some((t, k)) => (*k, t.len()),
                None => (
                    K::ERROR_TOKEN,
                    rest.chars().next().map_or(1, char::len_utf8),
                ),
            },
        };
        let range = TextRange::at(i as u32, len as u32);
        self.pos = i + len;
        let mut token = Token::new(kind, gap, range);
        if kind == K::ERROR_TOKEN {
            token.errors.push(LexError {
                code: codes::SRC0001,
                range,
                message: "unexpected character".into(),
            });
        }
        if rest.starts_with('$') {
            // A token with two errors, as a string with two bad escapes is.
            token = token
                .with_error(LexError {
                    code: codes::SRC0001,
                    range,
                    message: "first".into(),
                })
                .with_error(LexError {
                    code: codes::SRC0002,
                    range,
                    message: "second".into(),
                });
        }
        token
    }

    fn checkpoint(&self) -> usize {
        self.pos
    }

    fn rewind(&mut self, checkpoint: usize) {
        self.pos = checkpoint;
    }
}

fn file() -> FileId {
    let mut db = SourceDb::new();
    db.add("test.ryo", "").expect("file")
}

fn parser(text: &str) -> Parser<Lexer> {
    Parser::new(Lexer::new(text), file(), ParseConfig::new(codes::SRC0002))
}

/// Parses `text` flat: every token a child of one `PROGRAM`.
fn flat(text: &str) -> (SyntaxNode, Vec<ryo_base::Diagnostic>) {
    let mut p = parser(text);
    let m = p.start();
    while !p.at_eof() {
        p.bump();
    }
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    let root = parse.syntax();
    assert_eq!(root.print(), text, "printing reproduces the text");
    (root, parse.diagnostics)
}

fn kinds(root: &SyntaxNode) -> Vec<K> {
    root.tokens().map(|t| t.kind()).collect()
}

fn b(kind: K) -> Before {
    Before {
        kind,
        context: LexContext::Code,
    }
}

#[test]
fn the_four_clauses_of_section_2_9() {
    let brace = Some(Bracket::Brace);
    // Clause 1: inside ( [ a hole or a tag a line end is white space.
    for inner in [
        Bracket::Paren,
        Bracket::Square,
        Bracket::Hole,
        Bracket::Tag,
        Bracket::Content,
        Bracket::Template,
    ] {
        assert!(
            !ends_statement(Some(inner), b(K::LOWER), K::LOWER),
            "{inner:?}"
        );
    }
    // At the top level and inside any other brace the clauses go on.
    assert!(ends_statement(None, b(K::LOWER), K::LOWER));
    assert!(ends_statement(brace, b(K::R_PAREN), K::LOWER));
    assert!(ends_statement(
        Some(Bracket::ArmsBrace),
        b(K::STRING),
        K::UNDERSCORE
    ));
    // Clause 2: the line is unfinished after these tokens.
    for a in [
        K::PLUS,
        K::MINUS,
        K::STAR,
        K::SLASH,
        K::PERCENT,
        K::EQ_EQ,
        K::BANG_EQ,
        K::LT_EQ,
        K::GT_EQ,
        K::AMP_AMP,
        K::PIPE_PIPE,
        K::QUESTION_QUESTION,
        K::DOT_DOT,
        K::DOT_DOT_LT,
        K::IN_KW,
        K::IS_KW,
        K::EQ,
        K::PLUS_EQ,
        K::MINUS_EQ,
        K::STAR_EQ,
        K::SLASH_EQ,
        K::PERCENT_EQ,
        K::FAT_ARROW,
        K::THIN_ARROW,
        K::COLON,
        K::COMMA,
        K::DOT,
        K::QUESTION_DOT,
        K::PIPE,
        K::L_PAREN,
        K::L_BRACK,
        K::L_BRACE,
        K::DOT_L_BRACE,
        K::ELSE_KW,
        K::CATCH_KW,
        K::THROW_KW,
    ] {
        assert!(!ends_statement(brace, b(a), K::LOWER), "after {a:?}");
    }
    // `<` and `>` count only as comparisons.
    assert!(!ends_statement(brace, b(K::GT), K::LOWER));
    assert!(!ends_statement(brace, b(K::LT), K::LOWER));
    let type_gt = Before {
        kind: K::GT,
        context: LexContext::Type,
    };
    assert!(
        ends_statement(brace, type_gt, K::LOWER),
        "a `>` that closes type arguments finishes the line"
    );
    assert!(
        ends_statement(brace, b(K::TAG_END), K::LOWER),
        "a `>` that closes a tag finishes the line"
    );
    // Clause 3: these continue the line before them.
    for n in [
        K::DOT,
        K::QUESTION_DOT,
        K::DOT_L_BRACE,
        K::QUESTION_QUESTION,
        K::AMP_AMP,
        K::PIPE_PIPE,
        K::ELSE_KW,
        K::CATCH_KW,
    ] {
        assert!(!ends_statement(brace, b(K::LOWER), n), "before {n:?}");
    }
    // …except that `.` begins an arm directly inside a match or catch body.
    assert!(ends_statement(
        Some(Bracket::ArmsBrace),
        b(K::STRING),
        K::DOT
    ));
    assert!(!ends_statement(
        Some(Bracket::ArmsBrace),
        b(K::STRING),
        K::QUESTION_DOT
    ));
    // Clause 4, and the lines that start a new statement.
    for n in [
        K::L_PAREN,
        K::L_BRACK,
        K::MINUS,
        K::BANG,
        K::LT,
        K::LOWER,
        K::RETURN_KW,
        K::EOF,
        K::R_BRACE,
    ] {
        assert!(ends_statement(brace, b(K::R_PAREN), n), "before {n:?}");
    }
    assert!(
        ends_statement(brace, b(K::RETURN_KW), K::R_BRACE),
        "a line that ends in `return` ends the statement"
    );
    // One NEWLINE for several terminators; none after a DOC.
    assert!(!ends_statement(None, b(K::NEWLINE), K::LOWER));
    assert!(!ends_statement(None, b(K::DOC), K::FN_KW));
    assert!(ends_statement(None, b(K::SEMICOLON), K::LOWER));
}

#[test]
fn newlines_are_made_where_statements_end() {
    let (root, diags) = flat("a = 1\nb = 2 // two\n\n\nc\n");
    assert!(diags.is_empty());
    use K::*;
    assert_eq!(
        kinds(&root),
        [
            LOWER, EQ, INT, NEWLINE, LOWER, EQ, INT, NEWLINE, LOWER, NEWLINE, EOF
        ]
    );
    let toks: Vec<_> = root.tokens().collect();
    assert_eq!(toks[7].gap(), " // two", "the comment is the NEWLINE's gap");
    assert_eq!(
        toks[8].gap(),
        "\n\n",
        "the other terminators lead the next token"
    );
    assert_eq!(kinds(&flat("a +\n  b").0), [LOWER, PLUS, LOWER, EOF]);
    assert_eq!(
        kinds(&flat("a\n  .b\n  ?? c").0),
        [LOWER, DOT, LOWER, QUESTION_QUESTION, LOWER, EOF]
    );
    assert_eq!(
        kinds(&flat("f(a\n, b\n)\n").0),
        [LOWER, L_PAREN, LOWER, COMMA, LOWER, R_PAREN, NEWLINE, EOF]
    );
    assert_eq!(
        kinds(&flat("{\nx\n}").0),
        [L_BRACE, LOWER, NEWLINE, R_BRACE, EOF]
    );
    assert_eq!(
        kinds(&flat("(\n{\nx\n}\n)").0),
        [L_PAREN, L_BRACE, LOWER, NEWLINE, R_BRACE, R_PAREN, EOF]
    );
    assert_eq!(kinds(&flat("x\r\ny").0), [LOWER, NEWLINE, LOWER, EOF]);
    assert_eq!(
        flat("x\r\ny")
            .0
            .tokens()
            .nth(1)
            .map(|t| t.text().to_string()),
        Some("\r\n".into())
    );
}

#[test]
fn a_dot_line_begins_an_arm_only_in_an_arms_brace() {
    let run = |arms: bool| {
        let mut p = parser("{ a\n.b }");
        let m = p.start();
        if arms {
            p.bump_arms_brace();
        }
        while !p.at_eof() {
            p.bump();
        }
        p.bump();
        m.complete(&mut p, K::PROGRAM);
        kinds(&p.finish().syntax())
    };
    use K::*;
    assert_eq!(
        run(true),
        [L_BRACE, LOWER, NEWLINE, DOT, LOWER, R_BRACE, EOF]
    );
    assert_eq!(run(false), [L_BRACE, LOWER, DOT, LOWER, R_BRACE, EOF]);
}

#[test]
fn a_token_is_read_again_when_the_context_changes() {
    let mut p = parser("a>=b\nc");
    let m = p.start();
    p.bump();
    assert_eq!(p.current_in(LexContext::Code), K::GT_EQ);
    assert_eq!(p.current_in(LexContext::Type), K::GT);
    p.set_context(LexContext::Type);
    p.bump();
    p.set_context(LexContext::Code);
    assert_eq!(p.current(), K::EQ);
    p.bump();
    p.bump();
    // `b` was read in Code: the line end after it ends the statement.
    assert_eq!(p.current(), K::NEWLINE);
    while !p.at_eof() {
        p.bump();
    }
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let root = p.finish().syntax();
    use K::*;
    assert_eq!(kinds(&root), [LOWER, GT, EQ, LOWER, NEWLINE, LOWER, EOF]);
    assert_eq!(root.print(), "a>=b\nc");
    // In Operand context `<` before a letter begins markup.
    let mut p = parser("<b");
    assert_eq!(p.current_in(LexContext::Operand), K::TAG_START);
    assert_eq!(p.current_in(LexContext::Code), K::LT);
}

#[test]
fn a_type_closing_angle_finishes_the_line() {
    let mut p = parser("x<int>\ny");
    let m = p.start();
    p.bump();
    p.set_context(LexContext::Type);
    p.bump();
    p.bump();
    p.bump();
    p.set_context(LexContext::Code);
    assert_eq!(p.current(), K::NEWLINE);
    p.bump();
    p.bump();
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    assert_eq!(p.finish().syntax().print(), "x<int>\ny");
    // Read as comparisons, the same tokens leave the line unfinished.
    assert_eq!(
        kinds(&flat("x < y >\nz").0),
        [K::LOWER, K::LT, K::LOWER, K::GT, K::LOWER, K::EOF]
    );
}

#[test]
fn doc_comments_directly_before_an_item_become_doc_tokens() {
    let run = |text: &str| {
        let mut p = parser(text);
        let m = p.start();
        let item = p.start();
        let n = p.bump_docs();
        while !p.at_eof() {
            p.bump();
        }
        item.complete(&mut p, K::ITEM);
        p.bump();
        m.complete(&mut p, K::PROGRAM);
        let root = p.finish().syntax();
        assert_eq!(root.print(), text);
        (n, kinds(&root))
    };
    use K::*;
    assert_eq!(
        run("/// one\n  /// two\nfn f\n"),
        (2, vec![DOC, DOC, FN_KW, LOWER, NEWLINE, EOF])
    );
    assert_eq!(
        run("// note\n/// doc\nfn f"),
        (1, vec![DOC, FN_KW, LOWER, EOF])
    );
    // A blank line, or a plain comment, between the docs and the item.
    assert_eq!(run("/// doc\n\nfn f").0, 0);
    assert_eq!(run("/// doc\n// plain\nfn f").0, 0);
    assert_eq!(
        run("/// a\n\n/// b\nfn f").0,
        1,
        "only the doc comments right above the item"
    );
    // Without a doc comment nothing happens.
    assert_eq!(run("fn f").0, 0);
}

#[test]
fn error_tokens_are_consumed_by_the_core_and_reported_once() {
    let mut p = parser("a @ b");
    let m = p.start();
    p.bump();
    // A lookahead past the error token reports nothing.
    let next = p.probe(|p| p.current());
    assert_eq!(next, K::LOWER);
    assert_eq!(
        p.current(),
        K::LOWER,
        "the grammar never sees the error token"
    );
    p.bump();
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    use K::*;
    assert_eq!(kinds(&parse.syntax()), [LOWER, ERROR_TOKEN, LOWER, EOF]);
    assert_eq!(parse.diagnostics.len(), 1);
    assert_eq!(parse.diagnostics[0].code(), codes::SRC0001);
    assert_eq!(parse.diagnostics[0].span().range, TextRange::at(2, 1));
}

#[test]
fn every_error_a_token_carries_is_reported_in_order_once_consumed() {
    let mut p = parser("a $ b");
    let m = p.start();
    p.bump();
    // A lookahead that reads the token and is abandoned reports nothing.
    let seen = p.probe(|p| {
        let k = p.current();
        p.bump();
        k
    });
    assert_eq!(seen, K::STRING);
    assert_eq!(p.current(), K::STRING);
    p.bump();
    p.bump();
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    let found: Vec<_> = parse
        .diagnostics
        .iter()
        .map(|d| (d.code(), d.span().range, d.message().to_owned()))
        .collect();
    assert_eq!(
        found,
        [
            (codes::SRC0001, TextRange::at(2, 1), "first".to_owned()),
            (codes::SRC0002, TextRange::at(2, 1), "second".to_owned()),
        ],
        "both errors of the one token, in order, once"
    );
}

#[test]
fn an_error_token_after_a_newline_or_docs_is_consumed_too() {
    let mut p = parser("a\n@ b");
    let m = p.start();
    p.bump();
    assert_eq!(p.current(), K::NEWLINE);
    p.bump();
    assert_eq!(
        p.current(),
        K::LOWER,
        "the grammar never sees the error token"
    );
    p.bump();
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    use K::*;
    assert_eq!(
        kinds(&parse.syntax()),
        [LOWER, NEWLINE, ERROR_TOKEN, LOWER, EOF]
    );
    assert_eq!(parse.diagnostics.len(), 1);
    // Doc comments before an error token do not directly precede the item
    // after it: they stay in the error token's gap.
    let mut p = parser("/// doc\n@ fn");
    let m = p.start();
    assert_eq!(p.bump_docs(), 0);
    assert_eq!(p.current(), K::FN_KW);
    p.bump();
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    assert_eq!(kinds(&parse.syntax()), [ERROR_TOKEN, FN_KW, EOF]);
    assert_eq!(parse.syntax().print(), "/// doc\n@ fn");
    // The same after a statement: the NEWLINE, then the error token with
    // the doc comment in its gap.
    let mut p = parser("x\n/// doc\n@ fn");
    let m = p.start();
    p.bump();
    p.bump();
    assert_eq!(p.bump_docs(), 0);
    assert_eq!(p.current(), K::FN_KW);
    p.bump();
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    assert_eq!(
        kinds(&parse.syntax()),
        [LOWER, NEWLINE, ERROR_TOKEN, FN_KW, EOF]
    );
    assert_eq!(parse.syntax().print(), "x\n/// doc\n@ fn");
}

#[test]
fn markers_build_left_nested_nodes_and_abandon_cleanly() {
    let mut p = parser("a + b + c");
    let root = p.start();
    // An abandoned marker leaves no node.
    let unused = p.start();
    unused.abandon(&mut p);
    // The first operand is a bare token; the first node starts before it,
    // and each later node is made the parent of the one before.
    let mut first = Some(p.start());
    p.bump();
    let mut lhs: Option<CompletedMarker> = None;
    while p.at(K::PLUS) {
        let m = match lhs.take() {
            Some(done) => done.precede(&mut p),
            None => first.take().expect("the first operator"),
        };
        p.bump();
        p.bump();
        lhs = Some(m.complete(&mut p, K::ADDITIVE));
    }
    assert_eq!(lhs.map(CompletedMarker::kind), Some(K::ADDITIVE));
    p.bump();
    root.complete(&mut p, K::PROGRAM);
    let tree = p.finish().syntax();
    assert_eq!(
        common::shape_of(&tree),
        "PROGRAM[ADDITIVE[ADDITIVE[LOWER PLUS LOWER] PLUS LOWER] EOF]"
    );
    // A preceded marker that is abandoned leaves its child in place.
    let mut p = parser("a");
    let root = p.start();
    let m = p.start();
    p.bump();
    let done = m.complete(&mut p, K::HEAD_EXPR);
    done.precede(&mut p).abandon(&mut p);
    p.bump();
    root.complete(&mut p, K::PROGRAM);
    assert_eq!(
        common::shape_of(&p.finish().syntax()),
        "PROGRAM[HEAD_EXPR[LOWER] EOF]"
    );
}

#[test]
fn checkpoint_and_rewind_restore_everything_together() {
    let mut p = parser("( a\nb ) c");
    let m = p.start();
    let cp = p.checkpoint();
    p.bump();
    assert_eq!(p.innermost_bracket(), Some(Bracket::Paren));
    p.bump();
    assert_eq!(
        p.current(),
        K::LOWER,
        "inside ( the line end is white space"
    );
    p.error("speculative");
    p.rewind(cp);
    assert_eq!(p.innermost_bracket(), None);
    assert_eq!(p.current(), K::L_PAREN);
    // Without the `(` the same line end ends a statement.
    let mut q = parser("a\nb");
    q.bump();
    assert_eq!(q.current(), K::NEWLINE);
    // Probing leaves the state as it was, whatever the probe does.
    let seen = p.probe(|p| {
        let n = p.start();
        p.bump();
        p.bump();
        n.complete(p, K::ERROR);
        p.error("inside a probe");
        p.current()
    });
    assert_eq!(seen, K::LOWER);
    while !p.at_eof() {
        p.bump();
    }
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    assert_eq!(
        common::shape_of(&parse.syntax()),
        "PROGRAM[L_PAREN LOWER LOWER R_PAREN LOWER EOF]"
    );
}

#[test]
fn recovery_skips_to_a_recovery_token_outside_new_brackets() {
    let mut p = parser("x ( ) y ) z");
    let m = p.start();
    p.bump();
    p.push_recovery(TokenSet::new(&[K::R_PAREN]));
    p.recover("expected something");
    assert_eq!(p.current(), K::R_PAREN);
    p.pop_recovery();
    while !p.at_eof() {
        p.bump();
    }
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    assert_eq!(
        common::shape_of(&parse.syntax()),
        "PROGRAM[LOWER ERROR[L_PAREN R_PAREN LOWER] R_PAREN LOWER EOF]"
    );
    assert_eq!(parse.diagnostics.len(), 1);
    assert_eq!(parse.diagnostics[0].code(), codes::SRC0002);
    // Recovery stops at a statement end too, and does nothing when already there.
    let mut p = parser("a b\nc");
    p.recover("stop");
    let m = p.start();
    p.recover("again");
    m.abandon(&mut p);
    assert_eq!(p.current(), K::NEWLINE);
}

#[test]
fn recovery_leaves_the_closer_of_an_enclosing_bracket_to_its_construct() {
    // An error inside `( … )`: recovery stops before the `)` opened before
    // it began, so the call closes normally and one diagnostic stands.
    let call = |text: &str, recover_after: usize| {
        let mut p = parser(text);
        let m = p.start();
        let postfix = p.start();
        p.bump();
        let args = p.start();
        for _ in 0..recover_after {
            p.bump();
        }
        p.recover("expected `,` or `)`");
        assert_eq!(p.current(), K::R_PAREN);
        assert!(p.expect(K::R_PAREN));
        args.complete(&mut p, K::CALL_ARGS);
        postfix.complete(&mut p, K::POSTFIX);
        while !p.at_eof() {
            p.bump();
        }
        p.bump();
        m.complete(&mut p, K::PROGRAM);
        let parse = p.finish();
        assert_eq!(parse.syntax().print(), text);
        (common::shape_of(&parse.syntax()), parse.diagnostics.len())
    };
    assert_eq!(
        call("f(a b c) + d", 2),
        (
            "PROGRAM[POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER ERROR[LOWER LOWER] R_PAREN]] PLUS LOWER EOF]"
                .to_owned(),
            1
        )
    );
    // A bracket opened while skipping and left open does not hide the
    // enclosing `)`.
    assert_eq!(
        call("f(a [b c) d", 2),
        (
            "PROGRAM[POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER ERROR[L_BRACK LOWER LOWER] R_PAREN]] LOWER EOF]"
                .to_owned(),
            1
        )
    );
    // Already at the enclosing `)`: the error is reported, nothing is
    // consumed and no empty `ERROR` node is made.
    assert_eq!(
        call("f(a) x", 2),
        (
            "PROGRAM[POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER R_PAREN]] LOWER EOF]".to_owned(),
            1
        )
    );
    // A closer that closes no open bracket is skipped like any other token.
    let mut p = parser("a ) b\nc");
    let m = p.start();
    p.bump();
    p.recover("unexpected");
    assert_eq!(p.current(), K::NEWLINE);
    while !p.at_eof() {
        p.bump();
    }
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    assert_eq!(
        common::shape_of(&parse.syntax()),
        "PROGRAM[LOWER ERROR[R_PAREN LOWER] NEWLINE LOWER EOF]"
    );
    assert_eq!(parse.diagnostics.len(), 1);
}

#[test]
fn expect_eat_remap_and_words() {
    let mut p = parser("table T {");
    let m = p.start();
    assert!(p.at_word(K::TABLE_KW));
    assert!(!p.at(K::TABLE_KW), "the lexer reads a header word as LOWER");
    p.bump_remap(K::TABLE_KW);
    assert!(p.eat(K::UPPER));
    assert!(!p.eat(K::UPPER));
    assert!(!p.expect(K::EQ));
    assert!(p.expect(K::L_BRACE));
    assert!(p.at_eof());
    p.bump();
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    assert_eq!(
        kinds(&parse.syntax()),
        [K::TABLE_KW, K::UPPER, K::L_BRACE, K::EOF]
    );
    assert_eq!(parse.diagnostics.len(), 1);
    assert_eq!(parse.diagnostics[0].message(), "expected `=`, found `{`");
}

#[test]
fn finishing_keeps_the_whole_text_under_one_root() {
    // The grammar stops early: the rest goes into an ERROR node in the root.
    let mut p = parser("a b c\n");
    let m = p.start();
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    assert_eq!(parse.syntax().print(), "a b c\n");
    assert_eq!(
        common::shape_of(&parse.syntax()),
        "PROGRAM[LOWER ERROR[LOWER LOWER NEWLINE] EOF]"
    );
    assert_eq!(parse.diagnostics.len(), 1);
    // The grammar builds nothing: an ERROR root holds the tokens.
    let mut p = parser("a b");
    p.bump();
    let parse = p.finish();
    assert_eq!(parse.syntax().kind(), K::ERROR);
    assert_eq!(parse.syntax().print(), "a b");
    // Empty text: the root holds EOF only.
    let (root, diags) = flat("");
    assert!(diags.is_empty());
    assert_eq!(common::shape_of(&root), "PROGRAM[EOF]");
    let (root, _) = flat("  // only a comment\n");
    assert_eq!(common::shape_of(&root), "PROGRAM[EOF]");
}

#[test]
fn eof_is_consumed_once_and_nesting_is_limited() {
    let mut p = Parser::new(
        Lexer::new("x"),
        file(),
        ParseConfig {
            max_depth: 3,
            ..ParseConfig::new(codes::SRC0002)
        },
    );
    assert!(p.enter() && p.enter() && p.enter());
    assert!(!p.enter());
    assert!(!p.enter());
    p.exit();
    assert!(p.enter());
    assert_eq!(p.depth(), 3);
    let m = p.start();
    p.bump();
    p.bump();
    p.bump();
    p.bump();
    assert!(p.at_eof());
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    assert_eq!(kinds(&parse.syntax()), [K::LOWER, K::EOF]);
    assert_eq!(
        parse.diagnostics.len(),
        1,
        "nesting too deep is reported once"
    );
}

#[test]
fn looking_does_not_read_again_in_the_same_context() {
    let mut p = parser("a b");
    for _ in 0..10 {
        assert_eq!(p.current(), K::LOWER);
        assert!(p.at(K::LOWER));
    }
    p.bump();
    assert_eq!(p.current_text(), "b");
    assert_eq!(p.current_range(), TextRange::at(2, 1));
    assert_eq!(p.current_gap(), TextRange::at(1, 1));
    assert!(!p.line_end_before());
}

/// A lexer that returns a fixed list of tokens, whatever the context: for
/// the modes of strings and markup, which the code-mode lexer above lacks.
#[derive(Debug)]
struct Script {
    text: String,
    tokens: Vec<Token>,
    next: usize,
}

impl Script {
    /// `pieces` are (gap, kind, text, flags); the text is their concatenation.
    fn new(pieces: &[(&str, K, &str, TokenFlags)], tail: &str) -> Script {
        let mut text = String::new();
        let mut tokens = Vec::new();
        for (gap, kind, t, flags) in pieces {
            let start = text.len() as u32;
            text.push_str(gap);
            let mid = text.len() as u32;
            text.push_str(t);
            let mut token = Token::new(
                *kind,
                TextRange::new(start, mid),
                TextRange::new(mid, text.len() as u32),
            );
            token.flags = *flags;
            tokens.push(token);
        }
        let start = text.len() as u32;
        text.push_str(tail);
        let end = text.len() as u32;
        tokens.push(Token::new(
            K::EOF,
            TextRange::new(start, end),
            TextRange::empty(end),
        ));
        Script {
            text,
            tokens,
            next: 0,
        }
    }
}

impl TokenSource for Script {
    type Checkpoint = usize;

    fn text(&self) -> &str {
        &self.text
    }

    fn next_token(&mut self, _ctx: LexContext) -> Token {
        let token = self.tokens[self.next.min(self.tokens.len() - 1)].clone();
        self.next += 1;
        token
    }

    fn checkpoint(&self) -> usize {
        self.next
    }

    fn rewind(&mut self, checkpoint: usize) {
        self.next = checkpoint;
    }
}

#[test]
fn brackets_of_markup_holes_and_strings_are_tracked() {
    use Bracket::*;
    use K::*;
    const N: TokenFlags = TokenFlags::NONE;
    const HOLE: TokenFlags = TokenFlags::OPENS_HOLE;
    const CONTENT: TokenFlags = TokenFlags::OPENS_CONTENT;
    // (gap, kind, text, flags, innermost bracket after it). A NEWLINE row is
    // a token the core makes, not one the script returns.
    let rows: &[(&str, K, &str, TokenFlags, &[Bracket])] = &[
        ("", TAG_START, "<", N, &[Tag]),
        ("", HTML_NAME, "a", N, &[Tag]),
        ("", TAG_END, ">", CONTENT, &[Content]),
        ("", TEXT, "hi ", N, &[Content]),
        ("", L_BRACE, "{", HOLE, &[Content, Hole]),
        ("\n  ", LOWER, "x", N, &[Content, Hole]),
        ("\n", R_BRACE, "}", N, &[Content]),
        // A self-closing tag.
        ("", TAG_START, "<", N, &[Content, Tag]),
        ("", HTML_NAME, "b", N, &[Content, Tag]),
        ("", TAG_SELF_CLOSE, "/>", N, &[Content]),
        // A nested element closed by an end tag of another name: it closes
        // the innermost element, and the outer one stays open.
        ("", TAG_START, "<", N, &[Content, Tag]),
        ("", HTML_NAME, "i", N, &[Content, Tag]),
        ("", TAG_END, ">", CONTENT, &[Content, Content]),
        ("", TEXT, "t", N, &[Content, Content]),
        // The end tag of a void element closes nothing: by its flag, the
        // content around it goes on.
        ("", END_TAG_START, "</", N, &[Content, Tag]),
        ("", HTML_NAME, "br", N, &[Content, Tag]),
        ("", TAG_END, ">", CONTENT, &[Content, Content]),
        ("", END_TAG_START, "</", N, &[Content, Tag]),
        ("", HTML_NAME, "a", N, &[Content, Tag]),
        ("", TAG_END, ">", N, &[Content]),
        ("", END_TAG_START, "</", N, &[Tag]),
        ("", HTML_NAME, "a", N, &[Tag]),
        ("", TAG_END, ">", N, &[]),
        ("", NEWLINE, "\n", N, &[]),
        // A fragment.
        ("", FRAGMENT_START, "<>", N, &[Content]),
        ("", TEXT, "u", N, &[Content]),
        ("", FRAGMENT_END, "</>", N, &[]),
        ("", NEWLINE, "\n", N, &[]),
        // A string with a hole across lines.
        ("", STRING_START, "\"", N, &[Template]),
        ("", STRING_PART, "s", N, &[Template]),
        ("", L_BRACE, "{", HOLE, &[Template, Hole]),
        ("\n  ", LOWER, "y", N, &[Template, Hole]),
        ("\n", R_BRACE, "}", N, &[Template]),
        ("", STRING_END, "\"", N, &[]),
        ("", NEWLINE, "\n", N, &[]),
        ("", LOWER, "z", N, &[]),
    ];
    let mut pieces = Vec::new();
    let mut pending_gap = String::new();
    for (gap, kind, text, flags, _) in rows {
        if *kind == NEWLINE {
            pending_gap.push_str(text);
            continue;
        }
        let gap = format!("{pending_gap}{gap}");
        pending_gap.clear();
        pieces.push((gap, *kind, *text, *flags));
    }
    let borrowed: Vec<_> = pieces
        .iter()
        .map(|(g, k, t, f)| (g.as_str(), *k, *t, *f))
        .collect();
    let script = Script::new(&borrowed, "\n");
    let text = script.text.clone();
    let mut p = Parser::new(script, file(), ParseConfig::new(codes::SRC0002));
    let m = p.start();
    for (i, (_, kind, _, _, after)) in rows.iter().enumerate() {
        assert_eq!(p.current(), *kind, "row {i}");
        p.bump();
        assert_eq!(
            p.innermost_bracket(),
            after.last().copied(),
            "after row {i} ({kind:?})"
        );
    }
    assert_eq!(
        p.current(),
        NEWLINE,
        "a line end after everything is closed ends the statement"
    );
    p.bump();
    p.bump();
    m.complete(&mut p, PROGRAM);
    let parse = p.finish();
    assert!(parse.diagnostics.is_empty());
    assert_eq!(parse.syntax().print(), text);
}

#[test]
fn the_parser_accounts_for_its_events() {
    let text = "a ".repeat(1000);
    let mut p = parser(&text);
    let before = p.heap_bytes();
    let m = p.start();
    while !p.at_eof() {
        p.bump();
    }
    let held = p.heap_bytes() - before;
    // 1000 token events and one node start, of at most 12 bytes each, in a
    // buffer that grows by doubling.
    assert!((1001 * 8..=2 * 12 * 1001).contains(&held), "{held}");
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    assert_eq!(p.finish().syntax().print(), text);
}

#[test]
fn a_grammar_that_builds_no_root_node_gets_an_error_root() {
    // A grammar that opened no node: the only top-level element is `EOF`, a
    // token, which cannot be the root, so an ERROR root holds it.
    for text in ["", "  // c\n"] {
        let parse = parser(text).finish();
        let root = parse.syntax();
        assert_eq!(common::shape_of(&root), "ERROR[EOF]", "{text:?}");
        assert_eq!(root.print(), text);
        assert!(parse.diagnostics.is_empty(), "{text:?}");
    }
    // The same when the grammar consumed `EOF` itself.
    let mut p = parser("  ");
    p.bump();
    assert_eq!(common::shape_of(&p.finish().syntax()), "ERROR[EOF]");
    // A node with `EOF` beside it is two top-level elements.
    let mut p = parser("a");
    let m = p.start();
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    p.bump();
    assert_eq!(
        common::shape_of(&p.finish().syntax()),
        "ERROR[PROGRAM[LOWER] EOF]"
    );
}

#[test]
fn doc_comments_before_the_end_of_the_file_stay_trivia() {
    // A grammar loop that asks for docs before it checks for the end of the
    // file: a doc comment there precedes no item (§2.3(2)), so it makes no
    // DOC token and stays in the gap of `EOF`.
    for text in [
        "/// a doc\n",
        "/// a doc",
        "fn f\n/// trailing\n",
        "fn f\n\n/// one\n/// two\n  ",
    ] {
        let mut p = parser(text);
        let m = p.start();
        loop {
            while p.eat(K::NEWLINE) {}
            let n = p.bump_docs();
            if p.at_eof() {
                assert_eq!(n, 0, "{text:?}");
                break;
            }
            p.bump();
        }
        p.bump();
        m.complete(&mut p, K::PROGRAM);
        let root = p.finish().syntax();
        assert_eq!(root.print(), text);
        assert!(
            !kinds(&root).contains(&K::DOC),
            "{text:?}: {:?}",
            kinds(&root)
        );
    }
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "preceded twice")]
fn preceding_a_completed_node_twice_is_caught_in_a_debug_build() {
    let mut p = parser("a + b");
    let _root = p.start();
    let m = p.start();
    p.bump();
    let done = m.complete(&mut p, K::ERROR);
    let outer = done.precede(&mut p);
    let _ = outer.complete(&mut p, K::ERROR);
    // `CompletedMarker` is `Copy`: the second use would overwrite the first
    // parent and build a wrong tree.
    let _again = done.precede(&mut p);
}

#[test]
fn a_lone_carriage_return_in_a_comment_is_one_error_token_to_the_line_end() {
    // Protocol item 8: the comment's trivia ends before the `\r`, and one
    // ERROR_TOKEN covers the `\r` and the rest of the comment, so that its
    // tail is not read as code and the line gets one diagnostic.
    let mut src = Script::new(
        &[
            ("", K::LOWER, "a", TokenFlags::NONE),
            (" // note", K::ERROR_TOKEN, "\r tail", TokenFlags::NONE),
            ("\n", K::LOWER, "b", TokenFlags::NONE),
        ],
        "\n",
    );
    let range = src.tokens[1].range;
    src.tokens[1].errors.push(LexError {
        code: codes::SRC0001,
        range,
        message: "a carriage return without a line feed".into(),
    });
    let mut p = Parser::new(src, file(), ParseConfig::new(codes::SRC0002));
    let m = p.start();
    while !p.at_eof() {
        p.bump();
    }
    p.bump();
    m.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    let root = parse.syntax();
    assert_eq!(root.print(), "a // note\r tail\nb\n");
    use K::*;
    assert_eq!(
        kinds(&root),
        [LOWER, ERROR_TOKEN, NEWLINE, LOWER, NEWLINE, EOF]
    );
    assert_eq!(parse.diagnostics.len(), 1);
    assert_eq!(parse.diagnostics[0].span().range, range);
    // The comment before the `\r` is the trailing trivia of `a`.
    let a = root.first_token().expect("a");
    let trailing: Vec<_> = a.trailing_trivia().pieces().map(|t| t.kind).collect();
    assert_eq!(trailing, [TriviaKind::Whitespace, TriviaKind::Comment]);
}

#[test]
fn the_doc_tokens_are_the_comments_right_above_the_item() {
    // Not only how many: which comments become DOC tokens, and that the
    // ones cut off by a blank line or a plain comment stay in the gap.
    let docs = |text: &str| {
        let mut p = parser(text);
        let m = p.start();
        let n = p.bump_docs();
        while !p.at_eof() {
            p.bump();
        }
        p.bump();
        m.complete(&mut p, K::PROGRAM);
        let root = p.finish().syntax();
        assert_eq!(root.print(), text);
        let docs: Vec<String> = root
            .tokens()
            .filter(|t| t.kind() == K::DOC)
            .map(|t| t.text().to_owned())
            .collect();
        assert_eq!(docs.len(), n, "{text:?}");
        docs
    };
    assert_eq!(docs("/// a\n\n/// b\nfn f"), ["/// b"]);
    assert_eq!(
        docs("/// a\n// p\n/// b\n  /// c\r\nfn f"),
        ["/// b", "/// c"]
    );
    assert_eq!(docs("/// one\n  /// two\nfn f"), ["/// one", "/// two"]);
    assert_eq!(docs("/// a\n\n"), Vec::<String>::new());
}

#[test]
fn a_node_preceded_by_an_abandoned_marker_can_be_preceded_again() {
    // The grammar wraps a node, changes its mind, and wraps it in another.
    let mut p = parser("a + b");
    let root = p.start();
    let m = p.start();
    p.bump();
    let lhs = m.complete(&mut p, K::ERROR);
    let tried = lhs.precede(&mut p);
    tried.abandon(&mut p);
    let add = lhs.precede(&mut p);
    p.bump();
    p.bump();
    add.complete(&mut p, K::ADDITIVE);
    p.bump();
    root.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    assert_eq!(
        common::shape_of(&parse.syntax()),
        "PROGRAM[ADDITIVE[ERROR[LOWER] PLUS LOWER] EOF]"
    );
}

#[test]
fn a_rewind_undoes_the_parent_a_lookahead_gave_a_node() {
    // A lookahead wraps a node completed before it, then rewinds: the node
    // has no parent again, and the grammar can wrap it for real.
    let mut p = parser("a + b");
    let root = p.start();
    let m = p.start();
    p.bump();
    let lhs = m.complete(&mut p, K::ERROR);
    let reached_end = p.probe(|p| {
        let t = lhs.precede(p);
        p.bump();
        p.bump();
        t.complete(p, K::COALESCE);
        p.at_eof()
    });
    assert!(reached_end);
    let add = lhs.precede(&mut p);
    p.bump();
    p.bump();
    add.complete(&mut p, K::ADDITIVE);
    p.bump();
    root.complete(&mut p, K::PROGRAM);
    assert_eq!(
        common::shape_of(&p.finish().syntax()),
        "PROGRAM[ADDITIVE[ERROR[LOWER] PLUS LOWER] EOF]"
    );
}

#[test]
fn a_rewind_leaves_no_link_into_the_events_that_replace_the_lookahead() {
    // The same lookahead, after which the grammar does not wrap the node:
    // the events recorded after the rewind take the places of the
    // lookahead's, and nothing may still point at them.
    let mut p = parser("a + b");
    let root = p.start();
    let m = p.start();
    p.bump();
    let lhs = m.complete(&mut p, K::ERROR);
    p.probe(|p| {
        let t = lhs.precede(p);
        p.bump();
        t.complete(p, K::COALESCE);
    });
    p.bump();
    let rhs = p.start();
    p.bump();
    rhs.complete(&mut p, K::ERROR);
    p.bump();
    root.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    assert_eq!(parse.syntax().print(), "a + b");
    assert_eq!(
        common::shape_of(&parse.syntax()),
        "PROGRAM[ERROR[LOWER] PLUS ERROR[LOWER] EOF]"
    );
}

/// Runs `grammar` twice over `text`: as it is, the core building each
/// top-level node into the tree as soon as a later one completes, and with
/// a checkpoint held from start to end, which keeps every event in the
/// buffer until the parse finishes. The two trees must be the same; returns
/// its shape.
fn built_as_it_goes(text: &str, grammar: impl Fn(&mut Parser<Lexer>)) -> String {
    let mut p = parser(text);
    grammar(&mut p);
    let streamed = p.finish();
    let mut p = parser(text);
    let held = p.checkpoint();
    grammar(&mut p);
    drop(held);
    let buffered = p.finish();
    let shape = common::shape_of(&streamed.syntax());
    assert_eq!(shape, common::shape_of(&buffered.syntax()));
    assert_eq!(streamed.syntax().print(), text);
    assert_eq!(streamed.diagnostics, buffered.diagnostics);
    shape
}

/// Parses one item: a name, as a `HEAD_EXPR`.
fn item(p: &mut Parser<Lexer>) -> CompletedMarker {
    let m = p.start();
    p.bump();
    m.complete(p, K::HEAD_EXPR)
}

#[test]
fn nodes_built_as_they_complete_make_the_tree_the_buffer_would() {
    // A root completed normally, with abandoned markers before it.
    let shape = built_as_it_goes("a b c", |p| {
        let unused = p.start();
        let root = p.start();
        unused.abandon(p);
        for _ in 0..3 {
            item(p);
        }
        p.bump();
        root.complete(p, K::PROGRAM);
    });
    assert_eq!(
        shape,
        "PROGRAM[HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] EOF]"
    );
    // The root abandoned, or never completed, after items were built: an
    // ERROR root holds what it held.
    for abandon in [true, false] {
        let shape = built_as_it_goes("a b c", |p| {
            let root = p.start();
            for _ in 0..3 {
                item(p);
            }
            p.bump();
            if abandon {
                root.abandon(p);
            }
        });
        assert_eq!(
            shape, "ERROR[HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] EOF]",
            "abandoned: {abandon}"
        );
    }
    // Text left after the root completed goes into it, before `EOF`.
    let shape = built_as_it_goes("a b c", |p| {
        let root = p.start();
        item(p);
        item(p);
        root.complete(p, K::PROGRAM);
    });
    assert_eq!(
        shape,
        "PROGRAM[HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] ERROR[LOWER] EOF]"
    );
    // A token beside the completed root: two top-level elements.
    let shape = built_as_it_goes("a b c", |p| {
        let root = p.start();
        item(p);
        item(p);
        root.complete(p, K::PROGRAM);
        p.bump();
    });
    assert_eq!(
        shape,
        "ERROR[PROGRAM[HEAD_EXPR[LOWER] HEAD_EXPR[LOWER]] LOWER EOF]"
    );
    // A root made by preceding the first item.
    let shape = built_as_it_goes("a b c", |p| {
        let first = item(p);
        let root = first.precede(p);
        item(p);
        item(p);
        p.bump();
        root.complete(p, K::PROGRAM);
    });
    assert_eq!(
        shape,
        "PROGRAM[HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] EOF]"
    );
    // A marker opened before each item and abandoned after it.
    let shape = built_as_it_goes("a b c d", |p| {
        let root = p.start();
        for _ in 0..4 {
            let tried = p.start();
            item(p);
            tried.abandon(p);
        }
        p.bump();
        root.complete(p, K::PROGRAM);
    });
    assert_eq!(
        shape,
        "PROGRAM[HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] EOF]"
    );
}

#[test]
fn lookahead_across_completed_items_sees_and_restores_the_same_events() {
    let shape = built_as_it_goes("a b c d", |p| {
        let root = p.start();
        item(p);
        // A probe completes two items, and a checkpoint is rewound after
        // one: neither builds anything, and both leave the buffer as it was.
        let names = p.probe(|p| {
            item(p);
            item(p);
            p.current()
        });
        assert_eq!(names, K::LOWER);
        let cp = p.checkpoint();
        let wrapped = item(p).precede(p);
        wrapped.complete(p, K::ERROR);
        p.rewind(cp);
        for _ in 0..3 {
            item(p);
        }
        p.bump();
        root.complete(p, K::PROGRAM);
    });
    assert_eq!(
        shape,
        "PROGRAM[HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] EOF]"
    );
}

#[test]
fn the_last_completed_item_can_be_preceded() {
    // The items before it are built; the last one waits in the buffer.
    let shape = built_as_it_goes("a b + c", |p| {
        let root = p.start();
        item(p);
        let lhs = item(p);
        let add = lhs.precede(p);
        p.bump();
        item(p);
        add.complete(p, K::ADDITIVE);
        p.bump();
        root.complete(p, K::PROGRAM);
    });
    assert_eq!(
        shape,
        "PROGRAM[HEAD_EXPR[LOWER] ADDITIVE[HEAD_EXPR[LOWER] PLUS HEAD_EXPR[LOWER]] EOF]"
    );
}

#[test]
#[should_panic(expected = "a completed node can be preceded only until such a node completes")]
fn an_item_built_into_the_tree_cannot_be_preceded() {
    let mut p = parser("a b c");
    let root = p.start();
    let first = item(&mut p);
    item(&mut p);
    item(&mut p);
    // `first` was final once the second item completed.
    let _ = first.precede(&mut p);
    root.abandon(&mut p);
}

#[test]
fn a_dropped_marker_keeps_the_events_after_it_in_the_buffer() {
    // A marker the grammar drops without completing or abandoning it stays
    // open for the core: later items are not built before the parse
    // finishes, and the tree is the same.
    let shape = built_as_it_goes("a b c", |p| {
        let root = p.start();
        let dropped = p.start();
        drop(dropped);
        for _ in 0..3 {
            item(p);
        }
        p.bump();
        root.complete(p, K::PROGRAM);
    });
    assert_eq!(
        shape,
        "PROGRAM[HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] EOF]"
    );
}

/// Parses `n` operators of a left-nested chain with
/// [`CompletedMarker::precede`]: `a + a + …`, each operand a bare token or
/// (with `nodes`) a node of its own.
fn chain(p: &mut Parser<Lexer>, n: usize, nodes: bool) -> CompletedMarker {
    let operand = |p: &mut Parser<Lexer>| {
        if nodes {
            item(p);
        } else {
            p.bump();
        }
    };
    let first = p.start();
    operand(p);
    let mut lhs = first.complete(p, K::HEAD_EXPR);
    for _ in 0..n {
        let m = lhs.precede(p);
        p.bump();
        operand(p);
        lhs = m.complete(p, K::ADDITIVE);
    }
    lhs
}

#[test]
fn long_left_nested_chains_are_parsed_in_linear_time() {
    // Quadratic work on 200,000 operators would take minutes, not the
    // fraction of a second this takes; the trees are checked too.
    const N: usize = 200_000;
    let text = format!("{}a", "a + ".repeat(N));
    for nodes in [false, true] {
        // The chain at the start of the file, under a root opened first.
        let mut p = parser(&text);
        let root = p.start();
        chain(&mut p, N, nodes);
        p.bump();
        root.complete(&mut p, K::PROGRAM);
        let tree = p.finish().syntax();
        assert_eq!(tree.print(), text);
        assert_eq!(
            tree.descendants()
                .filter(|n| n.kind() == K::ADDITIVE)
                .count(),
            N
        );
        // After a built item, inside an item, and wrapped by an item.
        let text2 = format!("b c {text}");
        let mut p = parser(&text2);
        let root = p.start();
        item(&mut p);
        item(&mut p);
        let it = p.start();
        chain(&mut p, N, nodes);
        it.complete(&mut p, K::ITEM);
        p.bump();
        root.complete(&mut p, K::PROGRAM);
        assert_eq!(p.finish().syntax().print(), text2);
        let mut p = parser(&text2);
        let root = p.start();
        item(&mut p);
        item(&mut p);
        let done = chain(&mut p, N, nodes);
        done.precede(&mut p).complete(&mut p, K::ITEM);
        p.bump();
        root.complete(&mut p, K::PROGRAM);
        assert_eq!(p.finish().syntax().print(), text2);
    }
}

#[test]
fn a_dropped_marker_made_by_precede_does_not_stop_building() {
    // The grammar wraps an item, opens a marker, and drops the wrapper: it
    // makes no node, as if abandoned, and later items are still built as
    // they complete (the peak stays well below keeping every event).
    const ITEMS: usize = 2000;
    let text = "a ".repeat(ITEMS + 1);
    let grammar = |p: &mut Parser<Lexer>| {
        let root = p.start();
        let first = item(p);
        let next = p.start();
        let wrapper = first.precede(p);
        drop(wrapper);
        p.bump();
        next.complete(p, K::HEAD_EXPR);
        for _ in 1..ITEMS {
            item(p);
        }
        p.bump();
        root.complete(p, K::PROGRAM);
    };
    let shape = built_as_it_goes(&text, grammar);
    assert!(shape.starts_with("PROGRAM[HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER]"));
    let mut p = parser(&text);
    grammar(&mut p);
    let (_, streamed) = p.finish_with_peak();
    let mut p = parser(&text);
    let held = p.checkpoint();
    grammar(&mut p);
    drop(held);
    let (_, buffered) = p.finish_with_peak();
    assert!(2 * streamed < buffered, "{streamed} vs {buffered}");
}

/// Asserts that two trees have the same text and elements, walking them
/// without recursion (a left-nested chain is as deep as it is long).
fn assert_same_elements(a: &SyntaxNode, b: &SyntaxNode) {
    assert_eq!(a.print(), b.print());
    assert_eq!(a.tree().element_count(), b.tree().element_count());
    for (i, (x, y)) in a.preorder().zip(b.preorder()).enumerate() {
        assert_eq!(x, y, "step {i} of the walk");
    }
}

/// Runs `grammar` built as it goes and with a checkpoint held throughout,
/// compares the trees and diagnostics without recursion, and returns the
/// tree built as it goes.
fn same_as_buffered(text: &str, grammar: impl Fn(&mut Parser<Lexer>)) -> SyntaxNode {
    let mut p = parser(text);
    grammar(&mut p);
    let streamed = p.finish();
    let mut p = parser(text);
    let held = p.checkpoint();
    grammar(&mut p);
    drop(held);
    let buffered = p.finish();
    assert_eq!(streamed.diagnostics, buffered.diagnostics);
    assert_same_elements(&streamed.syntax(), &buffered.syntax());
    assert_eq!(streamed.syntax().print(), text);
    streamed.syntax()
}

/// Parses `name ( arg )` as a call: a `POSTFIX` made by precede of the
/// callee, which can be any completed node.
fn call(p: &mut Parser<Lexer>, callee: CompletedMarker) -> CompletedMarker {
    let post = callee.precede(p);
    let args = p.start();
    p.bump();
    item(p);
    p.bump();
    args.complete(p, K::CALL_ARGS);
    post.complete(p, K::POSTFIX)
}

#[test]
fn the_outermost_node_built_while_open_can_be_preceded() {
    // No root marker: the outermost marker is built while open once a node
    // completes inside it after a token of its own, and the node it makes
    // is the node just completed, so precede must work.
    let shape = built_as_it_goes("f (x) + y", |p| {
        let m = p.start();
        p.bump();
        let args = p.start();
        p.bump();
        p.bump();
        p.bump();
        args.complete(p, K::CALL_ARGS);
        let post = m.complete(p, K::POSTFIX);
        let add = post.precede(p);
        p.bump();
        item(p);
        add.complete(p, K::ADDITIVE);
    });
    assert_eq!(
        shape,
        "ADDITIVE[POSTFIX[LOWER CALL_ARGS[L_PAREN LOWER R_PAREN]] PLUS HEAD_EXPR[LOWER] EOF]"
    );
    // An expression entry point: `f(x) + y`, the call made by precede.
    let shape = built_as_it_goes("f(x) + y", |p| {
        let f = item(p);
        let post = call(p, f);
        let add = post.precede(p);
        p.bump();
        item(p);
        add.complete(p, K::ADDITIVE);
    });
    assert_eq!(
        shape,
        "ADDITIVE[POSTFIX[HEAD_EXPR[LOWER] CALL_ARGS[L_PAREN HEAD_EXPR[LOWER] R_PAREN]] PLUS HEAD_EXPR[LOWER] EOF]"
    );
    // A postfix chain with no root: `f(x)(y)(z)`.
    let shape = built_as_it_goes("f(x)(y)(z)", |p| {
        let mut callee = item(p);
        for _ in 0..3 {
            callee = call(p, callee);
        }
    });
    assert_eq!(
        shape,
        "POSTFIX[POSTFIX[POSTFIX[HEAD_EXPR[LOWER] CALL_ARGS[L_PAREN HEAD_EXPR[LOWER] R_PAREN]] \
         CALL_ARGS[L_PAREN HEAD_EXPR[LOWER] R_PAREN]] CALL_ARGS[L_PAREN HEAD_EXPR[LOWER] R_PAREN] EOF]"
    );
    // `a + b + c + d` with node operands and no root marker.
    let shape = built_as_it_goes("a + b + c + d", |p| {
        chain(p, 3, true);
    });
    assert_eq!(
        shape,
        "ADDITIVE[ADDITIVE[ADDITIVE[HEAD_EXPR[HEAD_EXPR[LOWER]] PLUS HEAD_EXPR[LOWER]] PLUS \
         HEAD_EXPR[LOWER]] PLUS HEAD_EXPR[LOWER] EOF]"
    );
    // The root made by precede of a first item that has a node inside it.
    let shape = built_as_it_goes("use a b c", |p| {
        let first = p.start();
        p.bump();
        item(p);
        let first = first.complete(p, K::USE_DECL);
        let root = first.precede(p);
        item(p);
        item(p);
        p.bump();
        root.complete(p, K::PROGRAM);
    });
    assert_eq!(
        shape,
        "PROGRAM[USE_DECL[LOWER HEAD_EXPR[LOWER]] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] EOF]"
    );
    // Precede of a completed root that was opened with `start`, twice.
    let shape = built_as_it_goes("a b c d e", |p| {
        let root = p.start();
        item(p);
        item(p);
        let done = root.complete(p, K::PROGRAM);
        let once = done.precede(p);
        item(p);
        item(p);
        let once = once.complete(p, K::ITEM);
        let twice = once.precede(p);
        item(p);
        twice.complete(p, K::ERROR);
    });
    assert_eq!(
        shape,
        "ERROR[ITEM[PROGRAM[HEAD_EXPR[LOWER] HEAD_EXPR[LOWER]] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER]] \
         HEAD_EXPR[LOWER] EOF]"
    );
}

#[test]
fn a_wrapper_of_the_root_is_abandoned_dropped_or_rewound_like_any_marker() {
    // Each grammar wraps the completed root built while open (`first`), in
    // the ways the marker API allows; the tree must be the buffered one.
    let begin = |p: &mut Parser<Lexer>| {
        let first = p.start();
        p.bump();
        item(p);
        first.complete(p, K::USE_DECL)
    };
    // Abandoned after items were built inside it, then the root is the
    // outermost again and stays completed: two top-level elements and more.
    let shape = built_as_it_goes("use a b c", |p| {
        let first = begin(p);
        let w = first.precede(p);
        item(p);
        item(p);
        w.abandon(p);
    });
    assert_eq!(
        shape,
        "ERROR[USE_DECL[LOWER HEAD_EXPR[LOWER]] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] EOF]"
    );
    // Abandoned at once, so the root can be preceded again.
    let shape = built_as_it_goes("use a + b", |p| {
        let first = begin(p);
        let tried = first.precede(p);
        tried.abandon(p);
        let add = first.precede(p);
        p.bump();
        item(p);
        add.complete(p, K::ADDITIVE);
    });
    assert_eq!(
        shape,
        "ADDITIVE[USE_DECL[LOWER HEAD_EXPR[LOWER]] PLUS HEAD_EXPR[LOWER] EOF]"
    );
    // Dropped (never completed nor abandoned), with items after it.
    let shape = built_as_it_goes("use a b c", |p| {
        let first = begin(p);
        drop(first.precede(p));
        item(p);
        item(p);
    });
    assert_eq!(
        shape,
        "ERROR[USE_DECL[LOWER HEAD_EXPR[LOWER]] HEAD_EXPR[LOWER] HEAD_EXPR[LOWER] EOF]"
    );
    // Dropped at once: the root completed alone, then `EOF`.
    let shape = built_as_it_goes("use a", |p| {
        let first = begin(p);
        drop(first.precede(p));
    });
    assert_eq!(shape, "ERROR[USE_DECL[LOWER HEAD_EXPR[LOWER]] EOF]");
    // Completed with nothing after: the text left goes inside it.
    let shape = built_as_it_goes("use a b", |p| {
        let first = begin(p);
        first.precede(p).complete(p, K::PROGRAM);
    });
    assert_eq!(
        shape,
        "PROGRAM[USE_DECL[LOWER HEAD_EXPR[LOWER]] ERROR[LOWER] EOF]"
    );
    // A token beside the completed wrapper: two top-level elements.
    let shape = built_as_it_goes("use a b c", |p| {
        let first = begin(p);
        let w = first.precede(p);
        item(p);
        w.complete(p, K::PROGRAM);
        p.bump();
    });
    assert_eq!(
        shape,
        "ERROR[PROGRAM[USE_DECL[LOWER HEAD_EXPR[LOWER]] HEAD_EXPR[LOWER]] LOWER EOF]"
    );
    // Wrapped inside a lookahead, which a rewind takes back; a checkpoint
    // taken after the wrapper opened, rewound inside it; then for real.
    let shape = built_as_it_goes("use a + b c", |p| {
        let first = begin(p);
        let seen = p.probe(|p| {
            let w = first.precede(p);
            p.bump();
            item(p);
            let w = w.complete(p, K::ERROR);
            w.precede(p).complete(p, K::ITEM);
            p.current()
        });
        assert_eq!(seen, K::LOWER);
        let add = first.precede(p);
        p.bump();
        let cp = p.checkpoint();
        item(p);
        item(p);
        p.rewind(cp);
        item(p);
        let add = add.complete(p, K::ADDITIVE);
        let root = add.precede(p);
        item(p);
        root.complete(p, K::PROGRAM);
    });
    assert_eq!(
        shape,
        "PROGRAM[ADDITIVE[USE_DECL[LOWER HEAD_EXPR[LOWER]] PLUS HEAD_EXPR[LOWER]] HEAD_EXPR[LOWER] EOF]"
    );
}

#[test]
#[should_panic(expected = "preceded twice")]
fn a_wrapper_of_the_root_preceded_twice_is_caught() {
    let mut p = parser("use a b c");
    let first = p.start();
    p.bump();
    item(&mut p);
    let first = first.complete(&mut p, K::USE_DECL);
    let w = first.precede(&mut p).complete(&mut p, K::ITEM);
    let _outer = w.precede(&mut p);
    let _again = w.precede(&mut p);
}

#[test]
#[should_panic(expected = "a completed node can be preceded only until such a node completes")]
fn the_root_cannot_be_preceded_once_a_later_node_completed_inside_its_wrapper() {
    let mut p = parser("use a b c");
    let first = p.start();
    p.bump();
    item(&mut p);
    let first = first.complete(&mut p, K::USE_DECL);
    let w = first.precede(&mut p);
    item(&mut p);
    item(&mut p);
    w.abandon(&mut p);
    // `first` was final once the item after it completed.
    let _ = first.precede(&mut p);
}

/// The words of the message [`CompletedMarker::precede`] panics with when
/// the grammar precedes a node after a node that begins after it ends has
/// completed.
const FINAL: &str = "a completed node can be preceded only until such a node completes";

/// Runs `grammar` over `text` and returns the message it panics with.
fn panic_message(text: &str, grammar: impl FnOnce(&mut Parser<Lexer>)) -> String {
    let mut p = parser(text);
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| grammar(&mut p)));
    let payload = caught.expect_err("the grammar panics");
    payload
        .downcast_ref::<String>()
        .cloned()
        .or_else(|| payload.downcast_ref::<&str>().map(|m| (*m).to_owned()))
        .expect("a message")
}

/// Opens `depth` markers, one inside the other: the item and the blocks
/// around the nodes a test completes.
fn nest(p: &mut Parser<Lexer>, depth: usize) -> Vec<Marker> {
    (0..depth).map(|_| p.start()).collect()
}

/// Completes the markers [`nest`] opened, innermost first, as `ITEM`s.
fn unnest(p: &mut Parser<Lexer>, markers: Vec<Marker>) {
    for m in markers.into_iter().rev() {
        m.complete(p, K::ITEM);
    }
}

/// The shape of `inner` inside `depth` `ITEM`s.
fn nested(depth: usize, inner: &str) -> String {
    format!("{}{inner}{}", "ITEM[".repeat(depth), "]".repeat(depth))
}

#[test]
fn preceding_a_node_after_a_later_sibling_completed_panics_alike_at_every_depth() {
    // At the top level the core has built `first` by the time it is
    // preceded; inside an item (depth 1) or nested deeper it has not, but
    // `first` is just as final, and the mistake is caught the same way.
    let messages: Vec<String> = (0..=3)
        .map(|depth| {
            panic_message("a b c", |p| {
                let _root = p.start();
                let _nest = nest(p, depth);
                let first = item(p);
                item(p);
                let _ = first.precede(p);
            })
        })
        .collect();
    for (depth, m) in messages.iter().enumerate() {
        assert!(m.contains(FINAL), "depth {depth}: {m}");
        assert_eq!(m, &messages[0], "depth {depth}");
    }
    // The same with no root marker: an expression entry point.
    let m = panic_message("a b", |p| {
        let first = item(p);
        item(p);
        let _ = first.precede(p);
    });
    assert_eq!(m, messages[0]);
}

#[test]
fn the_node_just_completed_can_be_preceded_at_every_depth() {
    for depth in 0..=3 {
        let shape = built_as_it_goes("a b + c d", |p| {
            let root = p.start();
            let nest = nest(p, depth);
            item(p);
            let lhs = item(p);
            // A marker opened and abandoned after it makes no node, so
            // `lhs` is still the node just completed.
            let tried = p.start();
            tried.abandon(p);
            let add = lhs.precede(p);
            p.bump();
            item(p);
            let add = add.complete(p, K::ADDITIVE);
            // The node made by precede begins where `lhs` does: it can be
            // wrapped in turn.
            add.precede(p).complete(p, K::ERROR);
            item(p);
            unnest(p, nest);
            p.bump();
            root.complete(p, K::PROGRAM);
        });
        let inner = "HEAD_EXPR[LOWER] ERROR[ADDITIVE[HEAD_EXPR[LOWER] PLUS HEAD_EXPR[LOWER]]] \
                     HEAD_EXPR[LOWER]";
        assert_eq!(
            shape,
            format!("PROGRAM[{} EOF]", nested(depth, inner)),
            "depth {depth}"
        );
    }
}

/// A way of recovering from an error that completes an `ERROR` node.
type Recovery = fn(&mut Parser<Lexer>);

#[test]
fn recovery_completes_a_node_that_makes_the_nodes_before_it_final() {
    let recoveries: [(&str, Recovery); 2] = [
        ("recover", |p| p.recover("stray tokens")),
        ("err_and_bump", |p| p.err_and_bump("a stray token")),
    ];
    for (name, recovery) in recoveries {
        for depth in 0..=2 {
            // The recovery makes an `ERROR` node after `first`...
            let shape = built_as_it_goes("a b", |p| {
                let root = p.start();
                let nest = nest(p, depth);
                item(p);
                recovery(p);
                unnest(p, nest);
                p.bump();
                root.complete(p, K::PROGRAM);
            });
            assert_eq!(
                shape,
                format!(
                    "PROGRAM[{} EOF]",
                    nested(depth, "HEAD_EXPR[LOWER] ERROR[LOWER]")
                ),
                "{name}, depth {depth}"
            );
            // ... after which `first` cannot be preceded.
            let m = panic_message("a b", |p| {
                let _root = p.start();
                let _nest = nest(p, depth);
                let first = item(p);
                recovery(p);
                let _ = first.precede(p);
            });
            assert!(m.contains(FINAL), "{name}, depth {depth}: {m}");
        }
    }
}

#[test]
fn a_rewind_takes_back_the_nodes_that_made_a_node_final() {
    // Later siblings completed inside a probe, and after a checkpoint that
    // is rewound, are taken back: `first` can be preceded again.
    for depth in 0..=2 {
        let shape = built_as_it_goes("a + b c", |p| {
            let root = p.start();
            let nest = nest(p, depth);
            let first = item(p);
            p.probe(|p| {
                p.bump();
                item(p);
                item(p);
            });
            let cp = p.checkpoint();
            p.bump();
            item(p);
            p.rewind(cp);
            let add = first.precede(p);
            p.bump();
            item(p);
            add.complete(p, K::ADDITIVE);
            item(p);
            unnest(p, nest);
            p.bump();
            root.complete(p, K::PROGRAM);
        });
        let inner = "ADDITIVE[HEAD_EXPR[LOWER] PLUS HEAD_EXPR[LOWER]] HEAD_EXPR[LOWER]";
        assert_eq!(
            shape,
            format!("PROGRAM[{} EOF]", nested(depth, inner)),
            "depth {depth}"
        );
    }
    // A checkpoint dropped without a rewind keeps what was parsed after
    // it, and with it the node that made `first` final.
    let m = panic_message("a b", |p| {
        let _root = p.start();
        let _item = p.start();
        let first = item(p);
        let cp = p.checkpoint();
        item(p);
        drop(cp);
        let _ = first.precede(p);
    });
    assert!(m.contains(FINAL), "{m}");
    // A rewind restores the state of its checkpoint, not an earlier one: a
    // node made final before the checkpoint stays final.
    let m = panic_message("a b c", |p| {
        let _root = p.start();
        let _item = p.start();
        let first = item(p);
        item(p);
        let cp = p.checkpoint();
        item(p);
        p.rewind(cp);
        let _ = first.precede(p);
    });
    assert!(m.contains(FINAL), "{m}");
}

#[test]
fn long_chains_with_no_root_marker_are_parsed_in_linear_time() {
    // Without a root marker the chain's first node is built while open and
    // every operator wraps the node just completed: a wrapper each, put in
    // front at the end in one move. Quadratic work would take minutes.
    for n in [10_000, 100_000] {
        let text = format!("{}a", "a + ".repeat(n));
        for nodes in [true, false] {
            let start = std::time::Instant::now();
            let mut p = parser(&text);
            chain(&mut p, n, nodes);
            let tree = p.finish().syntax();
            eprintln!(
                "no root, {n} operators (operands are nodes: {nodes}): {:?}",
                start.elapsed()
            );
            assert_eq!(tree.print(), text);
            assert_eq!(tree.kind(), K::ADDITIVE);
            let additive = tree
                .preorder()
                .filter(|e| {
                    matches!(
                        e,
                        WalkEvent::Enter {
                            kind: K::ADDITIVE,
                            ..
                        }
                    )
                })
                .count();
            assert_eq!(additive, n);
        }
        // A postfix chain, `f(x)(x)…`.
        let text = format!("f{}", "(x)".repeat(n));
        let mut p = parser(&text);
        let mut callee = item(&mut p);
        for _ in 0..n {
            callee = call(&mut p, callee);
        }
        let tree = p.finish().syntax();
        assert_eq!(tree.print(), text);
        assert_eq!(tree.kind(), K::POSTFIX);
    }
    // The tree is the buffered one, at 10,000 operators.
    let text = format!("{}a", "a + ".repeat(10_000));
    same_as_buffered(&text, |p| {
        chain(p, 10_000, true);
    });
}

/// A small deterministic generator (xorshift64*).
struct Rng(u64);

impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_f491_4f6c_dd1d)
    }

    /// True with probability `1 / n`.
    fn one_in(&mut self, n: u64) -> bool {
        self.next().is_multiple_of(n)
    }

    fn below(&mut self, n: u64) -> u64 {
        self.next() % n
    }
}

const KINDS: [K; 6] = [
    K::HEAD_EXPR,
    K::ADDITIVE,
    K::POSTFIX,
    K::CALL_ARGS,
    K::ITEM,
    K::ERROR,
];

/// A random grammar that keeps every duty of the core: markers closed
/// innermost first, precede only of the node just completed and at most
/// once (unless the wrapper was abandoned), inside a lookahead only markers
/// opened inside it closed. Nodes are opened by `start` or by precede of a
/// first child, wrapped in speculative markers that are abandoned, followed
/// by chains of precede, looked ahead of, parsed inside a checkpoint that
/// is rewound, and some markers are dropped.
fn random_node(p: &mut Parser<Lexer>, rng: &mut Rng, depth: u32) -> CompletedMarker {
    let spec = rng.one_in(4).then(|| p.start());
    let m = if depth < 6 && rng.one_in(3) {
        let first = random_node(p, rng, depth + 1);
        if rng.one_in(4) {
            first.precede(p).abandon(p);
        }
        first.precede(p)
    } else {
        p.start()
    };
    for _ in 0..rng.below(4) {
        match rng.below(8) {
            0..=2 => p.bump(),
            3 | 4 if depth < 6 => {
                random_node(p, rng, depth + 1);
            }
            5 if depth < 6 => {
                p.probe(|p| {
                    let mut seed = Rng(rng.next() | 1);
                    random_node(p, &mut seed, depth + 1);
                });
            }
            6 if depth < 6 => {
                let cp = p.checkpoint();
                let mut seed = Rng(rng.next() | 1);
                random_node(p, &mut seed, depth + 1);
                p.rewind(cp);
            }
            7 => drop(p.start()),
            _ => p.bump(),
        }
    }
    let kind = KINDS[rng.below(KINDS.len() as u64) as usize];
    let mut done = m.complete(p, kind);
    if let Some(s) = spec {
        s.abandon(p);
    }
    // A chain of precede after the node: binary operators and postfixes,
    // some looked ahead of first.
    while rng.one_in(3) {
        if rng.one_in(3) {
            p.probe(|p| {
                let w = done.precede(p);
                p.bump();
                w.complete(p, K::ERROR);
            });
        }
        let w = done.precede(p);
        p.bump();
        if rng.one_in(8) {
            // Taken back before any node completed after `done`, which
            // the caller can therefore still precede.
            w.abandon(p);
            return done;
        }
        if depth < 6 && rng.one_in(2) {
            random_node(p, rng, depth + 1);
        }
        done = w.complete(p, KINDS[rng.below(KINDS.len() as u64) as usize]);
    }
    done
}

/// A random parse of `text` from `seed`: a root opened first, or made by
/// precede of the first item, or none (an expression entry point); the
/// root completed, abandoned or dropped; and a completed root wrapped,
/// abandoned, dropped or wrapped again.
fn random_parse(p: &mut Parser<Lexer>, seed: u64) {
    let mut rng = Rng(seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1);
    let items = 1 + rng.below(6);
    let root = match rng.below(3) {
        0 => Some(p.start()),
        1 => {
            let first = random_node(p, &mut rng, 1);
            Some(first.precede(p))
        }
        _ => None,
    };
    for _ in 0..items {
        random_node(p, &mut rng, 1);
        if rng.one_in(4) {
            p.bump();
        }
    }
    let Some(root) = root else { return };
    let mut done = match rng.below(6) {
        0 => {
            root.abandon(p);
            return;
        }
        1 => {
            drop(root);
            return;
        }
        _ => root.complete(p, K::PROGRAM),
    };
    while rng.one_in(2) {
        if rng.one_in(3) {
            p.probe(|p| {
                let w = done.precede(p);
                random_node(p, &mut Rng(7), 1);
                w.complete(p, K::ERROR);
            });
        }
        let w = done.precede(p);
        for _ in 0..rng.below(3) {
            random_node(p, &mut rng, 1);
        }
        match rng.below(6) {
            0 => {
                w.abandon(p);
                return;
            }
            1 => {
                drop(w);
                return;
            }
            _ => done = w.complete(p, K::ITEM),
        }
    }
    if rng.one_in(3) {
        p.bump();
    }
}

#[test]
fn random_grammars_that_keep_the_duties_build_the_tree_the_buffer_would() {
    // Each seed's grammar runs built as it goes and with a checkpoint held
    // throughout (which builds nothing before the end): the trees, the
    // diagnostics and the printed text must be the same. `RYO_SYNTAX_SEEDS`
    // sets the number of seeds for a longer run (3000 by default).
    let seeds: u64 = std::env::var("RYO_SYNTAX_SEEDS")
        .map_or(3000, |n| n.parse().expect("RYO_SYNTAX_SEEDS is a number"));
    let text = "a ( b ) + c @ d . e , f ".repeat(12);
    for seed in 0..seeds {
        let mut p = parser(&text);
        random_parse(&mut p, seed);
        let streamed = p.finish();
        let mut p = parser(&text);
        let held = p.checkpoint();
        random_parse(&mut p, seed);
        drop(held);
        let buffered = p.finish();
        assert_eq!(
            common::shape_of(&streamed.syntax()),
            common::shape_of(&buffered.syntax()),
            "seed {seed}"
        );
        assert_eq!(streamed.diagnostics, buffered.diagnostics, "seed {seed}");
        assert_eq!(streamed.syntax().print(), text, "seed {seed}");
    }
}

/// Checks that every node's range through cursors (whose ends are read
/// from the checkpoints of the tree) agrees with a walk that counts
/// offsets as it goes, and that `token_at_offset` from the root finds the
/// token a scan finds, every `stride` bytes.
fn check_offsets(root: &SyntaxNode, stride: usize) {
    let mut walked = std::collections::HashMap::new();
    let mut open = Vec::new();
    let mut tokens = Vec::new();
    for e in root.preorder() {
        match e {
            WalkEvent::Enter { id, offset, .. } => open.push((id, offset)),
            WalkEvent::Leave { id, end, .. } => {
                let (entered, start) = open.pop().expect("balanced walk");
                assert_eq!(entered, id);
                walked.insert(id.index(), TextRange::new(start, end));
            }
            WalkEvent::Token { gap, range, .. } => {
                tokens.push(TextRange::new(gap.start(), range.end()));
            }
        }
    }
    let mut nodes = 0;
    for n in root.descendants() {
        assert_eq!(Some(&n.full_range()), walked.get(&n.id().index()), "{n:?}");
        nodes += 1;
    }
    assert_eq!(nodes, walked.len());
    let mut next = 0;
    for off in (0..=root.full_range().end()).step_by(stride) {
        while next < tokens.len() && tokens[next].end() <= off {
            next += 1;
        }
        let want = tokens.get(next).or(tokens.last()).copied();
        let got = root.token_at_offset(off).map(|t| t.full_range());
        assert_eq!(got, want, "token_at_offset({off})");
    }
}

#[test]
fn wrappers_put_in_front_keep_every_offset_right() {
    // The first item is built while open and wrapped `k` times, across
    // several chunks of 4096 elements, with gaps and token texts too long
    // for their fields: the move at the end shifts every element and the
    // side tables, and gives each block of 32 its offset again (derived
    // from the old offsets below 32 wrappers, computed again above).
    let long_gap = " ".repeat(3000);
    let long_string = format!("\"{}\"", "x".repeat(5000));
    let mut text = String::from("use a");
    for i in 0..7000 {
        text.push(' ');
        if i % 1500 == 7 {
            text.push_str(&long_gap);
        }
        if i % 2100 == 11 {
            text.push_str(&long_string);
        } else {
            text.push(char::from(b'a' + (i % 26) as u8));
        }
    }
    for k in [1usize, 2, 5, 31, 32, 33, 300] {
        let grammar = |p: &mut Parser<Lexer>| {
            let first = p.start();
            p.bump();
            item(p);
            let mut done = first.complete(p, K::USE_DECL);
            for w in 0..k {
                let wrapper = done.precede(p);
                let share = 7000 / k + usize::from(w < 7000 % k);
                for _ in 0..share {
                    item(p);
                }
                done = wrapper.complete(p, K::ITEM);
            }
        };
        let root = same_as_buffered(&text, grammar);
        assert!(root.tree().element_count() > 3 * 4096, "several chunks");
        check_offsets(&root, 97);
        // The same tree with an `ERROR` root put in front of it as well,
        // since a token follows the outermost wrapper.
        let root = same_as_buffered(&format!("{text} z"), |p| {
            grammar(p);
            p.bump();
        });
        assert_eq!(root.kind(), K::ERROR);
        check_offsets(&root, 89);
    }
}
