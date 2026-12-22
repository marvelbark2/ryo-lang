//! What an operand begins with (§3.6): literals and names, brackets, braces,
//! `if` and `match`, and the arms that `match` shares with `catch`.

use ryo_base::codes;

use super::super::recover::{List, Sep, close, expect, expected, list, name, report, stood_in};
use super::super::{Parser, markup, pattern, stmt};
use super::suffix::Last;
use super::{Read, any_label, coalesce, expr, head, is_label, lower};
use crate::ast::{AstElement, Label};
use crate::kinds::{SyntaxKind as K, TokenSet};
use crate::token::{LexContext, TokenSource};

/// `primary` (§3.6), its first token read in [`LexContext::Operand`]. Returns
/// the token it ends with, or how much was read where a part is missing. In
/// a `head_of` a body, a `{` begins no operand (§3.9(3)).
pub(super) fn primary<S: TokenSource>(p: &mut Parser<S>, head_of: bool) -> Result<Last, Read> {
    let missing = match p.current() {
        K::LOWER => {
            p.bump();
            return Ok(Last::Lower);
        }
        K::UPPER => {
            p.bump();
            return Ok(Last::Upper);
        }
        // Reported as the name it is not, and read as one.
        K::UNDERSCORE => {
            name(p, K::LOWER);
            return Ok(Last::Lower);
        }
        K::INT
        | K::DECIMAL
        | K::FLOAT
        | K::DURATION
        | K::SIZE
        | K::STRING
        | K::RAW_STRING
        | K::SQL
        | K::SH
        | K::REGEX
        | K::CRON
        | K::TRUE_KW
        | K::FALSE_KW
        | K::NULL_KW
        | K::IT_KW => {
            p.bump();
            return Ok(Last::Other);
        }
        K::STRING_START | K::SQL_START | K::SH_START => {
            template(p);
            return Ok(Last::Other);
        }
        K::TAG_START | K::FRAGMENT_START => {
            markup::markup(p);
            return Ok(Last::Other);
        }
        K::L_PAREN => return parenthesised(p),
        K::L_BRACK => return list_or_map(p),
        K::DOT => return case(p),
        K::IF_KW => return if_expr(p),
        K::MATCH_KW => return match_expr(p),
        K::L_BRACE if !head_of => {
            if p.probe(opens_record) {
                record(p);
            } else {
                stmt::block(p);
            }
            return Ok(Last::Other);
        }
        K::L_BRACE => "an expression (one that begins with `{` needs parentheses here)",
        K::LT => {
            let message = "an expression is expected here, and this `<` begins no markup: a \
                           letter or `>` must follow it directly";
            report(p, codes::PEX0001, message);
            return Err(Read::Nothing);
        }
        _ => "an expression",
    };
    expected(p, missing);
    Err(Read::Nothing)
}

/// `"(" expr ")"`.
fn parenthesised<S: TokenSource>(p: &mut Parser<S>) -> Result<Last, Read> {
    let m = p.start();
    p.bump();
    expr(p);
    p.set_context(LexContext::Code);
    let closed = close(p, K::R_PAREN);
    m.complete(p, K::PRIMARY);
    if closed {
        Ok(Last::Paren)
    } else {
        Err(Read::Part)
    }
}

/// `"." LOWER`: a case without its enum.
fn case<S: TokenSource>(p: &mut Parser<S>) -> Result<Last, Read> {
    let m = p.start();
    p.bump();
    p.set_context(LexContext::Code);
    let named = lower(p);
    m.complete(p, K::PRIMARY);
    if named {
        Ok(Last::Lower)
    } else {
        Err(Read::Part)
    }
}

/// `list_lit` or `map_lit` (§3.6): the first element decides (§3.9(5)).
fn list_or_map<S: TokenSource>(p: &mut Parser<S>) -> Result<Last, Read> {
    let m = p.start();
    p.bump();
    p.set_context(LexContext::Code);
    // `None` until the first element is read.
    let mut map = None;
    if !stood_in(p) && p.eat(K::COLON) {
        map = Some(true);
    } else {
        let elements = List {
            sep: Sep::Comma,
            close: K::R_BRACK,
            empty: true,
            trailing: true,
        };
        list(p, elements, |p| element(p, &mut map));
    }
    let closed = close(p, K::R_BRACK);
    let kind = if map == Some(true) {
        K::MAP_LIT
    } else {
        K::LIST_LIT
    };
    m.complete(p, kind);
    if closed {
        Ok(Last::Other)
    } else {
        Err(Read::Part)
    }
}

/// An element of a list or a `map_entry`. Once `map` is decided, a `:` too
/// many is left to the list, and a missing one is reported here.
fn element<S: TokenSource>(p: &mut Parser<S>, map: &mut Option<bool>) -> bool {
    let m = p.start();
    let read = expr(p);
    if *map.get_or_insert_with(|| p.at(K::COLON)) && (read || p.at(K::COLON)) {
        if expect(p, K::COLON) {
            expr(p);
        }
        m.complete(p, K::MAP_ENTRY);
        return true;
    }
    m.abandon(p);
    read
}

/// Whether the `{` where an operand is expected begins a record (§3.9(1)).
fn opens_record<S: TokenSource>(p: &mut Parser<S>) -> bool {
    const AFTER_NAME: TokenSet = TokenSet::new(&[K::COLON, K::COMMA, K::R_BRACE]);
    p.set_context(LexContext::Code);
    p.bump();
    if stood_in(p) {
        return p.at_set(AFTER_NAME);
    }
    match p.current() {
        K::R_BRACE | K::DOT_DOT_DOT => true,
        K::LOWER => {
            p.bump();
            p.at_set(AFTER_NAME)
        }
        word if Label::can_cast_kind(word) => {
            p.bump();
            p.at(K::COLON)
        }
        _ => false,
    }
}

/// `record_lit` (§3.6); see [`super::record_lit`].
pub(super) fn record<S: TokenSource>(p: &mut Parser<S>) -> bool {
    stmt::begins_with(p, K::L_BRACE, |p| {
        let m = p.start();
        p.bump();
        let entries = List {
            sep: Sep::Isep,
            close: K::R_BRACE,
            empty: true,
            trailing: true,
        };
        list(p, entries, record_entry);
        close(p, K::R_BRACE);
        m.complete(p, K::RECORD_LIT);
    })
}

/// `rec_entry` (§3.6). A word is a label only before a `:`; alone it is a
/// value too, so it must be a name.
fn record_entry<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    if p.eat(K::DOT_DOT_DOT) {
        expr(p);
        m.complete(p, K::REC_ENTRY);
        return true;
    }
    let named = stood_in(p)
        || p.eat(K::LOWER)
        || if is_label(p) {
            any_label(p)
        } else {
            name(p, K::LOWER)
        };
    if p.eat(K::COLON) {
        expr(p);
        m.complete(p, K::REC_ENTRY);
        return true;
    }
    m.abandon(p);
    named
}

/// `if_expr` (§3.6). A chain of `else if` is one node, and a loop.
fn if_expr<S: TokenSource>(p: &mut Parser<S>) -> Result<Last, Read> {
    let m = p.start();
    let whole = loop {
        p.bump();
        head(p);
        p.set_context(LexContext::Code);
        let body = stmt::block(p);
        // Any other `else` is that of a construct around this one.
        let branch = p.at(K::ELSE_KW)
            && p.probe(|p| {
                p.bump();
                matches!(p.current(), K::L_BRACE | K::IF_KW)
            });
        if !branch {
            break body;
        }
        p.bump();
        if !p.at(K::IF_KW) {
            break stmt::block(p);
        }
    };
    m.complete(p, K::IF_EXPR);
    if whole {
        Ok(Last::Other)
    } else {
        Err(Read::Part)
    }
}

/// `match_expr` (§3.6).
fn match_expr<S: TokenSource>(p: &mut Parser<S>) -> Result<Last, Read> {
    let m = p.start();
    p.bump();
    head(p);
    p.set_context(LexContext::Code);
    let body = p.at(K::L_BRACE);
    let closed = if body {
        arms(p)
    } else {
        expected(p, "the arms of the `match` in braces");
        false
    };
    m.complete(p, K::MATCH_EXPR);
    if closed {
        Ok(Last::Other)
    } else {
        Err(Read::Part)
    }
}

/// The arms of a `match` or of a handler, at their `{`: the one place that
/// opens braces in which a `.` begins a line (§2.9). Returns whether they are
/// closed.
pub(super) fn arms<S: TokenSource>(p: &mut Parser<S>) -> bool {
    p.bump_arms_brace();
    let arms = List {
        sep: Sep::Isep,
        close: K::R_BRACE,
        empty: false,
        trailing: true,
    };
    list(p, arms, arm);
    close(p, K::R_BRACE)
}

/// `arm` (§3.6).
fn arm<S: TokenSource>(p: &mut Parser<S>) -> bool {
    const AFTER_PATTERN: TokenSet = TokenSet::new(&[K::IF_KW, K::FAT_ARROW]);
    let m = p.start();
    let read = pattern::pattern(p, false);
    // Where the pattern is stuck, only what must follow it is read.
    if read != Read::Whole && !p.at_set(AFTER_PATTERN) {
        if read == Read::Nothing {
            m.abandon(p);
            return false;
        }
        m.complete(p, K::ARM);
        return true;
    }
    if p.eat(K::IF_KW) {
        coalesce(p);
    }
    if expect(p, K::FAT_ARROW) {
        expr(p);
    }
    m.complete(p, K::ARM);
    true
}

/// A literal with holes; see [`super::template`].
pub(super) fn template<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let outer = p.set_context(LexContext::Code);
    let opened = matches!(p.current(), K::STRING_START | K::SQL_START | K::SH_START);
    if opened {
        let m = p.start();
        p.bump();
        // The lexer reports a literal that is not closed: the file ends then.
        loop {
            match p.current() {
                K::STRING_PART => p.bump(),
                K::L_BRACE => hole(p),
                K::STRING_END => {
                    p.bump();
                    break;
                }
                _ => break,
            }
        }
        m.complete(p, K::TEMPLATE);
    } else {
        expected(p, "a string with holes");
    }
    p.set_context(outer);
    opened
}

/// A hole of a literal. That it is not empty is a rule of the lexer.
fn hole<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump();
    if !p.at(K::R_BRACE) {
        expr(p);
    }
    close(p, K::R_BRACE);
    m.complete(p, K::TEMPLATE_HOLE);
}
