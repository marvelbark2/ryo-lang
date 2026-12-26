//! The editor server, answering from the checked program (§29.7).
//!
//! [`serve`] speaks the Language Server Protocol 3.17 over a pair of streams.
//! What it says of a program comes from the front end that every command uses:
//! the diagnostics from [`ryo_driver::check::check_at`], the layout from
//! [`ryo_driver::fmt`], symbols and folds from the tree of `ryo_syntax`.
//!
//! - [`protocol`] has the loop: messages, documents, and the requests about one
//!   text.
//! - [`diagnostics`] has the packages: when each is checked, and what is
//!   published.
//! - [`semantic`] and [`actions`] are the features that need the checked
//!   program (T-LS-02).

#![forbid(unsafe_code)]

pub mod actions;
pub mod diagnostics;
pub mod protocol;
pub mod semantic;

use ryo_driver::command::{Console, Exit};
use std::io::{self, Read};

/// Serves one editor until it leaves: reads its messages from `input`, and
/// writes the answers to [`Console::out`], each flushed on its own.
///
/// [`Exit::Good`] means that the editor asked to shut down before it left, and
/// [`Exit::Refused`] that it did not. After [`Exit::Failed`] the stream made no
/// sense any more, and a sentence on [`Console::err`] says why.
///
/// It returns at once then, and leaves two threads behind: one that may wait
/// for `input`, and one that may be in the middle of a check. Both end by
/// themselves as soon as they notice. Whoever wants them gone ends the process,
/// as a command does.
///
/// The caller's thread parses the texts of requests, up to the depth at which
/// the parser gives up. 2 MiB of stack are enough for that.
///
/// # Errors
///
/// If a message cannot be written, or a thread not be started.
pub fn serve(input: impl Read + Send + 'static, console: &mut Console<'_>) -> io::Result<Exit> {
    protocol::serve(input, console, Box::new(ryo_driver::check::check_at))
}
