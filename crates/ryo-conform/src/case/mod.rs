//! The case format and the runner.
//!
//! A case is a directory holding `case.toml` (see `conformance/README.md`
//! for the format as case writers use it). [`load`] reads and validates
//! cases into the [`model`]; [`run`] executes them through a [`Driver`]
//! (the [`driver`] contract) and compares observations with expectations as
//! §1.3 defines what is observable; [`template`] is the matching language of
//! expectations.

mod compare;
pub mod driver;
pub mod load;
pub mod mode;
pub mod model;
pub mod not_yet;
pub mod program;
pub mod run;
pub mod template;
pub mod time;

pub use driver::{
    Call, CallOutcome, CheckOptions, CheckReport, ConnId, ConnKind, Driver, DriverError,
    HttpRequest, HttpResponse, HttpVersion, Input, Instance, JournalEntry, Mail, Occurrence,
    Opened, OutboundReply, OutboundRequest, OutboundService, Output, Row, Setup, StartError,
    TestFailure, TestOutcome, TestResult, WsMessage,
};
pub use load::{CASE_FORMAT, CaseError, Suite, load_case};
pub use mode::{Mode, ModeSet, Need};
pub use model::{Case, Kind};
pub use not_yet::{NotYet, NotYetError};
pub use program::{DEFAULT_MANIFEST, DEFAULT_MANIFEST_DATABASE, Program};
pub use run::{
    CaseResult, Divergence, Mismatch, ModeResult, Outcome, RunOptions, Transcript,
    compare_transcripts, run_case, run_suite,
};
pub use template::{MatchError, Template, TemplateError, Vars};
pub use time::Instant;
