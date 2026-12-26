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
//! A block, a loop, an arm and a condition each open a scope, which has the names
//! that are declared in it. Where one is left with its names still there, on
//! whatever way, [`end_scope`](super::fail::end_scope) is told which they are,
//! before what they hold is released. The outermost block of a function is no
//! such scope: its names stay until [`leave`](super::fail::leave) has run.
//!
//! # For `lower::fail`
//!
//! [`condition`] and [`arms`]. *Interim:* their signatures are fixed here.
//!
//! ## Alternatives rejected
//!
//! - **A graph of its own**, turned into blocks later: the builder has one, and
//!   checks it.

pub(in crate::lower) mod assign;
pub(in crate::lower) mod block;
pub(in crate::lower) mod choose;
pub(in crate::lower) mod cond;
pub(in crate::lower) mod exits;
pub(in crate::lower) mod loops;
pub(in crate::lower) mod pattern;

pub(in crate::lower) use choose::Caught;
pub use cond::Failed;
pub use exits::Loop;

use super::expr::work::{Job, run};
use super::{Cx, fail};
use crate::lir::id::{BlockId, Reg};
use ryo_sema::hir::{Arm, ExprId, LocalId};

impl Cx<'_, '_, '_> {
    /// Leaves names behind, while what they hold is still there.
    fn end_scope(&mut self, locals: &[LocalId]) {
        debug_assert!(
            locals.iter().all(|&local| self.is_there(local)),
            "a scope is left with a name that has no value here"
        );
        fail::end_scope(self, locals);
    }
}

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

/// Tries the arms of a `catch` with an error, which is in a register of type
/// `Error`.
///
/// The value of the arm that is chosen goes to `into`, if there is one, and the
/// code goes on behind; `into` is empty before, and is not
/// [kept](Cx::keep) yet. If no arm matches, it goes to `none`, which the caller
/// starts. The error is full on both ways, and the caller's to give back.
///
/// An arm for `Fault` matches no error, and is passed over: a fault is no value of
/// the type `Error`.
pub fn arms<'p>(
    cx: &mut Cx<'_, '_, 'p>,
    error: Reg,
    arms: &'p [Arm],
    into: Option<Reg>,
    none: BlockId,
) {
    run(
        cx,
        Job::Arms(Caught {
            error,
            arms,
            into,
            none,
        }),
    );
}
