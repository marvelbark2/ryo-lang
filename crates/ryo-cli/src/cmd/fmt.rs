//! Owned by T-TL-01 (The driver and `ryo check`).

use ryo_driver::command::{Console, Exit};
use ryo_driver::fmt;
use std::io;
use std::path::Path;

/// Lay out the source files of the package in the current directory.
#[derive(Debug, clap::Args)]
#[command(after_help = fmt::ENDS)]
pub struct Arguments {}

pub fn run(_arguments: Arguments, console: &mut Console<'_>) -> io::Result<Exit> {
    fmt::run(Path::new("."), console)
}
