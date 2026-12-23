//! The report: outcomes by case and mode, and coverage by rule and section.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;

use serde::Serialize;

use super::registry::RuleRegistry;
use crate::case::load::Suite;
use crate::case::mode::{Mode, ModeSet};
use crate::case::model::{Case, CaseBody, Kind};
use crate::case::run::{CaseResult, Outcome};

/// The value of [`Report::format`].
pub const REPORT_FORMAT: u32 = 1;

/// A conformance report.
///
/// Built from a suite and, when the suite was run, its results. Every list
/// is in a fixed order (cases by id, sections by number, rules in section
/// order, the lists of modes in [`Mode::ALL`] order; the per-mode maps of
/// [`SectionEntry::passed`], [`SectionEntry::pass_rate`] and
/// [`RuleEntry::modes`] are keyed by mode name and so come in the order of
/// the names, `built`, `jit`, `vm`, `vm-shadow`), and the report holds no
/// time or machine detail, so the same
/// inputs give the same bytes. The text form prints per-mode figures in
/// [`Mode::ALL`] order.
///
/// # Verdicts
///
/// * [`Report::passed`]: the suite conforms in every mode the run asked for.
/// * [`Report::passed_in`]: it conforms in one mode, for a run (or a CI job)
///   of one mode among several.
/// * [`Report::static_cases`] and [`SectionEntry::static_cases`]: the cases
///   decided by the check alone, which a driver that can only check (and
///   offers no mode) can pass; the static pass rate of a milestone gate is
///   read there.
/// * [`SectionEntry::pass_rate`]: plan ch. 6.1's pass rate, the share of a
///   section's cases that pass in each mode.
///
/// A case that does not execute has its check's outcome in every mode the
/// run asked for, whether or not the driver offers the mode, so the
/// per-mode figures count it in every mode; for a suite of such cases alone
/// they show the front end, not an execution in the mode.
#[derive(Debug, Clone, Serialize)]
#[non_exhaustive]
pub struct Report {
    /// [`REPORT_FORMAT`].
    pub format: u32,
    /// The SHA-256 of the specification of the registry used.
    pub spec_sha256: String,
    /// Whether the cases were run. A report of a suite that was only loaded
    /// counts rules and cases but has no outcome, and never passes.
    pub executed: bool,
    /// The modes the run asked for.
    pub modes: Vec<String>,
    /// Outcomes counted by mode (empty unless executed).
    pub summary: Vec<ModeSummary>,
    /// The checks of the cases that do not execute (counts are zero unless
    /// executed, apart from [`CheckSummary::cases`]).
    pub static_cases: CheckSummary,
    /// The parts of the suite (empty unless executed).
    pub parts: Vec<PartEntry>,
    /// The cases that could not be loaded, or that name a rule the registry
    /// does not hold.
    pub case_errors: Vec<CaseErrorEntry>,
    /// The loaded cases.
    pub cases: Vec<CaseEntry>,
    /// Coverage by section.
    pub sections: Vec<SectionEntry>,
    /// Coverage by rule: every rule of the registry, with or without cases.
    pub rules: Vec<RuleEntry>,
}

/// Outcomes of one mode. Every result in the mode of a case the report keeps
/// (not a case error) is counted once: `applicable` is the sum of the other
/// counts.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct ModeSummary {
    /// The mode.
    pub mode: String,
    /// Results in the mode.
    pub applicable: usize,
    /// [`Outcome::Passed`], of a case whose modes did not diverge. This is
    /// the mode's pass count, as [`RuleEntry`] and [`SectionEntry`] count.
    pub passed: usize,
    /// [`Outcome::Passed`], of a case whose passing modes diverged: the case
    /// fails as a divergence (plan ch. 5), so this is not a pass.
    pub diverged: usize,
    /// [`Outcome::Failed`].
    pub failed: usize,
    /// [`Outcome::ModeUnavailable`].
    pub mode_unavailable: usize,
    /// [`Outcome::NeedUnavailable`].
    pub need_unavailable: usize,
    /// [`Outcome::Unsupported`].
    pub unsupported: usize,
    /// [`Outcome::DriverFailed`].
    pub driver_failed: usize,
    /// [`Outcome::NotYet`].
    pub not_yet: usize,
}

/// The cases of one part of the suite: those below one directory, by the
/// first two names of a case's id (the first alone, if the case is right in
/// it). Every case is counted once, in the first of these that is true in any
/// mode of the run: failed, unsupported, not yet, passed.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct PartEntry {
    /// The part.
    pub part: String,
    /// Its cases that were run.
    pub cases: usize,
    /// Those that passed.
    pub passed: usize,
    /// Those that wait for a stage ([`Outcome::NotYet`]).
    pub not_yet: usize,
    /// Of those that wait, the reject cases whose refusal is there already.
    pub already_refused: usize,
    /// Those that this driver, in this environment, cannot answer, and those
    /// to which no mode of the run applied.
    pub unsupported: usize,
    /// Those that failed, diverged, or broke the driver.
    pub failed: usize,
}

/// The checks of the cases that do not execute: reject cases and accept
/// cases without tests. Such a case is decided by `ryo check` alone, the
/// same in every mode (§29.1), so these counts do not depend on the modes
/// the driver offers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct CheckSummary {
    /// The loaded cases that do not execute.
    pub cases: usize,
    /// Of those that were run: their check passed.
    pub passed: usize,
    /// [`Outcome::Failed`].
    pub failed: usize,
    /// [`Outcome::NeedUnavailable`].
    pub need_unavailable: usize,
    /// [`Outcome::Unsupported`].
    pub unsupported: usize,
    /// [`Outcome::DriverFailed`].
    pub driver_failed: usize,
    /// [`Outcome::NotYet`].
    pub not_yet: usize,
    /// Of those, the reject cases whose refusal is there already.
    pub already_refused: usize,
}

/// A case error, in the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct CaseErrorEntry {
    /// The case's id.
    pub case: String,
    /// What is wrong.
    pub message: String,
}

/// An outcome, in the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct OutcomeEntry {
    /// [`Outcome::name`].
    pub outcome: String,
    /// [`Outcome::detail`].
    pub detail: String,
}

impl From<&Outcome> for OutcomeEntry {
    fn from(o: &Outcome) -> OutcomeEntry {
        OutcomeEntry {
            outcome: o.name().to_owned(),
            detail: o.detail(),
        }
    }
}

/// The outcome of a case in one mode.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct ModeOutcomeEntry {
    /// The mode.
    pub mode: String,
    /// The outcome.
    #[serde(flatten)]
    pub outcome: OutcomeEntry,
}

/// A divergence between modes, in the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct DivergenceEntry {
    /// The reference mode.
    pub first: String,
    /// The mode that differs.
    pub second: String,
    /// The index of the first differing transcript line.
    pub line: usize,
    /// The byte offset of the first difference in those lines.
    pub offset: usize,
    /// The reference mode's line, cut around `offset` if it is long.
    pub left: String,
    /// The other mode's line, cut as `left` is.
    pub right: String,
}

/// One case, in the report.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct CaseEntry {
    /// The case's id.
    pub id: String,
    /// Its kind.
    pub kind: String,
    /// Whether it executes the program; one that does not is decided by its
    /// check alone and counted in [`Report::static_cases`].
    pub executes: bool,
    /// Its title.
    pub title: Option<String>,
    /// The rules it tests.
    pub rules: Vec<String>,
    /// The specification issues it depends on.
    pub issues: Vec<String>,
    /// The outcome of its check (absent unless executed).
    pub check: Option<OutcomeEntry>,
    /// Its outcome in each mode that applied. Empty unless executed; empty
    /// in an executed report when no mode of the run applied to the case
    /// (it names only others), which is not a pass.
    pub modes: Vec<ModeOutcomeEntry>,
    /// Where its modes diverged, if they did.
    pub divergence: Option<DivergenceEntry>,
}

/// Coverage of one section.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct SectionEntry {
    /// The section's number.
    pub section: String,
    /// Its rules.
    pub rules: usize,
    /// Its rules named by at least one case.
    pub covered: usize,
    /// The cases that name at least one of its rules.
    pub cases: usize,
    /// Of those, the cases that do not execute: how many passed their check,
    /// of how many were run. This is the section's static pass rate.
    pub static_cases: PassCount,
    /// For each mode (keyed by name), its rules that passed: named by at
    /// least one case with a result in the mode, and passed by every such
    /// case, a divergence counting as a failure.
    pub passed: BTreeMap<String, usize>,
    /// For each mode (keyed by name), the section's pass rate (plan ch.
    /// 6.1): of its cases with a result in the mode, how many passed there,
    /// a divergence counting as a failure. A case that does not execute
    /// counts in every mode, by its check.
    pub pass_rate: BTreeMap<String, PassCount>,
}

/// Coverage of one rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct RuleEntry {
    /// The rule's id.
    pub id: String,
    /// Its section.
    pub section: String,
    /// Its kind.
    pub kind: String,
    /// The cases that name it among the rules they test.
    pub cases: Vec<String>,
    /// For each mode (keyed by name), how many of those cases passed, of
    /// those with a result in the mode; a case whose modes diverged has not
    /// passed.
    pub modes: BTreeMap<String, PassCount>,
}

impl RuleEntry {
    /// Whether the rule passed in `mode` (see [`SectionEntry::passed`]).
    #[must_use]
    pub fn passed_in(&self, mode: Mode) -> bool {
        self.modes
            .get(mode.name())
            .is_some_and(|c| c.of > 0 && c.passed == c.of)
    }
}

/// Cases passed of cases run.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize)]
#[non_exhaustive]
pub struct PassCount {
    /// Cases that passed.
    pub passed: usize,
    /// Cases with a result.
    pub of: usize,
}

fn rules_named(case: &Case) -> Vec<&str> {
    let mut all: Vec<&str> = case.rules.iter().map(String::as_str).collect();
    let extra: &[Option<&Vec<String>>] = &match &case.body {
        CaseBody::Reject(r) => [Some(&r.rejected_by), r.warnings.as_ref()],
        CaseBody::Accept(a) => [a.warnings.as_ref(), None],
        _ => [None, None],
    };
    for list in extra.iter().flatten() {
        all.extend(list.iter().map(String::as_str));
    }
    all
}

/// What a case comes to, over its check and all modes of the run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
    Failed,
    Unsupported,
    NotYet,
    Passed,
}

fn standing(result: &CaseResult) -> Standing {
    let modes = result.modes.iter().map(|one| &one.outcome);
    let all: Vec<&Outcome> = modes.chain([&result.check]).collect();
    if result.divergence.is_some() || all.iter().any(|one| one.is_failure()) {
        Standing::Failed
    } else if result.modes.is_empty() {
        Standing::Unsupported
    } else if all.iter().all(|one| one.is_pass()) {
        Standing::Passed
    } else if all.iter().all(|one| matches!(one, Outcome::NotYet { .. })) {
        Standing::NotYet
    } else {
        Standing::Unsupported
    }
}

/// Whether a reject case waits although its program gets the refusal that it
/// wants.
fn already_refused(result: &CaseResult) -> bool {
    let answered = matches!(&result.check, Outcome::NotYet { answer, .. } if answer.is_pass());
    result.kind == Kind::Reject && answered
}

/// Why a case has no verdict: the detail of its outcome, for one that waits
/// the task alone.
fn reason(outcome: &OutcomeEntry) -> &str {
    let detail = outcome.detail.as_str();
    detail.split_once(';').map_or(detail, |(task, _)| task)
}

/// The part that a case is counted in ([`PartEntry`]).
fn part_of(case: &str) -> &str {
    let mut ends = case.match_indices('/').map(|(at, _)| at);
    let first = ends.next();
    let end = ends.next().or(first);
    end.map_or(case, |end| &case[..end])
}

impl Report {
    /// Builds the report of `suite` against `registry`, with the outcomes of
    /// `results` (one per case of `suite`, as [`crate::case::run_suite`]
    /// gives them) if the suite was run in `modes`.
    ///
    /// A case naming a rule that `registry` does not hold (possible only if
    /// the suite was loaded against another registry) becomes a case error.
    #[must_use]
    pub fn new(
        registry: &RuleRegistry,
        suite: &Suite,
        modes: ModeSet,
        results: Option<&[CaseResult]>,
    ) -> Report {
        let mut case_errors: Vec<CaseErrorEntry> = suite
            .errors
            .iter()
            .map(|e| CaseErrorEntry {
                case: e.case.clone(),
                message: e.message.clone(),
            })
            .collect();
        let by_id: BTreeMap<&str, &CaseResult> = results
            .unwrap_or_default()
            .iter()
            .map(|r| (r.case.as_str(), r))
            .collect();
        let mut cases = Vec::new();
        let mut static_cases = CheckSummary::default();
        let mut static_ids: BTreeSet<&str> = BTreeSet::new();
        let mut naming: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        let mut kept: BTreeSet<&str> = BTreeSet::new();
        for case in &suite.cases {
            let unknown: Vec<&str> = rules_named(case)
                .into_iter()
                .filter(|r| !registry.contains(r))
                .collect();
            if !unknown.is_empty() {
                case_errors.push(CaseErrorEntry {
                    case: case.id.clone(),
                    message: format!(
                        "names rules that spec/rules.json (spec {}) does not hold: {}",
                        registry.spec_sha256_short(),
                        unknown.join(", ")
                    ),
                });
                continue;
            }
            kept.insert(case.id.as_str());
            for r in &case.rules {
                naming.entry(r.as_str()).or_default().push(case.id.as_str());
            }
            if !case.executes() {
                static_ids.insert(case.id.as_str());
            }
            let result = by_id.get(case.id.as_str());
            if !case.executes() {
                static_cases.cases += 1;
                if let Some(r) = result {
                    match &r.check {
                        Outcome::Passed => static_cases.passed += 1,
                        Outcome::Failed(_) => static_cases.failed += 1,
                        Outcome::NeedUnavailable(_) => static_cases.need_unavailable += 1,
                        Outcome::Unsupported { .. } => static_cases.unsupported += 1,
                        Outcome::NotYet { .. } => {
                            static_cases.not_yet += 1;
                            static_cases.already_refused += usize::from(already_refused(r));
                        }
                        // A check is never mode-unavailable; counted with the
                        // driver's failures should a driver produce it.
                        Outcome::ModeUnavailable | Outcome::DriverFailed { .. } => {
                            static_cases.driver_failed += 1;
                        }
                    }
                }
            }
            cases.push(CaseEntry {
                id: case.id.clone(),
                kind: case.kind().name().to_owned(),
                executes: case.executes(),
                title: case.title.clone(),
                rules: case.rules.clone(),
                issues: case.issues.clone(),
                check: result.map(|r| OutcomeEntry::from(&r.check)),
                modes: result
                    .map(|r| {
                        r.modes
                            .iter()
                            .map(|m| ModeOutcomeEntry {
                                mode: m.mode.name().to_owned(),
                                outcome: OutcomeEntry::from(&m.outcome),
                            })
                            .collect()
                    })
                    .unwrap_or_default(),
                divergence: result
                    .and_then(|r| r.divergence.as_ref())
                    .map(|d| DivergenceEntry {
                        first: d.first.name().to_owned(),
                        second: d.second.name().to_owned(),
                        line: d.line,
                        offset: d.offset,
                        left: d.left.clone(),
                        right: d.right.clone(),
                    }),
            });
        }
        case_errors.sort_by(|a, b| a.case.cmp(&b.case).then_with(|| a.message.cmp(&b.message)));
        cases.sort_by(|a, b| a.id.cmp(&b.id));

        let executed = results.is_some();
        let summary: Vec<ModeSummary> = if executed {
            modes
                .iter()
                .map(|mode| {
                    let mut s = ModeSummary {
                        mode: mode.name().to_owned(),
                        ..ModeSummary::default()
                    };
                    // A case error has no outcome in the report, so it is not
                    // counted here either.
                    let kept_results = by_id
                        .iter()
                        .filter(|(id, _)| kept.contains(*id))
                        .map(|(_, r)| r);
                    for r in kept_results {
                        if let Some(o) = r.outcome_in(mode) {
                            s.applicable += 1;
                            match o {
                                Outcome::Passed if r.divergence.is_some() => s.diverged += 1,
                                Outcome::Passed => s.passed += 1,
                                Outcome::Failed(_) => s.failed += 1,
                                Outcome::ModeUnavailable => s.mode_unavailable += 1,
                                Outcome::NeedUnavailable(_) => s.need_unavailable += 1,
                                Outcome::Unsupported { .. } => s.unsupported += 1,
                                Outcome::DriverFailed { .. } => s.driver_failed += 1,
                                Outcome::NotYet { .. } => s.not_yet += 1,
                            }
                        }
                    }
                    s
                })
                .collect()
        } else {
            Vec::new()
        };

        let mut parts: BTreeMap<&str, PartEntry> = BTreeMap::new();
        for (id, result) in by_id.iter().filter(|(id, _)| kept.contains(*id)) {
            let part = parts.entry(part_of(id)).or_default();
            part.cases += 1;
            match standing(result) {
                Standing::Failed => part.failed += 1,
                Standing::Unsupported => part.unsupported += 1,
                Standing::NotYet => part.not_yet += 1,
                Standing::Passed => part.passed += 1,
            }
            part.already_refused += usize::from(already_refused(result));
        }
        let named = |(part, entry): (&str, PartEntry)| PartEntry {
            part: part.to_owned(),
            ..entry
        };
        let parts = parts.into_iter().map(named).collect();

        let rules: Vec<RuleEntry> = registry
            .rules()
            .iter()
            .map(|rule| {
                let named = naming.get(rule.id.as_str()).cloned().unwrap_or_default();
                let mut per_mode = BTreeMap::new();
                if executed {
                    for mode in modes.iter() {
                        let mut count = PassCount::default();
                        for id in &named {
                            if let Some(o) = by_id.get(id).and_then(|r| r.outcome_in(mode)) {
                                count.of += 1;
                                // A divergence fails the case in every mode.
                                let diverged =
                                    by_id.get(id).is_some_and(|r| r.divergence.is_some());
                                if o.is_pass() && !diverged {
                                    count.passed += 1;
                                }
                            }
                        }
                        per_mode.insert(mode.name().to_owned(), count);
                    }
                }
                RuleEntry {
                    id: rule.id.clone(),
                    section: rule.section.clone(),
                    kind: rule.kind.name().to_owned(),
                    cases: named.iter().map(|s| (*s).to_owned()).collect(),
                    modes: per_mode,
                }
            })
            .collect();

        // The rules are in section order, so each section is one run.
        let mut sections = Vec::new();
        for of_section in rules.chunk_by(|a, b| a.section == b.section) {
            let section = of_section[0].section.as_str();
            let case_set: BTreeSet<&str> = of_section
                .iter()
                .flat_map(|r| r.cases.iter().map(String::as_str))
                .collect();
            let mut passed = BTreeMap::new();
            let mut pass_rate = BTreeMap::new();
            let mut statics = PassCount::default();
            if executed {
                for mode in modes.iter() {
                    passed.insert(
                        mode.name().to_owned(),
                        of_section.iter().filter(|r| r.passed_in(mode)).count(),
                    );
                    let mut rate = PassCount::default();
                    for id in &case_set {
                        let Some(r) = by_id.get(id) else { continue };
                        if let Some(o) = r.outcome_in(mode) {
                            rate.of += 1;
                            if o.is_pass() && r.divergence.is_none() {
                                rate.passed += 1;
                            }
                        }
                    }
                    pass_rate.insert(mode.name().to_owned(), rate);
                }
                for id in case_set.iter().filter(|id| static_ids.contains(*id)) {
                    if let Some(r) = by_id.get(id) {
                        statics.of += 1;
                        if r.check.is_pass() {
                            statics.passed += 1;
                        }
                    }
                }
            }
            sections.push(SectionEntry {
                section: section.to_owned(),
                rules: of_section.len(),
                covered: of_section.iter().filter(|r| !r.cases.is_empty()).count(),
                cases: case_set.len(),
                static_cases: statics,
                passed,
                pass_rate,
            });
        }

        Report {
            format: REPORT_FORMAT,
            spec_sha256: registry.spec_sha256().to_owned(),
            executed,
            modes: modes.iter().map(|m| m.name().to_owned()).collect(),
            summary,
            static_cases,
            parts,
            case_errors,
            cases,
            sections,
            rules,
        }
    }

    /// Whether every case loaded and names only rules of the registry.
    #[must_use]
    pub fn valid(&self) -> bool {
        self.case_errors.is_empty()
    }

    /// Whether the suite conforms: it was run, it is [valid](Report::valid),
    /// it holds at least one case, every case has a result in at least one
    /// mode, every check and every (case, mode) result passed, and no case's
    /// modes diverged. "Mode unavailable", "need unavailable" and
    /// "unsupported" are not passes, and neither is a case that no mode of
    /// the run applied to, or a run of no case: what did not run shows
    /// nothing.
    #[must_use]
    pub fn passed(&self) -> bool {
        self.executed
            && self.valid()
            && !self.cases.is_empty()
            && self.cases.iter().all(|c| {
                c.check.as_ref().is_some_and(|o| o.outcome == "passed")
                    && !c.modes.is_empty()
                    && c.modes.iter().all(|m| m.outcome.outcome == "passed")
                    && c.divergence.is_none()
            })
    }

    /// Whether the suite conforms in `mode`: the run asked for `mode`, the
    /// suite is [valid](Report::valid), at least one case has a result in
    /// `mode`, and every case with a result in `mode` passed there (a case
    /// that does not execute, by its check) without a divergence between its
    /// modes. A case that names only other modes does not apply to `mode`
    /// and is not counted; a case that applies to `mode` when the driver
    /// does not offer it is "mode unavailable", which fails. This is the
    /// verdict of a run, or a CI job, of one mode. A case that does not
    /// execute has a result in every mode the run asked for, so for a suite
    /// of such cases alone this holds in every such mode, offered or not:
    /// they are decided by the front end, the same in every mode (§29.1). A
    /// gate that must show an execution in `mode` also requires a case with
    /// [`CaseEntry::executes`] and a result there.
    #[must_use]
    pub fn passed_in(&self, mode: Mode) -> bool {
        let name = mode.name();
        if !self.executed || !self.valid() || !self.modes.iter().any(|m| m == name) {
            return false;
        }
        let mut any = false;
        for c in &self.cases {
            if let Some(m) = c.modes.iter().find(|m| m.mode == name) {
                any = true;
                if m.outcome.outcome != "passed" || c.divergence.is_some() {
                    return false;
                }
            }
        }
        any
    }

    /// Whether nothing speaks against the implementation in any mode of the
    /// run: [`Report::holds_in`] each of them, and there is one.
    ///
    /// This is weaker than [`Report::passed`]. It is the verdict on a language
    /// that is being built: what waits for a stage, and what the driver cannot
    /// do yet, is counted and shown, and only what is there has to be right.
    #[must_use]
    pub fn holds(&self) -> bool {
        let mut modes = Mode::ALL.iter().filter(|one| self.asked(**one)).peekable();
        modes.peek().is_some() && modes.all(|&one| self.holds_in(one))
    }

    /// Whether nothing speaks against the implementation in `mode`: the run
    /// asked for the mode, the suite is [valid](Report::valid), no check and
    /// no run in the mode failed or broke the driver, no case diverged, and at
    /// least one case was executed there.
    ///
    /// A case is executed in a mode if the implementation gave an answer that
    /// a case could judge, whether it was judged or waits for a stage. The
    /// answer of a check is one in every mode (§29.1(1)). A mode in which
    /// everything is unavailable or unsupported does not hold, for it has
    /// shown nothing.
    #[must_use]
    pub fn holds_in(&self, mode: Mode) -> bool {
        let outcome_in = |one: &CaseEntry| {
            let mut modes = one.modes.iter();
            let found = modes.find(|one| one.mode == mode.name());
            found.map(|one| one.outcome.outcome.clone())
        };
        let failed = |outcome: &str| ["failed", "driver-failed"].contains(&outcome);
        self.executed
            && self.valid()
            && self.asked(mode)
            && self.cases.iter().all(|one| {
                let check = one.check.as_ref();
                check.is_some_and(|check| !failed(&check.outcome))
                    && !outcome_in(one).is_some_and(|outcome| failed(&outcome))
                    && one.divergence.is_none()
            })
            && self.executed_in(mode) > 0
    }

    /// How many cases were executed in a mode, as [`Report::holds_in`] counts
    /// them.
    #[must_use]
    pub fn executed_in(&self, mode: Mode) -> usize {
        let mut summary = self.summary.iter();
        let found = summary.find(|one| one.mode == mode.name());
        found.map_or(0, |one| {
            one.passed + one.diverged + one.failed + one.not_yet
        })
    }

    fn asked(&self, mode: Mode) -> bool {
        self.modes.iter().any(|one| one == mode.name())
    }

    /// The report as JSON, with a final newline.
    #[must_use]
    pub fn to_json(&self) -> String {
        let mut s = serde_json::to_string_pretty(self).expect("a report always serialises");
        s.push('\n');
        s
    }

    /// The report as text, for a terminal or a CI log.
    #[must_use]
    pub fn to_text(&self) -> String {
        let mut out = String::new();
        let covered = self.rules.iter().filter(|r| !r.cases.is_empty()).count();
        let _ = writeln!(
            out,
            "conformance report (spec {})",
            self.spec_sha256.get(..12).unwrap_or(&self.spec_sha256)
        );
        let _ = writeln!(
            out,
            "cases: {} loaded, {} with errors; rules: {} of {} have cases",
            self.cases.len(),
            self.case_errors.len(),
            covered,
            self.rules.len()
        );
        if self.executed {
            let _ = writeln!(out, "modes: {}", self.modes.join(", "));
            if self.cases.is_empty() {
                let _ = writeln!(out, "  no case ran: a run of no case passes nothing");
            }
            for s in &self.summary {
                let _ = writeln!(
                    out,
                    "  {:<9} {} run: {} passed, {} diverged, {} failed, {} mode unavailable, {} need unavailable, {} unsupported, {} driver failed, {} not yet",
                    s.mode,
                    s.applicable,
                    s.passed,
                    s.diverged,
                    s.failed,
                    s.mode_unavailable,
                    s.need_unavailable,
                    s.unsupported,
                    s.driver_failed,
                    s.not_yet
                );
            }
            let c = &self.static_cases;
            let _ = writeln!(
                out,
                "  static cases (decided by the check, in every mode): {} passed of {}, {} failed, {} need unavailable, {} unsupported, {} driver failed, {} not yet ({} already refused)",
                c.passed,
                c.cases,
                c.failed,
                c.need_unavailable,
                c.unsupported,
                c.driver_failed,
                c.not_yet,
                c.already_refused
            );
            let _ = writeln!(out, "parts:");
            for p in &self.parts {
                let _ = writeln!(
                    out,
                    "  {:<28} {:>4} cases: {:>4} passed, {:>4} not yet ({} already refused), {:>4} unsupported, {:>4} failed",
                    p.part,
                    p.cases,
                    p.passed,
                    p.not_yet,
                    p.already_refused,
                    p.unsupported,
                    p.failed
                );
            }
        } else {
            let _ = writeln!(
                out,
                "not executed: the cases were loaded and validated only"
            );
        }
        if !self.case_errors.is_empty() {
            let _ = writeln!(out, "\ncase errors:");
            for e in &self.case_errors {
                let _ = writeln!(out, "  {}: {}", e.case, e.message);
            }
        }
        let mut problems = Vec::new();
        let mut waiting: BTreeSet<(&str, &str, &str)> = BTreeSet::new();
        for c in &self.cases {
            if let Some(check) = &c.check
                && check.outcome != "passed"
                && c.modes.is_empty()
            {
                problems.push(format!(
                    "  {} [check]: {}: {}",
                    c.id, check.outcome, check.detail
                ));
            }
            if self.executed && c.modes.is_empty() {
                problems.push(if self.modes.is_empty() {
                    format!("  {}: not run: the run asked for no mode", c.id)
                } else {
                    format!(
                        "  {}: not run: it names none of the modes the run asked for ({})",
                        c.id,
                        self.modes.join(", ")
                    )
                });
            }
            // Modes that say the same share a line.
            for same in c.modes.chunk_by(|a, b| a.outcome == b.outcome) {
                let outcome = &same[0].outcome;
                match outcome.outcome.as_str() {
                    "passed" => {}
                    // There can be thousands of these, so they are counted.
                    "unsupported" | "need-unavailable" | "not-yet" => {
                        waiting.insert((&outcome.outcome, reason(outcome), &c.id));
                    }
                    _ => {
                        let modes: Vec<&str> = same.iter().map(|m| m.mode.as_str()).collect();
                        problems.push(format!(
                            "  {} [{}]: {}: {}",
                            c.id,
                            modes.join(", "),
                            outcome.outcome,
                            outcome.detail
                        ));
                    }
                }
            }
            if let Some(d) = &c.divergence {
                problems.push(format!(
                    "  {} [{} vs {}]: diverged at line {}, byte {}: {:?} vs {:?}",
                    c.id, d.first, d.second, d.line, d.offset, d.left, d.right
                ));
            }
        }
        if !problems.is_empty() {
            let _ = writeln!(out, "\nnot passed:");
            for p in problems {
                let _ = writeln!(out, "{p}");
            }
        }
        if !waiting.is_empty() {
            let _ = writeln!(out, "\nneither passed nor failed:");
            let waiting: Vec<_> = waiting.into_iter().collect();
            for same in waiting.chunk_by(|a, b| (a.0, a.1) == (b.0, b.1)) {
                let (outcome, reason, first) = same[0];
                let _ = writeln!(
                    out,
                    "  {outcome}: {reason}: {} cases, the first {first}",
                    same.len()
                );
            }
        }
        let _ = writeln!(
            out,
            "\nsections (rules covered/total, cases{}):",
            if self.executed {
                "; by mode: rules passed, cases passed/with a result; static cases passed/run"
            } else {
                ""
            }
        );
        for s in &self.sections {
            let mut line = format!(
                "  {:<6} {:>3}/{:<3} cases {:>3}",
                s.section, s.covered, s.rules, s.cases
            );
            for mode in Mode::ALL {
                if let Some(n) = s.passed.get(mode.name()) {
                    let _ = write!(line, "  {mode} {n}");
                    if let Some(rate) = s.pass_rate.get(mode.name()) {
                        let _ = write!(line, " {}/{}", rate.passed, rate.of);
                    }
                }
            }
            if self.executed && s.static_cases.of > 0 {
                let _ = write!(
                    line,
                    "  static {}/{}",
                    s.static_cases.passed, s.static_cases.of
                );
            }
            let _ = writeln!(out, "{line}");
        }
        let _ = writeln!(out, "\nrules with cases:");
        for r in self.rules.iter().filter(|r| !r.cases.is_empty()) {
            let _ = writeln!(out, "  {}: {}", r.id, r.cases.join(", "));
        }
        let _ = writeln!(out, "\nrules without cases:");
        let mut current: Option<&str> = None;
        let mut line = String::new();
        for r in self.rules.iter().filter(|r| r.cases.is_empty()) {
            if current != Some(r.section.as_str()) {
                if !line.is_empty() {
                    let _ = writeln!(out, "{line}");
                }
                current = Some(&r.section);
                line = format!("  {}:", r.section);
            }
            let _ = write!(line, " {}", r.id);
        }
        if !line.is_empty() {
            let _ = writeln!(out, "{line}");
        }
        out
    }
}
