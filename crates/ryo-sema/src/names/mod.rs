//! Names: what the packages declare, and what every name in them stands for
//! (§4.2 to §4.7).
//!
//! # Design note (T-SE-02)
//!
//! [`resolve`] is the second of two steps; [`crate::package`] is the first.
//! It takes trees and gives a [`ProgramBuilder`] with a definition for each
//! declaration, a table with the meaning of each name ([`Names`]), and
//! diagnostics. It runs in phases, each complete before the next begins:
//!
//! 1. the entries of the library become names of level 6 of §4.4;
//! 2. every file is read for what it declares;
//! 3. the paths of the `use`s are followed, which look at declarations and
//!    at no other `use`;
//! 4. the names inside of the declarations are resolved, file by file;
//! 5. declarations of one name are compared, for which the types of their
//!    first parameters have to be known.
//!
//! - **The fourth phase reads the tables of the first three and changes
//!   nothing in them.** So what a file's names stand for depends on its own
//!   tree and on what is declared, and never on the order of the files; an
//!   editor can trust the names of a file as long as no declaration changed.
//! - **A name is known by where it stands**: a [`Resolution`] is found by the
//!   offset at which the token begins. The tree has no room for it, and ids
//!   of nodes would tie the table to the shape that a parser gives a name.
//! - **What depends on types is said, not guessed.** A called name keeps the
//!   variable and the functions that it can stand for ([`Called`]), and a
//!   word such as `date` keeps the type and the functions
//!   ([`Item::BuiltinOrFunctions`]). What no scope can answer has no entry.
//! - **One mistake has one report.** What failed is [`Item::Error`], and
//!   nothing is said of a name that depends on it.
//! - **Where the parser found a mistake, this step is silent.** That is so
//!   for the whole top-level declaration, up to the beginning of the next
//!   one: what looks wrong with a name there is often that mistake seen
//!   again. The declaration is there all the same. Other declarations are
//!   judged against its name, and what its own names stand for is in the
//!   table as far as it could be read. If the mistake may have swallowed a
//!   declaration, the name of that one is not reported where it is used
//!   ([`Missing::Unread`]). Later steps can be silent in the same
//!   declarations: [`Declaration::unparsed`] says which they are.
//! - **Nothing recurses, and scopes are not copied.** A tree is one array,
//!   what is still to be done is a list, and what a scope bound is undone
//!   when it closes. The time is linear in the length of the source. In
//!   phase 4 only the tables that are the result grow; the working memory is
//!   used again for each file.
//!
//! # What is left open
//!
//! `None` from [`FileNames::at`] is an answer too. Either the name says
//! something that only types can explain, or it refers to nothing:
//!
//! - **Members.** A name behind `.` or `?.`, unless a module, a package or
//!   `std` stands before it; a case that begins with its dot; a field alone in
//!   a projection. If the member is called and a variable has the same name,
//!   there is a [`Called`], even if the variable is that of another branch of
//!   a `parallel`, which such a call must not mean ([`Inner::OtherBranch`]).
//! - **Labels.** Whatever a `:` follows to say which field, argument or limit
//!   comes next, the options of a declaration included, and the attributes of
//!   an element.
//! - **Parts of a table.** The columns that an `index` or a `unique` lists,
//!   the field that a relation goes `via`, and the word that says which
//!   access a policy is for.
//! - **Fields that a spread may bring.** In an invariant of a body with
//!   `...T`, a value that is neither a variable nor a field written there,
//!   and the path that begins with it. If the types show that there is no
//!   such field, [`Names::lookup`] and [`Names::member`] say what the path
//!   means, and [`Missing`] whether to report that it means nothing.
//! - **Introductions.** The name that a declaration, a type parameter, a
//!   field, a case or a column gives itself. A variable is different: where it
//!   is bound there is its [`Resolution::Binding`].
//! - `it`, whose meaning is that of the block around it; a parameter inside of
//!   the text of a path; and everything in an `ERROR` node of the tree.
//!
//! # Interim readings
//!
//! The specification is silent or unclear in some places. Until it says
//! more, these readings hold:
//!
//! - A declaration that is out of a file's sight hides nothing from it, be it
//!   a function or not.
//! - A directory that has modules below it and no source file is a step: paths
//!   go through it, and nothing else can be done with it.
//! - Where a path leads to a type, a tag, a handler or an event, its parts
//!   before the last are looked for among modules and packages alone. That
//!   holds for the path of a `use` as well, which no other `use` helps.
//! - A `let` of a module can be what a call means, as the one candidate of its
//!   level.
//! - What a pattern after `is` binds is there for all that comes later in the
//!   chain of `&&` that it stands in. After a `require` it lives on only if
//!   there is nothing in the condition but the test, and an `else`. It makes
//!   no difference how much of this is in parentheses.
//! - A type parameter is nearer than everything else and may have the name of
//!   anything around its declaration, but not that of another in its list.
//! - The parameters of a case and of an error are fields, so they may be named
//!   like a context. Fields and labels may have the names that §4.7 fixes;
//!   modules and the keys of dependencies may not.
//! - A module, a package or `std` is no value, and none can stand between the
//!   braces of a `use`.
//! - A `pub` function says `-> void` if it yields nothing.
//! - A `let` in one branch of a `parallel` and a `let` in another collide if
//!   they have the same name, for both are there afterwards.
//! - A variable with a name that §4.7 fixes is refused for its name and for
//!   nothing else: not because no place can use it, nor because an alternative
//!   lacks it. It is there afterwards like any refused variable. In the other
//!   branches of a `parallel` it is not: there `req`, `std` before a dot and
//!   the `children` of a component mean what they mean elsewhere, and any
//!   other use of the name is an [`Item::Error`] without a report.
//! - The functions of one client all have different names.
//! - If the library has a name only for functions that are called on a value,
//!   as in `x.name()`, a declaration may take it without a warning.
//!
//! # Rejected
//!
//! - *Resolving while checking bodies*, in one walk: an editor needs names of
//!   files whose types are wrong, and the declared types need names before
//!   any body is checked.
//! - *A tree of scope objects* that keeps every scope: nothing asks for the
//!   scope at a place later, and one table with a list of changes to undo is
//!   smaller and faster.
//! - *Copying the map of an outer scope into an inner one*: quadratic in the
//!   depth.
//! - *Resolving on demand*, by query: every name is needed by a whole check,
//!   and the order of diagnostics would depend on the order of questions.
//! - *Refusing a function that is hidden by a variable where it is called*:
//!   whether it is depends on the type of the variable (§4.6(3)).

mod checks;
mod collect;
mod flat;
mod key;
mod report;
mod resolve;
mod scope;
mod standard;
mod table;
mod uses;

pub use table::{
    Binder, Binding, BindingId, Builtin, Called, CalledId, Candidate, CandidateList, Declaration,
    EntrySet, FileNames, FunctionSet, Inner, Item, Lookup, Missing, Outer, PreludeBody, Resolution,
    StepId,
};

use crate::hir::ProgramBuilder;
use crate::package::{Package, PackageFiles};
use crate::ty::{DefId, EntryRef, Id};
use ryo_base::{Diagnostic, FileId, SourceDb, Symbol, sort_diagnostics};
use ryo_sig::Library;
use scope::Scopes;
use standard::Standard;

/// What names are resolved in.
#[derive(Debug, Clone, Copy)]
pub struct Input<'a> {
    /// The packages of the program with their files, the application first: the
    /// order between packages (`toplevel::order`) relies on it. A [`PackageId`]
    /// follows the order here, and [`Dependency::package`] counts it.
    ///
    /// [`PackageId`]: crate::hir::PackageId
    /// [`Dependency::package`]: crate::package::Dependency::package
    pub packages: &'a [(&'a Package, &'a PackageFiles)],
    /// The files of the prelude, whose root is the prelude itself and whose
    /// directories are modules of the library.
    pub prelude: &'a PackageFiles,
    /// The entries of the library.
    pub library: &'a Library<'a>,
}

/// What name resolution gives.
#[derive(Debug)]
pub struct Resolved {
    /// The program with a definition for each type of the library, each
    /// declaration of the prelude's files and each of the packages, in this
    /// order. Of their kinds only [`DefKind::Use`] is set, so it is still
    /// open: [`ProgramBuilder::finish`] would refuse it.
    ///
    /// [`DefKind::Use`]: crate::hir::DefKind::Use
    pub program: ProgramBuilder,
    /// What the names stand for.
    pub names: Names,
    /// The entries of the library that are written in Ryo and have their
    /// function, by the ids of the functions (D-53).
    pub bodies: Vec<PreludeBody>,
    /// Everything that is wrong with names, sorted. What parsing found is
    /// still with the files.
    pub diagnostics: Vec<Diagnostic>,
}

/// The meaning of every name of a program, and the declarations around each
/// file.
#[derive(Debug)]
pub struct Names {
    scopes: Scopes,
    /// By the places of the files in the scopes.
    files: Vec<FileNames>,
}

impl Names {
    /// The names of a file; `None` if it is not one of the program.
    #[must_use]
    pub fn file(&self, file: FileId) -> Option<&FileNames> {
        let place = self.scopes.by_file.get(&file)?;
        Some(&self.files[*place])
    }

    /// The names of all files: the prelude's, and then those of the packages.
    #[must_use]
    pub fn files(&self) -> &[FileNames] {
        &self.files
    }

    /// What a name means in an expression of a file outside of all
    /// variables: levels 2 to 6 of §4.4, then the words that name types.
    ///
    /// It is for names that the table leaves open: one in an invariant that
    /// turns out to be no field of a spread, or the label of a context. If
    /// the name is the first of a path, [`Names::member`] leads on from it.
    ///
    /// # Panics
    ///
    /// If the file is not one of the program.
    #[must_use]
    pub fn lookup(&self, file: FileId, name: Symbol) -> Lookup {
        self.scopes.lookup(self.scopes.by_file[&file], name)
    }

    /// What a file finds under a name behind a `.`, `of` being what stands
    /// before it: a module, a package, or a part of the library. Whether it
    /// may name what is there is a part of the answer (§4.3, §4.5(1)), and
    /// behind a mistake there is another, so that [`Item::Error`] gives
    /// itself.
    ///
    /// `None` if a value or a type stands before the `.`: what the name is
    /// then, the types say.
    ///
    /// # Panics
    ///
    /// If the file or the item is not one of the program.
    #[must_use]
    pub fn member(&self, file: FileId, of: Item, name: Symbol) -> Option<Lookup> {
        let from = self.scopes.by_file[&file];
        match of {
            Item::Error => Some(Lookup::Found(Item::Error)),
            of if of.is_module() => Some(self.scopes.member(from, of, name)),
            _ => None,
        }
    }

    /// The functions with a name that a file sees, level by level, the
    /// nearest first: what a call can mean, and what `x.name()` can mean if
    /// the type of `x` has no such member (§4.6(3)).
    ///
    /// # Panics
    ///
    /// If the file is not one of the program.
    #[must_use]
    pub fn functions(&self, file: FileId, name: Symbol) -> Vec<Candidate> {
        let mut found = Vec::new();
        let from = self.scopes.by_file[&file];
        self.scopes.candidates(from, name, &mut found);
        found
    }

    /// The functions of a set.
    #[must_use]
    pub fn functions_in(&self, set: FunctionSet) -> &[DefId] {
        self.scopes.functions_in(set)
    }

    /// The entries of a set.
    #[must_use]
    pub fn entries_in(&self, set: EntrySet) -> &[EntryRef] {
        self.scopes.standard.entries(set)
    }

    /// Where the syntax of a definition is; `None` for a type of the library,
    /// which has none.
    #[must_use]
    pub fn declaration(&self, def: DefId) -> Option<&Declaration> {
        let place = self.scopes.by_def.get(&def)?;
        Some(&self.scopes.decls[*place].syntax)
    }

    /// Every declaration of the source, in the order of the ids.
    pub fn declarations(&self) -> impl ExactSizeIterator<Item = &Declaration> {
        self.scopes.decls.iter().map(|one| &one.syntax)
    }

    /// The path of a directory that is a step of a path but no module.
    ///
    /// # Panics
    ///
    /// If the id is of another program.
    #[must_use]
    pub fn step(&self, step: StepId) -> &str {
        &self.scopes.dirs[step.index()].path
    }
}

/// Resolves every name of a program.
///
/// `sources` holds the files of the packages and of the prelude; the
/// manifests of the library are put there if they are not, so that its types
/// have a place.
///
/// The library's own files are not judged here: that they fit its manifest is
/// what the library's tests see to.
#[must_use]
pub fn resolve(input: &Input<'_>, sources: &mut SourceDb) -> Resolved {
    let mut program = ProgramBuilder::new();
    let (standard, manifest) = Standard::new(input.library, &mut program, sources);
    let mut scopes = Scopes::new(standard, program.types_mut());
    let collected = collect::collect(input, &mut scopes, &manifest, &mut program, sources);
    let mut diagnostics = collected.diagnostics;
    let uses = uses::resolve(&collected.uses, &mut scopes, &mut program, &mut diagnostics);

    let mut words = uses.words.into_iter().peekable();
    let mut firsts = checks::Firsts::default();
    let mut flat = flat::Flat::default();
    let mut room = resolve::Room::default();
    let mut files = Vec::with_capacity(scopes.files.len());
    let packages = input.packages.iter().map(|one| one.1);
    let parsed = std::iter::once(input.prelude).chain(packages);
    for (from, parsed) in parsed.flat_map(PackageFiles::files).enumerate() {
        flat.read(&parsed.tree);
        let text = sources.file(parsed.file).text();
        let types = program.types_mut();
        let place = resolve::Place {
            scopes: &scopes,
            from,
            flat: &flat,
            text,
        };
        let mut names = resolve::file(place, types, &mut room, &mut diagnostics);
        while let Some((_, start, resolution)) = words.next_if(|word| word.0 == from) {
            names.entries.push((start, resolution));
        }
        names.entries.sort_unstable_by_key(|one| one.0);
        firsts.read(&scopes, from, &flat, text, &names, types);
        files.push(names);
    }
    checks::check(
        input,
        &mut scopes,
        &manifest,
        &mut firsts,
        &uses.brought,
        program.types_mut(),
        &mut diagnostics,
    );
    sort_diagnostics(&mut diagnostics, sources);
    Resolved {
        program,
        names: Names { scopes, files },
        bodies: collected.bodies,
        diagnostics,
    }
}
