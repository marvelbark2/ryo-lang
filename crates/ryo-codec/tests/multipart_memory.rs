//! The memory of a request while it reads its body. The memory measured is that
//! of the process, so this is the only test here.

#![forbid(unsafe_code)]

mod multipart_support;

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

/// From the least to the most, as the system remembers the most.
#[test]
fn a_request_holds_its_buffer_and_its_texts() {
    let dir = Dir::new("memory");
    let storage = dir.storage(Arc::new(AtOnce::default()), IN_MEMORY);
    let delimiter = delimiter();

    // A thousand clients that have sent one byte and then nothing.
    let (waiting, bytes) = grown(|| {
        let mut all: Vec<_> = (0..1_000)
            .map(|_| {
                let source = Script::new([Give::Chunk(b"-".to_vec()), Give::Hang]);
                Driven::new(read(source, &delimiter, &storage))
            })
            .collect();
        assert!(all.iter_mut().all(|reading| reading.go().is_pending()));
        all
    });
    assert!(bytes < 4 * MIB, "{bytes} bytes for 1,000 that wait");
    drop(waiting);

    // A file of 100 MiB, of which nothing stays.
    let begin = format!("--{BOUNDARY}\r\n{HEAD}a; filename=b\r\n\r\n");
    let block = "x".repeat(1 << 16);
    let (form, bytes) = grown(|| read_all(begin, 1_600, |_| block.clone(), &dir));
    assert!(form.body().len() > 100 * MIB as u64);
    assert!(bytes < 4 * MIB, "{bytes} bytes for a file");
    drop(form);

    // As many files as there may be, each with nothing in it.
    let part = |n: usize, more: &str| format!("\r\n--{BOUNDARY}\r\n{HEAD}\"{n}{more}\"\r\n\r\n");
    let file = "\"; filename=\"b";
    let (form, bytes) = grown(|| read_all(String::new(), MAX_PAIRS, |n| part(n, file), &dir));
    assert_eq!(form.pairs().len(), MAX_PAIRS);
    assert!(bytes < 8 * MIB, "{bytes} bytes for the most files");
    drop(form);

    // Names that are as long together as all texts may be. What the client has
    // written for a quote is twice as long as the quote. Put together in steps
    // that double, such a name has just outgrown 2 KiB and has room for 4.
    let quotes = "\\\"".repeat(2_050);
    let times = MAX_TEXT / 2_054;
    let part = |n: usize| format!("\r\n--{BOUNDARY}\r\n{HEAD}\"{quotes}{n}\"\r\n\r\n");
    let (form, bytes) = grown(|| read_all(String::new(), times, part, &dir));
    assert_eq!(form.pairs().len(), times);
    assert!(bytes < MAX_TEXT + 4 * MIB, "{bytes} bytes for long names");
}
