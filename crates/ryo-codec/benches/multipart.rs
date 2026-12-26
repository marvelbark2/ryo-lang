//! The bench of T-CD-03: a form of 16 MiB with five texts and a file of random
//! bytes, which comes in chunks of 64 KiB, is cut into its parts at 1 GiB/s or
//! more.
//!
//! On a machine that does other things too, a rate says little. So `copy` moves
//! the same bytes in the same chunks and the same run, and the ratio of the two
//! is what to compare. Without a bound are a file of lines, each of which has a
//! CR to look at, a form of 5,000 small parts, and all of `read`, with the
//! temporary file and with a thread for its jobs.

use std::convert::Infallible;
use std::hint::black_box;
use std::pin::pin;
use std::sync::{Arc, Mutex, mpsc};
use std::task::{Context, Poll, Wake, Waker};
use std::thread::Thread;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use ryo_codec::multipart::{Blocking, Delimiter, Parser, Parts, Source, Storage, read};

const CHUNK: usize = 64 << 10;
const WHOLE: usize = 16 << 20;

const BOUNDARY: &str = "----WebKitFormBoundary7MA4YWxkTrZu0gW";

fn delimiter() -> Delimiter {
    Delimiter::of(&format!("multipart/form-data; boundary={BOUNDARY}")).unwrap()
}

/// The bytes of a generator that is no secret: the same in each run.
fn random(len: usize) -> Vec<u8> {
    let mut state = 0x9e37_79b9_7f4a_7c15_u64;
    let words = std::iter::repeat_with(|| {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state.wrapping_mul(0x2545_f491_4f6c_dd1d).to_le_bytes()
    });
    words.flatten().take(len).collect()
}

/// Lines of 80 characters, each with CR and LF.
fn lines(len: usize) -> Vec<u8> {
    let line = "The quick brown fox jumps over the lazy dog, then it goes home to its den again.";
    assert_eq!(line.len(), 80);
    line.bytes().chain(*b"\r\n").cycle().take(len).collect()
}

fn text(body: &mut Vec<u8>, name: &str, text: &str) {
    let head = "Content-Disposition: form-data; name=";
    body.extend(format!("--{BOUNDARY}\r\n{head}\"{name}\"\r\n\r\n{text}\r\n").bytes());
}

/// Five texts and one file, 16 MiB together.
fn with_a_file(content: impl Fn(usize) -> Vec<u8>) -> Vec<u8> {
    let mut body = Vec::new();
    for name in ["title", "author", "language", "tags", "summary"] {
        text(&mut body, name, "What somebody writes in such a field.");
    }
    let head = "Content-Disposition: form-data; name=\"scan\"; filename=\"scan.tiff\"\r\n\
                Content-Type: image/tiff";
    body.extend(format!("--{BOUNDARY}\r\n{head}\r\n\r\n").bytes());
    let end = format!("\r\n--{BOUNDARY}--\r\n");
    body.extend(content(WHOLE - body.len() - end.len()));
    body.extend(end.bytes());
    assert_eq!(body.len(), WHOLE);
    body
}

fn small_parts() -> Vec<u8> {
    let mut body = Vec::new();
    for n in 0..5_000 {
        text(&mut body, &format!("lines.{n}.quantity"), "12");
    }
    body.extend(format!("--{BOUNDARY}--\r\n").bytes());
    body
}

fn parse(delimiter: &Delimiter, body: &[u8]) -> Parts {
    let mut parser = Parser::new(delimiter);
    for chunk in body.chunks(CHUNK) {
        parser.feed(chunk).unwrap();
    }
    parser.finish().unwrap()
}

fn parser(c: &mut Criterion) {
    let delimiter = delimiter();
    let bodies = [
        ("random", with_a_file(random), (6, 1)),
        ("lines", with_a_file(lines), (6, 1)),
        ("small_parts", small_parts(), (5_000, 0)),
    ];
    let mut group = c.benchmark_group("multipart");
    for (name, body, parts) in &bodies {
        let given = parse(&delimiter, body);
        assert_eq!((given.pairs.len(), given.files.len()), *parts);
        group.throughput(Throughput::Bytes(body.len() as u64));
        group.bench_with_input(BenchmarkId::new("copy", name), body, |b, body| {
            let mut to = vec![0; CHUNK];
            b.iter(|| {
                for chunk in black_box(body).chunks(CHUNK) {
                    to[..chunk.len()].copy_from_slice(chunk);
                    black_box(&mut to);
                }
            });
        });
        group.bench_with_input(BenchmarkId::new("parse", name), body, |b, body| {
            b.iter(|| parse(&delimiter, black_box(body)));
        });
    }
    group.finish();
}

/// A body that is there already.
struct Ready<'a>(std::slice::Chunks<'a, u8>);

impl<'a> Source for Ready<'a> {
    type Chunk = &'a [u8];
    type Error = Infallible;

    fn poll_chunk(&mut self, _: &mut Context<'_>) -> Poll<Option<Result<&'a [u8], Infallible>>> {
        Poll::Ready(self.0.next().map(Ok))
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// One thread for all jobs.
struct Worker(Mutex<mpsc::Sender<Job>>);

impl Worker {
    fn new() -> Worker {
        let (jobs, next) = mpsc::channel::<Job>();
        std::thread::spawn(move || next.into_iter().for_each(|job| job()));
        Worker(Mutex::new(jobs))
    }
}

impl Blocking for Worker {
    fn run(&self, job: Job) {
        self.0.lock().unwrap().send(job).unwrap();
    }
}

struct Unpark(Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

fn block_on<F: Future>(future: F) -> F::Output {
    let mut future = pin!(future);
    let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
    let mut cx = Context::from_waker(&waker);
    loop {
        match future.as_mut().poll(&mut cx) {
            Poll::Ready(v) => return v,
            Poll::Pending => std::thread::park(),
        }
    }
}

fn reading(c: &mut Criterion) {
    let (delimiter, body) = (delimiter(), with_a_file(random));
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"));
    let in_a_file = Storage::new(dir, Arc::new(Worker::new()));
    let in_memory = Storage {
        in_memory: WHOLE,
        ..in_a_file.clone()
    };
    let mut group = c.benchmark_group("multipart/read");
    group
        .throughput(Throughput::Bytes(WHOLE as u64))
        .sample_size(20);
    for (name, storage) in [("in_a_file", in_a_file), ("in_memory", in_memory)] {
        group.bench_function(name, |b| {
            b.iter(|| {
                let source = Ready(black_box(&body).chunks(CHUNK));
                block_on(read(source, &delimiter, &storage)).unwrap()
            });
        });
    }
    group.finish();
}

criterion_group!(benches, parser, reading);
criterion_main!(benches);
