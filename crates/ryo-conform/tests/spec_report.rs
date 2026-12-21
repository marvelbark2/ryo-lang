//! The report by rule and by section (plan ch. 6.1 and the T-CF-01 entry:
//! "writes a report by rule and by section"; "the report lists rules with
//! and without cases"; "an expectation that names a rule missing from the
//! registry is an error"), deterministic (common brief, rule 7).
//!
//! Coverage counts the rules a case lists under `rules` (README: "These are
//! the rules the report counts as covered by the case"); the pass rate is
//! the share of cases that pass in each mode (plan ch. 6.1).

mod support;

use ryo_conform::case::{Mode, ModeSet, RunOptions, Suite, run_suite};
use ryo_conform::report::{REPORT_FORMAT, Report, RuleRegistry};
use support::{Cases, Noop, mini_registry, registry};

/// Cases written against [`support::MINI_RULES`], in an order of creation
/// given by `order` (a permutation of 0..4). Every case passes against
/// [`Noop`] unless `break_alpha`.
fn mini_cases(order: [usize; 4], break_alpha: bool) -> Cases {
    let alpha = if break_alpha {
        "kind = \"accept\"\nrules = [\"R-2.10-1\"]\n\n[expect]\nwarnings = [\"R-1.3-1\"]\n"
    } else {
        "kind = \"accept\"\nrules = [\"R-2.10-1\"]\n"
    };
    let all: [(&str, &str, &[u8]); 4] = [
        ("b/alpha", alpha, b"fn a() {}"),
        (
            "a/beta",
            "kind = \"accept\"\ntitle = \"beta\"\nrules = [\"R-2.9-1\", \"R-2.10-1\"]\n",
            b"fn b() {}",
        ),
        (
            "c/reject",
            "kind = \"reject\"\nrules = [\"R-9.4-1\"]\nissues = [\"SF-13\"]\n\n[expect]\nrejected_by = [\"R-2.1-1\"]\n",
            b"reject \xff",
        ),
        (
            "d/script",
            "kind = \"script\"\nrules = [\"R-1.3-1\"]\n\n[[step]]\nrequest = { target = \"/\" }\nexpect = { status = 200, body = { text = \"ok\" } }\n",
            b"get \"/\" {}",
        ),
    ];
    let cases = Cases::new();
    for i in order {
        let (id, toml, main) = all[i];
        cases
            .case(id, toml)
            .file(&format!("{id}/package/main.ryo"), main);
    }
    cases
}

fn rule_cases(report: &Report) -> Vec<(&str, &str, Vec<&str>)> {
    report
        .rules
        .iter()
        .map(|r| {
            (
                r.id.as_str(),
                r.section.as_str(),
                r.cases.iter().map(String::as_str).collect(),
            )
        })
        .collect()
}

#[test]
fn the_report_lists_every_rule_with_its_cases_or_none_in_section_order() {
    let reg = mini_registry();
    let cases = mini_cases([0, 1, 2, 3], false);
    let suite = cases.load(&reg);
    assert!(suite.errors.is_empty(), "{:?}", suite.errors);
    let report = Report::new(&reg, &suite, ModeSet::ALL, None);
    assert_eq!(report.format, REPORT_FORMAT);
    assert_eq!(report.spec_sha256, reg.spec_sha256());
    assert!(!report.executed);
    assert_eq!(
        rule_cases(&report),
        [
            ("R-1.3-1", "1.3", vec!["d/script"]),
            ("R-1.4-P1", "1.4", vec![]),
            ("R-2.1-1", "2.1", vec![]),
            ("G-LOWER", "2.4", vec![]),
            ("R-2.9-P1", "2.9", vec![]),
            ("R-2.9-1", "2.9", vec!["a/beta"]),
            ("R-2.10-1", "2.10", vec!["a/beta", "b/alpha"]),
            ("R-2.10-T1-1", "2.10", vec![]),
            ("R-9.4-1", "9.4", vec!["c/reject"]),
            ("R-10.1-1", "10.1", vec![]),
        ],
        "every rule once, sections in numeric order, a rule named only by \
         rejected_by (R-2.1-1) not covered, cases sorted by id"
    );
    let kinds: Vec<(&str, &str)> = report
        .rules
        .iter()
        .map(|r| (r.id.as_str(), r.kind.as_str()))
        .filter(|(id, _)| ["R-2.9-P1", "R-2.10-T1-1", "G-LOWER", "R-9.4-1"].contains(id))
        .collect();
    assert_eq!(
        kinds,
        [
            ("G-LOWER", "production"),
            ("R-2.9-P1", "paragraph"),
            ("R-2.10-T1-1", "row"),
            ("R-9.4-1", "item")
        ]
    );

    let sections: Vec<(&str, usize, usize, usize)> = report
        .sections
        .iter()
        .map(|s| (s.section.as_str(), s.rules, s.covered, s.cases))
        .collect();
    assert_eq!(
        sections,
        [
            ("1.3", 1, 1, 1),
            ("1.4", 1, 0, 0),
            ("2.1", 1, 0, 0),
            ("2.4", 1, 0, 0),
            ("2.9", 2, 1, 1),
            ("2.10", 2, 1, 2),
            ("9.4", 1, 1, 1),
            ("10.1", 1, 0, 0),
        ],
        "(section, rules, covered, cases)"
    );

    type Listed<'a> = (
        &'a str,
        &'a str,
        Option<&'a str>,
        Vec<&'a str>,
        Vec<&'a str>,
    );
    let listed: Vec<Listed> = report
        .cases
        .iter()
        .map(|c| {
            (
                c.id.as_str(),
                c.kind.as_str(),
                c.title.as_deref(),
                c.rules.iter().map(String::as_str).collect(),
                c.issues.iter().map(String::as_str).collect(),
            )
        })
        .collect();
    assert_eq!(
        listed,
        [
            (
                "a/beta",
                "accept",
                Some("beta"),
                vec!["R-2.9-1", "R-2.10-1"],
                vec![]
            ),
            ("b/alpha", "accept", None, vec!["R-2.10-1"], vec![]),
            ("c/reject", "reject", None, vec!["R-9.4-1"], vec!["SF-13"]),
            ("d/script", "script", None, vec!["R-1.3-1"], vec![]),
        ]
    );
    assert!(
        report
            .cases
            .iter()
            .all(|c| c.check.is_none() && c.modes.is_empty())
    );
    assert!(report.valid());
    assert!(
        !report.passed(),
        "a report that was not executed never passes"
    );

    let text = report.to_text();
    for id in ["R-2.10-1", "R-10.1-1", "a/beta", "d/script"] {
        assert!(text.contains(id), "the text names {id}:\n{text}");
    }
    let json: serde_json::Value = serde_json::from_str(&report.to_json()).expect("JSON");
    let rules = json["rules"].as_array().expect("rules");
    assert_eq!(rules.len(), reg.rules().len());
    let without: Vec<&str> = rules
        .iter()
        .filter(|r| r["cases"].as_array().is_some_and(Vec::is_empty))
        .map(|r| r["id"].as_str().expect("id"))
        .collect();
    assert_eq!(
        without,
        [
            "R-1.4-P1",
            "R-2.1-1",
            "G-LOWER",
            "R-2.9-P1",
            "R-2.10-T1-1",
            "R-10.1-1"
        ],
        "the JSON lists the rules without cases"
    );
}

#[test]
fn an_executed_report_gives_the_pass_rate_by_mode_rule_and_section() {
    let reg = mini_registry();
    let cases = mini_cases([0, 1, 2, 3], false);
    let suite = cases.load(&reg);
    let results = run_suite(&suite, &Noop::new(), &RunOptions::default());
    assert!(results.iter().all(|r| r.passed()), "{results:#?}");
    let report = Report::new(&reg, &suite, ModeSet::ALL, Some(&results));
    assert!(
        report.executed && report.valid() && report.passed(),
        "{}",
        report.to_text()
    );
    assert_eq!(report.modes, ["vm", "vm-shadow", "jit", "built"]);
    let summary: Vec<(&str, usize, usize, usize)> = report
        .summary
        .iter()
        .map(|s| (s.mode.as_str(), s.applicable, s.passed, s.failed))
        .collect();
    assert_eq!(
        summary,
        [
            ("vm", 4, 4, 0),
            ("vm-shadow", 4, 4, 0),
            ("jit", 4, 4, 0),
            ("built", 4, 4, 0)
        ],
        "check-only cases count in every mode"
    );
    assert!(
        report
            .cases
            .iter()
            .all(|c| c.check.as_ref().is_some_and(|o| o.outcome == "passed"))
    );

    // One of the two cases of R-2.10-1 fails.
    let broken = mini_cases([0, 1, 2, 3], true);
    let suite = broken.load(&reg);
    let results = run_suite(&suite, &Noop::new(), &RunOptions::default());
    let report = Report::new(&reg, &suite, ModeSet::ALL, Some(&results));
    assert!(report.valid() && !report.passed());
    let rule = |id: &str| report.rules.iter().find(|r| r.id == id).expect("listed");
    for m in Mode::ALL {
        let count = &rule("R-2.10-1").modes[m.name()];
        assert_eq!((count.passed, count.of), (1, 2), "{m}");
        assert!(
            !rule("R-2.10-1").passed_in(m),
            "a rule passes only if every case of it passes"
        );
        assert!(rule("R-2.9-1").passed_in(m));
        assert!(
            !rule("R-10.1-1").passed_in(m),
            "a rule without cases has not passed"
        );
    }
    let section = |s: &str| {
        report
            .sections
            .iter()
            .find(|e| e.section == s)
            .expect("listed")
    };
    assert_eq!(section("2.10").passed["vm"], 0);
    assert_eq!(section("2.9").passed["jit"], 1);
    assert_eq!(section("1.3").passed["built"], 1);
    let alpha = report
        .cases
        .iter()
        .find(|c| c.id == "b/alpha")
        .expect("listed");
    assert!(
        alpha.modes.iter().all(|m| m.outcome.outcome == "failed"),
        "{alpha:?}"
    );
    let failed: Vec<usize> = report.summary.iter().map(|s| s.failed).collect();
    assert_eq!(failed, [1, 1, 1, 1]);
}

#[test]
fn reports_are_deterministic_whatever_the_creation_order_threads_and_root() {
    let reg = mini_registry();
    let a = mini_cases([0, 1, 2, 3], true);
    let b = mini_cases([3, 1, 0, 2], true);
    let render = |cases: &Cases, threads: usize| {
        let suite = cases.load(&reg);
        let results = run_suite(
            &suite,
            &Noop::new(),
            &RunOptions {
                modes: ModeSet::ALL,
                threads,
            },
        );
        let loaded = Report::new(&reg, &suite, ModeSet::ALL, None);
        let run = Report::new(&reg, &suite, ModeSet::ALL, Some(&results));
        (
            loaded.to_json(),
            loaded.to_text(),
            run.to_json(),
            run.to_text(),
        )
    };
    let first = render(&a, 1);
    for (cases, threads) in [(&a, 8), (&b, 1), (&b, 8), (&a, 1)] {
        assert_eq!(render(cases, threads), first, "threads {threads}");
    }
    for root in [a.root(), b.root()] {
        let root = root.to_string_lossy();
        for out in [&first.0, &first.1, &first.2, &first.3] {
            assert!(
                !out.contains(root.as_ref()),
                "no machine path in the report"
            );
        }
    }
    assert!(first.0.ends_with('\n'));
}

#[test]
fn every_rule_of_the_real_registry_is_listed_once_in_registry_order() {
    let reg = registry();
    let cases = Cases::new();
    cases.case(
        "02-lexical/source/invalid-utf8",
        "kind = \"reject\"\nrules = [\"R-2.1-1\"]\n\n[expect]\nrejected_by = [\"R-2.1-1\"]\n",
    );
    let suite = cases.load(&reg);
    assert!(suite.errors.is_empty());
    let report = Report::new(&reg, &suite, ModeSet::ALL, None);
    let ids: Vec<&str> = report.rules.iter().map(|r| r.id.as_str()).collect();
    let expected: Vec<&str> = reg.rules().iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, expected);
    let mut unique = ids.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(unique.len(), ids.len(), "each rule once");
    let sections: Vec<&str> = report.sections.iter().map(|s| s.section.as_str()).collect();
    assert_eq!(sections, reg.sections());
    let covered: Vec<&str> = report
        .rules
        .iter()
        .filter(|r| !r.cases.is_empty())
        .map(|r| r.id.as_str())
        .collect();
    assert_eq!(covered, ["R-2.1-1"]);
    let two_one = report
        .sections
        .iter()
        .find(|s| s.section == "2.1")
        .expect("2.1");
    assert_eq!((two_one.covered, two_one.cases), (1, 1));
    let total: usize = report.sections.iter().map(|s| s.rules).sum();
    assert_eq!(total, reg.rules().len());
}

#[test]
fn a_case_naming_an_unknown_rule_is_a_case_error_and_the_run_fails() {
    let reg = mini_registry();
    let cases = mini_cases([0, 1, 2, 3], false);
    cases.case(
        "e/unknown",
        "kind = \"accept\"\nrules = [\"R-2.9-1\"]\n\n[expect]\nwarnings = [\"R-2.9-2\"]\n",
    );
    cases.case(
        "f/unknown-tested",
        "kind = \"reject\"\nrules = [\"R-77.1-1\"]\n\n[expect]\nrejected_by = [\"R-2.1-1\"]\n",
    );
    let suite = cases.load(&reg);
    let errors: Vec<&str> = suite.errors.iter().map(|e| e.case.as_str()).collect();
    assert_eq!(errors, ["e/unknown", "f/unknown-tested"]);
    assert!(
        suite.errors[0].message.contains("R-2.9-2"),
        "{:?}",
        suite.errors[0]
    );
    assert!(
        suite.errors[1].message.contains("R-77.1-1"),
        "{:?}",
        suite.errors[1]
    );
    assert_eq!(suite.cases.len(), 4, "the other cases still load");

    let results = run_suite(&suite, &Noop::new(), &RunOptions::default());
    assert!(results.iter().all(|r| r.passed()));
    let report = Report::new(&reg, &suite, ModeSet::ALL, Some(&results));
    assert!(!report.valid(), "a case error makes the report invalid");
    assert!(
        !report.passed(),
        "and the run fails, though every loaded case passed"
    );
    let listed: Vec<&str> = report.case_errors.iter().map(|e| e.case.as_str()).collect();
    assert_eq!(listed, ["e/unknown", "f/unknown-tested"]);
    assert!(report.to_text().contains("e/unknown"));
    assert!(report.to_json().contains("R-77.1-1"));
    let r29 = report
        .rules
        .iter()
        .find(|r| r.id == "R-2.9-1")
        .expect("listed");
    assert_eq!(
        r29.cases,
        ["a/beta"],
        "a case that did not load covers nothing"
    );
}

#[test]
fn a_case_naming_a_rule_the_report_registry_lacks_is_a_case_error() {
    // Loaded against the real registry, reported against the small one.
    let cases = Cases::new();
    cases.case(
        "x",
        "kind = \"reject\"\nrules = [\"R-29.8-1\"]\n\n[expect]\nrejected_by = [\"R-2.1-1\"]\n",
    );
    let suite = cases.load(&registry());
    assert!(suite.errors.is_empty());
    let mini: RuleRegistry = mini_registry();
    let report = Report::new(&mini, &suite, ModeSet::ALL, None);
    assert!(!report.valid());
    assert_eq!(report.case_errors.len(), 1);
    assert_eq!(report.case_errors[0].case, "x");
    assert!(report.case_errors[0].message.contains("R-29.8-1"));
}

#[test]
fn a_suite_loaded_twice_gives_the_same_cases() {
    let reg = mini_registry();
    let cases = mini_cases([2, 0, 3, 1], false);
    let one = Suite::load(cases.root(), &reg).expect("walk");
    let two = Suite::load(cases.root(), &reg).expect("walk");
    let ids = |s: &Suite| s.cases.iter().map(|c| c.id.clone()).collect::<Vec<_>>();
    assert_eq!(ids(&one), ids(&two));
    assert_eq!(ids(&one), ["a/beta", "b/alpha", "c/reject", "d/script"]);
}
