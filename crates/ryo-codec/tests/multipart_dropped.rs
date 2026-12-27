//! Ten thousand uploads that nobody wants any more leave no file and no
//! descriptor. This has a process of its own, whose descriptors it counts, so
//! no other test may stand here.

#![forbid(unsafe_code)]

mod multipart_support;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};

use ryo_codec::multipart::natives::Bytes;
use ryo_codec::multipart::{BadRequest, Blocking, Multipart, Stopped, read};
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{CallArg, CallTypes, Called, NativeCx};
use ryo_rt::desc::DescId;
use ryo_rt::region::{Region, RegionHost};

use multipart_support::*;

type Job = Box<dyn FnOnce() + Send>;

/// Two threads that run the jobs of some uploads, so that some are dropped
/// while a job is running.
struct Pool {
    jobs: Mutex<mpsc::Sender<Job>>,
    left: Arc<AtomicUsize>,
}

impl Pool {
    fn new() -> Pool {
        let (jobs, next) = mpsc::channel::<Job>();
        let (next, left) = (Arc::new(Mutex::new(next)), Arc::new(AtomicUsize::new(0)));
        for _ in 0..2 {
            let (next, left) = (next.clone(), left.clone());
            std::thread::spawn(move || {
                loop {
                    let job = next.lock().unwrap().recv();
                    let Ok(job) = job else { return };
                    job();
                    left.fetch_sub(1, Ordering::SeqCst);
                }
            });
        }
        Pool {
            jobs: Mutex::new(jobs),
            left,
        }
    }

    /// Until all jobs are done, also those that jobs have handed in.
    fn rest(&self) {
        while self.left.load(Ordering::SeqCst) > 0 {
            std::thread::yield_now();
        }
    }
}

impl Blocking for Pool {
    fn run(&self, job: Job) {
        self.left.fetch_add(1, Ordering::SeqCst);
        self.jobs.lock().unwrap().send(job).unwrap();
    }
}

fn descriptors() -> usize {
    std::fs::read_dir("/dev/fd").unwrap().count()
}

/// Reads `source` as far as it goes by itself, with a job run now and then.
fn read_whole(body: &[u8], dir: &Dir, blocking: &Arc<WhenTold>) -> Multipart {
    let storage = dir.storage(blocking.clone(), 64);
    let delimiter = delimiter();
    let mut reading = Driven::new(read(Script::chunks(body, 100), &delimiter, &storage));
    reading.end_with(|| assert!(blocking.step())).unwrap()
}

/// Makes the object of the file, calls `u.bytes()` and leaves it at a wait, if
/// it is to be `called`. The region ends with the object still in use.
fn end_a_region(form: Multipart, called: bool) {
    let (descs, id) = upload_table();
    let region = Region::new();
    let mut host = TestHost::over(&region, &descs);
    let mut cx = NativeCx::new(&mut host);
    let files = RegionHost::new(&region, &descs);
    let upload = form.files(&files, &descs[id])(0).unwrap();
    drop(form);
    if called {
        let args = [CallArg::owned(&upload)];
        let types = CallTypes::NONE.with_result(DescId::BYTES);
        let called = cx.call_native_with::<Bytes>(&args, types);
        let Ok(Called::Waiting(call)) = called else {
            panic!("the file is read in a job");
        };
        let mut call = Driven::new(call.wait());
        assert!(call.go().is_pending());
    }
    std::mem::forget(upload);
}

/// The moments at which an upload is dropped.
const MOMENTS: usize = 12;

fn drop_at(moment: usize, body: &[u8], dir: &Dir, pool: &Arc<Pool>) {
    let blocking = Arc::new(WhenTold::default());
    let storage = dir.storage(blocking.clone(), 64);
    let delimiter = delimiter();
    let reading = |chunks: usize, jobs: usize| {
        let mut source = Script::chunks(body, 50);
        source.steps.truncate(chunks);
        let read = read(source.then(Give::Hang), &delimiter, &storage);
        let mut reading = Driven::new(read);
        assert!(reading.go().is_pending());
        for _ in 0..jobs {
            assert!(blocking.step());
            assert!(reading.go().is_pending());
        }
        reading
    };
    match moment {
        // Before there is a job.
        0 => drop(reading(1, 0)),
        // The first job is to come, or never comes; and a later one.
        1 => drop(reading(3, 0)),
        2 => {
            drop(reading(3, 0));
            drop(blocking.take().unwrap());
        }
        3 => drop(reading(9, 2)),
        4 => {
            drop(reading(9, 2));
            drop(blocking.take().unwrap());
        }
        // A job has ended, and nobody has looked yet.
        5 => {
            let reading = reading(9, 1);
            assert!(blocking.step());
            drop(reading);
        }
        // Between two chunks.
        6 => {
            let reading = reading(3, 2);
            assert_eq!(blocking.waiting(), 0);
            drop(reading);
        }
        // While a job runs, or shortly before or after that.
        7 => {
            let storage = dir.storage(pool.clone(), 64);
            let mut reading = Driven::new(read(Script::chunks(body, 50), &delimiter, &storage));
            for _ in 0..body[body.len() - 5] % 8 {
                // The pool can be so fast that all of it is there.
                if reading.go().is_ready() {
                    break;
                }
            }
        }
        // The body is no form.
        8 => {
            let source = Script::chunks(&body[..body.len() / 2], 50);
            let mut reading = Driven::new(read(source, &delimiter, &storage));
            let refused = reading.end_with(|| assert!(blocking.step()));
            assert_eq!(
                refused.unwrap_err(),
                Stopped::BadRequest(BadRequest::Malformed)
            );
        }
        // It is all there, and no run asks for a file.
        9 => drop(read_whole(body, dir, &blocking)),
        // The turn ends, or it does so while `u.bytes()` waits.
        10 => end_a_region(read_whole(body, dir, &blocking), false),
        11 => end_a_region(read_whole(body, dir, &blocking), true),
        _ => unreachable!(),
    }
    blocking.all();
}

#[test]
fn ten_thousand_dropped_uploads_leave_nothing() {
    let dir = Dir::new("ten-thousand");
    let pool = Arc::new(Pool::new());
    let bodies: Vec<_> = (0..8)
        .map(|seed| {
            // Behind the form is a byte that says how long the client stays.
            let form = Form::new().file("a", "b", noise(500, seed)).end();
            [form, vec![seed as u8; 5]].concat()
        })
        .collect();
    let before = descriptors();
    for n in 0..10_000 {
        drop_at(n % MOMENTS, &bodies[n / MOMENTS % 8], &dir, &pool);
        if n % 500 == 0 {
            pool.rest();
            assert_eq!(dir.names(), [""; 0], "after {n}");
            assert_eq!(descriptors(), before, "after {n}");
        }
    }
    pool.rest();
    assert_eq!(dir.names(), [""; 0]);
    assert_eq!(descriptors(), before);
}
