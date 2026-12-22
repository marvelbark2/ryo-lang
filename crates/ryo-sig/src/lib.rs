//! The signature manifest: the one description of the standard library
//! (§26, §4.7, §10.2), read by the checker, the driver and the tools. Owned
//! by T-SL-01 (Signature manifest format (contract)).
//!
//! # The manifest
//!
//! The library's root name is `std` (§4.7). Its description lives in the
//! repository under `std/sig/`, one file for each module of the library and
//! for each part of the prelude, in any directory below `std/sig/`.
//! `std/sig/README.md` defines the format in full, for the people who write
//! manifest files; this note gives the design.
//!
//! A file declares in its header either a module (`module std.math`), whose
//! functions a program reaches through the module, or a part of the prelude
//! (`prelude text`), whose entries a program names without a qualifier. The
//! prelude is one namespace split over as many files as its organisation
//! needs. A module is one file and holds functions only: every type, every
//! function of a type (`Password.hash`) and every component is declared in
//! the prelude, as §26 writes them without a module. Then come the entries,
//! each an entry line and its indented detail lines:
//!
//! ```text
//! /// Fetches a parcel, trying again while the post is slow.
//! fn fetch(target: Address, retries: int = 2) -> Parcel
//!     effects net.read
//!     errors Lost, Slow
//!     marks waits
//!     native std_post_fetch
//!
//! type Topic<T, K>
//!     kind handle
//!     native std_topic
//!
//! type Span { first: int, last: int }
//! ```
//!
//! - A **function** gives its name, its signature, its effects from the
//!   closed set of §10.2, the names of the errors it throws, its marks if it
//!   has any, and how it is implemented: by a native symbol, or by `prelude`
//!   for a body written in Ryo. Every function states its effects and its
//!   errors, with `none` for an empty set, so that "none" is never confused
//!   with "not written" (SF-12). A mark says what a signature cannot: that
//!   the entry is a member read without a call, that it is called only at
//!   the top level or only in a test, or that its native may suspend.
//! - A **definition** is one line of the language (§3.3): an alias, a record,
//!   an enum or an error. It has no detail lines. The compiler lays the type
//!   out like any other of its kind, and nothing is bound for it.
//! - An **opaque type** is a name with its type parameters, known by its
//!   kind (data, a handle or a function, §6.1). It is `native`, a type of
//!   the runtime, or `builtin`, a type of the compiler, and never `prelude`.
//!
//! The effects are complete on their own: [`Effect`] is the closed set, and
//! [`Effects`] a set of them held in two bytes. They are the only effect
//! types of the workspace: `ryo-sema` uses them for the effects of a
//! program's bodies too (D-44, T-SE-01).
//!
//! ```
//! use ryo_sig::{Effect, Effects};
//!
//! let reads = Effects::NONE.with(Effect::DbRead);
//! let both = reads.union([Effect::Env, Effect::DbRead].into_iter().collect());
//! assert_eq!(both.to_string(), "db.read, env");
//! assert!(both.contains(Effect::Env) && !reads.contains(Effect::Env));
//! assert_eq!(Effect::from_name("db.read"), Some(Effect::DbRead));
//! ```
//!
//! Which effects a safe route may have (§12.9) and which may occur in a
//! transaction (§19.4) are rules of the checker, not facts of these types.
//!
//! # Who reads it
//!
//! `ryo-sema` and `ryo-driver` depend on this crate, and `ryo-std` for its
//! tests only, because run time needs no manifest. The crate itself stands on
//! `ryo-base` alone, since `ryo-sema` may reach no runtime crate and
//! `ryo-std` may not reach `ryo-sema` (D-44).
//!
//! # The split with the signature reader
//!
//! This crate stands on `ryo-base` alone, so it cannot use the type parser of
//! `ryo-syntax`. The work is divided:
//!
//! - **Here**, a file's structure: the header, the shape of each entry, the
//!   grammar of every name (with the fixed names of §4.7), that types, their
//!   functions, components and updating receivers stand only in the prelude,
//!   the effects, the marks, the kinds and the implementations. A signature
//!   is split, as text, into its parameters and its result. Each parameter
//!   has one of six forms ([`ParamForm`]), five of which exist in manifest
//!   signatures only, such as `t: type<T>` and `...job` (README section 5.1).
//!   A definition's brackets, strings and status are checked, and its text is
//!   kept whole ([`Type::declaration`]). Across files, modules, prelude
//!   labels, types, functions (by signature text up to white space, and
//!   without parameters by name) and native symbols are unique, and no type
//!   shares a name with a function.
//! - **In `ryo-sema`**, the signature reader (T-SL-07) parses that text with
//!   the language's parser and reports a fault in it at the range's place in
//!   the manifest file. It resolves the types, refuses what this crate
//!   leaves to it (bounds, choices of types, the restrictions on the special
//!   forms) and checks the rest of §4.6(4) on overloads. A definition's line
//!   is a declaration of the language and is read as one.
//! - **In this crate's test `library_names`**: every error named on an
//!   `errors` line and every owner type of a function is an entry of the
//!   library. That is a fact of the whole library, not a fault of a file.
//!
//! # Embedding
//!
//! The files are embedded in this crate at build time: `build.rs` lists
//! `std/sig/**/*.sig` and includes their text ([`std_files`]). They are
//! parsed at run time, once per process, by [`std_library`]. A check needs no
//! file system access to know the library, the shipped binary carries
//! exactly the manifest it was built and tested with, and the crate's tests
//! parse every embedded file, so a malformed file fails `cargo test`.
//!
//! # The public types
//!
//! Together they are a contract: a change of one is a change of its readers.
//!
//! - [`parse`] reads one file into a [`Module`]: its [`Namespace`], its
//!   [`Entry`]s ([`Function`] or [`Type`]), and the comment, doc and blank
//!   lines around them. Every string borrows from the text; every range is a
//!   [`TextRange`](ryo_base::TextRange) of byte offsets into it.
//! - [`Function`] has its [`Param`]s, its [`Effects`], its error names, its
//!   [`Marks`] and its [`Implementation`]; [`Type`] has its [`Definition`],
//!   which for an opaque type is its [`Kind`]. [`Entry::doc`] is the text of
//!   the doc block above an entry, for hover and for the documentation.
//! - [`Library`] holds every file, checked against each other, and gives
//!   each entry a stable [`EntryId`].
//! - [`ManifestError`] says which file, line and column, and what is wrong
//!   ([`ManifestErrorKind`]). A malformed manifest is a fault of the library,
//!   not of the program being checked, so it is not a diagnostic and has no
//!   code.
//!
//! [`Entry`], [`Namespace`], [`Implementation`], [`Definition`], [`Kind`],
//! [`Mark`], [`ParamForm`] and [`Effect`] are exhaustive (D-55): a consumer
//! matches them case by case, and a case added later must fail to compile in
//! each. [`ManifestErrorKind`] is not: its cases are reported, not matched.
//! [`Param`] is read and never built by a consumer, so it may gain a field.
//!
//! The library-surface lint, which compares the names of §26 with the
//! manifest, is no part of these types: it is the test target `surface`.
//!
//! # Invariants
//!
//! - **One text per manifest.** The parser accepts exactly one spelling of
//!   each header, entry and detail line: single spaces, indents of four
//!   spaces, effects in the order of §10.2, errors in ascending order, marks
//!   in their own order. Only the inside of a type, a default or a
//!   definition is free. Printing a [`Module`] (`Display`) writes the lines
//!   in that spelling and copies comment, doc and blank lines, so
//!   `parse(f, t)?.to_string() == t` for every accepted text with `\n` line
//!   breaks.
//! - **Ranges are exact.** `&text[f.signature_range()] == f.signature()`, and
//!   likewise for every declaration, name, parameter and value.
//! - **Determinism.** A [`Library`] orders its files by name; errors report
//!   the first fault in file order, then file-name order.
//! - **Allocation.** Parsing one file allocates the vector of its entries
//!   and, for each function, that of its parameters. Every string is
//!   borrowed.
//!
//! # Rejected alternatives
//!
//! - **TOML or JSON read with `serde`.** Signatures are full of quotes,
//!   brackets and braces that these formats would make writers escape, and
//!   a `serde` model owns its strings and reports positions loosely. The
//!   line format is read in one pass, borrows everything, and points at the
//!   exact column.
//! - **A Rust declaration macro**, as `define_builtins!` was in 0.1. It
//!   joins description and implementation in one crate, so tools and the
//!   checker could read the library only together with its natives, and
//!   every description change would be a Rust change. The manifest is data;
//!   the binding of native symbols to Rust functions is a separate table
//!   (T-VM-03).
//! - **Parsing types here.** A second type parser outside `ryo-syntax` would
//!   drift from the real one. The split of a signature needs brackets,
//!   strings and commas only.
//! - **An error set that depends on an argument** (a block's errors
//!   rethrown, a stream's failure). The `errors` line lists the function's
//!   own errors; those of a function argument join at the call, which is the
//!   checker's work (SFI-72).
//! - **Optional `effects` and `errors` lines meaning "none".** Silence is the
//!   ambiguity SF-12 describes; an explicit `none` is cheap. Marks are
//!   optional, because most functions have none and each mark is a word that
//!   says so.
//! - **Entry kinds for members, values and error fields.** A member is a
//!   function entry with the mark `member`, and a field belongs to its
//!   type's definition.
//! - **An implementation line under a definition.** The compiler lays out
//!   every defined type, so there would be nothing for a symbol to bind, and
//!   a word that always stood there would say nothing.
//! - **Module identity from the file's path.** Files are grouped in
//!   directories by the tasks that write them (`std/sig/core/`), which are
//!   not modules; the header says what a file is, and its file name must
//!   agree.
//! - **A lenient syntax** (free spacing and order). One spelling per line
//!   makes printing exact and diffs stable, and every rule is a precise
//!   error rather than a normalisation.
//! - **Reading `std/sig/` at run time.** It would need the files' location
//!   at run time and would let a binary run against a manifest it was not
//!   tested with.
//! - **Parsing at build time into static tables.** It would need the parser
//!   in `build.rs`; parsing at run time takes microseconds.
//! - **All errors at once.** Reporting the first fault keeps the error type
//!   small; files are short and fixed quickly.
//! - **Types in modules** (`http.Parcel`). §26 writes every type and every
//!   type's function without a module, and nothing in it needs a type to be
//!   reached through one. Allowing them would need a rule for the name
//!   resolver, and would let one type be declared twice under two paths.
//!   Refusing them now accepts fewer files; allowing them later breaks none.
//! - **Specification sections in entries.** If tools come to need a link to
//!   the defining section, an optional detail line for it breaks no existing
//!   file, and a new accessor breaks no consumer.

#![forbid(unsafe_code)]
#![warn(missing_docs)]

mod error;
mod library;
mod model;
mod parse;
mod print;
mod signature;

pub use error::{Detail, DuplicateKind, Location, ManifestError, ManifestErrorKind, NameKind};
pub use library::Library;
pub use model::{
    Definition, Effect, Effects, Entry, EntryId, Function, Implementation, Kind, Mark, Marks,
    Module, NameList, Namespace, Param, ParamForm, Type,
};
pub use parse::parse;

use std::sync::OnceLock;

/// One embedded manifest file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub struct ManifestFile {
    /// The file's path relative to `std/sig/`, with `/` separators, such as
    /// `core/math.sig`.
    pub path: &'static str,
    /// The file's text.
    pub text: &'static str,
}

static FILES: &[ManifestFile] = include!(concat!(env!("OUT_DIR"), "/std_sig.rs"));

/// Every manifest file under `std/sig/`, as embedded at build time, ordered
/// by path.
#[must_use]
pub fn std_files() -> &'static [ManifestFile] {
    FILES
}

/// The standard library's manifest: every file of [`std_files`], parsed and
/// checked once per process.
///
/// # Errors
///
/// The first fault of the embedded manifest.
pub fn std_library() -> Result<&'static Library<'static>, &'static ManifestError> {
    static LIBRARY: OnceLock<Result<Library<'static>, ManifestError>> = OnceLock::new();
    LIBRARY
        .get_or_init(|| Library::parse(FILES.iter().map(|f| (f.path, f.text))))
        .as_ref()
}
