//! Expressions (§3.6, §3.9, §3.10). Owned by T-FE-04 (Parser: statements,
//! expressions and patterns).
//!
//! The functions here keep the laws of [`super::recover`].
//!
//! # Heads (§3.9(3))
//!
//! In a head, outside every bracket opened in it, a `{` ends the innermost
//! head and begins its body, whatever stands before it. So an operand, the
//! handler of a `catch` and a pattern after `is` cannot begin with `{` there:
//! each is missing, which is reported at the `{`, and the `{` is still the
//! body. In parentheses all of them can.
//!
//! # A missing operand
//!
//! Where an operand (or the pattern after `is`) is missing, that is reported,
//! the nodes are completed, and the whole expression ends there: no level of
//! precedence reads the next token as an operator, nor as a `catch`. In
//! `<p>{a</p>` the `/` is then the one mistake.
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

use super::Parser;
use super::recover::unlanded::{Missing, unlanded};
use crate::token::TokenSource;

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
    unlanded(p, Missing::Expr)
}

/// `coalesce` (§3.6): an expression that is no lambda and has no `catch` of
/// its own, so a `=`, a `=>` or a `catch` after it is the caller's. Otherwise
/// as [`expr`].
pub fn coalesce<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::Coalesce)
}

/// `record_lit` (§3.6), at its `{`; the caller has decided that it is one
/// (§3.9(1)). It reads no suffix after its `}`, so a `{` there is the
/// caller's. Counts no level: its values are read by [`expr`].
pub fn record_lit<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::Record)
}

/// A string, `sql` or `sh` literal with holes, at its opening token: the
/// nodes `TEMPLATE` and `TEMPLATE_HOLE`. A literal without a hole is one
/// token, which the caller consumes itself.
///
/// Where a string may have no holes (§3.3(5), §3.8) the caller reports that
/// at the opening token, and then calls this inside an `ERROR` node. Counts
/// no level: its holes are read by [`expr`].
pub fn template<S: TokenSource>(p: &mut Parser<S>) -> bool {
    unlanded(p, Missing::Template)
}
