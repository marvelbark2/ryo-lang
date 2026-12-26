//! What `ryo check` does with its options, and what it says (§29.2).
//!
//! Diagnostics are written for people to the console's error stream, or, with
//! [`Options::json`], as one document to its output, in the form that
//! `crates/ryo-base/docs/diagnostics-json.md` describes.
//!
//! As long as a stage is missing, a package without errors is not known to be
//! right, and the command says which stages did not run. An option whose work
//! nobody has built is refused and not passed over: a build that asks for a
//! check must not go on without it. Each such option has a sentence of its own.
//!
//! # How it ends
//!
//! | Exit code | When | With `--json` the output is |
//! |---|---|---|
//! | 0 | There is no error | the document |
//! | 1 | There is an error | the document |
//! | 2 | An option was not done, and there is no error | the document |
//! | 2 | The package could not be read | empty |
//!
//! A wrong call ends with 2 too, before anything is read. [`ENDS`] says the
//! same in the help of the command.

use super::{Checked, DiskLayer, check_at, in_order};
use crate::command::{Console, Exit, count};
use ryo_base::render::{TerminalOptions, json_string, terminal_string};
use ryo_base::{Diagnostic, Severity};
use std::io;
use std::path::{Path, PathBuf};

/// How the command ends, for its help.
pub const ENDS: &str = "\
Exit codes:
  0  there is no error
  1  there is an error
  2  the package could not be read, or an option could not be done

With --json there is a document on the output in each of these cases, unless
the package could not be read: then the output is empty.";

/// The options of `ryo check`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Options {
    /// Write the diagnostics as JSON.
    pub json: bool,
    /// Compare tables and SQL with the database of `ryo.toml` as well.
    pub database: bool,
    /// Compare with `ryo.surface` instead of updating it.
    pub frozen: bool,
    /// Say what changed for users of the package since this surface.
    pub against: Option<PathBuf>,
    /// Try the code in the documentation in this directory as well.
    pub docs: Option<PathBuf>,
}

impl Options {
    /// The options among these that this version cannot do, each with what is
    /// missing. Whether `--db` can be done turns out when the database is asked.
    fn missing(&self) -> Vec<(&'static str, String)> {
        let surface = "it needs `ryo.surface`, which this version does not write";
        let documents = "this version does not read examples in documents";
        let all = [
            (self.frozen, "--frozen", surface),
            (self.against.is_some(), "--against", surface),
            (self.docs.is_some(), "--docs", documents),
        ];
        let asked = all.into_iter().filter(|(asked, ..)| *asked);
        asked.map(|(_, name, why)| (name, why.to_owned())).collect()
    }
}

/// What answers `--db`: it connects to the database of the program, runs the
/// [list of checks](super::database::database_checks) there, and gives what
/// they find as diagnostics. The error says why the database could not be
/// asked.
pub(super) type Ask<'a> = &'a dyn Fn(&Checked) -> Result<Vec<Diagnostic>, String>;

/// Runs `ryo check` on the package at `root`.
///
/// It ends as [`Exit::Refused`] if there is an error, and as [`Exit::Failed`]
/// if the package could not be checked, or not in the way that was asked for.
///
/// # Errors
///
/// Those of the console.
pub fn run(root: &Path, options: &Options, console: &mut Console<'_>) -> io::Result<Exit> {
    // Nothing connects a command to a database yet. What does goes here, and
    // `--db` is refused until then.
    run_with(root, options, None, console)
}

/// [`run`], with what answers `--db`. The option counts as done only if that
/// was asked and gave an answer.
pub(super) fn run_with(
    root: &Path,
    options: &Options,
    ask: Option<Ask<'_>>,
    console: &mut Console<'_>,
) -> io::Result<Exit> {
    let mut checked = match check_at(&DiskLayer::new(root), root) {
        Ok(checked) => checked,
        Err(error) => {
            console.say(&format!("ryo check: {error}"))?;
            return Ok(Exit::Failed);
        }
    };
    let mut missing = options.missing();
    if options.database {
        let no_way = || Err("this version does not connect to a database".to_owned());
        match ask.map_or_else(no_way, |ask| ask(&checked)) {
            Ok(found) => {
                checked.diagnostics.extend(found);
                in_order(&mut checked.diagnostics, &checked.sources);
            }
            Err(why) => missing.push(("--db", why)),
        }
    }
    if options.json {
        let text = json_string(&checked.sources, &checked.diagnostics);
        console.out.write_all(text.as_bytes())?;
        console.out.flush()?;
    } else {
        let how = TerminalOptions::new(console.color);
        for one in &checked.diagnostics {
            let text = terminal_string(&checked.sources, one, how);
            console.err.write_all(text.as_bytes())?;
        }
        console.say(&summary(&checked))?;
    }
    for note in notes(&checked) {
        console.say(&format!("note: {note}"))?;
    }
    for (option, why) in &missing {
        console.say(&format!("ryo check: `{option}` was not done: {why}"))?;
    }
    Ok(if checked.has_errors() {
        Exit::Refused
    } else if missing.is_empty() {
        Exit::Good
    } else {
        Exit::Failed
    })
}

fn summary(checked: &Checked) -> String {
    let all = checked.diagnostics.iter();
    let errors = all.filter(|one| one.severity() == Severity::Error).count();
    let warnings = checked.diagnostics.len() - errors;
    let files = count(checked.files.files().count(), "source file");
    let errors = count(errors, "error");
    let warnings = count(warnings, "warning");
    format!("{files}: {errors}, {warnings}")
}

/// What a person has to know to read the answer rightly.
fn notes(checked: &Checked) -> Vec<String> {
    let mut notes = Vec::new();
    let unread: Vec<String> = checked
        .unread_dependencies()
        .map(|one| format!("`{one}`"))
        .collect();
    if !unread.is_empty() {
        let unread = unread.join(", ");
        notes.push(format!(
            "a dependency that is refused is not loaded, so what is used of {unread} was not checked"
        ));
    }
    let missing: Vec<&str> = checked.missing_stages().map(|one| one.name()).collect();
    if !missing.is_empty() {
        let ran: Vec<&str> = checked.stages().iter().map(|one| one.name()).collect();
        notes.push(format!(
            "this version checks {} only; it does not check {}, and writes no `ryo.surface`",
            listed(&ran),
            missing.join(", ")
        ));
    }
    notes
}

/// Words as a sentence lists them: `a`, `a and b`, `a, b and c`.
fn listed(words: &[&str]) -> String {
    match words {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        _ => words.concat(),
    }
}
