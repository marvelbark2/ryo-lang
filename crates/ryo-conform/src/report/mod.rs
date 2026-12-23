//! The report by rule and by section, against `spec/rules.json`.
//!
//! [`RuleRegistry`] reads the registry of rule identifiers that T-G-03
//! generates from the specification; [`Report`] joins it with a suite and,
//! if the suite was run, with its results. Every rule of the registry is
//! listed, with the cases that name it or with none, so the report shows the
//! rules without cases as plainly as the failures.
//!
//! A rule counts as covered when a case lists it under `rules`, the rules
//! the case tests. The rules of `rejected_by` and `warnings` are checked
//! against the registry like those of `rules`, but they do not add
//! coverage: they say what the implementation must report, which may include
//! rules that the case does not set out to test.

mod coverage;
mod registry;

pub use coverage::{
    CaseEntry, CaseErrorEntry, CheckSummary, DivergenceEntry, ModeOutcomeEntry, ModeSummary,
    OutcomeEntry, PartEntry, PassCount, REPORT_FORMAT, Report, RuleEntry, SectionEntry,
};
pub use registry::{RegistryError, Rule, RuleKind, RuleRegistry};
