//! The library: every manifest file, checked against each other.

use super::error::{DuplicateKind, Location, ManifestError, ManifestErrorKind};
use super::model::{Entry, Implementation, Module, Namespace};
use super::parse::parse;
use rustc_hash::FxHashMap;
use ryo_base::TextRange;

/// Every module and prelude part of the library, ordered by file name.
///
/// Building one checks the rules that relate entries and files to each
/// other (see `std/sig/README.md`):
///
/// - a file is named after its header: `<last segment of the module path>.sig`
///   or `<prelude label>.sig`, in any directory;
/// - no two files declare the same module, nor the same prelude label;
/// - within one namespace (a module, or the prelude as a whole) no two types
///   share a name, and no two functions share both their name and their
///   signature text;
/// - no two entries share a native symbol.
///
/// When a rule is broken, the error points at the later of the two places
/// (in file-name order, then in file order) and names the earlier one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Library<'a> {
    modules: Vec<Module<'a>>,
}

/// The namespace an entry's name lives in: one module, or the prelude.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Scope<'a> {
    Module(&'a str),
    Prelude,
}

impl<'a> Library<'a> {
    /// Checks parsed files against each other.
    ///
    /// # Errors
    ///
    /// The first broken rule, in file-name order.
    pub fn new(mut modules: Vec<Module<'a>>) -> Result<Library<'a>, ManifestError> {
        modules.sort_by(|a, b| a.file().cmp(b.file()));
        let at = |m: usize, range: TextRange| {
            let module = &modules[m];
            Location::new(module.file(), module.text(), range)
        };
        let fail = |m: usize, range: TextRange, kind: ManifestErrorKind| {
            let module = &modules[m];
            ManifestError::new(module.file(), module.text(), range, kind)
        };

        let entry_count = modules.iter().map(|m| m.entries().len()).sum();
        let mut namespaces: FxHashMap<Namespace<'a>, usize> = FxHashMap::default();
        let mut functions: FxHashMap<(Scope<'a>, &'a str, &'a str), (usize, TextRange)> =
            FxHashMap::default();
        functions.reserve(entry_count);
        let mut types: FxHashMap<(Scope<'a>, &'a str), (usize, TextRange)> = FxHashMap::default();
        let mut symbols: FxHashMap<&'a str, (usize, TextRange)> = FxHashMap::default();
        symbols.reserve(entry_count);

        for (m, module) in modules.iter().enumerate() {
            let namespace = module.namespace();
            let expected = format!("{}.sig", namespace.file_stem());
            let base = module
                .file()
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(module.file());
            if base != expected {
                return Err(fail(
                    m,
                    module.namespace_range(),
                    ManifestErrorKind::FileName { expected },
                ));
            }
            if let Some(&first) = namespaces.get(&namespace) {
                let kind = match namespace {
                    Namespace::Module { .. } => DuplicateKind::Module,
                    Namespace::Prelude { .. } => DuplicateKind::PreludePart,
                };
                return Err(fail(
                    m,
                    module.namespace_range(),
                    ManifestErrorKind::Duplicate {
                        kind,
                        name: namespace.name().to_owned(),
                        first: at(first, modules[first].namespace_range()),
                    },
                ));
            }
            namespaces.insert(namespace, m);

            let scope = match namespace {
                Namespace::Module { path } => Scope::Module(path),
                Namespace::Prelude { .. } => Scope::Prelude,
            };
            for entry in module.entries() {
                let (previous, kind) = match entry {
                    Entry::Function(f) => (
                        functions
                            .insert((scope, f.full_name(), f.signature()), (m, f.name_range())),
                        DuplicateKind::Function,
                    ),
                    Entry::Type(t) => (
                        types.insert((scope, t.name()), (m, t.name_range())),
                        DuplicateKind::Type,
                    ),
                };
                if let Some((fm, frange)) = previous {
                    return Err(fail(
                        m,
                        entry.name_range(),
                        ManifestErrorKind::Duplicate {
                            kind,
                            name: entry.full_name().to_owned(),
                            first: at(fm, frange),
                        },
                    ));
                }
                if let Implementation::Native { symbol } = entry.implementation()
                    && let Some((fm, frange)) =
                        symbols.insert(symbol, (m, entry.implementation_range()))
                {
                    return Err(fail(
                        m,
                        entry.implementation_range(),
                        ManifestErrorKind::Duplicate {
                            kind: DuplicateKind::NativeSymbol,
                            name: symbol.to_owned(),
                            first: at(fm, frange),
                        },
                    ));
                }
            }
        }
        Ok(Library { modules })
    }

    /// Parses each `(file name, text)` and checks the files against each
    /// other.
    ///
    /// # Errors
    ///
    /// The first fault of a file, in the order given, or else the first
    /// broken rule between files.
    pub fn parse<I>(files: I) -> Result<Library<'a>, ManifestError>
    where
        I: IntoIterator<Item = (&'a str, &'a str)>,
    {
        let modules = files
            .into_iter()
            .map(|(file, text)| parse(file, text))
            .collect::<Result<Vec<_>, _>>()?;
        Library::new(modules)
    }

    /// Every file, ordered by file name.
    #[must_use]
    pub fn modules(&self) -> &[Module<'a>] {
        &self.modules
    }

    /// The file declaring module `path` (such as `std.math`), if any.
    #[must_use]
    pub fn module(&self, path: &str) -> Option<&Module<'a>> {
        self.modules
            .iter()
            .find(|m| m.namespace() == Namespace::Module { path })
    }

    /// The files declaring parts of the prelude, ordered by file name.
    pub fn prelude(&self) -> impl Iterator<Item = &Module<'a>> {
        self.modules
            .iter()
            .filter(|m| matches!(m.namespace(), Namespace::Prelude { .. }))
    }
}
