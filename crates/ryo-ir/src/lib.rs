//! LIR, lowering, the verifier, passes, plans, and the program image (plan ch. 4.4).

#![forbid(unsafe_code)]

pub mod build;
pub mod image;
pub mod lir;
pub mod lower;
pub mod opt;
pub mod plan;
pub mod text;
pub mod verify;
