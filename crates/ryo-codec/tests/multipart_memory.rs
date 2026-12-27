//! The memory of a request while it reads its body. The memory measured is that
//! of a process, so each case is one of its own: what one gave back would hide
//! what the next one takes.

#![forbid(unsafe_code)]

mod multipart_support;

use std::env;
use std::process::Command;
use std::sync::Arc;
use std::task::{Context, Poll};

use ryo_codec::form::MAX_PAIRS;
use ryo_codec::multipart::{IN_MEMORY, MAX_TEXT, Multipart, Source, read};

use multipart_support::*;

const MIB: usize = 1 << 20;

/// Memory of this process in KiB: the most that it ever had where the system
/// tells it (Linux), or else what it has now.
fn resident_kib() -> usize {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    if let Some(line) = status.lines().find(|l| l.starts_with("VmHWM:")) {
        return line.split_whitespace().nth(1).unwrap().parse().unwrap();
    }
    let out = Command::new("ps")
        .args(["-o", "rss=", "-p", &std::process::id().to_string()])
        .output()
        .expect("ps runs");
    String::from_utf8_lossy(&out.stdout).trim().parse().unwrap()
}

/// By how many bytes the process has grown when `work` has ended, with what it
/// gives still there.
fn grown<T>(work: impl FnOnce() -> T) -> (T, usize) {
    let before = resident_kib();
    let made = work();
    let after = resident_kib();
    (made, after.saturating_sub(before) * 1024)
}

/// A body that is written while it is read: `begin`, `times` times what `piece`
/// gives, and the end. So the test itself has none of it.
struct Endless<F> {
    begin: Option<String>,
    piece: F,
    n: usize,
    times: usize,
}

impl<F: Fn(usize) -> String> Source for Endless<F> {
    type Chunk = String;
    type Error = TooLarge;

    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<String, TooLarge>>> {
        if let Some(begin) = self.begin.take() {
            return Poll::Ready(Some(Ok(begin)));
        }
        self.n += 1;
        Poll::Ready(match self.n - 1 {
            n if n < self.times => Some(Ok((self.piece)(n))),
            n if n == self.times => Some(Ok(format!("\r\n--{BOUNDARY}--"))),
            _ => None,
        })
    }
}

/// Reads a body whose file goes to a directory of the test.
fn read_all(begin: String, times: usize, piece: impl Fn(usize) -> String, dir: &Dir) -> Multipart {
    let storage = dir.storage(Arc::new(AtOnce::default()), IN_MEMORY);
    let source = Endless {
        begin: Some(begin),
        piece,
        n: 0,
        times,
    };
    done(read(source, &delimiter(), &storage)).unwrap()
}

const HEAD: &str = "Content-Disposition: form-data; name=";

/// Says to a process that this test began which case is its own.
const CASE: &str = "RYO_MULTIPART_MEMORY_CASE";

/// What a case does, and measures.
type Run = fn(&Dir);

const CASES: [(&str, Run); 5] = [
    ("clients that wait", clients_that_wait),
    ("a file", a_file),
    ("the most files", the_most_files),
    ("long names", long_names),
    ("long texts", long_texts),
];

#[test]
fn a_request_holds_its_buffer_and_its_texts() {
    if let Ok(case) = env::var(CASE) {
        let (_, run) = CASES.iter().find(|(name, _)| *name == case).unwrap();
        return run(&Dir::new("memory"));
    }
    let this = env::current_exe().expect("a test knows its own path");
    for (case, _) in CASES {
        let out = Command::new(&this)
            .args(["a_request_holds_its_buffer_and_its_texts", "--exact"])
            .arg("--nocapture")
            .env(CASE, case)
            .output()
            .expect("a test can run itself");
        let told = String::from_utf8_lossy(&out.stdout);
        let wrong = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{case}: {told}{wrong}");
        let line = told.lines().find(|l| l.contains(MEASURED));
        println!("{case}: {}", line.unwrap_or_else(|| panic!("{told}")));
    }
}

/// What the line of a measure has in it.
const MEASURED: &str = "bytes, of at most";

#[track_caller]
fn within(bytes: usize, most: usize) {
    println!("{bytes} {MEASURED} {most}");
    assert!(bytes < most);
}

/// A thousand that have sent one byte and then nothing.
fn clients_that_wait(dir: &Dir) {
    let storage = dir.storage(Arc::new(AtOnce::default()), IN_MEMORY);
    let delimiter = delimiter();
    let (_waiting, bytes) = grown(|| {
        let mut all: Vec<_> = (0..1_000)
            .map(|_| {
                let source = Script::new([Give::Chunk(b"-".to_vec()), Give::Hang]);
                Driven::new(read(source, &delimiter, &storage))
            })
            .collect();
        assert!(all.iter_mut().all(|reading| reading.go().is_pending()));
        all
    });
    within(bytes, 4 * MIB);
}

/// One of 100 MiB, of which nothing stays.
fn a_file(dir: &Dir) {
    let begin = format!("--{BOUNDARY}\r\n{HEAD}a; filename=b\r\n\r\n");
    let block = "x".repeat(1 << 16);
    let (form, bytes) = grown(|| read_all(begin, 1_600, |_| block.clone(), dir));
    assert!(form.body().len() > 100 * MIB as u64);
    within(bytes, 4 * MIB);
}

/// As many as there may be, each with nothing in it.
fn the_most_files(dir: &Dir) {
    let part = |n| format!("\r\n--{BOUNDARY}\r\n{HEAD}\"{n}\"; filename=\"b\"\r\n\r\n");
    let (form, bytes) = grown(|| read_all(String::new(), MAX_PAIRS, part, dir));
    assert_eq!(form.pairs().len(), MAX_PAIRS);
    within(bytes, 8 * MIB);
}

/// What a form may take whose names and texts are as long as they may be. The
/// blocks of an allocator are up to a quarter larger than what is in them, but
/// not twice as large.
const TEXTS: usize = MAX_TEXT + 6 * MIB;

/// Names that are as long together as all texts may be. What the client has
/// written for a quote is twice as long as the quote. Put together in steps
/// that double, such a name has just outgrown 2 KiB and has room for 4.
fn long_names(dir: &Dir) {
    let quotes = "\\\"".repeat(2_050);
    let times = MAX_TEXT / 2_054;
    let part = |n| format!("\r\n--{BOUNDARY}\r\n{HEAD}\"{quotes}{n}\"\r\n\r\n");
    let (form, bytes) = grown(|| read_all(String::new(), times, part, dir));
    assert_eq!(form.pairs().len(), times);
    within(bytes, TEXTS);
}

/// The same for texts: each comes in two pieces, and the second one does not
/// fit where the first one is.
fn long_texts(dir: &Dir) {
    let (first, second) = ("x".repeat(2_048), "y".repeat(8));
    let times = MAX_TEXT / 2_060;
    let piece = |n: usize| match n % 2 {
        0 => format!("\r\n--{BOUNDARY}\r\n{HEAD}{}\r\n\r\n{first}", n / 2),
        _ => second.clone(),
    };
    let (form, bytes) = grown(|| read_all(String::new(), 2 * times, piece, dir));
    assert_eq!(form.pairs().len(), times);
    within(bytes, TEXTS);
}
