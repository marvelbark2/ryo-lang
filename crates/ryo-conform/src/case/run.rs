//! The runner: executes cases through a [`Driver`] and compares what it
//! observes with what each case expects.
//!
//! A case is checked once (the front end is the same in every mode, §29.1).
//! A case that executes then runs once in each mode that it names and the
//! run asked for. Every (case, mode) pair gets an [`Outcome`]; only
//! [`Outcome::Passed`] is a pass. The observations of each passing mode are
//! also kept as a [`Transcript`], and the transcripts of the modes of one
//! case must be identical (plan ch. 5): a difference is a [`Divergence`].
//!
//! # What a transcript holds
//!
//! Every field of every observation a driver returns, every byte of it,
//! with these exceptions only, each of which §1.3 leaves to the
//! implementation or the transport:
//!
//! * the header fields never compared (see "Comparing responses");
//! * the message of a startup failure and the reason of a test failure the
//!   test machinery describes ([`TestFailure::Other`]): wording;
//! * where a stream's body is cut into chunks (consecutive chunks of one
//!   stream make one line);
//! * the contents of tables, which are observed where a step asserts them
//!   (`expect_table`, whose rows are then written whole), not after every
//!   commit (§1.3(3); a snapshot of every table written is a possible
//!   addition);
//! * the positions (`seq`) themselves. Their *order* is kept: within a step,
//!   the step's responses, connection heads and journal entries are written
//!   in the order of their positions, so a commit before the response in one
//!   mode and after it in another is a divergence (§12.5, §1.3(7)). The
//!   lines of a concurrent step are sorted instead, since the interleaving
//!   of its requests is unspecified (§1.3). Steps follow one another, and a
//!   call's outcome (a script's `call`, a vector's) is written before what
//!   the call recorded.
//!
//! Only the text shown to a reader (mismatches, the divergence's lines) is
//! shortened.
//!
//! A case that does not execute (a reject case, an accept case without
//! tests) names no mode and is decided by its check alone, which is the same
//! in every mode: its check's outcome is its outcome in every mode the run
//! asked for, whether or not the driver offers that mode. A driver that can
//! only check (offering no mode) thus
//! passes the static cases honestly. A case that executes, in a mode the
//! driver does not offer, gets [`Outcome::ModeUnavailable`]: never a pass. A
//! case with no result at all (it names only modes the run did not ask for,
//! or the run asked for none) has shown nothing, so it is not passed either
//! (§29.8(3): a case passes in each way the implementation executes
//! programs).
//!
//! # A need that is missing
//!
//! A case may need a database that this environment does not have. Its program
//! is checked all the same, without one, since the compile errors of a program
//! do not depend on a database (§20.3). So a program that is refused wrongly,
//! or wrongly accepted, fails its case everywhere. [`Outcome::NeedUnavailable`]
//! is left for what comes after: the execution of an accepted program, and the
//! rules that `ryo check --db` asks the database about (§20.3, §20.4), in a
//! case that wants a refusal by one of them or, if it does not execute, names
//! one among its rules.
//!
//! # Comparing responses
//!
//! §1.3(2) makes a response observable down to its bytes, apart from
//! listed header fields. Bytes on the wire differ between HTTP/1.1 and HTTP/2,
//! which must both be offered, so what is compared is the HTTP message: the
//! status; the header fields, with names compared without case and the fields
//! taken as a multiset (no case asserts their order, the interim reading of
//! SF-13), after removing `Server`, `Date` and `x-ryo-*` (implementation-
//! defined), the framing fields `Content-Length`, `Transfer-Encoding`,
//! `Connection`, `Keep-Alive` and `Content-Encoding`, and the
//! `Accept-Encoding` member of `Vary`, which compression adds (§13.4); and
//! the body after removal of any content coding, byte for byte. `Upgrade`,
//! `Proxy-Connection` and the WebSocket handshake's transport fields
//! (`Sec-WebSocket-Accept`, `-Extensions`, `-Version`) are framing too: they
//! exist only in the HTTP/1.1 forms of the exchange. Values inside a body
//! that §1.3 leaves implementation-defined or unspecified are holes of the
//! expectation's [`Template`].
//!
//! # Matching in any order
//!
//! Expectations matched "in any order" (header fields, the responses of
//! concurrent requests, unordered journal entries, table rows) are assigned
//! to observations by a maximum bipartite matching (Kuhn's augmenting paths),
//! so the verdict does not depend on the order of either side. Captures are
//! refused by the loader wherever the entry matched is not determined, except
//! among the header fields of one response or one outbound request. There,
//! every placement of the capturing templates on the fields they fit is
//! tried, and the other expectations are assigned to the fields left: a
//! capture taking a field another expectation needs cannot fail a match that
//! exists, and two placements that hold with different captured values make
//! the match ambiguous (a failure naming the variable and both values),
//! never a choice made by the order of the fields. After 10,000 placements
//! the search stops, also as ambiguous.
//!
//! # Variables
//!
//! Every part of one expectation is matched against the variables bound
//! before it; what it captures is bound once it has matched (and, in a list
//! matched in order, before the next entry). The loader refuses any other
//! use, so a template here never names an unbound variable; if one did, the
//! runner would report a defect of this crate as
//! [`Outcome::DriverFailed`], never a mismatch.
//!
//! # Cost
//!
//! The runner's own cost is a few allocations per step and the template
//! matches, which are linear in the bytes compared; an assignment of `n`
//! expectations to `m` observations costs at most `n·m` matches.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use super::compare::{
    Defect, Observed, assign, excerpt, match_multiset, match_response, matched, normalise_headers,
    quote, rendered, resolved, show, show_full,
};
use super::driver::*;
use super::load::Suite;
use super::mode::{Mode, ModeSet, Need};
use super::model::*;
use super::template::{Template, Vars};

/// How to run a suite.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RunOptions {
    /// The modes to run executing cases in (each case also limits itself to
    /// the modes it names).
    pub modes: ModeSet,
    /// How many cases run at once, each on its own thread (at least 1).
    pub threads: usize,
}

impl Default for RunOptions {
    fn default() -> RunOptions {
        RunOptions {
            modes: ModeSet::ALL,
            threads: 1,
        }
    }
}

/// How a case ended in one mode, or at its check.
///
/// `#[non_exhaustive]`: a consumer that matches on it keeps a wildcard arm,
/// so that an outcome added later is not a breaking change.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum Outcome {
    /// Every expectation held. The only pass.
    Passed,
    /// At least one expectation did not hold.
    Failed(Vec<Mismatch>),
    /// The driver does not offer the mode.
    ModeUnavailable,
    /// The environment does not provide something the case needs, and what it
    /// shows without that is right.
    NeedUnavailable(Need),
    /// The driver does not support an operation the case uses.
    Unsupported {
        /// The operation.
        operation: String,
    },
    /// The driver failed.
    DriverFailed {
        /// What happened.
        message: String,
    },
    /// The case waits for a task, so what the implementation answered shows
    /// nothing ([`NotYet`](super::NotYet)).
    NotYet {
        /// The task.
        task: String,
        /// The outcome that the case would have: passed or failed.
        answer: Box<Outcome>,
    },
}

impl Outcome {
    /// Whether this is [`Outcome::Passed`].
    #[must_use]
    pub fn is_pass(&self) -> bool {
        matches!(self, Outcome::Passed)
    }

    /// The outcome's name in the report: `passed`, `failed`,
    /// `mode-unavailable`, `need-unavailable`, `unsupported`,
    /// `driver-failed` or `not-yet`.
    #[must_use]
    pub fn name(&self) -> &'static str {
        match self {
            Outcome::Passed => "passed",
            Outcome::Failed(_) => "failed",
            Outcome::ModeUnavailable => "mode-unavailable",
            Outcome::NeedUnavailable(_) => "need-unavailable",
            Outcome::Unsupported { .. } => "unsupported",
            Outcome::DriverFailed { .. } => "driver-failed",
            Outcome::NotYet { .. } => "not-yet",
        }
    }

    /// A one-line explanation, empty for a pass.
    #[must_use]
    pub fn detail(&self) -> String {
        match self {
            Outcome::Passed => String::new(),
            Outcome::Failed(m) => m
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join("; "),
            Outcome::ModeUnavailable => "the driver does not offer this mode".to_owned(),
            Outcome::NeedUnavailable(n) => format!("this environment does not provide `{n}`"),
            Outcome::Unsupported { operation } => {
                format!("the driver does not support `{operation}`")
            }
            Outcome::DriverFailed { message } => message.clone(),
            Outcome::NotYet { task, answer } => match answer.detail().as_str() {
                "" => format!("waits for {task}; the answer was as asked"),
                detail => format!("waits for {task}; {detail}"),
            },
        }
    }

    /// Whether this is a verdict against the implementation: a failure, or a
    /// driver that broke.
    #[must_use]
    pub fn is_failure(&self) -> bool {
        matches!(self, Outcome::Failed(_) | Outcome::DriverFailed { .. })
    }
}

impl From<DriverError> for Outcome {
    fn from(e: DriverError) -> Outcome {
        match e {
            DriverError::Unsupported { operation } => Outcome::Unsupported { operation },
            DriverError::Failed { message } => Outcome::DriverFailed { message },
        }
    }
}

/// One expectation that did not hold.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mismatch {
    /// Where: `check`, `tests`, `vector "name"`, `step 3 (request)`.
    pub at: String,
    /// What differed.
    pub message: String,
}

impl std::fmt::Display for Mismatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}: {}", self.at, self.message)
    }
}

/// The observations of one run of a case, one line each, in a canonical
/// form: header fields normalised and sorted, connection names in place of
/// the driver's ids, the observations of each step in the order of their
/// positions (`seq`) but without the positions' values, and the observations
/// of a concurrent step sorted, since their order is unspecified. See the
/// [module documentation](self) for what is left out.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Transcript {
    lines: Vec<String>,
}

impl Transcript {
    /// The lines.
    #[must_use]
    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    fn push(&mut self, line: String) {
        self.lines.push(line);
    }
}

/// Where the transcripts of two modes of one case first differ.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Divergence {
    /// The reference mode (the first mode that passed).
    pub first: Mode,
    /// The mode that differs from it.
    pub second: Mode,
    /// The index of the first differing line.
    pub line: usize,
    /// The byte offset, in those lines, of their first difference.
    pub offset: usize,
    /// That line in `first`'s transcript (empty if it ended): whole when it
    /// is short, otherwise a window around `offset`, with the bytes left out
    /// counted.
    pub left: String,
    /// That line in `second`'s transcript, shown as `left` is.
    pub right: String,
}

/// The first difference between two transcripts: the line index and the two
/// lines (empty where one transcript ended), or `None` if they are equal.
#[must_use]
pub fn compare_transcripts(a: &Transcript, b: &Transcript) -> Option<(usize, String, String)> {
    let n = a.lines.len().max(b.lines.len());
    (0..n).find_map(|i| {
        let l = a.lines.get(i);
        let r = b.lines.get(i);
        (l != r).then(|| {
            (
                i,
                l.cloned().unwrap_or_default(),
                r.cloned().unwrap_or_default(),
            )
        })
    })
}

/// The result of one mode of a case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModeResult {
    /// The mode.
    pub mode: Mode,
    /// The outcome that counts for the mode: for a case that does not
    /// execute, its check, whatever modes the driver offers; for one that
    /// does, [`Outcome::ModeUnavailable`] if the driver does not offer the
    /// mode, otherwise a failed check, a need that is missing, or else the
    /// run's own outcome.
    pub outcome: Outcome,
    /// The run's observations (empty unless the case executed in the mode).
    pub transcript: Transcript,
}

/// The result of one case.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseResult {
    /// The case's id.
    pub case: String,
    /// The case's kind.
    pub kind: Kind,
    /// Whether the case executes, and so ran once per mode.
    pub executes: bool,
    /// The outcome of the check.
    pub check: Outcome,
    /// One result for each mode that applied: those the run asked for and,
    /// for a case that executes, the case names. Empty when no mode applied,
    /// and then the case is not passed. For a case that does not execute,
    /// every result is its check.
    pub modes: Vec<ModeResult>,
    /// The first difference between the transcripts of two passing modes.
    pub divergence: Option<Divergence>,
}

impl CaseResult {
    /// The outcome in `mode`, or `None` if the mode did not apply.
    #[must_use]
    pub fn outcome_in(&self, mode: Mode) -> Option<&Outcome> {
        self.modes
            .iter()
            .find(|m| m.mode == mode)
            .map(|m| &m.outcome)
    }

    /// Whether the case passed: its check passed, at least one mode applied,
    /// it passed in every mode that applied, and its modes did not diverge.
    /// A case that no mode applied to (it names only modes the run did not
    /// ask for) is not passed: nothing was shown.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.check.is_pass()
            && !self.modes.is_empty()
            && self.modes.iter().all(|m| m.outcome.is_pass())
            && self.divergence.is_none()
    }
}

/// Runs every case of `suite`.
///
/// Results come in the order of the suite's cases whatever `threads` is. A
/// panic inside the driver fails that case ([`Outcome::DriverFailed`]) and
/// the run goes on.
#[must_use]
pub fn run_suite(suite: &Suite, driver: &dyn Driver, options: &RunOptions) -> Vec<CaseResult> {
    let threads = options.threads.max(1).min(suite.cases.len().max(1));
    if threads == 1 {
        return suite
            .cases
            .iter()
            .map(|c| run_case(c, driver, options.modes))
            .collect();
    }
    let next = AtomicUsize::new(0);
    let mut results: Vec<(usize, CaseResult)> = std::thread::scope(|scope| {
        let handles: Vec<_> = (0..threads)
            .map(|_| {
                scope.spawn(|| {
                    let mut mine = Vec::new();
                    loop {
                        let i = next.fetch_add(1, Ordering::Relaxed);
                        let Some(case) = suite.cases.get(i) else {
                            break;
                        };
                        mine.push((i, run_case(case, driver, options.modes)));
                    }
                    mine
                })
            })
            .collect();
        handles
            .into_iter()
            .flat_map(|h| h.join().expect("run_case catches panics"))
            .collect()
    });
    results.sort_by_key(|(i, _)| *i);
    results.into_iter().map(|(_, r)| r).collect()
}

fn guarded<T>(f: impl FnOnce() -> T) -> Result<T, Outcome> {
    catch_unwind(AssertUnwindSafe(f)).map_err(|p| {
        if let Some(Defect(what)) = p.downcast_ref::<Defect>() {
            return Outcome::DriverFailed {
                message: format!(
                    "a defect of ryo-conform, not of the implementation under test: {what}"
                ),
            };
        }
        let what = p
            .downcast_ref::<&str>()
            .map(|s| (*s).to_owned())
            .or_else(|| p.downcast_ref::<String>().cloned())
            .unwrap_or_else(|| "a panic".to_owned());
        Outcome::DriverFailed {
            message: format!("the driver panicked: {what}"),
        }
    })
}

fn fail(at: impl Into<String>, message: impl Into<String>) -> Outcome {
    Outcome::Failed(vec![Mismatch {
        at: at.into(),
        message: message.into(),
    }])
}

/// Runs one case in the modes of `modes` that it names.
#[must_use]
pub fn run_case(case: &Case, driver: &dyn Driver, modes: ModeSet) -> CaseResult {
    let executes = case.executes();
    let check = guarded(|| check_case(case, driver)).unwrap_or_else(|o| o);
    let need = missing_need(case, driver);
    let applicable = if executes {
        modes.intersection(case.modes)
    } else {
        modes
    };
    let offered = driver.modes();
    let mut results = Vec::new();
    for mode in applicable.iter() {
        let (outcome, transcript) = if !executes {
            // Decided by the check, which no mode changes (§29.1): the mode
            // is never asked of the driver, so it cannot be unavailable.
            (check.clone(), Transcript::default())
        } else if !offered.contains(mode) {
            (Outcome::ModeUnavailable, Transcript::default())
        } else if !check.is_pass() {
            (check.clone(), Transcript::default())
        } else if let Some(need) = need {
            (Outcome::NeedUnavailable(need), Transcript::default())
        } else {
            guarded(|| execute(case, driver, mode)).unwrap_or_else(|o| (o, Transcript::default()))
        };
        results.push(ModeResult {
            mode,
            outcome,
            transcript,
        });
    }
    let mut divergence = None;
    let passing: Vec<&ModeResult> = results
        .iter()
        .filter(|r| executes && r.outcome.is_pass())
        .collect();
    if let Some((first, rest)) = passing.split_first() {
        for other in rest {
            if let Some((line, left, right)) =
                compare_transcripts(&first.transcript, &other.transcript)
            {
                let (offset, left, right) = excerpt(&left, &right);
                divergence = Some(Divergence {
                    first: first.mode,
                    second: other.mode,
                    line,
                    offset,
                    left,
                    right,
                });
                break;
            }
        }
    }
    CaseResult {
        case: case.id.clone(),
        kind: case.kind(),
        executes,
        check,
        modes: results,
        divergence,
    }
}

fn missing_need(case: &Case, driver: &dyn Driver) -> Option<Need> {
    case.needs.iter().copied().find(|&n| !driver.provides(n))
}

fn rules_of(report: &CheckReport, errors: bool) -> Vec<String> {
    let set: BTreeSet<&str> = report
        .diagnostics
        .iter()
        .filter(|d| d.is_error() == errors)
        .map(|d| d.rule())
        .collect();
    set.into_iter().map(str::to_owned).collect()
}

/// The expected warnings that the check did not report. `warnings` is an
/// inclusion: each listed rule must be named by a warning, and other
/// warnings may appear, because §1.3(1) does not make warnings observable
/// and §33.4(1) lets a release add diagnostics that are warnings (see the
/// crate documentation, SF candidate).
fn missing_warnings<'e>(expected: &'e [String], actual: &[String]) -> Vec<&'e str> {
    expected
        .iter()
        .filter(|r| !actual.contains(r))
        .map(String::as_str)
        .collect()
}

fn compare_warnings(expected: &[String], actual: &[String], out: &mut Vec<Mismatch>) {
    let missing = missing_warnings(expected, actual);
    if !missing.is_empty() {
        out.push(Mismatch {
            at: "check".to_owned(),
            message: format!(
                "rules of warnings: expected at least [{}], got [{}] (missing [{}])",
                expected.join(", "),
                actual.join(", "),
                missing.join(", ")
            ),
        });
    }
}

fn compare_sets(
    at: &str,
    what: &str,
    expected: &[String],
    actual: &[String],
    out: &mut Vec<Mismatch>,
) {
    if expected != actual {
        let missing: Vec<&str> = expected
            .iter()
            .filter(|r| !actual.contains(r))
            .map(String::as_str)
            .collect();
        let extra: Vec<&str> = actual
            .iter()
            .filter(|r| !expected.contains(r))
            .map(String::as_str)
            .collect();
        out.push(Mismatch {
            at: at.to_owned(),
            message: format!(
                "{what}: expected [{}], got [{}] (missing [{}], unexpected [{}])",
                expected.join(", "),
                actual.join(", "),
                missing.join(", "),
                extra.join(", ")
            ),
        });
    }
}

/// The rules that a check leaves open which has no database to ask (§20.3,
/// §20.4), of those that the check of `case` has to show: the ones that were to
/// reject its program and did not, or, in an accept case without tests, the
/// ones that it is about.
fn left_open(case: &Case, errors: &[String]) -> Vec<String> {
    let rules = match &case.body {
        CaseBody::Reject(r) => &r.rejected_by,
        _ if case.executes() => return Vec::new(),
        _ => &case.rules,
    };
    let of_a_database = |rule: &str| rule.starts_with("R-20.3-") || rule.starts_with("R-20.4-");
    rules
        .iter()
        .filter(|rule| of_a_database(rule) && !errors.contains(rule))
        .cloned()
        .collect()
}

fn check_case(case: &Case, driver: &dyn Driver) -> Outcome {
    let need = missing_need(case, driver);
    let options = CheckOptions {
        database: case.needs(Need::Database) && need != Some(Need::Database),
    };
    let report = match driver.check(&case.program, &options) {
        Ok(r) => r,
        Err(e) => return e.into(),
    };
    let errors = rules_of(&report, true);
    let warnings = rules_of(&report, false);
    let open = match need {
        Some(_) => left_open(case, &errors),
        None => Vec::new(),
    };
    let mut out = Vec::new();
    match &case.body {
        CaseBody::Reject(r) => {
            let mut expected = r.rejected_by.clone();
            expected.retain(|rule| !open.contains(rule));
            compare_sets(
                "check",
                "rules rejecting the program",
                &expected,
                &errors,
                &mut out,
            );
            if let Some(w) = &r.warnings {
                compare_warnings(w, &warnings, &mut out);
            }
        }
        body => {
            compare_sets(
                "check",
                "rules rejecting the program",
                &[],
                &errors,
                &mut out,
            );
            if let CaseBody::Accept(a) = body {
                if let Some(w) = &a.warnings {
                    compare_warnings(w, &warnings, &mut out);
                }
                if let Some(expected) = &a.surface {
                    match &report.surface {
                        None => out.push(Mismatch {
                            at: "check".into(),
                            message: "ryo.surface: the check wrote none".into(),
                        }),
                        Some(actual) if actual != expected => out.push(Mismatch {
                            at: "check".into(),
                            message: format!(
                                "ryo.surface: expected {}, got {}",
                                show(expected),
                                show(actual)
                            ),
                        }),
                        Some(_) => {}
                    }
                }
            }
        }
    }
    match need {
        _ if !out.is_empty() => Outcome::Failed(out),
        Some(need) if !open.is_empty() => Outcome::NeedUnavailable(need),
        _ => Outcome::Passed,
    }
}

fn setup_of(case: &Case) -> Setup {
    // FNV-1a of the case id: the same seed in every mode and on every run.
    let seed = case.id.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
    });
    Setup {
        clock: case.setup.clock,
        env: case.setup.env.clone(),
        database: case.needs(Need::Database),
        seed,
    }
}

fn execute(case: &Case, driver: &dyn Driver, mode: Mode) -> (Outcome, Transcript) {
    let setup = setup_of(case);
    let mut t = Transcript::default();
    let outcome = match &case.body {
        CaseBody::Accept(a) => match &a.tests {
            Some(tests) => run_tests(case, driver, mode, &setup, tests, &mut t),
            None => Outcome::Passed,
        },
        CaseBody::Vectors(v) => run_vectors(case, driver, mode, &setup, v, &mut t),
        CaseBody::Script(s) => run_script(case, driver, mode, &setup, s, &mut t),
        CaseBody::Reject(_) => Outcome::Passed,
    };
    (outcome, t)
}

fn start_error(e: StartError) -> Outcome {
    match e {
        StartError::Startup { message } => fail(
            "start",
            format!("the program's startup failed (§11.2): {message}"),
        ),
        StartError::Driver(d) => d.into(),
    }
}

/// Who reads a rendering of an observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum For {
    /// A transcript, which modes are compared on: every observed byte, and
    /// nothing that §1.3 leaves to the implementation's wording.
    Transcript,
    /// A person reading a mismatch: long values are cut.
    Reader,
}

impl For {
    fn bytes(self, b: &[u8]) -> String {
        match self {
            For::Transcript => show_full(b),
            For::Reader => show(b),
        }
    }
}

// ── Tests ───────────────────────────────────────────────────────────────────

fn render_test(r: &TestResult, to: For) -> String {
    match r {
        TestResult::Passed => "passed".into(),
        TestResult::Failed(TestFailure::Expectation) => "failed: expectation".into(),
        TestResult::Failed(TestFailure::Threw { name }) => format!("failed: threw {name}"),
        TestResult::Failed(TestFailure::Faulted { name }) => format!("failed: fault {name}"),
        // The reason is the implementation's description, not behaviour of
        // the program: modes may word it differently.
        TestResult::Failed(TestFailure::Other { .. }) if to == For::Transcript => {
            "failed: other".into()
        }
        TestResult::Failed(TestFailure::Other { reason }) => format!("failed: {reason}"),
    }
}

fn test_ok(e: &TestExpect, r: &TestResult) -> bool {
    match (e, r) {
        (TestExpect::Pass, TestResult::Passed) => true,
        (TestExpect::Fail, TestResult::Failed(_)) => true,
        (TestExpect::Expectation, TestResult::Failed(TestFailure::Expectation)) => true,
        (TestExpect::Throws(n), TestResult::Failed(TestFailure::Threw { name })) => n == name,
        (TestExpect::Fault(n), TestResult::Failed(TestFailure::Faulted { name })) => n == name,
        _ => false,
    }
}

fn run_tests(
    case: &Case,
    driver: &dyn Driver,
    mode: Mode,
    setup: &Setup,
    tests: &TestsExpect,
    t: &mut Transcript,
) -> Outcome {
    let outcomes = match driver.run_tests(&case.program, mode, setup) {
        Ok(o) => o,
        Err(e) => return start_error(e),
    };
    let mut by_name: BTreeMap<&str, &TestResult> = BTreeMap::new();
    let mut out = Vec::new();
    for o in &outcomes {
        if by_name.insert(&o.name, &o.result).is_some() {
            out.push(Mismatch {
                at: "tests".into(),
                message: format!("the driver reported test {} twice", quote(&o.name)),
            });
        }
    }
    for (name, r) in &by_name {
        t.push(format!(
            "test {}: {}",
            quote(name),
            render_test(r, For::Transcript)
        ));
    }
    match tests {
        TestsExpect::AllPass => {
            if by_name.is_empty() {
                out.push(Mismatch {
                    at: "tests".into(),
                    message: "expected at least one test, the program has none".into(),
                });
            }
            for (name, r) in &by_name {
                if !matches!(r, TestResult::Passed) {
                    out.push(Mismatch {
                        at: format!("test {}", quote(name)),
                        message: format!("expected to pass, {}", render_test(r, For::Reader)),
                    });
                }
            }
        }
        TestsExpect::Each(expected) => {
            for (name, e) in expected {
                match by_name.get(name.as_str()) {
                    None => out.push(Mismatch {
                        at: format!("test {}", quote(name)),
                        message: "no such test was run".into(),
                    }),
                    Some(r) if !test_ok(e, r) => out.push(Mismatch {
                        at: format!("test {}", quote(name)),
                        message: format!("expected {e:?}, {}", render_test(r, For::Reader)),
                    }),
                    Some(_) => {}
                }
            }
            for name in by_name.keys() {
                if !expected.contains_key(*name) {
                    out.push(Mismatch {
                        at: format!("test {}", quote(name)),
                        message: "the case does not list this test".into(),
                    });
                }
            }
        }
    }
    if out.is_empty() {
        Outcome::Passed
    } else {
        Outcome::Failed(out)
    }
}

// ── Calls and vectors ───────────────────────────────────────────────────────

fn render_call(o: &CallOutcome, to: For) -> String {
    match o {
        CallOutcome::Returned(Output::Nothing) => "returned nothing".into(),
        CallOutcome::Returned(Output::Json(j)) => {
            format!("returned json {}", to.bytes(j.as_bytes()))
        }
        CallOutcome::Returned(Output::Html(h)) => {
            format!("returned html {}", to.bytes(h.as_bytes()))
        }
        CallOutcome::Returned(Output::Bytes(b)) => format!("returned bytes {}", to.bytes(b)),
        CallOutcome::Threw { name, encoding } => {
            format!("threw {name} {}", to.bytes(encoding.as_bytes()))
        }
        CallOutcome::Faulted { name } => format!("fault {name}"),
    }
}

/// Compares a call's outcome; `Ok(captures)` or `Err(message)`.
fn match_call(expect: &CallExpect, got: &CallOutcome, vars: &Vars) -> Result<Vars, String> {
    let m = |t: &Template, b: &[u8]| matched(t, b, vars);
    let found = match (expect, got) {
        (CallExpect::Succeeds, CallOutcome::Returned(_)) => Some(Vars::new()),
        (CallExpect::ReturnsNothing, CallOutcome::Returned(Output::Nothing)) => Some(Vars::new()),
        (CallExpect::Returns(OutputExpect::Json(t)), CallOutcome::Returned(Output::Json(j))) => {
            m(t, j.as_bytes())
        }
        (CallExpect::Returns(OutputExpect::Html(t)), CallOutcome::Returned(Output::Html(h))) => {
            m(t, h.as_bytes())
        }
        (CallExpect::Returns(OutputExpect::Bytes(e)), CallOutcome::Returned(Output::Bytes(b))) => {
            (e == b).then(Vars::new)
        }
        (CallExpect::Throws { name, error }, CallOutcome::Threw { name: n, encoding })
            if name == n =>
        {
            match error {
                None => Some(Vars::new()),
                Some(t) => m(t, encoding.as_bytes()),
            }
        }
        (CallExpect::Faults(name), CallOutcome::Faulted { name: n }) => (name == n).then(Vars::new),
        _ => None,
    };
    found.ok_or_else(|| {
        format!(
            "expected {}, got {}",
            render_call_expect(expect),
            render_call(got, For::Reader)
        )
    })
}

fn render_call_expect(e: &CallExpect) -> String {
    match e {
        CallExpect::Returns(OutputExpect::Json(t)) => format!("json {}", quote(&t.display())),
        CallExpect::Returns(OutputExpect::Html(t)) => format!("html {}", quote(&t.display())),
        CallExpect::Returns(OutputExpect::Bytes(b)) => format!("bytes {}", show(b)),
        CallExpect::ReturnsNothing => "nothing returned".into(),
        CallExpect::Throws { name, error: None } => format!("{name} thrown"),
        CallExpect::Throws {
            name,
            error: Some(t),
        } => format!("{name} thrown, encoded as {}", quote(&t.display())),
        CallExpect::Faults(n) => format!("fault {n}"),
        CallExpect::AgreesWith(f) => format!("the outcome of `{f}`"),
        CallExpect::Succeeds => "a return".into(),
    }
}

/// The outbound service of executions without stubs: every connection
/// fails (§23.3).
#[derive(Debug)]
struct NoNetwork;

impl OutboundService for NoNetwork {
    fn respond(&self, _request: &OutboundRequest) -> OutboundReply {
        OutboundReply::ConnectionFailed
    }
}

fn run_vectors(
    case: &Case,
    driver: &dyn Driver,
    mode: Mode,
    setup: &Setup,
    v: &Vectors,
    t: &mut Transcript,
) -> Outcome {
    let mut inst = match driver.start(&case.program, mode, setup, Arc::new(NoNetwork)) {
        Ok(i) => i,
        Err(e) => return start_error(e),
    };
    // What a call records (an outbound request, a mail sent, even with its
    // transaction rolled back) is compared across modes like a script's
    // journal, though no vector asserts it.
    let no_names = BTreeMap::new();
    let mut journal = true;
    let mut drain =
        |inst: &mut Box<dyn Instance + '_>, t: &mut Transcript| -> Result<(), Outcome> {
            if journal {
                match inst.journal() {
                    Ok(entries) => t.lines.extend(step_lines(&no_names, Vec::new(), &entries)),
                    Err(DriverError::Unsupported { .. }) => journal = false,
                    Err(e) => return Err(e.into()),
                }
            }
            Ok(())
        };
    if let Err(o) = drain(&mut inst, t) {
        return o;
    }
    let mut out = Vec::new();
    for vector in &v.vectors {
        let at = format!("vector {}", quote(&vector.name));
        let call = |function: &str, inst: &mut Box<dyn Instance + '_>| {
            inst.call(&Call {
                function: function.to_owned(),
                input: vector.input.clone(),
                commit: false,
            })
        };
        let got = match call(&vector.call, &mut inst) {
            Ok(g) => g,
            Err(e) => return e.into(),
        };
        t.push(format!("{at}: {}", render_call(&got, For::Transcript)));
        if let Err(o) = drain(&mut inst, t) {
            return o;
        }
        if let CallExpect::AgreesWith(other) = &vector.expect {
            let theirs = match call(other, &mut inst) {
                Ok(g) => g,
                Err(e) => return e.into(),
            };
            t.push(format!(
                "{at} agrees_with {other}: {}",
                render_call(&theirs, For::Transcript)
            ));
            if let Err(o) = drain(&mut inst, t) {
                return o;
            }
            if theirs != got {
                out.push(Mismatch {
                    at,
                    message: format!(
                        "`{}` {}, but `{other}` {}",
                        vector.call,
                        render_call(&got, For::Reader),
                        render_call(&theirs, For::Reader)
                    ),
                });
            }
        } else if let Err(message) = match_call(&vector.expect, &got, &Vars::new()) {
            out.push(Mismatch { at, message });
        }
    }
    if out.is_empty() {
        Outcome::Passed
    } else {
        Outcome::Failed(out)
    }
}

// ── Scripts ─────────────────────────────────────────────────────────────────

/// A stub with its variables resolved, and how many answers it has left.
#[derive(Debug)]
struct LiveStub {
    method: String,
    url: Template,
    left: Option<u32>,
    reply: OutboundReply,
}

/// The outbound service of a script: its stubs, first match wins.
#[derive(Debug, Default)]
struct StubTable {
    stubs: Mutex<Vec<LiveStub>>,
}

impl OutboundService for StubTable {
    fn respond(&self, request: &OutboundRequest) -> OutboundReply {
        let mut stubs = self
            .stubs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for s in stubs.iter_mut() {
            // The URL was resolved when the stub was added, so it names no
            // variable.
            let url_ok = matched(&s.url, request.url.as_bytes(), &Vars::new()).is_some();
            if s.method == request.method && url_ok && s.left != Some(0) {
                if let Some(n) = &mut s.left {
                    *n -= 1;
                }
                return s.reply.clone();
            }
        }
        OutboundReply::ConnectionFailed
    }
}

struct ScriptRun<'d> {
    inst: Box<dyn Instance + 'd>,
    vars: Vars,
    labels: BTreeMap<String, u64>,
    conns: BTreeMap<String, ConnId>,
    names: BTreeMap<ConnId, String>,
    pending: Vec<JournalEntry>,
    journal_error: Option<DriverError>,
    stubs: Arc<StubTable>,
}

/// Why a step stopped the script.
enum Stop {
    Mismatch(String),
    Driver(DriverError),
}

impl From<DriverError> for Stop {
    fn from(e: DriverError) -> Stop {
        Stop::Driver(e)
    }
}

type StepResult = Result<(), Stop>;

fn utf8(what: &str, bytes: Vec<u8>) -> Result<String, Stop> {
    String::from_utf8(bytes).map_err(|_| {
        Stop::Mismatch(format!(
            "{what} is not UTF-8 after its variables were replaced"
        ))
    })
}

/// `application/x-www-form-urlencoded` (WHATWG URL, the urlencoded
/// serializer).
fn form_encode(pairs: &[(Vec<u8>, Vec<u8>)]) -> Vec<u8> {
    let mut out = Vec::new();
    let enc = |out: &mut Vec<u8>, b: &[u8]| {
        for &c in b {
            match c {
                b'*' | b'-' | b'.' | b'_' | b'0'..=b'9' | b'A'..=b'Z' | b'a'..=b'z' => out.push(c),
                b' ' => out.push(b'+'),
                _ => out.extend_from_slice(format!("%{c:02X}").as_bytes()),
            }
        }
    };
    for (i, (n, v)) in pairs.iter().enumerate() {
        if i > 0 {
            out.push(b'&');
        }
        enc(&mut out, n);
        out.push(b'=');
        enc(&mut out, v);
    }
    out
}

fn build_request(r: &RequestSpec, vars: &Vars) -> Result<HttpRequest, Stop> {
    let target = utf8("the target", rendered(&r.target, vars))?;
    let mut headers = Vec::new();
    for (n, v) in &r.headers {
        headers.push((
            n.clone(),
            utf8(&format!("header `{n}`"), rendered(v, vars))?,
        ));
    }
    let body = match &r.body {
        BodySpec::Bytes(t) => rendered(t, vars),
        BodySpec::Form(pairs) => {
            let mut done = Vec::new();
            for (n, v) in pairs {
                done.push((rendered(n, vars), rendered(v, vars)));
            }
            form_encode(&done)
        }
    };
    Ok(HttpRequest {
        method: r.method.clone(),
        target,
        headers,
        body,
        version: r.version,
    })
}

/// A status and the observable header fields (normalised, sorted).
fn render_head(status: u16, headers: &[(String, String)]) -> String {
    let mut h: Vec<String> = normalise_headers(headers)
        .into_iter()
        .map(|(n, v)| format!("{n}: {v}"))
        .collect();
    h.sort();
    format!("{status} [{}]", h.join(" | "))
}

fn render_response(r: &HttpResponse, to: For) -> String {
    format!(
        "response {} {}",
        render_head(r.status, &r.headers),
        to.bytes(&r.body)
    )
}

fn render_message(m: &WsMessage, to: For) -> String {
    match m {
        WsMessage::Text(s) => format!("text {}", to.bytes(s.as_bytes())),
        WsMessage::Binary(b) => format!("binary {}", to.bytes(b)),
    }
}

/// The name a case gave a connection, or the driver's id.
fn conn_name(names: &BTreeMap<ConnId, String>, c: ConnId) -> String {
    names
        .get(&c)
        .cloned()
        .unwrap_or_else(|| format!("#{}", c.0))
}

/// One journal entry as a line, connections named by `names`.
fn occurrence_line(names: &BTreeMap<ConnId, String>, o: &Occurrence, to: For) -> String {
    match o {
        Occurrence::Commit { tables } => format!("commit [{}]", tables.join(", ")),
        Occurrence::Event { name, value } => {
            format!("event {name} {}", to.bytes(value.as_bytes()))
        }
        Occurrence::Job { name, args, at } => {
            format!("job {name} {} at {at}", to.bytes(args.as_bytes()))
        }
        Occurrence::Published {
            topic,
            key,
            message,
        } => format!(
            "published {topic} key {} {}",
            key.as_deref()
                .map_or("none".to_owned(), |k| to.bytes(k.as_bytes())),
            to.bytes(message.as_bytes())
        ),
        Occurrence::Outbound(r) => {
            let mut h: Vec<String> = r
                .headers
                .iter()
                .map(|(n, v)| format!("{}: {v}", n.to_ascii_lowercase()))
                .collect();
            h.sort();
            format!(
                "outbound {} {} [{}] {}",
                r.method,
                r.url,
                h.join(" | "),
                to.bytes(&r.body)
            )
        }
        Occurrence::Mail(m) => {
            let list = |v: &[String]| v.iter().map(|a| quote(a)).collect::<Vec<_>>().join(", ");
            let opt = |v: &Option<String>| v.as_deref().map_or("none".to_owned(), quote);
            format!(
                "mail from {} to {} cc [{}] bcc [{}] reply_to {} subject {} {} {}",
                opt(&m.from),
                quote(&m.to),
                list(&m.cc),
                list(&m.bcc),
                opt(&m.reply_to),
                quote(&m.subject),
                if m.html { "html" } else { "text" },
                to.bytes(m.body.as_bytes())
            )
        }
        Occurrence::Message { conn, message } => format!(
            "message {} {}",
            conn_name(names, *conn),
            render_message(message, to)
        ),
        Occurrence::Chunk { conn, bytes } => {
            format!("chunk {} {}", conn_name(names, *conn), to.bytes(bytes))
        }
        Occurrence::Closed { conn, code, reason } => {
            format!(
                "closed {} {code} {}",
                conn_name(names, *conn),
                quote(reason)
            )
        }
        Occurrence::Ended { conn } => format!("ended {}", conn_name(names, *conn)),
    }
}

/// The transcript lines of one step: `heads` (the step's responses and
/// connection heads, each with its position) and the journal's
/// `entries`, in the order of their positions, so that the order of, say,
/// a commit and the response (§12.5, §1.3(7)) is compared across modes.
/// The positions themselves are not written: modes may number them
/// differently. A head and an entry at the same position (which a driver
/// should not report) keep the head first, so the order is total.
/// Consecutive chunks of one stream make one line: where a stream's body
/// is cut into chunks is the transport's choice, not behaviour of the
/// program (§1.3(2) observes its bytes).
fn step_lines(
    names: &BTreeMap<ConnId, String>,
    heads: Vec<(u64, String)>,
    entries: &[JournalEntry],
) -> Vec<String> {
    enum Item<'e> {
        Head(String),
        Entry(&'e Occurrence),
    }
    let mut items: Vec<(u64, Item<'_>)> = heads
        .into_iter()
        .map(|(seq, line)| (seq, Item::Head(line)))
        .collect();
    items.extend(entries.iter().map(|e| (e.seq, Item::Entry(&e.occurrence))));
    // Stable: a journal lists its entries in the order they happened.
    items.sort_by_key(|(seq, _)| *seq);
    let mut lines = Vec::with_capacity(items.len());
    let mut i = 0;
    while i < items.len() {
        match &mut items[i].1 {
            Item::Entry(Occurrence::Chunk { conn, .. }) => {
                let conn = *conn;
                let mut bytes = Vec::new();
                while let Some((_, Item::Entry(Occurrence::Chunk { conn: c, bytes: b }))) =
                    items.get(i)
                {
                    if *c != conn {
                        break;
                    }
                    bytes.extend_from_slice(b);
                    i += 1;
                }
                lines.push(format!(
                    "  chunk {} {}",
                    conn_name(names, conn),
                    show_full(&bytes)
                ));
            }
            Item::Entry(o) => {
                lines.push(format!("  {}", occurrence_line(names, o, For::Transcript)));
                i += 1;
            }
            Item::Head(line) => {
                lines.push(std::mem::take(line));
                i += 1;
            }
        }
    }
    lines
}

impl ScriptRun<'_> {
    fn render_occurrence(&self, o: &Occurrence, to: For) -> String {
        occurrence_line(&self.names, o, to)
    }

    /// Takes the journal's new entries into `pending`, and writes the step's
    /// lines to the transcript: `heads` and the entries in the order of
    /// their positions, or sorted when their order is unspecified (`sorted`,
    /// for a concurrent step).
    fn drain(&mut self, t: &mut Transcript, heads: Vec<(u64, String)>, sorted: bool) -> StepResult {
        let entries = if self.journal_error.is_some() {
            Vec::new()
        } else {
            match self.inst.journal() {
                Ok(entries) => entries,
                Err(e @ DriverError::Unsupported { .. }) => {
                    self.journal_error = Some(e);
                    Vec::new()
                }
                Err(e) => return Err(e.into()),
            }
        };
        let mut lines = step_lines(&self.names, heads, &entries);
        if sorted {
            lines.sort();
        }
        t.lines.extend(lines);
        self.pending.extend(entries);
        Ok(())
    }

    /// Removes and returns the pending entries that `pick` selects.
    fn take(&mut self, pick: impl Fn(&Occurrence) -> bool) -> Result<Vec<JournalEntry>, Stop> {
        if let Some(e) = &self.journal_error {
            return Err(Stop::Driver(e.clone()));
        }
        let (taken, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.pending)
            .into_iter()
            .partition(|e| pick(&e.occurrence));
        self.pending = kept;
        Ok(taken)
    }

    fn conn(&self, name: &str) -> Result<ConnId, Stop> {
        self.conns.get(name).copied().ok_or_else(|| {
            Stop::Mismatch(format!(
                "connection `{name}` was not opened (the program answered instead)"
            ))
        })
    }

    fn bind(&mut self, captures: Vars) {
        self.vars.extend(captures);
    }

    fn label(&mut self, label: Option<&String>, seq: u64) {
        if let Some(l) = label {
            self.labels.insert(l.clone(), seq);
        }
    }

    /// Matches pending journal entries against expectations of one kind.
    fn expect_entries<T>(
        &mut self,
        what: &str,
        taken: Vec<JournalEntry>,
        exp: &EntriesExpect<T>,
        try_match: impl Fn(&T, &Occurrence, &Vars) -> Option<Vars>,
        render_expect: impl Fn(&T) -> String,
    ) -> StepResult {
        let n = exp.entries.len();
        let assignment: Option<(Vec<usize>, Vars)> = if exp.ordered {
            if taken.len() != n {
                None
            } else {
                let mut vars = self.vars.clone();
                let mut caught = Vars::new();
                let mut ok = true;
                for (e, a) in exp.entries.iter().zip(&taken) {
                    match try_match(&e.expect, &a.occurrence, &vars) {
                        Some(c) => {
                            vars.extend(c.clone());
                            caught.extend(c);
                        }
                        None => {
                            ok = false;
                            break;
                        }
                    }
                }
                ok.then(|| ((0..n).collect(), caught))
            }
        } else if n == 1 && taken.len() == 1 {
            try_match(&exp.entries[0].expect, &taken[0].occurrence, &self.vars)
                .map(|c| (vec![0], c))
        } else {
            // Captures are refused here by the loader, so the assignment
            // alone decides.
            assign(n, taken.len(), true, |i, j| {
                try_match(&exp.entries[i].expect, &taken[j].occurrence, &self.vars).is_some()
            })
            .map(|a| (a, Vars::new()))
        };
        match assignment {
            Some((a, caught)) => {
                self.bind(caught);
                for (i, &j) in a.iter().enumerate() {
                    self.label(exp.entries[i].label.as_ref(), taken[j].seq);
                }
                Ok(())
            }
            None => Err(Stop::Mismatch(format!(
                "{what}: expected{} [{}], got [{}]",
                if exp.ordered { " in order" } else { "" },
                exp.entries
                    .iter()
                    .map(|e| render_expect(&e.expect))
                    .collect::<Vec<_>>()
                    .join(" | "),
                taken
                    .iter()
                    .map(|e| self.render_occurrence(&e.occurrence, For::Reader))
                    .collect::<Vec<_>>()
                    .join(" | ")
            ))),
        }
    }
}

fn opt_match(t: &Option<Template>, actual: &[u8], vars: &Vars, caught: &mut Vars) -> bool {
    match t {
        None => true,
        Some(t) => match matched(t, actual, vars) {
            Some(c) => {
                caught.extend(c);
                true
            }
            None => false,
        },
    }
}

fn opt_show(t: &Option<Template>) -> String {
    t.as_ref().map_or("*".to_owned(), |t| quote(&t.display()))
}

fn run_script(
    case: &Case,
    driver: &dyn Driver,
    mode: Mode,
    setup: &Setup,
    s: &Script,
    t: &mut Transcript,
) -> Outcome {
    let stubs = Arc::new(StubTable::default());
    let started = driver.start(&case.program, mode, setup, stubs.clone());
    if s.start_fails {
        return match started {
            Err(StartError::Startup { .. }) => {
                // The message is the implementation's wording (§1.3), so
                // the transcript records only that startup failed.
                t.push("start failed".into());
                Outcome::Passed
            }
            Err(StartError::Driver(d)) => d.into(),
            Ok(_) => fail(
                "start",
                "expected the program's startup to fail (§11.2), but it started",
            ),
        };
    }
    let inst = match started {
        Ok(i) => i,
        Err(e) => return start_error(e),
    };
    t.push("started".into());
    let mut run = ScriptRun {
        inst,
        vars: Vars::new(),
        labels: BTreeMap::new(),
        conns: BTreeMap::new(),
        names: BTreeMap::new(),
        pending: Vec::new(),
        journal_error: None,
        stubs,
    };
    if let Err(stop) = run.drain(t, Vec::new(), false) {
        return stop_outcome("start", stop);
    }
    for step in &s.steps {
        let at = format!("step {} ({})", step.index, action_name(&step.action));
        t.push(at.clone());
        let result = run_step(&mut run, &step.action, t);
        if let Err(stop) = result {
            return stop_outcome(&at, stop);
        }
    }
    Outcome::Passed
}

fn stop_outcome(at: &str, stop: Stop) -> Outcome {
    match stop {
        Stop::Mismatch(m) => fail(at, m),
        Stop::Driver(d) => d.into(),
    }
}

fn action_name(a: &Action) -> &'static str {
    match a {
        Action::Request { .. } => "request",
        Action::Concurrent { .. } => "concurrent",
        Action::Open {
            kind: ConnKind::Socket,
            ..
        } => "connect",
        Action::Open { .. } => "open",
        Action::Send { .. } => "send",
        Action::Close { .. } => "close",
        Action::Call { .. } => "call",
        Action::Advance(_) => "advance_ms",
        Action::RunJobs => "run_jobs",
        Action::RefuseCommits(_) => "refuse_commits",
        Action::Stub(_) => "stub",
        Action::ExpectCommits(_) => "expect_commits",
        Action::ExpectEvents(_) => "expect_events",
        Action::ExpectJobs(_) => "expect_jobs",
        Action::ExpectPublished(_) => "expect_published",
        Action::ExpectOutbound(_) => "expect_outbound",
        Action::ExpectMail(_) => "expect_mail",
        Action::ExpectMessages { .. } => "expect_messages",
        Action::ExpectBody { .. } => "expect_body",
        Action::ExpectSameMessages(_) => "expect_same_messages",
        Action::ExpectTable { .. } => "expect_table",
        Action::ExpectOrder(_) => "expect_order",
    }
}

fn response_mismatch(problems: Vec<String>) -> Stop {
    Stop::Mismatch(problems.join("; "))
}

#[allow(clippy::too_many_lines)] // One arm per action keeps the semantics of each in one place.
fn run_step(run: &mut ScriptRun<'_>, action: &Action, t: &mut Transcript) -> StepResult {
    match action {
        Action::Request { request, expect } => {
            let req = build_request(request, &run.vars)?;
            let resp = run.inst.request(&req)?;
            let head = (
                resp.seq,
                format!("  {}", render_response(&resp, For::Transcript)),
            );
            run.label(request.label.as_ref(), resp.seq);
            if let Some(e) = expect {
                let seen = Observed {
                    status: resp.status,
                    headers: &resp.headers,
                    body: Some(&resp.body),
                };
                match match_response(e, &seen, &run.vars) {
                    Ok(caught) => run.bind(caught),
                    Err(problems) => {
                        t.push(head.1);
                        return Err(response_mismatch(problems));
                    }
                }
            }
            run.drain(t, vec![head], false)
        }
        Action::Concurrent { requests, expect } => {
            let built = requests
                .iter()
                .map(|r| build_request(r, &run.vars))
                .collect::<Result<Vec<_>, _>>()?;
            let resps = run.inst.request_all(&built)?;
            if resps.len() != built.len() {
                return Err(Stop::Driver(DriverError::failed(format!(
                    "request_all returned {} responses for {} requests",
                    resps.len(),
                    built.len()
                ))));
            }
            let heads: Vec<(u64, String)> = resps
                .iter()
                .map(|r| (r.seq, format!("  {}", render_response(r, For::Transcript))))
                .collect();
            for (r, resp) in requests.iter().zip(&resps) {
                run.label(r.label.as_ref(), resp.seq);
            }
            let ok = assign(expect.len(), resps.len(), true, |i, j| {
                let seen = Observed {
                    status: resps[j].status,
                    headers: &resps[j].headers,
                    body: Some(&resps[j].body),
                };
                match_response(&expect[i], &seen, &run.vars).is_ok()
            });
            if ok.is_none() {
                let mut lines: Vec<String> = heads.into_iter().map(|(_, l)| l).collect();
                lines.sort();
                t.lines.extend(lines);
                return Err(Stop::Mismatch(format!(
                    "no assignment of the responses to the expectations holds; got [{}]",
                    resps
                        .iter()
                        .map(|r| render_response(r, For::Reader))
                        .collect::<Vec<_>>()
                        .join(" | ")
                )));
            }
            run.drain(t, heads, true)
        }
        Action::Open {
            request,
            kind,
            conn,
            expect,
        } => {
            let req = build_request(request, &run.vars)?;
            let opened = run.inst.open(&req, *kind)?;
            let (seq, status, headers, body, line) = match &opened {
                Opened::Connected {
                    conn: id,
                    seq,
                    status,
                    headers,
                } => {
                    run.conns.insert(conn.clone(), *id);
                    run.names.insert(*id, conn.clone());
                    (
                        *seq,
                        *status,
                        headers.as_slice(),
                        None,
                        format!("  opened {conn} {}", render_head(*status, headers)),
                    )
                }
                Opened::Answered(resp) => (
                    resp.seq,
                    resp.status,
                    resp.headers.as_slice(),
                    Some(resp.body.as_slice()),
                    format!("  {}", render_response(resp, For::Transcript)),
                ),
            };
            run.label(request.label.as_ref(), seq);
            if let Some(e) = expect {
                let seen = Observed {
                    status,
                    headers,
                    body,
                };
                match match_response(e, &seen, &run.vars) {
                    Ok(caught) => run.bind(caught),
                    Err(problems) => {
                        t.push(line);
                        return Err(response_mismatch(problems));
                    }
                }
            }
            run.drain(t, vec![(seq, line)], false)
        }
        Action::Send { conn, message } => {
            let id = run.conn(conn)?;
            let msg = match message {
                MessageTemplate::Text(tpl) => {
                    WsMessage::Text(utf8("the message", rendered(tpl, &run.vars))?)
                }
                MessageTemplate::Binary(b) => WsMessage::Binary(b.clone()),
            };
            run.inst.send(id, &msg)?;
            run.drain(t, Vec::new(), false)
        }
        Action::Close { conn, code, reason } => {
            let id = run.conn(conn)?;
            run.inst.close(id, *code, reason)?;
            run.drain(t, Vec::new(), false)
        }
        Action::Call {
            function,
            input,
            expect,
        } => {
            let got = run.inst.call(&Call {
                function: function.clone(),
                input: input.clone(),
                commit: true,
            })?;
            t.push(format!("  {}", render_call(&got, For::Transcript)));
            let caught = match_call(expect, &got, &run.vars).map_err(Stop::Mismatch)?;
            run.bind(caught);
            run.drain(t, Vec::new(), false)
        }
        Action::Advance(d) => {
            run.inst.advance(*d)?;
            run.drain(t, Vec::new(), false)
        }
        Action::RunJobs => {
            run.inst.run_jobs()?;
            run.drain(t, Vec::new(), false)
        }
        Action::RefuseCommits(n) => {
            run.inst.refuse_commits(*n)?;
            Ok(())
        }
        Action::Stub(s) => {
            let url = resolved(&s.url, &run.vars);
            let reply = match &s.reply {
                StubReply::ConnectionFailed => OutboundReply::ConnectionFailed,
                StubReply::TimedOut => OutboundReply::TimedOut,
                StubReply::Response {
                    status,
                    headers,
                    body,
                } => {
                    let mut h = Vec::new();
                    for (n, v) in headers {
                        h.push((
                            n.clone(),
                            utf8(&format!("stub header `{n}`"), rendered(v, &run.vars))?,
                        ));
                    }
                    OutboundReply::Response {
                        status: *status,
                        headers: h,
                        body: rendered(body, &run.vars),
                    }
                }
            };
            run.stubs
                .stubs
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(LiveStub {
                    method: s.method.clone(),
                    url,
                    left: s.times,
                    reply,
                });
            Ok(())
        }
        Action::ExpectCommits(exp) => {
            let taken = run.take(|o| matches!(o, Occurrence::Commit { .. }))?;
            run.expect_entries(
                "commits",
                taken,
                exp,
                |e, o, _| match o {
                    Occurrence::Commit { tables } => e
                        .tables
                        .as_ref()
                        .is_none_or(|t| t == tables)
                        .then(Vars::new),
                    _ => None,
                },
                |e| {
                    e.tables.as_ref().map_or("commit *".to_owned(), |t| {
                        format!("commit [{}]", t.join(", "))
                    })
                },
            )
        }
        Action::ExpectEvents(exp) => {
            let taken = run.take(|o| matches!(o, Occurrence::Event { .. }))?;
            run.expect_entries(
                "events",
                taken,
                exp,
                |e, o, vars| match o {
                    Occurrence::Event { name, value }
                        if e.name.as_ref().is_none_or(|n| n == name) =>
                    {
                        let mut c = Vars::new();
                        opt_match(&e.value, value.as_bytes(), vars, &mut c).then_some(c)
                    }
                    _ => None,
                },
                |e| {
                    format!(
                        "event {} {}",
                        e.name.as_deref().unwrap_or("*"),
                        opt_show(&e.value)
                    )
                },
            )
        }
        Action::ExpectJobs(exp) => {
            let taken = run.take(|o| matches!(o, Occurrence::Job { .. }))?;
            run.expect_entries(
                "jobs",
                taken,
                exp,
                |e, o, vars| match o {
                    Occurrence::Job { name, args, at }
                        if e.name.as_ref().is_none_or(|n| n == name)
                            && e.at.is_none_or(|w| w == *at) =>
                    {
                        let mut c = Vars::new();
                        opt_match(&e.args, args.as_bytes(), vars, &mut c).then_some(c)
                    }
                    _ => None,
                },
                |e| {
                    format!(
                        "job {} {}{}",
                        e.name.as_deref().unwrap_or("*"),
                        opt_show(&e.args),
                        e.at.map_or(String::new(), |a| format!(" at {a}"))
                    )
                },
            )
        }
        Action::ExpectPublished(exp) => {
            let taken = run.take(|o| matches!(o, Occurrence::Published { .. }))?;
            run.expect_entries(
                "published messages",
                taken,
                exp,
                |e, o, vars| match o {
                    Occurrence::Published {
                        topic,
                        key,
                        message,
                    } if e.topic.as_ref().is_none_or(|t| t == topic) => {
                        let mut c = Vars::new();
                        let key_ok = match (&e.key, key) {
                            (None, _) => true,
                            (Some(_), None) => false,
                            (Some(_), Some(k)) => opt_match(&e.key, k.as_bytes(), vars, &mut c),
                        };
                        (key_ok && opt_match(&e.message, message.as_bytes(), vars, &mut c))
                            .then_some(c)
                    }
                    _ => None,
                },
                |e| {
                    format!(
                        "published {} key {} {}",
                        e.topic.as_deref().unwrap_or("*"),
                        opt_show(&e.key),
                        opt_show(&e.message)
                    )
                },
            )
        }
        Action::ExpectOutbound(exp) => {
            let taken = run.take(|o| matches!(o, Occurrence::Outbound(_)))?;
            run.expect_entries(
                "outbound requests",
                taken,
                exp,
                |e, o, vars| match o {
                    Occurrence::Outbound(r) if e.method.as_ref().is_none_or(|m| *m == r.method) => {
                        let mut c = Vars::new();
                        if !opt_match(&e.url, r.url.as_bytes(), vars, &mut c) {
                            return None;
                        }
                        let lower: Vec<(String, String)> = r
                            .headers
                            .iter()
                            .map(|(n, v)| (n.to_ascii_lowercase(), v.clone()))
                            .collect();
                        let h = match_multiset(
                            &e.headers_include,
                            &lower,
                            false,
                            vars,
                            |(_, t)| t.captures().next().is_some(),
                            |(n, t), (an, av), vars| {
                                if n == an {
                                    matched(t, av.as_bytes(), vars)
                                } else {
                                    None
                                }
                            },
                        )
                        // An ambiguous capture is no match: the entry's
                        // captures would depend on the order of the fields.
                        .ok()?;
                        c.extend(h);
                        opt_match(&e.body, &r.body, vars, &mut c).then_some(c)
                    }
                    _ => None,
                },
                |e| {
                    format!(
                        "outbound {} {} body {}",
                        e.method.as_deref().unwrap_or("*"),
                        opt_show(&e.url),
                        opt_show(&e.body)
                    )
                },
            )
        }
        Action::ExpectMail(exp) => {
            let taken = run.take(|o| matches!(o, Occurrence::Mail(_)))?;
            run.expect_entries(
                "mail",
                taken,
                exp,
                |e, o, vars| match o {
                    Occurrence::Mail(m) => {
                        let mut c = Vars::new();
                        (opt_match(&e.to, m.to.as_bytes(), vars, &mut c)
                            && opt_match(&e.subject, m.subject.as_bytes(), vars, &mut c)
                            && opt_match(&e.body, m.body.as_bytes(), vars, &mut c))
                        .then_some(c)
                    }
                    _ => None,
                },
                |e| {
                    format!(
                        "mail to {} subject {}",
                        opt_show(&e.to),
                        opt_show(&e.subject)
                    )
                },
            )
        }
        Action::ExpectMessages {
            conn,
            messages,
            closed,
        } => {
            let id = run.conn(conn)?;
            let taken =
                run.take(|o| matches!(o, Occurrence::Message { conn: c, .. } if *c == id))?;
            run.expect_entries(
                &format!("messages on `{conn}`"),
                taken,
                messages,
                |e, o, vars| match (e, o) {
                    (
                        MessageTemplate::Text(tpl),
                        Occurrence::Message {
                            message: WsMessage::Text(s),
                            ..
                        },
                    ) => matched(tpl, s.as_bytes(), vars),
                    (
                        MessageTemplate::Binary(b),
                        Occurrence::Message {
                            message: WsMessage::Binary(a),
                            ..
                        },
                    ) => (a == b).then(Vars::new),
                    _ => None,
                },
                |e| match e {
                    MessageTemplate::Text(tpl) => format!("text {}", quote(&tpl.display())),
                    MessageTemplate::Binary(b) => format!("binary {}", show(b)),
                },
            )?;
            if let Some(code) = closed {
                let closes =
                    run.take(|o| matches!(o, Occurrence::Closed { conn: c, .. } if *c == id))?;
                match closes.as_slice() {
                    [
                        JournalEntry {
                            occurrence: Occurrence::Closed { code: got, .. },
                            ..
                        },
                    ] if got == code => {}
                    [] => {
                        return Err(Stop::Mismatch(format!(
                            "`{conn}`: expected the program to close it with {code}; it is open"
                        )));
                    }
                    other => {
                        let got: Vec<String> = other
                            .iter()
                            .map(|e| run.render_occurrence(&e.occurrence, For::Reader))
                            .collect();
                        return Err(Stop::Mismatch(format!(
                            "`{conn}`: expected a close with {code}, got [{}]",
                            got.join(" | ")
                        )));
                    }
                }
            }
            Ok(())
        }
        Action::ExpectBody { conn, body, ended } => {
            let id = run.conn(conn)?;
            let chunks =
                run.take(|o| matches!(o, Occurrence::Chunk { conn: c, .. } if *c == id))?;
            let bytes: Vec<u8> = chunks
                .iter()
                .flat_map(|e| match &e.occurrence {
                    Occurrence::Chunk { bytes, .. } => bytes.clone(),
                    _ => Vec::new(),
                })
                .collect();
            let caught = matched(body, &bytes, &run.vars).ok_or_else(|| {
                Stop::Mismatch(format!(
                    "body of `{conn}`: expected {}, got {}",
                    quote(&body.display()),
                    show(&bytes)
                ))
            })?;
            run.bind(caught);
            if *ended
                && run
                    .take(|o| matches!(o, Occurrence::Ended { conn: c } if *c == id))?
                    .is_empty()
            {
                return Err(Stop::Mismatch(format!(
                    "`{conn}`: expected the response to have ended; it is still open"
                )));
            }
            Ok(())
        }
        Action::ExpectSameMessages(conns) => {
            let mut seqs: Vec<(String, Vec<WsMessage>)> = Vec::new();
            for name in conns {
                let id = run.conn(name)?;
                let taken =
                    run.take(|o| matches!(o, Occurrence::Message { conn: c, .. } if *c == id))?;
                let msgs = taken
                    .into_iter()
                    .filter_map(|e| match e.occurrence {
                        Occurrence::Message { message, .. } => Some(message),
                        _ => None,
                    })
                    .collect();
                seqs.push((name.clone(), msgs));
            }
            let (first, rest) = seqs.split_first().expect("at least two");
            for (name, msgs) in rest {
                if *msgs != first.1 {
                    let r = |m: &[WsMessage]| {
                        m.iter()
                            .map(|m| render_message(m, For::Reader))
                            .collect::<Vec<_>>()
                            .join(" | ")
                    };
                    return Err(Stop::Mismatch(format!(
                        "`{}` received [{}] but `{name}` received [{}]",
                        first.0,
                        r(&first.1),
                        r(msgs)
                    )));
                }
            }
            Ok(())
        }
        Action::ExpectTable { table, rows } => {
            let actual = run.inst.table(table)?;
            let mut lines: Vec<String> = actual
                .iter()
                .map(|r| {
                    let cols: Vec<String> = r
                        .columns
                        .iter()
                        .map(|(n, v)| format!("{n}={}", v.as_deref().map_or("null".into(), quote)))
                        .collect();
                    format!("  row {table} {}", cols.join(" "))
                })
                .collect();
            lines.sort();
            let shown = lines
                .iter()
                .map(|l| l.trim_start().to_owned())
                .collect::<Vec<_>>()
                .join(" | ");
            for l in lines {
                t.push(l);
            }
            let row_ok = |e: &RowExpect, a: &Row| {
                e.columns.iter().all(|(name, want)| {
                    match a.columns.iter().find(|(n, _)| n == name) {
                        None => false,
                        Some((_, got)) => match (want, got) {
                            (None, None) => true,
                            (Some(tpl), Some(v)) => matched(tpl, v.as_bytes(), &run.vars).is_some(),
                            _ => false,
                        },
                    }
                })
            };
            if assign(rows.len(), actual.len(), true, |i, j| {
                row_ok(&rows[i], &actual[j])
            })
            .is_none()
            {
                let want: Vec<String> = rows
                    .iter()
                    .map(|r| {
                        r.columns
                            .iter()
                            .map(|(n, v)| {
                                format!(
                                    "{n}={}",
                                    v.as_ref().map_or("null".into(), |t| quote(&t.display()))
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(" ")
                    })
                    .collect();
                return Err(Stop::Mismatch(format!(
                    "table `{table}`: expected rows [{}], got [{shown}]",
                    want.join(" | ")
                )));
            }
            Ok(())
        }
        Action::ExpectOrder(labels) => {
            let seqs: Vec<u64> = labels
                .iter()
                .map(|l| {
                    run.labels.get(l).copied().ok_or_else(|| {
                        Stop::Mismatch(format!("label `{l}` was given to nothing that happened"))
                    })
                })
                .collect::<Result<_, _>>()?;
            if seqs.windows(2).any(|w| w[0] >= w[1]) {
                let shown: Vec<String> = labels
                    .iter()
                    .zip(&seqs)
                    .map(|(l, s)| format!("{l}@{s}"))
                    .collect();
                return Err(Stop::Mismatch(format!(
                    "expected the order {}, got positions {}",
                    labels.join(" < "),
                    shown.join(", ")
                )));
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn form_encoding_follows_the_urlencoded_serializer() {
        let pairs = vec![
            (b"name".to_vec(), b"A b&c=d".to_vec()),
            (b"x*".to_vec(), "é~".as_bytes().to_vec()),
        ];
        assert_eq!(
            form_encode(&pairs),
            b"name=A+b%26c%3Dd&x*=%C3%A9%7E".to_vec()
        );
    }

    #[test]
    fn warnings_are_compared_as_an_inclusion() {
        let v = |l: &[&str]| l.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        assert!(missing_warnings(&v(&[]), &v(&["R-4.4-1"])).is_empty());
        assert!(missing_warnings(&v(&["R-4.4-1"]), &v(&["R-4.4-1", "R-19.4-4"])).is_empty());
        assert_eq!(
            missing_warnings(&v(&["R-4.4-1", "R-19.4-4"]), &v(&["R-4.4-1"])),
            ["R-19.4-4"]
        );
        let mut out = Vec::new();
        compare_warnings(&v(&["R-19.4-4"]), &v(&["R-4.4-1"]), &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(
            out[0].message,
            "rules of warnings: expected at least [R-19.4-4], got [R-4.4-1] (missing [R-19.4-4])"
        );
    }

    #[test]
    fn an_unbound_variable_is_a_defect_of_the_runner_not_a_mismatch() {
        let t = Template::parse("/notes/{{id}}").expect("a template");
        let matching = guarded(|| matched(&t, b"/notes/7", &Vars::new()));
        let rendering = guarded(|| rendered(&t, &Vars::new()));
        for got in [matching.map(|_| ()), rendering.map(|_| ())] {
            match got {
                Err(Outcome::DriverFailed { message }) => assert!(
                    message.starts_with("a defect of ryo-conform, not of the implementation")
                        && message.contains("variable `id` is not bound"),
                    "{message}"
                ),
                other => panic!("expected a defect, got {other:?}"),
            }
        }
    }

    #[test]
    fn transcripts_compare_line_by_line() {
        let a = Transcript {
            lines: vec!["a".into(), "b".into()],
        };
        let b = Transcript {
            lines: vec!["a".into(), "c".into(), "d".into()],
        };
        assert_eq!(compare_transcripts(&a, &a), None);
        assert_eq!(
            compare_transcripts(&a, &b),
            Some((1, "b".into(), "c".into()))
        );
        let c = Transcript {
            lines: vec!["a".into()],
        };
        assert_eq!(
            compare_transcripts(&c, &a),
            Some((1, String::new(), "b".into()))
        );
    }

    #[test]
    fn stubs_answer_first_match_and_count_down() {
        let table = StubTable::default();
        let reply = |s: u16| OutboundReply::Response {
            status: s,
            headers: vec![],
            body: vec![],
        };
        table.stubs.lock().unwrap().push(LiveStub {
            method: "POST".into(),
            url: Template::parse("https://pay.test/{{*}}").unwrap(),
            left: Some(1),
            reply: reply(503),
        });
        table.stubs.lock().unwrap().push(LiveStub {
            method: "POST".into(),
            url: Template::parse("https://pay.test/{{*}}").unwrap(),
            left: None,
            reply: reply(200),
        });
        let req = OutboundRequest {
            method: "POST".into(),
            url: "https://pay.test/charges".into(),
            headers: vec![],
            body: vec![],
        };
        assert_eq!(table.respond(&req), reply(503));
        assert_eq!(table.respond(&req), reply(200));
        assert_eq!(table.respond(&req), reply(200));
        let other = OutboundRequest {
            method: "GET".into(),
            ..req
        };
        assert_eq!(table.respond(&other), OutboundReply::ConnectionFailed);
    }
}
