//! Packages: what the driver says of one, where its files come from, and
//! its modules with their syntax trees (§4.1).
//!
//! # Design note (T-SE-02)
//!
//! Loading is the first of two steps; [`crate::names`] is the second. An
//! editor repeats either alone: [`PackageFiles::read_again`] reads one file
//! after a change, and all names are resolved anew from trees that are there.
//!
//! - **Files come through a [`FileLayer`]**, which lists paths and reads
//!   bytes and knows nothing of the language. Tests use one in memory, the
//!   command line one on disk, an editor its buffers over the disk, and all
//!   go the same way.
//! - **§4.1(5) gives the order, and never a layer.** The files are
//!   sorted before the first is read, so that ids and diagnostics do not
//!   depend on the file system.
//! - **This crate does not read `ryo.toml`.** The driver does, and fills
//!   [`Package`], a plain struct; the driver depends on this crate, so its
//!   own model of that file cannot be used here.
//! - **Trouble with the disk is a [`LoadError`], no diagnostic**: no place in
//!   a source is wrong. What is wrong *in* a file, invalid UTF-8 included, is
//!   a diagnostic, and stays with the file.
//!
//! A directory is written down as soon as a source file is in it or below
//! it. Without files of its own it is no module, but a path can lead through
//! it: a [step](Directory::is_module).
//!
//! Every directory keeps its whole path, so a chain of directories costs the
//! square of its depth. That is bounded, for a system takes no path of more
//! than a few thousand bytes.
//!
//! Rejected: a walk over the disk inside of the loader (an editor could not
//! put its buffers over it, and tests would need files); parsing on demand
//! while names are resolved (the order of file ids would follow the uses, and
//! every later step would have to be able to fail).

mod layer;

pub use layer::{DiskLayer, FileLayer, MemoryLayer, OverlayLayer};

use rustc_hash::FxHashMap;
use ryo_base::{Diagnostic, FileId, SourceDb, SourceError, Span};
use ryo_syntax::parse;
use ryo_syntax::tree::GreenTree;
use std::{error, fmt, io};

/// What `ryo.toml` says of a package, as far as names depend on it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Package {
    /// Its name.
    pub name: String,
    /// Its edition, as written.
    pub edition: String,
    /// The directories that hold no modules, by their paths from the root:
    /// that of the assets, whichever the file names or the default, and that
    /// of the migrations. [`load`] takes them.
    pub without_modules: Vec<String>,
    /// The packages that it depends on, in any order.
    pub dependencies: Vec<Dependency>,
    /// Whether [`Package::dependencies`] has every entry of the file. If not,
    /// an unknown name at the head of a path is not reported: it may be the
    /// name of an entry that could not be read, which has its own report.
    pub dependencies_complete: bool,
}

/// A package that another depends on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dependency {
    /// The name under which the package that depends on it knows it.
    pub name: String,
    /// Where `ryo.toml` writes that name.
    pub key: Span,
    /// Which of the packages of the program it is, by its place among them;
    /// `None` if it could not be loaded, which its caller has reported.
    pub package: Option<usize>,
}

/// The directories of a package that hold sources, and those on the way.
#[derive(Debug, Clone)]
pub struct PackageFiles {
    directories: Vec<Directory>,
}

/// A directory with source files in it or below it.
#[derive(Debug, Clone)]
pub struct Directory {
    /// The path of the module (§4.1(3)), empty for the root. A directory
    /// whose own name has a `.` in it, which is refused, has its relative
    /// path behind that, so that no two directories have one path.
    pub path: Box<str>,
    /// Its path from the root of the package, with `/` between the parts.
    pub directory: Box<str>,
    /// The directory that it is in, by its place in
    /// [`PackageFiles::directories`]; `None` for the root.
    pub parent: Option<usize>,
    /// Its own source files, by their names.
    pub files: Vec<ParsedFile>,
}

impl Directory {
    /// Whether it is a module: the root is, and every other with a source
    /// file of its own. Another is only a step on the way to the modules
    /// below it. That a path may name it is an interim reading.
    #[must_use]
    pub fn is_module(&self) -> bool {
        self.parent.is_none() || !self.files.is_empty()
    }

    /// Its own name, empty for the root.
    #[must_use]
    pub fn name(&self) -> &str {
        let last = self.directory.rsplit_once('/');
        last.map_or(&self.directory, |(_, name)| name)
    }
}

/// A source file with its tree.
#[derive(Debug, Clone)]
pub struct ParsedFile {
    /// Its name in its directory.
    pub name: Box<str>,
    /// The file.
    pub file: FileId,
    /// Its syntax tree.
    pub tree: GreenTree,
    /// What reading and parsing it found.
    pub diagnostics: Vec<Diagnostic>,
}

impl PackageFiles {
    /// The directories, sorted by the rule of §4.1(5): first the root, and
    /// each after the directory that it is in.
    #[must_use]
    pub fn directories(&self) -> &[Directory] {
        &self.directories
    }

    /// The files in the order of §4.1(5).
    pub fn files(&self) -> impl Iterator<Item = &ParsedFile> {
        self.directories.iter().flat_map(|one| &one.files)
    }

    /// Everything that reading and parsing the files found.
    pub fn diagnostics(&self) -> impl Iterator<Item = &Diagnostic> {
        self.files().flat_map(|one| &one.diagnostics)
    }

    /// Parses a file again whose text was [set](SourceDb::set_text) to
    /// another. Says whether the file is one of this package.
    ///
    /// # Panics
    ///
    /// If the file is of this package and not of `sources`.
    pub fn read_again(&mut self, file: FileId, sources: &SourceDb) -> bool {
        let mut files = self.directories.iter_mut().flat_map(|one| &mut one.files);
        let Some(found) = files.find(|one| one.file == file) else {
            return false;
        };
        let parsed = parse::decl::parse(sources.file(file).text(), file);
        found.tree = parsed.tree;
        found.diagnostics = parsed.diagnostics;
        true
    }
}

/// Why a package cannot be loaded.
#[derive(Debug)]
#[non_exhaustive]
pub enum LoadError {
    /// Its directories cannot be read.
    List(io::Error),
    /// A source file cannot be read.
    Read {
        /// Its path from the root of the package.
        path: String,
        /// Why.
        error: io::Error,
    },
    /// The sources do not take a file: two packages were given one prefix,
    /// or there are too many files.
    Source(SourceError),
}

impl fmt::Display for LoadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LoadError::List(error) => write!(f, "the package's files cannot be listed: {error}"),
            LoadError::Read { path, error } => write!(f, "`{path}` cannot be read: {error}"),
            LoadError::Source(error) => error.fmt(f),
        }
    }
}

impl error::Error for LoadError {
    fn source(&self) -> Option<&(dyn error::Error + 'static)> {
        match self {
            LoadError::List(error) | LoadError::Read { error, .. } => Some(error),
            LoadError::Source(error) => Some(error),
        }
    }
}

/// Reads and parses the source files of a package.
///
/// Neither the directories of `without_modules`
/// ([`Package::without_modules`]) nor what is below them is looked at, as
/// with every directory whose name begins with `.`. The root cannot be one of
/// them: an empty path and `.` name nothing. A source file has something
/// before the `.ryo` that its name ends in, be it another `.`.
///
/// `prefix` is put before the path of each file to give its name in
/// `sources`: empty for the package that is checked, and something such as
/// `deps/shop/` for another. The files are added in the order of §4.1(5).
///
/// # Errors
///
/// If the layer cannot list its files or read one, or `sources` does not
/// take one. Files that were read before stay in `sources`.
pub fn load(
    layer: &dyn FileLayer,
    without_modules: &[String],
    prefix: &str,
    sources: &mut SourceDb,
) -> Result<PackageFiles, LoadError> {
    let parts = |path: &str| -> Vec<String> {
        let parts = path.split('/').filter(|part| !["", "."].contains(part));
        parts.map(str::to_owned).collect()
    };
    let without: Vec<String> = without_modules
        .iter()
        .map(|path| parts(path).join("/"))
        .filter(|path| !path.is_empty())
        .collect();
    let mut enter = |directory: &str| {
        let name = directory.rsplit('/').next().unwrap_or_default();
        !name.starts_with('.') && without.iter().all(|one| one != directory)
    };
    let listed = layer.list(&mut enter).map_err(LoadError::List)?;

    let mut directories: Vec<(Directory, Vec<&str>)> = vec![(directory(""), Vec::new())];
    let mut places: FxHashMap<&str, usize> = FxHashMap::default();
    places.insert("", 0);
    for path in &listed {
        let (within, name) = path.rsplit_once('/').unwrap_or(("", path));
        if name.strip_suffix(".ryo").is_none_or(str::is_empty) {
            continue;
        }
        // The directories on the way, from the innermost, until one is known.
        let mut way = within;
        while !places.contains_key(way) {
            places.insert(way, directories.len());
            directories.push((directory(way), Vec::new()));
            way = above(way);
        }
        directories[places[within]].1.push(name);
    }
    directories.sort_by(|a, b| a.0.path.cmp(&b.0.path));
    for (place, (one, _)) in directories.iter().enumerate() {
        if let Some(known) = places.get_mut(&*one.directory) {
            *known = place;
        }
    }

    let mut loaded = Vec::with_capacity(directories.len());
    for (mut one, mut names) in directories {
        names.sort_unstable();
        for name in names {
            let path = match &*one.directory {
                "" => name.to_owned(),
                within => format!("{within}/{name}"),
            };
            let bytes = match layer.read(&path) {
                Ok(bytes) => bytes,
                Err(error) => return Err(LoadError::Read { path, error }),
            };
            let read = sources
                .load(format!("{prefix}{path}"), bytes)
                .map_err(LoadError::Source)?;
            let parsed = parse::decl::parse(sources.file(read.file).text(), read.file);
            let mut diagnostics = read.diagnostics;
            diagnostics.extend(parsed.diagnostics);
            one.files.push(ParsedFile {
                name: name.into(),
                file: read.file,
                tree: parsed.tree,
                diagnostics,
            });
        }
        one.parent = (!one.directory.is_empty()).then(|| places[above(&one.directory)]);
        loaded.push(one);
    }
    Ok(PackageFiles {
        directories: loaded,
    })
}

/// The path of the directory that the one at `path` is in.
fn above(path: &str) -> &str {
    path.rsplit_once('/').map_or("", |(above, _)| above)
}

/// A directory without files, whose parent is not known yet.
fn directory(path: &str) -> Directory {
    let mut module = path.replace('/', ".");
    if path.contains('.') {
        module = format!("{module} ({path})");
    }
    Directory {
        path: module.into(),
        directory: path.into(),
        parent: None,
        files: Vec::new(),
    }
}
