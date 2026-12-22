//! Blocks and statements (§3.5). Owned by T-FE-04 (Parser: statements,
//! expressions and patterns).
//!
//! The functions here keep the laws of [`super::recover`]. Where a statement
//! ends (§2.9) is decided by the parser core, not here: between two
//! statements stands its `NEWLINE` token, or a `;`.
//!
//! # Assignments (§3.9(7))
//!
//! A probe tells an assignment from an expression: a name; then any number
//! of `.` with a label and of `[ ]`, whose content it skips; then an
//! assignment operator. Where [`super::recover::stood_in`] says so, a
//! rejected name was the name or the label. The probe says yes for a
//! malformed index too. So the reading after it takes each `]` with
//! [`super::recover::close`], and each round of its loop consumes something
//! or ends it.
//!
//! So the tokens in such brackets are looked at once more than they are read.
//! Where the brackets hold a block, and its statements have such brackets in
//! turn, the innermost tokens are looked at once for each level, and the time
//! is no longer linear in the text: it grows with the depth too, which §1.4
//! limits.
//!
//! Rejected: reading an expression first and making a place of it at the
//! `=`. A `PLACE` holds its path flat and a `POSTFIX` holds one suffix, so the
//! nodes completed by then would have to be undone. Also rejected: accepting
//! any expression before the `=` and leaving the rest to the checker, for the
//! grammar says what a place is (§3.5), and `f() = 1` would then be reported
//! by a rule it does not break.
//!
//! # Bindings
//!
//! At least one name in braces or brackets. In brackets no `,` after the
//! last, and a `...` only after a name and a `,`. A `var` takes a name alone.
//!
//! # What is missing
//!
//! After a missing part a statement goes on only where the token it expects
//! next stands there, as the `=` in `let = 1`. Otherwise it ends, and
//! [`super::recover::list`] skips to the end of the line: one mistake is
//! then one report.

use ryo_base::codes;

use super::recover::{
    List, Sep, close, expect, expected, list, name, nested, report, skip, stood_in,
};
use super::{Parser, expr};
use crate::ast::{AstElement, Label};
use crate::kinds::{SyntaxKind as K, TokenSet};
use crate::token::{LexContext, TokenSource};

/// `assign_op` (§3.5).
const ASSIGN: TokenSet = TokenSet::new(&[
    K::EQ,
    K::PLUS_EQ,
    K::MINUS_EQ,
    K::STAR_EQ,
    K::SLASH_EQ,
    K::PERCENT_EQ,
]);

/// The tokens after which a `return` has no value.
const ENDS_RETURN: TokenSet = TokenSet::new(&[
    K::NEWLINE,
    K::SEMICOLON,
    K::R_BRACE,
    K::R_PAREN,
    K::R_BRACK,
    K::EOF,
]);

/// `block` (§3.5), at its `{`; it may be empty. What follows its `}` is the
/// caller's.
///
/// Counts no level of nesting: a block is an operand, whose [`super::expr`]
/// has counted, or the body of a statement that counts for it.
pub fn block<S: TokenSource>(p: &mut Parser<S>) -> bool {
    body(p, false)
}

/// The `block` that is the body of a component, a function whose name begins
/// with a capital letter: as [`block`], and the word `state` may not begin a
/// statement directly in it (§2.5).
pub fn component_body<S: TokenSource>(p: &mut Parser<S>) -> bool {
    body(p, true)
}

/// `for_stmt` (§3.5), at its `for`, to the `}` of its block. In a hole of
/// markup the `}` of the hole is the caller's. Counts one level of nesting.
pub fn for_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    begins_with(p, K::FOR_KW, |p| {
        let m = p.start();
        p.bump();
        let mut named = loop_name(p);
        if p.eat(K::COMMA) {
            named = loop_name(p);
        }
        if (named || p.at(K::IN_KW)) && expect(p, K::IN_KW) {
            expr::head(p);
            nested(p, block);
        }
        m.complete(p, K::FOR_STMT);
    })
}

/// `require_stmt` (§3.5), at its `require`. The `invariant` of a type or a
/// table (§3.3) is another production, which takes a string after `else`.
pub fn require_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    begins_with(p, K::REQUIRE_KW, |p| {
        let m = p.start();
        p.bump();
        expr::expr(p);
        if p.eat(K::ELSE_KW) {
            expr::expr(p);
        }
        m.complete(p, K::REQUIRE_STMT);
    })
}

/// A block; `component` as in [`statements`].
fn body<S: TokenSource>(p: &mut Parser<S>, component: bool) -> bool {
    begins_with(p, K::L_BRACE, |p| {
        let m = p.start();
        p.bump();
        statements(p, component);
        m.complete(p, K::BLOCK);
    })
}

/// Reads with `f` a production whose first token is `first`, in the context
/// of statements, or reports that it is missing. That comes before any marker
/// is opened: a report is silent directly after skipped text, which it no
/// longer sees behind a marker (see [`super::recover::report`]).
pub(super) fn begins_with<S: TokenSource>(
    p: &mut Parser<S>,
    first: K,
    f: impl FnOnce(&mut Parser<S>),
) -> bool {
    let outer = p.set_context(LexContext::Code);
    let begun = p.at(first);
    if begun {
        f(p);
    } else {
        expect(p, first);
    }
    p.set_context(outer);
    begun
}

/// The statements of a block or of a trailing block, after its `{` and what
/// else stands before them, to its `}`. In the body of a `component` the
/// word `state` begins none. Returns whether the `}` is there.
pub(super) fn statements<S: TokenSource>(p: &mut Parser<S>, component: bool) -> bool {
    let statements = List {
        sep: Sep::Seps,
        close: K::R_BRACE,
        empty: true,
        trailing: true,
    };
    list(p, statements, |p| {
        if component && !stood_in(p) && p.at_word(K::STATE_KW) {
            let message = "`state` begins no statement in a component: it is kept for a later \
                           release and has no meaning in 1.0";
            report(p, codes::PAR0006, message);
            skip(p, TokenSet::default())
        } else {
            statement(p)
        }
    });
    close(p, K::R_BRACE)
}

/// `statement` (§3.5).
fn statement<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if stood_in(p) || p.at(K::LOWER) {
        return if p.probe(at_assignment) {
            assign_stmt(p)
        } else {
            expr::expr(p)
        };
    }
    match p.current() {
        K::LET_KW => let_stmt(p),
        K::VAR_KW => var_stmt(p),
        K::FOR_KW => for_stmt(p),
        K::WHILE_KW => while_stmt(p),
        K::RETURN_KW => return_stmt(p),
        K::REQUIRE_KW => require_stmt(p),
        K::DEFER_KW => defer_stmt(p),
        K::PARALLEL_KW => parallel_stmt(p),
        K::BREAK_KW | K::CONTINUE_KW => {
            p.bump();
            true
        }
        _ => expr::expr(p),
    }
}

/// `let_stmt` (§3.5).
fn let_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    p.bump();
    let bound = binding(p);
    initializer(p, bound);
    m.complete(p, K::LET_STMT);
    true
}

/// `var_stmt` (§3.5).
fn var_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    p.bump();
    let bound = expr::lower(p);
    initializer(p, bound);
    m.complete(p, K::VAR_STMT);
    true
}

/// The type and the value after what a `let` or `var` binds, if that is
/// there or one of them stands here.
fn initializer<S: TokenSource>(p: &mut Parser<S>, bound: bool) {
    if !bound && !p.at(K::COLON) && !p.at(K::EQ) {
        return;
    }
    expr::annotation(p);
    if expect(p, K::EQ) {
        expr::expr(p);
    }
}

/// `binding` (§3.5).
fn binding<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if stood_in(p) {
        return true;
    }
    match p.current() {
        K::L_BRACE => {
            let m = p.start();
            p.bump();
            let fields = List {
                sep: Sep::Comma,
                close: K::R_BRACE,
                empty: false,
                trailing: true,
            };
            list(p, fields, bind_field);
            close(p, K::R_BRACE);
            m.complete(p, K::BINDING);
            true
        }
        K::L_BRACK => {
            let m = p.start();
            p.bump();
            let names = List {
                sep: Sep::Comma,
                close: K::R_BRACK,
                empty: false,
                trailing: false,
            };
            let (mut first, mut rest) = (true, false);
            list(p, names, |p| {
                if rest {
                    return expr::after_rest(p);
                }
                rest = !first && p.eat(K::DOT_DOT_DOT);
                first = false;
                let named = expr::lower(p);
                if rest {
                    expr::after_rest(p);
                }
                named || rest
            });
            close(p, K::R_BRACK);
            m.complete(p, K::BINDING);
            true
        }
        _ => name(p, K::LOWER),
    }
}

/// `bind_field` (§3.5).
fn bind_field<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    let named = expr::any_label(p);
    let renamed = p.eat(K::COLON);
    if renamed {
        expr::lower(p);
    }
    if named || renamed {
        m.complete(p, K::BIND_FIELD);
        true
    } else {
        m.abandon(p);
        false
    }
}

/// Whether the statement that begins with the name here is an assignment
/// (§3.9(7)).
fn at_assignment<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if !stood_in(p) {
        p.bump();
    }
    loop {
        match p.current() {
            K::DOT => {
                p.bump();
                if !stood_in(p) {
                    if !Label::can_cast_kind(p.current()) {
                        return false;
                    }
                    p.bump();
                }
            }
            K::L_BRACK => {
                p.bump();
                p.set_context(LexContext::Operand);
                skip(p, TokenSet::default());
                p.set_context(LexContext::Code);
                if !p.eat(K::R_BRACK) {
                    return false;
                }
            }
            op => return ASSIGN.contains(op),
        }
    }
}

/// `assign_stmt` (§3.5), where [`at_assignment`] has found one.
fn assign_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    let place = p.start();
    let mut bare = true;
    if !stood_in(p) {
        p.bump();
    }
    loop {
        match p.current() {
            K::DOT => {
                p.bump();
                expr::any_label(p);
            }
            K::L_BRACK => {
                p.bump();
                expr::expr(p);
                close(p, K::R_BRACK);
            }
            _ => break,
        }
        bare = false;
    }
    if bare {
        place.abandon(p);
    } else {
        place.complete(p, K::PLACE);
    }
    if p.at_set(ASSIGN) {
        p.bump();
        expr::expr(p);
    } else {
        expected(p, "an assignment operator");
    }
    m.complete(p, K::ASSIGN_STMT);
    true
}

/// A name of a `for`. An `in` in its place is the `in` of the loop, unless
/// another one, or a `,`, follows it.
fn loop_name<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let missing = !stood_in(p)
        && p.at(K::IN_KW)
        && !p.probe(|p| {
            p.bump();
            matches!(p.current(), K::IN_KW | K::COMMA)
        });
    if missing {
        expected(p, "a name");
        return false;
    }
    expr::lower(p)
}

/// `while_stmt` (§3.5). Its body counts one level of nesting.
fn while_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    p.bump();
    expr::head(p);
    nested(p, block);
    m.complete(p, K::WHILE_STMT);
    true
}

/// `return_stmt` (§3.5).
fn return_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    p.bump();
    if stood_in(p) || !p.at_set(ENDS_RETURN) {
        expr::expr(p);
    }
    m.complete(p, K::RETURN_STMT);
    true
}

/// `defer_stmt` (§3.5).
fn defer_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    p.bump();
    expr::expr(p);
    m.complete(p, K::DEFER_STMT);
    true
}

/// `parallel_stmt` (§3.5). Its body counts one level of nesting.
fn parallel_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    p.bump();
    nested(p, block);
    m.complete(p, K::PARALLEL_STMT);
    true
}
