//! What every list of fields has in common.

use super::read::Room;
use super::report;
use super::tree::{At, Tree};
use crate::ty::{Presence, Ty};
use rustc_hash::FxHashMap;
use ryo_syntax::kinds::SyntaxKind;

/// A field, a parameter or another member of a list as the tree has it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Listed {
    pub(super) at: At,
    /// Its name, unless the parser missed it.
    pub(super) label: Option<At>,
    /// The first one with the name, if this is not it.
    pub(super) first: Option<At>,
}

/// Goes through the members of a list and says which names are there twice.
pub(super) fn listed(tree: &Tree<'_>, members: impl Iterator<Item = At>) -> Vec<Listed> {
    let mut names: FxHashMap<&str, At> = FxHashMap::default();
    members
        .map(|at| {
            // An option in short form is its name.
            let label = if tree.kind(at) == SyntaxKind::LOWER {
                Some(at)
            } else {
                tree.label(at)
            };
            let first = label.and_then(|label| {
                let first = *names.entry(tree.word(label)).or_insert(label);
                (first != label).then_some(first)
            });
            Listed { at, label, first }
        })
        .collect()
}

/// A record type that is written in place.
pub(super) struct InPlace {
    pub(super) fields: Vec<Listed>,
    /// Whether the parser could read all of it. What is missing in it cannot
    /// be told from what was never there.
    pub(super) is_whole: bool,
}

pub(super) fn in_place(tree: &Tree<'_>, record: At) -> InPlace {
    let fields = listed(tree, tree.of_kind(record, SyntaxKind::FIELD));
    let is_whole = fields.iter().all(|field| field.label.is_some())
        && tree.child(record, SyntaxKind::ERROR).is_none();
    InPlace { fields, is_whole }
}

/// Whether a field is written `f?: T`.
pub(super) fn is_optional(tree: &Tree<'_>, field: At) -> bool {
    tree.child(field, SyntaxKind::QUESTION).is_some()
}

/// Whether a field of a type may be left out.
pub(super) fn presence(room: &mut Room<'_>, field: At, label: At, ty: Ty) -> Presence {
    let tree = room.tree;
    let default = tree.default(field);
    if is_optional(tree, field) {
        if let Some(default) = default {
            let what = report::default_on_optional(tree.span(default), tree.word(label));
            room.report(what);
        }
        return Presence::Optional;
    }
    let default = default.and_then(|default| room.default(default, ty));
    default.map_or(Presence::Required, Presence::Default)
}
