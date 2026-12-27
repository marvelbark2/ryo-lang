//! What the entries of the library do.

use super::held::Holds;
use super::{Act, Doer};
use crate::hir::fixtures::EntryFacts;
use crate::hir::{ErrorSet, Implementation, Parent, Program};
use crate::ty::{Contents, DeclKind, DefId, EntryRef, LibraryPart, Scalar, Ty, TyKind, Types};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_sig::{Effects, Entry, Mark, Namespace};

/// An entry that a rule knows by its name, since nothing in its signature says
/// what the rule needs. This list is the only place where such names stand.
/// The part of the library decides too: `fold` is one of lists as well, and
/// `stream` one of uploads.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Known {
    /// `after_commit` (§19.6).
    AfterCommit,
    /// `after_response` (§19.6).
    AfterResponse,
    /// `each` of a connection (§16.4).
    Each,
    /// `fold` of a connection (§16.4).
    Fold,
    /// `stream(T)` with a producer (§16.2).
    Stream,
    /// What makes a stream of the streams that it is given (§26.11): `map`,
    /// `filter`, `take` or `merge`. It reads them when somebody reads its own,
    /// and only then does its function run.
    StreamStep,
    /// `collect` of a stream, which has read all of it when it returns
    /// (§26.11).
    Collect,
    /// `sudo` (§21.5).
    Sudo,
    /// `with_context` (§12.7).
    WithContext,
    /// `update` of an `Atom` (§11.7).
    AtomUpdate,
    /// `parallel_map` (§11.6).
    ParallelMap,
    /// `transaction` (§19.2).
    Transaction,
    /// `once` (§19.8).
    Once,
    /// `jobs.run_all`: what a job threw comes out of it.
    RunAll,
    /// A function of `log`, `Json` or `to_json`, which can wait only for
    /// markup in what it encodes.
    Encodes,
    /// `decode`, which makes a value of a type (§24.4).
    Decode,
    /// `Form.empty`, which makes a form of a type (§15.2).
    EmptyForm,
}

impl Known {
    /// Whether a call of it yields a stream that runs what the call was given,
    /// or reads it, when somebody reads the stream.
    #[must_use]
    pub const fn makes_a_stream(self) -> bool {
        matches!(self, Known::Stream | Known::StreamStep)
    }

    /// Which of them an entry is.
    #[must_use]
    pub fn of(types: &Types, entry: EntryRef) -> Option<Known> {
        let name = types.text(entry.name);
        let found = match entry.part {
            LibraryPart::Module(part) => match (types.text(part), name) {
                ("std.log", _) => Known::Encodes,
                ("std.jobs", "run_all") => Known::RunAll,
                _ => return None,
            },
            LibraryPart::Prelude(part) => match (types.text(part), name) {
                ("held", "after_commit") => Known::AfterCommit,
                ("held", "after_response") => Known::AfterResponse,
                ("sockets", "each") => Known::Each,
                ("sockets", "fold") => Known::Fold,
                ("stream", "stream") => Known::Stream,
                ("streams", "map" | "filter" | "take" | "merge") => Known::StreamStep,
                ("streams", "collect") => Known::Collect,
                ("sudo", "sudo") => Known::Sudo,
                ("context", "with_context") => Known::WithContext,
                ("turns_app", "update") => Known::AtomUpdate,
                ("coll", "parallel_map") => Known::ParallelMap,
                ("tx", "transaction") => Known::Transaction,
                ("once", "once") => Known::Once,
                ("markup_json", "Json") | ("json", "to_json") => Known::Encodes,
                ("json", "decode") => Known::Decode,
                ("forms", "Form.empty") => Known::EmptyForm,
                _ => return None,
            },
        };
        Some(found)
    }
}

/// What an entry does by itself, without the functions it is given.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryInfo {
    /// The errors it throws.
    pub errors: ErrorSet,
    /// Its effects.
    pub effects: Effects,
    /// Whether it can wait. For one that is written in Ryo it is `true`, and
    /// asked only where there is no body to look into.
    pub waits: bool,
    /// Whether only a test may call it. Such a call is never idle (§7.2(4)).
    pub is_test: bool,
    /// The entry, if rules know it by name.
    pub known: Option<Known>,
    /// The symbol of the native function that a call of it runs. An entry with
    /// a body in Ryo has none, nor has one that a test makes up.
    pub symbol: Option<Box<str>>,
}

/// What the entries that a program uses do.
#[derive(Debug, Clone, Default)]
pub struct Library {
    entries: FxHashMap<EntryRef, EntryInfo>,
}

impl Library {
    /// Takes it from the manifests, for the entries that the program knows.
    /// An error that the program does not define is left out: a program in
    /// which the library's own types are missing was refused before.
    #[must_use]
    pub fn read(program: &Program, manifests: &ryo_sig::Library<'_>) -> Library {
        let types = &program.types;
        let mut listed = FxHashMap::default();
        for (id, entry) in manifests.entries() {
            if let Entry::Function(function) = entry {
                let part = match id.part {
                    Namespace::Module { path } => (true, path),
                    Namespace::Prelude { label } => (false, label),
                };
                listed.insert((part, id.name, id.overload), function);
            }
        }
        let errors = errors_of_library(program);
        let mut library = Library::default();
        for (entry, known) in program.library() {
            let part = match entry.part {
                LibraryPart::Module(path) => (true, types.text(path)),
                LibraryPart::Prelude(label) => (false, types.text(label)),
            };
            let key = (part, types.text(entry.name), entry.overload);
            let Some(function) = listed.get(&key) else {
                continue;
            };
            let thrown = function.errors().iter();
            let thrown = thrown.filter_map(|name| errors.get(name).copied());
            let is_ryo = matches!(known.implementation, Implementation::Prelude { .. });
            let symbol = match function.implementation() {
                ryo_sig::Implementation::Native { symbol } => Some(symbol.into()),
                ryo_sig::Implementation::Prelude | ryo_sig::Implementation::Builtin => None,
            };
            library.insert(
                entry,
                EntryInfo {
                    errors: ErrorSet::of(thrown, false),
                    effects: function.effects(),
                    waits: is_ryo || function.marks().contains(Mark::Waits),
                    is_test: function.marks().contains(Mark::Test),
                    known: Known::of(types, entry),
                    symbol,
                },
            );
        }
        library
    }

    /// Takes it from what a program written by hand says of its library.
    #[must_use]
    pub fn of_fixture(program: &Program, facts: &[EntryFacts]) -> Library {
        let mut library = Library::default();
        for one in facts {
            let info = EntryInfo {
                errors: one.errors.clone(),
                effects: one.effects,
                waits: one.can_wait,
                is_test: one.is_test,
                known: Known::of(&program.types, one.entry),
                symbol: None,
            };
            library.insert(one.entry, info);
        }
        library
    }

    /// Adds an entry, or replaces what is said of it.
    pub fn insert(&mut self, entry: EntryRef, info: EntryInfo) {
        self.entries.insert(entry, info);
    }

    /// What an entry does. `None` for one that no manifest has.
    #[must_use]
    pub fn get(&self, entry: EntryRef) -> Option<&EntryInfo> {
        self.entries.get(&entry)
    }
}

/// The library's error types, by their names.
fn errors_of_library(program: &Program) -> FxHashMap<&str, DefId> {
    let types = &program.types;
    let of_library = program.defs().iter().filter(|(id, def)| {
        matches!(def.parent, Parent::Library(_)) && types.decl_kind(*id) == Some(DeclKind::Error)
    });
    of_library
        .map(|(id, _)| (types.text(types.decl_name(id)), id))
        .collect()
}

/// The types whose values hold no markup, among those that the acts encode: to
/// encode one of the others takes time (D-71). A type parameter may stand for a
/// type that has some, and `Error` for any error of the program.
pub(super) fn plain<'a, 'p: 'a>(
    program: &'p Program,
    library: &Library,
    acts: impl Iterator<Item = &'a Act<'p>>,
) -> FxHashSet<Ty> {
    let types = &program.types;
    let encoded = |act: &'a Act<'p>| match act {
        Act::Runs(Doer::Entry { entry, type_args })
        | Act::Given {
            what: Doer::Entry { entry, type_args },
            ..
        } => {
            let known = library.get(*entry).and_then(|info| info.known);
            (known == Some(Known::Encodes)).then_some(*type_args)
        }
        _ => None,
    };
    let encoded: FxHashSet<Ty> = acts.filter_map(encoded).flatten().copied().collect();
    if encoded.is_empty() {
        return encoded;
    }
    let is_markup = |kind| matches!(kind, TyKind::Scalar(Scalar::Html) | TyKind::Param(_));
    let mut holds = Holds::new(types, is_markup);
    let has_marked_error = program.defs().ids().any(|id| match types.contents(id) {
        Some(Contents::Error(error)) => holds.ask(error.fields),
        _ => false,
    });
    let any_error = library_def(program, "Error").filter(|_| has_marked_error);
    let mut holds = Holds::new(types, |kind| {
        is_markup(kind) || matches!(kind, TyKind::Declared(def, _) if Some(def) == any_error)
    });
    encoded.into_iter().filter(|&ty| !holds.ask(ty)).collect()
}

/// The type or error type of the library with this name, such as `Forbidden`.
/// It goes through all definitions: who needs one often keeps it. `None` in a
/// program that does not have it.
#[must_use]
pub fn library_def(program: &Program, name: &str) -> Option<DefId> {
    let types = &program.types;
    let named = program.defs().iter().find(|(id, def)| {
        matches!(def.parent, Parent::Library(_))
            && types.decl_kind(*id).is_some()
            && types.text(types.decl_name(*id)) == name
    });
    named.map(|(id, _)| id)
}
