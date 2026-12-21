//! Why a manifest file, or a set of them, was rejected.
//!
//! A malformed manifest is a fault of the library, not of the program being
//! checked, so it is reported with this error type and never as a
//! diagnostic with a code.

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
pub enum Detail {
    /// The `effects` line.
    Effects,
    /// The `errors` line.
    Errors,
    /// The implementation line: `native <symbol>` or `prelude`.
    Implementation,
}

impl Detail {
    fn describe(self) -> &'static str {
        match self {
            Detail::Effects => "an `effects` line",
            Detail::Errors => "an `errors` line",
            Detail::Implementation => "an implementation line (`native <symbol>` or `prelude`)",
        }
    }

    fn list(self) -> &'static str {
        match self {
            Detail::Effects => "effects",
            Detail::Errors => "errors",
            Detail::Implementation => "implementation",
        }
    }
}

/// The kind of a name that failed its grammar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum NameKind {
    /// A module path after `module`: `std.` and a lower-case name.
    ModulePath,
    /// A prelude label after `prelude`: a lower-case name.
    PreludeLabel,
    /// A function's name after `fn`: a lower-case name, or a type's name, a
    /// dot and a lower-case name.
    Function,
    /// A type's name after `type`: an upper-case name.
    Type,
    /// A type parameter between `<` and `>`: an upper-case name.
    TypeParameter,
    /// An error's name on an `errors` line: an upper-case name.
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
                "a function's name is a lower-case name, or a type's name, a dot and a lower-case name"
            }
            NameKind::Type => "a type's name is an upper-case name",
            NameKind::TypeParameter => "a type parameter is an upper-case name",
            NameKind::Error => "an error's name is an upper-case name",
            NameKind::NativeSymbol => "a native symbol is a lower-case name",
        }
    }
}

/// What two things share a name that must be unique.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DuplicateKind {
    /// Two parameters of one type.
    TypeParameter,
    /// Two functions with the same name and the same signature text in one
    /// namespace (the prelude counts as one namespace).
    Function,
    /// Two types with the same name in one namespace.
    Type,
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
    /// A line that is no comment, blank line, header, entry or detail line.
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
    /// A detail line other than the one due.
    UnexpectedDetail {
        /// The detail line that was due.
        expected: Detail,
        /// The first word of the line found.
        found: String,
    },
    /// A name that does not follow its grammar.
    InvalidName {
        /// What the name names.
        kind: NameKind,
        /// The text found.
        found: String,
    },
    /// A `fn` line with nothing after the name.
    MissingSignature,
    /// A signature that begins with a character other than `(` or `<`.
    SignatureStart {
        /// The character found.
        found: char,
    },
    /// Text after a type's name that is neither a parameter list nor
    /// `" = "` and a definition.
    MalformedTypeLine,
    /// An `effects` or `errors` line with nothing after the keyword.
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
    /// Items of a list separated by something other than `", "`.
    Separator,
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
                "expected a comment, a blank line, `module`, `prelude`, `fn`, `type` or an indented detail line",
            ),
            K::MissingHeader => {
                f.write_str("the file must declare `module std.<name>` or `prelude <label>` first")
            }
            K::MisplacedHeader => f.write_str("a file has exactly one header"),
            K::DetailOutsideEntry => f.write_str("no entry expects a detail line here"),
            K::MissingDetail { expected } => {
                write!(f, "the entry ends here, but {} is due", expected.describe())
            }
            K::UnexpectedDetail { expected, found } => {
                write!(f, "expected {}, found `{found}`", expected.describe())
            }
            K::InvalidName { kind, found } => write!(f, "`{found}`: {}", kind.describe()),
            K::MissingSignature => f.write_str("a function needs a signature after its name"),
            K::SignatureStart { found } => write!(
                f,
                "a signature begins with `(` or `<` right after the name, not with {found:?}"
            ),
            K::MalformedTypeLine => f.write_str(
                "after a type's name only `<parameters>` and then ` = <definition>` may follow",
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
            K::Separator => f.write_str("list items are separated by a comma and one space"),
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

    /// The byte range of the faulty text.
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
