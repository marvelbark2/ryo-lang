//! The trees that types are read from: the files of the program and of the
//! prelude, and the definitions of the library.

use super::LibraryDefect;
use super::read::{Meaning, Meanings};
use super::tree::{At, Tree};
use crate::hir::Program;
use crate::names::{FileNames, Input, Item, Names, Resolution};
use crate::ty::{DeclKind, DefId, IdMap, ParamOwner};
use rustc_hash::FxHashMap;
use ryo_base::{Diagnostic, SourceDb, Span, TextRange, codes};
use ryo_sig::Library;
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::parse::decl::parse;
use std::rc::Rc;

/// Where a declaration is: a tree, and the node in it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) struct Place {
    pub(super) tree: u32,
    pub(super) at: At,
}

/// Trees, and where each definition is in them.
pub(super) struct Sources<'a> {
    pub(super) all: Vec<Source<'a>>,
    /// The definitions that have syntax, in the order of their ids.
    pub(super) declarations: Vec<(DefId, Place)>,
    places: IdMap<DefId, Place>,
}

/// One tree.
pub(super) struct Source<'a> {
    pub(super) tree: Tree<'a>,
    /// What its names stand for.
    pub(super) names: SourceNames<'a>,
    /// Where its top-level declarations begin, in order, and whether the
    /// parser found a mistake before the next one begins.
    items: Vec<(u32, bool)>,
    /// How many of the places above are of definitions of the library.
    pub(super) is_library: bool,
}

/// What the names of a tree stand for.
pub(super) enum SourceNames<'a> {
    /// What name resolution found in a file.
    File(&'a FileNames, &'a Names),
    /// In a definition of the library: its own type parameters, the words of
    /// the language, and the types of the library.
    Definition {
        def: DefId,
        params: Vec<&'a str>,
        types: Rc<FxHashMap<&'a str, DefId>>,
    },
}

impl Meanings for SourceNames<'_> {
    fn meaning(&self, start: u32, word: &str) -> Meaning {
        match self {
            SourceNames::File(file, names) => match file.at(start) {
                None => Meaning::Error,
                Some(Resolution::TypeParam { owner, index }) => Meaning::Param {
                    owner: ParamOwner::Def(owner),
                    index,
                },
                Some(Resolution::Item(item)) => of_item(names, item),
                Some(Resolution::Binding(_) | Resolution::OwnField(_) | Resolution::Called(_)) => {
                    Meaning::Other("a value")
                }
            },
            SourceNames::Definition { def, params, types } => {
                if let Some(index) = params.iter().position(|&one| one == word) {
                    let owner = ParamOwner::Def(*def);
                    let index = index as u32;
                    return Meaning::Param { owner, index };
                }
                match (crate::names::Builtin::from_text(word), types.get(word)) {
                    (Some(word), _) => Meaning::Builtin(word),
                    (None, Some(&def)) => Meaning::Declared(def),
                    (None, None) => Meaning::Other("a name that the library does not declare"),
                }
            }
        }
    }
}

fn of_item(names: &Names, item: Item) -> Meaning {
    use SyntaxKind as K;
    Meaning::Other(match item {
        Item::Error => return Meaning::Error,
        Item::Builtin(word) | Item::BuiltinOrFunctions(word, _) => return Meaning::Builtin(word),
        Item::Def(def) => match names.declaration(def).map(|one| one.kind) {
            None | Some(K::TYPE_DECL | K::ENUM_DECL | K::ERROR_DECL | K::TABLE_DECL) => {
                return Meaning::Declared(def);
            }
            Some(K::LET_DECL) => "a `let`",
            Some(K::JOB_DECL) => "a job",
            Some(K::CLIENT_DECL) => "a client",
            Some(_) => "a declaration",
        },
        Item::Context(_) => "a context",
        // The name of a type has a capital letter, and so does this one.
        Item::Functions(_) => "a component",
        Item::LibraryFunctions(_) => "an entry of the library that takes arguments",
        Item::Deferred => "a component of the library",
        Item::Module(_) | Item::LibraryModule(_) | Item::Std | Item::Step(_) => "a module",
        Item::Package(_) => "a package",
    })
}

impl<'a> Sources<'a> {
    /// Reads the trees. Every definition of the library is parsed here.
    pub(super) fn new(
        input: &Input<'a>,
        sources: &'a SourceDb,
        names: &'a Names,
        program: &Program,
    ) -> Result<Sources<'a>, LibraryDefect> {
        let mut found = Sources {
            all: Vec::new(),
            declarations: Vec::new(),
            places: IdMap::new(),
        };
        let mut defect = LibraryDefect::default();
        found.add_library(input.library, sources, program, &mut defect);
        if !defect.reports.is_empty() {
            return Err(defect);
        }
        let mut trees = FxHashMap::default();
        let packages = input.packages.iter().map(|one| one.1);
        for file in std::iter::once(input.prelude)
            .chain(packages)
            .flat_map(crate::package::PackageFiles::files)
        {
            let Some(own) = names.file(file.file) else {
                continue;
            };
            let text = sources.file(file.file).text();
            let tree = Tree::new(&file.tree, text, file.file, 0);
            trees.insert(file.file, found.all.len() as u32);
            found.all.push(Source {
                items: items(&tree, &file.diagnostics),
                tree,
                names: SourceNames::File(own, names),
                is_library: false,
            });
        }
        for one in names.declarations() {
            let Some(&tree) = trees.get(&one.file) else {
                continue;
            };
            if let Some(at) = found.all[tree as usize].tree.place_of(one.node) {
                found.add(one.def, Place { tree, at });
            }
        }
        Ok(found)
    }

    fn add(&mut self, def: DefId, place: Place) {
        self.declarations.push((def, place));
        self.places.insert(def, place);
    }

    fn add_library(
        &mut self,
        library: &'a Library<'a>,
        sources: &'a SourceDb,
        program: &Program,
        defect: &mut LibraryDefect,
    ) {
        // Name resolution made the definitions in this order.
        let all = || {
            let all = library.modules().iter().flat_map(|module| {
                let types = module.types();
                types.map(move |it| (module.file(), it))
            });
            program.defs().iter().map(|(def, _)| def).zip(all)
        };
        let types = all().map(|(def, (_, it))| (it.name(), def));
        let types: Rc<FxHashMap<&str, DefId>> = Rc::new(types.collect());
        for (def, (file, it)) in all() {
            let file = sources.find(file).expect("a manifest is among the sources");
            if matches!(it.definition(), ryo_sig::Definition::Opaque(_)) {
                continue;
            }
            let begins = it.declaration_range().start();
            let parsed = parse(it.declaration(), file);
            for report in &parsed.diagnostics {
                if report.is_error() {
                    let range = report.span().range;
                    let range = TextRange::new(range.start() + begins, range.end() + begins);
                    let span = Span::new(file, range);
                    let moved = Diagnostic::new(report.code(), span, report.message());
                    defect.reports.push(moved);
                }
            }
            let tree = Tree::new(&parsed.tree, it.declaration(), file, begins);
            let at = tree.first_declaration().unwrap_or(0);
            let place = Place {
                tree: self.all.len() as u32,
                at,
            };
            self.all.push(Source {
                items: Vec::new(),
                names: SourceNames::Definition {
                    def,
                    params: it.params().iter().collect(),
                    types: Rc::clone(&types),
                },
                tree,
                is_library: true,
            });
            self.add(def, place);
        }
    }

    pub(super) fn source(&self, place: Place) -> &Source<'a> {
        &self.all[place.tree as usize]
    }

    /// Where a definition is, if it has syntax.
    pub(super) fn place(&self, def: DefId) -> Option<Place> {
        self.places.get(def).copied()
    }

    /// What a definition declares, if that is a type with syntax.
    pub(super) fn kind_of(&self, def: DefId) -> Option<DeclKind> {
        use SyntaxKind as K;
        let place = self.place(def)?;
        let tree = &self.source(place).tree;
        Some(match tree.kind(place.at) {
            K::TYPE_DECL if tree.child(place.at, K::RECORD_BODY).is_some() => DeclKind::Record,
            K::TYPE_DECL => DeclKind::Alias,
            K::ENUM_DECL => DeclKind::Enum,
            K::ERROR_DECL => DeclKind::Error,
            K::TABLE_DECL => DeclKind::Table,
            _ => return None,
        })
    }

    /// Whether a declaration is a part of a top-level one in which the parser
    /// found a mistake.
    pub(super) fn is_broken(&self, def: DefId) -> bool {
        let place = self.place(def);
        place.is_some_and(|place| {
            let source = self.source(place);
            source.is_broken(source.tree.start(place.at))
        })
    }

    /// Whether a report about this place is about something that the parser
    /// has a report about.
    pub(super) fn is_silent(&self, span: Span, trees: &FxHashMap<ryo_base::FileId, u32>) -> bool {
        let tree = trees.get(&span.file);
        tree.is_some_and(|&tree| self.all[tree as usize].is_broken(span.start()))
    }

    /// The trees of the files, by file.
    pub(super) fn files(&self) -> FxHashMap<ryo_base::FileId, u32> {
        let files = (0..).zip(&self.all).filter(|one| !one.1.is_library);
        files.map(|(n, one)| (one.tree.file(), n)).collect()
    }
}

impl Source<'_> {
    pub(super) fn is_broken(&self, start: u32) -> bool {
        let after = self.items.partition_point(|item| item.0 <= start);
        after > 0 && self.items[after - 1].1
    }
}

/// The top-level declarations of a file, and in which of them the parser
/// found a mistake: one between the start of a declaration and that of the
/// next belongs to the first, and so does what the parser could not place.
fn items(tree: &Tree<'_>, reports: &[Diagnostic]) -> Vec<(u32, bool)> {
    let all: Vec<At> = tree.of_kind(0, SyntaxKind::ITEM).collect();
    let mut items: Vec<(u32, bool)> = all.iter().map(|&at| (tree.start(at), false)).collect();
    for report in reports {
        if report.is_error() && report.code() != codes::SRC0001 {
            let start = report.span().start();
            let after = items.partition_point(|item| item.0 <= start);
            if let Some(item) = items[..after].last_mut() {
                item.1 = true;
            }
        }
    }
    for at in 0..tree.len() {
        if tree.kind(at) == SyntaxKind::ERROR {
            let after = all.partition_point(|&item| item <= at);
            if let Some(item) = items[..after].last_mut() {
                item.1 = true;
            }
        }
    }
    items
}
