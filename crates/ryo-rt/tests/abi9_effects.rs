//! What a turn holds back until its transaction ends (§19.1(2), §19.5,
//! §19.6), and the services it carries, all in safe code: the recording and
//! the plain value of this crate, and one that a transaction layer could
//! have written.

#![forbid(unsafe_code)]

use core::any::{Any, TypeId};
use core::future::{Future, poll_fn};
use core::pin::pin;
use core::task::{Context, Poll, Waker};
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use ryo_rt::abi::testing::{
    EffectEvent, MarkOp, RecordingEffects, TestEnd, TestHost, TestJob, TestReply,
};
use ryo_rt::abi::{
    CallArg, Called, Due, Effect, EffectPoint, Failure, Fault, FaultKind, HeldEffects, HeldStep,
    Mark, Message, NativeCx, NewObj, Owned, PlainEffects, Recorded, Value,
};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, Kind, Ret, TyRef};
use ryo_rt::region::{Region, RegionHost};

struct Table {
    descs: DescTable,
    /// A block without parameters.
    block: DescId,
    /// A function value with a parameter.
    with_param: DescId,
}

fn table() -> Table {
    let mut b = DescBuilder::new();
    let mut closure = |name: &str, params: &[TyRef]| {
        let f = b.add(
            name,
            Kind::Function {
                params: params.into(),
                result: Ret::Void,
            },
        );
        b.add(
            format!("a closure of {name}"),
            Kind::Closure {
                function: f,
                captures: [].into(),
            },
        )
    };
    let block = closure("() -> void", &[]);
    let with_param = closure("(int) -> void", &[TyRef::of(DescId::INT)]);
    Table {
        descs: b.build().unwrap(),
        block,
        with_param,
    }
}

fn internal(why: &'static str) -> Fault {
    Fault::new(FaultKind::Internal, why)
}

fn function<'r>(cx: &mut NativeCx<'_, 'r>, id: DescId, n: u32) -> Owned<'r> {
    let descs = cx.descs();
    NewObj::closure(cx, &descs[id], n)
        .unwrap()
        .finish()
        .unwrap()
}

fn after_commit<'r>(cx: &mut NativeCx<'_, 'r>, t: &Table, n: u32) {
    let b = function(cx, t.block, n);
    let r = cx.record_effect(Effect::AfterCommit(b)).unwrap();
    assert!(matches!(r, Recorded::Kept));
}

fn after_response<'r>(cx: &mut NativeCx<'_, 'r>, t: &Table, n: u32) {
    let b = function(cx, t.block, n);
    let r = cx.record_effect(Effect::AfterResponse(b)).unwrap();
    assert!(matches!(r, Recorded::Kept));
}

/// What the messages of these tests are sent to: a service of the turn.
#[derive(Clone, Default)]
struct Room(Rc<RefCell<Vec<String>>>);

/// A message whose type only this file knows.
struct Say(&'static str);

impl Message for Say {
    fn run<'r>(self: Box<Self>, cx: &mut NativeCx<'_, 'r>) -> HeldStep<'r, ()> {
        let Some(room) = cx.service::<Room>() else {
            return HeldStep::Failed(Failure::Fault(internal("no room")));
        };
        room.0.borrow_mut().push(self.0.to_owned());
        HeldStep::Done(())
    }
}

/// One that waits before it is sent.
struct SayLater(&'static str);

impl Message for SayLater {
    fn run<'r>(self: Box<Self>, cx: &mut NativeCx<'_, 'r>) -> HeldStep<'r, ()> {
        let room = cx.service::<Room>().unwrap().clone();
        HeldStep::wait(async move {
            pause().await;
            room.0.borrow_mut().push(self.0.to_owned());
            Ok(())
        })
    }
}

async fn pause() {
    let mut waited = false;
    poll_fn(|task| {
        if waited {
            return Poll::Ready(());
        }
        waited = true;
        task.waker().wake_by_ref();
        Poll::Pending
    })
    .await
}

fn block_on<F: Future>(f: F) -> F::Output {
    let mut f = pin!(f);
    let mut cx = Context::from_waker(Waker::noop());
    loop {
        if let Poll::Ready(v) = f.as_mut().poll(&mut cx) {
            return v;
        }
    }
}

/// The end of a step, and whether it waited.
fn end<'r, T>(step: HeldStep<'r, T>) -> (Result<T, Failure<'r>>, bool) {
    match step {
        HeldStep::Done(v) => (Ok(v), false),
        HeldStep::Failed(f) => (Err(f), false),
        HeldStep::Waiting(f) => (block_on(f), true),
    }
}

fn done<'r, T: core::fmt::Debug>(step: HeldStep<'r, T>) -> T {
    match step {
        HeldStep::Done(v) => v,
        other => panic!("{other:?}"),
    }
}

/// The taker: it runs what is due after the commit, one at a time, and
/// knows no type of a message. A failure is logged, and the next goes on
/// (§19.6(2)).
fn run_after_commit(cx: &mut NativeCx<'_, '_>, log: &mut Vec<String>) {
    while let Some(due) = cx.next_after_commit() {
        match due {
            Due::Message(m) => {
                if let (Err(f), _) = end(m.run(cx)) {
                    log.push(format!("a message failed: {f:?}"));
                }
            }
            Due::Block(b) => run_block(cx, &b, log),
        }
    }
}

fn run_block<'r>(cx: &mut NativeCx<'_, 'r>, block: &Owned<'r>, log: &mut Vec<String>) {
    let n = block.val().closure_function().unwrap();
    match cx.call_fn(CallArg::owned(block), &[]) {
        Ok(Called::Done(_)) => log.push(format!("block {n}")),
        Ok(Called::Failed(_)) => log.push(format!("block {n} failed")),
        other => panic!("{other:?}"),
    }
}

/// A host whose blocks do nothing, but for block 13, which fails.
fn host<'r>(region: &'r Region, t: &'r Table) -> TestHost<'r> {
    TestHost::over(region, &t.descs).with_call(Box::new(|f, _| {
        if f.closure_function() == Some(13) {
            TestReply::Failed(Failure::Fault(Fault::new(
                FaultKind::Expectation,
                "unlucky",
            )))
        } else {
            TestReply::Done(Value::Void)
        }
    }))
}

#[test]
fn a_released_mark_keeps_and_a_roll_back_drops() {
    let t = table();
    let region = Region::new();
    let effects = RecordingEffects::new();
    let mut host = host(&region, &t).with_effects(effects.clone());
    let mut cx = NativeCx::new(&mut host);

    after_commit(&mut cx, &t, 1);
    let kept = done(cx.take_mark());
    after_commit(&mut cx, &t, 2);
    done(cx.release_mark(kept));
    assert_eq!(region.stats().live(), 2, "a release keeps what came since");

    // Of every point; what came before the mark stays.
    let outer = done(cx.take_mark());
    after_commit(&mut cx, &t, 3);
    let inner = done(cx.take_mark());
    after_response(&mut cx, &t, 4);
    for e in [
        Effect::AtCommit(Box::new(Say("dropped"))),
        Effect::WithCommit(Box::new(TestJob("dropped".into()))),
        Effect::Collected(Box::new(7_u8)),
    ] {
        assert!(matches!(cx.record_effect(e), Ok(Recorded::Kept)));
    }
    assert_eq!(region.stats().live(), 4);
    done(cx.roll_back(outer));
    assert_eq!(region.stats().live(), 2, "the counts are given back");
    assert_eq!(effects.kept(), [EffectPoint::AfterCommit; 2]);
    // The roll back ended this one too.
    assert!(effects.open_marks().is_empty());
    after_commit(&mut cx, &t, 5);
    done(cx.roll_back(inner));
    assert_eq!(effects.kept(), [EffectPoint::AfterCommit; 3]);

    assert!(effects.commit().is_empty());
    let mut log = Vec::new();
    run_after_commit(&mut cx, &mut log);
    assert_eq!(log, ["block 1", "block 2", "block 5"]);
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn marks_of_concurrent_branches_end_in_any_order() {
    let t = table();
    let region = Region::new();
    let effects = RecordingEffects::new();
    let mut host = host(&region, &t).with_effects(effects.clone());
    let mut cx = NativeCx::new(&mut host);
    let first = done(cx.take_mark());
    after_commit(&mut cx, &t, 1);
    let second = done(cx.take_mark());
    after_commit(&mut cx, &t, 2);
    done(cx.release_mark(first));
    after_commit(&mut cx, &t, 3);
    done(cx.roll_back(second));
    effects.commit();
    let mut log = Vec::new();
    run_after_commit(&mut cx, &mut log);
    assert_eq!(log, ["block 1"]);
}

#[test]
fn messages_go_out_before_every_block_after_the_commit() {
    let t = table();
    let region = Region::new();
    let effects = RecordingEffects::new();
    let room = Room::default();
    let mut host = host(&region, &t)
        .with_effects(effects.clone())
        .with_service(room.clone());
    let mut cx = NativeCx::new(&mut host);
    // A block first: the messages still go before it (§19.1(2)).
    after_commit(&mut cx, &t, 13);
    after_response(&mut cx, &t, 20);
    for m in [
        Box::new(Say("one")) as Box<dyn Message>,
        Box::new(SayLater("two")),
        Box::new(Say("three")),
    ] {
        cx.record_effect(Effect::AtCommit(m)).unwrap();
    }
    after_commit(&mut cx, &t, 2);
    for job in ["a", "b"] {
        let job = Effect::WithCommit(Box::new(TestJob(job.into())));
        cx.record_effect(job).unwrap();
    }

    // Nothing is due before the commit.
    assert!(cx.next_after_commit().is_none());
    assert_eq!(effects.commit(), [TestJob("a".into()), TestJob("b".into())]);
    let mut log = Vec::new();
    run_after_commit(&mut cx, &mut log);
    assert_eq!(*room.0.borrow(), ["one", "two", "three"]);
    assert_eq!(
        log,
        ["block 13 failed", "block 2"],
        "a failure stops nothing"
    );

    let b = cx.next_after_response().unwrap();
    assert_eq!(b.val().closure_function(), Some(20));
    drop(b);
    assert!(cx.next_after_response().is_none());
    assert_eq!(region.stats().live(), 0);
}

#[test]
fn an_effect_recorded_while_another_runs_is_found() {
    /// Records a block, as a message to a room that logs could.
    struct Chain(DescId, u32);
    impl Message for Chain {
        fn run<'r>(self: Box<Self>, cx: &mut NativeCx<'_, 'r>) -> HeldStep<'r, ()> {
            let b = function(cx, self.0, self.1);
            match cx.record_effect(Effect::AfterCommit(b)) {
                Ok(Recorded::Kept) => HeldStep::Done(()),
                Ok(other) => panic!("{other:?}"),
                Err(f) => HeldStep::Failed(Failure::Fault(f)),
            }
        }
    }
    let t = table();
    let region = Region::new();
    let effects = RecordingEffects::new();
    let mut host = host(&region, &t).with_effects(effects.clone());
    let mut cx = NativeCx::new(&mut host);
    after_commit(&mut cx, &t, 1);
    cx.record_effect(Effect::AtCommit(Box::new(Chain(t.block, 2))))
        .unwrap();
    effects.commit();
    let mut log = Vec::new();
    run_after_commit(&mut cx, &mut log);
    assert_eq!(log, ["block 1", "block 2"]);
}

#[test]
fn after_the_commit_what_waited_for_it_is_given_back() {
    let t = table();
    let region = Region::new();
    let effects = RecordingEffects::new();
    let room = Room::default();
    let mut host = host(&region, &t)
        .with_effects(effects.clone())
        .with_service(room.clone());
    let mut cx = NativeCx::new(&mut host);
    effects.commit();
    let given = cx
        .record_effect(Effect::AtCommit(Box::new(Say("now"))))
        .unwrap();
    let Recorded::GivenBack(Effect::AtCommit(m)) = given else {
        panic!("{given:?}")
    };
    done(m.run(&mut cx));
    assert_eq!(*room.0.borrow(), ["now"]);
    let job = Effect::WithCommit(Box::new(TestJob("j".into())));
    let Ok(Recorded::GivenBack(Effect::WithCommit(job))) = cx.record_effect(job) else {
        panic!("no commit is to come")
    };
    assert_eq!(*job.downcast::<TestJob>().unwrap(), TestJob("j".into()));
    // A block still runs after the response.
    after_response(&mut cx, &t, 1);
    assert!(cx.next_after_response().is_some());
}

#[test]
fn a_value_due_with_the_commit_is_of_a_type_the_turn_knows() {
    let t = table();
    let region = Region::new();
    let effects = RecordingEffects::new();
    let mut host = host(&region, &t).with_effects(effects.clone());
    let mut cx = NativeCx::new(&mut host);
    let f = cx
        .record_effect(Effect::WithCommit(Box::new("a text")))
        .unwrap_err();
    assert_eq!(f.kind, FaultKind::Internal);
    assert_eq!(effects.log(), [EffectEvent::Refused]);
    assert!(effects.commit().is_empty());
}

#[test]
fn collected_values_are_taken_by_their_type() {
    #[derive(PartialEq, Debug)]
    struct Cookie(&'static str);
    let t = table();
    let region = Region::new();
    let recording = RecordingEffects::new();
    let mut hosts = [
        host(&region, &t).with_effects(recording.clone()),
        host(&region, &t).with_effects(PlainEffects::new()),
    ];
    for host in &mut hosts {
        let mut cx = NativeCx::new(host);
        for e in [
            Effect::Collected(Box::new(Cookie("a"))),
            Effect::Collected(Box::new(1_u32)),
            Effect::Collected(Box::new(Cookie("b"))),
        ] {
            cx.record_effect(e).unwrap();
        }
        assert_eq!(
            cx.take_collected::<Cookie>().unwrap(),
            [Cookie("a"), Cookie("b")]
        );
        assert!(cx.take_collected::<Cookie>().unwrap().is_empty());
        assert_eq!(cx.take_collected::<u32>().unwrap(), [1]);
        assert!(cx.take_collected::<String>().unwrap().is_empty());
    }
    assert_eq!(
        recording.log()[3..],
        [
            EffectEvent::TakeCollected(2),
            EffectEvent::TakeCollected(0),
            EffectEvent::TakeCollected(1),
            EffectEvent::TakeCollected(0),
        ]
    );
}

#[test]
fn a_turn_without_a_transaction_keeps_its_blocks_and_rolls_nothing_back() {
    let t = table();
    let region = Region::new();
    let room = Room::default();
    {
        let mut host = host(&region, &t)
            .with_effects(PlainEffects::new())
            .with_service(room.clone());
        let mut cx = NativeCx::new(&mut host);
        after_commit(&mut cx, &t, 1);
        let mark = done(cx.take_mark());
        after_commit(&mut cx, &t, 2);
        after_response(&mut cx, &t, 3);
        done(cx.roll_back(mark));
        let mark = done(cx.take_mark());
        done(cx.release_mark(mark));
        // No commit is to come: the caller does it at once.
        for e in [
            Effect::AtCommit(Box::new(Say("at once"))),
            Effect::WithCommit(Box::new(TestJob("j".into()))),
        ] {
            let point = e.point();
            match cx.record_effect(e) {
                Ok(Recorded::GivenBack(e)) => assert_eq!(e.point(), point),
                other => panic!("{other:?}"),
            }
        }
        let mut log = Vec::new();
        run_after_commit(&mut cx, &mut log);
        assert_eq!(log, ["block 1", "block 2"]);
        assert!(room.0.borrow().is_empty());
        let b = cx.next_after_response().unwrap();
        run_block(&mut cx, &b, &mut log);
        assert_eq!(log.last().unwrap(), "block 3");
        after_commit(&mut cx, &t, 4);
    }
    assert_eq!(
        region.stats().live(),
        0,
        "a dropped turn gives its blocks back"
    );
}

#[test]
fn a_turn_dropped_with_effects_recorded_gives_everything_back() {
    let t = table();
    let region = Region::new();
    let dropped = Rc::new(Cell::new(0));
    struct Counts(Rc<Cell<u32>>);
    impl Drop for Counts {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }
    for plain in [false, true] {
        let effects = RecordingEffects::new();
        let mut host = if plain {
            host(&region, &t).with_effects(PlainEffects::new())
        } else {
            host(&region, &t).with_effects(effects)
        };
        let mut cx = NativeCx::new(&mut host);
        after_commit(&mut cx, &t, 1);
        after_response(&mut cx, &t, 2);
        let _open = done(cx.take_mark());
        after_commit(&mut cx, &t, 3);
        let e = Effect::Collected(Box::new(Counts(dropped.clone())));
        cx.record_effect(e).unwrap();
        assert_eq!(region.stats().live(), 3);
        drop(host);
        assert_eq!(region.stats().live(), 0);
    }
    assert_eq!(dropped.get(), 2);
}

#[test]
fn marks_can_wait_and_fail() {
    let t = table();
    let region = Region::new();
    let effects = RecordingEffects::new();
    let mut host = host(&region, &t).with_effects(effects.clone());
    let mut cx = NativeCx::new(&mut host);
    let lost = || Fault::new(FaultKind::StoredData, "the connection is lost");
    effects.plan(MarkOp::Mark, TestEnd::Wait);
    effects.plan(MarkOp::Mark, TestEnd::WaitThenFail(lost()));
    effects.plan(MarkOp::Mark, TestEnd::Fail(lost()));
    effects.plan(MarkOp::RollBack, TestEnd::WaitThenFail(lost()));
    effects.plan(MarkOp::Release, TestEnd::Fail(lost()));

    // While it waits, the context serves another branch: what that records
    // comes after the mark.
    let HeldStep::Waiting(asked) = cx.take_mark() else {
        panic!("it waits")
    };
    after_commit(&mut cx, &t, 1);
    let mark = block_on(asked).unwrap();
    for waits in [true, false] {
        let (failed, waited) = end(cx.take_mark());
        assert!(
            matches!(failed, Err(Failure::Fault(f)) if f.kind == FaultKind::StoredData),
            "it waits: {waits}"
        );
        assert_eq!(waited, waits);
    }
    // One that failed was not taken.
    assert_eq!(effects.open_marks(), [mark.id()]);
    // Nor was one whose future is dropped, before or while it waits.
    for polled in [false, true] {
        effects.plan(MarkOp::Mark, TestEnd::Wait);
        let HeldStep::Waiting(mut asked) = cx.take_mark() else {
            panic!("it waits")
        };
        assert_eq!(effects.open_marks().len(), 2, "asked for");
        if polled {
            let mut task = Context::from_waker(Waker::noop());
            assert!(asked.as_mut().poll(&mut task).is_pending());
        }
        drop(asked);
        assert_eq!(effects.open_marks(), [mark.id()]);
    }
    assert_eq!(
        effects.kept(),
        [EffectPoint::AfterCommit],
        "it dropped none"
    );

    // What a roll back drops is gone before it waits, and stays gone when
    // the rest of it fails.
    let step = cx.roll_back(mark);
    assert_eq!(region.stats().live(), 0);
    let (r, waited) = end(step);
    assert!(r.is_err() && waited);
    assert!(effects.kept().is_empty() && effects.open_marks().is_empty());

    // A roll back whose future is dropped has dropped them too.
    let mark = done(cx.take_mark());
    after_commit(&mut cx, &t, 2);
    effects.plan(MarkOp::RollBack, TestEnd::Wait);
    drop(cx.roll_back(mark));
    assert_eq!(region.stats().live(), 0);

    // A release that fails keeps the effects; its mark is used up.
    let mark = done(cx.take_mark());
    after_commit(&mut cx, &t, 3);
    assert!(end(cx.release_mark(mark)).0.is_err());
    assert_eq!(effects.kept(), [EffectPoint::AfterCommit]);
    assert!(effects.open_marks().is_empty());
}

#[test]
fn a_block_to_run_later_is_a_function_value_without_parameters() {
    let t = table();
    let region = Region::new();
    let effects = RecordingEffects::new();
    let mut host = host(&region, &t).with_effects(effects.clone());
    let mut cx = NativeCx::new(&mut host);
    let descs = cx.descs();
    let s = NewObj::byte_string(&mut cx, &descs[DescId::STR], b"no function").unwrap();
    let f = function(&mut cx, t.with_param, 0);
    for e in [
        Effect::AfterCommit(s.clone()),
        Effect::AfterResponse(s),
        Effect::AfterCommit(f),
    ] {
        let refused = cx.record_effect(e).unwrap_err();
        assert_eq!(refused.kind, FaultKind::Internal);
    }
    assert!(effects.log().is_empty());
    assert_eq!(region.stats().live(), 0, "a refused effect is dropped");
}

#[test]
fn a_host_that_carries_no_effects_says_so() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let internal = |f: &Failure<'_>| {
        assert!(matches!(f, Failure::Fault(f) if f.kind == FaultKind::Internal));
    };
    assert_eq!(cx.held_effects().err().unwrap().kind, FaultKind::Internal);
    internal(&end(cx.take_mark()).0.unwrap_err());
    internal(&end(cx.release_mark(Mark::new(1))).0.unwrap_err());
    internal(&end(cx.roll_back(Mark::new(1))).0.unwrap_err());
    let b = function(&mut cx, t.block, 1);
    let f = cx.record_effect(Effect::AfterCommit(b)).unwrap_err();
    assert_eq!(f.kind, FaultKind::Internal);
    assert_eq!(region.stats().live(), 0);
    // To the end of a turn, nothing recorded and none carried are one.
    assert!(cx.next_after_commit().is_none() && cx.next_after_response().is_none());
    assert!(cx.take_collected::<u8>().unwrap().is_empty());
    // Nor can one be put in, and it comes back.
    let mine = RecordingEffects::new();
    let back = cx.replace_held_effects(Box::new(mine.clone()));
    let mut back = back.err().expect("refused");
    let _ = back.next_after_commit();
    assert_eq!(mine.log(), [EffectEvent::NextAfterCommit(None)]);
}

#[test]
fn a_transaction_within_a_turn_has_effects_of_its_own() {
    let t = table();
    let region = Region::new();
    let mut host = host(&region, &t).with_effects(PlainEffects::new());
    let mut cx = NativeCx::new(&mut host);
    after_commit(&mut cx, &t, 1);
    let inner = RecordingEffects::new();
    let outer = cx
        .replace_held_effects(Box::new(inner.clone()))
        .ok()
        .unwrap();
    after_commit(&mut cx, &t, 2);
    assert_eq!(inner.kept(), [EffectPoint::AfterCommit]);
    let of_inner = cx.replace_held_effects(outer).ok().unwrap();
    // The run failed: what it recorded goes with it.
    drop((of_inner, inner));
    assert_eq!(region.stats().live(), 1);
    let mut log = Vec::new();
    run_after_commit(&mut cx, &mut log);
    assert_eq!(log, ["block 1"]);
}

#[test]
fn a_service_is_found_by_its_type() {
    let t = table();
    let region = Region::new();
    let mut plain = RegionHost::new(&region, &t.descs);
    assert!(plain.cx().service::<Room>().is_none());
    let room = Room::default();
    let mut host = host(&region, &t)
        .with_service(room.clone())
        .with_service(5_u64);
    let cx = NativeCx::new(&mut host);
    cx.service::<Room>()
        .unwrap()
        .0
        .borrow_mut()
        .push("x".into());
    assert_eq!(*room.0.borrow(), ["x"]);
    assert_eq!(cx.service::<u64>(), Some(&5));
    assert!(cx.service::<u32>().is_none());
}

// A value that a transaction layer could write, in safe code: a savepoint is
// a statement that waits, a stored job is a value of its own crate.

struct Job(u32);

#[derive(Default)]
struct Statements(RefCell<Vec<String>>);

impl Statements {
    async fn run(self: Rc<Self>, sql: String) {
        pause().await;
        self.0.borrow_mut().push(sql);
    }
}

#[derive(Default)]
struct Transaction<'r> {
    db: Rc<Statements>,
    /// The savepoints open, by their number, with what was recorded before
    /// each.
    open: Vec<(u64, usize)>,
    taken: u64,
    effects: Vec<Effect<'r>>,
    committed: bool,
}

impl<'r> Transaction<'r> {
    fn first(&mut self, point: EffectPoint) -> Option<Effect<'r>> {
        let i = self.effects.iter().position(|e| e.point() == point)?;
        Some(self.effects.remove(i))
    }

    /// The jobs are stored in the transaction itself.
    fn commit(&mut self) -> Vec<Job> {
        self.committed = true;
        let mut jobs = Vec::new();
        while let Some(Effect::WithCommit(v)) = self.first(EffectPoint::WithCommit) {
            jobs.push(*v.downcast::<Job>().expect("checked when recorded"));
        }
        jobs
    }
}

impl<'r> HeldEffects<'r> for Transaction<'r> {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        self.taken += 1;
        let id = self.taken;
        // If the future is dropped, this entry stays until a mark before it
        // is rolled back. Nobody has the mark, so nothing can end it here;
        // a real database would end its savepoint with the transaction.
        self.open.push((id, self.effects.len()));
        let run = self.db.clone().run(format!("savepoint s{id}"));
        HeldStep::wait(async move {
            run.await;
            Ok(Mark::new(id))
        })
    }

    fn release(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        let Some(i) = self.open.iter().position(|(id, _)| *id == mark.id()) else {
            return HeldStep::Done(());
        };
        self.open.remove(i);
        let run = self.db.clone().run(format!("release s{}", mark.id()));
        HeldStep::wait(async move {
            run.await;
            Ok(())
        })
    }

    fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        let Some(i) = self.open.iter().position(|(id, _)| *id == mark.id()) else {
            return HeldStep::Done(());
        };
        let before = self.open[i].1;
        self.open.truncate(i);
        self.effects.truncate(before);
        let run = self.db.clone().run(format!("rollback to s{}", mark.id()));
        HeldStep::wait(async move {
            run.await;
            Ok(())
        })
    }

    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        match &effect {
            Effect::WithCommit(v) if !v.is::<Job>() => {
                return Err(internal("not a job"));
            }
            Effect::WithCommit(_) | Effect::AtCommit(_) if self.committed => {
                return Ok(Recorded::GivenBack(effect));
            }
            _ => {}
        }
        self.effects.push(effect);
        Ok(Recorded::Kept)
    }

    fn commit_to_come(&self) -> bool {
        !self.committed
    }

    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        if !self.committed {
            return None;
        }
        if let Some(Effect::AtCommit(m)) = self.first(EffectPoint::AtCommit) {
            return Some(Due::Message(m));
        }
        match self.first(EffectPoint::AfterCommit)? {
            Effect::AfterCommit(b) => Some(Due::Block(b)),
            _ => None,
        }
    }

    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        match self.first(EffectPoint::AfterResponse)? {
            Effect::AfterResponse(b) => Some(b),
            _ => None,
        }
    }

    fn take_collected(&mut self, ty: TypeId) -> Vec<Box<dyn Any>> {
        let mut found = Vec::new();
        let mut i = 0;
        while i < self.effects.len() {
            match self.effects.remove(i) {
                Effect::Collected(v) if (*v).type_id() == ty => found.push(v),
                other => {
                    self.effects.insert(i, other);
                    i += 1;
                }
            }
        }
        found
    }
}

/// A value whose owner keeps a handle of its own to it.
#[derive(Default)]
struct Shared<T: ?Sized>(Rc<RefCell<T>>);

impl<T: ?Sized> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Shared(self.0.clone())
    }
}

/// The turn's value, of which its owner keeps a handle to commit it.
type Turn<'r> = Shared<Transaction<'r>>;

impl<'r, T: HeldEffects<'r> + ?Sized> HeldEffects<'r> for Shared<T> {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        self.0.borrow_mut().mark()
    }
    fn release(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        self.0.borrow_mut().release(mark)
    }
    fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        self.0.borrow_mut().roll_back(mark)
    }
    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        self.0.borrow_mut().record(effect)
    }
    fn commit_to_come(&self) -> bool {
        self.0.borrow().commit_to_come()
    }
    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        self.0.borrow_mut().next_after_commit()
    }
    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        self.0.borrow_mut().next_after_response()
    }
    fn take_collected(&mut self, ty: TypeId) -> Vec<Box<dyn Any>> {
        self.0.borrow_mut().take_collected(ty)
    }
}

#[test]
fn a_transaction_layer_implements_the_trait_without_unsafe() {
    let t = table();
    let region = Region::new();
    let room = Room::default();
    let turn = Turn::default();
    let db = turn.0.borrow().db.clone();
    let mut host = host(&region, &t)
        .with_effects(turn.clone())
        .with_service(room.clone());
    let mut cx = NativeCx::new(&mut host);

    after_commit(&mut cx, &t, 1);
    let outer = end(cx.take_mark()).0.unwrap();
    let (step, waited) = end(cx.take_mark());
    let inner = step.unwrap();
    assert!(waited);
    after_commit(&mut cx, &t, 2);
    after_response(&mut cx, &t, 3);
    cx.record_effect(Effect::WithCommit(Box::new(Job(1))))
        .unwrap();
    end(cx.roll_back(inner)).0.unwrap();
    assert_eq!(region.stats().live(), 1);
    let again = end(cx.take_mark()).0.unwrap();
    cx.record_effect(Effect::WithCommit(Box::new(Job(2))))
        .unwrap();
    cx.record_effect(Effect::AtCommit(Box::new(Say("hello"))))
        .unwrap();
    cx.record_effect(Effect::Collected(Box::new("a cookie")))
        .unwrap();
    cx.record_effect(Effect::Collected(Box::new(9_i32)))
        .unwrap();
    after_response(&mut cx, &t, 4);
    end(cx.release_mark(again)).0.unwrap();
    end(cx.release_mark(outer)).0.unwrap();
    assert!(
        cx.record_effect(Effect::WithCommit(Box::new(0_u8)))
            .is_err()
    );

    assert!(cx.next_after_commit().is_none());
    let jobs = turn.0.borrow_mut().commit();
    assert_eq!(jobs.iter().map(|j| j.0).collect::<Vec<_>>(), [2]);
    let mut log = Vec::new();
    run_after_commit(&mut cx, &mut log);
    assert_eq!(*room.0.borrow(), ["hello"]);
    assert_eq!(log, ["block 1"]);
    assert_eq!(cx.take_collected::<&'static str>().unwrap(), ["a cookie"]);
    assert_eq!(cx.take_collected::<i32>().unwrap(), [9]);
    let b = cx.next_after_response().unwrap();
    assert_eq!(b.val().closure_function(), Some(4));
    drop(b);
    assert!(matches!(
        cx.record_effect(Effect::AtCommit(Box::new(Say("late")))),
        Ok(Recorded::GivenBack(_))
    ));
    assert_eq!(
        *db.0.borrow(),
        [
            "savepoint s1",
            "savepoint s2",
            "rollback to s2",
            "savepoint s3",
            "release s3",
            "release s1",
        ]
    );
    assert_eq!(region.stats().live(), 0);
}

/// The answer agrees with what becomes of an effect that waits for the
/// commit, before the commit and after it.
#[test]
fn whether_a_commit_is_to_come_says_what_is_given_back() {
    let recording = RecordingEffects::new();
    let turn = Turn::default();
    let mut plain = PlainEffects::new();
    let (mut a, mut b) = (recording.clone(), turn.clone());
    let all: [&mut dyn HeldEffects<'static>; 3] = [&mut a, &mut b, &mut plain];
    for (effects, has_transaction) in all.into_iter().zip([true, true, false]) {
        for committed in [false, true] {
            if committed {
                recording.commit();
                turn.0.borrow_mut().commit();
            }
            let to_come = effects.commit_to_come();
            assert_eq!(to_come, has_transaction && !committed);
            let kept = effects.record(Effect::AtCommit(Box::new(Say("x"))));
            assert_eq!(matches!(kept, Ok(Recorded::Kept)), to_come);
            if committed {
                // The next one starts with a turn of its own.
                turn.0.borrow_mut().committed = false;
            }
        }
    }
}

/// What a branch of `parallel` records: a list of its own over the turn's
/// value, handed on when the branches are joined.
struct Branch<'r> {
    turn: Shared<dyn HeldEffects<'r> + 'r>,
    effects: Vec<Effect<'r>>,
    /// The marks open, with what was recorded before each.
    open: Vec<(u64, usize)>,
    taken: u64,
}

impl<'r> Branch<'r> {
    fn new(turn: &Shared<dyn HeldEffects<'r> + 'r>) -> Shared<Branch<'r>> {
        Shared(Rc::new(RefCell::new(Branch {
            turn: turn.clone(),
            effects: Vec::new(),
            open: Vec::new(),
            taken: 0,
        })))
    }

    fn join(&mut self) {
        for e in self.effects.drain(..) {
            let kept = self.turn.record(e).unwrap();
            assert!(matches!(kept, Recorded::Kept), "asked when recorded");
        }
    }
}

impl<'r> HeldEffects<'r> for Branch<'r> {
    fn mark(&mut self) -> HeldStep<'r, Mark> {
        self.taken += 1;
        self.open.push((self.taken, self.effects.len()));
        HeldStep::Done(Mark::new(self.taken))
    }

    fn release(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        self.open.retain(|(id, _)| *id != mark.id());
        HeldStep::Done(())
    }

    fn roll_back(&mut self, mark: Mark) -> HeldStep<'r, ()> {
        if let Some(i) = self.open.iter().position(|(id, _)| *id == mark.id()) {
            // Without a transaction what was done stays done.
            if self.commit_to_come() {
                self.effects.truncate(self.open[i].1);
            }
            self.open.truncate(i);
        }
        HeldStep::Done(())
    }

    fn record(&mut self, effect: Effect<'r>) -> Result<Recorded<'r>, Fault> {
        if matches!(effect, Effect::WithCommit(_) | Effect::AtCommit(_)) && !self.commit_to_come() {
            return Ok(Recorded::GivenBack(effect));
        }
        self.effects.push(effect);
        Ok(Recorded::Kept)
    }

    fn commit_to_come(&self) -> bool {
        self.turn.commit_to_come()
    }

    // Everything here is due only when the turn ends.
    fn next_after_commit(&mut self) -> Option<Due<'r>> {
        None
    }

    fn next_after_response(&mut self) -> Option<Owned<'r>> {
        None
    }

    fn take_collected(&mut self, _: TypeId) -> Vec<Box<dyn Any>> {
        Vec::new()
    }
}

#[test]
fn a_branch_keeps_its_effects_until_it_is_joined() {
    let t = table();
    let region = Region::new();
    for with_transaction in [true, false] {
        let room = Room::default();
        let turn = Turn::default();
        let of_turn: Shared<dyn HeldEffects<'_>> = if with_transaction {
            Shared(turn.0.clone())
        } else {
            Shared(Rc::new(RefCell::new(PlainEffects::new())))
        };
        let branches = [(); 2].map(|()| Branch::new(&of_turn));
        let mut hosts = branches.each_ref().map(|b| {
            host(&region, &t)
                .with_effects(b.clone())
                .with_service(room.clone())
        });
        let [first, second] = &mut hosts;
        let (mut first, mut second) = (NativeCx::new(first), NativeCx::new(second));
        let say = |cx: &mut NativeCx<'_, '_>, s| {
            let said = cx.record_effect(Effect::AtCommit(Box::new(Say(s))));
            match said.unwrap() {
                Recorded::Kept => {}
                Recorded::GivenBack(Effect::AtCommit(m)) => done(m.run(cx)),
                other => panic!("{other:?}"),
            }
        };

        // The second gets on faster than the first, whose roll back leaves
        // it alone.
        after_commit(&mut second, &t, 3);
        say(&mut second, "from the second");
        after_commit(&mut first, &t, 1);
        let mark = done(first.take_mark());
        after_commit(&mut first, &t, 2);
        after_commit(&mut second, &t, 4);
        done(first.roll_back(mark));
        say(&mut first, "from the first");
        assert!(first.next_after_commit().is_none());

        for b in &branches {
            b.0.borrow_mut().join();
        }
        turn.0.borrow_mut().commit();
        let mut end = host(&region, &t)
            .with_effects(of_turn)
            .with_service(room.clone());
        let mut log = Vec::new();
        run_after_commit(&mut NativeCx::new(&mut end), &mut log);
        // In the order the branches are written, or at once without a
        // transaction, where nothing is undone either.
        if with_transaction {
            assert_eq!(*room.0.borrow(), ["from the first", "from the second"]);
            assert_eq!(log, ["block 1", "block 3", "block 4"]);
        } else {
            assert_eq!(*room.0.borrow(), ["from the second", "from the first"]);
            assert_eq!(log, ["block 1", "block 2", "block 3", "block 4"]);
        }
        assert_eq!(region.stats().live(), 0);
    }
}

/// The future of a transaction is dropped at a wait, so nothing puts the
/// turn's own value back. Who goes on with the turn has a handle to it.
#[test]
fn a_turn_goes_on_after_a_transaction_that_was_dropped() {
    let t = table();
    let region = Region::new();
    let of_turn = Shared(Rc::new(RefCell::new(PlainEffects::new())));
    let mut host = host(&region, &t).with_effects(of_turn.clone());
    let mut cx = NativeCx::new(&mut host);
    after_commit(&mut cx, &t, 1);
    cx.record_effect(Effect::Collected(Box::new("a cookie")))
        .unwrap();

    let inner = RecordingEffects::new();
    let old = cx.replace_held_effects(Box::new(inner.clone()));
    let old = old.ok().unwrap();
    after_commit(&mut cx, &t, 2);
    let mut transaction = Box::pin(async move {
        pause().await;
        old
    });
    let mut task = Context::from_waker(Waker::noop());
    assert!(transaction.as_mut().poll(&mut task).is_pending());
    drop(transaction);
    assert!(cx.held_effects().unwrap().commit_to_come());
    assert!(cx.take_collected::<&'static str>().unwrap().is_empty());

    let back = cx.replace_held_effects(Box::new(of_turn));
    drop((back.ok().unwrap(), inner));
    assert_eq!(region.stats().live(), 1, "what it recorded is gone");
    assert!(!cx.held_effects().unwrap().commit_to_come());
    assert_eq!(cx.take_collected::<&'static str>().unwrap(), ["a cookie"]);
    let mut log = Vec::new();
    run_after_commit(&mut cx, &mut log);
    assert_eq!(log, ["block 1"]);
}
