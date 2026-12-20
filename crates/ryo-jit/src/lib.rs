//! The Cranelift back end for LIR (plan ch. 4.6, phase 7).

//! `unsafe` code is permitted in this crate (plan ch. 4.5); each block carries a `// SAFETY:` comment.

pub mod codegen;
pub mod link;
pub mod suspend;
pub mod tier;
