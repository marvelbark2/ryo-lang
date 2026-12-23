//! What is wrong between declarations: names that collide, and the warning
//! about names of the library. Both compare functions by the types of their
//! first parameters, so they come after the names in the headers.

use super::Input;
use super::collect::first_files;
use super::flat::Flat;
use super::key::{First, Keys, Part};
use super::report;
use super::scope::{Decl, DeclAt, FileAt, Scopes, is_function};
use super::standard::Manifest;
use super::table::{FileNames, Item, Resolution};
use super::uses::Brought;
use crate::ty::{DefId, Types};
use rustc_hash::FxHashMap;
use ryo_base::{Diagnostic, Span, Symbol};

/// The first parameters of the functions that something may be compared
/// with.
#[derive(Debug, Default)]
pub(super) struct Firsts {
    keys: Keys,
    of: FxHashMap<DeclAt, First>,
}

impl Firsts {
    /// Reads the functions of a file, whose names were just resolved.
    pub(super) fn read(
        &mut self,
        scopes: &Scopes,
        from: FileAt,
        flat: &Flat,
        text: &str,
        names: &FileNames,
        types: &mut Types,
    ) {
        let meaning = |at| match names.at(flat.get(at).start)? {
            Resolution::Item(Item::Error) => None,
            Resolution::Item(item) => Some(Part::Type(item)),
            Resolution::TypeParam { index, .. } => Some(Part::Param(index)),
            _ => None,
        };
        let dir = &scopes.dirs[scopes.files[from].dir];
        for at in scopes.files[from].decls.clone() {
            let decl = &scopes.decls[at];
            let Some(name) = decl.name.filter(|_| is_function(decl)) else {
                continue;
            };
            let has_others = dir.names[&name.symbol].decls.len() > 1;
            if has_others || scopes.standard.prelude_functions(name.symbol).is_some() {
                let first = self
                    .keys
                    .of_function(flat, decl.syntax.at, text, types, &meaning);
                self.of.insert(at, first);
            }
        }
    }

    fn get(&self, at: DeclAt) -> First {
        self.of.get(&at).copied().unwrap_or(First::Unknown)
    }
}

/// Reports what collides, and then what hides a name of the library.
pub(super) fn check(
    input: &Input<'_>,
    scopes: &mut Scopes,
    manifest: &Manifest<'_>,
    firsts: &mut Firsts,
    brought: &[Brought],
    types: &mut Types,
    diagnostics: &mut Vec<Diagnostic>,
) {
    for at in collisions(scopes, firsts, types, diagnostics) {
        scopes.decls[at].refused = true;
    }
    let mut hiding = Hiding {
        scopes,
        manifest,
        firsts,
        types,
        diagnostics,
    };
    hiding.declarations();
    hiding.uses(brought);
    hiding.packages(input);
}

/// Reports every declaration that has the name of another in its module and
/// may not, and gives them back.
///
/// Whatever stands first in the order of §4.1(5) is right. Behind a function,
/// other functions are compared with those before them.
fn collisions(
    scopes: &Scopes,
    firsts: &Firsts,
    types: &Types,
    diagnostics: &mut Vec<Diagnostic>,
) -> Vec<DeclAt> {
    let mut refused = Vec::new();
    for (at, decl) in scopes.decls.iter().enumerate() {
        let Some(name) = decl.name.filter(|_| decl.in_module) else {
            continue;
        };
        // Each name of a module is looked at once, at its first declaration.
        let group = &scopes.dirs[scopes.files[decl.file].dir].names[&name.symbol];
        if group.decls[0] != at || group.decls.len() == 1 {
            continue;
        }
        // One with a name that is fixed has its report.
        let all = group.decls.iter().copied();
        let mut all = all.filter(|&at| !scopes.decls[at].refused);
        let Some(first) = all.next() else {
            continue;
        };
        let first_is_function = is_function(&scopes.decls[first]);
        let mut functions = Functions::default();
        if first_is_function {
            functions.add(first, firsts.get(first));
        }
        let text = types.text(name.symbol);
        for at in all {
            let decl = &scopes.decls[at];
            let span = name_span(decl);
            let span_of = |at: DeclAt| name_span(&scopes.decls[at]);
            let report = if first_is_function && is_function(decl) {
                let other = functions.add(at, firsts.get(at));
                other.map(|(other, bare)| report::same_first(span, text, span_of(other), bare))
            } else {
                Some(report::declared_twice(span, text, span_of(first)))
            };
            if let Some(report) = report {
                if !decl.syntax.unparsed {
                    diagnostics.push(report);
                }
                refused.push(at);
            }
        }
    }
    refused
}

fn name_span(decl: &Decl) -> Span {
    decl.name.expect("it is in a group by its name").span
}

/// The functions of one name so far, for a comparison that does not look at
/// each pair.
#[derive(Default)]
struct Functions {
    first: Option<DeclAt>,
    without_params: Option<DeclAt>,
    by_type: FxHashMap<u32, DeclAt>,
}

impl Functions {
    /// Adds a function. Gives one before it that no call can tell from it,
    /// if there is one, and whether that is because one of the two has no
    /// parameters.
    fn add(&mut self, at: DeclAt, first: First) -> Option<(DeclAt, bool)> {
        let other = match first {
            First::Nothing => self.first.map(|other| (other, true)),
            First::Type(_) | First::Unknown => self.without_params.map(|other| (other, true)),
        };
        let same = match first {
            First::Type(ty) => self.by_type.get(&ty).map(|&other| (other, false)),
            First::Nothing | First::Unknown => None,
        };
        self.first.get_or_insert(at);
        match first {
            First::Nothing => {
                self.without_params.get_or_insert(at);
            }
            First::Type(ty) => {
                self.by_type.entry(ty).or_insert(at);
            }
            First::Unknown => {}
        }
        other.or(same)
    }
}

/// What hides a name of the library.
enum By<'a> {
    Functions(&'a [First]),
    /// Something that no overload can stand beside.
    Other,
}

struct Hiding<'a, 'b> {
    scopes: &'a Scopes,
    manifest: &'a Manifest<'b>,
    firsts: &'a mut Firsts,
    types: &'a mut Types,
    diagnostics: &'a mut Vec<Diagnostic>,
}

impl Hiding<'_, '_> {
    /// Warns if the library has something under a name that is hidden now.
    ///
    /// A function hides functions only if one of theirs has a first parameter
    /// of the same type, or neither has any (§4.6(6)). A name that only
    /// functions with a value before them have, as in `x.name()`, is no name
    /// to hide: that is an interim reading.
    fn warn(&mut self, at: Span, name: Symbol, by: &By<'_>) {
        let standard = &self.scopes.standard;
        let has_module = standard.module(name).is_some();
        let what = match standard.root(name) {
            Some(Item::Def(_)) => "the type",
            Some(Item::Deferred) => "the construct",
            _ if has_module => "the module",
            Some(Item::LibraryFunctions(set)) if self.manifest.has_free(set) => {
                if let By::Functions(own) = by {
                    let (types, keys) = (&mut *self.types, &mut self.firsts.keys);
                    let clashes = self.manifest.of(set).iter().any(|&one| {
                        let other = keys.of_entry(one, standard, types);
                        other != First::Unknown && own.contains(&other)
                    });
                    if !clashes {
                        return;
                    }
                }
                "a function"
            }
            _ => return,
        };
        // If the library has a module and a function of one name, `std.` and
        // the name is the function.
        let is_function = matches!(standard.root(name), Some(Item::LibraryFunctions(_)));
        let with_path = !(has_module && is_function);
        let text = self.types.text(name);
        self.diagnostics
            .push(report::hides(at, text, what, with_path));
    }

    fn declarations(&mut self) {
        let scopes = self.scopes;
        for (at, decl) in scopes.decls.iter().enumerate() {
            let is_of_prelude = scopes.dirs[scopes.files[decl.file].dir].package == 0;
            let Some(name) = decl.name.filter(|_| decl.in_module) else {
                continue;
            };
            if is_of_prelude || decl.refused || decl.syntax.unparsed {
                continue;
            }
            let first = [self.firsts.get(at)];
            let by = if is_function(decl) {
                By::Functions(&first)
            } else {
                By::Other
            };
            self.warn(name.span, name.symbol, &by);
        }
    }

    fn uses(&mut self, brought: &[Brought]) {
        let scopes = self.scopes;
        for one in brought {
            let dir = &scopes.dirs[scopes.files[one.file].dir];
            let is_standard = match one.item {
                Item::LibraryModule(_) | Item::Deferred => true,
                item => scopes.standard.root(one.name.symbol) == Some(item),
            };
            if dir.package == 0 || is_standard || one.item == Item::Error {
                continue;
            }
            let firsts: Vec<First> = match one.item {
                Item::Functions(set) => {
                    let defs = scopes.functions_in(set).iter();
                    defs.map(|def: &DefId| self.firsts.get(scopes.by_def[def]))
                        .collect()
                }
                Item::LibraryFunctions(set) => {
                    let (types, keys) = (&mut *self.types, &mut self.firsts.keys);
                    let all = self.manifest.of(set).iter();
                    all.map(|&one| keys.of_entry(one, &scopes.standard, types))
                        .collect()
                }
                _ => {
                    self.warn(one.name.span, one.name.symbol, &By::Other);
                    continue;
                }
            };
            self.warn(one.name.span, one.name.symbol, &By::Functions(&firsts));
        }
    }

    /// The modules and the packages that others are known by.
    fn packages(&mut self, input: &Input<'_>) {
        let scopes = self.scopes;
        for (&(package, files), scope) in input.packages.iter().zip(&scopes.packages[1..]) {
            let first = first_files(files);
            for (at, directory) in files.directories().iter().enumerate() {
                if directory.parent.is_none() {
                    continue;
                }
                let name = self.types.name(directory.name());
                // One whose name was refused has its report.
                let parent = scope.root + directory.parent.unwrap_or(0);
                let item = scopes.dirs[parent].children.get(&name).copied();
                if let (Some(file), Some(item)) = (first[at], item)
                    && item != Item::Error
                {
                    self.warn(Span::empty(file.file, 0), name, &By::Other);
                }
            }
            for dependency in &package.dependencies {
                let name = self.types.name(&dependency.name);
                self.warn(dependency.key, name, &By::Other);
            }
        }
    }
}
