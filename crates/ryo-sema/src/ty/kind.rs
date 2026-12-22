//! What a type is: the view that consumers match, and its parts.

use super::id::{Cond, DefId, Id, SiteId, SiteUse, ids};
use super::sig::EntryRef;
use ryo_base::{Span, Symbol};
use std::fmt;
use std::num::NonZeroU32;

ids! {
    /// A type as the program writes it: with declared names, the written
    /// order of fields, and defaults. Two of them may be one type; whether
    /// they are is [`Types::same`](super::Types::same).
    Ty;
    /// The identity of a type (§5.4(1), §5.5(2)): equal ids are equal types,
    /// and different ids are different types.
    TypeId;
}

macro_rules! constants {
    ($($(#[$meta:meta])* $name:ident = $number:literal;)*) => {
        /// The types that every table holds from the start, under the same
        /// ids.
        impl Ty {
            $($(#[$meta])* pub const $name: Ty = match NonZeroU32::new($number) {
                Some(number) => Ty(number),
                None => panic!("ids start at 1"),
            };)*
        }
    };
}

constants! {
    /// `bool`.
    BOOL = 1;
    /// `int`.
    INT = 2;
    /// `decimal`.
    DECIMAL = 3;
    /// `float`.
    FLOAT = 4;
    /// `str`.
    STR = 5;
    /// `bytes`.
    BYTES = 6;
    /// `time`.
    TIME = 7;
    /// `date`.
    DATE = 8;
    /// `duration`.
    DURATION = 9;
    /// `json`.
    JSON = 10;
    /// `html`.
    HTML = 11;
    /// `secret`.
    SECRET = 12;
    /// `void`.
    VOID = 13;
    /// See [`TyKind::Never`].
    NEVER = 14;
    /// See [`TyKind::Null`].
    NULL = 15;
    /// See [`TyKind::Error`].
    ERROR = 16;
    /// See [`TyKind::Placeholder`].
    PLACEHOLDER = 17;
}

impl TypeId {
    /// The identity as a type: its fields stand in the order of their names,
    /// without defaults, and no name of a record or an alias is left in it.
    #[must_use]
    pub const fn as_ty(self) -> Ty {
        Ty(self.0)
    }

    pub(super) const fn of(ty: Ty) -> TypeId {
        TypeId(ty.0)
    }
}

/// The twelve built-in types that have no parts (§5.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Scalar {
    /// `bool`.
    Bool,
    /// `int`.
    Int,
    /// `decimal`.
    Decimal,
    /// `float`.
    Float,
    /// `str`.
    Str,
    /// `bytes`.
    Bytes,
    /// `time`.
    Time,
    /// `date`.
    Date,
    /// `duration`.
    Duration,
    /// `json`.
    Json,
    /// `html`.
    Html,
    /// `secret`.
    Secret,
}

impl Scalar {
    /// Every scalar, in the order of §5.1.
    pub const ALL: [Scalar; 12] = [
        Scalar::Bool,
        Scalar::Int,
        Scalar::Decimal,
        Scalar::Float,
        Scalar::Str,
        Scalar::Bytes,
        Scalar::Time,
        Scalar::Date,
        Scalar::Duration,
        Scalar::Json,
        Scalar::Html,
        Scalar::Secret,
    ];

    /// The type.
    #[must_use]
    pub fn ty(self) -> Ty {
        Id::new(self as usize)
    }

    /// The word the source writes.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Scalar::Bool => "bool",
            Scalar::Int => "int",
            Scalar::Decimal => "decimal",
            Scalar::Float => "float",
            Scalar::Str => "str",
            Scalar::Bytes => "bytes",
            Scalar::Time => "time",
            Scalar::Date => "date",
            Scalar::Duration => "duration",
            Scalar::Json => "json",
            Scalar::Html => "html",
            Scalar::Secret => "secret",
        }
    }
}

/// What a type is, as written. A name stays a name:
/// [`Types::resolve`](super::Types::resolve) sees through aliases, and
/// [`Types::fields`](super::Types::fields) reads the fields of anything that
/// has some.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum TyKind<'a> {
    /// A built-in type without parts.
    Scalar(Scalar),
    /// `void`: no value.
    Void,
    /// `id<T>`; the part is the row type `T`, or a type parameter.
    Id(Ty),
    /// `[T]`.
    List(Ty),
    /// `map<K, V>`.
    Map(Ty, Ty),
    /// `stream<T>`.
    Stream(Ty),
    /// `query<T>`.
    Query(Ty),
    /// `T?`.
    Nullable(Ty),
    /// A record type written in place, or the identity of a record type.
    Record(&'a [Field]),
    /// `(A, B) -> R`.
    Function(&'a [Ty], Ty),
    /// A refinement: a base, and conditions added to it (§5.5).
    Refined(Ty, &'a [Cond]),
    /// A declared type by its name, with its type arguments: a record type,
    /// an alias, an enum, an error, the row of a table or an opaque type of
    /// the library. [`Types::decl_kind`](super::Types::decl_kind) says which.
    Declared(DefId, &'a [Ty]),
    /// The identity, without its invariants, of a declared record type that
    /// reaches itself (SFI-58). It is never written: only identities and
    /// [`Types::base`](super::Types::base) yield it.
    Recursive(DefId, &'a [Ty]),
    /// A type parameter, inside the declaration or the library entry that
    /// has it.
    Param(TypeParam),
    /// What `return`, `throw` and a call of a function that ends no other
    /// way have for a type: control never comes back with a value.
    Never,
    /// The type of `null` where no type is expected.
    Null,
    /// The type of what an error was reported for. Passes skip it, and
    /// nothing is reported again because of it.
    Error,
    /// The placeholder of SFI-80: no value has it, and it satisfies every
    /// bound.
    Placeholder,
}

/// A field of a record type as written.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Field {
    /// The name.
    pub name: Symbol,
    /// The type as written, without the `?` of an optional field.
    pub ty: Ty,
    /// 0 for required, 1 for optional, else a default's number plus 2: a
    /// million record types hold several million fields.
    presence: u32,
}

impl Field {
    /// A field.
    #[must_use]
    pub fn new(name: Symbol, ty: Ty, presence: Presence) -> Field {
        let presence = match presence {
            Presence::Required => 0,
            Presence::Optional => 1,
            Presence::Default(default) => {
                u32::try_from(default.index() + 2).expect("too many defaults")
            }
        };
        Field { name, ty, presence }
    }

    /// A field that must be given.
    #[must_use]
    pub fn required(name: Symbol, ty: Ty) -> Field {
        Field::new(name, ty, Presence::Required)
    }

    /// A field written `f?: T`.
    #[must_use]
    pub fn optional(name: Symbol, ty: Ty) -> Field {
        Field::new(name, ty, Presence::Optional)
    }

    /// A field written `f: T = e`, where `default` is the site of `e`.
    #[must_use]
    pub fn defaulted(name: Symbol, ty: Ty, default: SiteUse) -> Field {
        Field::new(name, ty, Presence::Default(default))
    }

    /// Whether the field may be left out, and what then happens.
    #[must_use]
    pub fn presence(&self) -> Presence {
        match self.presence {
            0 => Presence::Required,
            1 => Presence::Optional,
            n => Presence::Default(SiteUse::new(n as usize - 2)),
        }
    }

    /// Whether it is written `f?: T`.
    #[must_use]
    pub const fn is_optional(&self) -> bool {
        self.presence == 1
    }
}

impl fmt::Debug for Field {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Field")
            .field("name", &self.name)
            .field("ty", &self.ty)
            .field("presence", &self.presence())
            .finish()
    }
}

/// Whether a field may be left out where a record is built (§5.4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Presence {
    /// It must be given.
    Required,
    /// It may be absent, and stays absent.
    Optional,
    /// It may be left out, and the default is evaluated.
    Default(SiteUse),
}

/// A type parameter: the place it has in the list of its owner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct TypeParam {
    /// Whose parameter it is.
    pub owner: ParamOwner,
    /// Its place in the owner's list, from 0.
    pub index: u32,
    /// Its name.
    pub name: Symbol,
}

/// What a type parameter belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ParamOwner {
    /// A declaration.
    Def(DefId),
    /// A function of the library.
    Entry(EntryRef),
}

/// A bound of a range over values, with the type it has in the refinement:
/// the bounds of `decimal(1..9)` are decimals.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Number {
    /// An `int`.
    Int(i64),
    /// A `decimal`, in units of 10⁻¹⁸.
    Decimal(i128),
    /// A `float`.
    Float(FloatBits),
    /// A `duration`, in microseconds.
    Duration(i64),
}

/// A binary64 that is a bound: a number that is not a NaN, with one zero, so
/// that bounds compare and order by value.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FloatBits(u64);

impl FloatBits {
    /// The bound `value`, or `None` for a NaN, which no literal denotes.
    #[must_use]
    pub fn new(value: f64) -> Option<FloatBits> {
        if value.is_nan() {
            None
        } else {
            Some(FloatBits((value + 0.0).to_bits()))
        }
    }

    /// The number.
    #[must_use]
    pub fn get(self) -> f64 {
        f64::from_bits(self.0)
    }
}

impl PartialOrd for FloatBits {
    fn partial_cmp(&self, other: &FloatBits) -> Option<std::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for FloatBits {
    fn cmp(&self, other: &FloatBits) -> std::cmp::Ordering {
        self.get().total_cmp(&other.get())
    }
}

/// One condition of a refinement, exactly as it was written: `1..9` and
/// `1..<10` are two conditions, and nothing is merged (§5.5).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Condition {
    /// The value lies in a range.
    Range {
        /// The lower bound, which is included.
        low: Option<Number>,
        /// The upper bound.
        high: Option<Number>,
        /// Whether the upper bound is included; `true` where there is none.
        inclusive: bool,
    },
    /// The number of scalar values, bytes or elements lies in a range.
    Count {
        /// The lower bound, which is included.
        low: Option<i64>,
        /// The upper bound.
        high: Option<i64>,
        /// Whether the upper bound is included; `true` where there is none.
        inclusive: bool,
    },
    /// At most this many digits after the point.
    Scale(u8),
    /// A pattern, by its source text. All of a text must match it.
    Pattern(Symbol),
    /// The condition of a `require` line holds. It is known by the line and
    /// the type arguments of the type that has it.
    Invariant(SiteUse),
}

/// What a declared type is. It is known when the type is declared, before
/// its contents are.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum DeclKind {
    /// `type T { … }`.
    Record,
    /// `type T = …`.
    Alias,
    /// `enum`.
    Enum,
    /// `error`.
    Error,
    /// `table`; the type is that of one row.
    Table,
    /// A type of the library whose values only the library makes.
    Opaque,
}

/// The contents of a declared type, set once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Contents {
    /// Of a record type.
    Record(RecordDecl),
    /// Of an alias: the type it stands for.
    Alias(Ty),
    /// Of an enum: its cases, in order.
    Enum(Vec<CaseDecl>),
    /// Of an error.
    Error(ErrorDecl),
    /// Of a table.
    Table(TableDecl),
    /// Of an opaque type.
    Opaque(OpaqueDecl),
}

impl Contents {
    /// The kind of declaration these are the contents of.
    #[must_use]
    pub const fn kind(&self) -> DeclKind {
        match self {
            Contents::Record(_) => DeclKind::Record,
            Contents::Alias(_) => DeclKind::Alias,
            Contents::Enum(_) => DeclKind::Enum,
            Contents::Error(_) => DeclKind::Error,
            Contents::Table(_) => DeclKind::Table,
            Contents::Opaque(_) => DeclKind::Opaque,
        }
    }
}

/// The contents of `type T { … }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RecordDecl {
    /// The fields, spreads written out in their place, as a record type.
    pub fields: Ty,
    /// The `require` lines, in order.
    pub invariants: Vec<Invariant>,
}

/// A `require` line of a record type or a table.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Invariant {
    /// The condition.
    pub site: SiteId,
    /// The message, after the escapes of the literal.
    pub message: Box<str>,
}

/// A case of an enum.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaseDecl {
    /// The name.
    pub name: Symbol,
    /// The payload as a record type; without fields for a case that has
    /// none.
    pub payload: Ty,
}

/// The contents of an `error`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ErrorDecl {
    /// The status of the response it ends in.
    pub status: u16,
    /// The declared fields as a record type, in order: what its constructor
    /// takes.
    pub fields: Ty,
}

/// The contents of an opaque type of the library.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpaqueDecl {
    /// What its values are (§6.1).
    pub kind: Kind,
    /// Whether a value that is data can be encoded: `Password` cannot.
    pub encodable: bool,
    /// The fields that can be read, as a record type: those of `Error`, and
    /// of `Fault`, which the compiler defines.
    pub fields: Option<Ty>,
}

/// The contents of a `table`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TableDecl {
    /// The name given with `as`, if one is; otherwise §17.8(1) derives it.
    pub stored_name: Option<Symbol>,
    /// The key.
    pub key: TableKey,
    /// The columns, those of relations included, in order.
    pub columns: Vec<Column>,
    /// The to-many relations, in order.
    pub many: Vec<ToMany>,
    /// The constraints written `unique(…)`: places in `columns`.
    pub uniques: Vec<Vec<u32>>,
    /// The indexes: places in `columns`.
    pub indexes: Vec<Vec<u32>>,
    /// The policies, in order, at most one for each action.
    pub policies: Vec<Policy>,
    /// The `require` lines, in order.
    pub invariants: Vec<Invariant>,
}

impl TableDecl {
    /// The column with this name.
    #[must_use]
    pub fn column(&self, name: Symbol) -> Option<&Column> {
        self.columns.iter().find(|c| c.name == name)
    }

    /// The to-many relation with this name.
    #[must_use]
    pub fn to_many(&self, name: Symbol) -> Option<&ToMany> {
        self.many.iter().find(|m| m.name == name)
    }

    /// The policy for an action, if the table declares one.
    #[must_use]
    pub fn policy(&self, action: PolicyAction) -> Option<&Policy> {
        self.policies.iter().find(|p| p.action == action)
    }
}

/// The key of a table (§17.4). Either way every row has the field `id`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TableKey {
    /// Made by the runtime.
    Generated,
    /// The column at this place, which says `key`.
    Column(u32),
}

/// What each row of a table stores under one name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Column {
    /// The name.
    pub name: Symbol,
    /// The type that a row's field has: `id<U>` or `id<U>?` for a relation.
    pub ty: Ty,
    /// Which of the two it is.
    pub kind: ColumnKind,
    /// The default.
    pub default: Option<SiteId>,
    /// Whether it says `unique`.
    pub unique: bool,
    /// The name given with `as`, if one is.
    pub stored_name: Option<Symbol>,
}

/// What a column is (§17.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ColumnKind {
    /// A stored field.
    Stored,
    /// A to-one relation to the table `target`.
    ToOne {
        /// The other table.
        target: DefId,
        /// Whether it says `cascade`.
        cascade: bool,
    },
}

/// A to-many relation. It is no field of a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToMany {
    /// The name.
    pub name: Symbol,
    /// The table of the related rows.
    pub target: DefId,
    /// How the rows are found.
    pub via: Via,
}

/// How the rows of a to-many relation are found (§17.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// By the to-one relation of the target with this name, whether `via`
    /// names it or it is the only one.
    Field(Symbol),
    /// Through a join table.
    Table {
        /// The join table.
        table: DefId,
        /// Its relation to the table that declares this one.
        near: Symbol,
        /// Its relation to the target.
        far: Symbol,
    },
}

/// A policy of a table (§21.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Policy {
    /// What it governs.
    pub action: PolicyAction,
    /// The condition.
    pub site: SiteId,
}

/// What a policy governs.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum PolicyAction {
    /// Which rows can be seen.
    Read,
    /// Which rows can be changed.
    Write,
    /// Which rows can be inserted.
    Create,
}

/// What a value of a type is (§6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Kind {
    /// Data.
    Data,
    /// A function.
    Function,
    /// A handle.
    Handle,
    /// `void` has no value, so it is none of the three.
    NoValue,
    /// It depends on a type parameter that is not bound here.
    Open,
}

/// Whether a value of a type can be encoded at a boundary other than the
/// database (§6.1(3), §24.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Encoding {
    /// It can.
    Yes,
    /// It holds something that is not data, of this kind.
    NotData(Kind),
    /// It holds a `secret`.
    Secret,
    /// It holds a row.
    Row,
    /// It holds a value of an opaque type that is not encoded.
    Opaque,
    /// It holds a map whose key has no member name in JSON.
    MapKey,
    /// It depends on a type parameter that is not bound here.
    Open,
}

/// An answer about a type with the part that decides it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Decided<A> {
    /// The answer.
    pub answer: A,
    /// The part that decides, as written; the type asked about itself where
    /// no part of it stands out.
    pub part: Ty,
    /// The declaration whose contents hold the part, if it is not in the
    /// type itself.
    pub within: Option<DefId>,
    /// The field that has the part, in that declaration or in the type.
    pub field: Option<Symbol>,
}

/// Maps the ids inside a type or a body to those of another table or
/// program. What a mapper leaves alone stays as it is.
pub trait MapIds {
    /// The type for `ty`.
    fn ty(&mut self, ty: Ty) -> Ty;

    /// The definition for `def`.
    fn def(&mut self, def: DefId) -> DefId {
        def
    }

    /// The site for `site`.
    fn site(&mut self, site: SiteId) -> SiteId {
        site
    }

    /// The name for `name`.
    fn name(&mut self, name: Symbol) -> Symbol {
        name
    }

    /// The span for `span`, where files have moved.
    fn span(&mut self, span: Span) -> Span {
        span
    }
}
