//! A strict grammar of §3 over the parser core and the real lexer, so that a
//! test of the formatter is a text and its layout, and what is printed is
//! parsed again: where the lexer's line ends make a `NEWLINE` (§2.9) is the
//! core's word, and a wrong one is a panic here.
//!
//! It builds the trees that `kinds/syntax.desc` describes and reports
//! nothing: a text that does not fit is a mistake in a test, or a break that
//! changed what the text means. `main.rs` compares its trees with those of
//! the crate's own grammar wherever that one reads a text without an error.

use std::panic::{AssertUnwindSafe, catch_unwind, resume_unwind};

use ryo_base::{FileId, SourceDb};
use ryo_syntax::SyntaxKind as K;
use ryo_syntax::kinds::{TokenSet, WordClass};
use ryo_syntax::lex::{Lexer, is_raw_text_element, is_void_element};
use ryo_syntax::parse::{Parser, recover};
use ryo_syntax::token::{LexContext, TokenFlags};
use ryo_syntax::tree::SyntaxNode;

type P<'a> = Parser<Lexer<'a>>;

pub fn file(text: &str) -> FileId {
    SourceDb::new().add("a.ryo", text).expect("a source file")
}

/// The tree of a program; panics, naming the place, if it is none.
#[track_caller]
pub fn parse(text: &str) -> SyntaxNode {
    try_parse(text).unwrap_or_else(|message| panic!("{message}"))
}

/// The tree of a program, or what is wrong and where.
pub fn try_parse(text: &str) -> Result<SyntaxNode, String> {
    // What fails unwinds past the grammar without the noise of a panic.
    catch_unwind(AssertUnwindSafe(|| program(text))).map_err(|payload| {
        match payload.downcast::<Failure>() {
            Ok(failure) => failure.0,
            Err(payload) => resume_unwind(payload),
        }
    })
}

/// Why a text is no program.
struct Failure(String);

fn program(text: &str) -> SyntaxNode {
    let mut p = Parser::new(Lexer::new(text), file(text), recover::CONFIG);
    let root = p.start();
    seps(&mut p);
    while !p.at_eof() {
        item(&mut p);
        end_of_entry(&mut p, K::EOF);
    }
    p.bump();
    root.complete(&mut p, K::PROGRAM);
    let parse = p.finish();
    if let Some(d) = parse.diagnostics.first() {
        resume_unwind(Box::new(Failure(format!("{} in\n{text}", d.message()))));
    }
    let root = parse.syntax();
    assert_eq!(root.full_text(), text, "the tree holds the text");
    root
}

fn fail(p: &mut P<'_>, what: &str) -> ! {
    let at = p.current_range().start() as usize;
    let found = p.current();
    let text = p.text();
    resume_unwind(Box::new(Failure(format!(
        "{what} expected, {found:?} found at {at}:\n{}<<HERE>>{}",
        &text[..at],
        &text[at..]
    ))))
}

fn expect(p: &mut P<'_>, kind: K) {
    if !p.eat(kind) {
        fail(p, &format!("{kind:?}"));
    }
}

fn word(p: &mut P<'_>, kind: K) {
    if !p.at_word(kind) {
        fail(p, &format!("{kind:?}"));
    }
    p.bump_remap(kind);
}

fn eat_word(p: &mut P<'_>, kind: K) -> bool {
    let at = p.at_word(kind);
    if at {
        p.bump_remap(kind);
    }
    at
}

fn is_label(kind: K) -> bool {
    kind == K::LOWER || kind.word_class() == Some(WordClass::Reserved)
}

fn label(p: &mut P<'_>) {
    if !is_label(p.current()) {
        fail(p, "a label");
    }
    p.bump();
}

/// Whether what follows, after `n` tokens, is of `kind`.
fn ahead(p: &mut P<'_>, n: usize, kind: K) -> bool {
    p.probe(|p| {
        for _ in 0..n {
            p.bump();
        }
        p.at(kind)
    })
}

/// Whether a token of `kind` follows the bracket that opens here.
fn after_bracket(p: &mut P<'_>, kinds: &[K]) -> bool {
    p.probe(|p| {
        let mut depth = 0;
        loop {
            match p.current() {
                K::L_PAREN | K::L_BRACK | K::L_BRACE | K::DOT_L_BRACE => depth += 1,
                K::R_PAREN | K::R_BRACK | K::R_BRACE => depth -= 1,
                K::EOF => return false,
                _ => {}
            }
            p.bump();
            if depth == 0 {
                return kinds.contains(&p.current());
            }
        }
    })
}

fn in_context<T>(p: &mut P<'_>, ctx: LexContext, f: impl FnOnce(&mut P<'_>) -> T) -> T {
    let old = p.set_context(ctx);
    let out = f(p);
    p.set_context(old);
    out
}

fn seps(p: &mut P<'_>) -> bool {
    let mut any = false;
    while p.at(K::NEWLINE) || p.at(K::SEMICOLON) {
        p.bump();
        any = true;
    }
    any
}

fn end_of_entry(p: &mut P<'_>, close: K) {
    if !seps(p) && !p.at(close) {
        fail(p, "a line end or `;`");
    }
}

/// The same of a list that holds an entry at least.
fn some_iseps(p: &mut P<'_>, entry: impl FnMut(&mut P<'_>)) {
    if p.at(K::R_BRACE) {
        fail(p, "an entry");
    }
    iseps(p, entry);
}

/// The same of a list that holds an entry at least.
fn some_commas(p: &mut P<'_>, close: K, last: bool, entry: impl FnMut(&mut P<'_>)) {
    if p.at(close) {
        fail(p, "an entry");
    }
    commas(p, close, last, entry);
}

/// `[ entry { isep entry } [ isep ] ]` and the closing brace.
fn iseps(p: &mut P<'_>, mut entry: impl FnMut(&mut P<'_>)) {
    while !p.at(K::R_BRACE) {
        entry(p);
        if !p.eat(K::COMMA) && !p.eat(K::NEWLINE) && !p.at(K::R_BRACE) {
            fail(p, "an `isep`");
        }
    }
    p.bump();
}

/// `[ entry { "," entry } [ "," ] ]` and the token that closes it.
fn commas(p: &mut P<'_>, close: K, last: bool, mut entry: impl FnMut(&mut P<'_>)) {
    while !p.at(close) {
        entry(p);
        if !p.eat(K::COMMA) {
            break;
        }
        if !last && p.at(close) {
            fail(p, "no `,` at the end");
        }
    }
}

fn item(p: &mut P<'_>) {
    let m = p.start();
    p.bump_docs();
    if !eat_word(p, K::PUB_KW) {
        eat_word(p, K::PRIVATE_KW);
    }
    declaration(p);
    m.complete(p, K::ITEM);
}

fn declaration(p: &mut P<'_>) {
    let m = p.start();
    let kind = if eat_word(p, K::USE_KW) {
        let path = p.start();
        expect(p, K::LOWER);
        while p.eat(K::DOT) {
            expect(p, K::LOWER);
        }
        path.complete(p, K::MODULE_PATH);
        if p.eat(K::DOT_L_BRACE) {
            some_commas(p, K::R_BRACE, true, |p| {
                if !p.eat(K::LOWER) {
                    expect(p, K::UPPER);
                }
            });
            expect(p, K::R_BRACE);
        }
        K::USE_DECL
    } else if p.eat(K::LET_KW) {
        expect(p, K::LOWER);
        if p.eat(K::COLON) {
            ty(p);
        }
        expect(p, K::EQ);
        expr(p, false);
        K::LET_DECL
    } else if p.eat(K::FN_KW) {
        if !p.eat(K::LOWER) {
            expect(p, K::UPPER);
        }
        type_params(p);
        params(p, K::PARAMS);
        if p.eat(K::THIN_ARROW) {
            ty(p);
        }
        block(p);
        K::FN_DECL
    } else if eat_word(p, K::TYPE_KW) {
        expect(p, K::UPPER);
        type_params(p);
        if p.eat(K::EQ) {
            ty(p);
        } else {
            let body = p.start();
            expect(p, K::L_BRACE);
            iseps(p, |p| {
                if p.at(K::REQUIRE_KW) && !ahead(p, 1, K::COLON) && !ahead(p, 1, K::QUESTION) {
                    invariant(p);
                } else if p.at(K::DOT_DOT_DOT) {
                    let m = p.start();
                    p.bump();
                    ty(p);
                    m.complete(p, K::SPREAD);
                } else {
                    field(p);
                }
            });
            body.complete(p, K::RECORD_BODY);
        }
        K::TYPE_DECL
    } else if eat_word(p, K::ENUM_KW) {
        expect(p, K::UPPER);
        type_params(p);
        expect(p, K::L_BRACE);
        some_iseps(p, |p| {
            let m = p.start();
            expect(p, K::LOWER);
            if p.at(K::L_PAREN) {
                if ahead(p, 1, K::R_PAREN) {
                    fail(p, "parameters");
                }
                params(p, K::PARAMS);
            }
            m.complete(p, K::CASE);
        });
        K::ENUM_DECL
    } else if eat_word(p, K::ERROR_KW) {
        expect(p, K::UPPER);
        if p.at(K::L_PAREN) {
            params(p, K::PARAMS);
        }
        expect(p, K::THIN_ARROW);
        expect(p, K::INT);
        K::ERROR_DECL
    } else if eat_word(p, K::TABLE_KW) {
        expect(p, K::UPPER);
        if eat_word(p, K::AS_KW) {
            expect(p, K::STRING);
        }
        expect(p, K::L_BRACE);
        iseps(p, table_member);
        K::TABLE_DECL
    } else if at_verb(p) || p.at_word(K::WS_KW) {
        route(p);
        K::ROUTE_DECL
    } else if p.at_word(K::GROUP_KW) {
        group(p);
        K::GROUP_DECL
    } else if eat_word(p, K::CONTEXT_KW) {
        expect(p, K::LOWER);
        expect(p, K::COLON);
        ty(p);
        block(p);
        K::CONTEXT_DECL
    } else if eat_word(p, K::JOB_KW) {
        expect(p, K::LOWER);
        params(p, K::PARAMS);
        options(p);
        block(p);
        K::JOB_DECL
    } else if eat_word(p, K::ON_KW) {
        qual_upper(p);
        if p.eat(K::L_PAREN) {
            expect(p, K::LOWER);
            expect(p, K::R_PAREN);
            options(p);
            block(p);
        } else {
            options(p);
            expect(p, K::FAT_ARROW);
            qual_lower(p);
        }
        K::ON_DECL
    } else if eat_word(p, K::CLIENT_KW) {
        expect(p, K::LOWER);
        options(p);
        expect(p, K::L_BRACE);
        seps(p);
        while !p.at(K::R_BRACE) {
            client_fn(p);
            end_of_entry(p, K::R_BRACE);
        }
        p.bump();
        K::CLIENT_DECL
    } else {
        word(p, K::TEST_KW);
        expect(p, K::STRING);
        block(p);
        K::TEST_DECL
    };
    m.complete(p, kind);
}

fn type_params(p: &mut P<'_>) {
    in_context(p, LexContext::Type, |p| {
        if p.at(K::LT) {
            let m = p.start();
            p.bump();
            some_commas(p, K::GT, false, |p| expect(p, K::UPPER));
            expect(p, K::GT);
            m.complete(p, K::TYPE_PARAMS);
        }
    });
}

/// `(` parameters `)`; the list is a node when it is not empty.
fn params(p: &mut P<'_>, kind: K) {
    expect(p, K::L_PAREN);
    if !p.at(K::R_PAREN) {
        let list = p.start();
        commas(p, K::R_PAREN, true, |p| {
            let m = p.start();
            expect(p, K::LOWER);
            expect(p, K::COLON);
            ty(p);
            if kind == K::ROUTE_PARAMS && p.eat(K::IN_KW) {
                coalesce(p, false);
            }
            if p.eat(K::EQ) {
                expr(p, false);
            }
            let kind = if kind == K::PARAMS {
                K::PARAM
            } else {
                K::ROUTE_PARAM
            };
            m.complete(p, kind);
        });
        list.complete(p, kind);
    }
    expect(p, K::R_PAREN);
}

fn field(p: &mut P<'_>) {
    let m = p.start();
    label(p);
    p.eat(K::QUESTION);
    expect(p, K::COLON);
    ty(p);
    if p.eat(K::EQ) {
        expr(p, false);
    }
    m.complete(p, K::FIELD);
}

fn invariant(p: &mut P<'_>) {
    let m = p.start();
    expect(p, K::REQUIRE_KW);
    expr(p, false);
    expect(p, K::ELSE_KW);
    expect(p, K::STRING);
    m.complete(p, K::INVARIANT);
}

fn table_member(p: &mut P<'_>) {
    let column = p.probe(|p| {
        p.bump();
        p.at(K::COLON)
    });
    if p.at(K::REQUIRE_KW) && !column {
        return invariant(p);
    }
    let m = p.start();
    let kind = if column {
        label(p);
        p.bump();
        ty(p);
        if p.eat(K::EQ) {
            expr(p, false);
        }
        loop {
            let m = p.start();
            if eat_word(p, K::KEY_KW) || eat_word(p, K::UNIQUE_KW) || eat_word(p, K::CASCADE_KW) {
                m.abandon(p);
            } else if eat_word(p, K::AS_KW) {
                expect(p, K::STRING);
                m.complete(p, K::COLUMN_MOD);
            } else if eat_word(p, K::VIA_KW) {
                if !p.eat(K::UPPER) {
                    expect(p, K::LOWER);
                }
                m.complete(p, K::COLUMN_MOD);
            } else {
                m.abandon(p);
                break;
            }
        }
        K::COLUMN
    } else if eat_word(p, K::POLICY_KW) {
        let action = p.current_range().to_usize();
        if !["read", "write", "create"].contains(&&p.text()[action]) {
            fail(p, "an action");
        }
        expect(p, K::LOWER);
        expect(p, K::EQ);
        expr(p, false);
        K::POLICY_DECL
    } else {
        let kind = if eat_word(p, K::INDEX_KW) {
            K::INDEX_DECL
        } else {
            word(p, K::UNIQUE_KW);
            K::UNIQUE_DECL
        };
        expect(p, K::L_PAREN);
        some_commas(p, K::R_PAREN, false, |p| expect(p, K::LOWER));
        expect(p, K::R_PAREN);
        kind
    };
    m.complete(p, kind);
}

const VERBS: [K; 5] = [K::GET_KW, K::POST_KW, K::PUT_KW, K::PATCH_KW, K::DELETE_KW];

fn at_verb(p: &mut P<'_>) -> bool {
    VERBS.into_iter().any(|v| p.at_word(v))
}

fn path(p: &mut P<'_>) {
    in_context(p, LexContext::Path, |p| expect(p, K::PATH));
}

fn verb(p: &mut P<'_>) {
    let verb = VERBS.into_iter().find(|v| p.at_word(*v));
    word(p, verb.unwrap_or(K::WS_KW));
}

fn options(p: &mut P<'_>) {
    if p.at_word(K::WITH_KW) {
        let m = p.start();
        p.bump_remap(K::WITH_KW);
        record_lit(p);
        m.complete(p, K::OPTIONS);
    }
}

/// The parts of a `route_decl`.
fn route(p: &mut P<'_>) {
    verb(p);
    path(p);
    if p.at(K::L_PAREN) {
        params(p, K::ROUTE_PARAMS);
    }
    options(p);
    if p.eat(K::FAT_ARROW) {
        qual_lower(p);
    } else {
        block(p);
    }
}

/// The parts of a `group_decl`.
fn group(p: &mut P<'_>) {
    word(p, K::GROUP_KW);
    if in_context(p, LexContext::Path, |p| p.at(K::PATH)) {
        path(p);
    }
    options(p);
    expect(p, K::L_BRACE);
    seps(p);
    while !p.at(K::R_BRACE) {
        if p.at(K::REQUIRE_KW) {
            require(p);
        } else {
            let m = p.start();
            if p.at_word(K::GROUP_KW) {
                group(p);
                m.complete(p, K::GROUP_DECL);
            } else {
                route(p);
                m.complete(p, K::ROUTE_DECL);
            }
        }
        end_of_entry(p, K::R_BRACE);
    }
    p.bump();
}

fn client_fn(p: &mut P<'_>) {
    let m = p.start();
    expect(p, K::FN_KW);
    expect(p, K::LOWER);
    params(p, K::PARAMS);
    if p.eat(K::THIN_ARROW) {
        ty(p);
    }
    expect(p, K::EQ);
    if p.at_word(K::WS_KW) {
        fail(p, "a verb of HTTP");
    }
    verb(p);
    path(p);
    options(p);
    m.complete(p, K::CLIENT_FN);
}

fn qual_lower(p: &mut P<'_>) {
    let m = p.start();
    expect(p, K::LOWER);
    while p.eat(K::DOT) {
        expect(p, K::LOWER);
    }
    m.complete(p, K::QUAL_LOWER);
}

/// `{ LOWER "." } UPPER`, a node if it has a `.`.
fn qualified(p: &mut P<'_>, kind: K) {
    let m = p.start();
    let mut dots = false;
    while p.eat(K::LOWER) {
        expect(p, K::DOT);
        dots = true;
    }
    expect(p, K::UPPER);
    if dots {
        m.complete(p, kind);
    } else {
        m.abandon(p);
    }
}

fn qual_upper(p: &mut P<'_>) {
    qualified(p, K::QUAL_UPPER);
}

const BUILTIN: [&str; 17] = [
    "bool", "int", "decimal", "float", "str", "bytes", "time", "date", "duration", "id", "json",
    "html", "secret", "map", "stream", "query", "void",
];

fn type_name(p: &mut P<'_>) {
    if p.at(K::LOWER) && BUILTIN.contains(&p.current_text()) && !ahead(p, 1, K::DOT) {
        p.bump();
    } else {
        qual_upper(p);
    }
}

fn number(p: &mut P<'_>) -> bool {
    const NUMBERS: TokenSet = TokenSet::new(&[K::INT, K::DECIMAL, K::FLOAT, K::DURATION, K::SIZE]);
    let at = p.at_set(NUMBERS);
    if at {
        p.bump();
    }
    at
}

/// A number after an optional `-`, which makes it a node of `kind`.
fn signed(p: &mut P<'_>, kind: K) {
    let m = p.start();
    let minus = p.eat(K::MINUS);
    if !number(p) {
        fail(p, "a number");
    }
    if minus {
        m.complete(p, kind);
    } else {
        m.abandon(p);
    }
}

fn ty(p: &mut P<'_>) {
    in_context(p, LexContext::Type, |p| {
        let m = p.start();
        type_atom(p);
        if p.eat(K::QUESTION) {
            m.complete(p, K::TYPE);
        } else {
            m.abandon(p);
        }
    });
}

fn refinement(p: &mut P<'_>) {
    let m = p.start();
    expect(p, K::L_PAREN);
    some_commas(p, K::R_PAREN, false, |p| {
        let m = p.start();
        if p.at(K::LOWER) {
            p.bump();
            expect(p, K::COLON);
            in_context(p, LexContext::Code, |p| expr(p, false));
            m.complete(p, K::REFINE_ARG);
        } else if p.eat(K::REGEX) {
            m.abandon(p);
        } else {
            let is_op = |p: &mut P<'_>| p.at(K::DOT_DOT) || p.at(K::DOT_DOT_LT);
            let low = !is_op(p);
            if low {
                signed(p, K::BOUND);
            }
            if !is_op(p) {
                fail(p, "a range");
            }
            p.bump();
            if !low || !p.at(K::COMMA) && !p.at(K::R_PAREN) {
                signed(p, K::BOUND);
            }
            m.complete(p, K::RANGE_SPEC);
        }
    });
    expect(p, K::R_PAREN);
    m.complete(p, K::REFINEMENT);
}

fn type_atom(p: &mut P<'_>) {
    let m = p.start();
    match p.current() {
        K::L_PAREN if after_bracket(p, &[K::THIN_ARROW]) => {
            p.bump();
            commas(p, K::R_PAREN, false, ty);
            expect(p, K::R_PAREN);
            expect(p, K::THIN_ARROW);
            ty(p);
            m.complete(p, K::FN_TYPE);
        }
        K::L_PAREN => {
            p.bump();
            ty(p);
            expect(p, K::R_PAREN);
            m.complete(p, K::TYPE_ATOM);
        }
        K::L_BRACK => {
            p.bump();
            ty(p);
            expect(p, K::R_BRACK);
            if p.at(K::L_PAREN) {
                refinement(p);
            }
            m.complete(p, K::LIST_TYPE);
        }
        K::L_BRACE => {
            p.bump();
            in_context(p, LexContext::Code, |p| iseps(p, field));
            m.complete(p, K::RECORD_TYPE);
        }
        _ => {
            type_name(p);
            let mut more = false;
            if p.at(K::LT) {
                let m = p.start();
                p.bump();
                some_commas(p, K::GT, false, ty);
                expect(p, K::GT);
                m.complete(p, K::TYPE_ARGS);
                more = true;
            }
            if p.at(K::L_PAREN) {
                refinement(p);
                more = true;
            }
            if p.at(K::DOT_L_BRACE) {
                type_proj(p);
                more = true;
            }
            if more {
                m.complete(p, K::NAMED_TYPE);
            } else {
                m.abandon(p);
            }
        }
    }
}

fn type_proj(p: &mut P<'_>) {
    let m = p.start();
    expect(p, K::DOT_L_BRACE);
    some_iseps(p, |p| {
        let m = p.start();
        if p.eat(K::DOT_DOT_DOT) {
            ty(p);
        } else {
            label(p);
            let question = p.eat(K::QUESTION);
            if p.at(K::DOT_L_BRACE) {
                type_proj(p);
            } else if !question {
                return m.abandon(p);
            }
        }
        m.complete(p, K::TPROJ);
    });
    m.complete(p, K::TYPE_PROJ);
}

fn block(p: &mut P<'_>) {
    let m = p.start();
    expect(p, K::L_BRACE);
    statements(p);
    m.complete(p, K::BLOCK);
}

fn statements(p: &mut P<'_>) {
    seps(p);
    while !p.at(K::R_BRACE) {
        statement(p);
        end_of_entry(p, K::R_BRACE);
    }
    p.bump();
}

fn is_assignment(p: &mut P<'_>) -> bool {
    p.at(K::LOWER)
        && p.probe(|p| {
            p.bump();
            loop {
                match p.current() {
                    K::DOT => {
                        p.bump();
                        p.bump();
                    }
                    K::L_BRACK => {
                        let mut depth = 0;
                        loop {
                            match p.current() {
                                K::L_PAREN | K::L_BRACK | K::L_BRACE | K::DOT_L_BRACE => depth += 1,
                                K::R_PAREN | K::R_BRACK | K::R_BRACE => depth -= 1,
                                K::EOF => return false,
                                _ => {}
                            }
                            p.bump();
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                    kind => {
                        return matches!(
                            kind,
                            K::EQ
                                | K::PLUS_EQ
                                | K::MINUS_EQ
                                | K::STAR_EQ
                                | K::SLASH_EQ
                                | K::PERCENT_EQ
                        );
                    }
                }
            }
        })
}

fn binding(p: &mut P<'_>) {
    let m = p.start();
    if p.eat(K::LOWER) {
        return m.abandon(p);
    }
    if p.eat(K::L_BRACE) {
        some_commas(p, K::R_BRACE, true, |p| {
            let m = p.start();
            label(p);
            if p.eat(K::COLON) {
                expect(p, K::LOWER);
            }
            m.complete(p, K::BIND_FIELD);
        });
        expect(p, K::R_BRACE);
    } else {
        expect(p, K::L_BRACK);
        let (mut names, mut rest) = (0, false);
        some_commas(p, K::R_BRACK, false, |p| {
            if rest {
                fail(p, "`]` after the rest");
            }
            rest = names > 0 && p.eat(K::DOT_DOT_DOT);
            names += 1;
            expect(p, K::LOWER);
        });
        expect(p, K::R_BRACK);
    }
    m.complete(p, K::BINDING);
}

fn require(p: &mut P<'_>) {
    let m = p.start();
    expect(p, K::REQUIRE_KW);
    expr(p, false);
    if p.eat(K::ELSE_KW) {
        expr(p, false);
    }
    m.complete(p, K::REQUIRE_STMT);
}

fn head_expr(p: &mut P<'_>) {
    let m = p.start();
    expr(p, true);
    m.complete(p, K::HEAD_EXPR);
}

fn for_stmt(p: &mut P<'_>) {
    let m = p.start();
    expect(p, K::FOR_KW);
    expect(p, K::LOWER);
    if p.eat(K::COMMA) {
        expect(p, K::LOWER);
    }
    expect(p, K::IN_KW);
    head_expr(p);
    block(p);
    m.complete(p, K::FOR_STMT);
}

fn statement(p: &mut P<'_>) {
    let m = p.start();
    let kind = match p.current() {
        K::LET_KW => {
            p.bump();
            binding(p);
            if p.eat(K::COLON) {
                ty(p);
            }
            expect(p, K::EQ);
            expr(p, false);
            K::LET_STMT
        }
        K::VAR_KW => {
            p.bump();
            expect(p, K::LOWER);
            if p.eat(K::COLON) {
                ty(p);
            }
            expect(p, K::EQ);
            expr(p, false);
            K::VAR_STMT
        }
        K::FOR_KW => {
            m.abandon(p);
            return for_stmt(p);
        }
        K::WHILE_KW => {
            p.bump();
            head_expr(p);
            block(p);
            K::WHILE_STMT
        }
        K::RETURN_KW => {
            p.bump();
            if !matches!(p.current(), K::NEWLINE | K::SEMICOLON | K::R_BRACE) {
                expr(p, false);
            }
            K::RETURN_STMT
        }
        K::BREAK_KW | K::CONTINUE_KW => {
            p.bump();
            return m.abandon(p);
        }
        K::REQUIRE_KW => {
            m.abandon(p);
            return require(p);
        }
        K::DEFER_KW => {
            p.bump();
            expr(p, false);
            K::DEFER_STMT
        }
        K::PARALLEL_KW => {
            p.bump();
            block(p);
            K::PARALLEL_STMT
        }
        _ if is_assignment(p) => {
            let place = p.start();
            p.bump();
            let mut path = false;
            loop {
                if p.eat(K::DOT) {
                    label(p);
                } else if p.eat(K::L_BRACK) {
                    expr(p, false);
                    expect(p, K::R_BRACK);
                } else {
                    break;
                }
                path = true;
            }
            if path {
                place.complete(p, K::PLACE);
            } else {
                place.abandon(p);
            }
            p.bump();
            expr(p, false);
            K::ASSIGN_STMT
        }
        _ => {
            m.abandon(p);
            return expr(p, false);
        }
    };
    m.complete(p, kind);
}

/// An `expr`; in a `head` no `{` begins or continues an operand (§3.9(3)).
fn expr(p: &mut P<'_>, head: bool) {
    let simple = matches!(p.current(), K::LOWER | K::UNDERSCORE) && ahead(p, 1, K::FAT_ARROW);
    if simple || (p.at(K::L_PAREN) && after_bracket(p, &[K::FAT_ARROW])) {
        let m = p.start();
        if simple {
            p.bump();
        } else {
            let m = p.start();
            p.bump();
            commas(p, K::R_PAREN, true, |p| {
                let m = p.start();
                expect(p, K::LOWER);
                if p.eat(K::COLON) {
                    ty(p);
                    m.complete(p, K::LAMBDA_PARAM);
                } else {
                    m.abandon(p);
                }
            });
            expect(p, K::R_PAREN);
            m.complete(p, K::LAMBDA_HEAD);
        }
        expect(p, K::FAT_ARROW);
        expr(p, head);
        m.complete(p, K::LAMBDA);
        return;
    }
    let m = p.start();
    coalesce(p, head);
    if !p.eat(K::CATCH_KW) {
        return m.abandon(p);
    }
    let handler = p.start();
    if p.at(K::L_BRACE) && !head {
        p.bump_arms_brace();
        some_iseps(p, arm);
    } else {
        if !p.eat(K::LOWER) {
            expect(p, K::UNDERSCORE);
        }
        expect(p, K::FAT_ARROW);
        expr(p, head);
    }
    handler.complete(p, K::HANDLER);
    m.complete(p, K::CATCH_EXPR);
}

fn arm(p: &mut P<'_>) {
    let m = p.start();
    pattern(p, false);
    if p.eat(K::IF_KW) {
        coalesce(p, false);
    }
    expect(p, K::FAT_ARROW);
    expr(p, false);
    m.complete(p, K::ARM);
}

fn coalesce(p: &mut P<'_>, head: bool) {
    let m = p.start();
    binary(p, 0, head);
    if p.eat(K::QUESTION_QUESTION) {
        coalesce(p, head);
        m.complete(p, K::COALESCE);
    } else {
        m.abandon(p);
    }
}

/// The levels from `||` down to `*`, and `is` with its pattern.
fn binary(p: &mut P<'_>, level: usize, head: bool) {
    const LEVELS: [(K, &[K], bool); 6] = [
        (K::OR_EXPR, &[K::PIPE_PIPE], true),
        (K::AND_EXPR, &[K::AMP_AMP], true),
        (
            K::COMPARE,
            &[
                K::EQ_EQ,
                K::BANG_EQ,
                K::LT,
                K::LT_EQ,
                K::GT,
                K::GT_EQ,
                K::IN_KW,
                K::IS_KW,
            ],
            false,
        ),
        (K::RANGE, &[K::DOT_DOT, K::DOT_DOT_LT], false),
        (K::ADDITIVE, &[K::PLUS, K::MINUS], true),
        (K::TERM, &[K::STAR, K::SLASH, K::PERCENT], true),
    ];
    let Some((kind, ops, repeats)) = LEVELS.get(level) else {
        return unary(p, head);
    };
    let mut m = p.start();
    binary(p, level + 1, head);
    loop {
        let op = p.current();
        if !ops.contains(&op) {
            return m.abandon(p);
        }
        p.bump();
        if op == K::IS_KW {
            pattern(p, head);
        } else {
            binary(p, level + 1, head);
        }
        let done = m.complete(p, *kind);
        if !repeats {
            return;
        }
        m = done.precede(p);
    }
}

fn unary(p: &mut P<'_>, head: bool) {
    if matches!(p.current(), K::MINUS | K::BANG | K::THROW_KW) {
        let m = p.start();
        p.bump();
        unary(p, head);
        m.complete(p, K::UNARY);
    } else {
        postfix(p, head);
    }
}

fn postfix(p: &mut P<'_>, head: bool) {
    let mut m = p.start();
    let mut trails = matches!(p.current(), K::LOWER | K::DOT | K::L_PAREN);
    primary(p, head);
    while suffix(p, &mut trails, head) {
        m = m.complete(p, K::POSTFIX).precede(p);
    }
    m.abandon(p);
}

/// A suffix, if there is one. `trails` says whether a block can trail what is
/// before it, which a `LOWER` or a `)` ends then, and is kept (§3.9(1)(d)).
fn suffix(p: &mut P<'_>, trails: &mut bool, head: bool) -> bool {
    let trailed = std::mem::take(trails);
    match p.current() {
        K::DOT | K::QUESTION_DOT => {
            p.bump();
            *trails = p.at(K::LOWER);
            if !p.eat(K::UPPER) {
                label(p);
            }
        }
        K::L_PAREN => {
            let m = p.start();
            p.bump();
            commas(p, K::R_PAREN, true, |p| {
                let m = p.start();
                if is_label(p.current()) && ahead(p, 1, K::COLON) {
                    p.bump();
                    p.bump();
                    expr(p, false);
                    m.complete(p, K::ARG);
                } else {
                    expr(p, false);
                    m.abandon(p);
                }
            });
            expect(p, K::R_PAREN);
            m.complete(p, K::CALL_ARGS);
            *trails = true;
        }
        K::L_BRACK => {
            p.bump();
            expr(p, false);
            expect(p, K::R_BRACK);
        }
        K::L_BRACE if trailed && !head => {
            let m = p.start();
            p.bump();
            let params = p.probe(|p| {
                while matches!(p.current(), K::LOWER | K::UNDERSCORE) {
                    p.bump();
                    if p.at(K::FAT_ARROW) {
                        return true;
                    }
                    if !p.eat(K::COMMA) {
                        break;
                    }
                }
                false
            });
            if params {
                let m = p.start();
                loop {
                    p.bump();
                    if !p.eat(K::COMMA) {
                        break;
                    }
                }
                m.complete(p, K::BLOCK_PARAMS);
                expect(p, K::FAT_ARROW);
            }
            statements(p);
            m.complete(p, K::TRAILING_BLOCK);
        }
        K::DOT_L_BRACE => projection(p),
        _ => return false,
    }
    true
}

fn projection(p: &mut P<'_>) {
    let m = p.start();
    expect(p, K::DOT_L_BRACE);
    some_iseps(p, |p| {
        let m = p.start();
        if p.eat(K::DOT_DOT_DOT) {
            type_name(p);
        } else {
            let mut trails = p.at(K::LOWER);
            label(p);
            if p.eat(K::COLON) {
                expr(p, false);
            } else {
                let mut any = false;
                while suffix(p, &mut trails, false) {
                    any = true;
                }
                if !any {
                    return m.abandon(p);
                }
            }
        }
        m.complete(p, K::PROJ_ENTRY);
    });
    m.complete(p, K::PROJECTION);
}

/// Whether the `{` where an operand is expected begins a record (§3.9(1)(f)).
fn is_record(p: &mut P<'_>) -> bool {
    p.probe(|p| {
        p.bump();
        match p.current() {
            K::R_BRACE | K::DOT_DOT_DOT => true,
            K::LOWER => {
                p.bump();
                matches!(p.current(), K::COLON | K::COMMA | K::R_BRACE)
            }
            kind if is_label(kind) => {
                p.bump();
                p.at(K::COLON)
            }
            _ => false,
        }
    })
}

fn record_lit(p: &mut P<'_>) {
    let m = p.start();
    expect(p, K::L_BRACE);
    iseps(p, |p| {
        let m = p.start();
        if p.eat(K::DOT_DOT_DOT) {
            expr(p, false);
        } else {
            let short = p.at(K::LOWER);
            label(p);
            if !p.eat(K::COLON) {
                if !short {
                    fail(p, "a `:`");
                }
                return m.abandon(p);
            }
            expr(p, false);
        }
        m.complete(p, K::REC_ENTRY);
    });
    m.complete(p, K::RECORD_LIT);
}

fn primary(p: &mut P<'_>, head: bool) {
    let found = p.current_in(LexContext::Operand);
    match found {
        K::TAG_START | K::FRAGMENT_START => {
            in_context(p, LexContext::Operand, |p| p.current());
            markup(p);
        }
        K::LOWER
        | K::UPPER
        | K::IT_KW
        | K::STRING
        | K::RAW_STRING
        | K::SQL
        | K::SH
        | K::REGEX
        | K::CRON
        | K::TRUE_KW
        | K::FALSE_KW
        | K::NULL_KW => p.bump(),
        K::STRING_START | K::SQL_START | K::SH_START => template(p),
        K::DOT => {
            let m = p.start();
            p.bump();
            expect(p, K::LOWER);
            m.complete(p, K::PRIMARY);
        }
        K::L_PAREN => {
            let m = p.start();
            p.bump();
            expr(p, false);
            expect(p, K::R_PAREN);
            m.complete(p, K::PRIMARY);
        }
        K::L_BRACK => list_or_map(p),
        K::L_BRACE if !head => {
            if is_record(p) {
                record_lit(p);
            } else {
                block(p);
            }
        }
        K::IF_KW => {
            let m = p.start();
            p.bump();
            head_expr(p);
            block(p);
            // Any other `else` is that of a `require` around it.
            while p.at(K::ELSE_KW) && (ahead(p, 1, K::L_BRACE) || ahead(p, 1, K::IF_KW)) {
                p.bump();
                if p.eat(K::IF_KW) {
                    head_expr(p);
                    block(p);
                } else {
                    block(p);
                    break;
                }
            }
            m.complete(p, K::IF_EXPR);
        }
        K::MATCH_KW => {
            let m = p.start();
            p.bump();
            head_expr(p);
            if !p.at(K::L_BRACE) {
                fail(p, "the arms");
            }
            p.bump_arms_brace();
            some_iseps(p, arm);
            m.complete(p, K::MATCH_EXPR);
        }
        _ if number(p) => {}
        _ => fail(p, "an expression"),
    }
}

fn list_or_map(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    if p.eat(K::COLON) {
        expect(p, K::R_BRACK);
        m.complete(p, K::MAP_LIT);
        return;
    }
    // The first entry says what it is.
    let mut kind = None;
    commas(p, K::R_BRACK, true, |p| {
        let m = p.start();
        expr(p, false);
        let found = if p.eat(K::COLON) {
            expr(p, false);
            m.complete(p, K::MAP_ENTRY);
            K::MAP_LIT
        } else {
            m.abandon(p);
            K::LIST_LIT
        };
        if *kind.get_or_insert(found) != found {
            fail(p, "entries of one kind");
        }
    });
    expect(p, K::R_BRACK);
    m.complete(p, kind.unwrap_or(K::LIST_LIT));
}

fn template(p: &mut P<'_>) {
    let m = p.start();
    p.bump();
    loop {
        match p.current() {
            K::STRING_PART => p.bump(),
            K::L_BRACE => {
                let m = p.start();
                p.bump();
                expr(p, false);
                expect(p, K::R_BRACE);
                m.complete(p, K::TEMPLATE_HOLE);
            }
            _ => break,
        }
    }
    expect(p, K::STRING_END);
    m.complete(p, K::TEMPLATE);
}

fn hole(p: &mut P<'_>) {
    if !p.current_flags().contains(TokenFlags::OPENS_HOLE) {
        fail(p, "a hole");
    }
    let m = p.start();
    p.bump();
    if p.at(K::FOR_KW) {
        for_stmt(p);
    } else {
        expr(p, false);
    }
    expect(p, K::R_BRACE);
    m.complete(p, K::HOLE);
}

/// The name in a tag, as text.
fn tag_name(p: &mut P<'_>) -> String {
    let from = p.current_range().start() as usize;
    if !p.eat(K::HTML_NAME) {
        qualified(p, K::TAG_NAME);
    }
    let to = p.current_gap().start() as usize;
    p.text()[from..to].to_owned()
}

fn markup(p: &mut P<'_>) {
    let m = p.start();
    let old = p.set_context(LexContext::Operand);
    if p.eat(K::FRAGMENT_START) {
        p.set_context(old);
        children(p);
        expect(p, K::FRAGMENT_END);
        m.complete(p, K::FRAGMENT);
        return;
    }
    expect(p, K::TAG_START);
    p.set_context(old);
    let html = p.at(K::HTML_NAME);
    let name = tag_name(p);
    while p.at(K::ATTR_NAME) {
        let m = p.start();
        p.bump();
        if !p.eat(K::EQ) {
            m.abandon(p);
            continue;
        }
        match p.current() {
            K::STRING | K::RAW_STRING => p.bump(),
            K::STRING_START => template(p),
            _ => hole(p),
        }
        m.complete(p, K::ATTRIBUTE);
    }
    if !p.eat(K::TAG_SELF_CLOSE) {
        expect(p, K::TAG_END);
        if !(html && is_void_element(&name)) {
            if html && is_raw_text_element(&name) {
                p.eat(K::RAW_TEXT);
            } else {
                children(p);
            }
            expect(p, K::END_TAG_START);
            if tag_name(p) != name {
                fail(p, "the same name before");
            }
            expect(p, K::TAG_END);
        }
    }
    m.complete(p, K::ELEMENT);
}

fn children(p: &mut P<'_>) {
    loop {
        match p.current() {
            K::TEXT | K::COMMENT => p.bump(),
            K::L_BRACE => hole(p),
            K::TAG_START | K::FRAGMENT_START => markup(p),
            _ => return,
        }
    }
}

/// A `pattern`; in a `head` none begins with `{` (§3.9(3)).
fn pattern(p: &mut P<'_>, head: bool) {
    let m = p.start();
    alt(p, head);
    while p.eat(K::PIPE) {
        alt(p, head);
    }
    m.complete(p, K::PATTERN);
}

fn field_pat(p: &mut P<'_>) {
    let m = p.start();
    label(p);
    if p.eat(K::COLON) {
        pattern(p, false);
        m.complete(p, K::FIELD_PAT);
    } else {
        m.abandon(p);
    }
}

fn pat_fields(p: &mut P<'_>) {
    if p.at(K::L_PAREN) {
        let m = p.start();
        p.bump();
        commas(p, K::R_PAREN, true, field_pat);
        expect(p, K::R_PAREN);
        m.complete(p, K::PAT_FIELDS);
    }
}

fn alt(p: &mut P<'_>, head: bool) {
    let m = p.start();
    match p.current() {
        K::DOT => {
            p.bump();
            expect(p, K::LOWER);
            pat_fields(p);
        }
        K::L_BRACE if !head => {
            p.bump();
            some_commas(p, K::R_BRACE, true, field_pat);
            expect(p, K::R_BRACE);
        }
        K::L_BRACK => {
            p.bump();
            if !p.at(K::R_BRACK) {
                let m = p.start();
                let mut rest = false;
                commas(p, K::R_BRACK, false, |p| {
                    if rest {
                        fail(p, "`]` after the rest");
                    }
                    rest = p.at(K::DOT_DOT_DOT);
                    if rest {
                        let m = p.start();
                        p.bump();
                        p.eat(K::LOWER);
                        m.complete(p, K::REST);
                    } else {
                        pattern(p, false);
                    }
                });
                m.complete(p, K::LIST_PATS);
            }
            expect(p, K::R_BRACK);
        }
        K::LOWER if !ahead(p, 1, K::DOT) => {
            p.bump();
            return m.abandon(p);
        }
        K::LOWER | K::UPPER => {
            qual_upper(p);
            pat_fields(p);
        }
        K::UNDERSCORE | K::STRING | K::RAW_STRING | K::TRUE_KW | K::FALSE_KW | K::NULL_KW => {
            p.bump();
            return m.abandon(p);
        }
        _ => {
            m.abandon(p);
            let range = p.probe(|p| {
                p.eat(K::MINUS);
                number(p) && (p.at(K::DOT_DOT) || p.at(K::DOT_DOT_LT))
            });
            if !range {
                return signed(p, K::PAT_LITERAL);
            }
            let m = p.start();
            p.eat(K::MINUS);
            number(p);
            p.bump();
            p.eat(K::MINUS);
            if !number(p) {
                fail(p, "a number");
            }
            m.complete(p, K::PAT_RANGE);
            return;
        }
    }
    m.complete(p, K::ALT);
}
