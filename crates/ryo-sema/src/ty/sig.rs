//! Signatures, and the names of library entries.

use super::id::SiteId;
use super::kind::{MapIds, Ty};
use ryo_base::{Span, Symbol};

/// The name of an entry of the standard library: the part it stands in, its
/// name, and its place among the entries of that name there. It says what
/// `ryo_sig::EntryId` says and borrows nothing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct EntryRef {
    /// The part of the library.
    pub part: LibraryPart,
    /// The name as the entry line writes it, such as `len` or
    /// `Password.hash`.
    pub name: Symbol,
    /// Its place, from 0, among the entries of `part` with that name.
    pub overload: u32,
}

/// A part of the standard library.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LibraryPart {
    /// A module, by its path.
    Module(Symbol),
    /// The part of the prelude with this label.
    Prelude(Symbol),
}

impl EntryRef {
    /// The same entry, with its names mapped.
    #[must_use]
    pub fn map_ids(self, map: &mut dyn MapIds) -> EntryRef {
        let part = match self.part {
            LibraryPart::Module(path) => LibraryPart::Module(map.name(path)),
            LibraryPart::Prelude(label) => LibraryPart::Prelude(map.name(label)),
        };
        EntryRef {
            part,
            name: map.name(self.name),
            overload: self.overload,
        }
    }

    pub(super) fn each_name(self, f: &mut dyn FnMut(Symbol)) {
        match self.part {
            LibraryPart::Module(name) | LibraryPart::Prelude(name) => f(name),
        }
        f(self.name);
    }
}

/// A name in a header, with its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Name {
    /// The name.
    pub symbol: Symbol,
    /// Where it stands.
    pub span: Span,
}

/// A type written at an anchor (§5.10), with its place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypeRef {
    /// The type as written.
    pub ty: Ty,
    /// Where it stands.
    pub span: Span,
}

/// The signature of a function of a package, of a client or of the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    /// The type parameters, in order.
    pub type_params: Vec<TypeParamDecl>,
    /// The parameters, in order.
    pub params: Vec<Param>,
    /// The result.
    pub result: ResultType,
}

/// A type parameter of a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TypeParamDecl {
    /// The name.
    pub name: Name,
    /// The bound. A program writes none (§5.9(2)).
    pub bound: Option<Bound>,
}

/// What a type argument must be. A bound is no type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Bound {
    /// A numeric type.
    Number,
    /// A type that has an order.
    Ordered,
    /// A type whose values can be encoded.
    Encodable,
    /// A data type.
    Data,
    /// A record type.
    Record,
    /// The row type of a table.
    Table,
    /// An error type.
    Error,
}

impl Bound {
    /// Every bound.
    pub const ALL: [Bound; 7] = [
        Bound::Number,
        Bound::Ordered,
        Bound::Encodable,
        Bound::Data,
        Bound::Record,
        Bound::Table,
        Bound::Error,
    ];

    /// The word a manifest writes.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Bound::Number => "number",
            Bound::Ordered => "ordered",
            Bound::Encodable => "encodable",
            Bound::Data => "data",
            Bound::Record => "record",
            Bound::Table => "table",
            Bound::Error => "error",
        }
    }
}

/// A parameter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Param {
    /// The name.
    pub name: Name,
    /// What it takes.
    pub form: ParamForm,
    /// The place of its type; empty where the form has none.
    pub type_span: Span,
    /// The default, evaluated at each call that leaves the parameter out.
    pub default: ParamDefault,
}

impl Param {
    /// The type of the argument, where it is one type.
    #[must_use]
    pub const fn ty(&self) -> Option<Ty> {
        match self.form {
            ParamForm::Value(ty) | ParamForm::Updated(ty) => Some(ty),
            ParamForm::Choice(_)
            | ParamForm::Type(_)
            | ParamForm::Job
            | ParamForm::JobRest
            | ParamForm::ContextRest => None,
        }
    }
}

/// The default of a parameter.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParamDefault {
    /// It has none, and every call gives an argument.
    None,
    /// The expression at a site of the program.
    Site(SiteId),
    /// The expression in the library entry. Its body belongs to the entry and
    /// the place of the parameter, so it needs no site.
    Entry,
}

impl ParamDefault {
    /// Whether the parameter may be left out.
    #[must_use]
    pub const fn is_some(self) -> bool {
        !matches!(self, ParamDefault::None)
    }
}

/// What a parameter takes. A program writes only [`Value`](ParamForm::Value);
/// the others are forms of library signatures.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParamForm {
    /// A value of the type.
    Value(Ty),
    /// A value of one of these types, chosen at each call (form 7). A choice
    /// is no type.
    Choice(Vec<Ty>),
    /// A variable that the call changes (form 6).
    Updated(Ty),
    /// The name of a type, which is the type argument at this place (form 2).
    Type(u32),
    /// The name of a job (form 3).
    Job,
    /// The arguments of that job (form 3).
    JobRest,
    /// Contexts, each with a value (form 4).
    ContextRest,
}

/// The result of a function.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResultType {
    /// Written in the header.
    Written(TypeRef),
    /// Not written, and then `void` in a client function or a library entry
    /// and inferred in any other. `None` until it is known, and for good in a
    /// function with type parameters: each of its bodies has its own.
    Inferred(Option<Ty>),
}

impl ResultType {
    /// The type, if it is known.
    #[must_use]
    pub const fn ty(self) -> Option<Ty> {
        match self {
            ResultType::Written(written) => Some(written.ty),
            ResultType::Inferred(ty) => ty,
        }
    }
}
