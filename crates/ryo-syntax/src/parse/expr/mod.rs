//! Expressions (§3.6, §3.9, §3.10). Owned by T-FE-04 (Parser: statements,
//! expressions and patterns).
//!
//! The functions here keep the laws of [`super::recover`]. This file has the
//! functions that others call, lambdas and handlers; `operators` the levels
//! of precedence, `suffix` what follows an operand, `primary` what an operand
//! begins with.
//!
//! # Heads (§3.9(3))
//!
//! In a head, outside every bracket opened in it, a `{` ends the innermost
//! head and begins its body, whatever stands before it. So an operand, the
//! handler of a `catch` and a pattern after `is` cannot begin with `{` there:
//! each is missing, which is reported at the `{`, and the `{` is still the
//! body. In parentheses all of them can.
//!
//! The restriction is a parameter, `head`, of the functions that read an
//! expression, and everything in brackets is read by [`expr`], which has
//! none. A flag in the parser's state would have to be saved and put back at
//! every bracket, on every way out.
//!
//! # A missing operand
//!
//! Where an operand (or the pattern after `is`) is missing, that is reported,
//! the nodes are completed, and the whole expression ends there: no level of
//! precedence reads the next token as an operator, nor as a `catch`. In
//! `<p>{a</p>` the `/` is then the one mistake. `Read::Part` says so from
//! one function to the next.
//!
//! A comparison of a comparison, or a range of a range, is reported at its
//! second operator, once for a chain, and only where the operand after that
//! operator is there. If it is missing, that is the mistake.
//!
//! # Lambdas (§3.9(2), (4))
//!
//! A `(` whose closing token has a `=>` after it begins a lambda, also if a
//! name between them is wrong, which [`super::recover::name`] reports. Look
//! for that token only where a `)`, or one word (or `_`, or a rejected name)
//! and then `,`, `:` or `)`, follows the `(`: nothing else is a lambda, and
//! nested parentheses would be read once for each level. Without
//! parentheses, and in the parameters of a trailing block, only a `LOWER` or
//! `_` makes one, so in `User => 1` the `=>` belongs to no production.
//!
//! # Rejected names
//!
//! Ask [`super::recover::stood_in`] at each operand, first of all; after a
//! `[` too, before you look for the `:` of an empty map.
//!
//! # Lists
//!
//! At least one element: arms, the entries of a projection, the parameters
//! of a trailing block. No `,` after the last of those parameters. The first
//! element decides whether brackets hold a list or a map: then either every
//! element has a `:` or none has. `[:` is only the empty map.
//!
//! # Precedence
//!
//! One loop reads all binary operators (§3.10). It holds the open marker of
//! each level, of which at most one can wait for its right operand, and of
//! each `??`. An operator closes the levels that bind at least as tightly,
//! and wraps what they made.
//!
//! Rejected: the recursion with binding powers that 0.1 has, and a function
//! for each level. Both need native stack for an operator, the second eight
//! frames for `a`, and at the limit of nesting (§1.4) every frame counts 512
//! times. With them the levels that do not chain, and an operand that ends
//! the expression, would have to be passed up through each of them.
//!
//! # Looking ahead
//!
//! What a word, a `(` or a `{` begins is decided by its tokens before it is
//! read, never by reading it one way and then again another way. The probes
//! look at two or three tokens, except those for the parameters of a lambda
//! or a trailing block, which look to the end of the parameters (and so once
//! more for each lambda whose parameters hold another: `opens_parameters`).
//! A name at the start of an expression, the most frequent case, needs none:
//! it is consumed, and a `=>` after it is then the lambda's.
//!
//! Rejected: reading the content of a `(` as an expression and turning it
//! into parameters at the `=>`. The tree is built from events, which cannot
//! be taken back, and `a: int` is no expression.
//!
//! # Memory
//!
//! Nothing here allocates on a right text, with two exceptions: the open
//! markers of a chain of `??`, and those of a chain of prefix operators, from
//! the second operator on. A probe saves the parser's state, which allocates
//! where many brackets are open ([`Parser::checkpoint`]).

mod operators;
mod primary;
mod suffix;

use ryo_base::codes;

use super::recover::{
    List, Sep, close, expect, expected, label, list, name, nested, report, skip, stood_in,
};
use super::{CompletedMarker, Marker, Parser, types};
use crate::ast::{AstElement, Label};
use crate::kinds::{SyntaxKind as K, TokenSet};
use crate::token::{LexContext, TokenSource};

/// How much of a production a function of this task has read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Read {
    /// Nothing: an error stands at the current token.
    Nothing,
    /// A part. What is missing is reported, and the expression ends here.
    Part,
    /// All of it, perhaps with errors inside.
    Whole,
}

/// The operand to the left of the current token, which an operator or a
/// suffix may still wrap.
#[derive(Debug)]
enum Left {
    /// One token without a node, after its open marker; or nothing yet.
    Open(Marker),
    /// The node completed last.
    Done(CompletedMarker),
    /// The pattern after an `is`, which only the node of the `is` holds.
    Pattern,
}

impl Left {
    /// Opens the node that has this operand as its first child.
    fn wrap<S: TokenSource>(self, p: &mut Parser<S>) -> Marker {
        match self {
            Left::Open(m) => m,
            Left::Done(node) => node.precede(p),
            Left::Pattern => p.start(),
        }
    }

    /// Leaves the operand as it is.
    fn leave<S: TokenSource>(self, p: &mut Parser<S>) {
        if let Left::Open(m) = self {
            m.abandon(p);
        }
    }
}

/// `expr` (§3.6), never under the restriction of a head (§3.9(3)): heads are
/// read inside this task's modules only.
///
/// It ends before `=`, `:`, `,`, `}`, and before a token that begins an
/// operand after a complete one, such as a word that follows a default in a
/// table. An `else` is a part of an `if` only directly after its block and
/// with a `{` or an `if` after it; before any other the expression ends, for
/// the `else` is that of an `invariant` or a `require` around it. Counts one
/// level of nesting.
pub fn expr<S: TokenSource>(p: &mut Parser<S>) -> bool {
    nested(p, |p| expression(p, false))
}

/// `coalesce` (§3.6): an expression that is no lambda and has no `catch` of
/// its own, so a `=`, a `=>` or a `catch` after it is the caller's. Otherwise
/// as [`expr`].
pub fn coalesce<S: TokenSource>(p: &mut Parser<S>) -> bool {
    nested(p, |p| {
        let outer = p.context();
        let at = p.start();
        let (left, read) = operators::binary(p, at, false, false);
        left.leave(p);
        p.set_context(outer);
        read != Read::Nothing
    })
}

/// `record_lit` (§3.6), at its `{`; the caller has decided that it is one
/// (§3.9(1)). It reads no suffix after its `}`, so a `{` there is the
/// caller's. Counts no level: its values are read by [`expr`].
pub fn record_lit<S: TokenSource>(p: &mut Parser<S>) -> bool {
    primary::record(p)
}

/// A string, `sql` or `sh` literal with holes, at its opening token: the
/// nodes `TEMPLATE` and `TEMPLATE_HOLE`. A literal without a hole is one
/// token, which the caller consumes itself.
///
/// Where a string may have no holes (§3.3(5), §3.8) the caller reports that
/// at the opening token, and then calls this inside an `ERROR` node. Counts
/// no level: its holes are read by [`expr`].
pub fn template<S: TokenSource>(p: &mut Parser<S>) -> bool {
    primary::template(p)
}

/// `head_expr` (§3.6), up to the `{` of its body. A node also around a
/// single token; none if there is no expression, which is reported. Counts
/// one level of nesting, as [`expr`] does.
pub(super) fn head<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    if nested(p, |p| expression(p, true)) {
        m.complete(p, K::HEAD_EXPR);
    } else {
        m.abandon(p);
    }
}

/// Consumes the `LOWER` that must stand here. As [`name`], and `true` for a
/// rejected name before the current token.
pub(super) fn lower<S: TokenSource>(p: &mut Parser<S>) -> bool {
    stood_in(p) || name(p, K::LOWER)
}

/// Consumes the `label` that must stand here, or takes a rejected name for
/// it.
pub(super) fn any_label<S: TokenSource>(p: &mut Parser<S>) -> bool {
    stood_in(p) || label(p)
}

/// Ends a list of names or of patterns after its `...` (§3.5, §3.8): reports
/// what stands before the `]`, at its first token, and skips it. Returns
/// whether it skipped anything.
///
/// The element that reads the `...` calls this, for [`list`] would take a `,`
/// there for a separator and ask for one more element; so does each element
/// that [`list`] still asks for, which it does after a `;`.
pub(super) fn after_rest<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if p.at(K::R_BRACK) {
        return false;
    }
    expected(p, "`]`, for nothing follows the rest of a list");
    skip(p, TokenSet::default())
}

/// Consumes the `:` of an annotation and its type (§3.4), if one stands here.
/// Returns whether it does.
pub(super) fn annotation<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let annotated = p.eat(K::COLON);
    if annotated {
        types::ty(p);
        refuse_braces(p);
    }
    annotated
}

/// Reports a `{` directly after an `UPPER` (§3.9(1)), for the places where no
/// body can begin. It consumes nothing.
pub(super) fn refuse_braces<S: TokenSource>(p: &mut Parser<S>) {
    if !p.at(K::L_BRACE) {
        return;
    }
    // What was read last may be a production of another module, which does
    // not say how it ended; the text does.
    let end = p.current_gap().start() as usize;
    let before = &p.text().as_bytes()[..end];
    let word = before
        .iter()
        .rposition(|b| !b.is_ascii_alphanumeric() && *b != b'_')
        .map_or(0, |i| i + 1);
    if before.get(word).is_some_and(u8::is_ascii_uppercase) {
        let message = "no braces follow a type's name: write a record without it, or pass the \
                       fields in parentheses";
        report(p, codes::PEX0002, message);
    }
}

/// An expression; with `head`, under the restriction of §3.9(3), which holds
/// for the body of a lambda and of a handler in the head too.
fn expression<S: TokenSource>(p: &mut Parser<S>, head: bool) -> bool {
    let outer = p.set_context(LexContext::Operand);
    let at = p.start();
    let begun = stood_in(p) || p.eat(K::LOWER);
    let lambda = if begun {
        p.set_context(LexContext::Code);
        p.at(K::FAT_ARROW)
    } else {
        lambda_head(p)
    };
    let read = if lambda {
        if expect(p, K::FAT_ARROW) {
            nested(p, |p| expression(p, head));
        }
        at.complete(p, K::LAMBDA);
        Read::Whole
    } else {
        let (left, read) = operators::binary(p, at, begun, head);
        if read == Read::Whole && p.at(K::CATCH_KW) {
            let m = left.wrap(p);
            p.bump();
            handler(p, head);
            m.complete(p, K::CATCH_EXPR);
        } else {
            left.leave(p);
        }
        read
    };
    p.set_context(outer);
    read != Read::Nothing
}

/// The head of a lambda that begins with `_` or `(`, if one stands here
/// (§3.9(4)); otherwise it consumes nothing.
fn lambda_head<S: TokenSource>(p: &mut Parser<S>) -> bool {
    match p.current() {
        K::UNDERSCORE => {
            let lambda = p.probe(|p| {
                p.bump();
                p.at(K::FAT_ARROW)
            });
            if lambda {
                p.bump();
                p.set_context(LexContext::Code);
            }
            lambda
        }
        K::L_PAREN if p.probe(opens_parameters) => {
            p.set_context(LexContext::Code);
            let m = p.start();
            p.bump();
            let parameters = List {
                sep: Sep::Comma,
                close: K::R_PAREN,
                empty: true,
                trailing: true,
            };
            list(p, parameters, parameter);
            close(p, K::R_PAREN);
            m.complete(p, K::LAMBDA_HEAD);
            true
        }
        _ => false,
    }
}

/// Whether the `(` here begins the parameters of a lambda. Where its first
/// tokens fit, this looks to its `)`; if no `=>` follows, no other expression
/// fits them but a name in parentheses, so brackets are not looked at once
/// more for each pair around them. Lambdas are, where the type of a parameter
/// holds an expression that holds the next one: its tokens are looked at once
/// for each such lambda around them, of which the limit on nesting allows
/// some hundred.
fn opens_parameters<S: TokenSource>(p: &mut Parser<S>) -> bool {
    const AFTER_NAME: TokenSet = TokenSet::new(&[K::COMMA, K::COLON, K::R_PAREN]);
    p.set_context(LexContext::Code);
    p.bump();
    if !p.at(K::R_PAREN) {
        if !stood_in(p) {
            if !is_word(p.current()) {
                return false;
            }
            p.bump();
        }
        if !p.at_set(AFTER_NAME) {
            return false;
        }
        skip(p, TokenSet::default());
    }
    p.eat(K::R_PAREN) && p.at(K::FAT_ARROW)
}

/// `lambda_param` (§3.6).
fn parameter<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    let named = lower(p);
    if annotation(p) {
        m.complete(p, K::LAMBDA_PARAM);
        return true;
    }
    m.abandon(p);
    named
}

/// `handler` (§3.6), after its `catch`.
fn handler<S: TokenSource>(p: &mut Parser<S>, head: bool) {
    let m = p.start();
    if p.at(K::L_BRACE) && !head {
        primary::arms(p);
        m.complete(p, K::HANDLER);
        return;
    }
    let named = stood_in(p) || p.eat(K::UNDERSCORE) || {
        if is_word(p.current()) {
            name(p, K::LOWER)
        } else {
            let what = if head {
                "a name (arms in a head need parentheses)"
            } else {
                "a name or the arms of a handler"
            };
            expected(p, what);
            false
        }
    };
    if !named && !p.at(K::FAT_ARROW) {
        m.abandon(p);
        return;
    }
    if expect(p, K::FAT_ARROW) {
        nested(p, |p| expression(p, head));
    }
    m.complete(p, K::HANDLER);
}

/// Whether a token of kind `k` looks like a name: a name of either case, `_`
/// or a reserved word.
fn is_word(k: K) -> bool {
    matches!(k, K::UPPER | K::UNDERSCORE) || Label::can_cast_kind(k)
}

/// Whether the current token is a word with a `:` after it, which is what
/// makes it a label in arguments and in a record.
fn is_label<S: TokenSource>(p: &mut Parser<S>) -> bool {
    is_word(p.current())
        && p.probe(|p| {
            p.bump();
            p.at(K::COLON)
        })
}
