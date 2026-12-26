//! The diagnostics of the packages that the editor works on: those of
//! `ryo check`, all of them (§29.7, §29.1(3)).
//!
//! # Design note (T-LS-01)
//!
//! `Diagnostics` is told what the editor does, says when a check is due and
//! what it is of, takes its outcome, and gives the messages to send. It has no
//! thread, no clock and no stream; the loop in [`crate::protocol`] has those.
//!
//! - **A package is kept as long as an open document belongs to it, or a
//!   workspace folder does.** Which package a file belongs to (§4.1(1)) is
//!   looked up anew each time something happens: a `ryo.toml` can come and go,
//!   on the disk and in the editor. Without one a file belongs to its workspace
//!   folder, or else to its directory (an interim reading), and the check of
//!   that says what is missing.
//! - **A file counts for every kept package above it**, for a package reads
//!   the files of one inside it too. So what happens to a file asks for a
//!   check of all of these, and its list has what all of them say (an interim
//!   reading: each once, by range, code and message).
//! - **What was sent is known by file.** A list is sent for every open
//!   document after each check, so that the editor learns which text was
//!   checked, and for any other file only if something changes. If a file is
//!   now published under another URI, the list under the old one is emptied
//!   first.
//! - **A version is said only if it is true**: every package that the document
//!   counts for has been checked since the document was opened, and the version
//!   is the lowest that these checks were given.
//!
//! What was published stays if a check fails (an interim reading): the reason
//! is shown once, and the last thing that was known is better than nothing.
//!
//! Rejected: *diagnostics for each file alone*, by checking it when it
//! changes: a change in one file makes errors in others. *Holding back what
//! was found in an old text*: while somebody types nothing would be new enough.
//! *Asking the client for the state of its files*: it knows only what it has
//! open.
//!
//! The parts are `schedule` (when) and `check` (the thread, and what crosses
//! over to it).

pub(crate) mod check;
mod schedule;

use self::check::{Entry, Found, Job, Outcome};
use self::schedule::Schedule;
use crate::protocol::documents::{Document, Documents};
use crate::protocol::message::{Client, Grade, json, log, notice, show};
use crate::protocol::uri;
use ryo_driver::check::PACKAGE_FILE;
use std::collections::btree_map::Entry as Slot;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

/// An empty list.
const NOTHING: &str = "[]";

/// The kept packages, and what is published of them.
#[derive(Debug)]
pub(crate) struct Diagnostics {
    /// Whether the client takes the places that a diagnostic is related to.
    related: bool,
    /// The directories of the workspace.
    folders: Vec<String>,
    /// Whether the packages of the folders are kept.
    of_folders: bool,
    /// The packages by their directories.
    kept: BTreeMap<String, Kept>,
    /// How often a package was new.
    number: u64,
    schedule: Schedule,
    /// What was sent last, by the paths of the files. A file that is not here
    /// has an empty list.
    sent: BTreeMap<String, Sent>,
    /// The packages of which it was said what was not checked.
    said: BTreeSet<String>,
}

/// A package that the server keeps.
#[derive(Debug)]
struct Kept {
    /// Sets it apart from the package at the same place that was kept before.
    number: u64,
    /// What the last check found that got to its end.
    found: Option<Found>,
    /// Why the last one did not.
    trouble: Option<String>,
}

/// A list as it was sent.
#[derive(Debug)]
struct Sent {
    uri: String,
    list: String,
}

impl Diagnostics {
    pub(crate) fn new(client: &Client) -> Diagnostics {
        let folders = client.folders.iter().filter_map(|one| uri::path(one));
        Diagnostics {
            related: client.related,
            folders: folders.collect(),
            of_folders: false,
            kept: BTreeMap::new(),
            number: 0,
            schedule: Schedule::default(),
            sent: BTreeMap::new(),
            said: BTreeSet::new(),
        }
    }

    /// From now on the packages of the folders are kept too. Asks for a check of
    /// each. Gives the messages to send.
    pub(crate) fn keep_folders(&mut self, documents: &Documents, now: Instant) -> Vec<String> {
        self.of_folders = true;
        let messages = self.look_up(documents, now);
        for root in self.roots_of_folders(&mut Lookup::new(documents)) {
            self.schedule.ask(&root, now);
        }
        messages
    }

    /// Something happened to the files at these paths, on the disk or in the
    /// editor. Asks for a check of every package that they count for. Gives the
    /// messages to send.
    pub(crate) fn touch(
        &mut self,
        paths: &[String],
        documents: &Documents,
        now: Instant,
    ) -> Vec<String> {
        let messages = self.look_up(documents, now);
        for path in paths {
            for directory in above(path) {
                if self.kept.contains_key(directory) {
                    self.schedule.ask(directory, now);
                }
            }
        }
        messages
    }

    /// When the next check is due.
    pub(crate) fn due(&self) -> Option<Instant> {
        self.schedule.due()
    }

    /// The check that starts now, if one does.
    pub(crate) fn start(&mut self, documents: &Documents, now: Instant) -> Option<Job> {
        let root = self.schedule.start(now)?;
        let Some(kept) = self.kept.get(&root) else {
            // What is not kept does not wait, so this is never so.
            self.schedule.finished();
            return None;
        };
        Some(Job::new(root, kept.number, documents))
    }

    /// Takes the outcome of the check that was running. Gives the messages to
    /// send.
    pub(crate) fn finish(&mut self, outcome: Outcome, documents: &Documents) -> Vec<String> {
        self.schedule.finished();
        let Outcome {
            root,
            number,
            result,
        } = outcome;
        let kept = self.kept.get_mut(&root);
        let Some(kept) = kept.filter(|kept| kept.number == number) else {
            return Vec::new();
        };
        let mut messages = Vec::new();
        match result {
            Ok(found) => {
                if let Some(unchecked) = &found.unchecked
                    && self.said.insert(root.clone())
                {
                    messages.push(log(Grade::Info, unchecked));
                }
                kept.found = Some(found);
                kept.trouble = None;
                messages.extend(self.publish(&root, documents));
            }
            Err(why) => {
                let trouble = format!("`{root}` cannot be checked: {why}");
                if kept.trouble.as_ref() != Some(&trouble) {
                    messages.push(show(Grade::Error, &trouble));
                    kept.trouble = Some(trouble);
                }
            }
        }
        messages
    }

    /// Finds out which packages there are to keep. Asks for a check of each that
    /// is new, and publishes that there is nothing to say of the others.
    fn look_up(&mut self, documents: &Documents, now: Instant) -> Vec<String> {
        let mut lookup = Lookup::new(documents);
        let mut roots = BTreeSet::new();
        if self.of_folders {
            roots = self.roots_of_folders(&mut lookup);
        }
        for (path, _) in documents.files() {
            roots.extend(self.root_of(path, &mut lookup));
        }
        let kept = self.kept.keys();
        let gone: Vec<String> = kept.filter(|one| !roots.contains(*one)).cloned().collect();
        for root in &gone {
            self.kept.remove(root);
            self.schedule.forget(root);
        }
        for root in roots {
            if let Slot::Vacant(slot) = self.kept.entry(root) {
                self.schedule.ask(slot.key(), now);
                self.number += 1;
                slot.insert(Kept {
                    number: self.number,
                    found: None,
                    trouble: None,
                });
            }
        }
        let published = gone.iter().flat_map(|root| self.publish(root, documents));
        published.collect()
    }

    /// The package of the file at `path`.
    fn root_of<'a>(&'a self, path: &'a str, lookup: &mut Lookup<'a>) -> Option<String> {
        let directory = uri::parent(path)?;
        if let Some(root) = lookup.nearest(directory) {
            return Some(root.to_owned());
        }
        let folders = self.folders.iter();
        let around = folders.filter(|folder| uri::below(folder, path).is_some());
        // Of folders that are one in the other, the innermost.
        let folder = around.max_by_key(|folder| folder.len());
        Some(folder.map_or(directory, String::as_str).to_owned())
    }

    /// The packages of the workspace folders. A folder without one has none.
    fn roots_of_folders<'a>(&'a self, lookup: &mut Lookup<'a>) -> BTreeSet<String> {
        let folders = self.folders.iter();
        let roots = folders.filter_map(|folder| lookup.nearest(folder).map(str::to_owned));
        roots.collect()
    }

    /// The messages that bring the client up to date about the files below
    /// `root`, after something about that package has changed.
    fn publish(&mut self, root: &str, documents: &Documents) -> Vec<String> {
        let mut messages = Vec::new();
        let found = self.kept.get(root).and_then(|kept| kept.found.as_ref());
        let files = found.into_iter().flat_map(|found| found.files.keys());
        let files = files.chain(self.sent.keys());
        let files =
            files.filter(|path| uri::below(root, path).is_some() && documents.at(path).is_none());
        let files: BTreeSet<String> = files.cloned().collect();
        for path in files {
            let (uri, list) = (uri::of(&path), self.list(&path, documents));
            let same = match self.sent.get(&path) {
                Some(sent) => sent.uri == uri && sent.list == list,
                None => list == NOTHING,
            };
            if !same {
                self.send(&path, uri, None, list, &mut messages);
            }
            if self
                .sent
                .get(&path)
                .is_some_and(|sent| sent.list == NOTHING)
            {
                self.sent.remove(&path);
            }
        }
        for (path, document) in documents.files() {
            if uri::below(root, path).is_some() {
                let list = self.list(path, documents);
                let version = self.version(path, document);
                let uri = document.uri.clone();
                self.send(path, uri, version, list, &mut messages);
            }
        }
        messages
    }

    /// Sends the list of a file.
    fn send(
        &mut self,
        path: &str,
        uri: String,
        version: Option<i64>,
        list: String,
        messages: &mut Vec<String>,
    ) {
        let message = |uri: &str, version: Option<i64>, list: &str| {
            let version = version.map(|version| format!(r#""version":{version},"#));
            let version = version.unwrap_or_default();
            let params = format!(r#"{{"uri":{},{version}"diagnostics":{list}}}"#, json(uri));
            notice("textDocument/publishDiagnostics", &params)
        };
        if let Some(last) = self.sent.get(path)
            && last.uri != uri
            && last.list != NOTHING
        {
            messages.push(message(&last.uri, None, NOTHING));
        }
        messages.push(message(&uri, version, &list));
        self.sent.insert(path.to_owned(), Sent { uri, list });
    }

    /// The packages that the file at `path` counts for.
    fn packages(&self, path: &str) -> impl Iterator<Item = &Kept> {
        above(path).filter_map(|directory| self.kept.get(directory))
    }

    /// What there is to say of the file at `path`, as JSON.
    fn list(&self, path: &str, documents: &Documents) -> String {
        let of = |kept: &Kept| {
            let found = kept.found.as_ref();
            let list = found.and_then(|found| found.files.get(path));
            list.cloned().unwrap_or_default()
        };
        let lists: Vec<Vec<Entry>> = self.packages(path).map(of).collect();
        let several = lists.len() > 1;
        let mut list = lists.concat();
        if several {
            list.sort();
        }
        let mut all: Vec<String> = list.iter().map(|one| self.entry(one, documents)).collect();
        if several {
            // What the client sees counts, and it may not see all of an entry.
            all.dedup();
        }
        format!("[{}]", all.join(","))
    }

    /// A diagnostic as JSON.
    fn entry(&self, entry: &Entry, documents: &Documents) -> String {
        let mut related = String::new();
        if self.related && !entry.related.is_empty() {
            let place = |place: &check::Place| {
                let uri = documents.at(&place.path).map(|one| one.uri.clone());
                format!(
                    r#"{{"location":{{"uri":{},"range":{}}},"message":{}}}"#,
                    json(&uri.unwrap_or_else(|| uri::of(&place.path))),
                    json(&place.range),
                    json(&place.message),
                )
            };
            let places: Vec<String> = entry.related.iter().map(place).collect();
            related = format!(r#","relatedInformation":[{}]"#, places.join(","));
        }
        format!(
            r#"{{"range":{},"severity":{},"code":"{}","source":"ryo","message":{}{related}}}"#,
            json(&entry.range),
            if entry.error { 1 } else { 2 },
            entry.code,
            json(&entry.message),
        )
    }

    /// The version of the document at `path` that its list is about.
    fn version(&self, path: &str, document: &Document) -> Option<i64> {
        let mut lowest = None;
        for kept in self.packages(path) {
            let seen = kept.found.as_ref()?.seen.get(path)?;
            if seen.opened != document.stamp.opened {
                return None;
            }
            lowest = Some(lowest.map_or(seen.version, |lowest: i64| lowest.min(seen.version)));
        }
        lowest
    }
}

/// The directories that a file is in, from the innermost.
fn above(path: &str) -> impl Iterator<Item = &str> {
    std::iter::successors(uri::parent(path), |one| uri::parent(one))
}

/// Looks for the file that makes a directory a package, and remembers what it
/// saw. Good for one event.
struct Lookup<'a> {
    /// The directories in which that file is open.
    open: BTreeSet<&'a str>,
    /// Whether a directory has it on the disk. All of these are there.
    seen: BTreeMap<&'a str, bool>,
}

impl<'a> Lookup<'a> {
    fn new(documents: &'a Documents) -> Lookup<'a> {
        let manifest_in = |(path, _): (&'a str, _)| {
            let directory = uri::parent(path)?;
            (uri::below(directory, path) == Some(PACKAGE_FILE)).then_some(directory)
        };
        Lookup {
            open: documents.files().filter_map(manifest_in).collect(),
            seen: BTreeMap::new(),
        }
    }

    /// The nearest package from a directory upwards.
    fn nearest(&mut self, directory: &'a str) -> Option<&'a str> {
        let up = std::iter::successors(Some(directory), |one| uri::parent(one));
        let all: Vec<&str> = up.collect();
        // A directory that is not there has none in it that is. So the disk is
        // asked a few times where these end, and then only about the others: a
        // path can have two thousand names of which it knows none.
        let there = |one: &str| self.seen.contains_key(one) || Path::new(one).is_dir();
        let first = match there(directory) {
            true => 0,
            false => all.partition_point(|one| !there(one)),
        };
        let mut all = all.into_iter().enumerate();
        let root = all.find(|(place, one)| {
            self.open.contains(one) || (*place >= first && self.is_on_disk(one))
        });
        root.map(|(_, one)| one)
    }

    /// Whether a directory has a file `ryo.toml` on the disk.
    fn is_on_disk(&mut self, directory: &'a str) -> bool {
        let look = || Path::new(&uri::within(directory, PACKAGE_FILE)).is_file();
        *self.seen.entry(directory).or_insert_with(look)
    }
}
