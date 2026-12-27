//! The programs of the conformance suite that ask something of the two
//! passes, by hand: each is read from its package, its bodies are made here,
//! and it has to be accepted or refused by the rule that its case names.
//!
//! These are the cases that were there before the passes. Those that come later
//! may need more than the bodies that the tests can make, and the suite itself
//! runs them.

#![forbid(unsafe_code)]

#[path = "results_support.rs"]
mod support;

use std::path::{Path, PathBuf};
use support::world;

/// What a case expects: nothing, or a report by this rule at this place.
type Expected = Option<(&'static str, &'static str)>;

const LINKS: &str = "12-routes/matching/links";
const TEXT: &str = "24-codecs/text";
const JSON: &str = "24-codecs/json";

const CASES: [(&str, &str, Expected); 17] = [
    (LINKS, "any-verb", None),
    (LINKS, "capital", Some(("R-13.5-3", "\"/Kelp\""))),
    (
        LINKS,
        "hole-for-a-literal",
        Some(("R-13.5-3", "\"/{shore}/kelp\"")),
    ),
    (LINKS, "hole-for-a-parameter", None),
    (
        LINKS,
        "nothing-for-a-rest-parameter",
        Some(("R-13.5-3", "\"/reef\"")),
    ),
    (LINKS, "nowhere", Some(("R-13.5-3", "\"/dulse\""))),
    (LINKS, "query", None),
    (LINKS, "route-of-one-host", None),
    (LINKS, "slash-too-many", Some(("R-13.5-3", "\"/kelp/\""))),
    (LINKS, "socket", None),
    (LINKS, "text-for-a-parameter", None),
    (LINKS, "text-for-a-rest-parameter", None),
    (LINKS, "through-a-group", None),
    (TEXT, "secret-in-a-response", Some(("R-6.1-3", "pin"))),
    (TEXT, "secret-inside-a-response", Some(("R-6.1-3", "input"))),
    (
        JSON,
        "reject-bytes-as-an-answer",
        Some(("R-13.1-2", "from_hex(\"00ff\")")),
    ),
    (
        JSON,
        "reject-nullable-answer",
        Some(("R-13.1-1", "n.min()")),
    ),
];

fn suite() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../conformance")
}

#[test]
fn each_case_is_accepted_or_refused_as_it_says() {
    for (group, name, expected) in CASES {
        let case = suite().join(group).join(name);
        let source = std::fs::read_to_string(case.join("package/main.ryo"));
        let source = source.unwrap_or_else(|error| panic!("{group}/{name}: {error}"));
        let told = std::fs::read_to_string(case.join("case.toml"));
        let told = told.unwrap_or_else(|error| panic!("{group}/{name}: {error}"));
        // The body of a socket does nothing that is known here.
        let source = source.replace("conn.send(\"socket\")", "let sent = conn");
        let mut world = world(&source);
        let mut reports = world.convert();
        reports.extend(world.check(&[]));
        let found = world.reports(&reports);
        match expected {
            Some((rule, at)) => {
                assert_eq!(found, [(rule.to_owned(), at)], "{name}: {reports:#?}");
                assert!(told.contains(rule), "{name} asks for another rule: {told}");
            }
            None => assert_eq!(found, [], "{name}: {reports:#?}"),
        }
    }
}
