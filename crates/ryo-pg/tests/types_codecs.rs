//! The codecs without a server: their bytes against the ones PostgreSQL
//! documents and sends, their limits, and that no bytes make a decoder
//! panic. (`tests/conn_live` compares them with a real server.)

use num_bigint::{BigInt, Sign};
use proptest::prelude::*;
use ryo_pg::api::{Column, Params, Rows, TypeOid};
use ryo_pg::types::{
    Array, Bool, Bytea, Codec, Date, DecodeError, EncodeError, Float8, Int8, Jsonb, Numeric, Text,
    Timestamptz, Uuid, check_column, push, push_array, read, read_array,
};

fn encode<C: Codec>(value: C::Value<'_>) -> Vec<u8> {
    C::check(value).unwrap();
    // Encoders only append: what is there stays.
    let mut out = b"before".to_vec();
    C::write(value, &mut out);
    assert!(out.starts_with(b"before"));
    out.split_off(6)
}

/// The value has these bytes, and these bytes have the value.
fn both<'a, C: Codec>(value: C::Value<'a>, bytes: &'a [u8])
where
    C::Value<'a>: PartialEq + std::fmt::Debug,
{
    assert_eq!(encode::<C>(value), bytes, "{value:?}");
    assert_eq!(C::decode(bytes), Ok(value), "{bytes:02x?}");
}

const DAY: i64 = 86_400_000_000;

#[test]
fn the_types_have_the_types_of_the_storage_table() {
    fn oids<C: Codec>() -> (u32, u32) {
        (C::OID.0, C::ARRAY_OID.0)
    }
    // From `pg_type`; the live tests ask the server.
    assert_eq!(oids::<Bool>(), (16, 1000));
    assert_eq!(oids::<Int8>(), (20, 1016));
    assert_eq!(oids::<Numeric>(), (1700, 1231));
    assert_eq!(oids::<Float8>(), (701, 1022));
    assert_eq!(oids::<Text>(), (25, 1009));
    assert_eq!(oids::<Bytea>(), (17, 1001));
    assert_eq!(oids::<Timestamptz>(), (1184, 1185));
    assert_eq!(oids::<Date>(), (1082, 1182));
    assert_eq!(oids::<Uuid>(), (2950, 2951));
    assert_eq!(oids::<Jsonb>(), (3802, 3807));
}

#[test]
fn fixed_sizes() {
    both::<Bool>(false, &[0]);
    both::<Bool>(true, &[1]);
    both::<Int8>(0, &[0; 8]);
    both::<Int8>(-1, &[0xFF; 8]);
    both::<Int8>(i64::MAX, &[0x7F, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]);
    both::<Int8>(i64::MIN, &[0x80, 0, 0, 0, 0, 0, 0, 0]);
    let uuid = std::array::from_fn(|i| i as u8 * 17);
    both::<Uuid>(uuid, &uuid);
    for len in [0, 1, 2, 3, 4, 5, 7, 9, 15, 17] {
        let bytes = vec![0; len];
        assert_eq!(Int8::decode(&bytes), Err(DecodeError::Malformed), "{len}");
        assert_eq!(Float8::decode(&bytes), Err(DecodeError::Malformed), "{len}");
        assert_eq!(
            Timestamptz::decode(&bytes),
            Err(DecodeError::Malformed),
            "{len}"
        );
        assert_eq!(Uuid::decode(&bytes), Err(DecodeError::Malformed), "{len}");
        if len != 4 {
            assert_eq!(Date::decode(&bytes), Err(DecodeError::Malformed), "{len}");
        }
        if len != 1 {
            assert_eq!(Bool::decode(&bytes), Err(DecodeError::Malformed), "{len}");
        }
    }
    assert_eq!(Bool::decode(&[2]), Err(DecodeError::Malformed));
}

#[test]
fn floating_point() {
    both::<Float8>(1.0, &[0x3F, 0xF0, 0, 0, 0, 0, 0, 0]);
    for value in [
        0.0,
        f64::MIN,
        f64::MAX,
        f64::MIN_POSITIVE,
        5e-324,
        f64::INFINITY,
        f64::NEG_INFINITY,
    ] {
        both::<Float8>(value, &value.to_be_bytes());
    }
    // The sign of zero is kept.
    assert_eq!(encode::<Float8>(-0.0), [0x80, 0, 0, 0, 0, 0, 0, 0]);
    assert!(
        Float8::decode(&(-0.0_f64).to_be_bytes())
            .unwrap()
            .is_sign_negative()
    );
    // Every NaN is one.
    for bits in [
        0x7FF8_0000_0000_0001_u64,
        0xFFF8_0000_0000_0000,
        0x7FF0_0000_0000_0001,
        u64::MAX,
    ] {
        let read = Float8::decode(&bits.to_be_bytes()).unwrap();
        assert_eq!(read.to_bits(), f64::NAN.to_bits(), "{bits:x}");
        assert_eq!(
            encode::<Float8>(f64::from_bits(bits)),
            f64::NAN.to_be_bytes()
        );
    }
}

/// §17.8(7).
#[test]
fn text_with_nul_is_an_error_of_its_own() {
    both::<Text>("", b"");
    both::<Text>("Zoë 🦀", "Zoë 🦀".as_bytes());
    for (text, offset) in [("\0", 0), ("ab\0", 2), ("ë\0\0", 2)] {
        assert_eq!(Text::check(text), Err(EncodeError::Nul { offset }));
        let mut params = Params::new();
        params.push_null(TypeOid::BOOL);
        let before = params.clone();
        assert_eq!(
            push::<Text>(&mut params, Some(text)),
            Err(EncodeError::Nul { offset })
        );
        let array = [Some("fine"), None, Some(text)];
        assert_eq!(
            push_array::<Text>(&mut params, array),
            Err(EncodeError::Nul { offset })
        );
        assert_eq!(params, before, "a refused value leaves nothing");
    }
    // Not U+0000, only like it.
    both::<Text>(r"\0 \u0000 %00", br"\0 \u0000 %00");
    for bytes in [&[0xFF][..], &[0xC3], &[0xED, 0xA0, 0x80], &[0xC0, 0x80]] {
        assert_eq!(
            Text::decode(bytes),
            Err(DecodeError::Malformed),
            "{bytes:02x?}"
        );
    }
    both::<Bytea>(&[], &[]);
    both::<Bytea>(&[0, 0xFF, 0], &[0, 0xFF, 0]);
}

#[test]
fn json() {
    both::<Jsonb>(r#"{"a": [1, null]}"#, b"\x01{\"a\": [1, null]}");
    both::<Jsonb>(r#""\\u0000""#, b"\x01\"\\\\u0000\"");
    assert_eq!(
        Jsonb::check(r#"["\u0000"]"#),
        Err(EncodeError::Nul { offset: 2 })
    );
    assert_eq!(Jsonb::check("\"\0\""), Err(EncodeError::Nul { offset: 1 }));
    for bytes in [&b""[..], b"\0{}", b"\x02{}", b"{}", b"\x01\xFF"] {
        assert_eq!(
            Jsonb::decode(bytes),
            Err(DecodeError::Malformed),
            "{bytes:02x?}"
        );
    }
}

/// The range of §6.8, and one step beyond it on both sides.
#[test]
fn times_and_dates_have_the_range_of_the_language() {
    // 2000-01-01T00:00:00Z is the server's zero.
    both::<Timestamptz>(946_684_800_000_000, &[0; 8]);
    both::<Timestamptz>(946_684_799_999_999, &[0xFF; 8]);
    both::<Timestamptz>(0, &(-946_684_800_000_000_i64).to_be_bytes());
    both::<Date>(10_957, &[0; 4]);
    both::<Date>(0, &(-10_957_i32).to_be_bytes());

    // Worked out from the calendar, not from the codec: days from
    // 0001-01-01 to 1970-01-01, and from there to 9999-12-31.
    let days = |years: i32| years * 365 + years / 4 - years / 100 + years / 400;
    let first = -days(1969);
    let last = days(9999) - days(1969) - 1;
    assert_eq!((Date::MIN, Date::MAX), (first, last));
    assert_eq!(Timestamptz::MIN, i64::from(first) * DAY);
    assert_eq!(Timestamptz::MAX, (i64::from(last) + 1) * DAY - 1);

    for value in [Date::MIN, Date::MAX, -1, 1] {
        assert_eq!(Date::decode(&encode::<Date>(value)), Ok(value));
    }
    for value in [Timestamptz::MIN, Timestamptz::MAX, -1, 1] {
        assert_eq!(
            Timestamptz::decode(&encode::<Timestamptz>(value)),
            Ok(value)
        );
    }
    for value in [Date::MIN - 1, Date::MAX + 1, i32::MIN, i32::MAX] {
        assert_eq!(Date::check(value), Err(EncodeError::OutOfRange), "{value}");
    }
    for value in [
        Timestamptz::MIN - 1,
        Timestamptz::MAX + 1,
        i64::MIN,
        i64::MAX,
    ] {
        assert_eq!(
            Timestamptz::check(value),
            Err(EncodeError::OutOfRange),
            "{value}"
        );
    }
    for wire in [
        Date::MIN - 10_958,
        Date::MAX - 10_956,
        i32::MIN + 1,
        i32::MAX - 1,
    ] {
        assert_eq!(
            Date::decode(&wire.to_be_bytes()),
            Err(DecodeError::OutOfRange),
            "{wire}"
        );
    }
    let epoch = 946_684_800_000_000;
    for wire in [
        Timestamptz::MIN - epoch - 1,
        Timestamptz::MAX - epoch + 1,
        i64::MIN + 1,
        i64::MAX - 1,
    ] {
        assert_eq!(
            Timestamptz::decode(&wire.to_be_bytes()),
            Err(DecodeError::OutOfRange),
            "{wire}"
        );
    }
    // `infinity` and `-infinity`.
    for wire in [i32::MIN, i32::MAX] {
        assert_eq!(
            Date::decode(&wire.to_be_bytes()),
            Err(DecodeError::NotFinite)
        );
    }
    for wire in [i64::MIN, i64::MAX] {
        assert_eq!(
            Timestamptz::decode(&wire.to_be_bytes()),
            Err(DecodeError::NotFinite)
        );
    }
}

// ── numeric ─────────────────────────────────────────────────────────────────

/// The binary form of a `numeric` from its parts.
fn numeric(weight: i16, sign: u16, scale: u16, digits: &[u16]) -> Vec<u8> {
    let header = [digits.len() as u16, weight as u16, sign, scale];
    header
        .iter()
        .chain(digits)
        .flat_map(|word| word.to_be_bytes())
        .collect()
}

const ONE: i128 = 1_000_000_000_000_000_000;

/// The bytes that PostgreSQL 17 gives for `numeric_send(x::numeric(39, 18))`.
/// The live tests ask the server at hand for them again.
#[test]
fn numeric_has_the_servers_own_form() {
    both::<Numeric>(0, &numeric(0, 0, 18, &[]));
    both::<Numeric>(ONE, &numeric(0, 0, 18, &[1]));
    both::<Numeric>(-ONE, &numeric(0, 0x4000, 18, &[1]));
    both::<Numeric>(1, &numeric(-5, 0, 18, &[100]));
    both::<Numeric>(-99, &numeric(-5, 0x4000, 18, &[9900]));
    both::<Numeric>(100, &numeric(-4, 0, 18, &[1]));
    both::<Numeric>(10_000 * ONE, &numeric(1, 0, 18, &[1]));
    both::<Numeric>(12_345 * ONE + ONE / 2, &numeric(1, 0, 18, &[1, 2345, 5000]));
    both::<Numeric>(
        i128::MAX,
        &numeric(
            5,
            0,
            18,
            &[1, 7014, 1183, 4604, 6923, 1731, 6873, 371, 5884, 1057, 2700],
        ),
    );
    both::<Numeric>(
        i128::MIN,
        &numeric(
            5,
            0x4000,
            18,
            &[1, 7014, 1183, 4604, 6923, 1731, 6873, 371, 5884, 1057, 2800],
        ),
    );
}

#[test]
fn numeric_of_any_scale_is_read() {
    // `numeric(21 + n, n)`: the server gives the scale and no zeros.
    for (scale, digits, expected) in [
        (0, &[42][..], 42 * ONE),
        (2, &[42, 1500], 42 * ONE + 15 * ONE / 100),
        (4, &[42, 1500], 42 * ONE + 15 * ONE / 100),
    ] {
        assert_eq!(Numeric::decode(&numeric(0, 0, scale, digits)), Ok(expected));
    }
    // A form the server does not send, of a number that it does: zeros at
    // both ends, and past the 18th place.
    let zeros = [0, 0, 7, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(Numeric::decode(&numeric(2, 0, 28, &zeros)), Ok(7 * ONE));
    assert_eq!(Numeric::decode(&numeric(900, 0x4000, 0, &[0, 0])), Ok(0));
    assert_eq!(Numeric::decode(&numeric(-900, 0, 18, &[])), Ok(0));
}

#[test]
fn numeric_refuses_each_thing_by_its_name() {
    for sign in [0xC000, 0xD000, 0xF000] {
        assert_eq!(
            Numeric::decode(&numeric(0, sign, 0, &[])),
            Err(DecodeError::NotFinite)
        );
    }
    let malformed = [
        vec![],
        vec![0; 7],
        numeric(0, 0, 0, &[1])[..9].to_vec(),
        [numeric(0, 0, 0, &[1]), vec![0]].concat(),
        numeric(0, 0, 0, &[10_000]),
        numeric(0, 0, 0, &[1, 2, 0xFFFF]),
        // Too large and malformed is malformed.
        numeric(9, 0, 0, &[1, 0xFFFF]),
        numeric(0, 0x8000, 0, &[1]),
        numeric(0, 0, 0x4000, &[1]),
        // No number, and malformed all the same.
        numeric(0, 0xC000, 0, &[10_000]),
        numeric(0, 0xD000, 0, &[1, 0xFFFF]),
        numeric(0, 0xF000, 0, &[1])[..9].to_vec(),
        [numeric(0, 0xC000, 0, &[]), vec![0]].concat(),
        // A count that is not the digits'.
        vec![0xFF, 0xFF, 0, 0, 0, 0, 0, 0],
        vec![0, 2, 0, 0, 0, 0, 0, 0, 0, 1],
    ];
    for bytes in malformed {
        assert_eq!(
            Numeric::decode(&bytes),
            Err(DecodeError::Malformed),
            "{bytes:02x?}"
        );
    }
    let max = [1, 7014, 1183, 4604, 6923, 1731, 6873, 371, 5884, 1057, 2700];
    let with = |digits: &[u16]| [&max[..10], digits].concat();
    for (sign, weight, digits) in [
        // One more than the largest, one less than the smallest.
        (0, 5, with(&[2800])),
        (0x4000, 5, with(&[2900])),
        (0, 5, vec![2]),
        (0, 6, vec![1]),
        (0x4000, i16::MAX, vec![1]),
        // Half to even goes up from the largest, which is odd, and out.
        (0, 5, with(&[2750])),
        (0x4000, 5, with(&[2850, 1])),
    ] {
        let bytes = numeric(weight, sign, 18, &digits);
        assert_eq!(
            Numeric::decode(&bytes),
            Err(DecodeError::OutOfRange),
            "{digits:?}"
        );
    }
    for (sign, digits, rounded) in [
        (0, with(&[2749, 9999]), i128::MAX),
        (0x4000, with(&[2850]), i128::MIN),
    ] {
        let bytes = numeric(5, sign, 22, &digits);
        assert_eq!(
            Numeric::decode(&bytes),
            Err(DecodeError::MorePlaces { rounded })
        );
    }
}

/// Half to even, on both sides of zero.
#[test]
fn more_than_18_places_gives_the_rounded_value_too() {
    let cases: [(&[u16], i128); 12] = [
        (&[1], 0),
        (&[50], 0),
        (&[50, 1], 1),
        (&[51], 1),
        (&[99, 9999], 1),
        (&[101], 1),
        (&[149, 9999, 9999], 1),
        (&[150], 2),
        (&[250], 2),
        (&[250, 0, 0, 1], 3),
        (&[350], 4),
        (&[9999], 100),
    ];
    for (digits, rounded) in cases {
        for (sign, rounded) in [(0, rounded), (0x4000, -rounded)] {
            let decoded = Numeric::decode(&numeric(-5, sign, 40, digits));
            assert_eq!(
                decoded,
                Err(DecodeError::MorePlaces { rounded }),
                "{digits:?}"
            );
        }
    }
    // Only digits far past the last place.
    let far = Numeric::decode(&numeric(-300, 0, 1_300, &[9999]));
    assert_eq!(far, Err(DecodeError::MorePlaces { rounded: 0 }));
    // From the 18th place up through every digit.
    let nines = numeric(0, 0, 20, &[9999, 9999, 9999, 9999, 9999, 9999]);
    assert_eq!(
        Numeric::decode(&nines),
        Err(DecodeError::MorePlaces {
            rounded: 10_000 * ONE
        })
    );
}

/// The exact value of a `numeric` as `value × 10⁻ˢᶜᵃˡᵉ`, by the definition
/// of the format and without the codec's shortcuts.
fn exact(weight: i16, digits: &[u16], negative: bool) -> (BigInt, u32) {
    // Enough places for the last digit, and at least 18.
    let lowest = i32::from(weight) - digits.len() as i32 + 1;
    let places = (-4 * lowest).max(18) as u32;
    let mut value = BigInt::from(0);
    for (index, digit) in digits.iter().enumerate() {
        let exponent = 4 * (i32::from(weight) - index as i32) + places as i32;
        value += BigInt::from(*digit) * BigInt::from(10).pow(exponent as u32);
    }
    (if negative { -value } else { value }, places)
}

/// What a decoder must say, worked out with whole numbers of any size.
fn expected(weight: i16, digits: &[u16], negative: bool) -> Result<i128, DecodeError> {
    let (value, places) = exact(weight, digits, negative);
    let unit = BigInt::from(10).pow(places - 18);
    let (magnitude, sign) = (value.magnitude().clone(), value.sign());
    let unit = unit.magnitude().clone();
    let (whole, rest) = (&magnitude / &unit, &magnitude % &unit);
    let twice = &rest * 2_u32;
    let up = twice > unit || (twice == unit && &whole % 2_u32 == 1_u32.into());
    let rounded = if up { whole + 1_u32 } else { whole };
    let rounded = BigInt::from_biguint(
        if sign == Sign::NoSign {
            Sign::Plus
        } else {
            sign
        },
        rounded,
    );
    let rounded = i128::try_from(rounded).map_err(|_| DecodeError::OutOfRange)?;
    match rest == 0_u32.into() {
        true => Ok(rounded),
        false => Err(DecodeError::MorePlaces { rounded }),
    }
}

fn decimals() -> impl Strategy<Value = i128> {
    prop_oneof![
        any::<i128>(),
        // Of every size, and with any number of zeros at the end.
        (any::<i128>(), 0_u32..127).prop_map(|(value, shift)| value >> shift),
        (any::<i128>(), 0_u32..38).prop_map(|(value, zeros)| {
            let unit = 10_i128.pow(zeros);
            value / unit * unit
        }),
        (0_i128..1_000).prop_map(|step| i128::MAX - step),
        (0_i128..1_000).prop_map(|step| i128::MIN + step),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(2_000))]

    /// Written, a decimal is the same number, in canonical form; read again
    /// it is the same decimal.
    #[test]
    fn every_decimal_is_written_exactly(value in decimals()) {
        let bytes = encode::<Numeric>(value);
        let words: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|two| u16::from_be_bytes(*two)).collect();
        let (header, digits) = words.split_at(4);
        prop_assert_eq!(usize::from(header[0]), digits.len());
        prop_assert_eq!(header[2], if value < 0 { 0x4000 } else { 0 });
        prop_assert_eq!(header[3], 18);
        prop_assert!(digits.iter().all(|digit| *digit < 10_000));
        prop_assert!(digits.first() != Some(&0) && digits.last() != Some(&0));
        let (written, places) = exact(header[1] as i16, digits, value < 0);
        prop_assert_eq!(written, BigInt::from(value) * BigInt::from(10).pow(places - 18));
        prop_assert_eq!(Numeric::decode(&bytes), Ok(value));
    }

    /// Any well-formed `numeric` is read as its definition says: exactly,
    /// rounded, or refused.
    #[test]
    fn every_numeric_is_read_by_its_definition(
        weight in -8_i16..8,
        digits in proptest::collection::vec(
            prop_oneof![3 => 0_u16..10_000, 1 => Just(0), 1 => Just(5_000), 1 => Just(50), 1 => Just(9_999)],
            0..14,
        ),
        negative: bool,
    ) {
        let sign = if negative { 0x4000 } else { 0 };
        let decoded = Numeric::decode(&numeric(weight, sign, 40, &digits));
        prop_assert_eq!(decoded, expected(weight, &digits, negative));
    }

    /// No bytes make a decoder panic, and what it reads can be written.
    #[test]
    fn no_bytes_make_a_decoder_panic(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        fn check<C: Codec>(bytes: &[u8]) {
            if let Ok(value) = C::decode(bytes)
                && C::check(value).is_ok()
            {
                encode::<C>(value);
            }
            if let Ok(array) = Array::<C>::decode(bytes) {
                assert!(array.iter().count() <= bytes.len());
            }
        }
        check::<Bool>(&bytes);
        check::<Int8>(&bytes);
        check::<Numeric>(&bytes);
        check::<Float8>(&bytes);
        check::<Text>(&bytes);
        check::<Bytea>(&bytes);
        check::<Timestamptz>(&bytes);
        check::<Date>(&bytes);
        check::<Uuid>(&bytes);
        check::<Jsonb>(&bytes);
    }

    /// A header that is right in part gets further into the decoders.
    #[test]
    fn no_damage_to_an_array_makes_its_decoder_panic(
        values in proptest::collection::vec(proptest::option::of(decimals()), 0..6),
        damage in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>()), 0..4),
        cut: prop::sample::Index,
    ) {
        let mut params = Params::new();
        push_array::<Numeric>(&mut params, values.iter().copied()).unwrap();
        let mut bytes = params.get(0).unwrap().value.unwrap().to_vec();
        for (at, byte) in damage {
            let at = at.index(bytes.len());
            bytes[at] = byte;
        }
        for bytes in [&bytes[..], &bytes[..cut.index(bytes.len() + 1)]] {
            if let Ok(array) = Array::<Numeric>::decode(bytes) {
                for element in array {
                    let _ = element;
                }
            }
        }
    }

    #[test]
    fn arrays_of_texts_come_back(values in proptest::collection::vec(proptest::option::of("[^\0]{0,20}"), 0..20)) {
        let borrowed = values.iter().map(|value| value.as_deref());
        let mut params = Params::new();
        push_array::<Text>(&mut params, borrowed.clone()).unwrap();
        let bytes = params.get(0).unwrap().value.unwrap();
        let array = Array::<Text>::decode(bytes).unwrap();
        prop_assert_eq!(array.len(), values.len());
        prop_assert!(array.iter().eq(borrowed.map(Ok)));
    }
}

// ── Arrays ──────────────────────────────────────────────────────────────────

fn words(words: &[i32]) -> Vec<u8> {
    words.iter().flat_map(|word| word.to_be_bytes()).collect()
}

fn array_of<C: Codec>(bytes: &[u8]) -> Result<Vec<Option<C::Value<'_>>>, DecodeError> {
    Array::<C>::decode(bytes)?.iter().collect()
}

#[test]
fn arrays_have_the_servers_own_form() {
    let cases: [(&[Option<bool>], Vec<u8>); 4] = [
        (&[], words(&[0, 0, 16])),
        (
            &[Some(true)],
            [words(&[1, 0, 16, 1, 1, 1]), vec![1]].concat(),
        ),
        (&[None], words(&[1, 1, 16, 1, 1, -1])),
        (
            &[Some(false), None, Some(true)],
            [
                words(&[1, 1, 16, 3, 1, 1]),
                vec![0],
                words(&[-1, 1]),
                vec![1],
            ]
            .concat(),
        ),
    ];
    for (values, bytes) in cases {
        let mut params = Params::new();
        push_array::<Bool>(&mut params, values.iter().copied()).unwrap();
        let param = params.get(0).unwrap();
        assert_eq!(
            (param.ty, param.value),
            (TypeOid::BOOL_ARRAY, Some(&bytes[..]))
        );
        assert_eq!(array_of::<Bool>(&bytes), Ok(values.to_vec()));
    }
    // A lower bound of its own, and a flag without a null: both are the
    // server's right.
    let bytes = [words(&[1, 1, 16, 1, -5, 1]), vec![1]].concat();
    assert_eq!(array_of::<Bool>(&bytes), Ok(vec![Some(true)]));
}

#[test]
fn arrays_that_are_none_are_refused() {
    let wrong_type = DecodeError::WrongType {
        expected: TypeOid::BOOL,
        found: TypeOid(20),
    };
    let one = [1_u8];
    let cases = [
        (vec![], DecodeError::Malformed),
        (words(&[0, 0]), DecodeError::Malformed),
        (words(&[0, 0, 16, 0]), DecodeError::Malformed),
        (words(&[0, 2, 16]), DecodeError::Malformed),
        (words(&[-1, 0, 16]), DecodeError::Malformed),
        (words(&[7, 0, 16]), DecodeError::Malformed),
        (words(&[0, 0, 20]), wrong_type),
        (words(&[1, 0, 16]), DecodeError::Malformed),
        (words(&[1, 0, 16, 1]), DecodeError::Malformed),
        (words(&[1, 0, 16, -1, 1]), DecodeError::Malformed),
        (words(&[1, 0, 16, 1, 1]), DecodeError::Malformed),
        // Two billion elements that are not there.
        (words(&[1, 1, 16, i32::MAX, 1, -1]), DecodeError::Malformed),
        (words(&[1, 0, 16, 1, 1, -1]), DecodeError::Malformed),
        (words(&[1, 1, 16, 1, 1, -2]), DecodeError::Malformed),
        (words(&[1, 0, 16, 1, 1, 1]), DecodeError::Malformed),
        (
            [&words(&[1, 0, 16, 1, 1, 1])[..], &one, &one].concat(),
            DecodeError::Malformed,
        ),
        (
            words(&[2, 0, 16, 1, 1, 1, 1, 1]),
            DecodeError::Dimensions { found: 2 },
        ),
    ];
    for (bytes, expected) in cases {
        assert_eq!(array_of::<Bool>(&bytes), Err(expected), "{bytes:02x?}");
    }
    // A bad element is an error of its own; the others can be read.
    let bytes = [words(&[1, 0, 16, 2, 1, 1]), vec![9], words(&[1]), vec![1]].concat();
    let elements: Vec<_> = Array::<Bool>::decode(&bytes).unwrap().iter().collect();
    assert_eq!(elements, [Err(DecodeError::Malformed), Ok(Some(true))]);
}

// ── Rows ────────────────────────────────────────────────────────────────────

/// A `null` in every position, of every type; and the type of each column is
/// checked.
#[test]
fn a_null_is_a_null_in_every_column() {
    let columns = [
        Bool::OID,
        Int8::OID,
        Numeric::OID,
        Float8::OID,
        Text::OID,
        Bytea::OID,
        Timestamptz::OID,
        Date::OID,
        Uuid::OID,
        Jsonb::OID,
    ];
    let mut rows = Rows::new(columns.iter().map(|ty| Column::new("c", *ty)).collect());
    for null in 0..columns.len() {
        let mut params = Params::new();
        let at = |index: usize| index != null;
        push::<Bool>(&mut params, at(0).then_some(true)).unwrap();
        push::<Int8>(&mut params, at(1).then_some(-5)).unwrap();
        push::<Numeric>(&mut params, at(2).then_some(i128::MIN)).unwrap();
        push::<Float8>(&mut params, at(3).then_some(0.5)).unwrap();
        push::<Text>(&mut params, at(4).then_some("")).unwrap();
        push::<Bytea>(&mut params, at(5).then_some(&[][..])).unwrap();
        push::<Timestamptz>(&mut params, at(6).then_some(0)).unwrap();
        push::<Date>(&mut params, at(7).then_some(0)).unwrap();
        push::<Uuid>(&mut params, at(8).then_some([7; 16])).unwrap();
        push::<Jsonb>(&mut params, at(9).then_some("null")).unwrap();
        assert!(params.iter().map(|param| param.ty).eq(columns));
        rows.push_row(params.iter().map(|param| param.value))
            .unwrap();
    }
    for (null, row) in rows.iter().enumerate() {
        let at = |index: usize| index != null;
        assert_eq!(read::<Bool>(&row, 0), Ok(at(0).then_some(true)));
        assert_eq!(read::<Int8>(&row, 1), Ok(at(1).then_some(-5)));
        assert_eq!(read::<Numeric>(&row, 2), Ok(at(2).then_some(i128::MIN)));
        assert_eq!(read::<Float8>(&row, 3), Ok(at(3).then_some(0.5)));
        // Empty, and the JSON null, are not SQL's `NULL`.
        assert_eq!(read::<Text>(&row, 4), Ok(at(4).then_some("")));
        assert_eq!(read::<Bytea>(&row, 5), Ok(at(5).then_some(&[][..])));
        assert_eq!(read::<Timestamptz>(&row, 6), Ok(at(6).then_some(0)));
        assert_eq!(read::<Date>(&row, 7), Ok(at(7).then_some(0)));
        assert_eq!(read::<Uuid>(&row, 8), Ok(at(8).then_some([7; 16])));
        assert_eq!(read::<Jsonb>(&row, 9), Ok(at(9).then_some("null")));
    }

    fn check<C: Codec>(rows: &Rows, own: usize) {
        for (index, column) in rows.columns().iter().enumerate() {
            let expected = match index == own {
                true => Ok(()),
                false => Err(DecodeError::WrongType {
                    expected: C::OID,
                    found: column.ty(),
                }),
            };
            assert_eq!(check_column::<C>(rows.columns(), index), expected);
            for row in rows.iter() {
                assert_eq!(read::<C>(&row, index).map(|_| ()), expected);
                let not_an_array = DecodeError::WrongType {
                    expected: C::ARRAY_OID,
                    found: column.ty(),
                };
                assert_eq!(read_array::<C>(&row, index).map(|_| ()), Err(not_an_array));
            }
        }
        let missing = DecodeError::NoColumn { index: 10 };
        assert_eq!(check_column::<C>(rows.columns(), 10), Err(missing));
    }
    check::<Bool>(&rows, 0);
    check::<Int8>(&rows, 1);
    check::<Numeric>(&rows, 2);
    check::<Float8>(&rows, 3);
    check::<Text>(&rows, 4);
    check::<Bytea>(&rows, 5);
    check::<Timestamptz>(&rows, 6);
    check::<Date>(&rows, 7);
    check::<Uuid>(&rows, 8);
    check::<Jsonb>(&rows, 9);
}

/// The texts name what is wrong, and never the value.
#[test]
fn errors_have_texts() {
    let texts = [
        EncodeError::Nul { offset: 3 }.to_string(),
        EncodeError::OutOfRange.to_string(),
        EncodeError::TooLong.to_string(),
        DecodeError::WrongType {
            expected: TypeOid::TEXT,
            found: TypeOid::INT8,
        }
        .to_string(),
        DecodeError::Malformed.to_string(),
        DecodeError::NotFinite.to_string(),
        DecodeError::OutOfRange.to_string(),
        DecodeError::MorePlaces { rounded: 123_456 }.to_string(),
        DecodeError::Dimensions { found: 2 }.to_string(),
        DecodeError::NoColumn { index: 1 }.to_string(),
    ];
    let mut different: Vec<_> = texts.iter().collect();
    different.sort();
    different.dedup();
    assert_eq!(different.len(), texts.len());
    assert!(!texts.iter().any(|text| text.contains("123456")));
}
