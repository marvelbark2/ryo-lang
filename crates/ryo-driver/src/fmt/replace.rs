//! Putting new bytes in the place of a file.

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

/// Puts `new` in the place of the file at `path`, which holds `old`.
///
/// The bytes go to a new file beside it, which then takes its name: whoever
/// reads the file, and whatever happens to this process, finds the old bytes
/// or the new ones, never a part of them. The new file has the permissions of
/// the old one. Other hard links to the old file keep the old bytes.
///
/// # Errors
///
/// If something fails, and then the file is as it was. It is an error too if
/// this process may not write to the file, although the directory would let
/// it; if a link or anything else stands there by now; and if the file no
/// longer holds `old`, for somebody has written to it since.
pub(super) fn replace(path: &Path, old: &[u8], new: &[u8]) -> io::Result<()> {
    let about = fs::symlink_metadata(path)?;
    if !about.is_file() {
        return Err(io::Error::other("it is no longer a file"));
    }
    // Opened for writing only to ask whether that is allowed.
    drop(OpenOptions::new().write(true).open(path)?);

    let (beside, mut file) = create_beside(path)?;
    let mut put = || {
        file.write_all(new)?;
        file.set_permissions(about.permissions())?;
        file.sync_all()?;
        if fs::read(path)? != old {
            return Err(io::Error::other("it was changed in the meantime"));
        }
        fs::rename(&beside, path)
    };
    let done = put();
    if done.is_err() {
        // The first error is the one to report.
        let _ = fs::remove_file(&beside);
    }
    done
}

/// Creates a file in the directory of `path`. Its name begins with `.` and
/// does not end in `.ryo`, so that no tool takes it for a source file.
fn create_beside(path: &Path) -> io::Result<(PathBuf, File)> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    // Nobody else reads it before it has the permissions of the old file.
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let process = std::process::id();
    let mut number = 0;
    loop {
        let beside = path.with_file_name(format!(".ryo-fmt-{process}-{number}"));
        match options.open(&beside) {
            Ok(file) => return Ok((beside, file)),
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists && number < 100 => {
                number += 1;
            }
            Err(error) => return Err(error),
        }
    }
}
