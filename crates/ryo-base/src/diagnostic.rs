//! Diagnostics.

use crate::{Applicability, Code, Fix, Severity, SourceDb, Span};
use std::cmp::Ordering;

/// A range related to a diagnostic, with a message saying how: "first
/// declared here", "this guard reads `user`".
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Related {
    /// The related range; it may be in another file.
    pub span: Span,
    /// How it relates, on one line.
    pub message: String,
}

impl Related {
    /// A related range with its message.
    #[must_use]
    pub fn new(span: Span, message: impl Into<String>) -> Related {
        Related {
            span,
            message: message.into(),
        }
    }
}

/// One finding of a check: the one shape every tool produces and consumes.
///
/// **Contents.** §29.1(2) requires a stable code, a severity (error or
/// warning), a primary source range and a message; plan ch. 4.3 adds related
/// ranges and optional edits. Accordingly a diagnostic holds:
///
/// - a [`Code`], which names the rule of the specification behind the
///   diagnostic ([`Diagnostic::rule`]) and fixes its [`Severity`], so the
///   severity is not stored separately and cannot contradict the registry;
/// - the primary [`Span`];
/// - the message, on one line, whose wording is implementation-defined
///   (§1.3); tests and conformance cases compare codes and rules, never
///   messages;
/// - [`Related`] ranges, each with its own message, possibly in other files;
/// - hints: further advice on one line each, shown as `= hint:` (the 0.1
///   look);
/// - [`Fix`]es: the rewrites the diagnostic offers, each a titled group of
///   edits, which `ryo fix` applies when [`crate::Applicability::Automatic`]
///   and the editor offers as quick fixes.
///
/// **Who uses what.** The parser and checker build diagnostics; the
/// conformance runner reads [`Diagnostic::rule`]; the editor server converts
/// spans with [`crate::LineIndex`] and turns fixes into code actions;
/// `ryo fix` applies automatic fixes with [`crate::SourceDb::apply_edits`];
/// the renderers of [`crate::render`] print them.
///
/// The fields are private and the type grows only by adding methods, so the
/// contract can be extended without breaking its users.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Diagnostic {
    code: Code,
    span: Span,
    message: String,
    related: Vec<Related>,
    hints: Vec<String>,
    fixes: Vec<Fix>,
}

impl Diagnostic {
    /// A diagnostic with `code` at `span`.
    #[must_use]
    pub fn new(code: Code, span: Span, message: impl Into<String>) -> Diagnostic {
        Diagnostic {
            code,
            span,
            message: message.into(),
            related: Vec::new(),
            hints: Vec::new(),
            fixes: Vec::new(),
        }
    }

    /// Adds a related range.
    #[must_use]
    pub fn with_related(mut self, span: Span, message: impl Into<String>) -> Diagnostic {
        self.related.push(Related::new(span, message));
        self
    }

    /// Adds a hint.
    #[must_use]
    pub fn with_hint(mut self, hint: impl Into<String>) -> Diagnostic {
        self.hints.push(hint.into());
        self
    }

    /// Adds a fix.
    #[must_use]
    pub fn with_fix(mut self, fix: Fix) -> Diagnostic {
        self.fixes.push(fix);
        self
    }

    /// Adds a related range in place.
    pub fn push_related(&mut self, related: Related) {
        self.related.push(related);
    }

    /// Adds a hint in place.
    pub fn push_hint(&mut self, hint: impl Into<String>) {
        self.hints.push(hint.into());
    }

    /// Adds a fix in place.
    pub fn push_fix(&mut self, fix: Fix) {
        self.fixes.push(fix);
    }

    /// The code.
    #[inline]
    #[must_use]
    pub fn code(&self) -> Code {
        self.code
    }

    /// The severity, which is the code's.
    #[inline]
    #[must_use]
    pub fn severity(&self) -> Severity {
        self.code.severity()
    }

    /// Whether the diagnostic rejects the program.
    #[inline]
    #[must_use]
    pub fn is_error(&self) -> bool {
        self.severity() == Severity::Error
    }

    /// The identifier of the rule of the specification behind the
    /// diagnostic, from its code.
    #[inline]
    #[must_use]
    pub fn rule(&self) -> &'static str {
        self.code.rule()
    }

    /// The primary range.
    #[inline]
    #[must_use]
    pub fn span(&self) -> Span {
        self.span
    }

    /// The message.
    #[inline]
    #[must_use]
    pub fn message(&self) -> &str {
        &self.message
    }

    /// The related ranges, in the order they were added.
    #[inline]
    #[must_use]
    pub fn related(&self) -> &[Related] {
        &self.related
    }

    /// The hints, in the order they were added.
    #[inline]
    #[must_use]
    pub fn hints(&self) -> &[String] {
        &self.hints
    }

    /// The fixes, in the order they were added.
    #[inline]
    #[must_use]
    pub fn fixes(&self) -> &[Fix] {
        &self.fixes
    }
}

/// Sorts diagnostics into the order every tool reports them in: by the name
/// of the primary span's file, then by its start and end, then by code, then
/// by message. Ties are broken by the rest of the content, compared
/// element by element: the related ranges (span as above, then message),
/// then the hints, then the fixes (title, automatic before manual, then the
/// edits: span as above, then replacement). A span in a file that is not in
/// `db` comes after every span in a file that is, ordered by id.
///
/// So the order is total over what a diagnostic holds: two diagnostics that
/// compare equal have the same content, and the result never depends on the
/// order of discovery (passes may run in parallel). The tie-breaks cost
/// nothing unless the first four keys are equal.
pub fn sort_diagnostics(diagnostics: &mut [Diagnostic], db: &SourceDb) {
    diagnostics.sort_by(|a, b| {
        cmp_span(db, a.span, b.span)
            .then(a.code.cmp(&b.code))
            .then_with(|| a.message.cmp(&b.message))
            .then_with(|| {
                cmp_slices(&a.related, &b.related, |x, y| {
                    cmp_span(db, x.span, y.span).then_with(|| x.message.cmp(&y.message))
                })
            })
            .then_with(|| a.hints.cmp(&b.hints))
            .then_with(|| cmp_slices(&a.fixes, &b.fixes, |x, y| cmp_fix(db, x, y)))
    });
}

/// Orders spans by file name (files not in `db` last, by id), then range.
/// Names are unique in a database, so equal names mean the same file.
fn cmp_span(db: &SourceDb, a: Span, b: Span) -> Ordering {
    let name = |s: Span| db.get(s.file).map(|f| f.name());
    let by_file = match (name(a), name(b)) {
        (Some(x), Some(y)) => x.cmp(y),
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => a.file.cmp(&b.file),
    };
    by_file.then(a.range.cmp(&b.range))
}

/// Orders fixes by title, then applicability (automatic first), then edits.
fn cmp_fix(db: &SourceDb, a: &Fix, b: &Fix) -> Ordering {
    let rank = |fix: &Fix| match fix.applicability {
        Applicability::Automatic => 0u8,
        Applicability::Manual => 1,
    };
    a.title
        .cmp(&b.title)
        .then(rank(a).cmp(&rank(b)))
        .then_with(|| {
            cmp_slices(&a.edits, &b.edits, |x, y| {
                cmp_span(db, x.span, y.span).then_with(|| x.replacement.cmp(&y.replacement))
            })
        })
}

/// Compares two slices lexicographically with `cmp`; a prefix comes first.
fn cmp_slices<T>(a: &[T], b: &[T], mut cmp: impl FnMut(&T, &T) -> Ordering) -> Ordering {
    for (x, y) in a.iter().zip(b) {
        match cmp(x, y) {
            Ordering::Equal => {}
            unequal => return unequal,
        }
    }
    a.len().cmp(&b.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Edit, TextRange, codes};

    #[test]
    fn builder_and_accessors() {
        let mut db = SourceDb::new();
        let a = db.add("a.ryo", "let x = 1\n").unwrap();
        let span = Span::new(a, TextRange::new(4, 5));
        let mut d = Diagnostic::new(codes::SRC0001, span, "m")
            .with_related(Span::empty(a, 0), "r")
            .with_hint("h")
            .with_fix(Fix::automatic("f", vec![Edit::replace(span, "y")]));
        d.push_hint("h2");
        d.push_related(Related::new(span, "r2"));
        d.push_fix(Fix::manual("g", vec![]));
        assert_eq!(d.code(), codes::SRC0001);
        assert_eq!(d.severity(), Severity::Error);
        assert!(d.is_error());
        assert_eq!(d.rule(), "R-2.1-1");
        assert_eq!(d.span(), span);
        assert_eq!(d.message(), "m");
        assert_eq!(d.related().len(), 2);
        assert_eq!(d.related()[0].message, "r");
        assert_eq!(d.hints(), ["h", "h2"]);
        assert_eq!(d.fixes().len(), 2);
        assert_eq!(d.fixes()[0].title, "f");
    }

    #[test]
    fn sorting_is_by_file_name_then_position_then_code() {
        let mut db = SourceDb::new();
        let z = db.add("z.ryo", "0123456789").unwrap();
        let a = db.add("a.ryo", "0123456789").unwrap();
        let at = |file, s, e| Span::new(file, TextRange::new(s, e));
        let mut ds = vec![
            Diagnostic::new(codes::SRC0001, at(z, 0, 1), "z"),
            Diagnostic::new(codes::SRC0002, at(a, 3, 4), "a2"),
            Diagnostic::new(codes::SRC0001, at(a, 3, 4), "a1b"),
            Diagnostic::new(codes::SRC0001, at(a, 3, 4), "a1a"),
            Diagnostic::new(codes::SRC0001, at(a, 3, 5), "a3"),
            Diagnostic::new(codes::SRC0001, at(a, 0, 9), "a0"),
        ];
        sort_diagnostics(&mut ds, &db);
        let order: Vec<&str> = ds.iter().map(Diagnostic::message).collect();
        assert_eq!(order, ["a0", "a1a", "a1b", "a2", "a3", "z"]);
    }

    #[test]
    fn ties_are_broken_by_related_ranges_hints_and_fixes() {
        let mut db = SourceDb::new();
        // Added in the opposite order of their names, so that ordering by id
        // and ordering by name differ.
        let b = db.add("b.ryo", "0123456789").unwrap();
        let a = db.add("a.ryo", "0123456789").unwrap();
        let at = |file, s, e| Span::new(file, TextRange::new(s, e));
        let base = || Diagnostic::new(codes::SRC0001, at(a, 0, 1), "same");
        let fix = |title: &str, edits| Fix::automatic(title, edits);
        // In the expected order. All share code, span and message; related
        // ranges are compared first, so every diagnostic without one comes
        // first, ordered by hints and then by fixes. A shorter list that is a
        // prefix of a longer one comes first.
        let expected = vec![
            base(),
            // Fixes: title, then automatic before manual, then edits (by file
            // name, so b.ryo after a.ryo although it has the lower id).
            base().with_fix(fix("f", vec![])),
            base().with_fix(fix("f", vec![Edit::insert(a, 5, "x")])),
            base().with_fix(fix("f", vec![Edit::insert(a, 5, "y")])),
            base().with_fix(fix("f", vec![Edit::insert(b, 0, "x")])),
            base().with_fix(Fix::manual("f", vec![])),
            base().with_fix(fix("g", vec![])),
            // Hints.
            base().with_hint("h1"),
            base().with_hint("h2"),
            base().with_hint("h2").with_hint("h3"),
            // Related ranges: span, then message.
            base().with_related(at(a, 2, 3), "r"),
            base().with_related(at(a, 2, 3), "s"),
            base().with_related(at(b, 0, 1), "r"),
            base()
                .with_related(at(b, 0, 1), "r")
                .with_related(at(a, 0, 0), "r"),
        ];
        // Every rotation and the reversal sort to the same order.
        let mut inputs = vec![expected.iter().rev().cloned().collect::<Vec<_>>()];
        for k in 0..expected.len() {
            let mut rotated = expected.clone();
            rotated.rotate_left(k);
            inputs.push(rotated);
        }
        for mut input in inputs {
            sort_diagnostics(&mut input, &db);
            assert_eq!(input, expected);
        }
    }
}
