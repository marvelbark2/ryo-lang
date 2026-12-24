//! Type descriptors: what generic runtime code knows about a type (plan
//! ch. 4.5; T-RT-01 contract).
//!
//! Each type the runtime can meet has one or more [`TypeDesc`]s. A
//! descriptor records the type's layout, its equality, order and hash
//! (§6.3), what releasing one of its objects involves, and one slot per
//! §24 codec for later tasks to fill. Descriptors are plain data that
//! generic routines read (comparison T-RT-03, release T-RT-02, codecs
//! T-CD-01); the native tier may specialise them later.
//!
//! # The table
//!
//! Descriptors live in a [`DescTable`] and refer to each other by
//! [`DescId`], so types may be recursive (`type Tree { kids: [Tree] }`) and
//! a table can be written into an image. The image stores, for each
//! descriptor, only its name, its [`Kind`] and its codec slots;
//! [`DescBuilder::build`] derives everything else (layouts, the §6.3 rule,
//! order, kind of thing, encodability, release) and checks the whole, so a
//! table cannot carry a layout that disagrees with its kinds. Building is
//! deterministic: the same kinds in the same order give the same table.
//!
//! The first [`BUILTIN_COUNT`] ids are the types with no parameters
//! ([`DescId::BOOL`] to [`DescId::ERROR`]), present in every table.
//!
//! A descriptor describes a type with its refinements removed: a
//! refinement changes no representation (§5.5(3), §5.11 row 6) and is
//! checked by code and codec plans.
//!
//! # One type, several descriptors
//!
//! Record types are structural (§5.4(1)), and so are the list, map,
//! function, query and stream types built from them. Several descriptors
//! may therefore describe one type: `Card` declared as `{ title, id }` and
//! the projection `p.{ id, title }`, or `[Card]` and `[{ id, title }]`.
//! Each keeps its own field order, which is what a codec writes (§24.3
//! "Field order"), and all have equal layouts. [`DescBuilder::build`]
//! groups the descriptors of a table into **type classes**: two
//! descriptors are in one class exactly when they describe one type,
//! compared structurally all the way down, recursive types included. A
//! nominal type (an enum and each of its cases, an error, a plain enum, an
//! opaque standard type, the environment of one lambda) is a class of its
//! own. [`DescTable::same_type`] and [`DescTable::accepts`] compare
//! classes, so neither the image builder nor compiled code needs to emit
//! one descriptor per structural type.
//!
//! # Which descriptor an object names
//!
//! An object's header names its own descriptor: a record's record type, a
//! list's list type, an enum value's case ([`Kind::Case`]), a closure's
//! environment ([`Kind::Closure`]). Static types whose values are objects
//! of a more specific descriptor (function types, enums with payloads)
//! never appear in a header ([`Body::Abstract`]). Release, equality and
//! hashing go by the header's descriptor; codecs go by the static type the
//! compiler gives them at the boundary.
//!
//! # Hooks
//!
//! A type whose objects have a body of their owner's making
//! ([`Body::Owner`]) also carries that owner's functions ([`OwnerHooks`]),
//! set when the table is built. They are the only code on a descriptor: no
//! part of an image's data, and left out when two descriptors are compared.
//! [`OwnerBodies`] is the reader that gives them to [`crate::cmp`].

#![warn(missing_docs)]
#![warn(clippy::undocumented_unsafe_blocks)]

mod build;
mod hooks;

use core::fmt;

pub use build::{DescBuilder, DescError, HooksRefused};
pub(crate) use hooks::BodyForm;
pub use hooks::{
    EntryHook, EqualHook, HashHook, NextRefHook, OwnerBodies, OwnerHooks, SizeHook, WriteHook,
};

use crate::layout::{BodyLayout, ListLayout, Repr, ScalarKind, Slot, Storage};

/// The index of a descriptor in its [`DescTable`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct DescId(pub u32);

/// The number of built-in descriptors, at ids `0..BUILTIN_COUNT`.
pub const BUILTIN_COUNT: u32 = 13;

impl DescId {
    /// `bool`.
    pub const BOOL: DescId = DescId(0);
    /// `int`.
    pub const INT: DescId = DescId(1);
    /// `decimal`.
    pub const DECIMAL: DescId = DescId(2);
    /// `float`.
    pub const FLOAT: DescId = DescId(3);
    /// `str`.
    pub const STR: DescId = DescId(4);
    /// `bytes`.
    pub const BYTES: DescId = DescId(5);
    /// `time`.
    pub const TIME: DescId = DescId(6);
    /// `date`.
    pub const DATE: DescId = DescId(7);
    /// `duration`.
    pub const DURATION: DescId = DescId(8);
    /// `json`.
    pub const JSON: DescId = DescId(9);
    /// `html`.
    pub const HTML: DescId = DescId(10);
    /// `secret`.
    pub const SECRET: DescId = DescId(11);
    /// The standard type `Error` ([`Kind::AnyError`]).
    pub const ERROR: DescId = DescId(12);

    /// The index as a `usize`.
    #[inline]
    pub const fn index(self) -> usize {
        self.0 as usize
    }
}

/// A use of a type: a descriptor, and whether `null` is allowed (`T?`). One
/// flag says all there is to say: a second `?` adds nothing (§5.2(2)).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TyRef {
    /// The non-nullable type.
    pub desc: DescId,
    /// Whether `null` is a possible value.
    pub nullable: bool,
}

impl TyRef {
    /// The non-nullable use of `desc`.
    #[inline]
    pub const fn of(desc: DescId) -> TyRef {
        TyRef {
            desc,
            nullable: false,
        }
    }

    /// The nullable use of `desc`.
    #[inline]
    pub const fn nullable(desc: DescId) -> TyRef {
        TyRef {
            desc,
            nullable: true,
        }
    }
}

/// A field of a record, row, error or case, or a captured value of a
/// closure.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct FieldDecl {
    /// The field's name.
    pub name: Box<str>,
    /// The field's type.
    pub ty: TyRef,
    /// Whether the field is optional (`f?: T`, §5.4(3)).
    pub optional: bool,
}

impl FieldDecl {
    /// A required field.
    pub fn new(name: impl Into<Box<str>>, ty: TyRef) -> FieldDecl {
        FieldDecl {
            name: name.into(),
            ty,
            optional: false,
        }
    }

    /// An optional field.
    pub fn optional(name: impl Into<Box<str>>, ty: TyRef) -> FieldDecl {
        FieldDecl {
            name: name.into(),
            ty,
            optional: true,
        }
    }
}

/// What a function returns.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Ret {
    /// No value (§5.1 `void`): zero words.
    Void,
    /// Does not return (`never`, §5.1): zero words, and a call never
    /// finishes normally.
    Never,
    /// A value of this type.
    Value(TyRef),
}

/// The key of an `id<T>` (§17.4).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum IdKey {
    /// A generated key: a UUID version 7, two words.
    Generated,
    /// A declared key of this type (§17.4(3)): the id has the key's
    /// representation. The key is `int` or `str` (`R-17.2-T2-1`; a
    /// refinement of either is described by its base).
    Declared(DescId),
}

/// What kind of thing a type's values are (§6.1).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Thing {
    /// Compared by content; may be encoded, stored, sent and used as a key.
    Data,
    /// Functions, lambdas, queries: no `==`, never encoded.
    Function,
    /// Streams, sockets, atoms, uploads, databases: no `==`, never encoded.
    Handle,
}

/// A standard library type the runtime implements natively, with an owner
/// body (`Path`, `Url`, `Regex`, `Password`, `Socket`, `Atom`, …).
/// Exhaustive (see the crate's design note).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum OpaqueClass {
    /// Data compared by content through its owning module.
    Data {
        /// Whether it may be encoded outside the database (§6.1(3);
        /// `false` for `Password`).
        encodable: bool,
        /// Whether its equality runs in constant time (`Password`, §6.3).
        constant_time: bool,
    },
    /// A function value.
    Function,
    /// A handle.
    Handle,
}

/// What a type is: the data a descriptor is built from.
///
/// Exhaustive (see the crate's design note): a new kind is a compile error
/// at every `match` that lists the kinds.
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
    /// `id<T>` of table `table`.
    Id {
        /// The qualified name of the table: `blog.Post`, or `tidy:notes.Note`
        /// for one of the package `tidy`. What follows the last `.` or `:`
        /// gives the text of a generated id its prefix.
        table: Box<str>,
        /// Its key.
        key: IdKey,
    },
    /// A plain enum (§5.6(3)).
    PlainEnum {
        /// The cases' names, in declaration order.
        cases: Box<[Box<str>]>,
    },
    /// `[T]`.
    List {
        /// The element type.
        elem: TyRef,
    },
    /// `map<K, V>`.
    Map {
        /// The key type: ordered data (§5.3(2)).
        key: TyRef,
        /// The value type.
        value: TyRef,
    },
    /// A record type (§5.4), or the row type of a table (§17.6).
    Record {
        /// The fields in declaration order: the order codecs use
        /// (§24.3, `R-24.3-P2`); the layout ignores it.
        fields: Box<[FieldDecl]>,
        /// For a row: the table's name. A row cannot be encoded outside the
        /// database (§6.1(3)).
        row_of: Option<Box<str>>,
    },
    /// An enum with payloads (§5.6). Its values are objects of its cases.
    Enum {
        /// The cases, each a [`Kind::Case`] descriptor, in declaration
        /// order.
        cases: Box<[DescId]>,
    },
    /// One case of an enum with payloads: the descriptor its values' objects
    /// name. A case without a payload has no fields; its one value is a
    /// frozen object of the image.
    Case {
        /// The enum.
        parent: DescId,
        /// The case's index in declaration order.
        index: u32,
        /// The payload's fields, in declaration order.
        fields: Box<[FieldDecl]>,
    },
    /// A declared error type (§5.7). The descriptor's name is the error's
    /// `name`.
    Error {
        /// Its `status` (§5.7(1)).
        status: u16,
        /// The declared fields, in declaration order.
        fields: Box<[FieldDecl]>,
        /// Its `message` when it declares no field of that name (§5.7(2)).
        default_message: Box<str>,
    },
    /// A function type (§5.9(1)). Its values are closure objects.
    Function {
        /// The parameter types, by position.
        params: Box<[TyRef]>,
        /// The result.
        result: Ret,
    },
    /// The environment of one lambda or function value: the descriptor its
    /// closure objects name.
    Closure {
        /// The function type the closure has (a [`Kind::Function`]).
        function: DescId,
        /// The captured values (§8.3).
        captures: Box<[FieldDecl]>,
    },
    /// `query<T>` (§18).
    Query {
        /// The row or projection type it yields.
        row: TyRef,
    },
    /// `stream<T>` (§16.1).
    Stream {
        /// The item type.
        item: TyRef,
    },
    /// A standard library type implemented natively.
    Opaque {
        /// What it is.
        class: OpaqueClass,
    },
    /// The standard type `Error` (§5.7(4)), the built-in
    /// [`DescId::ERROR`]. Every error type is assignable to it with no
    /// conversion (§5.11 row 9), and `catch x =>` binds `x` with it
    /// (§9.4(1)), so its values are objects of declared error types
    /// ([`Kind::Error`]); it never appears in a header ([`Body::Abstract`]).
    /// Code reads the common fields through the object's own descriptor
    /// ([`TypeDesc::error`]). `Fault` is not an `Error` (§9.3(1)): its
    /// descriptor is not a [`Kind::Error`], so this type does not accept it.
    AnyError,
}

/// The rule of §6.3 that decides equality (and, where [`TypeDesc::ordered`]
/// says so, order) for a type. Every rule is by content and is an
/// equivalence; where a type is ordered, `null` sorts first (§6.3, row
/// `T?`). Exhaustive (see the crate's design note).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Compare {
    /// Not data: `==` is a compile error (§6.1); no hash.
    None,
    /// `bool`: the word, 0 below 1 (`R-6.3-T1-1`).
    Bool,
    /// `int`, `time`, `date`, `duration`: the word as a signed integer
    /// (`R-6.3-T1-2`, `R-6.3-T1-6`).
    Integer,
    /// `decimal`: the two words as one signed 128-bit count
    /// (`R-6.3-T1-2`).
    Decimal,
    /// `float`: a total order on binary64 in which all NaNs are one value
    /// above `+∞` and the two zeros are one value (`R-6.3-T1-3`, §6.6(2)).
    /// A hash must agree: every NaN hashes alike, and `-0` as `+0`.
    Float,
    /// `str`, `bytes`: lexicographic over the bytes, a proper prefix first
    /// (`R-6.3-T1-4`, `R-6.3-T1-5`). On `str` this is the order by scalar
    /// value too, because UTF-8 encoding preserves it.
    Bytes,
    /// A generated `id`: lexicographic over its 16 bytes (`R-6.3-T1-7`).
    Uuid,
    /// A plain enum: by case index (`R-6.3-T1-8`).
    EnumIndex,
    /// An enum with payloads: the case index, then the payload fields; no
    /// order (`R-6.3-T1-9`).
    Cases,
    /// `[T]`: pairwise over the elements, then by length; ordered only when
    /// `T` is (`R-6.3-T1-10`).
    List,
    /// `map<K, V>`: equal key sets, each key's values equal; no order
    /// (`R-6.3-T1-11`).
    Map,
    /// Record, row, error, case: the same fields present, each pair equal;
    /// no order (`R-6.3-T1-12`).
    ///
    /// The standard type `Error` ([`Kind::AnyError`]), whose values are
    /// objects of any declared error type, has this rule too, but §6.3
    /// does not settle what it compares: the question is open as spec
    /// issue SFI-16 (equality and hashing of values of static type
    /// `Error`, §6.3). The interim reading: two values of static type
    /// `Error` compare by descriptor identity first (both headers name one
    /// descriptor, that is one declared error type), then by every field
    /// of that descriptor; never by `name`, which two error types may
    /// share. T-RT-03 owns the implementation, and the hash must agree
    /// with this equality (§6.3(4)).
    Fields,
    /// `json`: the structural equality of `R-6.3-T1-14`, implemented by its
    /// owning module; no order.
    Json,
    /// `html`: equal serialisations (§14.8, `R-6.3-T1-15`); no order.
    Html,
    /// `secret`, `Password`: content equality that takes the same time
    /// wherever the contents differ (`R-6.3-T1-16`); no order.
    ConstantTime,
    /// Another opaque standard data type: by content, through its owning
    /// module; not ordered.
    Opaque,
}

/// How an object whose header names this descriptor is released when its
/// count reaches zero. Every reference listed may be null; release skips
/// it. Exhaustive (see the crate's design note).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Release {
    /// Not an object: a scalar.
    Scalar,
    /// Never named by a header (function types, enums with payloads,
    /// `Error`, ids): the object names a more specific descriptor.
    Abstract,
    /// No references inside: `str`, `bytes`, `secret`, a list of scalars.
    /// A byte string whose `aux` has [`crate::layout::BYTES_FLAG`] set is
    /// the exception that its descriptor cannot tell: it is released by the
    /// descriptor's hooks.
    Leaf,
    /// The references at these byte offsets (records, rows, errors, cases,
    /// closures).
    Fields(Box<[u32]>),
    /// A list of references: each of its `aux` elements.
    Elements,
    /// By the hooks of its owning module ([`TypeDesc::hooks`]): maps,
    /// `json`, `html`, queries, opaque types (handles, streams among them,
    /// through T-RT-02's handle table). Without hooks its memory and its
    /// references stay until its region ends.
    Owner,
}

/// What follows the header of an object whose header names this
/// descriptor. Exhaustive (see the crate's design note).
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub enum Body {
    /// Not an object: a scalar.
    Scalar,
    /// Never named by a header (function types, enums with payloads,
    /// `Error`, ids).
    Abstract,
    /// Fields: record, row, error, case, closure.
    Fields(BodyLayout),
    /// A byte string: `str`, `bytes`, `secret` ([`crate::layout::bytes_size`]).
    Bytes,
    /// A list.
    List(ListLayout),
    /// Defined by the owning module: maps (T-RT-07), `json`, `html`,
    /// queries, streams, opaque types.
    Owner,
}

/// A boundary format of §24 whose encoder and decoder are generated from
/// each declared type: one pair of [`Codecs`] slots each. Exhaustive (see
/// the crate's design note).
///
/// Markup is not one of them, although the §24.1 table lists it beside
/// JSON for responses, stream items and sent socket messages. Markup is
/// how one type, `html`, is written (§14.8): its bytes depend on the
/// `html` value alone, not on a declared type around it, and no boundary
/// decodes markup. A slot pair on every descriptor would stay empty on
/// all but `html`, and on `html` would name the one serialiser its owning
/// module already provides ([`Body::Owner`]); the code that writes a
/// response, a stream item or a socket message chooses markup by the
/// static type `html`, not through a codec plan.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Format {
    /// Text forms (§24.2): paths, query strings, forms, environment.
    Text,
    /// JSON (§24.3, §24.4).
    Json,
    /// Database column values (§17.8, §24.5).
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

/// A codec plan: an index into the image's plans, of one that is a codec
/// program. Its format is T-IR-06's (`ryo-plan`), its interpreter T-CD-01's.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct CodecPlanId(pub u32);

/// The codec slots of a descriptor: one plan for each format and
/// direction, empty until the image builder fills them.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Codecs {
    slots: [Option<CodecPlanId>; 6],
}

impl Codecs {
    #[inline]
    const fn slot(format: Format, direction: Direction) -> usize {
        (format as usize) * 2 + direction as usize
    }

    /// The plan for `format` and `direction`, if any.
    #[inline]
    pub fn get(&self, format: Format, direction: Direction) -> Option<CodecPlanId> {
        self.slots[Codecs::slot(format, direction)]
    }

    pub(crate) fn set(&mut self, format: Format, direction: Direction, plan: CodecPlanId) {
        self.slots[Codecs::slot(format, direction)] = Some(plan);
    }

    /// Whether every slot is empty.
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.slots.iter().all(Option::is_none)
    }

    /// The filled slots, in a fixed order.
    pub fn iter(&self) -> impl Iterator<Item = (Format, Direction, CodecPlanId)> + '_ {
        const ALL: [(Format, Direction); 6] = [
            (Format::Text, Direction::Encode),
            (Format::Text, Direction::Decode),
            (Format::Json, Direction::Encode),
            (Format::Json, Direction::Decode),
            (Format::Column, Direction::Encode),
            (Format::Column, Direction::Decode),
        ];
        ALL.iter()
            .filter_map(|&(f, d)| self.get(f, d).map(|p| (f, d, p)))
    }
}

/// Where an error's `message` comes from (§5.7(2)).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ErrorMessage<'a> {
    /// The declared field `message`, at this index of the error's fields.
    Field(usize),
    /// No such field: this text.
    Text(&'a str),
}

/// The common fields of an error (§5.7(1)), which code typed `Error`
/// ([`Kind::AnyError`]) reads through the header's descriptor (§5.11 row 9
/// converts nothing).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ErrorInfo<'a> {
    /// `name`.
    pub name: &'a str,
    /// `status`.
    pub status: u16,
    /// `message`.
    pub message: ErrorMessage<'a>,
}

/// The runtime's description of one type.
#[derive(Clone, PartialEq, Debug)]
pub struct TypeDesc {
    pub(crate) id: DescId,
    pub(crate) name: Box<str>,
    pub(crate) kind: Kind,
    pub(crate) repr: Repr,
    pub(crate) body: Body,
    pub(crate) thing: Thing,
    pub(crate) compare: Compare,
    pub(crate) ordered: bool,
    pub(crate) encodable: bool,
    pub(crate) release: Release,
    pub(crate) codecs: Codecs,
    pub(crate) message_field: Option<usize>,
    /// The type class: equal exactly for descriptors of one type.
    pub(crate) class: u32,
    /// The functions of the module that owns its objects' bodies.
    pub(crate) hooks: hooks::Attached,
}

impl TypeDesc {
    /// Its id in its table.
    #[inline]
    pub fn id(&self) -> DescId {
        self.id
    }

    /// Its name, for messages: a declared name (`Order`, an error's name),
    /// a case as `Enum.case`, or a written form (`[decimal?]`).
    #[inline]
    pub fn name(&self) -> &str {
        &self.name
    }

    /// What it is.
    #[inline]
    pub fn kind(&self) -> &Kind {
        &self.kind
    }

    /// How a non-null value of it is represented.
    #[inline]
    pub fn repr(&self) -> Repr {
        self.repr
    }

    /// How a non-null value of it is stored.
    #[inline]
    pub fn storage(&self) -> Storage {
        self.repr.storage()
    }

    /// Its slot where used non-nullable or nullable.
    #[inline]
    pub fn slot(&self, nullable: bool) -> Slot {
        Slot::new(self.repr, nullable)
    }

    /// Its scalar kind, if a value of it is a scalar.
    #[inline]
    pub fn scalar(&self) -> Option<ScalarKind> {
        match self.repr {
            Repr::Scalar(k) => Some(k),
            Repr::Ref => None,
        }
    }

    /// What follows the header of an object that names it.
    #[inline]
    pub fn body(&self) -> &Body {
        &self.body
    }

    /// The field layout of an object that names it, if it has fields.
    #[inline]
    pub fn fields_layout(&self) -> Option<&BodyLayout> {
        match &self.body {
            Body::Fields(b) => Some(b),
            _ => None,
        }
    }

    /// The declared fields (records, rows, errors, cases) or captures
    /// (closures), in the static type's order. Empty for other kinds.
    pub fn field_decls(&self) -> &[FieldDecl] {
        match &self.kind {
            Kind::Record { fields, .. }
            | Kind::Case { fields, .. }
            | Kind::Error { fields, .. } => fields,
            Kind::Closure { captures, .. } => captures,
            _ => &[],
        }
    }

    /// The index of the declared field named `name`.
    pub fn field_index(&self, name: &str) -> Option<usize> {
        self.field_decls().iter().position(|f| &*f.name == name)
    }

    /// What kind of thing its values are (§6.1).
    #[inline]
    pub fn thing(&self) -> Thing {
        self.thing
    }

    /// Whether it is data (§6.1): only data has `==`, a hash, and may be
    /// encoded, stored, sent or used as a key.
    #[inline]
    pub fn is_data(&self) -> bool {
        self.thing == Thing::Data
    }

    /// The rule of §6.3 for its equality and order.
    #[inline]
    pub fn compare(&self) -> Compare {
        self.compare
    }

    /// Whether it has the order of §6.3 (`<`, sorting, map keys).
    #[inline]
    pub fn ordered(&self) -> bool {
        self.ordered
    }

    /// Whether a hash is defined: exactly when equality is. A hash must
    /// agree with equality (§6.3(4)).
    #[inline]
    pub fn hashable(&self) -> bool {
        self.compare != Compare::None
    }

    /// Whether it may be encoded at a boundary other than the database:
    /// data that contains no `secret`, `Password` or row (§6.1(3)).
    #[inline]
    pub fn encodable(&self) -> bool {
        self.encodable
    }

    /// How an object that names it is released.
    #[inline]
    pub fn release(&self) -> &Release {
        &self.release
    }

    /// Its codec slots.
    #[inline]
    pub fn codecs(&self) -> &Codecs {
        &self.codecs
    }

    /// The hooks of the module that owns the bodies of its objects, if it
    /// was given any ([`DescBuilder::set_hooks`]). They are no part of the
    /// descriptor's equality.
    #[inline]
    pub fn hooks(&self) -> Option<&'static OwnerHooks> {
        self.hooks.0
    }

    /// For an error type: its common fields.
    pub fn error(&self) -> Option<ErrorInfo<'_>> {
        match &self.kind {
            Kind::Error {
                status,
                default_message,
                ..
            } => Some(ErrorInfo {
                name: &self.name,
                status: *status,
                message: match self.message_field {
                    Some(i) => ErrorMessage::Field(i),
                    None => ErrorMessage::Text(default_message),
                },
            }),
            _ => None,
        }
    }
}

/// The descriptors of one image (or one test): immutable once built, and
/// shared by every worker.
///
/// Descriptors never move while the table lives, so an object's header may
/// point at one.
#[derive(Clone, PartialEq, Debug)]
pub struct DescTable {
    descs: Box<[TypeDesc]>,
}

impl DescTable {
    /// A builder holding the built-in descriptors.
    pub fn builder() -> DescBuilder {
        DescBuilder::new()
    }

    /// The descriptor `id`, if the table has it.
    #[inline]
    pub fn get(&self, id: DescId) -> Option<&TypeDesc> {
        self.descs.get(id.index())
    }

    /// The number of descriptors.
    #[inline]
    pub fn len(&self) -> usize {
        self.descs.len()
    }

    /// Whether the table is empty (never true: the built-ins are always
    /// present).
    #[inline]
    pub fn is_empty(&self) -> bool {
        self.descs.is_empty()
    }

    /// Every descriptor, in id order.
    pub fn iter(&self) -> impl ExactSizeIterator<Item = &TypeDesc> + '_ {
        self.descs.iter()
    }

    /// Whether `desc` is one of this table's descriptors (by address).
    pub fn contains(&self, desc: &TypeDesc) -> bool {
        self.get(desc.id).is_some_and(|d| core::ptr::eq(d, desc))
    }

    /// Whether `a` and `b` describe one type: the same type class
    /// (structural types compared all the way down, nominal types only to
    /// themselves). `false` if either is not in the table. O(1).
    #[inline]
    pub fn same_type(&self, a: DescId, b: DescId) -> bool {
        match (self.get(a), self.get(b)) {
            (Some(a), Some(b)) => a.class == b.class,
            _ => false,
        }
    }

    /// Whether an object whose header names `obj` may be held where the
    /// static type is `declared`: in a field, an element, a result. This is
    /// what lets compiled code trust the layout its static types give.
    ///
    /// Accepted: a descriptor of the same type ([`DescTable::same_type`]:
    /// a record of the same structural type with its fields in another
    /// order, a list of records of that type, and so on, §5.4(1)); a case
    /// of the declared enum; a closure whose function type is the declared
    /// one; for a declared key `id<T>`, an object of the key's type; and,
    /// for the standard type `Error`, an object of any declared error type
    /// (§5.11 row 9). Nothing else: §5.11 rows 4, 5 and 8 convert, and the
    /// compiler emits the conversion. Row 9 applies to the value itself,
    /// not inside a type (§5.11): a `[NotFound]` is not accepted for
    /// `[Error]`, nor a `{ last: NotFound }` for `{ last: Error }`; a
    /// `[Error]` holds error objects of any declared type. A refinement
    /// has its base's descriptor, so row 6 needs no rule here. `obj` must
    /// belong to this table.
    ///
    /// O(1) and allocation-free: it compares the type classes computed when
    /// the table was built.
    pub fn accepts(&self, declared: DescId, obj: &TypeDesc) -> bool {
        if !self.contains(obj) {
            return false;
        }
        let Some(d) = self.get(declared) else {
            return false;
        };
        if d.class == obj.class {
            return true;
        }
        match (&d.kind, &obj.kind) {
            (Kind::Enum { .. }, Kind::Case { parent, .. }) => self[*parent].class == d.class,
            (Kind::Function { .. }, Kind::Closure { function, .. }) => {
                self[*function].class == d.class
            }
            (
                Kind::Id {
                    key: IdKey::Declared(k),
                    ..
                },
                _,
            ) => self[*k].class == obj.class,
            (Kind::AnyError, Kind::Error { .. }) => true,
            _ => false,
        }
    }
}

impl core::ops::Index<DescId> for DescTable {
    type Output = TypeDesc;

    /// # Panics
    ///
    /// If the table has no descriptor `id`.
    fn index(&self, id: DescId) -> &TypeDesc {
        &self.descs[id.index()]
    }
}

impl fmt::Display for DescId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{}", self.0)
    }
}
