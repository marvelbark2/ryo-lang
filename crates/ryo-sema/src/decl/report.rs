//! What is said about each mistake.

use super::look::{Base, LOOK_LIMIT};
use super::number::OutOfRange;
use crate::ty::{Ty, TyKind, Types};
use ryo_base::{Code, Diagnostic, Span, codes};

fn plural(count: usize, one: &str) -> String {
    match count {
        0 => format!("no {one}s"),
        1 => format!("1 {one}"),
        n => format!("{n} {one}s"),
    }
}

/// A written type in a sentence, unless it is too long for one.
pub(super) fn quote(text: &str) -> String {
    if text.is_empty() || text.len() > 40 || text.contains('\n') {
        "this type".to_owned()
    } else {
        format!("`{text}`")
    }
}

/// The name of a type in a sentence, if it has one.
pub(super) fn shown(types: &Types, ty: Ty) -> String {
    match types.kind(ty) {
        TyKind::Declared(def, _) => format!("`{}`", types.text(types.decl_name(def))),
        _ => "this type".to_owned(),
    }
}

/// Names in a sentence.
pub(super) fn list(names: &[String]) -> String {
    let quoted: Vec<String> = names.iter().map(|name| format!("`{name}`")).collect();
    match quoted.split_last() {
        Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
        Some((last, _)) => last.clone(),
        None => String::new(),
    }
}

// ── Names of types ─────────────────────────────────────────────────────────

pub(super) fn no_type(at: Span, word: &str, what: &str) -> Diagnostic {
    let message = format!("`{word}` is {what}, not a type");
    Diagnostic::new(codes::TYP0001, at, message)
}

/// Declarations that cannot be known without each other.
pub(super) fn needs_itself(at: Span, name: &str, others: &[(Span, String)]) -> Diagnostic {
    let message = if others.is_empty() {
        format!("`{name}` cannot be known without itself")
    } else {
        format!("`{name}` cannot be known without itself, by way of others")
    };
    with_others(Diagnostic::new(codes::TYP0001, at, message), others).with_hint(
        "a record type may name itself in a field that can end, as in `next: Node?`; an alias, a \
         `...T`, a `T.{ … }` and a `T(…)` need the type that they name",
    )
}

fn with_others(mut report: Diagnostic, others: &[(Span, String)]) -> Diagnostic {
    for (at, name) in others {
        report = report.with_related(*at, format!("`{name}` is one of them"));
    }
    report
}

pub(super) fn void(at: Span) -> Diagnostic {
    Diagnostic::new(
        codes::TYP0002,
        at,
        "`void` can only be the whole result of a function",
    )
    .with_hint("no value has this type; leave out what would hold one")
}

pub(super) fn type_args(at: Span, word: &str, takes: usize, given: usize) -> Diagnostic {
    let message = format!(
        "`{word}` takes {}, and is given {}",
        plural(takes, "type argument"),
        plural(given, "type argument")
    );
    Diagnostic::new(codes::TYP0027, at, message)
}

/// A word of the language with another number of type arguments than it takes.
pub(super) fn word_args(code: Code, at: Span, word: &str, form: &str, given: usize) -> Diagnostic {
    let given = plural(given, "type argument");
    Diagnostic::new(
        code,
        at,
        format!("`{word}` is written `{form}`, and is given {given}"),
    )
}

pub(super) fn no_table(at: Span, shown: &str) -> Diagnostic {
    let message = format!("{shown} is no table, so no row has an `id` of it");
    Diagnostic::new(codes::TYP0003, at, message)
}

pub(super) fn no_order(at: Span, shown: &str) -> Diagnostic {
    let message = format!("{shown} has no order, so it cannot be the key of a map");
    Diagnostic::new(codes::TYP0007, at, message)
}

pub(super) fn unseen_param(at: Span, word: &str) -> Diagnostic {
    let message = format!("no parameter shows what `{word}` is");
    Diagnostic::new(codes::TYP0028, at, message).with_hint(
        "a call finds the type arguments by its arguments, so each type parameter has to be in \
         the type of a parameter",
    )
}

pub(super) fn grows(at: Span, name: &str, others: &[(Span, String)]) -> Diagnostic {
    let message = format!("`{name}` leads to types without end");
    with_others(Diagnostic::new(codes::TYP0029, at, message), others)
        .with_hint("it names itself with type arguments that grow each time")
}

/// More instances than a type table prepares.
pub(super) fn over_limit(at: Span, name: &str, limit: usize) -> Diagnostic {
    let message = format!(
        "this program leads to more than {limit} types with type arguments, most of them of \
         `{name}`"
    );
    Diagnostic::new(codes::TYP0039, at, message).with_hint(
        "their number is multiplied by each declaration that names another one with several \
         different type arguments",
    )
}

/// More types than are written out to look through type arguments.
pub(super) fn over_look_limit(at: Span, name: &str) -> Diagnostic {
    let message = format!(
        "spreads, projections and refinements write out more than {LOOK_LIMIT} parts of types \
         in this program, and those of `{name}` are the most"
    );
    Diagnostic::new(codes::TYP0039, at, message).with_hint(
        "each of them writes out what it looks into, with the type arguments put in, and these \
         grow from one declaration to the next",
    )
}

pub(super) fn no_value(at: Span, name: &str, others: &[(Span, String)]) -> Diagnostic {
    let message = format!("no value of `{name}` can be made: it would need another one first");
    with_others(Diagnostic::new(codes::TYP0032, at, message), others)
        .with_hint("make one of the fields on the way optional or nullable, or a list")
}

// ── Refinements ────────────────────────────────────────────────────────────

pub(super) fn no_range(at: Span) -> Diagnostic {
    Diagnostic::new(
        codes::TYP0010,
        at,
        "this type cannot be restricted to a range",
    )
    .with_hint("numbers, durations, `str`, `bytes`, lists and maps can")
}

pub(super) fn no_condition(at: Span, word: &str) -> Diagnostic {
    let message = format!("there is no condition called `{word}`");
    Diagnostic::new(codes::TYP0010, at, message)
        .with_hint("`scale:` is the only one with a name, for a `decimal`")
}

pub(super) fn wrong_bound(at: Span, base: Base) -> Diagnostic {
    let wants = match base {
        Base::Int => "a whole number or a size",
        Base::Decimal => "a whole number or a decimal one",
        Base::Float => "a number",
        Base::Duration => "a duration, as in `30s`",
        _ => "a whole number that is not negative, for it is a count",
    };
    Diagnostic::new(codes::TYP0011, at, format!("the bound has to be {wants}"))
}

pub(super) fn out_of_range(at: Span, why: OutOfRange) -> Diagnostic {
    Diagnostic::new(why.code(), at, format!("this number {}", why.text()))
}

pub(super) fn no_bound(code: Code, at: Span) -> Diagnostic {
    Diagnostic::new(code, at, "`..<` has no bound to leave out")
        .with_hint("write `..` for a range without an upper bound")
}

pub(super) fn empty_range(code: Code, at: Span, alone: bool) -> Diagnostic {
    let message = if alone {
        "no value lies in this range"
    } else {
        "no value lies in this range and in that of the type before it"
    };
    Diagnostic::new(code, at, message)
}

pub(super) fn condition_twice(code: Code, at: Span, first: Span) -> Diagnostic {
    Diagnostic::new(code, at, "there is such a condition already")
        .with_related(first, "the first one")
}

pub(super) fn scale_on_other(at: Span) -> Diagnostic {
    Diagnostic::new(codes::TYP0013, at, "only a `decimal` has a scale")
}

pub(super) fn no_scale(at: Span) -> Diagnostic {
    let message = "the scale has to be a whole number from 0 to 18";
    Diagnostic::new(codes::TYP0013, at, message)
}

pub(super) fn pattern_on_other(at: Span) -> Diagnostic {
    Diagnostic::new(codes::TYP0015, at, "only a `str` can match a pattern")
}

// ── Records, enums and errors ──────────────────────────────────────────────

pub(super) fn default_on_optional(at: Span, word: &str) -> Diagnostic {
    let message = format!("`{word}` may be absent, so it has no default");
    Diagnostic::new(codes::TYP0008, at, message)
        .with_hint("leave out the `?` for a field that gets this value if it is not given")
}

/// `what` says of what kind the name is.
pub(super) fn twice(code: Code, at: Span, what: &str, word: &str, first: Span) -> Diagnostic {
    Diagnostic::new(code, at, format!("there is {what} `{word}` already"))
        .with_related(first, "the first one")
}

pub(super) fn spread_twice(at: Span, names: &[String], first: Span) -> Diagnostic {
    let what = if names.len() == 1 { "field" } else { "fields" };
    let message = format!("this brings the {what} {}, there already", list(names));
    Diagnostic::new(codes::TYP0009, at, message).with_related(first, "the first one")
}

pub(super) fn spread_of(at: Span, shown: &str) -> Diagnostic {
    let message = format!("{shown} has no fields to include");
    Diagnostic::new(codes::TYP0009, at, message)
        .with_hint("`...` takes a record type, the row type of a table or a projection")
}

pub(super) fn tag_field(at: Span) -> Diagnostic {
    let message = "a field of a case cannot be called `type`";
    Diagnostic::new(codes::TYP0019, at, message)
        .with_hint("the encoded form has the name of the case there")
}

pub(super) fn message_field(at: Span) -> Diagnostic {
    let message = "the `message` of an error has to be a `str`";
    Diagnostic::new(codes::TYP0020, at, message)
}

pub(super) fn reserved_field(at: Span, word: &str) -> Diagnostic {
    let message = format!("no field of an error can be called `{word}`");
    Diagnostic::new(codes::TYP0021, at, message)
        .with_hint("the response to a request that fails has something else there")
}

pub(super) fn not_data(at: Span, part: &str, is_whole: bool) -> Diagnostic {
    let message = if is_whole {
        format!("an error cannot carry {part}: it is no data")
    } else {
        format!("an error cannot carry this: {part} in it is no data")
    };
    Diagnostic::new(codes::TYP0030, at, message)
}

pub(super) fn not_encoded(at: Span, part: &str, is_whole: bool) -> Diagnostic {
    let message = if is_whole {
        format!("an error cannot carry {part}: it is never sent out")
    } else {
        format!("an error cannot carry this: {part} in it is never sent out")
    };
    Diagnostic::new(codes::TYP0031, at, message)
}

pub(super) fn status(at: Span) -> Diagnostic {
    let message = "the status of an error is a number from 400 to 599";
    Diagnostic::new(codes::TYP0037, at, message)
}

// ── Projections ────────────────────────────────────────────────────────────

pub(super) fn projection_of(at: Span, shown: &str) -> Diagnostic {
    let message = format!("{shown} has no fields to choose from");
    Diagnostic::new(codes::TYP0022, at, message)
        .with_hint("`T.{ … }` takes a record type, the row type of a table or a projection")
}

pub(super) fn no_field(code: Code, at: Span, shown: &str, word: &str) -> Diagnostic {
    let message = format!("{shown} has no field `{word}`");
    Diagnostic::new(code, at, message)
}

pub(super) fn many_alone(code: Code, at: Span, word: &str) -> Diagnostic {
    let message = format!("`{word}` leads to many rows, and has to say what is taken of each");
    Diagnostic::new(code, at, message).with_hint(format!("write `{word}.{{ id }}`, for example"))
}

pub(super) fn no_inside(at: Span, word: &str) -> Diagnostic {
    let message = format!("`{word}` has no fields to choose from");
    Diagnostic::new(codes::TYP0025, at, message)
        .with_hint("only a record, a relation and a list of records have")
}

pub(super) fn brought_other(at: Span, shown: &str) -> Diagnostic {
    let message = format!("{shown} has no fields to include");
    Diagnostic::new(codes::TYP0026, at, message)
}

pub(super) fn brought_differs(at: Span, names: &[String], shown: &str) -> Diagnostic {
    let what = if names.len() == 1 { "field" } else { "fields" };
    let message = format!(
        "this brings the {what} {}, which {shown} does not have with the same type",
        list(names)
    );
    Diagnostic::new(codes::TYP0026, at, message)
}

// ── Names of an invariant ──────────────────────────────────────────────────

pub(super) fn unknown(at: Span, word: &str) -> Diagnostic {
    let message = format!("nothing called `{word}` is known here");
    Diagnostic::new(codes::NAM0006, at, message)
}

pub(super) fn hidden(at: Span, word: &str, own_file: bool, place: Option<Span>) -> Diagnostic {
    let (reach, need) = if own_file {
        ("its own file", "leave out `private`, or write `pub`")
    } else {
        ("its own module", "write `pub` before it")
    };
    let message = format!("`{word}` can be named in {reach} only");
    let report = Diagnostic::new(codes::NAM0003, at, message)
        .with_hint(format!("for others to name it, {need}"));
    match place {
        Some(place) => report.with_related(place, "it is declared here"),
        None => report,
    }
}

pub(super) fn no_member(at: Span, word: &str, of: &str) -> Diagnostic {
    Diagnostic::new(codes::NAM0008, at, format!("`{of}` has no `{word}`"))
}

pub(super) fn module_as_value(at: Span, word: &str, what: &str) -> Diagnostic {
    let message = format!("`{word}` is {what}, not a value");
    Diagnostic::new(codes::NAM0008, at, message)
        .with_hint(format!("name something in it, as in `{word}.name`"))
}
