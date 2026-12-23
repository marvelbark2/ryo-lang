//! Owned by T-DR-03 (Running statements and decoding rows).
//!
//! The database behind a case, and its rows. No case has one yet.

use super::run::Running;
use crate::case::driver::{DriverError, Row};

/// Whether a case can have a database here. Without one its program is still
/// checked. With one the runner sets `CheckOptions::database` for it, and
/// `check.rs` then has to ask that database, which it does not do yet.
pub(super) fn is_there() -> bool {
    false
}

pub(super) fn refuse_commits(_running: &mut Running, _count: u32) -> Result<(), DriverError> {
    Err(DriverError::unsupported("refuse_commits"))
}

pub(super) fn table(_running: &mut Running, _name: &str) -> Result<Vec<Row>, DriverError> {
    Err(DriverError::unsupported("table"))
}
