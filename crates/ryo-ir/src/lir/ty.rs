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
//! by the entry, by the same rules as `DescTable` does for objects. What they
//! need is worked out when it is first asked for, and from then on with each
//! entry that is added (`same.rs`); it is no part of an image.
//!
//! A type can be reserved, and defined later, so that two types can name each
//! other. Until then there is no type of its id. Of a type that names it,
//! itself or through others, it is known only that it is itself: it is not
//! data, has no order, and is equal to no other one. (A case does not name
//! its enum in this sense: what it is follows from its fields alone.) So types
//! are defined before the functions that use them are built. For all other
//! types it makes no difference that one is reserved: a function that has
//! nothing to do with it can be built, whatever its own types are.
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

use std::collections::BTreeSet;
use std::fmt;
use std::sync::OnceLock;

use super::id::{PlanId, TypeId};
use super::same::{Fact, Same};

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

    /// The type that reading it gives. It can be null if the field can be
    /// absent (§5.4(3)).
    pub fn read(&self) -> TyRef {
        TyRef {
            ty: self.ty.ty,
            nullable: self.ty.nullable || self.optional,
        }
    }
}

/// What a call gives back, as the type of a function or an argument for a
/// type parameter states it.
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
        /// The table's qualified name, with the package of a dependency and a
        /// `:` in front: `blog.Post`, `tidy:notes.Note`.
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
    /// The id of the built-in type that has this kind, if one has it.
    pub fn builtin(&self) -> Option<TypeId> {
        Some(match self {
            Kind::Bool => TypeId::BOOL,
            Kind::Int => TypeId::INT,
            Kind::Decimal => TypeId::DECIMAL,
            Kind::Float => TypeId::FLOAT,
            Kind::Str => TypeId::STR,
            Kind::Bytes => TypeId::BYTES,
            Kind::Time => TypeId::TIME,
            Kind::Date => TypeId::DATE,
            Kind::Duration => TypeId::DURATION,
            Kind::Json => TypeId::JSON,
            Kind::Html => TypeId::HTML,
            Kind::Secret => TypeId::SECRET,
            Kind::AnyError => TypeId::ERROR,
            Kind::List { .. }
            | Kind::Map { .. }
            | Kind::Record { .. }
            | Kind::PlainEnum { .. }
            | Kind::Enum { .. }
            | Kind::Case { .. }
            | Kind::Error { .. }
            | Kind::Function { .. }
            | Kind::Closure { .. }
            | Kind::Id { .. }
            | Kind::Query { .. }
            | Kind::Stream { .. }
            | Kind::Opaque { .. } => return None,
        })
    }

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
    /// `decimal`: so many times 10⁻¹⁸, in 128 bits with a sign.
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
    /// The ids that are taken and not defined. What stands at their places
    /// in `entries` is nothing, and nobody is given it.
    reserved: BTreeSet<TypeId>,
    /// What follows from the entries, once somebody asked for it.
    same: OnceLock<Same>,
}

impl TypeTable {
    /// The table that holds the built-in types.
    pub fn new() -> TypeTable {
        let entries = BUILTINS.into_iter().map(|(name, kind)| TypeEntry {
            name: name.into(),
            kind,
            codecs: Codecs::default(),
        });
        TypeTable::from_entries(entries.collect())
    }

    pub(crate) fn from_entries(entries: Vec<TypeEntry>) -> TypeTable {
        TypeTable {
            entries,
            ..TypeTable::default()
        }
    }

    pub(crate) fn push(&mut self, entry: TypeEntry) -> TypeId {
        let id = TypeId(self.entries.len() as u32);
        self.entries.push(entry);
        self.defined(id);
        id
    }

    /// Takes the next id for a type that is defined later. Until then there
    /// is no type of this id.
    pub(crate) fn reserve(&mut self) -> TypeId {
        let id = TypeId(self.entries.len() as u32);
        self.reserved.insert(id);
        self.entries.push(TypeEntry {
            name: "".into(),
            kind: Kind::AnyError,
            codecs: Codecs::default(),
        });
        id
    }

    /// Says what a reserved type is; `false` if it is not reserved. It keeps
    /// the codecs that it was given before.
    pub(crate) fn define(&mut self, id: TypeId, name: impl Into<Box<str>>, kind: Kind) -> bool {
        if !self.reserved.remove(&id) {
            return false;
        }
        let entry = &mut self.entries[id.index()];
        (entry.name, entry.kind) = (name.into(), kind);
        self.defined(id);
        true
    }

    /// The first type that is reserved and not defined.
    pub(crate) fn undefined(&self) -> Option<TypeId> {
        self.reserved.first().copied()
    }

    /// Fills a slot for the codec of a type, a reserved one too; `false` if
    /// there is none of this id. Nothing else follows from a codec.
    pub(crate) fn set_codec(&mut self, id: TypeId, f: Format, d: Direction, p: PlanId) -> bool {
        let entry = self.entries.get_mut(id.index());
        entry.map(|e| e.codecs.set(f, d, p)).is_some()
    }

    /// Works out what follows from one more type, if somebody has asked
    /// before.
    fn defined(&mut self, id: TypeId) {
        if let Some(same) = self.same.get_mut() {
            same.add(&self.entries, id.0);
        }
    }

    fn same(&self) -> &Same {
        self.same
            .get_or_init(|| Same::of(&self.entries, |t| !self.reserved.contains(&t)))
    }

    /// How many ids there are, those of reserved types too.
    #[inline]
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether there are none (never so in a table that was built or read).
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The entry of a type; none for one that is reserved and not defined.
    #[inline]
    pub fn get(&self, id: TypeId) -> Option<&TypeEntry> {
        if self.reserved.contains(&id) {
            return None;
        }
        self.entries.get(id.index())
    }

    /// What a type is.
    #[inline]
    pub fn kind(&self, id: TypeId) -> Option<&Kind> {
        self.get(id).map(|e| &e.kind)
    }

    /// The entries, in the order of their ids.
    pub fn iter(&self) -> impl Iterator<Item = (TypeId, &TypeEntry)> + '_ {
        let ids = (0..self.entries.len()).map(|i| TypeId(i as u32));
        ids.filter_map(|t| self.get(t).map(|e| (t, e)))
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

    /// Whether `a` and `b` are one type (this module's notes). A type that
    /// names one that is still reserved, itself or through others, is only
    /// itself.
    pub fn same_type(&self, a: TypeId, b: TypeId) -> bool {
        if a == b {
            return self.get(a).is_some();
        }
        self.same().is_one(a, b)
    }

    /// Whether a value of type `given` may be held where the type is
    /// `declared`, with no conversion: the rule of
    /// `ryo_rt::desc::DescTable::accepts`. It takes a value of the same type,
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

    /// Whether the values of a type are data, which has equality (§6.1). The
    /// answer is no, as it is to the two questions below, for a type that
    /// names one that is still reserved, itself or through others. The enum
    /// of a case is not among the types that the case names.
    pub fn is_data(&self, id: TypeId) -> bool {
        self.same().has(id, Fact::Data)
    }

    /// Whether a type is data of which no part has the type `Error`. Only
    /// comparing a value of that type can find, when it runs, a field that
    /// is no data.
    pub fn is_comparable(&self, id: TypeId) -> bool {
        self.same().has(id, Fact::Comparable)
    }

    /// Whether a type has an order (§6.3).
    pub fn is_ordered(&self, id: TypeId) -> bool {
        self.same().has(id, Fact::Ordered)
    }
}

/// By the entries alone: whether anybody asked for what follows from them is
/// no difference.
impl PartialEq for TypeTable {
    fn eq(&self, other: &TypeTable) -> bool {
        self.entries == other.entries && self.reserved == other.reserved
    }
}

impl Eq for TypeTable {}

impl fmt::Debug for TypeTable {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(&self.entries).finish()
    }
}
