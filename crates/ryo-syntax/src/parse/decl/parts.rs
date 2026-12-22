//! The parts that several declarations share: parameters, options, paths,
//! qualified names and strings without holes.

use ryo_base::codes;

use crate::kinds::SyntaxKind as K;
use crate::parse::recover::{
    self, List, Sep, apart, bump_error, close, expect, expected, name, report, stood_in,
};
use crate::parse::types::{annotation, at_dot_brace, complete_if, default, ty};
use crate::parse::{Parser, expr};
use crate::token::{LexContext, TokenSource};

/// The name that must stand here, as [`name`] reads it. If the lexer rejected
/// it, it is consumed already, and a word after it that the header goes on
/// with (`as`, `with`, `key`) is not the name.
pub(super) fn named<S: TokenSource>(p: &mut Parser<S>, kind: K) {
    if !stood_in(p) {
        name(p, kind);
    }
}

/// The name that must stand here, a `LOWER` or an `UPPER`. Returns whether it
/// is an `UPPER`.
pub(super) fn named_either<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let upper = !stood_in(p) && p.eat(K::UPPER);
    if !upper {
        named(p, K::LOWER);
    }
    upper
}

/// The type parameters after a name, if there are any. They are read as a
/// type is, their `<` and `>` included.
pub(super) fn type_params<S: TokenSource>(p: &mut Parser<S>) {
    if !p.at(K::LT) {
        return;
    }
    let params = List {
        sep: Sep::Comma,
        close: K::GT,
        empty: false,
        trailing: false,
    };
    let outer = p.set_context(LexContext::Type);
    let m = p.start();
    p.bump();
    recover::list(p, params, |p| name(p, K::UPPER));
    expect(p, K::GT);
    m.complete(p, K::TYPE_PARAMS);
    p.set_context(outer);
}

/// The parentheses of a declaration and the parameters in them, which are a
/// node of `kind`: `PARAMS`, or `ROUTE_PARAMS`, whose parameters may have a
/// source. Where there is no parameter there is no node; `needed` says that
/// this is a mistake.
pub(super) fn params<S: TokenSource>(p: &mut Parser<S>, kind: K, needed: bool) {
    let list = List {
        sep: Sep::Comma,
        close: K::R_PAREN,
        empty: true,
        trailing: true,
    };
    if !expect(p, K::L_PAREN) {
        return;
    }
    let m = p.start();
    let mut any = stood_in(p);
    let first = p.current_range().start();
    recover::list(p, list, |p| param(p, kind == K::ROUTE_PARAMS));
    any |= p.current_range().start() != first;
    complete_if(p, any, m, kind);
    if needed && !any {
        expected(p, "a parameter");
    }
    close(p, K::R_PAREN);
}

/// One parameter, of a route if `routed`.
fn param<S: TokenSource>(p: &mut Parser<S>, routed: bool) -> bool {
    let m = p.start();
    let mut any = name(p, K::LOWER);
    any |= annotation(p);
    if routed && p.eat(K::IN_KW) {
        any = true;
        expr::coalesce(p);
    }
    any |= default(p);
    let kind = if routed { K::ROUTE_PARAM } else { K::PARAM };
    complete_if(p, any, m, kind)
}

/// The `->` and the type after it, if there is one.
pub(super) fn result<S: TokenSource>(p: &mut Parser<S>) {
    if p.eat(K::THIN_ARROW) {
        ty(p);
    }
}

/// `options` (§3.3), if they stand here.
pub(super) fn options<S: TokenSource>(p: &mut Parser<S>) {
    if p.at_word(K::WITH_KW) {
        let m = p.start();
        p.bump_remap(K::WITH_KW);
        expr::record_lit(p);
        m.complete(p, K::OPTIONS);
    }
}

/// The path after a verb. A `"` begins one only in [`LexContext::Path`], so
/// that is set before anything looks at it.
pub(super) fn path<S: TokenSource>(p: &mut Parser<S>) {
    let outer = p.set_context(LexContext::Path);
    expect(p, K::PATH);
    p.set_context(outer);
}

/// Names joined by `.`, each a `LOWER`, as a node of `kind`: a module's path,
/// or a function with the module before it. The `.` of a `. {` is not theirs.
pub(super) fn dotted_lower<S: TokenSource>(p: &mut Parser<S>, kind: K) {
    let m = p.start();
    let mut any = stood_in(p) || name(p, K::LOWER);
    while p.at(K::DOT) && !at_dot_brace(p) {
        any = true;
        p.bump();
        named(p, K::LOWER);
    }
    complete_if(p, any, m, kind);
}

/// Reports that `what`, one of a few words, was expected here. Another word
/// in its place is put aside, so that what follows it is read.
pub(super) fn wrong_word<S: TokenSource>(p: &mut Parser<S>, what: &str) {
    expected(p, what);
    if p.at(K::LOWER) {
        bump_error(p);
    }
}

/// A string that may have no holes (§3.3(5)).
pub(super) fn plain_string<S: TokenSource>(p: &mut Parser<S>) {
    if !p.at(K::STRING_START) {
        expect(p, K::STRING);
        return;
    }
    apart(p);
    report(p, codes::PAR0008, "this string may have no holes");
    let m = p.start();
    expr::template(p);
    m.complete(p, K::ERROR);
}

/// A body in braces: elements read by `element` and separated by `sep`, one
/// at least if `needed`.
pub(super) fn in_braces<S: TokenSource>(
    p: &mut Parser<S>,
    sep: Sep,
    needed: bool,
    element: impl FnMut(&mut Parser<S>) -> bool,
) -> bool {
    let list = List {
        sep,
        close: K::R_BRACE,
        empty: !needed,
        trailing: true,
    };
    if !expect(p, K::L_BRACE) {
        return false;
    }
    recover::list(p, list, element);
    close(p, K::R_BRACE);
    true
}
