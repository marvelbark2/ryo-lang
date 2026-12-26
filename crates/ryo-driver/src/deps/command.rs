//! What `ryo deps` does with its options, and what it says. The command is not
//! in the list of the specification: it is an interim reading that there is
//! one, and that no other command fetches or writes `ryo.lock`.
//!
//! It walks over the packages as the check does. When every one of them is
//! there and right, and only then, `ryo.lock` is written, by one renaming, and
//! only if its bytes change. After anything else the old one stands, and what
//! was fetched by then stays for the next time.
//!
//! What a library declares is not looked at here: that takes the names of all
//! packages, and `ryo check` has them.

use super::git::Git;
use super::graph::{Node, walk};
use super::lock::{Entry, LOCK_FILE, Lock};
use super::resolve::{Resolver, Trouble};
use super::store::{self, At};
use super::verify::{Locked, read_lock};
use crate::check::{About, DiskLayer, read_package_file};
use crate::command::{Console, Exit, count};
use ryo_base::render::{TerminalOptions, terminal_string};
use ryo_base::{Diagnostic, SourceDb, sort_diagnostics};
use std::collections::BTreeMap;
use std::io;
use std::path::Path;

/// How the command ends, for its help.
pub const ENDS: &str = "\
Exit codes:
  0  every dependency is there, and `ryo.lock` says what it is
  1  a dependency is refused, `ryo.toml` or `ryo.lock` cannot be used, or
     `ryo.lock` would change with --frozen
  2  git, the network or the disk failed, or --update names no package of
     `ryo.lock` or stands beside --frozen

Unless it ends with 0, `ryo.lock` stays as it is.";

/// The options of `ryo deps`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// The packages that are resolved anew, by their names in `ryo.lock`.
    pub update: Vec<String>,
    /// Fetch what `ryo.lock` says, and refuse if it would have to change.
    pub frozen: bool,
}

/// Runs `ryo deps` on the application at `root`: fetches its dependencies,
/// and writes to `ryo.lock` what each of them is.
///
/// It ends as [`Exit::Refused`] if something is wrong with a dependency or
/// with a file of the application, and as [`Exit::Failed`] if git, the network
/// or the disk stopped it, or if it was called in a wrong way.
///
/// # Errors
///
/// Those of the console.
pub fn run(root: &Path, options: &Options, console: &mut Console<'_>) -> io::Result<Exit> {
    run_with(root, options, &Git::of_this_process(), console)
}

/// [`run`], with the git to use.
///
/// # Errors
///
/// Those of the console.
pub fn run_with(
    root: &Path,
    options: &Options,
    git: &Git,
    console: &mut Console<'_>,
) -> io::Result<Exit> {
    if options.frozen && !options.update.is_empty() {
        console.say("ryo deps: `--update` changes `ryo.lock`, and `--frozen` does not allow it")?;
        return Ok(Exit::Failed);
    }
    match resolve(root, options, git, console) {
        Ok(exit) => Ok(exit),
        Err(Trouble::Console(error)) => Err(error),
        Err(trouble) => {
            console.say(&format!("ryo deps: {trouble}"))?;
            if let Trouble::Git(error) = &trouble {
                for line in error.lines() {
                    console.say(&format!("  {line}"))?;
                }
            }
            Ok(Exit::Failed)
        }
    }
}

fn resolve(
    root: &Path,
    options: &Options,
    git: &Git,
    console: &mut Console<'_>,
) -> Result<Exit, Trouble> {
    let mut sources = SourceDb::new();
    let package = DiskLayer::new(root);
    let About {
        outline,
        diagnostics,
        missing,
        ..
    } = read_package_file(&package, &mut sources)?;
    if missing || !outline.dependencies_complete || outline.name.is_none() {
        return refuse(diagnostics, &sources, console).map_err(Trouble::Console);
    }
    // Of the old lock the bytes are what counts in the end. They are those that
    // were read here: whoever changes the file from now on is not overwritten.
    let (lock, old) = match read_lock(&package, &mut sources)? {
        Locked::None => (None, None),
        Locked::Read(lock, bytes) => (Some(lock), Some(bytes)),
        Locked::Wrong(report) => {
            return refuse(vec![report], &sources, console).map_err(Trouble::Console);
        }
    };
    let is_known = |name: &str| lock.as_ref().is_some_and(|lock| lock.named(name).is_some());
    if let Some(name) = options.update.iter().find(|name| !is_known(name)) {
        let sentence = format!("ryo deps: `{LOCK_FILE}` has no package `{name}` to update");
        console.say(&sentence).map_err(Trouble::Console)?;
        return Ok(Exit::Failed);
    }

    let mut resolver = Resolver {
        root,
        package,
        lock: lock.as_ref(),
        update: options.update.iter().map(String::as_str).collect(),
        frozen: options.frozen,
        git,
        console,
        revisions: BTreeMap::new(),
        store: None,
        fetched: 0,
    };
    let graph = walk(&outline, &mut resolver, &mut sources)?;
    let revisions = resolver.revisions;
    if !graph.diagnostics.is_empty() {
        return refuse(graph.diagnostics, &sources, console).map_err(Trouble::Console);
    }

    let entry = |node: Node| Entry {
        name: node.loaded.package.name,
        revision: revisions.get(&node.source).cloned(),
        source: node.source,
        hash: node.hash,
    };
    let new = Lock::of(graph.nodes.into_iter().map(entry).collect());
    let changes = changes(&lock.unwrap_or_default(), &new, options);
    let text = new.write();
    // Without dependencies there is nothing to write down.
    let is_new = match &old {
        None => !new.entries().is_empty(),
        Some(old) => old != text.as_bytes(),
    };
    let lock = if !is_new {
        "`ryo.lock` is as it was"
    } else if options.frozen {
        "`ryo.lock` would change"
    } else {
        let path = root.join(LOCK_FILE);
        let written = store::replace(&path, old.as_deref(), text.as_bytes());
        match written.at(&path).map_err(Trouble::Disk)? {
            true => "`ryo.lock` was written",
            false => "another run has written `ryo.lock` in the meantime",
        }
    };
    let say = |sentence: &str| console.say(sentence);
    let is_refused = is_new && options.frozen;
    let done = report(&changes, new.entries().len(), lock, is_refused, say);
    done.map_err(Trouble::Console)
}

/// Says what became of the lock, and how the command ends then.
fn report(
    changes: &[String],
    packages: usize,
    lock: &str,
    is_refused: bool,
    mut say: impl FnMut(&str) -> io::Result<()>,
) -> io::Result<Exit> {
    changes.iter().try_for_each(|change| say(change))?;
    let packages = count(packages, "package");
    if is_refused {
        say(&format!(
            "ryo deps: {lock}, and `--frozen` does not allow it: run `ryo deps`, and commit the \
             file"
        ))?;
        return Ok(Exit::Refused);
    }
    say(&format!("{packages}: {lock}"))?;
    Ok(Exit::Good)
}

/// Shows what is wrong. Nothing has been written to the lock.
fn refuse(
    mut found: Vec<Diagnostic>,
    sources: &SourceDb,
    console: &mut Console<'_>,
) -> io::Result<Exit> {
    sort_diagnostics(&mut found, sources);
    found.dedup();
    let how = TerminalOptions::new(console.color);
    for one in &found {
        let text = terminal_string(sources, one, how);
        console.err.write_all(text.as_bytes())?;
    }
    let errors = count(found.len(), "error");
    console.say(&format!(
        "ryo deps: {errors}; `{LOCK_FILE}` was not touched"
    ))?;
    Ok(Exit::Refused)
}

/// What is not as it was, a sentence for each package.
fn changes(old: &Lock, new: &Lock, options: &Options) -> Vec<String> {
    let mut changes = Vec::new();
    for one in new.entries() {
        let name = &one.name;
        let source = &one.source;
        let Some(before) = old.of_source(source) else {
            let at = match &one.revision {
                Some(revision) => format!("{source}, revision {revision}"),
                None => source.to_string(),
            };
            changes.push(format!("`{name}` is new: {at}"));
            continue;
        };
        if before.name != *name {
            changes.push(format!(
                "`{name}` was called `{}` before: {source}",
                before.name
            ));
        }
        match (&before.revision, &one.revision) {
            (Some(from), Some(to)) if from != to => {
                changes.push(format!("`{name}`: revision {from} became {to}"));
            }
            (Some(revision), _) if options.update.contains(&before.name) => {
                changes.push(format!("`{name}`: revision {revision}, as before"));
            }
            _ => {}
        }
        if before.hash != one.hash {
            let (from, to) = (before.hash, one.hash);
            changes.push(format!(
                "`{name}`: contents sha256:{from} became sha256:{to}"
            ));
        }
    }
    for one in old.entries() {
        if new.of_source(&one.source).is_none() {
            let (name, source) = (&one.name, &one.source);
            changes.push(format!("`{name}` is gone, nothing depends on it: {source}"));
        }
    }
    changes
}
