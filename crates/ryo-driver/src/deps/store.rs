//! The directory `.ryo/` of an application, where fetched packages lie
//! (§25.5(2)). That there is one, and what is in it, is an interim reading.
//!
//! A copy lies below `.ryo/deps/` in a directory named by the hash of its
//! contents. So two versions lie side by side, an old one is there again when
//! somebody goes back, and nothing has to be compared to know which is
//! which. The check trusts none of it: it computes the hash anew.
//!
//! A copy is made in a directory of its own, `.ryo/new-` and the id of the
//! process, and gets its place by one renaming when it is whole and right.
//! Whoever looks for it finds nothing or all of it. That directory goes away
//! on every way out of this module; only a process that is killed leaves it.
//!
//! Neither of the two directories may be a link, or nothing is done: the files
//! would lie elsewhere, and what is moved out of the way there may be somebody
//! else's.
//!
//! Rejected: *one place for all applications of a user*, which would need a
//! rule for when something is thrown away, and a hash that is right would
//! still have to be computed for each check; *writing into the place itself*,
//! which leaves half a copy behind.

use super::sha256::Digest;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

/// The directory for what `ryo` keeps beside an application.
const HOME: &str = ".ryo";

/// The directory of the copies.
const COPIES: &str = ".ryo/deps";

/// Where the copy of a package with these contents lies, from the root of the
/// application.
pub(super) fn copy(hash: Digest) -> String {
    format!("{COPIES}/{hash}")
}

/// What went wrong with a file or a directory, and with which.
#[derive(Debug)]
pub(super) struct DiskError {
    pub(super) path: PathBuf,
    pub(super) error: io::Error,
}

/// Names the path with an error.
pub(super) trait At<T> {
    fn at(self, path: &Path) -> Result<T, DiskError>;
}

impl<T> At<T> for io::Result<T> {
    fn at(self, path: &Path) -> Result<T, DiskError> {
        self.map_err(|error| DiskError {
            path: path.to_owned(),
            error,
        })
    }
}

/// The directories of an application for what is fetched.
#[derive(Debug)]
pub(super) struct Store {
    /// The root of the application, as a whole path.
    root: PathBuf,
}

impl Store {
    /// The store of the application at `root`, whose directories are made if
    /// they are not there.
    pub(super) fn open(root: &Path) -> Result<Store, DiskError> {
        let root = std::path::absolute(root).at(root)?;
        for name in [HOME, COPIES] {
            let path = root.join(name);
            match fs::create_dir(&path) {
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                made => made.at(&path)?,
            }
            if !fs::symlink_metadata(&path).at(&path)?.is_dir() {
                let error = io::Error::other("it is a link or a file, and no directory");
                return Err(error).at(&path);
            }
        }
        // None of it belongs into a repository.
        let ignored = root.join(HOME).join(".gitignore");
        match create(&ignored, b"*\n") {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            written => written.at(&ignored)?,
        }
        Ok(Store { root })
    }

    /// Makes a directory in which a copy can be made.
    pub(super) fn workplace(&self) -> Result<Workplace, DiskError> {
        let name = format!("new-{}", std::process::id());
        let path = self.root.join(HOME).join(name);
        // One that is left there is of a process that had this id once.
        remove(&path).at(&path)?;
        fs::create_dir(&path).at(&path)?;
        let workplace = Workplace { path };
        let files = workplace.files();
        fs::create_dir(&files).at(&files)?;
        Ok(workplace)
    }

    /// Gives the files of a workplace their place as the copy with this hash.
    /// If something is there already, `is_right` says whether to keep that.
    pub(super) fn put(
        &self,
        workplace: &Workplace,
        hash: Digest,
        is_right: impl Fn() -> bool,
    ) -> Result<(), DiskError> {
        let place = self.root.join(copy(hash));
        let away = workplace.path.join("old");
        let mut tries = 0;
        loop {
            if fs::symlink_metadata(&place).is_ok() {
                if is_right() {
                    return Ok(());
                }
                remove(&away).at(&away)?;
                match fs::rename(&place, &away) {
                    // Somebody else was faster.
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {}
                    moved => moved.at(&place)?,
                }
            }
            match fs::rename(workplace.files(), &place) {
                Ok(()) => return Ok(()),
                // Another run may have put its own copy there since.
                Err(_) if tries < 3 && fs::symlink_metadata(&place).is_ok() => tries += 1,
                Err(error) => return Err(error).at(&place),
            }
        }
    }
}

/// A directory of this process, which goes away with this value.
#[derive(Debug)]
pub(super) struct Workplace {
    path: PathBuf,
}

impl Drop for Workplace {
    fn drop(&mut self) {
        // A helper of a git that was stopped may write for a moment still. If
        // it stays, the next process with this id takes it away.
        for _ in 0..20 {
            if remove(&self.path).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Workplace {
    /// Where the repository is made.
    pub(super) fn repository(&self) -> PathBuf {
        self.path.join("git")
    }

    /// Where the files of the package go.
    pub(super) fn files(&self) -> PathBuf {
        self.path.join("files")
    }

    /// Writes a file that is not there yet. Its path is one that was judged:
    /// it leads nowhere else.
    pub(super) fn write(&self, path: &str, bytes: &[u8]) -> Result<(), DiskError> {
        let path = self.files().join(path);
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory).at(directory)?;
        }
        create(&path, bytes).at(&path)
    }
}

/// Creates a file with these bytes, if nothing is there.
fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    file.write_all(bytes)
}

/// Takes a directory away with all that is in it, or whatever else is there. A
/// link is taken away itself.
fn remove(path: &Path) -> io::Result<()> {
    let removed = match fs::symlink_metadata(path) {
        Ok(about) if about.is_dir() => fs::remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
        Err(error) => Err(error),
    };
    match removed {
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(()),
        removed => removed,
    }
}

/// Puts a new `new` in the place of the file at `path`, which holds `old`, or
/// where none is.
///
/// The bytes go to a new file beside it, which then takes its name. So
/// whatever happens to this process, the file has its old bytes or the new
/// ones. If anything fails, it is as it was; and it is an error if somebody
/// has changed it since it was read.
pub(super) fn replace(path: &Path, old: Option<&[u8]>, new: &[u8]) -> io::Result<()> {
    let is_as_it_was = || match (fs::symlink_metadata(path), old) {
        (Err(error), None) if error.kind() == io::ErrorKind::NotFound => Ok(true),
        (Ok(about), Some(old)) if about.is_file() => fs::read(path).map(|now| now == old),
        (Ok(about), _) if !about.is_file() => {
            Err(io::Error::other("it is a link or a directory, and no file"))
        }
        (Err(error), _) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(false),
    };
    if !is_as_it_was()? {
        return Err(io::Error::other("it was changed in the meantime"));
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let beside = path.with_file_name(format!(".{name}-{}", std::process::id()));
    remove(&beside)?;
    let put = || {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&beside)?;
        file.write_all(new)?;
        if old.is_some() {
            file.set_permissions(fs::metadata(path)?.permissions())?;
        }
        file.sync_all()?;
        if !is_as_it_was()? {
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deps::sha256::sha256;

    fn names(directory: &Path) -> Vec<String> {
        let entries = fs::read_dir(directory).unwrap().map(Result::unwrap);
        let mut names: Vec<String> = entries
            .map(|one| one.file_name().into_string().unwrap())
            .collect();
        names.sort();
        names
    }

    #[test]
    fn a_copy_gets_its_place_whole() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let home = root.path().join(".ryo");
        assert_eq!(names(&home), [".gitignore", "deps"]);
        assert_eq!(fs::read(home.join(".gitignore")).unwrap(), b"*\n");
        fs::write(home.join(".gitignore"), "mine\n").unwrap();

        let hash = sha256(b"any");
        let place = root.path().join(copy(hash));
        for (kept, expected) in [(false, "1"), (false, "2"), (true, "2")] {
            let workplace = store.workplace().unwrap();
            let number = if kept { "3" } else { expected };
            workplace.write("a/b/c.ryo", number.as_bytes()).unwrap();
            workplace.write("a/b/c.ryo", b"twice").unwrap_err();
            store.put(&workplace, hash, || kept).unwrap();
            drop(workplace);
            assert_eq!(names(&home), [".gitignore", "deps"]);
            assert_eq!(names(&place), ["a"]);
            let file = place.join("a/b/c.ryo");
            assert_eq!(fs::read_to_string(&file).unwrap(), expected);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let mode = fs::metadata(&file).unwrap().permissions().mode();
                assert_eq!(mode & 0o111, 0, "{mode:o}");
            }
        }
        drop(Store::open(root.path()).unwrap());
        assert_eq!(fs::read(home.join(".gitignore")).unwrap(), b"mine\n");
    }

    #[test]
    fn what_an_earlier_process_left_goes_away() {
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let left = root.path().join(format!(".ryo/new-{}", std::process::id()));
        fs::create_dir_all(left.join("files/a")).unwrap();
        let workplace = store.workplace().unwrap();
        assert!(names(&workplace.files()).is_empty());
        drop(workplace);
        assert!(!left.exists());
    }

    #[cfg(unix)]
    #[test]
    fn a_link_in_place_of_a_directory_stops_everything() {
        use std::os::unix::fs::symlink;
        let elsewhere = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join(".ryo");
        symlink(elsewhere.path(), &home).unwrap();
        assert_eq!(Store::open(root.path()).unwrap_err().path, home);
        fs::remove_file(&home).unwrap();
        fs::create_dir(&home).unwrap();
        symlink(elsewhere.path(), home.join("deps")).unwrap();
        assert_eq!(
            Store::open(root.path()).unwrap_err().path,
            home.join("deps")
        );
        assert!(names(elsewhere.path()).is_empty());
        fs::remove_file(home.join("deps")).unwrap();
        fs::write(home.join("deps"), "").unwrap();
        Store::open(root.path()).unwrap_err();

        // A link in the place of a copy goes away, and not what is behind it.
        fs::remove_file(home.join("deps")).unwrap();
        fs::write(elsewhere.path().join("precious"), "").unwrap();
        let store = Store::open(root.path()).unwrap();
        let hash = sha256(b"any");
        symlink(elsewhere.path(), root.path().join(copy(hash))).unwrap();
        let workplace = store.workplace().unwrap();
        workplace.write("a", b"").unwrap();
        store.put(&workplace, hash, || false).unwrap();
        drop(workplace);
        assert_eq!(names(&root.path().join(copy(hash))), ["a"]);
        assert_eq!(names(elsewhere.path()), ["precious"]);
    }

    #[test]
    fn a_file_is_replaced_whole_or_not_at_all() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ryo.lock");
        replace(&path, None, b"1").unwrap();
        replace(&path, None, b"2").unwrap_err();
        replace(&path, Some(b"0"), b"2").unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), b"1");
        replace(&path, Some(b"1"), b"2").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"2");
        fs::remove_file(&path).unwrap();
        replace(&path, Some(b"2"), b"3").unwrap_err();
        fs::create_dir(&path).unwrap();
        replace(&path, None, b"3").unwrap_err();
        assert_eq!(names(root.path()), ["ryo.lock"]);
    }
}
