//! The LIR interpreter (plan ch. 4.6): the reference executor of a program.
//!
//! [`interp`] has the loop and what it asks of its task, [`frame`] the memory
//! of its frames, which the native tier shares. [`backend`] runs a program on
//! the tasks of `ryo-rt`.
//!
//! `unsafe` code is permitted in this crate (plan ch. 4.5); each block carries a `// SAFETY:` comment.

pub mod backend;
pub mod closure;
pub mod frame;
pub mod interp;
pub mod native;
pub mod shadow;
