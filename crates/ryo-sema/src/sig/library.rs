//! The signatures of a whole library, each read when it is first asked for.

use super::error::{Place, SignatureError, SignatureErrorKind};
use super::read;
use super::signature::{Signature, TypeDefinition};
use super::types::{Answer, Types, Written};
use rustc_hash::FxHashMap;
use ryo_sig::{
    Entry, EntryId, Function, Library, ManifestError, Module, Namespace, ParamForm, Type,
    std_library,
};
use std::fmt;
use std::sync::OnceLock;

/// The signatures and the definitions of a library.
///
/// Each is read when it is first asked for and then kept, refused ones
/// included, so a program pays for the functions that it names. An entry is
/// found by its [`EntryId`] with one hash probe
/// ([`Library::entry`](ryo_sig::Library::entry) searches its file). Threads
/// may share one value: two that ask for an entry at once wait for one
/// reading of it.
pub struct Signatures<'l> {
    library: &'l Library<'l>,
    /// Every entry, in the order of the library.
    slots: Vec<Slot<'l>>,
    /// The places in `slots`. Never iterated: its order is no order.
    by_id: FxHashMap<EntryId<'l>, usize>,
    /// Those of the types, by name: a library declares each name once.
    types: FxHashMap<&'l str, usize>,
}

/// An entry, and what was read of it.
struct Slot<'l> {
    id: EntryId<'l>,
    module: &'l Module<'l>,
    entry: Read<'l>,
}

enum Read<'l> {
    Function(
        &'l Function<'l>,
        OnceLock<Result<Signature<'l>, SignatureError>>,
    ),
    Type(
        &'l Type<'l>,
        OnceLock<Option<Result<TypeDefinition, SignatureError>>>,
    ),
}

impl<'l> Slot<'l> {
    /// Reading a type reads nothing else, and reading a signature reads the
    /// types that a choice in it names, so no slot waits for itself.
    fn definition(&self) -> Option<Result<&TypeDefinition, &SignatureError>> {
        match &self.entry {
            Read::Type(entry, read) => read
                .get_or_init(|| read::definition(self.module, entry))
                .as_ref()
                .map(Result::as_ref),
            Read::Function(..) => None,
        }
    }
}

impl<'l> Signatures<'l> {
    /// The signatures of `library`. Reads none of them: it only indexes the
    /// entries.
    #[must_use]
    pub fn new(library: &'l Library<'l>) -> Signatures<'l> {
        let mut slots = Vec::new();
        let mut by_id = FxHashMap::default();
        let mut types = FxHashMap::default();
        let modules = library
            .modules()
            .iter()
            .flat_map(|m| m.entries().iter().map(move |_| m));
        // The ids are given in the order of the files and of their entries.
        for (module, (id, entry)) in modules.zip(library.entries()) {
            by_id.insert(id, slots.len());
            let entry = match entry {
                Entry::Function(f) => Read::Function(f, OnceLock::new()),
                Entry::Type(t) => {
                    types.insert(t.name(), slots.len());
                    Read::Type(t, OnceLock::new())
                }
            };
            slots.push(Slot { id, module, entry });
        }
        Signatures {
            library,
            slots,
            by_id,
            types,
        }
    }

    /// The library.
    #[must_use]
    pub fn library(&self) -> &'l Library<'l> {
        self.library
    }

    fn slot(&self, id: EntryId<'_>) -> Option<&Slot<'l>> {
        // The map gives up its own lifetime for the shorter one of `id`.
        let by_id: &FxHashMap<EntryId<'_>, usize> = &self.by_id;
        by_id.get(&id).map(|&at| &self.slots[at])
    }

    fn read<'s>(
        &'s self,
        slot: &'s Slot<'l>,
    ) -> Option<Result<&'s Signature<'l>, &'s SignatureError>> {
        match &slot.entry {
            Read::Function(function, read) => Some(
                read.get_or_init(|| read::signature(self, slot.module, function))
                    .as_ref(),
            ),
            Read::Type(..) => None,
        }
    }

    /// The signature of the function `id`; `None` if the library has no such
    /// function.
    ///
    /// # Errors
    ///
    /// The first fault of the entry's line, the same on every call.
    pub fn signature(&self, id: EntryId<'_>) -> Option<Result<&Signature<'l>, &SignatureError>> {
        self.read(self.slot(id)?)
    }

    /// The declaration of the type `id`: a record, an alias, an error or an
    /// enum. `None` if the library has no such type, and also if the type is
    /// opaque: an opaque line is no declaration of the language, so it is
    /// never parsed, and [`Type`] says all there is to say about it.
    ///
    /// # Errors
    ///
    /// The first fault of the entry's line, the same on every call.
    pub fn definition(&self, id: EntryId<'_>) -> Option<Result<&TypeDefinition, &SignatureError>> {
        self.slot(id)?.definition()
    }

    /// The type entry of this name, and its declaration unless it is opaque.
    pub(super) fn type_named(
        &self,
        name: &str,
    ) -> Option<(
        &'l Type<'l>,
        Option<Result<&TypeDefinition, &SignatureError>>,
    )> {
        let slot = &self.slots[*self.types.get(name)?];
        match &slot.entry {
            Read::Type(entry, _) => Some((entry, slot.definition())),
            Read::Function(..) => None,
        }
    }

    /// Every function with its signature, by file name and then in the order
    /// of the file. Each is read as the iterator comes to it.
    pub fn signatures(
        &self,
    ) -> impl Iterator<Item = (EntryId<'l>, Result<&Signature<'l>, &SignatureError>)> {
        self.slots
            .iter()
            .filter_map(|slot| Some((slot.id, self.read(slot)?)))
    }

    /// Every type that is not opaque with its declaration, in the same order.
    pub fn definitions(
        &self,
    ) -> impl Iterator<Item = (EntryId<'l>, Result<&TypeDefinition, &SignatureError>)> {
        self.slots
            .iter()
            .filter_map(|slot| Some((slot.id, slot.definition()?)))
    }

    /// Checks the rule on overloads (§4.6(4)): the functions of one namespace
    /// that share a name have first parameters of different types. It reads
    /// the signatures of those functions and of no others.
    ///
    /// - **The scope** is the namespace: every part of the prelude is one, and
    ///   each module is one of its own. `Password.hash` is a name, so a
    ///   function `hash` has another.
    /// - **Types** are compared with their aliases followed. A record type is
    ///   its fields, in any order, also where a record has a name (§5.4(1)).
    ///   Type parameters are compared by their first use in the type, not by
    ///   letter. A `var`, a default, a bound and a refinement make no
    ///   difference: two functions that differ in nothing else are refused.
    /// - **The special forms**: any two type arguments are equal, and no other
    ///   parameter equals one. The same holds among `job` parameters, and
    ///   among `...context`.
    ///
    /// Record types that hold themselves are the same if they have the same
    /// fields however far they are written out: `type A { a: A? }` is
    /// `type B { a: B? }`, and it is `{ a: A? }`. That is the stricter reading
    /// of §5.4(1): to tell such types apart by their declarations would only
    /// allow more overloads.
    ///
    /// A comparison has a limit, which no type of the library comes near: two
    /// types that show no difference in some hundred thousand steps are
    /// neither the same nor different, and the later function is refused for
    /// that. One type beside itself is the same, whatever its type parameters
    /// are called. What may reach the limit:
    ///
    /// - a type that names itself with ever larger arguments, as
    ///   `type A<T> { next: A<[T]>? }` does, beside another such type or beside
    ///   itself with another argument;
    /// - a type of thousands of parts when it is written out, from a family of
    ///   declarations each of which names the one before it several times, or
    ///   inside its own argument;
    /// - a chain of some two thousand declarations that hand their fields on
    ///   one by one.
    ///
    /// # Errors
    ///
    /// The fault that [`Signatures::signatures`] comes to first: a signature
    /// that is refused, or
    /// [`SameFirstParameter`](SignatureErrorKind::SameFirstParameter) or
    /// [`UndecidedFirstParameter`](SignatureErrorKind::UndecidedFirstParameter)
    /// at the later of the two functions.
    pub fn check_overloads(&self) -> Result<(), SignatureError> {
        // How many functions each name has.
        let mut groups: Vec<usize> = Vec::new();
        let mut names: FxHashMap<(Option<&str>, &str), usize> = FxHashMap::default();
        let mut functions: Vec<(usize, &Slot<'l>)> = Vec::new();
        for slot in &self.slots {
            if !matches!(slot.entry, Read::Function(..)) {
                continue;
            }
            let module = match slot.id.part {
                Namespace::Module { path } => Some(path),
                Namespace::Prelude { .. } => None,
            };
            let group = *names.entry((module, slot.id.name)).or_insert_with(|| {
                groups.push(0);
                groups.len() - 1
            });
            groups[group] += 1;
            functions.push((group, slot));
        }

        let mut types = Types::new(self);
        // The functions of each name that were read.
        let mut firsts: Vec<Vec<(First<'_, 'l>, &Slot<'l>)>> = Vec::new();
        firsts.resize_with(groups.len(), Vec::new);
        for (group, slot) in functions {
            if groups[group] < 2 {
                continue;
            }
            let signature = match self.read(slot) {
                Some(Ok(signature)) => signature,
                Some(Err(error)) => return Err(error.clone()),
                None => continue,
            };
            let first = First::of(signature, &mut types);
            for (other, earlier) in &firsts[group] {
                let answer = other.same(&first, &mut types);
                if answer == Answer::Different {
                    continue;
                }
                let first = Place::new(earlier.module, earlier.name_range());
                let kind = if answer == Answer::Same {
                    SignatureErrorKind::SameFirstParameter { first }
                } else {
                    SignatureErrorKind::UndecidedFirstParameter { first }
                };
                return Err(SignatureError::new(slot.module, slot.name_range(), kind));
            }
            firsts[group].push((first, slot));
        }
        Ok(())
    }
}

/// What §4.6(4) compares of a function: its first parameter.
enum First<'s, 'l> {
    Type(Written<'s, 'l>),
    /// A parameter without a type of its own, by its form.
    Form(ParamForm),
    /// `ryo-sig` refuses a second function beside one without parameters.
    None,
}

impl<'s, 'l> First<'s, 'l> {
    fn of(signature: &'s Signature<'l>, types: &mut Types<'_, 'l>) -> Self {
        let Some(first) = signature.params().first() else {
            return First::None;
        };
        let ty = first.node.as_ref().and_then(ryo_syntax::ast::Param::ty);
        ty.map_or(First::Form(first.form), |ty| {
            First::Type(types.written(ty, signature.type_params()))
        })
    }

    /// Whether it is the first parameter of a `later` function too.
    fn same(&self, later: &Self, types: &mut Types<'_, 'l>) -> Answer {
        let same = match (self, later) {
            (First::Type(one), First::Type(other)) => return types.same_renamed(one, other),
            (First::Form(one), First::Form(other)) => one == other,
            (First::None, First::None) => true,
            _ => false,
        };
        if same {
            Answer::Same
        } else {
            Answer::Different
        }
    }
}

impl Slot<'_> {
    fn name_range(&self) -> ryo_base::TextRange {
        match &self.entry {
            Read::Function(f, _) => f.name_range(),
            Read::Type(t, _) => t.name_range(),
        }
    }
}

impl fmt::Debug for Signatures<'_> {
    /// How many entries there are and how many were read: the entries
    /// themselves are some hundred trees.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let read = |slot: &&Slot<'_>| match &slot.entry {
            Read::Function(_, read) => read.get().is_some(),
            Read::Type(_, read) => read.get().is_some(),
        };
        f.debug_struct("Signatures")
            .field("entries", &self.slots.len())
            .field("read", &self.slots.iter().filter(read).count())
            .finish()
    }
}

/// The signatures of the standard library ([`std_library`]), indexed once in
/// a process.
///
/// # Errors
///
/// The first fault of the embedded manifest, which `ryo-sig` finds.
pub fn std_signatures() -> Result<&'static Signatures<'static>, &'static ManifestError> {
    static SIGNATURES: OnceLock<Signatures<'static>> = OnceLock::new();
    let library = std_library()?;
    Ok(SIGNATURES.get_or_init(|| Signatures::new(library)))
}

/// Checks §4.6(4) over `library`: see [`Signatures::check_overloads`], which
/// does the same with signatures that are kept.
///
/// # Errors
///
/// As [`Signatures::check_overloads`].
pub fn check_overloads(library: &Library<'_>) -> Result<(), SignatureError> {
    Signatures::new(library).check_overloads()
}

/// Threads share the signatures, and a signature may be sent to another.
const _: () = {
    const fn shared<T: Send + Sync>() {}
    shared::<Signatures<'static>>();
    shared::<Signature<'static>>();
    shared::<TypeDefinition>();
};
