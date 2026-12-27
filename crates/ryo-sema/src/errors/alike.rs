//! Which streams can be one another, by their types.
//!
//! Of a stream that was a parameter, a result or an element nobody knows more than its
//! type, and on the way there it may have lost refinements of its items (§5.11, row 6).
//! One that was made as a `stream<int(1..9)>` is then read as a `stream<int>`. So streams
//! are not looked for by their types but by the [`Group`] of these, which no such loss
//! changes. Functions need none of this: the row does not reach into their types.
//!
//! A type is in a group by its outline. That is what it is made of without any
//! refinement, as far as the row reaches; how far that is, [`hir`](crate::hir) says.
//! What it does not reach into counts as the one type that it is. A record counts by its
//! fields and not by its name, and one with `require` lines like one without.
//!
//! An outline ends after [`LEVELS`] levels, and all that is deeper looks alike. There has
//! to be an end somewhere, for records that reach themselves can become each other after
//! any number of steps, and so can one of them and a record that is written around it.
//! Whatever becomes something else has the same outline as that: this holds for each part
//! of the two, and so for one level after the other. The reverse does not hold. A stream
//! of `int` is in the group of one of `int(1..9)` though it never becomes one, and so are
//! two types that differ further down only. That is a doubt too many, and never one too
//! few.
//!
//! On each level a type is read a single time, which takes a step for each of its parts.
//!
//! # Considered and rejected
//!
//! - *To ask for each two types whether the row leads from one to the other.* That is
//!   exact, and a program with n types of streams has n² such pairs.
//! - *The coarsest partition of all types that keeps apart what differs at any depth.*
//!   It needs no limit, but a second fixpoint over the whole program, for types that are
//!   the same for eight levels.
//! - *One group for all streams.* Then a stream of numbers that refuses would be a doubt
//!   for everybody who reads texts.

use super::facts::number;
use super::flow::step;
use crate::calls::Calls;
use crate::ty::{DeclKind, DefId, Field, Ty, TyKind, TypeId, Types};
use rustc_hash::FxHashMap;
use ryo_base::Symbol;

/// How deep a type is looked at. The stream itself is the first level.
const LEVELS: usize = 8;

/// The types of streams that may be one another.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Group {
    outline: u32,
    /// Whether they have a type parameter in them. That can be in a refinement only,
    /// which the outline does not show.
    pub(super) is_open: bool,
}

/// The groups of the types that were asked about.
#[derive(Debug, Default)]
pub(super) struct Alike {
    /// The outlines by their numbers, so that two are the same if their numbers are.
    numbers: FxHashMap<Outline, u32>,
    /// Those of types without conditions of their own, with the levels that are left.
    known: FxHashMap<(TypeId, usize), u32>,
    /// The types of all streams that the program makes. `None` before somebody asks.
    made: Option<FxHashMap<Group, Vec<TypeId>>>,
}

/// One level of a type, with the numbers of what is in it.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Outline {
    /// Something that is too deep to be looked at.
    Deeper,
    /// What refinements cannot be lost in: this type and no other.
    Only(TypeId),
    List(u32),
    Map(u32, u32),
    Nullable(u32),
    Stream(u32),
    Query(u32),
    /// Its type arguments say all, also where no case has a value of them.
    Enum(DefId, Box<[u32]>),
    /// The fields by the texts of their names, and whether each may be missing.
    Record(Box<[(Symbol, bool, u32)]>),
}

impl Alike {
    /// The group of this type, if it is that of a stream.
    pub(super) fn group(&mut self, types: &Types, ty: TypeId) -> Option<Group> {
        matches!(types.kind(ty.as_ty()), TyKind::Stream(_)).then(|| Group {
            outline: self.outline(types, ty.as_ty(), LEVELS),
            is_open: types.has_param(ty.as_ty()),
        })
    }

    /// The types in this group of which the program makes streams, in the order of
    /// their numbers.
    pub(super) fn made(&mut self, calls: &Calls<'_>, group: Group) -> Vec<TypeId> {
        if self.made.is_none() {
            let mut made: FxHashMap<Group, Vec<TypeId>> = FxHashMap::default();
            for ty in calls.stream_types() {
                if let Some(group) = self.group(&calls.program().types, ty) {
                    made.entry(group).or_default().push(ty);
                }
            }
            self.made = Some(made);
        }
        let made = self.made.as_ref().and_then(|made| made.get(&group));
        made.cloned().unwrap_or_default()
    }

    fn outline(&mut self, types: &Types, ty: Ty, levels: usize) -> u32 {
        step(1);
        let Some(inside) = levels.checked_sub(1) else {
            return self.number(Outline::Deeper);
        };
        let ty = types.base(types.identity(ty).as_ty());
        let own = types.identity(ty);
        if let Some(&known) = self.known.get(&(own, levels)) {
            return known;
        }
        let mut part = |ty| self.outline(types, ty, inside);
        let outline = match types.kind(ty) {
            // The row stops here, for there is no end to what it leads to.
            TyKind::Declared(def, _) | TyKind::Recursive(def, _) if types.grows(def) => {
                Outline::Only(own)
            }
            TyKind::List(item) => Outline::List(part(item)),
            TyKind::Map(key, value) => Outline::Map(part(key), part(value)),
            TyKind::Nullable(some) => Outline::Nullable(part(some)),
            TyKind::Stream(item) => Outline::Stream(part(item)),
            TyKind::Query(item) => Outline::Query(part(item)),
            TyKind::Declared(def, args) | TyKind::Recursive(def, args)
                if types.decl_kind(def) == Some(DeclKind::Enum) =>
            {
                Outline::Enum(def, args.iter().map(|&arg| part(arg)).collect())
            }
            _ => match record_fields(types, ty) {
                Some(fields) => {
                    let of = |field: &Field| (field.name, field.is_optional(), part(field.ty));
                    let mut fields: Vec<_> = fields.iter().map(of).collect();
                    fields.sort_unstable_by_key(|&(name, ..)| types.text(name));
                    Outline::Record(fields.into())
                }
                None => Outline::Only(own),
            },
        };
        let number = self.number(outline);
        self.known.insert((own, levels), number);
        number
    }

    fn number(&mut self, outline: Outline) -> u32 {
        let next = number(self.numbers.len());
        *self.numbers.entry(outline).or_insert(next)
    }
}

/// The fields of a record type. An error and a row have fields as well, but no two of
/// those are ever the same type for having the same fields.
fn record_fields(types: &Types, ty: Ty) -> Option<&[Field]> {
    let is_record = match types.kind(ty) {
        TyKind::Record(_) => true,
        TyKind::Declared(def, _) | TyKind::Recursive(def, _) => matches!(
            types.decl_kind(def),
            Some(DeclKind::Record | DeclKind::Alias)
        ),
        _ => false,
    };
    is_record.then(|| types.fields(ty)).flatten()
}
