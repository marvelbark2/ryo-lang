//! The rule registry, `spec/rules.json`, as the report reads it.

use std::collections::BTreeMap;
use std::fmt;
use std::path::Path;

use ryo_base::registry::{RULES_FORMAT, is_rule_id};
use serde::Deserialize;

/// The kind of a rule, as `spec/rules.json` classifies it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum RuleKind {
    /// An item of a numbered list.
    Item,
    /// A row of a table.
    Row,
    /// A production of the grammar.
    Production,
    /// A paragraph.
    Paragraph,
}

impl RuleKind {
    /// The kind's name in `spec/rules.json`.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            RuleKind::Item => "item",
            RuleKind::Row => "row",
            RuleKind::Production => "production",
            RuleKind::Paragraph => "paragraph",
        }
    }
}

/// One rule of the registry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// The rule's identifier (`R-12.5-3`, `G-LOWER`).
    pub id: String,
    /// The section that holds it (`12.5`).
    pub section: String,
    /// Its kind.
    pub kind: RuleKind,
}

/// `spec/rules.json` could not be used.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryError {
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for RegistryError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "spec/rules.json: {}", self.message)
    }
}

impl std::error::Error for RegistryError {}

/// The rules of the specification, with their sections, in section order.
///
/// Sections are ordered by their numbers (`2.10` after `2.9`, `10.1` after
/// `9.4`); the rules of one section keep the registry's order.
#[derive(Debug, Clone)]
pub struct RuleRegistry {
    spec_sha256: String,
    rules: Vec<Rule>,
    index: BTreeMap<String, usize>,
}

#[derive(Deserialize)]
struct RawRegistry {
    format: u64,
    spec_sha256: String,
    rules: Vec<RawRule>,
}

#[derive(Deserialize)]
struct RawRule {
    id: String,
    section: String,
    kind: String,
}

/// The sort key of a section: numeric parts by value, others after them.
pub(crate) fn section_key(section: &str) -> Vec<(u8, u64, &str)> {
    section
        .split('.')
        .map(|part| match part.parse::<u64>() {
            Ok(n) => (0, n, ""),
            Err(_) => (1, 0, part),
        })
        .collect()
}

impl RuleRegistry {
    /// Reads the registry from the text of `spec/rules.json`.
    ///
    /// # Errors
    ///
    /// A [`RegistryError`] if the text is not the registry's format
    /// ([`RULES_FORMAT`]), an identifier is malformed or repeated, or a
    /// rule has no section or an unknown kind.
    pub fn from_json(text: &str) -> Result<RuleRegistry, RegistryError> {
        let err = |message: String| RegistryError { message };
        let raw: RawRegistry = serde_json::from_str(text).map_err(|e| err(e.to_string()))?;
        if raw.format != RULES_FORMAT {
            return Err(err(format!(
                "format {} is not understood (expected {RULES_FORMAT})",
                raw.format
            )));
        }
        let mut rules = Vec::with_capacity(raw.rules.len());
        for r in raw.rules {
            if !is_rule_id(&r.id) {
                return Err(err(format!("`{}` is not a rule identifier", r.id)));
            }
            if r.section.is_empty() {
                return Err(err(format!("rule `{}` has no section", r.id)));
            }
            let kind = match r.kind.as_str() {
                "item" => RuleKind::Item,
                "row" => RuleKind::Row,
                "production" => RuleKind::Production,
                "paragraph" => RuleKind::Paragraph,
                other => {
                    return Err(err(format!(
                        "rule `{}` has the unknown kind `{other}`",
                        r.id
                    )));
                }
            };
            rules.push(Rule {
                id: r.id,
                section: r.section,
                kind,
            });
        }
        // A stable sort keeps the registry's order inside each section.
        rules.sort_by(|a, b| section_key(&a.section).cmp(&section_key(&b.section)));
        let mut index = BTreeMap::new();
        for (i, r) in rules.iter().enumerate() {
            if index.insert(r.id.clone(), i).is_some() {
                return Err(err(format!("rule `{}` appears twice", r.id)));
            }
        }
        Ok(RuleRegistry {
            spec_sha256: raw.spec_sha256,
            rules,
            index,
        })
    }

    /// Reads the registry from a file.
    ///
    /// # Errors
    ///
    /// A [`RegistryError`] if the file cannot be read or is not a registry.
    pub fn load(path: &Path) -> Result<RuleRegistry, RegistryError> {
        let text = std::fs::read_to_string(path).map_err(|e| RegistryError {
            message: format!("{}: {e}", path.display()),
        })?;
        RuleRegistry::from_json(&text)
    }

    /// Whether `id` is a rule of the registry.
    #[must_use]
    pub fn contains(&self, id: &str) -> bool {
        self.index.contains_key(id)
    }

    /// The rule `id`.
    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Rule> {
        self.index.get(id).map(|&i| &self.rules[i])
    }

    /// Every rule, in section order.
    #[must_use]
    pub fn rules(&self) -> &[Rule] {
        &self.rules
    }

    /// The SHA-256 of the specification the registry was made from.
    #[must_use]
    pub fn spec_sha256(&self) -> &str {
        &self.spec_sha256
    }

    /// The first twelve digits of [`RuleRegistry::spec_sha256`], for
    /// messages.
    #[must_use]
    pub fn spec_sha256_short(&self) -> &str {
        let s = &self.spec_sha256;
        s.get(..12).unwrap_or(s)
    }

    /// The sections, in order, each once.
    #[must_use]
    pub fn sections(&self) -> Vec<&str> {
        let mut out: Vec<&str> = Vec::new();
        for r in &self.rules {
            if out.last() != Some(&r.section.as_str()) {
                out.push(&r.section);
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn registry(rules: &str) -> Result<RuleRegistry, RegistryError> {
        RuleRegistry::from_json(&format!(
            r#"{{"format":1,"spec_sha256":"0123456789abcdef","rules":[{rules}]}}"#
        ))
    }

    fn rule(id: &str, section: &str) -> String {
        format!(r#"{{"id":"{id}","section":"{section}","kind":"item","text_sha256":"00"}}"#)
    }

    #[test]
    fn sections_are_ordered_by_number() {
        let r = registry(
            &[
                rule("R-10.1-1", "10.1"),
                rule("R-2.10-1", "2.10"),
                rule("R-2.9-1", "2.9"),
                rule("R-2.9-2", "2.9"),
                rule("R-27-1", "27"),
            ]
            .join(","),
        )
        .unwrap();
        assert_eq!(r.sections(), ["2.9", "2.10", "10.1", "27"]);
        let ids: Vec<&str> = r.rules().iter().map(|r| r.id.as_str()).collect();
        assert_eq!(
            ids,
            ["R-2.9-1", "R-2.9-2", "R-2.10-1", "R-10.1-1", "R-27-1"]
        );
        assert_eq!(r.spec_sha256_short(), "0123456789ab");
        assert!(r.contains("R-2.10-1") && !r.contains("R-2.10-2"));
    }

    #[test]
    fn malformed_registries_are_refused() {
        assert!(registry(&[rule("R-1.1-1", "1.1"), rule("R-1.1-1", "1.1")].join(",")).is_err());
        assert!(registry(&rule("X-1", "1.1")).is_err());
        assert!(registry(&rule("R-1.1-1", "")).is_err());
        assert!(registry(r#"{"id":"R-1","section":"1","kind":"poem"}"#).is_err());
        assert!(RuleRegistry::from_json(r#"{"format":2,"spec_sha256":"","rules":[]}"#).is_err());
    }
}
