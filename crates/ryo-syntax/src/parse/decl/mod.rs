//! Programs and declarations (§3.2, §3.3). Owned by T-FE-03 (Parser:
//! programs and declarations).
//!
//! # Words before a declaration
//!
//! - The position of `cached` (§2.5) is the first word of an item, after
//!   `pub` and `private` too, and the first word of a member of a `group`. A
//!   client's function and what follows its `=` are no such position.
//! - `pub` or `private` breaks §3.3(1) where a word that begins one of the
//!   declarations that take neither follows it, in a `group` too. Where no
//!   declaration follows it, the text fits no production, and nothing is
//!   said about the word itself.
//! - A `///` comment before a member of a `group` or a client's function
//!   makes no `DOC`: neither is an item (§2.3(2)).
//! - In the body of a type or a table a word with a `:` after it (in a type
//!   `?` too) is a member's name, `require` included. Otherwise `require`
//!   begins an invariant.
//!
//! # Lists
//!
//! At least one element: the names of a `use`, type parameters, the cases of
//! an enum, the parameters in the parentheses of a case, the columns of an
//! `index` or `unique`. Every other list of §3.3 may be empty. No separator
//! after the last element: type parameters, `index`, `unique`.
//!
//! The members of a `group` and the functions of a client are separated as
//! items are ([`Sep::Seps`]).
//!
//! # Design note
//!
//! The functions follow the productions: this module has the program, the
//! item and the declarations of code (`use`, `let`, `fn`, `test`), `data`
//! those of data, `serve` those of a service, and `parts` what they share.
//!
//! **One word decides the declaration.** `head` compares the first token,
//! or the one after `pub` or `private`, with the words that begin one, and
//! the word is final: `get` at the start of an item is a route, whatever
//! follows it. Nothing else is looked at, no table of names, no later token.
//! The parser looks one token further in three places only: at a word that
//! may be a member's name (is there a `:`?), at `pub` in a `group`, and at
//! `cached`. Types look at two at most ([`super::types`]). So reading is
//! linear, and nothing is read twice but those tokens.
//!
//! **A missing token is read past, a missing part ends the declaration.**
//! After a name, a `:` or a closing token that is not there, the rest of the
//! header is read, and its one report stands. A type after a missing `:` is
//! read only if it begins with a name, for a bracket there is as likely to
//! begin something else, and a word that stands before the `:` is put aside.
//! Where a type, an expression or a body is missing the functions after it
//! find the same token, are silent, and leave it; the list that holds the
//! declaration skips to the end of the line. A word that is rejected as a
//! whole (`cached`) is skipped with its declaration, so that nothing in it is
//! judged.
//!
//! **What the tree keeps.** `pub` on a route, and the handler of a `ws`
//! route, stay where their accessors look for them: the text is wrong there,
//! not the tree. In a `group` a `pub` has no accessor, so it stands in an
//! `ERROR` node, as every token does that no production has.
//!
//! **Allocation.** None here: a declaration is markers and tokens in the
//! core's buffers. A report allocates its message.
//!
//! ## Rejected alternatives
//!
//! - **Collecting the names of the types first**, as the 0.1 parser did, to
//!   decide how a text is read. §3.9 needs no such table, and with one a
//!   declaration could change how another file is parsed.
//! - **Options as attributes that the parser knows**, in any order and each
//!   once, as in 0.1. They are one record literal now, so the keys and
//!   whether one is repeated are the checker's.
//! - **A table of declarations** (word, header parts, body) run by one loop.
//!   The headers differ in nearly every part, so the table would be a second
//!   grammar notation with exceptions; a function for each production can be
//!   compared with the production.
//! - **Skipping to the next header word after a mistake.** Every header word
//!   is also a name, so `type: str` in a broken body would begin a
//!   declaration. The end of the line, outside the brackets, is certain.

mod data;
mod parts;
mod serve;

use ryo_base::{FileId, codes};

use self::parts::{dotted_lower, named, named_either, params, plain_string, result, type_params};
use super::recover::{self, List, Sep, close, expect, expected, name, report, skip};
use super::types::{annotation, at_dot_brace, dot_brace};
use super::{Parse, Parser, expr, stmt};
use crate::kinds::{SyntaxKind as K, TokenSet};
use crate::lex::Lexer;
use crate::token::{LexContext, TokenSource};

/// Parses `text` as the declarations of one file (§3.2); its diagnostics are
/// in `file`. The tree always holds the whole text.
///
/// This is the entry for every reader of declarations: the driver for a
/// source file, and the readers of the signature manifest for text of their
/// own, such as a signature with the body `{}`.
#[must_use]
pub fn parse(text: &str, file: FileId) -> Parse {
    let mut p = Parser::new(Lexer::new(text), file, recover::CONFIG);
    program(&mut p);
    p.finish()
}

/// `program` (§3.2) with the `EOF` after it, which can carry an error of the
/// lexer: the whole text, as the one root of the tree.
///
/// No marker but the root's, and no checkpoint, is open from one item to the
/// next, so that the core can build each item as it ends.
pub fn program<S: TokenSource>(p: &mut Parser<S>) {
    let root = p.start();
    let items = List {
        sep: Sep::Seps,
        close: K::EOF,
        empty: true,
        trailing: true,
    };
    recover::list(p, items, item);
    p.bump();
    root.complete(p, K::PROGRAM);
}

/// The words that begin a declaration which takes `pub` and `private`
/// (§3.3(1)).
const WITH_VISIBILITY: [K; 9] = [
    K::LET_KW,
    K::FN_KW,
    K::TYPE_KW,
    K::ENUM_KW,
    K::ERROR_KW,
    K::TABLE_KW,
    K::CONTEXT_KW,
    K::JOB_KW,
    K::CLIENT_KW,
];

/// The words that begin one of the other declarations.
const WITHOUT_VISIBILITY: [K; 10] = [
    K::USE_KW,
    K::GET_KW,
    K::POST_KW,
    K::PUT_KW,
    K::PATCH_KW,
    K::DELETE_KW,
    K::WS_KW,
    K::GROUP_KW,
    K::ON_KW,
    K::TEST_KW,
];

/// The one of `words` that stands here, if any does.
fn word<S: TokenSource>(p: &mut Parser<S>, words: &[K]) -> Option<K> {
    words.iter().copied().find(|&k| p.at_word(k))
}

/// The word that begins a declaration here, if one does.
fn head<S: TokenSource>(p: &mut Parser<S>) -> Option<K> {
    word(p, &WITH_VISIBILITY).or_else(|| word(p, &WITHOUT_VISIBILITY))
}

/// The `pub` or `private` that stands here, if one does.
fn visibility<S: TokenSource>(p: &mut Parser<S>) -> Option<K> {
    word(p, &[K::PUB_KW, K::PRIVATE_KW])
}

const NO_VISIBILITY: &str = "this declaration takes no `pub` or `private`";

/// `item` (§3.2).
fn item<S: TokenSource>(p: &mut Parser<S>) -> bool {
    let visible = visibility(p);
    let mut declared = head(p);
    if visible.is_none() && declared.is_none() && !p.at_word(K::CACHED_KW) {
        expected(p, "a declaration");
        return false;
    }
    let m = p.start();
    p.bump_docs();
    if let Some(visible) = visible {
        let at = p.current_range();
        p.bump_remap(visible);
        declared = head(p);
        if declared.is_some_and(|k| WITHOUT_VISIBILITY.contains(&k)) {
            p.error_at(codes::PDC0001, at, NO_VISIBILITY);
        }
    }
    if let Some(head) = declared {
        declaration(p, head);
    } else if p.at_word(K::CACHED_KW) {
        cached(p);
    } else {
        expected(p, "a declaration after `pub` or `private`");
    }
    m.complete(p, K::ITEM);
    true
}

/// Reports the word `cached` in its position, and skips its declaration.
fn cached<S: TokenSource>(p: &mut Parser<S>) {
    let message = "`cached` is reserved for a later release (1.2)";
    report(p, codes::PAR0006, message);
    let of_type = p.probe(|p| {
        p.bump();
        p.at_word(K::TYPE_KW)
    });
    let outer = p.context();
    if of_type {
        // This declaration can end in a `>`. Read in `Code` that would be a
        // comparison, which goes on in the next line.
        p.set_context(LexContext::Type);
    }
    skip(p, TokenSet::EMPTY);
    p.set_context(outer);
}

/// The declaration that begins with `head`, the word that stands here.
fn declaration<S: TokenSource>(p: &mut Parser<S>, head: K) {
    match head {
        K::USE_KW => use_decl(p),
        K::LET_KW => let_decl(p),
        K::FN_KW => fn_decl(p),
        K::TYPE_KW => data::type_decl(p),
        K::ENUM_KW => data::enum_decl(p),
        K::ERROR_KW => data::error_decl(p),
        K::TABLE_KW => data::table_decl(p),
        K::GROUP_KW => serve::group_decl(p),
        K::CONTEXT_KW => serve::context_decl(p),
        K::JOB_KW => serve::job_decl(p),
        K::ON_KW => serve::on_decl(p),
        K::CLIENT_KW => serve::client_decl(p),
        K::TEST_KW => test_decl(p),
        verb => serve::route_decl(p, verb),
    }
}

fn use_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::USE_KW);
    dotted_lower(p, K::MODULE_PATH);
    if at_dot_brace(p) {
        let names = List {
            sep: Sep::Comma,
            close: K::R_BRACE,
            empty: false,
            trailing: true,
        };
        dot_brace(p);
        recover::list(p, names, |p| p.eat(K::UPPER) || name(p, K::LOWER));
        close(p, K::R_BRACE);
    }
    m.complete(p, K::USE_DECL);
}

fn let_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::LET_KW);
    named(p, K::LOWER);
    if p.at(K::COLON) {
        annotation(p);
    }
    if expect(p, K::EQ) {
        expr::expr(p);
    }
    m.complete(p, K::LET_DECL);
}

fn fn_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::FN_KW);
    // An `UPPER` names a component (§3.3(2)).
    let component = named_either(p);
    type_params(p);
    params(p, K::PARAMS, false);
    result(p);
    if component {
        stmt::component_body(p);
    } else {
        stmt::block(p);
    }
    m.complete(p, K::FN_DECL);
}

fn test_decl<S: TokenSource>(p: &mut Parser<S>) {
    let m = p.start();
    p.bump_remap(K::TEST_KW);
    plain_string(p);
    stmt::block(p);
    m.complete(p, K::TEST_DECL);
}
