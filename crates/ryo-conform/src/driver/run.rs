//! Owned by T-TL-03 (`ryo test` for programs without a server or database).
//!
//! Tests, and a started program: its functions, its clock and its journal, to
//! which other tasks add entries of their own. Nothing runs yet.

use crate::case::driver::{
    Call, CallOutcome, ConnId, ConnKind, DriverError, JournalEntry, OutboundService, Setup,
    StartError, TestOutcome,
};
use crate::case::{Mode, Program};
use std::sync::Arc;
use std::time::Duration;

/// A started program. There is none yet.
#[derive(Debug)]
pub(crate) struct Running {
    /// What each connection is that was opened, by its id.
    kinds: Vec<(ConnId, ConnKind)>,
}

impl Running {
    /// What a connection is; one that nobody opened is a socket, whose owner
    /// refuses it.
    pub(super) fn kind_of(&self, conn: ConnId) -> ConnKind {
        let found = self.kinds.iter().find(|one| one.0 == conn);
        found.map_or(ConnKind::Socket, |one| one.1)
    }
}

pub(super) fn run_tests(
    _program: &Program,
    _mode: Mode,
    _setup: &Setup,
) -> Result<Vec<TestOutcome>, StartError> {
    Err(StartError::Driver(DriverError::unsupported("run_tests")))
}

pub(super) fn start(
    _program: &Program,
    _mode: Mode,
    _setup: &Setup,
    _outbound: Arc<dyn OutboundService>,
) -> Result<Running, StartError> {
    Err(StartError::Driver(DriverError::unsupported("start")))
}

pub(super) fn call(_running: &mut Running, _call: &Call) -> Result<CallOutcome, DriverError> {
    Err(DriverError::unsupported("call"))
}

pub(super) fn advance(_running: &mut Running, _by: Duration) -> Result<(), DriverError> {
    Err(DriverError::unsupported("advance"))
}

pub(super) fn journal(_running: &mut Running) -> Result<Vec<JournalEntry>, DriverError> {
    Err(DriverError::unsupported("journal"))
}
