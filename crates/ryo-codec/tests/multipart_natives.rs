//! The functions of an `Upload` (§15.5(2)), called as compiled code calls them,
//! and `put_bytes`, which `req.body()` uses too (§12.7(4)).

#![forbid(unsafe_code)]

mod multipart_support;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use ryo_codec::multipart::natives::{Bytes, FUNCTIONS, Filename, Media, Size, TYPES};
use ryo_codec::multipart::{Blocking, Content, Multipart, Storage, put_bytes, read};
use ryo_rt::abi::testing::TestHost;
use ryo_rt::abi::{
    Args, CallArg, CallTypes, Called, Failure, FaultKind, Native, NativeCx, NativeSig, NewObj,
    Owned, ResultShape, Results, Status, Value,
};
use ryo_rt::desc::{DescId, OpaqueClass};
use ryo_rt::handle::close;
use ryo_rt::layout::{Scalar, Slot};
use ryo_rt::region::{Region, RegionHost};

use multipart_support::*;

/// How a call has ended, and how often it waited.
type Ended<'r> = (Result<Value<'r>, Failure<'r>>, usize);

/// Calls a native to its end, whose entry says that it gives a `result`.
/// `meanwhile` is what happens while it waits.
fn call<'r, N: Native>(
    cx: &mut NativeCx<'_, 'r>,
    args: &[&Owned<'r>],
    result: DescId,
    meanwhile: impl Fn(),
) -> Ended<'r> {
    let args: Vec<_> = args.iter().map(|v| CallArg::owned(v)).collect();
    let mut called = cx
        .call_native_with::<N>(&args, CallTypes::NONE.with_result(result))
        .unwrap();
    let mut waits = 0;
    loop {
        match called {
            Called::Done(v) => return (Ok(v), waits),
            Called::Failed(failure) => return (Err(failure), waits),
            Called::Waiting(call) => {
                waits += 1;
                let resumed = Driven::new(call.wait()).end_with(&meanwhile);
                called = cx.resume(resumed);
            }
        }
    }
}

/// Runs `f` with a context, and with what makes the object of a file of
/// `form`. Nothing is left of what it made.
fn inside(
    form: &Multipart,
    f: impl for<'r> FnOnce(&mut NativeCx<'_, 'r>, &dyn Fn(u32) -> Owned<'r>),
) {
    let (descs, id) = upload_table();
    let region = Region::new();
    let mut host = TestHost::over(&region, &descs);
    let mut cx = NativeCx::new(&mut host);
    let files = RegionHost::new(&region, &descs);
    let object = |n| form.files(&files, &descs[id])(n).unwrap();
    f(&mut cx, &object);
    assert_eq!(region.stats().live(), 0, "an object was not given back");
    assert_eq!(region.open_handles(), 0);
}

#[track_caller]
fn bytes_of<'r>((result, waits): Ended<'r>) -> (Owned<'r>, usize) {
    match result {
        Ok(Value::Obj(v)) => {
            assert!(v.val().bytes().is_some(), "a `bytes`");
            (v, waits)
        }
        other => panic!("{other:?}"),
    }
}

#[track_caller]
fn fault_of((result, _): Ended<'_>) -> (FaultKind, String) {
    match result {
        Err(Failure::Fault(fault)) => (fault.kind, fault.message.into_owned()),
        other => panic!("{other:?}"),
    }
}

#[test]
fn the_records_are_those_of_the_signatures() {
    let mut names: Vec<_> = FUNCTIONS.iter().map(|f| f.symbol()).collect();
    names.sort_unstable();
    let expected = ["bytes", "filename", "media", "size"].map(|n| format!("std_upload_{n}"));
    assert_eq!(names, expected);
    let [upload] = TYPES else {
        panic!("one type");
    };
    assert_eq!(upload.symbol(), "std_upload_types_upload");
    assert_eq!(upload.class(), OpaqueClass::Handle);
}

/// §15.5(3): what the client has sent, unchanged.
#[test]
fn an_upload_has_the_fields_that_the_client_gave_it() {
    let head = "Content-Disposition: form-data; name=a; filename=\"../\u{202e}\\\"%00.é\"\r\n\
                Content-Type: Not/A type; é";
    let body = Form::new().part(head, "12345").file("b", "", "x").end();
    let storage = Storage::new(std::env::temp_dir(), Arc::new(AtOnce::default()));
    let form = read_in(&body, 100, &storage).unwrap();
    inside(&form, |cx, object| {
        let upload = object(0);
        let text = |(v, waits): Ended<'_>| match v {
            Ok(Value::Obj(v)) => {
                assert_eq!(waits, 0);
                v.val().str().unwrap().to_owned()
            }
            other => panic!("{other:?}"),
        };
        let filename = text(call::<Filename>(cx, &[&upload], DescId::STR, || ()));
        assert_eq!(filename, "../\u{202e}\"%00.é");
        let media = text(call::<Media>(cx, &[&upload], DescId::STR, || ()));
        assert_eq!(media, "Not/A type; é");
        // The size of the file, not of the form.
        for (n, size) in [(0, 5), (1, 1)] {
            let (v, waits) = call::<Size>(cx, &[&object(n)], DescId::INT, || ());
            assert!(
                matches!(v, Ok(Value::Scalar(Scalar::Int(n))) if n == size),
                "{v:?}"
            );
            assert_eq!(waits, 0);
        }
    });
}

#[test]
fn what_is_in_memory_is_given_at_once() {
    let file = noise(100_000, 1);
    let body = Form::new()
        .text("a", "b")
        .file("b", "c", &file)
        .file("c", "d", "")
        .end();
    let storage = Storage::new(std::env::temp_dir(), Arc::new(AtOnce::default()));
    let form = read_in(&body, 10_000, &storage).unwrap();
    inside(&form, |cx, object| {
        let (v, waits) = bytes_of(call::<Bytes>(cx, &[&object(0)], DescId::BYTES, || ()));
        assert_eq!((v.val().bytes() == Some(&file[..]), waits), (true, 0));
        let (v, waits) = bytes_of(call::<Bytes>(cx, &[&object(1)], DescId::BYTES, || ()));
        assert_eq!((v.val().bytes(), waits), (Some(&[][..]), 0));
    });
}

/// Block by block, each time anew.
#[test]
fn a_file_is_read_in_blocks_while_the_task_waits() {
    const BLOCK: usize = 256 << 10;
    let dir = Dir::new("blocks");
    for (len, blocks) in [
        (0, 0),
        (1, 1),
        (BLOCK - 1, 1),
        (BLOCK, 1),
        (BLOCK + 1, 2),
        (3 * BLOCK, 3),
    ] {
        let file = noise(len, 2);
        let body = Form::new()
            .file("a", "b", noise(777, 3))
            .file("a", "b", &file)
            .end();
        let blocking = Arc::new(AtOnce::default());
        let form = read_in(&body, 50_000, &dir.storage(blocking.clone(), 100)).unwrap();
        let before = blocking.0.load(Ordering::SeqCst);
        inside(&form, |cx, object| {
            let upload = object(1);
            for _ in 0..2 {
                let (v, waits) = bytes_of(call::<Bytes>(cx, &[&upload], DescId::BYTES, || ()));
                assert!(v.val().bytes() == Some(&file[..]), "{len}");
                assert_eq!(waits, blocks);
            }
        });
        assert_eq!(blocking.0.load(Ordering::SeqCst) - before, 2 * blocks);
    }
}

/// The value has its whole length from the start: one that grew would be there
/// twice each time that it moves.
#[test]
fn a_file_is_read_into_one_value() {
    let dir = Dir::new("once");
    let file = noise(700_000, 10);
    let body = Form::new().file("a", "b", &file).end();
    let storage = dir.storage(Arc::new(AtOnce::default()), 1 << 16);
    let form = read_in(&body, 50_000, &storage).unwrap();
    let (descs, id) = upload_table();
    let region = Region::new();
    let mut host = TestHost::over(&region, &descs);
    let mut cx = NativeCx::new(&mut host);
    let files = RegionHost::new(&region, &descs);
    let upload = form.files(&files, &descs[id])(0).unwrap();
    let before = region.stats().allocated;
    let (v, waits) = bytes_of(call::<Bytes>(&mut cx, &[&upload], DescId::BYTES, || ()));
    assert_eq!((v.val().bytes() == Some(&file[..]), waits), (true, 3));
    assert_eq!(region.stats().allocated - before, 1);
}

/// Two calls for one upload, as two branches of a `parallel` make them: their
/// blocks come in turns, and neither gets one of the other.
#[test]
fn two_calls_read_one_upload_at_the_same_time() {
    let dir = Dir::new("together");
    let file = noise(700_000, 9);
    let body = Form::new().file("a", "b", &file).end();
    let blocking = Arc::new(WhenTold::default());
    let storage = dir.storage(blocking.clone(), 1 << 16);
    let delimiter = delimiter();
    let mut reading = Driven::new(read(Script::chunks(&body, 1 << 16), &delimiter, &storage));
    let form = reading.end_with(|| blocking.all()).unwrap();
    inside(&form, |cx, object| {
        let upload = object(0);
        let args = [CallArg::owned(&upload)];
        let types = || CallTypes::NONE.with_result(DescId::BYTES);
        let mut calls = [(); 2].map(|()| cx.call_native_with::<Bytes>(&args, types()).unwrap());
        // Three blocks each. The second call is always the one that goes first.
        for _ in 0..3 {
            let waits = calls.map(|called| match called {
                Called::Waiting(call) => Driven::new(call.wait()),
                called => panic!("{called:?}"),
            });
            let [mut a, mut b] = waits;
            assert!(b.go().is_pending() && a.go().is_pending());
            assert_eq!(blocking.waiting(), 2);
            blocking.all();
            let b = cx.resume(b.end());
            calls = [cx.resume(a.end()), b];
        }
        for called in calls {
            let Called::Done(Value::Obj(v)) = called else {
                panic!("{called:?}");
            };
            assert!(v.val().bytes() == Some(&file[..]));
        }
    });
}

/// What a native does for `req.body()`.
struct Body;

thread_local! {
    static CONTENT: std::cell::RefCell<Option<Content>> = const { std::cell::RefCell::new(None) };
}

impl Native for Body {
    const SIG: NativeSig<'static> = NativeSig::new(&[], ResultShape::Value(Slot::REF));

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        let content = CONTENT.with_borrow(|c| c.clone()).unwrap();
        put_bytes(cx, &content, out)
    }
}

#[test]
fn put_bytes_ends_any_native_with_a_content() {
    let dir = Dir::new("body");
    let body = Form::new().file("a", "b", noise(300_000, 4)).end();
    for in_memory in [100, 1 << 20] {
        let storage = dir.storage(Arc::new(AtOnce::default()), in_memory);
        let form = read_in(&body, 50_000, &storage).unwrap();
        CONTENT.set(Some(form.body().clone()));
        inside(&form, |cx, _| {
            let (v, _) = bytes_of(call::<Body>(cx, &[], DescId::BYTES, || ()));
            assert!(v.val().bytes() == Some(&body[..]));
        });
        CONTENT.set(None);
    }
}

/// An upload that is closed, and one that is none at all.
#[test]
fn a_function_wants_an_open_upload() {
    let body = Form::new().file("a", "b", "c").end();
    let storage = Storage::new(std::env::temp_dir(), Arc::new(AtOnce::default()));
    let form = read_in(&body, 100, &storage).unwrap();
    inside(&form, |cx, object| {
        let closed = object(0);
        assert!(close(closed.val()));
        let desc = &cx.descs()[DescId::STR];
        let text = NewObj::byte_string(cx, desc, b"no upload").unwrap();
        for v in [&closed, &text] {
            for ended in [
                call::<Filename>(cx, &[v], DescId::STR, || ()),
                call::<Media>(cx, &[v], DescId::STR, || ()),
                call::<Size>(cx, &[v], DescId::INT, || ()),
                call::<Bytes>(cx, &[v], DescId::BYTES, || ()),
            ] {
                let (kind, message) = fault_of(ended);
                assert_eq!(kind, FaultKind::Internal);
                assert!(message.contains("no open one"), "{message}");
            }
        }
    });
}

/// Runs jobs until it is told to drop them.
#[derive(Default)]
struct Stops(AtomicBool);

impl Blocking for Stops {
    fn run(&self, job: Box<dyn FnOnce() + Send>) {
        if !self.0.load(Ordering::SeqCst) {
            job();
        }
    }
}

/// The specification has no error for it (*interim*).
#[test]
fn a_file_that_cannot_be_read_is_a_fault() {
    let dir = Dir::new("unreadable");
    let blocking = Arc::new(Stops::default());
    let body = Form::new().file("a", "b", noise(1_000, 5)).end();
    let form = read_in(&body, 100, &dir.storage(blocking.clone(), 100)).unwrap();
    blocking.0.store(true, Ordering::SeqCst);
    inside(&form, |cx, object| {
        let (kind, message) = fault_of(call::<Bytes>(cx, &[&object(0)], DescId::BYTES, || ()));
        assert_eq!(kind, FaultKind::Internal);
        assert!(
            message.contains("read: ") && !message.contains('/'),
            "{message}"
        );
    });
}

/// A run after a retry finds what the first one did (§19.3(3)).
#[test]
fn each_run_reads_the_same_body() {
    let dir = Dir::new("runs");
    let file = noise(3_000, 6);
    let body = Form::new().file("a", "b", &file).end();
    let form = read_in(&body, 100, &dir.storage(Arc::new(AtOnce::default()), 100)).unwrap();
    for _ in 0..2 {
        // `inside` looks whether all objects of a run are gone.
        inside(&form, |cx, object| {
            let (v, _) = bytes_of(call::<Bytes>(cx, &[&object(0)], DescId::BYTES, || ()));
            assert!(v.val().bytes() == Some(&file[..]));
        });
    }
}

/// An object has all that it needs, and the last one closes the file.
#[test]
fn an_upload_outlives_its_form() {
    let dir = Dir::new("outlives");
    let file = noise(1_000, 7);
    let body = Form::new().file("a", "b", &file).end();
    let blocking = Arc::new(WhenTold::default());
    let storage = dir.storage(blocking.clone(), 100);
    let delimiter = delimiter();
    let mut reading = Driven::new(read(Script::chunks(&body, 2_000), &delimiter, &storage));
    let form = reading.end_with(|| blocking.all()).unwrap();
    let (descs, id) = upload_table();
    let region = Region::new();
    {
        let mut host = TestHost::over(&region, &descs);
        let mut cx = NativeCx::new(&mut host);
        let files = RegionHost::new(&region, &descs);
        let upload = form.files(&files, &descs[id])(0).unwrap();
        drop(form);
        let (v, waits) = bytes_of(call::<Bytes>(&mut cx, &[&upload], DescId::BYTES, || {
            blocking.all()
        }));
        assert_eq!((v.val().bytes() == Some(&file[..]), waits), (true, 1));
        // The turn ends, whatever still holds the object.
        std::mem::forget(upload);
    }
    assert_eq!((region.open_handles(), blocking.waiting()), (1, 0));
    drop(region);
    assert_eq!(blocking.waiting(), 1, "it is closed in a job");
    blocking.all();
}

/// A task that is cancelled while it waits for a block.
#[test]
fn a_call_that_is_dropped_gives_all_back() {
    let dir = Dir::new("given-up");
    let body = Form::new().file("a", "b", noise(600_000, 8)).end();
    let blocking = Arc::new(WhenTold::default());
    let storage = dir.storage(blocking.clone(), 1 << 19);
    let delimiter = delimiter();
    let mut reading = Driven::new(read(Script::chunks(&body, 1 << 20), &delimiter, &storage));
    let form = reading.end_with(|| blocking.all()).unwrap();
    for blocks in 0..3 {
        inside(&form, |cx, object| {
            let upload = object(0);
            let args = [CallArg::owned(&upload)];
            let mut called = cx
                .call_native_with::<Bytes>(&args, CallTypes::NONE.with_result(DescId::BYTES))
                .unwrap();
            for _ in 0..blocks {
                let Called::Waiting(call) = called else {
                    panic!("it waits for each block");
                };
                let mut call = Driven::new(call.wait());
                assert!(call.go().is_pending());
                blocking.all();
                called = cx.resume(call.end());
            }
            let Called::Waiting(call) = called else {
                panic!("it waits for each block");
            };
            let mut call = Driven::new(call.wait());
            assert!(call.go().is_pending());
            drop(call);
            assert_eq!(blocking.waiting(), 1);
        });
        blocking.all();
    }
    drop(form);
    assert_eq!(blocking.waiting(), 1);
}
