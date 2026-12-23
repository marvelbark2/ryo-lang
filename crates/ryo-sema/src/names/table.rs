//! What name resolution gives: the meaning of every name of a file.

use super::flat::At;
use crate::hir::ContextRef;
use crate::ty::{DefId, EntryRef, Id, ids};
use ryo_base::{FileId, Symbol};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::tree::NodeId;

use crate::hir::{ModuleId, PackageId};

ids! {
    /// A local variable of a file: a parameter, a `let` or whatever else
    /// binds a name inside of a declaration. It has an id for name resolution
    /// alone; a body numbers its own locals.
    BindingId;
    /// A name in a file that is called.
    CalledId;
    /// A directory of a package that holds no source files itself.
    StepId;
}

/// What the name at a token stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Resolution {
    /// A local variable, where it is bound and where it is used.
    Binding(BindingId),
    /// A type parameter.
    TypeParam {
        /// The declaration that has it.
        owner: DefId,
        /// Its place in the list of that declaration.
        index: u32,
    },
    /// In an invariant: the field or column with this name of the type or
    /// table that it stands in, or the `id` that every row has.
    OwnField(Symbol),
    /// Something that the file finds outside of the declaration.
    Item(Item),
    /// The name stands directly before the arguments or the trailing block
    /// of a call. What is called may depend on types (§4.6(3)).
    Called(CalledId),
}

/// What a name means at the levels around a declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Item {
    /// A declaration of the program that is no function and no context, or a
    /// type of the library.
    Def(DefId),
    /// A context, `req` included.
    Context(ContextRef),
    /// The functions with the name that one level has and the file can see,
    /// components included. [`Names::functions_in`](super::Names::functions_in)
    /// lists them.
    Functions(FunctionSet),
    /// The functions of the library with the name.
    /// [`Names::entries_in`](super::Names::entries_in) lists them.
    LibraryFunctions(EntrySet),
    /// A module of the program.
    Module(ModuleId),
    /// A package that this one depends on.
    Package(PackageId),
    /// A module of the library, by its path, such as `std.log`.
    LibraryModule(Symbol),
    /// The root of the library.
    Std,
    /// A directory that has modules below it and is none itself.
    Step(StepId),
    /// The type that a word of the language names.
    Builtin(Builtin),
    /// In an expression: such a word that the prelude has functions for too.
    /// Both stay possible; which one is meant depends on the place (SFI-84).
    BuiltinOrFunctions(Builtin, EntrySet),
    /// The construct `Deferred` of markup, which is no entry of the library.
    Deferred,
    /// Nothing: a mistake that has its report, or something that depends on
    /// one.
    Error,
}

impl Item {
    /// Whether a name can follow it after a `.` as a part of a path.
    #[must_use]
    pub const fn is_module(self) -> bool {
        matches!(
            self,
            Item::Module(_) | Item::Package(_) | Item::LibraryModule(_) | Item::Std | Item::Step(_)
        )
    }
}

/// Functions of the program with one name, as one level has them, in the
/// order of their ids. Two sets are equal if they hold the same functions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FunctionSet {
    pub(super) start: u32,
    pub(super) len: u32,
}

/// Functions of the library with one name, in the order of the library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntrySet {
    pub(super) start: u32,
    pub(super) len: u32,
}

/// What a lookup finds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Lookup {
    /// The meaning at the first level that has one.
    Found(Item),
    /// No level has the name, but this declaration would be at one if the
    /// file could see it.
    Hidden(DefId),
    /// Nothing has the name.
    Nothing(Missing),
}

/// Whether a name that nothing has is a mistake of its own.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Missing {
    /// It is, and nothing was said about it so far.
    Unknown,
    /// The package can have a declaration with the name where the parser found
    /// a mistake, which has its report: say nothing.
    Unread,
    /// `ryo.toml` has dependencies that could not be read, which has its
    /// report. Before a `.` the name may be one of them: say nothing there.
    /// Anywhere else it is a mistake, for a package is no value.
    Dependencies,
}

impl Missing {
    /// Whether the name has to be reported where it stands. `is_head` says
    /// that a `.` and another name follow it, and none is before it.
    #[must_use]
    pub const fn is_mistake(self, is_head: bool) -> bool {
        match self {
            Missing::Unknown => true,
            Missing::Unread => false,
            Missing::Dependencies => !is_head,
        }
    }
}

/// What one level offers to a call.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Candidate {
    /// Functions of the program.
    Functions(FunctionSet),
    /// A top-level `let`, which can be called if its type is that of a
    /// function. That it is a candidate at its level is an interim reading.
    Let(DefId),
    /// Functions of the library.
    Library(EntrySet),
}

/// A name that is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Called {
    /// The nearest variable with the name. If its type is that of a function
    /// it is what is called, and otherwise it hides nothing (§4.6(3)).
    pub inner: Option<Inner>,
    /// What else can be called.
    pub outer: Outer,
}

/// A variable that a called name can stand for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Inner {
    /// A local variable.
    Binding(BindingId),
    /// In an invariant: a field or column of the type or table around it.
    OwnField(Symbol),
    /// After a `.` in a `parallel`: the variable of another branch, which
    /// cannot be used here (§11.6(2)). If the types show that the call means
    /// this name and no member of the value before the `.`, it is a mistake,
    /// whichever function has the name too. A name that §4.7 fixes is never
    /// here, because it was refused where it is bound.
    OtherBranch {
        /// The start of the token that binds the variable, where the table has
        /// its [`Resolution::Binding`].
        at: u32,
    },
}

/// What a called name can stand for outside of the declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Outer {
    /// What the first level with the name has, if that is no function and no
    /// `let`; or a word of the language, whether the prelude has functions
    /// for it or not.
    Item(Item),
    /// The functions, level by level, the nearest first.
    /// [`FileNames::candidates`] lists them. There are none if only a
    /// variable has the name.
    Candidates(CandidateList),
}

/// Candidates of a called name in a file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct CandidateList {
    pub(super) start: u32,
    pub(super) len: u32,
}

/// A local variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Binding {
    /// Its name.
    pub name: Symbol,
    /// Where it is bound, by the start of the name's token; the token is as
    /// long as the name.
    pub at: u32,
    /// What binds it.
    pub binder: Binder,
}

/// What binds a local variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Binder {
    /// A parameter of a function, a component, a job, a route or a function
    /// of a client.
    Param,
    /// The event of an `on`.
    Event,
    /// `let`.
    Let,
    /// `var`.
    Var,
    /// `for`.
    For,
    /// A parameter of a lambda or a trailing block.
    Lambda,
    /// `catch`, with a name and no pattern.
    Catch,
    /// A pattern.
    Pattern,
}

/// The names of one file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileNames {
    pub(super) file: FileId,
    pub(super) entries: Vec<(u32, Resolution)>,
    pub(super) bindings: Vec<Binding>,
    pub(super) called: Vec<Called>,
    pub(super) candidates: Vec<Candidate>,
}

impl FileNames {
    pub(super) const fn new(file: FileId) -> FileNames {
        FileNames {
            file,
            entries: Vec::new(),
            bindings: Vec::new(),
            called: Vec::new(),
            candidates: Vec::new(),
        }
    }

    /// The file.
    #[must_use]
    pub const fn file(&self) -> FileId {
        self.file
    }

    /// What the name that begins at this offset stands for. `None` if name
    /// resolution leaves it open: see [the list](super#what-is-left-open).
    #[must_use]
    pub fn at(&self, start: u32) -> Option<Resolution> {
        let found = self.entries.binary_search_by_key(&start, |one| one.0);
        found.ok().map(|place| self.entries[place].1)
    }

    /// Every resolution with the start of its token, in the order of the
    /// text, one for a token.
    #[must_use]
    pub fn entries(&self) -> &[(u32, Resolution)] {
        &self.entries
    }

    /// The local variables, by their ids. Those of one declaration follow
    /// each other.
    #[must_use]
    pub fn bindings(&self) -> &[Binding] {
        &self.bindings
    }

    /// A local variable.
    ///
    /// # Panics
    ///
    /// If the id is of another file.
    #[must_use]
    pub fn binding(&self, id: BindingId) -> Binding {
        self.bindings[id.index()]
    }

    /// A called name.
    ///
    /// # Panics
    ///
    /// If the id is of another file.
    #[must_use]
    pub fn called(&self, id: CalledId) -> Called {
        self.called[id.index()]
    }

    /// The candidates of a called name, the nearest level first.
    ///
    /// # Panics
    ///
    /// If the list is of another file.
    #[must_use]
    pub fn candidates(&self, list: CandidateList) -> &[Candidate] {
        &self.candidates[list.start as usize..][..list.len as usize]
    }
}

/// A declaration in a source file: where its syntax is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Declaration {
    /// The definition that stands for it.
    pub def: DefId,
    /// Its file.
    pub file: FileId,
    /// The kind of its node, such as `FN_DECL`.
    pub kind: SyntaxKind,
    /// Its node in the tree of the file.
    pub node: NodeId,
    /// Whether the parser found a mistake in it. Nothing was said about the
    /// names in such a declaration, and a later step should say nothing about
    /// what is in it either: one mistake would be reported again as others.
    ///
    /// What counts is the whole top-level declaration, with all that follows
    /// it before the next one begins: an error of the parser at a place there,
    /// or a node `ERROR`. A route or a group in a `group` and a function of a
    /// `client` have the answer of the declaration that they stand in, wherever
    /// in it the mistake is. Bytes that are no text (`SRC0001`) are not
    /// counted, for the parser reads the file without them; and what is wrong
    /// before the first declaration of a file belongs to none.
    pub unparsed: bool,
    /// Its place in the packed tree.
    pub(super) at: At,
}

/// An entry of the prelude that is written in Ryo, with its body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PreludeBody {
    /// The entry.
    pub entry: EntryRef,
    /// The function that is its body.
    pub function: DefId,
}

macro_rules! builtins {
    ($($(#[$meta:meta])* $name:ident $text:literal;)*) => {
        /// A word that names a type wherever a type is written (§3.4).
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        pub enum Builtin {
            $($(#[$meta])* $name,)*
        }

        impl Builtin {
            /// Every one, in the order of the grammar.
            pub const ALL: &[Builtin] = &[$(Builtin::$name),*];

            /// The word.
            #[must_use]
            pub const fn text(self) -> &'static str {
                match self {
                    $(Builtin::$name => $text,)*
                }
            }

            /// The type that a word names.
            #[must_use]
            pub fn from_text(text: &str) -> Option<Builtin> {
                match text {
                    $($text => Some(Builtin::$name),)*
                    _ => None,
                }
            }
        }
    };
}

builtins! {
    /// `bool`.
    Bool "bool";
    /// `int`.
    Int "int";
    /// `decimal`.
    Decimal "decimal";
    /// `float`.
    Float "float";
    /// `str`.
    Str "str";
    /// `bytes`.
    Bytes "bytes";
    /// `time`.
    Time "time";
    /// `date`.
    Date "date";
    /// `duration`.
    Duration "duration";
    /// `id`.
    Id "id";
    /// `json`.
    Json "json";
    /// `html`.
    Html "html";
    /// `secret`.
    Secret "secret";
    /// `map`.
    Map "map";
    /// `stream`.
    Stream "stream";
    /// `query`.
    Query "query";
    /// `void`.
    Void "void";
}
