//! Owned by T-TL-01 (The driver and `ryo check`).
//!
//! What the commands of `ryo` have in common: how they end, where they write
//! to, and what is said about a command that this version does not have.
//!
//! `ryo-cli` reads the arguments and calls a function of this crate. Whatever
//! a command decides, its exit code included, is decided here, and no function
//! here ends the process.

use ryo_base::render::visible;
use std::ffi::OsStr;
use std::fmt;
use std::io::{self, Write};

/// How a command ends.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Exit {
    /// It did what it was asked to, and nothing is wrong with the package.
    Good,
    /// Something is wrong with the package, and the command has said what.
    Refused,
    /// The command could not do its work: it was called in a wrong way, a
    /// file could not be read or written, or this version cannot do it.
    Failed,
}

impl Exit {
    /// The exit code of the process.
    #[must_use]
    pub const fn code(self) -> u8 {
        match self {
            Exit::Good => 0,
            Exit::Refused => 1,
            Exit::Failed => 2,
        }
    }
}

/// Where a command writes to.
pub struct Console<'a> {
    /// What was asked for.
    pub out: &'a mut dyn Write,
    /// What there is to say to a person, diagnostics as text included.
    pub err: &'a mut dyn Write,
    /// Whether [`Console::err`] takes colours.
    pub color: bool,
}

impl Console<'_> {
    /// Writes a sentence to the errors, on a line of its own. A name in it may
    /// come from anywhere, so nothing in it reaches the terminal that the
    /// terminal would act on ([`visible`]).
    pub(crate) fn say(&mut self, sentence: &str) -> io::Result<()> {
        writeln!(self.err, "{}", visible(sentence))
    }

    /// Writes a path to the output, as [`Console::say`] writes a sentence.
    pub(crate) fn list(&mut self, path: &str) -> io::Result<()> {
        writeln!(self.out, "{}", visible(path))
    }
}

impl fmt::Debug for Console<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let mut shown = f.debug_struct("Console");
        shown.field("color", &self.color).finish_non_exhaustive()
    }
}

/// When a command writes in colour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Color {
    /// On a terminal, unless the environment asks for none.
    #[default]
    Auto,
    /// Always.
    Always,
    /// Never.
    Never,
}

impl Color {
    /// The choice with this name.
    #[must_use]
    pub fn parse(name: &str) -> Option<Color> {
        match name {
            "auto" => Some(Color::Auto),
            "always" => Some(Color::Always),
            "never" => Some(Color::Never),
            _ => None,
        }
    }

    /// Whether to write in colour: `terminal` says whether a terminal reads
    /// it, and `no_color` is the variable `NO_COLOR`, which counts unless it
    /// is empty.
    #[must_use]
    pub fn decide(self, terminal: bool, no_color: Option<&OsStr>) -> bool {
        match self {
            Color::Auto => terminal && no_color.is_none_or(OsStr::is_empty),
            Color::Always => true,
            Color::Never => false,
        }
    }
}

/// The commands that this version has.
const HERE: &[&str] = &["check", "deps", "fmt", "lsp"];

/// The commands of §29.2 that this version does not have yet.
const LATER: &[&str] = &[
    "build", "client", "db", "dev", "env", "fix", "jobs", "migrate", "openapi", "routes", "run",
    "test",
];

/// The commands of 1.0 that took a file in Ryo 0.1.
const TOOK_A_FILE: &[&str] = &["build", "check", "dev", "run", "test"];

/// The commands that only Ryo 0.1 has.
const OLD: &[&str] = &[
    "ast",
    "call",
    "format",
    "inspect",
    "logs",
    "print-config",
    "ps",
    "restart",
    "rm",
    "secret",
    "service",
    "status",
    "stop",
    "up",
    "version",
];

/// What to say about a call that this version has no answer to: one of Ryo
/// 0.1, whose commands take a file where 1.0 works on a package, or one of a
/// later version. `arguments` are those behind the name of the program;
/// `None` if there is nothing special about them.
#[must_use]
pub fn elsewhere(arguments: &[String]) -> Option<String> {
    let (command, rest) = arguments.split_first()?;
    let command = command.as_str();
    let is_file = |one: &&String| !one.starts_with('-') && one.ends_with(".ryo");
    let file = rest.iter().find(is_file);
    let called = match file {
        Some(file) if TOOK_A_FILE.contains(&command) => format!("{command} {}", visible(file)),
        _ if OLD.contains(&command) => command.to_owned(),
        _ if LATER.contains(&command) => {
            let here: Vec<String> = HERE.iter().map(|one| format!("`ryo {one}`")).collect();
            let (last, others) = here.split_last()?;
            let others = others.join(", ");
            return Some(format!(
                "`ryo {command}` is not there yet: this version has {others} and {last}."
            ));
        }
        _ => return None,
    };
    Some(format!(
        "`ryo {called}` is a command of Ryo 0.1. This tool is for Ryo 1.0, whose commands work on \
         the package in the current directory. Ryo 0.1 is in the directory `legacy/` of Ryo's \
         repository, and its releases have the tags `v0.1.*`."
    ))
}

/// `1 file`, `2 files`.
pub(crate) fn count(number: usize, one: &str) -> String {
    match number {
        1 => format!("1 {one}"),
        many => format!("{many} {one}s"),
    }
}
