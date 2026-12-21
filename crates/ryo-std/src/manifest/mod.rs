//! The signature manifest: the one description of the standard library
//! that the checker, the back ends and the tools read (§26, §4.7, §10.2;
//! task T-SL-01). Its public types are a contract (plan ch. 7.2).
//!
//! # The manifest
//!
//! The library's root name is `std` (§4.7). Its description lives in the
//! repository under `std/sig/`, one file per library module, each named
//! `<name>.sig` and placed in any directory below `std/sig/`.
//! `std/sig/README.md` is the format's full definition, written for the
//! people who write manifest files; this note gives the design.
//!
//! A file declares, in its first line that is not a comment or blank, either
//! a module (`module std.math`), whose entries a program reaches through the
//! module, or a part of the prelude (`prelude text`), whose entries a program
//! names without a qualifier. The prelude is one namespace split over as
//! many files as its organisation needs; a module is one file. Then come
//! entries, each a header line and indented detail lines:
//!
//! ```text
//! fn get(url: Url, timeout: duration = 10s) -> HttpResponse
//!     effects net.read
//!     errors Forbidden, Timeout, Upstream
//!     native std_http_get
//!
//! type Topic<T, K>
//!     native std_topic
//! ```
//!
//! A function gives its name (or a type's name, a dot and its name, as in
//! `Password.hash`), its signature, its effects from the closed set of
//! §10.2, the names of the errors it throws, and how it is implemented: a
//! native symbol, or `prelude` for a body written in Ryo. A type gives its
//! name, its parameters, an optional definition and its implementation.
//! Every function states its effects and its errors, with `none` for an
//! empty set: silence would leave a reader unable to tell "none" from "not
//! written" (the issue the plan records as SF-12).
//!
//! # The split with `ryo-sema`
//!
//! The layering of plan ch. 4.2 keeps this crate below `ryo-syntax`, so it
//! cannot use the type parser. The work is split:
//!
//! - This module parses and validates the manifest's structure: the header,
//!   the entries' shape, the names' grammar, the effects (the closed set of
//!   §10.2), the error names, the implementation, and, across files, that
//!   names, modules, prelude labels and native symbols are unique.
//! - A signature is kept as text in the syntax of §3.4 (the parameter list
//!   and the result type, written as in a function declaration), and so is a
//!   type's definition. This module checks only that a signature begins with
//!   `(` or `<`; it exposes the text and its byte range
//!   ([`Function::signature`], [`Function::signature_range`]).
//! - `ryo-sema` parses that text with `ryo-syntax`'s parser when it loads the
//!   manifest (T-SL-02 and T-SE-02 onward), and reports a fault at the
//!   range's place in the manifest file.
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
//! - [`parse`] reads one file into a [`Module`]: its [`Namespace`], its
//!   [`Entry`]s ([`Function`] or [`Type`]), and the comment lines before and
//!   after them. Every string borrows from the text; every range is a
//!   [`TextRange`](ryo_base::TextRange) of byte offsets into it.
//! - [`Library`] holds every file, checked against each other.
//! - [`Effect`] and [`Effects`] are the closed set of §10.2 and a set of it
//!   (two bytes, ordered as §10.2 lists the effects).
//! - [`Implementation`] is a native symbol or `prelude`.
//! - [`ManifestError`] says which file, line and column, and what is wrong
//!   ([`ManifestErrorKind`]). A malformed manifest is a fault of the library,
//!   not of the program being checked, so it is not a diagnostic and has no
//!   code.
//! - [`surface`] is the library-surface lint: the names §26 gives against
//!   the manifest.
//!
//! # Invariants
//!
//! - **One text per manifest.** The parser accepts exactly one spelling of
//!   each header, entry and detail line (single spaces, four-space indents,
//!   effects in the order of §10.2, errors in ascending order). Printing a
//!   [`Module`] (`Display`) writes those lines in that spelling and copies
//!   comment and blank lines, so `parse(f, t)?.to_string() == t` for every
//!   accepted text with `\n` line breaks.
//! - **Ranges are exact.** `&text[f.signature_range()] == f.signature()`, and
//!   likewise for every name and value range.
//! - **Determinism.** A [`Library`] orders its files by name; errors report
//!   the first fault in file order, then file-name order.
//! - **Allocation.** Parsing one file allocates one vector (its entries); the
//!   parse of [`std_library`] happens once per process.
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
//!   checker could read the library only through this crate's Rust types,
//!   and every description change would be a Rust change. The manifest is
//!   data; the binding of native symbols to Rust functions is a separate
//!   table (T-VM-03).
//! - **Parsing signatures here.** A second type parser below `ryo-syntax`
//!   would drift from the real one; the layering forbids using it.
//! - **Optional `effects` and `errors` lines meaning "none".** Silence is the
//!   ambiguity SF-12 describes; an explicit `none` is cheap.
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
//! - **Documentation text in entries.** Hover and documentation output show
//!   names, signatures and effects, and link to the specification's
//!   sections; prose in the manifest would duplicate the specification.

mod error;
mod library;
mod model;
mod parse;
mod print;
pub mod surface;

pub use error::{Detail, DuplicateKind, Location, ManifestError, ManifestErrorKind, NameKind};
pub use library::Library;
pub use model::{
    Effect, Effects, Entry, Function, Implementation, Module, NameList, Namespace, Type,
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
