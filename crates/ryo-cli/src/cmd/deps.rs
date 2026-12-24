//! Owned by T-TL-16 (Dependencies and the lock file).

use ryo_driver::command::{Console, Exit};
use ryo_driver::deps::command::{self, Options};
use std::io;
use std::path::Path;

/// Fetch the dependencies of the package in the current directory, and write
/// what each of them is to `ryo.lock`.
#[derive(Debug, clap::Args)]
#[command(after_help = command::ENDS)]
pub struct Arguments {
    /// Resolve the package that `ryo.lock` calls NAME anew: ask what its tag
    /// leads to by now. It can be given more than once.
    #[arg(long, value_name = "NAME")]
    update: Vec<String>,
    /// Fetch what `ryo.lock` says, and refuse if it would have to change.
    #[arg(long)]
    frozen: bool,
}

pub fn run(arguments: Arguments, console: &mut Console<'_>) -> io::Result<Exit> {
    let options = Options {
        update: arguments.update,
        frozen: arguments.frozen,
    };
    command::run(Path::new("."), &options, console)
}
