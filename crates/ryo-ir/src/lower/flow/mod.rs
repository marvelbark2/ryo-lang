//! Control flow: blocks and branches, conditions, patterns, loops, assignment,
//! and the ways out of all of them.
//!
//! | Module | Has |
//! |---|---|
//! | `block` | blocks, `let` and `var`, `if` |
//! | `cond` | conditions, and what branches to find a value: `&&`, `??`, `?.`, `in`, `is` |
//! | `pattern` | the tests of a pattern, and its names |
//! | `choose` | `match`, and the arms of a `catch` |
//! | `loops` | `for` and `while` |
//! | `exits` | `return`, `break` and `continue` |
//! | `assign` | places, and what changes them |
//!
//! # Scopes
//!
//! A block, a loop, an arm and a condition each have the names that are declared
//! in them. What such a name holds is on the stack of what is full
//! ([`super::expr::frame`]), and so ends where the scope is left, on whatever
//! way. Nobody has to list the names for that: what deferred code wants of a
//! scope is its variables, and each of them has an entry of its own there. The
//! outermost block of a function is no such scope: its names stay until all that
//! is deferred has run.
//!
//! # For who has only a [`Cx`]
//!
//! [`condition`] lowers a condition on a list of its own. What is a part of a
//! node that is lowered here asks its [`Fx`](super::expr::work::Fx) instead, and
//! costs no stack.
//!
//! ## Alternatives rejected
//!
//! - **A graph of its own**, turned into blocks later: the builder has one, and
//!   checks it.
//! - **A call for each scope that is left, with its names**: at `n` ways out of a
//!   scope that is `n` pieces of code, and of most names nobody wants to know.

pub(in crate::lower) mod assign;
pub(in crate::lower) mod block;
pub(in crate::lower) mod choose;
pub(in crate::lower) mod cond;
pub(in crate::lower) mod exits;
pub(in crate::lower) mod loops;
pub(in crate::lower) mod pattern;

pub use cond::Failed;
pub use exits::Loop;

use super::Cx;
use super::expr::work::{Job, run};
use crate::lir::id::BlockId;
use ryo_sema::hir::ExprId;

/// Lowers a condition, which goes to `yes` or to `no`. The caller starts both.
///
/// What was full before is full in both. In `yes` the names of an `is` stand for
/// what they have found, and what they hold is full as well: so the caller takes
/// a [`mark`](Cx::mark) before, begins with `yes`, and
/// [settles](Cx::settle) it there. In `no` nothing more is full than at that mark
/// ([`Cx::set_height`]).
pub fn condition(cx: &mut Cx<'_, '_, '_>, expr: ExprId, yes: BlockId, no: BlockId) {
    run(cx, Job::Condition { expr, yes, no });
}
