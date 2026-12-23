//! The part of an image that runtimes execute, as data types and nothing else. The checker makes some of these values, lowering makes the others,
//! `ryo-ir` writes them into an image and reads them back, and the runtimes
//! for codecs, data, web, jobs and outbound calls execute them.
//!
//! The crate stands on `ryo-base` alone, so that a runtime can execute a plan
//! without knowing the image (`ryo-ir`), and the checker can make one without
//! knowing a runtime. It holds no byte format: that is `ryo_ir::plan`'s.
//!
//! | Module | Has |
//! |---|---|
//! | [`plans`] | [`Plans`], which holds all of them, and [`Plan`], which is any of them |
//! | [`id`] | the indices by which they refer to things |
//! | [`common`] | what several kinds have in common |
//! | [`codec`] | codec programs |
//! | [`route`] | routes, socket routes, results, error pages, and the steps of a request |
//! | [`statement`] | statements, and the parts of a query that is a value |
//! | [`markup`] | markup |
//! | [`client`] | client functions, and the calls of `env` |
//! | [`work`] | jobs, handlers, schedules, events and topics |
//! | [`table`] | the stored form of tables |
//! | [`literal`] | `sql` literals |
//! | [`check`] | the rules that all of them keep |
//! | [`text`] | the text form, for golden files |
//! | [`examples`] | values of all of them, written by hand |
//!
//! Whoever is new here reads [`common`] first, and then [`examples`].
//!
//! # Changing a type
//!
//! The fields of a plan are public, and nothing in it is `#[non_exhaustive]`: a
//! field or a case that is added is an error at each place that has to deal
//! with it, in eight crates, and that is meant. Only [`PlanError`] may grow
//! without notice. A change also needs a new `VERSION` of the image, since the
//! bytes of a plan have no version of their own.
//!
//! ## Alternatives rejected
//!
//! - **These types in `ryo-ir`**: every runtime would depend on the compiler.
//! - **Each type in the crate that executes it**: `ryo-ir` would depend on the
//!   runtimes, and the checker on one of them.
//! - **Builders and private fields**: the values are made by lowering, by the
//!   checker and by hand in tests, and are taken apart by those who execute
//!   them. Methods for all of that would say what the fields say. What the
//!   types cannot express is in one place, [`Plans::check`].

#![forbid(unsafe_code)]
#![warn(missing_docs)]

pub mod check;
pub mod client;
pub mod codec;
pub mod common;
pub mod examples;
pub mod id;
pub mod literal;
pub mod markup;
pub mod plans;
pub mod route;
pub mod statement;
pub mod table;
pub mod text;
pub mod work;

pub use check::{Counts, PlanError};
pub use plans::{Plan, PlanKind, Plans};
