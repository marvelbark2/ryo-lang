//! Uploads in turns, under the executor for tests: a turn that is cancelled
//! while it reads its body or while `u.bytes()` waits, and one that runs again.

#![forbid(unsafe_code)]

mod multipart_support;

use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use ryo_codec::multipart::natives::Bytes;
use ryo_codec::multipart::{Blocking, Multipart, read};
use ryo_rt::abi::{
    CallArg, CallTypes, Called, Completion, Failure, NativeCx, Owned, Results, SignalKind, Status,
    Value,
};
use ryo_rt::desc::{DescId, DescTable, Kind, OpaqueClass, Ret, TyRef};
use ryo_rt::region::RegionHost;
use ryo_rt::task::testing::{Point, Program, Sim};
use ryo_rt::task::{Task, TurnEnd, TurnFailure, TurnKind};

use multipart_support::*;

/// Runs the first jobs where they are handed in, and keeps the others until
/// the test says more.
struct Limited {
    at_once: AtomicUsize,
    kept: WhenTold,
}

impl Limited {
    fn new(at_once: usize) -> Arc<Limited> {
        Arc::new(Limited {
            at_once: at_once.into(),
            kept: WhenTold::default(),
        })
    }
}

impl Blocking for Limited {
    fn run(&self, job: Box<dyn FnOnce() + Send>) {
        let before = |n: usize| n.checked_sub(1);
        match self
            .at_once
            .try_update(Ordering::SeqCst, Ordering::SeqCst, before)
        {
            Ok(_) => job(),
            Err(_) => self.kept.run(job),
        }
    }
}

/// A program with one function, `fn f(u: Upload) -> bytes: u.bytes()`.
struct Uploads {
    program: Rc<Program>,
    upload: DescId,
    /// The type of the function value.
    closure: DescId,
    function: u32,
}

impl Uploads {
    fn new() -> Uploads {
        let mut b = DescTable::builder();
        let class = OpaqueClass::Handle;
        let upload = b.add("Upload", Kind::Opaque { class });
        let function = Kind::Function {
            params: [TyRef::of(upload)].into(),
            result: Ret::Value(TyRef::of(DescId::BYTES)),
        };
        let function = b.add("(Upload) -> bytes", function);
        let captures = [].into();
        let closure = b.add("f", Kind::Closure { function, captures });
        let program = Program::new(Arc::new(b.build().unwrap()));
        let function = program.function(|cx, given, out| {
            let args: Vec<_> = given.args.iter().map(CallArg::value).collect();
            let types = CallTypes::NONE.with_result(DescId::BYTES);
            let called = cx.call_native_with::<Bytes>(&args, types).unwrap();
            go_on(cx, called, out)
        });
        Uploads {
            program: Rc::new(program),
            upload,
            closure,
            function,
        }
    }

    fn sim(&self) -> Sim {
        Sim::new(self.program.clone())
    }

    /// The object of a file, in the region of `task`.
    fn object<'r>(&self, task: &Task<'r>, form: &Multipart, n: u32) -> Owned<'r> {
        let host = RegionHost::new(task.region(), task.descs());
        form.files(&host, &task.descs()[self.upload])(n).unwrap()
    }

    /// Calls the function, whose waits are those of the task.
    async fn bytes<'r>(&self, task: &Task<'r>, u: Owned<'r>) -> Result<Owned<'r>, Failure<'r>> {
        let f = task.with_cx(|cx| self.program.value(cx, self.closure, self.function));
        match task.call(&f, vec![Value::Obj(u)]).await? {
            Value::Obj(v) => Ok(v),
            v => panic!("{v:?}"),
        }
    }
}

/// Ends the function as the native does that it has called.
fn go_on<'r>(cx: &mut NativeCx<'_, 'r>, called: Called<'r>, out: &mut Results<'_, 'r>) -> Status {
    match called {
        Called::Done(v) => {
            out.put_value(v).unwrap();
            Status::Done
        }
        Called::Failed(failure) => cx.fail(failure),
        Called::Waiting(call) => cx.wait(Box::pin(async move {
            let resumed = call.wait().await;
            Completion::Finish(Box::new(|cx, out| {
                let called = cx.resume(resumed);
                go_on(cx, called, out)
            }))
        })),
    }
}

fn cancelled<T>() -> TurnEnd<T> {
    TurnEnd::Failed(TurnFailure::Signal(SignalKind::Cancel))
}

/// The body has 11 blocks of 1,000 bytes. After any number of them the turn is
/// cancelled, in the middle of the next write or while it waits for the client.
#[test]
fn a_turn_is_cancelled_while_it_reads_its_body() {
    let dir = Dir::new("turn-reads");
    let body = Form::new().file("a", "b", noise(10_300, 1)).end();
    for (written, hangs, runs) in [
        (0, false, true),
        (0, false, false),
        (0, true, true),
        (1, false, true),
        (1, false, false),
        (7, true, true),
        (7, false, true),
        (10, false, false),
    ] {
        let blocking = Limited::new(written);
        let storage = dir.storage(blocking.clone(), 1_000);
        let mut source = Script::chunks(&body, 100);
        if hangs {
            source.steps.insert(written * 10 + 5, Give::Hang);
        }
        let sim = Uploads::new().sim();
        sim.raise("1", Point::InWait(1), SignalKind::Cancel);
        let turn = sim.runtime().turn(TurnKind::Request);
        let turn = turn.run([], async |task: Task<'_>, []| {
            let form = task
                .until_signal(read(source, &delimiter(), &storage))
                .await;
            form.map(|_| ()).map_err(Failure::Signal)
        });
        assert_eq!(sim.block_on(turn), cancelled());
        assert_eq!(sim.runtime().live_tasks(), 0);
        // What is left is the write that was under way, or the end of the file.
        assert_eq!(blocking.kept.waiting(), usize::from(!hangs || written > 0));
        match runs {
            true => blocking.kept.all(),
            false => while blocking.kept.take().is_some() {},
        }
        assert_eq!(dir.names(), [""; 0]);
        assert_eq!(
            Arc::strong_count(&blocking),
            2,
            "no job and no file is left"
        );
    }
}

/// Three blocks, of which the turn gets some.
#[test]
fn a_turn_is_cancelled_while_it_waits_for_a_file() {
    let dir = Dir::new("turn-waits");
    let body = Form::new().file("a", "b", noise(600_000, 2)).end();
    for blocks in 0..3 {
        // Two writes, and the reads before the one that is waited for.
        let blocking = Limited::new(2 + blocks as usize);
        let storage = dir.storage(blocking.clone(), 500_000);
        let form = read_in(&body, 1 << 16, &storage).unwrap();
        let uploads = Uploads::new();
        let sim = uploads.sim();
        sim.raise("1", Point::InWait(blocks + 1), SignalKind::Cancel);
        let turn = sim.runtime().turn(TurnKind::Request);
        let turn = turn.run([], async |task: Task<'_>, []| {
            let object = uploads.object(&task, &form, 0);
            // The turn has the last count of the body now.
            drop(form);
            uploads.bytes(&task, object).await.map(|_| ())
        });
        assert_eq!(sim.block_on(turn), cancelled());
        assert!(sim.reached_all_points());
        assert_eq!(sim.runtime().live_tasks(), 0);
        // The read ends without anybody who waits, and the file is closed.
        assert_eq!(blocking.kept.waiting(), 1);
        blocking.kept.all();
        assert_eq!(
            Arc::strong_count(&blocking),
            2,
            "no job and no file is left"
        );
    }
    assert_eq!(dir.names(), [""; 0]);
}

/// §19.3(3): the turn keeps the body, and each run has a region of its own.
#[test]
fn a_run_after_a_retry_finds_the_same_files() {
    let dir = Dir::new("turn-again");
    let files = [noise(300_000, 3), noise(10, 4)];
    let body = Form::new()
        .file("a", "b", &files[0])
        .file("c", "d", &files[1])
        .end();
    let blocking = Limited::new(usize::MAX);
    let storage = dir.storage(blocking.clone(), 1_000);
    let uploads = Uploads::new();
    let sim = uploads.sim();
    let turn = sim.runtime().turn(TurnKind::Request);
    let turn = turn.run([], async |task: Task<'_>, []| {
        let source = Script::chunks(&body, 777);
        let form = task
            .until_signal(read(source, &delimiter(), &storage))
            .await;
        let form = form.map_err(Failure::Signal)?.unwrap();
        for _ in 0..3 {
            let run = task.inner_turn(TurnKind::Request);
            let run = run.run([], async |task: Task<'_>, []| {
                for (n, file) in (0..).zip(&files) {
                    let object = uploads.object(&task, &form, n);
                    let bytes = uploads.bytes(&task, object).await?;
                    assert!(bytes.val().bytes() == Some(&file[..]));
                }
                assert_eq!(task.region().open_handles(), 0, "each went with its object");
                Ok(())
            });
            assert_eq!(run.await, TurnEnd::Value(()));
        }
        Ok(())
    });
    assert_eq!(sim.block_on(turn), TurnEnd::Value(()));
    assert_eq!(Arc::strong_count(&blocking), 2, "the file is closed");
}
