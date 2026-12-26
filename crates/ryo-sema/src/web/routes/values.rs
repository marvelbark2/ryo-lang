//! What the values of options say while nothing is evaluated: the words `true`
//! and `false`, and the text of a host.

use super::flag;
use super::params::base;
use crate::hir::{Body, BodyOwner, ExprKind, LiteralKind, NameRef, Program};
use crate::ty::{DefId, SiteId, Ty};
use ryo_syntax::lex::{raw_string_value, string_value};

/// The value of an option that is on or off.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Switch {
    /// The word `true` or `false`.
    Word(bool),
    /// A `bool` that is known only when the program runs.
    Late,
    /// No `bool`, which has its report.
    Reported,
}

/// The body of a site. Every site of a program has one.
pub(super) fn body(program: &Program, site: SiteId) -> Option<&Body> {
    let id = program.body_of(BodyOwner::Site(site), &[])?;
    Some(program.body(id))
}

/// Whether the expression of a site was reported.
pub(super) fn is_reported(program: &Program, body: &Body) -> bool {
    let root = body.expr(body.root);
    matches!(root.kind, ExprKind::Error(_)) || base(&program.types, root.ty) == Ty::ERROR
}

pub(super) fn switch(program: &Program, site: SiteId) -> Switch {
    if let Some(word) = flag(program, site) {
        return Switch::Word(word);
    }
    match body(program, site) {
        Some(body)
            if !is_reported(program, body)
                && base(&program.types, body.expr(body.root).ty) == Ty::BOOL =>
        {
            Switch::Late
        }
        _ => Switch::Reported,
    }
}

/// What two routes with a `host` are compared by (§12.2(8)).
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(super) enum Host {
    /// This name, in small letters and without a port.
    Named(String),
    /// What this top-level `let` holds.
    Let(DefId),
    /// What the expression at this site yields when the program starts. Two
    /// routes have it in common if they have it from one group.
    Site(SiteId),
}

/// The host that a site says; `None` for a text that names none.
pub(super) fn host(program: &Program, site: SiteId) -> Option<Host> {
    let root = body(program, site).map(|body| &body.expr(body.root).kind);
    let text = match root {
        Some(ExprKind::Literal(literal)) => match literal.kind {
            LiteralKind::Str => string_value(&literal.text),
            LiteralKind::RawStr => raw_string_value(&literal.text),
            _ => return Some(Host::Site(site)),
        },
        Some(ExprKind::Name(NameRef::Let(def))) => return Some(Host::Let(*def)),
        _ => return Some(Host::Site(site)),
    };
    named(&text).map(Host::Named)
}

/// A host as the router compares it: a request may write it in capitals and
/// with a port. A `:` within the brackets of an address is a part of it.
fn named(text: &str) -> Option<String> {
    let behind = text.rfind(']').map_or(0, |at| at + 1);
    let port = text[behind..].rfind(':').map(|at| behind + at);
    let is_port = |at: &usize| text[at + 1..].bytes().all(|byte| byte.is_ascii_digit());
    let name = port.filter(is_port).map_or(text, |at| &text[..at]);
    (!name.is_empty()).then(|| name.to_ascii_lowercase())
}

/// The text of a literal as it is written, and nothing for any other
/// expression.
pub(super) fn text(program: &Program, site: SiteId) -> &str {
    match body(program, site).map(|body| &body.expr(body.root).kind) {
        Some(ExprKind::Literal(literal)) => &literal.text,
        _ => "",
    }
}

#[cfg(test)]
mod tests {
    use super::named;

    #[test]
    fn a_host_loses_its_port_and_its_capitals() {
        let cases = [
            ("a.example", Some("a.example")),
            ("A.Example", Some("a.example")),
            ("a.example:80", Some("a.example")),
            ("a.example:", Some("a.example")),
            ("a.example:http", Some("a.example:http")),
            ("a.example.", Some("a.example.")),
            ("[::1]", Some("[::1]")),
            ("[::1]:80", Some("[::1]")),
            ("[::A]:", Some("[::a]")),
            ("a:1:2", Some("a:1")),
            ("Ä.example", Some("Ä.example")),
            ("", None),
            (":", None),
            (":443", None),
        ];
        for (text, name) in cases {
            assert_eq!(named(text).as_deref(), name, "{text}");
        }
    }
}
