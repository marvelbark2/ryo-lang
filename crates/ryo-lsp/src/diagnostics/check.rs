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
//! Rejected: *checking one file again*. The front end has no such way, and a
//! second one would find something else some day. *A thread for each check*:
//! a panic could end one alone then, but it is caught here just as well.

use crate::protocol::documents::{Documents, Stamp};
use crate::protocol::position::{Lines, Range};
use crate::protocol::uri;
use ryo_base::{Encoding, FileId, SourceDb, Span};
use ryo_driver::check::{
    CheckError, Checked, DiskLayer, FileLayer, MemoryLayer, OverlayLayer, PACKAGE_FILE,
};
use std::any::Any;
use std::collections::BTreeMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;
use std::sync::Arc;

/// The function that checks a package: [`ryo_driver::check()`], or one of a test.
pub(crate) type Check = Box<dyn FnMut(&dyn FileLayer) -> Result<Checked, CheckError> + Send>;

/// The stack of the thread. The check follows a program as deep as the parser
/// lets it nest.
pub(crate) const STACK: usize = 16 << 20;

/// A package to check.
#[derive(Debug)]
pub(crate) struct Job {
    /// The directory of the package.
    pub(crate) root: String,
    /// Which time it is that the server keeps this package.
    pub(crate) number: u64,
    /// The open documents below the root, sorted by their paths.
    pub(crate) documents: Vec<(String, Arc<str>, Stamp)>,
}

impl Job {
    /// The package at `root` with the documents as they are now.
    pub(crate) fn new(root: String, number: u64, documents: &Documents) -> Job {
        let below = documents
            .files()
            .filter(|(path, _)| uri::below(&root, path).is_some());
        let below = below.map(|(path, one)| (path.to_owned(), Arc::clone(&one.text), one.stamp));
        Job {
            documents: below.collect(),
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
    /// What was found, or a sentence that says why there was no check.
    pub(crate) result: Result<Found, String>,
}

/// What a check has found.
#[derive(Debug, Default)]
pub(crate) struct Found {
    /// The diagnostics by the paths of their files, in the order of
    /// [`Checked::diagnostics`].
    pub(crate) files: BTreeMap<String, Vec<Entry>>,
    /// Which text it was given of each open document.
    pub(crate) seen: BTreeMap<String, Stamp>,
    /// What was not checked, if there is something.
    pub(crate) unchecked: Option<String>,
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
    } = job;
    let result = catch_unwind(AssertUnwindSafe(|| {
        let mut buffers = MemoryLayer::new();
        for (path, text, _) in &documents {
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
        let open = |path: &str| {
            let place = documents.binary_search_by(|(one, ..)| one.as_str().cmp(path));
            place.is_ok()
        };
        let checked = check(&*package).map_err(|error| error.to_string())?;
        Ok(found(&root, &checked, encoding, &open))
    }));
    let result = result.unwrap_or_else(|panic| {
        let why = said(&*panic);
        Err(format!("the checker has a mistake and gave up: {why}"))
    });
    let result = result.map(|found| Found {
        seen: documents
            .into_iter()
            .map(|(path, _, stamp)| (path, stamp))
            .collect(),
        ..found
    });
    Outcome {
        root,
        number,
        result,
    }
}

/// What somebody said who panicked.
fn said(panic: &(dyn Any + Send)) -> &str {
    let text = panic.downcast_ref::<String>().map(String::as_str);
    let text = text.or_else(|| panic.downcast_ref::<&str>().copied());
    text.unwrap_or("it did not say why")
}

/// The diagnostics of a checked package as plain values.
fn found(root: &str, checked: &Checked, encoding: Encoding, open: &dyn Fn(&str) -> bool) -> Found {
    let mut places = Places {
        root,
        sources: &checked.sources,
        encoding,
        open,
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
    Found {
        files,
        seen: BTreeMap::new(),
        unchecked: unchecked(root, checked),
    }
}

/// Turns spans into paths and ranges.
struct Places<'a> {
    root: &'a str,
    sources: &'a SourceDb,
    encoding: Encoding,
    /// Whether the editor has the file at a path open.
    open: &'a dyn Fn(&str) -> bool,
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
            let path = uri::within(self.root, name);
            let lines = Lines::new(file, (self.open)(&path), self.encoding);
            (path, lines)
        });
        Some((path.clone(), lines.range(span.range)))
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
