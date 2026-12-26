//! The text form of a value (§24.2, §17.4, Annex B.2; task T-CD-02): how a
//! path, a query string, a form, the environment, a hole of a string and a
//! key of a JSON object write a value, and how they read it back.
//!
//! [`read`] and [`write`](write()) go by the descriptor of the type, so there
//! is one function each and no list of types anywhere else. They stand in
//! this crate, and not beside the decoders of `ryo-codec`, because holes,
//! `str(x)`, `T.parse` and `T.id` run in the interpreter and in native code,
//! which do not depend on that crate. Its decoders call this module.
//!
//! # Who has a form
//!
//! `bool`, `int`, `decimal`, `float`, `str`, `date`, `time`, `duration`, every
//! `id` and every plain enum, in both directions. A `secret` is read and never
//! written (§6.9). Nothing else has one here: [`ReadError::NoForm`] and
//! `false`. `Path` and `Url` have a text form, but their values belong to
//! another module, which writes them by the hook of their descriptor
//! ([`crate::desc::WriteHook`]).
//!
//! # Strict
//!
//! A text is read exactly as it stands: no blanks are removed, no letter's
//! case is changed, and a `bool` is one of two words. What a form is given
//! beyond that (§15.4) is the business of the form decoder.
//!
//! - An `int` has one text for each value: `+1`, `01`, `-01` and `-0` are of
//!   the wrong form. For a `decimal`, `-0` is zero ([`decimal::parse`]).
//! - A `float` takes the number grammar of JSON (RFC 8259, section 6), which
//!   is less than Rust's own parser takes, and the words `NaN`, `Infinity`
//!   and `-Infinity`, spelled so.
//! - A generated `id` is read only as it is written: the prefix of its
//!   table, lower case, and none of the letters `i`, `l`, `o` and `u`, which
//!   the alphabet leaves out. Two different texts never name one row.
//!
//! *Interim* readings, where the specification says nothing:
//!
//! - A number that is too large for a `float` is [`ReadError::Range`], and
//!   does not become infinite. One that is too small becomes zero.
//! - A `decimal` that the type cannot hold, be it for its size or for a 19th
//!   digit behind the point, and a `duration` beyond its range are
//!   [`ReadError::Range`]. A `date` and a `time` have no such case: what lies
//!   outside of their range has another form.
//! - The prefix of an `id` comes from the part of the table's qualified name
//!   after its last `.` or `:`.
//! - The version of the UUID in an `id` is not looked at: an `id` that no
//!   table has is one that does not resolve.
//!
//! # What comes back
//!
//! What [`write`](write()) writes, [`read`] reads as the same value, with two
//! exceptions that §24.2 itself makes: the `float` `-0.0` is written `0`, and
//! any NaN as `NaN`. A `decimal` that is written with fewer digits than it has
//! is rounded ([`TextBuilder::decimal_scaled`]).
//!
//! # Cost
//!
//! Nothing here allocates; [`write`](write()) appends to its builder, which
//! grows as it has to. Reading is linear in the text, whatever the type, and
//! for an enum in the number of its cases as well.
//!
//! # Alternatives rejected
//!
//! - **A trait with one implementation for each type**: whoever calls has a
//!   descriptor and no Rust type, and would match on the kind first.
//! - **Reading straight to a runtime value**: a `str` would be copied into the
//!   region before anyone knew whether its refinement holds, and a caller
//!   without a context, such as a check of the environment at startup, could
//!   not read at all. [`Read::Text`] is a part of the input.
//! - **A `Result` with a message**: the callers make a field error, a status
//!   or a startup failure of it, each in words of its own. Three cases tell
//!   them apart.
//! - **Writing to a [`fmt::Write`]**: [`TextBuilder`] keeps the limit of a
//!   `str` and is what every caller has. It is no [`fmt::Write`], so what
//!   the time module writes goes through a few bytes on the stack.
//! - **`i64::from_str` for an `int`**: it takes `+1` and `007`, so the text
//!   would have to be looked at before in any case.

use core::fmt::{self, Write as _};

use super::TextBuilder;
use crate::abi::Item;
use crate::desc::{DescId, IdKey, Kind, TypeDesc};
use crate::layout::{Date, Duration, Scalar, Time, Uuid};
use crate::num::{ParseDecimalError, decimal};
use crate::time::ParseErrorKind;

/// A value read from its text form.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Read<'t> {
    /// A scalar of the type's kind.
    Scalar(Scalar),
    /// The text of a `str`, of a `secret` or of an `id` whose key is a `str`:
    /// the whole input as it was given.
    Text(&'t str),
}

/// Without the text: it can be that of a `secret`.
impl fmt::Debug for Read<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Read::Scalar(s) => write!(f, "Scalar({s:?})"),
            Read::Text(s) => write!(f, "Text({} bytes)", s.len()),
        }
    }
}

/// Why a text is not the text form of a value of a type.
///
/// Exhaustive: each caller has something else to say for each case.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ReadError {
    /// It is not written as a value of the type is.
    Type,
    /// It is a number or a duration, but none that the type has: too large,
    /// or with more decimal places than a `decimal` holds.
    Range,
    /// The type has no text form, or none that this module reads.
    NoForm,
}

impl fmt::Display for ReadError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ReadError::Type => "the text is not a value of the type",
            ReadError::Range => "the number is outside the range of its type",
            ReadError::NoForm => "the type has no text form",
        })
    }
}

impl std::error::Error for ReadError {}

/// Reads `text` as the text form of a value of `ty`, strictly (this module's
/// notes).
///
/// ```
/// use ryo_rt::desc::{DescId, DescTable};
/// use ryo_rt::layout::Scalar;
/// use ryo_rt::text::form::{Read, ReadError, read};
///
/// let descs = DescTable::builder().build().unwrap();
/// let int = &descs[DescId::INT];
/// assert_eq!(read(int, "-17"), Ok(Read::Scalar(Scalar::Int(-17))));
/// assert_eq!(read(int, " 17"), Err(ReadError::Type));
/// assert_eq!(read(int, "9223372036854775808"), Err(ReadError::Range));
/// ```
pub fn read<'t>(ty: &TypeDesc, text: &'t str) -> Result<Read<'t>, ReadError> {
    let scalar = match ty.kind() {
        Kind::Str | Kind::Secret => return Ok(Read::Text(text)),
        Kind::Bool => match text {
            "true" => Scalar::Bool(true),
            "false" => Scalar::Bool(false),
            _ => return Err(ReadError::Type),
        },
        Kind::Int => Scalar::Int(read_int(text)?),
        Kind::Decimal => Scalar::Decimal(decimal::parse(text).map_err(|e| match e {
            ParseDecimalError::TooManyFractionDigits | ParseDecimalError::OutOfRange => {
                ReadError::Range
            }
            _ => ReadError::Type,
        })?),
        Kind::Float => Scalar::Float(read_float(text)?),
        Kind::Date => Scalar::Date(Date::parse_text(text).map_err(|_| ReadError::Type)?),
        Kind::Time => Scalar::Time(Time::parse_text(text).map_err(|_| ReadError::Type)?),
        Kind::Duration => {
            Scalar::Duration(Duration::parse_text(text).map_err(|e| match e.kind {
                ParseErrorKind::OutOfRange => ReadError::Range,
                _ => ReadError::Type,
            })?)
        }
        Kind::PlainEnum { cases } => Scalar::Enum(
            cases
                .iter()
                .position(|c| **c == *text)
                .and_then(|i| u32::try_from(i).ok())
                .ok_or(ReadError::Type)?,
        ),
        Kind::Id { table, key } => match *key {
            IdKey::Generated => Scalar::Uuid(read_id(table, text).ok_or(ReadError::Type)?),
            IdKey::Declared(DescId::INT) => Scalar::Int(read_int(text)?),
            IdKey::Declared(DescId::STR) => return Ok(Read::Text(text)),
            IdKey::Declared(_) => return Err(ReadError::NoForm),
        },
        _ => return Err(ReadError::NoForm),
    };
    Ok(Read::Scalar(scalar))
}

/// Appends the text form of `value`, which is of the type `ty`, to `out`.
///
/// `scale` is the number of digits after the point that the static type of the
/// value demands, for a `decimal(scale: n)`; it means nothing for another
/// type.
///
/// The answer is `false`, and nothing is appended, if the type has no text
/// form that may be written (a `secret` has none) or if there is no value: a
/// `null`, or one of another type, which is a defect of the caller.
pub fn write(ty: &TypeDesc, value: Item<'_>, scale: Option<u8>, out: &mut TextBuilder) -> bool {
    match (ty.kind(), value) {
        (Kind::Str, Item::Obj(v))
        | (
            Kind::Id {
                key: IdKey::Declared(DescId::STR),
                ..
            },
            Item::Obj(v),
        ) => match v.str() {
            Some(s) => out.str(s),
            None => return false,
        },
        (Kind::Bool, Item::Scalar(Scalar::Bool(b))) => out.bool(b),
        (Kind::Int, Item::Scalar(Scalar::Int(n)))
        | (
            Kind::Id {
                key: IdKey::Declared(DescId::INT),
                ..
            },
            Item::Scalar(Scalar::Int(n)),
        ) => out.int(n),
        (Kind::Decimal, Item::Scalar(Scalar::Decimal(d))) => match scale {
            Some(n) => out.decimal_scaled(d, n.into()),
            None => out.decimal(d),
        },
        (Kind::Float, Item::Scalar(Scalar::Float(x))) => out.float(x),
        (Kind::Date, Item::Scalar(Scalar::Date(d))) => through(out, |b| d.write_text(b)),
        (Kind::Time, Item::Scalar(Scalar::Time(t))) => through(out, |b| t.write_text(b)),
        (Kind::Duration, Item::Scalar(Scalar::Duration(d))) => through(out, |b| d.write_text(b)),
        (Kind::PlainEnum { cases }, Item::Scalar(Scalar::Enum(i))) => match cases.get(i as usize) {
            Some(name) => out.str(name),
            None => return false,
        },
        (
            Kind::Id {
                table,
                key: IdKey::Generated,
            },
            Item::Scalar(Scalar::Uuid(id)),
        ) => write_id(table, id, out),
        _ => return false,
    };
    true
}

/// An `int`: an optional `-`, and digits without a zero in front.
fn read_int(text: &str) -> Result<i64, ReadError> {
    let bytes = text.as_bytes();
    let (negative, digits) = match bytes {
        [b'-', rest @ ..] => (true, rest),
        _ => (false, bytes),
    };
    let mut value: u64 = 0;
    match digits {
        [] => return Err(ReadError::Type),
        [b'0'] if !negative => return Ok(0),
        [b'0', ..] => return Err(ReadError::Type),
        _ => {}
    }
    // 19 digits fit 64 bits without a sign, and more never fit an `int`.
    let fits = digits.len() <= 19;
    for &b in digits {
        let digit = b.wrapping_sub(b'0');
        if digit > 9 {
            return Err(ReadError::Type);
        }
        if fits {
            value = value * 10 + u64::from(digit);
        }
    }
    let in_range = fits && value <= i64::MAX as u64 + u64::from(negative);
    match (in_range, negative) {
        (false, _) => Err(ReadError::Range),
        (true, false) => Ok(value as i64),
        (true, true) => Ok((value as i64).wrapping_neg()),
    }
}

/// A `float`: a number of JSON, or one of three words.
///
/// The parser of `core` takes an exponent above 655,359 for a smaller one. So a
/// number of still more digits that its exponent takes back, such as a 1 with
/// 700,000 zeros and `e-700000`, is refused as too large or read as zero.
fn read_float(text: &str) -> Result<f64, ReadError> {
    match text {
        "NaN" => return Ok(f64::NAN),
        "Infinity" => return Ok(f64::INFINITY),
        "-Infinity" => return Ok(f64::NEG_INFINITY),
        _ if !is_json_number(text.as_bytes()) => return Err(ReadError::Type),
        _ => {}
    }
    match text.parse::<f64>() {
        Ok(x) if x.is_finite() => Ok(x),
        Ok(_) => Err(ReadError::Range),
        Err(_) => Err(ReadError::Type),
    }
}

/// Whether `text` is a number by the grammar of RFC 8259, section 6.
fn is_json_number(text: &[u8]) -> bool {
    /// What follows a run of digits, or `None` if there is no digit.
    fn digits(text: &[u8]) -> Option<&[u8]> {
        let n = text
            .iter()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(text.len());
        (n > 0).then(|| &text[n..])
    }
    let mut rest = text.strip_prefix(b"-").unwrap_or(text);
    rest = match rest {
        [b'0', after @ ..] => after,
        _ => match digits(rest) {
            Some(after) => after,
            None => return false,
        },
    };
    if let [b'.', fraction @ ..] = rest {
        match digits(fraction) {
            Some(after) => rest = after,
            None => return false,
        }
    }
    if let [b'e' | b'E', exponent @ ..] = rest {
        let exponent = match exponent {
            [b'+' | b'-', unsigned @ ..] => unsigned,
            _ => exponent,
        };
        match digits(exponent) {
            Some(after) => rest = after,
            None => return false,
        }
    }
    rest.is_empty()
}

/// The digits of a generated key (Crockford's base 32, in lower case), five
/// bits each.
const DIGITS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// How many of them a key of 128 bits has.
const ID_DIGITS: usize = 26;

/// What each byte is worth as a digit; 255 for one that is none.
const WORTH: [u8; 256] = {
    let mut worth = [u8::MAX; 256];
    let mut i = 0;
    while i < DIGITS.len() {
        worth[DIGITS[i] as usize] = i as u8;
        i += 1;
    }
    worth
};

/// A declared name in snake case, character by character, without what
/// qualifies it: `order_line` for `shop.OrderLine` (Annex B.2). The `id`s of a
/// table begin with that of the table, and an error is named by its own in
/// the JSON of a response (§13.6).
pub fn snake_case(table: &str) -> impl Iterator<Item = char> + '_ {
    let name = table.rsplit(['.', ':']).next().unwrap_or(table);
    let mut before = None;
    let mut chars = name.chars().peekable();
    core::iter::from_fn(move || {
        let c = chars.next()?;
        let starts_word = c.is_ascii_uppercase()
            && before.is_some_and(|b: char| {
                b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || chars.peek().is_some_and(char::is_ascii_lowercase)
            });
        before = Some(c);
        Some([starts_word.then_some('_'), Some(c.to_ascii_lowercase())])
    })
    .flatten()
    .flatten()
}

/// Reads a generated key of `table`.
fn read_id(table: &str, text: &str) -> Option<Uuid> {
    let split = text.len().checked_sub(ID_DIGITS)?;
    let (before, digits) = text.as_bytes().split_at(split);
    let mut before = core::str::from_utf8(before)
        .ok()?
        .strip_suffix('_')?
        .chars();
    if !snake_case(table).all(|c| before.next() == Some(c)) || before.next().is_some() {
        return None;
    }
    // 26 digits hold 130 bits: the first has only three to give.
    if WORTH[usize::from(digits[0])] > 7 {
        return None;
    }
    let mut value: u128 = 0;
    for &b in digits {
        let worth = WORTH[usize::from(b)];
        if worth > 31 {
            return None;
        }
        value = value << 5 | u128::from(worth);
    }
    Some(Uuid(value))
}

/// Writes a generated key of `table`.
fn write_id<'b>(table: &str, id: Uuid, out: &'b mut TextBuilder) -> &'b mut TextBuilder {
    for c in snake_case(table) {
        out.str(c.encode_utf8(&mut [0; 4]));
    }
    through(out.str("_"), |b| {
        (0..ID_DIGITS).rev().try_for_each(|i| {
            let digit = (id.0 >> (5 * i)) as usize & 31;
            b.write_char(char::from(DIGITS[digit]))
        })
    })
}

/// The longest text that goes through a [`Small`]: a time has 27 bytes, a
/// duration at most 32.
const SMALL: usize = 48;

/// A few bytes on the stack, for text that is written piece by piece.
struct Small {
    bytes: [u8; SMALL],
    len: usize,
}

impl fmt::Write for Small {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let end = self.len + s.len();
        let room = self.bytes.get_mut(self.len..end).ok_or(fmt::Error)?;
        room.copy_from_slice(s.as_bytes());
        self.len = end;
        Ok(())
    }
}

/// Appends what `write` writes, by way of a [`Small`].
fn through(
    out: &mut TextBuilder,
    write: impl FnOnce(&mut Small) -> fmt::Result,
) -> &mut TextBuilder {
    let mut small = Small {
        bytes: [0; SMALL],
        len: 0,
    };
    let fits = write(&mut small).is_ok();
    debug_assert!(fits, "a text form is longer than was thought");
    // Only whole strings were put there, so this never fails either.
    out.str(core::str::from_utf8(&small.bytes[..small.len]).unwrap_or_default())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn snake(name: &str) -> String {
        snake_case(name).collect()
    }

    #[test]
    fn a_prefix_is_the_snake_case_of_the_tables_own_name_b_2() {
        for (table, expected) in [
            ("Post", "post"),
            ("OrderLine", "order_line"),
            ("HTTPServer", "http_server"),
            ("UserID", "user_id"),
            ("V2Item", "v2_item"),
            ("Area51", "area51"),
            // The letter follows a digit, and nothing follows it.
            ("Plan9B", "plan9_b"),
            ("ABTest", "ab_test"),
            ("A", "a"),
            ("AB", "ab"),
            ("aB", "a_b"),
            // The letter follows no lower-case letter and no digit.
            ("X_Y", "x_y"),
            // It is followed by one, so the rule adds a second underscore.
            ("X_Yz", "x__yz"),
        ] {
            assert_eq!(snake(table), expected, "{table}");
        }
    }

    #[test]
    fn a_prefix_leaves_out_what_qualifies_the_name_17_4_2() {
        assert_eq!(snake("shop.orders.OrderLine"), "order_line");
        assert_eq!(snake("tidy:Note"), "note");
        assert_eq!(snake("tidy:lib.notes.Note"), "note");
        // The word before the point does not count as the name's own.
        assert_eq!(snake("shop.Order"), "order");
    }

    #[test]
    fn the_json_grammar_is_the_whole_grammar_24_2() {
        for yes in [
            "0", "-0", "0.0", "10", "1.5", "-1.5e10", "1E5", "1e+5", "1e-05", "0e0", "9.0",
        ] {
            assert!(is_json_number(yes.as_bytes()), "{yes}");
        }
        for no in [
            "", "-", "+1", "01", "-01", ".5", "5.", "1.e5", "1e", "1e+", "1e5.0", "0x10", "1_000",
            " 1", "1 ", "inf", "nan", "infinity", "--1", "1-", "1,5", "٣",
        ] {
            assert!(!is_json_number(no.as_bytes()), "{no}");
        }
    }
}
