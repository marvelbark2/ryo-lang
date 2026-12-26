//! Owned by T-TL-01 (The driver and `ryo check`).
//!
//! The one way from a package to a checked program (§29.1(1)). Every command
//! that needs a program calls [`check`], and so does the conformance runner,
//! so no two of them can disagree about one.
//!
//! ```
//! use ryo_driver::check::{MemoryLayer, Stage, check};
//!
//! let package: MemoryLayer = [
//!     ("ryo.toml", "[package]\nname = \"harbour\"\nedition = \"1\"\nkind = \"lib\"\n"),
//!     ("ships.ryo", "fn berth() -> Quay {}\n"),
//! ]
//! .into_iter()
//! .collect();
//! let checked = check(&package).unwrap();
//! assert!(checked.ran(Stage::Types));
//! assert!(checked.has_errors(), "there is no `Quay`");
//! ```
//!
//! # Design note
//!
//! [`check`] reads `ryo.toml`, the package's files and those of the prelude,
//! runs the [stages](Stage) one after the other, and then the [passes](PASSES).
//!
//! - **No step ends the check** (§29.1(3)). Every stage and every pass runs
//!   over whatever the ones before it could make of the program. What they found is
//!   in [`Checked::diagnostics`], sorted, and each once.
//! - **What is no fault of the package is a [`CheckError`]**: a disk that
//!   cannot be read, a library that is damaged. No place in a source is wrong
//!   then, and there is no program.
//! - **A result says which stages made it** ([`Checked::ran`]). As long as one
//!   is missing, a program without a diagnostic is one in which the stages
//!   that exist found nothing, and whoever reports it as good has to say so.
//! - **Where the files come from is the caller's**: a
//!   [`FileLayer`] on disk, in memory, or an editor's buffers over the disk.
//!
//! ## To add a stage
//!
//! The private function `check_with` runs the stages in the order of
//! [`Stage::ALL`]. Each that does not exist has a line there that says what
//! goes in its place: call it, hand its diagnostics to `found`, and push the
//! stage on `ran`. Nothing else has to change. With the stage of bodies, the
//! program can be closed with
//! [`finish`](ryo_sema::hir::ProgramBuilder::finish), which verifies it.
//!
//! ## To write a pass
//!
//! A pass looks at the checked program and adds diagnostics. Some rules are
//! about single functions of the library, or need what only this crate can
//! reach. The list [`PASSES`] has them all from the beginning. Whoever writes
//! one fills a function that is there already, and empty, in a module of
//! their own. A pass
//!
//! - is silent about what is known to be broken: a value that has the error
//!   type, a declaration with a syntax error ([`View::unparsed`]), and what a
//!   declaration lacks that is incomplete ([`Answers::is_incomplete`]). All of
//!   these have been reported;
//! - leaves the order of its diagnostics to [`check`].
//!
//! ## Dependencies
//!
//! The packages that `ryo.toml` names, and those that they name in turn, are
//! found, held against `ryo.lock` and loaded by [`crate::deps`], from what
//! lies there already: a check fetches nothing. They are in
//! [`Checked::dependencies`], and every stage has them as it has the
//! application. One that is refused has its report, and nothing is said about
//! what is used of it; [`Checked::unread_dependencies`] lists those.
//!
//! ## Rejected
//!
//! - *A trait for stages*, with a list of them: each takes and gives something
//!   else, so the list would hide in a common type what the calls show.
//! - *Stopping before a stage if there are errors*: §29.1(3).
//! - *A public function that takes the lists*: there would be two ways to a
//!   program, and one of them could leave a pass out.

pub mod command;
pub mod database;
mod pass;
#[cfg(test)]
mod tests;

pub use pass::{PASSES, Pass, View};
pub use ryo_sema::package::{DiskLayer, FileLayer, MemoryLayer, OverlayLayer};

use crate::config::{self, Config, Outline};
use crate::deps::{self, LoadedPackage};
use ryo_base::{Diagnostic, Severity, SourceDb, SourceError, Span, codes, sort_diagnostics};
use ryo_sema::decl::{self, Answers, Declared, LibraryDefect};
use ryo_sema::hir::Program;
use ryo_sema::names::{self, Input, Names, PreludeBody};
use ryo_sema::package::{Dependency, LoadError, Package, PackageFiles, load};
use ryo_sig::{Library, ManifestError};
use ryo_std::prelude::PreludeFile;
use std::path::Path;
use std::{error, fmt, io};

/// The file that describes a package.
pub const PACKAGE_FILE: &str = "ryo.toml";

/// The directory of migrations, which holds no modules (§25.1).
const MIGRATIONS: &str = "migrations";

/// What the names of the prelude's files begin with among the sources. No file
/// of a package has such a name: a directory whose name begins with `.` holds
/// no modules (§4.1(1)), so [`load`] enters none.
const PRELUDE: &str = ".std/prelude/";

/// A stage of the check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[non_exhaustive]
pub enum Stage {
    /// Tokens and declarations: every file has a tree.
    Syntax,
    /// What the packages declare, and what each name stands for (§4).
    Names,
    /// The types that are written down, in declarations and in bodies (§5).
    Types,
    /// Statements and expressions: the types of bodies, and literals.
    Bodies,
    /// Generic functions, for the types they are used with.
    Instances,
    /// What each function throws, reads and writes.
    Effects,
    /// Routes, handlers, inputs and markup.
    Web,
    /// Tables, queries, policies and transactions.
    Data,
}

impl Stage {
    /// All stages, the first to run first.
    pub const ALL: &'static [Stage] = &[
        Stage::Syntax,
        Stage::Names,
        Stage::Types,
        Stage::Bodies,
        Stage::Instances,
        Stage::Effects,
        Stage::Web,
        Stage::Data,
    ];

    /// What it checks, as a word for people.
    #[must_use]
    pub const fn name(self) -> &'static str {
        match self {
            Stage::Syntax => "syntax",
            Stage::Names => "names",
            Stage::Types => "declared types",
            Stage::Bodies => "bodies",
            Stage::Instances => "instances",
            Stage::Effects => "effects",
            Stage::Web => "routes and markup",
            Stage::Data => "tables and queries",
        }
    }
}

/// A checked package.
#[derive(Debug)]
#[non_exhaustive]
pub struct Checked {
    /// Every text that was read: `ryo.toml`, the package's files by their
    /// paths, those of its dependencies by theirs from its root, the prelude's
    /// below `.std/prelude/`, and the manifests of the library.
    pub sources: SourceDb,
    /// What `ryo.toml` says that a check needs, whatever is wrong in it.
    pub outline: Outline,
    /// The whole of `ryo.toml`, if nothing is wrong in it.
    pub config: Option<Config>,
    /// The package's files with their trees.
    pub files: PackageFiles,
    /// The packages that it depends on, directly or through others, in their
    /// order in the program, which begins with the package itself.
    pub dependencies: Vec<LoadedPackage>,
    /// The prelude's files with their trees.
    pub prelude: PackageFiles,
    /// What each name stands for.
    pub names: Names,
    /// The functions of the prelude that are the bodies of library entries.
    pub bodies: Vec<PreludeBody>,
    /// The program, as far as the stages that ran could make it.
    pub program: Program,
    /// What is known of types beside the program: the type that is written at
    /// a place, the site of an expression in a header, what a declaration
    /// lacks. Later stages and editors look it up here.
    pub answers: Answers,
    /// Everything that is wrong, in the order of
    /// [`sort_diagnostics`], each once.
    pub diagnostics: Vec<Diagnostic>,
    ran: Vec<Stage>,
    unread: Vec<String>,
}

impl Checked {
    /// Whether a stage ran.
    #[must_use]
    pub fn ran(&self, stage: Stage) -> bool {
        self.ran.contains(&stage)
    }

    /// The stages that ran, in their order.
    #[must_use]
    pub fn stages(&self) -> &[Stage] {
        &self.ran
    }

    /// The stages that did not run, because this version has none of them.
    pub fn missing_stages(&self) -> impl Iterator<Item = Stage> {
        Stage::ALL.iter().copied().filter(|one| !self.ran(*one))
    }

    /// Whether there is an error among the diagnostics. A warning is none.
    #[must_use]
    pub fn has_errors(&self) -> bool {
        let mut all = self.diagnostics.iter();
        all.any(|one| one.severity() == Severity::Error)
    }

    /// The names of the package's own dependencies that were refused, so that
    /// nothing is known of what is behind them.
    pub fn unread_dependencies(&self) -> impl Iterator<Item = &str> {
        self.unread.iter().map(String::as_str)
    }
}

/// Why a package could not be checked at all.
#[derive(Debug)]
#[non_exhaustive]
pub enum CheckError {
    /// `ryo.toml` is there and cannot be read.
    PackageFile(io::Error),
    /// A file of the package or of the prelude cannot be read.
    Load(LoadError),
    /// The sources do not take a file.
    Source(SourceError),
    /// `ryo.lock` is there and cannot be read.
    Lock(io::Error),
    /// A dependency is there and cannot be read.
    Dependency {
        /// Where it comes from, as `ryo.toml` has it.
        source: String,
        /// The file in it that cannot be read; `None` if its files cannot be
        /// listed.
        path: Option<String>,
        /// Why.
        error: io::Error,
    },
    /// The manifest of the library, which is a part of this program, is wrong.
    Library(&'static ManifestError),
    /// The manifest can be read, and declares a type that is wrong.
    LibraryTypes(LibraryDefect),
}

impl fmt::Display for CheckError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            CheckError::PackageFile(error) => write!(f, "`{PACKAGE_FILE}` cannot be read: {error}"),
            CheckError::Load(error) => error.fmt(f),
            CheckError::Source(error) => error.fmt(f),
            CheckError::Lock(error) => write!(f, "`{}` cannot be read: {error}", deps::LOCK_FILE),
            CheckError::Dependency {
                source,
                path,
                error,
            } => match path {
                Some(path) => write!(f, "`{path}` of {source} cannot be read: {error}"),
                None => write!(f, "the files of {source} cannot be listed: {error}"),
            },
            CheckError::Library(error) => write!(f, "the library is damaged: {error}"),
            CheckError::LibraryTypes(error) => error.fmt(f),
        }
    }
}

impl error::Error for CheckError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            CheckError::PackageFile(error)
            | CheckError::Lock(error)
            | CheckError::Dependency { error, .. } => Some(error),
            CheckError::Load(error) => Some(error),
            CheckError::Source(error) => Some(error),
            CheckError::Library(error) => Some(*error),
            CheckError::LibraryTypes(error) => Some(error),
        }
    }
}

impl From<LoadError> for CheckError {
    fn from(error: LoadError) -> CheckError {
        CheckError::Load(error)
    }
}

impl From<LibraryDefect> for CheckError {
    fn from(error: LibraryDefect) -> CheckError {
        CheckError::LibraryTypes(error)
    }
}

/// Checks the package whose files `package` holds, from its root.
///
/// # Errors
///
/// If there is no program to speak of ([`CheckError`]). What is wrong in the
/// package is in [`Checked::diagnostics`]. Without `ryo.toml` there is no
/// package (§4.1(1)): that is the one diagnostic then, and no other file is
/// read.
///
/// A dependency by a path that leads out of the package cannot be reached: it
/// takes a directory to start from ([`check_at`]).
pub fn check(package: &dyn FileLayer) -> Result<Checked, CheckError> {
    let library = ryo_sig::std_library().map_err(CheckError::Library)?;
    check_with(package, library, ryo_std::prelude::FILES, PASSES)
}

/// [`check`], for a package that lies in the directory `root`. The path of a
/// dependency that begins with `..` starts from there and is read from the
/// disk; whatever is in the package is still read through `package`.
///
/// # Errors
///
/// Those of [`check`].
pub fn check_at(package: &dyn FileLayer, root: &Path) -> Result<Checked, CheckError> {
    let library = ryo_sig::std_library().map_err(CheckError::Library)?;
    check_all(
        package,
        Some(root),
        library,
        ryo_std::prelude::FILES,
        PASSES,
    )
}

/// [`check`], with the library and the lists of the prelude's files and of the
/// passes.
fn check_with(
    package: &dyn FileLayer,
    library: &Library<'_>,
    prelude: &[PreludeFile],
    passes: &[Pass],
) -> Result<Checked, CheckError> {
    check_all(package, None, library, prelude, passes)
}

fn check_all(
    package: &dyn FileLayer,
    root: Option<&Path>,
    library: &Library<'_>,
    prelude: &[PreludeFile],
    passes: &[Pass],
) -> Result<Checked, CheckError> {
    let mut sources = SourceDb::new();
    let mut ran = Vec::new();

    let About {
        outline,
        config,
        diagnostics: mut found,
        missing,
    } = read_package_file(package, &mut sources)?;

    // Stage::Syntax.
    let mut about = describe(&outline);
    // What lies below a directory that is no package belongs to nothing.
    let nothing = MemoryLayer::new();
    let package: &dyn FileLayer = if missing { &nothing } else { package };
    let files = load(package, &about.without_modules, "", &mut sources)?;
    let loaded = deps::load(&outline, package, root, &mut sources)?;
    found.extend(loaded.diagnostics);
    for (one, place) in about.dependencies.iter_mut().zip(&loaded.direct) {
        one.package = *place;
    }
    let dependencies = loaded.packages;
    let prelude: MemoryLayer = prelude.iter().map(|one| (one.path, one.text)).collect();
    let prelude = load(&prelude, &[], PRELUDE, &mut sources)?;
    found.extend(files.diagnostics().chain(prelude.diagnostics()).cloned());
    ran.push(Stage::Syntax);

    // Stage::Names.
    let mut packages = vec![(&about, &files)];
    packages.extend(dependencies.iter().map(|one| (&one.package, &one.files)));
    let input = Input {
        packages: &packages,
        prelude: &prelude,
        library,
    };
    let resolved = names::resolve(&input, &mut sources);
    found.extend(resolved.diagnostics);
    ran.push(Stage::Names);

    // Stage::Types.
    let Declared {
        program,
        answers,
        diagnostics,
    } = decl::declare(&input, &sources, resolved.program, &resolved.names)?;
    found.extend(diagnostics);
    ran.push(Stage::Types);

    // Stage::Bodies (T-SE-04, and the literals of T-SE-08) goes here. Bodies
    // make types too, so `Answers::over_limit` is asked once behind it.
    // Stage::Instances (T-SE-05) goes here.
    // Stage::Effects (T-SE-06 and T-SE-07) goes here.
    // Stage::Web (the tasks of `ryo_sema::web`) goes here.
    // Stage::Data (the tasks of `ryo_sema::data`) goes here.

    // Functions and what else has a body have no kinds before `Stage::Bodies`,
    // so the program cannot be verified.
    let program = program.finish_unchecked();
    let view = View {
        sources: &sources,
        outline: &outline,
        files: &files,
        dependencies: &dependencies,
        names: &resolved.names,
        program: &program,
        answers: &answers,
    };
    for pass in passes {
        (pass.run)(&view, &mut found);
    }

    in_order(&mut found, &sources);
    let unread = about.dependencies.into_iter();
    let unread = unread.filter(|one| one.package.is_none());
    Ok(Checked {
        sources,
        outline,
        config,
        files,
        dependencies,
        prelude,
        names: resolved.names,
        bodies: resolved.bodies,
        program,
        answers,
        diagnostics: found,
        ran,
        unread: unread.map(|one| one.name).collect(),
    })
}

/// Sorts diagnostics, and leaves one of those that are equal.
fn in_order(found: &mut Vec<Diagnostic>, sources: &SourceDb) {
    sort_diagnostics(found, sources);
    // The order is total, so equal ones are neighbours.
    found.dedup();
}

/// What `ryo.toml` says, and what is wrong in it.
pub(crate) struct About {
    pub(crate) outline: Outline,
    pub(crate) config: Option<Config>,
    pub(crate) diagnostics: Vec<Diagnostic>,
    /// Whether there is no such file.
    pub(crate) missing: bool,
}

/// Reads `ryo.toml`. If there is none, that is the one thing that is wrong,
/// and the outline is that of an empty file.
pub(crate) fn read_package_file(
    package: &dyn FileLayer,
    sources: &mut SourceDb,
) -> Result<About, CheckError> {
    let (bytes, missing) = match package.read(PACKAGE_FILE) {
        Ok(bytes) => (bytes, false),
        Err(error) if error.kind() == io::ErrorKind::NotFound => (Vec::new(), true),
        Err(error) => return Err(CheckError::PackageFile(error)),
    };
    let loaded = sources
        .load(PACKAGE_FILE, bytes)
        .map_err(CheckError::Source)?;
    let reading = config::read_for_check(sources, loaded.file);
    let mut about = About {
        outline: reading.outline,
        config: reading.config,
        diagnostics: loaded.diagnostics,
        missing,
    };
    if missing {
        // What the file would have named is not known.
        about.outline.dependencies_complete = false;
        let message = "there is no `ryo.toml` here, so this is not the root of a package";
        let missing = Diagnostic::new(codes::CFG0009, Span::empty(loaded.file, 0), message);
        about.diagnostics.push(missing);
    } else {
        about.diagnostics.extend(reading.diagnostics);
    }
    Ok(about)
}

/// The directories of a package that hold no modules (§25.1). `None` if
/// `ryo.toml` names one of them in a way that nobody can read.
pub(crate) fn directories_without_modules(outline: &Outline) -> Option<Vec<String>> {
    let assets = outline.assets_dir.as_ref()?.value.clone();
    Some(vec![assets, MIGRATIONS.to_owned()])
}

/// The package as far as names depend on it. What is behind its dependencies
/// is not known yet.
pub(crate) fn describe(outline: &Outline) -> Package {
    let named = |one: &config::Dependency| Dependency {
        name: one.name.value.clone(),
        key: one
            .name
            .key
            .or(one.name.span)
            .unwrap_or(Span::empty(outline.file, 0)),
        package: None,
    };
    let name = outline.name.as_ref();
    let edition = outline.edition.as_ref();
    Package {
        name: name.map(|one| one.value.clone()).unwrap_or_default(),
        edition: edition.map_or("", |one| one.value.as_str()).to_owned(),
        without_modules: directories_without_modules(outline)
            .unwrap_or_else(|| vec![MIGRATIONS.to_owned()]),
        dependencies: outline.dependencies.iter().map(named).collect(),
        dependencies_complete: outline.dependencies_complete,
    }
}
