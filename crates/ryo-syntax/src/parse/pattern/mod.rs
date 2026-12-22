//! Patterns (§3.8). Owned by T-FE-04 (Parser: statements, expressions and
//! patterns). No other task calls it.
//!
//! The functions here keep the laws of [`super::recover`]. An alternative
//! asks [`super::recover::stood_in`] first: such a name is a binding, or with
//! a `(` or `.` after it a case.
//!
//! At least one field in braces; parentheses and brackets may be empty. In
//! brackets no `,` after the last pattern, and nothing after a `...`.
//!
//! # What follows a pattern
//!
//! A pattern has no parentheses, no calls and no operators but `|`, so what
//! follows one is never read as a part of it. `a is b + c` ends at the `+`,
//! and the expression around the pattern ends there too ([`super::expr`]).
//!
//! Rejected: reading a pattern as an expression and converting it, as a
//! language does that has destructuring assignments. Here `{ a }`, `[a, ...b]`
//! and `1..2` mean other things in a pattern, and a string may have no hole,
//! which would each need a second look at a finished tree. Also rejected: a
//! table of what an `UPPER` or a `LOWER` stands for. The case of the first
//! letter tells a case from a binding (§2.4(3)), and no name is looked up.

use ryo_base::codes;

use super::expr::{self, Read};
use super::recover::{List, Sep, apart, close, expected, list, name, nested, report, stood_in};
use super::{Parser, types};
use crate::kinds::{SyntaxKind as K, TokenSet, WordClass};
use crate::token::{LexContext, TokenSource};

/// `number` (§3.4).
const NUMBER: TokenSet = TokenSet::new(&[K::INT, K::DECIMAL, K::FLOAT, K::DURATION, K::SIZE]);

/// `pattern` (§3.8); in a `head`, outside every bracket, a `{` begins none
/// (§3.9(3)). Always a node, unless nothing is there.
///
/// Counts no level of nesting: the expression or the arm around it has
/// counted. A pattern inside another counts one.
pub(super) fn pattern<S: TokenSource>(p: &mut Parser<S>, head: bool) -> Read {
    let outer = p.set_context(LexContext::Code);
    let m = p.start();
    let mut any = false;
    let read = loop {
        match alternative(p, head) {
            Read::Nothing if !any => break Read::Nothing,
            Read::Whole if p.eat(K::PIPE) => any = true,
            Read::Whole => break Read::Whole,
            _ => break Read::Part,
        }
    };
    if read == Read::Nothing {
        m.abandon(p);
    } else {
        m.complete(p, K::PATTERN);
    }
    p.set_context(outer);
    read
}

/// A pattern inside another one.
fn inner<S: TokenSource>(p: &mut Parser<S>) -> bool {
    nested(p, |p| pattern(p, false) != Read::Nothing)
}

/// `alt` (§3.8).
fn alternative<S: TokenSource>(p: &mut Parser<S>, head: bool) -> Read {
    if stood_in(p) {
        return if matches!(p.current(), K::DOT | K::L_PAREN) {
            constructor(p, head)
        } else {
            Read::Whole
        };
    }
    apart(p);
    let missing = match p.current() {
        K::UPPER => return constructor(p, head),
        // A module, or a name by itself.
        K::LOWER
            if p.probe(|p| {
                p.bump();
                p.at(K::DOT)
            }) =>
        {
            return constructor(p, head);
        }
        K::LOWER
        | K::UNDERSCORE
        | K::STRING
        | K::RAW_STRING
        | K::TRUE_KW
        | K::FALSE_KW
        | K::NULL_KW => {
            p.bump();
            return Read::Whole;
        }
        K::STRING_START => {
            let message = "a pattern matches fixed text: write `\\{` for a brace, or compare with \
                           `==` instead";
            report(p, codes::PAR0009, message);
            let wrong = p.start();
            expr::template(p);
            wrong.complete(p, K::ERROR);
            return Read::Whole;
        }
        K::DOT => return case(p),
        K::L_BRACE if !head => return record(p),
        K::L_BRACE => "a pattern (put the whole condition in parentheses to match a record here)",
        K::L_BRACK => return elements(p),
        k if k == K::MINUS || NUMBER.contains(k) => return number(p),
        _ => "a pattern",
    };
    expected(p, missing);
    Read::Nothing
}

/// `qual_upper [ pat_fields ]`, or a rejected name in the place of the
/// `qual_upper` with what follows it. Its fields never stand in braces, which
/// are the body in a `head`, and elsewhere an error (§3.9(1)).
fn constructor<S: TokenSource>(p: &mut Parser<S>, head: bool) -> Read {
    let m = p.start();
    if !p.at(K::L_PAREN) {
        types::qual_upper(p);
        if !head {
            expr::refuse_braces(p);
        }
    }
    let read = fields(p);
    m.complete(p, K::ALT);
    read
}

/// `"." LOWER [ pat_fields ]`.
fn case<S: TokenSource>(p: &mut Parser<S>) -> Read {
    let m = p.start();
    p.bump();
    let read = if expr::lower(p) {
        fields(p)
    } else {
        Read::Part
    };
    m.complete(p, K::ALT);
    read
}

/// `pat_fields` (§3.8), if they stand here.
fn fields<S: TokenSource>(p: &mut Parser<S>) -> Read {
    if !p.at(K::L_PAREN) {
        return Read::Whole;
    }
    let m = p.start();
    p.bump();
    let fields = List {
        sep: Sep::Comma,
        close: K::R_PAREN,
        empty: true,
        trailing: true,
    };
    list(p, fields, field);
    let closed = close(p, K::R_PAREN);
    m.complete(p, K::PAT_FIELDS);
    whole_if(closed)
}

/// The fields of a record in braces.
fn record<S: TokenSource>(p: &mut Parser<S>) -> Read {
    let m = p.start();
    p.bump();
    let fields = List {
        sep: Sep::Comma,
        close: K::R_BRACE,
        empty: false,
        trailing: true,
    };
    list(p, fields, field);
    let closed = close(p, K::R_BRACE);
    m.complete(p, K::ALT);
    whole_if(closed)
}

/// `field_pat` (§3.8).
fn field<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    let named = expr::any_label(p);
    if p.eat(K::COLON) {
        inner(p);
        m.complete(p, K::FIELD_PAT);
        return true;
    }
    m.abandon(p);
    named
}

/// `"[" [ list_pats ] "]"`.
fn elements<S: TokenSource>(p: &mut Parser<S>) -> Read {
    let m = p.start();
    p.bump();
    if stood_in(p) || !p.at(K::R_BRACK) && !p.at_eof() {
        let inside = p.start();
        let patterns = List {
            sep: Sep::Comma,
            close: K::R_BRACK,
            empty: true,
            trailing: false,
        };
        let mut ended = false;
        list(p, patterns, |p| {
            if ended {
                return expr::after_rest(p);
            }
            if stood_in(p) || !p.at(K::DOT_DOT_DOT) {
                return inner(p);
            }
            ended = true;
            rest(p);
            expr::after_rest(p);
            true
        });
        inside.complete(p, K::LIST_PATS);
    }
    let closed = close(p, K::R_BRACK);
    m.complete(p, K::ALT);
    whole_if(closed)
}

/// `rest` (§3.8), at its `...`. Any word after it is meant as its name.
fn rest<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump();
    if !stood_in(p) {
        let k = p.current();
        if matches!(k, K::LOWER | K::UPPER | K::UNDERSCORE)
            || k.word_class() == Some(WordClass::Reserved)
        {
            name(p, K::LOWER);
        }
    }
    m.complete(p, K::REST);
}

/// A number with its sign, or a `pat_range` (§3.8).
fn number<S: TokenSource>(p: &mut Parser<S>) -> Read {
    let m = p.start();
    let signed = p.at(K::MINUS);
    let mut whole = bound(p);
    let kind = if whole && (p.at(K::DOT_DOT) || p.at(K::DOT_DOT_LT)) {
        p.bump();
        whole = bound(p);
        Some(K::PAT_RANGE)
    } else {
        signed.then_some(K::PAT_LITERAL)
    };
    match kind {
        Some(kind) => {
            m.complete(p, kind);
        }
        None => m.abandon(p),
    }
    whole_if(whole)
}

/// A number, with a minus sign or without.
fn bound<S: TokenSource>(p: &mut Parser<S>) -> bool {
    p.eat(K::MINUS);
    let found = p.at_set(NUMBER);
    if found {
        p.bump();
    } else {
        expected(p, "a number");
    }
    found
}

fn whole_if(whole: bool) -> Read {
    if whole { Read::Whole } else { Read::Part }
}
