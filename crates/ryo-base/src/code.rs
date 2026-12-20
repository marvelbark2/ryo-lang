//! Diagnostic codes and severities.

use crate::codes;
use std::fmt;

/// Whether a diagnostic rejects the program.
///
/// §29.1(2) allows exactly two severities. An error rejects the program
/// (§1.3(1)); a warning does not. A diagnostic takes its severity from its
/// [`Code`], so the two can never disagree. `Error` orders above `Warning`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    /// The program is accepted; the diagnostic is advice.
    Warning,
    /// The program is rejected.
    Error,
}

impl Severity {
    /// `"error"` or `"warning"`, as the registry and the renderers write it.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

impl fmt::Display for Severity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// What the registry says about one code. Generated into [`codes`].
#[derive(Debug)]
pub(crate) struct CodeInfo {
    pub(crate) id: &'static str,
    pub(crate) rule: &'static str,
    pub(crate) severity: Severity,
    pub(crate) title: &'static str,
    pub(crate) file: &'static str,
}

/// A registered diagnostic code, such as `SRC0001`.
///
/// **Why a closed type.** §29.1(2) requires every code to be stable and to
/// identify the rule of the specification that produced it, and §1.3(1)
/// makes those rules observable. So a `Code` cannot be made from a string at
/// a call site: the only values are the constants of [`codes`], generated
/// from `codes/*.toml`, where each code names its rule. A misspelt code does
/// not compile, and every diagnostic maps to a rule (plan ch. 6.4(4)).
/// [`Code::from_id`] finds a registered code by name, for tools that read
/// codes back.
///
/// A `Code` is a 2-byte index into the generated table, which is sorted by
/// id, so comparing codes compares their ids.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Code(u16);

impl Code {
    /// The code at `index` of the generated table; used only by [`codes`].
    pub(crate) const fn from_index(index: u16) -> Code {
        Code(index)
    }

    fn info(self) -> &'static CodeInfo {
        &codes::TABLE[self.0 as usize]
    }

    /// The code as written, such as `"SRC0001"`.
    #[must_use]
    pub fn id(self) -> &'static str {
        self.info().id
    }

    /// The identifier of the rule the code stands for, such as `"R-2.1-1"`:
    /// an id of `spec/rules.json`.
    #[must_use]
    pub fn rule(self) -> &'static str {
        self.info().rule
    }

    /// The code's severity, which every diagnostic with this code has.
    #[must_use]
    pub fn severity(self) -> Severity {
        self.info().severity
    }

    /// The registry's one-line description of the code.
    #[must_use]
    pub fn title(self) -> &'static str {
        self.info().title
    }

    /// The registry file that declares the code, such as `"base.toml"`.
    #[must_use]
    pub fn registry_file(self) -> &'static str {
        self.info().file
    }

    /// The registered code named `id`, if there is one.
    #[must_use]
    pub fn from_id(id: &str) -> Option<Code> {
        let index = codes::TABLE.binary_search_by(|info| info.id.cmp(id)).ok()?;
        Some(Code(index as u16))
    }

    /// Every registered code, in order of id.
    pub fn all() -> impl ExactSizeIterator<Item = Code> + DoubleEndedIterator {
        // The build script refuses more than `u16::MAX` codes.
        (0..codes::TABLE.len() as u16).map(Code)
    }
}

impl fmt::Debug for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Code({})", self.id())
    }
}

impl fmt::Display for Code {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::registry::{is_code_id, is_rule_id};

    #[test]
    fn the_table_is_sorted_and_well_formed() {
        let ids: Vec<&str> = Code::all().map(Code::id).collect();
        assert!(!ids.is_empty());
        assert!(ids.windows(2).all(|w| w[0] < w[1]), "{ids:?}");
        for code in Code::all() {
            assert!(is_code_id(code.id()));
            assert!(is_rule_id(code.rule()));
            assert!(!code.title().is_empty());
            assert!(code.registry_file().ends_with(".toml"));
            assert_eq!(Code::from_id(code.id()), Some(code));
        }
        assert_eq!(Code::from_id("SRC9999"), None);
        assert_eq!(Code::from_id("not a code"), None);
    }

    #[test]
    fn base_codes() {
        assert_eq!(codes::SRC0001.id(), "SRC0001");
        assert_eq!(codes::SRC0001.rule(), "R-2.1-1");
        assert_eq!(codes::SRC0001.severity(), Severity::Error);
        assert_eq!(codes::SRC0001.registry_file(), "base.toml");
        assert_eq!(codes::SRC0002.rule(), "R-1.4-P1");
        assert_eq!(
            format!("{:?} {}", codes::SRC0001, codes::SRC0001),
            "Code(SRC0001) SRC0001"
        );
        assert!(codes::SRC0001 < codes::SRC0002);
        assert_eq!(std::mem::size_of::<Code>(), 2);
    }

    #[test]
    fn severities() {
        assert!(Severity::Error > Severity::Warning);
        assert_eq!(Severity::Warning.to_string(), "warning");
        assert_eq!(Severity::Error.as_str(), "error");
    }
}
