//! Where `ryo deps` gets its packages from: directories as they are, and
//! repositories, each at one commit.
//!
//! What `ryo.lock` says of a repository is what is fetched, byte for byte; a
//! tag is asked for only if there is no entry, or if somebody wants a new one.
//! So a tag that was moved changes nothing for whoever has a lock.

use super::contents::{Below, Lines};
use super::git::{Git, GitError, Repository};
use super::graph::{self, Delivery, Fault, Supplied, Supply, fault_of};
use super::listing::{self, Bad};
use super::lock::{Entry, Lock};
use super::sha256::Digest;
use super::source::{self, Pin, Reach, Source, is_outside};
use super::store::{self, At, DiskError, Store, Workplace};
use super::verify::{self, Found, entry_of, no_directory, no_revision, of_path, prefix_of, take};
use super::{MAX_PACKAGES, contents};
use crate::check::{CheckError, DiskLayer};
use crate::command::Console;
use ryo_base::codes;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::{fmt, fs, io};

/// What ends the command at once.
#[derive(Debug)]
pub(super) enum Trouble {
    Check(CheckError),
    Git(GitError),
    /// Something on the disk.
    Disk(DiskError),
    /// Nobody listens any more.
    Console(io::Error),
}

impl fmt::Display for Trouble {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Trouble::Check(error) => error.fmt(f),
            Trouble::Git(error) => error.fmt(f),
            Trouble::Disk(DiskError { path, error }) => write!(f, "`{}`: {error}", path.display()),
            Trouble::Console(error) => error.fmt(f),
        }
    }
}

impl From<CheckError> for Trouble {
    fn from(error: CheckError) -> Trouble {
        Trouble::Check(error)
    }
}

impl From<GitError> for Trouble {
    fn from(error: GitError) -> Trouble {
        Trouble::Git(error)
    }
}

impl From<DiskError> for Trouble {
    fn from(error: DiskError) -> Trouble {
        Trouble::Disk(error)
    }
}

/// The supply of `ryo deps`.
pub(super) struct Resolver<'a, 'b> {
    /// The root of the application.
    pub(super) root: &'a Path,
    pub(super) package: DiskLayer,
    pub(super) lock: Option<&'a Lock>,
    /// The names of the packages that are resolved anew.
    pub(super) update: BTreeSet<&'a str>,
    /// Whether the lock has to stay as it is.
    pub(super) frozen: bool,
    pub(super) git: &'a Git,
    pub(super) console: &'a mut Console<'b>,
    /// The commits of the packages that are there by now.
    pub(super) revisions: BTreeMap<Source, String>,
    /// Is opened when the first package is fetched, or looked for.
    pub(super) store: Option<Store>,
    /// How many were asked for.
    pub(super) fetched: usize,
}

impl Supply for Resolver<'_, '_> {
    type Trouble = Trouble;
    const WHOLE: bool = false;

    fn supply(&mut self, source: &Source, room: bool) -> Result<Supplied, Trouble> {
        match source {
            Source::Path(path) => self.directory(source, path, room),
            Source::Git { address, pin } => self.repository(source, address, pin, room),
        }
    }
}

impl Resolver<'_, '_> {
    fn directory(&self, source: &Source, path: &str, room: bool) -> Result<Supplied, Trouble> {
        if is_outside(path) && holds(&self.root.join(path), self.root) {
            let mut fault = graph::holds_the_application();
            fault.is_about_the_value = true;
            return Ok(Supplied::Refused(fault));
        }
        let entry = match self.lock {
            lock if self.frozen => match entry_of(lock, source) {
                Ok(entry) => Some(entry),
                Err(fault) => return Ok(Supplied::Refused(fault)),
            },
            _ => None,
        };
        let found = if is_outside(path) {
            of_path(&self.package, Some(self.root), path, room)
        } else {
            self.below(path, room)
        };
        let contents = match self.judged(source, found)? {
            Ok(contents) => contents,
            Err(None) => return Ok(Supplied::Refused(no_directory(source))),
            Err(Some(fault)) => return Ok(Supplied::Refused(fault)),
        };
        let without = "run `ryo deps` without `--frozen`, and commit the `ryo.lock` that it writes";
        if let Some(entry) = entry
            && entry.hash != contents.hash
        {
            let fault = graph::other_contents(source, contents.hash, entry.hash, without);
            return Ok(Supplied::Refused(fault));
        }
        Ok(Supplied::Here(Delivery {
            contents,
            prefix: prefix_of(path) + "/",
            name: entry.map(|entry| (entry.name.clone(), without.to_owned())),
        }))
    }

    /// What is in a directory of the application.
    fn below(&self, path: &str, room: bool) -> Result<Found, (Option<String>, io::Error)> {
        let below = Below::new(&self.package, path);
        let directory = self.root.join(path);
        let size = |file: &str| verify::size(&directory, file);
        take(&below, &size, || below.is_there(), room)
    }

    /// The contents, or why they are refused; no reason if there are none.
    fn judged(
        &self,
        source: &Source,
        found: Result<Found, (Option<String>, io::Error)>,
    ) -> Result<Result<contents::Contents, Option<Fault>>, Trouble> {
        let found = found.map_err(|error| verify::trouble(source, error))?;
        Ok(Err(Some(match found {
            Found::Contents(contents) => return Ok(Ok(contents)),
            Found::Nothing => return Ok(Err(None)),
            Found::NoRoom => graph::no_room(source),
            Found::Refused(error) => {
                fault_of(error, source).map_err(|error| verify::trouble(source, error))?
            }
        })))
    }

    fn repository(
        &mut self,
        source: &Source,
        address: &str,
        pin: &Pin,
        room: bool,
    ) -> Result<Supplied, Trouble> {
        if let Some(fault) = no_revision(source) {
            return Ok(Supplied::Refused(fault));
        }
        if self.store.is_none() {
            self.store = Some(Store::open(self.root)?);
        }
        let known = self.lock.and_then(|lock| lock.of_source(source));
        let known = known.filter(|entry| !self.update.contains(entry.name.as_str()));
        let entry = if self.frozen || known.is_some() {
            match entry_of(self.lock, source) {
                Ok(entry) => Some(entry),
                Err(fault) => return Ok(Supplied::Refused(fault)),
            }
        } else {
            None
        };
        if let Some(entry) = entry {
            let copy = store::copy(entry.hash);
            // One that is not right is fetched again, whatever is wrong with it.
            if let Ok(Found::Contents(contents)) = self.below(&copy, room)
                && contents.hash == entry.hash
            {
                let revision = entry.revision.clone().unwrap_or_default();
                return Ok(self.delivered(source, contents, revision, Some(entry)));
            }
        }
        if !room || self.fetched >= MAX_PACKAGES {
            // Those that were fetched and refused count as well, or a package
            // from outside could keep this going for ever.
            return Ok(Supplied::Refused(graph::no_room(source)));
        }
        self.fetched += 1;
        let sentence = format!("fetching {source}");
        self.console.say(&sentence).map_err(Trouble::Console)?;
        Ok(match self.fetch(source, address, pin, entry)? {
            Ok((contents, revision)) => self.delivered(source, contents, revision, entry),
            Err(fault) => Supplied::Refused(*fault),
        })
    }

    fn delivered(
        &mut self,
        source: &Source,
        contents: contents::Contents,
        revision: String,
        entry: Option<&Entry>,
    ) -> Supplied {
        self.revisions.insert(source.clone(), revision);
        let expected = entry.map(|entry| {
            let hint = format!("run `ryo deps --update {}`", entry.name);
            (entry.name.clone(), hint)
        });
        Supplied::Here(Delivery {
            prefix: store::copy(contents.hash) + "/",
            contents,
            name: expected,
        })
    }

    /// Fetches a package and gives its copy the place that it has. If there is
    /// an entry, only what it says is taken.
    fn fetch(
        &self,
        source: &Source,
        address: &str,
        pin: &Pin,
        entry: Option<&Entry>,
    ) -> Result<Result<(contents::Contents, String), Box<Fault>>, Trouble> {
        let store = self.store.as_ref().expect("it was opened for this source");
        let workplace = store.workplace()?;
        let reach = source::address(address).unwrap_or(Reach::Network);
        let at_work = AtWork {
            repository: self.git.init(workplace.repository(), reach)?,
            workplace: &workplace,
        };
        let locked = entry.and_then(|entry| entry.revision.as_deref());
        let revision = match commit(&at_work, source, address, pin, locked)? {
            Ok(revision) => revision,
            Err(fault) => return Ok(Err(fault)),
        };
        let listed = at_work.repository()?.list(&revision)?;
        let items = match listing::read(&listed, true) {
            Ok(items) => items,
            Err(Bad::Form) => {
                let error = io::Error::other("`git ls-tree` wrote something that is no list");
                return Err(Trouble::Disk(DiskError {
                    path: workplace.repository(),
                    error,
                }));
            }
            Err(Bad::Contents(error)) => {
                let fault = fault_of(error, source);
                let fault = fault.map_err(|error| verify::trouble(source, error))?;
                return Ok(Err(Box::new(fault)));
            }
        };
        let hash = write(&at_work, &items)?;
        if let Some(entry) = entry
            && entry.hash != hash
        {
            let hint = format!(
                "the hash in the file is not that of its revision; if the package is still to be \
                 trusted, run `ryo deps --update {}`",
                entry.name
            );
            return Ok(Err(Box::new(graph::other_contents(
                source, hash, entry.hash, hint,
            ))));
        }
        // What is on the disk is what the check will find, so it is what has
        // to be right.
        let files = workplace.files();
        let read = |directory: &Path| {
            let layer = DiskLayer::new(directory);
            let paths = contents::list(&layer)?;
            contents::read(&layer, paths, &|path| verify::size(directory, path))
        };
        let contents = match read(&files) {
            Ok(contents) if contents.hash == hash => contents,
            other => {
                let why = match other {
                    Err(error) => error.to_string(),
                    Ok(_) => "this disk does not keep the files as they are".to_owned(),
                };
                return Err(io::Error::other(why)).at(&files).map_err(Trouble::Disk);
            }
        };
        let place = self.root.join(store::copy(hash));
        store.put(&workplace, hash, || {
            // As the check looks at it: not through a link.
            let below = self.below(&store::copy(hash), true);
            place.is_dir() && matches!(below, Ok(Found::Contents(found)) if found.hash == hash)
        })?;
        Ok(Ok((contents, revision)))
    }
}

/// A repository in its workplace.
struct AtWork<'a> {
    workplace: &'a Workplace<'a>,
    repository: Repository<'a>,
}

impl AtWork<'_> {
    /// The repository, if it is still where it was made. If not, git would
    /// find the settings of somebody else there.
    fn repository(&self) -> Result<&Repository<'_>, Trouble> {
        self.workplace.look().map_err(Trouble::Disk)?;
        Ok(&self.repository)
    }
}

/// Fetches the commit that is meant, and gives its id.
fn commit(
    at_work: &AtWork<'_>,
    source: &Source,
    address: &str,
    pin: &Pin,
    locked: Option<&str>,
) -> Result<Result<String, Box<Fault>>, Trouble> {
    let tag = |tag: &str| format!("refs/tags/{tag}");
    let wanted = match (locked, pin) {
        (Some(revision), _) => revision,
        (None, Pin::Rev(revision)) => revision.as_str(),
        (None, Pin::Tag(name)) => {
            at_work.repository()?.fetch(address, &tag(name))?;
            return Ok(at_work.repository()?.revision()?.ok_or_else(|| {
                let message = format!("{source} is no tag of a commit");
                let hint = "name a tag that has a commit behind it";
                Box::new(Fault::new(codes::DEP0007, message, hint))
            }));
        }
    };
    if let Err(refused) = at_work.repository()?.fetch(address, wanted) {
        // Not every server gives a commit by its id. If the tag still leads to
        // it, there is another way.
        let Pin::Tag(name) = pin else {
            return Err(refused.into());
        };
        if !refused.has_answered() {
            return Err(refused.into());
        }
        let why = match at_work.repository()?.fetch(address, &tag(name)) {
            Ok(()) if at_work.repository()?.revision()?.as_deref() == Some(wanted) => {
                return Ok(Ok(wanted.to_owned()));
            }
            Ok(()) => format!("the tag `{name}` leads to another one by now"),
            Err(error) if error.has_answered() => format!("the tag `{name}` cannot be fetched"),
            Err(error) => return Err(error.into()),
        };
        let why = format!(
            "`ryo.lock` has the revision `{wanted}`, which the server does not give, and {why}"
        );
        return Err(refused.because(&why).into());
    }
    if at_work.repository()?.revision()?.as_deref() == Some(wanted) {
        return Ok(Ok(wanted.to_owned()));
    }
    let message = format!("`{wanted}` is not the id of a commit in {source}");
    let hint = "a tag that has a text of its own has an id of its own too: write the id of the \
         commit";
    Ok(Err(Box::new(Fault::new(codes::DEP0007, message, hint))))
}

/// Writes the files of a commit, and gives the hash of what git said of them.
fn write(at_work: &AtWork<'_>, items: &[listing::Item]) -> Result<Digest, Trouble> {
    let wanted = items.iter().map(|one| (one.id.clone(), one.size)).collect();
    let mut lines = Lines::default();
    at_work
        .repository()?
        .blobs(wanted, |nth, bytes| -> Result<(), Trouble> {
            let path = &items[nth].path;
            lines.add(path, &bytes);
            at_work.workplace.write(path, &bytes).map_err(Trouble::Disk)
        })?;
    Ok(lines.finish())
}

/// Whether a directory is that of the application, or one around it, however
/// both are named. If one of them cannot be found, that shows elsewhere.
fn holds(directory: &Path, application: &Path) -> bool {
    let real = |path: &Path| -> Option<PathBuf> { fs::canonicalize(path).ok() };
    match (real(directory), real(application)) {
        (Some(directory), Some(application)) => application.starts_with(directory),
        _ => false,
    }
}
