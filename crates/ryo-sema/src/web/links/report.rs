//! What is said about each link and each address that is wrong.

use super::address::Fault;
use super::nearest::Near;
use super::text::Written;
use crate::hir::{DefKind, Program, RoutePath, Segment, Verb};
use crate::web::results::shown;
use crate::web::routes::{Piece, Route};
use ryo_base::{Diagnostic, Span, codes};

/// How many characters of a path are shown.
const PATH: usize = 160;

/// A link that leads nowhere.
pub(super) struct Dead<'a> {
    pub(super) at: Span,
    pub(super) written: &'a Written<'a>,
    pub(super) pieces: &'a [Piece<'a>],
    /// The file below `/assets/` that it names, if it names one.
    pub(super) file: Option<&'a str>,
    /// Whether it stands in a test.
    pub(super) in_test: bool,
    /// Whether the program has a route at all.
    pub(super) has_routes: bool,
    /// The route that may be meant, if it was looked for.
    pub(super) near: Option<Near<'a>>,
}

pub(super) fn nowhere(program: &Program, dead: &Dead<'_>) -> Diagnostic {
    let path = with_holes(dead.written);
    let message = match dead.file {
        Some(_) => format!("neither an asset nor a route has the path `{path}`"),
        None => format!("no route has the path `{path}`"),
    };
    let mut report = Diagnostic::new(codes::RSP0008, dead.at, message);
    if let Some(near) = &dead.near {
        report.push_hint(format!("the nearest is {}", route(program, near.route)));
    }
    for reason in reasons(dead) {
        report.push_hint(reason);
    }
    if !dead.has_routes && dead.file.is_none() {
        report.push_hint("the program has no routes; declare one with this path");
    }
    if dead.in_test {
        report.push_hint(
            "a test that asks for an address without a route writes `Path.parse(…)` around the \
             text",
        );
    }
    report
}

/// What can be seen to be wrong.
fn reasons(dead: &Dead<'_>) -> Vec<String> {
    let mut reasons: Vec<String> = Vec::new();
    let has = |text: &str| dead.pieces.contains(&Piece::Literal(text));
    if has(".") || has("..") {
        reasons.push("`.` and `..` mean nothing in a path here: write out where it leads".into());
    }
    if has("") {
        reasons.push(match dead.pieces.last() {
            Some(Piece::Literal("")) => "there is a `/` too many at the end".into(),
            _ => "there are two `/` in a row".into(),
        });
    }
    if let Some(file) = dead.file.filter(|file| !file.is_empty()) {
        reasons.push(format!(
            "there is no file `{}` among the assets; the names have to agree in every letter, \
             capitals too",
            shown::name(file)
        ));
    }
    let Some(near) = &dead.near else {
        return reasons;
    };
    let piece = near.piece.map(|n| dead.pieces[n]);
    let segment = near.segment.map(|n| &near.route.path[n]);
    match (piece, segment) {
        (Some(Piece::Literal(own)), Some(crate::web::routes::Segment::Literal(text)))
            if own.to_lowercase() == text.to_lowercase() =>
        {
            reasons.push(format!(
                "capitals count in a path: the route has `{}`",
                shown::name(text)
            ))
        }
        (Some(Piece::Hole), Some(crate::web::routes::Segment::Literal(text))) => {
            reasons.push(format!(
                "a value in braces fits only where the route has a parameter, and here it has \
                 the word `{}`",
                shown::name(text)
            ));
        }
        _ => {}
    }
    reasons
}

/// The path of a literal, without the query and with `{…}` for each hole.
fn with_holes(written: &Written<'_>) -> String {
    let end = written.text.find('?').unwrap_or(written.text.len());
    let mut text = String::new();
    let mut from = 0;
    // What is behind these characters is not shown.
    let holes = written.holes.iter().take(PATH);
    for &hole in holes.take_while(|&&hole| hole <= end) {
        text.push_str(&written.text[from..hole]);
        text.push_str("{…}");
        from = hole;
    }
    text.push_str(&written.text[from..end]);
    shown::cut(text, PATH)
}

/// A route by its verb and its full path, as somebody would write it.
fn route(program: &Program, route: &Route) -> String {
    let verb = match route.verb {
        Verb::Get => "get",
        Verb::Post => "post",
        Verb::Put => "put",
        Verb::Patch => "patch",
        Verb::Delete => "delete",
        Verb::Ws => "ws",
    };
    let groups = route.groups.iter().chain([&route.def]);
    let paths = groups.filter_map(|&def| match &program.def(def).kind {
        DefKind::Group(group) => group.path.as_ref(),
        DefKind::Route(route) => Some(&route.path),
        _ => None,
    });
    let mut text = String::new();
    // Each segment has a character at least.
    for segment in paths.flat_map(|path: &RoutePath| &path.segments).take(PATH) {
        text.push('/');
        let name = |name: &crate::ty::Name| shown::name(program.types.text(name.symbol));
        match segment {
            Segment::Literal { text: own, .. } => text.push_str(&shown::name(own)),
            Segment::Param { name: own, field } => {
                text.push('{');
                text.push_str(&name(own));
                if let Some(field) = field {
                    text.push('.');
                    text.push_str(&name(field));
                }
                text.push('}');
            }
            Segment::Rest(own) => {
                text.push('{');
                text.push_str(&name(own));
                text.push_str("...}");
            }
        }
    }
    if text.is_empty() {
        text.push('/');
    }
    format!("{verb} `{}`", shown::cut(text, PATH))
}

/// An address that is none.
pub(super) fn address(at: Span, written: &Written<'_>, fault: Fault) -> Diagnostic {
    match fault {
        Fault::Scheme => {
            let message = "an address begins with `http://`, `https://`, `mailto:` or `tel:`";
            let report = Diagnostic::new(codes::RSP0009, at, message);
            let start = written.start();
            report.with_hint(if start.starts_with('/') {
                "a place in the program itself is a `Path`; `absolute(…)` makes an address of one"
            } else if start.is_empty() && !written.holes.is_empty() {
                "write the scheme and the host as text; for an address that is only known when \
                 the program runs there is `Url.parse(…)`"
            } else {
                "write the scheme in front, in small letters"
            })
        }
        Fault::Nothing(scheme) => {
            let message = format!("nothing stands behind `{scheme}`");
            let hint = match scheme {
                "mailto:" => "write whom it is for, as in `mailto:mail@example.com`",
                "tel:" => "write the number, as in `tel:+15550100`",
                _ => "write the host, as in `https://example.com/`",
            };
            Diagnostic::new(codes::RSP0010, at, message).with_hint(hint)
        }
        Fault::Host => {
            let message = "the host of this address has a value in it, so it could lead anywhere";
            Diagnostic::new(codes::RSP0011, at, message).with_hint(
                "write the host as text, with a `/` behind it before the first value; for an \
                 address that is only known when the program runs there is `Url.parse(…)`",
            )
        }
    }
}
