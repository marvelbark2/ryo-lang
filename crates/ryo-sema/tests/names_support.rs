//! What the tests of names share: packages in memory, a small library, and
//! the results as text.
//!
//! In a source, `^` stands before each name that a test asks about. It is
//! taken out before anything reads the source.

#![forbid(unsafe_code)]
#![allow(dead_code, reason = "each test program uses a part of it")]

use ryo_base::{Diagnostic, FileId, SourceDb, Span, codes};
use ryo_sema::hir::{HirError, Parent, Program};
use ryo_sema::names::{
    Called, Candidate, FileNames, Inner, Input, Item, Outer, Resolution, Resolved, resolve,
};
use ryo_sema::package::{
    Dependency, FileLayer, MemoryLayer, Package, PackageFiles, ParsedFile, load,
};
use ryo_sema::ty::EntryRef;
use ryo_sig::Library;
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::tree::{GreenTree, SyntaxNode, WalkEvent};
use std::collections::{BTreeMap, BTreeSet};
use std::ops::Range;

/// The manifests of the library of these tests.
pub const MANIFESTS: &[(&str, &str)] = &[
    (
        "core/base.sig",
        "prelude base

/// A sum of money.
type Money { cents: int }

/// A part of a list.
type Page<T> { rows: [T] }

/// Whether the reading worked.
type Mode = strict | loose

/// The time now.
fn now() -> time
    effects time
    errors none
    native std_base_now

/// The number of characters.
fn len(s: str) -> int
    effects none
    errors none
    prelude

/// The number of items.
fn len<T>(xs: [T]) -> int
    effects none
    errors none
    prelude

/// The items as one text.
fn join<T>(xs: [T], by: str = \", \") -> str
    effects none
    errors none
    prelude

/// Money as text.
fn show(m: Money) -> str
    effects none
    errors none
    prelude

/// A day from its parts.
fn date(year: int, month: int, day: int) -> date
    effects none
    errors none
    native std_base_date

/// The day of a time.
fn date(t: time) -> date
    effects none
    errors none
    native std_base_date_of

/// The year.
fn year(d: date) -> int
    effects none
    errors none
    marks member
    native std_base_year

/// Runs a test with other contexts.
fn with_context<T>(...context, f: () -> T) -> T
    effects none
    errors none
    native std_base_with_context

/// Reads money.
fn Money.read(s: str) -> Money
    effects none
    errors none
    native std_base_money
",
    ),
    (
        "app/log.sig",
        "module std.log

/// Writes a line.
fn info(message: str) -> void
    effects none
    errors none
    native std_log_info

/// Writes a line about a failure.
fn oops(message: str) -> void
    effects none
    errors none
    prelude
",
    ),
    (
        "core/random.sig",
        "module std.random

/// A number between two others.
fn int(lo: int, hi: int) -> int
    effects time
    errors none
    native std_random_int

/// Nobody can guess it.
fn token(bytes: int = 32) -> str
    effects time
    errors none
    native std_random_token
",
    ),
];

/// The files of the prelude of these tests.
pub const PRELUDE: &[(&str, &str)] = &[
    (
        "text.ryo",
        "pub fn len(s: str) -> int { 0 }
pub fn len<A>(xs: [A]) -> int { helper(xs) }
fn helper<T>(xs: [T]) -> int { 0 }
",
    ),
    ("money.ryo", "pub fn show(m: Money) -> str { \"\" }\n"),
    (
        "log/oops.ryo",
        "pub fn oops(message: str) -> void { log.info(message) }\n",
    ),
];

/// A package of a test.
#[derive(Debug, Clone)]
struct Source {
    package: Package,
    /// The line of `ryo.toml` with the name of each dependency.
    keys: Vec<(String, Option<usize>)>,
    files: BTreeMap<String, String>,
    /// The files in which a `?` stands for a byte that is no text.
    damaged: Vec<String>,
}

/// Packages, a library and a prelude.
#[derive(Debug, Clone)]
pub struct World {
    packages: Vec<Source>,
    prelude: BTreeMap<String, String>,
    manifests: Vec<(String, String)>,
    /// How a layer orders its list: as sorted if it is zero.
    pub shuffle: u64,
}

/// A layer that lists its files in an order of its own.
struct Shuffled(MemoryLayer, u64);

impl FileLayer for Shuffled {
    fn list(&self, enter: &mut dyn FnMut(&str) -> bool) -> std::io::Result<Vec<String>> {
        let mut all = self.0.list(enter)?;
        let mut state = self.1;
        for at in (1..all.len()).rev().filter(|_| self.1 != 0) {
            // A step of a linear congruential generator is random enough.
            state = state.wrapping_mul(0x5851_F42D_4C95_7F2D).wrapping_add(11);
            all.swap(at, (state >> 33) as usize % (at + 1));
        }
        Ok(all)
    }

    fn read(&self, path: &str) -> std::io::Result<Vec<u8>> {
        self.0.read(path)
    }
}

impl Default for World {
    fn default() -> World {
        World::new()
    }
}

impl World {
    /// One package without files, with the library and the prelude of these
    /// tests.
    pub fn new() -> World {
        let owned = |all: &[(&str, &str)]| -> Vec<(String, String)> {
            let all = all.iter();
            all.map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
                .collect()
        };
        World {
            packages: Vec::new(),
            prelude: owned(PRELUDE).into_iter().collect(),
            manifests: owned(MANIFESTS),
            shuffle: 0,
        }
        .package("app")
    }

    /// Begins another package; what follows is about it.
    pub fn package(mut self, name: &str) -> World {
        self.packages.push(Source {
            package: Package {
                name: name.to_owned(),
                edition: "2026".to_owned(),
                without_modules: Vec::new(),
                dependencies: Vec::new(),
                dependencies_complete: true,
            },
            keys: Vec::new(),
            files: BTreeMap::new(),
            damaged: Vec::new(),
        });
        self
    }

    fn last(&mut self) -> &mut Source {
        self.packages.last_mut().expect("there is one")
    }

    pub fn file(mut self, path: &str, text: &str) -> World {
        self.last().files.insert(path.to_owned(), text.to_owned());
        self
    }

    /// A file in which every `?` is a byte that is no text.
    pub fn file_with_bad_bytes(mut self, path: &str, text: &str) -> World {
        self.last().damaged.push(path.to_owned());
        self.file(path, text)
    }

    pub fn files(mut self, files: &[(&str, &str)]) -> World {
        for (path, text) in files {
            self = self.file(path, text);
        }
        self
    }

    /// A dependency, by its place among the packages; `None` if it could not
    /// be loaded.
    pub fn needs(mut self, name: &str, package: Option<usize>) -> World {
        self.last().keys.push((name.to_owned(), package));
        self
    }

    /// Says that not every dependency could be read.
    pub fn incomplete(mut self) -> World {
        self.last().package.dependencies_complete = false;
        self
    }

    pub fn prelude(mut self, files: &[(&str, &str)]) -> World {
        let files = files.iter();
        self.prelude = files
            .map(|(a, b)| ((*a).to_owned(), (*b).to_owned()))
            .collect();
        self
    }

    pub fn without_manifests(mut self) -> World {
        self.manifests.clear();
        self
    }

    /// Puts a manifest in, in place of the one with its name.
    pub fn manifest(mut self, file: &str, text: &str) -> World {
        self.manifests.retain(|one| one.0 != file);
        self.manifests.push((file.to_owned(), text.to_owned()));
        self
    }

    /// Loads and resolves everything, and checks what holds for any program.
    pub fn solve(&self) -> Solved {
        let solved = self.solve_anyhow();
        assert_eq!(solved.broken(), [""; 0]);
        solved
    }

    /// Loads and resolves everything.
    pub fn solve_anyhow(&self) -> Solved {
        self.solve_times(1)
    }

    /// Loads everything once and resolves it so many times, the last of which
    /// is what comes out.
    pub fn solve_times(&self, times: usize) -> Solved {
        let mut sources = SourceDb::new();
        let mut marks = Vec::new();
        let mut read = |files: &BTreeMap<String, String>, prefix: &str, damaged: &[String]| {
            let mut clean = MemoryLayer::new();
            for (path, text) in files {
                let mut parts = text.split('^');
                let mut without = parts.next().unwrap_or_default().to_owned();
                for part in parts {
                    marks.push((format!("{prefix}{path}"), without.len() as u32));
                    without.push_str(part);
                }
                let mut bytes = without.into_bytes();
                if damaged.contains(path) {
                    let bad = bytes.iter_mut().filter(|one| **one == b'?');
                    bad.for_each(|one| *one = 0xFF);
                }
                clean.insert(path, bytes);
            }
            let layer = Shuffled(clean, self.shuffle);
            load(&layer, &[], prefix, &mut sources).expect("files in memory can be read")
        };
        let prelude = read(&self.prelude, "std/prelude/", &[]);
        let mut packages = Vec::new();
        for (n, one) in self.packages.iter().enumerate() {
            let prefix = match n {
                0 => String::new(),
                _ => format!("deps/{}/", one.package.name),
            };
            packages.push((one.package.clone(), read(&one.files, &prefix, &one.damaged)));
        }
        for (n, (one, (package, _))) in self.packages.iter().zip(&mut packages).enumerate() {
            let text: String = one.keys.iter().map(|key| format!("{}\n", key.0)).collect();
            let toml = sources
                .add(format!("{n}/ryo.toml"), text)
                .expect("it is small");
            let mut at = 0;
            for (name, package_at) in &one.keys {
                let end = at + name.len() as u32;
                package.dependencies.push(Dependency {
                    name: name.clone(),
                    key: Span::new(toml, ryo_base::TextRange::new(at, end)),
                    package: *package_at,
                });
                at = end + 1;
            }
        }
        let manifests = self.manifests.iter().map(|(a, b)| (a.as_str(), b.as_str()));
        let library = Library::parse(manifests).expect("the manifests are right");
        let input: Vec<_> = packages.iter().map(|(a, b)| (a, b)).collect();
        let input = Input {
            packages: &input,
            prelude: &prelude,
            library: &library,
        };
        let mut resolved = resolve(&input, &mut sources);
        for _ in 1..times {
            resolved = resolve(&input, &mut sources);
        }
        let mut files = vec![prelude];
        files.extend(packages.into_iter().map(|one| one.1));
        let marks = marks.into_iter();
        let marks = marks.map(|(file, at)| (sources.find(&file).expect("it was loaded"), at));
        let marks = marks.collect();
        Solved {
            marks,
            sources,
            resolved,
            files,
        }
    }
}

/// What came out.
#[derive(Debug)]
pub struct Solved {
    marks: Vec<(FileId, u32)>,
    pub sources: SourceDb,
    pub resolved: Resolved,
    /// Those of the prelude, and then those of the packages.
    pub files: Vec<PackageFiles>,
}

impl Solved {
    pub fn program(&self) -> &Program {
        self.resolved.program.program()
    }

    fn place(&self, file: FileId, at: u32) -> String {
        format!("{}:{}", self.sources.file(file).name(), self.line(file, at))
    }

    /// Line and column, both from 1.
    fn line(&self, file: FileId, at: u32) -> String {
        let before = &self.sources.file(file).text()[..at as usize];
        let start = before.rfind('\n').map_or(0, |end| end + 1);
        let line = before.matches('\n').count() + 1;
        format!("{line}:{}", before.len() - start + 1)
    }

    /// The reports, as `file:line:column rule`.
    pub fn reports(&self) -> Vec<String> {
        let all = self.resolved.diagnostics.iter();
        all.map(|one| {
            let span = one.span();
            let place = self.place(span.file, span.range.start());
            format!("{place} {}", one.rule())
        })
        .collect()
    }

    /// Every diagnostic, those of the parser included, with its message.
    pub fn all_reports(&self) -> Vec<String> {
        let parsed = self.files.iter().flat_map(PackageFiles::diagnostics);
        let show = |one: &Diagnostic| {
            let span = one.span();
            let place = self.place(span.file, span.range.start());
            format!("{place} {}: {}", one.rule(), one.message())
        };
        parsed.chain(&self.resolved.diagnostics).map(show).collect()
    }

    /// The places of the marks.
    pub fn marked(&self) -> Vec<String> {
        let marks = self.marks.iter();
        marks.map(|&(file, at)| self.place(file, at)).collect()
    }

    /// What the names behind the marks stand for.
    pub fn meanings(&self) -> Vec<String> {
        let marks = self.marks.iter();
        marks
            .map(|&(file, at)| {
                let names = self.resolved.names.file(file).expect("it is resolved");
                match names.at(at) {
                    Some(found) => self.show(names, found),
                    None => "open".to_owned(),
                }
            })
            .collect()
    }

    pub fn show(&self, names: &FileNames, found: Resolution) -> String {
        match found {
            Resolution::Binding(id) => {
                let binding = names.binding(id);
                let place = self.line(names.file(), binding.at);
                let binder = format!("{:?}", binding.binder).to_lowercase();
                let name = self.program().types.text(binding.name);
                format!("{binder} {name} {place}")
            }
            Resolution::TypeParam { owner, index } => {
                format!("type parameter {index} of {}", self.path(owner))
            }
            Resolution::OwnField(name) => format!("field {}", self.program().types.text(name)),
            Resolution::Item(item) => self.item(item),
            Resolution::Called(id) => self.called(names, names.called(id)),
        }
    }

    /// The path of a definition; without the name of the package if that is
    /// `app`, the first one of a test.
    pub fn path(&self, def: ryo_sema::ty::DefId) -> &str {
        let path = self.program().types.path(def);
        path.strip_prefix("app.").unwrap_or(path)
    }

    pub fn entry(&self, entry: EntryRef) -> String {
        let name = self.program().types.text(entry.name);
        let part = match entry.part {
            ryo_sema::ty::LibraryPart::Module(path) => path,
            ryo_sema::ty::LibraryPart::Prelude(label) => label,
        };
        let part = self.program().types.text(part);
        format!("{part}/{name}#{}", entry.overload)
    }

    pub fn item(&self, item: Item) -> String {
        let names = &self.resolved.names;
        let entries = |set| {
            let all = names.entries_in(set).iter().map(|&one| self.entry(one));
            all.collect::<Vec<_>>().join(" ")
        };
        match item {
            Item::Def(def) => self.path(def).to_owned(),
            Item::Context(ryo_sema::hir::ContextRef::Request) => "request".to_owned(),
            Item::Context(ryo_sema::hir::ContextRef::Def(def)) => {
                format!("context {}", self.path(def))
            }
            Item::Functions(set) => {
                let all = names.functions_in(set).iter().map(|&one| self.path(one));
                format!("fn {}", all.collect::<Vec<_>>().join(" "))
            }
            Item::LibraryFunctions(set) => format!("fn {}", entries(set)),
            Item::Module(module) => {
                format!("module `{}`", self.program().modules()[module].path)
            }
            Item::Package(package) => {
                let name = self.program().packages()[package].name;
                format!("package {}", self.program().types.text(name))
            }
            Item::LibraryModule(path) => format!("library {}", self.program().types.text(path)),
            Item::Std => "std".to_owned(),
            Item::Step(step) => format!("step {}", names.step(step)),
            Item::Builtin(word) => format!("type {}", word.text()),
            Item::BuiltinOrFunctions(word, set) => {
                format!("type {} or fn {}", word.text(), entries(set))
            }
            Item::Deferred => "Deferred".to_owned(),
            Item::Error => "error".to_owned(),
        }
    }

    fn called(&self, names: &FileNames, called: Called) -> String {
        let inner = called.inner.map(|inner| match inner {
            Inner::Binding(id) => self.show(names, Resolution::Binding(id)),
            Inner::OwnField(name) => self.show(names, Resolution::OwnField(name)),
            Inner::OtherBranch { at } => {
                let bound = names.at(at).expect("the variable is bound there");
                format!(
                    "another branch's {}",
                    self.show(names, bound).replace("let ", "")
                )
            }
        });
        let outer = match called.outer {
            Outer::Item(item) => vec![self.item(item)],
            Outer::Candidates(list) => {
                let all = names.candidates(list).iter();
                all.map(|&one| self.candidate(one)).collect()
            }
        };
        let all: Vec<String> = inner.into_iter().chain(outer).collect();
        format!("call {}", all.join(", "))
    }

    pub fn candidate(&self, candidate: Candidate) -> String {
        match candidate {
            Candidate::Functions(set) => self.item(Item::Functions(set)),
            Candidate::Let(def) => format!("let {}", self.path(def)),
            Candidate::Library(set) => self.item(Item::LibraryFunctions(set)),
        }
    }

    /// Everything that a program has, as text.
    pub fn dump(&self) -> String {
        let mut out = String::new();
        let types = &self.program().types;
        for at in 0..types.def_count() {
            let id = ryo_sema::ty::Id::new(at);
            let def = self.program().def(id);
            let place = self.place(def.span.file, def.span.range.start());
            out += &format!("def {} {place} {:?}\n", self.path(id), def.visibility);
        }
        for names in self.resolved.names.files() {
            for &(at, found) in names.entries() {
                out += &format!(
                    "{} {}\n",
                    self.place(names.file(), at),
                    self.show(names, found)
                );
            }
        }
        for body in &self.resolved.bodies {
            out += &format!(
                "{} is {}\n",
                self.entry(body.entry),
                self.path(body.function)
            );
        }
        for report in &self.resolved.diagnostics {
            out += &format!("{report:?}\n");
        }
        out
    }

    /// What does not hold and has to for every program, however wrong that
    /// is: the order of the definitions and of the entries, that no name is
    /// forgotten, and that no mistake is reported a second time.
    pub fn broken(&self) -> Vec<String> {
        let errors = self.order_errors();
        let mut broken: Vec<String> = errors.iter().map(|one| format!("{one:?}")).collect();
        broken.extend(self.report_errors());
        let resolved = self.resolved.names.files();
        let parsed: Vec<_> = self.files.iter().flat_map(PackageFiles::files).collect();
        assert_eq!(resolved.len(), parsed.len());
        for (names, parsed) in resolved.iter().zip(parsed) {
            assert_eq!(names.file(), parsed.file);
            let text = self.sources.file(parsed.file).text();
            let entries = names.entries();
            assert!(entries.windows(2).all(|two| two[0].0 < two[1].0));
            let mut at = 0;
            for token in &tokens(&parsed.tree) {
                let entry = entries.get(at).filter(|entry| entry.0 == token.start);
                at += usize::from(entry.is_some());
                let (is_right, what) = match entry {
                    Some(_) => (token.may_have_a_meaning(), "has a meaning"),
                    None => (token.may_be_open(), "is forgotten"),
                };
                if !is_right {
                    let from = text[..token.start as usize]
                        .rfind('\n')
                        .map_or(0, |at| at + 1);
                    let line = text[from..].lines().next().unwrap_or_default();
                    let word = &text[token.start as usize..token.end as usize];
                    let around = token.around.iter().flatten();
                    let around: Vec<_> = around.map(|one| format!("{one:?}")).collect();
                    broken.push(format!("{}: `{word}` {what}: {line}", around.join(" ")));
                }
            }
            assert_eq!(at, entries.len(), "an entry stands at no name");
        }
        broken
    }

    /// The declarations that say something else than the tree and the parser's
    /// reports about whether they could be read, the reports that say
    /// something twice, and those inside of a declaration in which the parser
    /// found a mistake.
    fn report_errors(&self) -> Vec<String> {
        let mut wrong = Vec::new();
        let mut seen = BTreeSet::new();
        let files = self.files.iter().flat_map(PackageFiles::files);
        let unparsed: BTreeMap<FileId, Vec<(u32, bool)>> =
            files.map(|one| (one.file, unparsed(one))).collect();
        for one in self.resolved.names.declarations() {
            // It stands in the last top-level declaration that begins before
            // it or with it.
            let start = self.program().def(one.def).span.range.start();
            let items = &unparsed[&one.file];
            let after = items.partition_point(|item| item.0 <= start);
            if items[after - 1].1 != one.unparsed {
                let place = self.place(one.file, start);
                let path = self.path(one.def);
                wrong.push(format!("`{path}` at {place} unparsed: {}", one.unparsed));
            }
        }
        for one in &self.resolved.diagnostics {
            let span = one.span();
            let start = span.range.start();
            let place = self.place(span.file, start);
            let shown = format!("{place} {}: {}", one.rule(), one.message());
            // What is wrong with a directory has no better place than the
            // beginning of a file, and is about no declaration.
            let of_directory = start == 0 && span.range.end() == 0;
            let items = unparsed.get(&span.file).filter(|_| !of_directory);
            let around = items.and_then(|items| {
                let after = items.partition_point(|one| one.0 <= start);
                items[..after].last()
            });
            if around.is_some_and(|one| one.1) {
                wrong.push(format!("in what did not parse: {shown}"));
            }
            if !seen.insert(shown.clone()) {
                wrong.push(format!("twice: {shown}"));
            }
        }
        wrong
    }

    /// What the program's own check says of the order of the definitions.
    fn order_errors(&self) -> Vec<HirError> {
        // It wants an open program of its own, for it takes it.
        let program = self.resolved.program.program().clone().reopen();
        let errors = program.finish_unchecked().verify().err();
        let mut errors = errors.unwrap_or_default();
        errors.retain(|one| {
            matches!(
                one,
                HirError::DefOrder { .. }
                    | HirError::ModuleOrder(_)
                    | HirError::WrongParent(_)
                    | HirError::WrongName(_)
            )
        });
        // Which kinds a group or a client can hold is asked of kinds, and
        // those are not there yet.
        errors.retain(|one| match one {
            HirError::WrongParent(def) => match self.program().def(*def).parent {
                Parent::Def(parent) => parent >= *def,
                _ => true,
            },
            _ => true,
        });
        errors
    }
}

/// Where each top-level declaration of a file begins, and whether the parser
/// found a mistake between that place and the next one's.
fn unparsed(file: &ParsedFile) -> Vec<(u32, bool)> {
    let mut items: Vec<(u32, bool)> = Vec::new();
    let (mut depth, mut errors, mut begins) = (0, 0, false);
    for event in SyntaxNode::new_root(file.tree.clone()).preorder() {
        match event {
            WalkEvent::Enter { kind, .. } => {
                begins |= depth == 1 && kind == SyntaxKind::ITEM;
                depth += 1;
                errors += u32::from(kind == SyntaxKind::ERROR);
            }
            WalkEvent::Token { range, .. } => {
                if std::mem::take(&mut begins) {
                    items.push((range.start(), false));
                }
                if let Some(last) = items.last_mut() {
                    last.1 |= errors > 0;
                }
            }
            WalkEvent::Leave { kind, .. } => {
                depth -= 1;
                errors -= u32::from(kind == SyntaxKind::ERROR);
            }
        }
    }
    for one in &file.diagnostics {
        // Bytes that are no text are found before anything is parsed.
        if one.code() != codes::SRC0001 {
            let start = one.span().range.start();
            let after = items.partition_point(|item| item.0 <= start);
            if let Some(last) = items[..after].last_mut() {
                last.1 = true;
            }
        }
    }
    items
}

/// A name in a tree, with what is around it.
struct Token {
    start: u32,
    end: u32,
    kind: SyntaxKind,
    /// The nodes around it, the innermost first, as far as a rule looks.
    around: [Option<SyntaxKind>; 4],
    /// Whether it stands in something that could not be read.
    in_error: bool,
    in_invariant: bool,
    /// The kinds of its neighbours in the innermost.
    before: Option<SyntaxKind>,
    after: Option<SyntaxKind>,
    /// Whether the innermost type or table takes fields from another.
    with_spread: bool,
    /// Whether that type or table has a field with this name itself.
    is_own_field: bool,
}

impl Token {
    /// Whether this name may be without an entry. This is the list of the
    /// documentation, read from the syntax alone; it knows nothing of how
    /// names are resolved.
    fn may_be_open(&self) -> bool {
        use SyntaxKind as K;
        let Some(parent) = self.around[0] else {
            return false;
        };
        let labels = self.after == Some(K::COLON);
        if self.in_error {
            return true;
        }
        let is_listed = match parent {
            // After a `.`: whether a module stands before it is not known
            // here.
            K::POSTFIX | K::PLACE | K::PRIMARY | K::ALT => {
                matches!(self.before, Some(K::DOT | K::QUESTION_DOT))
            }
            K::PROJ_ENTRY => self.before != Some(K::DOT_DOT_DOT),
            K::PROJECTION | K::TYPE_PROJ | K::TPROJ | K::INDEX_DECL | K::UNIQUE_DECL => true,
            K::REC_ENTRY | K::ARG | K::BIND_FIELD | K::FIELD_PAT => labels,
            K::REFINE_ARG => self.before.is_none(),
            K::FIELD | K::COLUMN | K::ATTRIBUTE | K::POLICY_DECL => self.before != Some(K::EQ),
            K::COLUMN_MOD => self.kind == K::LOWER,
            // Where it is declared.
            K::CASE | K::TYPE_PARAMS => true,
            K::PARAM => {
                let of_a_value = |one: &Option<K>| matches!(one, Some(K::CASE | K::ERROR_DECL));
                self.before.is_none() && self.around.iter().any(of_a_value)
            }
            K::LET_DECL
            | K::FN_DECL
            | K::TYPE_DECL
            | K::ENUM_DECL
            | K::ERROR_DECL
            | K::TABLE_DECL
            | K::CONTEXT_DECL
            | K::JOB_DECL
            | K::CLIENT_DECL
            | K::CLIENT_FN => self.before.is_some_and(|one| one.word_class().is_some()),
            _ => false,
        };
        is_listed || self.may_be_spread_field(parent)
    }

    /// Whether a spread may bring the field that this name in an invariant
    /// stands for: it is a value or the head of a path, and the type or table
    /// writes no such field itself.
    fn may_be_spread_field(&self, parent: SyntaxKind) -> bool {
        use SyntaxKind as K;
        let binds = matches!(
            parent,
            K::PARAM
                | K::LAMBDA_HEAD
                | K::LAMBDA_PARAM
                | K::BLOCK_PARAMS
                | K::PATTERN
                | K::ALT
                | K::LIST_PATS
                | K::REST
                | K::BIND_FIELD
                | K::FIELD_PAT
                | K::PAT_FIELDS
                | K::BINDING
        ) || (matches!(parent, K::LAMBDA | K::HANDLER)
            && self.after == Some(K::FAT_ARROW))
            || self
                .before
                .is_some_and(|one| matches!(one, K::LET_KW | K::VAR_KW | K::FOR_KW));
        let in_type = matches!(
            parent,
            K::NAMED_TYPE | K::LIST_TYPE | K::FN_TYPE | K::TYPE_ARGS | K::REFINEMENT
        ) || (matches!(parent, K::LET_STMT | K::VAR_STMT)
            && self.before == Some(K::COLON));
        self.with_spread
            && self.in_invariant
            && self.kind == K::LOWER
            && !(binds || in_type || self.is_own_field)
    }

    /// Whether it can have an entry at all.
    fn may_have_a_meaning(&self) -> bool {
        !self.in_error
    }
}

/// The names of a tree in the order of its text.
fn tokens(tree: &GreenTree) -> Vec<Token> {
    let root = SyntaxNode::new_root(tree.clone());
    let mut found: Vec<Token> = Vec::new();
    // Each open node with the kind of its last child, the last name in it if
    // that was its last child, and whether it has a spread.
    struct Open {
        kind: SyntaxKind,
        last: Option<SyntaxKind>,
        name: Option<usize>,
    }
    let mut open: Vec<Open> = Vec::new();
    let (mut errors, mut invariants) = (0, 0);
    // Each body that is open, with the number of names before it, whether it
    // has a spread, and the fields that it writes.
    let mut bodies: Vec<(usize, bool, Vec<Range<u32>>)> = Vec::new();
    let text = tree.text();
    let is_body = |kind| matches!(kind, SyntaxKind::RECORD_BODY | SyntaxKind::TABLE_DECL);
    let next = |open: &mut Vec<Open>, found: &mut Vec<Token>, kind| {
        if let Some(parent) = open.last_mut() {
            if let Some(name) = parent.name.take() {
                found[name].after = Some(kind);
            }
            parent.last = Some(kind);
        }
    };
    for event in root.preorder() {
        match event {
            WalkEvent::Enter { kind, .. } => {
                next(&mut open, &mut found, kind);
                if is_body(kind) {
                    bodies.push((found.len(), false, Vec::new()));
                }
                if kind == SyntaxKind::SPREAD
                    && let Some(body) = bodies.last_mut()
                {
                    body.1 = true;
                }
                errors += u32::from(kind == SyntaxKind::ERROR);
                invariants += u32::from(kind == SyntaxKind::INVARIANT);
                open.push(Open {
                    kind,
                    last: None,
                    name: None,
                });
            }
            WalkEvent::Token { kind, range, .. } => {
                let before = open.last().and_then(|one| one.last);
                next(&mut open, &mut found, kind);
                if matches!(kind, SyntaxKind::LOWER | SyntaxKind::UPPER) {
                    if let Some(parent) = open.last_mut() {
                        parent.name = Some(found.len());
                    }
                    let mut around = open.iter().rev().map(|one| one.kind);
                    found.push(Token {
                        start: range.start(),
                        end: range.end(),
                        kind,
                        around: std::array::from_fn(|_| around.next()),
                        in_error: errors > 0,
                        in_invariant: invariants > 0,
                        before,
                        after: None,
                        with_spread: false,
                        is_own_field: false,
                    });
                    let of = open.iter().rev().take(2).map(|one| one.kind);
                    let is_label = matches!(
                        of.collect::<Vec<_>>()[..],
                        [
                            SyntaxKind::FIELD | SyntaxKind::COLUMN,
                            SyntaxKind::RECORD_BODY | SyntaxKind::TABLE_DECL
                        ]
                    );
                    if let Some(body) = bodies.last_mut().filter(|_| is_label && before.is_none()) {
                        body.2.push(range.start()..range.end());
                    }
                }
            }
            WalkEvent::Leave { kind, .. } => {
                open.pop();
                errors -= u32::from(kind == SyntaxKind::ERROR);
                invariants -= u32::from(kind == SyntaxKind::INVARIANT);
                if is_body(kind)
                    && let Some((from, true, fields)) = bodies.pop()
                {
                    let word = |at: Range<u32>| &text[at.start as usize..at.end as usize];
                    let own: BTreeSet<&str> = fields.into_iter().map(word).collect();
                    for token in &mut found[from..] {
                        token.with_spread = true;
                        token.is_own_field = own.contains(word(token.start..token.end));
                    }
                }
            }
        }
    }
    found
}

/// Checks that a package has no mistake, and what its marked names mean.
#[track_caller]
pub fn means(files: &[(&str, &str)], expected: &[&str]) {
    let solved = World::new().files(files).solve();
    assert_eq!(solved.all_reports(), [""; 0]);
    assert_eq!(solved.meanings(), expected);
}

/// Checks that a package has a mistake at each mark and nowhere else, all
/// against one rule.
#[track_caller]
pub fn refused(rule: &str, files: &[(&str, &str)]) {
    let solved = World::new().files(files).solve();
    refused_in(rule, &solved);
}

/// Checks that a solved world has a mistake at each mark and nowhere else.
#[track_caller]
pub fn refused_in(rule: &str, solved: &Solved) {
    refused_in_spite_of(rule, solved, 0);
}

/// The same for sources in which the parser finds so many mistakes.
#[track_caller]
pub fn refused_in_spite_of(rule: &str, solved: &Solved, broken: usize) {
    let mut expected: Vec<String> = solved.marked();
    for one in &mut expected {
        *one = format!("{one} {rule}");
    }
    let mut found = solved.reports();
    found.sort();
    expected.sort();
    assert_eq!(found, expected, "{:#?}", solved.all_reports());
    let parsed = solved.files.iter().flat_map(PackageFiles::diagnostics);
    assert_eq!(parsed.count(), broken, "{:#?}", solved.all_reports());
}

/// The code of the warning, to be taken out where it is beside the point.
pub const HIDES: ryo_base::Code = codes::NAM0005;
