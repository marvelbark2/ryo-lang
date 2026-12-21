//! Verdicts that the review of T-CF-01 found wrong, each pinned here:
//!
//! * transcripts compare every observed byte, however long the value;
//! * a label names a determined entry, so `expect_order` cannot depend on
//!   the runner's assignment;
//! * the per-mode summary, the rules and the sections agree that a
//!   divergence is not a pass;
//! * a run of one mode has its own verdict ([`Report::passed_in`]);
//! * a driver that can only check passes the cases that only check;
//! * a case has the same id and seed in a run of part of the suite;
//! * a capture neither fails a match that exists nor depends on the order
//!   of header fields;
//! * modes are compared on behaviour, not on the implementation's wording
//!   or on where a stream's body is cut into chunks.

mod common;

use std::sync::{Arc, Mutex};

use common::{FakeDriver, registry, write_files};
use ryo_conform::case::{
    Call, CallOutcome, CaseResult, CheckOptions, CheckReport, ConnId, ConnKind, Driver,
    DriverError, HttpRequest, HttpResponse, Input, Instance, Instant, JournalEntry, Mode, ModeSet,
    Occurrence, Opened, OutboundRequest, OutboundService, Outcome, Output, Program, RunOptions,
    Setup, StartError, Suite, TestFailure, TestOutcome, TestResult, WsMessage, run_case, run_suite,
};
use ryo_conform::report::Report;

/// Writes `cases` (id, `case.toml`) under a fresh directory and loads it.
fn suite_of(cases: &[(&str, &str)]) -> (tempfile::TempDir, Suite) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    for (id, toml) in cases {
        write_files(&dir.path().join(id), &[("case.toml", toml.as_bytes())]);
    }
    let suite = Suite::load(dir.path(), &registry()).expect("readable");
    assert!(suite.errors.is_empty(), "{:#?}", suite.errors);
    (dir, suite)
}

fn run_toml(toml: &str, driver: &dyn Driver) -> CaseResult {
    let (_dir, suite) = suite_of(&[("c", toml)]);
    run_case(&suite.cases[0], driver, ModeSet::ALL)
}

fn failure_text(o: &Outcome) -> String {
    match o {
        Outcome::Failed(m) => m
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("\n"),
        other => panic!("expected a failure, got {other:?}"),
    }
}

// ── A driver whose long observations differ late ────────────────────────────

/// Every observation is `len` bytes of `a`; in jit, the byte at `differ`
/// (if any) is `b`. A stream's body is cut into two chunks at `split`, or
/// at `jit_split` in jit.
#[derive(Debug, Clone, Copy)]
struct Late {
    len: usize,
    differ: Option<usize>,
    split: usize,
    jit_split: usize,
}

impl Late {
    fn differing_at(len: usize, at: usize) -> Late {
        Late {
            len,
            differ: Some(at),
            split: 1_000,
            jit_split: 1_000,
        }
    }
}

impl Driver for Late {
    fn modes(&self) -> ModeSet {
        ModeSet::ALL
    }

    fn check(&self, _: &Program, _: &CheckOptions) -> Result<CheckReport, DriverError> {
        Ok(CheckReport::default())
    }

    fn start<'d>(
        &'d self,
        _: &Program,
        mode: Mode,
        _: &Setup,
        _: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        let mut body = vec![b'a'; self.len];
        if mode == Mode::Jit
            && let Some(at) = self.differ
        {
            body[at] = b'b';
        }
        let split = if mode == Mode::Jit {
            self.jit_split
        } else {
            self.split
        };
        Ok(Box::new(LateInstance {
            body,
            split,
            seq: 0,
            journal: Vec::new(),
        }))
    }
}

struct LateInstance {
    body: Vec<u8>,
    split: usize,
    seq: u64,
    journal: Vec<JournalEntry>,
}

impl LateInstance {
    fn next(&mut self) -> u64 {
        self.seq += 1;
        self.seq
    }

    fn record(&mut self, occurrence: Occurrence) {
        let seq = self.next();
        self.journal.push(JournalEntry { seq, occurrence });
    }

    fn text(&self) -> String {
        String::from_utf8(self.body.clone()).expect("ASCII")
    }
}

impl Instance for LateInstance {
    fn call(&mut self, _: &Call) -> Result<CallOutcome, DriverError> {
        Ok(CallOutcome::Returned(Output::Json(format!(
            "\"{}\"",
            self.text()
        ))))
    }

    fn request(&mut self, r: &HttpRequest) -> Result<HttpResponse, DriverError> {
        let body = if r.target == "/out" {
            let sent = self.body.clone();
            self.record(Occurrence::Outbound(OutboundRequest {
                method: "POST".into(),
                url: "https://far.test/x".into(),
                headers: Vec::new(),
                body: sent,
            }));
            b"ok".to_vec()
        } else {
            self.body.clone()
        };
        let seq = self.next();
        Ok(HttpResponse {
            seq,
            status: 200,
            headers: vec![("Content-Type".into(), "text/plain".into())],
            body,
        })
    }

    fn open(&mut self, _: &HttpRequest, kind: ConnKind) -> Result<Opened, DriverError> {
        let conn = ConnId(1);
        let seq = self.next();
        let status = if kind == ConnKind::Stream {
            let (a, b) = self.body.split_at(self.split);
            let (a, b) = (a.to_vec(), b.to_vec());
            self.record(Occurrence::Chunk { conn, bytes: a });
            self.record(Occurrence::Chunk { conn, bytes: b });
            self.record(Occurrence::Ended { conn });
            200
        } else {
            101
        };
        Ok(Opened::Connected {
            conn,
            seq,
            status,
            headers: Vec::new(),
        })
    }

    fn send(&mut self, conn: ConnId, _: &WsMessage) -> Result<(), DriverError> {
        let message = WsMessage::Text(self.text());
        self.record(Occurrence::Message { conn, message });
        Ok(())
    }

    fn journal(&mut self) -> Result<Vec<JournalEntry>, DriverError> {
        Ok(std::mem::take(&mut self.journal))
    }
}

const RESPONSE: &str = "kind = \"script\"\nrules = [\"R-1.3-2\"]\nmodes = [\"vm\", \"jit\"]\n[[step]]\nrequest = { target = \"/x\" }\nexpect = { status = 200 }\n";
const OUTBOUND: &str = "kind = \"script\"\nrules = [\"R-1.3-5\"]\nmodes = [\"vm\", \"jit\"]\n[[step]]\nrequest = { target = \"/out\" }\nexpect = { status = 200, body = { text = \"ok\" } }\n";
const STREAM: &str = "kind = \"script\"\nrules = [\"R-1.3-2\"]\nmodes = [\"vm\", \"jit\"]\n[[step]]\nopen = { conn = \"s\", target = \"/s\" }\n";
const MESSAGE: &str = "kind = \"script\"\nrules = [\"R-1.3-2\"]\nmodes = [\"vm\", \"jit\"]\n[[step]]\nconnect = { conn = \"c\", target = \"/c\" }\n[[step]]\nsend = { conn = \"c\", text = \"hi\" }\n";
const CALL: &str = "kind = \"vectors\"\nrules = [\"R-1.3-2\"]\nmodes = [\"vm\", \"jit\"]\n[[vector]]\nname = \"v\"\ncall = \"f\"\nreturns = { json = \"{{*}}\" }\n";

/// The blocker of the review: a transcript line was cut at 2,000 bytes, so
/// two modes whose values differ only after that (at equal length) did not
/// diverge. Every place a long value is observed is checked: a response
/// body, an outbound request's body, a stream's body, a socket message and
/// a call's output.
#[test]
fn modes_that_differ_after_byte_2000_of_any_observation_diverge() {
    let late = Late::differing_at(2_005, 2_003);
    for (what, toml) in [
        ("response body", RESPONSE),
        ("outbound body", OUTBOUND),
        ("stream body", STREAM),
        ("socket message", MESSAGE),
        ("call output", CALL),
    ] {
        let r = run_toml(toml, &late);
        assert!(
            r.modes.iter().all(|m| m.outcome.is_pass()),
            "{what}: every mode meets the case's expectations: {r:#?}"
        );
        let d = r
            .divergence
            .as_ref()
            .unwrap_or_else(|| panic!("{what}: the modes must diverge: {r:#?}"));
        assert_eq!((d.first, d.second), (Mode::Vm, Mode::Jit), "{what}");
        assert!(!r.passed(), "{what}");
        // The divergence is shown around its offset, not as 2 KB lines
        // that look the same.
        assert_ne!(d.left, d.right, "{what}: {d:?}");
        assert!(
            d.left.starts_with("…(") && d.left.contains("bytes before)"),
            "{what}: {d:?}"
        );
        assert!(d.left.len() < 2_200 && d.right.len() < 2_200, "{what}");
        assert!(
            d.right.contains("aba") && !d.left.contains("aba"),
            "{what}: {d:?}"
        );
    }

    // The same driver without the difference: no divergence, a pass; and
    // a short value differing early diverges as before.
    let same = Late {
        differ: None,
        ..late
    };
    for toml in [RESPONSE, OUTBOUND, STREAM, MESSAGE, CALL] {
        let r = run_toml(toml, &same);
        assert!(r.passed(), "{toml}\n{r:#?}");
    }
    let short = run_toml(RESPONSE, &Late::differing_at(100, 50));
    let d = short.divergence.expect("diverges");
    assert!(
        !d.left.contains("bytes before"),
        "a short line is shown whole"
    );
    let (l, r) = (d.left.as_bytes(), d.right.as_bytes());
    assert_eq!(l[..d.offset], r[..d.offset], "{d:?}");
    assert_ne!(
        l[d.offset], r[d.offset],
        "offset is the first difference: {d:?}"
    );
}

/// Where a stream's body is cut into chunks is the transport's choice:
/// modes that cut the same bytes differently do not diverge.
#[test]
fn chunk_boundaries_are_not_compared_across_modes() {
    let driver = Late {
        len: 3_000,
        differ: None,
        split: 1_000,
        jit_split: 17,
    };
    let r = run_toml(STREAM, &driver);
    assert!(r.passed(), "{r:#?}");
}

/// The summary, the rules and the sections agree: a case whose modes
/// diverged has passed in no mode, and the summary says it diverged.
#[test]
fn a_divergence_is_counted_as_such_by_the_summary_the_rules_and_the_sections() {
    let (_dir, suite) = suite_of(&[("d/response", RESPONSE)]);
    let options = RunOptions {
        modes: ModeSet::of(&[Mode::Vm, Mode::Jit]),
        threads: 1,
    };
    let results = run_suite(&suite, &Late::differing_at(2_005, 2_003), &options);
    let report = Report::new(&registry(), &suite, options.modes, Some(&results));
    let counts: Vec<(&str, usize, usize, usize)> = report
        .summary
        .iter()
        .map(|s| (s.mode.as_str(), s.applicable, s.passed, s.diverged))
        .collect();
    assert_eq!(counts, [("vm", 1, 0, 1), ("jit", 1, 0, 1)]);
    let rule = report
        .rules
        .iter()
        .find(|r| r.id == "R-1.3-2")
        .expect("listed");
    let section = report
        .sections
        .iter()
        .find(|s| s.section == "1.3")
        .expect("listed");
    for mode in [Mode::Vm, Mode::Jit] {
        assert!(!rule.passed_in(mode), "{mode}");
        assert_eq!(rule.modes[mode.name()].passed, 0, "{mode}");
        assert_eq!(section.passed[mode.name()], 0, "{mode}");
        assert!(!report.passed_in(mode), "{mode}");
    }
    assert!(!report.passed());
    let text = report.to_text();
    assert!(text.contains("0 passed, 1 diverged"), "{text}");
    assert!(text.contains("diverged at line"), "{text}");

    // Without the difference, all three count a pass.
    let results = run_suite(
        &suite,
        &Late {
            differ: None,
            ..Late::differing_at(2_005, 0)
        },
        &options,
    );
    let report = Report::new(&registry(), &suite, options.modes, Some(&results));
    assert!(
        report
            .summary
            .iter()
            .all(|s| s.passed == 1 && s.diverged == 0)
    );
    assert!(report.passed() && report.passed_in(Mode::Vm) && report.passed_in(Mode::Jit));
}

// ── Labels on journal entries ───────────────────────────────────────────────

/// A commit, the response, then another commit (as an `after_response`
/// block would commit after the response).
#[derive(Debug)]
struct CommitAround;

impl Driver for CommitAround {
    fn modes(&self) -> ModeSet {
        ModeSet::ALL
    }

    fn check(&self, _: &Program, _: &CheckOptions) -> Result<CheckReport, DriverError> {
        Ok(CheckReport::default())
    }

    fn start<'d>(
        &'d self,
        _: &Program,
        _: Mode,
        _: &Setup,
        _: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        Ok(Box::new(Around {
            journal: Vec::new(),
        }))
    }
}

struct Around {
    journal: Vec<JournalEntry>,
}

impl Instance for Around {
    fn request(&mut self, _: &HttpRequest) -> Result<HttpResponse, DriverError> {
        let commit = |seq| JournalEntry {
            seq,
            occurrence: Occurrence::Commit {
                tables: vec!["t".into()],
            },
        };
        self.journal.push(commit(1));
        self.journal.push(commit(3));
        Ok(HttpResponse {
            seq: 2,
            status: 200,
            headers: Vec::new(),
            body: Vec::new(),
        })
    }

    fn journal(&mut self) -> Result<Vec<JournalEntry>, DriverError> {
        Ok(std::mem::take(&mut self.journal))
    }
}

/// The review's probe: labels on two identical commits in a list matched in
/// any order were given by the assignment, so the true order failed and the
/// reversed one passed. Such labels are now refused at load; with
/// `ordered = true` each label names the entry at its place, and only the
/// true order passes.
#[test]
fn labels_on_journal_entries_name_determined_entries() {
    let case = |ordered: &str, order: &str| {
        format!(
            "kind = \"script\"\nrules = [\"R-1.3-7\"]\n[[step]]\nrequest = {{ target = \"/r\", label = \"r\" }}\n[[step]]\nexpect_commits = [{{ label = \"a\" }}, {{ label = \"b\" }}]\n{ordered}[[step]]\nexpect_order = {order}\n"
        )
    };
    let unordered = case("", "[\"a\", \"r\", \"b\"]");
    let dir = tempfile::tempdir().expect("a temporary directory");
    write_files(
        &dir.path().join("c"),
        &[("case.toml", unordered.as_bytes())],
    );
    let suite = Suite::load(dir.path(), &registry()).expect("readable");
    assert_eq!(suite.cases.len(), 0);
    assert!(
        suite.errors[0]
            .message
            .contains("which entry a label names is not determined"),
        "{:?}",
        suite.errors
    );

    let right = run_toml(
        &case("ordered = true\n", "[\"a\", \"r\", \"b\"]"),
        &CommitAround,
    );
    assert!(right.passed(), "{right:#?}");
    let wrong = run_toml(
        &case("ordered = true\n", "[\"b\", \"r\", \"a\"]"),
        &CommitAround,
    );
    let text = failure_text(wrong.outcome_in(Mode::Vm).expect("ran"));
    assert!(
        text.contains("expected the order b < r < a, got positions b@3, r@2, a@1"),
        "{text}"
    );
}

// ── A driver that can only check ────────────────────────────────────────────

/// The front end of the test double and nothing else: no mode, no need, no
/// execution. This is what T-TL-01's adapter is at first.
struct CheckOnly(FakeDriver);

impl Driver for CheckOnly {
    fn check(&self, program: &Program, options: &CheckOptions) -> Result<CheckReport, DriverError> {
        self.0.check(program, options)
    }
}

const STATIC_REJECT: &str =
    "kind = \"reject\"\nrules = [\"R-2.1-1\"]\n[expect]\nrejected_by = [\"R-2.1-1\"]\n";
const STATIC_ACCEPT: &str = "kind = \"accept\"\nrules = [\"R-2.1-2\"]\n";
const EXECUTING: &str = "kind = \"vectors\"\nrules = [\"R-26.4-T1-8\"]\n[[vector]]\nname = \"a\"\ncall = \"slug_of\"\ninput = { text = \"A b\" }\nreturns = { json = '\"a-b\"' }\n";

fn static_suite(with_executing: bool) -> (tempfile::TempDir, Suite) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    write_files(
        &dir.path().join("s/reject"),
        &[
            ("case.toml", STATIC_REJECT.as_bytes()),
            ("package/main.ryo", b"\xff\n"),
        ],
    );
    write_files(
        &dir.path().join("s/accept"),
        &[
            ("case.toml", STATIC_ACCEPT.as_bytes()),
            ("package/main.ryo", b"fn ok() -> int { 1 }\n"),
        ],
    );
    if with_executing {
        write_files(
            &dir.path().join("x/vectors"),
            &[("case.toml", EXECUTING.as_bytes())],
        );
    }
    let suite = Suite::load(dir.path(), &registry()).expect("readable");
    assert!(suite.errors.is_empty(), "{:#?}", suite.errors);
    (dir, suite)
}

/// An honest driver that can only check offers no mode. It passes the
/// cases that only check, which is how T-TL-01's "the runner executes
/// accept and reject cases through it" and the M1 static pass rate are read
/// from the report; it passes no case that executes.
#[test]
fn a_driver_that_can_only_check_passes_the_static_cases_and_nothing_else() {
    let driver = CheckOnly(FakeDriver::default());
    assert_eq!(driver.modes(), ModeSet::EMPTY);
    let (_dir, suite) = static_suite(false);
    let results = run_suite(&suite, &driver, &RunOptions::default());
    assert!(results.iter().all(CaseResult::passed), "{results:#?}");
    let report = Report::new(&registry(), &suite, ModeSet::ALL, Some(&results));
    assert!(report.passed(), "{}", report.to_text());
    assert!(Mode::ALL.iter().all(|&m| report.passed_in(m)));
    let s = &report.static_cases;
    assert_eq!((s.cases, s.passed, s.failed), (2, 2, 0));
    assert!(
        report
            .summary
            .iter()
            .all(|m| m.applicable == 2 && m.passed == 2)
    );
    let section = report
        .sections
        .iter()
        .find(|s| s.section == "2.1")
        .expect("listed");
    assert_eq!(
        (section.static_cases.passed, section.static_cases.of),
        (2, 2)
    );
    assert!(report.cases.iter().all(|c| !c.executes));
    assert!(
        report
            .to_text()
            .contains("static cases (decided by the check, in every mode): 2 passed of 2"),
        "{}",
        report.to_text()
    );

    // One executing case: unavailable in every mode, so neither the suite
    // nor any mode passes, while the static figures are unchanged.
    let (_dir, suite) = static_suite(true);
    let results = run_suite(&suite, &driver, &RunOptions::default());
    let report = Report::new(&registry(), &suite, ModeSet::ALL, Some(&results));
    assert!(!report.passed());
    assert!(Mode::ALL.iter().all(|&m| !report.passed_in(m)));
    assert!(
        report
            .summary
            .iter()
            .all(|m| (m.applicable, m.passed, m.mode_unavailable) == (3, 2, 1))
    );
    assert_eq!(
        (report.static_cases.cases, report.static_cases.passed),
        (2, 2)
    );

    // A static case whose check fails is counted as failed, in the static
    // figures and in every mode.
    let (_dir, suite) = suite_of(&[("s/reject", STATIC_REJECT)]);
    let results = run_suite(&suite, &driver, &RunOptions::default());
    let report = Report::new(&registry(), &suite, ModeSet::ALL, Some(&results));
    let s = &report.static_cases;
    assert_eq!((s.cases, s.passed, s.failed), (1, 0, 1));
    assert!(
        report
            .summary
            .iter()
            .all(|m| m.failed == 1 && m.passed == 0)
    );
    assert!(!report.passed());
}

/// A run of one mode: cases that name only other modes do not apply to it;
/// its verdict is [`Report::passed_in`], while [`Report::passed`] still
/// requires a result for every case.
#[test]
fn a_run_of_one_mode_has_its_own_verdict() {
    let built_only = EXECUTING.replace("rules =", "modes = [\"built\"]\nrules =");
    let (_dir, suite) = suite_of(&[("a/any", EXECUTING), ("a/built", &built_only)]);
    let vm = ModeSet::of(&[Mode::Vm]);
    let results = run_suite(
        &suite,
        &FakeDriver::default(),
        &RunOptions {
            modes: vm,
            threads: 1,
        },
    );
    let report = Report::new(&registry(), &suite, vm, Some(&results));
    assert!(report.passed_in(Mode::Vm), "{}", report.to_text());
    assert!(!report.passed(), "the built-only case has no result");
    assert!(!report.passed_in(Mode::Jit), "the run did not ask for jit");

    // A case that applies to vm and fails there fails the vm verdict.
    let failing = EXECUTING.replace("\\\"a-b\\\"", "\\\"nope\\\"");
    let failing = failing.replace("'\"a-b\"'", "'\"nope\"'");
    let (_dir, suite) = suite_of(&[("a/any", &failing)]);
    let results = run_suite(
        &suite,
        &FakeDriver::default(),
        &RunOptions {
            modes: vm,
            threads: 1,
        },
    );
    let report = Report::new(&registry(), &suite, vm, Some(&results));
    assert!(!report.passed_in(Mode::Vm), "{}", report.to_text());

    // A case that applies to vm when the driver does not offer vm.
    let (_dir, suite) = suite_of(&[("a/any", EXECUTING)]);
    let driver = FakeDriver {
        offered: ModeSet::of(&[Mode::Jit]),
        ..FakeDriver::default()
    };
    let results = run_suite(
        &suite,
        &driver,
        &RunOptions {
            modes: vm,
            threads: 1,
        },
    );
    let report = Report::new(&registry(), &suite, vm, Some(&results));
    assert!(
        !report.passed_in(Mode::Vm),
        "mode unavailable is not a pass"
    );
    // A report that was not executed has no verdict in any mode.
    let report = Report::new(&registry(), &suite, vm, None);
    assert!(!report.passed_in(Mode::Vm));
}

// ── Ids and seeds of a part of the suite ────────────────────────────────────

/// Records the seed of every start, then declines to run.
#[derive(Debug, Default)]
struct Seeds(Mutex<Vec<u64>>);

impl Driver for Seeds {
    fn modes(&self) -> ModeSet {
        ModeSet::ALL
    }

    fn check(&self, _: &Program, _: &CheckOptions) -> Result<CheckReport, DriverError> {
        Ok(CheckReport::default())
    }

    fn start<'d>(
        &'d self,
        _: &Program,
        _: Mode,
        setup: &Setup,
        _: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        self.0.lock().expect("not poisoned").push(setup.seed);
        Err(StartError::Driver(DriverError::unsupported("start")))
    }
}

/// A case's id is its path under the suite's root whether the whole suite
/// or a part of it is loaded, so its seed (derived from the id) is the same
/// in both runs.
#[test]
fn a_case_keeps_its_id_and_seed_in_a_run_of_part_of_the_suite() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    for id in ["24-codecs/json/a", "24-codecs/form/b", "25-config/c"] {
        write_files(&dir.path().join(id), &[("case.toml", RESPONSE.as_bytes())]);
    }
    let reg = registry();
    let whole = Suite::load(dir.path(), &reg).expect("readable");
    let part = Suite::load_part(dir.path(), "24-codecs/json", &reg).expect("readable");
    let ids = |s: &Suite| s.cases.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
    assert_eq!(
        ids(&whole),
        ["24-codecs/form/b", "24-codecs/json/a", "25-config/c"]
    );
    assert_eq!(ids(&part), ["24-codecs/json/a"]);
    let one_case = Suite::load_part(dir.path(), "24-codecs/json/a", &reg).expect("readable");
    assert_eq!(ids(&one_case), ["24-codecs/json/a"]);

    let seed_of = |suite: &Suite, id: &str| {
        let seeds = Seeds::default();
        let case = suite.cases.iter().find(|c| c.id == id).expect("loaded");
        let _ = run_case(case, &seeds, ModeSet::of(&[Mode::Vm]));
        let got = seeds.0.lock().expect("not poisoned").clone();
        assert_eq!(got.len(), 1);
        got[0]
    };
    let s = seed_of(&whole, "24-codecs/json/a");
    assert_eq!(s, seed_of(&part, "24-codecs/json/a"));
    assert_eq!(s, seed_of(&one_case, "24-codecs/json/a"));
    assert_ne!(s, seed_of(&whole, "25-config/c"), "seeds differ by id");

    // A missing part is an empty suite; a part that is not a plain relative
    // path is refused.
    let none = Suite::load_part(dir.path(), "99-none", &reg).expect("readable");
    assert!(none.cases.is_empty() && none.errors.is_empty());
    for bad in ["../x", "a/../b", "/abs", ".hidden", "a//b", "a\\b"] {
        let e = Suite::load_part(dir.path(), bad, &reg).expect_err(bad);
        assert_eq!(e.kind(), std::io::ErrorKind::InvalidInput, "{bad}");
    }
}

/// A symbolic link on the way to a part is refused, as it is anywhere in
/// the suite.
#[cfg(unix)]
#[test]
fn a_symbolic_link_on_the_way_to_a_part_is_a_case_error() {
    let dir = tempfile::tempdir().expect("a temporary directory");
    write_files(
        &dir.path().join("real/c"),
        &[("case.toml", RESPONSE.as_bytes())],
    );
    std::os::unix::fs::symlink(dir.path().join("real"), dir.path().join("link"))
        .expect("a symbolic link");
    let suite = Suite::load_part(dir.path(), "link/c", &registry()).expect("readable");
    assert!(suite.cases.is_empty());
    assert_eq!(suite.errors.len(), 1);
    assert_eq!(suite.errors[0].case, "link");
}

// ── Captures among header fields ────────────────────────────────────────────

/// Answers `/` with two `Set-Cookie` fields (in the reverse order in jit)
/// and an `Alt-Svc` field in jit only; answers `/echo` with the request's
/// `cookie` header as its body.
#[derive(Debug)]
struct Cookies;

impl Driver for Cookies {
    fn modes(&self) -> ModeSet {
        ModeSet::ALL
    }

    fn check(&self, _: &Program, _: &CheckOptions) -> Result<CheckReport, DriverError> {
        Ok(CheckReport::default())
    }

    fn start<'d>(
        &'d self,
        _: &Program,
        mode: Mode,
        _: &Setup,
        _: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        Ok(Box::new(CookieInstance { mode, seq: 0 }))
    }
}

struct CookieInstance {
    mode: Mode,
    seq: u64,
}

impl Instance for CookieInstance {
    fn request(&mut self, r: &HttpRequest) -> Result<HttpResponse, DriverError> {
        self.seq += 1;
        let (headers, body) = if r.target == "/echo" {
            let cookie = r
                .headers
                .iter()
                .find(|(n, _)| n == "cookie")
                .map(|(_, v)| v.clone())
                .unwrap_or_default();
            (Vec::new(), cookie.into_bytes())
        } else {
            let mut h = vec![
                ("Set-Cookie".to_owned(), "a=1".to_owned()),
                ("Set-Cookie".to_owned(), "b=2".to_owned()),
            ];
            if self.mode == Mode::Jit {
                h.reverse();
                h.push(("Alt-Svc".to_owned(), "h3=\":443\"".to_owned()));
            }
            (h, Vec::new())
        };
        Ok(HttpResponse {
            seq: self.seq,
            status: 200,
            headers,
            body,
        })
    }

    fn journal(&mut self) -> Result<Vec<JournalEntry>, DriverError> {
        Ok(Vec::new())
    }
}

fn cookie_case(expect: &str) -> String {
    format!(
        "kind = \"script\"\nrules = [\"R-1.3-2\"]\n[[step]]\nrequest = {{ target = \"/\" }}\nexpect = {expect}\n[[step]]\nrequest = {{ target = \"/echo\", headers = [[\"cookie\", \"{{{{c}}}}\"]] }}\nexpect = {{ body = {{ text = \"b=2\" }} }}\n"
    )
}

/// A capturing template no longer takes, greedily, the field another
/// expectation needs; and a capture that two fields fit equally is reported
/// as ambiguous instead of being decided by the order of the fields, which
/// no case asserts (SF-13).
#[test]
fn captures_among_header_fields_are_placed_by_search_and_must_be_determined() {
    // The capture fits both fields; only `b=2` leaves `a=1` for the other
    // expectation, in either order of the fields.
    let r = run_toml(
        &cookie_case(
            "{ status = 200, headers_include = [[\"set-cookie\", \"{{?c}}\"], [\"set-cookie\", \"a=1\"]] }",
        ),
        &Cookies,
    );
    assert!(r.passed(), "{r:#?}");
    let r = run_toml(
        &cookie_case(
            "{ status = 200, headers = [[\"set-cookie\", \"{{?c}}\"], [\"set-cookie\", \"a=1\"]] }",
        ),
        &Cookies,
    );
    assert!(r.passed(), "`Alt-Svc` is never compared: {r:#?}");

    // Alone, the capture fits both fields: ambiguous, in every mode.
    let r = run_toml(
        &cookie_case("{ status = 200, headers_include = [[\"set-cookie\", \"{{?c}}\"]] }"),
        &Cookies,
    );
    for m in &r.modes {
        let text = failure_text(&m.outcome);
        assert!(
            text.contains("the capture `{{?c}}` is ambiguous"),
            "{}: {text}",
            m.mode
        );
    }

    // A capture only one field fits is determined.
    let r = run_toml(
        &cookie_case(
            "{ status = 200, headers_include = [[\"set-cookie\", \"b={{?v}}\"], [\"set-cookie\", \"{{?c}}\"]] }",
        ),
        &Cookies,
    );
    let text = failure_text(r.outcome_in(Mode::Vm).expect("ran"));
    assert!(
        text.contains("step 2 (request): body: expected \"b=2\", got \"a=1\""),
        "`b={{?v}}` takes b=2, so `{{?c}}` is a=1: {text}"
    );
}

// ── What modes are compared on ──────────────────────────────────────────────

/// Fails startup, and fails a test, with words that differ by mode.
#[derive(Debug)]
struct Wording;

impl Driver for Wording {
    fn modes(&self) -> ModeSet {
        ModeSet::ALL
    }

    fn check(&self, _: &Program, _: &CheckOptions) -> Result<CheckReport, DriverError> {
        Ok(CheckReport::default())
    }

    fn run_tests(
        &self,
        _: &Program,
        mode: Mode,
        _: &Setup,
    ) -> Result<Vec<TestOutcome>, StartError> {
        Ok(vec![TestOutcome {
            name: "t".into(),
            result: TestResult::Failed(TestFailure::Other {
                reason: format!("{mode} says: an outbound call was not stubbed"),
            }),
        }])
    }

    fn start<'d>(
        &'d self,
        _: &Program,
        mode: Mode,
        _: &Setup,
        _: Arc<dyn OutboundService>,
    ) -> Result<Box<dyn Instance + 'd>, StartError> {
        Err(StartError::Startup {
            message: format!("{mode}: the variable APP_SECRET is not set"),
        })
    }
}

/// The wording of a startup failure or of a test failure the test machinery
/// describes is the implementation's (§1.3), not behaviour: modes that word
/// it differently do not diverge.
#[test]
fn modes_are_not_compared_on_the_implementations_wording() {
    let start = "kind = \"script\"\nrules = [\"R-1.3-2\"]\n[setup]\nstart_fails = true\n";
    let r = run_toml(start, &Wording);
    assert!(r.passed(), "{r:#?}");
    let tests = "kind = \"accept\"\nrules = [\"R-29.6-1\"]\n[expect.tests]\nt = \"fail\"\n";
    let r = run_toml(tests, &Wording);
    assert!(r.passed(), "{r:#?}");
}

/// The types the runner builds are non-exhaustive (so that fields can be
/// added), and still constructible outside the crate, as an adapter's own
/// tests need.
#[test]
fn the_runners_input_types_can_be_built_outside_the_crate() {
    let r = HttpRequest::new("POST", "/a?b=c");
    assert_eq!((r.method.as_str(), r.target.as_str()), ("POST", "/a?b=c"));
    assert!(r.headers.is_empty() && r.body.is_empty() && r.version.is_none());
    let c = Call::new("billing.total", Some(Input::Text("x".into())), false);
    assert_eq!(c.function, "billing.total");
    assert!(!c.commit);
    assert!(CheckOptions::new(true).database);
    let at = Instant::DEFAULT_CLOCK;
    let s = Setup::new(at, 7);
    assert_eq!((s.clock, s.seed, s.database), (at, 7, false));
    assert!(s.env.is_empty());
}
