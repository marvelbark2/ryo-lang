//! The native functions of §26 and the prelude written in Ryo.
//!
//! The signature manifest that describes them is the crate `ryo-sig`.

#![forbid(unsafe_code)]

pub mod bind;
pub mod block;
pub mod coll;
pub mod crypto;
pub mod identity;
pub mod json;
pub mod num;
pub mod observe;
pub mod prelude;
pub mod text;
pub mod time;
