//! The declarations of a service (§3.3): routes and groups of them, contexts,
//! jobs, handlers of events, and clients.

use ryo_base::codes;

use super::parts::{dotted_lower, in_braces, named, options, params, path, result, wrong_word};
use super::{NO_VISIBILITY, WITHOUT_VISIBILITY, cached, head, visibility, word};
use crate::kinds::SyntaxKind as K;
use crate::parse::recover::{Sep, bump_error, close, expect, expected, nested, report};
use crate::parse::types::{annotation, qual_upper};
use crate::parse::{Parser, stmt};
use crate::token::{LexContext, TokenSource};

/// `http_verb`: the words that call for a path and have an answer.
const HTTP_VERBS: [K; 5] = [K::GET_KW, K::POST_KW, K::PUT_KW, K::PATCH_KW, K::DELETE_KW];

/// `route_decl`, at its verb.
pub(super) fn route_decl<S: TokenSource>(p: &mut Parser<S>, verb: K) {
    let m = p.start();
    p.bump_remap(verb);
    path(p);
    if p.at(K::L_PAREN) {
        params(p, K::ROUTE_PARAMS, false);
    }
    options(p);
    if p.at(K::FAT_ARROW) {
        if verb == K::WS_KW {
            report(
                p,
                codes::PDC0002,
                "no handler can be named here: a `ws` route needs its own block",
            );
        }
        p.bump();
        // `ws "/" => {}` is that one mistake, and has its block.
        if verb == K::WS_KW && p.at(K::L_BRACE) {
            stmt::block(p);
        } else {
            dotted_lower(p, K::QUAL_LOWER);
        }
    } else if verb == K::WS_KW || p.at(K::L_BRACE) {
        stmt::block(p);
    } else {
        expected(p, "a block or `=>`");
    }
    m.complete(p, K::ROUTE_DECL);
}

/// `group_decl`, at its word. Its body counts one level of nesting.
pub(super) fn group_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::GROUP_KW);
    let outer = p.set_context(LexContext::Path);
    p.eat(K::PATH);
    p.set_context(outer);
    options(p);
    nested(p, |p| in_braces(p, Sep::Seps, false, group_member));
    m.complete(p, K::GROUP_DECL);
}

fn group_member<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if p.at_word(K::CACHED_KW) {
        cached(p);
        return true;
    }
    let mut any = false;
    if visibility(p).is_some() {
        let next = p.probe(|p| {
            p.bump();
            head(p)
        });
        if next.is_some_and(|k| WITHOUT_VISIBILITY.contains(&k)) {
            report(p, codes::PDC0001, NO_VISIBILITY);
            bump_error(p);
            any = true;
        }
    }
    if p.at(K::REQUIRE_KW) {
        stmt::require_stmt(p);
    } else if p.at_word(K::GROUP_KW) {
        group_decl(p);
    } else if let Some(verb) = word(p, &HTTP_VERBS).or_else(|| word(p, &[K::WS_KW])) {
        route_decl(p, verb);
    } else {
        expected(p, "a route, a `group` or a `require`");
        return any;
    }
    true
}

pub(super) fn context_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::CONTEXT_KW);
    named(p, K::LOWER);
    annotation(p);
    stmt::block(p);
    m.complete(p, K::CONTEXT_DECL);
}

pub(super) fn job_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::JOB_KW);
    named(p, K::LOWER);
    params(p, K::PARAMS, false);
    options(p);
    stmt::block(p);
    m.complete(p, K::JOB_DECL);
}

/// `on_decl`: with a name for the event it has a block, without one a `=>`.
pub(super) fn on_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::ON_KW);
    qual_upper(p);
    let bound = p.eat(K::L_PAREN);
    if bound {
        named(p, K::LOWER);
        close(p, K::R_PAREN);
    }
    options(p);
    if bound {
        stmt::block(p);
    } else if p.eat(K::FAT_ARROW) {
        dotted_lower(p, K::QUAL_LOWER);
    } else {
        expected(p, "a name for the event in parentheses, or `=>`");
    }
    m.complete(p, K::ON_DECL);
}

pub(super) fn client_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::CLIENT_KW);
    named(p, K::LOWER);
    options(p);
    in_braces(p, Sep::Seps, false, client_fn);
    m.complete(p, K::CLIENT_DECL);
}

fn client_fn<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if !p.at(K::FN_KW) {
        expected(p, "a function: `fn`");
        return false;
    }
    let m = p.start();
    p.bump();
    named(p, K::LOWER);
    params(p, K::PARAMS, false);
    result(p);
    expect(p, K::EQ);
    let verb = word(p, &HTTP_VERBS);
    match verb {
        Some(verb) => p.bump_remap(verb),
        None => wrong_word(p, "an HTTP verb"),
    }
    // Without a verb a string is a path only if it looks like one. Any other
    // would break the rule of paths too, and that is no second mistake.
    let next = p.current_range().start() as usize;
    if verb.is_some() || p.text()[next..].starts_with("\"/") {
        path(p);
        options(p);
    }
    m.complete(p, K::CLIENT_FN);
    true
}
