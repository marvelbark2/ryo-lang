//! What the check of a case compares (§1.3(1)): for a program the check
//! refuses, which rules refuse it, each known by the rule its diagnostic's
//! code points to, while the wording of diagnostics is never compared. For
//! an accepted program, its warnings and `ryo.surface`, and its tests'
//! outcomes (§29.6).
//!
//! Written from §1.3(1), §29.8(2), the README ("reject", "accept") and the
//! level-4 brief ("reject cases assert rule ids, never message text").

mod support;

use ryo_base::codes;
use ryo_conform::case::{DriverError, Mode, StartError, TestFailure, TestResult};
use support::{Stub, all_modes, details, ended, outcomes, passed, run_toml};

/// SRC0001 stands for R-2.1-1 and SRC0002 for R-1.4-P1 (`codes/base.toml`).
const RULE_OF_SRC0001: &str = "R-2.1-1";
const RULE_OF_SRC0002: &str = "R-1.4-P1";
/// The kind of message SRC0001 carries.
const UTF8_MESSAGE: &str = "invalid UTF-8 in `main.ryo`: byte 0xff at offset 3";

fn reject_case(rejected_by: &[&str]) -> String {
    let list: Vec<String> = rejected_by.iter().map(|r| format!("\"{r}\"")).collect();
    format!(
        "kind = \"reject\"\nrules = [\"R-2.1-1\"]\n\n[expect]\nrejected_by = [{}]\n",
        list.join(", ")
    )
}

#[test]
fn the_codes_used_here_name_the_rules_assumed() {
    assert_eq!(codes::SRC0001.rule(), RULE_OF_SRC0001);
    assert_eq!(codes::SRC0002.rule(), RULE_OF_SRC0002);
}

#[test]
fn a_reject_case_passes_on_its_rules_whatever_the_message_says() {
    for message in [UTF8_MESSAGE, "", "this text is not compared", "R-1.4-P1"] {
        let stub = Stub::rejecting(&[(codes::SRC0001, message)]);
        let r = run_toml(&reject_case(&[RULE_OF_SRC0001]), &[], &stub);
        assert!(r.check.is_pass(), "message {message:?}: {}", details(&r));
        assert_eq!(
            outcomes(&r),
            all_modes("passed"),
            "a check-only case counts in every mode: {}",
            details(&r)
        );
        assert!(r.passed());
    }
}

#[test]
fn a_reject_case_fails_on_another_rule_even_when_the_message_matches() {
    // The same message, but the diagnostic's code names R-1.4-P1.
    let stub = Stub::rejecting(&[(codes::SRC0002, UTF8_MESSAGE)]);
    let r = run_toml(&reject_case(&[RULE_OF_SRC0001]), &[], &stub);
    assert_eq!(r.check.name(), "failed", "{}", details(&r));
    assert_eq!(outcomes(&r), all_modes("failed"), "{}", details(&r));
    assert!(!r.passed());
    let detail = r.check.detail();
    assert!(
        detail.contains(RULE_OF_SRC0002) || detail.contains(RULE_OF_SRC0001),
        "the failure names the rules that differ: {detail}"
    );
}

#[test]
fn the_set_of_rejecting_rules_must_be_exactly_the_expected_set() {
    type Row<'a> = (
        &'a str,
        &'a [(ryo_base::Code, &'a str)],
        &'a [&'a str],
        bool,
    );
    let cases: &[Row] = &[
        (
            "one more rule than expected",
            &[(codes::SRC0001, "a"), (codes::SRC0002, "b")],
            &[RULE_OF_SRC0001],
            false,
        ),
        (
            "one rule fewer than expected",
            &[(codes::SRC0001, "a")],
            &[RULE_OF_SRC0001, RULE_OF_SRC0002],
            false,
        ),
        ("the program is accepted", &[], &[RULE_OF_SRC0001], false),
        (
            "a rule reported twice is one rule",
            &[(codes::SRC0001, "first"), (codes::SRC0001, "second")],
            &[RULE_OF_SRC0001],
            true,
        ),
        (
            "the order of the list is not compared",
            &[(codes::SRC0001, "a"), (codes::SRC0002, "b")],
            &[RULE_OF_SRC0002, RULE_OF_SRC0001],
            true,
        ),
        (
            "both rules, as expected",
            &[(codes::SRC0002, "b"), (codes::SRC0001, "a")],
            &[RULE_OF_SRC0001, RULE_OF_SRC0002],
            true,
        ),
    ];
    let mut bad = Vec::new();
    for (name, diagnostics, expected, pass) in cases {
        let stub = Stub::rejecting(diagnostics);
        let r = run_toml(&reject_case(expected), &[], &stub);
        if r.passed() != *pass || r.check.is_pass() != *pass {
            bad.push(format!("{name}: expected pass={pass}: {}", details(&r)));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn warnings_listed_must_be_reported_and_errors_are_not_warnings() {
    // `warnings` is an inclusion: each listed rule must be named by a
    // warning, and other warnings may appear (see the crate documentation).
    // Here nothing is warned of: `warnings = []` holds, a named warning does
    // not, and an error is not counted as a warning. That other warnings are
    // allowed is tested by `warnings_are_compared_as_an_inclusion` in the
    // runner.
    let stub = Stub::rejecting(&[(codes::SRC0001, "e")]);
    let with = |w: &str| {
        format!(
            "kind = \"reject\"\nrules = [\"R-2.1-1\"]\n\n[expect]\nrejected_by = [\"R-2.1-1\"]\nwarnings = [{w}]\n"
        )
    };
    assert!(run_toml(&with(""), &[], &stub).passed());
    let r = run_toml(&with("\"R-2.1-1\""), &[], &stub);
    assert_eq!(r.check.name(), "failed", "{}", details(&r));

    let accept = |w: &str| {
        format!("kind = \"accept\"\nrules = [\"R-29.6-1\"]\n\n[expect]\nwarnings = [{w}]\n")
    };
    assert!(run_toml(&accept(""), &[], &Stub::default()).passed());
    let r = run_toml(&accept("\"R-1.4-P1\""), &[], &Stub::default());
    assert_eq!(r.check.name(), "failed", "{}", details(&r));
}

#[test]
fn the_check_asks_for_the_database_checks_only_when_the_case_needs_them() {
    let stub = Stub {
        provides: vec![ryo_conform::case::Need::Database],
        ..Stub::rejecting(&[(codes::SRC0001, "e")])
    };
    let plain = reject_case(&[RULE_OF_SRC0001]);
    run_toml(&plain, &[], &stub);
    let after_plain = stub.logged_with("check");
    assert!(
        !after_plain.is_empty() && after_plain.iter().all(|l| l.ends_with("database=false")),
        "a case without needs checks without the database: {after_plain:?}"
    );
    let needing = plain.replace("rules =", "needs = [\"database\"]\nrules =");
    let r = run_toml(&needing, &[], &stub);
    assert!(r.passed(), "{}", details(&r));
    let after_needing = stub.logged_with("check");
    let new: Vec<&String> = after_needing[after_plain.len()..].iter().collect();
    assert!(
        !new.is_empty() && new.iter().all(|l| l.ends_with("database=true")),
        "a case that needs the database checks with it: {new:?}"
    );
}

#[test]
fn a_missing_database_leaves_the_judgement_of_the_check() {
    // The diagnostics of the check, the rules that the case expects, and the
    // outcome in an environment without a database.
    type Row<'a> = (&'a [(ryo_base::Code, &'a str)], &'a [&'a str], &'a str);
    let rows: &[Row<'_>] = &[
        (&[(codes::SRC0001, "a")], &[RULE_OF_SRC0001], "passed"),
        (&[], &[RULE_OF_SRC0001], "failed"),
        (&[(codes::SRC0002, "b")], &[RULE_OF_SRC0001], "failed"),
        // Only a database can tell, and none was asked.
        (&[], &["R-20.4-1"], "need-unavailable"),
        (
            &[(codes::SRC0001, "a")],
            &[RULE_OF_SRC0001, "R-20.3-1"],
            "need-unavailable",
        ),
        // What the check has to know by itself still counts beside it.
        (&[], &[RULE_OF_SRC0001, "R-20.3-1"], "failed"),
        (&[(codes::SRC0001, "a")], &["R-20.3-1"], "failed"),
    ];
    for (diagnostics, expected, outcome) in rows {
        let stub = Stub::rejecting(diagnostics);
        let needing = reject_case(expected).replace("rules =", "needs = [\"database\"]\nrules =");
        let r = run_toml(&needing, &[], &stub);
        assert_eq!(r.check.name(), *outcome, "{expected:?}: {}", details(&r));
        assert!(r.modes.iter().all(|one| one.outcome == r.check));
        let asked = stub.logged_with("check");
        assert!(
            !asked.is_empty() && asked.iter().all(|l| l.ends_with("database=false")),
            "{asked:?}"
        );
        // With the need, a rule of the database is one like the others.
        let with = Stub {
            provides: vec![ryo_conform::case::Need::Database],
            ..Stub::rejecting(diagnostics)
        };
        let r = run_toml(&needing, &[], &with);
        let expected = if *outcome == "passed" {
            "passed"
        } else {
            "failed"
        };
        assert_eq!(r.check.name(), expected, "{}", details(&r));
    }
}

#[test]
fn an_accept_case_about_the_database_shows_nothing_without_one() {
    let accept =
        |rule: &str| format!("kind = \"accept\"\nneeds = [\"database\"]\nrules = [\"{rule}\"]\n");
    let check = |toml: &str, stub: &Stub| run_toml(toml, &[], stub).check.name();
    let good = Stub::default();
    assert_eq!(check(&accept("R-29.6-1"), &good), "passed");
    assert_eq!(check(&accept("R-20.4-2"), &good), "need-unavailable");
    let bad = Stub::rejecting(&[(codes::SRC0001, "e")]);
    assert_eq!(check(&accept("R-29.6-1"), &bad), "failed");
    assert_eq!(check(&accept("R-20.4-2"), &bad), "failed");
}

// ───────────────────────────── accept ─────────────────────────────

const ACCEPT: &str = "kind = \"accept\"\nrules = [\"R-29.6-1\"]\n";

#[test]
fn an_accept_case_fails_when_the_check_reports_an_error() {
    let r = run_toml(ACCEPT, &[], &Stub::default());
    assert_eq!(outcomes(&r), all_modes("passed"), "{}", details(&r));
    let r = run_toml(ACCEPT, &[], &Stub::rejecting(&[(codes::SRC0001, "e")]));
    assert_eq!(r.check.name(), "failed");
    assert_eq!(outcomes(&r), all_modes("failed"), "{}", details(&r));
}

#[test]
fn the_surface_is_compared_byte_for_byte() {
    let case = format!("{ACCEPT}\n[expect]\nsurface = \"expect/ryo.surface\"\n");
    let files: support::Files = &[("expect/ryo.surface", b"route GET /a\n")];
    let with = |s: Option<&[u8]>| Stub {
        surface: s.map(<[u8]>::to_vec),
        ..Stub::default()
    };
    assert!(run_toml(&case, files, &with(Some(b"route GET /a\n"))).passed());
    for (name, surface) in [
        ("one byte differs", Some(&b"route GET /b\n"[..])),
        ("a final newline missing", Some(&b"route GET /a"[..])),
        ("no surface", None),
    ] {
        let r = run_toml(&case, files, &with(surface));
        assert_eq!(r.check.name(), "failed", "{name}: {}", details(&r));
        assert!(!r.passed(), "{name}");
    }
}

fn tests_case(expect: &str) -> String {
    format!("{ACCEPT}\n{expect}\n")
}

#[test]
fn tests_pass_means_at_least_one_test_and_every_test_passing() {
    let case = tests_case("[expect]\ntests = \"pass\"");
    let ok = Stub::testing(vec![passed("a"), passed("b")]);
    let r = run_toml(&case, &[], &ok);
    assert_eq!(outcomes(&r), all_modes("passed"), "{}", details(&r));
    for m in Mode::ALL {
        assert!(
            ok.logged()
                .contains(&format!("run_tests {} db=false", m.name())),
            "the tests run once in each mode: {:?}",
            ok.logged()
        );
    }

    let none = Stub::testing(Vec::new());
    let r = run_toml(&case, &[], &none);
    assert_eq!(
        outcomes(&r),
        all_modes("failed"),
        "no test at all: {}",
        details(&r)
    );

    let one_fails = Stub::testing(vec![
        passed("a"),
        ended("b", TestResult::Failed(TestFailure::Expectation)),
    ]);
    let r = run_toml(&case, &[], &one_fails);
    assert_eq!(outcomes(&r), all_modes("failed"), "{}", details(&r));
    assert!(
        r.modes[0].outcome.detail().contains('b'),
        "the failure names the test: {}",
        details(&r)
    );
}

#[test]
fn a_table_of_tests_names_every_test_and_how_it_ends() {
    let case = tests_case(
        "[expect.tests]\n\"ok\" = \"pass\"\n\"any\" = \"fail\"\n\"exp\" = \"expectation\"\n\"nf\" = { throws = \"NotFound\" }\n\"ov\" = { fault = \"overflow\" }",
    );
    let good = || {
        vec![
            passed("ok"),
            ended(
                "any",
                TestResult::Failed(TestFailure::Other {
                    reason: "outbound call not stubbed".into(),
                }),
            ),
            ended("exp", TestResult::Failed(TestFailure::Expectation)),
            ended(
                "nf",
                TestResult::Failed(TestFailure::Threw {
                    name: "NotFound".into(),
                }),
            ),
            ended(
                "ov",
                TestResult::Failed(TestFailure::Faulted {
                    name: "overflow".into(),
                }),
            ),
        ]
    };
    let r = run_toml(&case, &[], &Stub::testing(good()));
    assert_eq!(outcomes(&r), all_modes("passed"), "{}", details(&r));

    // `fail` accepts every way of failing.
    for failure in [
        TestFailure::Expectation,
        TestFailure::Threw { name: "X".into() },
        TestFailure::Faulted { name: "y".into() },
    ] {
        let mut t = good();
        t[1].result = TestResult::Failed(failure.clone());
        let r = run_toml(&case, &[], &Stub::testing(t));
        assert!(r.passed(), "`fail` and {failure:?}: {}", details(&r));
    }

    type Change = Box<dyn Fn(&mut Vec<ryo_conform::case::TestOutcome>)>;
    let variants: Vec<(&str, Change)> = vec![
        (
            "`pass` but failed",
            Box::new(|t| t[0].result = TestResult::Failed(TestFailure::Expectation)),
        ),
        (
            "`fail` but passed",
            Box::new(|t| t[1].result = TestResult::Passed),
        ),
        (
            "`expectation` but threw",
            Box::new(|t| {
                t[2].result = TestResult::Failed(TestFailure::Threw {
                    name: "NotFound".into(),
                })
            }),
        ),
        (
            "`throws NotFound` but threw Forbidden",
            Box::new(|t| {
                t[3].result = TestResult::Failed(TestFailure::Threw {
                    name: "Forbidden".into(),
                })
            }),
        ),
        (
            "`throws NotFound` but faulted",
            Box::new(|t| {
                t[3].result = TestResult::Failed(TestFailure::Faulted {
                    name: "NotFound".into(),
                })
            }),
        ),
        (
            "`fault overflow` but division_by_zero",
            Box::new(|t| {
                t[4].result = TestResult::Failed(TestFailure::Faulted {
                    name: "division_by_zero".into(),
                })
            }),
        ),
        (
            "a test the table does not name",
            Box::new(|t| t.push(passed("extra"))),
        ),
        (
            "a named test missing",
            Box::new(|t| {
                t.remove(0);
            }),
        ),
    ];
    let mut bad = Vec::new();
    for (name, change) in variants {
        let mut t = good();
        change(&mut t);
        let r = run_toml(&case, &[], &Stub::testing(t));
        if outcomes(&r) != all_modes("failed") {
            bad.push(format!("{name}: {}", details(&r)));
        }
    }
    assert!(
        bad.is_empty(),
        "must fail in every mode:\n{}",
        bad.join("\n")
    );
}

#[test]
fn tests_are_judged_in_each_mode_separately() {
    let case = tests_case("[expect]\ntests = \"pass\"");
    let mut stub = Stub::testing(vec![passed("a")]);
    stub.tests_by_mode.insert(
        Mode::Jit,
        Ok(vec![ended(
            "a",
            TestResult::Failed(TestFailure::Faulted {
                name: "overflow".into(),
            }),
        )]),
    );
    let r = run_toml(&case, &[], &stub);
    assert_eq!(
        outcomes(&r),
        [
            ("vm", "passed"),
            ("vm-shadow", "passed"),
            ("jit", "failed"),
            ("built", "passed")
        ],
        "{}",
        details(&r)
    );
    assert!(!r.passed());
}

#[test]
fn a_startup_failure_while_testing_is_a_failure_not_a_pass() {
    let case = tests_case("[expect]\ntests = \"pass\"");
    let stub = Stub {
        tests: Some(Err(StartError::Startup {
            message: "migration failed".into(),
        })),
        ..Stub::default()
    };
    let r = run_toml(&case, &[], &stub);
    assert!(!r.passed(), "{}", details(&r));
    assert!(
        r.modes.iter().all(|m| m.outcome.name() == "failed"),
        "the program's startup failing is behaviour, and fails the case: {}",
        details(&r)
    );
    let stub = Stub {
        tests: Some(Err(StartError::Driver(DriverError::failed("crashed")))),
        ..Stub::default()
    };
    let r = run_toml(&case, &[], &stub);
    assert_eq!(outcomes(&r), all_modes("driver-failed"), "{}", details(&r));
}
