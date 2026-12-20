//! Black-box tests of the registry check (task T-G-06; level-3 brief, "The
//! diagnostic code format"; plan ch. 6.4(4): "every diagnostic code maps to
//! a rule").
//!
//! The brief requires the check to fail when a code has no rule, when a
//! code's rule is not an id of `spec/rules.json`, when two codes share an id,
//! and when a code's id does not match the format; and, when
//! `spec/rules.json` does not exist, to fail loudly with that reason, never
//! pass silently. Each case is proved on a fixture registry under
//! `tests/fixtures/bb-registry/`, against a fixture `rules.json` in the
//! level-3 format.
//!
//! The registry files and `rules.json` are read here by this test's own
//! small readers (the `toml` and `serde_json` crates), not by the crate's
//! build-time reader, so the pure check functions are exercised on inputs
//! prepared independently of the implementation.

#![forbid(unsafe_code)]

use ryo_base::registry::{
    CodeEntry, RULES_FORMAT, RegistryProblem, Rules, check, check_structure, is_code_id,
};
use ryo_base::{Code, Severity};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

fn crate_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
}

fn fixtures() -> PathBuf {
    crate_dir().join("tests/fixtures/bb-registry")
}

/// Reads every `*.toml` of `dir`, in the order of their names, into entries.
fn read_codes(dir: &Path) -> Vec<CodeEntry> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap_or_else(|e| panic!("{}: {e}", dir.display()))
        .map(|item| {
            item.expect("listable")
                .file_name()
                .into_string()
                .expect("UTF-8")
        })
        .filter(|name| name.ends_with(".toml"))
        .collect();
    names.sort();
    let mut entries = Vec::new();
    for name in names {
        let text = fs::read_to_string(dir.join(&name)).expect("readable");
        let table: toml::Table = text
            .parse()
            .unwrap_or_else(|e| panic!("{name} is not TOML: {e}"));
        let Some(codes) = table.get("code") else {
            continue;
        };
        let codes = codes.as_array().expect("`code` is an array of tables");
        for (i, code) in codes.iter().enumerate() {
            let code = code.as_table().expect("a table");
            let field = |key: &str| {
                code.get(key)
                    .and_then(toml::Value::as_str)
                    .map(str::to_owned)
            };
            entries.push(CodeEntry {
                file: name.clone(),
                index: i + 1,
                id: field("id"),
                rule: field("rule"),
                severity: field("severity"),
                title: field("title"),
            });
        }
    }
    entries
}

/// Reads a rule registry in the level-3 format into [`Rules`].
fn read_rules(path: &Path) -> Rules {
    let shown = path.display().to_string();
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == ErrorKind::NotFound => return Rules::Missing { path: shown },
        Err(e) => {
            return Rules::Unusable {
                path: shown,
                reason: e.to_string(),
            };
        }
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(v) => v,
        Err(e) => {
            return Rules::Unusable {
                path: shown,
                reason: format!("not JSON: {e}"),
            };
        }
    };
    let format = value["format"].as_u64().unwrap_or(0);
    let ids: Vec<String> = value["rules"]
        .as_array()
        .map(|rules| {
            rules
                .iter()
                .filter_map(|r| r["id"].as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Rules::from_registry(&shown, format, ids)
}

fn run(fixture: &str) -> Vec<RegistryProblem> {
    let f = fixtures();
    check(
        &read_codes(&f.join(fixture).join("codes")),
        &read_rules(&f.join("rules.json")),
    )
}

fn has(problems: &[RegistryProblem], wanted: &RegistryProblem) -> bool {
    problems.contains(wanted)
}

fn mentions(problem: &RegistryProblem, id: &str) -> bool {
    match problem {
        RegistryProblem::BadId { id: x, .. }
        | RegistryProblem::NoRule { id: x, .. }
        | RegistryProblem::BadRule { id: x, .. }
        | RegistryProblem::UnknownRule { id: x, .. }
        | RegistryProblem::BadSeverity { id: x, .. }
        | RegistryProblem::BadTitle { id: x, .. }
        | RegistryProblem::DuplicateId { id: x, .. }
        | RegistryProblem::MixedArea { id: x, .. } => x == id,
        _ => false,
    }
}

// ---------------------------------------------------------------------------
// The fixture rule registry has the level-3 shape.
// ---------------------------------------------------------------------------

#[test]
fn the_fixture_rule_registry_has_the_level_3_shape() {
    let text = fs::read_to_string(fixtures().join("rules.json")).expect("readable");
    let value: serde_json::Value = serde_json::from_str(&text).expect("JSON");
    let hex64 = |v: &serde_json::Value| {
        v.as_str()
            .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    };
    assert_eq!(value["format"].as_u64(), Some(RULES_FORMAT));
    assert_eq!(RULES_FORMAT, 1);
    assert!(hex64(&value["spec_sha256"]));
    let object = value.as_object().expect("an object");
    let keys: Vec<&str> = object.keys().map(String::as_str).collect();
    assert_eq!(keys.len(), 3, "{keys:?}");
    for rule in value["rules"].as_array().expect("rules") {
        let rule = rule.as_object().expect("a rule object");
        let mut keys: Vec<&str> = rule.keys().map(String::as_str).collect();
        keys.sort_unstable();
        assert_eq!(keys, ["id", "kind", "section", "text_sha256"]);
        assert!(matches!(
            rule["kind"].as_str(),
            Some("item" | "row" | "production" | "paragraph")
        ));
        assert!(hex64(&rule["text_sha256"]));
    }
    assert!(text.ends_with("}\n"), "pretty-printed with a final newline");
}

// ---------------------------------------------------------------------------
// The four failures and the pass.
// ---------------------------------------------------------------------------

#[test]
fn a_sound_registry_passes() {
    let f = fixtures();
    let entries = read_codes(&f.join("sound/codes"));
    assert_eq!(entries.len(), 7);
    assert_eq!(check_structure(&entries), []);
    assert_eq!(check(&entries, &read_rules(&f.join("rules.json"))), []);
}

#[test]
fn a_registry_with_no_codes_passes_when_the_rules_exist() {
    assert_eq!(run("empty"), []);
}

#[test]
fn a_code_without_a_rule_fails() {
    let problems = run("no-rule");
    for id in ["LEX0002", "LEX0003"] {
        assert!(
            has(
                &problems,
                &RegistryProblem::NoRule {
                    file: "lex.toml".to_owned(),
                    id: id.to_owned()
                }
            ),
            "{id}: {problems:?}"
        );
    }
    assert!(
        !problems.iter().any(|p| mentions(p, "LEX0001")),
        "{problems:?}"
    );
    // The part of the check that needs no specification (the build's) sees it too.
    let structural = check_structure(&read_codes(&fixtures().join("no-rule/codes")));
    assert!(
        structural
            .iter()
            .any(|p| matches!(p, RegistryProblem::NoRule { id, .. } if id == "LEX0002")),
        "{structural:?}"
    );
}

#[test]
fn a_code_whose_rule_is_not_in_rules_json_fails() {
    let problems = run("unknown-rule");
    for (id, rule) in [("LEX0002", "R-2.1-99"), ("LEX0003", "G-NoSuchProduction")] {
        assert!(
            has(
                &problems,
                &RegistryProblem::UnknownRule {
                    file: "lex.toml".to_owned(),
                    id: id.to_owned(),
                    rule: rule.to_owned()
                }
            ),
            "{id}: {problems:?}"
        );
    }
    assert!(
        !problems.iter().any(|p| mentions(p, "LEX0001")),
        "{problems:?}"
    );
    // Without the specification the same files are structurally sound: only
    // the rule registry can say that a rule does not exist.
    assert_eq!(
        check_structure(&read_codes(&fixtures().join("unknown-rule/codes"))),
        []
    );
}

#[test]
fn a_duplicate_code_id_fails() {
    let problems = run("duplicate-id");
    assert!(
        has(
            &problems,
            &RegistryProblem::DuplicateId {
                id: "LEX0001".to_owned(),
                first: "lex.toml".to_owned(),
                second: "lex.toml".to_owned()
            }
        ),
        "{problems:?}"
    );
    assert!(
        !problems.iter().any(|p| mentions(p, "LEX0002")),
        "{problems:?}"
    );
}

#[test]
fn a_duplicate_code_id_across_files_fails() {
    let problems = run("duplicate-across-files");
    assert!(
        has(
            &problems,
            &RegistryProblem::DuplicateId {
                id: "LEX0001".to_owned(),
                first: "lex.toml".to_owned(),
                second: "lex_more.toml".to_owned()
            }
        ),
        "{problems:?}"
    );
}

#[test]
fn a_malformed_code_id_fails() {
    let problems = run("bad-id");
    let planted = [
        "lex0002",
        "LEX003",
        "LEX00004",
        "LEXX005",
        "LE00006",
        "LEX-0007",
        "LEX０００８",
        "ÉLE0009",
        " LEX0010",
        "",
    ];
    for id in planted {
        assert!(
            has(
                &problems,
                &RegistryProblem::BadId {
                    file: "lex.toml".to_owned(),
                    id: id.to_owned()
                }
            ),
            "{id:?}: {problems:?}"
        );
        assert!(!is_code_id(id), "{id:?}");
    }
    assert!(
        !problems
            .iter()
            .any(|p| matches!(p, RegistryProblem::BadId { id, .. } if id == "LEX0001")),
        "{problems:?}"
    );
    assert!(is_code_id("LEX0001") && is_code_id("ABC9999"));
}

// ---------------------------------------------------------------------------
// Without a usable rule registry the check never passes.
// ---------------------------------------------------------------------------

#[test]
fn a_missing_rules_json_fails_loudly_even_for_a_sound_or_empty_registry() {
    let f = fixtures();
    let absent = f.join("absent/rules.json");
    let rules = read_rules(&absent);
    assert!(matches!(rules, Rules::Missing { .. }), "{rules:?}");
    for codes in ["sound", "empty"] {
        let problems = check(&read_codes(&f.join(codes).join("codes")), &rules);
        assert!(
            !problems.is_empty(),
            "{codes}: the check passed without rules.json"
        );
        assert!(
            matches!(&problems[0], RegistryProblem::RulesMissing { path } if path.ends_with("rules.json")),
            "{codes}: {problems:?}"
        );
        // The reason names the file it looked for.
        assert!(
            problems[0]
                .to_string()
                .contains(&absent.display().to_string())
        );
    }
    assert!(!check(&[], &rules).is_empty());
}

#[test]
fn a_rules_json_of_another_format_is_refused() {
    let f = fixtures();
    let rules = read_rules(&f.join("rules-format-2.json"));
    assert!(matches!(rules, Rules::Unusable { .. }), "{rules:?}");
    let problems = check(&read_codes(&f.join("sound/codes")), &rules);
    assert!(
        matches!(
            problems.first(),
            Some(RegistryProblem::RulesUnusable { .. })
        ),
        "{problems:?}"
    );
    assert!(!check(&[], &rules).is_empty());
}

// ---------------------------------------------------------------------------
// The crate's own registry.
// ---------------------------------------------------------------------------

/// The registry files of the crate are exactly the compiled codes.
#[test]
fn the_compiled_codes_are_the_registry_files() {
    let entries = read_codes(&crate_dir().join("codes"));
    assert_eq!(check_structure(&entries), []);
    let mut from_files: Vec<(String, String, String, String)> = entries
        .into_iter()
        .map(|e| {
            (
                e.id.expect("id"),
                e.rule.expect("rule"),
                e.severity.expect("severity"),
                e.file,
            )
        })
        .collect();
    from_files.sort();
    let compiled: Vec<(String, String, String, String)> = Code::all()
        .map(|c| {
            (
                c.id().to_owned(),
                c.rule().to_owned(),
                match c.severity() {
                    Severity::Error => "error".to_owned(),
                    Severity::Warning => "warning".to_owned(),
                },
                c.registry_file().to_owned(),
            )
        })
        .collect();
    assert_eq!(compiled, from_files);
}

/// The gate of plan ch. 6.4(4), from the public side: every code compiled
/// into the crate names a rule of the real `spec/rules.json`. Until T-G-03
/// writes that file this test fails, saying so (level-3 brief: "When
/// `spec/rules.json` does not exist yet the test must fail loudly with that
/// reason, never pass silently").
#[test]
fn every_compiled_code_names_a_rule_of_spec_rules_json() {
    let workspace = crate_dir()
        .parent()
        .and_then(Path::parent)
        .expect("crates/ryo-base is two levels below the workspace root")
        .to_path_buf();
    let path = workspace.join("spec/rules.json");
    let rules = read_rules(&path);
    let ids = match &rules {
        Rules::Loaded(ids) => ids,
        Rules::Missing { .. } => panic!(
            "spec/rules.json does not exist, so no diagnostic code can be checked against the \
             specification (generate it with T-G-03's `spec-rules`)"
        ),
        Rules::Unusable { reason, .. } => panic!("spec/rules.json cannot be used: {reason}"),
    };
    let unknown: Vec<String> = Code::all()
        .filter(|c| !ids.contains(c.rule()))
        .map(|c| format!("{} names {}", c.id(), c.rule()))
        .collect();
    assert!(
        unknown.is_empty(),
        "codes whose rule is not in spec/rules.json: {unknown:?}"
    );
    let entries = read_codes(&crate_dir().join("codes"));
    assert_eq!(check(&entries, &rules), []);
}
