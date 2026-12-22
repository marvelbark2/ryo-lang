//! Programs, declarations and types (§3.2 to §3.4), read by
//! `ryo_syntax::parse::decl` and `ryo_syntax::parse::types`.
//!
//! Each test names the rule it checks and holds the whole tree or the rule.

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
