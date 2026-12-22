//! Types (§3.4). Owned by T-FE-03 (Parser: programs and declarations).
//!
//! The functions here keep the laws of [`super::recover`]. Each asks
//! [`super::recover::stood_in`] first, before it chooses a form.
//!
//! # Lists
//!
//! At least one element: type arguments, the arguments of a refinement, the
//! entries of a type projection. No separator after the last element: type
//! arguments, a refinement, the types in the parentheses of a function type.
//! The members of a record type may be none.
//!
//! # Design note
//!
//! **One look decides the form.** `[`, `{` and `(` each begin one form, and
//! everything else is a name. What a `(` holds is read once, as a list of
//! types: whether that was a type in parentheses or the parameters of a
//! function is known at the `->` after the `)`, when the node gets its kind.
//! A `?` after the result of a function type belongs to the result, for that
//! is the innermost type that can take it.
//!
//! **Nodes only where something is wrapped.** Most types are one token. A
//! type opens one marker before its name and gives it up if nothing follows;
//! `Read` carries that marker, or the node made last, from the name to its
//! suffixes and to the `?`, and each of them makes a node around it.
//!
//! **Silence.** [`super::recover::report`] sees that an error stands only
//! while no marker was opened since. So nothing is reported about the first
//! token of a type while its own marker is open: a word that cannot be a type
//! stands before the node of its suffixes, not in it. (One that a `.` and an
//! `UPPER` follow stands for a module, in the node of the name.) That keeps a
//! list of types that is never closed, which ends only with the file, one
//! report.
//!
//! **Lookahead** is a probe of at most two tokens, and only where the text
//! leaves something open: at a word that is no type's name (a module, or a
//! mistake?), at a `.` (that of a name, or of a `.{` with a space in it?), and
//! at a word that is wrong, before a `(` or a `:` that may begin what is right.
//! A built-in type's word is consumed before what follows it is known, since
//! it is right as a type and as a module. No probe allocates while fewer than
//! 25 brackets are open and the lexer rejects nothing in it.
//!
//! ## Rejected alternatives
//!
//! - **A marker for each level** (`type`, `named_type`, `type_name`), opened
//!   before the name. It needs no `Read`, but leaves three dead events in
//!   the parser's buffer for each `int`.
//! - **Looking for the `)` first**, to tell the two readings of `(` apart. It
//!   reads the types in nested parentheses once for each level around them.
//! - **Any `LOWER` as a type's name**, for the checker to judge. The typed
//!   accessors skip a `LOWER` that is no built-in word without a trace
//!   ([`crate::ast`]), so it has to stand in an `ERROR` node with a report.
//! - **The body of a `type` declaration as a type.** It has members that a
//!   record type has not (§3.3); only `field` is shared.

use ryo_base::codes;

use super::recover::{
    self, List, Sep, bump_error, close, expect, expected, label, name, nested, stood_in,
};
use super::{CompletedMarker, Marker, Parser, expr};
use crate::ast::{AstElement, Label};
use crate::kinds::{SyntaxKind as K, TokenSet};
use crate::token::{LexContext, TokenSource};

/// `type` (§3.4), read in [`crate::token::LexContext::Type`].
///
/// It ends before `=`, `in`, `{`, `,`, `)` and a word that follows the type
/// in a table. Counts one level of nesting, and one for each type projection
/// inside another. What begins no other form is read by [`type_name`].
pub fn ty<S: TokenSource>(p: &mut Parser<S>) -> bool {
    in_type_context(p, |p| {
        nested(p, |p| {
            let m = p.start();
            let Some(atom) = atom(p, m) else {
                return false;
            };
            if p.at(K::QUESTION) {
                let m = atom.wrap(p);
                p.bump();
                m.complete(p, K::TYPE);
            } else {
                atom.leave(p);
            }
            true
        })
    })
}

/// `type_name` (§3.4): a built-in type's word, or [`qual_upper`]. It reads no
/// type arguments, refinement or `?` after the name.
///
/// A module may be called `id` or `time`: a `LOWER` with a `.` after it
/// begins a qualified name, a built-in type's word too, unless a `{` follows
/// the `.` (white space inside `.{`). A reserved word or `_` is reported by
/// [`super::recover::name`], as a name in the place of an `UPPER`, or of a
/// module's if a `.` and an `UPPER` follow it.
pub fn type_name<S: TokenSource>(p: &mut Parser<S>) -> bool {
    in_type_context(p, |p| bare_name(p, Names::OfTypes))
}

/// `qual_upper` (§3.3): a name that begins with a capital letter, with the
/// module before it if there is one. A `(` after it is the caller's.
///
/// Where a `LOWER` may also be a name by itself, as in a pattern, the caller
/// looks ahead for the `.` after it before it calls this.
pub fn qual_upper<S: TokenSource>(p: &mut Parser<S>) -> bool {
    in_type_context(p, |p| bare_name(p, Names::Upper))
}

/// `field` (§3.3), of a record type and of the body of a `type` declaration.
/// The caller has decided that its label is one.
pub(super) fn field<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    let mut any = label(p);
    any |= p.eat(K::QUESTION);
    any |= annotation(p);
    any |= default(p);
    complete_if(p, any, m, K::FIELD)
}

/// The `:` and the type after a name. Returns whether anything was consumed.
///
/// Without the `:` a type is read all the same where one token is missing:
/// at a type's name. A bracket there belongs to a member of a form that the
/// grammar has not, as in `key(a)`, or is a body. In `a id: int` the `:` is
/// there, one word late: that word is put aside, whatever it means elsewhere.
pub(super) fn annotation<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if expect(p, K::COLON) {
        ty(p);
        return true;
    }
    let late = at_name(p)
        && p.probe(|p| {
            p.bump();
            p.eat(K::COLON) && begins_type(p)
        });
    if late {
        bump_error(p);
        p.bump();
        ty(p);
        return true;
    }
    (p.at(K::UPPER) || at_builtin(p)) && ty(p)
}

/// The tokens that begin a type, but for a name in small letters.
const TYPE_FIRST: TokenSet = TokenSet::new(&[K::UPPER, K::L_PAREN, K::L_BRACK, K::L_BRACE]);

/// Whether a type is likely to begin here. A `LOWER` that is no built-in
/// type's word does not count: it may be a module's name, or any other.
fn begins_type<S: TokenSource>(p: &mut Parser<S>) -> bool {
    p.at_set(TYPE_FIRST) || at_builtin(p)
}

/// The `=` and the default after a type, if there is one.
pub(super) fn default<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let eq = p.eat(K::EQ);
    if eq {
        expr::expr(p);
    }
    eq
}

/// Completes the node as `kind` if `any` of it was there; makes none
/// otherwise. Returns `any`.
pub(super) fn complete_if<S: TokenSource>(
    p: &mut Parser<S>,
    any: bool,
    m: Marker,
    kind: K,
) -> bool {
    if any {
        m.complete(p, kind);
    } else {
        m.abandon(p);
    }
    any
}

/// Whether a `.{` stands here, or a `.` and a `{` with white space between
/// them, which are taken for one (see [`dot_brace`]).
pub(super) fn at_dot_brace<S: TokenSource>(p: &mut Parser<S>) -> bool {
    p.at(K::DOT_L_BRACE) || p.at(K::DOT) && brace_after_dot(p)
}

/// Whether a `{` follows the current token, a `.`, with nothing but white
/// space between them: no name that the lexer rejected, either.
fn brace_after_dot<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let dot = p.current_range();
    p.probe(|p| {
        p.bump();
        p.at(K::L_BRACE) && p.current_gap().start() == dot.end()
    })
}

/// Consumes the `.{` that [`at_dot_brace`] has found, and reports the white
/// space inside it, if there is any (§2.8(2)).
pub(super) fn dot_brace<S: TokenSource>(p: &mut Parser<S>) {
    if p.eat(K::DOT_L_BRACE) {
        return;
    }
    let message = "`.{` is one token: remove the white space inside it";
    recover::report(p, codes::PAR0007, message);
    let m = p.start();
    p.bump();
    p.bump();
    m.complete(p, K::ERROR);
}

fn in_type_context<S: TokenSource>(
    p: &mut Parser<S>,
    f: impl FnOnce(&mut Parser<S>) -> bool,
) -> bool {
    let outer = p.set_context(LexContext::Type);
    let consumed = f(p);
    p.set_context(outer);
    consumed
}

/// A type as far as it is read.
#[derive(Debug)]
enum Read {
    /// One token, after its marker, or a name that the lexer or
    /// [`recover::name`] put aside.
    Bare(Marker),
    /// A node.
    Node(CompletedMarker),
}

impl Read {
    /// The marker of a node around what was read and what follows.
    fn wrap<S: TokenSource>(self, p: &mut Parser<S>) -> Marker {
        match self {
            Read::Bare(m) => m,
            Read::Node(node) => node.precede(p),
        }
    }

    /// Leaves what was read as it is.
    fn leave<S: TokenSource>(self, p: &mut Parser<S>) {
        if let Read::Bare(m) = self {
            m.abandon(p);
        }
    }
}

/// `type_atom`, after its marker; `None` if no type begins here.
fn atom<S: TokenSource>(p: &mut Parser<S>, mut m: Marker) -> Option<Read> {
    if stood_in(p) {
        return named_type(p, m);
    }
    let written_fn = p.at(K::FN_KW)
        && p.probe(|p| {
            p.bump();
            p.eat(K::L_PAREN) && (p.at(K::R_PAREN) || begins_type(p))
        });
    if written_fn {
        // `fn(int) -> str`: the word is the mistake, and the type is there.
        m.abandon(p);
        name(p, K::UPPER);
        m = p.start();
    }
    let kind = match p.current() {
        K::L_BRACK => list_type(p),
        K::L_BRACE => record_type(p),
        K::L_PAREN => in_parentheses(p),
        _ => return named_type(p, m),
    };
    Some(Read::Node(m.complete(p, kind)))
}

/// `named_type`, after its marker.
fn named_type<S: TokenSource>(p: &mut Parser<S>, m: Marker) -> Option<Read> {
    let read = dotted_name(p, m, Names::OfTypes)?;
    if !(p.at(K::LT) || p.at(K::L_PAREN) || at_dot_brace(p)) {
        return Some(read);
    }
    let m = read.wrap(p);
    if p.at(K::LT) {
        type_args(p);
    }
    if p.at(K::L_PAREN) {
        refinement(p);
    }
    if at_dot_brace(p) {
        type_proj(p);
    }
    Some(Read::Node(m.complete(p, K::NAMED_TYPE)))
}

/// Which names [`dotted_name`] reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Names {
    /// Those of `type_name`: a built-in type's word is one, and the `.` of a
    /// `. {` is none of the name's.
    OfTypes,
    /// Those of `qual_upper`.
    Upper,
}

fn bare_name<S: TokenSource>(p: &mut Parser<S>, names: Names) -> bool {
    let m = p.start();
    let read = dotted_name(p, m, names);
    let begun = read.is_some();
    if let Some(read) = read {
        read.leave(p);
    }
    begun
}

/// A name with the modules before it, after its marker; `None` if none begins
/// here. A module's name is followed by a `.`, the last name is not.
fn dotted_name<S: TokenSource>(p: &mut Parser<S>, m: Marker, names: Names) -> Option<Read> {
    let mut modules = false;
    let consumed = loop {
        // A name that the lexer rejected is consumed already.
        let mut consumed = stood_in(p);
        if !consumed && !modules && names == Names::OfTypes && at_builtin(p) {
            p.bump();
            consumed = true;
        }
        let module = if consumed {
            at_dot(p, names)
        } else if p.at(K::LOWER) {
            p.probe(|p| {
                p.bump();
                at_dot(p, names)
            })
        } else {
            // `_` and a reserved word name no module. They stand for one
            // where the name of the type is there.
            !p.at(K::UPPER)
                && at_name(p)
                && p.probe(|p| {
                    p.bump();
                    p.eat(K::DOT) && p.at(K::UPPER)
                })
        };
        if !module {
            break consumed;
        }
        if !consumed {
            name(p, K::LOWER);
        }
        p.bump();
        modules = true;
    };
    let consumed = consumed || p.eat(K::UPPER);
    if modules {
        if !consumed {
            name(p, K::UPPER);
        }
        return Some(Read::Node(m.complete(p, K::QUAL_UPPER)));
    }
    if consumed {
        return Some(Read::Bare(m));
    }
    // Nothing is consumed. The marker goes before anything is reported, so
    // that an error that stands here is seen.
    m.abandon(p);
    if !at_name(p) {
        expected(p, "a type");
        return None;
    }
    name(p, K::UPPER);
    Some(Read::Bare(p.start()))
}

/// Whether the current token is the `.` after a module's name.
fn at_dot<S: TokenSource>(p: &mut Parser<S>, names: Names) -> bool {
    p.at(K::DOT) && !(names == Names::OfTypes && brace_after_dot(p))
}

/// Whether the current token is a name by its look, right or wrong here.
fn at_name<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let k = p.current();
    matches!(k, K::UPPER | K::UNDERSCORE) || Label::can_cast_kind(k)
}

/// Whether the current token is a word of `builtin`, the same as those of
/// [`crate::ast::Builtin`] (a test compares them).
fn at_builtin<S: TokenSource>(p: &mut Parser<S>) -> bool {
    p.at(K::LOWER)
        && matches!(
            p.current_text(),
            "bool"
                | "int"
                | "decimal"
                | "float"
                | "str"
                | "bytes"
                | "time"
                | "date"
                | "duration"
                | "id"
                | "json"
                | "html"
                | "secret"
                | "map"
                | "stream"
                | "query"
                | "void"
        )
}

/// A list between brackets that takes no `,` after its last element.
const fn strict(close: K, empty: bool) -> List {
    List {
        sep: Sep::Comma,
        close,
        empty,
        trailing: false,
    }
}

/// `type_args`, at its `<`.
fn type_args<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump();
    recover::list(p, strict(K::GT, false), ty);
    expect(p, K::GT);
    m.complete(p, K::TYPE_ARGS);
}

/// `list_type`, at its `[`. Returns the kind of its node, as the two
/// functions after it do.
fn list_type<S: TokenSource>(p: &mut Parser<S>) -> K {
    p.bump();
    ty(p);
    close(p, K::R_BRACK);
    if p.at(K::L_PAREN) {
        refinement(p);
    }
    K::LIST_TYPE
}

/// `record_type`, at its `{`.
fn record_type<S: TokenSource>(p: &mut Parser<S>) -> K {
    let fields = List {
        sep: Sep::Isep,
        close: K::R_BRACE,
        empty: true,
        trailing: true,
    };
    p.bump();
    recover::list(p, fields, field);
    close(p, K::R_BRACE);
    K::RECORD_TYPE
}

/// A type in parentheses or a function type, at its `(`. A `->` after the `)`
/// makes it a function type, and so does anything but one type before it.
fn in_parentheses<S: TokenSource>(p: &mut Parser<S>) -> K {
    let mut types = 0u32;
    let paren = p.current_range();
    p.bump();
    // What the lexer rejected is consumed already, so in `(myType)` the list
    // has no element to read. There is one all the same, and it is wrong.
    let empty = p.at(K::R_PAREN) || p.at_eof();
    let mut failed = empty && p.current_gap().start() != paren.end();
    recover::list(p, strict(K::R_PAREN, true), |p| {
        let read = ty(p);
        types += u32::from(read);
        failed |= !read;
        read
    });
    close(p, K::R_PAREN);
    if !p.at(K::THIN_ARROW) && (types == 1 || failed) {
        return K::TYPE_ATOM;
    }
    if expect(p, K::THIN_ARROW) {
        ty(p);
    }
    K::FN_TYPE
}

/// `refinement`, at its `(`.
fn refinement<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump();
    recover::list(p, strict(K::R_PAREN, false), refine_arg);
    close(p, K::R_PAREN);
    m.complete(p, K::REFINEMENT);
}

const NUMBERS: TokenSet = TokenSet::new(&[K::INT, K::DECIMAL, K::FLOAT, K::DURATION, K::SIZE]);

/// The tokens a `range_spec` can begin with.
const RANGE_FIRST: TokenSet = NUMBERS.with(K::MINUS).with(K::DOT_DOT).with(K::DOT_DOT_LT);

fn refine_arg<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let rejected = stood_in(p);
    if !rejected {
        if p.eat(K::REGEX) {
            return true;
        }
        if p.at_set(RANGE_FIRST) {
            range_spec(p);
            return true;
        }
        if !at_name(p) {
            expected(p, "a range, a `re` literal or a name");
            return false;
        }
    }
    let m = p.start();
    let mut any = name(p, K::LOWER);
    if expect(p, K::COLON) {
        any = true;
        expr::expr(p);
    }
    complete_if(p, any, m, K::REFINE_ARG) || rejected
}

/// `range_spec`, at one of [`RANGE_FIRST`]: one bound at least.
fn range_spec<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    let from = bound(p);
    if !(p.eat(K::DOT_DOT) || p.eat(K::DOT_DOT_LT)) {
        expected(p, "`..` or `..<`");
    } else if !bound(p) && !from {
        expected(p, "a number");
    }
    m.complete(p, K::RANGE_SPEC);
}

/// `bound`, if one begins here.
fn bound<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if !p.at(K::MINUS) {
        let number = p.at_set(NUMBERS);
        if number {
            p.bump();
        }
        return number;
    }
    let m = p.start();
    p.bump();
    if p.at_set(NUMBERS) {
        p.bump();
    } else {
        expected(p, "a number");
    }
    m.complete(p, K::BOUND);
    true
}

/// `type_proj`, where [`at_dot_brace`] has found one.
fn type_proj<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let entries = List {
        sep: Sep::Isep,
        close: K::R_BRACE,
        empty: false,
        trailing: true,
    };
    let m = p.start();
    dot_brace(p);
    recover::list(p, entries, tproj);
    close(p, K::R_BRACE);
    m.complete(p, K::TYPE_PROJ);
    true
}

fn tproj<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    if p.eat(K::DOT_DOT_DOT) {
        ty(p);
        m.complete(p, K::TPROJ);
        return true;
    }
    let labelled = label(p);
    let optional = p.eat(K::QUESTION);
    let projected = at_dot_brace(p) && nested(p, type_proj);
    complete_if(p, optional || projected, m, K::TPROJ) || labelled
}
