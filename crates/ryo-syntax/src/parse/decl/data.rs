//! The declarations of data (§3.3): types, enums, errors and tables.

use super::parts::{in_braces, named, named_either, params, plain_string, type_params, wrong_word};
use super::word;
use crate::kinds::{SyntaxKind as K, TokenSet};
use crate::parse::recover::{self, List, Sep, close, expect, expected, label, name};
use crate::parse::types::{annotation, complete_if, default, field, ty};
use crate::parse::{Parser, expr};
use crate::token::TokenSource;

pub(super) fn type_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::TYPE_KW);
    named(p, K::UPPER);
    type_params(p);
    if p.at(K::L_BRACE) {
        let body = p.start();
        in_braces(p, Sep::Isep, false, type_member);
        body.complete(p, K::RECORD_BODY);
    } else if p.eat(K::EQ) {
        ty(p);
    } else {
        expected(p, "`{` or `=`");
    }
    m.complete(p, K::TYPE_DECL);
}

fn type_member<S: TokenSource>(p: &mut Parser<S>) -> bool {
    if p.at(K::DOT_DOT_DOT) {
        let m = p.start();
        p.bump();
        ty(p);
        m.complete(p, K::SPREAD);
        true
    } else if p.at(K::REQUIRE_KW) && !before(p, OF_FIELD) {
        invariant(p);
        true
    } else {
        field(p)
    }
}

/// What makes the word before it the name of a field.
const OF_FIELD: TokenSet = TokenSet::new(&[K::COLON, K::QUESTION]);

/// What makes the word before it the name of a column.
const OF_COLUMN: TokenSet = TokenSet::new(&[K::COLON]);

/// Whether a token of `next` follows the current one. It decides whether a
/// word that can begin a member of another form is a name (§3.9(9)).
fn before<S: TokenSource>(p: &mut Parser<S>, next: TokenSet) -> bool {
    p.probe(|p| {
        p.bump();
        p.at_set(next)
    })
}

/// `invariant`, at its `require`.
fn invariant<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump();
    expr::expr(p);
    if expect(p, K::ELSE_KW) {
        plain_string(p);
    }
    m.complete(p, K::INVARIANT);
}

pub(super) fn enum_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::ENUM_KW);
    named(p, K::UPPER);
    type_params(p);
    in_braces(p, Sep::Isep, true, |p| {
        let m = p.start();
        let mut any = name(p, K::LOWER);
        if p.at(K::L_PAREN) {
            any = true;
            params(p, K::PARAMS, true);
        }
        complete_if(p, any, m, K::CASE)
    });
    m.complete(p, K::ENUM_DECL);
}

pub(super) fn error_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::ERROR_KW);
    named(p, K::UPPER);
    if p.at(K::L_PAREN) {
        params(p, K::PARAMS, false);
    }
    // Whether the status is one is the checker's question (§3.3(3)).
    if expect(p, K::THIN_ARROW) {
        expect(p, K::INT);
    }
    m.complete(p, K::ERROR_DECL);
}

pub(super) fn table_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::TABLE_KW);
    named(p, K::UPPER);
    stored_name(p);
    in_braces(p, Sep::Isep, false, table_member);
    m.complete(p, K::TABLE_DECL);
}

/// The word `as` and the string after it, if they stand here.
fn stored_name<S: TokenSource>(p: &mut Parser<S>) {
    if p.at_word(K::AS_KW) {
        p.bump_remap(K::AS_KW);
        plain_string(p);
    }
}

fn table_member<S: TokenSource>(p: &mut Parser<S>) -> bool {
    const WORDS: [K; 4] = [K::INDEX_KW, K::UNIQUE_KW, K::POLICY_KW, K::REQUIRE_KW];
    let Some(word) = word(p, &WORDS).filter(|_| !before(p, OF_COLUMN)) else {
        return column(p);
    };
    match word {
        K::REQUIRE_KW => invariant(p),
        K::POLICY_KW => policy_decl(p),
        K::INDEX_KW => columns(p, word, K::INDEX_DECL),
        _ => columns(p, word, K::UNIQUE_DECL),
    }
    true
}

fn column<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let m = p.start();
    let mut any = label(p);
    any |= annotation(p);
    any |= default(p);
    while column_mod(p) {
        any = true;
    }
    complete_if(p, any, m, K::COLUMN)
}

/// `column_mod`, if one stands here.
fn column_mod<S: TokenSource>(p: &mut Parser<S>) -> bool {
    const WORDS: [K; 5] = [K::KEY_KW, K::UNIQUE_KW, K::CASCADE_KW, K::AS_KW, K::VIA_KW];
    let Some(word) = word(p, &WORDS) else {
        return false;
    };
    let m = p.start();
    match word {
        K::AS_KW => stored_name(p),
        K::VIA_KW => {
            p.bump_remap(word);
            named_either(p);
        }
        _ => {
            m.abandon(p);
            p.bump_remap(word);
            return true;
        }
    }
    m.complete(p, K::COLUMN_MOD);
    true
}

/// The word `index` or `unique` with the columns after it.
fn columns<S: TokenSource>(p: &mut Parser<S>, word: K, kind: K) {
    let columns = List {
        sep: Sep::Comma,
        close: K::R_PAREN,
        empty: false,
        trailing: false,
    };
    let m = p.start();
    p.bump_remap(word);
    if expect(p, K::L_PAREN) {
        recover::list(p, columns, |p| name(p, K::LOWER));
        close(p, K::R_PAREN);
    }
    m.complete(p, kind);
}

fn policy_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::POLICY_KW);
    if p.at(K::LOWER) && matches!(p.current_text(), "read" | "write" | "create") {
        p.bump();
    } else {
        wrong_word(p, "`read`, `write` or `create`");
    }
    if expect(p, K::EQ) {
        expr::expr(p);
    }
    m.complete(p, K::POLICY_DECL);
}
