//! The committed parser core (`ryo_syntax::parse`) driven with this lexer,
//! by a grammar small enough to read here: statements, sums and comparisons,
//! types, a route's path, strings with holes and markup.

use ryo_base::SourceDb;
use ryo_base::codes;
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::lex::Lexer;
use ryo_syntax::parse::{Bracket, CompletedMarker, Parse, ParseConfig, Parser};
use ryo_syntax::token::{LexContext, TokenFlags};
use ryo_syntax::tree::{SyntaxElement, SyntaxNode};

use crate::rewind::TEXTS;
use crate::support::rules;

type P<'a> = Parser<Lexer<'a>>;

fn parser(src: &str) -> P<'_> {
    let mut db = SourceDb::new();
    let file = db.add("a.ryo", src).expect("a file");
    // A code that no lexical error has, to tell the core's own apart.
    Parser::new(Lexer::new(src), file, ParseConfig::new(codes::SRC0002))
}

/// Statements up to the end of the file.
fn program(src: &str) -> Parse {
    let mut p = parser(src);
    let root = p.start();
    while !p.at_eof() {
        statement(&mut p);
    }
    p.bump();
    root.complete(&mut p, K::PROGRAM);
    p.finish()
}

/// `let name: type = expr`, `get "path"` or an expression.
fn statement(p: &mut P<'_>) {
    p.set_context(LexContext::Operand);
    if p.eat(K::NEWLINE) {
        return;
    }
    let m = p.start();
    if p.at(K::LET_KW) {
        p.bump_docs();
        p.bump();
        p.set_context(LexContext::Code);
        p.expect(K::LOWER);
        if p.eat(K::COLON) {
            type_(p);
        }
        p.expect(K::EQ);
        expr(p);
        m.complete(p, K::LET_DECL);
    } else if p.at_word(K::GET_KW) {
        p.bump_remap(K::GET_KW);
        p.set_context(LexContext::Path);
        p.expect(K::PATH);
        m.complete(p, K::ROUTE_DECL);
    } else {
        m.abandon(p);
        expr(p);
    }
    p.set_context(LexContext::Code);
    if !p.at(K::NEWLINE) && !p.at_eof() {
        p.err_and_bump("a statement ends here");
    }
}

/// A name with type arguments and an optional `?`.
fn type_(p: &mut P<'_>) {
    let outer = p.set_context(LexContext::Type);
    let m = p.start();
    p.bump();
    if p.at(K::LT) {
        let args = p.start();
        p.bump();
        loop {
            type_(p);
            if !p.eat(K::COMMA) {
                break;
            }
        }
        p.expect(K::GT);
        args.complete(p, K::TYPE_ARGS);
    }
    p.eat(K::QUESTION);
    m.complete(p, K::NAMED_TYPE);
    p.set_context(outer);
}

/// Operands joined by `+`, `<` and `>=`, all nested to the left.
fn expr(p: &mut P<'_>) {
    let mut left = operand(p);
    loop {
        p.set_context(LexContext::Code);
        let kind = match p.current() {
            K::PLUS => K::ADDITIVE,
            K::LT | K::GT_EQ => K::COMPARE,
            _ => return,
        };
        let m = left.precede(p);
        p.bump();
        operand(p);
        left = m.complete(p, kind);
    }
}

fn operand(p: &mut P<'_>) -> CompletedMarker {
    p.set_context(LexContext::Operand);
    let m = p.start();
    match p.current() {
        K::STRING_START | K::SQL_START | K::SH_START => {
            p.bump();
            while matches!(p.current(), K::STRING_PART | K::L_BRACE) {
                if p.at(K::L_BRACE) {
                    hole(p, K::TEMPLATE_HOLE);
                } else {
                    p.bump();
                }
            }
            // At the end of the file the lexer, or the hole, has reported
            // that the string is not closed.
            if !p.at_eof() {
                p.expect(K::STRING_END);
            }
            m.complete(p, K::TEMPLATE)
        }
        K::TAG_START => {
            p.bump();
            tag_name(p);
            while p.at(K::ATTR_NAME) {
                let attribute = p.start();
                p.bump();
                if p.eat(K::EQ) {
                    if p.at(K::L_BRACE) {
                        hole(p, K::HOLE);
                    } else {
                        operand(p);
                    }
                }
                attribute.complete(p, K::ATTRIBUTE);
            }
            if p.current_flags().contains(TokenFlags::OPENS_CONTENT) {
                p.bump();
                content(p);
                p.expect(K::END_TAG_START);
                tag_name(p);
                p.expect(K::TAG_END);
            } else {
                assert!(matches!(p.current(), K::TAG_END | K::TAG_SELF_CLOSE));
                p.bump();
            }
            m.complete(p, K::ELEMENT)
        }
        K::FRAGMENT_START => {
            p.bump();
            content(p);
            p.expect(K::FRAGMENT_END);
            m.complete(p, K::FRAGMENT)
        }
        _ => {
            p.bump();
            m.complete(p, K::PRIMARY)
        }
    }
}

fn tag_name(p: &mut P<'_>) {
    let m = p.start();
    while matches!(p.current(), K::HTML_NAME | K::UPPER | K::LOWER | K::DOT) {
        p.bump();
    }
    m.complete(p, K::TAG_NAME);
}

fn content(p: &mut P<'_>) {
    loop {
        match p.current() {
            K::TEXT | K::RAW_TEXT | K::COMMENT => p.bump(),
            K::L_BRACE => hole(p, K::HOLE),
            K::TAG_START | K::FRAGMENT_START => {
                operand(p);
            }
            _ => return,
        }
    }
}

fn hole(p: &mut P<'_>, kind: K) {
    let m = p.start();
    assert!(p.current_flags().contains(TokenFlags::OPENS_HOLE));
    p.bump();
    p.set_context(LexContext::Operand);
    if !p.at(K::R_BRACE) {
        expr(p);
    }
    p.expect(K::R_BRACE);
    m.complete(p, kind);
}

/// The tree in brackets: nodes by kind, `NEWLINE` as `;`, and every other
/// token by its text.
fn brackets(node: &SyntaxNode) -> String {
    let mut out = format!("({}", node.kind().name());
    for child in node.children_with_tokens() {
        out.push(' ');
        match child {
            SyntaxElement::Node(n) => out.push_str(&brackets(&n)),
            SyntaxElement::Token(t) if t.kind() == K::NEWLINE => out.push(';'),
            SyntaxElement::Token(t) if t.kind() == K::EOF => out.push('.'),
            SyntaxElement::Token(t) => out.push_str(t.text()),
        }
    }
    out.push(')');
    out
}

#[track_caller]
fn parses(src: &str, expected: &str) {
    let parse = program(src);
    assert_eq!(parse.syntax().print(), src);
    assert!(parse.diagnostics.is_empty(), "{:?}", parse.diagnostics);
    assert_eq!(brackets(&parse.syntax()), expected);
}

#[test]
fn sums_and_statements() {
    parses(
        "let a = b + 1 // c\n\nd +\n e\n",
        "(PROGRAM (LET_DECL let a = (ADDITIVE (PRIMARY b) + (PRIMARY 1))) ; \
         (ADDITIVE (PRIMARY d) + (PRIMARY e)) ; .)",
    );
}

#[test]
fn the_same_bracket_in_a_type_a_comparison_and_markup() {
    parses(
        "let a: Map<b, List<c>>= d < e >= <f/>\n<g></g> < h",
        "(PROGRAM (LET_DECL let a : (NAMED_TYPE Map (TYPE_ARGS < (NAMED_TYPE b) , \
         (NAMED_TYPE List (TYPE_ARGS < (NAMED_TYPE c) >)) >)) = \
         (COMPARE (COMPARE (PRIMARY d) < (PRIMARY e)) >= (ELEMENT < (TAG_NAME f) />))) ; \
         (COMPARE (ELEMENT < (TAG_NAME g) > </ (TAG_NAME g) >) < (PRIMARY h)) .)",
    );
}

#[test]
fn a_path_after_its_verb() {
    parses(
        "get \"/a/{b}\"\n\"/a/{b}\"",
        "(PROGRAM (ROUTE_DECL get \"/a/{b}\") ; \
         (TEMPLATE \" /a/ (TEMPLATE_HOLE { (PRIMARY b) }) \") .)",
    );
}

#[test]
fn strings_and_markup_in_each_other() {
    parses(
        "<p a=\"b{\"c{\nd + e}\"}\">f{<g.H/>}<!--i--></p> + sql\"{j}\"",
        "(PROGRAM (ADDITIVE (ELEMENT < (TAG_NAME p) (ATTRIBUTE a = \
         (TEMPLATE \" b (TEMPLATE_HOLE { (TEMPLATE \" c (TEMPLATE_HOLE { \
         (ADDITIVE (PRIMARY d) + (PRIMARY e)) }) \") }) \")) > f \
         (HOLE { (ELEMENT < (TAG_NAME g . H) />) }) <!--i--> </ (TAG_NAME p) >) + \
         (TEMPLATE sql\" (TEMPLATE_HOLE { (PRIMARY j) }) \")) .)",
    );
    parses(
        "<><br><script>a < {b}</script></>",
        "(PROGRAM (FRAGMENT <> (ELEMENT < (TAG_NAME br) >) \
         (ELEMENT < (TAG_NAME script) > a < {b} </ (TAG_NAME script) >) </>) .)",
    );
}

#[test]
fn a_documentation_comment_before_an_item_is_a_token() {
    rules(&["R-2.3-2"]);
    parses(
        "/// a\n/// b\nlet c = /// d\n e /// f\n",
        "(PROGRAM (LET_DECL /// a /// b let c = (PRIMARY e)) ; .)",
    );
}

#[test]
fn a_lexical_error_is_reported_once_and_drops_nothing() {
    let src = "let a = \"\\q{b}\" + camelCase + 1x // \u{1}\r z\nc\r";
    let parse = program(src);
    assert_eq!(parse.syntax().print(), src);
    let found: Vec<(&str, &str)> = parse
        .diagnostics
        .iter()
        .map(|d| (d.code().id(), &src[d.span().range.to_usize()]))
        .filter(|(code, _)| code.starts_with("LEX"))
        .collect();
    assert_eq!(
        found,
        [
            ("LEX0021", "\\q"),
            ("LEX0004", "camelCase"),
            ("LEX0010", "1x"),
            ("LEX0002", "\u{1}"),
            ("LEX0001", "\r z"),
            ("LEX0001", "\r"),
        ]
    );
}

#[test]
fn a_string_that_the_file_ends_in_is_reported_at_the_end() {
    let src = "a\n\"b{c}d\n";
    let parse = program(src);
    assert_eq!(parse.syntax().print(), src);
    // One mistake, one diagnostic: the lexer's.
    let [unclosed] = &parse.diagnostics[..] else {
        panic!("{:?}", parse.diagnostics);
    };
    assert_eq!(unclosed.code(), codes::LEX0020);
    assert_eq!(unclosed.span().range.start() as usize, src.len());
    assert!(unclosed.message().contains("line 2"));
    // One as well when the string has no hole, and when the file ends in the
    // hole, which is the grammar's to report.
    for (src, code) in [("a\n\"b", codes::LEX0020), ("a\n\"b{c", codes::SRC0002)] {
        let parse = program(src);
        assert_eq!(parse.syntax().print(), src);
        let found: Vec<_> = parse.diagnostics.iter().map(|d| d.code()).collect();
        assert_eq!(found, [code], "{src:?}: {:?}", parse.diagnostics);
    }
}

/// The lexer's modes and the core's brackets part ways nowhere: where the
/// lexer reads text, the core has the content of an element open.
#[test]
fn the_end_tag_of_a_void_element_leaves_the_element_open_on_both_sides() {
    rules(&["R-2.10-P8"]);
    for (src, open_after) in [
        ("<p>a</br>it's</p> + b", Some(Bracket::Content)),
        ("<p>a</p>\n + b", None),
        ("<></br>it's</>\n + b", Some(Bracket::Content)),
        ("<p>a</br/>\n + b", None),
    ] {
        let mut p = parser(src);
        let root = p.start();
        p.set_context(LexContext::Operand);
        while !p.eat(K::END_TAG_START) {
            p.bump();
        }
        while !matches!(p.current(), K::TAG_END | K::TAG_SELF_CLOSE) {
            p.bump();
        }
        p.bump();
        assert_eq!(p.innermost_bracket(), open_after, "{src}");
        let next = p.current();
        assert_eq!(next == K::TEXT, open_after.is_some(), "{src}");
        while !p.at_eof() {
            p.bump();
            p.set_context(LexContext::Code);
        }
        assert_eq!(p.innermost_bracket(), None, "{src}");
        p.bump();
        root.complete(&mut p, K::PROGRAM);
        assert_eq!(p.finish().syntax().print(), src);
    }
}

#[test]
fn the_memory_of_the_lexer_can_be_added_to_that_of_a_parse() {
    let mut p = parser("\"a{b}\"");
    assert_eq!(p.source().heap_bytes(), 0);
    while !p.at_eof() {
        p.bump();
    }
    // A frame for the string and one for its hole.
    assert!(p.source().heap_bytes() >= 32);
}

#[test]
fn every_text_is_kept_whole() {
    for src in TEXTS {
        // Token by token, the context changed after each.
        for contexts in [
            [LexContext::Operand, LexContext::Code],
            [LexContext::Type, LexContext::Path],
        ] {
            let mut p = parser(src);
            let root = p.start();
            let mut i = 0;
            while !p.at_eof() {
                p.current_in(contexts[(i + 1) % 2]);
                p.set_context(contexts[i % 2]);
                p.bump();
                i += 1;
            }
            p.bump();
            root.complete(&mut p, K::PROGRAM);
            assert_eq!(p.finish().syntax().print(), src);
        }
    }
}
