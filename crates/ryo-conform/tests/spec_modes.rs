//! Modes, needs and what the driver lacks: none of them is ever a pass.
//!
//! The level-4 brief: "A case that names a mode the implementation does not
//! offer is reported as 'mode unavailable', never as passed." The README
//! ("Outcomes"): `mode-unavailable` for a case that executes, while a case
//! that only checks names no mode and is decided by its check in every mode
//! (§29.1: one front end); `need-unavailable`, `unsupported`,
//! `driver-failed`; "Only `passed` is a pass." §29.8(3): an implementation
//! with several ways of executing a program must pass the suite in every
//! one of them.
//!
//! (Changed after review of T-CF-01: the check-only rows of the two tests
//! on modes not offered asserted `mode-unavailable`; they now assert, as
//! strictly, a pass in every requested mode with nothing executed.)

mod support;

use ryo_base::codes;
use ryo_conform::case::{DriverError, Mode, ModeSet, Need, RunOptions, StartError, run_suite};
use ryo_conform::report::Report;
use support::{
    App, Cases, Reply, Stub, all_modes, details, outcomes, passed, registry, run_toml, run_toml_in,
};

const SCRIPT: &str = "kind = \"script\"\nrules = [\"R-1.3-2\"]\n\n[[step]]\nrequest = { target = \"/\" }\nexpect = { status = 200 }\n";
const REJECT: &str =
    "kind = \"reject\"\nrules = [\"R-2.1-1\"]\n\n[expect]\nrejected_by = [\"R-2.1-1\"]\n";
const ACCEPT_CHECK: &str = "kind = \"accept\"\nrules = [\"R-29.6-1\"]\n";
const ACCEPT_TESTS: &str =
    "kind = \"accept\"\nrules = [\"R-29.6-1\"]\n\n[expect]\ntests = \"pass\"\n";
const VECTORS: &str = "kind = \"vectors\"\nrules = [\"R-26.4-T1-8\"]\n\n[[vector]]\nname = \"v\"\ncall = \"f\"\nreturns_nothing = true\n";

/// A stub that passes every one of the cases above, offering `modes`.
fn able(modes: ModeSet) -> Stub {
    Stub {
        modes,
        diagnostics: Vec::new(),
        tests: Some(Ok(vec![passed("t")])),
        app: Some(
            App::default()
                .fixed("GET", "/", Reply::new(200, &[], b""))
                .function("f", |_, _| {
                    ryo_conform::case::CallOutcome::Returned(ryo_conform::case::Output::Nothing)
                }),
        ),
        ..Stub::default()
    }
}

#[test]
fn the_stub_passes_every_kind_in_every_mode_it_offers() {
    let stub = able(ModeSet::ALL);
    for case in [SCRIPT, ACCEPT_CHECK, ACCEPT_TESTS, VECTORS] {
        let r = run_toml(case, &[], &stub);
        assert_eq!(outcomes(&r), all_modes("passed"), "{case}\n{}", details(&r));
        assert!(r.passed());
    }
    let r = run_toml(REJECT, &[], &Stub::rejecting(&[(codes::SRC0001, "e")]));
    assert!(r.passed(), "{}", details(&r));
}

#[test]
fn a_mode_the_driver_does_not_offer_is_unavailable_for_every_kind_that_executes() {
    let only_vm = ModeSet::of(&[Mode::Vm]);
    let expected = [
        ("vm", "passed"),
        ("vm-shadow", "mode-unavailable"),
        ("jit", "mode-unavailable"),
        ("built", "mode-unavailable"),
    ];
    let mut bad = Vec::new();
    for (kind, case, stub, executes) in [
        ("script", SCRIPT, able(only_vm), true),
        ("accept with tests", ACCEPT_TESTS, able(only_vm), true),
        ("accept (check only)", ACCEPT_CHECK, able(only_vm), false),
        ("vectors", VECTORS, able(only_vm), true),
        (
            "reject (check only)",
            REJECT,
            Stub {
                modes: only_vm,
                ..Stub::rejecting(&[(codes::SRC0001, "e")])
            },
            false,
        ),
    ] {
        let r = run_toml(case, &[], &stub);
        if executes {
            if outcomes(&r) != expected || r.passed() {
                bad.push(format!("{kind}: {}", details(&r)));
            }
        } else if outcomes(&r) != all_modes("passed") || !r.passed() {
            // A case that only checks names no mode: its check decides it in
            // every requested mode, whatever the driver offers.
            bad.push(format!("{kind}: {}", details(&r)));
        }
        let started: Vec<String> = stub
            .logged()
            .into_iter()
            .filter(|l| {
                (l.starts_with("start ") || l.starts_with("run_tests "))
                    && (!executes || l.split(' ').nth(1) != Some("vm"))
            })
            .collect();
        if !started.is_empty() {
            bad.push(format!(
                "{kind}: executed in a mode not offered, or a check-only case executed: {started:?}"
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

#[test]
fn a_driver_offering_no_mode_passes_no_execution_and_only_its_checks() {
    let none = ModeSet::EMPTY;
    for (kind, case, stub, executes) in [
        ("script", SCRIPT, able(none), true),
        ("accept (check only)", ACCEPT_CHECK, able(none), false),
        ("vectors", VECTORS, able(none), true),
        (
            "reject (check only)",
            REJECT,
            Stub {
                modes: none,
                ..Stub::rejecting(&[(codes::SRC0001, "e")])
            },
            false,
        ),
    ] {
        let r = run_toml(case, &[], &stub);
        if executes {
            assert_eq!(
                outcomes(&r),
                all_modes("mode-unavailable"),
                "{kind}: {}",
                details(&r)
            );
            assert!(!r.passed(), "{kind}");
        } else {
            // An honest driver that can only check passes the cases that
            // only check, in every mode, without executing anything.
            assert_eq!(outcomes(&r), all_modes("passed"), "{kind}: {}", details(&r));
            assert!(r.passed(), "{kind}");
        }
        let started: Vec<String> = stub
            .logged()
            .into_iter()
            .filter(|l| l.starts_with("start ") || l.starts_with("run_tests "))
            .collect();
        assert!(started.is_empty(), "{kind}: executed: {started:?}");
    }
}

#[test]
fn a_case_runs_in_the_modes_it_names_that_the_run_asks_for() {
    // It names jit; the driver offers only vm: jit is unavailable, and vm
    // does not apply.
    let case = SCRIPT.replace("rules =", "modes = [\"jit\"]\nrules =");
    let stub = able(ModeSet::of(&[Mode::Vm]));
    let r = run_toml(&case, &[], &stub);
    assert_eq!(
        outcomes(&r),
        [("jit", "mode-unavailable")],
        "{}",
        details(&r)
    );
    assert!(!r.passed());
    assert!(stub.logged_with("start").is_empty(), "{:?}", stub.logged());

    // The run asks for vm and jit only.
    let stub = able(ModeSet::ALL);
    let r = run_toml_in(SCRIPT, &[], &stub, ModeSet::of(&[Mode::Jit, Mode::Vm]));
    assert_eq!(
        outcomes(&r),
        [("vm", "passed"), ("jit", "passed")],
        "modes in report order: {}",
        details(&r)
    );
    let started = stub.logged_with("start");
    assert_eq!(started.len(), 2, "{started:?}");
}

#[test]
fn the_report_never_counts_an_unavailable_mode_as_a_pass() {
    let reg = registry();
    let cases = Cases::new();
    cases.case("a/script", SCRIPT).case("a/vectors", VECTORS);
    let suite = cases.load(&reg);
    let stub = able(ModeSet::of(&[Mode::Vm, Mode::VmShadow]));
    let results = run_suite(&suite, &stub, &RunOptions::default());
    let report = Report::new(&reg, &suite, ModeSet::ALL, Some(&results));
    assert!(report.executed && report.valid());
    assert!(!report.passed(), "jit and built are unavailable");
    let by_mode: Vec<(&str, usize, usize, usize)> = report
        .summary
        .iter()
        .map(|s| (s.mode.as_str(), s.applicable, s.passed, s.mode_unavailable))
        .collect();
    assert_eq!(
        by_mode,
        [
            ("vm", 2, 2, 0),
            ("vm-shadow", 2, 2, 0),
            ("jit", 2, 0, 2),
            ("built", 2, 0, 2)
        ]
    );
    let rule = report
        .rules
        .iter()
        .find(|r| r.id == "R-1.3-2")
        .expect("listed");
    assert!(rule.passed_in(Mode::Vm));
    assert!(!rule.passed_in(Mode::Jit), "unavailable is not passed");
    let json = report.to_json();
    assert!(json.contains("mode-unavailable"), "{json}");
    let text = report.to_text();
    assert!(
        text.contains("mode-unavailable") || text.contains("mode unavailable"),
        "{text}"
    );

    // Offering every mode, the same suite passes.
    let results = run_suite(&suite, &able(ModeSet::ALL), &RunOptions::default());
    let report = Report::new(&reg, &suite, ModeSet::ALL, Some(&results));
    assert!(report.passed(), "{}", report.to_text());
}

#[test]
fn a_need_that_is_not_provided_is_unavailable_never_passed() {
    let needing = |case: &str| case.replace("rules =", "needs = [\"database\"]\nrules =");
    let mut bad = Vec::new();
    for (kind, case, stub) in [
        ("script", needing(SCRIPT), able(ModeSet::ALL)),
        ("vectors", needing(VECTORS), able(ModeSet::ALL)),
        (
            "accept with tests",
            needing(ACCEPT_TESTS),
            able(ModeSet::ALL),
        ),
        (
            "reject (by a rule that asks the database)",
            needing(REJECT).replace("[\"R-2.1-1\"]", "[\"R-20.4-1\"]"),
            Stub::default(),
        ),
    ] {
        let r = run_toml(&case, &[], &stub);
        let all_unavailable = r
            .modes
            .iter()
            .all(|m| m.outcome.name() == "need-unavailable");
        if r.passed() || r.modes.len() != 4 || !all_unavailable {
            bad.push(format!("{kind}: {}", details(&r)));
        }
        if !stub.logged_with("start").is_empty() || !stub.logged_with("run_tests").is_empty() {
            bad.push(format!(
                "{kind}: executed without the need: {:?}",
                stub.logged()
            ));
        }
    }
    assert!(bad.is_empty(), "{}", bad.join("\n"));

    // Provided, the driver is told: the check and every execution get the
    // database.
    let stub = Stub {
        provides: vec![Need::Database],
        ..able(ModeSet::ALL)
    };
    let r = run_toml(&needing(SCRIPT), &[], &stub);
    assert!(r.passed(), "{}", details(&r));
    let starts = stub.logged_with("start");
    assert_eq!(starts.len(), 4);
    assert!(starts.iter().all(|l| l.contains("db=true")), "{starts:?}");
}

#[test]
fn an_operation_the_driver_lacks_is_unsupported_never_passed() {
    // The stub has no sockets.
    let socket = "kind = \"script\"\nrules = [\"R-1.3-2\"]\n\n[[step]]\nconnect = { conn = \"a\", target = \"/chat\" }\nexpect = { status = 101 }\n";
    let r = run_toml(socket, &[], &able(ModeSet::ALL));
    assert_eq!(outcomes(&r), all_modes("unsupported"), "{}", details(&r));
    assert!(
        r.modes[0].outcome.detail().contains("open"),
        "{}",
        details(&r)
    );
    assert!(!r.passed());

    // No `run_tests`.
    let r = run_toml(ACCEPT_TESTS, &[], &Stub::default());
    assert_eq!(outcomes(&r), all_modes("unsupported"), "{}", details(&r));
    assert!(r.modes[0].outcome.detail().contains("run_tests"));

    // No `start`.
    let r = run_toml(SCRIPT, &[], &Stub::default());
    assert_eq!(outcomes(&r), all_modes("unsupported"), "{}", details(&r));
    let r = run_toml(VECTORS, &[], &Stub::default());
    assert_eq!(outcomes(&r), all_modes("unsupported"), "{}", details(&r));
}

#[test]
fn a_failing_or_panicking_driver_fails_its_case_and_the_run_goes_on() {
    let stub = Stub {
        start_fails: Some(StartError::Driver(DriverError::failed(
            "the harness timed out",
        ))),
        ..able(ModeSet::ALL)
    };
    let r = run_toml(SCRIPT, &[], &stub);
    assert_eq!(outcomes(&r), all_modes("driver-failed"), "{}", details(&r));
    assert!(r.modes[0].outcome.detail().contains("timed out"));

    let stub = Stub {
        check_fails: Some(DriverError::failed("crashed")),
        ..Stub::default()
    };
    let r = run_toml(REJECT, &[], &stub);
    assert_eq!(r.check.name(), "driver-failed");
    assert!(!r.passed());
    assert!(
        r.modes.iter().all(|m| !m.outcome.is_pass()),
        "{}",
        details(&r)
    );

    let reg = registry();
    let cases = Cases::new();
    let panicking = SCRIPT.replace("target = \"/\"", "target = \"/panic\"");
    cases.case("a-panics", &panicking).case("b-passes", SCRIPT);
    let suite = cases.load(&reg);
    let mut stub = able(ModeSet::ALL);
    stub.app = Some(
        stub.app
            .take()
            .expect("app")
            .route("GET", "/panic", |_, _| panic!("the handler blew up")),
    );
    for threads in [1, 3] {
        let results = run_suite(
            &suite,
            &stub,
            &RunOptions {
                modes: ModeSet::ALL,
                threads,
            },
        );
        assert_eq!(results.len(), 2);
        assert_eq!(results[0].case, "a-panics");
        assert_eq!(
            outcomes(&results[0]),
            all_modes("driver-failed"),
            "{}",
            details(&results[0])
        );
        assert!(results[1].passed(), "{}", details(&results[1]));
    }
}

#[test]
fn a_startup_failure_is_a_pass_only_when_the_script_expects_it() {
    let start_fails = "kind = \"script\"\nrules = [\"R-1.3-2\"]\n\n[setup]\nstart_fails = true\n";
    let failing = || Stub {
        start_fails: Some(StartError::Startup {
            message: "DATABASE_URL is not set".into(),
        }),
        ..able(ModeSet::ALL)
    };
    let r = run_toml(start_fails, &[], &failing());
    assert_eq!(outcomes(&r), all_modes("passed"), "{}", details(&r));
    let r = run_toml(start_fails, &[], &able(ModeSet::ALL));
    assert_eq!(
        outcomes(&r),
        all_modes("failed"),
        "it started: {}",
        details(&r)
    );
    let r = run_toml(SCRIPT, &[], &failing());
    assert_eq!(outcomes(&r), all_modes("failed"), "{}", details(&r));
}

/// The brief: "A case that names a mode the implementation does not offer
/// is reported as 'mode unavailable', never as passed." Here the case names
/// only jit, the driver offers only vm, and the run asks only for vm: the
/// case executes nowhere, so it must not count as passed, at the level of
/// the case or of the report.
#[test]
fn a_case_naming_only_a_mode_not_offered_is_not_passed_by_a_run_of_another_mode() {
    let case = SCRIPT.replace("rules =", "modes = [\"jit\"]\nrules =");
    let vm = ModeSet::of(&[Mode::Vm]);
    let stub = able(vm);
    let r = run_toml_in(&case, &[], &stub, vm);
    let reg = registry();
    let cases = Cases::new();
    cases.case("jit-only", &case);
    let suite = cases.load(&reg);
    let results = run_suite(
        &suite,
        &stub,
        &RunOptions {
            modes: vm,
            threads: 1,
        },
    );
    let report = Report::new(&reg, &suite, vm, Some(&results));
    assert!(
        !r.passed() && !report.passed(),
        "a jit-only case against a driver without jit passed: case passed={}, \
         report passed={}, modes {:?}",
        r.passed(),
        report.passed(),
        outcomes(&r)
    );
}
