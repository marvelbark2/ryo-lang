//! What the tests of declared types share: programs in memory, a small
//! library, and the results as text.
//!
//! In a source, `^` stands before each place that a test asks about. It is
//! taken out before anything reads the source.

#![forbid(unsafe_code)]
#![allow(dead_code, reason = "each test program uses a part of it")]

use ryo_base::{Diagnostic, FileId, SourceDb, Span, sort_diagnostics};
use ryo_sema::decl::{Answers, Declared, LibraryDefect, OpenName, declare};
use ryo_sema::hir::{DefKind, HirError, Mention, Program, ProgramBuilder};
use ryo_sema::names::{Candidate, Input, Item, Names, resolve};
use ryo_sema::package::{MemoryLayer, Package, PackageFiles, load};
use ryo_sema::ty::{
    ColumnKind, Contents, DefId, Id, IdMap, Invariant, Kind, SiteId, TableKey, Ty, Types, Via,
};
use ryo_sig::Library;
use std::fmt::Write as _;

/// The manifests of the library of these tests. They have every form of a
/// type entry.
pub const MANIFESTS: &[(&str, &str)] = &[
    (
        "core/base.sig",
        "prelude base

/// Any error.
type Error
    kind data
    builtin

/// A failure of the program.
type Fault
    kind handle
    builtin

/// The hash of a password.
type Password
    kind data noencode
    native std_base_password

/// A place.
type Path
    kind data
    native std_base_path

/// A connection.
type Socket<In, Out>
    kind handle
    native std_base_socket

/// A setting.
type Mapper
    kind function
    native std_base_mapper

/// Money.
type Money { cents: int }

/// A part of a list.
type Page<T> { items: [T], next: str? }

/// A name.
type Label = str

/// A day of the week.
enum Weekday { monday, tuesday }

/// Nothing is there.
error NotFound(what: str = \"\") -> 404

/// The number of characters.
fn len(s: str) -> int
    effects none
    errors none
    native std_base_len

/// The number of items.
fn count<T>(xs: [T]) -> int
    effects none
    errors none
    native std_base_count
",
    ),
    (
        "core/random.sig",
        "module std.random

/// Any number of a range.
fn int(from: int, to: int) -> int
    effects none
    errors none
    native std_random_int
",
    ),
];

/// Files, a library and a prelude.
#[derive(Debug, Clone)]
pub struct World {
    files: Vec<(String, String)>,
    prelude: Vec<(String, String)>,
    manifests: Vec<(String, String)>,
    is_real: bool,
}

fn owned(all: &[(&str, &str)]) -> Vec<(String, String)> {
    let all = all.iter();
    all.map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
        .collect()
}

impl World {
    /// A program of these files, over the library of these tests and an empty
    /// prelude.
    pub fn new(files: &[(&str, &str)]) -> World {
        World {
            files: owned(files),
            prelude: Vec::new(),
            manifests: owned(MANIFESTS),
            is_real: false,
        }
    }

    pub fn prelude(mut self, files: &[(&str, &str)]) -> World {
        self.prelude = owned(files);
        self
    }

    pub fn manifests(mut self, manifests: &[(&str, &str)]) -> World {
        self.manifests = owned(manifests);
        self
    }

    /// Takes the library as it is built.
    pub fn over_std(mut self) -> World {
        self.is_real = true;
        self
    }

    pub fn solve(&self) -> Solved {
        self.try_solve().expect("the library has no mistake")
    }

    pub fn try_solve(&self) -> Result<Solved, LibraryDefect> {
        let mut sources = SourceDb::new();
        let mut marks = Vec::new();
        let mut read = |files: &[(String, String)], prefix: &str| {
            let mut clean = MemoryLayer::new();
            for (path, text) in files {
                let mut parts = text.split('^');
                let mut without = parts.next().unwrap_or_default().to_owned();
                for part in parts {
                    marks.push((format!("{prefix}{path}"), without.len() as u32));
                    without.push_str(part);
                }
                clean.insert(path, without);
            }
            load(&clean, &[], prefix, &mut sources).expect("files in memory can be read")
        };
        let prelude = read(&self.prelude, "std/prelude/");
        let files = read(&self.files, "");
        let package = Package {
            name: "app".to_owned(),
            edition: "2026".to_owned(),
            without_modules: Vec::new(),
            dependencies: Vec::new(),
            dependencies_complete: true,
        };
        let manifests = self.manifests.iter().map(|(a, b)| (a.as_str(), b.as_str()));
        let own = Library::parse(manifests).expect("the manifests are right");
        let packages = [(&package, &files)];
        let input = Input {
            packages: &packages,
            prelude: &prelude,
            library: if self.is_real {
                ryo_sig::std_library().expect("the library is right")
            } else {
                &own
            },
        };
        let resolved = resolve(&input, &mut sources);
        let Declared {
            program,
            answers,
            diagnostics,
        } = declare(&input, &sources, resolved.program, &resolved.names)?;
        let marks = marks.into_iter();
        let marks = marks.map(|(file, at)| (sources.find(&file).expect("it was loaded"), at));
        Ok(Solved {
            marks: marks.collect(),
            sources,
            names: resolved.names,
            program,
            answers,
            diagnostics,
            earlier: resolved.diagnostics,
            files: vec![prelude, files],
        })
    }
}

/// What came out.
#[derive(Debug)]
pub struct Solved {
    pub marks: Vec<(FileId, u32)>,
    pub sources: SourceDb,
    pub names: Names,
    pub program: ProgramBuilder,
    pub answers: Answers,
    pub diagnostics: Vec<Diagnostic>,
    /// What name resolution reported.
    pub earlier: Vec<Diagnostic>,
    /// Those of the prelude and those of the program.
    pub files: Vec<PackageFiles>,
}

impl Solved {
    pub fn types(&self) -> &Types {
        self.program.types()
    }

    pub fn place(&self, file: FileId, at: u32) -> String {
        let source = self.sources.file(file);
        let before = &source.text()[..at as usize];
        let start = before.rfind('\n').map_or(0, |end| end + 1);
        let line = before.matches('\n').count() + 1;
        format!("{}:{line}:{}", source.name(), before.len() - start + 1)
    }

    pub fn text(&self, span: Span) -> &str {
        &self.sources.file(span.file).text()[span.start() as usize..span.end() as usize]
    }

    /// The reports of this task, as `rule at text`.
    pub fn reports(&self) -> Vec<String> {
        let all = self.diagnostics.iter();
        all.map(|one| format!("{} at `{}`", one.rule(), self.text(one.span())))
            .collect()
    }

    /// The reports of this task, as `file:line:column rule`.
    pub fn placed(&self) -> Vec<String> {
        let show = |one: &Diagnostic| {
            let span = one.span();
            format!("{} {}", self.place(span.file, span.start()), one.rule())
        };
        self.diagnostics.iter().map(show).collect()
    }

    /// Every diagnostic of all steps, with its message.
    pub fn all_reports(&self) -> Vec<String> {
        let parsed = self.files.iter().flat_map(PackageFiles::diagnostics);
        let mut all: Vec<Diagnostic> = parsed.cloned().collect();
        all.extend_from_slice(&self.earlier);
        all.extend_from_slice(&self.diagnostics);
        sort_diagnostics(&mut all, &self.sources);
        let show = |one: &Diagnostic| {
            let span = one.span();
            let mut text = format!(
                "{} {}: {}",
                self.place(span.file, span.start()),
                one.rule(),
                one.message()
            );
            for related in one.related() {
                let at = self.place(related.span.file, related.span.start());
                let _ = write!(text, "; {at} {}", related.message);
            }
            text
        };
        all.iter().map(show).collect()
    }

    /// The definition with a path; the name of the package is left out.
    pub fn def(&self, path: &str) -> DefId {
        let types = self.types();
        let mut all = (0..types.def_count()).map(DefId::new);
        all.find(|&def| {
            let own = types.path(def);
            own.strip_prefix("app.").unwrap_or(own) == path
        })
        .unwrap_or_else(|| panic!("nothing is called {path}"))
    }

    /// A declared type without arguments.
    pub fn ty(&mut self, path: &str) -> Ty {
        let def = self.def(path);
        self.program.types_mut().declared(def, &[])
    }

    pub fn show(&self, ty: Ty) -> String {
        self.types().show(ty).to_string().replace("app.", "")
    }

    /// The contents of a declared type.
    pub fn contents(&self, path: &str) -> String {
        self.contents_of(self.def(path))
    }

    pub fn contents_of(&self, def: DefId) -> String {
        let types = self.types();
        let text = |name| types.text(name);
        let lines = |invariants: &[Invariant]| -> String {
            let all = invariants.iter();
            all.map(|one| format!(" require {:?}", one.message))
                .collect()
        };
        match types.contents(def).expect("it has contents") {
            Contents::Alias(ty) => self.show(*ty),
            Contents::Record(record) => {
                format!("{}{}", self.show(record.fields), lines(&record.invariants))
            }
            Contents::Enum(cases) => {
                let all = cases
                    .iter()
                    .map(|case| format!("{} {}", text(case.name), self.show(case.payload)));
                all.collect::<Vec<_>>().join(" | ")
            }
            Contents::Error(error) => format!("{} -> {}", self.show(error.fields), error.status),
            Contents::Opaque(opaque) => {
                let encoded = match opaque.kind {
                    Kind::Data if !opaque.encodable => " noencode",
                    _ => "",
                };
                let fields = opaque
                    .fields
                    .map(|fields| format!(" {}", self.show(fields)));
                format!("{:?}{encoded}{}", opaque.kind, fields.unwrap_or_default())
            }
            Contents::Table(table) => {
                let mut out = String::new();
                if let Some(name) = table.stored_name {
                    let _ = write!(out, "as {:?} ", text(name));
                }
                for column in &table.columns {
                    let _ = write!(out, "{}: {}", text(column.name), self.show(column.ty));
                    if let ColumnKind::ToOne { target, cascade } = column.kind {
                        let _ = write!(out, " to {}", self.path(target));
                        out += if cascade { " cascade" } else { "" };
                    }
                    if let Some(name) = column.stored_name {
                        let _ = write!(out, " as {:?}", text(name));
                    }
                    out += if column.unique { " unique" } else { "" };
                    out += if column.default.is_some() { " =" } else { "" };
                    out += ", ";
                }
                for many in &table.many {
                    let _ = write!(out, "{}: [{}]", text(many.name), self.path(many.target));
                    let _ = match many.via {
                        Via::Field(field) => write!(out, " via {}, ", text(field)),
                        Via::Table { table, near, far } => write!(
                            out,
                            " via {}.{} and {}, ",
                            self.path(table),
                            text(near),
                            text(far)
                        ),
                    };
                }
                if let TableKey::Column(n) = table.key {
                    let _ = write!(out, "key {n}, ");
                }
                for (what, lists) in [("index", &table.indexes), ("unique", &table.uniques)] {
                    lists.iter().for_each(|list| {
                        let _ = write!(out, "{what} {list:?}, ");
                    });
                }
                for policy in &table.policies {
                    let _ = write!(out, "policy {:?}, ", policy.action);
                }
                out.trim_end_matches(", ").to_owned() + &lines(&table.invariants)
            }
        }
    }

    pub fn path(&self, def: DefId) -> &str {
        let path = self.types().path(def);
        path.strip_prefix("app.").unwrap_or(path)
    }

    /// The type that is written behind each mark, with the names in it.
    pub fn written(&self) -> Vec<String> {
        let marks = self.marks.iter();
        marks
            .map(|&(file, at)| match self.answers.written(file, at) {
                Some(written) => self.show(written.ty.ty),
                None => "none".to_owned(),
            })
            .collect()
    }

    /// What the open names behind the marks mean.
    pub fn opened(&self) -> Vec<String> {
        let types = self.types();
        let marks = self.marks.iter();
        marks
            .map(|&(file, at)| match self.answers.open_name(file, at) {
                None => "none".to_owned(),
                Some(OpenName::Field(name)) => format!("field {}", types.text(*name)),
                Some(OpenName::Item(item)) => self.item(*item),
                Some(OpenName::Called {
                    field,
                    item,
                    functions,
                }) => {
                    let mut all = Vec::new();
                    all.extend(field.map(|name| format!("field {}", types.text(name))));
                    all.extend(item.map(|item| self.item(item)));
                    all.extend(functions.iter().map(|one| match *one {
                        Candidate::Functions(set) => self.item(Item::Functions(set)),
                        Candidate::Let(def) => format!("let {}", self.path(def)),
                        Candidate::Library(set) => self.item(Item::LibraryFunctions(set)),
                    }));
                    format!("call {}", all.join(", "))
                }
            })
            .collect()
    }

    fn item(&self, item: Item) -> String {
        match item {
            Item::Def(def) => self.path(def).to_owned(),
            Item::Functions(set) => {
                let all = self.names.functions_in(set).iter();
                let all: Vec<_> = all.map(|&def| self.path(def)).collect();
                format!("fn {}", all.join(" "))
            }
            Item::LibraryFunctions(set) => {
                let all = self.names.entries_in(set).iter();
                let all: Vec<_> = all.map(|one| self.types().text(one.name)).collect();
                format!("library {}", all.join(" "))
            }
            Item::Module(id) => {
                format!("module {}", self.program.program().modules()[id].path)
            }
            Item::Context(_) => "context".to_owned(),
            Item::Error => "error".to_owned(),
            other => format!("{other:?}"),
        }
    }

    /// The sites of the program, as `owner.what at text`.
    pub fn sites(&self) -> Vec<String> {
        let types = self.types();
        let sites = self.program.program().sites().iter();
        let own = sites.filter_map(|(id, site)| {
            let label = types.label(id).strip_prefix("app.")?;
            Some(format!("{label} at `{}`", self.text(site.span)))
        });
        own.collect()
    }

    /// The names in the header of a definition.
    pub fn mentions(&self, path: &str) -> Vec<String> {
        let def = self.program.program().def(self.def(path));
        def.mentions.iter().map(|one| self.mention(one)).collect()
    }

    pub fn mention(&self, mention: &Mention) -> String {
        match mention {
            Mention::Type(ty) => format!("{} is {}", self.text(ty.span), self.show(ty.ty)),
            Mention::Field { of, name } => {
                format!("{} of {}", self.text(name.span), self.show(*of))
            }
            Mention::Client { span, .. } => self.text(*span).to_owned(),
        }
    }

    /// Everything that is known, as text without ids.
    pub fn dump(&self) -> String {
        let types = self.types();
        let mut out = String::new();
        let program = self.program.program();
        for (def, own) in program.defs().iter() {
            let _ = write!(out, "{}", types.path(def));
            if types.contents(def).is_some() {
                let _ = write!(out, " {}", self.contents_of(def));
            }
            if self.answers.is_incomplete(def) {
                out += " incomplete";
            }
            out += "\n";
            for one in &own.mentions {
                let _ = writeln!(out, "  {}", self.mention(one));
            }
            if let DefKind::Type(decl)
            | DefKind::Enum(decl)
            | DefKind::Error(decl)
            | DefKind::Table(decl)
            | DefKind::Opaque(decl) = &own.kind
            {
                for part in &decl.parts {
                    let ty = part.ty.map(|ty| self.show(ty.ty));
                    let at = self.text(part.span);
                    let _ = writeln!(out, "  {:?} `{at}` {}", part.kind, ty.unwrap_or_default());
                }
            }
        }
        for line in self.sites().into_iter().chain(self.all_reports()) {
            out += &line;
            out += "\n";
        }
        out
    }

    /// What does not hold and has to for every program: what the verifier
    /// says of it beside what later tasks add, the order of the sites, and
    /// that no mistake is reported twice.
    pub fn broken(self) -> Vec<String> {
        let mut broken = Vec::new();
        let mut seen = std::collections::BTreeSet::new();
        for one in &self.diagnostics {
            let at = (one.span().file, one.span().start(), one.rule().to_owned());
            if !seen.insert(at) {
                broken.push(format!("twice: {} at {:?}", one.rule(), one.span()));
            }
        }
        let own = self.program.program().sites().iter();
        let order: Vec<_> = own
            .map(|(_, site)| (site.owner, site.span.start()))
            .collect();
        if !order.windows(2).all(|two| two[0] < two[1]) {
            broken.push("the sites are not in order".to_owned());
        }
        for (site, own) in self.program.program().sites().iter() {
            let found = self.answers.site(own.owner, own.span.start());
            if found != Some(site) {
                broken.push(format!("{} is not found", self.types().label(site)));
            }
        }
        let members: IdMap<DefId, ()> = self
            .names
            .declarations()
            .filter(|one| self.is_member(one.def))
            .map(|one| (one.def, ()))
            .collect();
        let program: Program = self.program.finish_unchecked();
        let errors = program.verify().err().unwrap_or_default();
        for error in errors {
            let is_due = match &error {
                HirError::BodyMissing { .. } | HirError::UnknownImport { .. } => true,
                HirError::WrongParent(def) => members.contains(*def),
                _ => false,
            };
            if !is_due {
                broken.push(format!("{error:?}"));
            }
        }
        broken
    }

    fn is_member(&self, def: DefId) -> bool {
        let own = self.program.program().def(def);
        matches!(own.parent, ryo_sema::hir::Parent::Def(_))
    }

    pub fn site_at(&self, owner: &str, mark: usize) -> Option<SiteId> {
        self.answers.site(self.def(owner), self.marks[mark].1)
    }
}

/// The program of one file.
pub fn solve(text: &str) -> Solved {
    World::new(&[("main.ryo", text)]).solve()
}

/// Checks the reports about a file: a rule for each mark, in order, and no
/// other of any step.
#[track_caller]
pub fn refused(text: &str, rules: &[&str]) -> Solved {
    let solved = solve(text);
    let marks = solved.marks.iter();
    let marks = marks.map(|&(file, at)| solved.place(file, at));
    assert_eq!(solved.marks.len(), rules.len(), "a rule for each mark");
    let wanted: Vec<String> = marks
        .zip(rules)
        .map(|(place, rule)| format!("{place} {rule}"))
        .collect();
    let said = solved.all_reports();
    let given: Vec<&str> = said
        .iter()
        .map(|one| one.split_once(": ").map_or(one.as_str(), |one| one.0))
        .collect();
    assert_eq!(given, wanted, "{said:#?}");
    assert_eq!(solve(text).broken(), [""; 0]);
    solved
}

/// Checks that nothing is wrong with a file, and gives what came out.
#[track_caller]
pub fn accepted(text: &str) -> Solved {
    let solved = solve(text);
    assert_eq!(solved.all_reports(), [""; 0]);
    assert_eq!(solve(text).broken(), [""; 0]);
    solved
}
