//! `throw`, `catch`, `require` and `defer`: what fails, and what runs then.
//!
//! Errors, faults and signals unwind by one mechanism: the table of handlers of a
//! function. No instruction enters a handler or leaves one. Each that can fail has
//! the one that was named last when it was written
//! ([`Cx::guard`](super::Cx::guard)), whatever block it is in. So whoever begins a
//! handler names the one before it again as soon as what it is for is written, and
//! for all code beside it that is written in the meantime.
//!
//! The rest of lowering calls the functions here at the places named below, and
//! knows nothing of handlers. In turn they lower what is in their nodes with the
//! [`Fx`](super::expr::work::Fx) that they are given, so that no depth of them
//! costs native stack.
//!
//! | Function | Is called |
//! |---|---|
//! | [`begin`] | first in each function, when its parameters are in `locals` |
//! | [`body`] | for the body of a function that defers something |
//! | [`before`] | before each statement of the outermost block of a body, and before its value |
//! | [`keep`] | when a `var` has its first value |
//! | [`throw`], [`catch`](fn@catch), [`require`], [`defer`](fn@defer) | for these nodes |
//! | [`require_of_table`] | for a line of a table that says `require`, by whoever lowers statements |
//!
//! Nothing is called where a scope or a function is left. What has to be done
//! there is on the stack of what is full
//! ([`Held`](super::expr::frame::Held)), and the ways out are made from that
//! ([`super::flow::exits`]): the marks of the `catch`es that are left, the
//! variables that deferred code names, and the deferred code itself. A `break` or
//! `continue` runs no deferred code, since a `defer` belongs to the function or
//! lambda (§9.6).
//!
//! | Module | Has |
//! |---|---|
//! | `thrown` | `throw`, `require`, and what they throw |
//! | `catch` | the handler of a `catch` |
//! | `savepoint` | which `catch` is a savepoint |
//! | `plan` | where the `defer`s of a function stand, and what they name |
//! | `defer` | their code |
//!
//! ## Alternatives rejected
//!
//! - **A result for each call**, tested behind it: the way without a failure would
//!   pay for the other one, and a fault or a signal would still need a second
//!   mechanism.
//! - **Signals by a path of their own**: deferred code runs for them as well
//!   (§9.6(1)), so each function would have a third copy of it.
//! - **A call at the end of each scope, with its names**, which this module had
//!   before: at `n` ways out of a scope it would write `n` stores of one variable.

mod catch;
mod defer;
mod plan;
mod savepoint;
mod thrown;

pub(in crate::lower) use catch::catch;
pub use defer::Defers;
pub(in crate::lower) use defer::{before, begin, body, defer, keep};
pub(in crate::lower) use savepoint::Savepoints;
pub use thrown::require_of_table;
pub(in crate::lower) use thrown::{require, throw};
