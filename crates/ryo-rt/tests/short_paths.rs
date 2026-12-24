//! What a call of a native means does not depend on which path it takes: a
//! result that fits is put as any other, and only a call that has ended well,
//! with its result and with nothing left behind, is done.

use ryo_rt::abi::testing::TestArena;
use ryo_rt::abi::{
    Args, Channel, Completion, Failure, FaultKind, Native, NativeCx, NativeEntry, NativeSig,
    Outcome, Param, ResultShape, Results, SignalKind, Status, Value, ValueOf, WriteError, entry,
};
use ryo_rt::desc::{DescBuilder, DescId};
use ryo_rt::layout::{Repr, Scalar, ScalarKind, Slot, Word};

const INT: Slot = Slot::scalar(ScalarKind::Int);
const INT_N: Slot = Slot::new(Repr::Scalar(ScalarKind::Int), true);
const KINDS: [ScalarKind; 9] = [
    ScalarKind::Bool,
    ScalarKind::Int,
    ScalarKind::Float,
    ScalarKind::Time,
    ScalarKind::Date,
    ScalarKind::Duration,
    ScalarKind::Enum { cases: 3 },
    ScalarKind::Decimal,
    ScalarKind::Uuid,
];

type Put = (Result<(), WriteError>, bool);

/// Puts two `int`s, after a `null` or not: how each went, whether the result
/// is complete then, and the words in the end.
fn puts(
    shape: ResultShape,
    null: bool,
    put: fn(&mut Results<'_, '_>, i64) -> Result<(), WriteError>,
) -> (Vec<Put>, Vec<Word>) {
    let mut words = vec![Word::from_bits(u64::MAX); shape.words() as usize];
    let mut went = Vec::new();
    {
        let mut r = Results::new(&mut words, shape);
        if null {
            let e = r.put_null();
            went.push((e, r.is_complete()));
        }
        for v in [-7, 8] {
            let e = put(&mut r, v);
            went.push((e, r.is_complete()));
        }
    }
    (went, words)
}

/// `put_int` is `put_scalar` with an `int`, whatever the shape and the slot
/// are, the first time and the second.
#[test]
fn an_int_is_put_as_a_scalar() {
    let mut shapes = vec![
        ResultShape::Void,
        ResultShape::Never,
        ResultShape::Receiver,
        ResultShape::Value(Slot::REF),
        ResultShape::Value(Slot::NULLABLE_REF),
    ];
    for kind in KINDS {
        for nullable in [false, true] {
            let slot = Slot::new(Repr::Scalar(kind), nullable);
            shapes.push(ResultShape::Value(slot));
            shapes.push(ResultShape::ReceiverAnd(ValueOf::Slot(slot)));
        }
    }
    for shape in shapes {
        for null in [false, true] {
            let got = puts(shape, null, |r, v| r.put_int(v));
            let as_scalar = puts(shape, null, |r, v| r.put_scalar(Scalar::Int(v)));
            assert_eq!(got, as_scalar, "{shape:?}, null first: {null}");
        }
    }
    let twice = vec![(Ok(()), true), (Err(WriteError::AlreadySet), true)];
    let (seven, one) = (Word::from_i64(-7), Word::from_bits(1));
    let int = puts(ResultShape::Value(INT), false, |r, v| r.put_int(v));
    assert_eq!(int, (twice.clone(), vec![seven]));
    let int = puts(ResultShape::Value(INT_N), false, |r, v| r.put_int(v));
    assert_eq!(int, (twice, vec![seven, one]));
}

/// Leaves a failure (1), a future (2), or both.
fn leave(cx: &mut Channel<'_>, what: i64) {
    if what & 1 != 0 {
        let _ = cx.fail(Failure::Signal(SignalKind::Cancel));
    }
    if what & 2 != 0 {
        let _ = cx.wait(Box::pin(async { Completion::Ready(Value::Void) }));
    }
}

const ALL: [Status; 3] = [Status::Done, Status::Failed, Status::Waiting];

/// What a call is that returns this status and has left this.
fn wanted(status: Status, left: i64, complete: bool) -> &'static str {
    match status {
        Status::Done if complete && left == 0 => "done",
        Status::Failed if left & 1 != 0 => "cancel",
        Status::Waiting if left & 2 != 0 => "waits",
        _ => "internal",
    }
}

fn told(outcome: Outcome<'_>) -> &'static str {
    match outcome {
        Outcome::Done => "done",
        Outcome::Waiting(_) => "waits",
        Outcome::Failed(Failure::Signal(SignalKind::Cancel)) => "cancel",
        Outcome::Failed(Failure::Fault(f)) if f.kind == FaultKind::Internal => "internal",
        Outcome::Failed(f) => panic!("{f:?}"),
    }
}

/// Each status with each content of the channel, which is empty then.
#[test]
fn a_status_and_what_is_left() {
    for status in ALL {
        for left in 0..4 {
            let mut channel = Channel::new();
            leave(&mut channel, left);
            let got = told(channel.outcome(status));
            assert_eq!(got, wanted(status, left, true), "{status:?}, {left}");
            assert!(channel.is_empty(), "{status:?}, {left}");
        }
    }
}

const SHAPES: [ResultShape; 4] = [
    ResultShape::Void,
    ResultShape::Never,
    ResultShape::Value(INT),
    ResultShape::Value(INT_N),
];

/// Ends as it is told: 3 statuses, what it leaves, and whether it puts 5.
struct Ends<const SHAPE: usize>;

impl<const SHAPE: usize> Native for Ends<SHAPE> {
    const SIG: NativeSig<'static> = NativeSig::new(&[Param::new(INT); 1], SHAPES[SHAPE]);

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let how = args.int(0);
        if how / 12 == 1 {
            let _ = out.put_int(5);
        }
        leave(cx.channel(), how / 3 % 4);
        ALL[(how % 3) as usize]
    }
}

/// The same for a whole call, with each kind of result, put or not.
#[test]
fn a_call_is_done_only_if_nothing_is_wrong() {
    let entries: [NativeEntry; 4] = [
        entry::<Ends<0>>(),
        entry::<Ends<1>>(),
        entry::<Ends<2>>(),
        entry::<Ends<3>>(),
    ];
    let descs = DescBuilder::new().build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&descs);
    let mut cx = NativeCx::new(&mut host);
    for (shape, entry) in SHAPES.into_iter().zip(entries) {
        for how in 0..24 {
            let (status, left, put) = (ALL[(how % 3) as usize], how / 3 % 4, how / 12 == 1);
            let mut out = vec![Word::from_bits(u64::MAX); shape.words() as usize];
            let ty = (shape.words() > 0).then_some(DescId::INT);
            // SAFETY: the entry has one `int` and the words of `shape`.
            let got = unsafe { cx.invoke(entry, &[Word::from_i64(how)], &mut out, ty) };
            let complete = match shape {
                ResultShape::Void => true,
                ResultShape::Never => false,
                _ => put,
            };
            let about = format!("{shape:?}, {status:?}, left {left}, put {put}");
            let (got, wanted) = (told(got), wanted(status, left, complete));
            assert_eq!(got, wanted, "{about}");
            assert!(cx.channel().is_empty(), "{about}");
            let words: &[u64] = match shape {
                ResultShape::Value(_) if got == "done" => &[5, 1],
                _ => &[0, 0],
            };
            let out: Vec<_> = out.iter().map(|w| w.bits()).collect();
            assert_eq!(out, words[..out.len()], "{about}");
        }
    }
}
