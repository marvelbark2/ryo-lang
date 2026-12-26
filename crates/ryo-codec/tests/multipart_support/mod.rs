//! What the tests of `multipart` share: bodies, sources that give them as a
//! test wants, and ways to run the jobs.

#![allow(dead_code, reason = "each test uses a part of it")]

pub mod agree;
pub mod model;

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Wake, Waker};

use ryo_codec::multipart::{Blocking, Delimiter, Multipart, Source, Stopped, Storage, read};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, Kind, OpaqueClass};

/// The boundary of all bodies that are written here.
pub const BOUNDARY: &str = "X-cut";

pub fn delimiter() -> Delimiter {
    Delimiter::of("multipart/form-data; boundary=X-cut").unwrap()
}

/// A form that is written part by part.
#[derive(Clone, Default)]
pub struct Form(Vec<u8>);

impl Form {
    pub fn new() -> Form {
        Form::default()
    }

    /// A part with these headers.
    pub fn part(mut self, head: &str, content: impl AsRef<[u8]>) -> Form {
        self.0
            .extend(format!("--{BOUNDARY}\r\n{head}\r\n\r\n").as_bytes());
        self.0.extend(content.as_ref());
        self.0.extend(b"\r\n");
        self
    }

    pub fn text(self, name: &str, text: &str) -> Form {
        let head = format!("Content-Disposition: form-data; name=\"{name}\"");
        self.part(&head, text)
    }

    pub fn file(self, name: &str, filename: &str, content: impl AsRef<[u8]>) -> Form {
        let head = format!(
            "Content-Disposition: form-data; name=\"{name}\"; filename=\"{filename}\"\r\n\
             Content-Type: image/png"
        );
        self.part(&head, content)
    }

    /// The whole body.
    pub fn end(mut self) -> Vec<u8> {
        self.0.extend(format!("--{BOUNDARY}--\r\n").as_bytes());
        self.0
    }
}

/// Bytes of which no two blocks are the same.
pub fn noise(len: usize, seed: u64) -> Vec<u8> {
    let mut x = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15) | 1;
    let mut next = || {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        x.to_le_bytes()
    };
    let mut all: Vec<u8> = (0..len.div_ceil(8)).flat_map(|_| next()).collect();
    all.truncate(len);
    all
}

/// What a [`Script`] gives next.
#[derive(Clone, Debug)]
pub enum Give {
    Chunk(Vec<u8>),
    /// Nothing, and it wakes the task at once.
    Wait,
    /// Nothing for ever, as a client that has stopped.
    Hang,
    /// The body is over its limit.
    TooLarge,
}

/// The error of a [`Script`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct TooLarge;

/// A source that does as it is told.
#[derive(Clone, Debug, Default)]
pub struct Script {
    pub steps: VecDeque<Give>,
    /// How often it was asked.
    pub asked: Arc<AtomicUsize>,
}

impl Script {
    pub fn new(steps: impl IntoIterator<Item = Give>) -> Script {
        Script {
            steps: steps.into_iter().collect(),
            asked: Arc::default(),
        }
    }

    /// `body` in chunks of `len` bytes.
    pub fn chunks(body: &[u8], len: usize) -> Script {
        Script::new(body.chunks(len).map(|c| Give::Chunk(c.to_vec())))
    }

    pub fn then(mut self, give: Give) -> Script {
        self.steps.push_back(give);
        self
    }
}

impl Source for Script {
    type Chunk = Vec<u8>;
    type Error = TooLarge;

    fn poll_chunk(&mut self, cx: &mut Context<'_>) -> Poll<Option<Result<Vec<u8>, TooLarge>>> {
        self.asked.fetch_add(1, Ordering::SeqCst);
        match self.steps.pop_front() {
            None => Poll::Ready(None),
            Some(Give::Chunk(chunk)) => Poll::Ready(Some(Ok(chunk))),
            Some(Give::TooLarge) => Poll::Ready(Some(Err(TooLarge))),
            Some(Give::Wait) => {
                cx.waker().wake_by_ref();
                Poll::Pending
            }
            Some(Give::Hang) => {
                self.steps.push_front(Give::Hang);
                Poll::Pending
            }
        }
    }
}

type Job = Box<dyn FnOnce() + Send>;

/// Runs each job where it is handed in.
#[derive(Default)]
pub struct AtOnce(pub AtomicUsize);

impl Blocking for AtOnce {
    fn run(&self, job: Job) {
        self.0.fetch_add(1, Ordering::SeqCst);
        job();
    }
}

/// Keeps the jobs until the test runs them, or drops them.
#[derive(Default)]
pub struct WhenTold(Mutex<VecDeque<Job>>);

impl Blocking for WhenTold {
    fn run(&self, job: Job) {
        self.0.lock().unwrap().push_back(job);
    }
}

impl WhenTold {
    pub fn waiting(&self) -> usize {
        self.0.lock().unwrap().len()
    }

    /// The next job, which may hand in others when it runs or is dropped.
    pub fn take(&self) -> Option<Job> {
        self.0.lock().unwrap().pop_front()
    }

    /// Runs one job and says whether there was one.
    pub fn step(&self) -> bool {
        self.take().map(|job| job()).is_some()
    }

    pub fn all(&self) {
        while self.step() {}
    }
}

/// Runs each job on a thread of its own.
#[derive(Default)]
pub struct Threads(Mutex<Vec<std::thread::JoinHandle<()>>>);

impl Blocking for Threads {
    fn run(&self, job: Job) {
        let thread = std::thread::spawn(job);
        self.0.lock().unwrap().push(thread);
    }
}

impl Threads {
    /// Waits until no job is left, also of those that a job has handed in.
    pub fn join(&self) {
        loop {
            let threads = std::mem::take(&mut *self.0.lock().unwrap());
            if threads.is_empty() {
                return;
            }
            threads
                .into_iter()
                .for_each(|thread| thread.join().unwrap());
        }
    }
}

/// A directory of a test's own, which goes with it.
pub struct Dir(PathBuf);

impl Dir {
    pub fn new(name: &str) -> Dir {
        let name = format!("multipart-{}-{name}", std::process::id());
        let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }

    /// The names that are in it.
    pub fn names(&self) -> Vec<String> {
        let entries = std::fs::read_dir(&self.0).unwrap();
        let names = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
        let mut names: Vec<_> = names.collect();
        names.sort();
        names
    }

    pub fn storage(&self, blocking: Arc<dyn Blocking>, in_memory: usize) -> Storage {
        Storage {
            in_memory,
            ..Storage::new(&*self.0, blocking)
        }
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Counts how often a task is woken.
#[derive(Default)]
pub struct Woken(pub AtomicUsize);

impl Wake for Woken {
    fn wake(self: Arc<Self>) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

impl Woken {
    pub fn count(&self) -> usize {
        self.0.load(Ordering::SeqCst)
    }
}

/// A future that the test polls by hand.
pub struct Driven<F: Future> {
    pub future: Pin<Box<F>>,
    pub woken: Arc<Woken>,
}

impl<F: Future> Driven<F> {
    pub fn new(future: F) -> Driven<F> {
        Driven {
            future: Box::pin(future),
            woken: Arc::default(),
        }
    }

    pub fn poll(&mut self) -> Poll<F::Output> {
        let waker = Waker::from(self.woken.clone());
        self.future.as_mut().poll(&mut Context::from_waker(&waker))
    }

    /// Polls for as long as somebody wakes it.
    pub fn go(&mut self) -> Poll<F::Output> {
        loop {
            let before = self.woken.count();
            let polled = self.poll();
            if polled.is_ready() || self.woken.count() == before {
                return polled;
            }
        }
    }

    /// The same up to the end. Whenever it waits, `meanwhile` has to do what
    /// it waits for, and has to wake it.
    #[track_caller]
    pub fn end_with(&mut self, meanwhile: impl Fn()) -> F::Output {
        loop {
            if let Poll::Ready(v) = self.go() {
                return v;
            }
            let before = self.woken.count();
            meanwhile();
            assert!(self.woken.count() > before, "nobody has woken it");
        }
    }

    /// The same up to the end, which has to come.
    #[track_caller]
    pub fn end(&mut self) -> F::Output {
        match self.go() {
            Poll::Ready(v) => v,
            Poll::Pending => panic!("it waits for something that does not come"),
        }
    }
}

/// Drives `future` while jobs run as `blocking` does it.
#[track_caller]
pub fn done<F: Future>(future: F) -> F::Output {
    Driven::new(future).end()
}

/// Reads a body to the end, in chunks of `len` bytes.
pub fn read_in(body: &[u8], len: usize, storage: &Storage) -> Result<Multipart, Stopped<TooLarge>> {
    done(read(Script::chunks(body, len), &delimiter(), storage))
}

/// The type `Upload`, alone in a table.
pub fn upload_table() -> (DescTable, DescId) {
    let mut b = DescBuilder::new();
    let class = OpaqueClass::Handle;
    let id = b.add("Upload", Kind::Opaque { class });
    (b.build().unwrap(), id)
}
