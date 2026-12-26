//! Where the check gets its packages from: what `ryo deps` stored, and
//! directories, each held against its entry in `ryo.lock` (§25.5(2)).
//!
//! Nothing here fetches, starts a program or writes. All that is not as the
//! lock says is refused, and the hint is what to do about it.

use super::contents::{self, Below, ContentsError};
use super::graph::{self, Delivery, Fault, Supplied, Supply, fault_of};
use super::lock::{Entry, LOCK_FILE, Lock, unusable};
use super::source::{Pin, Source, is_outside, is_revision};
use super::store;
use crate::check::{CheckError, DiskLayer, FileLayer};
use ryo_base::{Diagnostic, SourceDb, Span, TextRange, codes};
use std::path::{Path, PathBuf};
use std::{fs, io};

/// What there is of a `ryo.lock`.
pub(super) enum Locked {
    /// There is no such file.
    None,
    /// What it says, and the bytes that say so.
    Read(Lock, Vec<u8>),
    /// It cannot be used, and this is the report about it.
    Wrong(Diagnostic),
}

/// Reads the lock of the application that `package` holds, and that once.
pub(super) fn read_lock(
    package: &dyn FileLayer,
    sources: &mut SourceDb,
) -> Result<Locked, CheckError> {
    let bytes = match package.read(LOCK_FILE) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Locked::None),
        Err(error) => return Err(CheckError::Lock(error)),
    };
    let is_text = str::from_utf8(&bytes).is_ok();
    // What the sources say of bytes that are no text is about source files.
    let file = sources
        .load(LOCK_FILE, bytes.clone())
        .map_err(CheckError::Source)?
        .file;
    if !is_text {
        let at = Span::new(file, TextRange::new(0, 0));
        return Ok(Locked::Wrong(unusable(at, "it is no UTF-8")));
    }
    Ok(match Lock::read(sources.file(file).text(), file) {
        Ok(lock) => Locked::Read(lock, bytes),
        Err(report) => Locked::Wrong(report),
    })
}

/// The entry that a source has, if it is one that the source can use.
pub(super) fn entry_of<'a>(lock: Option<&'a Lock>, source: &Source) -> Result<&'a Entry, Fault> {
    const RESOLVE: &str = "run `ryo deps`, and commit the `ryo.lock` that it writes";
    if let Some(fault) = no_revision(source) {
        return Err(fault);
    }
    let Some(lock) = lock else {
        let message = format!("there is no `{LOCK_FILE}`, so nothing says what {source} has to be");
        return Err(Fault::new(codes::DEP0009, message, RESOLVE));
    };
    let Some(entry) = lock.of_source(source) else {
        let message = format!("`{LOCK_FILE}` has no entry for {source}");
        return Err(Fault::new(codes::DEP0010, message, RESOLVE));
    };
    match (source, &entry.revision) {
        (
            Source::Git {
                pin: Pin::Rev(rev), ..
            },
            Some(revision),
        ) if rev != revision => Err(other_revision(source, entry, revision)),
        _ => Ok(entry),
    }
}

/// What is wrong with a `rev` that is no whole id.
pub(super) fn no_revision(source: &Source) -> Option<Fault> {
    let Source::Git {
        pin: Pin::Rev(rev), ..
    } = source
    else {
        return None;
    };
    (!is_revision(rev)).then(|| {
        let message = format!("the `rev` of {source} is not the whole id of a commit");
        let hint = "write all 40 digits of the id, in lower case: a part of it can come to mean \
             another commit, and a branch moves";
        Fault::new(codes::DEP0007, message, hint)
    })
}

fn other_revision(source: &Source, entry: &Entry, revision: &str) -> Fault {
    let message = format!("`{LOCK_FILE}` has the revision `{revision}` for {source}");
    let hint = format!("run `ryo deps --update {}`", entry.name);
    Fault::new(codes::DEP0011, message, hint)
}

/// The supply of the check.
pub(super) struct Verified<'a> {
    pub(super) lock: Locked,
    /// The application.
    pub(super) package: &'a dyn FileLayer,
    /// Its directory, if it has one.
    pub(super) root: Option<&'a Path>,
}

impl Supply for Verified<'_> {
    type Trouble = CheckError;
    const WHOLE: bool = true;

    fn supply(&mut self, source: &Source, room: bool) -> Result<Supplied, CheckError> {
        let lock = match &self.lock {
            Locked::Wrong(_) => return Ok(Supplied::Silent),
            Locked::None => None,
            Locked::Read(lock, _) => Some(lock),
        };
        let entry = match entry_of(lock, source) {
            Ok(entry) => entry,
            Err(fault) => return Ok(Supplied::Refused(fault)),
        };
        let (found, prefix) = match source {
            Source::Git { .. } => {
                let copy = store::copy(entry.hash);
                let below = Below::new(self.package, &copy);
                (
                    take(&below, &|_| None, || below.is_there(), room),
                    copy.clone(),
                )
            }
            Source::Path(path) => (
                of_path(self.package, self.root, path, room),
                prefix_of(path),
            ),
        };
        let contents = match found.map_err(|error| trouble(source, error))? {
            Found::Contents(contents) => contents,
            Found::Refused(error) => {
                return Ok(Supplied::Refused(
                    fault_of(error, source)
                        .map_err(|(path, error)| trouble(source, (path, error)))?,
                ));
            }
            Found::NoRoom => return Ok(Supplied::Refused(graph::no_room(source))),
            Found::Nothing => return Ok(Supplied::Refused(self.nothing(source))),
        };
        let resolve = match source {
            Source::Git { .. } => "`.ryo/deps/` was changed: run `ryo deps`, which fetches it \
                 again"
                .to_owned(),
            Source::Path(_) => "if the change is meant, run `ryo deps`, and commit the \
                 `ryo.lock` that it writes"
                .to_owned(),
        };
        if contents.hash != entry.hash {
            let fault = graph::other_contents(source, contents.hash, entry.hash, resolve);
            return Ok(Supplied::Refused(fault));
        }
        let hint = match source {
            Source::Git { .. } => format!("run `ryo deps --update {}`", entry.name),
            Source::Path(_) => "run `ryo deps`".to_owned(),
        };
        Ok(Supplied::Here(Delivery {
            contents,
            prefix: prefix + "/",
            name: Some((entry.name.clone(), hint)),
        }))
    }
}

impl Verified<'_> {
    fn nothing(&self, source: &Source) -> Fault {
        match source {
            Source::Git { .. } => {
                let message = format!("{source} has not been fetched");
                Fault::new(codes::DEP0012, message, "run `ryo deps`")
            }
            Source::Path(path) if self.root.is_none() && is_outside(path) => {
                let message = format!("{source} lies outside of what is checked here");
                let hint = "check the application in its directory, with `ryo check`";
                Fault::new(codes::DEP0013, message, hint)
            }
            Source::Path(_) => no_directory(source),
        }
    }
}

/// Nothing is at a path.
pub(super) fn no_directory(source: &Source) -> Fault {
    let message = format!("there is no directory {source}, seen from the application");
    let hint = "a path starts from the directory of the `ryo.toml` that it stands in; a link \
         inside of the application is not followed";
    Fault::new(codes::DEP0013, message, hint)
}

/// What the names of the files of a directory begin with, without the last
/// `/`: the application has a file `vendor/ui/a.ryo` itself.
pub(super) fn prefix_of(path: &str) -> String {
    if is_outside(path) {
        path.to_owned()
    } else {
        format!("./{path}")
    }
}

/// What is at a place.
pub(super) enum Found {
    Contents(contents::Contents),
    /// It is there, and is not taken.
    Refused(ContentsError),
    /// It is there, and the application has no room for it.
    NoRoom,
    /// There is no directory.
    Nothing,
}

type Unreadable = (Option<String>, io::Error);

/// The contents of a directory that a path leads to.
pub(super) fn of_path(
    package: &dyn FileLayer,
    root: Option<&Path>,
    path: &str,
    room: bool,
) -> Result<Found, Unreadable> {
    if !is_outside(path) {
        let below = Below::new(package, path);
        return take(&below, &|_| None, || below.is_there(), room);
    }
    let Some(root) = root else {
        return Ok(Found::Nothing);
    };
    let directory: PathBuf = root.join(path);
    match fs::metadata(&directory) {
        Ok(about) if about.is_dir() => {}
        Ok(_) => return Ok(Found::Nothing),
        Err(error) if is_absence(&error) => return Ok(Found::Nothing),
        Err(error) => return Err((None, error)),
    }
    let layer = DiskLayer::new(directory.clone());
    take(&layer, &|path| size(&directory, path), || true, room)
}

/// How long a file on the disk is.
pub(super) fn size(directory: &Path, path: &str) -> Option<u64> {
    let about = fs::metadata(directory.join(path));
    about.ok().map(|about| about.len())
}

pub(super) fn is_absence(error: &io::Error) -> bool {
    use io::ErrorKind::{NotADirectory, NotFound};
    [NotFound, NotADirectory].contains(&error.kind())
}

/// The contents of a layer, by the order of the reasons to refuse them.
pub(super) fn take(
    layer: &dyn FileLayer,
    size: &dyn Fn(&str) -> Option<u64>,
    is_there: impl Fn() -> bool,
    room: bool,
) -> Result<Found, Unreadable> {
    let taken = contents::list(layer).and_then(|paths| {
        if !is_there() {
            Ok(Found::Nothing)
        } else if !room {
            Ok(Found::NoRoom)
        } else {
            contents::read(layer, paths, size).map(Found::Contents)
        }
    });
    match taken {
        Err(ContentsError::Read { path, error }) => Err((path, error)),
        Err(refused) => Ok(Found::Refused(refused)),
        Ok(found) => Ok(found),
    }
}

pub(super) fn trouble(source: &Source, (path, error): Unreadable) -> CheckError {
    CheckError::Dependency {
        source: source.to_string(),
        path,
        error,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    /// What is compared with the file later is what was read here, not what
    /// the file held a moment after.
    #[test]
    fn the_lock_comes_with_its_own_bytes() {
        /// A file that somebody changes all the time.
        struct Changing(Cell<u8>);
        impl FileLayer for Changing {
            fn list(&self, _: &mut dyn FnMut(&str) -> bool) -> io::Result<Vec<String>> {
                Ok(vec![LOCK_FILE.to_owned()])
            }
            fn read(&self, _: &str) -> io::Result<Vec<u8>> {
                self.0.set(self.0.get() + 1);
                Ok(format!("version = 1\r\n# {}\r\n", self.0.get()).into_bytes())
            }
        }
        let mut sources = SourceDb::new();
        match read_lock(&Changing(Cell::new(0)), &mut sources).unwrap() {
            Locked::Read(lock, bytes) => {
                assert!(lock.entries().is_empty());
                assert_eq!(bytes, b"version = 1\r\n# 1\r\n");
            }
            _ => panic!("it can be used"),
        }
    }
}
