//! Owned by T-CF-04 (Request harness and the web suite).
//!
//! Requests to a started program, in memory. None can be sent yet.

use crate::case::driver::{DriverError, HttpRequest, HttpResponse};
use crate::driver::Running;

pub(crate) fn request(
    _running: &mut Running,
    _request: &HttpRequest,
) -> Result<HttpResponse, DriverError> {
    Err(DriverError::unsupported("request"))
}

pub(crate) fn request_all(
    _running: &mut Running,
    _requests: &[HttpRequest],
) -> Result<Vec<HttpResponse>, DriverError> {
    Err(DriverError::unsupported("request_all"))
}
