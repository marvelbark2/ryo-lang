//! The four sample cases, one of each kind, against the test double: they
//! load, pass in every mode, and appear in the report by rule.

mod common;

use common::{FakeDriver, registry, samples};
use ryo_conform::case::{Kind, ModeSet, Outcome, RunOptions, Suite, run_suite};
use ryo_conform::report::Report;

fn load() -> Suite {
    let suite = Suite::load(&samples(), &registry()).expect("the samples are readable");
    assert!(suite.errors.is_empty(), "{:#?}", suite.errors);
    suite
}

#[test]
fn one_sample_of_each_kind_loads() {
    let suite = load();
    let kinds: Vec<(&str, Kind)> = suite
        .cases
        .iter()
        .map(|c| (c.id.as_str(), c.kind()))
        .collect();
    assert_eq!(
        kinds,
        [
            ("accept-tests", Kind::Accept),
            ("reject-invalid-utf8", Kind::Reject),
            ("script-notes", Kind::Script),
            ("vectors-slug", Kind::Vectors),
        ]
    );
}

#[test]
fn every_sample_passes_in_every_mode() {
    let suite = load();
    let results = run_suite(&suite, &FakeDriver::default(), &RunOptions::default());
    for r in &results {
        assert_eq!(r.check, Outcome::Passed, "{}: check {:?}", r.case, r.check);
        assert_eq!(r.modes.len(), 4, "{}: every mode applies", r.case);
        for m in &r.modes {
            assert_eq!(
                m.outcome,
                Outcome::Passed,
                "{} in {}: {}",
                r.case,
                m.mode,
                m.outcome.detail()
            );
        }
        assert_eq!(r.divergence, None, "{}", r.case);
        assert!(r.passed());
    }
    // Executing cases leave a transcript; static ones do not.
    let script = results
        .iter()
        .find(|r| r.case == "script-notes")
        .expect("present");
    assert!(
        script.executes
            && script
                .modes
                .iter()
                .all(|m| !m.transcript.lines().is_empty())
    );
    let reject = results
        .iter()
        .find(|r| r.case == "reject-invalid-utf8")
        .expect("present");
    assert!(!reject.executes && reject.modes.iter().all(|m| m.transcript.lines().is_empty()));
}

#[test]
fn the_report_lists_rules_with_and_without_cases() {
    let registry = registry();
    let suite = load();
    let results = run_suite(&suite, &FakeDriver::default(), &RunOptions::default());
    let report = Report::new(&registry, &suite, ModeSet::ALL, Some(&results));
    assert!(report.valid() && report.passed(), "{}", report.to_text());
    assert_eq!(
        report.rules.len(),
        registry.rules().len(),
        "every rule is listed"
    );

    let utf8 = report
        .rules
        .iter()
        .find(|r| r.id == "R-2.1-1")
        .expect("listed");
    assert_eq!(utf8.cases, ["reject-invalid-utf8"]);
    assert_eq!(utf8.section, "2.1");
    assert!(ryo_conform::Mode::ALL.iter().all(|&m| utf8.passed_in(m)));
    let order = report
        .rules
        .iter()
        .find(|r| r.id == "R-1.3-7")
        .expect("listed");
    assert_eq!(order.cases, ["script-notes"]);
    let without = report
        .rules
        .iter()
        .find(|r| r.id == "R-2.1-2")
        .expect("listed");
    assert!(without.cases.is_empty() && !without.passed_in(ryo_conform::Mode::Vm));

    let s21 = report
        .sections
        .iter()
        .find(|s| s.section == "2.1")
        .expect("listed");
    assert_eq!((s21.rules, s21.covered, s21.cases), (4, 1, 1));
    assert_eq!(s21.passed.get("vm"), Some(&1));
    assert_eq!(report.summary.len(), 4);
    assert!(
        report
            .summary
            .iter()
            .all(|s| s.applicable == 4 && s.passed == 4)
    );

    let text = report.to_text();
    assert!(text.contains("rules with cases:\n"), "{text}");
    assert!(text.contains("  R-2.1-1: reject-invalid-utf8\n"), "{text}");
    assert!(text.contains("rules without cases:\n"), "{text}");
    assert!(text.contains("  2.1: R-2.1-2 R-2.1-3 R-2.1-4\n"), "{text}");
}

#[test]
fn reports_are_deterministic() {
    let registry = registry();
    let suite = load();
    let driver = FakeDriver::default();
    let one = run_suite(&suite, &driver, &RunOptions::default());
    let four = run_suite(
        &suite,
        &driver,
        &RunOptions {
            modes: ModeSet::ALL,
            threads: 4,
        },
    );
    assert_eq!(one, four, "threads do not change results or their order");
    let a = Report::new(&registry, &suite, ModeSet::ALL, Some(&one)).to_json();
    let b = Report::new(&registry, &suite, ModeSet::ALL, Some(&four)).to_json();
    assert_eq!(a, b);
    let value: serde_json::Value = serde_json::from_str(&a).expect("valid JSON");
    assert_eq!(value["format"], 1);
    assert_eq!(value["spec_sha256"], registry.spec_sha256());
}

#[test]
fn a_report_that_was_not_executed_never_passes() {
    let registry = registry();
    let suite = load();
    let report = Report::new(&registry, &suite, ModeSet::ALL, None);
    assert!(report.valid());
    assert!(!report.passed());
    assert!(report.summary.is_empty() && report.cases.iter().all(|c| c.check.is_none()));
    assert!(report.to_text().contains("not executed"));
}

#[test]
fn a_case_naming_a_rule_the_report_registry_lacks_is_a_case_error() {
    // Loaded against the real registry, reported against a smaller one.
    let suite = load();
    let small = ryo_conform::report::RuleRegistry::from_json(
        r#"{"format":1,"spec_sha256":"abc","rules":[{"id":"R-2.1-1","section":"2.1","kind":"item"}]}"#,
    )
    .expect("a registry");
    let report = Report::new(&small, &suite, ModeSet::ALL, None);
    assert!(!report.valid());
    let ids: Vec<&str> = report.cases.iter().map(|c| c.id.as_str()).collect();
    assert_eq!(ids, ["reject-invalid-utf8"]);
    let errors: Vec<&str> = report.case_errors.iter().map(|e| e.case.as_str()).collect();
    assert_eq!(errors, ["accept-tests", "script-notes", "vectors-slug"]);
    assert!(
        report.case_errors[0]
            .message
            .contains("names rules that spec/rules.json (spec abc) does not hold: R-29.6-1, R-29.3-2, R-26.4-T1-8"),
        "{:?}",
        report.case_errors
    );
    assert_eq!(report.rules.len(), 1);
    assert_eq!(report.rules[0].cases, ["reject-invalid-utf8"]);
}
