//! Reading a body from its source, and where it is kept: in memory or in a
//! file without a name.

#![forbid(unsafe_code)]

mod multipart_support;

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::task::Poll;

use ryo_codec::form::Given;
use ryo_codec::multipart::{
    BadRequest, Blocking, Content, IN_MEMORY, Multipart, Stopped, Storage, Upload, read,
};
use ryo_rt::abi::FaultKind;

use multipart_support::*;

/// All of a content, in blocks of `len` bytes.
#[track_caller]
fn all_of(content: &Content, len: usize) -> Vec<u8> {
    let mut all = Vec::new();
    loop {
        let block = done(content.read(all.len() as u64, len)).unwrap();
        if block.is_empty() {
            return all;
        }
        all.extend(block);
    }
}

fn is_in_a_file(form: &Multipart) -> bool {
    format!("{:?}", form.body()).contains("place: file")
}

/// A form with a text and two files, and what the files have.
fn with_two_files() -> (Vec<u8>, [Vec<u8>; 2]) {
    let files = [noise(3_000, 1), noise(700, 2)];
    let body = Form::new()
        .file("a", "1.png", &files[0])
        .text("b", "text")
        .file("c", "2.png", &files[1])
        .end();
    (body, files)
}

/// The file number `n`, as a turn gets it.
fn upload(form: &Multipart, n: u32) -> Option<Upload> {
    let (descs, id) = upload_table();
    let region = ryo_rt::region::Region::new();
    let host = ryo_rt::region::RegionHost::new(&region, &descs);
    let object = form.files(&host, &descs[id])(n)?;
    Upload::of(object.val())
}

/// §12.7(4): the body as it was received, and each file as a range of it.
#[test]
fn a_body_is_kept_as_it_came() {
    let (body, files) = with_two_files();
    let dir = Dir::new("kept");
    for in_memory in [0, 1, 7, 100, body.len() - 1, body.len(), IN_MEMORY] {
        for chunk in [1, 99, 100, 101, body.len()] {
            let blocking = Arc::new(AtOnce::default());
            let storage = dir.storage(blocking.clone(), in_memory);
            let form = read_in(&body, chunk, &storage).unwrap();
            assert_eq!(form.body().len(), body.len() as u64);
            assert_eq!(is_in_a_file(&form), body.len() > in_memory);
            for block in [97, 1 << 20] {
                assert!(all_of(form.body(), block) == body);
                for (n, file) in (0..).zip(&files) {
                    let upload = upload(&form, n).unwrap();
                    assert_eq!(upload.filename(), format!("{}.png", n + 1));
                    assert_eq!(upload.media(), "image/png");
                    assert_eq!(upload.content().len(), file.len() as u64);
                    assert!(all_of(upload.content(), block) == *file);
                }
            }
            assert!(upload(&form, 2).is_none());
            assert_eq!(form.pairs().first("b"), Some(&Given::from("text")));
            drop(form);
            // What fits the memory has nothing to do with a file.
            let jobs = blocking.0.load(Ordering::SeqCst);
            assert_eq!(jobs == 0, body.len() <= in_memory);
        }
    }
    assert_eq!(dir.names(), [""; 0]);
}

#[test]
fn a_storage_keeps_256_kib_in_memory() {
    let storage = Storage::new(std::env::temp_dir(), Arc::new(AtOnce::default()));
    assert_eq!((storage.in_memory, IN_MEMORY), (256 << 10, 256 << 10));
    let form = |len: usize| {
        let empty = Form::new().file("a", "b", "").end();
        let body = Form::new().file("a", "b", noise(len - empty.len(), 3));
        read_in(&body.end(), 5_000, &storage).unwrap()
    };
    assert!(!is_in_a_file(&form(IN_MEMORY)));
    assert!(is_in_a_file(&form(IN_MEMORY + 1)));
}

/// A part of a content ends with it, though the body goes on.
#[test]
fn a_content_is_read_from_any_place() {
    let (body, [file, _]) = with_two_files();
    let dir = Dir::new("places");
    for in_memory in [16, IN_MEMORY] {
        let blocking = Arc::new(AtOnce::default());
        let form = read_in(&body, 500, &dir.storage(blocking.clone(), in_memory)).unwrap();
        let content = upload(&form, 0).unwrap().content().clone();
        assert!(!content.is_empty());
        for (at, len, expected) in [
            (0, 3_000, 0..3_000),
            (0, 3_001, 0..3_000),
            (0, usize::MAX, 0..3_000),
            (1, 2, 1..3),
            (2_999, 9, 2_999..3_000),
        ] {
            assert!(done(content.read(at, len)).unwrap() == file[expected]);
        }
        let jobs = blocking.0.load(Ordering::SeqCst);
        for (at, len) in [(5, 0), (3_000, 1), (3_001, 9), (u64::MAX, usize::MAX)] {
            assert!(done(content.read(at, len)).unwrap().is_empty());
        }
        assert_eq!(blocking.0.load(Ordering::SeqCst), jobs, "nothing to read");
    }
}

/// Many read one file at the same time, each at its own place.
#[test]
fn readers_do_not_move_one_another() {
    let (body, files) = with_two_files();
    let (dir, blocking) = (Dir::new("readers"), Arc::new(WhenTold::default()));
    let storage = dir.storage(blocking.clone(), 64);
    let delimiter = delimiter();
    let mut reading = Driven::new(read(Script::chunks(&body, 64), &delimiter, &storage));
    let form = reading.end_with(|| assert!(blocking.step())).unwrap();
    let contents = [0, 1].map(|n| upload(&form, n).unwrap().content().clone());
    let places = [(0, 0), (1, 100), (0, 2_000), (0, 10), (1, 0)];
    let mut reads = places.map(|(n, at)| Driven::new(contents[n].read(at, 50)));
    assert!(reads.iter_mut().all(|r| r.go().is_pending()));
    assert_eq!(blocking.waiting(), places.len());
    blocking.all();
    for (read, (n, at)) in reads.iter_mut().zip(places) {
        assert!(read.end().unwrap() == files[n][at as usize..][..50]);
    }
}

// ── The source ─────────────────────────────────────────────────────────────

/// One write at a time, and no further chunk before it is done.
#[test]
fn a_source_is_asked_again_when_the_buffer_is_written() {
    let body = Form::new().file("a", "b", noise(1_000, 4)).end();
    let (dir, blocking) = (Dir::new("pressure"), Arc::new(WhenTold::default()));
    let storage = dir.storage(blocking.clone(), 100);
    let source = Script::chunks(&body, 50);
    let asked = source.asked.clone();
    let delimiter = delimiter();
    let mut reading = Driven::new(read(source, &delimiter, &storage));
    // Two chunks fill the buffer, and the third one does not fit.
    assert!(reading.go().is_pending());
    assert_eq!((asked.load(Ordering::SeqCst), blocking.waiting()), (3, 1));
    // Woken by anybody else, it still waits.
    assert!(reading.go().is_pending());
    assert_eq!((asked.load(Ordering::SeqCst), blocking.waiting()), (3, 1));
    // From then on it is written as soon as it is full.
    for n in 1..=9 {
        blocking.step();
        assert!(reading.go().is_pending());
        assert_eq!(asked.load(Ordering::SeqCst), 2 + 2 * n);
        assert_eq!(blocking.waiting(), 1);
        assert_eq!(dir.names(), [""; 0]);
    }
    let form = loop {
        blocking.step();
        if let Poll::Ready(form) = reading.go() {
            break form.unwrap();
        }
    };
    assert_eq!(form.body().len(), body.len() as u64);
}

/// It lets go of the thread, though it could go on.
#[test]
fn a_source_that_always_has_more_does_not_keep_the_thread() {
    let storage = Storage::new(std::env::temp_dir(), Arc::new(AtOnce::default()));
    let form = |len| Form::new().file("a", "b", noise(len, 5)).end();
    let pauses = |source: Script| {
        let delimiter = delimiter();
        let mut reading = Driven::new(read(source, &delimiter, &storage));
        let mut pauses = 0;
        while reading.poll().is_pending() {
            pauses += 1;
            assert_eq!(reading.woken.count(), pauses, "it wakes itself, once");
        }
        pauses
    };
    // After 256 KiB, whether they come in one chunk or in four.
    let body = form(1 << 20);
    let len = body.len();
    assert_eq!(pauses(Script::chunks(&body, len)), 4);
    assert_eq!(pauses(Script::chunks(&body, len / 4 + 1)), 4);
    // Each chunk counts for 256 bytes more, also an empty one.
    let body = form(2_000);
    let len = body.len();
    assert_eq!(pauses(Script::chunks(&body, 1)), len * 257 / (256 << 10));
    let empty = (0..5_000).map(|_| Give::Chunk(vec![]));
    let mut source = Script::new(empty);
    source.steps.extend(Script::chunks(&body, len).steps);
    assert_eq!(pauses(source), (5_001 * 256 + len) / (256 << 10));
    // Little work has no pause.
    assert_eq!(pauses(Script::chunks(&body, len)), 0);
}

#[test]
fn an_empty_chunk_is_no_end() {
    let storage = Storage::new(std::env::temp_dir(), Arc::new(AtOnce::default()));
    let (body, _) = with_two_files();
    let mut source = Script::new([Give::Chunk(vec![])]);
    for chunk in body.chunks(700) {
        let chunk = Give::Chunk(chunk.to_vec());
        let more = [chunk, Give::Wait, Give::Chunk(vec![])];
        source.steps.extend(more);
    }
    let form = done(read(source, &delimiter(), &storage)).unwrap();
    assert!(all_of(form.body(), 1 << 20) == body);
}

/// §12.5(3): the limit of a route holds for all of the body, also for what
/// comes after the form. The source has it, and its error is the answer.
#[test]
fn an_error_of_the_source_is_handed_on() {
    let (body, _) = with_two_files();
    let dir = Dir::new("source");
    for in_memory in [16, IN_MEMORY] {
        let blocking = Arc::new(AtOnce::default());
        let storage = dir.storage(blocking, in_memory);
        for chunks in [0, 1, 5, body.len().div_ceil(100)] {
            let mut source = Script::chunks(&body, 100);
            source.steps.truncate(chunks);
            let read = done(read(source.then(Give::TooLarge), &delimiter(), &storage));
            assert_eq!(read.unwrap_err(), Stopped::Source(TooLarge));
        }
        // What is behind the form is kept as the rest is, and not looked at.
        let more = [&body[..], b"\r\n--X-cut\r\n\xff"].concat();
        let form = read_in(&more, 100, &storage).unwrap();
        assert!(all_of(form.body(), 1 << 20) == more);
    }
    assert_eq!(dir.names(), [""; 0]);
}

/// No further chunk is asked for, and none is written.
#[test]
fn a_body_that_is_no_form_ends_the_reading() {
    let blocking = Arc::new(AtOnce::default());
    let dir = Dir::new("refused");
    let storage = dir.storage(blocking.clone(), 1_000);
    let source = Script::new([
        Give::Chunk(b"--X-cut\r\n".to_vec()),
        Give::Chunk([&b"\xff"[..], &[b'x'; 5_000]].concat()),
        Give::Hang,
    ]);
    let asked = source.asked.clone();
    let refused = done(read(source, &delimiter(), &storage)).unwrap_err();
    assert_eq!(refused, Stopped::BadRequest(BadRequest::NotUtf8));
    assert_eq!(asked.load(Ordering::SeqCst), 2);
    assert_eq!(blocking.0.load(Ordering::SeqCst), 0);
    // One that has no end is refused before its last bytes are written.
    let body = [&b"--X-cut\r\nX: "[..], &[b'x'; 1_100]].concat();
    let refused = read_in(&body, 100, &storage).unwrap_err();
    assert_eq!(refused, Stopped::BadRequest(BadRequest::Malformed));
    // The first write, and the end of the file.
    assert_eq!(blocking.0.load(Ordering::SeqCst), 2);
}

// ── The file ───────────────────────────────────────────────────────────────

/// What the system says of the file behind a form: that it has no name, that
/// it is the owner's alone, and that nobody has moved its cursor.
#[cfg(target_os = "linux")]
#[test]
fn the_file_has_no_name_no_other_reader_and_no_use_of_its_cursor() {
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    let dir = Dir::new("mode");
    let (body, _) = with_two_files();
    // The path of each open file in the directory, and what is behind it.
    let opened = || {
        let inside = dir.path().canonicalize().unwrap();
        let entries = std::fs::read_dir("/proc/self/fd").unwrap();
        let fds = entries.map(|entry| entry.unwrap().file_name().into_string().unwrap());
        let found = fds.filter_map(|fd| {
            let link = format!("/proc/self/fd/{fd}");
            let path = std::fs::read_link(&link).ok()?;
            if !path.starts_with(&inside) || path == inside {
                return None;
            }
            let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).unwrap();
            let cursor = info.lines().find_map(|line| line.strip_prefix("pos:"));
            let cursor = cursor.unwrap().trim().to_owned();
            Some((path, std::fs::metadata(link).unwrap(), cursor))
        });
        found.collect::<Vec<_>>()
    };
    let storage = dir.storage(Arc::new(AtOnce::default()), 64);
    let form = read_in(&body, 100, &storage).unwrap();
    let uploads = [0, 1].map(|n| upload(&form, n).unwrap());
    assert!(all_of(form.body(), 97) == body);
    let [(path, metadata, cursor)] = &opened()[..] else {
        panic!("one descriptor for the whole body");
    };
    assert_eq!(metadata.permissions().mode() & 0o777, 0o600);
    assert_eq!((metadata.nlink(), metadata.len()), (0, body.len() as u64));
    assert_eq!(cursor, "0");
    let name = path.file_name().unwrap().to_str().unwrap();
    let begin = format!("ryo-upload-{}-", std::process::id());
    assert!(name.starts_with(&begin), "{name}");
    drop((form, storage));
    assert_eq!(opened().len(), 1, "the uploads still have it");
    drop(uploads);
    assert_eq!(opened().len(), 0);
}

#[track_caller]
fn fault_of(read: Result<Multipart, Stopped<TooLarge>>) -> String {
    match read {
        Err(Stopped::Fault(fault)) => {
            assert_eq!(fault.kind, FaultKind::Internal);
            fault.message.into_owned()
        }
        read => panic!("{read:?}"),
    }
}

#[test]
fn a_directory_that_cannot_be_used_is_a_fault() {
    let dir = Dir::new("missing");
    let (body, _) = with_two_files();
    std::fs::write(dir.path().join("a file"), "").unwrap();
    for (name, kind) in [
        ("n0where", std::io::ErrorKind::NotFound),
        ("a file", std::io::ErrorKind::NotADirectory),
    ] {
        let storage = Storage {
            dir: dir.path().join(name).into(),
            ..dir.storage(Arc::new(AtOnce::default()), 64)
        };
        let message = fault_of(read_in(&body, 100, &storage));
        assert!(message.ends_with(&format!("create: {kind}")), "{message}");
        assert!(
            !message.contains(name) && !message.contains('/'),
            "{message}"
        );
        // Nobody asks for the directory as long as the memory is enough.
        let storage = Storage {
            in_memory: IN_MEMORY,
            ..storage
        };
        assert!(read_in(&body, 100, &storage).is_ok());
    }
}

/// Runs the first `good` jobs, and does with the others what `then` does.
struct Fails<F> {
    good: std::sync::atomic::AtomicUsize,
    then: F,
}

impl<F: Fn(Box<dyn FnOnce() + Send>) + Send + Sync> Blocking for Fails<F> {
    fn run(&self, job: Box<dyn FnOnce() + Send>) {
        let before = |n: usize| n.checked_sub(1);
        match self
            .good
            .try_update(Ordering::SeqCst, Ordering::SeqCst, before)
        {
            Ok(_) => job(),
            Err(_) => (self.then)(job),
        }
    }
}

/// Nobody waits for ever, whichever of the jobs it is.
#[test]
fn a_job_that_nobody_runs_ends_the_wait_for_it() {
    let dir = Dir::new("lost");
    let (body, _) = with_two_files();
    let writes = body.len().div_ceil(1_000);
    for good in 0..writes + 2 {
        let blocking = Arc::new(Fails {
            good: good.into(),
            then: drop,
        });
        let read = read_in(&body, 100, &dir.storage(blocking, 1_000));
        if good < writes {
            let message = fault_of(read);
            assert!(
                message.ends_with("write: the call was given up"),
                "{message}"
            );
            continue;
        }
        let form = read.unwrap();
        let block = done(form.body().read(0, 10));
        assert_eq!(block.is_ok(), good > writes);
        if let Err(e) = block {
            assert_eq!(e.kind(), std::io::ErrorKind::Other);
        }
    }
    assert_eq!(dir.names(), [""; 0]);
}

/// A pool that catches the panic of a job, as that of tokio does.
#[test]
fn a_job_that_panics_ends_the_wait_for_it() {
    let dir = Dir::new("panics");
    let (body, _) = with_two_files();
    let blocking = Arc::new(Fails {
        good: 1.into(),
        then: |job: Box<dyn FnOnce() + Send>| {
            let panics = move || {
                let _job = job;
                panic!("on purpose");
            };
            let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(panics));
            assert!(caught.is_err());
        },
    });
    let message = fault_of(read_in(&body, 100, &dir.storage(blocking, 1_000)));
    assert!(
        message.ends_with("write: the call was given up"),
        "{message}"
    );
}

// ── Letting go ─────────────────────────────────────────────────────────────

/// The client goes away while a block is written. The job ends later, or
/// never; in both cases nothing is left.
#[test]
fn a_reading_that_is_dropped_leaves_nothing() {
    let dir = Dir::new("dropped");
    let (body, _) = with_two_files();
    let delimiter = delimiter();
    for writes in 0..3 {
        for runs in [true, false] {
            let blocking = Arc::new(WhenTold::default());
            let storage = dir.storage(blocking.clone(), 1_000);
            let mut reading = Driven::new(read(Script::chunks(&body, 300), &delimiter, &storage));
            assert!(reading.go().is_pending());
            for _ in 0..writes {
                assert!(blocking.step());
                assert!(reading.go().is_pending());
            }
            let woken = reading.woken.count();
            assert_eq!(blocking.waiting(), 1, "a block is on its way");
            drop(reading.future);
            assert_eq!(Arc::strong_count(&reading.woken), 1, "no task is held");
            let job = blocking.take().unwrap();
            match runs {
                true => job(),
                false => drop(job),
            }
            assert_eq!(reading.woken.count(), woken);
            // The last count of the file is gone, so it is closed; in a job.
            let closing = usize::from(runs || writes > 0);
            assert_eq!(blocking.waiting(), closing);
            blocking.all();
            assert_eq!(dir.names(), [""; 0]);
            // That of the storage, and the one here.
            assert_eq!(Arc::strong_count(&blocking), 2, "nothing holds the pool");
        }
    }
}

/// The file goes with the last count, and is closed by a job.
#[test]
fn a_form_is_closed_away_from_the_worker() {
    let dir = Dir::new("closing");
    let (body, files) = with_two_files();
    let blocking = Arc::new(WhenTold::default());
    let storage = dir.storage(blocking.clone(), 1_000);
    let delimiter = delimiter();
    let mut reading = Driven::new(read(Script::chunks(&body, 300), &delimiter, &storage));
    let form = reading.end_with(|| assert!(blocking.step())).unwrap();
    let (same, second) = (form.clone(), upload(&form, 1).unwrap());
    drop(form);
    assert_eq!(same.pairs().len(), 3);
    drop(same);
    assert_eq!(blocking.waiting(), 0);
    // A read that is under way has a count of its own.
    let mut block = Driven::new(second.content().read(0, 700));
    assert!(block.go().is_pending());
    drop(second);
    assert_eq!(blocking.waiting(), 1);
    blocking.step();
    assert!(block.end().unwrap() == files[1]);
    assert_eq!(blocking.waiting(), 1);
    blocking.all();
    // That of the storage, and the one here.
    assert_eq!(Arc::strong_count(&blocking), 2);
}

// ── Threads ────────────────────────────────────────────────────────────────

fn anywhere<T: Send + Sync + 'static>() {}

/// A read holds nothing of the worker's, so whoever saves a file may wait for
/// it on another thread.
fn is_send<T: Send + 'static>(v: T) -> T {
    v
}

/// Jobs on real threads, which finish when they like.
#[test]
fn jobs_run_on_other_threads() {
    anywhere::<Content>();
    anywhere::<Multipart>();
    anywhere::<Upload>();
    anywhere::<Storage>();
    struct Thread(std::thread::Thread);
    impl std::task::Wake for Thread {
        fn wake(self: Arc<Self>) {
            self.0.unpark();
        }
    }
    fn block_on<F: Future>(future: F) -> F::Output {
        let mut future = std::pin::pin!(future);
        let waker = Arc::new(Thread(std::thread::current())).into();
        let mut cx = std::task::Context::from_waker(&waker);
        loop {
            match future.as_mut().poll(&mut cx) {
                Poll::Ready(v) => return v,
                Poll::Pending => std::thread::park(),
            }
        }
    }
    let dir = Dir::new("threads");
    let blocking = Arc::new(Threads::default());
    let storage = dir.storage(blocking.clone(), 5_000);
    let body = Form::new().file("a", "b", noise(200_000, 6)).end();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| {
                let source = Script::chunks(&body, 1_234);
                let form = block_on(read(source, &delimiter(), &storage)).unwrap();
                let all = form.body().clone();
                drop(form);
                std::thread::scope(|scope| {
                    for from in 0..4 {
                        let (all, body) = (&all, &body);
                        scope.spawn(move || {
                            for at in (from * 777..body.len()).step_by(997) {
                                let block = block_on(is_send(all.read(at as u64, 500))).unwrap();
                                assert!(block == body[at..(at + 500).min(body.len())]);
                            }
                        });
                    }
                });
            });
        }
    });
    blocking.join();
    assert_eq!(dir.names(), [""; 0]);
}

/// What is shown is how much there is, and nothing that a client has sent.
#[test]
fn debug_output_has_nothing_of_the_client() {
    let body = Form::new()
        .file("s3cret", "s3cret", "s3cret")
        .text("s3cret", "s3cret");
    let dir = Dir::new("debug");
    let storage = dir.storage(Arc::new(AtOnce::default()), 64);
    let form = read_in(&body.end(), 100, &storage).unwrap();
    let shown = format!("{form:?} {:?} {:?}", upload(&form, 0).unwrap(), form.body());
    assert!(
        shown.contains("place: file") && !shown.contains("s3cret"),
        "{shown}"
    );
    assert!(format!("{storage:?}").contains("in_memory: 64"));
    let stopped: Stopped<TooLarge> = read_in(b"s3cret", 9, &storage).unwrap_err();
    assert_eq!(format!("{stopped:?}"), "BadRequest(Malformed)");
}
