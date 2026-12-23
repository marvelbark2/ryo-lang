//! What every file declares: the definitions, the scopes, and the mistakes
//! that a declaration shows by itself.

use super::Input;
use super::flat::{At, Flat, declares};
use super::key::{First, Keys, Part};
use super::report::{self, Fixed};
use super::scope::{Decl, DeclAt, Dir, DirAt, FileAt, PackageScope, Scopes, is_function};
use super::standard::{Manifest, Standard};
use super::table::{Declaration, Item, PreludeBody};
use crate::hir::{ModuleFile, ModuleId, PackageId, Parent, ProgramBuilder, Visibility};
use crate::package::{PackageFiles, ParsedFile};
use crate::ty::{DefId, EntryRef, LibraryPart, Name, Types};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{Diagnostic, SourceDb, Span, Symbol, TextRange, codes};
use ryo_sig::Implementation;
use ryo_syntax::kinds::SyntaxKind;
use std::collections::hash_map::Entry;

/// A `use`, as written.
#[derive(Debug)]
pub(super) struct UseLine {
    pub(super) decl: DeclAt,
    /// The parts of its path. The last is missing if it could not be read.
    pub(super) path: Vec<Name>,
    /// Whether the path could be read, and what follows it.
    pub(super) whole: bool,
    /// The names in braces.
    pub(super) names: Option<Vec<Name>>,
}

/// What [`collect`] finds besides the scopes.
#[derive(Debug, Default)]
pub(super) struct Collected {
    pub(super) uses: Vec<UseLine>,
    pub(super) bodies: Vec<PreludeBody>,
    pub(super) diagnostics: Vec<Diagnostic>,
}

/// Where the declarations of a file go.
#[derive(Clone, Copy)]
enum Home {
    Module(ModuleId),
    /// The prelude itself.
    Prelude,
    /// A module of the library, by its path.
    Library(Symbol),
}

/// Reads the declarations of every file, in the order in which the
/// definitions of a program stand: the prelude's, and then the packages'.
pub(super) fn collect(
    input: &Input<'_>,
    scopes: &mut Scopes,
    manifest: &Manifest<'_>,
    program: &mut ProgramBuilder,
    sources: &SourceDb,
) -> Collected {
    let mut found = Collected::default();
    let mut walk = Walk {
        input,
        scopes,
        program,
        sources,
        found: &mut found,
        flat: Flat::default(),
        entries: Entries::new(manifest),
        client: FxHashMap::default(),
    };
    walk.prelude();
    for at in 0..input.packages.len() {
        walk.package(at);
    }
    scopes.make_sets();
    found
}

struct Walk<'a, 'b> {
    input: &'a Input<'a>,
    scopes: &'a mut Scopes,
    program: &'a mut ProgramBuilder,
    sources: &'a SourceDb,
    found: &'a mut Collected,
    flat: Flat,
    entries: Entries<'b>,
    /// The functions of the last client, whose declarations follow it.
    client: FxHashMap<Symbol, Span>,
}

/// What a file is read for.
#[derive(Clone, Copy)]
struct Place {
    file: FileAt,
    home: Home,
    /// Whether the parser found a mistake in the top-level declaration that
    /// is being read.
    unparsed: bool,
}

/// A top-level declaration of a file.
struct TopLevel {
    item: At,
    /// Where it begins. It reaches to the next one: what the parser finds
    /// between the two belongs to it.
    start: u32,
    unparsed: bool,
}

impl<'a> Walk<'a, '_> {
    fn prelude(&mut self) {
        let files = self.input.prelude;
        let root = self.dirs(files, 0, &mut |walk, directory| {
            if directory.is_empty() {
                return Item::Std;
            }
            Item::LibraryModule(walk.program.name(&format!("std.{directory}")))
        });
        self.scopes.packages.push(PackageScope {
            root,
            dependencies: FxHashMap::default(),
            complete: true,
            unread: FxHashSet::default(),
        });
        for (at, directory) in files.directories().iter().enumerate() {
            let home = match self.scopes.dirs[root + at].item {
                Item::LibraryModule(path) => Home::Library(path),
                _ => Home::Prelude,
            };
            if let Home::Library(path) = home {
                self.scopes.prelude.insert(path, root + at);
            }
            for file in &directory.files {
                self.file(file, root + at, home);
            }
        }
        let bodies = self.entries.taken.iter();
        let bodies = bodies.map(|(&entry, &(function, _))| PreludeBody { entry, function });
        self.found.bodies = bodies.collect();
        self.found.bodies.sort_unstable_by_key(|one| one.function);
    }

    fn package(&mut self, at: usize) {
        let (package, files) = self.input.packages[at];
        let id = self.program.package(&package.name, &package.edition);
        let mut modules: Vec<Option<ModuleId>> = Vec::new();
        for directory in files.directories() {
            let of = directory.files.iter().map(|file| ModuleFile {
                file: file.file,
                name: file.name.clone(),
            });
            let of = of.collect();
            let module = directory.is_module();
            modules.push(module.then(|| self.program.module(id, &directory.path, of)));
        }
        let first = self.scopes.dirs.len();
        let mut next = 0;
        let root = self.dirs(files, at + 1, &mut |_, _| {
            next += 1;
            match modules[next - 1] {
                Some(module) => Item::Module(module),
                None => Scopes::step(first + next - 1),
            }
        });
        let modules_here = (root..).zip(&modules).filter(|(_, one)| one.is_some());
        self.scopes.modules.extend(modules_here.map(|(dir, _)| dir));

        let mut dependencies = FxHashMap::default();
        for dependency in &package.dependencies {
            let name = self.program.name(&dependency.name);
            if let Some(fixed) = Fixed::of(self.scopes.standard.words, name) {
                let report = fixed.report(dependency.key, "a dependency");
                self.found.diagnostics.push(report);
                dependencies.insert(name, Item::Error);
                continue;
            }
            let package = dependency
                .package
                .filter(|&one| one < self.input.packages.len());
            let item = package.map_or(Item::Error, |one| Item::Package(package_id(one)));
            dependencies.insert(name, item);
        }
        self.scopes.packages.push(PackageScope {
            root,
            dependencies,
            complete: package.dependencies_complete,
            unread: FxHashSet::default(),
        });
        for (at, (directory, module)) in files.directories().iter().zip(modules).enumerate() {
            for file in &directory.files {
                let module = module.expect("a directory with files is a module");
                self.file(file, root + at, Home::Module(module));
            }
        }
    }

    /// Adds the directories of a package, and refuses the names that no path
    /// can have. Returns the place of the root.
    fn dirs(
        &mut self,
        files: &PackageFiles,
        package: usize,
        item: &mut dyn FnMut(&mut Self, &str) -> Item,
    ) -> DirAt {
        let root = self.scopes.dirs.len();
        let directories = files.directories();
        for directory in directories {
            let item = item(self, &directory.path);
            self.scopes.dirs.push(Dir {
                package,
                path: directory.path.clone(),
                parent: directory.parent.map(|parent| root + parent),
                item,
                children: FxHashMap::default(),
                names: FxHashMap::default(),
            });
        }
        let first = first_files(files);
        for (at, directory) in directories.iter().enumerate() {
            let Some(parent) = directory.parent else {
                continue;
            };
            let name = self.program.name(directory.name());
            let fixed = Fixed::of(self.scopes.standard.words, name);
            let mut item = self.scopes.dirs[root + at].item;
            if fixed.is_some() || !is_path_part(directory.name()) {
                let start = first[at].expect("there is a file in or below it");
                let start = Span::empty(start.file, 0);
                self.found.diagnostics.push(match fixed {
                    Some(fixed) => fixed.report(start, "a module"),
                    None => report::bad_directory(start, &directory.directory),
                });
                item = Item::Error;
            }
            let children = &mut self.scopes.dirs[root + parent].children;
            children.insert(name, item);
        }
        root
    }

    fn file(&mut self, parsed: &ParsedFile, dir: DirAt, home: Home) {
        self.flat.read(&parsed.tree);
        let file = self.scopes.add_file(parsed.file, dir);
        let items = self.top_level(parsed);
        if !parsed.diagnostics.is_empty() {
            self.unread(file, parsed, &items);
        }
        for TopLevel { item, unparsed, .. } in items {
            let place = Place {
                file,
                home,
                unparsed,
            };
            self.item(place, item);
        }
        self.scopes.close_file(file);
    }

    /// The top-level declarations of the file that was read, and in which of
    /// them the parser found a mistake.
    fn top_level(&self, parsed: &ParsedFile) -> Vec<TopLevel> {
        let flat = &self.flat;
        let all = flat.children(0);
        let all = all.filter(|&item| flat.kind(item) == SyntaxKind::ITEM);
        let mut items: Vec<TopLevel> = all
            .map(|item| TopLevel {
                item,
                start: flat.get(item).start,
                unparsed: false,
            })
            .collect();
        for report in &parsed.diagnostics {
            // Bytes that are no text are no mistake of the syntax: the
            // parser reads the file without them.
            if report.is_error() && report.code() != codes::SRC0001 {
                let start = report.span().range.start();
                let after = items.partition_point(|one| one.start <= start);
                if let Some(around) = items[..after].last_mut() {
                    around.unparsed = true;
                }
            }
        }
        // What was skipped is reported too. That the tree shows it is enough.
        for at in 0..flat.len() {
            if flat.kind(at) == SyntaxKind::ERROR {
                let after = items.partition_point(|one| one.item <= at);
                if let Some(around) = items[..after].last_mut() {
                    around.unparsed = true;
                }
            }
        }
        items
    }

    /// Notes the names that a file may declare where the parser found a
    /// mistake:
    ///
    /// - every name that was skipped outside of the declarations or in a
    ///   `use`;
    /// - if a declaration with a mistake lost its name, the first word behind
    ///   its keyword;
    /// - in all that follows this keyword up to the next declaration, and in
    ///   what stands before the first one, every word right behind another
    ///   that begins a declaration, and all of a line that begins with `use`.
    ///   If a bracket, an element
    ///   or a string is not closed, what follows ends up in there: skipped,
    ///   as text, or taken for something else.
    ///
    /// A name that was merely used there is not among them, so that it is
    /// still reported where it is used without a mistake around it. A few are
    /// that no declaration has, as from a comment: what is wrong with those is
    /// said once the syntax is right.
    fn unread(&mut self, file: FileAt, parsed: &ParsedFile, items: &[TopLevel]) {
        let sources: &'a SourceDb = self.sources;
        let text = sources.file(parsed.file).text();
        let flat = &self.flat;
        let mut words: Vec<&str> = Vec::new();
        let mut at = 0;
        while at < flat.len() {
            match flat.kind(at) {
                SyntaxKind::ITEM if flat.child(at, SyntaxKind::USE_DECL).is_none() => {
                    at = flat.next(at);
                }
                SyntaxKind::ERROR => {
                    let skipped = at..flat.next(at);
                    at = skipped.end;
                    for one in skipped {
                        if matches!(flat.kind(one), SyntaxKind::LOWER | SyntaxKind::UPPER) {
                            words.push(flat.text(one, text));
                        }
                    }
                }
                _ => at += 1,
            }
        }

        let start_of = |nth: usize| items.get(nth).map_or(text.len(), |one| one.start as usize);
        let mut reports = parsed.diagnostics.iter();
        if reports.any(|one| one.span().range.start() as usize <= start_of(0)) {
            let before = &text[..start_of(0)];
            words.extend(may_declare(before).chain(may_bring(before)));
        }
        for (nth, item) in items.iter().enumerate().filter(|one| one.1.unparsed) {
            let mut children = flat.children(item.item);
            let decl = children.find(|&one| declares(flat.kind(one)));
            let name = decl.and_then(|decl| self.name_of(decl));
            let keyword = decl.and_then(|decl| flat.children(decl).next());
            let start = keyword.map_or(item.start, |one| flat.get(one).end);
            let rest = &text[start as usize..start_of(nth + 1)];
            if name.is_none() {
                let mut all = rest.split(is_no_letter);
                words.extend(all.find(|one| one.starts_with(char::is_alphabetic)));
            }
            words.extend(may_declare(rest).chain(may_bring(rest)));
        }

        let package = self.scopes.dirs[self.scopes.files[file].dir].package;
        for word in words {
            let word = self.program.name(word);
            self.scopes.packages[package].unread.insert(word);
        }
    }

    fn text(&self, file: FileAt, at: At) -> &'a str {
        let sources: &'a SourceDb = self.sources;
        let text = sources.file(self.scopes.files[file].file).text();
        self.flat.text(at, text)
    }

    fn span(&self, file: FileAt, start: u32, end: u32) -> Span {
        Span::new(self.scopes.files[file].file, TextRange::new(start, end))
    }

    fn name(&mut self, file: FileAt, at: At) -> Name {
        let elem = self.flat.get(at);
        Name {
            symbol: self.program.name(self.text(file, at)),
            span: self.span(file, elem.start, elem.end),
        }
    }

    fn item(&mut self, place: Place, item: At) {
        let mut visibility = Visibility::Module;
        let mut start = None;
        for child in self.flat.children(item) {
            let elem = self.flat.get(child);
            match elem.kind {
                SyntaxKind::DOC => continue,
                SyntaxKind::PUB_KW => visibility = Visibility::Public,
                SyntaxKind::PRIVATE_KW => visibility = Visibility::File,
                kind if declares(kind) => {
                    let start = start.unwrap_or(elem.start);
                    let parent = match place.home {
                        Home::Module(module) => Parent::Module(module),
                        Home::Prelude | Home::Library(_) => {
                            Parent::Library(self.library_part(place, child, visibility))
                        }
                    };
                    self.declare(place, child, start, parent, visibility);
                    return;
                }
                _ => {}
            }
            start.get_or_insert(elem.start);
        }
    }

    /// The part of the library that a declaration of the prelude's files
    /// belongs to.
    fn library_part(&mut self, place: Place, decl: At, visibility: Visibility) -> LibraryPart {
        let module = match place.home {
            Home::Library(path) => Some(path),
            Home::Module(_) | Home::Prelude => None,
        };
        let is_body =
            self.flat.kind(decl) == SyntaxKind::FN_DECL && visibility == Visibility::Public;
        let name = self.name_of(decl).filter(|_| is_body);
        let entry = name.and_then(|name| {
            let name = self.name(place.file, name).symbol;
            self.entry_of(place, decl, name)
        });
        match (module, entry) {
            (Some(path), _) => LibraryPart::Module(path),
            (None, Some(entry)) => entry.part,
            (None, None) => LibraryPart::Prelude(self.program.name("prelude")),
        }
    }

    /// The entry whose body a `pub` function of the prelude is, and what is
    /// kept until its definition is there.
    fn entry_of(&mut self, place: Place, decl: At, name: Symbol) -> Option<EntryRef> {
        let within = match place.home {
            Home::Library(path) => path,
            Home::Module(_) | Home::Prelude => self.scopes.standard.words.std,
        };
        // The manifest names types of the library alone, so a type of the
        // prelude's own files is never one that an entry is written with.
        let text = self.sources.file(self.scopes.files[place.file].file).text();
        let params: Vec<&str> = self
            .flat
            .child(decl, SyntaxKind::TYPE_PARAMS)
            .into_iter()
            .flat_map(|list| self.flat.children(list))
            .filter(|&one| self.flat.kind(one) == SyntaxKind::UPPER)
            .map(|one| self.flat.text(one, text))
            .collect();
        let (flat, standard) = (&self.flat, &self.scopes.standard);
        let types = self.program.types_mut();
        let known: FxHashMap<&str, Symbol> = (decl..flat.next(decl))
            .filter(|&at| flat.kind(at) == SyntaxKind::UPPER)
            .map(|at| flat.text(at, text))
            .map(|word| (word, types.name(word)))
            .collect();
        let meaning = |at: At| {
            let word = flat.text(at, text);
            match params.iter().position(|one| *one == word) {
                Some(place) => Some(Part::Param(place as u32)),
                None => standard.root(known[word]).map(Part::Type),
            }
        };
        let first = self
            .entries
            .keys
            .of_function(flat, decl, text, types, &meaning);
        self.entries.claim(standard, types, (within, name), first)
    }

    /// Where the name of a declaration stands, if its kind has one and it
    /// could be read: right after the keyword.
    fn name_of(&self, decl: At) -> Option<At> {
        use SyntaxKind::{GROUP_DECL, ON_DECL, ROUTE_DECL, TEST_DECL, USE_DECL};
        if matches!(
            self.flat.kind(decl),
            USE_DECL | ROUTE_DECL | GROUP_DECL | ON_DECL | TEST_DECL
        ) {
            return None;
        }
        let name = self.flat.children(decl).nth(1)?;
        matches!(self.flat.kind(name), SyntaxKind::LOWER | SyntaxKind::UPPER).then_some(name)
    }

    /// What printing calls a declaration that has no name of its own: two
    /// tokens, its keyword and the next one if that is a name or a text.
    fn what(&self, file: FileAt, decl: At) -> String {
        let end = self.flat.next(decl);
        let mut tokens = (decl + 1..end).filter(|&at| self.flat.kind(at).is_token());
        let mut what = tokens
            .next()
            .map_or("", |at| self.text(file, at))
            .to_owned();
        let first = tokens.next().filter(|&at| {
            matches!(
                self.flat.kind(at),
                SyntaxKind::LOWER
                    | SyntaxKind::UPPER
                    | SyntaxKind::STRING
                    | SyntaxKind::RAW_STRING
                    | SyntaxKind::PATH
            )
        });
        if let Some(first) = first {
            what.push(' ');
            what.push_str(self.text(file, first).trim_matches('"'));
        }
        what
    }

    fn declare(
        &mut self,
        place: Place,
        decl: At,
        start: u32,
        parent: Parent,
        visibility: Visibility,
    ) {
        // Members of a group wait on a list of their own, for a group can
        // stand in another to any depth.
        let mut open = vec![(decl, start, parent, visibility)];
        while let Some((decl, start, parent, visibility)) = open.pop() {
            let kind = self.flat.kind(decl);
            let name = self.name_of(decl).map(|at| self.name(place.file, at));
            let what = self.what(place.file, decl);
            let span = self.span(place.file, start, self.flat.get(decl).end);
            let def = self.program.def(parent, name, &what, span, visibility);
            let in_module = !matches!(parent, Parent::Def(_));
            self.add(place, decl, def, name, visibility, in_module);
            match kind {
                SyntaxKind::USE_DECL => self.use_line(place.file, decl),
                SyntaxKind::GROUP_DECL | SyntaxKind::CLIENT_DECL => {
                    let from = open.len();
                    for member in self.flat.children(decl) {
                        if declares(self.flat.kind(member)) {
                            let start = self.flat.get(member).start;
                            open.push((member, start, Parent::Def(def), Visibility::Module));
                        }
                    }
                    open[from..].reverse();
                }
                _ => {}
            }
        }
    }

    fn add(
        &mut self,
        place: Place,
        at: At,
        def: DefId,
        name: Option<Name>,
        visibility: Visibility,
        in_module: bool,
    ) {
        let kind = self.flat.kind(at);
        let node = self.flat.node_id(at).expect("the node declares something");
        let mut decl = Decl {
            syntax: Declaration {
                def,
                file: self.scopes.files[place.file].file,
                kind,
                node,
                unparsed: place.unparsed,
                at,
            },
            name,
            file: place.file,
            visibility,
            in_module,
            refused: false,
        };
        if kind == SyntaxKind::CLIENT_DECL {
            self.client.clear();
        }
        let fixed = name.and_then(|name| {
            let fixed = Fixed::of(self.scopes.standard.words, name.symbol)?;
            Some(fixed.report(name.span, "a declaration"))
        });
        if let Some(report) = fixed {
            decl.refused = true;
            self.report(place, report);
        } else if kind == SyntaxKind::CLIENT_FN {
            if let Some(name) = name {
                self.client_function(place, name);
            }
        } else if let Some(name) = name
            && is_function(&decl)
            && visibility == Visibility::Public
            && self.lacks_result(at)
        {
            let text = self.program.types().text(name.symbol);
            self.report(place, report::no_result(name.span, text));
        }
        self.scopes.add_decl(decl);
        if matches!(place.home, Home::Prelude | Home::Library(_)) {
            self.entries.found(def);
        }
    }

    /// Reports a mistake in the declaration that is being read, unless the
    /// parser found one there.
    fn report(&mut self, place: Place, report: Diagnostic) {
        if !place.unparsed {
            self.found.diagnostics.push(report);
        }
    }

    /// Refuses the second of two functions of one client with one name. That
    /// none can be overloaded is an interim reading.
    fn client_function(&mut self, place: Place, name: Name) {
        match self.client.entry(name.symbol) {
            Entry::Vacant(free) => {
                free.insert(name.span);
            }
            Entry::Occupied(first) => {
                let text = self.program.types().text(name.symbol);
                let report = report::same_in_client(name.span, text, *first.get());
                self.report(place, report);
            }
        }
    }

    /// Whether a function does not say what it returns.
    fn lacks_result(&self, function: At) -> bool {
        self.flat.child(function, SyntaxKind::THIN_ARROW).is_none()
    }

    fn use_line(&mut self, file: FileAt, at: At) {
        let decl = self.scopes.decls.len() - 1;
        let list = |walk: &mut Self, within: At| -> Vec<Name> {
            let all = walk.flat.children(within);
            let words = all.filter(|&one| {
                matches!(walk.flat.kind(one), SyntaxKind::LOWER | SyntaxKind::UPPER)
            });
            let words: Vec<At> = words.collect();
            words.into_iter().map(|one| walk.name(file, one)).collect()
        };
        let path = self.flat.child(at, SyntaxKind::MODULE_PATH);
        let in_braces = self.flat.child(at, SyntaxKind::DOT_L_BRACE).is_some();
        let names = list(self, at);
        // Its last part is a name if the path is whole; and what follows it
        // is known to be names of the module only behind the brace.
        let whole = (in_braces || names.is_empty())
            && path.is_some_and(|path| {
                let last = self.flat.children(path).last();
                last.is_some_and(|last| self.flat.kind(last) == SyntaxKind::LOWER)
            });
        let line = UseLine {
            decl,
            path: path.map_or_else(Vec::new, |path| list(self, path)),
            whole,
            names: (in_braces || !names.is_empty()).then_some(names),
        };
        self.found.uses.push(line);
    }
}

/// The entries of the library and the functions that are their bodies.
struct Entries<'a> {
    manifest: &'a Manifest<'a>,
    keys: Keys,
    /// The function of each entry that has one, and whether its first
    /// parameter is written as that of the entry.
    taken: FxHashMap<EntryRef, (DefId, bool)>,
    /// What the function that is being declared is the body of.
    claimed: Option<(EntryRef, bool)>,
}

impl<'a> Entries<'a> {
    fn new(manifest: &'a Manifest<'a>) -> Entries<'a> {
        Entries {
            manifest,
            keys: Keys::default(),
            taken: FxHashMap::default(),
            claimed: None,
        }
    }

    /// The `prelude` entry that a function with this module, name and first
    /// parameter is the body of. An entry without overloads needs no
    /// comparison of types: whatever is wrong with the function shows when
    /// it is checked as the body.
    fn claim(
        &mut self,
        standard: &Standard,
        types: &mut Types,
        (within, name): (Symbol, Symbol),
        first: First,
    ) -> Option<EntryRef> {
        let Item::LibraryFunctions(set) = standard.member(within, name)? else {
            return None;
        };
        let all = self.manifest.of(set);
        for (written, &entry) in all.iter().zip(standard.entries(set)) {
            if written.function.implementation() != Implementation::Prelude {
                continue;
            }
            let own = self.keys.of_entry(*written, standard, types);
            let same = own == first && own != First::Unknown;
            if same || all.len() == 1 {
                self.claimed = Some((entry, same));
                return Some(entry);
            }
        }
        None
    }

    /// Says which definition the function is that was asked about last. The
    /// first one stays, unless it was taken for its name alone.
    fn found(&mut self, def: DefId) {
        let Some((entry, same)) = self.claimed.take() else {
            return;
        };
        let taken = self.taken.entry(entry).or_insert((def, same));
        if same && !taken.1 {
            *taken = (def, same);
        }
    }
}

/// Whether a character is in no name.
fn is_no_letter(c: char) -> bool {
    !(c.is_alphanumeric() || c == '_')
}

/// The words in a text that stand where the name of a declaration does: right
/// behind a word that begins one.
fn may_declare(text: &str) -> impl Iterator<Item = &str> {
    let words = text.split_whitespace();
    let pairs = words.clone().zip(words.skip(1));
    pairs.filter_map(|(before, after)| {
        let before = before.rsplit(is_no_letter).next()?;
        let begins = matches!(
            before,
            "client" | "context" | "enum" | "error" | "fn" | "job" | "let" | "table" | "type"
        );
        let after = after.split(is_no_letter).next()?;
        (begins && !after.is_empty()).then_some(after)
    })
}

/// The words in a text that a `use` may bring in: those of each line that
/// begins with this word, up to the end of the braces that it opens.
fn may_bring(text: &str) -> impl Iterator<Item = &str> {
    let mut rest = text;
    let lines = std::iter::from_fn(move || {
        let line = rest.trim_start();
        let end = line.find('\n').unwrap_or(line.len());
        let used = line[..end].strip_prefix("use ");
        let braces = used.filter(|one| one.contains('{'));
        let end = braces.map_or(end, |_| line.find('}').unwrap_or(line.len()));
        rest = &line[end..];
        (!line.is_empty()).then(|| used.map_or("", |_| &line[..end]))
    });
    lines.flat_map(|line| line.split(is_no_letter).filter(|one| !one.is_empty()))
}

/// The ids of packages follow the order in which they are given.
fn package_id(at: usize) -> PackageId {
    crate::ty::Id::new(at)
}

/// Whether a directory's name can be a part of a path: a `LOWER`, which no
/// reserved word is.
fn is_path_part(name: &str) -> bool {
    let is_lower = name
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_'))
        && !name.starts_with(|first: char| first.is_ascii_digit());
    is_lower && !["", "_"].contains(&name) && SyntaxKind::reserved_word(name).is_none()
}

/// For each directory of a package the first file that is in it or below it,
/// in the order of §4.1(5).
pub(super) fn first_files(files: &PackageFiles) -> Vec<Option<&ParsedFile>> {
    let directories = files.directories();
    let mut first: Vec<Option<&ParsedFile>> = vec![None; directories.len()];
    for (at, directory) in directories.iter().enumerate() {
        let Some(file) = directory.files.first() else {
            continue;
        };
        let around = std::iter::successors(Some(at), |&one| directories[one].parent);
        for one in around {
            if first[one].is_some() {
                break;
            }
            first[one] = Some(file);
        }
    }
    first
}
