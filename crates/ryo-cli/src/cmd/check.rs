//! Owned by T-TL-01 (The driver and `ryo check`).

use ryo_driver::check::command::{self, Options};
use ryo_driver::command::{Console, Exit};
use std::io;
use std::path::{Path, PathBuf};

/// Check the package in the current directory.
#[derive(Debug, clap::Args)]
#[command(after_help = command::ENDS)]
pub struct Arguments {
    /// Write the diagnostics as one JSON document to the standard output.
    #[arg(long)]
    json: bool,
    /// Compare tables and SQL with the database of `ryo.toml` as well.
    #[arg(long)]
    db: bool,
    /// Compare with `ryo.surface` instead of updating it.
    #[arg(long)]
    frozen: bool,
    /// Say what changed for users of the package since the surface in FILE.
    #[arg(long, value_name = "FILE")]
    against: Option<PathBuf>,
    /// Try the code in the documentation in DIR as well.
    #[arg(long, value_name = "DIR")]
    docs: Option<PathBuf>,
}

pub fn run(arguments: Arguments, console: &mut Console<'_>) -> io::Result<Exit> {
    let options = Options {
        json: arguments.json,
        database: arguments.db,
        frozen: arguments.frozen,
        against: arguments.against,
        docs: arguments.docs,
    };
    command::run(Path::new("."), &options, console)
}
