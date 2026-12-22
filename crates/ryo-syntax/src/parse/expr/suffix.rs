//! An operand with its suffixes (§3.6), the arguments of a call, trailing
//! blocks and projections.

use ryo_base::codes;

use super::super::recover::{
    List, Sep, bump_error, close, expect, list, name, nested, report, stood_in,
};
use super::super::{Marker, Parser, stmt, types};
use super::primary::primary;
use super::{Left, Read, any_label, expr, is_label, refuse_braces};
use crate::kinds::SyntaxKind as K;
use crate::token::{LexContext, TokenSource};

/// The token an operand ends with, as far as it decides what a `{` after it
/// is (§3.9(1)).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Last {
    /// A `LOWER`, or a word that is reported and stands for one: the `{`
    /// begins a trailing block.
    Lower,
    /// An `UPPER`: the `{` is an error.
    Upper,
    /// A `)`: a trailing block.
    Paren,
    /// Any other, a reserved word after a `.` included: the `{` belongs to
    /// no suffix.
    Other,
}

/// `postfix` (§3.6), from the marker `at`. If `begun`, a name has been
/// consumed after it.
pub(super) fn suffixed<S: TokenSource>(
    p: &mut Parser<S>,
    at: Marker,
    begun: bool,
    head: bool,
) -> (Left, Read) {
    let mut left = Left::Open(at);
    let mut last = Last::Lower;
    if !begun {
        match primary(p, head) {
            Ok(token) => last = token,
            Err(read) => return (left, read),
        }
    }
    p.set_context(LexContext::Code);
    while at_suffix(p, last, head) {
        let m = left.wrap(p);
        let end = suffix(p, head, false);
        left = Left::Done(m.complete(p, K::POSTFIX));
        match end {
            Some(token) => last = token,
            None => return (left, Read::Part),
        }
    }
    (left, Read::Whole)
}

/// Whether a suffix stands here, after an operand that ends with `last`. The
/// braces after an `UPPER` are none, and are reported.
///
/// A suffix never stands on the next line (§3.9(8)): a `NEWLINE` comes
/// first.
fn at_suffix<S: TokenSource>(p: &mut Parser<S>, last: Last, head: bool) -> bool {
    match p.current() {
        K::DOT | K::QUESTION_DOT | K::DOT_L_BRACE | K::L_PAREN | K::L_BRACK => true,
        // `? .`, which nothing else begins.
        K::QUESTION => p.probe(|p| {
            p.bump();
            p.at(K::DOT)
        }),
        K::L_BRACE if !head => match last {
            Last::Lower | Last::Paren => true,
            Last::Upper => {
                refuse_braces(p);
                false
            }
            Last::Other => false,
        },
        _ => false,
    }
}

/// The suffix that stands here ([`at_suffix`]). Returns the token it ends
/// with, or `None` if a part of it is missing, after which the expression
/// ends. In an entry of a projection a projection counts one level.
fn suffix<S: TokenSource>(p: &mut Parser<S>, head: bool, entry: bool) -> Option<Last> {
    match p.current() {
        K::L_PAREN => arguments(p).then_some(Last::Paren),
        K::L_BRACK => {
            p.bump();
            expr(p);
            close(p, K::R_BRACK).then_some(Last::Other)
        }
        K::L_BRACE => trailing_block(p).then_some(Last::Other),
        K::DOT_L_BRACE => inner_projection(p, entry).then_some(Last::Other),
        K::QUESTION => {
            report(
                p,
                codes::PAR0007,
                "`?.` is one token: write it without a space",
            );
            bump_error(p);
            member(p, head, entry)
        }
        _ => member(p, head, entry),
    }
}

/// A `.` or `?.` and the `member` after it.
fn member<S: TokenSource>(p: &mut Parser<S>, head: bool, entry: bool) -> Option<Last> {
    let dot = p.at(K::DOT);
    p.bump();
    if stood_in(p) {
        return Some(Last::Lower);
    }
    match p.current() {
        K::UPPER => {
            p.bump();
            Some(Last::Upper)
        }
        K::LOWER | K::UNDERSCORE => any_label(p).then_some(Last::Lower),
        K::L_BRACE if dot && !head => {
            report(
                p,
                codes::PAR0007,
                "`.{` is one token: write it without a space",
            );
            inner_projection(p, entry).then_some(Last::Other)
        }
        _ => any_label(p).then_some(Last::Other),
    }
}

/// `call_args` (§3.6). Returns whether it is closed.
fn arguments<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    p.bump();
    let arguments = List {
        sep: Sep::Comma,
        close: K::R_PAREN,
        empty: true,
        trailing: true,
    };
    list(p, arguments, argument);
    let closed = close(p, K::R_PAREN);
    m.complete(p, K::CALL_ARGS);
    closed
}

/// `arg` (§3.6). A word is a label only before a `:`. A word that is also an
/// operand is read as one first, and is the label if the `:` comes directly
/// after it: so the usual argument needs no lookahead.
fn argument<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    let word_end = if stood_in(p) {
        Some(p.current_gap().start())
    } else {
        match p.current() {
            K::LOWER | K::IT_KW | K::TRUE_KW | K::FALSE_KW | K::NULL_KW => {
                Some(p.current_range().end())
            }
            _ => None,
        }
    };
    let labelled = if word_end.is_none() && is_label(p) {
        any_label(p)
    } else {
        if !expr(p) {
            m.abandon(p);
            return false;
        }
        word_end == Some(p.current_gap().start())
    };
    if labelled && p.eat(K::COLON) {
        expr(p);
        m.complete(p, K::ARG);
    } else {
        m.abandon(p);
    }
    true
}

/// `trailing_block` (§3.6), at its `{`. Returns whether it is closed.
fn trailing_block<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    p.bump();
    if p.probe(at_block_params) {
        let params = p.start();
        let names = List {
            sep: Sep::Comma,
            close: K::FAT_ARROW,
            empty: false,
            trailing: false,
        };
        list(p, names, |p| {
            stood_in(p) || p.eat(K::UNDERSCORE) || name(p, K::LOWER)
        });
        params.complete(p, K::BLOCK_PARAMS);
        expect(p, K::FAT_ARROW);
    }
    let closed = stmt::statements(p, false);
    m.complete(p, K::TRAILING_BLOCK);
    closed
}

/// Whether the parameters of a trailing block stand here (§3.9(2)).
fn at_block_params<S: TokenSource>(p: &mut Parser<S>) -> bool {
    while stood_in(p) || p.eat(K::LOWER) || p.eat(K::UNDERSCORE) {
        if !p.eat(K::COMMA) {
            return p.at(K::FAT_ARROW);
        }
    }
    false
}

/// A projection; as a suffix of an `entry` of another one it is one level
/// deeper, for then no [`expr`] between the two counts.
fn inner_projection<S: TokenSource>(p: &mut Parser<S>, entry: bool) -> bool {
    if entry {
        nested(p, projection)
    } else {
        projection(p)
    }
}

/// `projection` (§3.6), at its `.{`, or at a `{` after a `.`. Returns whether
/// it is closed.
fn projection<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    p.bump();
    let entries = List {
        sep: Sep::Isep,
        close: K::R_BRACE,
        empty: false,
        trailing: true,
    };
    list(p, entries, projection_entry);
    let closed = close(p, K::R_BRACE);
    m.complete(p, K::PROJECTION);
    closed
}

/// `proj_entry` (§3.6): its suffixes are children of the one node.
fn projection_entry<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    if p.eat(K::DOT_DOT_DOT) {
        types::type_name(p);
        refuse_braces(p);
        m.complete(p, K::PROJ_ENTRY);
        return true;
    }
    let reserved = !stood_in(p) && !matches!(p.current(), K::LOWER | K::UPPER | K::UNDERSCORE);
    let mut last = if reserved { Last::Other } else { Last::Lower };
    let named = any_label(p);
    if p.eat(K::COLON) {
        expr(p);
        m.complete(p, K::PROJ_ENTRY);
        return true;
    }
    let mut bare = true;
    while named && at_suffix(p, last, false) {
        bare = false;
        match suffix(p, false, true) {
            Some(token) => last = token,
            None => break,
        }
    }
    if bare {
        m.abandon(p);
    } else {
        m.complete(p, K::PROJ_ENTRY);
    }
    named
}
