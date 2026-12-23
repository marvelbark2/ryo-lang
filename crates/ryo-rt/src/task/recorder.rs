//! What a turn tells whoever measures it and keeps its log.

use core::fmt;
use std::time::Duration;

use crate::abi::{Failure, Fault, SignalKind};

/// Is told what a turn does. Each turn carries one
/// ([`crate::task::Task::recorder`]); metrics and the log implement it, and
/// the layers that serve requests, run statements and make calls tell it.
/// Every method does nothing as provided, so an implementation written now
/// keeps compiling.
///
/// What it is given are numbers of the image (a route, a statement, a job, an
/// operation of a client), times and outcomes. No method takes a value of the
/// program, so no argument, row or header can reach a log through it. A
/// method must return soon: it runs between the steps of the worker's tasks.
///
/// It is one trait with a struct for each event, not one enum of events: a
/// new event breaks no implementation, and each has the fields it needs.
pub trait Recorder {
    /// A request has ended.
    fn request_ended(&self, request: &RequestEnded) {
        let _ = request;
    }

    /// A statement has ended.
    fn statement_ended(&self, statement: &StatementEnded) {
        let _ = statement;
    }

    /// A turn has a connection of its own, after it waited for one so long.
    fn connection_leased(&self, waited: Duration) {
        let _ = waited;
    }

    /// A transaction runs again. `runs` counts those that have ended.
    fn transaction_again(&self, runs: u32) {
        let _ = runs;
    }

    /// An attempt of a job or of an event handler has ended.
    fn job_attempt_ended(&self, attempt: &JobAttemptEnded) {
        let _ = attempt;
    }

    /// An outbound call begins. What this gives back is sent with it as the
    /// value of the header that carries a trace; nothing is sent for `None`.
    fn call_begun(&self, call: OperationId) -> Option<String> {
        let _ = call;
        None
    }

    /// An outbound call has ended.
    fn call_ended(&self, call: &CallEnded) {
        let _ = call;
    }

    /// A failure that nothing is told of otherwise: a later one of a
    /// `parallel`, one in deferred code, that of a continuation turn.
    fn failure_logged(&self, failure: &LoggedFailure<'_>) {
        let _ = failure;
    }
}

/// The recorder of a turn that is given none.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoRecorder;

impl Recorder for NoRecorder {}

/// The number of a route in the image.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct RouteId(pub u32);

/// The number of a statement's plan in the image.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct StatementId(pub u32);

/// The number of a job or an event handler in the image.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct JobId(pub u32);

/// The number of an operation of a client in the image.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct OperationId(pub u32);

/// How work that was measured ended.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ending {
    /// It succeeded.
    Done,
    /// With an error of the program.
    Error,
    /// With a fault.
    Fault,
    /// By a signal.
    Signal(SignalKind),
    /// It had not ended when its time to unwind was over: it was dropped then,
    /// or when a commit that was under way had ended. Also a continuation turn
    /// that never ran, since the turn around it was over or past its limit, or
    /// the task that asked for it had no time left.
    Abandoned,
}

impl Ending {
    /// How work that failed with `failure` ended.
    pub fn of(failure: &Failure<'_>) -> Ending {
        match failure {
            Failure::Error(_) => Ending::Error,
            Failure::Fault(_) => Ending::Fault,
            Failure::Signal(kind) => Ending::Signal(*kind),
        }
    }
}

/// A request that has ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct RequestEnded {
    /// The route it was matched to, if any.
    pub route: Option<RouteId>,
    /// The status of the response, if one was sent.
    pub status: Option<u16>,
    /// How its turn ended.
    pub ending: Ending,
    /// The time since it arrived.
    pub took: Duration,
}

impl RequestEnded {
    /// One without a route and a response.
    pub fn new(ending: Ending, took: Duration) -> RequestEnded {
        RequestEnded {
            route: None,
            status: None,
            ending,
            took,
        }
    }

    /// The same, of the route `route`.
    pub fn of_route(self, route: RouteId) -> RequestEnded {
        RequestEnded {
            route: Some(route),
            ..self
        }
    }

    /// The same, answered with `status`.
    pub fn answered(self, status: u16) -> RequestEnded {
        RequestEnded {
            status: Some(status),
            ..self
        }
    }
}

/// A statement that has ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct StatementEnded {
    /// Which one.
    pub statement: StatementId,
    /// How it ended.
    pub ending: Ending,
    /// The time it took, without the wait.
    pub took: Duration,
    /// How long it waited for the connection that it shares.
    pub waited: Duration,
}

impl StatementEnded {
    /// One that took `took` after it had waited for `waited`.
    pub fn new(
        statement: StatementId,
        ending: Ending,
        took: Duration,
        waited: Duration,
    ) -> StatementEnded {
        StatementEnded {
            statement,
            ending,
            took,
            waited,
        }
    }
}

/// An attempt of a job that has ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct JobAttemptEnded {
    /// Which job.
    pub job: JobId,
    /// The number of the attempt, from 1.
    pub attempt: u32,
    /// How it ended.
    pub ending: Ending,
    /// The time it took.
    pub took: Duration,
}

impl JobAttemptEnded {
    /// The attempt `attempt` of `job`.
    pub fn new(job: JobId, attempt: u32, ending: Ending, took: Duration) -> JobAttemptEnded {
        JobAttemptEnded {
            job,
            attempt,
            ending,
            took,
        }
    }
}

/// An outbound call that has ended.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct CallEnded {
    /// Which operation it called.
    pub operation: OperationId,
    /// The status of the answer, if there was one.
    pub status: Option<u16>,
    /// How it ended.
    pub ending: Ending,
    /// The time it took.
    pub took: Duration,
}

impl CallEnded {
    /// One without an answer.
    pub fn new(operation: OperationId, ending: Ending, took: Duration) -> CallEnded {
        CallEnded {
            operation,
            status: None,
            ending,
            took,
        }
    }

    /// The same, answered with `status`.
    pub fn answered(self, status: u16) -> CallEnded {
        CallEnded {
            status: Some(status),
            ..self
        }
    }
}

/// A failure as a log may show it: the type of an error, or the kind and the
/// message of a fault. Only [`LoggedFailure::of`] makes one, so nothing that
/// an error carries gets into it.
#[derive(Clone, Copy)]
pub struct LoggedFailure<'a>(Shown<'a>);

#[derive(Clone, Copy)]
enum Shown<'a> {
    Error(&'a str),
    Fault(&'a Fault),
    Signal(SignalKind),
}

impl<'a> LoggedFailure<'a> {
    /// What a log may show of `failure`.
    pub fn of(failure: &'a Failure<'_>) -> LoggedFailure<'a> {
        LoggedFailure(match failure {
            Failure::Error(e) => Shown::Error(e.val().desc().name()),
            Failure::Fault(f) => Shown::Fault(f),
            Failure::Signal(kind) => Shown::Signal(*kind),
        })
    }

    /// The name of the error's type.
    pub fn error(&self) -> Option<&'a str> {
        match self.0 {
            Shown::Error(name) => Some(name),
            _ => None,
        }
    }

    /// The fault.
    pub fn fault(&self) -> Option<&'a Fault> {
        match self.0 {
            Shown::Fault(f) => Some(f),
            _ => None,
        }
    }
}

impl fmt::Display for LoggedFailure<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            Shown::Error(name) => write!(f, "error {name}"),
            Shown::Fault(fault) => write!(f, "fault {}: {}", fault.kind.name(), fault.message),
            Shown::Signal(kind) => write!(f, "signal {kind:?}"),
        }
    }
}

impl fmt::Debug for LoggedFailure<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "LoggedFailure({self})")
    }
}
