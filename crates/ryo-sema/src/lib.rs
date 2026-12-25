//! Packages, names, the type model, the checker, effects and error sets, web and data rules, HIR and the surface (§4 to §10, §12 to §21, §29.3).
//!
//! # Design note (T-SE-01, contract)
//!
//! Two modules are the contract between the checker and everything after it:
//!
//! - [`ty`]: types as written and their identities, the contents of declared
//!   types, signatures, and the questions a type answers by itself.
//! - [`hir`]: the checked program. Headers, bodies as typed trees, the slots
//!   that later tasks fill, a walker, an editor for bodies, a printer and a
//!   verifier.
//!
//! The other modules of this crate produce a [`hir::Program`] or read it.
//! They, and the crates after this one, share three rules:
//!
//! - **An id is the only way to name something.** Ids are dense, follow the
//!   order of the source, and carry no meaning outside of the table, program
//!   or body they are of. Whatever a task finds out about a node goes into a
//!   slot, or into an [`IdMap`](ty::IdMap) beside the body.
//! - **Enums are exhaustive.** A new kind of type or node is a compile error
//!   in each consumer (D-20). Only the enums of mistakes are open.
//! - **Nothing recurses over a tree.** The nesting of the source is bounded
//!   (§1.4), the length of a chain of operators is not.
//!
//! Effects are those of [`ryo_sig`] (D-44): there is no second list here.
//!
//! `hir::fixtures` holds checked programs for the tests of later tasks, as
//! the checker leaves them and completed. Each module says in its own note
//! what was considered and rejected.

#![forbid(unsafe_code)]

pub mod cache;
pub mod calls;
pub mod check;
pub mod data;
pub mod decl;
pub mod diag;
pub mod effects;
pub mod errors;
pub mod hir;
pub mod instance;
pub mod jobs;
pub mod literal;
pub mod names;
pub mod out;
pub mod package;
pub mod sig;
pub mod summary;
pub mod toplevel;
pub mod ty;
pub mod web;
