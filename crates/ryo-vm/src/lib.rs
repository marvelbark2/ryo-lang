//! The LIR interpreter (plan ch. 4.6).

//! `unsafe` code is permitted in this crate (plan ch. 4.5); each block carries a `// SAFETY:` comment.

pub mod closure;
pub mod frame;
pub mod interp;
pub mod native;
pub mod shadow;
