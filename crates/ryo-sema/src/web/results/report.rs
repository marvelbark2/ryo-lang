//! What is said about each value of which no response can be made.

use super::judge::{Found, Of, Refusal, Why};
use super::shown;
use crate::ty::{Kind, TyKind, Types};
use ryo_base::{Diagnostic, Span, codes};

/// How the value is written, where that says more than its type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Form {
    /// The word `null`.
    Null,
    /// An `if` without `else`.
    If,
    /// Anything else.
    Other,
}

/// `at` is where the value stands.
pub(super) fn refused(types: &Types, at: Span, refusal: &Refusal, form: Form) -> Diagnostic {
    let Refusal {
        why,
        of,
        asked,
        found,
    } = refusal;
    let whole = shown::ty(types, *asked);
    let part = shown::ty(types, found.part);
    // An alias of a type, or a refinement of it, is that type and holds none.
    let is_same = |one, other| types.base(one) == types.base(other);
    let is_itself = match (why, types.kind(types.base(*asked))) {
        // Here the part is the key, and what is refused is the map.
        (Why::MapKey, TyKind::Map(key, _)) => is_same(key, found.part),
        (Why::MapKey, _) => false,
        _ => is_same(*asked, found.part),
    };
    // `The value holds a secret in the field pin of Entry`.
    let holds = |what: &str| -> String {
        let place = place(types, found);
        match (of, is_itself) {
            (Of::Value, true) => format!("this is {what}"),
            (Of::Value, false) => format!("this `{whole}` holds {what}{place}"),
            (Of::Stream, true) => format!("each item of this stream is {what}"),
            (Of::Stream, false) => {
                format!("each item of this stream, of the type `{whole}`, holds {what}{place}")
            }
            (Of::Query, true) => format!("each entry that this query finds is {what}"),
            (Of::Query, false) => format!(
                "each entry that this query finds, of the type `{whole}`, holds {what}{place}"
            ),
        }
    };
    match why {
        Why::Null => match form {
            Form::Null => Diagnostic::new(codes::RSP0001, at, "`null` says nothing to a client")
                .with_hint(
                    "to say that all went well, write `no_content()`; to say that there is no \
                     such thing, write `throw NotFound(\"…\")`",
                ),
            Form::If => Diagnostic::new(
                codes::RSP0001,
                at,
                "this `if` is `null` where its condition does not hold, and nothing says what is \
                 answered then",
            )
            .with_hint("add an `else` with that answer"),
            Form::Other => Diagnostic::new(
                codes::RSP0001,
                at,
                format!("this `{whole}` may be `null`, and nothing says what is answered then"),
            )
            .with_hint("say it behind `??`: a value, or an error as in `?? throw NotFound(\"…\")`"),
        },
        Why::Bytes => Diagnostic::new(
            codes::RSP0002,
            at,
            "this is `bytes`, and nothing tells the client what they are",
        )
        .with_hint("write `binary(…, \"image/png\")`, with the media type that they have"),
        Why::Secret => {
            let message = format!(
                "{}, which never leaves the program",
                holds(&format!("a `{part}`"))
            );
            Diagnostic::new(codes::RSP0003, at, message)
                .with_hint("send a record that does not have it")
        }
        Why::Row => {
            let message = format!(
                "{}, and nothing says which of its columns are sent",
                holds(&format!("a row of `{part}`"))
            );
            Diagnostic::new(codes::RSP0004, at, message).with_hint(
                "name them in a projection behind the row, the list or the query: `.{ … }`",
            )
        }
        Why::NoData(kind) => {
            let what = match types.kind(found.part) {
                TyKind::Function(..) => format!("a function, `{part}`"),
                _ => format!("something of the type `{part}`"),
            };
            let why = match kind {
                Kind::Handle => ", which exists only while the program runs",
                _ => "",
            };
            let message = format!("{}{why}; JSON has nothing for that", holds(&what));
            Diagnostic::new(codes::RSP0005, at, message)
                .with_hint("send what the client needs of it: a text, a number, a record")
        }
        Why::MapKey => {
            let message = format!(
                "{}; an entry in JSON has a name, and no such value is one",
                holds(&format!("a map whose keys are `{part}`"))
            );
            Diagnostic::new(codes::RSP0006, at, message).with_hint(
                "a map that is sent has keys of the type `str`, `int`, `date`, `id<T>`, or an enum \
                 without payloads; send a list of records instead",
            )
        }
        Why::Form => {
            let message = format!(
                "{}, which has no form in JSON",
                holds(&format!("a `{part}`"))
            );
            Diagnostic::new(codes::RSP0007, at, message)
                .with_hint("send a record of what was read, or the messages of `field_errors(…)`")
        }
    }
}

/// Where a part stands, if it has a name there.
fn place(types: &Types, found: &Found) -> String {
    let field = found.field.map(|field| shown::name(types.text(field)));
    let within = found.within.map(|def| shown::name(types.path(def)));
    match (field, within) {
        (Some(field), Some(within)) => format!(" in the field `{field}` of `{within}`"),
        (Some(field), None) => format!(" in the field `{field}`"),
        (None, Some(within)) => format!(" in `{within}`"),
        (None, None) => String::new(),
    }
}
