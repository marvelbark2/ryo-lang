//! The checked program, and building one.

use super::body::{Body, BodyOwner};
use super::decl::{
    Def, DefKind, Implementation, LibraryEntry, Mention, Module, ModuleFile, Package, Parent, Site,
    SiteKind, Visibility,
};
use super::map::Expand;
use super::verify::{self, HirError};
use super::{BodyId, Edit, ModuleId, PackageId, TreeError};
use crate::ty::{DefId, EntryRef, Id, IdVec, LibraryPart, Name, SiteId, Ty, Types};
use rustc_hash::FxHashMap;
use ryo_base::{Span, Symbol};
use std::cmp::Ordering;
use std::collections::BTreeSet;

/// A checked program: owned, without references into sources or trees.
///
/// Definitions, sites and bodies are numbered in an order that depends on the
/// source alone: the declarations of the library in the order its caller
/// added them, then the packages in the order given, and in a package the
/// modules by path, the files by name and the declarations by position. Sites
/// follow their declarations, and bodies their owners; the bodies of one
/// function are sorted by their type arguments as these print.
#[derive(Debug, Clone)]
pub struct Program {
    /// The types, the names, and the contents of the declared types.
    pub types: Types,
    pub(super) packages: IdVec<PackageId, Package>,
    pub(super) modules: IdVec<ModuleId, Module>,
    pub(super) defs: IdVec<DefId, Def>,
    pub(super) sites: IdVec<SiteId, Site>,
    pub(super) bodies: IdVec<BodyId, Body>,
    pub(super) library: Vec<(EntryRef, LibraryEntry)>,
    by_key: FxHashMap<(BodyOwner, Box<[Ty]>), BodyId>,
    entries: FxHashMap<EntryRef, usize>,
}

impl Program {
    /// The packages, in the order given.
    #[must_use]
    pub const fn packages(&self) -> &IdVec<PackageId, Package> {
        &self.packages
    }

    /// The modules.
    #[must_use]
    pub const fn modules(&self) -> &IdVec<ModuleId, Module> {
        &self.modules
    }

    /// The definitions, those of the library first.
    #[must_use]
    pub const fn defs(&self) -> &IdVec<DefId, Def> {
        &self.defs
    }

    /// A definition.
    ///
    /// # Panics
    ///
    /// If the id is of another program.
    #[must_use]
    pub fn def(&self, id: DefId) -> &Def {
        &self.defs[id]
    }

    /// A definition, for a task that fills one of its slots.
    ///
    /// A type that was read out of a declaration that
    /// [grows](Types::grows) has to be [expanded](Types::expand) by the caller,
    /// or whoever reads what is in it panics. Every type that a method of
    /// [`Types`] made is.
    ///
    /// # Panics
    ///
    /// If the id is of another program.
    pub fn def_mut(&mut self, id: DefId) -> &mut Def {
        &mut self.defs[id]
    }

    /// The places in headers where expressions stand.
    #[must_use]
    pub const fn sites(&self) -> &IdVec<SiteId, Site> {
        &self.sites
    }

    /// The bodies.
    #[must_use]
    pub const fn bodies(&self) -> &IdVec<BodyId, Body> {
        &self.bodies
    }

    /// A body.
    ///
    /// # Panics
    ///
    /// If the id is of another program.
    #[must_use]
    pub fn body(&self, id: BodyId) -> &Body {
        &self.bodies[id]
    }

    /// A body, for a task that fills its slots.
    ///
    /// # Panics
    ///
    /// If the id is of another program.
    pub fn body_mut(&mut self, id: BodyId) -> &mut Body {
        &mut self.bodies[id]
    }

    /// Changes the nodes of a body, as [`Body::edit`] does.
    ///
    /// # Errors
    ///
    /// As [`Body::edit`].
    ///
    /// # Panics
    ///
    /// If the id is of another program.
    pub fn edit<R>(
        &mut self,
        id: BodyId,
        f: impl FnOnce(&mut Edit<'_>, &mut Types) -> R,
    ) -> Result<R, TreeError> {
        self.bodies[id].edit(&mut self.types, f)
    }

    /// The body of an owner for these type arguments, as written. For an owner
    /// without type parameters they are the empty list.
    #[must_use]
    pub fn body_of(&self, owner: BodyOwner, type_args: &[Ty]) -> Option<BodyId> {
        self.by_key.get(&(owner, type_args.into())).copied()
    }

    /// All bodies of an owner. They are several only if it has type parameters,
    /// and then differ in the type arguments.
    pub fn bodies_of(&self, owner: BodyOwner) -> impl Iterator<Item = BodyId> {
        let key = self.owner_key(owner);
        let start = self.first_body(|other| self.owner_key(other) < key);
        let end = self.first_body(|other| self.owner_key(other) <= key);
        (start..end).map(BodyId::new)
    }

    fn first_body(&self, before: impl Fn(BodyOwner) -> bool) -> usize {
        let (mut low, mut high) = (0, self.bodies.len());
        while low < high {
            let middle = usize::midpoint(low, high);
            if before(self.bodies[BodyId::new(middle)].owner) {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        low
    }

    /// What the bodies are ordered by before their type arguments:
    /// definitions, then sites, then defaults of library entries.
    fn owner_key(&self, owner: BodyOwner) -> (u8, usize, u32) {
        match owner {
            BodyOwner::Def(def) => (0, def.index(), 0),
            BodyOwner::Site(site) => (1, site.index(), 0),
            BodyOwner::EntryDefault { entry, param } => (
                2,
                self.entries.get(&entry).copied().unwrap_or(usize::MAX),
                param,
            ),
        }
    }

    /// The library entries that the program uses, in the order of their
    /// printed form.
    pub fn library(&self) -> impl ExactSizeIterator<Item = (EntryRef, &LibraryEntry)> {
        self.library.iter().map(|(entry, known)| (*entry, known))
    }

    /// What the program knows of a library entry; `None` if it does not use
    /// it.
    #[must_use]
    pub fn entry(&self, entry: EntryRef) -> Option<&LibraryEntry> {
        self.entries.get(&entry).map(|&n| &self.library[n].1)
    }

    /// Checks what the constructors leave to the caller: what the
    /// documentation of [`hir`](super#errors) lists, and no more. A program
    /// from [`ProgramBuilder::finish`] has passed.
    ///
    /// # Errors
    ///
    /// Every violation found.
    pub fn verify(&self) -> Result<(), Vec<HirError>> {
        verify::program(self)
    }

    /// Opens the program again, to add declarations, entries or bodies.
    #[must_use]
    pub fn reopen(self) -> ProgramBuilder {
        ProgramBuilder {
            program: self,
            undefined: BTreeSet::new(),
        }
    }

    /// Puts bodies and entries into their order, and expands their types.
    fn seal(&mut self) {
        let mut expand = Expand(&mut self.types);
        for (_, def) in self.defs.iter_mut() {
            def.map_ids(&mut expand, &mut |module| module);
        }
        for (_, known) in &mut self.library {
            known.map_ids(&mut expand);
        }
        for (_, body) in self.bodies.iter_mut() {
            body.map_ids(&mut expand);
        }
        let types = &self.types;
        // An id that the program lacks has no printed form: `verify` finds it.
        let has = |name: Symbol| name.index() < types.names().len();
        self.library.sort_by_cached_key(|(entry, _)| {
            let (LibraryPart::Module(part) | LibraryPart::Prelude(part)) = entry.part;
            (has(part) && has(entry.name)).then(|| types.show_entry(*entry))
        });
        self.entries = self
            .library
            .iter()
            .enumerate()
            .map(|(n, (e, _))| (*e, n))
            .collect();
        let bodies = std::mem::take(&mut self.bodies).into_items();
        let mut keyed: Vec<_> = bodies
            .into_iter()
            .map(|body| {
                let args: Vec<Option<String>> = body
                    .type_args
                    .iter()
                    .map(|&ty| {
                        let has = ty.index() < self.types.len();
                        has.then(|| self.types.show(ty).to_string())
                    })
                    .collect();
                ((self.owner_key(body.owner), args), body)
            })
            .collect();
        keyed.sort_by(|(a, _), (b, _)| a.cmp(b));
        self.bodies = keyed
            .into_iter()
            .map(|(_, body)| body)
            .collect::<Vec<_>>()
            .into();
        self.by_key = self
            .bodies
            .iter()
            .map(|(id, body)| ((body.owner, body.type_args.as_slice().into()), id))
            .collect();
    }

    /// How the source orders two definitions; `None` for two of the library,
    /// which their caller orders.
    pub(super) fn source_order(&self, a: DefId, b: DefId) -> Option<Ordering> {
        let place = |def: DefId| {
            let span = self.defs[def].span;
            let module = self.module_of(def)?;
            let Module {
                package,
                path,
                files,
                ..
            } = self.modules.get(module)?;
            let name = files.iter().find(|f| f.file == span.file).map(|f| &f.name);
            Some((*package, path, name, span.range.start()))
        };
        match (self.module_of(a), self.module_of(b)) {
            (None, None) => None,
            (None, Some(_)) => Some(Ordering::Less),
            (Some(_), None) => Some(Ordering::Greater),
            (Some(_), Some(_)) => Some(place(a).cmp(&place(b))),
        }
    }

    /// The module a definition is in; `None` for one of the library.
    #[must_use]
    pub fn module_of(&self, mut def: DefId) -> Option<ModuleId> {
        // A chain longer than the number of definitions is a cycle, which the
        // verifier reports.
        for _ in 0..=self.defs.len() {
            match self.defs.get(def)?.parent {
                Parent::Library(_) => return None,
                Parent::Module(module) => return Some(module),
                Parent::Def(parent) => def = parent,
            }
        }
        None
    }
}

/// Builds a [`Program`]. Definitions are added in the order of the source
/// before their headers are known, and each gets the next id.
#[derive(Debug, Clone)]
pub struct ProgramBuilder {
    program: Program,
    /// The definitions whose kind is not set.
    undefined: BTreeSet<DefId>,
}

impl Default for ProgramBuilder {
    fn default() -> ProgramBuilder {
        ProgramBuilder::new()
    }
}

impl ProgramBuilder {
    /// A program without anything in it.
    #[must_use]
    pub fn new() -> ProgramBuilder {
        ProgramBuilder {
            program: Program {
                types: Types::new(),
                packages: IdVec::new(),
                modules: IdVec::new(),
                defs: IdVec::new(),
                sites: IdVec::new(),
                bodies: IdVec::new(),
                library: Vec::new(),
                by_key: FxHashMap::default(),
                entries: FxHashMap::default(),
            },
            undefined: BTreeSet::new(),
        }
    }

    /// The program so far. Lookups by key find what was there when it was
    /// last finished.
    #[must_use]
    pub const fn program(&self) -> &Program {
        &self.program
    }

    /// The types.
    #[must_use]
    pub const fn types(&self) -> &Types {
        &self.program.types
    }

    /// The types, to add some. Definitions and sites are added with the
    /// methods of the builder.
    pub const fn types_mut(&mut self) -> &mut Types {
        &mut self.program.types
    }

    /// The symbol of a name.
    pub fn name(&mut self, text: &str) -> Symbol {
        self.program.types.name(text)
    }

    /// Adds a package.
    pub fn package(&mut self, name: &str, edition: &str) -> PackageId {
        let name = self.name(name);
        self.program.packages.push(Package {
            name,
            edition: edition.into(),
            modules: Vec::new(),
        })
    }

    /// Adds a module to a package.
    ///
    /// # Panics
    ///
    /// If the package is of another program.
    pub fn module(&mut self, package: PackageId, path: &str, files: Vec<ModuleFile>) -> ModuleId {
        let id = self.program.modules.push(Module {
            package,
            path: path.into(),
            files,
            defs: Vec::new(),
        });
        self.program.packages[package].modules.push(id);
        id
    }

    /// Adds a definition. [`set_kind`](ProgramBuilder::set_kind) says later
    /// what it declares.
    ///
    /// Printing calls it by its module's path and its name, or, for one
    /// without a name, by its kind of declaration and place, which `what`
    /// gives.
    ///
    /// # Panics
    ///
    /// If the parent is of another program.
    pub fn def(
        &mut self,
        parent: Parent,
        name: Option<Name>,
        what: &str,
        span: Span,
        visibility: Visibility,
    ) -> DefId {
        let own = name.map_or_else(
            || what.into(),
            |n| self.program.types.text(n.symbol).to_owned(),
        );
        let around = match parent {
            Parent::Library(LibraryPart::Prelude(_)) => String::new(),
            Parent::Library(LibraryPart::Module(path)) => self.program.types.text(path).into(),
            Parent::Module(module) => {
                let Module { package, path, .. } = &self.program.modules[module];
                let package = self
                    .program
                    .types
                    .text(self.program.packages[*package].name);
                if path.is_empty() {
                    package.into()
                } else {
                    format!("{package}.{path}")
                }
            }
            Parent::Def(def) => self.program.types.path(def).into(),
        };
        let path = if around.is_empty() {
            own
        } else {
            format!("{around}.{own}")
        };
        let id = self.program.types.add_def(&path);
        // A stand-in; `finish` refuses a program that still has one.
        let path = Name {
            symbol: self.program.types.name(what),
            span,
        };
        let kind = DefKind::Use(super::UseDecl {
            path,
            module: super::UseModule::Error,
            names: None,
        });
        let same = self.program.defs.push(Def {
            parent,
            name,
            span,
            visibility,
            kind,
            mentions: Vec::new(),
        });
        assert_eq!(id, same, "definitions are added with the builder");
        self.undefined.insert(id);
        if let Parent::Module(module) = parent {
            self.program.modules[module].defs.push(id);
        }
        id
    }

    /// Says what a definition declares.
    ///
    /// # Panics
    ///
    /// If the id is of another program.
    pub fn set_kind(&mut self, def: DefId, kind: DefKind) {
        self.program.defs[def].kind = kind;
        self.undefined.remove(&def);
    }

    /// Says which names stand in the types written in the header of a
    /// definition.
    ///
    /// # Panics
    ///
    /// If the id is of another program.
    pub fn set_mentions(&mut self, def: DefId, names: Vec<Mention>) {
        self.program.defs[def].mentions = names;
    }

    /// Adds a site to the declaration `owner`.
    ///
    /// # Panics
    ///
    /// If the owner is of another program.
    pub fn site(&mut self, owner: DefId, kind: SiteKind, span: Span) -> SiteId {
        let types = &self.program.types;
        let what = match kind {
            SiteKind::ParamDefault(n) => format!("param{n}"),
            SiteKind::FieldDefault { case: None, field } => types.text(field).into(),
            SiteKind::FieldDefault {
                case: Some(case),
                field,
            } => format!("case{case}.{}", types.text(field)),
            SiteKind::Option(name) => types.text(name).into(),
            SiteKind::Invariant | SiteKind::Guard => "require".into(),
            SiteKind::Policy(action) => format!("{action:?}").to_lowercase(),
            SiteKind::Scope(n) => format!("in{n}"),
        };
        let label = format!("{}.{what}", types.path(owner));
        let id = self.program.types.add_site(&label);
        let same = self.program.sites.push(Site { owner, kind, span });
        assert_eq!(id, same, "sites are added with the builder");
        id
    }

    /// Adds a body.
    pub fn body(&mut self, body: Body) {
        self.program.bodies.push(body);
    }

    /// Says what a library entry is. Bodies may name it from then on.
    pub fn entry(&mut self, entry: EntryRef, known: LibraryEntry) {
        let program = &mut self.program;
        let n = program.library.len();
        program.entries.entry(entry).or_insert(n);
        program.library.push((entry, known));
    }

    /// Says which function of the program is the body of a `prelude` entry.
    /// `false` if the entry is unknown or native.
    pub fn implement(&mut self, entry: EntryRef, def: DefId) -> bool {
        let program = &mut self.program;
        let known = program
            .entries
            .get(&entry)
            .map(|&n| &mut program.library[n].1);
        let Some(Implementation::Prelude { function }) = known.map(|it| &mut it.implementation)
        else {
            return false;
        };
        *function = Some(def);
        true
    }

    /// The program, with its bodies and entries in their order.
    ///
    /// # Errors
    ///
    /// If a definition has no kind; else what [`Program::verify`] finds.
    pub fn finish(self) -> Result<Program, Vec<HirError>> {
        if !self.undefined.is_empty() {
            return Err(self
                .undefined
                .into_iter()
                .map(HirError::KindMissing)
                .collect());
        }
        let program = self.finish_unchecked();
        program.verify()?;
        Ok(program)
    }

    /// The program, with its bodies and entries in their order, for a caller
    /// that runs [`Program::verify`] itself.
    #[must_use]
    pub fn finish_unchecked(mut self) -> Program {
        self.program.seal();
        self.program
    }
}
