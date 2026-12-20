//! The registry of diagnostic codes, and the check that ties every code to a
//! rule of the specification.
//!
//! # Why a registry
//!
//! §29.1(2) requires every diagnostic to carry a stable code that identifies
//! the rule of the specification that produced it, and §1.3(1) makes the set
//! of rules that reject a program observable. So a code is never invented at
//! a call site: it is declared once, in `crates/ryo-base/codes/<area>.toml`,
//! with the identifier of its rule from `spec/rules.json`. The build script
//! turns the files into the constants of [`crate::codes`], so a misspelt code
//! does not compile, and the check of this module proves that every rule a
//! code names exists in the specification's rule registry.
//!
//! # The format of a registry file
//!
//! ```toml
//! [[code]]
//! id = "LEX0001"          # three upper-case ASCII letters, then four digits
//! rule = "R-2.1-1"        # an id of spec/rules.json; mandatory
//! severity = "error"      # error | warning
//! title = "invalid UTF-8 in a source file"
//! ```
//!
//! Every code of one file uses the same three letters (the file's *area*),
//! and no two files use the same letters, so tasks working in parallel never
//! allocate codes from the same range. A file may hold no entries.
//!
//! # Shape of this module
//!
//! The check is a pure function over entries that were already read
//! ([`check`], [`check_structure`]): reading TOML and JSON is left to the
//! caller, so this crate needs no parser at run time. The build script
//! compiles this very file (with `#[path]`) and calls [`check_structure`], so
//! a malformed registry fails the build; the test
//! `registry_check_against_spec_rules_json` in `tests/registry_check.rs`
//! calls [`check`] with the real `spec/rules.json` and fails loudly when that
//! file is missing.
//!
//! This file uses nothing but `std` and refers to no other module of the
//! crate, because the build script includes it on its own.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The value of the `format` member of `spec/rules.json` that this check
/// understands.
pub const RULES_FORMAT: u64 = 1;

/// One `[[code]]` entry of a registry file, as read and before validation.
///
/// Every field that the format makes mandatory is an `Option` here, so that
/// a missing field becomes a precise [`RegistryProblem`] (for instance
/// [`RegistryProblem::NoRule`]) rather than a parse error.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CodeEntry {
    /// The registry file the entry comes from, as a file name (`base.toml`).
    pub file: String,
    /// The entry's position in its file, counted from 1.
    pub index: usize,
    /// The code, such as `LEX0001`.
    pub id: Option<String>,
    /// The identifier of the rule the code stands for, such as `R-2.1-1`.
    pub rule: Option<String>,
    /// `error` or `warning`.
    pub severity: Option<String>,
    /// A short description of the code, on one line.
    pub title: Option<String>,
}

/// The rule identifiers that codes may name, or why they are unavailable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Rules {
    /// The identifiers listed by `spec/rules.json`.
    Loaded(BTreeSet<String>),
    /// The rule registry does not exist at `path`.
    Missing {
        /// Where the registry was looked for.
        path: String,
    },
    /// The rule registry exists but cannot be used.
    Unusable {
        /// Where the registry was read from.
        path: String,
        /// What is wrong with it.
        reason: String,
    },
}

impl Rules {
    /// Builds the rule set from the `format` and the rule ids of a parsed
    /// `spec/rules.json`; a format other than [`RULES_FORMAT`] makes it
    /// [`Rules::Unusable`].
    pub fn from_registry(path: &str, format: u64, ids: impl IntoIterator<Item = String>) -> Rules {
        if format != RULES_FORMAT {
            return Rules::Unusable {
                path: path.to_owned(),
                reason: format!(
                    "it has format {format}, but this check understands format {RULES_FORMAT}"
                ),
            };
        }
        Rules::Loaded(ids.into_iter().collect())
    }
}

/// A defect of the registry, of a registry file or of the rule registry.
///
/// Each variant renders, through `Display`, as one line that names the file
/// and the code concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum RegistryProblem {
    /// `spec/rules.json` does not exist, so no rule can be verified.
    RulesMissing {
        /// Where it was looked for.
        path: String,
    },
    /// `spec/rules.json` exists but cannot be used.
    RulesUnusable {
        /// Where it was read from.
        path: String,
        /// What is wrong with it.
        reason: String,
    },
    /// A registry file cannot be read or is not valid for the format (bad
    /// TOML, an unknown key, a value of the wrong type).
    FileUnreadable {
        /// The registry file.
        file: String,
        /// What is wrong with it.
        reason: String,
    },
    /// An entry lacks a mandatory field other than `rule`.
    MissingField {
        /// The registry file.
        file: String,
        /// The entry's position in the file, from 1.
        index: usize,
        /// The missing field.
        field: &'static str,
    },
    /// A code's id is not three upper-case ASCII letters and four digits.
    BadId {
        /// The registry file.
        file: String,
        /// The id as written.
        id: String,
    },
    /// A code names no rule.
    NoRule {
        /// The registry file.
        file: String,
        /// The code.
        id: String,
    },
    /// A code's rule is not written as a rule identifier (`R-…` or `G-…`,
    /// without white space).
    BadRule {
        /// The registry file.
        file: String,
        /// The code.
        id: String,
        /// The rule as written.
        rule: String,
    },
    /// A code's rule is not an id of `spec/rules.json`.
    UnknownRule {
        /// The registry file.
        file: String,
        /// The code.
        id: String,
        /// The rule as written.
        rule: String,
    },
    /// A severity other than `error` or `warning`.
    BadSeverity {
        /// The registry file.
        file: String,
        /// The code.
        id: String,
        /// The severity as written.
        severity: String,
    },
    /// A title that is empty or spans more than one line.
    BadTitle {
        /// The registry file.
        file: String,
        /// The code.
        id: String,
    },
    /// Two entries share one id.
    DuplicateId {
        /// The id.
        id: String,
        /// The file of the first entry.
        first: String,
        /// The file of the second entry.
        second: String,
    },
    /// A code whose letters differ from those of the other codes of its file.
    MixedArea {
        /// The registry file.
        file: String,
        /// The code.
        id: String,
        /// The letters the file uses.
        area: String,
    },
    /// Two registry files use the same letters.
    AreaReused {
        /// The letters.
        area: String,
        /// The file that used them first.
        first: String,
        /// The other file.
        second: String,
    },
}

impl fmt::Display for RegistryProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            RegistryProblem::RulesMissing { path } => write!(
                f,
                "the rule registry {path} does not exist, so no code can be checked against the \
                 specification; generate it with `cargo run -p xtask --bin spec-rules -- \
                 <path-to-specification.md>` (task T-G-03)"
            ),
            RegistryProblem::RulesUnusable { path, reason } => {
                write!(f, "the rule registry {path} cannot be used: {reason}")
            }
            RegistryProblem::FileUnreadable { file, reason } => write!(f, "{file}: {reason}"),
            RegistryProblem::MissingField { file, index, field } => {
                write!(f, "{file}: entry {index} has no `{field}`")
            }
            RegistryProblem::BadId { file, id } => write!(
                f,
                "{file}: code id {id:?} is not three upper-case ASCII letters followed by four \
                 digits"
            ),
            RegistryProblem::NoRule { file, id } => write!(
                f,
                "{file}: code {id} names no rule; every code must name the rule of the \
                 specification it stands for"
            ),
            RegistryProblem::BadRule { file, id, rule } => write!(
                f,
                "{file}: code {id} names {rule:?}, which is not written as a rule identifier \
                 (R-… or G-…)"
            ),
            RegistryProblem::UnknownRule { file, id, rule } => write!(
                f,
                "{file}: code {id} names rule {rule}, which is not an id of the rule registry"
            ),
            RegistryProblem::BadSeverity { file, id, severity } => write!(
                f,
                "{file}: code {id} has severity {severity:?}; it must be \"error\" or \"warning\""
            ),
            RegistryProblem::BadTitle { file, id } => {
                write!(f, "{file}: code {id} has an empty or multi-line title")
            }
            RegistryProblem::DuplicateId { id, first, second } => {
                write!(f, "code {id} is declared twice, in {first} and in {second}")
            }
            RegistryProblem::MixedArea { file, id, area } => write!(
                f,
                "{file}: code {id} does not use the letters {area} of the other codes of its file"
            ),
            RegistryProblem::AreaReused {
                area,
                first,
                second,
            } => write!(
                f,
                "the area letters {area} are used by both {first} and {second}"
            ),
        }
    }
}

impl std::error::Error for RegistryProblem {}

/// Whether `id` has the form of a code: three upper-case ASCII letters, then
/// four ASCII digits.
pub fn is_code_id(id: &str) -> bool {
    let b = id.as_bytes();
    b.len() == 7
        && b[..3].iter().all(u8::is_ascii_uppercase)
        && b[3..].iter().all(u8::is_ascii_digit)
}

/// Whether `rule` is written as a rule identifier of `spec/rules.json`:
/// `R-` or `G-` followed by at least one character, with no white space or
/// control character. Whether the identifier exists is decided by [`check`].
pub fn is_rule_id(rule: &str) -> bool {
    (rule.starts_with("R-") || rule.starts_with("G-"))
        && rule.len() > 2
        && !rule.chars().any(|c| c.is_whitespace() || c.is_control())
}

/// Checks the entries on their own: every rule of the format except that a
/// code's rule must exist in `spec/rules.json`.
///
/// Problems come in the order of the entries, so the result is deterministic
/// for a given input. The build script runs this check and fails the build
/// on any problem.
pub fn check_structure(entries: &[CodeEntry]) -> Vec<RegistryProblem> {
    let mut problems = Vec::new();
    let mut first_file_of_id: BTreeMap<&str, &str> = BTreeMap::new();
    let mut area_of_file: BTreeMap<&str, &str> = BTreeMap::new();
    let mut file_of_area: BTreeMap<&str, &str> = BTreeMap::new();

    for entry in entries {
        let file = entry.file.as_str();
        let Some(id) = entry.id.as_deref() else {
            problems.push(RegistryProblem::MissingField {
                file: file.to_owned(),
                index: entry.index,
                field: "id",
            });
            continue;
        };

        if is_code_id(id) {
            let area = &id[..3];
            match area_of_file.get(file) {
                Some(&expected) if expected != area => {
                    problems.push(RegistryProblem::MixedArea {
                        file: file.to_owned(),
                        id: id.to_owned(),
                        area: expected.to_owned(),
                    });
                }
                Some(_) => {}
                None => {
                    area_of_file.insert(file, area);
                    match file_of_area.get(area) {
                        Some(&first) if first != file => {
                            problems.push(RegistryProblem::AreaReused {
                                area: area.to_owned(),
                                first: first.to_owned(),
                                second: file.to_owned(),
                            });
                        }
                        Some(_) => {}
                        None => {
                            file_of_area.insert(area, file);
                        }
                    }
                }
            }
        } else {
            problems.push(RegistryProblem::BadId {
                file: file.to_owned(),
                id: id.to_owned(),
            });
        }

        if let Some(&first) = first_file_of_id.get(id) {
            problems.push(RegistryProblem::DuplicateId {
                id: id.to_owned(),
                first: first.to_owned(),
                second: file.to_owned(),
            });
        } else {
            first_file_of_id.insert(id, file);
        }

        match entry.rule.as_deref() {
            None | Some("") => problems.push(RegistryProblem::NoRule {
                file: file.to_owned(),
                id: id.to_owned(),
            }),
            Some(rule) if !is_rule_id(rule) => problems.push(RegistryProblem::BadRule {
                file: file.to_owned(),
                id: id.to_owned(),
                rule: rule.to_owned(),
            }),
            Some(_) => {}
        }

        match entry.severity.as_deref() {
            None => problems.push(RegistryProblem::MissingField {
                file: file.to_owned(),
                index: entry.index,
                field: "severity",
            }),
            Some("error" | "warning") => {}
            Some(other) => problems.push(RegistryProblem::BadSeverity {
                file: file.to_owned(),
                id: id.to_owned(),
                severity: other.to_owned(),
            }),
        }

        match entry.title.as_deref() {
            None => problems.push(RegistryProblem::MissingField {
                file: file.to_owned(),
                index: entry.index,
                field: "title",
            }),
            Some(title) if title.trim().is_empty() || title.chars().any(char::is_control) => {
                problems.push(RegistryProblem::BadTitle {
                    file: file.to_owned(),
                    id: id.to_owned(),
                });
            }
            Some(_) => {}
        }
    }
    problems
}

/// The registry check: [`check_structure`], and in addition every code's
/// rule must be an id of `rules`.
///
/// When `rules` is not [`Rules::Loaded`] the result always holds
/// [`RegistryProblem::RulesMissing`] or [`RegistryProblem::RulesUnusable`]
/// first, even for a registry with no codes: the check never passes without
/// the rule registry. An empty result means the registry is sound.
pub fn check(entries: &[CodeEntry], rules: &Rules) -> Vec<RegistryProblem> {
    let mut problems = Vec::new();
    match rules {
        Rules::Loaded(_) => {}
        Rules::Missing { path } => {
            problems.push(RegistryProblem::RulesMissing { path: path.clone() });
        }
        Rules::Unusable { path, reason } => problems.push(RegistryProblem::RulesUnusable {
            path: path.clone(),
            reason: reason.clone(),
        }),
    }
    problems.extend(check_structure(entries));
    if let Rules::Loaded(ids) = rules {
        for entry in entries {
            let (Some(id), Some(rule)) = (entry.id.as_deref(), entry.rule.as_deref()) else {
                continue;
            };
            if is_rule_id(rule) && !ids.contains(rule) {
                problems.push(RegistryProblem::UnknownRule {
                    file: entry.file.clone(),
                    id: id.to_owned(),
                    rule: rule.to_owned(),
                });
            }
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(file: &str, index: usize, id: &str, rule: Option<&str>) -> CodeEntry {
        CodeEntry {
            file: file.to_owned(),
            index,
            id: Some(id.to_owned()),
            rule: rule.map(str::to_owned),
            severity: Some("error".to_owned()),
            title: Some("a title".to_owned()),
        }
    }

    fn rules(ids: &[&str]) -> Rules {
        Rules::from_registry("rules.json", 1, ids.iter().map(|s| (*s).to_owned()))
    }

    #[test]
    fn code_ids() {
        assert!(is_code_id("LEX0001"));
        assert!(is_code_id("ABC9999"));
        for bad in [
            "LEX001", "LEX00011", "lex0001", "LE0001X", "LÉX0001", "LEX 001", "",
        ] {
            assert!(!is_code_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn rule_ids() {
        for good in ["R-2.1-1", "R-3.9-1a", "R-1.4-T1-1", "R-2.1-P2", "G-Block"] {
            assert!(is_rule_id(good), "{good:?}");
        }
        for bad in ["", "R-", "G-", "2.1-1", "R-2.1 -1", "r-2.1-1", "X-1"] {
            assert!(!is_rule_id(bad), "{bad:?}");
        }
    }

    #[test]
    fn a_sound_registry_passes() {
        let entries = [
            entry("lex.toml", 1, "LEX0001", Some("R-2.1-1")),
            entry("lex.toml", 2, "LEX0002", Some("R-2.1-2")),
            entry("par.toml", 1, "PAR0001", Some("G-Block")),
        ];
        assert_eq!(
            check(&entries, &rules(&["R-2.1-1", "R-2.1-2", "G-Block"])),
            []
        );
    }

    #[test]
    fn missing_rules_registry_fails_even_without_codes() {
        let missing = Rules::Missing {
            path: "spec/rules.json".to_owned(),
        };
        let problems = check(&[], &missing);
        assert_eq!(
            problems,
            [RegistryProblem::RulesMissing {
                path: "spec/rules.json".to_owned()
            }]
        );
        assert!(problems[0].to_string().contains("does not exist"));
    }

    #[test]
    fn wrong_rules_format_is_unusable() {
        let r = Rules::from_registry("rules.json", 2, Vec::new());
        assert!(matches!(r, Rules::Unusable { .. }));
        let problems = check(&[], &r);
        assert!(matches!(
            problems[..],
            [RegistryProblem::RulesUnusable { .. }]
        ));
    }

    #[test]
    fn a_code_without_a_rule_is_rejected() {
        for rule in [None, Some("")] {
            let entries = [entry("lex.toml", 1, "LEX0001", rule)];
            assert_eq!(
                check(&entries, &rules(&["R-2.1-1"])),
                [RegistryProblem::NoRule {
                    file: "lex.toml".to_owned(),
                    id: "LEX0001".to_owned()
                }]
            );
            // The structural check, run by the build, rejects it too.
            assert_eq!(check_structure(&entries).len(), 1);
        }
    }

    #[test]
    fn a_rule_missing_from_the_rule_registry_is_rejected() {
        let entries = [entry("lex.toml", 1, "LEX0001", Some("R-2.1-9"))];
        assert_eq!(
            check(&entries, &rules(&["R-2.1-1"])),
            [RegistryProblem::UnknownRule {
                file: "lex.toml".to_owned(),
                id: "LEX0001".to_owned(),
                rule: "R-2.1-9".to_owned()
            }]
        );
        // Without the rule registry the build cannot see this defect.
        assert_eq!(check_structure(&entries), []);
    }

    #[test]
    fn badly_written_rule_and_id() {
        let entries = [
            entry("lex.toml", 1, "LEX0001", Some("2.1-1")),
            entry("lex.toml", 2, "LX0002", Some("R-2.1-1")),
        ];
        let problems = check(&entries, &rules(&["R-2.1-1"]));
        assert_eq!(
            problems,
            [
                RegistryProblem::BadRule {
                    file: "lex.toml".to_owned(),
                    id: "LEX0001".to_owned(),
                    rule: "2.1-1".to_owned()
                },
                RegistryProblem::BadId {
                    file: "lex.toml".to_owned(),
                    id: "LX0002".to_owned()
                },
            ]
        );
    }

    #[test]
    fn duplicates_and_areas() {
        let entries = [
            entry("lex.toml", 1, "LEX0001", Some("R-2.1-1")),
            entry("lex.toml", 2, "LEX0001", Some("R-2.1-1")),
            entry("lex.toml", 3, "PAR0001", Some("R-2.1-1")),
            entry("other.toml", 1, "LEX0002", Some("R-2.1-1")),
        ];
        let problems = check(&entries, &rules(&["R-2.1-1"]));
        assert_eq!(
            problems,
            [
                RegistryProblem::DuplicateId {
                    id: "LEX0001".to_owned(),
                    first: "lex.toml".to_owned(),
                    second: "lex.toml".to_owned()
                },
                RegistryProblem::MixedArea {
                    file: "lex.toml".to_owned(),
                    id: "PAR0001".to_owned(),
                    area: "LEX".to_owned()
                },
                RegistryProblem::AreaReused {
                    area: "LEX".to_owned(),
                    first: "lex.toml".to_owned(),
                    second: "other.toml".to_owned()
                },
            ]
        );
    }

    #[test]
    fn missing_fields_severity_and_title() {
        let mut no_id = entry("a.toml", 1, "AAA0001", Some("R-1.1-1"));
        no_id.id = None;
        let mut bad = entry("a.toml", 2, "AAA0002", Some("R-1.1-1"));
        bad.severity = Some("fatal".to_owned());
        bad.title = Some("two\nlines".to_owned());
        let mut none = entry("a.toml", 3, "AAA0003", Some("R-1.1-1"));
        none.severity = None;
        none.title = None;
        let problems = check_structure(&[no_id, bad, none]);
        assert_eq!(
            problems,
            [
                RegistryProblem::MissingField {
                    file: "a.toml".to_owned(),
                    index: 1,
                    field: "id"
                },
                RegistryProblem::BadSeverity {
                    file: "a.toml".to_owned(),
                    id: "AAA0002".to_owned(),
                    severity: "fatal".to_owned()
                },
                RegistryProblem::BadTitle {
                    file: "a.toml".to_owned(),
                    id: "AAA0002".to_owned()
                },
                RegistryProblem::MissingField {
                    file: "a.toml".to_owned(),
                    index: 3,
                    field: "severity"
                },
                RegistryProblem::MissingField {
                    file: "a.toml".to_owned(),
                    index: 3,
                    field: "title"
                },
            ]
        );
    }
}
