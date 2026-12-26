//! A server that is killed while it reads a body leaves no file behind.

#![forbid(unsafe_code)]

mod multipart_support;

use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ryo_codec::multipart::Blocking;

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
