//! The runner's verdicts: what fails, what is unavailable, what is ignored.

mod common;

use common::{FakeDriver, registry, samples, write_files};
use ryo_conform::case::{
    CaseResult, CheckOptions, CheckReport, Driver, DriverError, Mode, ModeSet, Need, Outcome,
    Program, RunOptions, Suite, TestFailure, TestResult, run_case, run_suite,
};
use ryo_conform::report::Report;

fn samples_suite() -> Suite {
    Suite::load(&samples(), &registry()).expect("the samples load")
}

fn result_of<'r>(results: &'r [CaseResult], id: &str) -> &'r CaseResult {
    results.iter().find(|r| r.case == id).expect("the case ran")
}

/// Loads one case written from `files` into a fresh directory.
fn one_case(files: &[(&str, &[u8])]) -> (tempfile::TempDir, Suite) {
    let dir = tempfile::tempdir().expect("a temporary directory");
    write_files(&dir.path().join("c"), files);
    let suite = Suite::load(dir.path(), &registry()).expect("readable");
    assert!(suite.errors.is_empty(), "{:#?}", suite.errors);
    assert_eq!(suite.cases.len(), 1);
    (dir, suite)
}

fn run_one(files: &[(&str, &[u8])], driver: &FakeDriver) -> CaseResult {
    let (_dir, suite) = one_case(files);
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

#[test]
fn a_wrong_set_of_rejecting_rules_fails() {
    let r = run_one(
        &[
            ("case.toml", b"kind = \"reject\"\nrules = [\"R-2.1-1\"]\n[expect]\nrejected_by = [\"R-2.1-1\", \"R-2.1-2\"]\n"),
            ("package/main.ryo", b"\xff\n"),
        ],
        &FakeDriver::default(),
    );
    let text = failure_text(&r.check);
    assert!(
        text.contains("missing [R-2.1-2]") && text.contains("unexpected []"),
        "{text}"
    );
    // A static case fails in every mode with its check.
    assert!(r.modes.iter().all(|m| m.outcome == r.check));

    let accepted = run_one(
        &[
            ("case.toml", b"kind = \"reject\"\nrules = [\"R-2.1-1\"]\n[expect]\nrejected_by = [\"R-2.1-1\"]\n"),
            ("package/main.ryo", b"fn ok() -> int { 1 }\n"),
        ],
        &FakeDriver::default(),
    );
    assert!(failure_text(&accepted.check).contains("missing [R-2.1-1]"));
}

#[test]
fn an_accept_case_fails_on_an_error_or_a_different_surface() {
    let rejected = run_one(
        &[
            ("case.toml", b"kind = \"accept\"\nrules = [\"R-2.1-1\"]\n"),
            ("package/a.ryo", b"\xc3\n"),
        ],
        &FakeDriver::default(),
    );
    assert!(failure_text(&rejected.check).contains("unexpected [R-2.1-1]"));

    let surface = run_one(
        &[
            (
                "case.toml",
                b"kind = \"accept\"\nrules = [\"R-29.3-2\"]\n[expect]\nsurface = \"expect/s\"\n",
            ),
            ("package/a.ryo", b"pub fn b() -> int { 1 }\n"),
            ("expect/s", b"a\n"),
        ],
        &FakeDriver::default(),
    );
    assert!(failure_text(&surface.check).contains("ryo.surface: expected \"a\\n\", got \"b\\n\""));
}

#[test]
fn a_mode_the_driver_does_not_offer_is_unavailable_not_passed() {
    let suite = samples_suite();
    let driver = FakeDriver {
        offered: ModeSet::of(&[Mode::Vm]),
        ..FakeDriver::default()
    };
    let results = run_suite(&suite, &driver, &RunOptions::default());
    let script = result_of(&results, "script-notes");
    assert_eq!(script.outcome_in(Mode::Vm), Some(&Outcome::Passed));
    assert_eq!(
        script.outcome_in(Mode::Jit),
        Some(&Outcome::ModeUnavailable)
    );
    assert!(!script.passed());
    // A case that only checks names no mode and is decided by its check,
    // which no mode changes (§29.1): it passes in every requested mode,
    // offered or not.
    let reject = result_of(&results, "reject-invalid-utf8");
    assert_eq!(reject.check, Outcome::Passed);
    for mode in Mode::ALL {
        assert_eq!(reject.outcome_in(mode), Some(&Outcome::Passed), "{mode}");
    }
    assert!(reject.passed());

    let report = Report::new(&registry(), &suite, ModeSet::ALL, Some(&results));
    assert!(!report.passed());
    let jit = report
        .summary
        .iter()
        .find(|s| s.mode == "jit")
        .expect("listed");
    assert_eq!(
        (jit.applicable, jit.passed, jit.mode_unavailable),
        (4, 1, 3)
    );
    assert!(report.passed_in(Mode::Vm), "{}", report.to_text());
    assert!(!report.passed_in(Mode::Jit));
}

#[test]
fn a_case_runs_only_in_the_modes_it_names_and_the_run_asks_for() {
    let (_dir, suite) = one_case(&[(
        "case.toml",
        b"kind = \"vectors\"\nrules = [\"R-26.4-T1-8\"]\nmodes = [\"vm\", \"jit\"]\n[[vector]]\nname = \"a\"\ncall = \"slug_of\"\ninput = { text = \"A b\" }\nreturns = { json = '\"a-b\"' }\n",
    )]);
    let r = run_case(
        &suite.cases[0],
        &FakeDriver::default(),
        ModeSet::of(&[Mode::Jit, Mode::Built]),
    );
    let modes: Vec<Mode> = r.modes.iter().map(|m| m.mode).collect();
    assert_eq!(modes, [Mode::Jit]);
    assert!(r.passed());
}

/// A case that no requested mode applies to has shown nothing, whether or
/// not the driver offers its modes; so has a run of no case. Neither passes,
/// and the report says why.
#[test]
fn a_case_no_requested_mode_applies_to_is_not_passed_and_the_report_says_so() {
    let (_dir, suite) = one_case(&[(
        "case.toml",
        b"kind = \"vectors\"\nrules = [\"R-26.4-T1-8\"]\nmodes = [\"jit\"]\n[[vector]]\nname = \"a\"\ncall = \"slug_of\"\ninput = { text = \"A b\" }\nreturns = { json = '\"a-b\"' }\n",
    )]);
    let vm = ModeSet::of(&[Mode::Vm]);
    for offered in [ModeSet::ALL, vm] {
        let driver = FakeDriver {
            offered,
            ..FakeDriver::default()
        };
        let options = RunOptions {
            modes: vm,
            threads: 1,
        };
        let results = run_suite(&suite, &driver, &options);
        assert!(results[0].modes.is_empty(), "{:#?}", results[0]);
        assert_eq!(results[0].check, Outcome::Passed);
        assert!(!results[0].passed());
        let report = Report::new(&registry(), &suite, vm, Some(&results));
        assert!(report.valid() && !report.passed());
        let text = report.to_text();
        assert!(
            text.contains("c: not run: it names none of the modes the run asked for (vm)"),
            "{text}"
        );
        assert_eq!(report.summary[0].applicable, 0);
    }
    // The same case run in jit passes.
    let results = run_suite(&suite, &FakeDriver::default(), &RunOptions::default());
    assert!(results[0].passed(), "{:#?}", results[0]);
    assert!(Report::new(&registry(), &suite, ModeSet::ALL, Some(&results)).passed());
    // A run that asks for no mode passes nothing, even a check-only case.
    let reject = samples_suite();
    let results = run_suite(
        &reject,
        &FakeDriver::default(),
        &RunOptions {
            modes: ModeSet::EMPTY,
            threads: 1,
        },
    );
    assert!(results.iter().all(|r| r.modes.is_empty() && !r.passed()));
    let text = Report::new(&registry(), &reject, ModeSet::EMPTY, Some(&results)).to_text();
    assert!(
        text.contains("reject-invalid-utf8: not run: the run asked for no mode"),
        "{text}"
    );
    // A run of no case passes nothing.
    let empty = Suite::default();
    let report = Report::new(&registry(), &empty, ModeSet::ALL, Some(&[]));
    assert!(report.executed && report.valid() && !report.passed());
    assert!(
        report
            .to_text()
            .contains("no case ran: a run of no case passes nothing")
    );
}

/// "A field left out is not compared" (README, "The journal"): entries that
/// leave out the identifying field still count and match, and can be
/// labelled.
#[test]
fn journal_entries_that_leave_out_fields_match_any_entry_of_their_kind() {
    const CASE: &str = r#"kind = "script"
rules = ["R-1.3-5", "R-1.3-7"]

[[step]]
stub = { method = "POST", url = "https://pay.test/charges", status = 200 }

[[step]]
request = { method = "POST", target = "/pay", body = { json = '{"amount":1}' }, label = "paid" }
expect = { status = 200 }

[[step]]
expect_outbound = [{ url = "https://pay.test/{{*}}", label = "charge" }]

[[step]]
expect_order = ["charge", "paid"]

[[step]]
request = { method = "POST", target = "/notes", body = { json = '{"title":"x"}' } }
expect = { status = 201 }

[[step]]
expect_commits = [{ label = "commit" }]

[[step]]
request = { method = "POST", target = "/digest" }

[[step]]
expect_jobs = [{}]

[[step]]
advance_ms = 3600000

[[step]]
run_jobs = true

[[step]]
expect_mail = [{ subject = "Digest" }]
"#;
    let r = run_one(&[("case.toml", CASE.as_bytes())], &FakeDriver::default());
    assert!(r.passed(), "{r:#?}");
    // Counting still holds: `[{}]` is exactly one entry.
    let two = CASE.replace("expect_jobs = [{}]", "expect_jobs = [{}, {}]");
    let r = run_one(&[("case.toml", two.as_bytes())], &FakeDriver::default());
    let text = failure_text(r.outcome_in(Mode::Vm).expect("ran"));
    assert!(
        text.contains("jobs: expected [job * * | job * *]"),
        "{text}"
    );
}

#[test]
fn a_need_that_is_not_provided_is_unavailable_not_passed() {
    let suite = samples_suite();
    let driver = FakeDriver {
        database: false,
        ..FakeDriver::default()
    };
    let results = run_suite(&suite, &driver, &RunOptions::default());
    let script = result_of(&results, "script-notes");
    // The check needs none, and shows that the program is accepted.
    assert_eq!(script.check, Outcome::Passed);
    assert!(!script.passed());
    assert!(
        script
            .modes
            .iter()
            .all(|m| m.outcome == Outcome::NeedUnavailable(Need::Database))
    );
    assert!(result_of(&results, "vectors-slug").passed());
}

#[test]
fn implementation_defined_headers_are_ignored_but_one_body_byte_is_not() {
    let suite = samples_suite();
    // The double's noise headers (Server, Date, x-ryo-*, Content-Length,
    // Vary: Accept-Encoding) differ in every mode; the sample asserts the
    // exact header set and still passes, and the modes do not diverge.
    let results = run_suite(&suite, &FakeDriver::default(), &RunOptions::default());
    assert!(result_of(&results, "script-notes").passed());

    let driver = FakeDriver {
        tamper: Some(Mode::Built),
        ..FakeDriver::default()
    };
    let results = run_suite(&suite, &driver, &RunOptions::default());
    let script = result_of(&results, "script-notes");
    assert_eq!(script.outcome_in(Mode::Vm), Some(&Outcome::Passed));
    let text = failure_text(script.outcome_in(Mode::Built).expect("ran"));
    assert!(
        text.starts_with("step 1 (request): body: expected"),
        "{text}"
    );
}

#[test]
fn an_observable_header_is_compared() {
    let driver = FakeDriver {
        quirk: Some(Mode::Jit),
        ..FakeDriver::default()
    };
    let results = run_suite(&samples_suite(), &driver, &RunOptions::default());
    let text = failure_text(
        result_of(&results, "script-notes")
            .outcome_in(Mode::Jit)
            .expect("ran"),
    );
    assert!(
        text.contains("headers: expected exactly [content-type: application/json]"),
        "{text}"
    );
    assert!(text.contains("x-quirk: 1"), "{text}");
}

#[test]
fn modes_that_pass_but_observe_differently_diverge() {
    let files: &[(&str, &[u8])] = &[(
        "case.toml",
        br#"kind = "script"
rules = ["R-1.3-2"]
[[step]]
request = { method = "POST", target = "/notes", body = { json = '{"title":"x"}' } }
expect = { status = 201, headers_include = [["content-type", "application/json"]] }
"#,
    )];
    let driver = FakeDriver {
        quirk: Some(Mode::Jit),
        ..FakeDriver::default()
    };
    let r = run_one(files, &driver);
    assert!(r.modes.iter().all(|m| m.outcome.is_pass()), "{r:#?}");
    let d = r.divergence.as_ref().expect("the transcripts differ");
    assert_eq!((d.first, d.second), (Mode::Vm, Mode::Jit));
    assert!(
        d.right.contains("x-quirk: 1") && !d.left.contains("x-quirk"),
        "{d:?}"
    );
    assert!(!r.passed());

    let same = run_one(files, &FakeDriver::default());
    assert_eq!(same.divergence, None);
    assert!(same.passed());
}

#[test]
fn a_test_that_does_not_end_as_expected_fails() {
    let program: (&str, &[u8]) = ("package/a.ryo", b"test \"one\" {\n}\ntest \"two\" {\n}\n");
    let mut driver = FakeDriver::default();
    driver.test_results.insert(
        "two".to_owned(),
        TestResult::Failed(TestFailure::Threw {
            name: "NotFound".to_owned(),
        }),
    );
    let all = run_one(
        &[
            (
                "case.toml",
                b"kind = \"accept\"\nrules = [\"R-29.6-1\"]\n[expect]\ntests = \"pass\"\n",
            ),
            program,
        ],
        &driver,
    );
    let text = failure_text(all.outcome_in(Mode::Vm).expect("ran"));
    assert!(
        text.contains("test \"two\": expected to pass, failed: threw NotFound"),
        "{text}"
    );

    let each = run_one(
        &[
            (
                "case.toml",
                b"kind = \"accept\"\nrules = [\"R-29.6-1\"]\n[expect.tests]\none = \"pass\"\ntwo = { throws = \"NotFound\" }\n",
            ),
            program,
        ],
        &driver,
    );
    assert!(each.passed(), "{each:#?}");

    let missing = run_one(
        &[
            (
                "case.toml",
                b"kind = \"accept\"\nrules = [\"R-29.6-1\"]\n[expect.tests]\none = \"pass\"\n",
            ),
            program,
        ],
        &driver,
    );
    let text = failure_text(missing.outcome_in(Mode::Vm).expect("ran"));
    assert!(
        text.contains("test \"two\": the case does not list this test"),
        "{text}"
    );

    let none = run_one(
        &[
            (
                "case.toml",
                b"kind = \"accept\"\nrules = [\"R-29.6-1\"]\n[expect]\ntests = \"pass\"\n",
            ),
            ("package/a.ryo", b""),
        ],
        &driver,
    );
    assert!(
        failure_text(none.outcome_in(Mode::Vm).expect("ran"))
            .contains("expected at least one test")
    );
}

#[test]
fn a_vector_with_a_different_outcome_fails_and_the_others_still_run() {
    let r = run_one(
        &[(
            "case.toml",
            br#"kind = "vectors"
rules = ["R-26.4-T1-8"]
[vectors]
subject = "slug_of"
[[vector]]
name = "wrong"
input = { text = "A B" }
returns = { json = '"a_b"' }
[[vector]]
name = "thrown, not returned"
call = "required_slug"
input = { text = "!" }
returns = { json = '""' }
[[vector]]
name = "right"
input = { text = "A B" }
returns = { json = '"a-b"' }
"#,
        )],
        &FakeDriver::default(),
    );
    let text = failure_text(r.outcome_in(Mode::Vm).expect("ran"));
    assert!(
        text.contains(
            "vector \"wrong\": expected json \"\\\"a_b\\\"\", got returned json \"\\\"a-b\\\"\""
        ),
        "{text}"
    );
    assert!(
        text.contains("vector \"thrown, not returned\": expected json"),
        "{text}"
    );
    assert!(!text.contains("\"right\""), "{text}");
}

#[test]
fn script_steps_cover_sockets_streams_stubs_jobs_and_mail() {
    const CASE: &str = r#"kind = "script"
rules = ["R-1.3-5", "R-1.3-6", "R-16.4-1", "R-22.3-7"]

[setup]
clock = 2026-01-01T10:00:00+01:00

[[step]]
connect = { conn = "a", target = "/chat" }
expect = { status = 101 }

[[step]]
connect = { conn = "b", target = "/chat" }

[[step]]
send = { conn = "a", text = "hello" }

[[step]]
expect_messages = { conn = "a", messages = [{ text = "{{?greeting}}" }] }

[[step]]
expect_messages = { conn = "b", messages = [{ text = "{{greeting}}" }] }

[[step]]
send = { conn = "b", text = "again" }

[[step]]
expect_same_messages = ["a", "b"]

[[step]]
send = { conn = "a", text = "bye" }

[[step]]
expect_messages = { conn = "a", messages = [], closed = 1000 }

[[step]]
open = { conn = "t", target = "/ticks" }
expect = { status = 200, headers_include = [["content-type", "text/event-stream"]] }

[[step]]
expect_body = { conn = "t", body = { text = "data: 1\n\ndata: {{*}}\n\n" }, ended = true }

[[step]]
stub = { method = "POST", url = "https://pay.test/{{*}}", times = 1, status = 503 }

[[step]]
stub = { method = "POST", url = "https://pay.test/charges", status = 200, body = { json = '{"ok":true}' } }

[[step]]
request = { method = "POST", target = "/pay", body = { json = '{"amount":100}' } }
expect = { status = 502, body = { json = '{{*}}"upstream_status":503}' } }

[[step]]
request = { method = "POST", target = "/pay", body = { json = '{"amount":100}' } }
expect = { status = 200, body = { json = '{"paid":true}' } }

[[step]]
expect_outbound = [
  { method = "POST", url = "https://pay.test/charges", body = { json = '{"amount":100}' } },
  { method = "POST", url = "https://pay.test/charges", headers_include = [["content-type", "application/json"]] },
]

[[step]]
request = { method = "POST", target = "/digest" }
expect = { status = 202 }

[[step]]
expect_jobs = [{ job = "send_digest", args = '{"notes":0}', at = 2026-01-01T10:00:00Z }]

[[step]]
run_jobs = true

[[step]]
expect_mail = []

[[step]]
advance_ms = 3600000

[[step]]
run_jobs = true

[[step]]
expect_mail = [{ to = "team@case.test", subject = "Digest", body = "0 notes" }]
"#;
    let r = run_one(&[("case.toml", CASE.as_bytes())], &FakeDriver::default());
    assert!(r.passed(), "{r:#?}");

    // Each expectation is live: changing it makes the case fail at its step.
    let mutations = [
        (
            "expect = { status = 101 }",
            "expect = { status = 200 }",
            "step 1 (connect)",
        ),
        (
            "text = \"{{greeting}}\"",
            "text = \"{{greeting}}!\"",
            "step 5 (expect_messages)",
        ),
        ("closed = 1000", "closed = 1001", "step 9 (expect_messages)"),
        (
            "data: {{*}}\\n\\n",
            "data: 3\\n\\n",
            "step 11 (expect_body)",
        ),
        (
            "\"upstream_status\":503",
            "\"upstream_status\":504",
            "step 14 (request)",
        ),
        (
            "{ method = \"POST\", url = \"https://pay.test/charges\", body",
            "{ method = \"POST\", url = \"https://pay.test/refunds\", body",
            "step 16 (expect_outbound)",
        ),
        (
            "args = '{\"notes\":0}'",
            "args = '{\"notes\":1}'",
            "step 18 (expect_jobs)",
        ),
        (
            "at = 2026-01-01T10:00:00Z",
            "at = 2026-01-01T09:00:00Z",
            "step 18 (expect_jobs)",
        ),
        (
            "expect_mail = []",
            "expect_mail = [{ to = \"team@case.test\" }]",
            "step 20 (expect_mail)",
        ),
        (
            "body = \"0 notes\"",
            "body = \"1 notes\"",
            "step 23 (expect_mail)",
        ),
    ];
    for (from, to, step) in mutations {
        assert!(CASE.contains(from), "{from}");
        let changed = CASE.replacen(from, to, 1);
        let r = run_one(&[("case.toml", changed.as_bytes())], &FakeDriver::default());
        let text = failure_text(r.outcome_in(Mode::Vm).expect("ran"));
        assert!(text.starts_with(step), "changing {from} to {to}: {text}");
    }
}

#[test]
fn expectations_on_order_and_on_counts_are_enforced() {
    let base = br#"kind = "script"
rules = ["R-1.3-7"]
needs = ["database"]
[[step]]
request = { method = "POST", target = "/notes", body = { json = '{"title":"x"}' }, label = "response" }
[[step]]
expect_commits = [{ tables = ["note"], label = "commit" }]
"#;
    let with = |tail: &str| -> Vec<u8> { [base.as_slice(), tail.as_bytes()].concat() };

    let reversed = with("[[step]]\nexpect_order = [\"response\", \"commit\"]\n");
    let r = run_one(&[("case.toml", &reversed)], &FakeDriver::default());
    let text = failure_text(r.outcome_in(Mode::Vm).expect("ran"));
    assert!(
        text.contains("step 3 (expect_order): expected the order response < commit"),
        "{text}"
    );

    let two = with(
        "[[step]]\nrequest = { method = \"POST\", target = \"/notes\", body = { json = '{\"title\":\"y\"}' } }\n[[step]]\nexpect_commits = [{ tables = [\"note\"] }, { tables = [\"note\"] }, { tables = [\"note\"] }]\n",
    );
    let r = run_one(&[("case.toml", &two)], &FakeDriver::default());
    let text = failure_text(r.outcome_in(Mode::Vm).expect("ran"));
    assert!(text.contains("step 4 (expect_commits): commits: expected [commit [note] | commit [note] | commit [note]], got [commit [note]]"), "{text}");

    let rows = with(
        "[[step]]\nexpect_table = { table = \"note\", rows = [{ title = \"x\" }, { title = \"x\" }] }\n",
    );
    let r = run_one(&[("case.toml", &rows)], &FakeDriver::default());
    assert!(
        failure_text(r.outcome_in(Mode::Vm).expect("ran")).contains("table `note`: expected rows")
    );
}

#[test]
fn a_startup_failure_is_behaviour_a_script_can_expect() {
    let program: (&str, &[u8]) = ("package/a.ryo", b"let key = env(\"PAYMENT_KEY\")\n");
    let fails = run_one(
        &[
            (
                "case.toml",
                b"kind = \"script\"\nrules = [\"R-25.3-1\"]\n[setup]\nstart_fails = true\n",
            ),
            program,
        ],
        &FakeDriver::default(),
    );
    assert!(fails.passed(), "{fails:#?}");

    let starts = run_one(
        &[
            (
                "case.toml",
                b"kind = \"script\"\nrules = [\"R-25.3-1\"]\n[setup]\nstart_fails = true\nenv = { PAYMENT_KEY = \"k\" }\n",
            ),
            program,
        ],
        &FakeDriver::default(),
    );
    assert!(
        failure_text(starts.outcome_in(Mode::Vm).expect("ran"))
            .contains("expected the program's startup to fail")
    );

    let unexpected = run_one(
        &[
            (
                "case.toml",
                b"kind = \"script\"\nrules = [\"R-25.3-1\"]\n[[step]]\nrun_jobs = true\n",
            ),
            program,
        ],
        &FakeDriver::default(),
    );
    assert!(
        failure_text(unexpected.outcome_in(Mode::Vm).expect("ran"))
            .contains("PAYMENT_KEY is not set")
    );
}

/// A driver that can only check: every execution is unsupported.
#[derive(Debug)]
struct CheckOnly;

impl Driver for CheckOnly {
    fn modes(&self) -> ModeSet {
        ModeSet::ALL
    }

    fn check(
        &self,
        _program: &Program,
        _options: &CheckOptions,
    ) -> Result<CheckReport, DriverError> {
        Ok(CheckReport::default())
    }
}

#[test]
fn an_operation_the_driver_lacks_is_unsupported_not_passed() {
    let results = run_suite(&samples_suite(), &CheckOnly, &RunOptions::default());
    let vectors = result_of(&results, "vectors-slug");
    assert_eq!(
        vectors.outcome_in(Mode::Vm),
        Some(&Outcome::Unsupported {
            operation: "start".to_owned()
        })
    );
    // The check-only driver writes no surface, which the accept sample
    // expects: its check fails, and so does every mode.
    let accept = result_of(&results, "accept-tests");
    assert!(failure_text(&accept.check).contains("ryo.surface: the check wrote none"));
    assert_eq!(accept.outcome_in(Mode::Vm), Some(&accept.check));

    let (_dir, suite) = one_case(&[
        (
            "case.toml",
            b"kind = \"accept\"\nrules = [\"R-29.6-1\"]\n[expect]\ntests = \"pass\"\n",
        ),
        ("package/a.ryo", b"test \"t\" {\n}\n"),
    ]);
    let tests = run_case(&suite.cases[0], &CheckOnly, ModeSet::ALL);
    assert_eq!(
        tests.outcome_in(Mode::Jit),
        Some(&Outcome::Unsupported {
            operation: "run_tests".to_owned()
        })
    );
    // The default modes() of a driver is empty.
    #[derive(Debug)]
    struct Bare;
    impl Driver for Bare {
        fn check(&self, _p: &Program, _o: &CheckOptions) -> Result<CheckReport, DriverError> {
            Ok(CheckReport::default())
        }
    }
    assert_eq!(Bare.modes(), ModeSet::EMPTY);
    assert!(!Bare.provides(Need::Database));
}

#[test]
fn a_panicking_driver_fails_its_case_and_the_run_goes_on() {
    let driver = FakeDriver {
        panic_in_check: true,
        ..FakeDriver::default()
    };
    let results = run_suite(
        &samples_suite(),
        &driver,
        &RunOptions {
            modes: ModeSet::ALL,
            threads: 2,
        },
    );
    assert_eq!(results.len(), 4);
    for r in &results {
        assert!(
            matches!(&r.check, Outcome::DriverFailed { message } if message.contains("told to panic")),
            "{r:#?}"
        );
        assert!(!r.passed());
    }
}

#[test]
fn the_messages_of_a_socket_are_compared_in_order_unless_told_otherwise() {
    let case = |messages: &str, ordered: &str| -> Vec<u8> {
        format!(
            "kind = \"script\"\nrules = [\"R-16.4-1\"]\n\
             [[step]]\nconnect = {{ conn = \"a\", target = \"/chat\" }}\n\
             [[step]]\nsend = {{ conn = \"a\", text = \"one\" }}\n\
             [[step]]\nsend = {{ conn = \"a\", text = \"two\" }}\n\
             [[step]]\nexpect_messages = {{ conn = \"a\", messages = [{messages}] }}\n{ordered}"
        )
        .into_bytes()
    };
    let swapped = r#"{ text = "two" }, { text = "one" }"#;
    let r = run_one(&[("case.toml", &case(swapped, ""))], &FakeDriver::default());
    let text = failure_text(r.outcome_in(Mode::Vm).expect("ran"));
    assert!(
        text.contains("messages on `a`: expected in order"),
        "{text}"
    );
    let r = run_one(
        &[("case.toml", &case(swapped, "ordered = false\n"))],
        &FakeDriver::default(),
    );
    assert!(r.passed(), "{r:#?}");
    let r = run_one(
        &[(
            "case.toml",
            &case(r#"{ text = "one" }, { text = "two" }"#, ""),
        )],
        &FakeDriver::default(),
    );
    assert!(r.passed(), "{r:#?}");
}
