//! Why a manifest file, or a set of them, was rejected.
//!
//! A malformed manifest is a fault of the library, not of the program being
//! checked, so it is reported with this error type and never as a
//! diagnostic with a code.

use super::model::Mark;
use ryo_base::TextRange;
use std::fmt;

/// A place in a manifest file.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Location {
    /// The file's name, as given to [`parse`](super::parse).
    pub file: Box<str>,
    /// The byte range of the text the location points at (empty for a point).
    pub range: TextRange,
    /// The line of the range's start, from 1.
    pub line: u32,
    /// The column of the range's start, from 1, counting characters.
    pub column: u32,
}

impl Location {
    pub(crate) fn new(file: &str, text: &str, range: TextRange) -> Location {
        let (line, column) = line_column(text, range.start());
        Location {
            file: file.into(),
            range,
            line,
            column,
        }
    }
}

impl fmt::Display for Location {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.column)
    }
}

/// A slot of an entry that holds a detail line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum Detail {
    /// The `effects` line.
    Effects,
    /// The `errors` line.
    Errors,
    /// The optional `marks` line of a function.
    Marks,
    /// The `kind` line of an opaque type.
    Kind,
    /// The implementation line: `native <symbol>`, or `prelude` for a
    /// function and `builtin` for an opaque type.
    Implementation,
}

impl Detail {
    fn describe(self) -> &'static str {
        match self {
            Detail::Effects => "an `effects` line",
            Detail::Errors => "an `errors` line",
            Detail::Marks => "a `marks` line",
            Detail::Kind => "a `kind` line",
            Detail::Implementation => {
                "an implementation line (`native <symbol>`, or `prelude` for a function and `builtin` for an opaque type)"
            }
        }
    }

    fn list(self) -> &'static str {
        match self {
            Detail::Effects => "effects",
            Detail::Errors => "errors",
            Detail::Marks => "marks",
            Detail::Kind => "kind",
            Detail::Implementation => "implementation",
        }
    }
}

/// The kind of a name that failed its grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum NameKind {
    /// A module path after `module`: `std.` and a lower-case name.
    ModulePath,
    /// A prelude label after `prelude`: a lower-case name.
    PreludeLabel,
    /// A function's name after `fn`: a lower-case name; or, in a part of the
    /// prelude, a component's upper-case name, or a type's name, a dot and a
    /// lower-case name.
    Function,
    /// A name after `type`, `enum` or `error`: an upper-case name.
    Type,
    /// A type parameter between `<` and `>`: an upper-case name.
    TypeParameter,
    /// An error's name on an `errors` line: an upper-case name. The name an
    /// `error` entry declares is a [`NameKind::Type`].
    Error,
    /// A native symbol after `native`: a lower-case name.
    NativeSymbol,
}

impl NameKind {
    fn describe(self) -> &'static str {
        match self {
            NameKind::ModulePath => "a module path is `std.` followed by a lower-case name",
            NameKind::PreludeLabel => "a prelude label is a lower-case name",
            NameKind::Function => {
                "a function's name is a lower-case name; in a prelude part it may also be an upper-case name, or a type's name, a dot and a lower-case name"
            }
            NameKind::Type => "the name of a type, an enum or an error is an upper-case name",
            NameKind::TypeParameter => "a type parameter is an upper-case name",
            NameKind::Error => "an error's name is an upper-case name",
            NameKind::NativeSymbol => "a native symbol is a lower-case name",
        }
    }
}

/// What two things share a name that must be unique.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DuplicateKind {
    /// Two parameters of one type.
    TypeParameter,
    /// Two functions with the same name and the same signature in one
    /// namespace (the prelude counts as one namespace), the signatures
    /// compared as text up to white space outside string literals.
    Function,
    /// Two types with the same name. Types are declared only in the
    /// prelude, which is one namespace.
    Type,
    /// A type and a function without an owner with the same name in the
    /// prelude, where the two share one namespace (§4.2).
    TypeAndFunction,
    /// Two files declaring the same module.
    Module,
    /// Two files declaring the same prelude label.
    PreludePart,
    /// Two entries naming the same native symbol.
    NativeSymbol,
}

impl DuplicateKind {
    fn describe(self) -> &'static str {
        match self {
            DuplicateKind::TypeParameter => "type parameter",
            DuplicateKind::Function => "function with this signature",
            DuplicateKind::Type => "type",
            DuplicateKind::TypeAndFunction => "type or function",
            DuplicateKind::Module => "module",
            DuplicateKind::PreludePart => "prelude label",
            DuplicateKind::NativeSymbol => "native symbol",
        }
    }
}

/// What is wrong.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum ManifestErrorKind {
    /// The text is longer than 4 GiB − 1 bytes, the most a [`TextRange`]
    /// can address.
    TooLarge,
    /// The text begins with a byte order mark.
    ByteOrderMark,
    /// A carriage return that is not immediately followed by a line feed.
    CarriageReturn,
    /// The last line has no line break.
    MissingFinalNewline,
    /// A line ends with a space or a tab.
    TrailingWhitespace,
    /// A detail line is not indented by exactly four spaces.
    Indentation,
    /// A line that is no blank line, comment, doc line, header, entry or
    /// detail line.
    UnknownLine,
    /// An entry, a detail line or the end of the text comes before the
    /// header.
    MissingHeader,
    /// A second header.
    MisplacedHeader,
    /// An indented line where no entry expects a detail line.
    DetailOutsideEntry,
    /// An entry ends before its detail line `expected`.
    MissingDetail {
        /// The detail line that was due.
        expected: Detail,
    },
    /// A detail line other than the one due, or text after `prelude` or
    /// `builtin`.
    UnexpectedDetail {
        /// The detail line that was due; `None` directly after a definition,
        /// which has none.
        expected: Option<Detail>,
        /// The first word of the line found, after its indentation and up
        /// to its first space or tab. If that word is the implementation
        /// that was due, and text follows it, the whole line after the
        /// indentation (`prelude now`).
        found: String,
    },
    /// A name that does not follow its grammar.
    InvalidName {
        /// What the name names.
        kind: NameKind,
        /// The text found.
        found: String,
    },
    /// A `fn` line with nothing after the name, or nothing after the type
    /// parameters.
    MissingSignature,
    /// A signature that begins with a character other than `(` or `<`, or
    /// whose type parameters are followed by one other than `(`.
    SignatureStart {
        /// The character found.
        found: char,
    },
    /// A bracket or a string of a signature that is left open, or a closing
    /// bracket that does not match.
    UnbalancedSignature,
    /// A parameter that is empty, has another form than `name: Type`,
    /// `name: Type = default`, `...job` or `...context`, or is spaced
    /// otherwise.
    MalformedParameter,
    /// A parameter of type `type<T>` with an upper-case name. The type
    /// parameter `T` is upper case, and the parameter that binds it is not.
    TypeArgumentNameNotLower {
        /// The parameter's name.
        name: String,
    },
    /// `var` on a parameter other than the first.
    UpdatingReceiverNotFirst,
    /// `var` on a parameter of a function in a module file. A function that
    /// updates its receiver is called on a value, so it is the prelude's.
    UpdatingReceiverInModule,
    /// `...job` or `...context` that is neither the last parameter nor the
    /// last before a final function-typed one.
    MisplacedRest,
    /// A parameter list without ` -> ` and a type after it.
    MissingResult,
    /// Text after the name, the type parameters or the parameter list of a
    /// `type`, `enum` or `error` line that begins none of the forms the line
    /// may have there.
    MalformedTypeLine,
    /// A definition that has begun, or is due, and is not whole: a bracket
    /// or a string that is left open or wrongly closed, an `enum` without
    /// its body, an `error` without its status, a status that is not three
    /// digits from 400 to 599, or text after the body or the status.
    MalformedDefinition,
    /// A comment directly after a doc line. It would stand inside the doc
    /// block, or between the block and its entry.
    CommentInDocBlock,
    /// An `effects`, `errors` or `marks` line with nothing after the
    /// keyword.
    EmptyList {
        /// The line.
        detail: Detail,
    },
    /// A name on an `effects` line that is not an effect of §10.2.
    UnknownEffect {
        /// The text found.
        found: String,
    },
    /// `none` together with other items.
    NoneNotAlone {
        /// The line.
        detail: Detail,
    },
    /// Items of a list separated by something other than `", "`, marks
    /// separated by something other than one space, or a tab between a
    /// detail line's keyword and its value.
    Separator,
    /// A word on a `marks` line that is no mark.
    UnknownMark {
        /// The text found.
        found: String,
    },
    /// A mark before which a later one belongs.
    MarkOrder {
        /// The mark.
        mark: Mark,
        /// The mark before it, which belongs after it.
        previous: Mark,
    },
    /// A mark written twice.
    DuplicateMark {
        /// The mark.
        mark: Mark,
    },
    /// The mark `member` on a function that does not have the parameters of
    /// an entry read without a call: exactly one, written `name: Type`, in a
    /// part of the prelude, none in a module.
    MemberArity,
    /// The mark `member` on a function with an owner (`Type.name`), which is
    /// called on the type. A member is read from a value or a module.
    MemberWithOwner,
    /// The mark `member` on a function whose name is upper case: a component,
    /// which is never read as `x.name`.
    MemberNameNotLower,
    /// The mark `waits` on a function implemented by `prelude`: only a
    /// native can suspend on its own.
    WaitsWithoutNative,
    /// A `marks` line under a type, enum or error entry.
    MarksOnType,
    /// The implementation of an opaque type without the `kind` line before
    /// it.
    KindMissing,
    /// A `kind` line after a definition, whose form says what it is.
    KindNotAllowed,
    /// A `kind` line whose value is none of the four kinds.
    UnknownKind {
        /// The text found; empty if there is none.
        found: String,
    },
    /// `builtin` under a function. The compiler defines types only.
    BuiltinOnFunction,
    /// An item before which a later one belongs.
    OutOfOrder {
        /// The line.
        detail: Detail,
        /// The item.
        item: String,
        /// The item before it, which belongs after it.
        previous: String,
    },
    /// An item written twice in one list.
    Repeated {
        /// The line.
        detail: Detail,
        /// The item.
        item: String,
    },
    /// A name that must be unique is used again.
    Duplicate {
        /// What is duplicated.
        kind: DuplicateKind,
        /// The name.
        name: String,
        /// Where it was first used.
        first: Location,
    },
    /// A file whose name does not match its header.
    FileName {
        /// The name the file must have, without its directory.
        expected: String,
    },
    /// A name with a fixed meaning (§4.7: `children`, `req`, `std`) used as
    /// a function's name or a module's name. The prelude label is not a
    /// name of the language and is not checked.
    FixedName {
        /// What the name would have named: [`NameKind::Function`] or
        /// [`NameKind::ModulePath`].
        kind: NameKind,
        /// The name.
        name: String,
    },
    /// A function with no parameters that shares its name with another
    /// function of its namespace, or a function that shares its name with
    /// one that has no parameters: §4.6(4) never overloads a function
    /// without parameters. The other rules of §4.6(4) are `ryo-sema`'s.
    OverloadWithoutParameters {
        /// The function's name.
        name: String,
        /// Where the other function of that name is declared.
        other: Location,
    },
    /// An upper-case function name in a module file. It names a component,
    /// which is the prelude's.
    UpperNameInModule {
        /// The function's name.
        name: String,
    },
    /// A `type`, `enum` or `error` entry, or a function of a type
    /// (`Type.name`), in a module file. The library's types, and the
    /// functions that belong to a type, are declared in parts of the prelude
    /// (README section 4).
    TypeInModule {
        /// The type's name: the entry's, or the function's owner.
        name: String,
    },
    /// `native` or `builtin` after a definition. The compiler lays such a
    /// type out like any other of its kind, so the entry has no
    /// implementation; only an opaque type has one (README section 6).
    NativeDefinedType {
        /// The type's name.
        name: String,
    },
}

impl fmt::Display for ManifestErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use ManifestErrorKind as K;
        match self {
            K::TooLarge => f.write_str("the file is longer than 4 GiB - 1 bytes"),
            K::ByteOrderMark => f.write_str(
                "the file begins with a byte order mark; manifest files are UTF-8 without one",
            ),
            K::CarriageReturn => {
                f.write_str("a carriage return is allowed only immediately before a line feed")
            }
            K::MissingFinalNewline => f.write_str("the last line has no line break"),
            K::TrailingWhitespace => f.write_str("the line ends with white space"),
            K::Indentation => f.write_str("a detail line is indented by exactly four spaces"),
            K::UnknownLine => f.write_str(
                "expected a blank line, a comment (`#`), a doc line (`///`), `module`, `prelude`, `fn`, `type`, `enum`, `error` or an indented detail line",
            ),
            K::MissingHeader => {
                f.write_str("the file must declare `module std.<name>` or `prelude <label>` first")
            }
            K::MisplacedHeader => f.write_str("a file has exactly one header"),
            K::DetailOutsideEntry => f.write_str("no entry expects a detail line here"),
            K::MissingDetail { expected } => {
                write!(f, "the entry ends here, but {} is due", expected.describe())
            }
            K::UnexpectedDetail {
                expected: None,
                found,
            } => write!(f, "a definition has no detail lines, found `{found}`"),
            K::UnexpectedDetail {
                expected: Some(expected),
                found,
            } => match found.split_once([' ', '\t']) {
                Some((keyword, _)) if *expected == Detail::Implementation => {
                    write!(f, "nothing may follow `{keyword}`")
                }
                _ => write!(f, "expected {}, found `{found}`", expected.describe()),
            },
            K::InvalidName { kind, found } => write!(f, "`{found}`: {}", kind.describe()),
            K::MissingSignature => f.write_str(
                "a function needs a signature: a parameter list after its name or its type parameters",
            ),
            K::SignatureStart { found } => write!(
                f,
                "the parameter list begins with `(` right after the name or the type parameters, and the type parameters with `<` right after the name, not with {found:?}"
            ),
            K::UnbalancedSignature => {
                f.write_str("this bracket or string of the signature has no partner")
            }
            K::MalformedParameter => f.write_str(
                "a parameter is written `name: Type`, `name: Type = default`, `...job` or `...context`, with a comma and one space between two",
            ),
            K::TypeArgumentNameNotLower { name } => write!(
                f,
                "the parameter `{name}` takes a type's name; its own name is lower case"
            ),
            K::UpdatingReceiverNotFirst => {
                f.write_str("only the first parameter, the receiver, may be written with `var`")
            }
            K::UpdatingReceiverInModule => f.write_str(
                "a function that updates its receiver belongs in a prelude part, not in a module",
            ),
            K::MisplacedRest => f.write_str(
                "a `...` parameter is the last one, or the last before a final function parameter",
            ),
            K::MissingResult => f.write_str(
                "a parameter list is followed by ` -> ` and the result type (`void` for a function that yields nothing)",
            ),
            K::MalformedTypeLine => f.write_str(
                "after the name only `<parameters>` and then ` = <type>` or ` { <fields> }` may follow for a `type`, `<parameters>` and then ` { <cases> }` for an `enum`, and `(<fields>)` and then ` -> <status>` for an `error`",
            ),
            K::MalformedDefinition => f.write_str(
                "the definition is not whole: its brackets and strings are closed, an `enum` has a body, an `error` has a status from 400 to 599 after ` -> `, and nothing follows",
            ),
            K::CommentInDocBlock => f.write_str(
                "a comment may not follow a doc line directly; write it above the doc block",
            ),
            K::EmptyList {
                detail: Detail::Marks,
            } => f.write_str(
                "the marks line lists nothing; a function without marks has no such line",
            ),
            K::EmptyList { detail } => write!(
                f,
                "the {} line lists nothing; write `none` for an empty set",
                detail.list()
            ),
            K::UnknownEffect { found } => write!(f, "`{found}` is not an effect of §10.2"),
            K::NoneNotAlone { detail } => {
                write!(f, "`none` stands alone on the {} line", detail.list())
            }
            K::Separator => f.write_str(
                "one space follows the keyword of a detail line; list items are separated by a comma and one space, and marks by one space alone",
            ),
            K::UnknownMark { found } => write!(
                f,
                "`{found}` is not a mark; the marks are `member`, `toplevel`, `test` and `waits`"
            ),
            K::MarkOrder { mark, previous } => write!(
                f,
                "marks are listed in the order `member`, `toplevel`, `test`, `waits`: `{mark}` comes before `{previous}`"
            ),
            K::DuplicateMark { mark } => write!(f, "`{mark}` is listed twice on the marks line"),
            K::MemberArity => f.write_str(
                "a `member` has exactly one parameter in a prelude part, written `name: Type`, and none in a module",
            ),
            K::MemberWithOwner => f.write_str(
                "a `member` is read from a value or a module, so its name has no `Type.` before it",
            ),
            K::MemberNameNotLower => {
                f.write_str("a `member` is read as `x.name`, so its name is lower case")
            }
            K::WaitsWithoutNative => {
                f.write_str("the mark `waits` stands only on a function that is `native`")
            }
            K::MarksOnType => f.write_str("only a function has marks"),
            K::KindMissing => {
                f.write_str("an opaque type has a `kind` line before its implementation")
            }
            K::KindNotAllowed => {
                f.write_str("only an opaque type has a `kind` line; this one has a definition")
            }
            K::UnknownKind { found } if found.is_empty() => f.write_str(
                "the kind line names no kind; the kinds are `data`, `data noencode`, `handle` and `function`",
            ),
            K::UnknownKind { found } => write!(
                f,
                "`{found}` is not a kind; the kinds are `data`, `data noencode`, `handle` and `function`"
            ),
            K::BuiltinOnFunction => f.write_str(
                "only an opaque type is `builtin`; a function is `native <symbol>` or `prelude`",
            ),
            K::OutOfOrder {
                detail: Detail::Effects,
                item,
                previous,
            } => write!(
                f,
                "effects are listed in the order of §10.2: `{item}` comes before `{previous}`"
            ),
            K::OutOfOrder {
                detail,
                item,
                previous,
            } => write!(
                f,
                "the {} are listed in ascending order: `{item}` comes before `{previous}`",
                detail.list()
            ),
            K::Repeated { detail, item } => {
                write!(f, "`{item}` is listed twice on the {} line", detail.list())
            }
            K::Duplicate { kind, name, first } => write!(
                f,
                "{} `{name}` is already declared at {first}",
                kind.describe()
            ),
            K::FileName { expected } => {
                write!(f, "the file's header requires the file to be named `{expected}`")
            }
            K::FixedName { kind, name } => {
                let what = match kind {
                    NameKind::ModulePath => "a module",
                    _ => "a function",
                };
                write!(f, "`{name}` has a fixed meaning (§4.7) and cannot name {what}")
            }
            K::OverloadWithoutParameters { name, other } => write!(
                f,
                "`{name}` is also declared at {other}; a function without parameters is never overloaded (§4.6(4))"
            ),
            K::UpperNameInModule { name } => write!(
                f,
                "`{name}` is upper case, so it names a component, which belongs in a prelude part, not in a module"
            ),
            K::TypeInModule { name } => write!(
                f,
                "type `{name}` and the functions of a type belong in a prelude part, not in a module"
            ),
            K::NativeDefinedType { name } => write!(
                f,
                "type `{name}` has a definition, so it has no implementation line; only an opaque type is `native` or `builtin`"
            ),
        }
    }
}

/// A malformed manifest: the file, line and column, and what is wrong.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ManifestError {
    location: Location,
    kind: ManifestErrorKind,
}

impl ManifestError {
    pub(crate) fn new(file: &str, text: &str, range: TextRange, kind: ManifestErrorKind) -> Self {
        ManifestError {
            location: Location::new(file, text, range),
            kind,
        }
    }

    /// Where the fault is.
    #[must_use]
    pub fn location(&self) -> &Location {
        &self.location
    }

    /// The file's name.
    #[must_use]
    pub fn file(&self) -> &str {
        &self.location.file
    }

    /// The line, from 1.
    #[must_use]
    pub fn line(&self) -> u32 {
        self.location.line
    }

    /// The column, from 1, counting characters.
    #[must_use]
    pub fn column(&self) -> u32 {
        self.location.column
    }

    /// The byte range of the faulty text. The README fixes where it begins,
    /// which is what [`ManifestError::line`] and [`ManifestError::column`]
    /// give; where it ends is chosen for a reader and may change.
    #[must_use]
    pub fn range(&self) -> TextRange {
        self.location.range
    }

    /// What is wrong.
    #[must_use]
    pub fn kind(&self) -> &ManifestErrorKind {
        &self.kind
    }
}

impl fmt::Display for ManifestError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.location, self.kind)
    }
}

impl std::error::Error for ManifestError {}

/// The line and column, both from 1, of byte `offset` of `text`, the column
/// counting characters. An offset past the end is taken as the end; one
/// inside a character as that character's start.
pub(crate) fn line_column(text: &str, offset: u32) -> (u32, u32) {
    let mut offset = (offset as usize).min(text.len());
    while !text.is_char_boundary(offset) {
        offset -= 1;
    }
    let before = &text[..offset];
    let line_start = before.rfind('\n').map_or(0, |i| i + 1);
    let line = before.bytes().filter(|&b| b == b'\n').count() + 1;
    let column = before[line_start..].chars().count() + 1;
    (saturate(line), saturate(column))
}

fn saturate(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}
