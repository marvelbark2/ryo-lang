//! Helpers shared by the `spec-rules` integration tests.
//!
//! Each test crate (`spec_rules.rs`, `spec_rules_fixture.rs`) uses a
//! different subset of these helpers, hence the `dead_code` allowance.

#![allow(dead_code)]

use std::fmt::Write as _;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// The four rule kinds of registry format 1 (integrator decisions, level 3).
pub const KINDS: [&str; 4] = ["item", "row", "production", "paragraph"];

/// Maximum length of a sidecar `excerpt`, in Unicode scalar values.
pub const EXCERPT_CHARS: usize = 160;

/// `spec/rules.json`, format 1. Field order is the serialisation order and
/// follows the brief's example: `format`, `spec_sha256`, `rules`.
/// Unknown fields are rejected, so a registry that carries spec text
/// (`heading`, `excerpt`, ...) fails to parse.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub format: u32,
    pub spec_sha256: String,
    pub rules: Vec<Rule>,
}

/// One rule of `spec/rules.json`: exactly `id`, `section`, `kind`,
/// `text_sha256`, in that order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub id: String,
    pub section: String,
    pub kind: String,
    pub text_sha256: String,
}

/// The hand-derived sidecar golden (`expected-rules-text.json`). Its shape is
/// the registry's with `heading` and `excerpt` appended to every rule; the
/// tests compare a produced sidecar against it structurally, not byte for byte.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Sidecar {
    pub format: u32,
    pub spec_sha256: String,
    pub rules: Vec<SidecarRule>,
}

/// One rule of the sidecar golden.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SidecarRule {
    pub id: String,
    pub section: String,
    pub kind: String,
    pub text_sha256: String,
    pub heading: String,
    pub excerpt: String,
}

/// Path of a file in `xtask/tests/fixtures/spec-rules/`.
pub fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("spec-rules")
        .join(name)
}

/// Reads a fixture file as UTF-8 text.
pub fn fixture_text(name: &str) -> String {
    let path = fixture(name);
    std::fs::read_to_string(&path)
        .unwrap_or_else(|e| panic!("cannot read fixture {}: {e}", path.display()))
}

/// Lower-case hex SHA-256 of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .fold(String::with_capacity(64), |mut s, b| {
            let _ = write!(s, "{b:02x}");
            s
        })
}

/// Parses `spec/rules.json` bytes strictly (unknown fields are an error).
pub fn parse_registry(bytes: &[u8], what: &str) -> Registry {
    serde_json::from_slice(bytes).unwrap_or_else(|e| {
        panic!(
            "{what} is not a format-1 registry ({e}):\n{}",
            String::from_utf8_lossy(bytes)
        )
    })
}

/// Parses the hand-derived sidecar golden.
pub fn parse_sidecar_golden() -> Sidecar {
    let text = fixture_text("expected-rules-text.json");
    serde_json::from_str(&text)
        .unwrap_or_else(|e| panic!("expected-rules-text.json does not parse: {e}"))
}

/// The numeric key of a section string: `"2.10"` is `[2, 10]`, `"27"` is
/// `[27]`. `None` for anything that is not dot-separated positive integers
/// without leading zeros.
pub fn section_key(section: &str) -> Option<Vec<u32>> {
    section
        .split('.')
        .map(|part| {
            if positive_integer(part) {
                part.parse().ok()
            } else {
                None
            }
        })
        .collect()
}

/// A non-empty run of ASCII digits that does not start with `0`.
pub fn positive_integer(s: &str) -> bool {
    !s.is_empty() && !s.starts_with('0') && s.bytes().all(|b| b.is_ascii_digit())
}

/// A production name as the brief's `G-<production>` uses it: an ASCII
/// letter or `_`, then letters, digits and `_`.
pub fn production_name(s: &str) -> bool {
    let mut chars = s.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Checks one rule against the identifier scheme of the brief:
///
/// - `kind` is one of [`KINDS`];
/// - `section` is a section number of §1 to §29;
/// - `item`: `R-<section>-<n>` or `R-<section>-<n><letter>`;
/// - `row`: `R-<section>-T<t>-<r>`;
/// - `paragraph`: `R-<section>-P<p>`;
/// - `production`: `G-<name>`, defined in §2 or §3;
/// - the section inside an `R-` id equals the `section` field;
/// - `text_sha256` is 64 lower-case hex digits.
pub fn check_rule_shape(rule: &Rule) -> Result<(), String> {
    let id = &rule.id;
    if !KINDS.contains(&rule.kind.as_str()) {
        return Err(format!(
            "{id}: kind `{}` is not one of {KINDS:?}",
            rule.kind
        ));
    }
    let key = section_key(&rule.section)
        .ok_or_else(|| format!("{id}: section `{}` is not a section number", rule.section))?;
    if !(1..=29).contains(&key[0]) {
        return Err(format!(
            "{id}: section `{}` is outside §1 to §29",
            rule.section
        ));
    }
    if rule.text_sha256.len() != 64
        || !rule
            .text_sha256
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    {
        return Err(format!(
            "{id}: text_sha256 `{}` is not 64 lower-case hex digits",
            rule.text_sha256
        ));
    }
    if rule.kind == "production" {
        let name = id
            .strip_prefix("G-")
            .ok_or_else(|| format!("{id}: a production id must start with `G-`"))?;
        if !production_name(name) {
            return Err(format!("{id}: `{name}` is not a production name"));
        }
        if !(2..=3).contains(&key[0]) {
            return Err(format!(
                "{id}: productions come only from §2 and §3, not §{}",
                rule.section
            ));
        }
        return Ok(());
    }
    let tail = id
        .strip_prefix("R-")
        .and_then(|rest| rest.strip_prefix(rule.section.as_str()))
        .and_then(|rest| rest.strip_prefix('-'))
        .ok_or_else(|| {
            format!(
                "{id}: expected `R-{}-...` for a rule of section {}",
                rule.section, rule.section
            )
        })?;
    let ok = match rule.kind.as_str() {
        "item" => {
            let digits = tail.trim_end_matches(|c: char| c.is_ascii_lowercase());
            let letters = tail.len() - digits.len();
            positive_integer(digits) && letters <= 1
        }
        "row" => tail
            .strip_prefix('T')
            .and_then(|rest| rest.split_once('-'))
            .is_some_and(|(t, r)| positive_integer(t) && positive_integer(r)),
        "paragraph" => tail.strip_prefix('P').is_some_and(positive_integer),
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err(format!("{id}: malformed id for kind `{}`", rule.kind))
    }
}

/// Every rule is well formed, every id is unique, and the rules are sorted
/// numerically by section (2.10 after 2.9). Returns every problem found.
pub fn check_registry(registry: &Registry) -> Vec<String> {
    let mut problems = Vec::new();
    if registry.format != 1 {
        problems.push(format!("format is {}, not 1", registry.format));
    }
    let mut seen = std::collections::BTreeSet::new();
    for rule in &registry.rules {
        if let Err(e) = check_rule_shape(rule) {
            problems.push(e);
        }
        if !seen.insert(rule.id.as_str()) {
            problems.push(format!("{}: duplicate id", rule.id));
        }
    }
    for pair in registry.rules.windows(2) {
        let (a, b) = (section_key(&pair[0].section), section_key(&pair[1].section));
        if let (Some(a), Some(b)) = (a, b)
            && a > b
        {
            problems.push(format!(
                "{} (section {}) comes after {} (section {}): rules must be sorted numerically by section",
                pair[1].id, pair[1].section, pair[0].id, pair[0].section
            ));
        }
    }
    problems
}

/// A short description of the first line where `actual` and `expected` differ.
pub fn first_difference(actual: &str, expected: &str) -> String {
    let (a, e): (Vec<&str>, Vec<&str>) = (actual.lines().collect(), expected.lines().collect());
    for i in 0..a.len().max(e.len()) {
        let (x, y) = (a.get(i), e.get(i));
        if x != y {
            return format!(
                "first difference at line {}:\n  actual:   {}\n  expected: {}",
                i + 1,
                x.copied().unwrap_or("<end of file>"),
                y.copied().unwrap_or("<end of file>")
            );
        }
    }
    if actual.ends_with('\n') != expected.ends_with('\n') {
        return "the files differ only in the final newline".to_string();
    }
    "no line differs".to_string()
}
