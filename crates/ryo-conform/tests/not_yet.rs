//! Cases that wait for a task (`conformance/README.md`, "Cases that wait"):
//! what the file `not-yet.toml` may say, what becomes of the cases that it
//! names, and which runs hold.

mod support;

use ryo_base::codes;
use ryo_conform::case::{CaseResult, Driver, DriverError, Mode, ModeSet, NotYet};
use ryo_conform::case::{Outcome, RunOptions, run_suite};
use ryo_conform::report::{PartEntry, Report};
use support::{Cases, Stub, mini_registry};

const ACCEPT: &str = "kind = \"accept\"\nrules = [\"R-2.1-1\"]\n";
const SCRIPT: &str = "kind = \"script\"\nrules = [\"R-1.3-1\"]\n\n[[step]]\n\
    request = { target = \"/\" }\nexpect = { status = 200 }\n";

/// A reject case that the rule of `CFG0009` has to refuse.
fn reject() -> String {
    let rule = codes::CFG0009.rule();
    format!("kind = \"reject\"\nrules = [\"R-2.1-1\"]\n\n[expect]\nrejected_by = [\"{rule}\"]\n")
}

/// A suite of cases, each a path and its manifest, and its `not-yet.toml`.
fn suite(list: &str, cases: &[(&str, &str)]) -> Cases {
    let all = Cases::new();
    for (id, toml) in cases {
        all.case(id, toml);
        all.file(&format!("{id}/package/main.ryo"), b"fn a() {}\n");
    }
    all.file("not-yet.toml", list.as_bytes());
    all
}

/// Runs a suite in every mode, as the suite command does.
fn run(cases: &Cases, driver: &dyn Driver) -> (Vec<CaseResult>, Report) {
    let registry = support::registry();
    let suite = cases.load(&registry);
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
    let mut results = run_suite(&suite, driver, &RunOptions::default());
    let list = NotYet::load(cases.root()).expect("the list is right");
    list.settle(&mut results);
    let report = Report::new(&registry, &suite, ModeSet::ALL, Some(&results));
    (results, report)
}

fn part<'a>(report: &'a Report, name: &str) -> &'a PartEntry {
    let found = report.parts.iter().find(|one| one.part == name);
    found.unwrap_or_else(|| panic!("no part {name}: {:?}", report.parts))
}

fn load(list: &str) -> Result<NotYet, Vec<String>> {
    let cases = suite(list, &[("06-values/numbers/a", ACCEPT)]);
    cases.file("06-values/notes.txt", b"no directory");
    NotYet::load(cases.root()).map_err(|error| error.problems)
}

#[test]
fn a_key_is_a_directory_of_the_suite() {
    for part in [
        "06-values/numbrs",
        "06-values/notes.txt",
        "06-values/numbers/a/b",
        "../elsewhere",
        "06-values/../06-values",
        "06-values/",
        "/06-values",
        "",
    ] {
        let problems = load(&format!("\"{part}\" = \"T-SE-04\"\n")).unwrap_err();
        let expected = format!("`{part}` is not a directory of the suite");
        assert_eq!(problems, [expected]);
    }
}

#[cfg(unix)]
#[test]
fn a_link_is_no_directory_of_a_suite() {
    let cases = suite("\"07-link\" = \"T-SE-04\"\n", &[("06-values/a", ACCEPT)]);
    let root = cases.root();
    std::os::unix::fs::symlink(root.join("06-values"), root.join("07-link")).unwrap();
    NotYet::load(root).unwrap_err();
}

#[test]
fn a_value_is_a_task() {
    for task in [
        "\"\"",
        "\"later\"",
        "\"T-SE-4\"",
        "\"T-SE-041\"",
        "\"t-se-04\"",
        "4",
        "[]",
    ] {
        let problems = load(&format!("\"06-values\" = {task}\n")).unwrap_err();
        assert_eq!(problems.len(), 1, "{task}: {problems:?}");
        assert!(
            problems[0].contains("does not name the task"),
            "{problems:?}"
        );
    }
}

#[test]
fn every_mistake_is_reported_at_once() {
    let list = "\"06-values\" = \"\"\n\"07-gone\" = \"T-SE-04\"\n\"08-gone\" = 1\n";
    assert_eq!(load(list).unwrap_err().len(), 4);
    assert_eq!(load("not toml").unwrap_err().len(), 1);
    // The same part twice would have two tasks.
    let twice = "\"06-values\" = \"T-SE-04\"\n\"06-values\" = \"T-SE-05\"\n";
    assert_eq!(load(twice).unwrap_err().len(), 1);
}

#[test]
fn a_suite_without_the_file_has_no_part_that_waits() {
    let cases = Cases::new();
    cases.case("06-values/a", ACCEPT);
    let list = NotYet::load(cases.root()).unwrap();
    assert_eq!(list.parts().count(), 0);
    assert_eq!(list.task_of("06-values/a"), None);
}

#[test]
fn the_innermost_listed_directory_counts() {
    let list = "\"06-values\" = \"T-SE-04\"\n\"06-values/numbers/a\" = \"T-SE-08\"\n";
    let list = load(list).unwrap();
    assert_eq!(list.task_of("06-values/numbers/a"), Some("T-SE-08"));
    assert_eq!(list.task_of("06-values/numbers/b"), Some("T-SE-04"));
    assert_eq!(list.task_of("06-values"), Some("T-SE-04"));
    // A name that begins alike is another part.
    assert_eq!(list.task_of("06-values-too/a"), None);
    assert_eq!(list.task_of("07-other"), None);
}

#[test]
fn what_waits_is_no_success_and_no_failure() {
    let reject = reject();
    let all = [
        ("06-values/numbers/accept", ACCEPT),
        ("06-values/numbers/reject", reject.as_str()),
        ("25-config/toml/other", ACCEPT),
    ];
    let cases = suite("\"06-values/numbers\" = \"T-SE-04\"\n", &all);
    // This accepts everything: the reject case is not refused.
    let (results, report) = run(&cases, &Stub::default());
    for result in &results[..2] {
        let modes = result.modes.iter().map(|one| &one.outcome);
        for outcome in modes.chain([&result.check]) {
            let Outcome::NotYet { task, .. } = outcome else {
                panic!("{}: {outcome:?}", result.case);
            };
            assert_eq!(task, "T-SE-04");
            assert!(!outcome.is_pass() && !outcome.is_failure());
        }
    }
    let waiting = part(&report, "06-values/numbers");
    let counts = (
        waiting.passed,
        waiting.not_yet,
        waiting.already_refused,
        waiting.failed,
    );
    assert_eq!(counts, (0, 2, 0, 0));
    assert!(report.holds(), "the only case that has to pass does");
    assert!(!report.passed(), "not everything has passed");

    // This refuses everything, for the rule that the reject case names.
    let refuses = Stub::rejecting(&[(codes::CFG0009, "no")]);
    let (_, report) = run(&cases, &refuses);
    let waiting = part(&report, "06-values/numbers");
    let counts = (
        waiting.passed,
        waiting.not_yet,
        waiting.already_refused,
        waiting.failed,
    );
    assert_eq!(counts, (0, 2, 1, 0), "already refused, and counted apart");
    assert_eq!(report.static_cases.already_refused, 1);
    assert_eq!(part(&report, "25-config/toml").failed, 1);
    assert!(!report.holds());
}

#[test]
fn everything_else_is_held_to_what_it_says() {
    let reject = reject();
    let all = [
        ("06-values/numbers/good", ACCEPT),
        ("06-values/text/bad", reject.as_str()),
    ];
    let cases = suite("\"06-values/numbers\" = \"T-SE-04\"\n", &all);
    let (_, report) = run(&cases, &Stub::default());
    assert_eq!(part(&report, "06-values/text").failed, 1);
    for mode in Mode::ALL {
        assert!(!report.holds_in(mode), "{mode}");
    }
    assert!(!report.holds());
}

#[test]
fn a_driver_that_breaks_is_not_excused() {
    let cases = suite("\"06-values\" = \"T-SE-04\"\n", &[("06-values/a", ACCEPT)]);
    let broken = Stub {
        check_fails: Some(DriverError::failed("it broke")),
        ..Stub::default()
    };
    let (results, report) = run(&cases, &broken);
    assert!(results[0].check.is_failure(), "{:?}", results[0].check);
    assert!(!report.holds());
}

#[test]
fn what_a_driver_cannot_do_is_unsupported_everywhere() {
    let all = [
        ("06-values/a", SCRIPT),
        ("07-other/a", SCRIPT),
        ("07-other/b", ACCEPT),
    ];
    let cases = suite("\"06-values\" = \"T-SE-04\"\n", &all);
    let (results, report) = run(&cases, &Stub::default());
    for result in &results[..2] {
        let outcome = &result.modes[0].outcome;
        assert_eq!(outcome.name(), "unsupported", "{}", result.case);
    }
    assert_eq!(part(&report, "06-values").unsupported, 1);
    assert_eq!(part(&report, "07-other").unsupported, 1);
    assert!(report.holds(), "{}", report.to_text());
}

#[test]
fn a_mode_without_an_executed_case_does_not_hold() {
    let cases = suite("", &[("06-values/a", SCRIPT)]);
    let (_, report) = run(&cases, &Stub::default());
    assert_eq!(report.executed_in(Mode::Vm), 0);
    assert!(!report.holds_in(Mode::Vm) && !report.holds());

    // The answer of a check is one in every mode.
    let cases = suite("", &[("06-values/a", SCRIPT), ("06-values/b", ACCEPT)]);
    let (_, report) = run(&cases, &Stub::default());
    for mode in Mode::ALL {
        assert_eq!(report.executed_in(mode), 1, "{mode}");
    }
    assert!(report.holds());
}

#[test]
fn a_wrong_refusal_counts_in_every_mode() {
    // The first case is executed in one mode only, and the run asks for another.
    let (script, reject) = (format!("modes = [\"vm\"]\n{SCRIPT}"), reject());
    let cases = suite("", &[("06-values/a", &script), ("06-values/b", &reject)]);
    let registry = support::registry();
    let suite = cases.load(&registry);
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
    let modes = ModeSet::of(&[Mode::Jit]);
    let refuses = Stub::rejecting(&[(codes::CFG0009, "no")]);
    let options = RunOptions {
        modes,
        ..RunOptions::default()
    };
    let results = run_suite(&suite, &refuses, &options);
    let report = Report::new(&registry, &suite, modes, Some(&results));
    assert!(results[0].check.is_failure(), "{:?}", results[0].check);
    assert!(results[0].modes.is_empty(), "{:?}", results[0].modes);
    assert!(results[1].check.is_pass(), "{:?}", results[1].check);
    assert_eq!(report.executed_in(Mode::Jit), 1);
    assert!(!report.holds(), "a program was refused that is right");
}

#[test]
fn a_report_that_ran_nothing_does_not_hold() {
    let registry = mini_registry();
    let cases = suite("", &[("06-values/a", ACCEPT)]);
    let loaded = cases.load(&registry);
    let report = Report::new(&registry, &loaded, ModeSet::ALL, None);
    assert!(!report.holds());
    let results = run_suite(&loaded, &Stub::default(), &RunOptions::default());
    let report = Report::new(&registry, &loaded, ModeSet::EMPTY, Some(&results));
    assert!(!report.holds(), "nobody asked for a mode");
}
