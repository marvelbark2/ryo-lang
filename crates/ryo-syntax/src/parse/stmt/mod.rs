//! Blocks and statements (§3.5). Owned by T-FE-04 (Parser: statements,
//! expressions and patterns).
//!
//! The functions here keep the laws of [`super::recover`]. Where a statement
//! ends (§2.9) is decided by the parser core, not here.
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
//! # Bindings
//!
//! At least one name in braces or brackets. In brackets no `,` after the
//! last, and a `...` only after a name and a `,`. A `var` takes a name alone.

use super::Parser;
use super::recover::unlanded::{Missing, unlanded};
use crate::token::TokenSource;

/// `block` (§3.5), at its `{`; it may be empty. What follows its `}` is the
/// caller's.
///
/// Counts no level of nesting: a block is an operand, whose [`super::expr`]
/// has counted, or the body of a statement that counts for it.
pub fn block<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::Block)
}

/// The `block` that is the body of a component, a function whose name begins
/// with a capital letter: as [`block`], and the word `state` may not begin a
/// statement directly in it (§2.5).
pub fn component_body<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::Block)
}

/// `for_stmt` (§3.5), at its `for`, to the `}` of its block. In a hole of
/// markup the `}` of the hole is the caller's. Counts one level of nesting.
pub fn for_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::For)
}

/// `require_stmt` (§3.5), at its `require`. The `invariant` of a type or a
/// table (§3.3) is another production, which takes a string after `else`.
pub fn require_stmt<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::Require)
}
