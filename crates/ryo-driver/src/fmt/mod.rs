//! Owned by T-TL-01 (The driver and `ryo check`).
//!
//! `ryo fmt` (§29.2): which files of a package are laid out, and how they are
//! written back. The layout itself is made by [`ryo_syntax::fmt`].
//!
//! # Design note
//!
//! - **The files are those that the check reads**, listed by the same
//!   function: not what is in the directories of assets and migrations or in
//!   one that begins with `.` (§25.1), and nothing that is reached through a
//!   link, which can lead out of the package. If `ryo.toml` does not say which
//!   directory holds the assets, no file is touched. Other mistakes in it do
//!   no harm here.
//! - **A file with an error stays as it is**, and the errors are shown. The
//!   other files are laid out all the same.
//! - **What is written was looked at first.** The new text is parsed, and its
//!   tree compared with the old one. If they differ in anything but layout,
//!   the formatter has a mistake, and the file stays as it is.
//! - **A file is replaced whole or not at all** (`replace.rs`), and only if its
//!   bytes change, so that the time of its last change says something.
//! - **Nothing is said before every file has its new bytes.** A reader that goes
//!   away early, as `head` does, must not decide which files are laid out.
//!
//! Rejected: *writing into the file*, which leaves half of it behind if the
//! process ends; *stopping at the first file with an error*, after which it
//! depends on the order of the files what was laid out.

mod replace;
#[cfg(test)]
mod tests;

use crate::check::{About, CheckError, DiskLayer, FileLayer};
use crate::check::{directories_without_modules, read_package_file};
use crate::command::{Console, Exit, count};
use ryo_base::render::{TerminalOptions, terminal_string};
use ryo_base::{Diagnostic, SourceDb, SourceFile};
use ryo_sema::package::{ParsedFile, load};
use ryo_syntax::fmt::{format, same};
use ryo_syntax::parse::{Parse, decl};
use std::io;
use std::path::Path;

/// How the command ends, for its help.
pub const ENDS: &str = "\
Exit codes:
  0  every file has the canonical layout
  1  a file has errors and stays as it is, or `ryo.toml` does not say which
     files there are, and all stay as they are
  2  a file could not be read or written

The output is the path of each file that was rewritten, one on a line.";

/// A byte order mark, which belongs to the bytes of a file and not to its text.
const MARK: &str = "\u{feff}";

/// What becomes of a source file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Layout {
    /// It has the canonical layout.
    AsItIs,
    /// It gets these bytes in place of its own.
    Rewritten {
        /// The bytes that it had when it was read.
        old: Vec<u8>,
        /// Its new bytes.
        new: Vec<u8>,
    },
    /// It has errors, so it stays as it is.
    Refused(Vec<Diagnostic>),
    /// The new text does not say what the old one says. That is a mistake of
    /// the formatter; the file stays as it is.
    Broken(String),
}

/// A source file and what becomes of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileLayout {
    /// Its path from the root of the package.
    pub path: String,
    /// What becomes of it.
    pub layout: Layout,
}

/// What becomes of the files of a package.
#[derive(Debug)]
pub struct Layouts {
    /// The texts that the diagnostics point into.
    pub sources: SourceDb,
    /// The files, in the order of §4.1(5).
    pub files: Vec<FileLayout>,
    /// Why no file could be looked at, if `ryo.toml` is the reason.
    pub refused: Vec<Diagnostic>,
}

/// Lays out the source files of a package, and writes nothing.
///
/// # Errors
///
/// If a file cannot be read.
pub fn layouts(package: &dyn FileLayer) -> Result<Layouts, CheckError> {
    let mut sources = SourceDb::new();
    let About {
        outline,
        diagnostics,
        missing,
        ..
    } = read_package_file(package, &mut sources)?;
    let without = directories_without_modules(&outline).filter(|_| !missing);
    let Some(without) = without else {
        return Ok(Layouts {
            sources,
            files: Vec::new(),
            refused: diagnostics,
        });
    };
    let read = load(package, &without, "", &mut sources)?;
    let lay_out = |parsed: &ParsedFile| {
        let file = sources.file(parsed.file);
        FileLayout {
            path: file.name().to_owned(),
            layout: lay_out(file, parsed),
        }
    };
    let files = read.files().map(lay_out).collect();
    Ok(Layouts {
        sources,
        files,
        refused: Vec::new(),
    })
}

fn lay_out(file: &SourceFile, parsed: &ParsedFile) -> Layout {
    let errors = parsed.diagnostics.iter().filter(|one| one.is_error());
    let errors: Vec<Diagnostic> = errors.cloned().collect();
    if !errors.is_empty() {
        return Layout::Refused(errors);
    }
    let before = Parse {
        tree: parsed.tree.clone(),
        diagnostics: Vec::new(),
    };
    let text = match format(file, &before) {
        Ok(text) => text,
        Err(refusal) => return Layout::Broken(refusal.to_string()),
    };
    if text == file.text() {
        return Layout::AsItIs;
    }
    let after = decl::parse(&text, parsed.file);
    if let Some(first) = after.diagnostics.first() {
        return Layout::Broken(format!("the new text has an error: {}", first.message()));
    }
    if let Err(difference) = same(&before.syntax(), &after.syntax()) {
        return Layout::Broken(difference.to_string());
    }
    let bytes = |text: &str| {
        let mark = if file.has_bom() { MARK } else { "" };
        [mark, text].concat().into_bytes()
    };
    Layout::Rewritten {
        old: bytes(file.text()),
        new: bytes(&text),
    }
}

/// Runs `ryo fmt` on the package at `root`. It writes the path of each file
/// that it has rewritten to the output, on a line of its own.
///
/// It ends as [`Exit::Refused`] if a file has errors, and as [`Exit::Failed`]
/// if one could not be read or written.
///
/// # Errors
///
/// Those of the console. Every file that could be laid out has been, by then.
pub fn run(root: &Path, console: &mut Console<'_>) -> io::Result<Exit> {
    let laid_out = match layouts(&DiskLayer::new(root)) {
        Ok(laid_out) => laid_out,
        Err(error) => {
            console.say(&format!("ryo fmt: {error}"))?;
            return Ok(Exit::Failed);
        }
    };
    let put = |one: &FileLayout| match &one.layout {
        Layout::Rewritten { old, new } => replace::replace(&root.join(&one.path), old, new),
        _ => Ok(()),
    };
    let put: Vec<io::Result<()>> = laid_out.files.iter().map(put).collect();

    let how = TerminalOptions::new(console.color);
    let show = |all: &[Diagnostic], console: &mut Console<'_>| {
        all.iter().try_for_each(|one| {
            let text = terminal_string(&laid_out.sources, one, how);
            console.err.write_all(text.as_bytes())
        })
    };
    if !laid_out.refused.is_empty() {
        show(&laid_out.refused, console)?;
        console.say("ryo fmt: no file was looked at")?;
        return Ok(Exit::Refused);
    }
    let mut exit = Exit::Good;
    let mut rewritten = 0;
    for (FileLayout { path, layout }, put) in laid_out.files.iter().zip(put) {
        let stays = format!("ryo fmt: `{path}` stays as it is");
        match (layout, put) {
            (Layout::AsItIs, _) => {}
            (Layout::Rewritten { .. }, Ok(())) => {
                rewritten += 1;
                console.list(path)?;
            }
            (Layout::Rewritten { .. }, Err(error)) => {
                exit = exit.max(Exit::Failed);
                console.say(&format!("{stays}: {error}"))?;
            }
            (Layout::Refused(errors), _) => {
                exit = exit.max(Exit::Refused);
                show(errors, console)?;
                let errors = count(errors.len(), "error");
                console.say(&format!("{stays}: {errors}"))?;
            }
            (Layout::Broken(why), _) => {
                exit = exit.max(Exit::Failed);
                let whose = "because of a mistake in the formatter";
                console.say(&format!("{stays}, {whose}: {why}"))?;
            }
        }
    }
    let all = count(laid_out.files.len(), "source file");
    console.say(&format!("{all}: {rewritten} rewritten"))?;
    Ok(exit)
}
