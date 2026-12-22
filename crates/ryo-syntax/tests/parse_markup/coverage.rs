//! Every production and rule of §3.7 is named by a test of this target, and
//! every rule that a test names exists (`spec/rules.json`).

use std::collections::BTreeSet;

const SOURCES: [&str; 4] = [
    include_str!("trees.rs"),
    include_str!("mistakes.rs"),
    include_str!("ends.rs"),
    include_str!("random.rs"),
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
    // What §2.10 leaves to the parser: which names are a component's, what an
    // attribute's value is, and that a void element has no end tag.
    let mut required = BTreeSet::from(["R-2.10-1", "R-2.10-3", "R-2.10-P8"].map(str::to_owned));
    let mut all = BTreeSet::new();
    for rule in json["rules"].as_array().expect("a list of rules") {
        let id = rule["id"].as_str().expect("an id").to_owned();
        if rule["section"].as_str().expect("a section") == "3.7" {
            required.insert(id.clone());
        }
        all.insert(id);
    }
    assert_eq!(
        required.len(),
        14,
        "8 productions, 3 rules of §3.7, 3 of §2.10"
    );
    let named = named();
    let missing: Vec<_> = required.difference(&named).collect();
    assert!(missing.is_empty(), "rules with no test: {missing:?}");
    let unknown: Vec<_> = named.difference(&all).collect();
    assert!(unknown.is_empty(), "names that are no rules: {unknown:?}");
}
