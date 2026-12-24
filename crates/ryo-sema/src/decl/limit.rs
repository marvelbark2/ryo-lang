//! What is said of a program whose type arguments make too many types.
//!
//! There are two limits: one on the declared types with type arguments that
//! the type table prepares, and one on the types that are written out to look
//! through type arguments. A program beyond one of them has one report about
//! it, at the declaration that has the most of them. What no longer fits in
//! reads as the error type.
//!
//! What fits in depends on the order of the definitions, and so does the
//! place of that report: if several declarations lead to too many without
//! each other, the first of them is likely to be the one that is named.
//! Nothing else may depend on it. What is said of a declaration depends on
//! what it names and what that names in turn. So nothing else is said of one
//! that leads to a declaration with type parameters in this way, and all is
//! said of the others.

use super::look::DefSet;
use super::source::Sources;
use super::{Written, report};
use crate::hir::{Def, Mention, Parent, Program};
use crate::ty::{DefId, INSTANCE_LIMIT, Id, IdMap, TyKind, Types};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Diagnostic, FileId, Span, TextRange};
use ryo_syntax::kinds::SyntaxKind;

/// The report about the declaration with the most instances, if there are more
/// than there may be.
pub(super) fn instances(
    program: &Program,
    written: &FxHashMap<(FileId, u32), Written>,
) -> Option<Diagnostic> {
    let types = &program.types;
    if !types.is_over_limit() {
        return None;
    }
    let all = program.defs().iter().map(|(def, _)| def);
    let declared = all.filter(|&def| types.contents(def).is_some());
    // The first of those with as many.
    let most = declared.rev().max_by_key(|&def| types.instances(def))?;
    let name = types.text(types.decl_name(most));
    let at = place(program, written, most);
    Some(report::over_limit(at, name, INSTANCE_LIMIT))
}

/// The report about the declaration whose type arguments were put into the
/// most types, when these are more than may be written out.
pub(super) fn looks(
    program: &Program,
    written: &FxHashMap<(FileId, u32), Written>,
    most: DefId,
) -> Diagnostic {
    let name = program.types.text(program.types.decl_name(most));
    report::over_look_limit(place(program, written, most), name)
}

/// Takes away what is said of declarations that lead to one with type
/// parameters.
pub(super) fn keep_certain(
    trees: &Sources<'_>,
    types: &Types,
    mentions: &IdMap<DefId, Vec<Mention>>,
    written: &FxHashMap<(FileId, u32), Written>,
    reports: &mut Vec<Diagnostic>,
) {
    let mut by: IdMap<DefId, Vec<DefId>> = IdMap::new();
    for (def, _) in &trees.declarations {
        for named in mentions.get(*def).into_iter().flatten() {
            if let Some(to) = declared(types, named) {
                match by.get_mut(to) {
                    Some(by) => by.push(*def),
                    None => {
                        by.insert(to, vec![*def]);
                    }
                }
            }
        }
    }
    let all = (0..types.def_count()).map(DefId::new);
    let mut work: Vec<DefId> = all
        .filter(|&def| types.decl_kind(def).is_some() && !types.decl_params(def).is_empty())
        .collect();
    let mut leads = DefSet::default();
    while let Some(def) = work.pop() {
        if !leads.contains(def) {
            leads.insert(def);
            work.extend(by.get(def).into_iter().flatten());
        }
    }
    // The top-level declarations, by where they begin.
    let items = trees.files().into_iter().map(|(file, tree)| {
        let tree = &trees.tree(tree);
        let items = tree.of_kind(0, SyntaxKind::ITEM);
        (file, items.map(|at| tree.start(at)).collect())
    });
    let items: FxHashMap<FileId, Vec<u32>> = items.collect();
    let item_of = |span: Span| {
        let items = items.get(&span.file)?;
        let after = items.partition_point(|&item| item <= span.start());
        Some((span.file, after))
    };
    let uncertain = written.values().filter(|one| {
        let mut named = one.mentions.iter().filter_map(|one| declared(types, one));
        named.any(|def| leads.contains(def))
    });
    let uncertain: FxHashSet<_> = uncertain.map(|one| item_of(one.ty.span)).collect();
    reports.retain(|report| {
        let item = item_of(report.span());
        item.is_none() || !uncertain.contains(&item)
    });
}

/// The declared type that a name stands for.
fn declared(types: &Types, mention: &Mention) -> Option<DefId> {
    match mention {
        Mention::Type(ty) => match types.kind(ty.ty) {
            TyKind::Declared(def, _) => Some(def),
            _ => None,
        },
        _ => None,
    }
}

/// Where a report about the types that a declaration makes stands: at its
/// name. One of the library has nothing wrong with it: then it stands where
/// the program names it first or, if it is only behind others, where a type
/// with type arguments is written first. If none is written, expressions have
/// made them all, and it stands at the first declaration of the program.
fn place(program: &Program, written: &FxHashMap<(FileId, u32), Written>, def: DefId) -> Span {
    let types = &program.types;
    let own = program.def(def);
    let name_of = |def: &Def| def.name.map_or(def.span, |name| name.span);
    if !matches!(own.parent, Parent::Library(_)) {
        return name_of(own);
    }
    let modules = program.modules().iter();
    let files = modules.flat_map(|(_, module)| &module.files);
    let order: FxHashMap<FileId, usize> = files.map(|one| one.file).zip(0..).collect();
    let place = |span: Span| Some((*order.get(&span.file)?, span.start()));
    let mentions = written.values().flat_map(|one| &one.mentions);
    let named = mentions.filter_map(|mention| {
        let Mention::Type(ty) = mention else {
            return None;
        };
        let TyKind::Declared(named, [_, ..]) = types.kind(ty.ty) else {
            return None;
        };
        Some(((named != def, place(ty.span)?), ty.span))
    });
    if let Some((_, span)) = named.min_by_key(|one| one.0) {
        return span;
    }
    let all = program.defs().iter().map(|(_, one)| name_of(one));
    let first = all.filter_map(|span| Some((place(span)?, span)));
    if let Some((_, span)) = first.min_by_key(|one| one.0) {
        return span;
    }
    // Without a declaration there is only the beginning.
    let mut files = order.iter();
    let first = files.find(|one| *one.1 == 0);
    first.map_or(own.span, |(&file, _)| Span::new(file, TextRange::new(0, 0)))
}
