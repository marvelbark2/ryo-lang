//! The signature manifest of the standard library (§26). Owned by T-SL-01
//! (Signature manifest format (contract)).
//!
//! # What is here now
//!
//! The effects of §10.2, and nothing else of the manifest: [`Effect`], the
//! closed set, and [`Effects`], a set of them held in two bytes. They are
//! complete, and they are the only effect types of the workspace: `ryo-sema`
//! is to use them for the effects of a program's bodies too (D-44, T-SE-01).
//!
//! ```
//! use ryo_sig::{Effect, Effects};
//!
//! let reads = Effects::NONE.with(Effect::DbRead);
//! let both = reads.union([Effect::Env, Effect::DbRead].into_iter().collect());
//! assert_eq!(both.to_string(), "db.read, env");
//! assert!(both.contains(Effect::Env) && !reads.contains(Effect::Env));
//! assert_eq!(Effect::from_name("db.read"), Some(Effect::DbRead));
//! ```
//!
//! Which effects a safe route may have (§12.9) and which may occur in a
//! transaction (§19.4) are rules of the checker, not facts of these types.
//!
//! # What follows
//!
//! T-SL-01 brings the rest: the format of the files under `std/sig/`, the
//! model of their entries, the parser and the printer, the library made of
//! every file, and the embedding of the files in this crate. Until then the
//! crate reads no file and describes no function.
//!
//! # Who reads it
//!
//! `ryo-sema` and `ryo-driver` depend on this crate, and `ryo-std` for its
//! tests only, because run time needs no manifest. The crate itself stands on
//! `ryo-base` alone, since `ryo-sema` may reach no runtime crate and
//! `ryo-std` may not reach `ryo-sema` (D-44).

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod model;

pub use model::{Effect, Effects};
