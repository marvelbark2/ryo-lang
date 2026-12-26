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
//! - **It counts for every package that depends on it, too.** A dependency by a
//!   path can lie outside of the package. The last check says where, so what
//!   happens there on the disk asks for a check, and what is found there is
//!   published there. What the check that is running reads is known at its end,
//!   so what happens until then is kept. After one that has failed nobody knows
//!   it, so whatever happens on the disk asks for the next.
//! - **What is found in a dependency is about its file and not about what is
//!   typed**, wherever it lies (an interim reading; `check` says why). So
//!   typing in one asks only for a check of the package that it is itself, and
//!   what others have found is left out while the document has another text than
//!   the file had.
//! - **What was sent is known by file.** A list is sent for every open
//!   document after each check, so that the editor learns which text was
//!   checked, and for any other file only if something changes. If a file is
//!   now published under another URI, the list under the old one is emptied
//!   first.
//! - **A list is made anew when the editor calls a file otherwise**, if it
//!   names a place in it as one that has to do with something. A check says all
//!   of this again, but none is asked for by what is typed in a dependency.
//! - **A version is said only if it is true**: every package that the document
//!   counts for has been checked since the document was opened, and the version
//!   is the lowest that these checks were given. If something is there that was
//!   found in the file, it is the version that has the text of the file.
//! - **The client is asked to watch the dependencies**, each with all that is in
//!   it, for the hash in `ryo.lock` is one of all files. An editor looks only
//!   into its folders by itself, and only for the names that it was told. What
//!   happens between the check and the answer of the client nobody sees, so
//!   that answer asks for one more. What somebody types into `ryo.toml` is
//!   watched once it is saved: half a path can be that of a whole disk.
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

use self::check::{Entry, Found, Job, Outcome, counts};
use self::schedule::{Reason, Schedule};
use crate::protocol::documents::{Document, Documents};
use crate::protocol::message::{Client, Grade, demand, json, log, notice, show};
use crate::protocol::position::Range;
use crate::protocol::uri::{self, above};
use ryo_base::Encoding;
use ryo_driver::check::PACKAGE_FILE;
use std::collections::btree_map::Entry as Slot;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;
use std::time::Instant;

/// An empty list.
const NOTHING: &str = "[]";

/// The directories and files of tools that no package has a use for. A program
/// that works with a repository changes some of them all the time.
const OF_TOOLS: [&str; 2] = [".git", ".DS_Store"];

/// What a byte order mark is.
const MARK: char = '\u{feff}';

/// The kept packages, and what is published of them.
#[derive(Debug)]
pub(crate) struct Diagnostics {
    encoding: Encoding,
    /// Whether the client takes the places that a diagnostic is related to.
    related: bool,
    /// Whether the client can be asked to watch a directory.
    watches: bool,
    /// The directories of the workspace.
    folders: Vec<String>,
    /// Whether the packages of the folders are kept. From then on the client can
    /// be asked for something.
    of_folders: bool,
    /// The packages by their directories.
    kept: BTreeMap<String, Kept>,
    /// How often a package was new.
    number: u64,
    schedule: Schedule,
    /// The paths of what has happened on the disk since the check began that is
    /// running, if one is.
    meanwhile: Option<BTreeSet<String>>,
    /// The directories that the client was last asked to watch, and how often it
    /// was asked for that.
    watched: (BTreeSet<String>, u64),
    /// Those that were new in what it has not answered yet, by its number.
    unanswered: BTreeMap<u64, BTreeSet<String>>,
    /// What was sent last, by the paths of the files. A file that is not here
    /// has an empty list.
    sent: BTreeMap<String, Sent>,
    /// What places in the open documents are called by, by their paths.
    names: BTreeMap<String, Name>,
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
    /// The directories to watch for it: those of the last `ryo.toml` that was
    /// saved, and what a typed one has named since then that is a package.
    watch: BTreeSet<String>,
}

impl Kept {
    /// The files outside of the package, which is at `root`, in which the last
    /// check found something.
    fn outside(&self, root: &str) -> BTreeSet<String> {
        let files = self.found.iter().flat_map(|found| found.files.keys());
        let files = files.filter(|path| uri::below(root, path).is_none());
        files.cloned().collect()
    }

    /// Whether what the last check found in the file at `path` can be said of the
    /// text that the editor has of it.
    fn is_about(&self, path: &str, document: Option<&Document>) -> bool {
        let saved = self.found.as_ref().and_then(|found| found.saved.get(path));
        let (Some(saved), Some(document)) = (saved, document) else {
            return true;
        };
        **saved == *document.text.strip_prefix(MARK).unwrap_or(&document.text)
    }
}

/// A list as it was sent.
#[derive(Debug)]
struct Sent {
    uri: String,
    list: String,
}

/// What the editor calls an open document, and whether it sees a byte order mark
/// there, for then the first line is counted otherwise.
#[derive(Debug, PartialEq, Eq)]
struct Name {
    uri: String,
    marked: bool,
}

impl Name {
    fn of(document: &Document) -> Name {
        Name {
            uri: document.uri.clone(),
            marked: document.text.starts_with(MARK),
        }
    }
}

/// The watchers of a directory, as JSON: of all that is in it, and of the
/// directory itself, which can come and go. A pattern says nothing of what it
/// begins from, so the second begins one directory further out.
fn watchers(directory: &str) -> Vec<String> {
    let watcher = |directory: &str, pattern: &str, more: &str| {
        let (directory, pattern) = (json(&uri::of(directory)), json(pattern));
        format!(r#"{{"globPattern":{{"baseUri":{directory},"pattern":{pattern}}}{more}}}"#)
    };
    let mut all = vec![watcher(directory, "**/*", "")];
    if let Some(around) = uri::parent(directory)
        && let Some(name) = uri::below(around, directory)
    {
        // Between brackets a character stands for itself.
        let mut pattern = String::new();
        for one in name.chars() {
            match one {
                '*' | '?' | '[' | '{' | '}' => pattern.extend(['[', one, ']']),
                one => pattern.push(one),
            }
        }
        // Made (1) or deleted (4).
        all.push(watcher(around, &pattern, r#","kind":5"#));
    }
    all
}

/// Whether what is at `path` belongs to a tool, as it is seen from `directory`:
/// the names count from the innermost directory that has both in it. What lies
/// around them can be called as it likes.
fn of_tools(directory: &str, path: &str) -> bool {
    let has_it = |one: &&str| *one == directory || uri::below(one, directory).is_some();
    let around = std::iter::once(path).chain(above(path)).find(has_it);
    let names = around.and_then(|around| uri::below(around, path));
    names.is_some_and(|names| names.split('/').any(|name| OF_TOOLS.contains(&name)))
}

impl Diagnostics {
    pub(crate) fn new(client: &Client) -> Diagnostics {
        let folders = client.folders.iter().filter_map(|one| uri::path(one));
        Diagnostics {
            encoding: client.encoding,
            related: client.related,
            watches: client.watches && client.watches_directories,
            folders: folders.collect(),
            of_folders: false,
            kept: BTreeMap::new(),
            number: 0,
            schedule: Schedule::default(),
            meanwhile: None,
            watched: (BTreeSet::new(), 0),
            unanswered: BTreeMap::new(),
            sent: BTreeMap::new(),
            names: BTreeMap::new(),
            said: BTreeSet::new(),
        }
    }

    /// From now on the packages of the folders are kept too. Asks for a check of
    /// each. Gives the messages to send.
    pub(crate) fn keep_folders(&mut self, documents: &Documents, now: Instant) -> Vec<String> {
        self.of_folders = true;
        let mut messages = self.look_up(documents, now);
        self.watch(&mut messages);
        for root in self.roots_of_folders(&mut Lookup::new(documents)) {
            self.schedule.ask(&root, Reason::Changed, now);
        }
        messages
    }

    /// Something happened to the files at these paths: on the disk if they are
    /// `saved`, or else in the editor. Asks for a check of every package that
    /// they count for, and of every one that has them in a dependency, if it can
    /// find something new. Gives the messages to send.
    pub(crate) fn touch(
        &mut self,
        paths: &[String],
        saved: bool,
        documents: &Documents,
        now: Instant,
    ) -> Vec<String> {
        let mut messages = self.look_up(documents, now);
        self.watch(&mut messages);
        if !saved {
            for path in paths {
                self.rename(path, documents, &mut messages);
            }
        }
        let mut users: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for (root, kept) in &self.kept {
            for directory in kept.found.iter().flat_map(|found| &found.dependencies) {
                users.entry(directory).or_default().push(root);
            }
        }
        let mut later: BTreeSet<&str> = BTreeSet::new();
        for path in paths {
            // Those for which it is a file of a dependency. That is always found
            // before the package, for it is further in.
            let mut apart: BTreeSet<&str> = BTreeSet::new();
            // This file says whether its directory is one.
            let is_manifest = path.ends_with(&format!("/{PACKAGE_FILE}"));
            // And after a check that has failed it is not known what is one.
            let is_unknown = |kept: &Kept| is_manifest || kept.trouble.is_some();
            // A directory can come or go as a whole, and then it is the path.
            for directory in std::iter::once(path.as_str()).chain(above(path)) {
                // Somebody can still have such a file open.
                if saved && of_tools(directory, path) {
                    continue;
                }
                for user in users.get(directory).into_iter().flatten() {
                    apart.insert(user);
                    if counts(directory, path) {
                        later.insert(user);
                    }
                }
                if let Some(kept) = self.kept.get(directory)
                    && (!apart.contains(directory) || is_unknown(kept))
                {
                    self.schedule.ask(directory, Reason::Changed, now);
                }
            }
        }
        if saved {
            // What these have read is not known.
            let unknown = self.kept.iter().filter(|(_, kept)| kept.trouble.is_some());
            let unknown = unknown.map(|(root, _)| root.as_str());
            later.extend(unknown.filter(|root| paths.iter().any(|path| !of_tools(root, path))));
            for root in later {
                self.schedule.ask(root, Reason::Uses, now);
            }
            if let Some(meanwhile) = &mut self.meanwhile {
                meanwhile.extend(paths.iter().cloned());
            }
        }
        messages
    }

    /// The document at `path` was opened, changed or closed. If places in it are
    /// called otherwise now, this sends the lists again that name one and come
    /// from a package that has it in a dependency: no check is asked for there.
    fn rename(&mut self, path: &str, documents: &Documents, messages: &mut Vec<String>) {
        let name = documents.at(path).map(Name::of);
        if self.names.get(path) == name.as_ref() {
            return;
        }
        match name {
            Some(name) => self.names.insert(path.to_owned(), name),
            None => self.names.remove(path),
        };
        let found = self.kept.values().filter_map(|kept| kept.found.as_ref());
        let found = found.filter(|found| found.of_dependency(path));
        let files = found.flat_map(|found| &found.files);
        let names_it = |entry: &Entry| entry.related.iter().any(|place| place.path == path);
        let files = files.filter(|(_, list)| list.iter().any(names_it));
        let files: BTreeSet<String> = files.map(|(file, _)| file.clone()).collect();
        for file in files {
            let list = self.list(&file, documents);
            if self.sent.get(&file).is_none_or(|sent| sent.list == list) {
                continue;
            }
            let document = documents.at(&file);
            let version = document.and_then(|one| self.version(&file, one, documents));
            let uri = document.map_or_else(|| uri::of(&file), |one| one.uri.clone());
            self.send(&file, uri, version, list, messages);
        }
    }

    /// Asks the client to watch the directories of the dependencies, if they are
    /// not those that it was last asked for.
    fn watch(&mut self, messages: &mut Vec<String>) {
        if !(self.watches && self.of_folders) {
            return;
        }
        let all = self.kept.values().flat_map(|kept| &kept.watch);
        let all: BTreeSet<String> = all.cloned().collect();
        let (before, count) = &mut self.watched;
        if all == *before {
            return;
        }
        let (method, last) = ("workspace/didChangeWatchedFiles", *count);
        *count += 1;
        // First the new ones, so that no moment is without any.
        if !all.is_empty() {
            let watchers: Vec<String> = all.iter().flat_map(|one| watchers(one)).collect();
            let params = format!(
                r#"{{"registrations":[{{"id":"ryo-dependencies-{count}","method":"{method}","registerOptions":{{"watchers":[{}]}}}}]}}"#,
                watchers.join(","),
            );
            let id = format!("ryo-watch-{count}");
            messages.push(demand(&id, "client/registerCapability", &params));
            let new = all.difference(before).cloned().collect();
            self.unanswered.insert(*count, new);
        }
        if !before.is_empty() {
            let params = format!(
                r#"{{"unregisterations":[{{"id":"ryo-dependencies-{last}","method":"{method}"}}]}}"#
            );
            let id = format!("ryo-unwatch-{last}");
            messages.push(demand(&id, "client/unregisterCapability", &params));
        }
        *before = all;
    }

    /// The client has answered the request `id` of the server. If it watches a
    /// directory only from now on, this asks for a check of every package that
    /// has read what was there before.
    pub(crate) fn answered(&mut self, id: &str, now: Instant) {
        let number = id.strip_prefix("ryo-watch-").and_then(|id| id.parse().ok());
        let Some(new) = number.and_then(|number: u64| self.unanswered.remove(&number)) else {
            return;
        };
        for (root, kept) in &self.kept {
            if !kept.watch.is_disjoint(&new) {
                self.schedule.again(root, Reason::Uses, now);
            }
        }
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
        self.meanwhile = Some(BTreeSet::new());
        let known = kept.found.as_ref().map(|found| found.dependencies.clone());
        let known = known.unwrap_or_default();
        Some(Job::new(root, kept.number, known, documents))
    }

    /// Takes the outcome of the check that was running. Asks for another if
    /// something has happened since then that it did not know to be of the
    /// package. Gives the messages to send.
    pub(crate) fn finish(
        &mut self,
        outcome: Outcome,
        documents: &Documents,
        now: Instant,
    ) -> Vec<String> {
        self.schedule.finished();
        let meanwhile = self.meanwhile.take().unwrap_or_default();
        let Outcome {
            root,
            number,
            documents: given,
            result,
        } = outcome;
        let kept = self.kept.get_mut(&root);
        let Some(kept) = kept.filter(|kept| kept.number == number) else {
            return Vec::new();
        };
        // While it ran, only the check before it could say which documents are of a
        // dependency. After one that has failed nobody can.
        let is_own = |path: &str| match &result {
            Ok(found) => !found.of_dependency(path),
            Err(_) => true,
        };
        let open = documents.files().map(|(path, one)| (path, one.stamp));
        let open = open.filter(|(path, _)| uri::below(&root, path).is_some());
        let given = given.iter().map(|(path, stamp)| (path.as_str(), *stamp));
        let given = given.filter(|(path, _)| is_own(path));
        if !given.eq(open.filter(|(path, _)| is_own(path))) {
            self.schedule.again(&root, Reason::Changed, now);
        }
        let is_old = match &result {
            Ok(found) => meanwhile.iter().any(|path| found.uses(path)),
            Err(_) => meanwhile.iter().any(|path| !of_tools(&root, path)),
        };
        if is_old {
            self.schedule.again(&root, Reason::Uses, now);
        }
        let mut messages = Vec::new();
        match result {
            Ok(found) => {
                if let Some(unchecked) = &found.unchecked
                    && self.said.insert(root.clone())
                {
                    messages.push(log(Grade::Info, unchecked));
                }
                let mut outside = kept.outside(&root);
                if found.is_saved {
                    kept.watch.clear();
                }
                kept.watch.extend(found.watch.iter().cloned());
                kept.found = Some(found);
                kept.trouble = None;
                outside.extend(kept.outside(&root));
                messages.extend(self.publish(&root, &outside, documents));
                self.watch(&mut messages);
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
        let gone = self.kept.iter().filter(|(root, _)| !roots.contains(*root));
        let gone = gone.map(|(root, kept)| (root.clone(), kept.outside(root)));
        let gone: Vec<(String, BTreeSet<String>)> = gone.collect();
        for (root, _) in &gone {
            self.kept.remove(root);
            self.schedule.forget(root);
        }
        for root in roots {
            if let Slot::Vacant(slot) = self.kept.entry(root) {
                self.schedule.ask(slot.key(), Reason::Changed, now);
                self.number += 1;
                slot.insert(Kept {
                    number: self.number,
                    found: None,
                    trouble: None,
                    watch: BTreeSet::new(),
                });
            }
        }
        let published = gone.iter();
        let published =
            published.flat_map(|(root, outside)| self.publish(root, outside, documents));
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
    /// `root` and those `outside`, after something about that package has
    /// changed.
    fn publish(
        &mut self,
        root: &str,
        outside: &BTreeSet<String>,
        documents: &Documents,
    ) -> Vec<String> {
        let concerns = |path: &str| uri::below(root, path).is_some() || outside.contains(path);
        let mut messages = Vec::new();
        let found = self.kept.get(root).and_then(|kept| kept.found.as_ref());
        let files = found.into_iter().flat_map(|found| found.files.keys());
        let files = files.chain(self.sent.keys());
        let files = files.filter(|path| concerns(path) && documents.at(path).is_none());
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
            if concerns(path) {
                let list = self.list(path, documents);
                let version = self.version(path, document, documents);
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

    /// The packages that have a say about the file at `path`: those that it is
    /// in, and those that found something in it as a file of a dependency. Not
    /// those that found something in another text of it than the editor has.
    fn packages(&self, path: &str, documents: &Documents) -> impl Iterator<Item = &Kept> {
        let document = documents.at(path);
        let around = above(path).filter_map(|directory| self.kept.get(directory));
        let users = self.kept.iter().filter(move |(root, kept)| {
            let found = kept.found.as_ref();
            uri::below(root, path).is_none()
                && found.is_some_and(|found| found.files.contains_key(path))
        });
        let all = around.chain(users.map(|(_, kept)| kept));
        all.filter(move |kept| kept.is_about(path, document))
    }

    /// What there is to say of the file at `path`, as JSON.
    fn list(&self, path: &str, documents: &Documents) -> String {
        let of = |kept: &Kept| {
            let found = kept.found.as_ref();
            let list = found.and_then(|found| found.files.get(path));
            list.cloned().unwrap_or_default()
        };
        let lists: Vec<Vec<Entry>> = self.packages(path, documents).map(of).collect();
        let several = lists.len() > 1;
        let mut list = lists.concat();
        if several {
            list.sort();
        }
        let entry = |one: &Entry| self.entry(path, one, documents);
        let mut all: Vec<String> = list.iter().map(entry).collect();
        if several {
            // What the client sees counts, and it may not see all of an entry.
            all.dedup();
        }
        format!("[{}]", all.join(","))
    }

    /// A range in the file at `path` as the editor counts it: with the byte order
    /// mark, if it has a text with one.
    fn range(&self, path: &str, range: Range, documents: &Documents) -> String {
        let marked = documents
            .at(path)
            .is_some_and(|one| one.text.starts_with(MARK));
        json(&match marked {
            true => range.behind_mark(self.encoding),
            false => range,
        })
    }

    /// A diagnostic in the file at `path` as JSON.
    fn entry(&self, path: &str, entry: &Entry, documents: &Documents) -> String {
        let mut related = String::new();
        if self.related && !entry.related.is_empty() {
            let place = |place: &check::Place| {
                let uri = documents.at(&place.path).map(|one| one.uri.clone());
                format!(
                    r#"{{"location":{{"uri":{},"range":{}}},"message":{}}}"#,
                    json(&uri.unwrap_or_else(|| uri::of(&place.path))),
                    self.range(&place.path, place.range, documents),
                    json(&place.message),
                )
            };
            let places: Vec<String> = entry.related.iter().map(place).collect();
            related = format!(r#","relatedInformation":[{}]"#, places.join(","));
        }
        format!(
            r#"{{"range":{},"severity":{},"code":"{}","source":"ryo","message":{}{related}}}"#,
            self.range(path, entry.range, documents),
            if entry.error { 1 } else { 2 },
            entry.code,
            json(&entry.message),
        )
    }

    /// The version of the document at `path` that its list is about.
    fn version(&self, path: &str, document: &Document, documents: &Documents) -> Option<i64> {
        let (mut lowest, mut saved) = (None, false);
        for kept in self.packages(path, documents) {
            let found = kept.found.as_ref()?;
            if found.of_dependency(path) {
                saved |= found.files.contains_key(path);
                continue;
            }
            let seen = found.seen.get(path)?;
            if seen.opened != document.stamp.opened {
                return None;
            }
            lowest = Some(lowest.map_or(seen.version, |lowest: i64| lowest.min(seen.version)));
        }
        // The text of the file is that of the document as it is now.
        lowest.filter(|lowest| !saved || *lowest == document.stamp.version)
    }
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
