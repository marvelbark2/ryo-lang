//! Owned by T-IR-06 (Plan formats (contract)).
//!
//! What an image carries for a runtime to execute, as data types and nothing
//! else. The checker makes some of these values, lowering makes the others,
//! `ryo-ir` writes them into an image and reads them back, and the runtimes
//! for codecs, data, web, jobs and outbound calls execute them.
//!
//! The crate stands on `ryo-base` alone, so that a runtime can execute a plan
//! without knowing the image (`ryo-ir`), and the checker can make one without
//! knowing a runtime. It holds no byte format: that is `ryo_ir::plan`'s.

#![forbid(unsafe_code)]

pub mod client;
pub mod codec;
pub mod env;
pub mod examples;
pub mod id;
pub mod literal;
pub mod markup;
pub mod plans;
pub mod route;
pub mod statement;
pub mod table;
pub mod text;
pub mod topic;
pub mod work;
