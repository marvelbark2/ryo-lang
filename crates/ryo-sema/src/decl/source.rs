//! Where written types come from. There are three places: the program, the
//! prelude's source, and what the library's signatures define.

use super::LibraryDefect;
use super::read::{Meaning, Meanings, last_name};
use super::tree::{At, Tree};
use super::twice::Twice;
use crate::hir::Program;
use crate::names::{FileNames, Input, Item, Names, Resolution};
use crate::ty::{DeclKind, DefId, IdMap, ParamOwner};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Diagnostic, SourceDb, Span, TextRange};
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
    names: &'a Names,
    /// The names that two things have.
    pub(super) twice: Rc<Twice>,
}

/// One tree.
pub(super) struct Source<'a> {
    pub(super) tree: Tree<'a>,
    /// What its names stand for.
    pub(super) names: SourceNames<'a>,
    /// Where its top-level declarations begin, in order, and whether they are
    /// [`unparsed`](crate::names::Declaration::unparsed).
    items: Vec<(u32, bool)>,
    /// How many of the places above are of definitions of the library.
    pub(super) is_library: bool,
}

/// What the names of a tree stand for.
pub(super) enum SourceNames<'a> {
    /// What name resolution found in a file.
    File {
        file: &'a FileNames,
        names: &'a Names,
        twice: Rc<Twice>,
        /// Where the file has a name that two things have in it, because a
        /// `use` brings in one of them.
        unclear: FxHashSet<u32>,
    },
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
            SourceNames::File {
                file,
                names,
                twice,
                unclear,
            } => match file.at(start) {
                None => Meaning::Error,
                Some(Resolution::TypeParam { owner, index }) => Meaning::Param {
                    owner: ParamOwner::Def(owner),
                    index,
                },
                Some(Resolution::Item(item)) => {
                    // All functions of a set are declared in one module.
                    let one = match item {
                        Item::Def(def) => Some(def),
                        Item::Functions(set) => names.functions_in(set).first().copied(),
                        _ => None,
                    };
                    if one.is_some_and(|def| twice.declared.contains(def))
                        || unclear.contains(&start)
                    {
                        return Meaning::Error;
                    }
                    of_item(names, item)
                }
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

/// Where some names of types stand alone in a tree. Behind the name of a module
/// a word is a name of that module, whatever it means elsewhere.
fn alone(tree: &Tree<'_>, words: &FxHashSet<Box<str>>) -> FxHashSet<u32> {
    let mut found = FxHashSet::default();
    let mut in_path = None;
    for at in 0..tree.len() {
        match tree.kind(at) {
            SyntaxKind::QUAL_UPPER => in_path = Some(last_name(tree, at)),
            SyntaxKind::UPPER if in_path != Some(at) && words.contains(tree.word(at)) => {
                found.insert(tree.start(at));
            }
            _ => {}
        }
    }
    found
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
            names,
            twice: Rc::new(Twice::new(program, names)),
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
            let words = found.twice.brought.get(&file.file);
            let unclear = words.map_or_else(FxHashSet::default, |words| alone(&tree, words));
            found.all.push(Source {
                items: tree
                    .of_kind(0, SyntaxKind::ITEM)
                    .map(|at| (tree.start(at), false))
                    .collect(),
                tree,
                names: SourceNames::File {
                    file: own,
                    names,
                    twice: Rc::clone(&found.twice),
                    unclear,
                },
                is_library: false,
            });
        }
        for one in names.declarations() {
            let Some(&tree) = trees.get(&one.file) else {
                continue;
            };
            let source = &mut found.all[tree as usize];
            if let Some(at) = source.tree.place_of(one.node) {
                if one.unparsed {
                    source.silence(source.tree.start(at));
                }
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

    /// A tree by its number.
    pub(super) fn tree(&self, number: u32) -> &Tree<'a> {
        &self.all[number as usize].tree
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
        self.names.declaration(def).is_some_and(|one| one.unparsed)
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
    /// The number of the top-level declaration that a place is in, or that is
    /// the last one before it.
    fn item(&self, start: u32) -> Option<usize> {
        let after = self.items.partition_point(|item| item.0 <= start);
        after.checked_sub(1)
    }

    /// Notes that the declaration at this place is unparsed.
    fn silence(&mut self, start: u32) {
        if let Some(item) = self.item(start) {
            self.items[item].1 = true;
        }
    }

    fn is_broken(&self, start: u32) -> bool {
        self.item(start).is_some_and(|item| self.items[item].1)
    }
}
