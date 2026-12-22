//! Packages, modules and declarations: everything outside of the bodies.

use super::body::ErrorSet;
use super::{ModuleId, PackageId};
use crate::ty::{DefId, EntryRef, LibraryPart, Name, PolicyAction, Signature, SiteId, Ty, TypeRef};
use ryo_base::{FileId, Span, Symbol};
use ryo_sig::Effects;

/// A package of the program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// Its name.
    pub name: Symbol,
    /// Its edition (§25.6).
    pub edition: Box<str>,
    /// Its modules, in the order of their paths.
    pub modules: Vec<ModuleId>,
}

/// A module: the files of one directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Module {
    /// The package it belongs to.
    pub package: PackageId,
    /// Its path in the package, `a.b`; empty for the root module.
    pub path: Box<str>,
    /// Its files, in the order of their names.
    pub files: Vec<ModuleFile>,
    /// Its declarations, in the order of files and positions. Members of
    /// groups and functions of clients are in the declarations around them.
    pub defs: Vec<DefId>,
}

/// A file of a module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleFile {
    /// The file.
    pub file: FileId,
    /// Its name, by which the files of a module are ordered.
    pub name: Box<str>,
}

/// Where a definition stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Parent {
    /// In the standard library.
    Library(LibraryPart),
    /// At the top level of a module.
    Module(ModuleId),
    /// In a `group` or a `client`.
    Def(DefId),
}

/// Which word stands before a declaration, and so who can name it (§4.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Visibility {
    /// `private`: only its own file.
    File,
    /// Neither word: the files of its own module.
    Module,
    /// `pub`: every module of its package. Packages that depend on this one
    /// see it only if its module is the root module, so whoever asks for
    /// another package looks at [`Module::path`], too.
    Public,
}

/// A definition.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Def {
    /// Where it stands.
    pub parent: Parent,
    /// Its name, if this kind of declaration has one.
    pub name: Option<Name>,
    /// The whole declaration.
    pub span: Span,
    /// Who can name it.
    pub visibility: Visibility,
    /// What it declares.
    pub kind: DefKind,
    /// The names in its header that are no part of it, in the order written.
    pub mentions: Vec<Mention>,
}

/// A name that is written, but that no node and no part of a header stands
/// for. A [`TypeRef`] has one type and one span, whatever is in it;
/// `[Berth.{ name }]` names a table and a field, and an editor asks for each.
/// In the same way `Mode.dry` is one node that has the case. So a header and a
/// body keep these names in a list beside their nodes, for
/// [`Program::at`](super::Program::at) alone: they add nothing to what a
/// program means, and the printed form leaves them out, as it does spans.
///
/// The words that the language gives a meaning, such as `int` and `map`, are
/// not in the list, and neither is the module in `tides.Kind`: which module a
/// name stands for is known to name resolution, not to the checked program.
/// The signature of a library entry has no list, for it is read from a
/// manifest.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Mention {
    /// The name of a declared type or a type parameter, in a written type or
    /// before a case, as in `Mode.dry`. The type is the one that begins there,
    /// with its arguments. In a body for given type arguments a parameter is
    /// still the parameter, not its argument.
    Type(TypeRef),
    /// The name of a field or relation, in a projection such as
    /// `Berth.{ name }` or in a record type written in place.
    Field {
        /// The type whose field it is; for one of a relation in a projection,
        /// the row type of the other table.
        of: Ty,
        /// The name.
        name: Name,
    },
    /// The name of a client before one of its functions, as in `tides.at`.
    Client {
        /// The client.
        def: DefId,
        /// Where its name stands.
        span: Span,
    },
}

/// What a definition declares: the fourteen kinds of §3.2, the member of a
/// `client`, and an opaque type of the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DefKind {
    /// `use`.
    Use(UseDecl),
    /// `let`. Its value is a body.
    Let(LetDecl),
    /// `fn`: a function or a component.
    Function(FunctionDecl),
    /// `type`: a record type or an alias. Its contents, like those of the
    /// next three, are in the [type table](crate::ty::Types::contents).
    Type(TypeDecl),
    /// `enum`.
    Enum(TypeDecl),
    /// `error`.
    Error(TypeDecl),
    /// `table`.
    Table(TypeDecl),
    /// A type of the library whose values only the library makes.
    Opaque(TypeDecl),
    /// A route.
    Route(RouteDecl),
    /// `group`.
    Group(GroupDecl),
    /// `context`. Its value is a body.
    Context(ContextDecl),
    /// `job`.
    Job(JobDecl),
    /// `on`.
    On(OnDecl),
    /// `client`.
    Client(ClientDecl),
    /// A function of a `client`.
    ClientFn(ClientFnDecl),
    /// `test`.
    Test(TestDecl),
}

/// What a name in a header stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Target {
    /// A definition.
    Def(DefId),
    /// A function of the library. An import stands for every entry with its
    /// name, so the overload says nothing there.
    Entry(EntryRef),
    /// Nothing: an error was reported for it.
    Error,
}

/// A name in a header that stands for something, such as `f` in `=> f` or
/// the event of an `on`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderRef {
    /// The name as written, with the path before it.
    pub name: Name,
    /// What it stands for.
    pub target: Target,
}

/// `use`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UseDecl {
    /// The path as written.
    pub path: Name,
    /// What it leads to.
    pub module: UseModule,
    /// The names in braces. Without braces the module itself is imported,
    /// under the last name of its path.
    ///
    /// A name of a module of the program that stands for several functions has
    /// one [`HeaderRef`] for each that the file can see, all with that one
    /// name and in the order of their ids. A name of the
    /// library has one in all: its [`Target::Entry`] is any of the overloads,
    /// and stands for the others too.
    pub names: Option<Vec<HeaderRef>>,
}

/// What the path of a `use` leads to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum UseModule {
    /// A module of the program.
    Module(ModuleId),
    /// A module of the library, by its path, such as `std.log`; or `std`, its
    /// root, which has the names of the prelude (§4.5(3)): what those stand for
    /// is a definition or an entry of a [`LibraryPart::Prelude`], whichever
    /// part of the prelude it is.
    ///
    /// [`LibraryPart::Prelude`]: crate::ty::LibraryPart::Prelude
    Library(Symbol),
    /// Nothing: an error was reported for it.
    Error,
}

/// A top-level `let`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LetDecl {
    /// The type, if one is written.
    pub written: Option<TypeRef>,
    /// The type it has, once its value is checked.
    pub ty: Option<Ty>,
    /// Its place in the order in which the values are evaluated (§11.2), once
    /// a later task has found it.
    pub order: Option<u32>,
}

/// `fn`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionDecl {
    /// The signature.
    pub signature: Signature,
    /// Whether it is a component (§14.5).
    pub component: bool,
}

/// The header of a declared type: the places of what the type table holds
/// without places. Both say the same, which the verifier checks: a part that
/// was refused, such as the second of two fields with one name, is in
/// neither.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeDecl {
    /// Its parts, in the order written.
    pub parts: Vec<HeaderPart>,
}

/// A part of the header of a declared type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeaderPart {
    /// What it is.
    pub kind: PartKind,
    /// Its name, if it has one.
    pub name: Option<Name>,
    /// Its type, if it has one.
    pub ty: Option<TypeRef>,
    /// Where it stands.
    pub span: Span,
}

/// What a part of the header of a declared type is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PartKind {
    /// A type parameter.
    TypeParam,
    /// The type that an alias stands for.
    Alias,
    /// A field of a record type, a case or an error; for a case, the place
    /// of the case.
    Field(Option<u32>),
    /// `...T`.
    Spread,
    /// A `require` line.
    Invariant,
    /// A case of an enum.
    Case,
    /// The status of an error.
    Status,
    /// A stored field or to-one relation of a table.
    Column,
    /// A to-many relation of a table.
    ToMany,
    /// The name after `via`. It stands for what it names: a column of the
    /// other table, or the join table.
    Via,
    /// `index(…)`. Its columns are the parts after it.
    Index,
    /// `unique(…)`. Its columns are the parts after it.
    Unique,
    /// The name of a column in `index(…)` or `unique(…)`.
    KeyColumn,
    /// A policy.
    Policy(PolicyAction),
    /// The text after `as`, of a table or a column. It is a name in the
    /// database, so [`Program::at`](super::Program::at) finds no meaning.
    StoredName,
}

/// How a route is asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Verb {
    /// `get`.
    Get,
    /// `post`.
    Post,
    /// `put`.
    Put,
    /// `patch`.
    Patch,
    /// `delete`.
    Delete,
    /// `ws`.
    Ws,
}

/// A path in a header.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RoutePath {
    /// Its segments, in order; none for `/`.
    pub segments: Vec<Segment>,
    /// Where it stands.
    pub span: Span,
}

/// A segment of a path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Segment {
    /// Text.
    Literal {
        /// The text.
        text: Box<str>,
        /// Where it stands.
        span: Span,
    },
    /// `{p}`, or `{p.f}` for a row found by a unique field.
    Param {
        /// The parameter. In the path of a group it is one of each route in
        /// the group, so it stands for no single one.
        name: Name,
        /// The field.
        field: Option<Name>,
    },
    /// `{p...}`: the rest of the path.
    Rest(Name),
}

/// An option after `with`. Its value is a body.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OptionDecl {
    /// Its name.
    pub name: Name,
    /// Its value.
    pub site: SiteId,
}

/// A route. What it does is a body; for one written `=> f`, that is a call
/// of `f` with the parameters, so that its result has a place where it is
/// converted (§13.1(4)).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteDecl {
    /// How it is asked for.
    pub verb: Verb,
    /// Its path, without those of the groups around it.
    pub path: RoutePath,
    /// Its parameters; for one written `=> f` without any, those of `f`.
    pub params: Vec<RouteParam>,
    /// Its options.
    pub options: Vec<OptionDecl>,
    /// The function of `=> f`.
    pub handler: Option<HeaderRef>,
}

/// A parameter of a route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteParam {
    /// Its name.
    pub name: Name,
    /// Its type.
    pub ty: TypeRef,
    /// The query behind `in`. Its value is a body.
    pub scope: Option<SiteId>,
    /// The default. Its value is a body.
    pub default: Option<SiteId>,
    /// Where its value comes from, once a later task has found it.
    pub origin: Option<Origin>,
}

/// Where a parameter of a route comes from (§12.4), or where one of a client
/// function goes to (§23.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Origin {
    /// A segment of the path.
    Path,
    /// The rest of the path.
    PathRest,
    /// The row that a segment of the path names: by its key, or by this
    /// unique field.
    PathRow(Option<Symbol>),
    /// The row that a key of the query string names.
    QueryRow,
    /// The connection.
    Connection,
    /// The token of the link that was followed.
    LinkToken,
    /// The body, decoded to a record.
    RecordBody,
    /// The query string, decoded to a record.
    RecordQuery,
    /// The body as it arrives.
    RawBody,
    /// The body as `json`, whatever it holds.
    JsonBody,
    /// A key of the query string.
    QueryKey,
}

/// `group`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupDecl {
    /// Its path, if it has one.
    pub path: Option<RoutePath>,
    /// Its options.
    pub options: Vec<OptionDecl>,
    /// Its members, in order.
    pub members: Vec<GroupMember>,
}

/// A member of a group.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GroupMember {
    /// A route or a group.
    Def(DefId),
    /// A `require`. Its body is a block with that one statement, so what is
    /// written after `else` is kept.
    Guard(SiteId),
}

/// `context`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ContextDecl {
    /// Its type.
    pub ty: TypeRef,
}

/// `job`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobDecl {
    /// Its parameters and its result, which is `void`.
    pub signature: Signature,
    /// Its options.
    pub options: Vec<OptionDecl>,
}

/// `on`. What it does is a body, as for a route.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OnDecl {
    /// The event.
    pub event: HeaderRef,
    /// The name of the parameter; none for one written `=> f`.
    pub param: Option<Name>,
    /// Its options.
    pub options: Vec<OptionDecl>,
    /// The function of `=> f`.
    pub handler: Option<HeaderRef>,
}

/// `client`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientDecl {
    /// Its options.
    pub options: Vec<OptionDecl>,
    /// Its functions, in order.
    pub functions: Vec<DefId>,
}

/// A function of a client. It has no body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientFnDecl {
    /// The signature.
    pub signature: Signature,
    /// How the other side is asked; never [`Verb::Ws`].
    pub verb: Verb,
    /// The path, without the client's base.
    pub path: RoutePath,
    /// Where the argument of each parameter goes, once a later task has found
    /// it.
    pub origins: Vec<Option<Origin>>,
    /// Its options.
    pub options: Vec<OptionDecl>,
    /// The errors that can leave a call, once computed.
    pub errors: Option<ErrorSet>,
    /// The effects of a call, once computed.
    pub effects: Option<Effects>,
}

/// `test`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TestDecl {
    /// Its title, after the escapes of the literal.
    pub title: Box<str>,
}

/// A place in a header where an expression stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Site {
    /// The declaration it belongs to.
    pub owner: DefId,
    /// What the expression is.
    pub kind: SiteKind,
    /// Where it stands.
    pub span: Span,
}

/// What the expression at a site is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SiteKind {
    /// The default of the parameter at this place.
    ParamDefault(u32),
    /// The default of a field of a record type, a case or an error, or of a
    /// column.
    FieldDefault {
        /// For a field of a case, the place of the case: two cases may have a
        /// field of one name.
        case: Option<u32>,
        /// The name of the field or column.
        field: Symbol,
    },
    /// The condition of a `require` line.
    Invariant,
    /// The condition of a policy.
    Policy(PolicyAction),
    /// The value of the option with this name.
    Option(Symbol),
    /// The query behind `in` of the parameter at this place.
    Scope(u32),
    /// A `require` in a group.
    Guard,
}

impl SiteKind {
    /// What the body of such a site is for.
    #[must_use]
    pub const fn body_kind(self) -> super::BodyKind {
        match self {
            SiteKind::ParamDefault(_) | SiteKind::FieldDefault { .. } => super::BodyKind::Default,
            SiteKind::Invariant => super::BodyKind::Invariant,
            SiteKind::Policy(_) => super::BodyKind::Policy,
            SiteKind::Option(_) => super::BodyKind::Option,
            SiteKind::Scope(_) => super::BodyKind::Scope,
            SiteKind::Guard => super::BodyKind::Guard,
        }
    }
}

impl DefKind {
    /// What the body of such a definition is for; `None` if it has none.
    #[must_use]
    pub const fn body_kind(&self) -> Option<super::BodyKind> {
        match self {
            DefKind::Let(_) => Some(super::BodyKind::Let),
            DefKind::Function(_) => Some(super::BodyKind::Function),
            DefKind::Route(_) => Some(super::BodyKind::Route),
            DefKind::Context(_) => Some(super::BodyKind::Context),
            DefKind::Job(_) => Some(super::BodyKind::Job),
            DefKind::On(_) => Some(super::BodyKind::Handler),
            DefKind::Test(_) => Some(super::BodyKind::Test),
            DefKind::Use(_)
            | DefKind::Type(_)
            | DefKind::Enum(_)
            | DefKind::Error(_)
            | DefKind::Table(_)
            | DefKind::Opaque(_)
            | DefKind::Group(_)
            | DefKind::Client(_)
            | DefKind::ClientFn(_) => None,
        }
    }

    /// The signature, if it has one.
    #[must_use]
    pub const fn signature(&self) -> Option<&Signature> {
        match self {
            DefKind::Function(decl) => Some(&decl.signature),
            DefKind::Job(decl) => Some(&decl.signature),
            DefKind::ClientFn(decl) => Some(&decl.signature),
            _ => None,
        }
    }

    /// The options, if it can have some.
    #[must_use]
    pub fn options(&self) -> &[OptionDecl] {
        match self {
            DefKind::Route(decl) => &decl.options,
            DefKind::Group(decl) => &decl.options,
            DefKind::Job(decl) => &decl.options,
            DefKind::On(decl) => &decl.options,
            DefKind::Client(decl) => &decl.options,
            DefKind::ClientFn(decl) => &decl.options,
            _ => &[],
        }
    }
}

/// What a program knows of a library entry that it uses.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LibraryEntry {
    /// The signature. The defaults of its parameters are bodies whose owner
    /// is [`BodyOwner::EntryDefault`](super::BodyOwner::EntryDefault).
    pub signature: Signature,
    /// What runs when it is called.
    pub implementation: Implementation,
}

/// What runs when a library entry is called.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Implementation {
    /// Native code.
    Native,
    /// A function written in Ryo. It has one more type parameter for each
    /// parameter of form 7, in their order, and bodies like any other.
    Prelude {
        /// The function; `None` if the program lacks its source.
        function: Option<DefId>,
    },
}
