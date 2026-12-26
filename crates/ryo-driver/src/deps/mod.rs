//! Owned by T-TL-16 (Dependencies and the lock file).
//!
//! Packages that depend on other packages (§25.5): how they are found,
//! verified, loaded and fetched.
//!
//! # Two halves
//!
//! - **The check** calls one function, `load`. It reads what lies there: a
//!   directory for a `path`, and for a `git` address the copy below
//!   `.ryo/deps/` that `ryo deps` has stored. Each package is held against its
//!   entry in `ryo.lock`, and what does not match is refused with both hashes.
//!   It uses no network, starts no program and writes nothing.
//! - **[`command`]**, `ryo deps`, is the only thing that fetches and that writes
//!   `ryo.lock`. It alone leads to [`git`], the one module of this crate that
//!   starts a program.
//!
//! Both walk over the packages with the same code (`graph.rs`), so that one
//! cannot take what the other refuses.
//!
//! # Interim readings
//!
//! §25.5 says that contents are hashed, locked and compared, and not how.
//! These answers are interim ones, and they are all here:
//!
//! - what the contents of a package are, which paths are taken, and the hash
//!   ([`contents_hash`], `contents.rs`);
//! - the limits: [`MAX_FILES`] files, [`MAX_BYTES`] bytes together,
//!   [`MAX_PATH`] bytes a path, and [`MAX_PACKAGES`] packages with the
//!   application;
//! - the form of `ryo.lock` (`lock.rs`), and that it covers the whole graph;
//! - that fetched packages lie in `.ryo/deps/` of the application, by their
//!   hash (`store.rs`);
//! - which forms an address, a tag and a path have (`source.rs`), that a
//!   `rev` is the whole id of a commit, and that a fetched package names no
//!   place on this machine as its dependency;
//! - that `ryo deps` is a command, and the only one that fetches; how it runs
//!   git, and that a link or a submodule in a repository is refused;
//! - that a key in `ryo.toml` is what the uses say, whatever the package calls
//!   itself; that packages are sorted by their own names; that a circle
//!   is refused; and that nothing chooses among versions: two sources of one
//!   package are a mistake;
//! - that a library may declare whatever is not forbidden (`library.rs`).
//!
//! # What holds
//!
//! - **Nothing is compiled but the bytes that were hashed.** A package is read once, into
//!   memory; the hash is that of these bytes, and the same bytes are parsed.
//!   Only one package at a time is in memory with all its files.
//! - **The source is the identity of a package**, and it is a text. Whoever
//!   names the same one again gets the same package.
//! - **Nothing depends on an order that somebody chose**, neither that of the
//!   dependencies in `ryo.toml` nor that of the entries in `ryo.lock`.
//! - **One mistake is one report at each key that leads to it.** The names
//!   behind a refused dependency are not reported as unknown.
//! - **`ryo.lock` is read only if there is a dependency.** Everybody else pays
//!   nothing.
//!
//! # Rejected
//!
//! - *Fetching while checking.* A check would need the network now and then, and
//!   would change what it checks.
//! - *Trusting `.ryo/deps/` because of its names.* Somebody who looks for a
//!   mistake puts a line into the copy and forgets it there.
//! - *A modification time or a size in place of the hash of a directory.* Both
//!   are the same after some changes, and other on the next machine.
//! - *A lock only for the direct dependencies*, each package with its own:
//!   then two of them can pin one package to two states.
//! - *The highest of the versions that are asked for.* There is no order among
//!   revisions, and a tag says nothing that could be relied on.
//! - *Going on with a package that is refused*, as the rest of the check does
//!   with a mistake: what is wrong with it is that nobody has said that this
//!   is the code to use.

pub mod command;
mod contents;
pub mod git;
mod graph;
mod library;
mod listing;
mod lock;
mod resolve;
mod said;
pub mod sha256;
mod source;
mod store;
mod verify;

pub use contents::{ContentsError, LEFT_OUT, MAX_BYTES, MAX_FILES, MAX_PATH, contents_hash};
pub use library::check as check_declarations;
pub use lock::LOCK_FILE;
pub use source::MAX_TAG;

use crate::check::{CheckError, FileLayer};
use crate::config::Outline;
use ryo_base::{Diagnostic, SourceDb};
use ryo_sema::package::{Package, PackageFiles};
use std::path::Path;
use verify::{Locked, Verified, read_lock};

/// The most packages of an application, itself included.
pub const MAX_PACKAGES: usize = 256;

/// A package that the application depends on, directly or through others.
#[derive(Debug, Clone)]
#[non_exhaustive]
pub struct LoadedPackage {
    /// What the names need to know of it. The place of each of its
    /// dependencies is that among all packages, of which the application is
    /// the first.
    pub package: Package,
    /// What its `ryo.toml` says.
    pub outline: Outline,
    /// Its files with their trees.
    pub files: PackageFiles,
}

/// The packages behind the dependencies of an application.
#[derive(Debug, Default)]
pub(crate) struct Loaded {
    /// All of them, sorted by name. The application, which is before them, is
    /// not here.
    pub(crate) packages: Vec<LoadedPackage>,
    /// For each dependency in the application's outline, its place among all
    /// packages; `None` if it was refused.
    pub(crate) direct: Vec<Option<usize>>,
    /// What is wrong with them, and with `ryo.lock`.
    pub(crate) diagnostics: Vec<Diagnostic>,
}

/// Finds, verifies and loads all packages that an application depends on.
///
/// `package` holds the application, and `root` is its directory, from which a
/// path that begins with `..` starts; without one, no such path leads
/// anywhere.
///
/// # Errors
///
/// If `ryo.lock` or a file of a dependency is there and cannot be read.
pub(crate) fn load(
    outline: &Outline,
    package: &dyn FileLayer,
    root: Option<&Path>,
    sources: &mut SourceDb,
) -> Result<Loaded, CheckError> {
    if outline.dependencies.is_empty() {
        return Ok(Loaded::default());
    }
    let mut supply = Verified {
        lock: read_lock(package, sources)?,
        package,
        root,
    };
    let graph = graph::walk(outline, &mut supply, sources)?;
    let mut diagnostics = graph.diagnostics;
    if let Locked::Wrong(report) = supply.lock {
        diagnostics.push(report);
    }
    Ok(Loaded {
        packages: graph.nodes.into_iter().map(|one| one.loaded).collect(),
        direct: graph.direct,
        diagnostics,
    })
}
