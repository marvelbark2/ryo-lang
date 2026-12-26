//! Owned by T-LS-01 (Editor server on the driver).

use ryo_driver::command::{Console, Exit};
use std::io;

/// Run the editor server: an editor starts it, and talks to it over the
/// standard input and output.
#[derive(Debug, clap::Args)]
#[command(after_help = ENDS)]
pub struct Arguments {}

const ENDS: &str = "\
Exit codes:
  0  the editor said that it would leave, and left
  1  the editor left without a word
  2  the input made no sense any more, or nobody took the output

The language server protocol says what goes in and out.";

pub fn run(_arguments: Arguments, console: &mut Console<'_>) -> io::Result<Exit> {
    ryo_lsp::serve(io::stdin(), console)
}
