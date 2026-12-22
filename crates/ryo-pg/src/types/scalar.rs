//! The codecs of every type but `numeric`.

use super::{Codec, DecodeError, EncodeError, exactly};
use crate::api::TypeOid;

/// `boolean`: one byte, 0 or 1.
#[derive(Clone, Copy, Debug)]
pub enum Bool {}

impl Codec for Bool {
    const OID: TypeOid = TypeOid::BOOL;
    const ARRAY_OID: TypeOid = TypeOid::BOOL_ARRAY;
    type Value<'a> = bool;

    #[inline]
    fn check(_: bool) -> Result<(), EncodeError> {
        Ok(())
    }

    #[inline]
    fn write(value: bool, out: &mut Vec<u8>) {
        out.push(u8::from(value));
    }

    #[inline]
    fn decode(bytes: &[u8]) -> Result<bool, DecodeError> {
        match bytes {
            [0] => Ok(false),
            [1] => Ok(true),
            _ => Err(DecodeError::Malformed),
        }
    }
}

/// `bigint`: 64 bits, big-endian. Also a duration, as microseconds
/// (§17.8(2)).
#[derive(Clone, Copy, Debug)]
pub enum Int8 {}

impl Codec for Int8 {
    const OID: TypeOid = TypeOid::INT8;
    const ARRAY_OID: TypeOid = TypeOid::INT8_ARRAY;
    type Value<'a> = i64;

    #[inline]
    fn check(_: i64) -> Result<(), EncodeError> {
        Ok(())
    }

    #[inline]
    fn write(value: i64, out: &mut Vec<u8>) {
        out.extend_from_slice(&value.to_be_bytes());
    }

    #[inline]
    fn decode(bytes: &[u8]) -> Result<i64, DecodeError> {
        exactly(bytes).map(i64::from_be_bytes)
    }
}

/// `double precision`: the 64 bits of the IEEE 754 number, big-endian.
///
/// Every NaN is written, and read, as the one [`f64::NAN`]. Infinities and
/// the sign of zero are kept.
#[derive(Clone, Copy, Debug)]
pub enum Float8 {}

impl Float8 {
    #[inline]
    fn one_nan(value: f64) -> f64 {
        if value.is_nan() { f64::NAN } else { value }
    }
}

impl Codec for Float8 {
    const OID: TypeOid = TypeOid::FLOAT8;
    const ARRAY_OID: TypeOid = TypeOid::FLOAT8_ARRAY;
    type Value<'a> = f64;

    #[inline]
    fn check(_: f64) -> Result<(), EncodeError> {
        Ok(())
    }

    #[inline]
    fn write(value: f64, out: &mut Vec<u8>) {
        out.extend_from_slice(&Float8::one_nan(value).to_be_bytes());
    }

    #[inline]
    fn decode(bytes: &[u8]) -> Result<f64, DecodeError> {
        exactly(bytes).map(|bytes| Float8::one_nan(f64::from_be_bytes(bytes)))
    }
}

/// `text`: UTF-8 (§17.8(6)), without U+0000 (§17.8(7)).
#[derive(Clone, Copy, Debug)]
pub enum Text {}

impl Codec for Text {
    const OID: TypeOid = TypeOid::TEXT;
    const ARRAY_OID: TypeOid = TypeOid::TEXT_ARRAY;
    type Value<'a> = &'a str;

    #[inline]
    fn check(value: &str) -> Result<(), EncodeError> {
        no_nul(value)?;
        countable(value.as_bytes())
    }

    #[inline]
    fn write(value: &str, out: &mut Vec<u8>) {
        out.extend_from_slice(value.as_bytes());
    }

    #[inline]
    fn decode(bytes: &[u8]) -> Result<&str, DecodeError> {
        std::str::from_utf8(bytes).map_err(|_| DecodeError::Malformed)
    }
}

/// `bytea`: the bytes.
#[derive(Clone, Copy, Debug)]
pub enum Bytea {}

impl Codec for Bytea {
    const OID: TypeOid = TypeOid::BYTEA;
    const ARRAY_OID: TypeOid = TypeOid::BYTEA_ARRAY;
    type Value<'a> = &'a [u8];

    #[inline]
    fn check(value: &[u8]) -> Result<(), EncodeError> {
        countable(value)
    }

    #[inline]
    fn write(value: &[u8], out: &mut Vec<u8>) {
        out.extend_from_slice(value);
    }

    #[inline]
    fn decode(bytes: &[u8]) -> Result<&[u8], DecodeError> {
        Ok(bytes)
    }
}

/// `timestamptz`: microseconds from 2000-01-01T00:00:00Z on the wire, from
/// 1970-01-01T00:00:00Z here (§6.8(1)). The type has no time zone in it.
#[derive(Clone, Copy, Debug)]
pub enum Timestamptz {}

impl Timestamptz {
    /// The first instant of the year 0001.
    pub const MIN: i64 = Date::MIN as i64 * MICROS_PER_DAY;
    /// The last microsecond of the year 9999.
    pub const MAX: i64 = (Date::MAX as i64 + 1) * MICROS_PER_DAY - 1;
    /// 2000-01-01T00:00:00Z.
    const EPOCH: i64 = Date::EPOCH as i64 * MICROS_PER_DAY;
}

const MICROS_PER_DAY: i64 = 86_400_000_000;

impl Codec for Timestamptz {
    const OID: TypeOid = TypeOid::TIMESTAMPTZ;
    const ARRAY_OID: TypeOid = TypeOid::TIMESTAMPTZ_ARRAY;
    type Value<'a> = i64;

    #[inline]
    fn check(value: i64) -> Result<(), EncodeError> {
        if (Timestamptz::MIN..=Timestamptz::MAX).contains(&value) {
            Ok(())
        } else {
            Err(EncodeError::OutOfRange)
        }
    }

    #[inline]
    fn write(value: i64, out: &mut Vec<u8>) {
        // A value that `check` refuses may saturate; the server reads that
        // as an infinity.
        let value = value.saturating_sub(Timestamptz::EPOCH);
        out.extend_from_slice(&value.to_be_bytes());
    }

    #[inline]
    fn decode(bytes: &[u8]) -> Result<i64, DecodeError> {
        let wire = exactly(bytes).map(i64::from_be_bytes)?;
        match wire.checked_add(Timestamptz::EPOCH) {
            Some(value) if (Timestamptz::MIN..=Timestamptz::MAX).contains(&value) => Ok(value),
            _ if wire == i64::MAX || wire == i64::MIN => Err(DecodeError::NotFinite),
            _ => Err(DecodeError::OutOfRange),
        }
    }
}

/// `date`: days from 2000-01-01 on the wire, from 1970-01-01 here
/// (§6.8(2)).
#[derive(Clone, Copy, Debug)]
pub enum Date {}

impl Date {
    /// 0001-01-01.
    pub const MIN: i32 = -719_162;
    /// 9999-12-31.
    pub const MAX: i32 = 2_932_896;
    /// 2000-01-01.
    const EPOCH: i32 = 10_957;
}

impl Codec for Date {
    const OID: TypeOid = TypeOid::DATE;
    const ARRAY_OID: TypeOid = TypeOid::DATE_ARRAY;
    type Value<'a> = i32;

    #[inline]
    fn check(value: i32) -> Result<(), EncodeError> {
        if (Date::MIN..=Date::MAX).contains(&value) {
            Ok(())
        } else {
            Err(EncodeError::OutOfRange)
        }
    }

    #[inline]
    fn write(value: i32, out: &mut Vec<u8>) {
        // As for `timestamptz`.
        let value = value.saturating_sub(Date::EPOCH);
        out.extend_from_slice(&value.to_be_bytes());
    }

    #[inline]
    fn decode(bytes: &[u8]) -> Result<i32, DecodeError> {
        let wire = exactly(bytes).map(i32::from_be_bytes)?;
        match wire.checked_add(Date::EPOCH) {
            Some(value) if (Date::MIN..=Date::MAX).contains(&value) => Ok(value),
            _ if wire == i32::MAX || wire == i32::MIN => Err(DecodeError::NotFinite),
            _ => Err(DecodeError::OutOfRange),
        }
    }
}

/// `uuid`: its 16 bytes.
#[derive(Clone, Copy, Debug)]
pub enum Uuid {}

impl Codec for Uuid {
    const OID: TypeOid = TypeOid::UUID;
    const ARRAY_OID: TypeOid = TypeOid::UUID_ARRAY;
    type Value<'a> = [u8; 16];

    #[inline]
    fn check(_: [u8; 16]) -> Result<(), EncodeError> {
        Ok(())
    }

    #[inline]
    fn write(value: [u8; 16], out: &mut Vec<u8>) {
        out.extend_from_slice(&value);
    }

    #[inline]
    fn decode(bytes: &[u8]) -> Result<[u8; 16], DecodeError> {
        exactly(bytes)
    }
}

/// `jsonb`: a version byte, 1, and the JSON text.
///
/// The server keeps the value, not the text: it comes back with its own
/// spacing and order of keys. That the text is JSON is the caller's part,
/// and checked by the server. U+0000 is refused, written as itself or as
/// the escape `\u0000`: the server stores neither.
#[derive(Clone, Copy, Debug)]
pub enum Jsonb {}

/// The only version of the format there is.
const JSONB_VERSION: u8 = 1;

impl Codec for Jsonb {
    const OID: TypeOid = TypeOid::JSONB;
    const ARRAY_OID: TypeOid = TypeOid::JSONB_ARRAY;
    type Value<'a> = &'a str;

    fn check(value: &str) -> Result<(), EncodeError> {
        no_nul(value)?;
        if let Some(offset) = escaped_nul(value.as_bytes()) {
            return Err(EncodeError::Nul { offset });
        }
        // One byte more, for the version.
        match value.len() < i32::MAX as usize {
            true => Ok(()),
            false => Err(EncodeError::TooLong),
        }
    }

    #[inline]
    fn write(value: &str, out: &mut Vec<u8>) {
        out.push(JSONB_VERSION);
        out.extend_from_slice(value.as_bytes());
    }

    #[inline]
    fn decode(bytes: &[u8]) -> Result<&str, DecodeError> {
        match bytes {
            [JSONB_VERSION, text @ ..] => Text::decode(text),
            _ => Err(DecodeError::Malformed),
        }
    }
}

#[inline]
fn no_nul(value: &str) -> Result<(), EncodeError> {
    match value.as_bytes().iter().position(|byte| *byte == 0) {
        Some(offset) => Err(EncodeError::Nul { offset }),
        None => Ok(()),
    }
}

/// Where the escape `\u0000` stands in a JSON text. A backslash escapes the
/// character after it, so `\\u0000` is a backslash and five characters.
fn escaped_nul(json: &[u8]) -> Option<usize> {
    let mut at = 0;
    while let Some(next) = json
        .get(at..)
        .and_then(|rest| rest.iter().position(|byte| *byte == b'\\'))
    {
        let escape = at + next;
        if json[escape + 1..].starts_with(b"u0000") {
            return Some(escape);
        }
        at = escape + 2;
    }
    None
}

/// Whether the protocol, which counts a value's bytes in 31 bits, can carry
/// so many.
#[inline]
fn countable(value: &[u8]) -> Result<(), EncodeError> {
    if value.len() <= i32::MAX as usize {
        Ok(())
    } else {
        Err(EncodeError::TooLong)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_escape_of_nul_is_found_and_nothing_like_it() {
        let found = [
            (r#""\u0000""#, Some(1)),
            (r#"{"a\u0000":1}"#, Some(3)),
            (r#""\\\u0000""#, Some(3)),
            (r#""\n\u0000""#, Some(3)),
            (r#""\u0001\u0000""#, Some(7)),
            (r#""\\u0000""#, None),
            (r#""\\\\u0000""#, None),
            (r#""\u00000""#, Some(1)),
            (r#""\u0001""#, None),
            (r#""\u0010""#, None),
            (r#""u0000""#, None),
            (r#""\u000""#, None),
            ("\\", None),
            ("", None),
        ];
        for (json, expected) in found {
            assert_eq!(escaped_nul(json.as_bytes()), expected, "{json}");
        }
    }
}
