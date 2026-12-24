//! Names that two things have at once. Name resolution has reported it, and
//! takes the first of them wherever the name is used. Which one is meant
//! there is open, so in a type such a name stands for the error type.

use super::look::DefSet;
use crate::hir::{DefKind, ModuleId, Parent, Program, Target};
use crate::names::Names;
use crate::ty::DefId;
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{FileId, Symbol};
use ryo_syntax::kinds::SyntaxKind;

/// The names that two things have, if one of the two is a type.
#[derive(Debug, Default)]
pub(super) struct Twice {
    /// The declarations that have the name of another one of their module.
    pub(super) declared: DefSet,
    /// What a `use` brings into a file where something else has the name.
    pub(super) brought: FxHashMap<FileId, FxHashSet<Box<str>>>,
}

/// What a module declares under a name.
#[derive(Debug, Default, Clone, Copy)]
struct Group {
    count: u32,
    has_type: bool,
}

impl Twice {
    pub(super) fn new(program: &Program, names: &Names) -> Twice {
        use SyntaxKind as K;
        let is_type = |def: DefId| {
            // One without a declaration is a type of the library.
            names.declaration(def).is_none_or(|one| {
                matches!(
                    one.kind,
                    K::TYPE_DECL | K::ENUM_DECL | K::ERROR_DECL | K::TABLE_DECL
                )
            })
        };
        let module_of = |def: DefId| match program.def(def).parent {
            Parent::Module(module) => Some(module),
            _ => None,
        };
        let mut groups: FxHashMap<(ModuleId, Symbol), Group> = FxHashMap::default();
        let mut brought: FxHashMap<(FileId, Symbol), (ModuleId, Vec<DefId>)> = FxHashMap::default();
        for one in names.declarations() {
            let Some(module) = module_of(one.def) else {
                continue;
            };
            let own = program.def(one.def);
            if let Some(name) = own.name {
                let group = groups.entry((module, name.symbol)).or_default();
                group.count += 1;
                group.has_type |= is_type(one.def);
            }
            let DefKind::Use(line) = &own.kind else {
                continue;
            };
            for one_name in line.names.iter().flatten() {
                if let Target::Def(def) = one_name.target {
                    let place = (one.file, one_name.name.symbol);
                    let all = brought.entry(place).or_insert((module, Vec::new()));
                    all.1.push(def);
                }
            }
        }

        let mut twice = Twice::default();
        for one in names.declarations() {
            let name = program.def(one.def).name;
            let key = module_of(one.def).zip(name.map(|name| name.symbol));
            let group = key.and_then(|key| groups.get(&key));
            if group.is_some_and(|group| group.count > 1 && group.has_type) {
                twice.declared.insert(one.def);
            }
        }
        for ((file, name), (module, mut defs)) in brought {
            defs.sort_unstable();
            defs.dedup();
            let own = groups.get(&(module, name));
            // What the module declares itself is one thing, by whatever way
            // the file has it.
            let is_other = |&def: &DefId| module_of(def) != Some(module);
            let are_two = defs.len() > 1 || own.is_some() && defs.iter().any(is_other);
            let has_type =
                own.is_some_and(|own| own.has_type) || defs.iter().any(|&def| is_type(def));
            if are_two && has_type {
                let words = twice.brought.entry(file).or_default();
                words.insert(program.types.text(name).into());
            }
        }
        twice
    }
}
