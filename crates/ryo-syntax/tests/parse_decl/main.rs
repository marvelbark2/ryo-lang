//! Programs, declarations and types (§3.2 to §3.4), read by
//! `ryo_syntax::parse::decl` and `ryo_syntax::parse::types`.
//!
//! Each test names the rule it checks and holds the final tree or the final
//! rule. Where a text needs an expression or a block, `common::check` leaves
//! out what another part of the grammar has not landed yet, so nothing here
//! changes when it does.

#![forbid(unsafe_code)]

#[path = "../common/mod.rs"]
mod common;

mod code;
mod data;
mod limits;
mod names;
mod programs;
mod recovery;
mod refinements;
mod serve;
mod shared;
mod support;
mod types;
