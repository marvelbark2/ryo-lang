//! The laws of `ryo_syntax::parse::recover`, checked for every function that
//! one part of the grammar calls in another, and the functions the parts
//! share.
//!
//! The tables hold before a part has landed and after it. They are not where
//! a part tests its grammar: a text is here only to say where a function
//! begins, ends and fails.

#![forbid(unsafe_code)]

#[path = "../common/mod.rs"]
mod common;

mod laws;
mod shared;
