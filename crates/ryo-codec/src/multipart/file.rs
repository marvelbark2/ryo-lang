//! The file that has a body which is too large for the memory: it has no name,
//! and goes with the last one who can read it.

use std::fmt;
use std::fs::File;
use std::hash::{BuildHasher, Hasher, RandomState};
use std::io;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use ryo_rt::abi::{Fault, FaultKind};

use super::job::{self, Blocking};

/// How many names are tried for a new file.
const TRIES: usize = 16;

/// A temporary file without a name. All of its functions block, but for
/// [`Kept::read`]; letting go of it does not.
pub(super) struct Kept {
    /// It is there until `drop`.
    file: Option<File>,
    blocking: Arc<dyn Blocking>,
}

impl Kept {
    /// Makes one in `dir`, whose reads and whose end `blocking` runs.
    pub(super) fn new(dir: &Path, blocking: Arc<dyn Blocking>) -> Result<Kept, Fault> {
        let create = |name: &str| {
            let path = dir.join(name);
            system::create(&path).map(|file| (path, file))
        };
        let (path, file) = with_new_name(create).map_err(|e| failed("create", &e))?;
        // Nothing can find it from here on, and nobody has to clean up: the
        // system does so when the last descriptor goes, however that happens.
        std::fs::remove_file(path).map_err(|e| failed("unlink", &e))?;
        Ok(Kept {
            file: Some(file),
            blocking,
        })
    }

    /// Puts `bytes` at `at`.
    pub(super) fn write(&self, bytes: &[u8], at: u64) -> Result<(), Fault> {
        system::write_all_at(self.file(), bytes, at).map_err(|e| failed("write", &e))
    }

    /// Reads the `len` bytes at `at`, in a job. The wait itself holds no count
    /// of the file.
    pub(super) async fn read(self: Arc<Self>, at: u64, len: usize) -> io::Result<Vec<u8>> {
        let blocking = self.blocking.clone();
        let answer = job::run(&*blocking, move || {
            let mut bytes = vec![0; len];
            system::read_exact_at(self.file(), &mut bytes, at)?;
            Ok(bytes)
        });
        drop(blocking);
        let lost = || Err(io::Error::other("the call was given up"));
        answer.await.unwrap_or_else(lost)
    }

    fn file(&self) -> &File {
        self.file.as_ref().expect("a file that is still in use")
    }
}

/// Closing a file without a name frees its blocks, which takes the longer the
/// larger it is. So that is a job too.
impl Drop for Kept {
    fn drop(&mut self) {
        let file = self.file.take();
        self.blocking.run(Box::new(move || drop(file)));
    }
}

impl fmt::Debug for Kept {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Kept").finish_non_exhaustive()
    }
}

/// The fault for a body that cannot be kept or read again: what was done with
/// the file, and what kind of error came of it. It names no path.
pub(super) fn failed(what: &str, e: &io::Error) -> Fault {
    internal(format!(
        "the temporary file of a form: {what}: {}",
        e.kind()
    ))
}

/// The fault for a job that nobody has run to its end.
pub(super) fn given_up(what: &str) -> Fault {
    internal(format!(
        "the temporary file of a form: {what}: the call was given up"
    ))
}

pub(super) fn internal(message: String) -> Fault {
    Fault::new(FaultKind::Internal, message)
}

/// Calls `create` with names that nobody can guess, until it finds one that is
/// free. No name has anything of the client in it.
fn with_new_name<T>(mut create: impl FnMut(&str) -> io::Result<T>) -> io::Result<T> {
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let mut tries = 0..TRIES;
    loop {
        tries.next();
        let count = COUNT.fetch_add(1, Ordering::Relaxed);
        // The keys of a new state are random, and there is no other source of
        // such bits in `std`.
        let random = RandomState::new().build_hasher().finish();
        let process = std::process::id();
        match create(&format!("ryo-upload-{process}-{count}-{random:016x}")) {
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists && !tries.is_empty() => {}
            made => return made,
        }
    }
}

#[cfg(unix)]
mod system {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::unix::fs::{FileExt, OpenOptionsExt};
    use std::path::Path;

    /// Makes the file, which must not be there. It is the owner's alone from
    /// its first moment on, and a link that somebody has put there is not
    /// followed.
    pub(super) fn create(path: &Path) -> io::Result<File> {
        let mut options = OpenOptions::new();
        options.read(true).write(true).create_new(true).mode(0o600);
        options.open(path)
    }

    /// By position, as [`read_exact_at`], so that all who share the
    /// descriptor share no cursor.
    pub(super) fn write_all_at(file: &File, bytes: &[u8], at: u64) -> io::Result<()> {
        file.write_all_at(bytes, at)
    }

    pub(super) fn read_exact_at(file: &File, bytes: &mut [u8], at: u64) -> io::Result<()> {
        file.read_exact_at(bytes, at)
    }
}

/// Where a file without a name is made in another way, there is none.
#[cfg(not(unix))]
mod system {
    use std::fs::File;
    use std::io;
    use std::path::Path;

    pub(super) fn create(_: &Path) -> io::Result<File> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn write_all_at(_: &File, _: &[u8], _: u64) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }

    pub(super) fn read_exact_at(_: &File, _: &mut [u8], _: u64) -> io::Result<()> {
        Err(io::ErrorKind::Unsupported.into())
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    #[test]
    fn a_name_that_is_taken_is_not_tried_again() {
        let mut tried = Vec::new();
        let made = with_new_name(|name| {
            tried.push(name.to_owned());
            match tried.len() {
                TRIES => Ok(tried.len()),
                _ => Err(io::ErrorKind::AlreadyExists.into()),
            }
        });
        assert_eq!(made.unwrap(), TRIES);
        let begin = format!("ryo-upload-{}-", std::process::id());
        for name in &tried {
            let (count, random) = name.strip_prefix(&begin).unwrap().split_once('-').unwrap();
            assert!(count.parse::<u64>().is_ok());
            assert!(random.len() == 16 && u64::from_str_radix(random, 16).is_ok());
        }
        let random: BTreeSet<_> = tried.iter().map(|n| &n[n.len() - 16..]).collect();
        assert_eq!(random.len(), TRIES);
    }

    #[test]
    fn the_search_for_a_name_ends() {
        for (kind, expected) in [
            (io::ErrorKind::AlreadyExists, TRIES),
            // Another name would not help.
            (io::ErrorKind::PermissionDenied, 1),
        ] {
            let mut tries = 0;
            let made: io::Result<()> = with_new_name(|_| {
                tries += 1;
                Err(kind.into())
            });
            assert_eq!((made.unwrap_err().kind(), tries), (kind, expected));
        }
    }

    /// Runs each job where it is handed in.
    #[cfg(unix)]
    struct Here;

    #[cfg(unix)]
    impl Blocking for Here {
        fn run(&self, job: Box<dyn FnOnce() + Send>) {
            job();
        }
    }

    /// A new directory of a test, which goes with all that is in it.
    #[cfg(unix)]
    struct Dir(std::path::PathBuf);

    #[cfg(unix)]
    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// Neither a file that is there is opened nor one behind a link made.
    #[cfg(unix)]
    #[test]
    fn a_name_that_exists_is_never_opened() {
        let dir = with_new_name(|name| {
            let dir = std::env::temp_dir().join(name);
            std::fs::create_dir(&dir).map(|()| Dir(dir))
        });
        let dir = dir.unwrap();
        let [taken, link, target] = ["taken", "link", "target"].map(|name| dir.0.join(name));
        std::fs::write(&taken, "mine").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        for path in [&taken, &link] {
            let made = system::create(path).map_err(|e| e.kind());
            assert_eq!(made.err(), Some(io::ErrorKind::AlreadyExists));
        }
        assert_eq!(std::fs::read(&taken).unwrap(), b"mine");
        assert!(!target.exists());
    }

    /// The same on every Unix; `tests/multipart_read.rs` looks from outside,
    /// which only Linux allows. The `umask` can take rights from the owner too.
    #[cfg(unix)]
    #[test]
    fn a_file_has_no_name_and_is_the_owners_alone() {
        use std::os::unix::fs::MetadataExt;
        let kept = Kept::new(&std::env::temp_dir(), Arc::new(Here)).unwrap();
        let metadata = kept.file().metadata().unwrap();
        assert_eq!((metadata.nlink(), metadata.mode() & 0o7177), (0, 0));
    }

    /// Someone else can cut the file, by its descriptor. A read that finds too
    /// little has failed, and gives no bytes that nobody has sent.
    #[cfg(unix)]
    #[test]
    fn a_read_behind_the_end_of_the_file_fails() {
        let kept = Arc::new(Kept::new(&std::env::temp_dir(), Arc::new(Here)).unwrap());
        kept.write(&[7; 100], 0).unwrap();
        kept.file().set_len(60).unwrap();
        let read = |at, len| {
            let mut read = std::pin::pin!(kept.clone().read(at, len));
            let mut cx = std::task::Context::from_waker(std::task::Waker::noop());
            match read.as_mut().poll(&mut cx) {
                std::task::Poll::Ready(read) => read.map_err(|e| e.kind()),
                std::task::Poll::Pending => panic!("its job has run"),
            }
        };
        assert_eq!(read(10, 50), Ok(vec![7; 50]));
        for (at, len) in [(10, 51), (59, 2), (60, 1), (90, 10)] {
            assert_eq!(read(at, len), Err(io::ErrorKind::UnexpectedEof));
        }
    }

    #[test]
    fn a_fault_says_what_was_done_and_what_kind_of_error_came() {
        let e = io::Error::new(io::ErrorKind::StorageFull, "/secret/path");
        let fault = failed("write", &e);
        assert_eq!(fault.kind, FaultKind::Internal);
        assert_eq!(
            fault.message,
            "the temporary file of a form: write: no storage space"
        );
    }
}
