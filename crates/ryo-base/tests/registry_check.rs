//! The registry check (plan ch. 6.4(4); task T-G-06): every diagnostic code
//! of `crates/ryo-base/codes/*.toml` must name a rule that exists in
//! `spec/rules.json`.
//!
//! `registry_check_against_spec_rules_json` runs the check on the real files
//! and fails, saying why, when `spec/rules.json` is missing. The other tests
//! prove the check on fixture registries under `tests/fixtures/registry/`,
//! read by the same reader the build script uses.

#![forbid(unsafe_code)]

use ryo_base::registry::{RegistryProblem, Rules, check, check_structure};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

/// The reader of `build/registry_toml.rs` resolves `super::registry`.
mod registry {
    pub use ryo_base::registry::*;
}

#[path = "../build/registry_toml.rs"]
mod registry_toml;

/// Reads `spec/rules.json` (format 1) into the set of rule ids, or says why
/// it cannot.
fn load_rules(path: &Path) -> Rules {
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
    let unusable = |reason: String| Rules::Unusable {
        path: shown.clone(),
        reason,
    };
    let value: serde_json::Value = match serde_json::from_str(&text) {
        Ok(value) => value,
        Err(e) => return unusable(format!("it is not valid JSON: {e}")),
    };
    let Some(format) = value.get("format").and_then(serde_json::Value::as_u64) else {
        return unusable("it has no numeric `format`".to_owned());
    };
    if format != ryo_base::registry::RULES_FORMAT {
        return Rules::from_registry(&shown, format, Vec::new());
    }
    let Some(rules) = value.get("rules").and_then(serde_json::Value::as_array) else {
        return unusable("it has no `rules` array".to_owned());
    };
    let mut ids = Vec::with_capacity(rules.len());
    for (i, rule) in rules.iter().enumerate() {
        match rule.get("id").and_then(serde_json::Value::as_str) {
            Some(id) => ids.push(id.to_owned()),
            None => return unusable(format!("rule {} has no string `id`", i + 1)),
        }
    }
    Rules::from_registry(&shown, format, ids)
}

/// The whole check for a registry directory and a rule registry file.
fn check_dir(codes: &Path, rules: &Path) -> Vec<RegistryProblem> {
    let rules = load_rules(rules);
    let (entries, unreadable) = match registry_toml::read_dir(codes) {
        Ok(entries) => (entries, Vec::new()),
        Err(problems) => (Vec::new(), problems),
    };
    let mut problems = check(&entries, &rules);
    problems.extend(unreadable);
    problems
}

fn list(problems: &[RegistryProblem]) -> String {
    problems.iter().map(|p| format!("  - {p}\n")).collect()
}

fn fixtures() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/registry")
}

#[test]
fn registry_check_against_spec_rules_json() {
    let crate_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let workspace = crate_dir
        .parent()
        .and_then(Path::parent)
        .expect("crates/ryo-base sits two levels below the workspace root");
    let problems = check_dir(&crate_dir.join("codes"), &workspace.join("spec/rules.json"));
    assert!(
        problems.is_empty(),
        "the diagnostic code registry fails its check:\n{}",
        list(&problems)
    );
}

#[test]
fn a_sound_fixture_registry_passes() {
    let f = fixtures();
    assert_eq!(check_dir(&f.join("sound/codes"), &f.join("rules.json")), []);
}

#[test]
fn a_planted_code_without_a_rule_fails() {
    let f = fixtures();
    let expected = [RegistryProblem::NoRule {
        file: "lex.toml".to_owned(),
        id: "LEX0002".to_owned(),
    }];
    assert_eq!(
        check_dir(&f.join("no-rule/codes"), &f.join("rules.json")),
        expected
    );
    // The build runs the structural part of the check and refuses it too.
    let entries = registry_toml::read_dir(&f.join("no-rule/codes")).expect("readable");
    assert_eq!(check_structure(&entries), expected);
}

#[test]
fn a_planted_code_with_an_unknown_rule_fails() {
    let f = fixtures();
    assert_eq!(
        check_dir(&f.join("unknown-rule/codes"), &f.join("rules.json")),
        [RegistryProblem::UnknownRule {
            file: "lex.toml".to_owned(),
            id: "LEX0002".to_owned(),
            rule: "R-2.1-9".to_owned(),
        }]
    );
}

#[test]
fn a_missing_rule_registry_fails_loudly() {
    let f = fixtures();
    let problems = check_dir(&f.join("sound/codes"), &f.join("no-such-rules.json"));
    assert!(
        matches!(&problems[..], [RegistryProblem::RulesMissing { path }] if path.ends_with("no-such-rules.json")),
        "{problems:?}"
    );
    assert!(problems[0].to_string().contains("does not exist"));
}

#[test]
fn an_unusable_rule_registry_fails() {
    let f = fixtures();
    for (file, why) in [
        ("rules-format-2.json", "format 2"),
        ("rules-broken.json", "not valid JSON"),
    ] {
        let problems = check_dir(&f.join("sound/codes"), &f.join(file));
        assert!(
            matches!(&problems[..], [RegistryProblem::RulesUnusable { reason, .. }] if reason.contains(why)),
            "{file}: {problems:?}"
        );
    }
}

#[test]
fn an_unknown_key_makes_the_file_unreadable() {
    let f = fixtures();
    let problems = check_dir(&f.join("bad-key/codes"), &f.join("rules.json"));
    assert!(
        matches!(&problems[..], [RegistryProblem::FileUnreadable { file, reason }]
            if file == "lex.toml" && reason.contains("rules")),
        "{problems:?}"
    );
}

#[test]
fn the_compiled_table_matches_the_registry_files() {
    let codes = Path::new(env!("CARGO_MANIFEST_DIR")).join("codes");
    let entries = registry_toml::read_dir(&codes).expect("the registry builds, so it is readable");
    let mut from_files: Vec<(String, String, String)> = entries
        .into_iter()
        .map(|e| {
            (
                e.id.unwrap_or_default(),
                e.rule.unwrap_or_default(),
                e.severity.unwrap_or_default(),
            )
        })
        .collect();
    from_files.sort();
    let compiled: Vec<(String, String, String)> = ryo_base::Code::all()
        .map(|c| {
            (
                c.id().to_owned(),
                c.rule().to_owned(),
                c.severity().to_string(),
            )
        })
        .collect();
    assert_eq!(compiled, from_files);
}
