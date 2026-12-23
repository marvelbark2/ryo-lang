//! The suite command: loads every case under `conformance/`, runs it through
//! `ryo-driver`, and prints the report by mode, part, section and rule.
//!
//! ```text
//! cargo test -p ryo-conform --test suite -- [--root DIR] [--only PART] [--mode MODE]... [--rules FILE] [--json FILE]
//! ```
//!
//! Relative paths are taken from the workspace root (cargo runs a test
//! binary in its package's directory, not in the caller's). `--root` defaults
//! to `conformance/`; a `--root` given explicitly must exist. `--only PART`
//! runs the cases under `ROOT/PART` (such as `--only 24-codecs/json`) with the
//! ids, and so the seeds, they have in the whole suite. A `--root` inside the
//! workspace's `conformance/` is read as `--only`, for the same reason.
//! `--mode` runs the cases in the modes that it names, by default in all of
//! them. `--json` also writes the report as JSON.
//!
//! The cases that `ROOT/not-yet.toml` names wait for a task
//! (`ryo_conform::case::not_yet`): they are run, and their answers decide
//! nothing.
//!
//! Exit status: 0 when every case loads and names only rules of the registry,
//! none fails, and each mode executed at least one; 1 when that is not so,
//! when `not-yet.toml` has a mistake, when the registry or the root cannot be
//! read, or when a part asked for by name (`--only`, or a `--root` read as
//! one) does not exist, since a misspelt part would check nothing; 2 for a
//! usage error.
//!
//! The body of the command is in `suite_command/`, which `suite_exit.rs`
//! tests against a temporary workspace.

mod suite_command;

use ryo_conform::driver::RyoDriver;
use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let status = suite_command::run(
        std::env::args().skip(1),
        &workspace,
        &RyoDriver,
        &mut std::io::stdout().lock(),
        &mut std::io::stderr().lock(),
    );
    match status {
        Ok(code) => ExitCode::from(code),
        Err(e) => {
            eprintln!("writing the report: {e}");
            ExitCode::from(1)
        }
    }
}
