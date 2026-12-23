//! Owned by T-JB-01 (Jobs).
//!
//! Jobs whose time has come. None can be stored yet.

use super::run::Running;
use crate::case::driver::DriverError;

pub(super) fn run_jobs(_running: &mut Running) -> Result<(), DriverError> {
    Err(DriverError::unsupported("run_jobs"))
}
