//! What is said about each mistake. Every report stands at the name that it
//! is about.

use super::scope::{Decl, FileAt, Scopes};
use super::standard::Words;
use crate::hir::Visibility;
use ryo_base::{Code, Diagnostic, Span, Symbol, codes};
use ryo_syntax::kinds::SyntaxKind;

/// A name that nobody can declare (§4.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Fixed {
    Children,
    Req,
    Std,
}

impl Fixed {
    pub(super) fn of(words: Words, name: Symbol) -> Option<Fixed> {
        let Words {
            std, req, children, ..
        } = words;
        let all = [
            (children, Fixed::Children),
            (req, Fixed::Req),
            (std, Fixed::Std),
        ];
        all.into_iter().find(|one| one.0 == name).map(|one| one.1)
    }

    /// The report of `what`, such as "a parameter", that has the name.
    pub(super) fn report(self, at: Span, what: &str) -> Diagnostic {
        let (code, text): (Code, &str) = match self {
            Fixed::Children => (
                codes::NAM0011,
                "it is the markup between the tags of a component, and only a component's \
                 parameter can have it",
            ),
            Fixed::Req => (codes::NAM0012, "it is always the request"),
            Fixed::Std => (codes::NAM0013, "it is always the root of the library"),
        };
        let name = match self {
            Fixed::Children => "children",
            Fixed::Req => "req",
            Fixed::Std => "std",
        };
        Diagnostic::new(code, at, format!("{what} cannot be called `{name}`"))
            .with_hint(format!("`{name}` has a fixed meaning: {text}"))
    }
}

pub(super) fn bad_directory(at: Span, directory: &str) -> Diagnostic {
    let name = directory.rsplit('/').next().unwrap_or(directory);
    let message = format!("the directory `{directory}` cannot be a module under its name");
    let hint = if SyntaxKind::reserved_word(name).is_some() {
        format!("`{name}` is a reserved word, so no path can go through it; rename the directory")
    } else {
        "a path is made of names of lower-case letters, digits and `_` that do not begin with a \
         digit; rename the directory, or let its name begin with `.` if it is not a part of the \
         program"
            .to_owned()
    };
    Diagnostic::new(codes::NAM0001, at, message).with_hint(hint)
}

pub(super) fn no_result(at: Span, name: &str) -> Diagnostic {
    Diagnostic::new(
        codes::NAM0004,
        at,
        format!("`{name}` is `pub` and does not say what it returns"),
    )
    .with_hint("write the type after the parameters, as in `-> int`; `-> void` if it is nothing")
}

pub(super) fn declared_twice(at: Span, text: &str, first: Span) -> Diagnostic {
    Diagnostic::new(
        codes::NAM0002,
        at,
        format!("`{text}` is declared twice in this module"),
    )
    .with_related(first, "the first one")
}

pub(super) fn type_param_twice(at: Span, text: &str, first: Span) -> Diagnostic {
    Diagnostic::new(
        codes::NAM0002,
        at,
        format!("two type parameters are called `{text}`"),
    )
    .with_related(first, "the first one")
}

/// Two functions of one name that no call could tell apart.
pub(super) fn same_first(at: Span, text: &str, other: Span, without_params: bool) -> Diagnostic {
    let message = if without_params {
        format!("one of two functions called `{text}` has no parameters")
    } else {
        format!("two functions called `{text}` have first parameters of one type")
    };
    Diagnostic::new(codes::NAM0010, at, message)
        .with_related(other, "the other one")
        .with_hint("a call is told by the type of its first argument which one it means")
}

pub(super) fn same_in_client(at: Span, text: &str, other: Span) -> Diagnostic {
    Diagnostic::new(
        codes::NAM0010,
        at,
        format!("two functions of this client are called `{text}`"),
    )
    .with_related(other, "the other one")
}

pub(super) fn unknown(at: Span, text: &str) -> Diagnostic {
    let message = format!("nothing called `{text}` is known here");
    Diagnostic::new(codes::NAM0006, at, message)
}

/// The head of a path that is no module.
pub(super) fn unknown_head(at: Span, text: &str) -> Diagnostic {
    let message = format!("no module or package called `{text}` is known here");
    Diagnostic::new(codes::NAM0006, at, message)
}

pub(super) fn no_member(at: Span, text: &str, of: &str) -> Diagnostic {
    Diagnostic::new(codes::NAM0008, at, format!("{of} has no `{text}`"))
}

pub(super) fn module_as_value(at: Span, text: &str, what: &str) -> Diagnostic {
    let message = format!("`{text}` is {what}, not a value");
    Diagnostic::new(codes::NAM0008, at, message)
        .with_hint(format!("name something in it, as in `{text}.name`"))
}

/// What a declaration that the file cannot see would need.
pub(super) fn hidden(
    code: Code,
    at: Span,
    text: &str,
    scopes: &Scopes,
    from: FileAt,
    decl: &Decl,
) -> Diagnostic {
    let dir = |file: FileAt| &scopes.files[file].dir;
    let same_module = dir(decl.file) == dir(from);
    let package = |file: FileAt| scopes.dirs[*dir(file)].package;
    let (reach, need) = match decl.visibility {
        Visibility::File if same_module => ("its own file", "leave out `private`"),
        Visibility::File => ("its own file", "write `pub` in place of `private`"),
        Visibility::Module | Visibility::Public => ("its own module", "write `pub` before it"),
    };
    let who = match (same_module, package(from) == package(decl.file)) {
        (true, _) => "the other files of the module",
        (_, true) => "other modules",
        (_, false) => "other packages",
    };
    let message = format!("`{text}` can be named in {reach} only");
    let place = decl.name.map_or(decl_span(scopes, decl), |name| name.span);
    Diagnostic::new(code, at, message)
        .with_related(place, "it is declared here")
        .with_hint(format!("for {who} to name it, {need}"))
}

fn decl_span(scopes: &Scopes, decl: &Decl) -> Span {
    Span::empty(scopes.files[decl.file].file, 0)
}

pub(super) fn local_twice(at: Span, text: &str, first: Span) -> Diagnostic {
    Diagnostic::new(
        codes::NAM0007,
        at,
        format!("there is a local called `{text}` here already"),
    )
    .with_related(first, "the other one")
    .with_hint("give one of them another name")
}

pub(super) fn local_like_context(at: Span, text: &str, context: Option<Span>) -> Diagnostic {
    let report = Diagnostic::new(
        codes::NAM0007,
        at,
        format!("`{text}` is a context, and no local can have its name"),
    )
    .with_hint("give the local another name");
    match context {
        Some(context) => report.with_related(context, "the context"),
        None => report,
    }
}

pub(super) fn reserved(at: Span, text: &str) -> Diagnostic {
    Diagnostic::new(
        codes::NAM0014,
        at,
        format!("`{text}` is a reserved word, so no variable can have this name"),
    )
    .with_hint(format!(
        "give the field's value another name, as in `{text}: value`"
    ))
}

pub(super) fn other_branch(at: Span, text: &str, bound: Span) -> Diagnostic {
    Diagnostic::new(
        codes::NAM0015,
        at,
        format!("`{text}` is bound by another branch of this `parallel`"),
    )
    .with_related(bound, "it is bound here")
    .with_hint("the branches run at the same time; use it after the block")
}

pub(super) fn bound_for_nothing(at: Span, text: &str) -> Diagnostic {
    Diagnostic::new(
        codes::NAM0016,
        at,
        format!("nothing can use the `{text}` that this pattern binds"),
    )
    .with_hint("test the value with `if` or `match` to use it, or write `_` if nothing has to")
}

pub(super) fn alternatives(at: Span, text: &str, first: bool) -> Diagnostic {
    let which = if first {
        "an alternative of this pattern does not bind"
    } else {
        "the first alternative of this pattern does not bind"
    };
    Diagnostic::new(codes::NAM0017, at, format!("{which} `{text}`"))
        .with_hint("whichever alternative matches, the same names have to be there")
}

/// Something about a `use` that is wrong.
pub(super) fn bad_use(at: Span, message: String) -> Diagnostic {
    Diagnostic::new(codes::NAM0009, at, message)
}

pub(super) fn hides(at: Span, text: &str, what: &str, use_std: bool) -> Diagnostic {
    let report = Diagnostic::new(
        codes::NAM0005,
        at,
        format!("`{text}` hides {what} of the library"),
    );
    if use_std {
        report.with_hint(format!("that one is still there as `std.{text}`"))
    } else {
        report
    }
}
