//! The threads that turns run on.

use core::fmt;
use core::future::Future;
use core::num::NonZeroUsize;
use std::io;
use std::sync::{Arc, Mutex, PoisonError, mpsc};
use std::thread::{self, JoinHandle};

use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::task::LocalSet;

use super::caught;

/// The stack of a worker's thread.
///
/// Calls of Ryo code nest at most 2,000 deep in one task
/// ([`crate::signal::MAX_DEPTH`]). In the worst case each of them is a native
/// that calls a function value, or a turn inside the one before, and its
/// future is polled, resumed and dropped as deep. With the back end of the
/// tests that takes some 12 KiB of the thread's stack for each in a debug
/// build, 24 MiB in all, and some 4 KiB in an optimized one. The rest is for a
/// back end whose frames take more. It is address space: a page is only
/// used once it is touched. Branches of `parallel` nested as deep take next to
/// none, since the loop of the turn runs each of them from the same place.
pub const STACK_SIZE: usize = 64 << 20;

/// A job as it travels to its worker: it makes a future there and spawns it.
type Job = Box<dyn FnOnce(&Worker) + Send>;

/// One of the threads made by [`start_workers`], as the future that runs on it
/// is told, and the way to the others. It can go to any thread.
#[derive(Clone)]
pub struct Worker {
    index: usize,
    jobs: Arc<[UnboundedSender<Job>]>,
    panics: Panics,
}

/// The first panic of each worker.
type Panics = Arc<Mutex<Vec<(usize, String)>>>;

fn note_panic(panics: &Panics, worker: usize, message: impl Into<String>) {
    let mut panics = panics.lock().unwrap_or_else(PoisonError::into_inner);
    if !panics.iter().any(|&(w, _)| w == worker) {
        panics.push((worker, message.into()));
    }
}

impl Worker {
    /// Its number, from 0.
    pub fn index(&self) -> usize {
        self.index
    }

    /// How many workers there are.
    pub fn count(&self) -> usize {
        self.jobs.len()
    }

    /// Hands a job to the worker `worker`: `make` is run there, and the
    /// future that it gives runs beside the worker's own until it ends, or the
    /// worker does. A panic in it ends the job and is reported by
    /// [`Workers::join`]. Says whether the worker still runs.
    ///
    /// # Panics
    ///
    /// If there is no worker of that number.
    pub fn give<F>(&self, worker: usize, make: impl FnOnce() -> F + Send + 'static) -> bool
    where
        F: Future<Output = ()> + 'static,
    {
        let job: Job = Box::new(|on: &Worker| {
            let on = on.clone();
            tokio::task::spawn_local(async move {
                let mut made = Some(make);
                let mut future = None;
                let ended = core::future::poll_fn(move |cx| {
                    let polled = caught(|| {
                        let future = future.get_or_insert_with(|| {
                            Box::pin(made.take().expect("a job is made once")())
                        });
                        future.as_mut().poll(cx)
                    });
                    match polled {
                        Ok(poll) => poll.map(|()| None),
                        Err(fault) => core::task::Poll::Ready(Some(fault)),
                    }
                });
                if let Some(fault) = ended.await {
                    note_panic(&on.panics, on.index, fault.message);
                }
            });
        });
        self.jobs[worker].send(job).is_ok()
    }
}

impl fmt::Debug for Worker {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Worker")
            .field("index", &self.index)
            .field("count", &self.count())
            .finish_non_exhaustive()
    }
}

/// The threads made by [`start_workers`].
#[derive(Debug)]
#[must_use = "workers are joined"]
pub struct Workers {
    threads: Vec<JoinHandle<()>>,
    first: Worker,
}

/// A worker panicked, or a job on it did.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct WorkerPanicked {
    /// Which one.
    pub worker: usize,
    /// What the panic said.
    pub message: String,
}

impl fmt::Display for WorkerPanicked {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "worker {} panicked: {}", self.worker, self.message)
    }
}

impl core::error::Error for WorkerPanicked {}

impl Workers {
    /// The way to the workers, from any thread.
    pub fn handle(&self) -> &Worker {
        &self.first
    }

    /// Waits until every worker's future has ended. If any of them or a job
    /// panicked, gives the panic of the worker with the lowest number.
    pub fn join(self) -> Result<(), WorkerPanicked> {
        let panics = self.first.panics.clone();
        for (worker, thread) in self.threads.into_iter().enumerate() {
            if thread.join().is_err() {
                note_panic(&panics, worker, "the thread ended by a panic");
            }
        }
        let mut panics = panics.lock().unwrap_or_else(PoisonError::into_inner);
        panics.sort();
        match panics.first() {
            None => Ok(()),
            Some((worker, message)) => Err(WorkerPanicked {
                worker: *worker,
                message: message.clone(),
            }),
        }
    }
}

/// Starts `count` threads, or one for each core. Each has a tokio runtime of
/// its own, which never moves work to another, and runs there the future that
/// `make` makes on it: neither the future nor what it uses has to be `Send`. A
/// worker ends when its future does; what its jobs still do is dropped then.
///
/// If a thread cannot be started, none runs.
pub fn start_workers<M, F>(count: Option<NonZeroUsize>, make: M) -> io::Result<Workers>
where
    M: Fn(Worker) -> F + Send + Sync + 'static,
    F: Future<Output = ()> + 'static,
{
    let count = match count {
        Some(count) => count.get(),
        None => thread::available_parallelism().map_or(1, NonZeroUsize::get),
    };
    let (jobs, mut queues): (Vec<_>, Vec<_>) = (0..count).map(|_| unbounded_channel()).unzip();
    let first = Worker {
        index: 0,
        jobs: jobs.into(),
        panics: Panics::default(),
    };
    let make = Arc::new(make);
    let (mut threads, mut starts) = (Vec::new(), Vec::new());
    for (index, queue) in queues.drain(..).enumerate() {
        let worker = Worker {
            index,
            ..first.clone()
        };
        let make = make.clone();
        // Nothing runs before every thread is there. If one is not, the
        // senders are dropped and the others end.
        let (start, started) = mpsc::channel::<()>();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let thread = thread::Builder::new()
            .name(format!("ryo-worker-{index}"))
            .stack_size(STACK_SIZE)
            .spawn(move || {
                if started.recv().is_ok() {
                    work(&runtime, &worker, queue, &*make);
                }
            })?;
        threads.push(thread);
        starts.push(start);
    }
    for start in starts {
        // It fails if the thread is gone, which joining it reports.
        let _ = start.send(());
    }
    Ok(Workers { threads, first })
}

fn work<M, F>(
    runtime: &tokio::runtime::Runtime,
    worker: &Worker,
    mut queue: UnboundedReceiver<Job>,
    make: &M,
) where
    M: Fn(Worker) -> F,
    F: Future<Output = ()> + 'static,
{
    let set = LocalSet::new();
    let on = worker.clone();
    set.spawn_local(async move {
        while let Some(job) = queue.recv().await {
            job(&on);
        }
    });
    let ended = caught(|| set.block_on(runtime, async { make(worker.clone()).await }));
    if let Err(fault) = ended {
        note_panic(&worker.panics, worker.index, fault.message);
    }
    // What is left on the worker is dropped where it ran.
    if let Err(fault) = caught(|| drop(set)) {
        note_panic(&worker.panics, worker.index, fault.message);
    }
}
