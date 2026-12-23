//! The names of the library, which are the last level of §4.4, read from
//! its manifest.

use super::table::{EntrySet, Item};
use crate::hir::{Parent, ProgramBuilder, Visibility};
use crate::ty::{DefId, EntryRef, LibraryPart, Name, Types};
use rustc_hash::FxHashMap;
use ryo_base::{FileId, SourceDb, Span, Symbol};
use ryo_sig::{Entry, Function, Library, Mark, Namespace};

/// The names that the language fixes (§4.7), and the construct of markup.
#[derive(Debug, Clone, Copy)]
pub(super) struct Words {
    pub(super) std: Symbol,
    pub(super) req: Symbol,
    pub(super) children: Symbol,
    pub(super) deferred: Symbol,
}

/// What the library declares, by name.
#[derive(Debug)]
pub(super) struct Standard {
    pub(super) words: Words,
    /// The entries of functions; those with one name in one namespace stand
    /// together.
    entries: Vec<EntryRef>,
    /// The functions without an owner, by the path of their module and their
    /// name. The path of the prelude is `std`.
    functions: FxHashMap<Key, EntrySet>,
    types: FxHashMap<Symbol, DefId>,
    /// The paths of the modules, by their names.
    modules: FxHashMap<Symbol, Symbol>,
}

/// A function of the library, for the tasks that read what is written in its
/// entry.
#[derive(Clone, Copy)]
pub(super) struct Written<'a> {
    pub(super) function: &'a Function<'a>,
    pub(super) text: &'a str,
}

/// The path of a module and a name in it.
type Key = (Symbol, Symbol);

/// The functions of one name.
type Overloads<'a> = Vec<(EntryRef, Written<'a>)>;

/// The functions of the library by the places that [`EntrySet`]s name.
pub(super) struct Manifest<'a>(Vec<Written<'a>>);

impl<'a> Manifest<'a> {
    pub(super) fn of(&self, set: EntrySet) -> &[Written<'a>] {
        &self.0[set.start as usize..][..set.len as usize]
    }

    /// Whether a function can stand anywhere, and not only where a value of
    /// its first parameter's type is before it.
    pub(super) fn has_free(&self, set: EntrySet) -> bool {
        let mut all = self.of(set).iter();
        all.any(|one| !one.function.marks().contains(Mark::Member))
    }
}

/// The part of the library that a namespace is.
fn part_of(types: &mut Types, namespace: Namespace<'_>) -> LibraryPart {
    match namespace {
        Namespace::Module { path } => LibraryPart::Module(types.name(path)),
        Namespace::Prelude { label } => LibraryPart::Prelude(types.name(label)),
    }
}

/// The file of a manifest among the sources, put there if it is not.
fn manifest_file(sources: &mut SourceDb, name: &str, text: &str) -> FileId {
    let Some(file) = sources.find(name) else {
        return sources
            .add(name, text)
            .expect("a manifest is a small file, and its name is free");
    };
    if sources.file(file).text() != text {
        let set = sources.set_text(file, text);
        set.expect("a manifest is a small file");
    }
    file
}

impl Standard {
    /// Adds a definition for each type of the library, and reads the names.
    pub(super) fn new<'a>(
        library: &'a Library<'a>,
        program: &mut ProgramBuilder,
        sources: &mut SourceDb,
    ) -> (Standard, Manifest<'a>) {
        let words = Words {
            std: program.name("std"),
            req: program.name("req"),
            children: program.name("children"),
            deferred: program.name("Deferred"),
        };
        let mut modules = FxHashMap::default();
        for module in library.modules() {
            // Its path is `std.` and one name.
            if let Namespace::Module { path } = module.namespace() {
                let (_, name) = path.rsplit_once('.').unwrap_or(("", path));
                modules.insert(program.name(name), program.name(path));
            }
        }

        let mut types = FxHashMap::default();
        let mut places: FxHashMap<Key, usize> = FxHashMap::default();
        let mut found: Vec<(Key, Overloads<'a>)> = Vec::new();
        let mut entries = library.entries();
        for module in library.modules() {
            let file = manifest_file(sources, module.file(), module.text());
            let part = part_of(program.types_mut(), module.namespace());
            for (id, entry) in entries.by_ref().take(module.entries().len()) {
                let name = program.name(id.name);
                match entry {
                    Entry::Type(it) => {
                        let place = Name {
                            symbol: name,
                            span: Span::new(file, it.name_range()),
                        };
                        let def = program.def(
                            Parent::Library(part),
                            Some(place),
                            it.declaration(),
                            Span::new(file, it.declaration_range()),
                            Visibility::Public,
                        );
                        types.insert(name, def);
                    }
                    Entry::Function(it) if it.owner().is_none() => {
                        let within = match part {
                            LibraryPart::Module(path) => path,
                            LibraryPart::Prelude(_) => words.std,
                        };
                        let place = *places.entry((within, name)).or_insert_with(|| {
                            found.push(((within, name), Vec::new()));
                            found.len() - 1
                        });
                        let overload = id.overload;
                        let entry = EntryRef {
                            part,
                            name,
                            overload,
                        };
                        let written = Written {
                            function: it,
                            text: module.text(),
                        };
                        found[place].1.push((entry, written));
                    }
                    Entry::Function(_) => {}
                }
            }
        }

        let (mut entries, mut manifest) = (Vec::new(), Vec::new());
        let mut functions = FxHashMap::default();
        for (key, list) in found {
            let set = EntrySet {
                start: entries.len() as u32,
                len: list.len() as u32,
            };
            functions.insert(key, set);
            for (entry, written) in list {
                entries.push(entry);
                manifest.push(written);
            }
        }
        let standard = Standard {
            words,
            entries,
            functions,
            types,
            modules,
        };
        (standard, Manifest(manifest))
    }

    pub(super) fn entries(&self, set: EntrySet) -> &[EntryRef] {
        &self.entries[set.start as usize..][..set.len as usize]
    }

    /// The functions of the prelude with a name.
    pub(super) fn prelude_functions(&self, name: Symbol) -> Option<EntrySet> {
        self.functions.get(&(self.words.std, name)).copied()
    }

    /// What the library has under a name at its root: a name of the prelude,
    /// or a module.
    pub(super) fn root(&self, name: Symbol) -> Option<Item> {
        if let Some(&def) = self.types.get(&name) {
            return Some(Item::Def(def));
        }
        if name == self.words.deferred {
            return Some(Item::Deferred);
        }
        if let Some(set) = self.prelude_functions(name) {
            return Some(Item::LibraryFunctions(set));
        }
        self.module(name)
    }

    /// The module of the library with a name.
    pub(super) fn module(&self, name: Symbol) -> Option<Item> {
        self.modules
            .get(&name)
            .map(|&path| Item::LibraryModule(path))
    }

    /// The functions with a name of the module at a path.
    pub(super) fn member(&self, module: Symbol, name: Symbol) -> Option<Item> {
        let functions = self.functions.get(&(module, name));
        functions.map(|&set| Item::LibraryFunctions(set))
    }
}
