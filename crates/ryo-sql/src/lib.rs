//! Translation of typed queries and projections to PostgreSQL statements (§18, §20, §21).

#![forbid(unsafe_code)]

pub mod change;
pub mod ir;
pub mod pg;
pub mod plan;
pub mod policy;
pub mod project;
