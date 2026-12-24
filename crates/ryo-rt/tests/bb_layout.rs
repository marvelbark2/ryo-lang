//! Black-box tests of the layouts of the T-RT-01 contract, written by the
//! case writer from the specification and the plan, not from the code.
//!
//! Sources of every expectation: §1.4, §5.1, §5.2, §5.4, §5.6, §6.4 to
//! §6.9 and §17.4 of the specification; plan ch. 4.5 (slot kinds, presence
//! bits, object headers, element widths) and the Bench line of the plan's
//! T-RT-01 entry; the level-4 brief (`decimal` is a signed 128-bit count of
//! 10⁻¹⁸, `time` is microseconds of UTC). Where the contract was free to
//! choose (the width of a `bool` in memory, the order of fields), these
//! tests assert only invariants: fields are disjoint, aligned and inside
//! the object, and equal structural types have equal layouts.

use std::collections::{BTreeSet, HashSet};
use std::hint::black_box;
use std::marker::PhantomData;

use ryo_rt::abi::{Owned, Val};
use ryo_rt::desc::{DescBuilder, DescId, FieldDecl, IdKey, Kind, OpaqueClass, Ret, Thing, TyRef};
use ryo_rt::layout::{
    AUX_OFFSET, BYTES_DATA_OFFSET, BitLoc, BodyLayout, COUNT_OFFSET, DESC_OFFSET, Date, Decimal,
    Duration, FieldSpec, HEADER_SIZE, LayoutError, ListLayout, OBJECT_ALIGN, ObjHeader, Repr,
    Scalar, ScalarKind, Slot, Storage, Time, Uuid, Word, bytes_size,
};

// ------------------------------------------------------------- helpers

/// The one-word scalar kinds of plan ch. 4.5: `bool`, `int`, `float`,
/// `time`, `date`, `duration`, and plain enums (a small and a large one).
const ONE_WORD: [ScalarKind; 8] = [
    ScalarKind::Bool,
    ScalarKind::Int,
    ScalarKind::Float,
    ScalarKind::Time,
    ScalarKind::Date,
    ScalarKind::Duration,
    ScalarKind::Enum { cases: 3 },
    ScalarKind::Enum { cases: 300 },
];

/// The two-word scalar kinds of plan ch. 4.5: `decimal` and a generated
/// `id`.
const TWO_WORD: [ScalarKind; 2] = [ScalarKind::Decimal, ScalarKind::Uuid];

fn all_scalars() -> impl Iterator<Item = ScalarKind> {
    ONE_WORD.into_iter().chain(TWO_WORD)
}

fn spec(key: &str, slot: Slot, optional: bool) -> FieldSpec<'_> {
    FieldSpec {
        key,
        slot,
        optional,
    }
}

fn round8(n: u32) -> u32 {
    n.div_ceil(8) * 8
}

/// Checks the invariants every field body must keep, whatever order or
/// widths the contract chose:
///
/// - every field lies after the header, at a multiple of its alignment,
///   inside the object, and no two fields share a byte;
/// - a nullable or optional scalar has a presence bit (plan ch. 4.5); a
///   reference has none, its `null` being the null pointer;
/// - every presence bit has its own place: a bit of the header's `aux`
///   word, or a bit of a word inside the object that no field uses;
/// - the reference offsets (what release releases) are exactly the
///   reference fields;
/// - the size is a multiple of 8 and wastes nothing: it is the header, the
///   presence words and the fields, rounded up to 8 (the plan's Bench bound,
///   generalised to every record).
fn check_body(b: &BodyLayout, specs: &[FieldSpec<'_>]) {
    assert_eq!(b.fields().len(), specs.len());
    let size = b.size();
    assert_eq!(size % 8, 0, "size {size} is not a multiple of 8");
    let mut bytes: Vec<(u32, u32, String)> = Vec::new();
    let mut bits = HashSet::new();
    let mut words = BTreeSet::new();
    let mut payload = 0u32;
    for (s, f) in specs.iter().zip(b.fields()) {
        assert_eq!(f.slot, s.slot, "{}", s.key);
        assert_eq!(f.optional, s.optional, "{}", s.key);
        let st = f.slot.storage();
        assert!(
            f.offset as usize >= HEADER_SIZE,
            "{} inside the header",
            s.key
        );
        assert_eq!(f.offset % st.align(), 0, "{} misaligned", s.key);
        assert!(f.offset + st.size() <= size, "{} outside the object", s.key);
        bytes.push((f.offset, f.offset + st.size(), s.key.to_string()));
        payload += st.size();

        let scalar = !st.is_ref();
        assert_eq!(
            f.value_bit.is_some(),
            scalar && (s.slot.nullable || s.optional),
            "{}: a presence bit exactly for a scalar that may lack a value",
            s.key
        );
        for loc in f.value_bit.into_iter().chain(f.present_bit) {
            match loc {
                BitLoc::Aux { bit } => assert!(bit < 32, "{}: aux has 32 bits", s.key),
                BitLoc::Word { offset, bit } => {
                    assert!(bit < 64);
                    assert_eq!(offset % 8, 0, "{}: a bitmap word is 8-aligned", s.key);
                    assert!(offset as usize >= HEADER_SIZE && offset + 8 <= size);
                    words.insert(offset);
                }
            }
            assert!(bits.insert(loc), "{}: presence bit {loc:?} shared", s.key);
        }
    }
    for &w in &words {
        bytes.push((w, w + 8, format!("bitmap word at {w}")));
    }
    bytes.sort();
    for pair in bytes.windows(2) {
        assert!(
            pair[0].1 <= pair[1].0,
            "{} and {} overlap",
            pair[0].2,
            pair[1].2
        );
    }
    let mut refs: Vec<u32> = specs
        .iter()
        .zip(b.fields())
        .filter(|(s, _)| s.slot.storage().is_ref())
        .map(|(_, f)| f.offset)
        .collect();
    refs.sort_unstable();
    assert_eq!(b.refs(), &refs[..], "reference offsets");
    let tight = round8(HEADER_SIZE as u32 + 8 * words.len() as u32 + payload);
    assert!(size <= tight, "size {size} wastes space; {tight} suffices");
}

/// Days from 1970-01-01 to `y-m-d` in the proleptic Gregorian calendar
/// (§6.8(2)), counted year by year so that it shares nothing with the code
/// under test.
fn days_from_epoch(y: i64, m: usize, d: i64) -> i64 {
    fn leap(y: i64) -> bool {
        (y % 4 == 0 && y % 100 != 0) || y % 400 == 0
    }
    fn len(y: i64) -> i64 {
        if leap(y) { 366 } else { 365 }
    }
    const MONTHS: [i64; 12] = [31, 28, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
    let mut days: i64 = if y >= 1970 {
        (1970..y).map(len).sum()
    } else {
        -(y..1970).map(len).sum::<i64>()
    };
    for mm in 1..m {
        days += MONTHS[mm - 1] + i64::from(mm == 2 && leap(y));
    }
    days + d - 1
}

const MICROS_PER_DAY: i64 = 86_400 * 1_000_000;

/// Whether `T` is `Sync` / `Send`, decided at compile time without naming
/// the answer: an inherent associated constant applies only when its bound
/// holds, and the trait's default answers otherwise.
#[allow(dead_code)] // used only as a type
struct Probe<T: ?Sized>(PhantomData<T>);
trait Fallback {
    const SYNC: bool = false;
    const SEND: bool = false;
}
impl<T: ?Sized> Fallback for Probe<T> {}
#[allow(dead_code)] // used only as a type
struct SyncProbe<T: ?Sized>(PhantomData<T>);
impl<T: ?Sized> Fallback for SyncProbe<T> {}
impl<T: ?Sized + Sync> SyncProbe<T> {
    const SYNC: bool = true;
}
impl<T: ?Sized + Send> Probe<T> {
    const SEND: bool = true;
}

// ------------------------------------------------------------- slot kinds

/// Plan ch. 4.5, table "Layout": one-word scalars, two-word scalars,
/// references, and `T?` as a null pointer or a presence word.
#[test]
fn slot_kinds_of_plan_4_5() {
    for k in ONE_WORD {
        let s = Slot::scalar(k);
        assert_eq!(s.words(), 1, "{k:?} is a one-word scalar");
        assert!(!s.storage().is_ref(), "{k:?} is not a reference");
        assert!(!s.has_presence());
        // Nullable (plan ch. 4.5): the value's word plus one more word
        // that says whether a value is there.
        let n = Slot::new(Repr::Scalar(k), true);
        assert!(n.has_presence(), "{k:?}? keeps a presence word");
        assert_eq!(n.words(), 2, "{k:?}? is the value and a presence word");
    }
    for k in TWO_WORD {
        let s = Slot::scalar(k);
        assert_eq!(s.words(), 2, "{k:?} is a two-word scalar");
        assert!(!s.storage().is_ref());
        assert_eq!(s.storage().size(), 16, "{k:?} is 128 bits");
        let n = Slot::new(Repr::Scalar(k), true);
        assert!(n.has_presence());
        assert_eq!(n.words(), 3, "{k:?}? is two words and a presence word");
    }
    // References: one word, a pointer to a counted object; `null` is the
    // null pointer, so a nullable reference needs no presence word.
    assert_eq!(Slot::REF.words(), 1);
    assert!(Slot::REF.storage().is_ref());
    assert_eq!(Slot::REF.storage().size() as usize, size_of::<*const u8>());
    assert_eq!(Slot::NULLABLE_REF.words(), 1);
    assert!(!Slot::NULLABLE_REF.has_presence());
    assert_eq!(Slot::NULLABLE_REF.storage(), Slot::REF.storage());

    // In memory a value never takes more than its words, alignments are
    // powers of two no larger than a word, and widths are multiples of
    // their alignment (so arrays of them stay aligned).
    for st in all_scalars()
        .map(|k| Slot::scalar(k).storage())
        .chain([Storage::Ptr])
    {
        assert!(st.size() <= 8 * st.words(), "{st:?}");
        assert!(st.align().is_power_of_two() && st.align() <= 8, "{st:?}");
        assert_eq!(st.size() % st.align(), 0, "{st:?}");
    }
    // A word is a machine word.
    assert_eq!(size_of::<Word>(), 8);
    assert_eq!(Word::default(), Word::ZERO);
    assert_eq!(Word::ZERO.bits(), 0);
}

// ------------------------------------------------------------- §6 scalars

/// `R-6.4-1`: an `int` takes one word, as an i64.
#[test]
fn int_is_a_signed_64_bit_word() {
    assert_eq!(Slot::scalar(ScalarKind::Int).storage().size(), 8);
    for v in [0, 1, -1, 42, i64::MIN, i64::MAX] {
        assert_eq!(Word::from_i64(v).as_i64(), v);
        let mut w = [Word::ZERO; 2];
        Scalar::Int(v).write_words(&mut w);
        assert_eq!(w[1], Word::ZERO, "an int writes one word");
        assert_eq!(
            Scalar::read_words(ScalarKind::Int, &w),
            Some(Scalar::Int(v))
        );
    }
}

/// `R-6.5-1` and the level-4 brief: a `decimal` holds an i128 count of
/// units of 10⁻¹⁸ in two words, low then high; so it keeps 18 fractional
/// digits, and its largest magnitude is near 1.7 × 10²⁰.
#[test]
fn decimal_is_a_signed_128_bit_count_of_10_pow_minus_18() {
    assert_eq!(Decimal::SCALE, 18);
    assert_eq!(Decimal::ONE, Decimal(10i128.pow(18)));
    assert_eq!(Decimal::MIN, Decimal(i128::MIN));
    assert_eq!(Decimal::MAX, Decimal(i128::MAX));
    // "about ±1.7 × 10²⁰": the whole part of the largest decimal.
    assert_eq!(Decimal::MAX.0 / Decimal::ONE.0, 170_141_183_460_469_231_731);
    assert_eq!(
        Decimal::MIN.0 / Decimal::ONE.0,
        -170_141_183_460_469_231_731
    );
    // §6.5(6): 0.1, 0.2 and 0.3 are exact counts of 10⁻¹⁸.
    assert_eq!(Decimal(10i128.pow(17)).0 * 3, Decimal(3 * 10i128.pow(17)).0);

    let s = Slot::scalar(ScalarKind::Decimal);
    assert_eq!(s.words(), 2);
    assert_eq!(s.storage().size(), 16);

    let cases: [(i128, [u64; 2]); 6] = [
        (0, [0, 0]),
        (15 * 10i128.pow(17), [0x14D1_120D_7B16_0000, 0]),
        (-2 * 10i128.pow(18), [0xE43E_9298_B138_0000, u64::MAX]),
        (-1, [u64::MAX, u64::MAX]),
        (i128::MIN, [0, 1 << 63]),
        (i128::MAX, [u64::MAX, u64::MAX >> 1]),
    ];
    for (n, [lo, hi]) in cases {
        let d = Decimal(n);
        assert_eq!(
            d.to_words(),
            [Word::from_bits(lo), Word::from_bits(hi)],
            "{n}"
        );
        assert_eq!(
            Decimal::from_words(Word::from_bits(lo), Word::from_bits(hi)),
            d
        );
        let mut w = [Word::ZERO; 3];
        Scalar::Decimal(d).write_words(&mut w);
        assert_eq!(&w[..2], &d.to_words());
        assert_eq!(w[2], Word::ZERO, "a decimal writes two words");
        assert_eq!(
            Scalar::read_words(ScalarKind::Decimal, &w),
            Some(Scalar::Decimal(d))
        );
    }
    // Numeric order (§6.3) is the order of the count.
    assert!(Decimal(-1) < Decimal(0) && Decimal(0) < Decimal::ONE);
    assert!(Decimal::MIN < Decimal::MAX);
}

/// §6.6(1): a `float` is IEEE 754 binary64; a word keeps every bit,
/// including NaN payloads and the sign of zero.
#[test]
fn float_keeps_every_binary64_bit() {
    assert_eq!(Slot::scalar(ScalarKind::Float).storage().size(), 8);
    let values = [
        0.0,
        -0.0,
        1.5,
        f64::MIN_POSITIVE / 2.0,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::from_bits(0x7FF8_0000_0000_0001),
        f64::from_bits(0xFFF0_0000_0000_0002),
    ];
    for v in values {
        assert_eq!(Word::from_f64(v).as_f64().to_bits(), v.to_bits());
        let mut w = [Word::ZERO];
        Scalar::Float(v).write_words(&mut w);
        assert_eq!(w[0].bits(), v.to_bits());
        assert_eq!(
            Scalar::read_words(ScalarKind::Float, &w),
            Some(Scalar::Float(v))
        );
    }
}

/// `R-6.8-1`: a `time` counts microseconds since the Unix epoch (UTC),
/// within the years 0001 to 9999. The ends are computed here from the
/// calendar.
#[test]
fn time_is_microseconds_of_utc() {
    assert_eq!(Slot::scalar(ScalarKind::Time).storage().size(), 8);
    let min = days_from_epoch(1, 1, 1) * MICROS_PER_DAY;
    let max = (days_from_epoch(9999, 12, 31) + 1) * MICROS_PER_DAY - 1;
    assert_eq!(Time::MIN, Time(min), "0001-01-01T00:00:00Z");
    assert_eq!(Time::MAX, Time(max), "9999-12-31T23:59:59.999999Z");
    assert!(Time::MIN.in_range() && Time::MAX.in_range() && Time(0).in_range());
    assert!(!Time(min - 1).in_range() && !Time(max + 1).in_range());
    // 2024-04-01T12:00:00.000001Z
    let t = (days_from_epoch(2024, 4, 1) * 86_400 + 12 * 3600) * 1_000_000 + 1;
    let mut w = [Word::ZERO];
    Scalar::Time(Time(t)).write_words(&mut w);
    assert_eq!(w[0].as_i64(), t);
    assert_eq!(
        Scalar::read_words(ScalarKind::Time, &w),
        Some(Scalar::Time(Time(t)))
    );
}

/// `R-6.8-2`: a `date` is one calendar day, the Gregorian calendar
/// extended backwards, in the years 0001 to 9999; dates order by time
/// (§6.3).
#[test]
fn date_is_a_calendar_day() {
    assert_eq!(Date::MIN, Date(days_from_epoch(1, 1, 1) as i32));
    assert_eq!(Date::MAX, Date(days_from_epoch(9999, 12, 31) as i32));
    assert_eq!(days_from_epoch(1970, 1, 1), 0);
    assert!(Date::MIN.in_range() && Date::MAX.in_range());
    assert!(!Date(Date::MIN.0 - 1).in_range() && !Date(Date::MAX.0 + 1).in_range());
    let leap_day = Date(days_from_epoch(2024, 2, 29) as i32);
    let next = Date(days_from_epoch(2024, 3, 1) as i32);
    assert_eq!(next.0 - leap_day.0, 1);
    assert!(Date::MIN < leap_day && leap_day < next && next < Date::MAX);
    assert_eq!(Slot::scalar(ScalarKind::Date).words(), 1);
    for d in [Date::MIN, Date(-1), Date(0), leap_day, Date::MAX] {
        let mut w = [Word::ZERO];
        Scalar::Date(d).write_words(&mut w);
        assert_eq!(w[0].as_i64(), i64::from(d.0), "a date word is its day");
        assert_eq!(
            Scalar::read_words(ScalarKind::Date, &w),
            Some(Scalar::Date(d))
        );
    }
}

/// `R-6.8-3`: a `duration` takes one word, an i64 of microseconds.
#[test]
fn duration_is_an_i64_of_microseconds() {
    assert_eq!(Slot::scalar(ScalarKind::Duration).storage().size(), 8);
    for v in [i64::MIN, -1, 0, 1_000_000, i64::MAX] {
        let mut w = [Word::ZERO];
        Scalar::Duration(Duration(v)).write_words(&mut w);
        assert_eq!(w[0].as_i64(), v);
        assert_eq!(
            Scalar::read_words(ScalarKind::Duration, &w),
            Some(Scalar::Duration(Duration(v)))
        );
    }
}

/// §17.4(2) and §6.3 row `id<T>`: a generated key is 16 bytes (a UUID),
/// two words, ordered by its bytes compared in order.
#[test]
fn generated_ids_are_16_bytes_ordered_bytewise() {
    let s = Slot::scalar(ScalarKind::Uuid);
    assert_eq!(s.words(), 2);
    assert_eq!(s.storage().size(), 16);
    let mut samples: Vec<[u8; 16]> = vec![[0; 16], [0xFF; 16]];
    for i in 0..16 {
        let mut a = [0x80u8; 16];
        a[i] = 0x7F;
        samples.push(a);
        let mut b = [0x00u8; 16];
        b[i] = 0x01;
        samples.push(b);
    }
    samples.push(*b"\x01\x93\x2e\x4f\x00\x00\x70\x00\x80\x00\x00\x00\x00\x00\x00\x01");
    for a in &samples {
        let u = Uuid::from_bytes(*a);
        assert_eq!(&u.to_bytes(), a, "bytes round trip");
        let w = u.to_words();
        assert_eq!(Uuid::from_words(w[0], w[1]), u, "words round trip");
        for b in &samples {
            assert_eq!(
                u.cmp(&Uuid::from_bytes(*b)),
                a.cmp(b),
                "{a:02x?} against {b:02x?}"
            );
        }
    }
}

/// §5.6(3): a plain enum value is its case, ordered by declaration; it is a
/// one-word scalar whatever its number of cases (§1.4: at least 255).
#[test]
fn plain_enums_are_one_word_case_indexes() {
    for cases in [1, 2, 255, 256, 257, 1000] {
        let k = ScalarKind::Enum { cases };
        assert_eq!(Slot::scalar(k).words(), 1);
        let last = Scalar::Enum(cases - 1);
        assert!(last.is_of(k));
        assert!(!Scalar::Enum(cases).is_of(k), "an index beyond the cases");
        let mut w = [Word::ZERO];
        last.write_words(&mut w);
        assert_eq!(w[0].bits(), u64::from(cases - 1));
        assert_eq!(Scalar::read_words(k, &w), Some(last));
        assert_eq!(
            Scalar::read_words(k, &[Word::from_bits(u64::from(cases))]),
            None,
            "a word naming no case is not a value of the enum"
        );
    }
}

/// §5.1 `bool`: `true` and `false` and nothing else.
#[test]
fn bool_words_are_zero_or_one() {
    for v in [false, true] {
        let mut w = [Word::ZERO];
        Scalar::Bool(v).write_words(&mut w);
        assert_eq!(w[0].bits(), u64::from(v));
        assert_eq!(
            Scalar::read_words(ScalarKind::Bool, &w),
            Some(Scalar::Bool(v))
        );
    }
    assert_eq!(
        Scalar::read_words(ScalarKind::Bool, &[Word::from_bits(2)]),
        None
    );
}

// ------------------------------------------------------------- §5.1

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Shape {
    /// One word, a scalar of this kind.
    One(ScalarKind),
    /// Two words, a scalar of this kind.
    Two(ScalarKind),
    /// A reference to a counted object.
    Ref,
    /// No value at all: `void` (§5.1: "only as a function's result type").
    NoWords,
}

/// What §5.1's third column says of each type's kind of thing (§6.1).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum KindOfThing {
    Is(Thing),
    /// `[T]` is as `T`; `map<K, V>` is as `V`.
    AsPart,
    /// `void`: "—".
    Dash,
}

/// Every row of the table of §5.1, by rule id, with the slot plan ch. 4.5
/// gives it and the kind of thing §5.1 gives it.
fn rows_of_5_1() -> Vec<(&'static str, &'static str, Shape, KindOfThing)> {
    use KindOfThing::*;
    use Shape::*;
    let data = Is(Thing::Data);
    vec![
        ("R-5.1-T1-1", "bool", One(ScalarKind::Bool), data),
        ("R-5.1-T1-2", "int", One(ScalarKind::Int), data),
        ("R-5.1-T1-3", "decimal", Two(ScalarKind::Decimal), data),
        ("R-5.1-T1-4", "float", One(ScalarKind::Float), data),
        ("R-5.1-T1-5", "str", Ref, data),
        ("R-5.1-T1-6", "bytes", Ref, data),
        ("R-5.1-T1-7", "time", One(ScalarKind::Time), data),
        ("R-5.1-T1-8", "date", One(ScalarKind::Date), data),
        ("R-5.1-T1-9", "duration", One(ScalarKind::Duration), data),
        ("R-5.1-T1-10", "id<T>", Two(ScalarKind::Uuid), data),
        ("R-5.1-T1-11", "json", Ref, data),
        ("R-5.1-T1-12", "html", Ref, data),
        ("R-5.1-T1-13", "secret", Ref, data),
        ("R-5.1-T1-14", "[T]", Ref, AsPart),
        ("R-5.1-T1-15", "map<K, V>", Ref, AsPart),
        ("R-5.1-T1-16", "stream<T>", Ref, Is(Thing::Handle)),
        ("R-5.1-T1-17", "query<T>", Ref, Is(Thing::Function)),
        ("R-5.1-T1-18", "void", NoWords, Dash),
    ]
}

/// The first Done-when condition of T-RT-01, row by row: each §5.1 type is
/// built as a descriptor, its slot is plan ch. 4.5's, and its kind of
/// thing is §5.1's. For `[T]` and `map<K, V>` the kind is checked with a
/// data, a function and a handle part.
#[test]
fn every_type_of_5_1_has_its_slot_and_kind() {
    let mut b = DescBuilder::new();
    let id_gen = b.add(
        "id<Post>",
        Kind::Id {
            table: "Post".into(),
            key: IdKey::Generated,
        },
    );
    let ints = b.add(
        "[int]",
        Kind::List {
            elem: TyRef::of(DescId::INT),
        },
    );
    let map = b.add(
        "map<str, int>",
        Kind::Map {
            key: TyRef::of(DescId::STR),
            value: TyRef::of(DescId::INT),
        },
    );
    let stream = b.add(
        "stream<int>",
        Kind::Stream {
            item: TyRef::of(DescId::INT),
        },
    );
    let row = b.add(
        "Post",
        Kind::Record {
            fields: vec![FieldDecl::new("title", TyRef::of(DescId::STR))].into(),
            row_of: Some("Post".into()),
        },
    );
    let query = b.add(
        "query<Post>",
        Kind::Query {
            row: TyRef::of(row),
        },
    );
    let func = b.add(
        "() -> int",
        Kind::Function {
            params: Box::new([]),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let void_fn = b.add(
        "() -> void",
        Kind::Function {
            params: Box::new([]),
            result: Ret::Void,
        },
    );
    let funcs = b.add(
        "[() -> int]",
        Kind::List {
            elem: TyRef::of(func),
        },
    );
    let streams = b.add(
        "[stream<int>]",
        Kind::List {
            elem: TyRef::of(stream),
        },
    );
    let map_fn = b.add(
        "map<str, () -> int>",
        Kind::Map {
            key: TyRef::of(DescId::STR),
            value: TyRef::of(func),
        },
    );
    let map_stream = b.add(
        "map<int, stream<int>>",
        Kind::Map {
            key: TyRef::of(DescId::INT),
            value: TyRef::of(stream),
        },
    );
    let t = b.build().expect("every type of §5.1 has a descriptor");

    let desc_of = |name: &str| -> Option<DescId> {
        Some(match name {
            "bool" => DescId::BOOL,
            "int" => DescId::INT,
            "decimal" => DescId::DECIMAL,
            "float" => DescId::FLOAT,
            "str" => DescId::STR,
            "bytes" => DescId::BYTES,
            "time" => DescId::TIME,
            "date" => DescId::DATE,
            "duration" => DescId::DURATION,
            "id<T>" => id_gen,
            "json" => DescId::JSON,
            "html" => DescId::HTML,
            "secret" => DescId::SECRET,
            "[T]" => ints,
            "map<K, V>" => map,
            "stream<T>" => stream,
            "query<T>" => query,
            "void" => return None,
            other => panic!("no descriptor for {other}"),
        })
    };

    for (rule, name, shape, kind) in rows_of_5_1() {
        let Some(id) = desc_of(name) else {
            // `void`: no slot. A function returning it yields no words, and
            // a `void` value cannot be bound, passed or stored.
            assert_eq!(shape, Shape::NoWords, "{rule}");
            assert!(matches!(
                t[void_fn].kind(),
                Kind::Function {
                    result: Ret::Void,
                    ..
                }
            ));
            assert_eq!(ryo_rt::abi::ResultShape::Void.words(), 0, "{rule}");
            continue;
        };
        let d = &t[id];
        let slot = d.slot(false);
        match shape {
            Shape::One(k) => {
                assert_eq!(slot.repr, Repr::Scalar(k), "{rule} {name}");
                assert_eq!(slot.words(), 1, "{rule} {name}");
            }
            Shape::Two(k) => {
                assert_eq!(slot.repr, Repr::Scalar(k), "{rule} {name}");
                assert_eq!(slot.words(), 2, "{rule} {name}");
            }
            Shape::Ref => {
                assert_eq!(slot.repr, Repr::Ref, "{rule} {name}");
                assert_eq!(slot.words(), 1, "{rule} {name}");
            }
            Shape::NoWords => unreachable!(),
        }
        // `T?` of every row: a scalar gains a presence word, a reference
        // keeps one word (its null pointer).
        let n = d.slot(true);
        assert_eq!(
            n.words(),
            slot.words() + u32::from(!slot.storage().is_ref()),
            "{rule} {name}?"
        );
        match kind {
            KindOfThing::Is(thing) => assert_eq!(d.thing(), thing, "{rule} {name}"),
            KindOfThing::AsPart => {
                let (data, f, h) = if name == "[T]" {
                    (ints, funcs, streams)
                } else {
                    (map, map_fn, map_stream)
                };
                assert_eq!(t[data].thing(), Thing::Data, "{rule}: of data");
                assert_eq!(t[f].thing(), Thing::Function, "{rule}: of functions");
                assert_eq!(t[h].thing(), Thing::Handle, "{rule}: of handles");
            }
            KindOfThing::Dash => unreachable!(),
        }
    }
}

/// The rows above are exactly the rows of §5.1 in the rule registry
/// (`spec/rules.json`, T-G-03), so a row added to the specification fails
/// here until it has an expected layout.
#[test]
#[cfg_attr(miri, ignore)] // reads a file
fn the_5_1_rows_cover_the_rule_registry() {
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../spec/rules.json");
    let text = std::fs::read_to_string(path).expect("spec/rules.json is in the repository");
    let json: serde_json::Value = serde_json::from_str(&text).expect("the registry is JSON");
    let registry: BTreeSet<String> = json["rules"]
        .as_array()
        .expect("a `rules` array")
        .iter()
        .filter_map(|r| r["id"].as_str())
        .filter(|id| id.starts_with("R-5.1-T1-"))
        .map(str::to_owned)
        .collect();
    let ours: BTreeSet<String> = rows_of_5_1().into_iter().map(|r| r.0.to_owned()).collect();
    assert_eq!(registry.len(), 18, "§5.1: eighteen built-in types");
    assert_eq!(ours, registry);
}

// ------------------------------------------------------------- records

/// Records mixing every scalar kind, nullable and optional variants of
/// each, and references of every kind (plan ch. 4.5; §5.4(3)).
fn mixed_specs() -> Vec<(String, Slot, bool)> {
    let mut v = Vec::new();
    for (i, k) in all_scalars().enumerate() {
        v.push((format!("s{i}"), Slot::scalar(k), false));
        v.push((format!("n{i}"), Slot::new(Repr::Scalar(k), true), false));
        v.push((format!("o{i}"), Slot::scalar(k), true));
        v.push((format!("on{i}"), Slot::new(Repr::Scalar(k), true), true));
    }
    v.push(("r".into(), Slot::REF, false));
    v.push(("rn".into(), Slot::NULLABLE_REF, false));
    v.push(("ro".into(), Slot::REF, true));
    v.push(("ron".into(), Slot::NULLABLE_REF, true));
    v
}

#[test]
fn records_mixing_every_slot_keep_the_body_invariants() {
    let owned = mixed_specs();
    let specs: Vec<FieldSpec<'_>> = owned.iter().map(|(k, s, o)| spec(k, *s, *o)).collect();
    let b = BodyLayout::record(&specs).unwrap();
    check_body(&b, &specs);

    // One field of each kind alone, and each pair.
    for i in 0..specs.len() {
        let one = BodyLayout::record(&specs[i..=i]).unwrap();
        check_body(&one, &specs[i..=i]);
        for j in i + 1..specs.len() {
            let two = [specs[i], specs[j]];
            check_body(&BodyLayout::record(&two).unwrap(), &two);
        }
    }
    // The empty record: just a header.
    let empty = BodyLayout::record(&[]).unwrap();
    check_body(&empty, &[]);
    assert_eq!(empty.size() as usize, HEADER_SIZE);
}

/// Plan ch. 4.5 keeps a record's presence bits in its header where they
/// fit: a record with a few nullable scalars keeps every bit there.
#[test]
fn few_presence_bits_live_in_the_header() {
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    for k in all_scalars() {
        let specs: Vec<FieldSpec<'_>> = names
            .iter()
            .map(|n| spec(n, Slot::new(Repr::Scalar(k), true), false))
            .collect();
        let b = BodyLayout::record(&specs).unwrap();
        check_body(&b, &specs);
        for f in b.fields() {
            assert!(
                matches!(f.value_bit, Some(BitLoc::Aux { .. })),
                "{k:?}?: presence bit {:?} is not in the header",
                f.value_bit
            );
        }
    }
}

/// More presence bits than any header holds: every bit still has a place
/// of its own, inside the object, apart from every field.
#[test]
fn many_presence_bits_each_have_their_own_place() {
    let mut owned: Vec<(String, Slot, bool)> = Vec::new();
    for i in 0..70 {
        owned.push((
            format!("n{i:02}"),
            Slot::new(Repr::Scalar(ScalarKind::Int), true),
            false,
        ));
    }
    for i in 0..40 {
        owned.push((
            format!("q{i:02}"),
            Slot::new(Repr::Scalar(ScalarKind::Bool), true),
            true,
        ));
    }
    for i in 0..5 {
        owned.push((format!("r{i}"), Slot::NULLABLE_REF, true));
    }
    let specs: Vec<FieldSpec<'_>> = owned.iter().map(|(k, s, o)| spec(k, *s, *o)).collect();
    let b = BodyLayout::record(&specs).unwrap();
    check_body(&b, &specs);
    let c = BodyLayout::closure(&specs).unwrap();
    check_body(&c, &specs);
}

/// §5.4(1): record types are structural, so `{ a, b }` and `{ b, a }` are
/// one type and a value of it must have one layout, whatever order the
/// fields are written in.
#[test]
fn equal_structural_types_have_equal_layouts() {
    let owned = mixed_specs();
    let specs: Vec<FieldSpec<'_>> = owned.iter().map(|(k, s, o)| spec(k, *s, *o)).collect();
    let base = BodyLayout::record(&specs).unwrap();
    let at = |b: &BodyLayout, sp: &[FieldSpec<'_>], key: &str| {
        let i = sp.iter().position(|s| s.key == key).unwrap();
        *b.field(i).unwrap()
    };
    let mut reversed = specs.clone();
    reversed.reverse();
    let mut rotated = specs.clone();
    rotated.rotate_left(7);
    let mut interleaved: Vec<FieldSpec<'_>> = specs.iter().step_by(2).copied().collect();
    interleaved.extend(specs.iter().skip(1).step_by(2).copied());
    for other in [&reversed, &rotated, &interleaved] {
        let o = BodyLayout::record(other).unwrap();
        check_body(&o, other);
        assert_eq!(o.size(), base.size());
        assert_eq!(o.refs(), base.refs());
        for s in &specs {
            assert_eq!(at(&o, other, s.key), at(&base, &specs, s.key), "{}", s.key);
        }
        let oc = BodyLayout::closure(other).unwrap();
        let bc = BodyLayout::closure(&specs).unwrap();
        assert_eq!(oc.size(), bc.size());
        for s in &specs {
            assert_eq!(at(&oc, other, s.key), at(&bc, &specs, s.key), "{}", s.key);
        }
    }
}

/// §5.4(5) rejects a repeated field name at compile time; the runtime
/// likewise refuses to lay out a body that repeats one.
#[test]
fn a_field_named_twice_has_no_layout() {
    let specs = [
        spec("a", Slot::scalar(ScalarKind::Int), false),
        spec("b", Slot::REF, false),
        spec("a", Slot::REF, false),
    ];
    assert!(matches!(
        BodyLayout::record(&specs),
        Err(LayoutError::DuplicateField { ref key }) if &**key == "a"
    ));
    assert!(matches!(
        BodyLayout::closure(&specs),
        Err(LayoutError::DuplicateField { .. })
    ));
}

/// Plan ch. 4.5: records are references; a nested record is a pointer to
/// its own object, never inlined.
#[test]
fn nested_records_are_references() {
    let mut b = DescBuilder::new();
    let address = b.add(
        "Address",
        Kind::Record {
            fields: vec![
                FieldDecl::new("city", TyRef::of(DescId::STR)),
                FieldDecl::new("zip", TyRef::nullable(DescId::INT)),
            ]
            .into(),
            row_of: None,
        },
    );
    let customer = b.add(
        "Customer",
        Kind::Record {
            fields: vec![
                FieldDecl::new("name", TyRef::of(DescId::STR)),
                FieldDecl::new("address", TyRef::of(address)),
                FieldDecl::optional("billing", TyRef::nullable(address)),
            ]
            .into(),
            row_of: None,
        },
    );
    let t = b.build().unwrap();
    let c = t[customer].fields_layout().unwrap();
    for i in [1, 2] {
        let f = c.field(i).unwrap();
        assert_eq!(f.slot.repr, Repr::Ref, "a nested record is a reference");
        assert_eq!(f.slot.storage().size(), 8);
        assert!(f.value_bit.is_none(), "its null is the null pointer");
    }
    // Three pointers after the header (and at most one word for the present
    // bit of `billing?`, should it not fit in the header): the nested
    // `Address` is not inlined.
    assert!(t[address].fields_layout().unwrap().size() as usize > HEADER_SIZE + 8);
    assert!(
        c.size() as usize <= HEADER_SIZE + 3 * 8 + 8,
        "Customer is {} bytes: the nested record is inlined",
        c.size()
    );
}

// ------------------------------------------------------------- the Bench line

/// The Bench line of T-RT-01: eight scalar fields fit, header included,
/// in at most 80 bytes. Asserted for eight fields of every
/// one-word scalar kind, plain, nullable (presence bits: plan ch. 4.5),
/// optional, and optional and nullable, and for mixtures.
///
/// Two-word scalars (`decimal`, a generated `id`) cannot meet the bound:
/// eight of them are 128 bytes of payload. For them the record wastes
/// nothing beyond the header (16 + 8 × 16 bytes).
#[test]
fn eight_scalar_fields_fit_in_80_bytes() {
    assert!(
        black_box(HEADER_SIZE) <= 16,
        "8 one-word fields leave 16 bytes for a header"
    );
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    for k in ONE_WORD {
        for (nullable, optional) in [(false, false), (true, false), (false, true), (true, true)] {
            let specs: Vec<FieldSpec<'_>> = names
                .iter()
                .map(|n| spec(n, Slot::new(Repr::Scalar(k), nullable), optional))
                .collect();
            let b = BodyLayout::record(&specs).unwrap();
            check_body(&b, &specs);
            assert!(
                b.size() <= 80,
                "8 × {k:?} (nullable {nullable}, optional {optional}): {} bytes",
                b.size()
            );
        }
    }
    // Mixtures: one of each one-word kind (the last two being enums),
    // alternately nullable, in several orders.
    let mixed: Vec<FieldSpec<'_>> = ONE_WORD
        .iter()
        .zip(names)
        .enumerate()
        .map(|(i, (k, n))| spec(n, Slot::new(Repr::Scalar(*k), i % 2 == 1), i % 3 == 2))
        .collect();
    let mut rev = mixed.clone();
    rev.reverse();
    for specs in [&mixed, &rev] {
        let b = BodyLayout::record(specs).unwrap();
        check_body(&b, specs);
        assert!(b.size() <= 80, "mixed: {} bytes", b.size());
    }
    // Through descriptors, as compiled code gets them.
    let mut db = DescBuilder::new();
    let all_int = db.add(
        "Eight",
        Kind::Record {
            fields: names
                .iter()
                .map(|n| FieldDecl::new(*n, TyRef::nullable(DescId::INT)))
                .collect(),
            row_of: None,
        },
    );
    let scalars = [
        DescId::BOOL,
        DescId::INT,
        DescId::FLOAT,
        DescId::TIME,
        DescId::DATE,
        DescId::DURATION,
        DescId::INT,
        DescId::FLOAT,
    ];
    let mixed_desc = db.add(
        "Mixed",
        Kind::Record {
            fields: names
                .iter()
                .zip(scalars)
                .map(|(n, d)| FieldDecl::new(*n, TyRef::nullable(d)))
                .collect(),
            row_of: None,
        },
    );
    let t = db.build().unwrap();
    for id in [all_int, mixed_desc] {
        let size = t[id].fields_layout().unwrap().size();
        assert!(size <= 80, "{}: {size} bytes", t[id].name());
    }
    // Two-word scalars: no waste.
    for k in TWO_WORD {
        let specs: Vec<FieldSpec<'_>> = names
            .iter()
            .map(|n| spec(n, Slot::scalar(k), false))
            .collect();
        let b = BodyLayout::record(&specs).unwrap();
        assert_eq!(b.size() as usize, HEADER_SIZE + 8 * 16, "8 × {k:?}");
    }
}

// ------------------------------------------------------------- lists, bytes

/// Plan ch. 4.5: list elements take their element type's width; a list of
/// nullable scalars has a validity bitmap; a list of nullable references
/// keeps null pointers and no bitmap.
#[test]
fn lists_store_elements_at_their_width() {
    let mut slots: Vec<Slot> = Vec::new();
    for k in all_scalars() {
        slots.push(Slot::scalar(k));
        slots.push(Slot::new(Repr::Scalar(k), true));
    }
    slots.push(Slot::REF);
    slots.push(Slot::NULLABLE_REF);
    for slot in slots {
        let l = ListLayout::new(slot);
        assert_eq!(l.elem(), slot);
        // "Slot width" may be read as the storage width (a `bool` in one
        // byte) or as whole words; either way it lies between the two.
        let w = l.elem_size();
        assert!(
            w >= slot.storage().size() as usize && w <= 8 * slot.storage().words() as usize,
            "{slot:?}: {w} bytes per element"
        );
        assert_eq!(
            l.has_bitmap(),
            slot.nullable && !slot.storage().is_ref(),
            "{slot:?}: a bitmap exactly for nullable scalars"
        );
        for cap in [0usize, 1, 3, 63, 64, 65, 200] {
            let size = l.size(cap).unwrap();
            assert_eq!(size % OBJECT_ALIGN, 0, "{slot:?} cap {cap}");
            assert!(
                l.elem_offset(0) >= HEADER_SIZE,
                "elements follow the header"
            );
            for i in 0..cap {
                let at = l.elem_offset(i);
                assert_eq!(at % slot.storage().align() as usize, 0, "aligned");
                assert_eq!(l.elem_offset(i + 1) - at, w, "contiguous");
            }
            assert!(l.elem_offset(cap) <= size);
            if l.has_bitmap() {
                assert!(l.bitmap_offset(cap) >= l.elem_offset(cap));
                assert_eq!(l.bitmap_offset(cap) % 8, 0);
                let mut seen = BTreeSet::new();
                for i in 0..cap {
                    let (off, bit) = l.bit_of(cap, i);
                    assert!(bit < 64 && off % 8 == 0);
                    assert!(off >= l.elem_offset(cap) && off + 8 <= size);
                    assert!(seen.insert((off, bit)), "bit of element {i} shared");
                }
                // One bit per element, rounded up to whole words.
                let elems = l.elem_offset(cap) - l.elem_offset(0);
                assert!(
                    size <= (l.elem_offset(0) + elems).next_multiple_of(8) + 8 * cap.div_ceil(64)
                );
            } else {
                assert_eq!(size, l.elem_offset(cap).next_multiple_of(8), "no waste");
            }
        }
    }
    // Where slot width and storage width agree, the width is exact.
    let exact = [
        (ScalarKind::Int, 8),
        (ScalarKind::Float, 8),
        (ScalarKind::Time, 8),
        (ScalarKind::Duration, 8),
        (ScalarKind::Decimal, 16),
        (ScalarKind::Uuid, 16),
    ];
    for (k, w) in exact {
        assert_eq!(ListLayout::new(Slot::scalar(k)).elem_size(), w, "{k:?}");
    }
    assert_eq!(ListLayout::new(Slot::REF).elem_size(), 8);
}

/// `str`, `bytes` and `secret` bodies: the header, then the bytes.
#[test]
fn byte_strings_hold_their_bytes_after_the_header() {
    assert!(black_box(BYTES_DATA_OFFSET) >= HEADER_SIZE);
    for len in [0usize, 1, 7, 8, 9, 100, 4096] {
        let size = bytes_size(len).unwrap();
        assert!(size >= BYTES_DATA_OFFSET + len);
        assert!(
            size < BYTES_DATA_OFFSET + len + 8,
            "no more than padding to 8"
        );
        assert_eq!(size % OBJECT_ALIGN, 0);
    }
}

/// §1.4: at least 2³¹ − 1 bytes in a `str` or `bytes`, 2³¹ − 1 elements in
/// a list, 255 fields in a record, 255 cases in an enum, 255 parameters in
/// a function.
#[test]
fn limits_of_1_4() {
    let max = (1usize << 31) - 1;
    assert!(bytes_size(max).is_some(), "a str of 2³¹ − 1 bytes");
    for slot in [
        Slot::scalar(ScalarKind::Bool),
        Slot::new(Repr::Scalar(ScalarKind::Decimal), true),
        Slot::NULLABLE_REF,
    ] {
        assert!(
            ListLayout::new(slot).size(max).is_some(),
            "a list of 2³¹ − 1 {slot:?}"
        );
    }

    let names: Vec<String> = (0..255).map(|i| format!("f{i:03}")).collect();
    let specs: Vec<FieldSpec<'_>> = names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            let slot = match i % 4 {
                0 => Slot::scalar(ScalarKind::Int),
                1 => Slot::new(Repr::Scalar(ScalarKind::Decimal), true),
                2 => Slot::REF,
                _ => Slot::new(Repr::Scalar(ScalarKind::Bool), true),
            };
            spec(n, slot, i % 5 == 0)
        })
        .collect();
    let b = BodyLayout::record(&specs).expect("255 fields");
    check_body(&b, &specs);
    check_body(&BodyLayout::closure(&specs).expect("255 captures"), &specs);

    let mut db = DescBuilder::new();
    let cases: Box<[Box<str>]> = (0..255).map(|i| format!("c{i}").into()).collect();
    let e = db.add("E", Kind::PlainEnum { cases });
    let f = db.add(
        "(int, …) -> int",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT); 255].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let r = db.add(
        "R255",
        Kind::Record {
            fields: names
                .iter()
                .map(|n| FieldDecl::new(n.as_str(), TyRef::nullable(DescId::INT)))
                .collect(),
            row_of: None,
        },
    );
    let t = db.build().expect("255 cases, parameters and fields");
    assert_eq!(t[e].slot(false).words(), 1, "a plain enum of 255 cases");
    assert!(matches!(t[f].kind(), Kind::Function { params, .. } if params.len() == 255));
    assert_eq!(t[r].fields_layout().unwrap().fields().len(), 255);
}

// ------------------------------------------------------------- headers

/// Plan ch. 4.5: "objects with a header holding a non-atomic count and a
/// descriptor pointer". The count, the kind-specific word and the pointer
/// occupy disjoint bytes of the header; the pointer is aligned; the header
/// is at most 16 bytes (the Bench bound leaves no more).
#[test]
fn the_header_holds_a_count_and_a_descriptor_pointer() {
    assert!(black_box(HEADER_SIZE) <= 16);
    assert_eq!(size_of::<ObjHeader>(), HEADER_SIZE);
    assert!(align_of::<ObjHeader>() <= OBJECT_ALIGN);
    assert!(OBJECT_ALIGN >= align_of::<*const u8>());
    let mut parts = [
        (COUNT_OFFSET, COUNT_OFFSET + 4, "count"),
        (AUX_OFFSET, AUX_OFFSET + 4, "aux"),
        (DESC_OFFSET, DESC_OFFSET + 8, "descriptor"),
    ];
    parts.sort();
    for p in parts {
        assert!(p.1 <= HEADER_SIZE, "{} inside the header", p.2);
    }
    for w in parts.windows(2) {
        assert!(w[0].1 <= w[1].0, "{} and {} overlap", w[0].2, w[1].2);
    }
    assert_eq!(DESC_OFFSET % align_of::<*const u8>(), 0);
}

/// The count is not atomic (plan ch. 4.5: "a task never leaves its
/// worker"), so a header cannot be shared between threads, and region
/// values cannot be sent to another thread.
#[test]
fn counts_and_region_values_stay_on_their_thread() {
    assert!(
        !black_box(SyncProbe::<ObjHeader>::SYNC),
        "a header is not Sync"
    );
    assert!(!black_box(Probe::<Val<'static>>::SEND), "a Val is not Send");
    assert!(
        !black_box(Probe::<Owned<'static>>::SEND),
        "an Owned is not Send"
    );
    assert!(
        !black_box(SyncProbe::<Val<'static>>::SYNC),
        "a Val is not Sync"
    );
    // The probe answers true when the bound holds.
    assert!(black_box(SyncProbe::<u8>::SYNC && Probe::<u8>::SEND));
    // Descriptors are shared by every worker (immutable data).
    assert!(black_box(SyncProbe::<ryo_rt::desc::DescTable>::SYNC));
    assert!(black_box(Probe::<ryo_rt::desc::DescTable>::SEND));
}

/// Whether `null` is allowed is all that a use of a type adds to the type:
/// a second `?` adds nothing (§5.2(2)), and a refined type is stored as its
/// base (§5.5(3)). Opaque standard types of both classes (§5.14) are
/// references.
#[test]
fn nullable_and_opaque_uses() {
    let mut b = DescBuilder::new();
    let password = b.add(
        "Password",
        Kind::Opaque {
            class: OpaqueClass::Data {
                encodable: false,
                constant_time: true,
            },
        },
    );
    let socket = b.add(
        "Socket<str, str>",
        Kind::Opaque {
            class: OpaqueClass::Handle,
        },
    );
    let t = b.build().unwrap();
    for id in [password, socket] {
        assert_eq!(t[id].slot(false), Slot::REF);
        assert_eq!(t[id].slot(true), Slot::NULLABLE_REF);
    }
    assert_eq!(
        TyRef::nullable(DescId::INT),
        TyRef {
            desc: DescId::INT,
            nullable: true
        }
    );
}
