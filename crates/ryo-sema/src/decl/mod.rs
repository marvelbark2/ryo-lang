//! Declared types and written types (§5.1 to §5.9).
//!
//! # Design note (T-SE-03)
//!
//! [`declare`] takes what [`names::resolve`](crate::names::resolve) was given
//! and gave. It fills the type table, writes the headers of all declared
//! types, reads every type that is written in the program, in bodies too, and
//! makes the sites of all headers. It gives the open program back, with
//! [`Answers`] and diagnostics. It runs in steps, each complete before the
//! next begins:
//!
//! 1. every type of the library is declared, then every one of the program;
//! 2. a copy of the type table is filled, to see which declarations need each
//!    other and which members have to be left out;
//! 3. the sites are made, in one walk over all definitions;
//! 4. the type table itself is filled, a declaration after those that it
//!    looks into, then the types outside of declared types are read;
//! 5. the table is settled;
//! 6. what needs identities or all contents is judged: keys of maps, `id`,
//!    `...U` in a projection, what errors carry, type parameters that no call
//!    could find, cycles, and the open names of invariants;
//! 7. the headers get their kinds and the names that are in them.
//!
//! - **There is one reader of types.** Fields, columns, bodies and signatures
//!   of the library go through it, and so do both passes. The passes cannot
//!   disagree about which fields there are, because there is no second set of
//!   rules.
//! - **A reader can stop.** What a declaration looks into shows only while it
//!   is read, so a reader that needs another declaration waits with all that
//!   it has done, until that one is there. If it is waited for itself, both
//!   are in a group that needs itself, and the look is refused.
//! - **What is left out is nowhere.** A field that is left out is not in the
//!   contents, not in the header, and has no site, since a body would be owed
//!   for it. What only became the error type is in all three.
//! - **One mistake has one report.** The smallest wrong part is the error
//!   type, and nothing is said of what depends on it. A declaration that lacks
//!   something that was written is *incomplete*
//!   ([`Answers::is_incomplete`]), and nobody complains about what it lacks.
//!   Where the parser found a mistake in a top-level declaration, all of this
//!   step is silent there.
//! - **Types are kept as they are written.** Aliases keep their names and
//!   conditions their order. What is the same type is known to [`ty`]
//!   alone.
//! - **Nothing recurses.** Trees, types and chains of declarations are gone
//!   through with lists of what is left to do. The time is linear in the
//!   length of the source and of the fields that spreads bring.
//!
//! [`ty`]: crate::ty
//!
//! # Who asks what
//!
//! | Question | Answer |
//! |---|---|
//! | The type that is written at a place | [`Answers::written`] |
//! | The site of an expression in a header, and the type that a default must have | [`Answers::site`], [`Answers::default_type`] |
//! | Whether a declaration lacks something | [`Answers::is_incomplete`] |
//! | Whether values can be compared by `<` or be keys | [`order`] |
//! | What is wrong once type arguments are known | [`Answers::fault`] |
//! | Where a relation of a table leads | [`relation()`] |
//! | A type in another tree, a number in a token | [`Answers::reader`], [`number::read`] |
//! | What an open name of an invariant means | [`Answers::open_name`] |
//!
//! # Interim readings
//!
//! The specification is silent or unclear in some places. Until it says
//! more, these readings hold:
//!
//! - *Names.* A name of something that is no type is refused as a type that is
//!   not there (`R-5.1-P2`). Type arguments that are too many, too few, or
//!   given to a word of the language or to a type parameter are `R-5.9-2`.
//! - *Refinements.* What an alias of a plain type stands for can be refined
//!   through the alias. A count has no bound with a unit of size. The rule of
//!   a list is that of a map too (`R-5.5-T1-6`). Two conditions of one kind in
//!   one pair of parentheses are refused, and so is a range that leaves no
//!   value, alone or with those of the type it refines. A range on another
//!   base, and a label that is not `scale`, are `R-5.5-P1`.
//! - *Records.* A spread takes a row type too, with its `id`, and brings no
//!   invariants. A nullable type, an enum, an error and a type parameter are
//!   no records that it could take. If a name of it is there already, it
//!   brings nothing. An option that is given twice is refused as a field is.
//! - *Enums and errors.* A case that is there twice is `R-5.6-1`. The
//!   `message` that an error declares may be a refinement of `str`. What an
//!   error cannot carry is refused at its type; what another error holds in a
//!   field of its own has its report there alone.
//! - *Projections.* An alias of a nullable type and a type parameter are no
//!   subject. The result has no invariants, and a field with braces no
//!   default. An entry that cannot be is refused by the rule of its form. The
//!   fields that `...U` brings must be in the subject with the same type, and
//!   one that a value of the subject may lack must be optional in `U` as
//!   well. A name that is there twice is refused as in a record.
//! - *Cycles.* An alias may reach itself only if a record type stands at its
//!   root. A spread, a projection or a refinement must not need its own
//!   declaration, even if the field that it asks for would not (`R-5.1-P2`). A
//!   type of which no value can be built is `R-6.2-4`; a default does not end
//!   the way, nor does a list that must not be empty. A type that leads to
//!   types without end is `R-5.9-5`.
//!
//! # Rejected
//!
//! - *A walk over the trees that finds the names of fields first*, and a
//!   reader that finds their types later: the walk has to know what a
//!   projection of a projection leads to, so it is a second reader that has to
//!   agree with the first in every detail.
//! - *Beginning a declaration again* when another one that it needs is there:
//!   a declaration with many spreads would be read many times, and what the
//!   first try reported would have to be taken back.
//! - *Settling the type table twice*, to see through aliases early: contents
//!   are given once, and what the first time found would be out of date.
//! - *Refusing the look that closes a circle and going on*: which declaration
//!   of the group loses its fields would depend on where the reading began.
//! - *Making a site when its expression is met*: the order of the sites would
//!   be that in which declarations need each other, and an empty one would
//!   stay for each field that is left out later.
//! - *Reporting each declaration of a cycle*: it is one mistake, and one
//!   change repairs it.
//! - *Asking the declarations for cycles of values*: `Pair<Node>` in `Node`
//!   would make a part of the mistake out of `Pair`. The types are asked, with
//!   their type arguments put in.
//! - *A table of types by node*: the tree is an array without names for its
//!   nodes that last. A place in a file does.

mod after;
mod columns;
mod contents;
mod fields;
mod graph;
mod heads;
mod library;
mod look;
pub mod number;
mod open;
mod ordered;
mod pass;
mod read;
mod refine;
mod relation;
mod report;
mod sites;
mod source;
mod tree;

pub use open::OpenName;
pub use ordered::{Fault, Order, order};
pub use read::{Meaning, Meanings};
pub use relation::{Relation, relation};
pub use tree::Tree;

use crate::hir::{DefKind, HeaderPart, Mention, Program, ProgramBuilder, TypeDecl};
use crate::names::{Input, Names};
use crate::ty::{
    Contents, DeclKind, DefId, IdMap, ParamOwner, SiteId, Ty, TypeParam, TypeRef, Types,
};
use contents::WrittenAt;
use look::{DefSet, From as LookFrom, Looks};
use open::Opened;
use ordered::Asked;
use pass::{Pass, foresee, read_now};
use read::{Room, Sites};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Diagnostic, FileId, SourceDb, Span, sort_diagnostics};
use ryo_syntax::kinds::SyntaxKind;
use sites::{Scanner, Slot};
use source::{Place, SourceNames, Sources};
use std::fmt;

/// What is wrong with the definitions of the library. It is a mistake in the
/// build, not in the program.
#[derive(Debug, Clone, Default)]
pub struct LibraryDefect {
    /// The reports, with their places in the manifests.
    pub reports: Vec<Diagnostic>,
}

impl fmt::Display for LibraryDefect {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "the library declares types that are wrong")?;
        for report in &self.reports {
            write!(f, "; {}: {}", report.rule(), report.message())?;
        }
        Ok(())
    }
}

impl std::error::Error for LibraryDefect {}

/// What this task hands over.
#[derive(Debug)]
pub struct Declared {
    /// The program with all declared types, their headers, the names in every
    /// header, and all sites. The kinds of the other definitions are open.
    pub program: ProgramBuilder,
    /// What the later tasks look up.
    pub answers: Answers,
    /// Everything that is wrong with types, sorted.
    pub diagnostics: Vec<Diagnostic>,
}

/// A type that is written somewhere.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Written {
    /// The type, with its place.
    pub ty: TypeRef,
    /// The names in it, in the order of the text.
    pub mentions: Vec<Mention>,
}

/// What is known of types beside the program.
#[derive(Debug, Default)]
pub struct Answers {
    written: FxHashMap<(FileId, u32), Written>,
    sites: FxHashMap<(DefId, u32), SiteId>,
    defaults: IdMap<SiteId, Ty>,
    incomplete: DefSet,
    asked: Asked,
    open: FxHashMap<(FileId, u32), OpenName>,
}

impl Answers {
    fn put(&mut self, written: Written) {
        let at = written.ty.span;
        self.written.insert((at.file, at.start()), written);
    }

    /// The outermost written type that begins at an offset of a file, in a
    /// header or in a body.
    #[must_use]
    pub fn written(&self, file: FileId, start: u32) -> Option<&Written> {
        self.written.get(&(file, start))
    }

    /// The site whose expression begins at an offset of the file that the
    /// definition is in. For an option in short form it is the offset of the
    /// name, and for a guard that of its `require`.
    ///
    /// If there is none where one could be, there is a report about it, or a
    /// later task will make one. Whoever finds none says nothing.
    #[must_use]
    pub fn site(&self, owner: DefId, start: u32) -> Option<SiteId> {
        self.sites.get(&(owner, start)).copied()
    }

    /// The type that the default of a field or a column must have; `None` for
    /// any other site.
    #[must_use]
    pub fn default_type(&self, site: SiteId) -> Option<Ty> {
        self.defaults.get(site).copied()
    }

    /// Whether something is missing in a declaration because of a mistake
    /// that has its report. Nobody says anything about a field, a case or a
    /// relation that such a declaration does not have.
    #[must_use]
    pub fn is_incomplete(&self, def: DefId) -> bool {
        self.incomplete.contains(def)
    }

    /// The first thing that is wrong in a type whose type arguments are
    /// known: what a type parameter stands for may be no key of a map, or no
    /// table. Type parameters that are left in it are not wrong.
    ///
    /// # Panics
    ///
    /// If the type table is not settled.
    #[must_use]
    pub fn fault(&self, types: &Types, ty: Ty) -> Option<Fault> {
        self.asked.fault(types, ty)
    }

    /// What an open name of an invariant means: one of a value that name
    /// resolution left without an entry, as `a` and `b` in
    /// `type R { ...T  require a < b.max else "…" }`, or a name behind the `.`
    /// of one that stands for a module.
    #[must_use]
    pub fn open_name(&self, file: FileId, start: u32) -> Option<&OpenName> {
        self.open.get(&(file, start))
    }

    /// A reader for types that are written elsewhere.
    #[must_use]
    pub fn reader(&self) -> TypeReader<'_> {
        TypeReader {
            answers: self,
            looks: Looks::new(
                heads::Heads::default(),
                IdMap::new(),
                self.incomplete.clone(),
            ),
        }
    }
}

/// Reads types in trees that are no files of the program, such as the
/// signatures of the library. What it finds out about declarations it keeps
/// for the next type.
#[derive(Debug)]
pub struct TypeReader<'a> {
    answers: &'a Answers,
    looks: Looks,
}

/// A type that was read, and what is wrong with it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Read {
    /// The type.
    pub written: Written,
    /// The reports, in the order in which they were found.
    pub diagnostics: Vec<Diagnostic>,
}

impl TypeReader<'_> {
    /// Reads the outermost type that begins at an offset of the file. `void`
    /// says whether it may be `void`, as the result of a function may. `None`
    /// if no type begins there.
    ///
    /// Everything about it is checked at once. The default of a field in a
    /// record type that is written in place has no site, so the field has to
    /// be given.
    ///
    /// # Panics
    ///
    /// If the type table is not settled.
    pub fn read(
        &mut self,
        types: &mut Types,
        sources: &SourceDb,
        tree: &Tree<'_>,
        start: u32,
        names: &dyn Meanings,
        void: bool,
    ) -> Option<Read> {
        assert!(types.is_settled(), "the type table is settled");
        let at = tree.type_from(start)?;
        let (mut reports, mut checks) = (Vec::new(), Vec::new());
        let mut room = Room {
            tree,
            names,
            types,
            looks: &mut self.looks,
            from: LookFrom::Elsewhere,
            sites: Sites::None,
            params: &[],
            reports: &mut reports,
            checks: &mut checks,
            defaults: &mut Vec::new(),
        };
        let written = read_now(&mut room, at, void);
        after::checks(types, sources, &self.answers.asked, &checks, &mut reports);
        Some(Read {
            written: finished(tree, written),
            diagnostics: reports,
        })
    }
}

fn finished(tree: &Tree<'_>, one: WrittenAt) -> Written {
    let mut mentions = one.mentions;
    sort_mentions(&mut mentions);
    Written {
        ty: TypeRef {
            ty: one.ty,
            span: tree.span(one.at),
        },
        mentions,
    }
}

fn sort_mentions(mentions: &mut [Mention]) {
    mentions.sort_by_key(|mention| {
        let span = match mention {
            Mention::Type(ty) => ty.span,
            Mention::Field { name, .. } => name.span,
            Mention::Client { span, .. } => *span,
        };
        (span.start(), span.end())
    });
}

/// Declares every type of the library and of the program, reads every type
/// that is written, and makes the sites of all headers.
///
/// `input` and `sources` are what [`names::resolve`](crate::names::resolve)
/// was given, `program` and `names` what it made of them.
///
/// # Errors
///
/// If the library declares a type that is wrong.
///
/// # Panics
///
/// If the arguments do not belong together.
pub fn declare(
    input: &Input<'_>,
    sources: &SourceDb,
    mut program: ProgramBuilder,
    names: &Names,
) -> Result<Declared, LibraryDefect> {
    let trees = Sources::new(input, sources, names, program.program())?;
    let mut headers = library::declare(&mut program, sources, input.library, &trees);
    declare_all(&mut program, &trees);

    let mut incomplete = DefSet::default();
    for &(def, _) in &trees.declarations {
        if trees.is_broken(def) {
            incomplete.insert(def);
        }
    }
    let foreseen = foresee(program.types_mut(), &trees, &incomplete);

    let mut reports: Vec<Diagnostic> = Vec::new();
    let mut answers = Answers::default();
    let mut slots = Vec::new();
    for &(def, place) in &trees.declarations {
        let tree = &trees.source(place).tree;
        let table = foreseen.tables.get(def);
        let types = program.types_mut();
        let scanner = Scanner::new(tree, place, types, &foreseen.left, table, &mut reports);
        let scan = scanner.scan();
        for (at, kind) in scan.sites {
            let site = program.site(def, kind, tree.span(at));
            answers.sites.insert((def, tree.start(at)), site);
        }
        slots.push((def, place, scan.header, scan.inside));
    }

    let mut pass = Pass {
        sources: &trees,
        tables: &foreseen.tables,
        sites: Some(&answers.sites),
        broken: &foreseen.broken,
        looks: Looks::new(foreseen.heads, foreseen.groups.of, incomplete),
        found: pass::Found::default(),
    };
    pass.run(program.types_mut());
    debug_assert!(
        !pass.found.had_conflict,
        "a pass on a copy found all groups"
    );
    let mut mentions: IdMap<DefId, Vec<Mention>> = IdMap::new();
    let mut functions: Vec<Function> = Vec::new();
    let mut all_written = Vec::new();
    for (def, place, header, inside) in slots {
        let types = program.types_mut();
        let tree = &trees.source(place).tree;
        let params = params_of(types, tree, def, place);
        let mut own = Vec::new();
        let mut read = |types: &mut Types, slot: Slot| {
            let place = Place {
                at: slot.at,
                ..place
            };
            let written = pass.written(types, def, place, &params, slot.void);
            finished(tree, written)
        };
        let mut held = Vec::new();
        for slot in header {
            let written = read(types, slot);
            own.extend_from_slice(&written.mentions);
            if !slot.void {
                held.push(written.ty.ty);
            }
            all_written.push(written);
        }
        for slot in inside {
            let written = read(types, slot);
            all_written.push(written);
        }
        if !own.is_empty() {
            mentions.insert(def, own);
        }
        functions.push((def, place, params, held));
    }
    let Pass { looks, found, .. } = pass;
    all_written.into_iter().for_each(|one| answers.put(one));
    reports.extend(found.reports);
    answers.incomplete = looks.incomplete;
    answers.defaults = found.defaults.into_iter().collect();
    for (def, written) in found.written {
        let place = trees.place(def).expect("a declaration has a place");
        let tree = &trees.source(place).tree;
        let mut own = Vec::new();
        for written in written {
            let written = finished(tree, written);
            own.extend_from_slice(&written.mentions);
            if !trees.source(place).is_library {
                answers.put(written);
            }
        }
        if !own.is_empty() {
            mentions.insert(def, own);
        }
    }
    headers.extend(found.parts);
    let cycles = program.types_mut().settle();
    debug_assert!(cycles.is_empty(), "a pass on a copy found all cycles");

    let mut late = Late {
        trees: &trees,
        reports: Vec::new(),
    };
    late.cycles(
        &mut program,
        foreseen.groups.all,
        foreseen.cycles,
        &mut answers.incomplete,
    );
    let declared = late.types_of(&program);
    let types = program.types_mut();
    answers.asked = Asked::read(types, &declared);
    after::checks(
        types,
        sources,
        &answers.asked,
        &found.checks,
        &mut late.reports,
    );
    late.errors(program.program(), &headers);
    late.unseen(program.types(), &functions);
    late.open_names(&mut program, names, &mut answers);
    reports.extend(late.reports);

    for (def, parts) in headers {
        let decl = TypeDecl { parts };
        let kind = match program.types().decl_kind(def) {
            Some(DeclKind::Enum) => DefKind::Enum(decl),
            Some(DeclKind::Error) => DefKind::Error(decl),
            Some(DeclKind::Table) => DefKind::Table(decl),
            Some(DeclKind::Opaque) => DefKind::Opaque(decl),
            _ => DefKind::Type(decl),
        };
        program.set_kind(def, kind);
    }
    let all: Vec<DefId> = program
        .program()
        .defs()
        .iter()
        .map(|(def, _)| def)
        .collect();
    for def in all {
        if let Some(names) = mentions.remove(def) {
            program.set_mentions(def, names);
        }
    }

    let files = trees.files();
    let is_kept = |report: &Diagnostic| !trees.is_silent(report.span(), &files);
    let kept = reports.into_iter().filter(is_kept);
    let (mut diagnostics, defects): (Vec<Diagnostic>, Vec<Diagnostic>) =
        kept.partition(|report| files.contains_key(&report.span().file));
    if !defects.is_empty() {
        return Err(LibraryDefect { reports: defects });
    }
    sort_diagnostics(&mut diagnostics, sources);
    Ok(Declared {
        program,
        answers,
        diagnostics,
    })
}

/// What is judged once the type table is settled.
struct Late<'l> {
    trees: &'l Sources<'l>,
    reports: Vec<Diagnostic>,
}

/// A definition with its type parameters and the types of its parameters.
type Function = (DefId, Place, Vec<Ty>, Vec<Ty>);

impl Late<'_> {
    /// The groups of declarations that reach each other, by what is wrong
    /// with them.
    fn cycles(
        &mut self,
        program: &mut ProgramBuilder,
        needed: Vec<Vec<DefId>>,
        aliases: Vec<Vec<DefId>>,
        incomplete: &mut DefSet,
    ) {
        let mut said = DefSet::default();
        for group in needed.into_iter().chain(aliases) {
            // An alias that is in both sorts of groups has its report.
            if !group.iter().any(|&def| said.contains(def)) {
                self.group(program.program(), &group, report::needs_itself);
            }
            group.iter().for_each(|&def| said.insert(def));
        }
        let defs = self.types_of(program);
        for group in after::growing(program.types(), &defs) {
            self.group(program.program(), &group, report::grows);
            group.iter().for_each(|&def| incomplete.insert(def));
        }
        for group in after::unbuildable(program.types_mut(), &defs) {
            self.group(program.program(), &group, report::no_value);
        }
    }

    fn types_of(&self, program: &ProgramBuilder) -> Vec<DefId> {
        let defs = program.program().defs().iter().map(|(def, _)| def);
        defs.filter(|&def| program.types().contents(def).is_some())
            .collect()
    }

    fn group(
        &mut self,
        program: &Program,
        group: &[DefId],
        report: fn(Span, &str, &[(Span, String)]) -> Diagnostic,
    ) {
        if !group.iter().any(|&def| self.trees.is_broken(def)) {
            self.reports.push(after::about(program, group, report));
        }
    }

    /// What the errors carry.
    fn errors(&mut self, program: &Program, headers: &[(DefId, Vec<HeaderPart>)]) {
        for (def, parts) in headers {
            if program.types.decl_kind(*def) == Some(DeclKind::Error) {
                let fields = parts.iter().filter_map(|part| part.ty);
                let fields = fields.map(|ty| (ty.ty, ty.span));
                after::error_fields(&program.types, fields, &mut self.reports);
            }
        }
    }

    /// The type parameters of functions that no call could find.
    fn unseen(&mut self, types: &Types, functions: &[Function]) {
        for (def, place, params, held) in functions {
            let tree = &self.trees.source(*place).tree;
            let is_function = tree.kind(place.at) == SyntaxKind::FN_DECL;
            if !is_function || params.is_empty() || held.iter().any(|&ty| types.has_error(ty)) {
                continue;
            }
            let names: Vec<_> = tree.type_params(place.at).collect();
            for n in after::unseen(types, *def, params.len(), held) {
                let word = tree.word(names[n]);
                // The second of two has its report.
                if names[..n].iter().all(|&one| tree.word(one) != word) {
                    let span = tree.span(names[n]);
                    self.reports.push(report::unseen_param(span, word));
                }
            }
        }
    }

    /// The names in invariants that may be fields of a spread.
    fn open_names(&mut self, program: &mut ProgramBuilder, names: &Names, answers: &mut Answers) {
        for &(def, place) in &self.trees.declarations {
            let source = self.trees.source(place);
            let tree = &source.tree;
            let body = tree.child(place.at, SyntaxKind::RECORD_BODY);
            let body = body.filter(|&body| tree.child(body, SyntaxKind::SPREAD).is_some());
            let (Some(body), SourceNames::File(file, _)) = (body, &source.names) else {
                continue;
            };
            let record = match program.types().contents(def) {
                Some(Contents::Record(record)) => record.fields,
                _ => continue,
            };
            let fields = program.types().fields(record).unwrap_or_default();
            let fields: FxHashSet<_> = fields.iter().map(|field| field.name).collect();
            let mut opened = Opened {
                tree,
                file,
                names,
                program,
                fields: &fields,
                is_incomplete: answers.incomplete.contains(def),
                found: &mut answers.open,
                reports: &mut self.reports,
            };
            for line in tree.of_kind(body, SyntaxKind::INVARIANT) {
                if let Some(condition) = contents::condition_of(tree, line) {
                    opened.read(condition);
                }
            }
        }
    }
}

/// Declares the types of the program, those of the prelude too.
fn declare_all(program: &mut ProgramBuilder, trees: &Sources<'_>) {
    for &(def, place) in &trees.declarations {
        let source = trees.source(place);
        let Some(kind) = trees.kind_of(def).filter(|_| !source.is_library) else {
            continue;
        };
        let tree = &source.tree;
        let params: Vec<&str> = tree.type_params(place.at).map(|at| tree.word(at)).collect();
        // One whose name the parser missed cannot be named anywhere.
        let name = program.program().def(def).name;
        let name = name.map_or("_", |name| program.types().text(name.symbol));
        let name = name.to_owned();
        program.types_mut().declare(def, kind, &name, &params);
    }
}

/// The type parameters of a declaration as types.
fn params_of(types: &mut Types, tree: &Tree<'_>, def: DefId, place: Place) -> Vec<Ty> {
    let all: Vec<_> = tree.type_params(place.at).collect();
    let all = (0..).zip(all);
    all.map(|(index, at)| {
        let name = types.name(tree.word(at));
        types.param(TypeParam {
            owner: ParamOwner::Def(def),
            index,
            name,
        })
    })
    .collect()
}
