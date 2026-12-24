//! A codec program made ready to read by, and what one takes from its image.
//!
//! A [`CodecPlan`] is written to be looked through: its nodes name others by
//! numbers that count within one program, a use of another program stands
//! between a field and its record, and names are in the order of the
//! declaration. [`Program::prepare`] follows all of that once. In a
//! [`Program`] the nodes of every program that can be reached lie in one
//! table, no node stands for another one, the checks of a use and of what it
//! uses are together, and fields are found by their names.
//!
//! It also finds what no value can satisfy. A record that needs a value of
//! its own type, by way of fields that have to be there, has none. A form that
//! names it would ask for its fields for ever, so such a program is the fault
//! `internal`, as is one that does not fit its descriptors. Every node has to
//! be of the very type that the descriptor names in its place: of two ids, or
//! two enums, each value of one looks like a value of the other, so nobody
//! would notice later. Whether a `null` or an absence may stand in a place is
//! seen when an object is made ([`super::Draft::finish`]), by the same fault.
//!
//! A `Program` holds numbers and names only. It belongs to the image, like the
//! table of descriptors: one is prepared for each program as the image is
//! loaded, and every worker reads by it. Preparing takes some microseconds for
//! a record of twenty fields (`benches/form.rs`), and grows with the programs
//! that it reaches, times the longest row of records that each need the next.
//! It is not meant to be done for each request.
//!
//! # Alternatives rejected
//!
//! - **Reading by the plan itself**: every key would be compared with the
//!   names of all fields, every use of a record looked up in the image, and a
//!   type that needs itself found when a request makes the worker run out of
//!   memory.
//! - **A table with a hash for the names**: the names are the program's own,
//!   so nobody could make them collide, but for some twenty of them a search
//!   by halves that begins with the length is as fast.
//! - **The values of the constants in the prepared program**: they belong to
//!   the frozen heap, whose lifetime would then stand on every use of a
//!   program, for a look-up in a list that is saved.

use std::cmp::Ordering;
use std::collections::BTreeMap;

use ryo_plan::codec::{Check, CodecPlan, Limit, Number, Shape as PlanShape};
use ryo_plan::common::DefaultValue;
use ryo_plan::id::{CodecId, ConstId, FuncId, PatternId, TableId};
use ryo_rt::abi::{Fault, FaultKind, Owned, Value};
use ryo_rt::desc::{DescId, DescTable, IdKey, Kind, OpaqueClass, TyRef, TypeDesc};

use super::location::Location;
use super::problems::Expected;

pub use ryo_plan::codec::Presence;

/// What a codec program takes from the image that it is part of. Whoever runs
/// programs implements it: the pipeline of a request, the driver of a
/// database.
///
/// Something that the image does not have is `None`, which the reader turns
/// into the fault `internal`.
pub trait Image<'r> {
    /// The codec program of this number.
    fn codec(&self, id: CodecId) -> Option<&CodecPlan>;

    /// The value of this constant, with a count of its own.
    fn constant(&self, id: ConstId) -> Option<Value<'r>>;

    /// This function as a value that [`NativeCx::call_fn`] calls: a closure
    /// without captures.
    ///
    /// [`NativeCx::call_fn`]: ryo_rt::abi::NativeCx::call_fn
    fn function(&self, id: FuncId) -> Option<Owned<'r>>;
}

/// A node of a [`Program`], by its number there.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct NodeId(u32);

/// The fields of a record, a case or an error, by their number in a
/// [`Program`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct FieldsId(u32);

/// A codec program made ready (this module's notes).
#[derive(Clone, Debug)]
pub struct Program {
    nodes: Box<[Node]>,
    fields: Box<[Fields]>,
    root: NodeId,
}

/// How the values of one use of a type are read.
#[derive(Clone, Debug)]
pub struct Node {
    /// The descriptor of the type.
    pub desc: DescId,
    /// Whether a `null` may stand there.
    pub nullable: bool,
    /// What it is made of.
    pub shape: Shape,
    /// What a value has to fulfil that is seen from the value alone.
    pub limits: Box<[Limited]>,
    /// The invariants of a record, which run Ryo code.
    pub tests: Box<[Test]>,
}

/// What a value is made of.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Shape {
    /// A value with a text form (§24.2), which [`ryo_rt::text::form`] reads.
    Text,
    /// An `id` of this table, which has a text form too.
    Id(TableId),
    /// A `Path` or a `Url`.
    Location(Location),
    /// A handle: an uploaded file, the only one that a program names.
    File,
    /// Another value without parts, which has no text form: `bytes`, `json`,
    /// `html`, an opaque type.
    Other,
    /// A list of what this node reads.
    List(NodeId),
    /// A map.
    Map {
        /// The node of a key.
        key: NodeId,
        /// The node of a value.
        value: NodeId,
    },
    /// A record.
    Record(FieldsId),
    /// An enum with payloads: the payload of each case, as declared, and the
    /// names of the cases.
    Enum(Box<[(Box<str>, FieldsId)]>),
    /// An error, which is written and never read.
    Error {
        /// The name that it has outside of the program.
        name: Box<str>,
        /// The status of the answer that it is.
        status: u16,
        /// Its fields.
        fields: FieldsId,
    },
}

/// A check that needs no Ryo code, and its place among the checks of its node.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Limited {
    /// The place.
    pub check: u32,
    /// The condition.
    pub condition: Condition,
}

/// What [`super::check`] looks at.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Condition {
    /// A bound.
    Limit(Limit),
    /// The whole text matches the image's pattern of this number.
    Pattern(PatternId),
}

/// An invariant of a record, and its place among the checks of its node.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Test {
    /// The place.
    pub check: u32,
    /// Takes the record and gives a `bool`.
    pub function: FuncId,
    /// What a problem says.
    pub message: Box<str>,
}

/// The fields of a record, a case or an error.
#[derive(Clone, Debug)]
pub struct Fields {
    /// The descriptor of the object: the record's, the case's or the error's.
    pub desc: DescId,
    /// The fields, in the order of the declaration.
    pub list: Box<[Field]>,
    /// Their places there, ordered by [`name_order`].
    by_name: Box<[u32]>,
    /// The length of all their names together.
    names_len: usize,
}

/// A field of a record, a case or an error.
#[derive(Clone, Debug)]
pub struct Field {
    /// Its name outside of the program.
    pub name: Box<str>,
    /// Its place in the object.
    pub slot: u32,
    /// The node of its value.
    pub node: NodeId,
    /// What its absence means.
    pub presence: Presence,
}

fn internal(message: impl Into<String>) -> Fault {
    Fault::new(FaultKind::Internal, message.into())
}

/// An order of names that looks at their letters only if their lengths are
/// the same.
fn name_order(a: &str, b: &str) -> Ordering {
    a.len()
        .cmp(&b.len())
        .then_with(|| a.as_bytes().cmp(b.as_bytes()))
}

impl Fields {
    /// The place of the field of this name in [`Fields::list`].
    pub fn find(&self, name: &str) -> Option<usize> {
        self.by_name
            .binary_search_by(|&i| name_order(&self.list[i as usize].name, name))
            .ok()
            .map(|at| self.by_name[at] as usize)
    }

    /// The length of all names together, in bytes.
    pub fn names_len(&self) -> usize {
        self.names_len
    }
}

impl Field {
    /// What the program says of its default, if it has one.
    pub fn default(&self) -> Option<DefaultValue> {
        match self.presence {
            Presence::Default(d) => Some(d),
            Presence::Required | Presence::Optional => None,
        }
    }
}

impl Node {
    /// How many decimal places a `decimal` of this node is padded to. Of two
    /// scales, that of the use counts, which is the later one.
    pub fn scale(&self) -> Option<u8> {
        self.limits.iter().rev().find_map(|l| match l.condition {
            Condition::Limit(Limit::Scale(n)) => Some(n),
            _ => None,
        })
    }
}

impl std::ops::Index<NodeId> for Program {
    type Output = Node;

    fn index(&self, id: NodeId) -> &Node {
        &self.nodes[id.0 as usize]
    }
}

impl std::ops::Index<FieldsId> for Program {
    type Output = Fields;

    fn index(&self, id: FieldsId) -> &Fields {
        &self.fields[id.0 as usize]
    }
}

impl Program {
    /// Makes the program `id` of `image` ready, with all that it uses, for the
    /// types `descs`.
    ///
    /// The fault `internal` if one of them is missing or does not fit its
    /// descriptors, if one stands for nothing but itself, or if it reaches a
    /// record that has no value (this module's notes).
    pub fn prepare(
        image: &dyn Image<'_>,
        descs: &DescTable,
        id: CodecId,
    ) -> Result<Program, Fault> {
        let plans = Plans::reached_from(image, id)?;
        let mut making = Making {
            plans: &plans,
            descs,
            fields: Vec::new(),
            made: BTreeMap::new(),
        };
        let nodes: Result<Vec<Node>, Fault> =
            (0..plans.nodes.len()).map(|at| making.node(at)).collect();
        let program = Program {
            nodes: nodes?.into(),
            fields: making.fields.into(),
            root: NodeId(plans.roots[&id]),
        };
        match program.without_value() {
            Some(desc) => Err(internal(format!(
                "`{}` has a field that needs another `{}`, so it has no value",
                descs[desc].name(),
                descs[desc].name(),
            ))),
            None => Ok(program),
        }
    }

    /// The node of the whole value.
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// A record that has no value, because it needs one of its own type. A
    /// record has one if all the fields that have to be there do, and an enum
    /// if one of its cases does; a list and a map can be empty.
    fn without_value(&self) -> Option<DescId> {
        let mut has_value = vec![false; self.fields.len()];
        loop {
            let mut changed = false;
            for (i, fields) in self.fields.iter().enumerate() {
                if has_value[i] {
                    continue;
                }
                let holds = fields.list.iter().all(|f| {
                    let node = &self[f.node];
                    f.presence != Presence::Required
                        || node.nullable
                        || match &node.shape {
                            Shape::Record(r) => has_value[r.0 as usize],
                            Shape::Enum(cases) => {
                                cases.iter().any(|(_, c)| has_value[c.0 as usize])
                            }
                            _ => true,
                        }
                });
                if holds {
                    has_value[i] = true;
                    changed = true;
                }
            }
            if !changed {
                break;
            }
        }
        self.nodes.iter().find_map(|n| match n.shape {
            Shape::Record(r) if !has_value[r.0 as usize] => Some(n.desc),
            _ => None,
        })
    }
}

/// All plans that one reaches, with their nodes in one row.
struct Plans<'i> {
    /// Each node, with the number of the first one of its plan.
    nodes: Vec<(&'i ryo_plan::codec::Node, u32)>,
    /// The root of each plan.
    roots: BTreeMap<CodecId, u32>,
}

impl<'i> Plans<'i> {
    /// The node that the one at `at` calls `i`: an earlier one of its plan, of
    /// the type `ty`.
    fn child(&self, at: usize, i: u32, ty: DescId) -> Option<NodeId> {
        let id = self.nodes[at].1.checked_add(i)?;
        let fits = (id as usize) < at && self.nodes[id as usize].0.ty.id.0 == ty.0;
        fits.then_some(NodeId(id))
    }

    fn reached_from(image: &'i dyn Image<'_>, id: CodecId) -> Result<Plans<'i>, Fault> {
        let mut plans = Plans {
            nodes: Vec::new(),
            roots: BTreeMap::new(),
        };
        let mut open = vec![id];
        while let Some(id) = open.pop() {
            if plans.roots.contains_key(&id) {
                continue;
            }
            let plan = image
                .codec(id)
                .ok_or_else(|| internal(format!("the image has no codec {}", id.0)))?;
            let first = plans.nodes.len() as u32;
            plans.nodes.extend(plan.nodes.iter().map(|n| (n, first)));
            let root = (plans.nodes.len() as u32)
                .checked_sub(1)
                .filter(|root| *root >= first)
                .ok_or_else(|| internal(format!("codec {} is empty", id.0)))?;
            plans.roots.insert(id, root);
            open.extend(plan.nodes.iter().filter_map(|n| match n.shape {
                PlanShape::Program(id) => Some(id),
                _ => None,
            }));
        }
        Ok(plans)
    }
}

/// A program while its nodes are made.
struct Making<'i> {
    plans: &'i Plans<'i>,
    descs: &'i DescTable,
    fields: Vec<Fields>,
    /// What the records, enums and errors made so far are made of, by their
    /// nodes: it is there once, however many nodes use one.
    made: BTreeMap<usize, Shape>,
}

impl Making<'_> {
    /// The node at `at`, with whatever it stands for in its place.
    fn node(&mut self, at: usize) -> Result<Node, Fault> {
        let nodes = &self.plans.nodes;
        // The use first, and what it leads to last.
        let mut chain = vec![at];
        let mut end = at;
        while let PlanShape::Program(id) = nodes[end].0.shape {
            end = self.plans.roots[&id] as usize;
            if chain.contains(&end) {
                return Err(internal(format!("codec {} is nothing but itself", id.0)));
            }
            chain.push(end);
        }
        let ty = nodes[end].0.ty;
        if let Some(&other) = chain.iter().find(|&&i| nodes[i].0.ty.id != ty.id) {
            let (used, there) = (nodes[other].0.ty.id.0, ty.id.0);
            return Err(internal(format!(
                "a codec of type {there} stands for one of type {used}"
            )));
        }
        let desc = self
            .descs
            .get(DescId(ty.id.0))
            .ok_or_else(|| internal(format!("there is no type {}", ty.id.0)))?;
        let shape = self.shape(end, desc)?;

        let mut limits = Vec::new();
        let mut tests = Vec::new();
        // What the type itself demands comes before what a use adds.
        let checks = chain.iter().rev().flat_map(|&i| &nodes[i].0.checks);
        for (check, c) in (0..).zip(checks) {
            let condition = match c {
                Check::Limit(l) => Condition::Limit(*l),
                Check::Pattern(p) => Condition::Pattern(*p),
                Check::Require { test, message } => {
                    if !matches!(shape, Shape::Record(_)) {
                        return Err(unfit(desc));
                    }
                    tests.push(Test {
                        check,
                        function: *test,
                        message: message.clone(),
                    });
                    continue;
                }
            };
            if !fits(&condition, desc) {
                return Err(unfit(desc));
            }
            limits.push(Limited { check, condition });
        }
        Ok(Node {
            desc: desc.id(),
            nullable: chain.iter().any(|&i| nodes[i].0.ty.nullable),
            shape,
            limits: limits.into(),
            tests: tests.into(),
        })
    }

    /// What the node at `at` is made of, which stands for itself.
    fn shape(&mut self, at: usize, desc: &TypeDesc) -> Result<Shape, Fault> {
        if let Some(shape) = self.made.get(&at) {
            return Ok(shape.clone());
        }
        let child = |i: u32, ty: TyRef| {
            let child = self.plans.child(at, i, ty.desc);
            child.ok_or_else(|| unfit(desc))
        };
        let shape = match (&self.plans.nodes[at].0.shape, desc.kind()) {
            (PlanShape::Leaf, _) => leaf(desc).ok_or_else(|| unfit(desc))?,
            (PlanShape::Id(table), Kind::Id { .. }) => Shape::Id(*table),
            (PlanShape::List(elem), Kind::List { elem: ty }) => Shape::List(child(*elem, *ty)?),
            (PlanShape::Map { key, value }, Kind::Map { key: k, value: v }) => Shape::Map {
                key: child(*key, *k)?,
                value: child(*value, *v)?,
            },
            (PlanShape::Record(list), Kind::Record { .. }) => {
                Shape::Record(self.fields(at, desc, list)?)
            }
            (PlanShape::Enum(cases), Kind::Enum { cases: ids }) if cases.len() == ids.len() => {
                let made: Result<Vec<_>, Fault> = cases
                    .iter()
                    .zip(ids)
                    .map(|(case, id)| {
                        let fields = self.fields(at, &self.descs[*id], &case.fields)?;
                        Ok((case.name.clone(), fields))
                    })
                    .collect();
                Shape::Enum(made?.into())
            }
            (
                PlanShape::Error {
                    name,
                    status,
                    fields,
                },
                Kind::Error { .. },
            ) => Shape::Error {
                name: name.clone(),
                status: *status,
                fields: self.fields(at, desc, fields)?,
            },
            _ => return Err(unfit(desc)),
        };
        if matches!(
            shape,
            Shape::Record(_) | Shape::Enum(_) | Shape::Error { .. }
        ) {
            self.made.insert(at, shape.clone());
        }
        Ok(shape)
    }

    /// The fields `list` of the node at `at`, for objects of `desc`.
    fn fields(
        &mut self,
        at: usize,
        desc: &TypeDesc,
        list: &[ryo_plan::codec::Field],
    ) -> Result<FieldsId, Fault> {
        let decls = desc.field_decls();
        let mut taken = vec![false; decls.len()];
        let mut fields = Vec::with_capacity(list.len());
        for f in list {
            let slot = f.field as usize;
            let node = decls
                .get(slot)
                .and_then(|d| self.plans.child(at, f.node, d.ty.desc));
            let free = taken.get_mut(slot).filter(|taken| !**taken);
            let (Some(node), Some(free)) = (node, free) else {
                return Err(unfit(desc));
            };
            *free = true;
            fields.push(Field {
                name: f.name.clone(),
                slot: f.field,
                node,
                presence: f.presence,
            });
        }
        let mut by_name: Vec<u32> = (0..fields.len() as u32).collect();
        let name = |i: u32| &*fields[i as usize].name;
        by_name.sort_by(|&a, &b| name_order(name(a), name(b)));
        if by_name.windows(2).any(|w| name(w[0]) == name(w[1])) {
            return Err(unfit(desc));
        }
        let names_len = fields.iter().map(|f| f.name.len()).sum();
        self.fields.push(Fields {
            desc: desc.id(),
            list: fields.into(),
            by_name: by_name.into(),
            names_len,
        });
        Ok(FieldsId(self.fields.len() as u32 - 1))
    }
}

/// A program that was made for other types than the image has.
fn unfit(desc: &TypeDesc) -> Fault {
    internal(format!("the codec of `{}` does not fit it", desc.name()))
}

/// Whether a value of the type has what `condition` looks at.
fn fits(condition: &Condition, desc: &TypeDesc) -> bool {
    let kind = match desc.kind() {
        Kind::Id {
            key: IdKey::Declared(DescId::STR),
            ..
        } => &Kind::Str,
        Kind::Id {
            key: IdKey::Declared(DescId::INT),
            ..
        } => &Kind::Int,
        kind => kind,
    };
    match condition {
        Condition::Limit(Limit::Range { low, high, .. }) => {
            let of_kind = |n: &Number| {
                matches!(
                    (n, kind),
                    (Number::Int(_), Kind::Int)
                        | (Number::Decimal(_), Kind::Decimal)
                        | (Number::Float(_), Kind::Float)
                        | (Number::Duration(_), Kind::Duration)
                )
            };
            let numeric = matches!(
                kind,
                Kind::Int | Kind::Decimal | Kind::Float | Kind::Duration
            );
            numeric && low.iter().chain(high).all(of_kind)
        }
        Condition::Limit(Limit::Scale(digits)) => *kind == Kind::Decimal && *digits <= 18,
        Condition::Limit(Limit::Count { .. }) => matches!(
            kind,
            Kind::Str | Kind::Secret | Kind::Bytes | Kind::List { .. } | Kind::Map { .. }
        ),
        Condition::Pattern(_) => matches!(kind, Kind::Str | Kind::Secret),
    }
}

/// The shape of a value without parts, or `None` if the type has some.
fn leaf(desc: &TypeDesc) -> Option<Shape> {
    Some(match desc.kind() {
        Kind::Bool
        | Kind::Int
        | Kind::Decimal
        | Kind::Float
        | Kind::Str
        | Kind::Time
        | Kind::Date
        | Kind::Duration
        | Kind::Secret
        | Kind::PlainEnum { .. } => Shape::Text,
        Kind::Opaque { class } => match (Location::of(desc), class) {
            (Some(location), _) => Shape::Location(location),
            (None, OpaqueClass::Handle) => Shape::File,
            (None, _) => Shape::Other,
        },
        Kind::Bytes | Kind::Json | Kind::Html | Kind::AnyError => Shape::Other,
        _ => return None,
    })
}

/// What a text for a value of the type `desc` should have been.
pub(crate) fn expected(desc: &TypeDesc) -> Expected {
    match desc.kind() {
        Kind::Bool => Expected::Bool,
        Kind::Int => Expected::Int,
        Kind::Decimal => Expected::Decimal,
        Kind::Float => Expected::Float,
        Kind::Date => Expected::Date,
        Kind::Time => Expected::Time,
        Kind::Duration => Expected::Duration,
        Kind::Id { .. } => Expected::Id,
        Kind::PlainEnum { .. } => Expected::Choice,
        Kind::Bytes => Expected::Bytes,
        Kind::List { .. } => Expected::List,
        Kind::Record { .. } | Kind::Map { .. } | Kind::Enum { .. } => Expected::Object,
        Kind::Opaque { class } => match (Location::of(desc), class) {
            (Some(Location::Path), _) => Expected::Path,
            (Some(Location::Url), _) => Expected::Url,
            (None, OpaqueClass::Handle) => Expected::File,
            (None, _) => Expected::Text,
        },
        _ => Expected::Text,
    }
}
