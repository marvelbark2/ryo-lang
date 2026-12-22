//! Building and checking a descriptor table.

use core::fmt;
use core::hash::Hash;
use core::mem::Discriminant;
use std::collections::HashMap;

use super::hooks::Attached;
use super::{
    BUILTIN_COUNT, Body, CodecPlanId, Codecs, Compare, DescId, DescTable, Direction, FieldDecl,
    Format, IdKey, Kind, OpaqueClass, OwnerHooks, Release, Ret, Thing, TyRef, TypeDesc,
};
use crate::layout::{
    BodyLayout, FieldSpec, LayoutError, ListLayout, MAX_ENUM_CASES, Repr, ScalarKind, Slot,
};

/// Field names an error may not declare (§5.7(3)).
const RESERVED_ERROR_FIELDS: [&str; 6] = ["status", "name", "type", "title", "detail", "instance"];

/// Why a descriptor table cannot be built.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum DescError {
    /// An id that names no descriptor of the builder.
    Unknown {
        /// The id.
        id: DescId,
    },
    /// A descriptor that refers to an id that names no descriptor.
    UnknownRef {
        /// The descriptor.
        from: DescId,
        /// The id it names.
        to: DescId,
    },
    /// [`DescBuilder::define`] called twice for one id.
    AlreadyDefined {
        /// The id.
        id: DescId,
    },
    /// An id reserved and never defined.
    Undefined {
        /// The id.
        id: DescId,
    },
    /// A body with no layout.
    Layout {
        /// The descriptor.
        id: DescId,
        /// Why.
        error: LayoutError,
    },
    /// A plain enum with more than [`MAX_ENUM_CASES`] cases.
    TooManyCases {
        /// The descriptor.
        id: DescId,
        /// The number of cases.
        count: usize,
    },
    /// A name given twice where names must be unique (plain enum cases).
    DuplicateName {
        /// The descriptor.
        id: DescId,
        /// The name.
        name: Box<str>,
    },
    /// A map whose key type is not ordered data (§5.3(2)).
    MapKeyNotOrdered {
        /// The map type.
        id: DescId,
    },
    /// A declared key whose type is not `int` or `str` (`R-17.2-T2-1`,
    /// [`IdKey::Declared`]).
    BadIdKey {
        /// The id type.
        id: DescId,
    },
    /// An enum and its cases that do not name each other consistently.
    BadCase {
        /// The enum or case descriptor.
        id: DescId,
    },
    /// A closure whose function type is not a [`Kind::Function`].
    NotAFunction {
        /// The closure descriptor.
        id: DescId,
    },
    /// A field name the specification reserves (§5.6(4), §5.7(3)).
    ReservedField {
        /// The descriptor.
        id: DescId,
        /// The field's name.
        field: Box<str>,
    },
    /// An error whose `message` field is not a required `str` (§5.7(2)).
    BadMessageField {
        /// The error descriptor.
        id: DescId,
    },
    /// An error status outside 400 to 599 (`R-3.3-3`).
    BadStatus {
        /// The error descriptor.
        id: DescId,
        /// The status.
        status: u16,
    },
    /// A codec plan in a slot the type does not allow: any codec for a type
    /// that is not data, or a text or JSON encoder for a type that cannot
    /// be encoded outside the database (§6.1(3)).
    CodecNotAllowed {
        /// The descriptor.
        id: DescId,
        /// The slot's format.
        format: Format,
        /// The slot's direction.
        direction: Direction,
    },
    /// Hooks on a descriptor that takes none, or not these
    /// ([`DescBuilder::set_hooks`]).
    HooksNotAllowed {
        /// The descriptor.
        id: DescId,
        /// Why.
        why: HooksRefused,
    },
}

/// Why a descriptor does not take the hooks it was given.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HooksRefused {
    /// This crate defines the body of its objects: a record, a list, a
    /// closure; or it has none: a scalar, a function type, an enum.
    NotOwned,
    /// It is a stream or an opaque type that is a handle, whose objects
    /// belong to [`crate::handle`]. A map with a handle in its values is
    /// neither, and takes the hooks of maps.
    Handle,
    /// A body of slots and bytes ([`OwnerHooks::slots`]) for a map, whose
    /// header counts its entries, or for a byte string.
    Form,
    /// A hook that nothing asks for on this type: a map's entries on
    /// another type; an equality on a map or a byte string, which are
    /// compared by their entries and their bytes; an equality or an encoded
    /// form on a type that is not data (§6.1); an encoded form on a byte
    /// string.
    Unused,
}

impl fmt::Display for HooksRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            HooksRefused::NotOwned => "its body is not its owner's",
            HooksRefused::Handle => "it is a handle",
            HooksRefused::Form => "its body cannot be of slots and bytes",
            HooksRefused::Unused => "one of them would never be asked",
        })
    }
}

impl fmt::Display for DescError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            DescError::Unknown { id } => write!(f, "no descriptor {id}"),
            DescError::UnknownRef { from, to } => {
                write!(f, "descriptor {from} refers to {to}, which does not exist")
            }
            DescError::AlreadyDefined { id } => write!(f, "descriptor {id} is defined twice"),
            DescError::Undefined { id } => write!(f, "descriptor {id} is reserved but not defined"),
            DescError::Layout { id, error } => write!(f, "descriptor {id}: {error}"),
            DescError::TooManyCases { id, count } => write!(
                f,
                "descriptor {id}: {count} cases; this implementation allows at most {MAX_ENUM_CASES}"
            ),
            DescError::DuplicateName { id, name } => {
                write!(f, "descriptor {id}: the name `{name}` is given twice")
            }
            DescError::MapKeyNotOrdered { id } => {
                write!(
                    f,
                    "descriptor {id}: a map key must be ordered data (§5.3(2))"
                )
            }
            DescError::BadIdKey { id } => {
                write!(
                    f,
                    "descriptor {id}: a declared key must be an `int` or a `str` (§17.2)"
                )
            }
            DescError::BadCase { id } => {
                write!(f, "descriptor {id}: an enum and its cases do not agree")
            }
            DescError::NotAFunction { id } => {
                write!(
                    f,
                    "descriptor {id}: a closure's type must be a function type"
                )
            }
            DescError::ReservedField { id, field } => {
                write!(f, "descriptor {id}: the field name `{field}` is reserved")
            }
            DescError::BadMessageField { id } => write!(
                f,
                "descriptor {id}: an error's `message` field must be a required `str` (§5.7(2))"
            ),
            DescError::BadStatus { id, status } => {
                write!(
                    f,
                    "descriptor {id}: status {status} is not between 400 and 599 (§3.3(3))"
                )
            }
            DescError::CodecNotAllowed {
                id,
                format,
                direction,
            } => write!(
                f,
                "descriptor {id}: its type allows no {direction:?} plan for {format:?} (§6.1)"
            ),
            DescError::HooksNotAllowed { id, why } => {
                write!(f, "descriptor {id} does not take the hooks given: {why}")
            }
        }
    }
}

impl std::error::Error for DescError {}

#[derive(Clone, Debug)]
struct Entry {
    name: Box<str>,
    kind: Option<Kind>,
    codecs: Codecs,
    hooks: Option<&'static OwnerHooks>,
}

/// Collects descriptors and builds a [`DescTable`].
///
/// Ids are given in the order descriptors are added or reserved. A
/// recursive type is reserved first, so its own fields can name it, and
/// defined afterwards.
///
/// ```
/// use ryo_rt::desc::{DescBuilder, DescId, FieldDecl, Kind, TyRef};
///
/// // type Tree { label: str, kids: [Tree] }
/// let mut b = DescBuilder::new();
/// let tree = b.reserve("Tree");
/// let kids = b.add("[Tree]", Kind::List { elem: TyRef::of(tree) });
/// b.define(tree, Kind::Record {
///     fields: vec![
///         FieldDecl::new("label", TyRef::of(DescId::STR)),
///         FieldDecl::new("kids", TyRef::of(kids)),
///     ]
///     .into(),
///     row_of: None,
/// })
/// .unwrap();
/// let table = b.build().unwrap();
/// assert!(table[tree].is_data());
/// assert_eq!(table[tree].fields_layout().unwrap().size(), 32);
/// ```
#[derive(Clone, Debug)]
pub struct DescBuilder {
    entries: Vec<Entry>,
}

/// Whether a type of `kind` takes the hooks `h`.
fn check_hooks(kind: &Kind, repr: Repr, thing: Thing, h: &OwnerHooks) -> Result<(), HooksRefused> {
    if matches!(repr, Repr::Scalar(_)) {
        return Err(HooksRefused::NotOwned);
    }
    let data = thing == Thing::Data;
    let (map, bytes) = match kind {
        Kind::Map { .. } => (true, false),
        Kind::Str | Kind::Bytes | Kind::Secret => (false, true),
        // Asked by the type itself: a map with a handle in its values is of
        // the thing `Handle` too (§6.1(1)), and its body is a map's.
        Kind::Stream { .. }
        | Kind::Opaque {
            class: OpaqueClass::Handle,
        } => return Err(HooksRefused::Handle),
        Kind::Json | Kind::Html | Kind::Query { .. } | Kind::Opaque { .. } => (false, false),
        _ => return Err(HooksRefused::NotOwned),
    };
    if h.has_slots() && (map || bytes) {
        return Err(HooksRefused::Form);
    }
    let unused = (h.entries.is_some() && !map)
        || (h.equality.is_some() && (map || bytes || !data))
        || (h.write.is_some() && (bytes || !data));
    if unused {
        return Err(HooksRefused::Unused);
    }
    Ok(())
}

impl Default for DescBuilder {
    fn default() -> DescBuilder {
        DescBuilder::new()
    }
}

impl DescBuilder {
    /// A builder holding the [`BUILTIN_COUNT`] built-in descriptors at their
    /// fixed ids.
    pub fn new() -> DescBuilder {
        let mut b = DescBuilder {
            entries: Vec::new(),
        };
        let builtins = [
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
        for (name, kind) in builtins {
            b.add(name, kind);
        }
        debug_assert_eq!(b.entries.len(), BUILTIN_COUNT as usize);
        b
    }

    /// The number of descriptors added or reserved so far.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Whether the builder is empty (never true: it starts with the
    /// built-ins).
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Reserves an id for a descriptor named `name`, to be defined later.
    pub fn reserve(&mut self, name: impl Into<Box<str>>) -> DescId {
        let id = DescId(u32::try_from(self.entries.len()).expect("more than 2³² descriptors"));
        self.entries.push(Entry {
            name: name.into(),
            kind: None,
            codecs: Codecs::default(),
            hooks: None,
        });
        id
    }

    /// Defines a reserved descriptor.
    pub fn define(&mut self, id: DescId, kind: Kind) -> Result<(), DescError> {
        let e = self
            .entries
            .get_mut(id.index())
            .ok_or(DescError::Unknown { id })?;
        if e.kind.is_some() {
            return Err(DescError::AlreadyDefined { id });
        }
        e.kind = Some(kind);
        Ok(())
    }

    /// Adds a descriptor.
    pub fn add(&mut self, name: impl Into<Box<str>>, kind: Kind) -> DescId {
        let id = self.reserve(name);
        self.entries[id.index()].kind = Some(kind);
        id
    }

    /// Fills one codec slot. [`DescBuilder::build`] checks that the type
    /// allows it.
    pub fn set_codec(
        &mut self,
        id: DescId,
        format: Format,
        direction: Direction,
        plan: CodecPlanId,
    ) -> Result<(), DescError> {
        self.entries
            .get_mut(id.index())
            .ok_or(DescError::Unknown { id })?
            .codecs
            .set(format, direction, plan);
        Ok(())
    }

    /// Adds the placeholder type, named `name`: what the compiler binds a
    /// type parameter to where a call leaves out every argument that would
    /// say what it is. It is an opaque data type that no value has, so it
    /// may be encoded, is not compared in constant time and takes no hooks.
    /// As a type argument it passes like any other, and since the call has
    /// no value of it, a native sees `null` at each parameter of that type,
    /// which is its nullable form there.
    pub fn add_placeholder(&mut self, name: impl Into<Box<str>>) -> DescId {
        self.add(
            name,
            Kind::Opaque {
                class: OpaqueClass::Data {
                    encodable: true,
                    constant_time: false,
                },
            },
        )
    }

    /// Gives descriptor `id`, a built-in one included, the hooks of the
    /// module that owns its objects' bodies, in place of any given before.
    /// [`DescBuilder::build`] checks that the type takes them: an owner body
    /// that is no handle object's ([`crate::handle::is_handle_desc`]), or a
    /// byte string, for which they say how an object with
    /// [`crate::layout::BYTES_FLAG`] set is released and copied. They are
    /// code and no part of the table's data: a table read from an image is
    /// given them again.
    pub fn set_hooks(&mut self, id: DescId, hooks: &'static OwnerHooks) -> Result<(), DescError> {
        self.entries
            .get_mut(id.index())
            .ok_or(DescError::Unknown { id })?
            .hooks = Some(hooks);
        Ok(())
    }

    /// Checks every descriptor, derives layouts and rules, and builds the
    /// table. The first error found, in id order, is returned.
    pub fn build(self) -> Result<DescTable, DescError> {
        let n = self.entries.len();
        let mut names = Vec::with_capacity(n);
        let mut kinds = Vec::with_capacity(n);
        let mut codecs = Vec::with_capacity(n);
        let mut hooks = Vec::with_capacity(n);
        for (i, e) in self.entries.into_iter().enumerate() {
            let id = DescId(i as u32);
            kinds.push(e.kind.ok_or(DescError::Undefined { id })?);
            names.push(e.name);
            codecs.push(e.codecs);
            hooks.push(e.hooks);
        }

        // References and local rules.
        for (i, kind) in kinds.iter().enumerate() {
            let id = DescId(i as u32);
            let mut bad = None;
            for_each_ref(kind, |to| {
                if bad.is_none() && to.index() >= n {
                    bad = Some(to);
                }
            });
            if let Some(to) = bad {
                return Err(DescError::UnknownRef { from: id, to });
            }
            check_local(id, kind, &kinds)?;
        }

        // Representations; declared keys first need their key's.
        let mut reprs = Vec::with_capacity(n);
        for (i, kind) in kinds.iter().enumerate() {
            let id = DescId(i as u32);
            let repr = match kind {
                Kind::Id {
                    key: IdKey::Declared(k),
                    ..
                } => key_repr(&kinds[k.index()]).ok_or(DescError::BadIdKey { id })?,
                k => own_repr(k).expect("every kind but a declared id has its own representation"),
            };
            reprs.push(repr);
        }

        let things = fix_things(&kinds);
        let ordered = fix_ordered(&kinds);
        let encodable = fix_encodable(&kinds, &things);
        let classes = fix_classes(&kinds);

        // Rules that need the derived facts.
        for (i, kind) in kinds.iter().enumerate() {
            let id = DescId(i as u32);
            match kind {
                Kind::Map { key, .. } => {
                    if things[key.desc.index()] != Thing::Data || !ordered[key.desc.index()] {
                        return Err(DescError::MapKeyNotOrdered { id });
                    }
                }
                Kind::Enum { cases } => {
                    for (pos, c) in cases.iter().enumerate() {
                        match &kinds[c.index()] {
                            Kind::Case { parent, index, .. }
                                if *parent == id && *index as usize == pos => {}
                            _ => return Err(DescError::BadCase { id }),
                        }
                    }
                }
                Kind::Case { parent, index, .. } => match &kinds[parent.index()] {
                    Kind::Enum { cases } if cases.get(*index as usize) == Some(&id) => {}
                    _ => return Err(DescError::BadCase { id }),
                },
                Kind::Closure { function, .. }
                    if !matches!(kinds[function.index()], Kind::Function { .. }) =>
                {
                    return Err(DescError::NotAFunction { id });
                }
                _ => {}
            }
            let data = things[i] == Thing::Data;
            for (format, direction, _) in codecs[i].iter() {
                let allowed = data
                    && (encodable[i] || direction == Direction::Decode || format == Format::Column);
                if !allowed {
                    return Err(DescError::CodecNotAllowed {
                        id,
                        format,
                        direction,
                    });
                }
            }
            if let Some(h) = hooks[i]
                && let Err(why) = check_hooks(kind, reprs[i], things[i], h)
            {
                return Err(DescError::HooksNotAllowed { id, why });
            }
        }

        let slot_of = |t: &TyRef| Slot::new(reprs[t.desc.index()], t.nullable);
        let mut descs = Vec::with_capacity(n);
        for (i, ((name, kind), codecs)) in
            names.into_iter().zip(kinds.iter()).zip(codecs).enumerate()
        {
            let id = DescId(i as u32);
            let repr = reprs[i];
            let body = match kind {
                _ if matches!(repr, Repr::Scalar(_)) => Body::Scalar,
                Kind::Id { .. } | Kind::Function { .. } | Kind::Enum { .. } | Kind::AnyError => {
                    Body::Abstract
                }
                Kind::Str | Kind::Bytes | Kind::Secret => Body::Bytes,
                Kind::List { elem } => Body::List(ListLayout::new(slot_of(elem))),
                Kind::Record { fields, .. }
                | Kind::Case { fields, .. }
                | Kind::Error { fields, .. } => Body::Fields(
                    BodyLayout::record(&specs(fields, &slot_of))
                        .map_err(|error| DescError::Layout { id, error })?,
                ),
                Kind::Closure { captures, .. } => Body::Fields(
                    BodyLayout::closure(&specs(captures, &slot_of))
                        .map_err(|error| DescError::Layout { id, error })?,
                ),
                _ => Body::Owner,
            };
            let release = match &body {
                Body::Scalar => Release::Scalar,
                Body::Abstract => Release::Abstract,
                Body::Bytes => Release::Leaf,
                Body::List(l) if l.elem().storage().is_ref() => Release::Elements,
                Body::List(_) => Release::Leaf,
                Body::Fields(b) if b.refs().is_empty() => Release::Leaf,
                Body::Fields(b) => Release::Fields(b.refs().into()),
                Body::Owner => Release::Owner,
            };
            let compare = if things[i] == Thing::Data {
                compare_of(kind, &kinds)
            } else {
                Compare::None
            };
            let message_field = match kind {
                Kind::Error { fields, .. } => fields.iter().position(|f| &*f.name == "message"),
                _ => None,
            };
            descs.push(TypeDesc {
                id,
                name,
                kind: kind.clone(),
                repr,
                body,
                thing: things[i],
                compare,
                ordered: ordered[i],
                encodable: encodable[i],
                release,
                codecs,
                message_field,
                class: classes[i],
                hooks: Attached(hooks[i]),
            });
        }
        Ok(DescTable {
            descs: descs.into_boxed_slice(),
        })
    }
}

fn specs<'a>(fields: &'a [FieldDecl], slot_of: &impl Fn(&TyRef) -> Slot) -> Vec<FieldSpec<'a>> {
    fields
        .iter()
        .map(|f| FieldSpec {
            key: &f.name,
            slot: slot_of(&f.ty),
            optional: f.optional,
        })
        .collect()
}

fn for_each_ref(kind: &Kind, mut f: impl FnMut(DescId)) {
    let mut fields = |fs: &[FieldDecl]| fs.iter().for_each(|x| f(x.ty.desc));
    match kind {
        Kind::Id {
            key: IdKey::Declared(k),
            ..
        } => f(*k),
        Kind::List { elem } => f(elem.desc),
        Kind::Map { key, value } => {
            f(key.desc);
            f(value.desc);
        }
        Kind::Record { fields: fs, .. } | Kind::Error { fields: fs, .. } => fields(fs),
        Kind::Case {
            parent, fields: fs, ..
        } => {
            fields(fs);
            f(*parent);
        }
        Kind::Enum { cases } => cases.iter().for_each(|c| f(*c)),
        Kind::Function { params, result } => {
            params.iter().for_each(|p| f(p.desc));
            if let Ret::Value(t) = result {
                f(t.desc);
            }
        }
        Kind::Closure { function, captures } => {
            fields(captures);
            f(*function);
        }
        Kind::Query { row: t } | Kind::Stream { item: t } => f(t.desc),
        _ => {}
    }
}

/// The parts whose kind of thing (§6.1(1)) and encodability a composite
/// type inherits. A map is "as `V`" (§5.1); its key is checked to be data.
fn for_each_part(kind: &Kind, mut f: impl FnMut(DescId)) {
    match kind {
        Kind::List { elem } => f(elem.desc),
        Kind::Map { key, value } => {
            f(key.desc);
            f(value.desc);
        }
        Kind::Record { fields, .. } | Kind::Case { fields, .. } | Kind::Error { fields, .. } => {
            fields.iter().for_each(|x| f(x.ty.desc));
        }
        Kind::Enum { cases } => cases.iter().for_each(|c| f(*c)),
        _ => {}
    }
}

/// The rules of one descriptor that need nothing derived. `kinds` is every
/// descriptor's kind; the references of `kind` are known to be in range.
fn check_local(id: DescId, kind: &Kind, kinds: &[Kind]) -> Result<(), DescError> {
    match kind {
        Kind::PlainEnum { cases } => {
            if cases.len() > MAX_ENUM_CASES as usize {
                return Err(DescError::TooManyCases {
                    id,
                    count: cases.len(),
                });
            }
            let mut sorted: Vec<&str> = cases.iter().map(|c| &**c).collect();
            sorted.sort_unstable();
            if let Some(w) = sorted.windows(2).find(|w| w[0] == w[1]) {
                return Err(DescError::DuplicateName {
                    id,
                    name: w[0].into(),
                });
            }
        }
        Kind::Case { fields, .. } => {
            if let Some(f) = fields.iter().find(|f| &*f.name == "type") {
                return Err(DescError::ReservedField {
                    id,
                    field: f.name.clone(),
                });
            }
        }
        Kind::Error { status, fields, .. } => {
            if !(400..=599).contains(status) {
                return Err(DescError::BadStatus {
                    id,
                    status: *status,
                });
            }
            if let Some(f) = fields
                .iter()
                .find(|f| RESERVED_ERROR_FIELDS.contains(&&*f.name))
            {
                return Err(DescError::ReservedField {
                    id,
                    field: f.name.clone(),
                });
            }
            // By kind, not by id: any `str` descriptor is the type `str`
            // (one type may have several descriptors).
            if let Some(f) = fields.iter().find(|f| &*f.name == "message")
                && (f.optional || f.ty.nullable || !matches!(kinds[f.ty.desc.index()], Kind::Str))
            {
                return Err(DescError::BadMessageField { id });
            }
        }
        _ => {}
    }
    Ok(())
}

fn own_repr(kind: &Kind) -> Option<Repr> {
    Some(match kind {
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
        Kind::Id {
            key: IdKey::Generated,
            ..
        } => Repr::Scalar(ScalarKind::Uuid),
        Kind::Id {
            key: IdKey::Declared(_),
            ..
        } => return None,
        _ => Repr::Ref,
    })
}

/// The representation of a declared key, if its type may be a key: `int`
/// or `str` (`R-17.2-T2-1`).
fn key_repr(key: &Kind) -> Option<Repr> {
    match key {
        Kind::Int | Kind::Str => own_repr(key),
        _ => None,
    }
}

fn own_thing(kind: &Kind) -> Thing {
    match kind {
        Kind::Function { .. } | Kind::Closure { .. } | Kind::Query { .. } => Thing::Function,
        Kind::Stream { .. } => Thing::Handle,
        Kind::Opaque { class } => match class {
            OpaqueClass::Data { .. } => Thing::Data,
            OpaqueClass::Function => Thing::Function,
            OpaqueClass::Handle => Thing::Handle,
        },
        _ => Thing::Data,
    }
}

/// §6.1(1): a composite is data only if every part is. The least fixpoint
/// over Data < Function < Handle, so a recursive type of data is data.
fn fix_things(kinds: &[Kind]) -> Vec<Thing> {
    let mut t: Vec<Thing> = kinds.iter().map(own_thing).collect();
    loop {
        let mut changed = false;
        for (i, kind) in kinds.iter().enumerate() {
            let mut v = t[i];
            for_each_part(kind, |p| v = v.max(t[p.index()]));
            if v != t[i] {
                t[i] = v;
                changed = true;
            }
        }
        if !changed {
            return t;
        }
    }
}

/// The ordered types of §6.3. The greatest fixpoint, for lists of lists.
fn fix_ordered(kinds: &[Kind]) -> Vec<bool> {
    let own = |k: &Kind| match k {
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
        | Kind::List { .. } => true,
        Kind::Id { key, .. } => match key {
            IdKey::Generated => true,
            IdKey::Declared(k) => key_repr(&kinds[k.index()]).is_some(),
        },
        _ => false,
    };
    let mut o: Vec<bool> = kinds.iter().map(own).collect();
    loop {
        let mut changed = false;
        for (i, kind) in kinds.iter().enumerate() {
            if let Kind::List { elem } = kind
                && o[i]
                && !o[elem.desc.index()]
            {
                o[i] = false;
                changed = true;
            }
        }
        if !changed {
            return o;
        }
    }
}

/// §6.1(3): data that contains no `secret`, `Password` or row. The greatest
/// fixpoint.
fn fix_encodable(kinds: &[Kind], things: &[Thing]) -> Vec<bool> {
    let own = |i: usize, k: &Kind| {
        things[i] == Thing::Data
            && !matches!(
                k,
                Kind::Secret
                    | Kind::Record {
                        row_of: Some(_),
                        ..
                    }
                    | Kind::Opaque {
                        class: OpaqueClass::Data {
                            encodable: false,
                            ..
                        }
                    }
            )
    };
    let mut e: Vec<bool> = kinds.iter().enumerate().map(|(i, k)| own(i, k)).collect();
    loop {
        let mut changed = false;
        for (i, kind) in kinds.iter().enumerate() {
            if !e[i] {
                continue;
            }
            let mut all = true;
            for_each_part(kind, |p| all &= e[p.index()]);
            if !all {
                e[i] = false;
                changed = true;
            }
        }
        if !changed {
            return e;
        }
    }
}

fn compare_of(kind: &Kind, kinds: &[Kind]) -> Compare {
    match kind {
        Kind::Bool => Compare::Bool,
        Kind::Int | Kind::Time | Kind::Date | Kind::Duration => Compare::Integer,
        Kind::Decimal => Compare::Decimal,
        Kind::Float => Compare::Float,
        Kind::Str | Kind::Bytes => Compare::Bytes,
        Kind::Secret => Compare::ConstantTime,
        Kind::Json => Compare::Json,
        Kind::Html => Compare::Html,
        Kind::Id {
            key: IdKey::Generated,
            ..
        } => Compare::Uuid,
        Kind::Id {
            key: IdKey::Declared(k),
            ..
        } => compare_of(&kinds[k.index()], kinds),
        Kind::PlainEnum { .. } => Compare::EnumIndex,
        Kind::List { .. } => Compare::List,
        Kind::Map { .. } => Compare::Map,
        Kind::Record { .. } | Kind::Case { .. } | Kind::Error { .. } | Kind::AnyError => {
            Compare::Fields
        }
        Kind::Enum { .. } => Compare::Cases,
        Kind::Opaque {
            class:
                OpaqueClass::Data {
                    constant_time: true,
                    ..
                },
        } => Compare::ConstantTime,
        Kind::Opaque {
            class: OpaqueClass::Data { .. },
        } => Compare::Opaque,
        Kind::Function { .. }
        | Kind::Closure { .. }
        | Kind::Query { .. }
        | Kind::Stream { .. }
        | Kind::Opaque { .. } => Compare::None,
    }
}

/// What two descriptors of one type share apart from their parts: the
/// first partition of [`fix_classes`].
#[derive(PartialEq, Eq, Hash)]
enum Shape<'a> {
    /// A nominal type: only itself.
    Nominal(u32),
    /// A kind without parts or parameters (`int`, `str`, `Error`, …).
    Leaf(Discriminant<Kind>),
    /// `id<T>`: the table, and whether its key is generated.
    Id(&'a str, bool),
    /// `[T]`: whether `T` is nullable.
    List(bool),
    /// `map<K, V>`: whether each is nullable.
    Map(bool, bool),
    /// A record or row: the table of a row, and each field's name,
    /// nullability and optionality, by name.
    Record(Option<&'a str>, Vec<(&'a str, bool, bool)>),
    /// A function type: each parameter's nullability, and the result
    /// (`0` void, `1` never, `2` a value) with its nullability.
    Function(Vec<bool>, u8, bool),
    /// `query<T>`: whether `T` is nullable.
    Query(bool),
    /// `stream<T>`: whether `T` is nullable.
    Stream(bool),
}

/// A descriptor's [`Shape`], and its parts in the order the shape lists
/// them (a record's fields by name).
fn shape_of(i: usize, kind: &Kind) -> (Shape<'_>, Vec<u32>) {
    let part = |t: &TyRef| t.desc.0;
    match kind {
        Kind::Id { table, key } => match key {
            IdKey::Generated => (Shape::Id(table, true), Vec::new()),
            IdKey::Declared(k) => (Shape::Id(table, false), vec![k.0]),
        },
        Kind::List { elem } => (Shape::List(elem.nullable), vec![part(elem)]),
        Kind::Map { key, value } => (
            Shape::Map(key.nullable, value.nullable),
            vec![part(key), part(value)],
        ),
        Kind::Record { fields, row_of } => {
            let mut by_name: Vec<&FieldDecl> = fields.iter().collect();
            by_name.sort_by(|a, b| a.name.cmp(&b.name));
            let local = by_name
                .iter()
                .map(|f| (&*f.name, f.ty.nullable, f.optional))
                .collect();
            let parts = by_name.iter().map(|f| part(&f.ty)).collect();
            (Shape::Record(row_of.as_deref(), local), parts)
        }
        Kind::Function { params, result } => {
            let mut parts: Vec<u32> = params.iter().map(part).collect();
            let (r, nullable) = match result {
                Ret::Void => (0, false),
                Ret::Never => (1, false),
                Ret::Value(t) => {
                    parts.push(part(t));
                    (2, t.nullable)
                }
            };
            let local = params.iter().map(|p| p.nullable).collect();
            (Shape::Function(local, r, nullable), parts)
        }
        Kind::Query { row } => (Shape::Query(row.nullable), vec![part(row)]),
        Kind::Stream { item } => (Shape::Stream(item.nullable), vec![part(item)]),
        Kind::Enum { .. }
        | Kind::Case { .. }
        | Kind::Error { .. }
        | Kind::PlainEnum { .. }
        | Kind::Opaque { .. }
        | Kind::Closure { .. } => (Shape::Nominal(i as u32), Vec::new()),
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
        | Kind::AnyError => (Shape::Leaf(core::mem::discriminant(kind)), Vec::new()),
    }
}

/// Numbers keys by first occurrence: equal keys get one number, and the
/// numbers depend only on the order of the keys, never on hashing.
fn number<K: Hash + Eq>(keys: impl Iterator<Item = K>) -> (Vec<u32>, usize) {
    let mut seen: HashMap<K, u32> = HashMap::new();
    let numbers = keys
        .map(|k| {
            let next = seen.len() as u32;
            *seen.entry(k).or_insert(next)
        })
        .collect();
    (numbers, seen.len())
}

/// The type classes of §5.4(1) and §5.11: two descriptors share a class
/// exactly when they describe one type. Structural types (records, rows,
/// lists, maps, functions, queries, streams, ids) are equal when their
/// shapes are equal and their parts are pairwise of one type; nominal
/// types are equal only to themselves; types without parts by kind.
///
/// This is the coarsest partition that respects shapes and parts (a
/// bisimulation), found by refinement: start from the shapes, and split a
/// class while two of its members have parts in different classes. Every
/// round only splits, so the first round that splits nothing ends it, and
/// recursive types are handled without unfolding them: two copies of
/// `type Tree { kids: [Tree] }` stay in one class. Classes are numbered by
/// their smallest id, so the result is deterministic. Each round costs
/// O(parts); the number of rounds is at most the depth at which two
/// descriptors first differ, plus one, and at most the number of
/// descriptors.
fn fix_classes(kinds: &[Kind]) -> Vec<u32> {
    let (shapes, parts): (Vec<Shape<'_>>, Vec<Vec<u32>>) = kinds
        .iter()
        .enumerate()
        .map(|(i, k)| shape_of(i, k))
        .unzip();
    let (mut classes, mut count) = number(shapes.iter());
    loop {
        let (next, next_count) = number((0..kinds.len()).map(|i| {
            let mut key = Vec::with_capacity(parts[i].len() + 1);
            key.push(classes[i]);
            key.extend(parts[i].iter().map(|&p| classes[p as usize]));
            key
        }));
        if next_count == count {
            return next;
        }
        classes = next;
        count = next_count;
    }
}
