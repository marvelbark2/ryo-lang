//! The first warning code, `NAM0005`, in both renderers: it is counted and
//! named as a warning, and does not stand among the errors.

#![forbid(unsafe_code)]

use ryo_base::render::{TerminalOptions, json_string, render_terminal_all, terminal_string};
use ryo_base::{Diagnostic, Severity, SourceDb, Span, TextRange, codes, sort_diagnostics};

const TEXT: &str = "fn log(line: str) { }\nfn log(line: str) { }\n";

/// A warning at the first `log` and an error at the second.
fn fixture() -> (SourceDb, Vec<Diagnostic>) {
    let mut db = SourceDb::new();
    let file = db.add("main.ryo", TEXT).expect("one file");
    let at = |start| Span::new(file, TextRange::new(start, start + 3));
    let warning = Diagnostic::new(codes::NAM0005, at(3), "`log` hides `std.log`")
        .with_hint("write `std.log` for the module of the library");
    let error = Diagnostic::new(codes::NAM0010, at(25), "a second `log(str)`")
        .with_related(at(3), "the first one");
    let mut all = vec![error, warning];
    sort_diagnostics(&mut all, &db);
    (db, all)
}

#[test]
fn the_code_says_warning_and_its_rule() {
    assert_eq!(codes::NAM0005.severity(), Severity::Warning);
    assert_eq!(codes::NAM0005.rule(), "R-4.4-1");
    let (_, all) = fixture();
    assert_eq!(all[0].severity(), Severity::Warning);
    assert!(!all[0].is_error());
    assert!(all[1].is_error());
}

#[test]
fn the_terminal_shows_a_warning_in_its_own_colour() {
    let (db, all) = fixture();
    let expected = "\
warning[NAM0005]: `log` hides `std.log`
     --> main.ryo:1:4
     |
   1 | fn log(line: str) { }
     |    ^^^
     |
     = hint: write `std.log` for the module of the library

";
    assert_eq!(
        terminal_string(&db, &all[0], TerminalOptions::plain()),
        expected
    );
    let colored = terminal_string(&db, &all[0], TerminalOptions::colored());
    let yellow = "\x1b[1;33mwarning[NAM0005]\x1b[0m";
    assert!(colored.starts_with(yellow), "{colored:?}");
    assert!(!colored.contains("\x1b[1;31m"), "{colored:?}");
}

#[test]
fn a_warning_and_an_error_follow_each_other_in_the_terminal() {
    let (db, all) = fixture();
    let mut out = String::new();
    render_terminal_all(&mut out, &db, &all, TerminalOptions::plain()).expect("a string");
    let headers: Vec<&str> = out.lines().filter(|line| line.contains("[NAM")).collect();
    assert_eq!(
        headers,
        [
            "warning[NAM0005]: `log` hides `std.log`",
            "error[NAM0010]: a second `log(str)`",
        ]
    );
}

#[test]
fn json_counts_a_warning_apart_from_the_errors() {
    let (db, all) = fixture();
    let json: serde_json::Value = serde_json::from_str(&json_string(&db, &all)).expect("JSON");
    assert_eq!(json["summary"]["errors"], 1);
    assert_eq!(json["summary"]["warnings"], 1);
    let found: Vec<[&str; 3]> = json["diagnostics"]
        .as_array()
        .expect("a list")
        .iter()
        .map(|one| ["code", "rule", "severity"].map(|key| one[key].as_str().expect("a string")))
        .collect();
    assert_eq!(
        found,
        [
            ["NAM0005", "R-4.4-1", "warning"],
            ["NAM0010", "R-4.6-4", "error"],
        ]
    );
}
