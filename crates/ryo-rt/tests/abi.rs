//! The native calling convention and region values (T-RT-01).

use std::cell::Cell;
use std::future::Future;
use std::panic::{self, AssertUnwindSafe};
use std::pin::Pin;
use std::ptr::NonNull;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use ryo_rt::abi::testing::{TestArena, TestHost, TestReply};
use ryo_rt::abi::{
    Args, CallArg, CallTypes, Called, Channel, Completion, Failure, FaultKind, Host, Item,
    MAX_PARAMS, Native, NativeCx, NativeEntry, NativeFuture, NativeSig, NewObj, Outcome, Owned,
    Param, RawStatus, ResultShape, Results, Status, Val, Value, WriteError, entry, run_native,
};
use ryo_rt::desc::{BUILTIN_COUNT, DescBuilder, DescId, DescTable, FieldDecl, Kind, Ret, TyRef};
use ryo_rt::handle::{Resource, new_object};
use ryo_rt::layout::{Date, Decimal, ObjHeader, Repr, Scalar, ScalarKind, Slot, Uuid, Word};
use ryo_rt::region::{Region, RegionHost};

const INT: Slot = Slot::scalar(ScalarKind::Int);
const DEC_N: Slot = Slot::new(Repr::Scalar(ScalarKind::Decimal), true);

/// Ids of the test table, in the order `table` adds them.
const NOT_FOUND: DescId = DescId(BUILTIN_COUNT);
const OPTS: DescId = DescId(BUILTIN_COUNT + 1);
const INTS: DescId = DescId(BUILTIN_COUNT + 2);
const INC: DescId = DescId(BUILTIN_COUNT + 3);
const ENV: DescId = DescId(BUILTIN_COUNT + 4);
const PAIR: DescId = DescId(BUILTIN_COUNT + 5);
const STRS: DescId = DescId(BUILTIN_COUNT + 6);

fn record(fields: Vec<FieldDecl>) -> Kind {
    Kind::Record {
        fields: fields.into(),
        row_of: None,
    }
}

fn table() -> DescTable {
    let mut b = DescBuilder::new();
    let nf = b.add(
        "NotFound",
        Kind::Error {
            status: 404,
            fields: vec![FieldDecl::new("what", TyRef::of(DescId::STR))].into(),
            default_message: "not found".into(),
        },
    );
    let opts = b.add(
        "Opts",
        record(vec![
            FieldDecl::new("a", TyRef::of(DescId::INT)),
            FieldDecl::optional("c", TyRef::of(DescId::INT)),
            FieldDecl::optional("d", TyRef::nullable(DescId::INT)),
            FieldDecl::new("e", TyRef::of(DescId::STR)),
            FieldDecl::optional("g", TyRef::of(DescId::STR)),
            FieldDecl::optional("h", TyRef::nullable(DescId::STR)),
            FieldDecl::new("since", TyRef::of(DescId::DATE)),
        ]),
    );
    let ints = b.add(
        "[int]",
        Kind::List {
            elem: TyRef::of(DescId::INT),
        },
    );
    let inc = b.add(
        "(int) -> int",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT)].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let env = b.add(
        "env of inc",
        Kind::Closure {
            function: inc,
            captures: Box::new([]),
        },
    );
    let pair = b.add(
        "Pair",
        record(vec![
            FieldDecl::new("name", TyRef::of(DescId::STR)),
            FieldDecl::new("n", TyRef::of(DescId::INT)),
        ]),
    );
    let strs = b.add(
        "[str]",
        Kind::List {
            elem: TyRef::of(DescId::STR),
        },
    );
    assert_eq!(
        [nf, opts, ints, inc, env, pair, strs],
        [NOT_FOUND, OPTS, INTS, INC, ENV, PAIR, STRS]
    );
    b.build().unwrap()
}

fn poll_once<'r>(fut: &mut NativeFuture<'r>) -> Completion<'r> {
    let mut cx = Context::from_waker(Waker::noop());
    match fut.as_mut().poll(&mut cx) {
        Poll::Ready(c) => c,
        Poll::Pending => panic!("the test future is ready at once"),
    }
}

fn fault_of(o: Outcome<'_>) -> (FaultKind, String) {
    match o {
        Outcome::Failed(Failure::Fault(f)) => (f.kind, f.message.into_owned()),
        o => panic!("expected a fault, got {o:?}"),
    }
}

// ---------------------------------------------------------------- words

#[test]
fn words_round_trip() {
    for v in [0, 1, -1, i64::MIN, i64::MAX] {
        assert_eq!(Word::from_i64(v).as_i64(), v);
    }
    let nan = f64::from_bits(0x7FF8_0000_0000_0001);
    assert_eq!(
        Word::from_f64(nan).bits(),
        nan.to_bits(),
        "NaN payloads kept"
    );
    assert_eq!(Word::from_f64(-0.0).bits(), (-0.0f64).to_bits());
    assert_eq!(Word::from_bool(true).bits(), 1);
    assert_eq!(Word::from_bool(false), Word::ZERO);
    assert!(Word::ZERO.as_ptr().is_null());
    assert_eq!(Word::default(), Word::ZERO);

    let d = Decimal(-2 * Decimal::ONE.0);
    let [lo, hi] = d.to_words();
    assert_eq!((lo.bits(), hi.bits()), (0xE43E_9298_B138_0000, u64::MAX));
    assert_eq!(Decimal::from_words(lo, hi), d);

    let mut bytes = [0u8; 16];
    bytes[0] = 0x01;
    bytes[15] = 0x02;
    let u = Uuid::from_bytes(bytes);
    assert_eq!(u.0, (1u128 << 120) | 2, "the UUID's bytes, big-endian");
    assert_eq!(u.to_bytes(), bytes);
    let [lo, hi] = u.to_words();
    assert_eq!((lo.bits(), hi.bits()), (2, 1 << 56));
}

#[test]
fn scalar_words_are_checked() {
    let mut w = [Word::ZERO; 2];
    for s in [
        Scalar::Bool(true),
        Scalar::Int(-5),
        Scalar::Float(2.5),
        Scalar::Date(Date(-3)),
        Scalar::Enum(2),
        Scalar::Decimal(Decimal(i128::MIN)),
        Scalar::Uuid(Uuid(u128::MAX)),
    ] {
        let kind = match s {
            Scalar::Bool(_) => ScalarKind::Bool,
            Scalar::Int(_) => ScalarKind::Int,
            Scalar::Float(_) => ScalarKind::Float,
            Scalar::Date(_) => ScalarKind::Date,
            Scalar::Enum(_) => ScalarKind::Enum { cases: 3 },
            Scalar::Decimal(_) => ScalarKind::Decimal,
            Scalar::Uuid(_) => ScalarKind::Uuid,
            _ => unreachable!(),
        };
        assert!(s.is_of(kind));
        s.write_words(&mut w);
        assert_eq!(Scalar::read_words(kind, &w), Some(s), "{s:?}");
    }
    assert_eq!(
        Scalar::read_words(ScalarKind::Bool, &[Word::from_bits(2)]),
        None
    );
    assert_eq!(
        Scalar::read_words(ScalarKind::Date, &[Word::from_i64(1 << 40)]),
        None
    );
    assert_eq!(
        Scalar::read_words(ScalarKind::Enum { cases: 3 }, &[Word::from_bits(3)]),
        None
    );
    assert!(!Scalar::Int(1).is_of(ScalarKind::Float));
    assert!(!Scalar::Enum(3).is_of(ScalarKind::Enum { cases: 3 }));
}

#[test]
fn status_and_signature_shapes() {
    assert_eq!(size_of::<Status>(), 4);
    assert_eq!(
        [
            Status::Done as u32,
            Status::Failed as u32,
            Status::Waiting as u32
        ],
        [0, 1, 2]
    );
    let params = [Param::new(INT), Param::new(DEC_N), Param::moved(Slot::REF)];
    let sig = NativeSig::new(&params, ResultShape::Value(DEC_N));
    assert_eq!(sig.arg_words(), 1 + 3 + 1);
    assert_eq!(
        [sig.arg_offset(0), sig.arg_offset(1), sig.arg_offset(2)],
        [0, 1, 4]
    );
    assert_eq!(sig.result_words(), 3);
    assert_eq!(ResultShape::Void.words(), 0);
    assert_eq!(ResultShape::Never.words(), 0);
    let names: Vec<_> = FaultKind::ALL.iter().map(|f| f.name()).collect();
    assert_eq!(
        names,
        [
            "overflow",
            "division_by_zero",
            "index",
            "refinement",
            "conversion",
            "encoding",
            "stored_data",
            "not_unique",
            "stack_overflow",
            "expectation",
            "internal"
        ]
    );
}

// ---------------------------------------------------------------- natives

static ADD: NativeSig<'static> =
    NativeSig::new(&[Param::new(INT), Param::new(INT)], ResultShape::Value(INT));

unsafe extern "C" fn add(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: called by `NativeCx::invoke` under the convention.
    unsafe {
        run_native(cx, args, nargs, out, nout, &ADD, |cx, a, r| {
            match a.int(0).checked_add(a.int(1)) {
                Some(v) => {
                    r.put_int(v).unwrap();
                    Status::Done
                }
                None => cx.fault(FaultKind::Overflow, "int addition"),
            }
        })
    }
}

unsafe extern "C" fn boom(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: as in `add`.
    unsafe {
        run_native(cx, args, nargs, out, nout, &ADD, |_, a, _| {
            panic!("boom {}", a.int(0));
        })
    }
}

/// What a panic carries. Its `Drop` panics as well, and so does what that
/// throws, without an end. The runtime gives up on such a one, which is no
/// leak here, as it has no size.
struct Bomb;

impl Drop for Bomb {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            panic::panic_any(Bomb)
        }
    }
}

/// `fn add(a: int, b: int) -> int` with a panic whose payload breaks. For
/// `a == 1` it leaves a future behind that breaks as well when it is dropped.
struct Breaks;

impl Native for Breaks {
    const SIG: NativeSig<'static> = ADD;

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, a: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        if a.int(0) == 1 {
            let held = Bomb;
            let _ = cx.wait(Box::pin(async move {
                let _held = held;
                Completion::Ready(Value::Null)
            }));
        }
        panic::panic_any(Bomb)
    }
}

/// An entry is called over a boundary that no panic may cross: one whose
/// payload panics when it is dropped would end the process.
#[test]
fn a_panic_whose_payload_breaks_is_a_fault_like_any() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    for a in [0, 1] {
        let mut out = [Word::ZERO];
        // SAFETY: two int words, one result word.
        let o = unsafe {
            cx.invoke(
                entry::<Breaks>(),
                &[Word::from_i64(a), Word::from_i64(2)],
                &mut out,
                Some(DescId::INT),
            )
        };
        match o {
            Outcome::Failed(Failure::Fault(f)) => {
                assert_eq!(f.kind, FaultKind::Internal);
                assert_eq!(f.message, "a native function panicked");
            }
            other => panic!("{other:?}"),
        }
        assert!(cx.channel().is_empty());
    }
}

/// Counts how often it is closed, or dropped, which breaks.
struct BreaksOpen(Rc<Cell<u32>>);

impl Resource for BreaksOpen {
    fn close(self: Box<Self>) {}
}

impl Drop for BreaksOpen {
    fn drop(&mut self) {
        self.0.set(self.0.get() + 1);
        panic!("what is left breaks")
    }
}

/// So is one that leaves a failure behind which breaks when it is dropped: an
/// error with a handle. A future that it leaves as well is dropped all the
/// same.
#[test]
fn a_failure_that_breaks_does_not_take_the_place_of_the_panic() {
    let mut b = DescBuilder::new();
    let item = TyRef::of(DescId::INT);
    let stream = b.add("stream<int>", Kind::Stream { item });
    let holds = b.add(
        "Holds",
        Kind::Error {
            status: 500,
            fields: vec![FieldDecl::new("what", TyRef::of(stream))].into(),
            default_message: "holds a handle".into(),
        },
    );
    let t = b.build().unwrap();
    for waits in [false, true] {
        let region = Region::new();
        let mut host = RegionHost::new(&region, &t);
        let closed = Rc::new(Cell::new(0));
        let handle = Box::new(BreaksOpen(closed.clone()));
        let handle = new_object(&host, &t[stream], handle).unwrap();
        let mut cx = NativeCx::new(&mut host);
        let mut error = NewObj::fields(&mut cx, &t[holds]).unwrap();
        error.set(0, handle).unwrap();
        let error = error.finish().unwrap();
        let dropped = Rc::new(Cell::new(0));
        let held = waits.then(|| BreaksOpen(dropped.clone()));
        let native = Completion::Finish(Box::new(move |cx, _| {
            let _ = cx.fail(Failure::Error(error));
            if let Some(held) = held {
                let _ = cx.wait(Box::pin(async move {
                    let _held = held;
                    Completion::Ready(Value::Null)
                }));
            }
            panic!("the native breaks")
        }));
        match cx.complete_with(native, ResultShape::Void, CallTypes::NONE, &mut []) {
            Outcome::Failed(Failure::Fault(f)) => {
                assert_eq!(f.kind, FaultKind::Internal);
                assert_eq!(f.message, "the native breaks");
            }
            other => panic!("{other:?}"),
        }
        assert!(cx.channel().is_empty());
        assert_eq!(closed.get(), 1);
        assert_eq!(dropped.get(), u32::from(waits));
        assert_eq!(region.stats().live(), 0);
    }
}

/// `fn(own stream<int>, own stream<int>, own stream<int>)`, which is never
/// reached.
unsafe extern "C" fn takes_three(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    const HANDLE: Param = Param::moved(Slot::REF);
    const SIG: NativeSig<'static> = NativeSig::new(&[HANDLE, HANDLE, HANDLE], ResultShape::Void);
    // SAFETY: as in `add`.
    unsafe { run_native(cx, args, nargs, out, nout, &SIG, |_, _, _| Status::Done) }
}

/// Of the arguments of a refused call each is given back by itself: one whose
/// release breaks leaves the next ones to be released too.
#[test]
fn a_refused_call_gives_back_every_argument_when_one_breaks() {
    let mut b = DescBuilder::new();
    let item = TyRef::of(DescId::INT);
    let stream = b.add("stream<int>", Kind::Stream { item });
    let t = b.build().unwrap();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t);
    let closed = [(); 3].map(|()| Rc::new(Cell::new(0)));
    let args = closed.each_ref().map(|c| {
        let handle = new_object(&host, &t[stream], Box::new(BreaksOpen(c.clone()))).unwrap();
        Word::from_ptr(handle.into_raw().as_ptr())
    });
    let mut cx = NativeCx::new(&mut host);
    // SAFETY: three counts of handles, given up here; the one result word too
    // many is what the call is refused for.
    let outcome = unsafe { cx.invoke(takes_three, &args, &mut [Word::ZERO], None) };
    match outcome {
        Outcome::Failed(Failure::Fault(f)) => {
            assert_eq!(f.kind, FaultKind::Internal);
            assert!(f.message.contains("wrong number of words"), "{f:?}");
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(closed.map(|c| c.get()), [1, 1, 1]);
    assert_eq!(region.stats().live(), 0);
}

unsafe extern "C" fn lazy(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: as in `add`.
    unsafe { run_native(cx, args, nargs, out, nout, &ADD, |_, _, _| Status::Done) }
}

/// `fn add(a: int, b: int) -> int` as a [`Native`]: the same body, its
/// entry made by `entry`.
struct SafeAdd;

impl Native for SafeAdd {
    const SIG: NativeSig<'static> = ADD;

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, a: &Args<'_, 'r>, r: &mut Results<'_, 'r>) -> Status {
        match a.int(0).checked_add(a.int(1)) {
            Some(v) => {
                r.put_int(v).unwrap();
                Status::Done
            }
            None => cx.fault(FaultKind::Overflow, "int addition"),
        }
    }
}

/// An entry with a defect only generated code could have: a status word
/// that is none of the three.
unsafe extern "C" fn bad_status(
    _: *mut NativeCx<'_, '_>,
    _: *const Word,
    _: usize,
    _: *mut Word,
    _: usize,
) -> RawStatus {
    RawStatus(7)
}

#[test]
fn entries_of_natives_and_status_words() {
    assert_eq!(Status::Done.raw(), RawStatus(0));
    assert_eq!(RawStatus::from(Status::Waiting), RawStatus(2));
    for s in [Status::Done, Status::Failed, Status::Waiting] {
        assert_eq!(s.raw().status(), Some(s));
    }
    assert_eq!(RawStatus(3).status(), None);

    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let safe: NativeEntry = entry::<SafeAdd>();
    let mut out = [Word::ZERO];
    // SAFETY: two int words, one result word.
    let o = unsafe {
        cx.invoke(
            safe,
            &[Word::from_i64(2), Word::from_i64(40)],
            &mut out,
            None,
        )
    };
    assert!(matches!(o, Outcome::Done));
    assert_eq!(out[0].as_i64(), 42);
    // SAFETY: as above.
    let o = unsafe {
        cx.invoke(
            safe,
            &[Word::from_i64(i64::MAX), Word::from_i64(1)],
            &mut out,
            None,
        )
    };
    assert!(matches!(o, Outcome::Failed(Failure::Fault(f)) if f.kind == FaultKind::Overflow));
    // The counts are checked by the entry, not trusted.
    // SAFETY: the buffers are as long as stated; the count differs from
    // the signature's, which the entry checks.
    let o = unsafe { cx.invoke(safe, &[Word::from_i64(1)], &mut out, None) };
    assert!(matches!(o, Outcome::Failed(Failure::Fault(f)) if f.kind == FaultKind::Internal));
    assert!(cx.channel().is_empty());

    // SAFETY: the entry reads and writes nothing.
    let o = unsafe { cx.invoke(bad_status, &[], &mut [], None) };
    match o {
        Outcome::Failed(Failure::Fault(f)) => {
            assert_eq!(f.kind, FaultKind::Internal);
            assert!(f.message.contains("status word 7"), "{}", f.message);
        }
        o => panic!("{o:?}"),
    }
    assert!(cx.channel().is_empty());
}

/// `NewObj::finish` refuses a required scalar never set in a record of
/// more fields than its inline record of set fields holds (256).
#[test]
fn required_scalars_of_a_wide_record() {
    let mut b = DescBuilder::new();
    let wide = b.add(
        "wide",
        Kind::Record {
            fields: (0..300)
                .map(|i| FieldDecl::new(format!("f{i:03}"), TyRef::of(DescId::INT)))
                .collect(),
            row_of: None,
        },
    );
    let t = b.build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    for skip in [0, 63, 64, 255, 256, 299] {
        let mut o = NewObj::fields(&mut cx, &t[wide]).unwrap();
        for i in (0..300).filter(|&i| i != skip) {
            o.set_scalar(i, Scalar::Int(i as i64)).unwrap();
        }
        assert_eq!(
            o.finish().unwrap_err(),
            WriteError::MissingRequired { index: skip }
        );
    }
    let mut o = NewObj::fields(&mut cx, &t[wide]).unwrap();
    for i in 0..300 {
        o.set_scalar(i, Scalar::Int(-(i as i64))).unwrap();
    }
    let v = o.finish().unwrap();
    assert_eq!(
        v.val().field(299).unwrap().as_scalar(),
        Some(Scalar::Int(-299))
    );
}

#[test]
fn done_failed_and_defects() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let entry: NativeEntry = add;
    let mut out = [Word::ZERO];

    // SAFETY: two int words, one result word.
    let o = unsafe {
        cx.invoke(
            entry,
            &[Word::from_i64(2), Word::from_i64(40)],
            &mut out,
            None,
        )
    };
    assert!(matches!(o, Outcome::Done));
    assert_eq!(out[0].as_i64(), 42);

    // SAFETY: as above.
    let o = unsafe {
        cx.invoke(
            add,
            &[Word::from_i64(i64::MAX), Word::from_i64(1)],
            &mut out,
            None,
        )
    };
    assert_eq!(fault_of(o), (FaultKind::Overflow, "int addition".into()));

    // SAFETY: as above.
    let o = unsafe { cx.invoke(boom, &[Word::from_i64(7), Word::ZERO], &mut out, None) };
    assert_eq!(fault_of(o), (FaultKind::Internal, "boom 7".into()));

    // SAFETY: as above.
    let o = unsafe { cx.invoke(lazy, &[Word::ZERO, Word::ZERO], &mut out, None) };
    assert_eq!(
        fault_of(o).0,
        FaultKind::Internal,
        "finished without a result"
    );

    // SAFETY: the callee checks the count; one word is too few.
    let o = unsafe { cx.invoke(add, &[Word::ZERO], &mut out, None) };
    assert_eq!(fault_of(o).0, FaultKind::Internal, "wrong number of words");
    assert!(cx.channel().is_empty());

    // The counts are checked, not trusted (`NativeEntry`): too many
    // argument words, or result words of the wrong number, are the fault
    // `internal`, and nothing is written.
    let three = [Word::from_i64(1), Word::from_i64(2), Word::from_i64(3)];
    out[0] = Word::from_i64(-9);
    // SAFETY: the callee checks the count; three words are too many.
    let o = unsafe { cx.invoke(add, &three, &mut out, None) };
    assert_eq!(fault_of(o).0, FaultKind::Internal, "too many words");
    assert_eq!(out[0].as_i64(), -9, "nothing written");
    let mut wide = [Word::from_i64(-9); 2];
    // SAFETY: two valid int words; the callee checks the result count.
    let o = unsafe { cx.invoke(add, &[Word::from_i64(2), Word::ZERO], &mut wide, None) };
    assert_eq!(fault_of(o).0, FaultKind::Internal, "too many result words");
    assert_eq!(wide.map(Word::as_i64), [-9, -9], "nothing written");
    // SAFETY: as above; no room for the result.
    let o = unsafe { cx.invoke(add, &[Word::from_i64(2), Word::ZERO], &mut [], None) };
    assert_eq!(fault_of(o).0, FaultKind::Internal, "no result words");
    assert!(cx.channel().is_empty());
}

// ---------------------------------------------------------------- word counts
// Where each check of a word count applies (`run_native`, `Args::new`,
// `Results::new`). The counts `run_native` checks against `nargs` and
// `nout` are covered by `done_failed_and_defects` above.

/// A signature with one parameter more than [`MAX_PARAMS`].
static TOO_WIDE: NativeSig<'static> =
    NativeSig::new(&[Param::new(INT); MAX_PARAMS + 1], ResultShape::Value(INT));

unsafe extern "C" fn too_wide(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: as in `add`.
    unsafe {
        run_native(cx, args, nargs, out, nout, &TOO_WIDE, |_, _, r| {
            r.put_int(0).unwrap();
            Status::Done
        })
    }
}

/// A body of `fn add(a: int, b: int) -> int` that reads its words again
/// through `Args::new` with one word too few: `Args::new` panics, and
/// `run_native` catches it.
fn short_args_body<'r>(
    _: &mut NativeCx<'_, 'r>,
    a: &Args<'_, 'r>,
    r: &mut Results<'_, 'r>,
) -> Status {
    // SAFETY: the one valid `int` word of parameter 0; the count is
    // checked, and one word is too few for `ADD`.
    let again: Args<'_, 'r> = unsafe { Args::new(a.words(0), &ADD) };
    r.put_int(again.int(0)).unwrap();
    Status::Done
}

unsafe extern "C" fn short_args(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: as in `add`.
    unsafe { run_native(cx, args, nargs, out, nout, &ADD, short_args_body) }
}

fn panic_message(p: Box<dyn std::any::Any + Send>) -> String {
    p.downcast_ref::<&str>()
        .map(|s| (*s).to_owned())
        .or_else(|| p.downcast_ref::<String>().cloned())
        .unwrap_or_default()
}

/// `run_native` reports a word count that differs from its signature, or a
/// signature over [`MAX_PARAMS`], as the fault `internal` and never builds
/// `Args` from them; `Args::new` and `Results::new`, for code that holds the
/// words itself, panic instead, and inside a body that panic becomes the
/// fault `internal` too.
#[test]
fn word_counts_where_each_check_applies() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);

    // `run_native`: a signature over `MAX_PARAMS` is the fault `internal`,
    // even with as many words as it names, and nothing is written.
    let words = [Word::from_i64(1); MAX_PARAMS + 1];
    let mut out = [Word::from_i64(-9)];
    // SAFETY: valid `int` words; the callee checks the signature.
    let o = unsafe { cx.invoke(too_wide, &words, &mut out, None) };
    assert_eq!(
        fault_of(o),
        (
            FaultKind::Internal,
            "a native function was called with the wrong number of words".into()
        )
    );
    assert_eq!(out[0].as_i64(), -9, "nothing written");
    assert!(cx.channel().is_empty());

    // `Args::new` panics on a word count that differs from the signature,
    // and on a signature over `MAX_PARAMS`.
    let one = [Word::from_i64(1)];
    let short = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: one valid `int` word; the count is checked.
        unsafe { Args::new(&one, &ADD) }.len()
    }));
    assert!(
        panic_message(short.unwrap_err()).contains("argument words do not match the signature"),
        "one word for two `int`s"
    );
    let wide = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: valid `int` words, as many as the signature names.
        unsafe { Args::new(&words, &TOO_WIDE) }.len()
    }));
    assert_eq!(panic_message(wide.unwrap_err()), "too many parameters");

    // `Results::new` panics on a word count that differs from the shape.
    let mut two = [Word::ZERO; 2];
    let short = panic::catch_unwind(AssertUnwindSafe(|| {
        Results::new(&mut two, ResultShape::Value(INT)).is_complete()
    }));
    assert!(
        panic_message(short.unwrap_err()).contains("result words do not match the shape"),
        "two words for an `int`"
    );

    // Inside a body, the panic of `Args::new` is the fault `internal`.
    let mut out = [Word::ZERO];
    // SAFETY: two valid `int` words, as `ADD` names.
    let o = unsafe {
        cx.invoke(
            short_args,
            &[Word::from_i64(1), Word::from_i64(2)],
            &mut out,
            None,
        )
    };
    let (kind, message) = fault_of(o);
    assert_eq!(kind, FaultKind::Internal);
    assert!(
        message.contains("argument words do not match the signature"),
        "{message}"
    );
    assert!(cx.channel().is_empty());
}

// ---------------------------------------------------------------- result type
// D3: the result type a call sets is restored however the call ends.

/// `fn nested() -> str`, run with the result type `str`: inside, a call of
/// `complete` with result type `int` panics (its `out` is too short); the
/// body then allocates its result by the result type it reads, which is
/// `str` again only if the panic restored it.
struct Nested;

impl Native for Nested {
    const SIG: NativeSig<'static> = NativeSig::new(&[], ResultShape::Value(Slot::REF));

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, _: &Args<'_, 'r>, r: &mut Results<'_, 'r>) -> Status {
        let inner = panic::catch_unwind(AssertUnwindSafe(|| {
            cx.complete(
                Completion::Ready(Value::Scalar(Scalar::Int(1))),
                ResultShape::Value(INT),
                Some(DescId::INT),
                &mut [],
            )
        }));
        if inner.is_ok() {
            return cx.fault(FaultKind::Expectation, "`complete` with no room returned");
        }
        let Some(desc) = cx.result_type() else {
            return cx.fault(FaultKind::Expectation, "the result type is gone");
        };
        match NewObj::byte_string(cx, desc, b"restored") {
            Ok(s) => match r.put(s) {
                Ok(()) => Status::Done,
                Err(e) => cx.fault(FaultKind::Expectation, e.to_string()),
            },
            Err(e) => cx.fault(
                FaultKind::Expectation,
                format!("the result type is `{}`: {e}", desc.name()),
            ),
        }
    }
}

#[test]
fn a_panic_through_a_call_restores_the_result_type() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);

    // `complete` panics on a short `out` after it has set its result type.
    let short = panic::catch_unwind(AssertUnwindSafe(|| {
        cx.complete(
            Completion::Ready(Value::Scalar(Scalar::Int(1))),
            ResultShape::Value(INT),
            Some(DescId::INT),
            &mut [],
        )
    }));
    assert!(short.is_err(), "no room for the result");
    assert!(cx.result_type().is_none(), "restored after the panic");
    assert!(cx.channel().is_empty());

    // `invoke` panics on a result type of no descriptor; an entry cannot
    // unwind (it is `extern "C"`), so this is its one panic.
    let mut out = [Word::ZERO];
    let bad = panic::catch_unwind(AssertUnwindSafe(|| {
        // SAFETY: two valid `int` words.
        let o = unsafe {
            cx.invoke(
                add,
                &[Word::from_i64(1), Word::from_i64(2)],
                &mut out,
                Some(DescId(u32::MAX)),
            )
        };
        matches!(o, Outcome::Done)
    }));
    assert!(bad.is_err(), "no descriptor u32::MAX");
    assert!(cx.result_type().is_none());

    // Nested: the panic crosses `complete` inside a native that `invoke`
    // runs with the result type `str`.
    // SAFETY: no argument words, as `Nested::SIG` names.
    let o = unsafe { cx.invoke(entry::<Nested>(), &[], &mut out, Some(DescId::STR)) };
    match o {
        Outcome::Done => {}
        o => panic!("{:?}", fault_of(o)),
    }
    // SAFETY: a `str` result with its count, from the arena.
    let s = unsafe { Owned::from_word(out[0]) }.unwrap();
    assert_eq!(s.val().str(), Some("restored"));
    assert!(cx.result_type().is_none(), "the result type is the call's");
    assert!(cx.channel().is_empty());
}

// ---------------------------------------------------------------- natives
// that handle references: none of their bodies needs `unsafe`.

static GREET: NativeSig<'static> =
    NativeSig::new(&[Param::new(Slot::REF)], ResultShape::Value(Slot::REF));

/// `fn greet(name: str) -> str`: a new string.
fn greet_body<'r>(cx: &mut NativeCx<'_, 'r>, a: &Args<'_, 'r>, r: &mut Results<'_, 'r>) -> Status {
    let name = a.val(0).unwrap().str().unwrap();
    let text = format!("hello, {name}");
    let str_desc = &cx.descs()[DescId::STR];
    let v = NewObj::byte_string(cx, str_desc, text.as_bytes()).unwrap();
    r.put(v).unwrap();
    Status::Done
}

unsafe extern "C" fn greet(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: as in `add`.
    unsafe { run_native(cx, args, nargs, out, nout, &GREET, greet_body) }
}

static PAIR_SIG: NativeSig<'static> = NativeSig::new(
    &[Param::new(Slot::REF), Param::new(INT)],
    ResultShape::Value(Slot::REF),
);

/// `fn pair(name: str, n: int) -> Pair`: a record holding its argument.
fn pair_body<'r>(cx: &mut NativeCx<'_, 'r>, a: &Args<'_, 'r>, r: &mut Results<'_, 'r>) -> Status {
    let desc = cx.result_type().expect("the caller gives the result type");
    let mut p = NewObj::fields(cx, desc).unwrap();
    p.set(0, a.own(0).unwrap()).unwrap();
    p.set_scalar(1, Scalar::Int(a.int(1))).unwrap();
    r.put(p.finish().unwrap()).unwrap();
    Status::Done
}

unsafe extern "C" fn pair(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: as in `add`.
    unsafe { run_native(cx, args, nargs, out, nout, &PAIR_SIG, pair_body) }
}

#[test]
fn reference_arguments_and_results() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let name = NewObj::byte_string(&mut cx, &t[DescId::STR], "Aiko".as_bytes()).unwrap();
    let arg = [name.val().word()];
    let mut out = [Word::ZERO];

    // Without a static result type, a reference cannot be put.
    // SAFETY: one live `str` borrowed for the call.
    let o = unsafe { cx.invoke(greet, &arg, &mut out, None) };
    assert_eq!(fault_of(o).0, FaultKind::Internal);

    // SAFETY: as above.
    let o = unsafe { cx.invoke(greet, &arg, &mut out, Some(DescId::STR)) };
    assert!(matches!(o, Outcome::Done));
    assert!(cx.result_type().is_none(), "the result type is the call's");
    // SAFETY: a `str` result with its count, from the arena.
    let v = unsafe { Owned::from_word(out[0]) }.unwrap();
    assert_eq!(v.val().str(), Some("hello, Aiko"));
    assert_eq!(v.val().count(), 1);
    assert_eq!(name.val().count(), 1, "a borrowed argument keeps its count");
    assert!(format!("{v:?}").contains("str"));

    let args = [name.val().word(), Word::from_i64(3)];
    // SAFETY: a live `str` and an int.
    let o = unsafe { cx.invoke(pair, &args, &mut out, Some(PAIR)) };
    assert!(matches!(o, Outcome::Done));
    // SAFETY: a `Pair` result with its count.
    let p = unsafe { Owned::from_word(out[0]) }.unwrap();
    assert_eq!(p.val().desc().name(), "Pair");
    assert!(
        p.val()
            .field(0)
            .unwrap()
            .as_obj()
            .unwrap()
            .ptr_eq(name.val())
    );
    assert_eq!(name.val().count(), 2, "the record retained its argument");
    let held = p.own_field(0).unwrap();
    assert_eq!(name.val().count(), 3);
    assert!(held.val().ptr_eq(name.val()));
    assert!(p.own_field(1).is_none(), "a scalar field holds no object");

    // A result of the wrong type is a defect of the native.
    // SAFETY: as above.
    let o = unsafe { cx.invoke(pair, &args, &mut out, Some(STRS)) };
    assert_eq!(fault_of(o).0, FaultKind::Internal, "fields of a list type");
    // SAFETY: as above.
    let o = unsafe { cx.invoke(greet, &arg, &mut out, Some(OPTS)) };
    assert_eq!(
        fault_of(o).0,
        FaultKind::Internal,
        "a `str` is not an `Opts`"
    );
}

static LATER: NativeSig<'static> = NativeSig::new(&[Param::new(INT)], ResultShape::Value(INT));
static SHOUT: NativeSig<'static> =
    NativeSig::new(&[Param::new(Slot::REF)], ResultShape::Value(Slot::REF));

unsafe extern "C" fn later(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: as in `add`.
    unsafe {
        run_native(cx, args, nargs, out, nout, &LATER, |cx, a, _| {
            let n = a.int(0);
            cx.wait(Box::pin(async move {
                Completion::Ready(Value::Scalar(Scalar::Int(n * 2)))
            }))
        })
    }
}

/// `fn shout(s: str) -> str` that waits, then uses its argument: it keeps
/// the argument across the wait by owning it.
fn shout_body<'r>(cx: &mut NativeCx<'_, 'r>, a: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
    let s = a.own(0).unwrap();
    cx.wait(Box::pin(async move {
        Completion::Finish(Box::new(
            move |cx: &mut NativeCx<'_, 'r>, r: &mut Results<'_, 'r>| {
                let text = s.val().str().unwrap().to_uppercase();
                let d = &cx.descs()[DescId::STR];
                let v = NewObj::byte_string(cx, d, text.as_bytes()).unwrap();
                r.put(v).unwrap();
                Status::Done
            },
        ))
    }))
}

unsafe extern "C" fn shout(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: as in `add`.
    unsafe { run_native(cx, args, nargs, out, nout, &SHOUT, shout_body) }
}

fn panicking_finish<'r>(_: &mut NativeCx<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
    panic!("late boom")
}

#[test]
fn would_wait_yields_a_future() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let mut out = [Word::ZERO];

    // SAFETY: one int word, one result word.
    let o = unsafe { cx.invoke(later, &[Word::from_i64(21)], &mut out, None) };
    let Outcome::Waiting(mut fut) = o else {
        panic!("expected a future, got {o:?}");
    };
    assert_eq!(
        out[0],
        Word::ZERO,
        "nothing is written before the future ends"
    );
    let c = poll_once(&mut fut);
    let o = cx.complete(c, LATER.result, None, &mut out);
    assert!(matches!(o, Outcome::Done));
    assert_eq!(out[0].as_i64(), 42);

    let word = NewObj::byte_string(&mut cx, &t[DescId::STR], b"quiet").unwrap();
    // SAFETY: one live `str` borrowed for the call, one result word.
    let o = unsafe { cx.invoke(shout, &[word.val().word()], &mut out, Some(DescId::STR)) };
    let Outcome::Waiting(mut fut) = o else {
        panic!("expected a future, got {o:?}");
    };
    assert_eq!(word.val().count(), 2, "the future owns the argument");
    let c = poll_once(&mut fut);
    assert!(matches!(c, Completion::Finish(_)));
    // The task resumes with another context: the result type travels with
    // the completion, not with the context.
    let mut later_host = arena.host(&t);
    let mut fresh = NativeCx::new(&mut later_host);
    let o = fresh.complete(c, SHOUT.result, Some(DescId::STR), &mut out);
    assert!(matches!(o, Outcome::Done));
    // SAFETY: a `str` result from the arena.
    let v = unsafe { Owned::from_word(out[0]) }.unwrap();
    assert_eq!(v.val().str(), Some("QUIET"));

    // A ready value of the wrong type is the fault `internal`.
    let c = Completion::Ready(Value::Obj(word.clone()));
    let o = cx.complete(c, SHOUT.result, Some(OPTS), &mut out);
    assert_eq!(fault_of(o).0, FaultKind::Internal);
    let c = Completion::Ready(Value::Scalar(Scalar::Bool(true)));
    let o = cx.complete(c, LATER.result, None, &mut out);
    assert_eq!(fault_of(o).0, FaultKind::Internal);

    // A panic in the last step becomes the fault `internal`.
    let c = Completion::Finish(Box::new(panicking_finish));
    let o = cx.complete(c, SHOUT.result, Some(DescId::STR), &mut out);
    assert_eq!(fault_of(o), (FaultKind::Internal, "late boom".into()));

    // A `never` function that finishes is a defect.
    let o = cx.complete(
        Completion::Ready(Value::Void),
        ResultShape::Never,
        None,
        &mut [],
    );
    assert_eq!(fault_of(o).0, FaultKind::Internal);
    let o = cx.complete(
        Completion::Ready(Value::Void),
        ResultShape::Void,
        None,
        &mut [],
    );
    assert!(matches!(o, Outcome::Done));
}

static THROW: NativeSig<'static> = NativeSig::new(&[Param::new(Slot::REF)], ResultShape::Void);

/// `fn find(what: str) -> void` that throws `NotFound(what)`.
fn throw_body<'r>(cx: &mut NativeCx<'_, 'r>, a: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
    let d = &cx.descs()[NOT_FOUND];
    let mut e = NewObj::fields(cx, d).unwrap();
    e.set(0, a.own(0).unwrap()).unwrap();
    cx.fail(Failure::Error(e.finish().unwrap()))
}

unsafe extern "C" fn throw_not_found(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: as in `add`.
    unsafe { run_native(cx, args, nargs, out, nout, &THROW, throw_body) }
}

#[test]
fn errors_are_values() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let what = NewObj::byte_string(&mut cx, &t[DescId::STR], b"user 7").unwrap();
    // SAFETY: one live `str` borrowed for the call; no result words.
    let o = unsafe { cx.invoke(throw_not_found, &[what.val().word()], &mut [], None) };
    let Outcome::Failed(Failure::Error(e)) = o else {
        panic!("expected an error, got {o:?}");
    };
    let info = e.val().desc().error().unwrap();
    assert_eq!((info.name, info.status), ("NotFound", 404));
    assert_eq!(
        e.val().field(0).unwrap().as_obj().unwrap().str(),
        Some("user 7")
    );

    // Throwing a value that is not an error is a defect.
    let st = cx.fail(Failure::Error(what.clone()));
    assert_eq!(fault_of(cx.channel().outcome(st)).0, FaultKind::Internal);
}

static APPLY: NativeSig<'static> = NativeSig::new(
    &[Param::new(Slot::REF), Param::new(INT)],
    ResultShape::Value(INT),
);

/// `fn apply(f: (int) -> int, x: int) -> int`, calling back into `f`.
fn apply_body<'r>(cx: &mut NativeCx<'_, 'r>, a: &Args<'_, 'r>, r: &mut Results<'_, 'r>) -> Status {
    match cx.call_fn(a.pass(0), &[a.pass(1)]) {
        Ok(Called::Done(v)) => {
            r.put_value(v).unwrap();
            Status::Done
        }
        Ok(Called::Failed(f)) => cx.fail(f),
        Ok(Called::Waiting(pending)) => cx.wait(Box::pin(async move {
            let resumed = pending.wait().await;
            Completion::Finish(Box::new(
                move |cx: &mut NativeCx<'_, 'r>, r: &mut Results<'_, 'r>| match cx.resume(resumed) {
                    Called::Done(v) => {
                        r.put_value(v).unwrap();
                        Status::Done
                    }
                    Called::Failed(f) => cx.fail(f),
                    Called::Waiting(_) => cx.fault(FaultKind::Internal, "waits twice"),
                },
            ))
        })),
        Err(e) => cx.fault(FaultKind::Internal, e.to_string()),
    }
}

unsafe extern "C" fn apply(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: as in `add`.
    unsafe { run_native(cx, args, nargs, out, nout, &APPLY, apply_body) }
}

fn call_apply<'r>(
    cx: &mut NativeCx<'_, 'r>,
    f: &Owned<'r>,
    x: i64,
    out: &mut [Word],
) -> Outcome<'r> {
    // SAFETY: a live closure borrowed for the call and an int.
    unsafe { cx.invoke(apply, &[f.val().word(), Word::from_i64(x)], out, None) }
}

#[test]
fn natives_call_back_through_the_host() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t).with_call(Box::new(|f, args| {
        assert_eq!(f.closure_function(), Some(9));
        match args[0].as_i64() {
            -1 => TestReply::Failed(Failure::Signal(ryo_rt::abi::SignalKind::Cancel)),
            -2 => TestReply::Waiting(Box::pin(async {
                Completion::Ready(Value::Scalar(Scalar::Int(100)))
            })),
            n => TestReply::Done(Value::Scalar(Scalar::Int(n + 1))),
        }
    }));
    let mut cx = NativeCx::new(&mut host);
    let inc = NewObj::closure(&mut cx, &t[ENV], 9)
        .unwrap()
        .finish()
        .unwrap();
    let mut out = [Word::ZERO];
    assert!(matches!(
        call_apply(&mut cx, &inc, 41, &mut out),
        Outcome::Done
    ));
    assert_eq!(out[0].as_i64(), 42);
    assert!(matches!(
        call_apply(&mut cx, &inc, -1, &mut out),
        Outcome::Failed(Failure::Signal(ryo_rt::abi::SignalKind::Cancel))
    ));
    let Outcome::Waiting(mut fut) = call_apply(&mut cx, &inc, -2, &mut out) else {
        panic!("the callee waits, so the native waits");
    };
    let c = poll_once(&mut fut);
    assert!(matches!(
        cx.complete(c, APPLY.result, None, &mut out),
        Outcome::Done
    ));
    assert_eq!(out[0].as_i64(), 100);

    // Checked arguments: nothing is called when they do not fit.
    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"x").unwrap();
    let f = CallArg::owned(&inc);
    let one = CallArg::scalar(Scalar::Int(1));
    assert!(matches!(
        cx.call_fn(f, &[]),
        Err(WriteError::Arity {
            expected: 1,
            given: 0
        })
    ));
    assert!(matches!(
        cx.call_fn(f, &[CallArg::null()]),
        Err(WriteError::NotNullable)
    ));
    assert!(matches!(
        cx.call_fn(f, &[CallArg::owned(&s)]),
        Err(WriteError::WrongKind)
    ));
    assert!(matches!(
        cx.call_fn(f, &[CallArg::scalar(Scalar::Bool(true))]),
        Err(WriteError::WrongKind)
    ));
    assert!(matches!(
        cx.call_fn(CallArg::owned(&s), &[one]),
        Err(WriteError::WrongType)
    ));
    assert!(matches!(
        cx.call_fn(one, &[one]),
        Err(WriteError::WrongKind)
    ));
    assert!(matches!(
        cx.call_fn(f, &[one]),
        Ok(Called::Done(Value::Scalar(Scalar::Int(2))))
    ));

    // Without a callee, the test host fails the call, and so does `apply`.
    let mut plain = arena.host(&t);
    let mut cx = NativeCx::new(&mut plain);
    // SAFETY: as above.
    let o = unsafe {
        cx.invoke(
            apply,
            &[inc.val().word(), Word::from_i64(1)],
            &mut out,
            None,
        )
    };
    assert_eq!(fault_of(o).0, FaultKind::Internal);
    assert_eq!(t[INC].name(), "(int) -> int");
}

#[test]
fn moved_arguments_are_taken_once() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"mine").unwrap();
    let params = [Param::moved(Slot::REF), Param::new(Slot::REF)];
    let sig = NativeSig::new(&params, ResultShape::Void);
    // One `str`: a count of it is moved as argument 0, and `s`'s own count
    // backs the borrow of argument 1.
    let words = [s.clone().into_word(), s.val().word()];
    // SAFETY: two words of live `str`s of this arena; the moved one gives
    // its count to the callee.
    let a = unsafe { Args::new(&words, &sig) };
    let viewed = panic::catch_unwind(AssertUnwindSafe(|| a.val(0)));
    assert!(
        viewed.is_err(),
        "a moved argument is reached only by `take`"
    );
    let taken = a.take(0).unwrap();
    assert_eq!(taken.val().count(), 2, "taking moves the count");
    let again = panic::catch_unwind(AssertUnwindSafe(|| a.take(0)));
    assert!(again.is_err(), "a count is taken once");
    let borrowed = panic::catch_unwind(AssertUnwindSafe(|| a.take(1)));
    assert!(borrowed.is_err(), "a borrowed argument cannot be taken");
    let kept = a.own(1).unwrap();
    assert_eq!(kept.val().count(), 3);
    assert!(!a.is_null(0));
}

#[test]
fn nullable_scalar_arguments_and_results() {
    let params = [Param::new(DEC_N)];
    let sig = NativeSig::new(&params, ResultShape::Value(DEC_N));
    let one = Decimal::ONE.to_words();
    let present = [one[0], one[1], Word::from_bits(1)];
    let null = [Word::ZERO; 3];
    // SAFETY: three words of a valid `decimal?`.
    let a: Args<'_, '_> = unsafe { Args::new(&present, &sig) };
    assert!(!a.is_null(0));
    assert_eq!(a.decimal(0), Decimal::ONE);
    assert_eq!(a.words(0).len(), 3);
    // SAFETY: as above.
    let a: Args<'_, '_> = unsafe { Args::new(&null, &sig) };
    assert!(a.is_null(0));
    assert!(matches!(a.item(0), Item::Null));
    assert_eq!(a.scalar(0), None);

    let mut out = [Word::from_bits(9); 3];
    let mut r = Results::new(&mut out, sig.result);
    assert!(!r.is_complete());
    r.put_scalar(Scalar::Decimal(Decimal::ONE)).unwrap();
    assert_eq!(r.put_null(), Err(WriteError::AlreadySet));
    assert!(r.is_complete());
    assert_eq!(out, present);

    let mut out = [Word::from_bits(9); 3];
    let mut r = Results::new(&mut out, sig.result);
    r.put_null().unwrap();
    assert_eq!(out, null);

    let mut out = [Word::ZERO];
    let mut r = Results::new(&mut out, ResultShape::Value(INT));
    assert_eq!(r.put_null(), Err(WriteError::NotNullable));
    assert_eq!(r.put_scalar(Scalar::Float(1.0)), Err(WriteError::WrongKind));
    let mut none: [Word; 0] = [];
    let mut r = Results::new(&mut none, ResultShape::Void);
    assert!(r.is_complete());
    assert_eq!(r.put_int(1), Err(WriteError::NoValue));
}

#[test]
fn channels_check_the_status() {
    let mut ch = Channel::new();
    assert_eq!(fault_of(ch.outcome(Status::Failed)).0, FaultKind::Internal);
    assert_eq!(fault_of(ch.outcome(Status::Waiting)).0, FaultKind::Internal);
    ch.fail(Failure::Signal(ryo_rt::abi::SignalKind::Retry));
    assert_eq!(fault_of(ch.outcome(Status::Done)).0, FaultKind::Internal);
    assert!(ch.is_empty());
    let fut: Pin<Box<dyn Future<Output = Completion<'_>>>> =
        Box::pin(async { Completion::Ready(Value::Void) });
    assert_eq!(ch.wait(fut), Status::Waiting);
    assert!(matches!(ch.outcome(Status::Waiting), Outcome::Waiting(_)));
    ch.fail(Failure::Signal(ryo_rt::abi::SignalKind::Cancel));
    assert!(matches!(
        ch.outcome(Status::Failed),
        Outcome::Failed(Failure::Signal(ryo_rt::abi::SignalKind::Cancel))
    ));
}

// ---------------------------------------------------------------- objects

#[test]
fn optional_fields_read_back() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let d = &t[OPTS];
    let (a, c, dd, e, g, h, since) = (0, 1, 2, 3, 4, 5, 6);

    let mut o = NewObj::fields(&mut cx, d).unwrap();
    assert_eq!(
        o.set_scalar(a, Scalar::Float(1.0)),
        Err(WriteError::WrongKind)
    );
    assert_eq!(o.set_null(a), Err(WriteError::NotNullable));
    assert_eq!(o.set_absent(a), Err(WriteError::NotOptional));
    assert_eq!(
        o.set_scalar(99, Scalar::Int(1)),
        Err(WriteError::NoSuchField)
    );
    o.set_scalar(a, Scalar::Int(5)).unwrap();
    o.set_scalar(since, Scalar::Date(Date(19_814))).unwrap();
    o.set_null(dd).unwrap();
    o.set_null(h).unwrap();
    let missing = o.finish();
    assert_eq!(
        missing.unwrap_err(),
        WriteError::MissingRequired { index: e }
    );

    let ints = NewObj::list(&mut cx, &t[INTS], 0)
        .unwrap()
        .finish()
        .unwrap();
    let mut o = NewObj::fields(&mut cx, d).unwrap();
    o.set_scalar(a, Scalar::Int(5)).unwrap();
    o.set_null(dd).unwrap();
    o.set_null(h).unwrap();
    assert_eq!(o.set(e, ints.clone()), Err(WriteError::WrongType));
    assert_eq!(o.set(a, ints), Err(WriteError::WrongKind));
    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"x").unwrap();
    o.set(e, s.clone()).unwrap();
    assert_eq!(o.set(e, s.clone()), Err(WriteError::AlreadySet));
    // A required scalar never set is refused too: its zero is not a value
    // anybody gave.
    assert_eq!(
        o.finish().unwrap_err(),
        WriteError::MissingRequired { index: since }
    );

    let mut o = NewObj::fields(&mut cx, d).unwrap();
    o.set_scalar(a, Scalar::Int(5)).unwrap();
    o.set_null(dd).unwrap();
    o.set_null(h).unwrap();
    o.set(e, s.clone()).unwrap();
    o.set_scalar(since, Scalar::Date(Date(0))).unwrap();
    let v = o.finish().unwrap();
    let v = v.val();

    let present = |i| v.field_present(i).unwrap();
    assert!(present(a) && present(e) && present(since));
    assert!(!present(c), "an optional field starts absent");
    assert!(
        v.field(c).unwrap().is_null(),
        "absent reads as null (§5.4(3))"
    );
    assert!(
        present(dd) && v.field(dd).unwrap().is_null(),
        "present and null"
    );
    assert!(!present(g));
    assert!(present(h) && v.field(h).unwrap().is_null());
    assert_eq!(v.field(a).unwrap().as_scalar(), Some(Scalar::Int(5)));
    assert_eq!(
        v.field(since).unwrap().as_scalar(),
        Some(Scalar::Date(Date(0)))
    );
    assert_eq!(v.field(99).map(|i| i.is_null()), None);
    assert!(v.field(e).unwrap().as_obj().unwrap().ptr_eq(s.val()));
}

#[test]
fn lists_and_byte_strings() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);

    let mut l = NewObj::list(&mut cx, &t[INTS], 2).unwrap();
    l.push_scalar(Scalar::Int(1)).unwrap();
    assert_eq!(l.push_null(), Err(WriteError::NotNullable));
    assert_eq!(
        l.push_scalar(Scalar::Bool(true)),
        Err(WriteError::WrongKind)
    );
    l.push_scalar(Scalar::Int(2)).unwrap();
    assert_eq!(l.push_scalar(Scalar::Int(3)), Err(WriteError::Full));
    let v = l.finish().unwrap();
    let lv = v.val();
    assert_eq!((lv.list_len(), lv.list_cap()), (Some(2), Some(2)));
    assert_eq!(lv.list_get(1).unwrap().as_scalar(), Some(Scalar::Int(2)));
    assert!(lv.list_get(2).is_none());
    assert_eq!(lv.size(), Some(40));
    assert!(lv.bytes().is_none() && lv.str().is_none() && lv.closure_function().is_none());

    let a = NewObj::byte_string(&mut cx, &t[DescId::STR], b"a").unwrap();
    let mut strs = NewObj::list(&mut cx, &t[STRS], 2).unwrap();
    assert_eq!(strs.push(v), Err(WriteError::WrongType));
    strs.push(a.clone()).unwrap();
    let strs = strs.finish().unwrap();
    assert_eq!(a.val().count(), 2);
    let first = strs.own_elem(0).unwrap();
    assert_eq!(first.val().str(), Some("a"));
    assert!(strs.own_elem(1).is_none());

    assert_eq!(
        NewObj::byte_string(&mut cx, &t[DescId::STR], &[0xFF]).unwrap_err(),
        WriteError::NotUtf8
    );
    let b = NewObj::byte_string(&mut cx, &t[DescId::BYTES], &[0xFF, 0]).unwrap();
    assert_eq!(b.val().bytes(), Some(&[0xFF, 0][..]));
    assert_eq!(b.val().str(), None, "bytes are not text");
    let s = NewObj::byte_string(&mut cx, &t[DescId::SECRET], b"pw").unwrap();
    assert_eq!(s.val().str(), None, "a secret is not revealed as text");
    // §6.9(3): one explicit way out, and no other.
    assert_eq!(s.val().bytes(), None, "nor as bytes");
    assert_eq!(s.val().copy_bytes(), None, "nor as a copy of the object");
    assert_eq!(s.val().reveal(), Some("pw"));
    assert_eq!(b.val().reveal(), None, "only a secret is revealed");
    assert_eq!(s.val().size(), Some(24));
    assert_eq!(
        NewObj::byte_string(&mut cx, &t[INTS], b"").unwrap_err(),
        WriteError::WrongBody
    );
    assert!(matches!(
        NewObj::fields(&mut cx, &t[INTS]),
        Err(WriteError::WrongBody)
    ));
    assert!(matches!(
        NewObj::fields(&mut cx, &t[ENV]),
        Err(WriteError::WrongBody)
    ));
    assert!(matches!(
        NewObj::closure(&mut cx, &t[OPTS], 0),
        Err(WriteError::WrongBody)
    ));
    assert!(matches!(
        NewObj::list(&mut cx, &t[OPTS], 0),
        Err(WriteError::WrongBody)
    ));
}

#[test]
fn counts_saturate_and_stick() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"x").unwrap();
    let copies: Vec<Owned<'_>> = (0..3).map(|_| s.clone()).collect();
    assert_eq!(s.val().count(), 4);
    assert!(!s.val().header().is_frozen());
    // What dropping the copies does to the count is not asserted: it gives
    // the counts back once T-RT-02 adds `Owned`'s `Drop`, and no consumer
    // may rely on it being a no-op until then (`Owned`, "Dropping").
    drop(copies);
    assert!(s.val().count() >= 1, "`s` still holds its count");
}

#[test]
#[should_panic(expected = "descriptor of another table")]
fn objects_name_descriptors_of_the_running_table() {
    let t = table();
    let other = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let _ = NewObj::byte_string(&mut cx, &other[DescId::STR], b"x");
}

/// A host whose `call` answers every call with a clone of `answer`.
struct Answering<'r> {
    inner: TestHost<'r>,
    answer: Owned<'r>,
}

// SAFETY: `descs` and `alloc` pass through to `TestHost`, which keeps the
// contract of `Host`. `call` is used only on closures of `() -> str`; it
// writes into `out[0]` (the one result word of that function) the word of
// a live object of the region with a count of its own (a clone of
// `answer`), leaves the channel empty and returns `Status::Done`: every
// word it leaves is a valid reference. The object's type may differ from
// the function's result type, on purpose: that is what the test checks.
unsafe impl<'r> Host<'r> for Answering<'r> {
    fn descs(&self) -> &'r DescTable {
        self.inner.descs()
    }

    fn alloc(&mut self, desc: &'r ryo_rt::desc::TypeDesc, size: usize) -> NonNull<ObjHeader> {
        self.inner.alloc(desc, size)
    }

    unsafe fn call(
        &mut self,
        _function: Val<'_>,
        _args: &[Word],
        out: &mut [Word],
        _channel: &mut Channel<'r>,
    ) -> Status {
        out[0] = self.answer.clone().into_word();
        Status::Done
    }
}

/// `call_fn` checks a reference result against the function's result type
/// before handing it to safe code: a host that answers with an object of
/// another type (here a `bytes` for a `str`) is the fault `internal`.
#[test]
fn call_fn_checks_the_type_of_a_result() {
    let mut b = DescBuilder::new();
    let f = b.add(
        "() -> str",
        Kind::Function {
            params: Box::new([]),
            result: Ret::Value(TyRef::of(DescId::STR)),
        },
    );
    let env = b.add(
        "env",
        Kind::Closure {
            function: f,
            captures: Box::new([]),
        },
    );
    let t = b.build().unwrap();
    let arena = TestArena::new();
    let (bytes, text) = {
        let mut host = arena.host(&t);
        let mut cx = NativeCx::new(&mut host);
        (
            NewObj::byte_string(&mut cx, &t[DescId::BYTES], b"\xFF").unwrap(),
            NewObj::byte_string(&mut cx, &t[DescId::STR], b"ok").unwrap(),
        )
    };
    for (answer, fits) in [(&bytes, false), (&text, true)] {
        let mut host = Answering {
            inner: arena.host(&t),
            answer: answer.clone(),
        };
        let mut cx = NativeCx::new(&mut host);
        let c = NewObj::closure(&mut cx, &t[env], 0)
            .unwrap()
            .finish()
            .unwrap();
        match cx.call_fn(CallArg::owned(&c), &[]) {
            Ok(Called::Done(Value::Obj(o))) if fits => {
                assert!(o.val().ptr_eq(answer.val()));
                assert_eq!(o.val().str(), Some("ok"));
            }
            Ok(Called::Failed(Failure::Fault(e))) if !fits => {
                assert_eq!(e.kind, FaultKind::Internal);
                assert!(e.message.contains("does not accept"), "{}", e.message);
            }
            other => panic!("fits: {fits}: {other:?}"),
        }
    }
    // The refused object never reached safe code, and is still the
    // `bytes` it was.
    assert_eq!(bytes.val().bytes(), Some(&b"\xFF"[..]));
}
