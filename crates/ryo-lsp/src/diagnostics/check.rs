//! One check, on the thread that has them all.
//!
//! The thread lives as long as the server and does one check after the other.
//! It gets a [`Job`], which holds the texts of the open documents, and gives
//! back an [`Outcome`] made of plain values: a checked program is large, and
//! nobody but this module needs to know what one looks like. Positions are
//! made here too, over the texts that were checked.
//!
//! What is found is what `ryo check` finds, for it is the same function over
//! the same files (§29.1(1)), with the open documents in place of what the
//! disk has. All of it is handed on (§29.1(3)).
//!
//! A dependency by a path has its files where the editor may have them open, and
//! the check calls them by other names than a file of the package has. Here a
//! file has one path. If the package reads a file of its own as one of a
//! dependency too, what is found in it twice is said once (an interim reading).
//!
//! **A dependency is read from the disk**, inside of the package or outside (an
//! interim reading): `ryo.lock` has the hash of what was saved, not of what is
//! typed. An editor may also hold a text that is not what the file has though
//! nobody typed, without its byte order mark or with other ends of lines. Which
//! directories these are is known only after a check. So a check is done again
//! if an open document has stood for a file of a dependency. A directory inside
//! of the package without a `ryo.toml` is no dependency yet: its files belong to
//! the package, and nobody else would check them.
//!
//! Positions are those of a text without a byte order mark. Whether the editor
//! sees one is known when a list is made.
//!
//! Rejected: *checking one file again*. The front end has no such way, and a
//! second one would find something else some day. *A thread for each check*:
//! a panic could end one alone then, but it is caught here just as well.

use super::MARK;
use crate::protocol::documents::{Documents, Stamp};
use crate::protocol::position::{Lines, Range};
use crate::protocol::uri;
use ryo_base::{Encoding, FileId, SourceDb, Span};
use ryo_driver::check::{
    CheckError, Checked, DiskLayer, FileLayer, MemoryLayer, OverlayLayer, PACKAGE_FILE,
};
use ryo_driver::config::DependencySource;
use ryo_driver::deps::LEFT_OUT;
use std::any::Any;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;

/// The function that checks a package, given its files and its directory:
/// [`ryo_driver::check::check_at`], or one of a test.
pub(crate) type Check = Box<dyn FnMut(&dyn FileLayer, &Path) -> Result<Checked, CheckError> + Send>;

/// The directory of a package in which `ryo deps` keeps what it has fetched.
const FETCHED: &str = ".ryo";

/// How often a check is done again at most because a dependency was not known.
/// It is done once if one is new, and more often only if the texts of the
/// editor and of the disk name different ones.
const AGAIN: usize = 3;

/// The stack of the thread. The check follows a program as deep as the parser
/// lets it nest.
pub(crate) const STACK: usize = 16 << 20;

/// An open document: its path, and what it has.
type Open = (String, Arc<str>, Stamp);

/// A package to check.
#[derive(Debug)]
pub(crate) struct Job {
    /// The directory of the package.
    pub(crate) root: String,
    /// Which time it is that the server keeps this package.
    pub(crate) number: u64,
    /// The open documents below the root, sorted by their paths.
    pub(crate) documents: Vec<Open>,
    /// The dependencies that the last check knew.
    pub(crate) dependencies: BTreeSet<String>,
}

impl Job {
    /// The package at `root` with the documents as they are now.
    pub(crate) fn new(
        root: String,
        number: u64,
        dependencies: BTreeSet<String>,
        documents: &Documents,
    ) -> Job {
        let below = documents
            .files()
            .filter(|(path, _)| uri::below(&root, path).is_some());
        let below = below.map(|(path, one)| (path.to_owned(), Arc::clone(&one.text), one.stamp));
        Job {
            documents: below.collect(),
            dependencies,
            root,
            number,
        }
    }
}

/// What came of a [`Job`].
#[derive(Debug)]
pub(crate) struct Outcome {
    /// The directory of the package.
    pub(crate) root: String,
    /// The number of the job.
    pub(crate) number: u64,
    /// The documents of the job.
    pub(crate) documents: Vec<(String, Stamp)>,
    /// What was found, or a sentence that says why there was no check.
    pub(crate) result: Result<Found, String>,
}

/// What a check has found.
#[derive(Debug, Default)]
pub(crate) struct Found {
    /// The diagnostics by the paths of their files, in the order of
    /// [`Checked::diagnostics`].
    pub(crate) files: BTreeMap<String, Vec<Entry>>,
    /// The directories that a dependency of the package, or of one of these, is
    /// in: outside of the package or should be there, and inside if they are
    /// packages. Of what was fetched those are here that have an open document.
    pub(crate) dependencies: BTreeSet<String>,
    /// The texts of those of `files` that are in one of them, without a byte
    /// order mark, as they were on the disk.
    pub(crate) saved: BTreeMap<String, Arc<str>>,
    /// Which text it was given of each open document. Those in a dependency are
    /// not here.
    pub(crate) seen: BTreeMap<String, Stamp>,
    /// The directories to watch for them: these, and those inside of the package
    /// that are no packages yet, but not what was fetched, which nobody works
    /// on. If `is_saved` is not so, one that only the package names is here only
    /// if it is a package, for the name can be half of what somebody types.
    pub(crate) watch: BTreeSet<String>,
    /// Whether `ryo.toml` was read as it is on the disk, but for its byte order
    /// mark and its ends of lines, and not as somebody is typing it.
    pub(crate) is_saved: bool,
    /// What was not checked, if there is something.
    pub(crate) unchecked: Option<String>,
}

impl Found {
    /// Whether the check can have read what is at `path` for a dependency.
    pub(crate) fn uses(&self, path: &str) -> bool {
        let mut directories = std::iter::once(path).chain(uri::above(path));
        directories.any(|one| self.dependencies.contains(one) && counts(one, path))
    }

    /// Whether the file at `path` is one of a dependency.
    pub(crate) fn of_dependency(&self, path: &str) -> bool {
        is_in(&self.dependencies, path)
    }
}

/// Whether what is at `path` counts for those that depend on the package in
/// `directory`, where it is: not what the hash of its contents leaves out.
pub(crate) fn counts(directory: &str, path: &str) -> bool {
    let mut names = uri::below(directory, path).into_iter();
    names.all(|names| !names.split('/').any(|name| LEFT_OUT.contains(&name)))
}

/// Whether one of these directories has the file at `path` in it.
fn is_in(directories: &BTreeSet<String>, path: &str) -> bool {
    uri::above(path).any(|one| directories.contains(one))
}

/// A diagnostic. The order is that of a list from several packages: by range,
/// code and message, and by the rest so that equal ones are neighbours.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Entry {
    pub(crate) range: Range,
    pub(crate) code: &'static str,
    /// The message, and each hint on a line of its own.
    pub(crate) message: String,
    pub(crate) error: bool,
    pub(crate) related: Vec<Place>,
}

/// A place that has to do with a diagnostic.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Place {
    pub(crate) path: String,
    pub(crate) range: Range,
    pub(crate) message: String,
}

/// Does a job. A panic of `check` is a sentence like an error is.
pub(crate) fn run(job: Job, encoding: Encoding, check: &mut Check) -> Outcome {
    let Job {
        root,
        number,
        documents,
        mut dependencies,
    } = job;
    let mut once = |apart: &BTreeSet<String>| -> Result<Found, String> {
        let mut buffers = MemoryLayer::new();
        for (path, text, _) in documents.iter().filter(|one| !is_in(apart, &one.0)) {
            if let Some(name) = uri::below(&root, path) {
                buffers.insert(name, text.as_bytes());
            }
        }
        // An editor can have files open in a directory that nobody has made yet.
        // The package is what is open then, for the disk has nothing.
        let package: Box<dyn FileLayer> = match Path::new(&root).is_dir() {
            true => Box::new(OverlayLayer::new(buffers, DiskLayer::new(&root))),
            false => Box::new(buffers),
        };
        let checked = check(&*package, Path::new(&root)).map_err(|error| error.to_string())?;
        let manifest = uri::within(&root, PACKAGE_FILE);
        let typed = documents.iter().find(|(path, ..)| *path == manifest);
        let is_saved = typed.is_none_or(|(path, text, _)| {
            fs::read_to_string(path).is_ok_and(|saved| plain(&saved) == plain(text))
        });
        let mut found = found(&root, &checked, encoding, &documents, is_saved);
        let given = documents.iter().filter(|one| !is_in(apart, &one.0));
        found.seen = given
            .map(|(path, _, stamp)| (path.clone(), *stamp))
            .collect();
        Ok(found)
    };
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut found: Found = once(&dependencies)?;
        for _ in 0..AGAIN {
            let known = |path: &str| is_in(&dependencies, path) == found.of_dependency(path);
            if documents.iter().all(|(path, ..)| known(path)) {
                break;
            }
            dependencies.clone_from(&found.dependencies);
            found = once(&dependencies)?;
        }
        Ok(found)
    }));
    let result = result.unwrap_or_else(|panic| {
        let why = said(&*panic);
        Err(format!("the checker has a mistake and gave up: {why}"))
    });
    let documents = documents.into_iter().map(|(path, _, stamp)| (path, stamp));
    Outcome {
        root,
        number,
        documents: documents.collect(),
        result,
    }
}

/// A text without what an editor changes though nobody has typed.
fn plain(text: &str) -> String {
    let text = text.strip_prefix(MARK).unwrap_or(text);
    text.replace("\r\n", "\n").replace('\r', "\n")
}

/// What somebody said who panicked.
fn said(panic: &(dyn Any + Send)) -> &str {
    let text = panic.downcast_ref::<String>().map(String::as_str);
    let text = text.or_else(|| panic.downcast_ref::<&str>().copied());
    text.unwrap_or("it did not say why")
}

/// The diagnostics of a checked package as plain values.
fn found(
    root: &str,
    checked: &Checked,
    encoding: Encoding,
    documents: &[Open],
    is_saved: bool,
) -> Found {
    let mut places = Places {
        root,
        sources: &checked.sources,
        encoding,
        files: BTreeMap::new(),
    };
    let mut files: BTreeMap<String, Vec<Entry>> = BTreeMap::new();
    for diagnostic in &checked.diagnostics {
        let place = places.of(diagnostic.span());
        let (path, range) = place.unwrap_or_else(|| places.start_of_package());
        let mut message = diagnostic.message().to_owned();
        for hint in diagnostic.hints() {
            message.push_str("\nhint: ");
            message.push_str(hint);
        }
        let related = diagnostic.related().iter().filter_map(|related| {
            let (path, range) = places.of(related.span)?;
            Some(Place {
                path,
                range,
                message: related.message.clone(),
            })
        });
        let entry = Entry {
            range,
            code: diagnostic.code().id(),
            message,
            error: diagnostic.is_error(),
            related: related.collect(),
        };
        files.entry(path).or_default().push(entry);
    }
    for path in places.read_twice() {
        if let Some(list) = files.get_mut(path) {
            list.sort();
            list.dedup();
        }
    }
    let (dependencies, watch) = dependencies(root, checked, documents, is_saved);
    let texts = places.files.iter().filter_map(|(file, (path, _))| {
        let of_dependency = files.contains_key(path) && is_in(&dependencies, path);
        of_dependency.then(|| (path.clone(), Arc::from(checked.sources.file(*file).text())))
    });
    Found {
        saved: texts.collect(),
        files,
        dependencies,
        seen: BTreeMap::new(),
        watch,
        is_saved,
        unchecked: unchecked(root, checked),
    }
}

/// The directories that the dependencies of the package at `root` are in, and
/// theirs. What is refused counts too: it can be mended there. But a directory
/// that holds the package is none. And those to watch, as [`Found::watch`] has
/// them.
fn dependencies(
    root: &str,
    checked: &Checked,
    documents: &[Open],
    is_saved: bool,
) -> (BTreeSet<String>, BTreeSet<String>) {
    let is_package = |directory: &str| {
        let manifest = uri::within(directory, PACKAGE_FILE);
        let open = documents.iter().any(|(path, ..)| *path == manifest);
        open || Path::new(&manifest).is_file()
    };
    let fetched = uri::within(root, FETCHED);
    // Those that were loaded are read from the disk.
    let loaded = checked.dependencies.iter().map(|one| (&one.outline, true));
    let (mut all, mut watch) = (BTreeSet::new(), BTreeSet::new());
    for (outline, is_saved) in std::iter::once((&checked.outline, is_saved)).chain(loaded) {
        let manifest = checked.sources.file(outline.file).name();
        let home = manifest.rsplit_once('/').map_or("", |(home, _)| home);
        for dependency in &outline.dependencies {
            if let DependencySource::Path(path) = &dependency.source
                && !path.value.starts_with('/')
            {
                let one = place(root, &uri::joined(home, &path.value));
                if one == root || uri::below(&one, root).is_some() {
                    continue;
                }
                let is_package = is_package(&one);
                if (is_saved || is_package) && uri::below(&fetched, &one).is_none() {
                    watch.insert(one.clone());
                }
                if is_package || uri::below(root, &one).is_none() {
                    all.insert(one);
                }
            }
        }
    }
    // `ryo.toml` does not say where these are. One that is refused, perhaps for a
    // document that is open, would not be among those that are loaded.
    for (path, ..) in documents {
        let above = uri::above(path);
        let mut above = above.take_while(|one| uri::below(&fetched, one).is_some());
        all.extend(above.find(|one| is_package(one)).map(str::to_owned));
    }
    (all, watch)
}

/// The path of what the check of the package at `root` calls `name`.
///
/// Where `..` comes after a link, the system goes on from where the link leads,
/// and the texts alone do not say where that is. So the disk is asked about a
/// name that leads out of the package. The path is still the one that the texts
/// make if that is the same file, for the editor knows it by that.
fn place(root: &str, name: &str) -> String {
    let path = uri::from(root, name);
    if path == root || uri::below(root, &path).is_some() {
        return path;
    }
    match (real(&uri::within(root, name)), real(&path)) {
        (Some(read), known) if known.as_ref() != Some(&read) => read,
        _ => path,
    }
}

/// Where a path leads if links are followed. What is not there is not a link.
fn real(path: &str) -> Option<String> {
    let mut there = std::iter::once(path).chain(uri::above(path));
    there.find_map(|there| {
        let real = fs::canonicalize(there).ok()?;
        let rest = uri::below(there, path);
        let real = real.to_str()?;
        Some(rest.map_or_else(|| real.to_owned(), |rest| uri::from(real, rest)))
    })
}

/// Turns spans into paths and ranges.
struct Places<'a> {
    root: &'a str,
    sources: &'a SourceDb,
    encoding: Encoding,
    /// The files that were asked for: their paths, and their lines.
    files: BTreeMap<FileId, (String, Lines<'a>)>,
}

impl Places<'_> {
    /// Where a span is. `None` if it is in the library, whose sources have no
    /// file on this machine.
    fn of(&mut self, span: Span) -> Option<(String, Range)> {
        let file = self.sources.get(span.file)?;
        let name = file.name();
        if name.starts_with(".std/") || name.ends_with(".sig") {
            return None;
        }
        let (path, lines) = self.files.entry(span.file).or_insert_with(|| {
            let lines = Lines::new(file, false, self.encoding);
            (place(self.root, name), lines)
        });
        Some((path.clone(), lines.range(span.range)))
    }

    /// The paths of the files asked for that the check has read under more than
    /// one name.
    fn read_twice(&self) -> BTreeSet<&str> {
        let mut once = BTreeSet::new();
        let paths = self.files.values().map(|(path, _)| path.as_str());
        paths.filter(|path| !once.insert(*path)).collect()
    }

    /// The beginning of `ryo.toml`, for what has no place in the package (an
    /// interim reading).
    fn start_of_package(&mut self) -> (String, Range) {
        let file = self.sources.find(PACKAGE_FILE);
        let start = file.and_then(|file| self.of(Span::empty(file, 0)));
        start.unwrap_or_else(|| (uri::within(self.root, PACKAGE_FILE), Range::default()))
    }
}

/// A sentence about what this version did not look at. `ryo check` has the
/// like at its end.
fn unchecked(root: &str, checked: &Checked) -> Option<String> {
    let mut parts = Vec::new();
    let missing: Vec<&str> = checked.missing_stages().map(|one| one.name()).collect();
    if !missing.is_empty() {
        parts.push(format!("{} (not in this version)", missing.join(", ")));
    }
    let unread = checked.unread_dependencies();
    let unread: Vec<String> = unread.map(|one| format!("`{one}`")).collect();
    if !unread.is_empty() {
        parts.push(format!("what is used of {}", unread.join(", ")));
    }
    let parts = parts.join("; ");
    (!parts.is_empty()).then(|| format!("not checked in `{root}`: {parts}"))
}
