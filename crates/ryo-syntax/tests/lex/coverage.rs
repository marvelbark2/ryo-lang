//! Every rule of §2.1 to §2.8 and §2.10 is named by a test of this crate,
//! every rule a test names exists (`spec/rules.json`), and every code of the
//! LEX area is tied to its rule by a text that gives it.

use std::collections::BTreeSet;

use ryo_base::Code;

use crate::support::tokens;

const SOURCES: [&str; 6] = [
    include_str!("source.rs"),
    include_str!("names.rs"),
    include_str!("numbers.rs"),
    include_str!("strings.rs"),
    include_str!("markup.rs"),
    include_str!("values.rs"),
];

/// The rule identifiers written in the calls of `rules(&[…])`.
fn named() -> BTreeSet<String> {
    let mut ids = BTreeSet::new();
    for source in SOURCES {
        for call in source.split("rules(&[").skip(1) {
            let list = call.split(']').next().unwrap_or("");
            ids.extend(list.split('"').skip(1).step_by(2).map(str::to_owned));
        }
    }
    ids
}

#[test]
fn every_rule_has_a_test_and_every_name_is_a_rule() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/rules.json");
    let json = std::fs::read_to_string(path).expect("spec/rules.json");
    let json: serde_json::Value = serde_json::from_str(&json).expect("valid JSON");
    let mut all = BTreeSet::new();
    let mut required = BTreeSet::new();
    for rule in json["rules"].as_array().expect("a list of rules") {
        let id = rule["id"].as_str().expect("an id").to_owned();
        let section = rule["section"].as_str().expect("a section");
        if section.starts_with("2.") && section != "2.9" {
            required.insert(id.clone());
        }
        all.insert(id);
    }
    assert!(required.len() > 80, "{}", required.len());
    let named = named();
    let missing: Vec<_> = required.difference(&named).collect();
    assert!(missing.is_empty(), "rules with no test: {missing:?}");
    let unknown: Vec<_> = named.difference(&all).collect();
    assert!(unknown.is_empty(), "names that are no rules: {unknown:?}");
}

/// One text for each code of the LEX area, and the rule that rejects it. A
/// rejected program is known by the rules its diagnostics name (§1.3(1)), so
/// the rules are written out here and not read from the registry.
const REJECTED: [(&str, &str, &str); 28] = [
    ("LEX0001", "a\rb", "R-2.1-2"),
    ("LEX0002", "a \u{1} b", "R-2.1-3"),
    ("LEX0003", "a $ b", "R-2.2-T1-1"),
    ("LEX0004", "aB", "R-2.4-2"),
    ("LEX0005", "caf\u{e9}", "R-2.4-4"),
    ("LEX0010", "1x", "R-2.6-6"),
    ("LEX0020", "\"a", "R-2.7-P1"),
    ("LEX0021", "\"\\q\"", "R-2.7-1"),
    ("LEX0022", "\"\\u{}\"", "R-2.7-1"),
    ("LEX0023", "\"{}\"", "R-2.7-1"),
    ("LEX0024", "'a", "R-2.7-P2"),
    ("LEX0025", "re\"a", "R-2.7-T2-3"),
    ("LEX0026", "cron\"0", "R-2.7-T2-4"),
    ("LEX0027", "x\"a\"", "R-2.7-P4"),
    ("LEX0028", "t\"a\"", "R-2.7-P5"),
    ("LEX0030", "get \"/a", "R-2.7-P6"),
    ("LEX0031", "get \"a\"", "G-PATH"),
    ("LEX0032", "get \"/{A}\"", "G-segment"),
    ("LEX0033", "get \"/a?b\"", "R-2.7-P7"),
    ("LEX0034", "get \"/a/\"", "R-2.7-P7"),
    ("LEX0035", "get \"/a{b}\"", "R-2.7-P7"),
    ("LEX0040", "<p>a < b</p>", "R-2.10-T1-7"),
    ("LEX0041", "<p><!doctype html></p>", "R-2.10-P9"),
    ("LEX0042", "<p><!-- a", "R-2.10-T1-3"),
    ("LEX0043", "<my_ui/>", "R-2.10-1"),
    ("LEX0044", "<p a\u{e9}/>", "G-ATTR_NAME"),
    ("LEX0045", "<p a=\"b\"c/>", "R-2.10-2"),
    ("LEX0046", "<p ^/>", "R-2.2-T1-3"),
];

#[test]
fn every_code_names_the_rule_that_rejects() {
    for (code, src, rule) in REJECTED {
        let given: Vec<_> = tokens(src)
            .iter()
            .flat_map(|t| t.errors.iter().map(|e| (e.code.id(), e.code.rule())))
            .collect();
        assert_eq!(given, [(code, rule)], "{src:?}");
    }
    let listed: BTreeSet<_> = REJECTED.iter().map(|(code, ..)| *code).collect();
    let registered: BTreeSet<_> = Code::all()
        .map(|code| code.id())
        .filter(|id| id.starts_with("LEX"))
        .collect();
    assert_eq!(listed, registered, "the table has every code of the area");
}
