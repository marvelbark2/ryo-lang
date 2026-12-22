//! The library: every manifest file, checked against each other.

use super::error::{DuplicateKind, Location, ManifestError, ManifestErrorKind};
use super::model::{Entry, EntryId, Implementation, Module, Namespace};
use super::parse::parse;
use rustc_hash::FxHashMap;
use ryo_base::TextRange;
use std::borrow::Cow;

/// Every module and prelude part of the library, ordered by file name.
///
/// Building one checks the rules that relate entries and files to each
/// other (see `std/sig/README.md`):
///
/// - a file is named after its header: `<last segment of the module path>.sig`
///   or `<prelude label>.sig`, in any directory;
/// - no two files declare the same module, nor the same prelude label;
/// - no two types share a name (types are declared only in the prelude, which
///   is one namespace; the parser refuses a type in a module);
/// - no type shares its name with a function of the prelude that has no
///   owner (§4.2): `type Card` and `fn Card`, but not `fn Card.of`;
/// - within one namespace (a module, or the prelude as a whole) no two
///   functions share both their name and their signature, the signatures
///   compared as text with white space outside string literals ignored
///   (where it does not separate two names);
/// - a function without parameters shares its name with no other function
///   of its namespace (§4.6(4); the rest of §4.6(4), which compares the
///   declared types of first parameters, is the signature reader's, T-SL-07);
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

/// The declarations of one function name in one namespace, as far as the
/// rule on functions without parameters needs them.
struct Overloads {
    first: (usize, TextRange),
    bare: Option<(usize, TextRange)>,
}

/// The text by which two signatures are compared: white space outside
/// string literals is dropped, except that a run of it between two
/// characters of names becomes one space (it would otherwise join two names
/// into one), so that two spellings of one token sequence compare equal
/// (`(m: map<str,int>) -> int` and `(m: map<str, int>) -> int`: the parser
/// fixes the spacing between parameters, not that inside a type) and two
/// different ones do not. A string literal is `"` to the next `"` not
/// escaped by `\`, copied as written. Linear in the signature's length;
/// borrows when nothing is dropped.
pub(crate) fn signature_key(signature: &str) -> Cow<'_, str> {
    if !signature.contains([' ', '\t']) {
        return Cow::Borrowed(signature);
    }
    let name_char = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(signature.len());
    let mut chars = signature.chars().peekable();
    let mut in_string = false;
    let mut escaped = false;
    while let Some(c) = chars.next() {
        if in_string {
            out.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        if c == ' ' || c == '\t' {
            while chars.next_if(|n| *n == ' ' || *n == '\t').is_some() {}
            let before = out.chars().next_back().is_some_and(name_char);
            let after = chars.peek().copied().is_some_and(name_char);
            if before && after {
                out.push(' ');
            }
            continue;
        }
        if c == '"' {
            in_string = true;
        }
        out.push(c);
    }
    Cow::Owned(out)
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
        let mut functions: FxHashMap<(Scope<'a>, &'a str, Cow<'a, str>), (usize, TextRange)> =
            FxHashMap::default();
        functions.reserve(entry_count);
        // For each function name of a namespace: its first declaration, and
        // its first declaration without parameters, if any.
        let mut overloads: FxHashMap<(Scope<'a>, &'a str), Overloads> = FxHashMap::default();
        // Keyed by name alone: types live only in the prelude.
        let mut types: FxHashMap<&'a str, (usize, TextRange)> = FxHashMap::default();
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
                        functions.insert(
                            (scope, f.full_name(), signature_key(f.signature())),
                            (m, f.name_range()),
                        ),
                        DuplicateKind::Function,
                    ),
                    Entry::Type(t) => (
                        types.insert(t.name(), (m, t.name_range())),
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
                // The prelude's names without an owner are one namespace of
                // types and functions. (A module holds no type.)
                let other_sort = match entry {
                    Entry::Function(_) if scope == Scope::Prelude => {
                        types.get(entry.full_name()).copied()
                    }
                    Entry::Function(_) => None,
                    Entry::Type(_) => overloads
                        .get(&(scope, entry.full_name()))
                        .map(|seen| seen.first),
                };
                if let Some((om, orange)) = other_sort {
                    return Err(fail(
                        m,
                        entry.name_range(),
                        ManifestErrorKind::Duplicate {
                            kind: DuplicateKind::TypeAndFunction,
                            name: entry.full_name().to_owned(),
                            first: at(om, orange),
                        },
                    ));
                }
                if let Entry::Function(f) = entry {
                    let here = (m, f.name_range());
                    let bare = f.params().is_empty();
                    match overloads.get_mut(&(scope, f.full_name())) {
                        Some(seen) => {
                            let other = if bare { Some(seen.first) } else { seen.bare };
                            if let Some((om, orange)) = other {
                                return Err(fail(
                                    m,
                                    f.name_range(),
                                    ManifestErrorKind::OverloadWithoutParameters {
                                        name: f.full_name().to_owned(),
                                        other: at(om, orange),
                                    },
                                ));
                            }
                        }
                        None => {
                            overloads.insert(
                                (scope, f.full_name()),
                                Overloads {
                                    first: here,
                                    bare: bare.then_some(here),
                                },
                            );
                        }
                    }
                }
                if let (Some(Implementation::Native { symbol }), Some(range)) =
                    (entry.implementation(), entry.implementation_range())
                    && let Some((fm, frange)) = symbols.insert(symbol, (m, range))
                {
                    return Err(fail(
                        m,
                        range,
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

    /// Every entry with its stable id, by file name and then in file order.
    /// No two entries have the same id.
    pub fn entries(&self) -> impl Iterator<Item = (EntryId<'a>, &Entry<'a>)> {
        self.modules.iter().flat_map(|module| {
            let mut seen: FxHashMap<&'a str, u32> = FxHashMap::default();
            module.entries().iter().map(move |entry| {
                let next = seen.entry(entry.full_name()).or_default();
                let id = EntryId {
                    part: module.namespace(),
                    name: entry.full_name(),
                    overload: *next,
                };
                *next += 1;
                (id, entry)
            })
        })
    }

    /// The entry whose stable id is `id`, if the library has one.
    #[must_use]
    pub fn entry(&self, id: EntryId<'_>) -> Option<&Entry<'a>> {
        self.modules
            .iter()
            .find(|m| m.namespace() == id.part)?
            .entries()
            .iter()
            .filter(|e| e.full_name() == id.name)
            .nth(usize::try_from(id.overload).ok()?)
    }
}

#[cfg(test)]
mod tests {
    use super::signature_key;

    #[test]
    fn signatures_compare_up_to_white_space_outside_strings() {
        for (a, b) in [
            ("(s: str) -> int", "(s:str)->int"),
            ("( s : str )  ->  int", "(s:str)->int"),
            (
                "<T>(xs: [T],\tf: (T) -> bool) -> T?",
                "<T>(xs:[T],f:(T)->bool)->T?",
            ),
            ("(fill: str = \" \") -> str", "(fill:str=\" \")->str"),
            (
                "(q: str = \"a \\\" b\") -> str",
                "(q:str=\"a \\\" b\")->str",
            ),
        ] {
            assert_eq!(signature_key(a), signature_key(b), "{a} / {b}");
        }
        for (a, b) in [
            // White space inside a string literal is kept.
            ("(fill: str = \" \") -> str", "(fill: str = \"\") -> str"),
            ("(fill: str = \"a  b\")", "(fill: str = \"a b\")"),
            // White space between two names separates them.
            ("(var xs: [T])", "(varxs: [T])"),
            ("(s: str) -> int", "(t: str) -> int"),
        ] {
            assert_ne!(signature_key(a), signature_key(b), "{a} / {b}");
        }
        assert_eq!(signature_key("(a b)"), "(a b)");
        assert!(matches!(
            signature_key("(s:str)"),
            std::borrow::Cow::Borrowed(_)
        ));
    }
}
