//! The types of a program: what a register can hold and what an image
//! carries for the descriptor table of the runtime.
//!
//! [`Kind`] and what it is made of have a case for each of
//! `ryo_rt::desc::Kind`. The runtime's own crate is no dependency of this one
//! (it is the compiler's side of the fence), so the model is stated twice and
//! kept equal by `crates/ryo-vm/tests/ir_contract.rs`, which maps every case
//! to its twin and back by matches without a wildcard.
//!
//! # Several entries for one type
//!
//! Record types are structural (§5.4(1)), and so are the lists, maps and
//! functions made from them. Two entries of a [`TypeTable`] may therefore be
//! one type, each with the order of fields in which it was written.
//! [`TypeTable::same_type`] and [`TypeTable::accepts`] go by the type and not
//! by the entry, by the same rules as `DescTable` does for objects. The two
//! are computed from the entries when first asked for, and are no part of an
//! image.
//!
//! A nominal type has exactly one entry: an enum, each case, an error, an
//! instance of an opaque type, the environment of a closure.
//!
//! # Words
//!
//! [`Slot`] says how many 64-bit words a value takes in a register, as
//! `ryo_rt::layout::Slot` does there. How a value is stored in an object is
//! not said here: loads and stores name a field, and the runtime knows where
//! it lies.

use std::collections::HashMap;
use std::fmt;
use std::sync::OnceLock;

use super::id::{PlanId, TypeId};

/// The number of built-in types, at the ids below it.
pub const BUILTIN_TYPES: u32 = 13;

impl TypeId {
    /// `bool`.
    pub const BOOL: TypeId = TypeId(0);
    /// `int`.
    pub const INT: TypeId = TypeId(1);
    /// `decimal`.
    pub const DECIMAL: TypeId = TypeId(2);
    /// `float`.
    pub const FLOAT: TypeId = TypeId(3);
    /// `str`.
    pub const STR: TypeId = TypeId(4);
    /// `bytes`.
    pub const BYTES: TypeId = TypeId(5);
    /// `time`.
    pub const TIME: TypeId = TypeId(6);
    /// `date`.
    pub const DATE: TypeId = TypeId(7);
    /// `duration`.
    pub const DURATION: TypeId = TypeId(8);
    /// `json`.
    pub const JSON: TypeId = TypeId(9);
    /// `html`.
    pub const HTML: TypeId = TypeId(10);
    /// `secret`.
    pub const SECRET: TypeId = TypeId(11);
    /// The standard type `Error`, which every error type fits.
    pub const ERROR: TypeId = TypeId(12);
}

/// The names and kinds of the built-in types, by their ids.
pub const BUILTINS: [(&str, Kind); BUILTIN_TYPES as usize] = [
    ("bool", Kind::Bool),
    ("int", Kind::Int),
    ("decimal", Kind::Decimal),
    ("float", Kind::Float),
    ("str", Kind::Str),
    ("bytes", Kind::Bytes),
    ("time", Kind::Time),
    ("date", Kind::Date),
    ("duration", Kind::Duration),
    ("json", Kind::Json),
    ("html", Kind::Html),
    ("secret", Kind::Secret),
    ("Error", Kind::AnyError),
];

/// A use of a type: the type, and whether `null` is a value (`T?`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TyRef {
    /// The type without `null`.
    pub ty: TypeId,
    /// Whether `null` is a value.
    pub nullable: bool,
}

impl TyRef {
    /// `T`.
    #[inline]
    pub const fn of(ty: TypeId) -> TyRef {
        TyRef {
            ty,
            nullable: false,
        }
    }

    /// `T?`.
    #[inline]
    pub const fn nullable(ty: TypeId) -> TyRef {
        TyRef { ty, nullable: true }
    }

    /// The same type with `null`.
    #[inline]
    pub const fn or_null(self) -> TyRef {
        TyRef::nullable(self.ty)
    }

    /// The same type without `null`.
    #[inline]
    pub const fn not_null(self) -> TyRef {
        TyRef::of(self.ty)
    }
}

impl From<TypeId> for TyRef {
    #[inline]
    fn from(ty: TypeId) -> TyRef {
        TyRef::of(ty)
    }
}

impl fmt::Display for TyRef {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}{}", self.ty, if self.nullable { "?" } else { "" })
    }
}

/// A field of a record, a case or an error, or a captured value.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FieldDecl {
    /// Its name.
    pub name: Box<str>,
    /// Its type.
    pub ty: TyRef,
    /// Whether it may be absent (`f?: T`, §5.4(3)).
    pub optional: bool,
}

impl FieldDecl {
    /// A field that is always there.
    pub fn new(name: impl Into<Box<str>>, ty: impl Into<TyRef>) -> FieldDecl {
        FieldDecl {
            name: name.into(),
            ty: ty.into(),
            optional: false,
        }
    }

    /// A field that may be absent.
    pub fn optional(name: impl Into<Box<str>>, ty: impl Into<TyRef>) -> FieldDecl {
        FieldDecl {
            optional: true,
            ..FieldDecl::new(name, ty)
        }
    }

    /// The type that reading it gives: an absent field reads as `null`
    /// (§5.4(3)).
    pub fn read(&self) -> TyRef {
        TyRef {
            ty: self.ty.ty,
            nullable: self.ty.nullable || self.optional,
        }
    }
}

/// What a function type or a type argument says of a result.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ret {
    /// `void`: no value.
    Void,
    /// `never`: the call does not finish.
    Never,
    /// A value of this type.
    Value(TyRef),
}

impl Ret {
    /// The type of the value, if there is one.
    pub const fn value(self) -> Option<TyRef> {
        match self {
            Ret::Value(t) => Some(t),
            Ret::Void | Ret::Never => None,
        }
    }
}

/// The key of an `id<T>` (§17.4).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum IdKey {
    /// A generated key: a UUID, two words.
    Generated,
    /// A declared key of this type, `int` or `str`, whose words it has.
    Declared(TypeId),
}

/// What an opaque type of the standard library is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum OpaqueClass {
    /// Data, compared by its owner.
    Data {
        /// Whether it may leave the program other than to the database.
        encodable: bool,
        /// Whether comparing it takes the same time wherever two differ.
        constant_time: bool,
    },
    /// A function value. A pattern is of this class.
    Function,
    /// A handle.
    Handle,
}

/// What a type is. One case for each of `ryo_rt::desc::Kind`, which says what
/// each means.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Kind {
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
    /// `id<T>` of a table.
    Id {
        /// The table's name.
        table: Box<str>,
        /// Its key.
        key: IdKey,
    },
    /// An enum whose cases carry nothing.
    PlainEnum {
        /// The names of the cases, as declared.
        cases: Box<[Box<str>]>,
    },
    /// `[T]`.
    List {
        /// The type of an element.
        elem: TyRef,
    },
    /// `map<K, V>`.
    Map {
        /// The type of a key.
        key: TyRef,
        /// The type of a value.
        value: TyRef,
    },
    /// A record type, or the type of a table's row.
    Record {
        /// The fields, as written.
        fields: Box<[FieldDecl]>,
        /// For a row, the table's name.
        row_of: Option<Box<str>>,
    },
    /// An enum with payloads. Its values are objects of its cases.
    Enum {
        /// The cases, each a [`Kind::Case`], as declared.
        cases: Box<[TypeId]>,
    },
    /// One case of an enum with payloads.
    Case {
        /// The enum.
        parent: TypeId,
        /// Its number among the cases.
        index: u32,
        /// Its payload.
        fields: Box<[FieldDecl]>,
    },
    /// An error type. The entry's name is the error's `name`.
    Error {
        /// Its `status`.
        status: u16,
        /// Its fields, as declared.
        fields: Box<[FieldDecl]>,
        /// Its `message` where no field has that name.
        default_message: Box<str>,
    },
    /// A function type. Its values are closures.
    Function {
        /// The types of the parameters.
        params: Box<[TyRef]>,
        /// The result.
        result: Ret,
    },
    /// The environment of one lambda or of one function used as a value:
    /// what the objects behind function values are.
    Closure {
        /// The function type.
        function: TypeId,
        /// What it captured.
        captures: Box<[FieldDecl]>,
    },
    /// `query<T>`.
    Query {
        /// The type of what it yields.
        row: TyRef,
    },
    /// `stream<T>`.
    Stream {
        /// The type of an item.
        item: TyRef,
    },
    /// A type that the standard library implements.
    Opaque {
        /// What it is.
        class: OpaqueClass,
    },
    /// The standard type `Error`.
    AnyError,
}

impl Kind {
    /// The fields of a record, a row, a case or an error, or the captures of
    /// a closure; none for any other kind.
    pub fn fields(&self) -> &[FieldDecl] {
        match self {
            Kind::Record { fields, .. }
            | Kind::Case { fields, .. }
            | Kind::Error { fields, .. } => fields,
            Kind::Closure { captures, .. } => captures,
            _ => &[],
        }
    }

    /// Whether its values are objects with fields, which can be read by
    /// their number.
    pub const fn has_fields(&self) -> bool {
        matches!(
            self,
            Kind::Record { .. } | Kind::Case { .. } | Kind::Error { .. } | Kind::Closure { .. }
        )
    }

    /// Calls `f` with every type it names.
    pub fn for_each_type(&self, mut f: impl FnMut(TypeId)) {
        match self {
            Kind::Id { key, .. } => match key {
                IdKey::Generated => {}
                IdKey::Declared(k) => f(*k),
            },
            Kind::List { elem } => f(elem.ty),
            Kind::Map { key, value } => {
                f(key.ty);
                f(value.ty);
            }
            Kind::Record { fields, .. } | Kind::Error { fields, .. } => {
                fields.iter().for_each(|x| f(x.ty.ty));
            }
            Kind::Enum { cases } => cases.iter().for_each(|c| f(*c)),
            Kind::Case { parent, fields, .. } => {
                f(*parent);
                fields.iter().for_each(|x| f(x.ty.ty));
            }
            Kind::Function { params, result } => {
                params.iter().for_each(|p| f(p.ty));
                if let Ret::Value(t) = result {
                    f(t.ty);
                }
            }
            Kind::Closure { function, captures } => {
                f(*function);
                captures.iter().for_each(|x| f(x.ty.ty));
            }
            Kind::Query { row: t } | Kind::Stream { item: t } => f(t.ty),
            Kind::Bool
            | Kind::Int
            | Kind::Decimal
            | Kind::Float
            | Kind::Str
            | Kind::Bytes
            | Kind::Time
            | Kind::Date
            | Kind::Duration
            | Kind::Json
            | Kind::Html
            | Kind::Secret
            | Kind::PlainEnum { .. }
            | Kind::Opaque { .. }
            | Kind::AnyError => {}
        }
    }
}

/// The kind of a scalar: what its bits mean.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ScalarKind {
    /// `bool`: 0 or 1.
    Bool,
    /// `int`: 64 bits, signed.
    Int,
    /// `float`: the bits of a binary64.
    Float,
    /// `time`: microseconds since 1970, signed.
    Time,
    /// `date`: days since 1970, signed.
    Date,
    /// `duration`: microseconds, signed.
    Duration,
    /// A plain enum: the number of the case.
    Enum {
        /// How many cases there are.
        cases: u32,
    },
    /// `decimal`: a signed 128-bit count of 10⁻¹⁸.
    Decimal,
    /// A generated key: a UUID as a 128-bit number.
    Uuid,
}

impl ScalarKind {
    /// The words of a value: two for a `decimal` and a UUID, the lower one
    /// first, and one for any other.
    #[inline]
    pub const fn words(self) -> u32 {
        match self {
            ScalarKind::Decimal | ScalarKind::Uuid => 2,
            ScalarKind::Bool
            | ScalarKind::Int
            | ScalarKind::Float
            | ScalarKind::Time
            | ScalarKind::Date
            | ScalarKind::Duration
            | ScalarKind::Enum { .. } => 1,
        }
    }
}

/// How the values of a type are held: in words, or by a counted object.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Repr {
    /// A scalar.
    Scalar(ScalarKind),
    /// The address of a counted object; 0 is `null`.
    Ref,
}

/// How a register holds a value of a type.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Slot {
    /// How a value that is not null is held.
    pub repr: Repr,
    /// Whether `null` is a value.
    pub nullable: bool,
}

impl Slot {
    /// The number of 64-bit words: one for a reference, one or two for a
    /// scalar, and one more at the end for a scalar that can be null, 1 or
    /// 0. A null scalar has zero words before it.
    #[inline]
    pub const fn words(self) -> u32 {
        match self.repr {
            Repr::Ref => 1,
            Repr::Scalar(k) => k.words() + self.nullable as u32,
        }
    }

    /// Whether it is a reference, which carries a count.
    #[inline]
    pub const fn is_ref(self) -> bool {
        matches!(self.repr, Repr::Ref)
    }
}

/// A format of §24 that has codecs.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Format {
    /// Text forms.
    Text,
    /// JSON.
    Json,
    /// Values of database columns.
    Column,
}

/// The direction of a codec.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Direction {
    /// From a value to the format.
    Encode,
    /// From the format to a value.
    Decode,
}

/// The codec plans of a type, one for each format and direction.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Codecs([Option<PlanId>; 6]);

impl Codecs {
    /// Every slot, in the order in which an image writes them.
    pub const SLOTS: [(Format, Direction); 6] = [
        (Format::Text, Direction::Encode),
        (Format::Text, Direction::Decode),
        (Format::Json, Direction::Encode),
        (Format::Json, Direction::Decode),
        (Format::Column, Direction::Encode),
        (Format::Column, Direction::Decode),
    ];

    const fn at(format: Format, direction: Direction) -> usize {
        2 * format as usize + direction as usize
    }

    /// The plan of a slot.
    #[inline]
    pub const fn get(&self, format: Format, direction: Direction) -> Option<PlanId> {
        self.0[Codecs::at(format, direction)]
    }

    /// Fills a slot.
    pub fn set(&mut self, format: Format, direction: Direction, plan: PlanId) {
        self.0[Codecs::at(format, direction)] = Some(plan);
    }

    /// The filled slots, in the order of [`Codecs::SLOTS`].
    pub fn iter(&self) -> impl Iterator<Item = (Format, Direction, PlanId)> + '_ {
        Codecs::SLOTS
            .into_iter()
            .filter_map(|(f, d)| self.get(f, d).map(|p| (f, d, p)))
    }
}

/// One type of a program.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TypeEntry {
    /// Its name, for messages: a declared name, a case as `Enum.case`, or
    /// the written form.
    pub name: Box<str>,
    /// What it is.
    pub kind: Kind,
    /// Its codec plans.
    pub codecs: Codecs,
}

/// The types of a program, the built-in ones first.
#[derive(Clone, Default)]
pub struct TypeTable {
    entries: Vec<TypeEntry>,
    derived: OnceLock<Derived>,
}

/// What follows from the entries together.
#[derive(Clone, Debug)]
struct Derived {
    /// Equal exactly for the entries of one type.
    classes: Vec<u32>,
    data: Vec<bool>,
    comparable: Vec<bool>,
    ordered: Vec<bool>,
}

impl TypeTable {
    /// The table that holds the built-in types.
    pub fn new() -> TypeTable {
        TypeTable {
            entries: BUILTINS
                .into_iter()
                .map(|(name, kind)| TypeEntry {
                    name: name.into(),
                    kind,
                    codecs: Codecs::default(),
                })
                .collect(),
            derived: OnceLock::new(),
        }
    }

    pub(crate) fn from_entries(entries: Vec<TypeEntry>) -> TypeTable {
        TypeTable {
            entries,
            derived: OnceLock::new(),
        }
    }

    pub(crate) fn push(&mut self, entry: TypeEntry) -> TypeId {
        let id = TypeId(self.entries.len() as u32);
        self.entries.push(entry);
        self.derived = OnceLock::new();
        id
    }

    pub(crate) fn entry_mut(&mut self, id: TypeId) -> Option<&mut TypeEntry> {
        self.derived = OnceLock::new();
        self.entries.get_mut(id.index())
    }

    /// How many types there are.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are none (never so in a table that was built or read).
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entry of a type.
    #[inline]
    pub fn get(&self, id: TypeId) -> Option<&TypeEntry> {
        self.entries.get(id.index())
    }

    /// What a type is.
    #[inline]
    pub fn kind(&self, id: TypeId) -> Option<&Kind> {
        self.get(id).map(|e| &e.kind)
    }

    /// The entries, in the order of their ids.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = (TypeId, &TypeEntry)> + '_ {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, e)| (TypeId(i as u32), e))
    }

    /// The fields of a type ([`Kind::fields`]).
    pub fn fields(&self, id: TypeId) -> &[FieldDecl] {
        self.kind(id).map_or(&[], Kind::fields)
    }

    /// How the values of a type are held.
    pub fn repr(&self, id: TypeId) -> Option<Repr> {
        Some(match self.kind(id)? {
            Kind::Bool => Repr::Scalar(ScalarKind::Bool),
            Kind::Int => Repr::Scalar(ScalarKind::Int),
            Kind::Decimal => Repr::Scalar(ScalarKind::Decimal),
            Kind::Float => Repr::Scalar(ScalarKind::Float),
            Kind::Time => Repr::Scalar(ScalarKind::Time),
            Kind::Date => Repr::Scalar(ScalarKind::Date),
            Kind::Duration => Repr::Scalar(ScalarKind::Duration),
            Kind::PlainEnum { cases } => Repr::Scalar(ScalarKind::Enum {
                cases: cases.len() as u32,
            }),
            Kind::Id { key, .. } => match key {
                IdKey::Generated => Repr::Scalar(ScalarKind::Uuid),
                IdKey::Declared(k) => match self.kind(*k)? {
                    Kind::Int => Repr::Scalar(ScalarKind::Int),
                    // Only `int` and `str` are keys (§17.2); whatever else
                    // stands here is refused when the image is loaded.
                    _ => Repr::Ref,
                },
            },
            Kind::Str
            | Kind::Bytes
            | Kind::Json
            | Kind::Html
            | Kind::Secret
            | Kind::List { .. }
            | Kind::Map { .. }
            | Kind::Record { .. }
            | Kind::Enum { .. }
            | Kind::Case { .. }
            | Kind::Error { .. }
            | Kind::Function { .. }
            | Kind::Closure { .. }
            | Kind::Query { .. }
            | Kind::Stream { .. }
            | Kind::Opaque { .. }
            | Kind::AnyError => Repr::Ref,
        })
    }

    /// How a register holds a value of `t`.
    #[inline]
    pub fn slot(&self, t: TyRef) -> Option<Slot> {
        Some(Slot {
            repr: self.repr(t.ty)?,
            nullable: t.nullable,
        })
    }

    /// Whether `a` and `b` are one type (this module's notes).
    pub fn same_type(&self, a: TypeId, b: TypeId) -> bool {
        if a == b {
            return self.get(a).is_some();
        }
        let c = &self.derived().classes;
        match (c.get(a.index()), c.get(b.index())) {
            (Some(a), Some(b)) => a == b,
            _ => false,
        }
    }

    /// Whether a value of type `given` may be held where the type is
    /// `declared`, with no conversion: the rule of
    /// `ryo_rt::desc::DescTable::accepts`. That is a value of the same type,
    /// of a case of the enum, of a closure of the function type, of the
    /// declared key of an `id`, and of any error type where the type is
    /// `Error`.
    pub fn accepts(&self, declared: TypeId, given: TypeId) -> bool {
        if declared == given {
            return self.get(declared).is_some();
        }
        let (Some(d), Some(g)) = (self.kind(declared), self.kind(given)) else {
            return false;
        };
        match (d, g) {
            (Kind::Enum { .. }, Kind::Case { parent, .. }) if *parent == declared => true,
            (Kind::Function { .. }, Kind::Closure { function, .. }) => {
                self.same_type(declared, *function)
            }
            (
                Kind::Id {
                    key: IdKey::Declared(k),
                    ..
                },
                Kind::Int | Kind::Str,
            ) => self.same_type(*k, given),
            (Kind::AnyError, Kind::Error { .. }) => true,
            _ => self.same_type(declared, given),
        }
    }

    /// [`TypeTable::accepts`] for uses of types. Both can be null or
    /// neither: the words of a scalar differ, so passing from `T` to `T?` is
    /// an instruction.
    pub fn accepts_use(&self, declared: TyRef, given: TyRef) -> bool {
        declared.nullable == given.nullable && self.accepts(declared.ty, given.ty)
    }

    /// Whether the values of a type are data, which has equality (§6.1).
    pub fn is_data(&self, id: TypeId) -> bool {
        self.derived().data.get(id.index()) == Some(&true)
    }

    /// Whether a type is data of which no part has the type `Error`. Only
    /// comparing a value of that type can find, when it runs, a field that
    /// is no data.
    pub fn is_comparable(&self, id: TypeId) -> bool {
        self.derived().comparable.get(id.index()) == Some(&true)
    }

    /// Whether a type has an order (§6.3).
    pub fn is_ordered(&self, id: TypeId) -> bool {
        self.derived().ordered.get(id.index()) == Some(&true)
    }

    fn derived(&self) -> &Derived {
        self.derived.get_or_init(|| Derived::of(&self.entries))
    }
}

/// By the entries alone: whether anybody asked for what follows from them is
/// no difference.
impl PartialEq for TypeTable {
    fn eq(&self, other: &TypeTable) -> bool {
        self.entries == other.entries
    }
}

impl Eq for TypeTable {}

impl fmt::Debug for TypeTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(&self.entries).finish()
    }
}

/// What two entries of one type have in common apart from the types they
/// name.
#[derive(PartialEq, Eq, Hash)]
enum Shape<'a> {
    /// Only itself.
    Nominal(usize),
    /// A built-in type, by its id.
    Leaf(u32),
    Id(&'a str, bool),
    List(bool),
    Map(bool, bool),
    /// The table of a row, and the fields by name.
    Record(Option<&'a str>, Vec<(&'a str, bool, bool)>),
    Function(Vec<bool>, u8, bool),
    Query(bool),
    Stream(bool),
}

/// An entry's shape, and the types it names in the order of the shape.
fn shape_of(i: usize, kind: &Kind) -> (Shape<'_>, Vec<TypeId>) {
    let leaf = |t: TypeId| (Shape::Leaf(t.0), Vec::new());
    match kind {
        Kind::Bool => leaf(TypeId::BOOL),
        Kind::Int => leaf(TypeId::INT),
        Kind::Decimal => leaf(TypeId::DECIMAL),
        Kind::Float => leaf(TypeId::FLOAT),
        Kind::Str => leaf(TypeId::STR),
        Kind::Bytes => leaf(TypeId::BYTES),
        Kind::Time => leaf(TypeId::TIME),
        Kind::Date => leaf(TypeId::DATE),
        Kind::Duration => leaf(TypeId::DURATION),
        Kind::Json => leaf(TypeId::JSON),
        Kind::Html => leaf(TypeId::HTML),
        Kind::Secret => leaf(TypeId::SECRET),
        Kind::AnyError => leaf(TypeId::ERROR),
        Kind::Id { table, key } => match key {
            IdKey::Generated => (Shape::Id(table, true), Vec::new()),
            IdKey::Declared(k) => (Shape::Id(table, false), vec![*k]),
        },
        Kind::List { elem } => (Shape::List(elem.nullable), vec![elem.ty]),
        Kind::Map { key, value } => (
            Shape::Map(key.nullable, value.nullable),
            vec![key.ty, value.ty],
        ),
        Kind::Record { fields, row_of } => {
            let mut by_name: Vec<&FieldDecl> = fields.iter().collect();
            by_name.sort_by(|a, b| a.name.cmp(&b.name));
            (
                Shape::Record(
                    row_of.as_deref(),
                    by_name
                        .iter()
                        .map(|f| (&*f.name, f.ty.nullable, f.optional))
                        .collect(),
                ),
                by_name.iter().map(|f| f.ty.ty).collect(),
            )
        }
        Kind::Function { params, result } => {
            let mut parts: Vec<TypeId> = params.iter().map(|p| p.ty).collect();
            let (case, nullable) = match result {
                Ret::Void => (0, false),
                Ret::Never => (1, false),
                Ret::Value(t) => {
                    parts.push(t.ty);
                    (2, t.nullable)
                }
            };
            let params = params.iter().map(|p| p.nullable).collect();
            (Shape::Function(params, case, nullable), parts)
        }
        Kind::Query { row } => (Shape::Query(row.nullable), vec![row.ty]),
        Kind::Stream { item } => (Shape::Stream(item.nullable), vec![item.ty]),
        Kind::Enum { .. }
        | Kind::Case { .. }
        | Kind::Error { .. }
        | Kind::PlainEnum { .. }
        | Kind::Opaque { .. }
        | Kind::Closure { .. } => (Shape::Nominal(i), Vec::new()),
    }
}

/// Numbers keys by their first occurrence, so that the numbers depend on the
/// order of the keys and not on a hash.
fn number<K: std::hash::Hash + Eq>(keys: impl Iterator<Item = K>) -> (Vec<u32>, usize) {
    let mut seen: HashMap<K, u32> = HashMap::new();
    let numbers = keys
        .map(|k| {
            let next = seen.len() as u32;
            *seen.entry(k).or_insert(next)
        })
        .collect();
    (numbers, seen.len())
}

impl Derived {
    fn of(entries: &[TypeEntry]) -> Derived {
        Derived {
            classes: classes(entries),
            data: data(entries, |_| true),
            comparable: data(entries, |k| *k != Kind::AnyError),
            ordered: ordered(entries),
        }
    }
}

/// The coarsest partition in which the entries of a class have one shape and
/// name types of the same classes, found by splitting: recursive types need
/// no unfolding. A type that no entry has is of a class of its own.
fn classes(entries: &[TypeEntry]) -> Vec<u32> {
    let (shapes, parts): (Vec<Shape<'_>>, Vec<Vec<TypeId>>) = entries
        .iter()
        .enumerate()
        .map(|(i, e)| shape_of(i, &e.kind))
        .unzip();
    let (mut classes, mut count) = number(shapes.iter());
    loop {
        let (next, next_count) = number((0..entries.len()).map(|i| {
            let mut key = Vec::with_capacity(parts[i].len() + 1);
            key.push(classes[i]);
            key.extend(
                parts[i]
                    .iter()
                    .map(|p| classes.get(p.index()).copied().unwrap_or(u32::MAX)),
            );
            key
        }));
        if next_count == count {
            return next;
        }
        (classes, count) = (next, next_count);
    }
}

/// Which types are data: a type made of parts is if every part is (§6.1(1)).
/// `also` is asked of every type and part besides.
fn data(entries: &[TypeEntry], also: fn(&Kind) -> bool) -> Vec<bool> {
    let own = |k: &Kind| match k {
        Kind::Function { .. } | Kind::Closure { .. } | Kind::Query { .. } | Kind::Stream { .. } => {
            false
        }
        Kind::Opaque { class } => matches!(class, OpaqueClass::Data { .. }),
        _ => true,
    };
    narrow(
        entries,
        |k| own(k) && also(k),
        |k, f| match k {
            Kind::List { .. }
            | Kind::Map { .. }
            | Kind::Record { .. }
            | Kind::Error { .. }
            | Kind::Enum { .. } => k.for_each_type(f),
            Kind::Case { fields, .. } => fields.iter().for_each(|x| f(x.ty.ty)),
            _ => {}
        },
    )
}

/// Which types have an order (§6.3(3)).
fn ordered(entries: &[TypeEntry]) -> Vec<bool> {
    let own = |k: &Kind| {
        matches!(
            k,
            Kind::Bool
                | Kind::Int
                | Kind::Decimal
                | Kind::Float
                | Kind::Str
                | Kind::Bytes
                | Kind::Time
                | Kind::Date
                | Kind::Duration
                | Kind::PlainEnum { .. }
                | Kind::Id { .. }
                | Kind::List { .. }
        )
    };
    narrow(entries, own, |k, f| {
        if let Kind::List { elem } = k {
            f(elem.ty);
        }
    })
}

/// The largest set of types that have the property `own` and whose `parts`
/// are all in the set.
fn narrow(
    entries: &[TypeEntry],
    own: impl Fn(&Kind) -> bool,
    parts: impl Fn(&Kind, &mut dyn FnMut(TypeId)),
) -> Vec<bool> {
    let mut has: Vec<bool> = entries.iter().map(|e| own(&e.kind)).collect();
    // Who names a type, so that each type that leaves is passed on once.
    let mut named_by: Vec<Vec<u32>> = vec![Vec::new(); entries.len()];
    let mut out: Vec<usize> = Vec::new();
    for (i, e) in entries.iter().enumerate() {
        let mut lost = !has[i];
        parts(&e.kind, &mut |p| match named_by.get_mut(p.index()) {
            Some(by) => by.push(i as u32),
            None => lost = true,
        });
        if lost {
            has[i] = false;
            out.push(i);
        }
    }
    while let Some(i) = out.pop() {
        for &j in &named_by[i] {
            if std::mem::replace(&mut has[j as usize], false) {
                out.push(j as usize);
            }
        }
    }
    has
}
