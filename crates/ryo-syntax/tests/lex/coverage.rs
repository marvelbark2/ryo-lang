//! Every rule of §2.1 to §2.8 and §2.10 is named by a test of this crate,
//! and every rule a test names exists (`spec/rules.json`).

use std::collections::BTreeSet;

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
