//! The raw side of generic and updating calls: what an entry does with the
//! words it is given, as the interpreter and the native tier call it. The
//! counts are those of the resolved slots; a call that is refused writes no
//! result word, and says what became of its moved arguments.

#![warn(clippy::undocumented_unsafe_blocks)]

use core::future::Future;
use core::pin::pin;
use core::task::{Context, Poll, Waker};

use ryo_rt::abi::{
    Args, CallTypes, Completion, Failure, FaultKind, Native, NativeCx, NativeEntry, NativeFn,
    NativeSig, NewObj, Outcome, Owned, Param, RawStatus, ResultShape, Results, Status, TypeArg,
    Value, ValueOf, run_native, take_updated,
};
use ryo_rt::desc::{DescBuilder, DescId, DescTable, Kind, Ret, TyRef};
use ryo_rt::layout::{Decimal, Scalar, ScalarKind, Slot, Word};
use ryo_rt::rc::make_unique;
use ryo_rt::region::{Region, RegionHost};

const T: TypeArg = TypeArg::new(0);
const INT: Slot = Slot::scalar(ScalarKind::Int);
/// What a result word holds that no call has written.
const UNTOUCHED: Word = Word::from_bits(0xdead_beef);

/// `fn second<T>(a: T, b: T) -> T`, which takes both.
struct Second;

impl Native for Second {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::moved_of(T), Param::moved_of(T)],
        ResultShape::Arg(T),
    );

    fn run<'r>(_: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, out: &mut Results<'_, 'r>) -> Status {
        out.put_value(args.value(1)).unwrap();
        Status::Done
    }
}

/// `fn later<T>(a: T) -> T`, which waits.
struct Later;

impl Native for Later {
    const SIG: NativeSig<'static> = NativeSig::new(&[Param::moved_of(T)], ResultShape::Arg(T));

    fn run<'r>(cx: &mut NativeCx<'_, 'r>, args: &Args<'_, 'r>, _: &mut Results<'_, 'r>) -> Status {
        let v = args.value(0);
        cx.wait(Box::pin(async move { Completion::Ready(v) }))
    }
}

/// `fn pop<T>(var xs: [T]) -> T?`.
struct Pop;

impl Native for Pop {
    const SIG: NativeSig<'static> = NativeSig::new(
        &[Param::receiver()],
        ResultShape::ReceiverAnd(ValueOf::Arg(TypeArg::nullable(0))),
    );

    fn run<'r>(
        cx: &mut NativeCx<'_, 'r>,
        args: &Args<'_, 'r>,
        out: &mut Results<'_, 'r>,
    ) -> Status {
        let mut xs = make_unique(cx, args.take(0).unwrap()).unwrap();
        let v = xs.as_mut().pop(cx).unwrap().unwrap_or(Value::Null);
        out.put_updated(xs.into_owned(), v).unwrap();
        Status::Done
    }
}

struct Table {
    descs: DescTable,
    decimals: DescId,
    strs: DescId,
}

fn table() -> Table {
    let mut b = DescBuilder::new();
    let mut list = |name: &str, elem| {
        b.add(
            name,
            Kind::List {
                elem: TyRef::of(elem),
            },
        )
    };
    let decimals = list("[decimal]", DescId::DECIMAL);
    let strs = list("[str]", DescId::STR);
    Table {
        descs: b.build().unwrap(),
        decimals,
        strs,
    }
}

const fn arg(id: DescId) -> Ret {
    Ret::Value(TyRef::of(id))
}

fn text<'r>(cx: &mut NativeCx<'_, 'r>, s: &str) -> Owned<'r> {
    let descs = cx.descs();
    NewObj::byte_string(cx, &descs[DescId::STR], s.as_bytes()).unwrap()
}

/// The word of a moved reference: one count, which the callee owns.
fn moved(v: Owned<'_>) -> Word {
    Word::from_ptr(v.into_raw().as_ptr())
}

fn words_of(s: Scalar) -> Vec<Word> {
    let mut w = [Word::ZERO; 2];
    s.write_words(&mut w);
    let n = if matches!(s, Scalar::Decimal(_)) {
        2
    } else {
        1
    };
    w[..n].to_vec()
}

fn internal(outcome: Outcome<'_>) -> String {
    match outcome {
        Outcome::Failed(Failure::Fault(f)) if f.kind == FaultKind::Internal => {
            f.message.into_owned()
        }
        other => panic!("{other:?}"),
    }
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

const SECOND: NativeFn = NativeFn::new::<Second>("second");
const LATER: NativeFn = NativeFn::new::<Later>("later");
const POP: NativeFn = NativeFn::new::<Pop>("pop");

#[test]
fn an_entry_goes_by_the_words_of_the_resolved_slots() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    for (id, a, b) in [
        (DescId::INT, Scalar::Int(1), Scalar::Int(-2)),
        (
            DescId::DECIMAL,
            Scalar::Decimal(Decimal::from_int(3)),
            Scalar::Decimal(Decimal::from_int(-4)),
        ),
        (DescId::BOOL, Scalar::Bool(true), Scalar::Bool(false)),
    ] {
        let (a, b) = (words_of(a), words_of(b));
        let args = [&a[..], &b[..]].concat();
        let mut out = vec![UNTOUCHED; b.len()];
        // SAFETY: `args` are two valid values of the type argument, whose
        // slot has the words of `a`.
        let r =
            unsafe { cx.invoke_with(SECOND.entry(), &args, &mut out, CallTypes::new(&[arg(id)])) };
        assert!(matches!(r, Outcome::Done), "{r:?}");
        assert_eq!(out, b);
    }
    let (a, b) = (text(&mut cx, "a"), text(&mut cx, "b"));
    let mut out = [UNTOUCHED];
    // SAFETY: two counts of a `str`, given up here.
    let r = unsafe {
        cx.invoke_with(
            SECOND.entry(),
            &[moved(a), moved(b)],
            &mut out,
            CallTypes::new(&[arg(DescId::STR)]),
        )
    };
    assert!(matches!(r, Outcome::Done), "{r:?}");
    assert_eq!(region.stats().live(), 1, "the first was given back");
    // SAFETY: a finished call's reference result: one count for the caller.
    let v = unsafe { Owned::from_raw(core::ptr::NonNull::new(out[0].as_ptr()).unwrap()) };
    assert_eq!(v.val().str(), Some("b"));
}

#[test]
fn a_wrong_number_of_words_is_refused_and_writes_nothing() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let types = [arg(DescId::DECIMAL)];
    // Two decimals are four words, and the result two: what fits another
    // type argument does not fit this one.
    for (nargs, nout) in [
        (4, 1),
        (4, 3),
        (4, 0),
        (2, 2),
        (3, 2),
        (0, 2),
        (5, 2),
        (2, 1),
    ] {
        let args = vec![Word::ZERO; nargs];
        let mut out = vec![UNTOUCHED; nout];
        // SAFETY: four zero words are two decimals; of any other number the
        // entry reads none.
        let r = unsafe { cx.invoke_with(SECOND.entry(), &args, &mut out, CallTypes::new(&types)) };
        assert!(internal(r).contains("wrong number of words"));
        assert_eq!(out, vec![UNTOUCHED; nout]);
    }

    // Where the arguments are as many as they should be, their moved counts
    // are given back; otherwise no word is read, and they stay until their
    // region ends.
    let types = [arg(DescId::STR)];
    let (a, b) = (text(&mut cx, "a"), text(&mut cx, "b"));
    let kept = [a.clone(), b.clone()];
    let mut out = [UNTOUCHED; 2];
    // SAFETY: two counts of a `str`, given up here.
    let r = unsafe {
        cx.invoke_with(
            SECOND.entry(),
            &[moved(a), moved(b)],
            &mut out,
            CallTypes::new(&types),
        )
    };
    internal(r);
    assert_eq!(kept.each_ref().map(|k| k.val().count()), [1, 1]);
    let one = kept[0].clone();
    // SAFETY: of a wrong number of words the entry reads none.
    let r = unsafe {
        cx.invoke_with(
            SECOND.entry(),
            &[moved(one)],
            &mut out[..1],
            CallTypes::new(&types),
        )
    };
    internal(r);
    assert_eq!(kept[0].val().count(), 2);
    assert_eq!(out, [UNTOUCHED; 2]);
}

#[test]
fn a_missing_type_argument_is_refused_before_a_word_is_read() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let mut out = [UNTOUCHED];
    // Words that are no value of anything: reading one would show.
    let args = [Word::from_bits(1), Word::from_bits(3)];
    // SAFETY: without its type argument the entry reads no word.
    let r = unsafe { cx.invoke_with(SECOND.entry(), &args, &mut out, CallTypes::NONE) };
    assert!(internal(r).contains("type argument 0"));
    // SAFETY: as above.
    let r = unsafe { cx.invoke(SECOND.entry(), &args, &mut out, None) };
    assert!(internal(r).contains("type argument 0"));
    // `void` has no nullable form for the value.
    // SAFETY: as above: the signature does not resolve.
    let r = unsafe {
        cx.invoke_with(
            POP.entry(),
            &args[..1],
            &mut out,
            CallTypes::new(&[Ret::Void]).updating(t.strs, Ret::Void),
        )
    };
    assert!(internal(r).contains("no nullable form"));
    assert_eq!(out, [UNTOUCHED]);
}

#[test]
fn a_result_type_that_is_not_the_type_argument_is_refused() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let (a, b) = (text(&mut cx, "a"), text(&mut cx, "b"));
    let kept = [a.clone(), b.clone()];
    let types = [arg(DescId::STR)];
    let mut out = [UNTOUCHED];
    // SAFETY: two counts of a `str`, given up here.
    let r = unsafe {
        cx.invoke_with(
            SECOND.entry(),
            &[moved(a), moved(b)],
            &mut out,
            CallTypes::new(&types).with_result(DescId::BYTES),
        )
    };
    internal(r);
    assert_eq!(out, [UNTOUCHED]);
    assert_eq!(kept.each_ref().map(|k| k.val().count()), [1, 1]);
}

#[test]
fn a_call_that_waited_is_completed_with_its_types() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let types = [arg(DescId::DECIMAL)];
    let d = Decimal::from_int(42);
    for (types, done) in [
        (&types[..], true),
        (&[][..], false),
        (&[arg(DescId::STR)], false),
    ] {
        let mut out = [UNTOUCHED; 2];
        // SAFETY: a decimal, of the type argument it is called with.
        let r = unsafe {
            cx.invoke_with(
                LATER.entry(),
                &words_of(Scalar::Decimal(d)),
                &mut out,
                CallTypes::new(&[arg(DescId::DECIMAL)]),
            )
        };
        let Outcome::Waiting(f) = r else {
            panic!("{r:?}")
        };
        let ready = block_on(f);
        let r = cx.complete_with(ready, LATER.sig().result, CallTypes::new(types), &mut out);
        if done {
            assert!(matches!(r, Outcome::Done), "{r:?}");
            assert_eq!(out[..], words_of(Scalar::Decimal(d)));
        } else {
            internal(r);
        }
    }
    // Without the types, a shape that names one cannot be read.
    let r = cx.complete(
        Completion::Ready(Value::Scalar(Scalar::Int(1))),
        ResultShape::Arg(T),
        None,
        &mut [Word::ZERO],
    );
    internal(r);
}

#[test]
fn an_updating_call_leaves_receiver_and_value_in_the_words() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    let t_arg = [arg(DescId::DECIMAL)];
    let nullable = Ret::Value(TyRef::nullable(DescId::DECIMAL));
    let types = CallTypes::new(&t_arg).updating(t.decimals, nullable);
    let resolved = POP.sig().resolve(&t_arg, &t.descs).unwrap();
    let sig = resolved.sig();
    assert_eq!((sig.arg_words(), sig.result_words()), (1, 4));
    let mut xs = NewObj::list(&mut cx, &t.descs[t.decimals], 1).unwrap();
    xs.push_scalar(Scalar::Decimal(Decimal::from_int(8)))
        .unwrap();
    let mut xs = xs.finish().unwrap();
    for want in [Some(Decimal::from_int(8)), None] {
        let mut out = [UNTOUCHED; 4];
        // SAFETY: the one count of a list of decimals, given up here.
        let r = unsafe { cx.invoke_with(POP.entry(), &[moved(xs)], &mut out, types) };
        assert!(matches!(r, Outcome::Done), "{r:?}");
        // SAFETY: the words of a finished call of this shape, read once.
        let u = unsafe { take_updated(&t.descs, "pop", sig.result, types, &out) }.unwrap();
        assert_eq!(u.receiver.val().count(), 1);
        assert_eq!(u.receiver.val().list_len(), Some(0));
        match (u.value, want) {
            (Value::Scalar(Scalar::Decimal(d)), Some(w)) => assert_eq!(d, w),
            (Value::Null, None) => {}
            (v, w) => panic!("{v:?}, not {w:?}"),
        }
        xs = u.receiver;
    }

    // Refused: the receiver's count is given back, or, unread, left to the
    // region.
    let kept = xs.clone();
    let mut out = [UNTOUCHED; 4];
    // SAFETY: a count of the list, given up here.
    let r = unsafe { cx.invoke_with(POP.entry(), &[moved(xs)], &mut out[..2], types) };
    internal(r);
    assert_eq!(kept.val().count(), 1);
    // SAFETY: as above.
    let r = unsafe {
        cx.invoke_with(
            POP.entry(),
            &[moved(kept.clone())],
            &mut out,
            CallTypes::new(&t_arg),
        )
    };
    internal(r);
    assert_eq!(kept.val().count(), 1, "types that lack the receiver's");
    assert_eq!(out, [UNTOUCHED; 4]);
}

#[test]
fn words_are_taken_apart_by_the_shape_and_the_types() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    fn list(cx: &mut NativeCx<'_, '_>, id: DescId) -> Word {
        let descs = cx.descs();
        moved(NewObj::list(cx, &descs[id], 0).unwrap().finish().unwrap())
    }
    let str_value = CallTypes::NONE.updating(t.strs, arg(DescId::STR));
    let reference = ResultShape::ReceiverAnd(ValueOf::Slot(Slot::REF));
    // A shape without a receiver, and a wrong number of words, read none.
    for (shape, n) in [(ResultShape::Value(INT), 1), (reference, 1), (reference, 3)] {
        let words = vec![Word::from_bits(1); n];
        // SAFETY: no word is read, by the shape or by their number.
        let r = unsafe { take_updated(&t.descs, "f", shape, str_value, &words) };
        assert_eq!(r.unwrap_err().kind, FaultKind::Internal);
    }
    // A value of another type than the call states, or a receiver of one:
    // every count that was read is given back.
    let wrong = CallTypes::NONE.updating(t.strs, arg(DescId::BYTES));
    let not_list = CallTypes::NONE.updating(DescId::STR, arg(DescId::STR));
    for types in [wrong, not_list] {
        let words = [list(&mut cx, t.strs), moved(text(&mut cx, "v"))];
        // SAFETY: one count each of two live objects, read once.
        let r = unsafe { take_updated(&t.descs, "f", reference, types, &words) };
        assert_eq!(r.unwrap_err().kind, FaultKind::Internal);
        assert_eq!(region.stats().live(), 0);
    }
    // No receiver at all.
    let words = [Word::ZERO, moved(text(&mut cx, "v"))];
    // SAFETY: a null and one count of a live object, read once.
    let r = unsafe { take_updated(&t.descs, "f", reference, str_value, &words) };
    assert_eq!(r.unwrap_err().kind, FaultKind::Internal);
    assert_eq!(region.stats().live(), 0);
}

/// An entry written by hand, by a signature with a type argument.
///
/// # Safety
///
/// As [`NativeEntry`].
unsafe extern "C" fn first(
    cx: *mut NativeCx<'_, '_>,
    args: *const Word,
    nargs: usize,
    out: *mut Word,
    nout: usize,
) -> RawStatus {
    // SAFETY: the caller follows the native calling convention.
    unsafe {
        run_native(cx, args, nargs, out, nout, &FIRST, |cx, args, out| {
            assert_eq!(cx.type_args().len(), 1);
            out.put_value(args.value(0)).unwrap();
            Status::Done
        })
    }
}

static FIRST: NativeSig<'static> =
    NativeSig::new(&[Param::of(T), Param::new(INT)], ResultShape::Arg(T));

#[test]
fn an_entry_written_by_hand_resolves_its_signature_too() {
    let t = table();
    let region = Region::new();
    let mut host = RegionHost::new(&region, &t.descs);
    let mut cx = host.cx();
    // SAFETY: `first` runs through `run_native` with `FIRST`.
    let record = unsafe { NativeFn::from_entry("first", FIRST, first as NativeEntry) };
    assert_eq!(record.symbol(), "first");
    assert_eq!(record.sig().result, ResultShape::Arg(T));
    let s = text(&mut cx, "s");
    let args = [Word::from_ptr(s.val().as_ptr().as_ptr()), Word::from_i64(1)];
    let mut out = [UNTOUCHED];
    // SAFETY: a live `str`, borrowed for the call, and an int.
    let r = unsafe {
        cx.invoke_with(
            record.entry(),
            &args,
            &mut out,
            CallTypes::new(&[arg(DescId::STR)]),
        )
    };
    assert!(matches!(r, Outcome::Done), "{r:?}");
    assert_eq!(out[0].as_ptr(), s.val().as_ptr().as_ptr());
    assert_eq!(s.val().count(), 2, "the result is a count of its own");
    // SAFETY: that count.
    drop(unsafe { Owned::from_raw(core::ptr::NonNull::new(out[0].as_ptr()).unwrap()) });
    assert_eq!(s.val().count(), 1);
    // The signature is the callee's, whatever words the caller believes in.
    // SAFETY: of a wrong number of words the entry reads none.
    let r = unsafe {
        cx.invoke_with(
            record.entry(),
            &args[..1],
            &mut out,
            CallTypes::new(&[arg(DescId::STR)]),
        )
    };
    internal(r);
}
