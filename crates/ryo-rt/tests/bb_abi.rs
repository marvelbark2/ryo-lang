//! Black-box tests of values and the native calling convention of the
//! T-RT-01 contract, written by the case writer from the specification and
//! the plan.
//!
//! Sources: the plan's T-RT-01 entry (the calling convention passes words
//! of slots both ways and ends a call in one of three ways: finished,
//! failed, or suspended on a future); plan ch. 4.5 (slots, presence bits,
//! object headers that hold a count and point at their descriptor, records
//! laid out by the compiler, lists of nullable scalars with a bitmap); §5.4(3) and §7.9 (an optional field may be
//! absent, and a pattern can tell absent from `null`); §6.5 (a `decimal`
//! is a signed 128-bit count of 10⁻¹⁸); §9.1 and §9.3 (errors, faults and
//! signals; the eleven faults by name); §1.4 (255 parameters).
//!
//! Objects are built through the public API and then read back twice: by
//! the typed accessors, and as raw bytes decoded here at the offsets the
//! descriptor's layout gives. The two must agree with what was written.

use std::cell::RefCell;
use std::future::Future;
use std::hint::black_box;
use std::pin::Pin;
use std::ptr::NonNull;
use std::rc::Rc;
use std::task::{Context, Poll, Waker};

use ryo_rt::abi::testing::{TestArena, TestHost, TestReply};
use ryo_rt::abi::{
    CallArg, Called, Channel, Completion, Failure, Fault, FaultKind, Finish, Host, Item,
    MAX_RESULT_WORDS, NativeCx, NativeEntry, NativeFuture, NativeSig, NewObj, Outcome, Owned,
    Param, RawStatus, ResultShape, SignalKind, Status, Val, Value, WriteError, run_native,
};
use ryo_rt::desc::{
    DescBuilder, DescId, DescTable, FieldDecl, IdKey, Kind, Release, Ret, TyRef, TypeDesc,
};
use ryo_rt::layout::{
    AUX_OFFSET, BitLoc, COUNT_OFFSET, DESC_OFFSET, Date, Decimal, Duration, ObjHeader, Repr,
    Scalar, ScalarKind, Slot, Time, Uuid, Word,
};

// ------------------------------------------------------------- helpers

const INT: Slot = Slot::scalar(ScalarKind::Int);
const INT_N: Slot = Slot::new(Repr::Scalar(ScalarKind::Int), true);
const DEC: Slot = Slot::scalar(ScalarKind::Decimal);
const DEC_N: Slot = Slot::new(Repr::Scalar(ScalarKind::Decimal), true);
const BOOL: Slot = Slot::scalar(ScalarKind::Bool);

fn record(fields: Vec<FieldDecl>) -> Kind {
    Kind::Record {
        fields: fields.into(),
        row_of: None,
    }
}

/// The descriptor named `name`.
fn id_of(t: &DescTable, name: &str) -> DescId {
    t.iter()
        .find(|d| d.name() == name)
        .unwrap_or_else(|| panic!("no descriptor {name}"))
        .id()
}

fn days_from_epoch(y: i64, m: usize, d: i64) -> i64 {
    fn leap(y: i64) -> bool {
        (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
    }
    const MONTHS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut days: i64 = (1970..y).map(|y| if leap(y) { 366 } else { 365 }).sum();
    for mm in 1..m {
        days += MONTHS[mm - 1] + i64::from(mm == 2 && leap(y));
    }
    days + d - 1
}

const E18: i128 = 1_000_000_000_000_000_000;

/// The scalar kinds a record field can have, with the descriptor of each,
/// a value and the zero of each (which must not read as `null`).
fn scalar_cases(role: DescId, key: DescId) -> Vec<(&'static str, DescId, Scalar, Scalar)> {
    vec![
        (
            "bool",
            DescId::BOOL,
            Scalar::Bool(true),
            Scalar::Bool(false),
        ),
        ("int", DescId::INT, Scalar::Int(-42), Scalar::Int(0)),
        (
            "float",
            DescId::FLOAT,
            Scalar::Float(2.5),
            Scalar::Float(0.0),
        ),
        (
            "time",
            DescId::TIME,
            Scalar::Time(Time::MAX),
            Scalar::Time(Time(0)),
        ),
        (
            "date",
            DescId::DATE,
            Scalar::Date(Date::MIN),
            Scalar::Date(Date(0)),
        ),
        (
            "duration",
            DescId::DURATION,
            Scalar::Duration(Duration(-5)),
            Scalar::Duration(Duration(0)),
        ),
        ("role", role, Scalar::Enum(2), Scalar::Enum(0)),
        (
            "decimal",
            DescId::DECIMAL,
            Scalar::Decimal(Decimal(-15 * E18 / 10)),
            Scalar::Decimal(Decimal(0)),
        ),
        (
            "key",
            key,
            Scalar::Uuid(Uuid::from_bytes(
                *b"\x01\x93\x2e\x4f\x9a\x00\x70\x00\x80\x00\x00\x00\x00\x00\x00\x2a",
            )),
            Scalar::Uuid(Uuid(0)),
        ),
    ]
}

/// The seven ways a scalar field can be declared and filled.
const SHAPES: [&str; 7] = ["p", "z", "n", "a", "o", "q", "r"];

/// The test table. Natives find their descriptors by name.
fn table() -> DescTable {
    let mut b = DescBuilder::new();
    let role = b.add(
        "Role",
        Kind::PlainEnum {
            cases: ["viewer", "engineer", "admin"]
                .iter()
                .map(|s| Box::<str>::from(*s))
                .collect(),
        },
    );
    let key = b.add(
        "id<Post>",
        Kind::Id {
            table: "Post".into(),
            key: IdKey::Generated,
        },
    );
    // `All`: every scalar kind in every shape, and references likewise.
    //   p: T = v        z: T? = zero    n: T? = null    a?: T absent
    //   o?: T = v       q?: T? = null   r?: T? absent
    let mut all = Vec::new();
    for (k, d, _, _) in scalar_cases(role, key) {
        all.push(FieldDecl::new(format!("p_{k}"), TyRef::of(d)));
        all.push(FieldDecl::new(format!("z_{k}"), TyRef::nullable(d)));
        all.push(FieldDecl::new(format!("n_{k}"), TyRef::nullable(d)));
        all.push(FieldDecl::optional(format!("a_{k}"), TyRef::of(d)));
        all.push(FieldDecl::optional(format!("o_{k}"), TyRef::of(d)));
        all.push(FieldDecl::optional(format!("q_{k}"), TyRef::nullable(d)));
        all.push(FieldDecl::optional(format!("r_{k}"), TyRef::nullable(d)));
    }
    all.push(FieldDecl::new("s", TyRef::of(DescId::STR)));
    all.push(FieldDecl::new("sn", TyRef::nullable(DescId::STR)));
    all.push(FieldDecl::optional("so", TyRef::of(DescId::STR)));
    all.push(FieldDecl::optional("sq", TyRef::nullable(DescId::STR)));
    all.push(FieldDecl::optional("sr", TyRef::nullable(DescId::STR)));
    all.push(FieldDecl::optional("sp", TyRef::nullable(DescId::STR)));
    b.add("All", record(all));

    b.add(
        "NotFound",
        Kind::Error {
            status: 404,
            fields: vec![FieldDecl::new("what", TyRef::of(DescId::STR))].into(),
            default_message: "not found".into(),
        },
    );
    let address = b.add(
        "Address",
        record(vec![
            FieldDecl::new("city", TyRef::of(DescId::STR)),
            FieldDecl::new("zip", TyRef::nullable(DescId::INT)),
        ]),
    );
    let customer = b.add(
        "Customer",
        record(vec![
            FieldDecl::new("name", TyRef::of(DescId::STR)),
            FieldDecl::new("vip", TyRef::of(DescId::BOOL)),
            FieldDecl::new("since", TyRef::of(DescId::DATE)),
            FieldDecl::new("address", TyRef::of(address)),
            FieldDecl::new("credit", TyRef::nullable(DescId::DECIMAL)),
        ]),
    );
    let prices = b.add(
        "[decimal?]",
        Kind::List {
            elem: TyRef::nullable(DescId::DECIMAL),
        },
    );
    let quote = b.add(
        "(int) -> decimal?",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT)].into(),
            result: Ret::Value(TyRef::nullable(DescId::DECIMAL)),
        },
    );
    b.add(
        "env of quote",
        Kind::Closure {
            function: quote,
            captures: vec![
                FieldDecl::new("customer", TyRef::of(customer)),
                FieldDecl::new("prices", TyRef::of(prices)),
            ]
            .into(),
        },
    );
    b.add(
        "env of tagged",
        Kind::Closure {
            function: quote,
            captures: vec![
                FieldDecl::new("k", TyRef::nullable(DescId::INT)),
                FieldDecl::new("d", TyRef::nullable(DescId::DECIMAL)),
                FieldDecl::new("b", TyRef::nullable(DescId::BOOL)),
            ]
            .into(),
        },
    );
    let inc = b.add(
        "(int) -> int",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT)].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    b.add(
        "env of inc",
        Kind::Closure {
            function: inc,
            captures: Box::new([]),
        },
    );
    let wide = b.add(
        "(int × 255) -> int",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT); 255].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    b.add(
        "env of sum",
        Kind::Closure {
            function: wide,
            captures: Box::new([]),
        },
    );
    b.add(
        "[int]",
        Kind::List {
            elem: TyRef::of(DescId::INT),
        },
    );
    b.add(
        "[str?]",
        Kind::List {
            elem: TyRef::nullable(DescId::STR),
        },
    );
    b.add(
        "[bool?]",
        Kind::List {
            elem: TyRef::nullable(DescId::BOOL),
        },
    );
    let letters = ["a", "b", "c", "d", "e", "f", "g", "h"];
    b.add(
        "Eight",
        record(
            letters
                .iter()
                .map(|n| FieldDecl::new(*n, TyRef::of(DescId::INT)))
                .collect(),
        ),
    );
    b.add(
        "EightN",
        record(
            letters
                .iter()
                .map(|n| FieldDecl::new(*n, TyRef::nullable(DescId::INT)))
                .collect(),
        ),
    );
    let mixed = [
        DescId::BOOL,
        DescId::INT,
        DescId::FLOAT,
        DescId::TIME,
        DescId::DATE,
        DescId::DURATION,
        role,
        DescId::INT,
    ];
    b.add(
        "EightMixed",
        record(
            letters
                .iter()
                .zip(mixed)
                .enumerate()
                .map(|(i, (n, d))| {
                    if i % 2 == 0 {
                        FieldDecl::new(*n, TyRef::nullable(d))
                    } else {
                        FieldDecl::optional(*n, TyRef::of(d))
                    }
                })
                .collect(),
        ),
    );
    b.build().expect("the test table builds")
}

/// A host that records the size of every allocation, over a `TestHost`.
struct Recording<'r> {
    inner: TestHost<'r>,
    sizes: Rc<RefCell<Vec<usize>>>,
}

// SAFETY: every method passes through to `TestHost`, which keeps the
// contract of `Host`; recording a size changes nothing it promises.
unsafe impl<'r> Host<'r> for Recording<'r> {
    fn descs(&self) -> &'r DescTable {
        self.inner.descs()
    }

    fn alloc(&mut self, desc: &'r TypeDesc, size: usize) -> NonNull<ObjHeader> {
        self.sizes.borrow_mut().push(size);
        self.inner.alloc(desc, size)
    }

    unsafe fn call(
        &mut self,
        function: Val<'_>,
        args: &[Word],
        out: &mut [Word],
        channel: &mut Channel<'r>,
    ) -> Status {
        // SAFETY: the caller's obligation is passed on unchanged.
        unsafe { self.inner.call(function, args, out, channel) }
    }
}

/// `n` little-endian bytes at `off`, zero-extended.
fn le(bytes: &[u8], off: usize, n: usize) -> u128 {
    let mut b = [0u8; 16];
    b[..n].copy_from_slice(&bytes[off..off + n]);
    u128::from_le_bytes(b)
}

/// The same, sign-extended from `n` bytes.
fn le_signed(bytes: &[u8], off: usize, n: usize) -> i128 {
    let shift = 128 - 8 * n as u32;
    ((le(bytes, off, n) << shift) as i128) >> shift
}

/// Checks that the stored bytes of a scalar field are its value: integers
/// and counts as themselves (sign-extended from their width), a `float` as
/// its bits, a `decimal` as its signed 128-bit count of 10⁻¹⁸ (§6.5(1)), a
/// generated id as its 128-bit number.
fn check_scalar_bytes(what: &str, bytes: &[u8], off: usize, slot: Slot, v: Scalar) {
    let n = slot.storage().size() as usize;
    match v {
        Scalar::Bool(b) => assert_eq!(le(bytes, off, n), u128::from(b), "{what}"),
        Scalar::Int(i) => assert_eq!(le_signed(bytes, off, n), i128::from(i), "{what}"),
        Scalar::Float(f) => {
            assert_eq!(n, 8, "{what}: binary64");
            assert_eq!(le(bytes, off, 8) as u64, f.to_bits(), "{what}");
        }
        Scalar::Time(t) => assert_eq!(le_signed(bytes, off, n), i128::from(t.0), "{what}"),
        Scalar::Date(d) => assert_eq!(le_signed(bytes, off, n), i128::from(d.0), "{what}"),
        Scalar::Duration(d) => assert_eq!(le_signed(bytes, off, n), i128::from(d.0), "{what}"),
        Scalar::Enum(i) => assert_eq!(le(bytes, off, n), u128::from(i), "{what}"),
        Scalar::Decimal(d) => {
            assert_eq!(n, 16, "{what}: 128 bits");
            assert_eq!(le_signed(bytes, off, 16), d.0, "{what}");
        }
        Scalar::Uuid(u) => {
            assert_eq!(n, 16, "{what}: 128 bits");
            assert_eq!(le(bytes, off, 16), u.0, "{what}");
        }
    }
}

fn read_bit(bytes: &[u8], loc: BitLoc) -> bool {
    match loc {
        BitLoc::Aux { bit } => (le(bytes, AUX_OFFSET, 4) >> bit) & 1 == 1,
        BitLoc::Word { offset, bit } => (le(bytes, offset as usize, 8) >> bit) & 1 == 1,
    }
}

fn addr(v: Val<'_>) -> u128 {
    v.as_ptr().as_ptr() as usize as u128
}

/// Checks the header of an object: its count, and a pointer to the
/// descriptor `desc` (plan ch. 4.5).
fn check_header(what: &str, bytes: &[u8], v: Val<'_>, desc: &TypeDesc) {
    assert!(std::ptr::eq(v.desc(), desc), "{what}: names its descriptor");
    assert_eq!(
        le(bytes, DESC_OFFSET, 8),
        desc as *const TypeDesc as usize as u128,
        "{what}: the header holds the descriptor's address"
    );
    assert_eq!(
        le(bytes, COUNT_OFFSET, 4),
        u128::from(v.count()),
        "{what}: the header holds the count"
    );
}

/// A future that is pending once before it is ready.
#[derive(Default)]
struct YieldOnce(bool);

impl Future for YieldOnce {
    type Output = ();
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<()> {
        if self.0 {
            Poll::Ready(())
        } else {
            self.0 = true;
            cx.waker().wake_by_ref();
            Poll::Pending
        }
    }
}

/// Polls a native's future to its end; returns what it yields and how many
/// times it was pending.
fn block_on<'r>(mut f: NativeFuture<'r>) -> (Completion<'r>, usize) {
    let mut cx = Context::from_waker(Waker::noop());
    let mut pending = 0;
    loop {
        match f.as_mut().poll(&mut cx) {
            Poll::Ready(c) => return (c, pending),
            Poll::Pending => pending += 1,
        }
    }
}

fn fault_of(o: Outcome<'_>) -> Fault {
    match o {
        Outcome::Failed(Failure::Fault(f)) => f,
        o => panic!("expected a fault, got {o:?}"),
    }
}

/// A native entry from a signature and a body, through `run_native`.
macro_rules! native {
    ($name:ident, $sig:ident, $body:expr) => {
        unsafe extern "C" fn $name(
            cx: *mut NativeCx<'_, '_>,
            args: *const Word,
            nargs: usize,
            out: *mut Word,
            nout: usize,
        ) -> RawStatus {
            // SAFETY: callers follow the native calling convention.
            unsafe { run_native(cx, args, nargs, out, nout, &$sig, $body) }
        }
    };
}

// ------------------------------------------------------------- natives

/// `fn pick(d: decimal?, s: str?, n: int, b: bool) -> decimal?`: `d` if
/// `b`, else `null`; faults unless `n` is the length of `s` (or −1 for a
/// null `s`).
static PICK: NativeSig<'static> = NativeSig::new(
    &[
        Param::new(DEC_N),
        Param::new(Slot::NULLABLE_REF),
        Param::new(INT),
        Param::new(BOOL),
    ],
    ResultShape::Value(DEC_N),
);
native!(pick, PICK, |cx, a, r| {
    let len = a.val(1).map_or(-1, |s| s.str().unwrap().len() as i64);
    if len != a.int(2) {
        return cx.fault(FaultKind::Internal, format!("s has length {len}"));
    }
    if a.bool(3) && !a.is_null(0) {
        r.put_decimal(a.decimal(0)).unwrap();
    } else {
        r.put_null().unwrap();
    }
    Status::Done
});

/// `fn nothing() -> void`.
static NOTHING: NativeSig<'static> = NativeSig::new(&[], ResultShape::Void);
native!(nothing, NOTHING, |_, _, _| Status::Done);

/// `fn smallest() -> decimal`.
static SMALLEST: NativeSig<'static> = NativeSig::new(&[], ResultShape::Value(DEC));
native!(smallest, SMALLEST, |_, _, r| {
    r.put_decimal(Decimal::MIN).unwrap();
    Status::Done
});

/// `fn maybe(n: int) -> int?`: `null` for a negative `n`.
static MAYBE: NativeSig<'static> = NativeSig::new(&[Param::new(INT)], ResultShape::Value(INT_N));
native!(maybe, MAYBE, |_, a, r| {
    let n = a.int(0);
    if n < 0 { r.put_null() } else { r.put_int(n) }.unwrap();
    Status::Done
});

/// `fn show(n: int) -> str?`: `null` for a negative `n`, else its digits.
static SHOW: NativeSig<'static> =
    NativeSig::new(&[Param::new(INT)], ResultShape::Value(Slot::NULLABLE_REF));
native!(show, SHOW, |cx, a, r| {
    let n = a.int(0);
    if n < 0 {
        r.put_null().unwrap();
    } else {
        let d = &cx.descs()[DescId::STR];
        let s = NewObj::byte_string(cx, d, n.to_string().as_bytes()).unwrap();
        r.put(s).unwrap();
    }
    Status::Done
});

/// `fn keep(s: str) -> str`: the argument itself, retained.
static KEEP: NativeSig<'static> =
    NativeSig::new(&[Param::new(Slot::REF)], ResultShape::Value(Slot::REF));
native!(keep, KEEP, |_, a, r| {
    r.put(a.own(0).unwrap()).unwrap();
    Status::Done
});

/// `fn find(what: str) -> void`: throws `NotFound(what)`.
static FIND: NativeSig<'static> = NativeSig::new(&[Param::new(Slot::REF)], ResultShape::Void);
native!(find, FIND, |cx, a, _| {
    let d = &cx.descs()[id_of(cx.descs(), "NotFound")];
    let mut e = NewObj::fields(cx, d).unwrap();
    e.set(0, a.own(0).unwrap()).unwrap();
    let e = e.finish().unwrap();
    cx.fail(Failure::Error(e))
});

/// `fn fault(i: int) -> int`: the `i`-th fault of §9.3(2).
static FAULT: NativeSig<'static> = NativeSig::new(&[Param::new(INT)], ResultShape::Value(INT));
native!(fault, FAULT, |cx, a, _| {
    let i = a.int(0) as usize;
    cx.fault(FaultKind::ALL[i], format!("fault {i}"))
});

/// `fn stop(i: int) -> void`: observes the `i`-th signal of §9.1.
static STOP: NativeSig<'static> = NativeSig::new(&[Param::new(INT)], ResultShape::Void);
native!(stop, STOP, |cx, a, _| {
    let k = [SignalKind::Cancel, SignalKind::Deadline, SignalKind::Retry][a.int(0) as usize];
    cx.fail(Failure::Signal(k))
});

/// `fn later(n: int) -> int`: waits once, then yields `2n`.
static LATER: NativeSig<'static> = NativeSig::new(&[Param::new(INT)], ResultShape::Value(INT));
native!(later, LATER, |cx, a, _| {
    let n = a.int(0);
    cx.wait(Box::pin(async move {
        YieldOnce::default().await;
        Completion::Ready(Value::Scalar(Scalar::Int(2 * n)))
    }))
});

// `fn later_fail(n: int) -> int`: waits once, then fails with `overflow`.
native!(later_fail, LATER, |cx, _, _| {
    cx.wait(Box::pin(async move {
        YieldOnce::default().await;
        Completion::Failed(Failure::Fault(Fault::new(FaultKind::Overflow, "later")))
    }))
});

fn upper<'r>(s: Owned<'r>) -> Finish<'r> {
    Box::new(move |cx, r| {
        let text = s.val().str().unwrap().to_uppercase();
        let d = &cx.descs()[DescId::STR];
        let o = NewObj::byte_string(cx, d, text.as_bytes()).unwrap();
        r.put(o).unwrap();
        Status::Done
    })
}

/// `fn shout(s: str) -> str`: keeps `s` across a wait, then builds the
/// result in a last step run with a context.
static SHOUT: NativeSig<'static> =
    NativeSig::new(&[Param::new(Slot::REF)], ResultShape::Value(Slot::REF));
native!(shout, SHOUT, |cx, a, _| {
    let s = a.own(0).unwrap();
    cx.wait(Box::pin(async move {
        YieldOnce::default().await;
        Completion::Finish(upper(s))
    }))
});

/// `fn boom(n: int) -> int`: panics.
static BOOM: NativeSig<'static> = NativeSig::new(&[Param::new(INT)], ResultShape::Value(INT));
native!(boom, BOOM, |_, a, _| panic!("boom {}", a.int(0)));

/// `fn apply(f: (int) -> int, x: int) -> int`: calls back into Ryo code.
static APPLY: NativeSig<'static> = NativeSig::new(
    &[Param::new(Slot::REF), Param::new(INT)],
    ResultShape::Value(INT),
);
native!(apply, APPLY, |cx, a, r| {
    match cx.call_fn(a.pass(0), &[CallArg::scalar(Scalar::Int(a.int(1)))]) {
        Ok(Called::Done(Value::Scalar(Scalar::Int(v)))) => {
            r.put_int(v).unwrap();
            Status::Done
        }
        Ok(Called::Failed(f)) => cx.fail(f),
        other => cx.fault(FaultKind::Internal, format!("{other:?}")),
    }
});

/// `fn sum(f: (int × 255) -> int) -> int`: calls `f(1, 2, …, 255)`.
static SUM: NativeSig<'static> = NativeSig::new(&[Param::new(Slot::REF)], ResultShape::Value(INT));
native!(sum, SUM, |cx, a, r| {
    let args: Vec<CallArg<'_, '_>> = (1..=255).map(|i| CallArg::scalar(Scalar::Int(i))).collect();
    match cx.call_fn(a.pass(0), &args) {
        Ok(Called::Done(Value::Scalar(Scalar::Int(v)))) => {
            r.put_int(v).unwrap();
            Status::Done
        }
        other => cx.fault(FaultKind::Internal, format!("{other:?}")),
    }
});

/// `fn take(xs: [int]) -> [int]`, the receiver moved: returns the same
/// object with the count it was given.
static TAKE: NativeSig<'static> =
    NativeSig::new(&[Param::moved(Slot::REF)], ResultShape::Value(Slot::REF));
native!(take, TAKE, |_, a, r| {
    r.put(a.take(0).unwrap()).unwrap();
    Status::Done
});

/// The host's answer to a call of a function value: `inc` adds one, `sum`
/// adds its arguments.
fn calling_host<'r>(arena: &'r TestArena, t: &'r DescTable) -> TestHost<'r> {
    arena
        .host(t)
        .with_call(Box::new(|f, args| match f.desc().name() {
            "env of inc" => TestReply::Done(Value::Scalar(Scalar::Int(args[0].as_i64() + 1))),
            "env of sum" => {
                assert_eq!(args.len(), 255, "one word per parameter");
                TestReply::Done(Value::Scalar(Scalar::Int(
                    args.iter().map(|w| w.as_i64()).sum(),
                )))
            }
            other => TestReply::Failed(Failure::Fault(Fault::new(
                FaultKind::Internal,
                format!("cannot call {other}"),
            ))),
        }))
}

// ------------------------------------------------------------- the convention

/// The T-RT-01 entry: a call finishes, fails, or suspends on a future,
/// told by an FFI-safe status; results are slots.
#[test]
fn three_outcomes_and_result_slots() {
    assert!(
        size_of::<Status>() <= size_of::<u64>(),
        "a status fits a register"
    );
    let codes = [
        Status::Done as u32,
        Status::Failed as u32,
        Status::Waiting as u32,
    ];
    assert!(codes[0] != codes[1] && codes[1] != codes[2] && codes[0] != codes[2]);
    let _: NativeEntry = pick; // every native has the one entry shape
    assert_eq!(ResultShape::Void.words(), 0, "void yields nothing");
    assert_eq!(ResultShape::Never.words(), 0, "never yields nothing");
    assert_eq!(ResultShape::Value(INT).words(), 1);
    assert_eq!(ResultShape::Value(INT_N).words(), 2);
    assert_eq!(ResultShape::Value(DEC).words(), 2);
    assert_eq!(ResultShape::Value(DEC_N).words(), 3);
    assert_eq!(ResultShape::Value(Slot::REF).words(), 1);
    assert_eq!(ResultShape::Value(Slot::NULLABLE_REF).words(), 1);
    assert!(
        black_box(MAX_RESULT_WORDS) >= 3,
        "room for a nullable decimal"
    );
    // Arguments: each parameter's slot words, in order.
    assert_eq!(PICK.arg_words(), 3 + 1 + 1 + 1);
    assert_eq!(
        (0..4).map(|i| PICK.arg_offset(i)).collect::<Vec<_>>(),
        vec![0, 3, 4, 5]
    );
    assert_eq!(PICK.result_words(), 3);
}

/// "Arguments and results in slots": a nullable decimal is two words and a
/// presence word, a nullable reference is a pointer or null.
#[test]
fn arguments_and_results_are_slots() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"abc").unwrap();
    let d = Decimal(15 * E18 / 10);
    let [lo, hi] = d.to_words();
    let one = Word::from_bits(1);

    let mut out = [Word::from_bits(0xDEAD); 3];
    // SAFETY: the words follow PICK: a present decimal (two words and a
    // presence word), a live `str`, an int and a bool; three result words.
    let o = unsafe {
        cx.invoke(
            pick,
            &[
                lo,
                hi,
                one,
                s.val().word(),
                Word::from_i64(3),
                Word::from_bool(true),
            ],
            &mut out,
            None,
        )
    };
    assert!(matches!(o, Outcome::Done), "{o:?}");
    assert_eq!([out[0], out[1]], [lo, hi], "a present decimal: low, high");
    assert_ne!(out[2], Word::ZERO, "present: the presence word is set");

    // SAFETY: as above, with a null `str` (the null pointer).
    let o = unsafe {
        cx.invoke(
            pick,
            &[
                lo,
                hi,
                one,
                Word::ZERO,
                Word::from_i64(-1),
                Word::from_bool(false),
            ],
            &mut out,
            None,
        )
    };
    assert!(matches!(o, Outcome::Done), "{o:?}");
    assert_eq!(out[2], Word::ZERO, "null: the presence word is 0");

    // SAFETY: as above, with a null decimal (presence word 0).
    let o = unsafe {
        cx.invoke(
            pick,
            &[
                Word::ZERO,
                Word::ZERO,
                Word::ZERO,
                Word::ZERO,
                Word::from_i64(-1),
                Word::from_bool(true),
            ],
            &mut out,
            None,
        )
    };
    assert!(matches!(o, Outcome::Done), "{o:?}");
    assert_eq!(out[2], Word::ZERO);
}

/// Done, for every shape of result: none, two words, a nullable scalar
/// (present and `null`), and references (a new object, `null`, and a
/// retained argument), each reference carrying one count to the caller.
#[test]
fn done_with_every_result_shape() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);

    // SAFETY: no arguments, no result words.
    let o = unsafe { cx.invoke(nothing, &[], &mut [], None) };
    assert!(matches!(o, Outcome::Done));

    let mut out2 = [Word::ZERO; 2];
    // SAFETY: no arguments, two result words.
    let o = unsafe { cx.invoke(smallest, &[], &mut out2, None) };
    assert!(matches!(o, Outcome::Done));
    assert_eq!(Decimal::from_words(out2[0], out2[1]), Decimal::MIN);
    assert_eq!(
        out2,
        [Word::ZERO, Word::from_bits(1 << 63)],
        "i128::MIN: low, high"
    );

    for (n, want) in [(5, Some(5)), (0, Some(0)), (-1, None)] {
        let mut out = [Word::from_bits(9); 2];
        // SAFETY: one int argument, two result words.
        let o = unsafe { cx.invoke(maybe, &[Word::from_i64(n)], &mut out, None) };
        assert!(matches!(o, Outcome::Done));
        match want {
            Some(v) => {
                assert_eq!(out[0], Word::from_i64(v), "{n}");
                assert_ne!(out[1], Word::ZERO, "{n}: present, even when zero");
            }
            None => assert_eq!(out[1], Word::ZERO, "null"),
        }
    }

    let mut out = [Word::ZERO];
    // SAFETY: one int argument, one result word; the result type is given.
    let o = unsafe { cx.invoke(show, &[Word::from_i64(1234)], &mut out, Some(DescId::STR)) };
    assert!(matches!(o, Outcome::Done));
    // SAFETY: a finished call left a `str` with one count.
    let s = unsafe { Owned::from_word(out[0]) }.expect("not null");
    assert_eq!(s.val().str(), Some("1234"));
    assert_eq!(s.val().count(), 1, "the caller holds the one count");
    // SAFETY: as above.
    let o = unsafe { cx.invoke(show, &[Word::from_i64(-1)], &mut out, Some(DescId::STR)) };
    assert!(matches!(o, Outcome::Done));
    assert!(
        out[0].as_ptr().is_null(),
        "a null reference is the null pointer"
    );

    // SAFETY: one live `str` borrowed for the call, one result word.
    let o = unsafe { cx.invoke(keep, &[s.val().word()], &mut out, Some(DescId::STR)) };
    assert!(matches!(o, Outcome::Done));
    assert_eq!(out[0], s.val().word(), "the same object");
    assert_eq!(s.val().count(), 2, "the result carries a count of its own");
}

/// "An error ... result": an error value, carried with its count; its
/// descriptor says it is an error, with its `name` and `status` (§5.7).
#[test]
fn failed_with_an_error_value() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let what = NewObj::byte_string(&mut cx, &t[DescId::STR], b"order 7").unwrap();
    // SAFETY: one live `str` borrowed for the call; no result words.
    let o = unsafe { cx.invoke(find, &[what.val().word()], &mut [], None) };
    let Outcome::Failed(Failure::Error(e)) = o else {
        panic!("expected an error, got {o:?}");
    };
    let info = e.val().desc().error().expect("an error type");
    assert_eq!((info.name, info.status), ("NotFound", 404));
    let field = e.val().field(0).unwrap().as_obj().unwrap();
    assert!(field.ptr_eq(what.val()), "the error holds the argument");
    assert_eq!(what.val().count(), 2, "the error owns a count of it");
    assert!(cx.channel().is_empty(), "the outcome took the failure");
}

/// "A ... fault result": every fault of §9.3(2), by name.
#[test]
fn failed_with_every_fault_of_9_3() {
    let names = [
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
        "internal",
    ];
    assert_eq!(
        FaultKind::ALL.len(),
        names.len(),
        "§9.3(2) names eleven faults"
    );
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    for (i, name) in names.iter().enumerate() {
        let mut out = [Word::ZERO];
        // SAFETY: one int argument, one result word.
        let o = unsafe { cx.invoke(fault, &[Word::from_i64(i as i64)], &mut out, None) };
        let f = fault_of(o);
        assert_eq!(f.kind.name(), *name);
        assert_eq!(f.message, format!("fault {i}"));
    }
}

/// §9.1: the third kind of failure, a signal (cancellation, the turn's
/// deadline, a transaction retry), travels the same way.
#[test]
fn failed_with_every_signal_of_9_1() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    for (i, k) in [SignalKind::Cancel, SignalKind::Deadline, SignalKind::Retry]
        .into_iter()
        .enumerate()
    {
        // SAFETY: one int argument, no result words.
        let o = unsafe { cx.invoke(stop, &[Word::from_i64(i as i64)], &mut [], None) };
        assert!(
            matches!(o, Outcome::Failed(Failure::Signal(s)) if s == k),
            "{k:?}"
        );
    }
}

/// A call that suspends hands its caller a future; when the future is
/// done, its completion is a value, a failure, or a last step run with a
/// context. Values kept across the wait are counts.
#[test]
fn would_wait_carries_a_future() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let mut out = [Word::ZERO];

    // SAFETY: one int argument, one result word.
    let o = unsafe { cx.invoke(later, &[Word::from_i64(21)], &mut out, None) };
    let Outcome::Waiting(fut) = o else {
        panic!("expected a future, got {o:?}")
    };
    let (c, pending) = block_on(fut);
    assert_eq!(pending, 1, "a real future: pending, then ready");
    let o = cx.complete(c, LATER.result, None, &mut out);
    assert!(matches!(o, Outcome::Done), "{o:?}");
    assert_eq!(out[0].as_i64(), 42);

    // SAFETY: as above.
    let o = unsafe { cx.invoke(later_fail, &[Word::from_i64(1)], &mut out, None) };
    let Outcome::Waiting(fut) = o else {
        panic!("expected a future, got {o:?}")
    };
    let (c, _) = block_on(fut);
    let o = cx.complete(c, LATER.result, None, &mut out);
    assert_eq!(fault_of(o).kind, FaultKind::Overflow);

    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"quiet").unwrap();
    // SAFETY: one live `str` borrowed for the call, one result word.
    let o = unsafe { cx.invoke(shout, &[s.val().word()], &mut out, Some(DescId::STR)) };
    let Outcome::Waiting(fut) = o else {
        panic!("expected a future, got {o:?}")
    };
    assert_eq!(
        s.val().count(),
        2,
        "the future holds a count of the argument"
    );
    let (c, pending) = block_on(fut);
    assert_eq!(pending, 1);
    assert!(matches!(c, Completion::Finish(_)));
    let o = cx.complete(c, SHOUT.result, Some(DescId::STR), &mut out);
    assert!(matches!(o, Outcome::Done), "{o:?}");
    // SAFETY: a finished call left a `str` with one count.
    let r = unsafe { Owned::from_word(out[0]) }.unwrap();
    assert_eq!(r.val().str(), Some("QUIET"));

    // A ready reference value is written with its count.
    let c = Completion::Ready(Value::Obj(s.clone()));
    let o = cx.complete(c, SHOUT.result, Some(DescId::STR), &mut out);
    assert!(matches!(o, Outcome::Done));
    assert_eq!(out[0], s.val().word());
}

/// A native must not unwind through its `extern "C"` entry: a panic
/// becomes the fault `internal` (§9.3(2)), and the caller goes on.
#[test]
fn a_panic_becomes_the_fault_internal() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let mut out = [Word::ZERO];
    // SAFETY: one int argument, one result word.
    let o = unsafe { cx.invoke(boom, &[Word::from_i64(7)], &mut out, None) };
    let f = fault_of(o);
    assert_eq!(f.kind, FaultKind::Internal);
    // SAFETY: as above.
    let o = unsafe { cx.invoke(later, &[Word::from_i64(1)], &mut out, None) };
    assert!(matches!(o, Outcome::Waiting(_)), "the context still works");
}

/// Natives call function values back through the same convention; a
/// function of 255 parameters (§1.4) can be called.
#[test]
fn natives_call_function_values() {
    let t = table();
    let arena = TestArena::new();
    let mut host = calling_host(&arena, &t);
    let mut cx = NativeCx::new(&mut host);
    let inc = NewObj::closure(&mut cx, &t[id_of(&t, "env of inc")], 3)
        .unwrap()
        .finish()
        .unwrap();
    let mut out = [Word::ZERO];
    // SAFETY: a live closure borrowed for the call and an int; one result
    // word.
    let o = unsafe {
        cx.invoke(
            apply,
            &[inc.val().word(), Word::from_i64(41)],
            &mut out,
            None,
        )
    };
    assert!(matches!(o, Outcome::Done), "{o:?}");
    assert_eq!(out[0].as_i64(), 42);

    let wide = NewObj::closure(&mut cx, &t[id_of(&t, "env of sum")], 4)
        .unwrap()
        .finish()
        .unwrap();
    // SAFETY: a live closure borrowed for the call; one result word.
    let o = unsafe { cx.invoke(sum, &[wide.val().word()], &mut out, None) };
    assert!(matches!(o, Outcome::Done), "{o:?}");
    assert_eq!(out[0].as_i64(), 255 * 256 / 2, "f(1, 2, …, 255)");

    // Calls checked against the function's type: the wrong number of
    // arguments, or a value that is not a function, call nothing.
    assert!(matches!(
        cx.call_fn(CallArg::owned(&inc), &[]),
        Err(WriteError::Arity {
            expected: 1,
            given: 0
        })
    ));
    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"f").unwrap();
    assert!(
        cx.call_fn(CallArg::owned(&s), &[CallArg::scalar(Scalar::Int(1))])
            .is_err()
    );
    assert!(
        cx.call_fn(CallArg::owned(&inc), &[CallArg::scalar(Scalar::Bool(true))])
            .is_err(),
        "a bool for an int parameter"
    );
}

/// A moved argument (the receiver of an updating method, §6.2(3)) gives
/// its count to the callee: no increment, and the same object back.
#[test]
fn moved_arguments_give_their_count() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let ints = id_of(&t, "[int]");
    let mut xs = NewObj::list(&mut cx, &t[ints], 2).unwrap();
    xs.push_scalar(Scalar::Int(1)).unwrap();
    let xs = xs.finish().unwrap();
    assert_eq!(xs.val().count(), 1);
    let w = xs.into_word();
    let mut out = [Word::ZERO];
    // SAFETY: the one count of a live `[int]` is given to the callee; one
    // result word.
    let o = unsafe { cx.invoke(take, &[w], &mut out, Some(ints)) };
    assert!(matches!(o, Outcome::Done), "{o:?}");
    assert_eq!(out[0], w, "the same object");
    // SAFETY: the result carries the one count.
    let back = unsafe { Owned::from_word(out[0]) }.unwrap();
    assert_eq!(
        back.val().count(),
        1,
        "unique: an update may happen in place"
    );
}

// ------------------------------------------------------------- objects

/// A record holding every scalar kind in every shape, and references
/// likewise, read back through the accessors and as raw bytes at the
/// offsets of its descriptor's layout. In particular a nullable scalar
/// holding zero is not `null` (plan ch. 4.5: a presence bit), and an
/// optional nullable field that is present and `null` is not absent
/// (§5.4(3); §7.9 `{ f }` tests presence).
#[test]
fn objects_are_laid_out_as_their_descriptors_say() {
    let t = table();
    let arena = TestArena::new();
    let sizes = Rc::new(RefCell::new(Vec::new()));
    let mut host = Recording {
        inner: arena.host(&t),
        sizes: sizes.clone(),
    };
    let mut cx = NativeCx::new(&mut host);
    let all = &t[id_of(&t, "All")];
    let cases = scalar_cases(id_of(&t, "Role"), id_of(&t, "id<Post>"));
    let text = NewObj::byte_string(&mut cx, &t[DescId::STR], b"text").unwrap();
    let x = NewObj::byte_string(&mut cx, &t[DescId::STR], b"x").unwrap();

    let mut o = NewObj::fields(&mut cx, all).unwrap();
    let idx = |name: &str| all.field_index(name).unwrap();
    for (k, _, v, zero) in &cases {
        o.set_scalar(idx(&format!("p_{k}")), *v).unwrap();
        o.set_scalar(idx(&format!("z_{k}")), *zero).unwrap();
        o.set_null(idx(&format!("n_{k}"))).unwrap();
        o.set_absent(idx(&format!("a_{k}"))).unwrap();
        o.set_scalar(idx(&format!("o_{k}")), *v).unwrap();
        o.set_null(idx(&format!("q_{k}"))).unwrap();
        o.set_absent(idx(&format!("r_{k}"))).unwrap();
    }
    o.set(idx("s"), text.clone()).unwrap();
    o.set_null(idx("sn")).unwrap();
    o.set_absent(idx("so")).unwrap();
    o.set_null(idx("sq")).unwrap();
    o.set_absent(idx("sr")).unwrap();
    o.set(idx("sp"), x.clone()).unwrap();
    let obj = o.finish().unwrap();
    let v = obj.val();

    let layout = all.fields_layout().unwrap();
    assert_eq!(v.size(), Some(layout.size() as usize));
    assert_eq!(
        *sizes.borrow().last().unwrap(),
        layout.size() as usize,
        "allocated as laid out"
    );
    let bytes = v.copy_bytes().unwrap();
    assert_eq!(bytes.len(), layout.size() as usize);
    check_header("All", &bytes, v, all);
    assert_eq!(v.count(), 1, "a new object has one owner");

    for (k, _, val, zero) in &cases {
        // (shape, expected value, expected present)
        let expect = [
            ("p", Some(*val), true),
            ("z", Some(*zero), true),
            ("n", None, true),
            ("a", None, false),
            ("o", Some(*val), true),
            ("q", None, true),
            ("r", None, false),
        ];
        for (shape, want, present) in expect {
            let name = format!("{shape}_{k}");
            let i = idx(&name);
            let f = layout.field(i).unwrap();
            let item = v.field(i).unwrap();
            assert_eq!(v.field_present(i), Some(present), "{name}: present");
            match want {
                Some(s) => {
                    assert_eq!(item.as_scalar(), Some(s), "{name}");
                    check_scalar_bytes(&name, &bytes, f.offset as usize, f.slot, s);
                    if let Some(bit) = f.value_bit {
                        assert!(read_bit(&bytes, bit), "{name}: its presence bit is set");
                    }
                }
                None => {
                    assert!(item.is_null(), "{name} reads as null, got {item:?}");
                    let bit = f
                        .value_bit
                        .expect("a scalar that may lack a value has a bit");
                    assert!(!read_bit(&bytes, bit), "{name}: its presence bit is clear");
                }
            }
            if let Some(bit) = f.present_bit {
                assert_eq!(read_bit(&bytes, bit), present, "{name}: present bit");
            }
        }
    }
    assert!(SHAPES.len() == 7);

    let refs = [
        ("s", Some(text.val()), true),
        ("sn", None, true),
        ("so", None, false),
        ("sq", None, true),
        ("sr", None, false),
        ("sp", Some(x.val()), true),
    ];
    for (name, want, present) in refs {
        let i = idx(name);
        let f = layout.field(i).unwrap();
        assert_eq!(v.field_present(i), Some(present), "{name}: present");
        let raw = le(&bytes, f.offset as usize, 8);
        match want {
            Some(o) => {
                assert!(v.field(i).unwrap().as_obj().unwrap().ptr_eq(o), "{name}");
                assert_eq!(raw, addr(o), "{name}: the field holds the object's address");
            }
            None => {
                assert!(v.field(i).unwrap().is_null(), "{name}");
                assert_eq!(raw, 0, "{name}: null is the null pointer");
            }
        }
    }
    assert_eq!(text.val().count(), 2, "the record owns a count of `s`");
}

/// The first case of the T-RT-01 walk-through, `[decimal?]`: elements at
/// their width, each `decimal` its 128-bit count; `null` is a clear bit of
/// a validity bitmap, and `0` is not `null`. Lists of nullable references
/// hold null pointers; lists of nullable bools keep a bitmap too.
#[test]
fn a_list_of_nullable_decimals() {
    let t = table();
    let arena = TestArena::new();
    let sizes = Rc::new(RefCell::new(Vec::new()));
    let mut host = Recording {
        inner: arena.host(&t),
        sizes: sizes.clone(),
    };
    let mut cx = NativeCx::new(&mut host);
    let ty = &t[id_of(&t, "[decimal?]")];
    let values = [
        Some(Decimal(15 * E18 / 10)),
        None,
        Some(Decimal(-2 * E18)),
        Some(Decimal(0)),
        Some(Decimal::MAX),
    ];
    let mut l = NewObj::list(&mut cx, ty, 8).unwrap();
    for v in values {
        match v {
            Some(d) => l.push_scalar(Scalar::Decimal(d)).unwrap(),
            None => l.push_null().unwrap(),
        }
    }
    let list = l.finish().unwrap();
    let v = list.val();
    assert_eq!(v.list_len(), Some(values.len()));
    assert_eq!(v.list_cap(), Some(8));
    let ryo_rt::desc::Body::List(layout) = ty.body() else {
        panic!("a list body")
    };
    assert!(layout.has_bitmap(), "nullable decimals keep a bitmap");
    assert_eq!(*sizes.borrow().last().unwrap(), layout.size(8).unwrap());
    let bytes = v.copy_bytes().unwrap();
    assert_eq!(bytes.len(), layout.size(8).unwrap());
    check_header("[decimal?]", &bytes, v, ty);
    for (i, want) in values.iter().enumerate() {
        let (off, bit) = layout.bit_of(8, i);
        let set = (le(&bytes, off, 8) >> bit) & 1 == 1;
        match want {
            Some(d) => {
                assert_eq!(
                    v.list_get(i).unwrap().as_scalar(),
                    Some(Scalar::Decimal(*d))
                );
                assert!(set, "element {i} has a value");
                assert_eq!(
                    le_signed(&bytes, layout.elem_offset(i), 16),
                    d.0,
                    "element {i}"
                );
            }
            None => {
                assert!(v.list_get(i).unwrap().is_null(), "element {i}");
                assert!(!set, "element {i} is null");
            }
        }
    }
    assert!(
        v.list_get(values.len()).is_none(),
        "nothing beyond the length"
    );

    let strs = &t[id_of(&t, "[str?]")];
    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"s").unwrap();
    let mut l = NewObj::list(&mut cx, strs, 2).unwrap();
    l.push_null().unwrap();
    l.push(s.clone()).unwrap();
    let ls = l.finish().unwrap();
    let ryo_rt::desc::Body::List(sl) = strs.body() else {
        panic!("a list body")
    };
    assert!(!sl.has_bitmap(), "references need no bitmap");
    let bytes = ls.val().copy_bytes().unwrap();
    assert_eq!(
        le(&bytes, sl.elem_offset(0), 8),
        0,
        "null is the null pointer"
    );
    assert_eq!(le(&bytes, sl.elem_offset(1), 8), addr(s.val()));
    assert!(ls.val().list_get(0).unwrap().is_null());
    assert!(
        ls.val()
            .list_get(1)
            .unwrap()
            .as_obj()
            .unwrap()
            .ptr_eq(s.val())
    );

    let bools = &t[id_of(&t, "[bool?]")];
    let mut l = NewObj::list(&mut cx, bools, 70).unwrap();
    for i in 0..70 {
        match i % 3 {
            0 => l.push_null().unwrap(),
            1 => l.push_scalar(Scalar::Bool(false)).unwrap(),
            _ => l.push_scalar(Scalar::Bool(true)).unwrap(),
        }
    }
    let lb = l.finish().unwrap();
    for i in 0..70 {
        let item = lb.val().list_get(i).unwrap();
        match i % 3 {
            0 => assert!(item.is_null(), "{i}"),
            1 => assert_eq!(
                item.as_scalar(),
                Some(Scalar::Bool(false)),
                "{i}: false is not null"
            ),
            _ => assert_eq!(item.as_scalar(), Some(Scalar::Bool(true)), "{i}"),
        }
    }
}

/// The second and third values of the walk-through: a record that holds
/// another record, and a closure whose captures are that record and the
/// list. The inner record is a pointer to its own object; capturing takes
/// counts; the closure's captures are the fields its descriptor releases.
#[test]
fn the_walkthrough_record_and_closure_as_bytes() {
    let t = table();
    let arena = TestArena::new();
    let sizes = Rc::new(RefCell::new(Vec::new()));
    let mut host = Recording {
        inner: arena.host(&t),
        sizes: sizes.clone(),
    };
    let mut cx = NativeCx::new(&mut host);
    let address_t = &t[id_of(&t, "Address")];
    let customer_t = &t[id_of(&t, "Customer")];
    let env_t = &t[id_of(&t, "env of quote")];

    let city = NewObj::byte_string(&mut cx, &t[DescId::STR], b"Kyoto").unwrap();
    let mut a = NewObj::fields(&mut cx, address_t).unwrap();
    a.set(0, city.clone()).unwrap();
    a.set_null(1).unwrap();
    let address = a.finish().unwrap();

    let name = NewObj::byte_string(&mut cx, &t[DescId::STR], b"Aiko").unwrap();
    let since = Date(days_from_epoch(2024, 4, 1) as i32);
    let credit = Decimal(125 * E18 / 10);
    let mut c = NewObj::fields(&mut cx, customer_t).unwrap();
    c.set(0, name.clone()).unwrap();
    c.set_scalar(1, Scalar::Bool(true)).unwrap();
    c.set_scalar(2, Scalar::Date(since)).unwrap();
    c.set(3, address.clone()).unwrap();
    c.set_scalar(4, Scalar::Decimal(credit)).unwrap();
    let customer = c.finish().unwrap();
    assert_eq!(
        address.val().count(),
        2,
        "held by `address` and by the customer"
    );

    let cl = customer_t.fields_layout().unwrap();
    let bytes = customer.val().copy_bytes().unwrap();
    check_header("Customer", &bytes, customer.val(), customer_t);
    assert_eq!(*sizes.borrow().last().unwrap(), cl.size() as usize);
    let nested = customer.val().field(3).unwrap().as_obj().unwrap();
    assert!(
        std::ptr::eq(nested.desc(), address_t),
        "the nested record is an Address"
    );
    assert_eq!(
        le(&bytes, cl.field(3).unwrap().offset as usize, 8),
        addr(nested),
        "the customer holds a pointer to the nested record"
    );
    assert_eq!(
        le(&bytes, cl.field(0).unwrap().offset as usize, 8),
        addr(name.val())
    );
    let f = cl.field(2).unwrap();
    check_scalar_bytes(
        "since",
        &bytes,
        f.offset as usize,
        f.slot,
        Scalar::Date(since),
    );
    let f = cl.field(1).unwrap();
    check_scalar_bytes("vip", &bytes, f.offset as usize, f.slot, Scalar::Bool(true));
    let f = cl.field(4).unwrap();
    check_scalar_bytes(
        "credit",
        &bytes,
        f.offset as usize,
        f.slot,
        Scalar::Decimal(credit),
    );
    assert!(read_bit(&bytes, f.value_bit.unwrap()), "credit has a value");
    assert!(nested.field(1).unwrap().is_null(), "zip is null");
    assert!(
        nested
            .field(0)
            .unwrap()
            .as_obj()
            .unwrap()
            .ptr_eq(city.val())
    );

    let mut p = NewObj::list(&mut cx, &t[id_of(&t, "[decimal?]")], 3).unwrap();
    p.push_scalar(Scalar::Decimal(Decimal(15 * E18 / 10)))
        .unwrap();
    p.push_null().unwrap();
    p.push_scalar(Scalar::Decimal(Decimal(-2 * E18))).unwrap();
    let prices = p.finish().unwrap();

    let mut q = NewObj::closure(&mut cx, env_t, 7).unwrap();
    q.set(0, customer.clone()).unwrap();
    q.set(1, prices.clone()).unwrap();
    let quote = q.finish().unwrap();
    assert_eq!(customer.val().count(), 2, "capturing takes a count");
    assert_eq!(prices.val().count(), 2, "capturing takes a count");
    assert_eq!(quote.val().closure_function(), Some(7));
    assert!(
        quote
            .val()
            .field(0)
            .unwrap()
            .as_obj()
            .unwrap()
            .ptr_eq(customer.val())
    );
    assert!(
        quote
            .val()
            .field(1)
            .unwrap()
            .as_obj()
            .unwrap()
            .ptr_eq(prices.val())
    );
    let el = env_t.fields_layout().unwrap();
    let bytes = quote.val().copy_bytes().unwrap();
    check_header("quote", &bytes, quote.val(), env_t);
    assert_eq!(*sizes.borrow().last().unwrap(), el.size() as usize);
    let mut captured = Vec::new();
    for (i, o) in [customer.val(), prices.val()].into_iter().enumerate() {
        let off = el.field(i).unwrap().offset;
        assert_eq!(le(&bytes, off as usize, 8), addr(o), "capture {i}");
        captured.push(off);
    }
    captured.sort_unstable();
    assert_eq!(
        env_t.release(),
        &Release::Fields(captured.into()),
        "release drops both captures"
    );
    // Owning the nested record from its parent takes one more count.
    let before = nested.count();
    let owned = customer.own_field(3).unwrap();
    assert!(owned.val().ptr_eq(nested));
    assert_eq!(nested.count(), before + 1);
}

/// A closure's header names its function; its nullable scalar captures
/// keep their presence elsewhere, so neither disturbs the other.
#[test]
fn closure_captures_and_function_index_are_independent() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let env = &t[id_of(&t, "env of tagged")];
    for function in [0, 1, 7, u32::MAX - 1, u32::MAX] {
        for pattern in 0..8u32 {
            let mut c = NewObj::closure(&mut cx, env, function).unwrap();
            let present = |i: u32| pattern >> i & 1 == 1;
            if present(0) {
                c.set_scalar(0, Scalar::Int(0)).unwrap();
            } else {
                c.set_null(0).unwrap();
            }
            if present(1) {
                c.set_scalar(1, Scalar::Decimal(Decimal(-1))).unwrap();
            } else {
                c.set_null(1).unwrap();
            }
            if present(2) {
                c.set_scalar(2, Scalar::Bool(false)).unwrap();
            } else {
                c.set_null(2).unwrap();
            }
            let v = c.finish().unwrap();
            assert_eq!(v.val().closure_function(), Some(function));
            let want = [
                Scalar::Int(0),
                Scalar::Decimal(Decimal(-1)),
                Scalar::Bool(false),
            ];
            for (i, w) in want.into_iter().enumerate() {
                let item = v.val().field(i).unwrap();
                if present(i as u32) {
                    assert_eq!(item.as_scalar(), Some(w), "fn {function}, capture {i}");
                } else {
                    assert!(item.is_null(), "fn {function}, capture {i}");
                }
            }
        }
    }
}

/// The Bench line of T-RT-01, on real objects: a record of 8 scalar fields
/// is allocated in at most 80 bytes, header included, whether its fields
/// are plain, nullable (some `null`) or optional (some absent).
#[test]
fn eight_scalar_fields_occupy_at_most_80_bytes() {
    let t = table();
    let arena = TestArena::new();
    let sizes = Rc::new(RefCell::new(Vec::new()));
    let mut host = Recording {
        inner: arena.host(&t),
        sizes: sizes.clone(),
    };
    let mut cx = NativeCx::new(&mut host);

    let eight = &t[id_of(&t, "Eight")];
    let mut o = NewObj::fields(&mut cx, eight).unwrap();
    for i in 0..8 {
        o.set_scalar(i, Scalar::Int(i64::MIN + i as i64)).unwrap();
    }
    let a = o.finish().unwrap();

    let eight_n = &t[id_of(&t, "EightN")];
    let mut o = NewObj::fields(&mut cx, eight_n).unwrap();
    for i in 0..8 {
        if i % 2 == 0 {
            o.set_scalar(i, Scalar::Int(-(i as i64))).unwrap();
        } else {
            o.set_null(i).unwrap();
        }
    }
    let b = o.finish().unwrap();

    let mixed = &t[id_of(&t, "EightMixed")];
    let values = [
        Scalar::Bool(true),
        Scalar::Int(-1),
        Scalar::Float(0.5),
        Scalar::Time(Time::MIN),
        Scalar::Date(Date::MAX),
        Scalar::Duration(Duration(i64::MAX)),
        Scalar::Enum(1),
        Scalar::Int(9),
    ];
    let mut o = NewObj::fields(&mut cx, mixed).unwrap();
    for (i, v) in values.iter().enumerate() {
        match i % 4 {
            0 | 1 => o.set_scalar(i, *v).unwrap(),
            2 => o.set_null(i).unwrap(),
            _ => o.set_absent(i).unwrap(),
        }
    }
    let c = o.finish().unwrap();

    let recorded = sizes.borrow().clone();
    assert_eq!(recorded.len(), 3, "one allocation each");
    for (size, v, name) in [
        (recorded[0], a.val(), "Eight"),
        (recorded[1], b.val(), "EightN"),
        (recorded[2], c.val(), "EightMixed"),
    ] {
        assert!(size <= 80, "{name}: {size} bytes allocated");
        assert_eq!(v.size(), Some(size), "{name}");
        assert_eq!(v.copy_bytes().unwrap().len(), size, "{name}");
    }
    for (i, value) in values.iter().enumerate() {
        assert_eq!(
            a.val().field(i).unwrap().as_scalar(),
            Some(Scalar::Int(i64::MIN + i as i64))
        );
        let bi = b.val().field(i).unwrap();
        if i % 2 == 0 {
            assert_eq!(
                bi.as_scalar(),
                Some(Scalar::Int(-(i as i64))),
                "{i}: zero is not null"
            );
        } else {
            assert!(bi.is_null());
        }
        let ci = c.val().field(i).unwrap();
        match i % 4 {
            0 | 1 => assert_eq!(ci.as_scalar(), Some(*value), "{i}"),
            2 => assert!(
                ci.is_null() && c.val().field_present(i) == Some(true),
                "{i}"
            ),
            _ => assert!(
                ci.is_null() && c.val().field_present(i) == Some(false),
                "{i}"
            ),
        }
    }
}

/// Compiled code trusts the layout its static types give (plan ch. 4.5),
/// so a value is stored only where its type fits: references by their
/// descriptor, scalars by their kind, `null` only where nullable, absent
/// only where optional, and every required field set.
#[test]
fn stores_are_checked_against_the_descriptor() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let customer = &t[id_of(&t, "Customer")];
    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"s").unwrap();
    let mut c = NewObj::fields(&mut cx, customer).unwrap();
    assert_eq!(
        c.set(3, s.clone()),
        Err(WriteError::WrongType),
        "a str is not an Address"
    );
    assert_eq!(
        c.set_scalar(1, Scalar::Int(1)),
        Err(WriteError::WrongKind),
        "an int is not a bool"
    );
    assert_eq!(c.set_null(0), Err(WriteError::NotNullable), "name: str");
    assert_eq!(c.set_absent(1), Err(WriteError::NotOptional), "vip: bool");
    assert_eq!(
        c.set_scalar(9, Scalar::Bool(true)),
        Err(WriteError::NoSuchField)
    );
    c.set(0, s.clone()).unwrap();
    // Required scalars count too (`NewObj::finish`): give them, so that the
    // address is the one field left unset.
    c.set_scalar(1, Scalar::Bool(true)).unwrap();
    c.set_scalar(2, Scalar::Date(Date(0))).unwrap();
    assert!(
        matches!(c.finish(), Err(WriteError::MissingRequired { index: 3 })),
        "address left unset"
    );
    assert_eq!(
        NewObj::byte_string(&mut cx, &t[DescId::STR], &[0xFF, 0xFE]).unwrap_err(),
        WriteError::NotUtf8,
        "§6.7(1): a str is Unicode text"
    );
    assert!(NewObj::byte_string(&mut cx, &t[DescId::BYTES], &[0xFF, 0xFE]).is_ok());
    let ints = &t[id_of(&t, "[int]")];
    let mut l = NewObj::list(&mut cx, ints, 1).unwrap();
    assert_eq!(l.push_null(), Err(WriteError::NotNullable));
    assert_eq!(l.push(s.clone()), Err(WriteError::WrongKind));
    l.push_scalar(Scalar::Int(1)).unwrap();
    assert_eq!(l.push_scalar(Scalar::Int(2)), Err(WriteError::Full));
    let strs = &t[id_of(&t, "[str?]")];
    let xs = l.finish().unwrap();
    let mut l = NewObj::list(&mut cx, strs, 1).unwrap();
    assert_eq!(
        l.push(xs),
        Err(WriteError::WrongType),
        "an [int] is not a str"
    );
}

/// Counts follow `Owned` values: a new object has one; cloning, storing a
/// clone, retaining an argument and owning a field each take one; a `Val`
/// is a borrowed view and takes none.
#[test]
fn counts_follow_owned_values() {
    let t = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"k").unwrap();
    assert_eq!(s.val().count(), 1);
    let s2 = s.clone();
    assert_eq!(s.val().count(), 2);
    let v: Val<'_> = s.val();
    let copy = v;
    assert_eq!(copy.count(), 2, "a Val takes no count");
    let mut a = NewObj::fields(&mut cx, &t[id_of(&t, "Address")]).unwrap();
    a.set(0, s2).unwrap();
    a.set_null(1).unwrap();
    let address = a.finish().unwrap();
    assert_eq!(s.val().count(), 2, "the count moved into the record");
    let f = address.own_field(0).unwrap();
    assert_eq!(s.val().count(), 3);
    assert!(f.val().ptr_eq(s.val()));
    assert!(address.own_field(1).is_none(), "zip is a scalar");
    let w = f.into_word();
    // SAFETY: the word carries the count `f` gave up.
    let back = unsafe { Owned::from_word(w) }.unwrap();
    assert_eq!(s.val().count(), 3, "a word passes a count on unchanged");
    assert!(back.val().ptr_eq(s.val()));
    // SAFETY: the null word holds no object.
    assert!(unsafe { Owned::from_word(Word::ZERO) }.is_none());
    assert!(matches!(address.val().field(0), Some(Item::Obj(_))));
}
