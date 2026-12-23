//! Owned by T-ST-02 (Socket routes).
//!
//! Sockets, from the handshake to the close. There are none yet.

use super::run::Running;
use crate::case::driver::{ConnId, DriverError, HttpRequest, Opened, WsMessage};

pub(super) fn open(_running: &mut Running, _request: &HttpRequest) -> Result<Opened, DriverError> {
    Err(DriverError::unsupported("open a socket"))
}

pub(super) fn send(
    _running: &mut Running,
    _conn: ConnId,
    _message: &WsMessage,
) -> Result<(), DriverError> {
    Err(DriverError::unsupported("send"))
}

pub(super) fn close(
    _running: &mut Running,
    _conn: ConnId,
    _code: u16,
    _reason: &str,
) -> Result<(), DriverError> {
    Err(DriverError::unsupported("close a socket"))
}
