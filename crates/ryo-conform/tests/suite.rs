//! The suite command: loads every case under `conformance/`, validates it
//! against `spec/rules.json`, and prints the coverage report.
//!
//! ```text
//! cargo test -p ryo-conform --test suite -- [--root DIR] [--only PART] [--rules FILE] [--json FILE]
//! ```
//!
//! Relative paths are taken from the workspace root (cargo runs a test
//! binary in its package's directory, not in the caller's). `--root` defaults
//! to `conformance/`, which may be absent while no lane has written a case;
//! a `--root` given explicitly must exist. `--only PART` loads the cases
//! under `ROOT/PART` (such as `--only 24-codecs/json`) with the ids, and so
//! the seeds, they have in the whole suite. A `--root` inside the
//! workspace's `conformance/` is read as `--only`, for the same reason.
//! `--json` also writes the report as JSON.
//!
//! Exit status: 0 when every case loads and names only rules of the
//! registry; 1 when a case does not, when the registry or the root cannot be
//! read, or when a part asked for by name (`--only`, or a `--root` read as
//! one) does not exist, since a misspelt part would check nothing; 2 for a
//! usage error.
//!
//! The body of the command is in `suite_command/`, which `suite_exit.rs`
//! tests against a temporary workspace.
//!
//! The cases are not executed here: executing needs an implementation of
//! `ryo_conform::case::Driver` over `ryo-driver`, which T-TL-01 provides.
//! Until then this command validates the suite and reports coverage, and
//! says so; a report that was not executed never counts as a pass.

mod suite_command;

use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    let workspace = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let status = suite_command::run(
        std::env::args().skip(1),
        &workspace,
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
