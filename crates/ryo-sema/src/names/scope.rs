//! The declarations of all packages, and the levels of §4.4 around a file.

use super::flat::At;
use super::standard::Standard;
use super::table::{Builtin, Candidate, Declaration, FunctionSet, Item, Lookup, Missing, StepId};
use crate::hir::{ContextRef, Visibility};
use crate::ty::{DefId, Id, Name, Types};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{FileId, Span, Symbol};
use ryo_syntax::kinds::SyntaxKind;
use std::ops::Range;

/// The place of a directory in [`Scopes::dirs`], those of all packages.
pub(super) type DirAt = usize;
/// The place of a file in [`Scopes::files`].
pub(super) type FileAt = usize;
/// The place of a declaration in [`Scopes::decls`].
pub(super) type DeclAt = usize;

/// A directory of a package.
#[derive(Debug)]
pub(super) struct Dir {
    pub(super) package: usize,
    /// Its path as a module (§4.1(3)).
    pub(super) path: Box<str>,
    pub(super) parent: Option<DirAt>,
    /// What its name means, if that can be a part of a path.
    pub(super) item: Item,
    /// The directories in it. One that no path can name, which has its
    /// report, is an error.
    pub(super) children: FxHashMap<Symbol, Item>,
    /// What is declared in it, by name.
    pub(super) names: FxHashMap<Symbol, Group>,
}

/// What a module declares under one name, as §4.1(5) orders it.
#[derive(Debug, Default)]
pub(super) struct Group {
    pub(super) decls: Vec<DeclAt>,
    /// The first that every file of the module sees, and the first that every
    /// module sees. With these no lookup walks over all of them, of which
    /// each file can have some of its own.
    first_shared: Option<DeclAt>,
    first_public: Option<DeclAt>,
    /// Those that every file of the module sees, if they are functions.
    shared: Option<FunctionSet>,
    /// Those that every module sees, if they are functions.
    public: Option<FunctionSet>,
}

/// A declaration.
#[derive(Debug)]
pub(super) struct Decl {
    pub(super) syntax: Declaration,
    /// Its name; `None` where that could not be read, or for a kind that has
    /// none.
    pub(super) name: Option<Name>,
    pub(super) file: FileAt,
    pub(super) visibility: Visibility,
    /// Whether its name is one of its module: that of a function of a client
    /// is not.
    pub(super) in_module: bool,
    /// Whether it was refused: its name is fixed, or another has it.
    pub(super) refused: bool,
    /// Whether the parser found a mistake in the top-level declaration that
    /// it is or stands in. What is wrong with names there is not reported:
    /// it may well come from that mistake.
    pub(super) unparsed: bool,
}

/// The `private` declarations of one name in one file.
#[derive(Debug, Clone, Copy)]
struct Private {
    /// The first of them.
    first: DeclAt,
    /// Those that are functions; and those together with the ones that the
    /// module shares.
    functions: Option<[FunctionSet; 2]>,
}

/// A name that a `use` brings into its file.
#[derive(Debug, Clone, Copy)]
pub(super) struct Used {
    pub(super) item: Item,
    pub(super) span: Span,
}

/// What only one file sees.
#[derive(Debug)]
pub(super) struct FileScope {
    pub(super) file: FileId,
    pub(super) dir: DirAt,
    pub(super) uses: FxHashMap<Symbol, Used>,
    /// What it declares for itself alone, by name.
    private: FxHashMap<Symbol, Private>,
    /// Its declarations, in the order of its text.
    pub(super) decls: Range<DeclAt>,
}

/// What a package means to its files.
#[derive(Debug)]
pub(super) struct PackageScope {
    /// Its root in [`Scopes::dirs`].
    pub(super) root: DirAt,
    /// What the names of its dependencies mean.
    pub(super) dependencies: FxHashMap<Symbol, Item>,
    pub(super) complete: bool,
    /// The names that may have a declaration where the parser found a
    /// mistake.
    pub(super) unread: FxHashSet<Symbol>,
}

/// Everything that the names of a file depend on besides its own tree.
#[derive(Debug)]
pub(super) struct Scopes {
    pub(super) standard: Standard,
    pub(super) packages: Vec<PackageScope>,
    pub(super) dirs: Vec<Dir>,
    pub(super) files: Vec<FileScope>,
    pub(super) decls: Vec<Decl>,
    /// The functions of every [`FunctionSet`].
    functions: Vec<DefId>,
    /// The directory of each module, by the number of its id.
    pub(super) modules: Vec<DirAt>,
    /// The directories that the prelude's files know as modules of the
    /// library.
    pub(super) prelude: FxHashMap<Symbol, DirAt>,
    /// The words of `builtin` by their symbols.
    pub(super) builtins: FxHashMap<Symbol, Builtin>,
    /// What declares each definition of the source.
    pub(super) by_def: FxHashMap<DefId, DeclAt>,
    pub(super) by_file: FxHashMap<FileId, FileAt>,
}

impl Scopes {
    pub(super) fn new(standard: Standard, types: &mut Types) -> Scopes {
        let builtins = Builtin::ALL.iter();
        Scopes {
            standard,
            packages: Vec::new(),
            dirs: Vec::new(),
            files: Vec::new(),
            decls: Vec::new(),
            functions: Vec::new(),
            modules: Vec::new(),
            prelude: FxHashMap::default(),
            builtins: builtins.map(|&one| (types.name(one.text()), one)).collect(),
            by_def: FxHashMap::default(),
            by_file: FxHashMap::default(),
        }
    }

    pub(super) fn add_file(&mut self, file: FileId, dir: DirAt) -> FileAt {
        self.by_file.insert(file, self.files.len());
        self.files.push(FileScope {
            file,
            dir,
            uses: FxHashMap::default(),
            private: FxHashMap::default(),
            decls: self.decls.len()..self.decls.len(),
        });
        self.files.len() - 1
    }

    /// Says that every declaration of a file was added.
    pub(super) fn close_file(&mut self, file: FileAt) {
        self.files[file].decls.end = self.decls.len();
    }

    /// The declaration whose node stands at a place of a file's tree.
    pub(super) fn decl_at(&self, file: FileAt, at: At) -> &Decl {
        let decls = &self.decls[self.files[file].decls.clone()];
        let place = decls.binary_search_by_key(&at, |one| one.syntax.at);
        &decls[place.expect("every declaration outside of what could not be read is known")]
    }

    /// Adds a declaration, and its name to those of its module.
    pub(super) fn add_decl(&mut self, decl: Decl) -> DeclAt {
        let at = self.decls.len();
        self.by_def.insert(decl.syntax.def, at);
        if let (true, Some(name)) = (decl.in_module, decl.name) {
            let file = &mut self.files[decl.file];
            let group = self.dirs[file.dir].names.entry(name.symbol).or_default();
            group.decls.push(at);
            if decl.visibility == Visibility::File {
                let private = Private {
                    first: at,
                    functions: None,
                };
                file.private.entry(name.symbol).or_insert(private);
            } else {
                group.first_shared.get_or_insert(at);
            }
            if decl.visibility == Visibility::Public {
                group.first_public.get_or_insert(at);
            }
        }
        self.decls.push(decl);
        at
    }

    /// Writes down the sets of functions, once every declaration is there.
    /// Each that a lookup can give is made here and once, so that a lookup
    /// changes nothing and equal sets are equal values.
    pub(super) fn make_sets(&mut self) {
        let Scopes {
            dirs,
            decls,
            files,
            functions,
            ..
        } = self;
        for dir in dirs {
            let mut groups: Vec<(&Symbol, &mut Group)> = dir.names.iter_mut().collect();
            // Not in the order of a hash map.
            groups.sort_unstable_by_key(|(_, group)| group.decls[0]);
            for (&name, group) in groups {
                let all = group.decls.iter().map(|&at| &decls[at]);
                let all: Vec<&Decl> = all.filter(|one| is_function(one)).collect();
                let mut add = |defs: &mut dyn Iterator<Item = DefId>| {
                    let start = functions.len();
                    functions.extend(defs);
                    let len = functions.len() - start;
                    (len > 0).then_some(FunctionSet {
                        start: start as u32,
                        len: len as u32,
                    })
                };
                let def = |one: &&Decl| one.syntax.def;
                let is_private = |one: &&Decl| one.visibility == Visibility::File;
                let shared: Vec<DefId> =
                    all.iter().filter(|one| !is_private(one)).map(def).collect();
                let is_public = |one: &&&Decl| one.visibility == Visibility::Public;
                group.public = add(&mut all.iter().filter(is_public).map(def));
                group.shared = match group.public {
                    Some(public) if public.len as usize == shared.len() => Some(public),
                    _ => add(&mut shared.iter().copied()),
                };
                // The functions of one file follow each other.
                for of_file in all.chunk_by(|a, b| a.file == b.file) {
                    let own = of_file.iter().filter(|one| is_private(one)).map(def);
                    let Some(own_set) = add(&mut own.clone()) else {
                        continue;
                    };
                    let both = if shared.is_empty() {
                        own_set
                    } else {
                        let mut both: Vec<DefId> = shared.iter().copied().chain(own).collect();
                        both.sort_unstable();
                        add(&mut both.into_iter()).unwrap_or(own_set)
                    };
                    let private = files[of_file[0].file].private.get_mut(&name);
                    let private = private.expect("the file declares the name for itself");
                    private.functions = Some([own_set, both]);
                }
            }
        }
    }

    pub(super) fn functions_in(&self, set: FunctionSet) -> &[DefId] {
        &self.functions[set.start as usize..][..set.len as usize]
    }

    /// What a declaration is to those who name it, `functions` being the set
    /// that they see if it is one.
    fn item(&self, decl: &Decl, functions: Option<FunctionSet>) -> Item {
        let def = decl.syntax.def;
        match decl.syntax.kind {
            SyntaxKind::CONTEXT_DECL => Item::Context(ContextRef::Def(def)),
            SyntaxKind::FN_DECL => functions.map_or(Item::Def(def), Item::Functions),
            _ => Item::Def(def),
        }
    }

    /// Levels 2 and 3: what the file itself declares, what its `use`s bring
    /// and what the module declares.
    ///
    /// Where names collide, which has its report, the first declaration that
    /// the file sees decides, and a `use` counts after all of them.
    fn near(&self, from: FileAt, name: Symbol) -> Option<Lookup> {
        let used = self.files[from].uses.get(&name);
        let used = used.map(|used| Lookup::Found(used.item));
        match self.own(from, name, 0) {
            Some(Lookup::Hidden(def)) => used.or(Some(Lookup::Hidden(def))),
            found => found.or(used),
        }
    }

    /// What the module of a file declares under a name, as the file sees it.
    /// `with_shared` is 1 if the `private` functions of the file and those
    /// of the module are to be one set, and 0 if its own hide the others.
    fn own(&self, from: FileAt, name: Symbol, with_shared: usize) -> Option<Lookup> {
        let file = &self.files[from];
        let group = self.dirs[file.dir].names.get(&name)?;
        let private = file.private.get(&name);
        let first = private.map(|one| one.first);
        let first = first.into_iter().chain(group.first_shared).min();
        Some(match first {
            Some(first) => {
                let functions = private.and_then(|one| one.functions);
                let functions = functions.map(|sets| sets[with_shared]);
                Lookup::Found(self.item(&self.decls[first], functions.or(group.shared)))
            }
            None => self.hidden(group),
        })
    }

    /// What a module shows of itself to other modules.
    fn public(&self, dir: DirAt, name: Symbol) -> Option<Lookup> {
        let group = self.dirs[dir].names.get(&name)?;
        Some(match group.first_public {
            Some(first) => Lookup::Found(self.item(&self.decls[first], group.public)),
            None => self.hidden(group),
        })
    }

    fn hidden(&self, group: &Group) -> Lookup {
        Lookup::Hidden(self.decls[group.decls[0]].syntax.def)
    }

    /// The directory that a file is in and those around it, up to the root of
    /// its package.
    fn around(&self, from: FileAt) -> impl Iterator<Item = DirAt> + '_ {
        let dir = self.files[from].dir;
        std::iter::successors(Some(dir), |&dir| self.dirs[dir].parent)
    }

    pub(super) fn package_of(&self, from: FileAt) -> &PackageScope {
        &self.packages[self.dirs[self.files[from].dir].package]
    }

    /// Level 5: the modules below those around the file, then the packages. A
    /// directory or a dependency called `std` or `req`, which is refused, is
    /// among them, though a value with that name is never one of them.
    pub(super) fn module_or_package(&self, from: FileAt, name: Symbol) -> Option<Item> {
        let mut around = self.around(from);
        let below = around.find_map(|dir| self.dirs[dir].children.get(&name));
        let package = || self.package_of(from).dependencies.get(&name);
        below.or_else(package).copied()
    }

    /// Level 6, with the names that the language fixes.
    fn library(&self, name: Symbol) -> Option<Item> {
        let words = self.standard.words;
        if name == words.std {
            Some(Item::Std)
        } else if name == words.req {
            Some(Item::Context(ContextRef::Request))
        } else {
            self.standard.root(name)
        }
    }

    /// What a name means in an expression of a file, outside of all locals:
    /// levels 2 to 6, and then the words of `builtin` (§4.4(3)).
    pub(super) fn lookup(&self, from: FileAt, name: Symbol) -> Lookup {
        let mut hidden = None;
        let near = std::iter::once_with(|| self.near(from, name));
        let ancestors = self.around(from).skip(1);
        let levels = near.chain(ancestors.map(|dir| self.public(dir, name)));
        for found in levels.flatten() {
            if matches!(found, Lookup::Found(_)) {
                return found;
            }
            hidden.get_or_insert(found);
        }
        let words = self.standard.words;
        if ![words.std, words.req].contains(&name)
            && let Some(item) = self.module_or_package(from, name)
        {
            return Lookup::Found(item);
        }
        let library = self.library(name);
        match (self.builtins.get(&name), library) {
            (Some(&word), Some(Item::LibraryFunctions(set))) => {
                Lookup::Found(Item::BuiltinOrFunctions(word, set))
            }
            (Some(&word), None) => Lookup::Found(Item::Builtin(word)),
            (_, Some(item)) => Lookup::Found(item),
            (None, None) => hidden.unwrap_or_else(|| Lookup::Nothing(self.missing(from, name))),
        }
    }

    /// Why a file finds nothing under a name that nothing stands before.
    pub(super) fn missing(&self, from: FileAt, name: Symbol) -> Missing {
        let package = self.package_of(from);
        if package.unread.contains(&name) {
            Missing::Unread
        } else if package.complete {
            Missing::Unknown
        } else {
            Missing::Dependencies
        }
    }

    /// The functions with a name that a file sees, level by level. What a
    /// `use` brings from a farther level is there once, at the nearer one.
    pub(super) fn candidates(&self, from: FileAt, name: Symbol, out: &mut Vec<Candidate>) {
        let start = out.len();
        let mut add = |candidate: Option<Candidate>| {
            out.extend(candidate.filter(|one| !out[start..].contains(one)));
        };
        let offered = |item: Item| match item {
            Item::Functions(set) => Some(Candidate::Functions(set)),
            Item::LibraryFunctions(set) => Some(Candidate::Library(set)),
            Item::Def(def) => {
                let decl = self.by_def.get(&def).map(|&at| self.decls[at].syntax.kind);
                (decl == Some(SyntaxKind::LET_DECL)).then_some(Candidate::Let(def))
            }
            _ => None,
        };
        if let Some(Lookup::Found(item)) = self.near(from, name) {
            add(offered(item));
        }
        // Behind the file's own functions the module has its own level.
        let file = &self.files[from];
        if file.private.contains_key(&name) {
            let shared = self.dirs[file.dir]
                .names
                .get(&name)
                .and_then(|one| one.shared);
            add(shared.map(Candidate::Functions));
        }
        for dir in self.around(from).skip(1) {
            if let Some(Lookup::Found(item)) = self.public(dir, name) {
                add(offered(item));
            }
        }
        let library = self.standard.prelude_functions(name);
        add(library.map(Candidate::Library));
    }

    /// What stands under a name in a module, a package or the library, as a
    /// file sees it (§4.5(1)). A declaration stands before a directory.
    pub(super) fn member(&self, from: FileAt, of: Item, name: Symbol) -> Lookup {
        let found = match of {
            Item::Module(module) => self.module_member(from, self.modules[module.index()], name),
            Item::Step(step) => self.child(step.index(), name),
            // Its modules are its own affair.
            Item::Package(package) => self.public(self.packages[package.index() + 1].root, name),
            Item::LibraryModule(path) => {
                let entry = self.standard.member(path, name).map(Lookup::Found);
                // To the files of the prelude, it is a directory too.
                let dir = self.prelude.get(&path).filter(|_| self.is_prelude(from));
                entry.or_else(|| self.module_member(from, *dir?, name))
            }
            Item::Std => self.standard.root(name).map(Lookup::Found),
            _ => None,
        };
        found.unwrap_or_else(|| Lookup::Nothing(self.missing_in(from, of, name)))
    }

    fn is_prelude(&self, file: FileAt) -> bool {
        self.dirs[self.files[file].dir].package == 0
    }

    fn child(&self, dir: DirAt, name: Symbol) -> Option<Lookup> {
        let found = self.dirs[dir].children.get(&name);
        found.map(|&item| Lookup::Found(item))
    }

    fn module_member(&self, from: FileAt, dir: DirAt, name: Symbol) -> Option<Lookup> {
        // Behind the path of its own module, a file finds its `private`
        // functions and those of the module as one set.
        let declared = if self.files[from].dir == dir {
            self.own(from, name, 1)
        } else {
            self.public(dir, name)
        };
        match declared {
            Some(Lookup::Found(_)) => declared,
            _ => self.child(dir, name).or(declared),
        }
    }

    /// The part of a path that stands under a name in another part: only
    /// modules, whatever else has the name.
    pub(super) fn module_in(&self, from: FileAt, of: Item, name: Symbol) -> Option<Item> {
        match of {
            Item::Module(module) => {
                let dir = self.modules[module.index()];
                self.dirs[dir].children.get(&name).copied()
            }
            Item::Step(step) => self.dirs[step.index()].children.get(&name).copied(),
            Item::Std => self.standard.module(name),
            Item::LibraryModule(path) if self.is_prelude(from) => {
                let dir = *self.prelude.get(&path)?;
                self.dirs[dir].children.get(&name).copied()
            }
            _ => None,
        }
    }

    /// The module, package or step that a path can begin with: at level 2 if
    /// `with_uses`, and at levels 5 and 6. Whatever else has the name is
    /// passed over. That is an interim reading.
    pub(super) fn head(&self, from: FileAt, name: Symbol, with_uses: bool) -> Option<Item> {
        let file = &self.files[from];
        let used = file.uses.get(&name).filter(|_| with_uses);
        let used = used.map(|used| used.item);
        let used = used.filter(|item| item.is_module() || *item == Item::Error);
        let std = (name == self.standard.words.std).then_some(Item::Std);
        used.or(std)
            .or_else(|| self.module_or_package(from, name))
            .or_else(|| self.standard.module(name))
    }

    /// Why a file finds nothing under a name in a module or a package.
    pub(super) fn missing_in(&self, from: FileAt, of: Item, name: Symbol) -> Missing {
        let package = match of {
            Item::Module(module) => self.dirs[self.modules[module.index()]].package,
            Item::Step(step) => self.dirs[step.index()].package,
            Item::Package(package) => package.index() + 1,
            // Of the library, only the prelude's files have such parts.
            _ => 0,
        };
        let knows = package != 0 || self.is_prelude(from);
        if knows && self.packages[package].unread.contains(&name) {
            Missing::Unread
        } else {
            Missing::Unknown
        }
    }

    /// The step that a directory is.
    pub(super) fn step(dir: DirAt) -> Item {
        Item::Step(StepId::new(dir))
    }
}

pub(super) const fn is_function(decl: &Decl) -> bool {
    matches!(decl.syntax.kind, SyntaxKind::FN_DECL)
}
