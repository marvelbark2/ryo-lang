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

use ryo_base::FileId;

use super::recover::unlanded::{Missing, unlanded};
use super::recover::{self, List, Sep};
use super::{Parse, Parser};
use crate::kinds::SyntaxKind as K;
use crate::lex::Lexer;
use crate::token::TokenSource;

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
    recover::list(p, items, |p| unlanded(p, Missing::Item));
    p.bump();
    root.complete(p, K::PROGRAM);
}
