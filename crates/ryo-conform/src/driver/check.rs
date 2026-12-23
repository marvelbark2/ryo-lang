//! Owned by T-TL-01 (The driver and `ryo check`).
//!
//! The check of a case's program, by [`ryo_driver::check()`], which every
//! command calls.

use crate::case::Program;
use crate::case::driver::{CheckOptions, CheckReport, DriverError};
use ryo_driver::check::{CheckError, Checked, MemoryLayer};

/// Checks a program from memory.
///
/// The database that `options` may allow is not asked anything: no case has one
/// yet (`database.rs`). What runs the checks of `ryo_driver::check::database`
/// on it goes here. Nor is there a surface yet.
pub(super) fn check(
    program: &Program,
    _options: &CheckOptions,
) -> Result<CheckReport, DriverError> {
    let files = program.files().iter();
    let files: MemoryLayer = files.map(|(path, bytes)| (path, bytes.clone())).collect();
    report(ryo_driver::check(&files))
}

/// What the check says, in the runner's terms. A package that could not be
/// checked is neither accepted nor refused: the driver failed.
fn report(answer: Result<Checked, CheckError>) -> Result<CheckReport, DriverError> {
    match answer {
        Ok(checked) => Ok(CheckReport {
            diagnostics: checked.diagnostics,
            surface: None,
        }),
        Err(error) => Err(DriverError::failed(error.to_string())),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_could_not_be_checked_is_not_accepted() {
        let broken = CheckError::PackageFile(std::io::Error::other("no disk"));
        let Err(error) = report(Err(broken)) else {
            panic!("nobody has looked at the package");
        };
        assert!(error.to_string().contains("no disk"), "{error}");
    }
}
