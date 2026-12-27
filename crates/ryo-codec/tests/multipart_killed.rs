//! A server that is killed while it reads a body leaves no file behind, and one
//! whose disk is full says so.

#![forbid(unsafe_code)]

mod multipart_support;

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ryo_codec::multipart::{Blocking, IN_MEMORY, Stopped, Storage};

use multipart_support::*;

/// Tells the child where to put its file, and after how many jobs to die.
const DIR: &str = "RYO_TEST_MULTIPART_DIR";
const JOBS: &str = "RYO_TEST_MULTIPART_JOBS";

/// Kills the process in the job after the first `left` ones.
struct Kills {
    left: AtomicUsize,
}

impl Blocking for Kills {
    fn run(&self, job: Box<dyn FnOnce() + Send>) {
        if self.left.fetch_sub(1, Ordering::SeqCst) == 0 {
            let files = std::fs::read_dir("/dev/fd").unwrap();
            println!("{} descriptors", files.count());
            std::process::abort();
        }
        job();
    }
}

/// What the child does; nothing if this is not the child.
#[test]
fn the_child() {
    let (Ok(dir), Ok(jobs)) = (std::env::var(DIR), std::env::var(JOBS)) else {
        return;
    };
    let left = AtomicUsize::new(jobs.parse().unwrap());
    let storage = ryo_codec::multipart::Storage {
        in_memory: 1_000,
        ..ryo_codec::multipart::Storage::new(
            std::path::PathBuf::from(dir),
            Arc::new(Kills { left }),
        )
    };
    let body = Form::new().file("a", "b", noise(10_000, 1)).end();
    let _ = read_in(&body, 300, &storage);
    panic!("it is dead by now");
}

#[test]
fn a_process_that_dies_leaves_no_file() {
    let dir = Dir::new("killed");
    let descriptors = [0, 1, 4, 10].map(|jobs: usize| {
        let mut child = Command::new(std::env::current_exe().unwrap());
        child.args(["--exact", "the_child", "--nocapture", "--test-threads=1"]);
        child.env(DIR, dir.path()).env(JOBS, jobs.to_string());
        let ended = child.output().unwrap();
        assert_eq!(ended.status.code(), None, "a signal has ended it");
        assert_eq!(dir.names(), [""; 0], "after {jobs} jobs");
        let said = String::from_utf8(ended.stdout).unwrap();
        let count = said.lines().find_map(|line| {
            let (before, _) = line.split_once(" descriptors")?;
            before.rsplit(' ').next()?.parse::<usize>().ok()
        });
        count.unwrap_or_else(|| panic!("the child has not come so far: {said}"))
    });
    // It had the file open when it died, but for the first time.
    let first = descriptors[0];
    assert_eq!(descriptors, [first, first + 1, first + 1, first + 1]);
}

/// Tells the child to read bodies that do not fit on its disk.
const FULL: &str = "RYO_TEST_MULTIPART_FULL";

/// What the child does whose files may have 8 blocks. How long a block is
/// differs from shell to shell: 512 bytes or 1 KiB. In each case there is a body
/// whose last write is cut in the middle.
#[test]
fn the_child_with_a_full_disk() {
    let Ok(dir) = std::env::var(FULL) else {
        return;
    };
    let mut faults = 0;
    for (len, in_memory) in [(5_000, 3_000), (10_000, 6_000), (20_000, 1_000)] {
        let storage = Storage {
            in_memory,
            ..Storage::new(std::path::PathBuf::from(&dir), Arc::new(AtOnce::default()))
        };
        let empty = Form::new().file("a", "b", "").end();
        let body = Form::new()
            .file("a", "b", noise(len - empty.len(), 1))
            .end();
        match read_in(&body, 300, &storage) {
            // It has fitted, and then all of it is there.
            Ok(form) => {
                let all = done(form.body().read(0, len)).unwrap();
                assert!(all == body, "{len} bytes are not what was sent");
            }
            Err(Stopped::Fault(fault)) => {
                let kind = std::io::ErrorKind::FileTooLarge;
                assert!(fault.message.ends_with(&format!(": write: {kind}")));
                faults += 1;
            }
            Err(e) => panic!("{e:?}"),
        }
        // Another request does not need the disk.
        let storage = Storage {
            in_memory: IN_MEMORY,
            ..storage
        };
        assert!(read_in(&body, 300, &storage).is_ok());
    }
    println!("{faults} faults");
}

/// The system writes what still fits, and refuses the rest with the next call:
/// so does a disk that is full, and so does a limit on the length of files,
/// which needs no disk of its own.
#[test]
fn a_disk_that_is_full_is_a_fault() {
    let dir = Dir::new("full");
    let mut child = Command::new("sh");
    // Without the `trap` a signal would end the child.
    child.args(["-c", "trap '' XFSZ; ulimit -f 8; exec \"$0\" \"$@\""]);
    child.arg(std::env::current_exe().unwrap());
    child.args(["--exact", "the_child_with_a_full_disk", "--nocapture"]);
    let ended = child.env(FULL, dir.path()).output().unwrap();
    let said = String::from_utf8_lossy(&ended.stdout);
    assert!(ended.status.success(), "{said}");
    assert!(
        said.contains("2 faults") || said.contains("3 faults"),
        "{said}"
    );
    assert_eq!(dir.names(), [""; 0]);
}
