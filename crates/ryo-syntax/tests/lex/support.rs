//! Reading a text to its end, choosing contexts as a grammar would, and
//! showing tokens in one line each. The `lex` bench uses this module too.

#![allow(dead_code)]

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::lex::Lexer;
use ryo_syntax::token::{LexContext, Token, TokenFlags, TokenSource};

/// The four contexts.
pub const CONTEXTS: [LexContext; 4] = [
    LexContext::Code,
    LexContext::Operand,
    LexContext::Type,
    LexContext::Path,
];

/// The words after which a string is a path (§2.7, Path strings).
const BEFORE_A_PATH: [&str; 7] = ["get", "post", "put", "patch", "delete", "ws", "group"];

/// The context in which a grammar would read the token after `last`, as far
/// as one token tells: an operand is expected except after a token that ends
/// one, and a path after a verb or `group`. Types are not told apart.
#[inline]
pub fn context_after(last: Option<&Token>, text: &str) -> LexContext {
    let Some(last) = last else {
        return LexContext::Operand;
    };
    match last.kind {
        K::LOWER => {
            let range = last.range;
            if (2..=6).contains(&range.len()) && BEFORE_A_PATH.contains(&&text[range.to_usize()]) {
                LexContext::Path
            } else {
                LexContext::Code
            }
        }
        K::UPPER
        | K::INT
        | K::DECIMAL
        | K::FLOAT
        | K::DURATION
        | K::SIZE
        | K::STRING
        | K::STRING_END
        | K::RAW_STRING
        | K::SQL
        | K::SH
        | K::REGEX
        | K::CRON
        | K::PATH
        | K::TRUE_KW
        | K::FALSE_KW
        | K::NULL_KW
        | K::IT_KW
        | K::R_PAREN
        | K::R_BRACK
        | K::R_BRACE
        | K::TAG_END
        | K::TAG_SELF_CLOSE
        | K::FRAGMENT_END
        | K::ERROR_TOKEN => LexContext::Code,
        _ => LexContext::Operand,
    }
}

/// The tokens of `src`, `EOF` included, each in the context `choose` gives
/// from the token before it. Checks that they tile the text.
#[track_caller]
pub fn tokens_by(
    src: &str,
    mut choose: impl FnMut(usize, Option<&Token>) -> LexContext,
) -> Vec<Token> {
    let mut lexer = Lexer::new(src);
    let mut tokens: Vec<Token> = Vec::new();
    let mut at = 0;
    loop {
        let ctx = choose(tokens.len(), tokens.last());
        let token = lexer.next_token(ctx);
        assert_eq!(
            token.gap.start(),
            at,
            "gaps begin where tokens end: {token:?}"
        );
        assert_eq!(token.gap.end(), token.range.start(), "{token:?}");
        at = token.range.end();
        let end = token.kind == K::EOF;
        assert_eq!(end, token.range.is_empty(), "only EOF is empty: {token:?}");
        tokens.push(token);
        if end {
            assert_eq!(at as usize, src.len(), "EOF is at the end");
            return tokens;
        }
    }
}

/// The tokens of `src` in the contexts a grammar would choose.
#[track_caller]
pub fn tokens(src: &str) -> Vec<Token> {
    tokens_by(src, |_, last| context_after(last, src))
}

/// `token` in one line: its kind, `+hole` or `+content`, its text, and for
/// each error `!CODE@start..end`. Line feeds are shown as `⏎`, carriage
/// returns as `␍`.
pub fn show(token: &Token, src: &str) -> String {
    let mut line = token.kind.name().to_owned();
    if token.flags.contains(TokenFlags::OPENS_HOLE) {
        line.push_str("+hole");
    }
    if token.flags.contains(TokenFlags::OPENS_CONTENT) {
        line.push_str("+content");
    }
    if token.kind != K::EOF {
        line.push(' ');
        line.push_str(
            &src[token.range.to_usize()]
                .replace('\n', "⏎")
                .replace('\r', "␍"),
        );
    }
    for e in &token.errors {
        line.push_str(&format!(
            " !{}@{}..{}",
            e.code,
            e.range.start(),
            e.range.end()
        ));
    }
    line
}

/// [`show`] for each of `tokens`, without an `EOF` that carries no error.
pub fn shown(tokens: &[Token], src: &str) -> Vec<String> {
    tokens
        .iter()
        .filter(|t| t.kind != K::EOF || !t.errors.is_empty())
        .map(|t| show(t, src))
        .collect()
}

/// Checks the tokens of `src`, read in the contexts a grammar would choose.
#[track_caller]
pub fn check(src: &str, expected: &[&str]) {
    assert_eq!(shown(&tokens(src), src), expected, "the tokens of {src:?}");
}

/// Checks the tokens of `src`, all read in `ctx`.
#[track_caller]
pub fn check_in(ctx: LexContext, src: &str, expected: &[&str]) {
    assert_eq!(
        shown(&tokens_by(src, |_, _| ctx), src),
        expected,
        "the tokens of {src:?} in {ctx:?}"
    );
}

/// Checks the tokens of `src` in every context.
#[track_caller]
pub fn check_everywhere(src: &str, expected: &[&str]) {
    for ctx in CONTEXTS {
        check_in(ctx, src, expected);
    }
}

/// The codes of every error in the tokens of `src`, in text order.
#[track_caller]
pub fn codes(src: &str) -> Vec<&'static str> {
    tokens(src)
        .iter()
        .flat_map(|t| t.errors.iter().map(|e| e.code.id()))
        .collect()
}

/// The kinds of the tokens of `src` but `EOF`.
#[track_caller]
pub fn kinds(src: &str) -> Vec<K> {
    let mut kinds: Vec<K> = tokens(src).iter().map(|t| t.kind).collect();
    kinds.pop();
    kinds
}

/// Names the rules a test covers; `coverage` reads the names from the test's
/// source and compares them with `spec/rules.json`.
pub fn rules(ids: &[&str]) {
    assert!(!ids.is_empty());
}
