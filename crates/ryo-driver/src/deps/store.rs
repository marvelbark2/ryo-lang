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
//! What such a one left is taken away by a later run, once it is so old that
//! hardly a process can still be at work in it ([`LEFT_BEHIND`]).
//!
//! Neither of the two directories may be a link, or nothing is done: the files
//! would lie elsewhere, and what is moved out of the way there may be somebody
//! else's. That is looked at before each file and each call of git, for a run
//! can take minutes.
//!
//! Two runs at once do not hinder each other: each has a directory of its own,
//! a right copy that is there by now is kept, and so is a `ryo.lock` that
//! holds by now what was to be written.
//!
//! Rejected: *one place for all applications of a user*, which would need a
//! rule for when something is thrown away, and a hash that is right would
//! still have to be computed for each check; *writing into the place itself*,
//! which leaves half a copy behind.

use super::sha256::Digest;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::thread;
use std::time::Duration;

/// The directory for what `ryo` keeps beside an application.
const HOME: &str = ".ryo";

/// The directory of the copies.
const COPIES: &str = ".ryo/deps";

/// What the directory begins with in which a process makes its copies, before
/// the id of the process.
const NEW: &str = "new-";

/// After this time, what a process has left behind goes away. The calls of git
/// for one package take minutes at most, and each package has a new directory;
/// but a machine can sleep in between, and so can a process that somebody has
/// stopped. If such a one sleeps longer, it ends with an error.
const LEFT_BEHIND: Duration = Duration::from_secs(24 * 60 * 60);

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
            is_directory(&path)?;
        }
        sweep(&root.join(HOME), NEW, remove);
        // None of it belongs into a repository.
        let ignored = root.join(HOME).join(".gitignore");
        match create(&ignored, b"*\n") {
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
            written => written.at(&ignored)?,
        }
        Ok(Store { root })
    }

    /// Whether the directories are what they were when the store was opened.
    fn look(&self) -> Result<(), DiskError> {
        [HOME, COPIES]
            .iter()
            .try_for_each(|name| is_directory(&self.root.join(name)))
    }

    /// Makes a directory in which a copy can be made.
    pub(super) fn workplace(&self) -> Result<Workplace<'_>, DiskError> {
        self.look()?;
        let name = format!("{NEW}{}", std::process::id());
        let path = self.root.join(HOME).join(name);
        // One that is left there is of a process that had this id once.
        remove(&path).at(&path)?;
        fs::create_dir(&path).at(&path)?;
        let workplace = Workplace { store: self, path };
        let files = workplace.files();
        fs::create_dir(&files).at(&files)?;
        Ok(workplace)
    }

    /// Gives the files of a workplace their place as the copy with this hash.
    /// If something is there already, `is_right` says whether to keep that.
    pub(super) fn put(
        &self,
        workplace: &Workplace<'_>,
        hash: Digest,
        is_right: impl Fn() -> bool,
    ) -> Result<(), DiskError> {
        self.look()?;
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
pub(super) struct Workplace<'a> {
    store: &'a Store,
    path: PathBuf,
}

impl Drop for Workplace<'_> {
    fn drop(&mut self) {
        // Behind a link is nothing of this process.
        if is_directory(&self.store.root.join(HOME)).is_err() {
            return;
        }
        // A helper of a git that was stopped may write for a moment still. If
        // it stays, a later run takes it away.
        for _ in 0..20 {
            if remove(&self.path).is_ok() {
                return;
            }
            thread::sleep(Duration::from_millis(25));
        }
    }
}

impl Workplace<'_> {
    /// Whether it is still where it was made. If not, a link in place of one of
    /// these directories may lead elsewhere.
    pub(super) fn look(&self) -> Result<(), DiskError> {
        self.store.look()?;
        is_directory(&self.path)?;
        is_directory(&self.files())
    }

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
        self.look()?;
        let path = self.files().join(path);
        if let Some(directory) = path.parent() {
            fs::create_dir_all(directory).at(directory)?;
        }
        create(&path, bytes).at(&path)
    }
}

/// It is an error if this is no directory, or if a link leads to it.
fn is_directory(path: &Path) -> Result<(), DiskError> {
    if fs::symlink_metadata(path).at(path)?.is_dir() {
        return Ok(());
    }
    Err(io::Error::other("it is a link or a file, and no directory")).at(path)
}

/// Creates a file with these bytes, if nothing is there. It is there whole or
/// not at all, unless the process is killed.
fn create(path: &Path, bytes: &[u8]) -> io::Result<()> {
    create_by(path, |file| file.write_all(bytes))
}

fn create_by(path: &Path, write: impl FnOnce(&mut File) -> io::Result<()>) -> io::Result<()> {
    let mut file = OpenOptions::new().write(true).create_new(true).open(path)?;
    let written = write(&mut file);
    if written.is_err() {
        drop(file);
        // The first error is the one to report.
        let _ = fs::remove_file(path);
    }
    written
}

/// Takes away what processes that were killed have left in a directory: what
/// has a name of `prefix` and the id of a process, and is old. If `remove` does
/// not work, a later run has another chance.
fn sweep(directory: &Path, prefix: &str, remove: impl Fn(&Path) -> io::Result<()>) {
    let entries = fs::read_dir(directory).into_iter().flatten().flatten();
    for entry in entries {
        let name = entry.file_name();
        let id = name.to_str().and_then(|name| name.strip_prefix(prefix));
        let is_id = |id: &str| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_digit());
        if !id.is_some_and(is_id) {
            continue;
        }
        let changed = entry.metadata().and_then(|about| about.modified());
        // A time that is still to come says nothing.
        let age = changed.ok().and_then(|changed| changed.elapsed().ok());
        if age.is_some_and(|age| age > LEFT_BEHIND) {
            let _ = remove(&entry.path());
        }
    }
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
/// has changed it since it was read, unless it holds `new` by now: then
/// another run was faster, nothing is left to do, and this gives `false`.
pub(super) fn replace(path: &Path, old: Option<&[u8]>, new: &[u8]) -> io::Result<bool> {
    replace_after(path, old, new, || {})
}

/// [`replace`], with something that happens once the new file is written.
fn replace_after(
    path: &Path,
    old: Option<&[u8]>,
    new: &[u8],
    meanwhile: impl FnOnce(),
) -> io::Result<bool> {
    let is_done = || {
        let now = match fs::symlink_metadata(path) {
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
            Ok(about) if about.is_file() => Some(fs::read(path)?),
            Ok(_) => {
                let what = "it is a link or a directory, and no file";
                return Err(io::Error::other(what));
            }
        };
        if now.as_deref() == Some(new) {
            Ok(true)
        } else if now.as_deref() == old {
            Ok(false)
        } else {
            Err(io::Error::other("it was changed in the meantime"))
        }
    };
    if is_done()? {
        return Ok(false);
    }
    // This is a directory of the user. So the name is one that nobody else
    // gives, and only files go away.
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let prefix = format!(".{name}-{NEW}");
    let remove = |path: &Path| fs::remove_file(path);
    sweep(path.parent().unwrap_or(Path::new("")), &prefix, remove);
    let beside = path.with_file_name(format!("{prefix}{}", std::process::id()));
    // If it is there still, that shows when it is created.
    let _ = remove(&beside);
    create_by(&beside, |file| {
        file.write_all(new)?;
        if old.is_some() {
            file.set_permissions(fs::metadata(path)?.permissions())?;
        }
        file.sync_all()
    })?;
    meanwhile();
    let put = is_done().and_then(|is_done| {
        if is_done {
            Ok(false)
        } else {
            fs::rename(&beside, path).map(|()| true)
        }
    });
    // Once it has its new name, there is nothing left to take away. Any other
    // error is not the one to report.
    let _ = fs::remove_file(&beside);
    put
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

    /// Whatever is there is looked at before each step, not only once.
    #[cfg(unix)]
    #[test]
    fn a_link_that_comes_later_stops_it_too() {
        use std::os::unix::fs::symlink;
        for name in [HOME, COPIES] {
            let elsewhere = tempfile::tempdir().unwrap();
            let root = tempfile::tempdir().unwrap();
            let store = Store::open(root.path()).unwrap();
            let workplace = store.workplace().unwrap();
            workplace.write("a", b"").unwrap();
            let (there, moved) = (root.path().join(name), root.path().join("moved"));
            fs::rename(&there, &moved).unwrap();
            symlink(elsewhere.path(), &there).unwrap();
            // Even if everything is there behind the link.
            let new = workplace.path.file_name().unwrap().to_owned();
            fs::create_dir_all(elsewhere.path().join(&new).join("files")).unwrap();
            assert_eq!(workplace.look().unwrap_err().path, there);
            assert_eq!(workplace.write("b/c", b"").unwrap_err().path, there);
            let put = store.put(&workplace, sha256(b"any"), || false);
            assert_eq!(put.unwrap_err().path, there);
            assert_eq!(store.workplace().unwrap_err().path, there);
            drop(workplace);
            assert_eq!(names(elsewhere.path()), [new.to_str().unwrap()]);
            assert!(names(&elsewhere.path().join(new).join("files")).is_empty());
        }
        // The same for the directory of the process.
        let elsewhere = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let workplace = store.workplace().unwrap();
        fs::create_dir(elsewhere.path().join("files")).unwrap();
        fs::remove_dir_all(&workplace.path).unwrap();
        symlink(elsewhere.path(), &workplace.path).unwrap();
        assert_eq!(workplace.write("a", b"").unwrap_err().path, workplace.path);
        drop(workplace);
        assert!(names(&elsewhere.path().join("files")).is_empty());
        // And for that of the files.
        let elsewhere = tempfile::tempdir().unwrap();
        let root = tempfile::tempdir().unwrap();
        let store = Store::open(root.path()).unwrap();
        let workplace = store.workplace().unwrap();
        fs::remove_dir(workplace.files()).unwrap();
        workplace.write("a", b"").unwrap_err();
        symlink(elsewhere.path(), workplace.files()).unwrap();
        workplace.write("a", b"").unwrap_err();
        assert!(names(elsewhere.path()).is_empty());
    }

    /// What a killed process has left does not stay for ever, and that of one
    /// that may still be at work is left alone.
    #[cfg(unix)]
    #[test]
    fn what_is_old_is_swept_away() {
        use std::time::SystemTime;
        let root = tempfile::tempdir().unwrap();
        let home = root.path().join(".ryo");
        let aged = |path: &Path, age: Duration| {
            let time = SystemTime::now().checked_sub(age).unwrap();
            File::open(path).unwrap().set_modified(time).unwrap();
        };
        // A machine that slept for a night goes on with its work.
        let hour = Duration::from_secs(60 * 60);
        let (old, young) = (25 * hour, 20 * hour);
        for (name, age) in [
            ("new-1", old),
            ("new-23", old),
            ("new-4", young),
            ("new-", old),
            ("new-5a", old),
            ("news", old),
        ] {
            fs::create_dir_all(home.join(name).join("files/a")).unwrap();
            aged(&home.join(name), age);
        }
        let store = Store::open(root.path()).unwrap();
        let left = [".gitignore", "deps", "new-", "new-4", "new-5a", "news"];
        assert_eq!(names(&home), left);
        drop(store);

        for (name, age) in [
            (".ryo.lock-new-1", old),
            (".ryo.lock-new-2", young),
            (".ryo.lock-new-mine", old),
            (".ryo.lock-20250102", old),
            (".other.lock-new-3", old),
        ] {
            fs::write(root.path().join(name), "half").unwrap();
            aged(&root.path().join(name), age);
        }
        // No run makes a directory there.
        let directory = root.path().join(".ryo.lock-new-4");
        fs::create_dir_all(directory.join("mine")).unwrap();
        aged(&directory, old);
        replace(&root.path().join("ryo.lock"), None, b"1").unwrap();
        let left = [
            ".other.lock-new-3",
            ".ryo",
            ".ryo.lock-20250102",
            ".ryo.lock-new-2",
            ".ryo.lock-new-4",
            ".ryo.lock-new-mine",
            "ryo.lock",
        ];
        assert_eq!(names(root.path()), left);
    }

    #[test]
    fn a_file_that_cannot_be_written_is_not_there() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("a");
        let full = || io::Error::other("the disk is full");
        let made = create_by(&path, |file| file.write_all(b"half").and(Err(full())));
        assert_eq!(made.unwrap_err().to_string(), full().to_string());
        assert!(names(root.path()).is_empty());
        // What was there before is nothing of this process.
        fs::write(&path, "mine").unwrap();
        create_by(&path, |_| Err(full())).unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), b"mine");
    }

    #[test]
    fn a_file_is_replaced_whole_or_not_at_all() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("ryo.lock");
        assert!(replace(&path, None, b"1").unwrap());
        replace(&path, None, b"2").unwrap_err();
        replace(&path, Some(b"0"), b"2").unwrap_err();
        assert_eq!(fs::read(&path).unwrap(), b"1");
        assert!(replace(&path, Some(b"1"), b"2").unwrap());
        assert_eq!(fs::read(&path).unwrap(), b"2");
        fs::remove_file(&path).unwrap();
        replace(&path, Some(b"2"), b"3").unwrap_err();
        // Another run was faster, and has written the same.
        for old in [None, Some(&b"1"[..]), Some(b"2")] {
            fs::write(&path, "3").unwrap();
            assert!(!replace(&path, old, b"3").unwrap());
            assert_eq!(fs::read(&path).unwrap(), b"3");
        }
        // Or it is so only at the last moment, or has written something else.
        for old in [None, Some(&b"1"[..])] {
            for (theirs, is_fine) in [("3", true), ("4", false)] {
                let _ = fs::remove_file(&path);
                if let Some(old) = old {
                    fs::write(&path, old).unwrap();
                }
                let write = || fs::write(&path, theirs).unwrap();
                let put = replace_after(&path, old, b"3", write);
                assert_eq!(put.ok(), is_fine.then_some(false));
                assert_eq!(fs::read(&path).unwrap(), theirs.as_bytes());
                assert_eq!(names(root.path()), ["ryo.lock"]);
            }
        }
        fs::remove_file(&path).unwrap();
        fs::create_dir(&path).unwrap();
        replace(&path, None, b"3").unwrap_err();
        assert_eq!(names(root.path()), ["ryo.lock"]);

        // A link stays what it is, and so does the file that it leads to.
        #[cfg(unix)]
        {
            let elsewhere = root.path().join("elsewhere");
            fs::write(&elsewhere, "1").unwrap();
            fs::remove_dir(&path).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &path).unwrap();
            let refused = replace(&path, Some(b"1"), b"2").unwrap_err();
            assert!(refused.to_string().contains("a link"), "{refused}");
            assert_eq!(fs::read(&elsewhere).unwrap(), b"1");
            assert_eq!(fs::read_link(&path).unwrap(), elsewhere);
        }
    }
}
