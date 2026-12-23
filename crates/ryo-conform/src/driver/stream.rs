//! Owned by T-ST-01 (Streams and streamed responses).
//!
//! Responses that stay open. There are none yet.

use super::run::Running;
use crate::case::driver::{ConnId, DriverError, HttpRequest, Opened};

pub(super) fn open(_running: &mut Running, _request: &HttpRequest) -> Result<Opened, DriverError> {
    Err(DriverError::unsupported("open a stream"))
}

pub(super) fn close(_running: &mut Running, _conn: ConnId) -> Result<(), DriverError> {
    Err(DriverError::unsupported("close a stream"))
}
