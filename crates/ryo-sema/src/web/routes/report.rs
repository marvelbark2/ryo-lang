//! What is said about each mistake in a header.

use super::{MAX_SEGMENTS, RouteOption};
use crate::hir::Verb;
use ryo_base::{Diagnostic, Span, codes};

/// Where a mistake in a parameter is said. That of a function stands in its
/// own header, and the route that names the function is what is wrong.
#[derive(Debug, Clone, Copy)]
pub(super) enum Place {
    /// In the header of the route.
    Own(Span),
    /// The name behind `=>`, and the parameter.
    Handler(Span, Span),
}

impl Place {
    pub(super) const fn span(self) -> Span {
        match self {
            Place::Own(span) | Place::Handler(span, _) => span,
        }
    }

    fn put(self, report: Diagnostic) -> Diagnostic {
        match self {
            Place::Own(_) => report,
            Place::Handler(_, param) => {
                report.with_related(param, "the parameter is declared here")
            }
        }
    }
}

// ── Paths ──────────────────────────────────────────────────────────────────

pub(super) fn group_param(at: Span, name: &str) -> Diagnostic {
    let message = format!("the path of a group cannot have the parameter `{name}`");
    Diagnostic::new(codes::RTE0001, at, message)
        .with_hint("write it in the paths of the routes in the group, each of which declares it")
}

/// `what` is the route or the group that has the segment.
pub(super) fn too_many_segments(at: Span, what: &str) -> Diagnostic {
    let message = format!(
        "the full path of this {what} has more than {MAX_SEGMENTS} segments, and here is the first \
         that is too many"
    );
    Diagnostic::new(codes::RTE0031, at, message).with_hint(
        "the segments of the groups around it count too; `{rest...}` at the end of the path of a \
         route takes any number of segments",
    )
}

pub(super) fn not_last(at: Span, name: &str) -> Diagnostic {
    let message = format!("something follows `{{{name}...}}`, which takes the whole rest");
    Diagnostic::new(codes::RTE0002, at, message).with_hint(format!(
        "put it at the end, or write `{{{name}}}` for a single segment"
    ))
}

pub(super) fn rest_type(at: Place, name: &str, ty: &str) -> Diagnostic {
    let message = format!("`{name}` is the rest of the path, which is a text and no `{ty}`");
    let report = Diagnostic::new(codes::RTE0003, at.span(), message);
    at.put(report.with_hint(format!("declare it as `{name}: str`")))
}

pub(super) fn no_param(at: Span, name: &str) -> Diagnostic {
    let message = format!("the path names `{name}`, and the route has no such parameter");
    Diagnostic::new(codes::RTE0004, at, message).with_hint(format!(
        "declare `{name}` with its type behind the path, or write the segment without braces"
    ))
}

pub(super) fn name_twice(at: Span, name: &str, first: Span) -> Diagnostic {
    let message = format!("the path names `{name}` twice");
    Diagnostic::new(codes::RTE0005, at, message)
        .with_related(first, "the first time")
        .with_hint("give each segment a parameter of its own")
}

/// `has_names` says whether there are parameters in the path, so that the two
/// may look different.
pub(super) fn same_route(at: Span, first: Span, has_names: bool) -> Diagnostic {
    let message = "another route has this method, host and path already";
    let hint = match has_names {
        false => "no request could tell them apart: change the path or remove one of them",
        true => {
            "no request could tell them apart, for the names in braces do not count: change the \
             path or remove one of them"
        }
    };
    Diagnostic::new(codes::RTE0006, at, message)
        .with_related(first, "the other route")
        .with_hint(hint)
}

pub(super) fn below_assets(at: Span) -> Diagnostic {
    let message = "everything below `/assets/` is a file of the program and no route";
    Diagnostic::new(codes::RTE0030, at, message).with_hint("let the path begin with another word")
}

// ── Parameters ─────────────────────────────────────────────────────────────

pub(super) fn path_type(at: Place, name: &str, ty: &str) -> Diagnostic {
    let message = format!("no segment of a path can be read as `{name}: {ty}`");
    let report = Diagnostic::new(codes::RTE0007, at.span(), message);
    at.put(report.with_hint(
        "a segment is a `str`, `int`, `date`, `id<T>`, a refinement of one, an enum without \
         payloads, or a row; it is always there, so nothing with a `?` fits",
    ))
}

pub(super) fn field_of_no_row(at: Span, name: &str, field: &str) -> Diagnostic {
    let message = format!("`{name}` is no row, so no `{field}` of it can be looked for");
    Diagnostic::new(codes::RTE0008, at, message).with_hint(format!(
        "write `{{{name}}}`, or give `{name}` the type of a table"
    ))
}

pub(super) fn field_not_unique(at: Span, name: &str, field: &str, table: &str) -> Diagnostic {
    let message = format!("`{field}` is no column of `{table}` that is `unique` by itself");
    Diagnostic::new(codes::RTE0008, at, message).with_hint(format!(
        "write `{{{name}}}` to look for the key, or declare the column `unique`"
    ))
}

pub(super) fn scope_of_no_row(at: Place, name: &str, ty: &str) -> Diagnostic {
    let message = format!("`in` stands behind `{name}: {ty}`, which is no row");
    let report = Diagnostic::new(codes::RTE0009, at.span(), message);
    at.put(report.with_hint("only a row can be looked for in a query; leave the `in` out"))
}

pub(super) fn scope_and_default(at: Place, name: &str) -> Diagnostic {
    let message = format!("`{name}` has both an `in` and a default");
    let report = Diagnostic::new(codes::RTE0010, at.span(), message);
    at.put(report.with_hint(format!(
        "leave one of them out; with a `?` behind its type `{name}` may be absent"
    )))
}

pub(super) fn scope_reads(at: Span, name: &str, read: &str, first: Span) -> Diagnostic {
    let message = format!("the row `{name}` is looked for before `{read}` is known");
    Diagnostic::new(codes::RTE0011, at, message)
        .with_related(first, format!("`{read}` is read later"))
        .with_hint("behind `in` stand parameters of the path, rows, and contexts")
}

pub(super) fn no_socket(at: Span) -> Diagnostic {
    let message = "this `ws` has no parameter for its connection";
    Diagnostic::new(codes::RTE0012, at, message)
        .with_hint("declare one, as in `(conn: Socket<str, str>)`")
}

pub(super) fn socket_elsewhere(at: Place, name: &str, verb: &str) -> Diagnostic {
    let message = format!("`{name}` is a connection, which a `{verb}` does not open");
    let report = Diagnostic::new(codes::RTE0012, at.span(), message);
    at.put(report.with_hint("write `ws` in place of the method"))
}

pub(super) fn second_socket(at: Place, name: &str) -> Diagnostic {
    let message = format!("`{name}` is a second connection, and a `ws` has one");
    at.put(Diagnostic::new(codes::RTE0012, at.span(), message).with_hint("leave one of them out"))
}

pub(super) fn maybe_socket(at: Place, name: &str) -> Diagnostic {
    let message = format!("the connection `{name}` is never absent");
    at.put(Diagnostic::new(codes::RTE0012, at.span(), message).with_hint("leave the `?` out"))
}

pub(super) fn second_record(at: Place, name: &str) -> Diagnostic {
    let message = format!("`{name}` is a second record, and a request gives one");
    let report = Diagnostic::new(codes::RTE0013, at.span(), message);
    at.put(report.with_hint("put the fields of both into one record type"))
}

/// What to do with a body where a request has none.
const NEEDS_BODY: &str = "take it in a `post`, `put`, `patch` or `delete`";

/// `route` is the route in words, such as "a `ws`".
pub(super) fn raw_without_body(at: Place, name: &str, route: &str) -> Diagnostic {
    let message =
        format!("`{name}` is the body as it arrives, but {route} is asked without a body");
    let report = Diagnostic::new(codes::RTE0014, at.span(), message);
    at.put(report.with_hint(NEEDS_BODY))
}

/// `route` is the route in words, such as "a `ws`".
pub(super) fn json_without_body(at: Place, name: &str, route: &str) -> Diagnostic {
    let message = format!("`{name}` is a body in JSON, but {route} is asked without a body");
    let report = Diagnostic::new(codes::RTE0015, at.span(), message);
    at.put(report.with_hint(NEEDS_BODY))
}

pub(super) fn second_json(at: Place, name: &str) -> Diagnostic {
    let message = format!("`{name}` is a second `json`, and a request has one body");
    at.put(Diagnostic::new(codes::RTE0015, at.span(), message).with_hint("leave one of them out"))
}

/// `in_body` says whether the record is read from the body, too, and not from
/// the query string.
pub(super) fn json_beside_record(at: Place, name: &str, in_body: bool) -> Diagnostic {
    let (message, hint) = match in_body {
        true => (
            format!("`{name}` is the body, which the record of this route is made of"),
            "leave one out; a record can have a field of the type `json`",
        ),
        false => (
            format!(
                "`{name}` is the body in JSON, and no record can stand beside it, not even one \
                 from the query string"
            ),
            "leave one out; beside a `json`, declare each key of the query string by itself",
        ),
    };
    at.put(Diagnostic::new(codes::RTE0015, at.span(), message).with_hint(hint))
}

pub(super) fn second_raw(at: Place, name: &str) -> Diagnostic {
    let message = format!("`{name}` is a second stream of the body, which arrives once");
    at.put(Diagnostic::new(codes::RTE0016, at.span(), message).with_hint("leave one of them out"))
}

/// `other` is what is read from the body, too.
pub(super) fn raw_beside(at: Place, name: &str, other: &str) -> Diagnostic {
    let message = format!("`{name}` is the body as it arrives, and {other} of this route needs it");
    let report = Diagnostic::new(codes::RTE0016, at.span(), message);
    at.put(report.with_hint("leave one of them out"))
}

/// The record is read from the query string.
pub(super) fn raw_beside_query(at: Place, name: &str) -> Diagnostic {
    let message = format!(
        "`{name}` is the body as it arrives, and no record can stand beside it, not even one \
         from the query string"
    );
    let report = Diagnostic::new(codes::RTE0016, at.span(), message);
    at.put(report.with_hint(
        "leave one out; beside a stream, declare each key of the query string by itself",
    ))
}

pub(super) fn raw_in_transaction(at: Place, name: &str) -> Diagnostic {
    let message = format!(
        "`{name}` is the body as it arrives, which is gone if the transaction has to run again"
    );
    let report = Diagnostic::new(codes::RTE0016, at.span(), message);
    at.put(report.with_hint("write `with { transaction: false }`"))
}

/// What to write in place of a type that no request can give.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum WayOut {
    /// The type without its `?`.
    Present,
    /// The key of the row.
    Id,
    /// A record that has it, from a body.
    Record,
    /// The type by itself, and not a part of another.
    Alone,
    /// What the value can be made from.
    Data,
}

impl WayOut {
    const fn hint(self) -> &'static str {
        match self {
            WayOut::Present => "leave the `?` out: it is never absent",
            WayOut::Id => {
                "only a parameter itself can be a row; write the `id<T>` of its table here"
            }
            WayOut::Record => {
                "a file is a field of a record that a `post`, `put`, `patch` or `delete` takes"
            }
            WayOut::Alone => "only a parameter itself can have this type, and no part of one",
            WayOut::Data => {
                "a request brings data: texts, numbers, `id<T>`, and lists, maps and records of \
                 them; take those, and make the value of them in the route"
            }
        }
    }
}

/// `inner` is the type that is the cause, if it is not the whole.
pub(super) fn no_input(
    at: Place,
    name: &str,
    ty: &str,
    inner: Option<&str>,
    way_out: WayOut,
) -> Diagnostic {
    let message = match inner {
        None => format!("no request can give `{name}` a value of the type `{ty}`"),
        Some(inner) => format!(
            "no request can give `{name}: {ty}` a value, for there is `{inner}` in its type"
        ),
    };
    at.put(Diagnostic::new(codes::RTE0017, at.span(), message).with_hint(way_out.hint()))
}

// ── Options ────────────────────────────────────────────────────────────────

pub(super) fn unknown_option(at: Span, name: &str, what: &str) -> Diagnostic {
    let message = format!("{what} has no option `{name}`");
    Diagnostic::new(codes::RTE0018, at, message).with_hint(
        "there are `public`, `safe`, `transaction`, `isolation`, `timeout`, `max_body`, \
         `rate_limit`, `idempotent`, `cors`, `cache`, `invalid`, `error_page`, `use` and `host`",
    )
}

/// Why a `ws` says nothing of its transactions.
const TURNS: &str = "leave it out; each turn of a connection has a transaction of its own";

/// An option on something that cannot have it: `what` is "a group", or the
/// route in words. `verb` is that of the route.
///
/// A `ws` writes like a route that has these options, and yet has none of them
/// (§16.4(11), §19.2). So the hint is another.
pub(super) fn misplaced(
    at: Span,
    option: RouteOption,
    what: &str,
    verb: Option<Verb>,
) -> Option<Diagnostic> {
    let is_ws = verb == Some(Verb::Ws);
    let (code, name, hint) = match option {
        RouteOption::Safe => (
            codes::RTE0020,
            "safe",
            "leave it out; `safe: false` lets a `get` write",
        ),
        RouteOption::Transaction => (
            codes::RTE0022,
            "transaction",
            match is_ws {
                true => TURNS,
                false => "leave it out; it is for routes that can write",
            },
        ),
        RouteOption::Isolation => (
            codes::RTE0024,
            "isolation",
            match is_ws {
                true => TURNS,
                false => "leave it out; it is for routes that can write",
            },
        ),
        RouteOption::Idempotent => (
            codes::RTE0025,
            "idempotent",
            match is_ws {
                true => "leave it out; a connection has no answer that could be given again",
                false => "write it at each route that can write and needs it",
            },
        ),
        RouteOption::Cache => (
            codes::RTE0027,
            "cache",
            "leave it out; only the answer to a `get` is kept",
        ),
        RouteOption::Invalid => (
            codes::RTE0028,
            "invalid",
            "it shows a form again whose record was refused; write it at the route that has the \
             record",
        ),
        RouteOption::Public
        | RouteOption::Timeout
        | RouteOption::MaxBody
        | RouteOption::RateLimit
        | RouteOption::Cors
        | RouteOption::ErrorPage
        | RouteOption::Use
        | RouteOption::Host => return None,
    };
    let message = format!("{what} cannot have `{name}`");
    Some(Diagnostic::new(code, at, message).with_hint(hint))
}

/// An option whose value has to be known before the program runs. `None` for
/// one that may be worked out later.
pub(super) fn no_word(at: Span, option: RouteOption) -> Option<Diagnostic> {
    let (code, name) = match option {
        RouteOption::Public => (codes::RTE0019, "public"),
        RouteOption::Safe => (codes::RTE0021, "safe"),
        RouteOption::Transaction => (codes::RTE0023, "transaction"),
        RouteOption::Idempotent => (codes::RTE0026, "idempotent"),
        _ => return None,
    };
    let message = format!("the value of `{name}` has to be known when the program is checked");
    Some(Diagnostic::new(code, at, message).with_hint("write the word `true` or `false`"))
}

pub(super) fn no_host(at: Span, text: &str) -> Diagnostic {
    let message = format!("{text} names no host");
    Diagnostic::new(codes::RTE0029, at, message)
        .with_hint("write the name alone, as in `\"shop.example\"`; a port is not looked at")
}
