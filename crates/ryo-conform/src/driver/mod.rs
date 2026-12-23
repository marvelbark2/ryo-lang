//! The adapter: [`Driver`] and [`Instance`] over `ryo-driver`.
//!
//! This file only forwards. What a method does stands in one of the files
//! below, and each of them has one owner, so two tasks never edit the same:
//!
//! | File | What it answers | Filled by |
//! |---|---|---|
//! | `check.rs` | the check of a program | T-TL-01 |
//! | `run.rs` | the tests of a package, a started program, its functions, its clock, its journal | T-TL-03 |
//! | `database.rs` | whether there is a database, and what its tables hold | T-DR-03 |
//! | `jobs.rs` | jobs whose time has come | T-JB-01 |
//! | `stream.rs` | event streams | T-ST-01 |
//! | `socket.rs` | sockets | T-ST-02 |
//!
//! A request without an open connection goes to [`crate::http`] (T-CF-04).
//! What nobody has filled answers "unsupported".
//!
//! Every mode is offered, also one that nothing runs in yet: such a mode has
//! the check, which is the same in all of them (§29.1(1)). So a case that
//! executes first shows whether its program is accepted, and a wrong refusal
//! of it is a failure, not something that is unavailable.

mod check;
mod database;
mod jobs;
mod run;
mod socket;
mod stream;

use crate::case::driver::{
    Call, CallOutcome, CheckOptions, CheckReport, ConnId, ConnKind, Driver, DriverError,
    HttpRequest, HttpResponse, Instance, JournalEntry, Opened, OutboundService, Row, Setup,
    StartError, TestOutcome, WsMessage,
};
use crate::case::{Mode, ModeSet, Need, Program};
use crate::http;
pub(crate) use run::Running;
use std::sync::Arc;
use std::time::Duration;

/// This repository's implementation of the language.
#[derive(Debug, Clone, Copy, Default)]
pub struct RyoDriver;

impl Driver for RyoDriver {
    fn modes(&self) -> ModeSet {
        ModeSet::ALL
    }

    fn provides(&self, need: Need) -> bool {
        match need {
            Need::Database => database::is_there(),
        }
    }

    fn check(&self, program: &Program, options: &CheckOptions) -> Result<CheckReport, DriverError> {
        check::check(program, options)
    }

    fn run_tests(
        &self,
        program: &Program,
        mode: Mode,
        setup: &Setup,
    ) -> Result<Vec<TestOutcome>, StartError> {
        run::run_tests(program, mode, setup)
    }

    fn start<'d>(
        &'d self,
        program: &Program,
        mode: Mode,
        setup: &Setup,
        outbound: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        let running = run::start(program, mode, setup, outbound)?;
        Ok(Box::new(running))
    }
}

impl Instance for Running {
    fn call(&mut self, call: &Call) -> Result<CallOutcome, DriverError> {
        run::call(self, call)
    }

    fn request(&mut self, request: &HttpRequest) -> Result<HttpResponse, DriverError> {
        http::request(self, request)
    }

    fn request_all(&mut self, requests: &[HttpRequest]) -> Result<Vec<HttpResponse>, DriverError> {
        http::request_all(self, requests)
    }

    fn open(&mut self, request: &HttpRequest, kind: ConnKind) -> Result<Opened, DriverError> {
        match kind {
            ConnKind::Socket => socket::open(self, request),
            ConnKind::Stream => stream::open(self, request),
        }
    }

    fn send(&mut self, conn: ConnId, message: &WsMessage) -> Result<(), DriverError> {
        socket::send(self, conn, message)
    }

    fn close(&mut self, conn: ConnId, code: u16, reason: &str) -> Result<(), DriverError> {
        match self.kind_of(conn) {
            ConnKind::Socket => socket::close(self, conn, code, reason),
            ConnKind::Stream => stream::close(self, conn),
        }
    }

    fn advance(&mut self, by: Duration) -> Result<(), DriverError> {
        run::advance(self, by)
    }

    fn run_jobs(&mut self) -> Result<(), DriverError> {
        jobs::run_jobs(self)
    }

    fn refuse_commits(&mut self, count: u32) -> Result<(), DriverError> {
        database::refuse_commits(self, count)
    }

    fn table(&mut self, name: &str) -> Result<Vec<Row>, DriverError> {
        database::table(self, name)
    }

    fn journal(&mut self) -> Result<Vec<JournalEntry>, DriverError> {
        run::journal(self)
    }
}
