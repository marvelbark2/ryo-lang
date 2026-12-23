//! Why the reader refuses an entry of the manifest.

use ryo_base::TextRange;
use ryo_sig::{Module, ParamForm};
use std::fmt;

/// A place in a manifest file. [`ryo_sig::Location`] gives the same facts,
/// but only `ryo-sig` can make one.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct Place {
    /// The file's name, such as `core/coll.sig`.
    pub file: Box<str>,
    /// The bytes of the file's text that the place covers.
    pub range: TextRange,
    /// The line of the range's start, from 1.
    pub line: u32,
    /// The column of the range's start, from 1, counting characters.
    pub column: u32,
}

impl Place {
    pub(super) fn new(module: &Module<'_>, range: TextRange) -> Place {
        let (line, column) = module.line_column(range.start());
        Place {
            file: module.file().into(),
            range,
            line,
            column,
        }
    }
}

impl fmt::Display for Place {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.line, self.column)
    }
}

/// An entry of the manifest that the reader refuses: the place, and what is
/// wrong.
///
/// It is a fault of the library, found by the library's own tests, and never
/// one of the program being checked; so it is no
/// [`Diagnostic`](ryo_base::Diagnostic) and has no code.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub struct SignatureError {
    place: Place,
    kind: SignatureErrorKind,
}

impl SignatureError {
    pub(super) fn new(module: &Module<'_>, range: TextRange, kind: SignatureErrorKind) -> Self {
        SignatureError {
            place: Place::new(module, range),
            kind,
        }
    }

    /// Where the fault is.
    #[must_use]
    pub fn place(&self) -> &Place {
        &self.place
    }

    /// The file's name.
    #[must_use]
    pub fn file(&self) -> &str {
        &self.place.file
    }

    /// The line, from 1.
    #[must_use]
    pub fn line(&self) -> u32 {
        self.place.line
    }

    /// The column, from 1, counting characters.
    #[must_use]
    pub fn column(&self) -> u32 {
        self.place.column
    }

    /// The bytes of the faulty text, always inside the entry's line. Where
    /// they begin is part of each [`SignatureErrorKind`]; where they end is
    /// chosen for a reader and may change.
    #[must_use]
    pub fn range(&self) -> TextRange {
        self.place.range
    }

    /// What is wrong.
    #[must_use]
    pub fn kind(&self) -> &SignatureErrorKind {
        &self.kind
    }
}

impl fmt::Display for SignatureError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.place, self.kind)
    }
}

impl std::error::Error for SignatureError {}

/// How a type is written, where it is no name.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TypeForm {
    /// `[T]`.
    List,
    /// `(A) -> B`.
    Function,
    /// `T?`.
    Nullable,
    /// `{ a: T }`.
    Record,
    /// `T.{ a }`.
    Projection,
    /// `(T)`.
    Parenthesised,
}

impl fmt::Display for TypeForm {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            TypeForm::List => "a list type",
            TypeForm::Function => "a function type",
            TypeForm::Nullable => "a nullable type",
            TypeForm::Record => "a record type without a name",
            TypeForm::Projection => "a projection",
            TypeForm::Parenthesised => "a type in parentheses",
        })
    }
}

/// Where the aliases that a member names end, if that is no type of a choice.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AliasEnd {
    /// A built-in word whose values are not held by reference.
    Scalar,
    /// A type that is no name.
    Form(TypeForm),
}

/// What the reader refuses. Of several faults it reports the one that stands
/// first in the line; of two at one place, its own before the parser's.
///
/// Each kind says where it is reported. One rule holds throughout: at the
/// first character of what should be otherwise, as in section 9.3 of
/// `std/sig/README.md`. For a choice that stands or is spaced wrongly that is
/// the `|`, and for a wrong member, the member.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum SignatureErrorKind {
    /// The function's name is a reserved word (§2.5(1)). At the name; after
    /// `Type.`, at what follows the dot. Nothing else of the entry is read.
    ReservedFunctionName {
        /// The word.
        name: Box<str>,
    },
    /// A parameter's name is a reserved word (§2.5(1)). At the name.
    ReservedParameterName {
        /// The word.
        name: Box<str>,
    },
    /// Two parameters have one name, those of every form counted. At the
    /// second name.
    DuplicateParameter {
        /// The name.
        name: Box<str>,
    },

    /// A list of type parameters is empty, has nothing between two commas or
    /// after the last one, or has a bound without a name. At the `,`, `>` or
    /// `:` that stands where the name should have ended.
    MissingTypeParameter,
    /// The spacing of a list of type parameters is not that of
    /// `<T: number, K>`. At the `,` or `:` that has not exactly one space
    /// after it, or at a space that should not be there.
    TypeParameterSpacing,
    /// A type parameter is not named by an upper-case name. At the parameter.
    TypeParameterName {
        /// What stands there.
        found: Box<str>,
    },
    /// A bound is none of the seven words of [`BoundWord`](super::BoundWord).
    /// At the bound; for a `:` with nothing after it, just after the `:`, with
    /// an empty range.
    UnknownBound {
        /// What stands there.
        found: Box<str>,
    },
    /// Something else than a `,` or the `>` follows a bound: a second one, or
    /// a sign. Just after the bound.
    SecondBound,
    /// Two type parameters have one name. At the second one.
    DuplicateTypeParameter {
        /// The name.
        name: Box<str>,
    },

    /// A type argument `type<X>` names something else than one of the
    /// function's type parameters. At the `X`.
    UnknownTypeArgument {
        /// What stands there.
        found: Box<str>,
    },
    /// A parameter whose type begins with `type<X>` and goes on, or that has
    /// a default. At the type.
    TypeArgumentNotAlone,
    /// A parameter whose type is `job` with a `?` or a default. At the type.
    JobNotAlone,
    /// A `...job` that has not exactly one `job` parameter before it. At the
    /// `...`.
    JobArguments {
        /// How many it has.
        jobs: usize,
    },
    /// An entry implemented by `prelude` has a parameter of a form that no
    /// function of a program can have. At the parameter, its `var` included.
    FormInPrelude {
        /// The form.
        form: ParamForm,
    },

    /// The first parameter's type is a choice. At the first `|`; what its
    /// members are is not looked at.
    ChoiceAtFirstParameter,
    /// A choice is a part of another type, or stands in the result. At its
    /// first `|`. One that belongs to an expression makes no choice: the
    /// default of a record type's field may hold a `||` or a pattern (§3.4).
    ChoiceInsideType,
    /// A `|` stands without a space before or after it, or with more than
    /// one. At the `|`. The spaces of a member that is missing are not
    /// judged: `bytes || str` is a [`MissingMember`](Self::MissingMember).
    ChoiceSpacing,
    /// Nothing stands before the first `|`, after the last one, or between
    /// two. At the `|` after the empty place, or before it at the end.
    MissingMember,
    /// A member of a choice is not a named type (§3.4). At the member.
    MemberForm {
        /// How it is written.
        form: TypeForm,
    },
    /// A member is a built-in word whose values are not held by reference;
    /// `void` and `id` count as such, the second because what an id is
    /// depends on its table. At the member.
    ScalarMember {
        /// The word.
        word: Box<str>,
    },
    /// A member is an enum of which no case has fields, or an alias of one.
    /// At the member.
    PlainEnumMember {
        /// The enum's name.
        name: Box<str>,
    },
    /// A member is an alias, and what it stands for is no type of a choice.
    /// At the member.
    AliasMember {
        /// The name of the alias that is the member.
        name: Box<str>,
        /// What its aliases end at.
        end: AliasEnd,
    },
    /// The aliases that a member names lead back to one of them. At the
    /// member.
    AliasCycle {
        /// The first alias met twice.
        name: Box<str>,
    },
    /// A member is a type parameter of the function, or an alias of one. At
    /// the member.
    TypeParameterMember {
        /// The type parameter.
        name: Box<str>,
    },
    /// A member is, or its aliases end at, a name that no type of the library
    /// has. At the member.
    UnknownMember {
        /// The name.
        name: Box<str>,
    },
    /// The declaration of the type that a member names is itself refused:
    /// [`Signatures::definition`](super::Signatures::definition) says why.
    /// At the member.
    UnreadableMember {
        /// The type's name.
        name: Box<str>,
    },
    /// A member is the same type as an earlier one, refinements aside. At the
    /// later member.
    RepeatedMember,
    /// Whether a member is the same type as an earlier one is not known: the
    /// two are so large that the comparison was given up before it found a
    /// difference ([`Signatures::check_overloads`](super::Signatures::check_overloads)
    /// says which types are). At the later member.
    UndecidedMember,

    /// A signature holds a comment, which would hide what follows it. At its
    /// `//`.
    Comment,
    /// Something follows the result of a signature, or a definition: the text
    /// is more than one declaration. At the first character of it. Where the
    /// parser's own first fault is at that very place, it is a
    /// [`Syntax`](Self::Syntax) fault: the type could have gone on there.
    TextAfterEntry,
    /// The grammar finds another parameter, type or default here than
    /// `ryo-sig` did, which knows a text only by its brackets (section 5.1 of
    /// the README). At the first parameter that differs, or at the result.
    OtherSplit,
    /// The language's parser finds a fault. At its first diagnostic; one that
    /// lies past the end of the entry's line is reported at that end.
    Syntax {
        /// The rule that the diagnostic names.
        rule: &'static str,
        /// The diagnostic's message.
        message: Box<str>,
    },

    /// The first parameter has the type that it has in an earlier function
    /// with this name (§4.6(4)). At the later one's name; only
    /// [`check_overloads`](super::check_overloads) finds it.
    SameFirstParameter {
        /// The name of the earlier function.
        first: Place,
    },
    /// Whether the first parameter has the type that it has in an earlier
    /// function with this name is not known, as for
    /// [`UndecidedMember`](Self::UndecidedMember). At the later one's name;
    /// only [`check_overloads`](super::check_overloads) finds it.
    UndecidedFirstParameter {
        /// The name of the earlier function.
        first: Place,
    },
}

impl fmt::Display for SignatureErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use SignatureErrorKind as K;
        match self {
            K::ReservedFunctionName { name } => {
                write!(f, "`{name}` is a reserved word, so it names no function")
            }
            K::ReservedParameterName { name } => {
                write!(f, "`{name}` is a reserved word, so it names no parameter")
            }
            K::DuplicateParameter { name } => write!(f, "two parameters are named `{name}`"),
            K::MissingTypeParameter => f.write_str("a type parameter is missing here"),
            K::TypeParameterSpacing => {
                f.write_str("type parameters are spaced as in `<T: number, K>`")
            }
            K::TypeParameterName { found } => {
                write!(f, "a type parameter has an upper-case name, not `{found}`")
            }
            K::UnknownBound { found } => {
                write!(f, "`{found}` is no bound; the bounds are")?;
                for (i, word) in super::BoundWord::ALL.into_iter().enumerate() {
                    write!(f, "{} `{word}`", if i == 0 { "" } else { "," })?;
                }
                Ok(())
            }
            K::SecondBound => {
                f.write_str("a bound is one word, and only a `,` or the `>` follows it")
            }
            K::DuplicateTypeParameter { name } => {
                write!(f, "two type parameters are named `{name}`")
            }
            K::UnknownTypeArgument { found } => {
                write!(f, "`{found}` is no type parameter of this function")
            }
            K::TypeArgumentNotAlone => {
                f.write_str("a type argument is written `name: type<X>`, with nothing after it")
            }
            K::JobNotAlone => f.write_str("a job is written `name: job`, with nothing after it"),
            K::JobArguments { jobs: 0 } => {
                f.write_str("`...job` has no `job` parameter before it whose arguments it could be")
            }
            K::JobArguments { jobs } => write!(
                f,
                "`...job` has {jobs} `job` parameters before it, and stands for the arguments of one"
            ),
            K::FormInPrelude { form } => {
                let form = match form {
                    ParamForm::UpdatedReceiver => "a `var` parameter",
                    ParamForm::TypeArgument => "a type argument",
                    ParamForm::Job => "a job",
                    ParamForm::JobRest => "the arguments of a job",
                    ParamForm::ContextRest => "contexts",
                    ParamForm::Ordinary => "this parameter",
                };
                write!(
                    f,
                    "an entry implemented by `prelude` is an ordinary function and cannot take {form}"
                )
            }
            K::ChoiceAtFirstParameter => f.write_str(
                "a choice cannot be the first parameter's type; write one overload for each member",
            ),
            K::ChoiceInsideType => f.write_str(
                "a choice stands alone as a parameter's type, never inside another type",
            ),
            K::ChoiceSpacing => f.write_str("a `|` has one space before it and one after it"),
            K::MissingMember => f.write_str("a member of the choice is missing beside this `|`"),
            K::MemberForm { form } => {
                write!(f, "a member of a choice is a named type, not {form}")
            }
            K::ScalarMember { word } => write!(
                f,
                "a member of a choice is held by reference, and `{word}` is not"
            ),
            K::PlainEnumMember { name } => write!(
                f,
                "a member of a choice is held by reference, and `{name}` is an enum without fields"
            ),
            K::AliasMember { name, end } => {
                write!(
                    f,
                    "a member of a choice is held by reference, and `{name}` stands for "
                )?;
                match end {
                    AliasEnd::Scalar => f.write_str("a scalar"),
                    AliasEnd::Form(form) => write!(f, "{form}"),
                }
            }
            K::AliasCycle { name } => write!(f, "the alias `{name}` stands for itself"),
            K::TypeParameterMember { name } => {
                write!(
                    f,
                    "a member of a choice cannot be the type parameter `{name}`"
                )
            }
            K::UnknownMember { name } => write!(f, "the library declares no type `{name}`"),
            K::UnreadableMember { name } => {
                write!(f, "the declaration of `{name}` cannot be read")
            }
            K::RepeatedMember => f.write_str("this member is the same type as an earlier one"),
            K::UndecidedMember => f.write_str(
                "this member and an earlier one are too large to compare: \
                 the comparison was given up before it found a difference",
            ),
            K::Comment => f.write_str("a signature holds no comment"),
            K::TextAfterEntry => f.write_str("the declaration has ended before this text"),
            K::OtherSplit => f.write_str(
                "the grammar reads this otherwise than the split of the signature at its commas",
            ),
            K::Syntax { rule, message } => write!(f, "{message} ({rule})"),
            K::SameFirstParameter { first } => write!(
                f,
                "the first parameter has the same type as that of the function of this name at {first}"
            ),
            K::UndecidedFirstParameter { first } => write!(
                f,
                "the first parameter's type and that of the function of this name at {first} are \
                 too large to compare: the comparison was given up before it found a difference"
            ),
        }
    }
}
