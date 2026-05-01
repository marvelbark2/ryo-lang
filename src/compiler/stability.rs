//! Language / stdlib stability surface — roadmap items #73, #74, #76.
//!
//! This module is the single place that describes which parts of the
//! language are **stable** (frozen), **deprecated** (still work but warn),
//! or **experimental** (require an opt-in to use).
//!
//! ## How it plugs in
//!
//! *   The resolver emits a [`Diagnostic`] when it sees a deprecated
//!     construct.  The main binary prints the diagnostic with its
//!     [`DiagnosticCode`], so users can silence specific warnings, and
//!     tooling can parse them.
//! *   Experimental features are declared in the `EXPERIMENTAL_FEATURES`
//!     table below.  A program that tries to use an experimental feature
//!     without opting in fails to compile; the user opts in with either
//!     `RYO_UNSTABLE=feature1,feature2` or `--allow-unstable feature1`.
//! *   Deprecation removals carry a version window (`since` →
//!     `remove_in`).  The policy is documented in
//!     `spec/stability/73-deprecation-policy.md`.
//!
//! Keeping all of this in one module means a reviewer can read the
//! compatibility contract in a single place, and `git log
//! src/compiler/stability.rs` is a full audit trail of every
//! language-level stability decision.

use std::collections::HashSet;

use crate::core::span::Span;

/// Unique, stable identifier for a diagnostic.  These codes appear in
/// compiler output (e.g. `W-STAB-001`) and must not be renumbered.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DiagnosticCode {
    /// The user wrote a construct that is scheduled for removal.
    DeprecatedSyntax,
    /// The user wrote a construct that still works, but whose
    /// semantics will change in a future release.
    SoftChange,
    /// The user tried to use an experimental feature without opting in.
    ExperimentalFeatureNotEnabled,
    /// The user enabled an experimental feature that has since
    /// stabilized — the gate is no longer needed.
    RedundantFeatureGate,
}

impl DiagnosticCode {
    /// Stable, machine-readable ID (used in tooling and `#[allow(...)]`
    /// suppressions once those land).
    pub fn id(self) -> &'static str {
        match self {
            DiagnosticCode::DeprecatedSyntax => "W-STAB-001",
            DiagnosticCode::SoftChange => "W-STAB-002",
            DiagnosticCode::ExperimentalFeatureNotEnabled => "E-STAB-003",
            DiagnosticCode::RedundantFeatureGate => "W-STAB-004",
        }
    }

    pub fn is_error(self) -> bool {
        matches!(self, DiagnosticCode::ExperimentalFeatureNotEnabled)
    }
}

/// A stability-related diagnostic produced during compilation.
#[derive(Debug, Clone)]
pub struct Diagnostic {
    pub code: DiagnosticCode,
    pub span: Span,
    pub message: String,
    /// Actionable next step the user can take to silence the warning
    /// or migrate their code.
    pub hint: Option<String>,
}

impl Diagnostic {
    pub fn format(&self) -> String {
        let label = if self.code.is_error() { "error" } else { "warning" };
        let mut out = format!(
            "{label} [{code}] at {start}..{end}: {msg}",
            label = label,
            code = self.code.id(),
            start = self.span.start,
            end = self.span.end,
            msg = self.message,
        );
        if let Some(hint) = &self.hint {
            out.push_str(&format!("\n  help: {hint}"));
        }
        out
    }
}

/// Descriptor for a single experimental language / stdlib feature.
#[derive(Debug, Clone, Copy)]
pub struct Feature {
    /// User-visible name, matched against `RYO_UNSTABLE` and `--allow-unstable`.
    pub name: &'static str,
    /// First release in which the gate was added.
    pub since: &'static str,
    /// Short, one-line summary for `ryo features` output.
    pub summary: &'static str,
    /// Tracking issue or design doc the feature is pinned to.
    pub tracking: &'static str,
}

/// Registry of known experimental features.  Adding a feature here is a
/// *compatibility decision* — it means the surface is intentionally
/// unstable and will ship behind a gate until stabilized.
///
/// When a feature stabilizes, keep the entry with an empty `name` so
/// existing `RYO_UNSTABLE=foo` configurations emit `RedundantFeatureGate`
/// instead of silently breaking.
pub const EXPERIMENTAL_FEATURES: &[Feature] = &[
    Feature {
        name: "distributed_rate_limit",
        since: "0.1.0",
        summary: "Cross-node token-bucket rate limiter backed by Redis.",
        tracking: "spec/stability/77-language-spec.md#experimental",
    },
    Feature {
        name: "otel_tracing",
        since: "0.1.0",
        summary: "OpenTelemetry-style span emission from routes and middleware.",
        tracking: "docs/14-telemetry.md#experimental",
    },
    Feature {
        name: "tls_inproc",
        since: "0.1.0",
        summary: "In-process TLS termination via rustls (roadmap #11).",
        tracking: "roadmap/before_prod.md#11",
    },
];

/// Features that *have* stabilized.  A program that still carries
/// `RYO_UNSTABLE=<name>` for one of these gets a non-fatal
/// `RedundantFeatureGate` warning.
pub const STABILIZED_FEATURES: &[&str] = &[];

/// A single request's view of which experimental features the caller has
/// opted into.  Constructed once at program entry and plumbed through
/// the resolver.
#[derive(Debug, Clone, Default)]
pub struct FeatureGate {
    enabled: HashSet<String>,
}

impl FeatureGate {
    pub fn new() -> Self {
        Self::default()
    }

    /// Build a gate from the `RYO_UNSTABLE` environment variable
    /// (comma-separated feature names).
    pub fn from_env() -> Self {
        let raw = std::env::var("RYO_UNSTABLE").unwrap_or_default();
        Self::from_csv(&raw)
    }

    /// Build a gate from a comma-separated string.  Whitespace and
    /// empty tokens are ignored.
    pub fn from_csv(s: &str) -> Self {
        let mut gate = Self::default();
        for tok in s.split(',') {
            let name = tok.trim();
            if !name.is_empty() {
                gate.enable(name);
            }
        }
        gate
    }

    pub fn enable(&mut self, name: &str) {
        self.enabled.insert(name.to_string());
    }

    pub fn is_enabled(&self, name: &str) -> bool {
        self.enabled.contains(name)
    }

    /// Iterate every gate the caller opted in to.
    pub fn iter_enabled(&self) -> impl Iterator<Item = &str> {
        self.enabled.iter().map(|s| s.as_str())
    }

    /// Return a diagnostic for each enabled feature that has since
    /// stabilized — the user can safely delete the gate.
    pub fn redundant_gates(&self, span: Span) -> Vec<Diagnostic> {
        self.iter_enabled()
            .filter(|name| STABILIZED_FEATURES.contains(name))
            .map(|name| Diagnostic {
                code: DiagnosticCode::RedundantFeatureGate,
                span,
                message: format!(
                    "feature '{name}' has stabilized; remove it from RYO_UNSTABLE"
                ),
                hint: Some(
                    "see `spec/stability/73-deprecation-policy.md` for the \
                     stabilization schedule"
                        .into(),
                ),
            })
            .collect()
    }
}

/// Look up an experimental feature by name.
pub fn feature(name: &str) -> Option<&'static Feature> {
    EXPERIMENTAL_FEATURES.iter().find(|f| f.name == name)
}

/// If `name` is an experimental feature, require that `gate` enables it.
/// Returns the diagnostic to raise when the gate is missing.
pub fn require_feature(
    name: &str,
    span: Span,
    gate: &FeatureGate,
) -> Option<Diagnostic> {
    let feat = feature(name)?;
    if gate.is_enabled(name) {
        return None;
    }
    Some(Diagnostic {
        code: DiagnosticCode::ExperimentalFeatureNotEnabled,
        span,
        message: format!(
            "feature '{name}' is experimental and not enabled for this compilation"
        ),
        hint: Some(format!(
            "set RYO_UNSTABLE={name} or pass --allow-unstable {name}. \
             Summary: {summary} (tracking: {tracking})",
            summary = feat.summary,
            tracking = feat.tracking,
        )),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span() -> Span {
        Span { start: 0, end: 1 }
    }

    #[test]
    fn feature_gate_parses_env_csv() {
        let gate = FeatureGate::from_csv("  tls_inproc, , otel_tracing ");
        assert!(gate.is_enabled("tls_inproc"));
        assert!(gate.is_enabled("otel_tracing"));
        assert!(!gate.is_enabled("nope"));
    }

    #[test]
    fn require_feature_accepts_enabled_gate() {
        let mut gate = FeatureGate::default();
        gate.enable("tls_inproc");
        assert!(require_feature("tls_inproc", span(), &gate).is_none());
    }

    #[test]
    fn require_feature_flags_missing_gate() {
        let gate = FeatureGate::default();
        let d = require_feature("tls_inproc", span(), &gate).expect("expected diagnostic");
        assert_eq!(d.code, DiagnosticCode::ExperimentalFeatureNotEnabled);
        assert!(d.code.is_error());
    }

    #[test]
    fn unknown_feature_names_are_not_gated() {
        // Names that are not in EXPERIMENTAL_FEATURES should silently pass
        // through — the caller only asks "is this experimental and
        // disabled?"; unknown names are assumed stable.
        let gate = FeatureGate::default();
        assert!(require_feature("nonexistent_feature", span(), &gate).is_none());
    }

    #[test]
    fn diagnostic_format_includes_code_and_span() {
        let d = Diagnostic {
            code: DiagnosticCode::DeprecatedSyntax,
            span: Span { start: 10, end: 20 },
            message: "old form".into(),
            hint: Some("use new form".into()),
        };
        let out = d.format();
        assert!(out.contains("W-STAB-001"));
        assert!(out.contains("10..20"));
        assert!(out.contains("old form"));
        assert!(out.contains("help: use new form"));
    }

    #[test]
    fn experimental_codes_are_errors_and_warnings_are_not() {
        assert!(DiagnosticCode::ExperimentalFeatureNotEnabled.is_error());
        assert!(!DiagnosticCode::DeprecatedSyntax.is_error());
        assert!(!DiagnosticCode::SoftChange.is_error());
        assert!(!DiagnosticCode::RedundantFeatureGate.is_error());
    }
}
