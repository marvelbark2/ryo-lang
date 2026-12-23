//! Which members of a table are columns, and which are relations to many.
//!
//! Two tables may name each other, so this is read from the columns as they
//! are written, before any table has contents.

use super::fields::{Listed, listed};
use super::heads::{Heads, Root};
use super::look::DefSet;
use super::read::{Meaning, Meanings};
use super::source::{Place, Sources};
use super::tree::At;
use crate::ty::{DeclKind, DefId, IdMap, Types, Via};
use rustc_hash::FxHashMap;
use ryo_base::Symbol;
use ryo_syntax::kinds::SyntaxKind;

/// The members of a table that have a name of their own.
#[derive(Debug, Default)]
pub(super) struct Members {
    pub(super) all: Vec<Member>,
    /// The places that the kept columns have in the finished table.
    columns: FxHashMap<Symbol, u32>,
    /// For each table that kept columns lead to, the first of them, and
    /// whether it is the only one.
    to_one: FxHashMap<DefId, (Symbol, bool)>,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Member {
    pub(super) listed: Listed,
    /// `None` if the parser missed it.
    pub(super) name: Option<Symbol>,
    pub(super) class: Class,
    /// Whether it is a part of the table. One that is not has a report, or
    /// is left to the task that judges tables.
    pub(super) is_kept: bool,
}

/// What a member is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Class {
    /// A stored field.
    Stored,
    /// A relation to one row of a table.
    One { target: DefId, is_nullable: bool },
    /// A relation to many rows, and how they are found.
    Many { target: DefId, via: Option<Via> },
}

/// The members of all tables.
pub(super) type Tables = IdMap<DefId, Members>;

/// Reads the members of every table.
pub(super) fn read(
    types: &mut Types,
    sources: &Sources<'_>,
    heads: &mut Heads,
    broken: &DefSet,
) -> Tables {
    let mut tables = Tables::new();
    let id = types.name("id");
    let all = || {
        let all = sources.declarations.iter().copied();
        all.filter(|&(def, _)| sources.kind_of(def) == Some(DeclKind::Table))
    };
    for (def, place) in all() {
        let members = columns(types, sources, heads, broken, place, id);
        tables.insert(def, members);
    }
    for (def, place) in all() {
        let count = tables.get(def).map_or(0, |table| table.all.len());
        for n in 0..count {
            let member = tables.get(def).expect("it was just read").all[n];
            let Class::Many { target, .. } = member.class else {
                continue;
            };
            let found = way_back(
                types,
                sources,
                &tables,
                def,
                target,
                place,
                member.listed.at,
            );
            let member = &mut tables.get_mut(def).expect("it was just read").all[n];
            member.class = Class::Many { target, via: found };
            member.is_kept &= found.is_some();
        }
    }
    tables
}

/// The columns of a table, without the ways back.
fn columns(
    types: &mut Types,
    sources: &Sources<'_>,
    heads: &mut Heads,
    broken: &DefSet,
    place: Place,
    id: Symbol,
) -> Members {
    let tree = &sources.source(place).tree;
    let columns = listed(tree, tree.of_kind(place.at, SyntaxKind::COLUMN));
    let all = columns.into_iter().map(|listed| {
        let name = listed.label.map(|label| types.name(tree.word(label)));
        let ty = tree.written_type(listed.at);
        let class = ty.map_or(Class::Stored, |ty| {
            let element = element_of(sources, place, ty);
            let head = heads.at(types, sources, broken, place, element.unwrap_or(ty));
            match (head.root, element) {
                (Root::Table(target), None) => Class::One {
                    target,
                    is_nullable: head.is_nullable,
                },
                (Root::Table(target), Some(_)) if !head.is_nullable => {
                    Class::Many { target, via: None }
                }
                _ => Class::Stored,
            }
        });
        let is_kept = name.is_some_and(|name| name != id) && listed.first.is_none();
        Member {
            listed,
            name,
            class,
            is_kept,
        }
    });
    Members::new(all.collect())
}

/// The type of the elements, if a type is written as a list without
/// conditions.
fn element_of(sources: &Sources<'_>, place: Place, mut ty: At) -> Option<At> {
    use SyntaxKind as K;
    let tree = &sources.source(place).tree;
    let inside = |at| {
        let mut parts = tree.children(at);
        parts.find(|&one| super::tree::is_type(tree.kind(one)))
    };
    while tree.kind(ty) == K::TYPE_ATOM {
        ty = inside(ty)?;
    }
    let is_plain = tree.kind(ty) == K::LIST_TYPE && tree.child(ty, K::REFINEMENT).is_none();
    is_plain.then(|| inside(ty)).flatten()
}

impl Members {
    fn new(all: Vec<Member>) -> Members {
        let mut members = Members {
            all,
            ..Members::default()
        };
        for member in members.all.iter().filter(|member| member.is_kept) {
            let (Some(name), false) = (member.name, member.is_many()) else {
                continue;
            };
            let n = members.columns.len() as u32;
            members.columns.insert(name, n);
            if let Class::One { target, .. } = member.class {
                let one = members.to_one.entry(target);
                one.and_modify(|one| one.1 = false).or_insert((name, true));
            }
        }
        members
    }

    /// The only relation to one row of a table, if there is one and no other.
    fn only(&self, table: DefId) -> Option<Symbol> {
        let &(name, is_only) = self.to_one.get(&table)?;
        is_only.then_some(name)
    }

    /// Whether a kept column is a relation to one row of a table.
    fn leads(&self, name: Symbol, table: DefId) -> bool {
        let of_name = |member: &&Member| member.is_kept && member.name == Some(name);
        match self.to_one.get(&table) {
            None => false,
            Some(&(first, true)) => first == name,
            Some(_) => self.all.iter().find(of_name).is_some_and(
                |member| matches!(member.class, Class::One { target, .. } if target == table),
            ),
        }
    }

    /// The place among the columns of the finished table that a name has.
    pub(super) fn column(&self, name: Symbol) -> Option<u32> {
        self.columns.get(&name).copied()
    }
}

impl Member {
    pub(super) const fn is_many(&self) -> bool {
        matches!(self.class, Class::Many { .. })
    }
}

/// How the rows of a relation to many are found.
fn way_back(
    types: &mut Types,
    sources: &Sources<'_>,
    tables: &Tables,
    from: DefId,
    target: DefId,
    place: Place,
    column: At,
) -> Option<Via> {
    let source = sources.source(place);
    let tree = &source.tree;
    let mods = tree.of_kind(column, SyntaxKind::COLUMN_MOD);
    let mut names = mods.filter_map(|one| tree.after(one, SyntaxKind::VIA_KW));
    let Some(name) = names.next() else {
        return Some(Via::Field(tables.get(target)?.only(from)?));
    };
    match tree.kind(name) {
        SyntaxKind::LOWER => {
            let field = types.name(tree.word(name));
            let leads = tables.get(target)?.leads(field, from);
            leads.then_some(Via::Field(field))
        }
        SyntaxKind::UPPER => {
            let meaning = source.names.meaning(tree.start(name), tree.word(name));
            let Meaning::Declared(join) = meaning else {
                return None;
            };
            // A table that joins the rows of one table with each other has
            // two relations to it, and does not say which is which.
            let join_of = tables.get(join)?;
            let (near, far) = (join_of.only(from)?, join_of.only(target)?);
            (near != far).then_some(Via::Table {
                table: join,
                near,
                far,
            })
        }
        _ => None,
    }
}
