//! A number of JSON by its text: read as a type, compared and hashed, and
//! never written out. An exponent of a thousand digits is a thousand digits to
//! look at, not a number to count up to.

use std::hash::Hasher;

use ryo_rt::layout::Decimal;
use ryo_rt::num::ParseDecimalError;

/// A number as it was written, which was checked.
#[derive(Clone, Copy)]
pub(super) struct Number<'t> {
    text: &'t [u8],
    /// Where the whole part ends.
    whole: usize,
    /// Where the digits after the point end; the same if there is no point.
    fraction: usize,
}

/// Why a number, or a text, is none of a type.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Misfit {
    /// It is not written as one is.
    Type,
    /// It is too large, or has more than 18 digits after the point.
    Range,
}

impl<'t> Number<'t> {
    pub(super) fn new(text: &'t [u8], whole: usize, fraction: usize) -> Number<'t> {
        Number {
            text,
            whole,
            fraction,
        }
    }

    /// The length of the text.
    #[inline]
    pub(super) fn len(self) -> usize {
        self.text.len()
    }

    /// The text.
    #[inline]
    pub(super) fn text(self) -> &'t str {
        // A number has only ASCII.
        std::str::from_utf8(self.text).unwrap_or_default()
    }

    fn has_exponent(self) -> bool {
        self.fraction < self.text.len()
    }

    /// The value as an `int`: neither a point nor an exponent.
    #[inline]
    pub(super) fn int(self) -> Result<i64, Misfit> {
        if self.whole < self.text.len() {
            return Err(Misfit::Type);
        }
        // Its form is known, so only the size can be wrong.
        self.text().parse().map_err(|_| Misfit::Range)
    }

    /// The value as a `decimal` and the digits after its point: no exponent.
    pub(super) fn decimal(self) -> Result<Written, (Misfit, usize)> {
        if self.has_exponent() {
            return Err((Misfit::Type, 0));
        }
        decimal(self.text())
    }

    /// The nearest `float`: zero is the nearest to whatever is close to it.
    pub(super) fn float(self) -> Result<f64, Misfit> {
        // The parser of `core` takes an exponent above 655,359 for a smaller
        // one, which shows only beside as many digits that take it back.
        const LONG: usize = 60_000;
        let x = match self.len() {
            ..LONG => self.text().parse(),
            _ => self.shortened().parse(),
        };
        match x {
            Ok(x) if f64::is_finite(x) => Ok(x),
            _ => Err(Misfit::Range),
        }
    }

    /// A short number with the same nearest `float`.
    fn shortened(self) -> String {
        // The point between two neighbours has at most 767 digits, so what
        // follows those here counts only by being there.
        const ENOUGH: usize = 800;
        let parts = self.parts();
        let mut digits = parts.digits();
        // Of a zero too, which `parts` has none of.
        let negative = self.text[0] == b'-';
        let mut out = String::from(if negative { "-0.0" } else { "0.0" });
        out.extend(digits.by_ref().take(ENOUGH).map(char::from));
        if digits.next().is_some() {
            out.push('1');
        }
        // One place was given to the zero, for a number without digits.
        let far = 100_000;
        let exponent = match parts.exponent {
            Exponent {
                high: None, low, ..
            } => low.min(far) as i64,
            _ => far as i64,
        };
        let sign = if parts.exponent.negative { -1 } else { 1 };
        out.push_str(&format!("e{}", sign * exponent + 1));
        out
    }

    fn parts(self) -> Parts<'t> {
        let from = usize::from(self.text[0] == b'-');
        let whole = &self.text[from..self.whole];
        let fraction = match self.whole == self.fraction {
            true => &[],
            false => &self.text[self.whole + 1..self.fraction],
        };
        let nonzero = |d: &u8| *d != b'0';
        // Zeros in front move the point, and those at the end mean nothing.
        let fraction = match fraction.iter().rposition(nonzero) {
            Some(last) => &fraction[..=last],
            None => &[],
        };
        let whole_end = match fraction {
            [] => whole.iter().rposition(nonzero).map_or(0, |last| last + 1),
            _ => whole.len(),
        };
        let first = whole[..whole_end].iter().position(nonzero);
        let (digits, more, point) = match first {
            Some(first) => {
                let point = (whole.len() - first) as i64;
                (&whole[first..whole_end], fraction, point)
            }
            None => {
                let first = fraction.iter().position(nonzero).unwrap_or(0);
                (&fraction[first..], &[][..], -(first as i64))
            }
        };
        let written = match self.has_exponent() {
            true => &self.text[self.fraction + 1..],
            false => &[],
        };
        let zero = digits.is_empty();
        Parts {
            negative: from == 1 && !zero,
            digits,
            more,
            exponent: match zero {
                true => Exponent::default(),
                false => Exponent::of(written, point),
            },
        }
    }

    /// Whether both have the same value, to the last digit.
    pub(super) fn equals(self, other: Number<'_>) -> bool {
        if self.text == other.text {
            return true;
        }
        let (a, b) = (self.parts(), other.parts());
        a.negative == b.negative && a.exponent.equals(b.exponent) && a.digits().eq(b.digits())
    }

    /// Feeds the value, not how it is written.
    pub(super) fn hash(self, hasher: &mut dyn Hasher) {
        let parts = self.parts();
        // Digits lie on either side of a point or not, so they are gathered in
        // pieces that depend on nothing but their number.
        let mut piece = [0; 32];
        let mut held = 0;
        let mut feed = |b: u8| {
            piece[held] = b;
            held += 1;
            if held == piece.len() {
                hasher.write(&piece);
                held = 0;
            }
        };
        feed(b'0' + u8::from(parts.negative));
        parts.digits().for_each(&mut feed);
        feed(if parts.exponent.negative { b'-' } else { b'+' });
        parts.exponent.high().for_each(&mut feed);
        feed(b'e');
        parts
            .exponent
            .low
            .to_le_bytes()
            .into_iter()
            .for_each(&mut feed);
        hasher.write(&piece[..held]);
    }
}

/// The value 0.`digits` `more` · 10^`exponent`, the first and the last digit
/// of which are no zeros. Zero has no digits, no sign and no exponent.
struct Parts<'t> {
    negative: bool,
    digits: &'t [u8],
    more: &'t [u8],
    exponent: Exponent<'t>,
}

impl<'t> Parts<'t> {
    fn digits(&self) -> impl Iterator<Item = u8> + use<'t> {
        self.digits.iter().chain(self.more).copied()
    }
}

/// An exponent of any size: what was written, moved by where the point stood.
/// It is `high` · 10¹⁸ + `low`, or less than zero by as much.
#[derive(Clone, Copy, Default)]
struct Exponent<'t> {
    negative: bool,
    /// Digits that begin with no zero, and what is added to them: 1, 0 or -1.
    high: Option<(&'t [u8], i8)>,
    low: u64,
}

/// 10¹⁸.
const LOW: i64 = 1_000_000_000_000_000_000;

impl<'t> Exponent<'t> {
    /// The exponent `written`, its sign included, and `point` more. That is no
    /// longer than a text, so it carries at most one from `low` to `high`.
    fn of(written: &'t [u8], point: i64) -> Exponent<'t> {
        let (negative, digits) = match written {
            [b'-', digits @ ..] => (true, digits),
            [b'+', digits @ ..] | digits => (false, digits),
        };
        let first = digits.iter().position(|d| *d != b'0');
        let digits = &digits[first.unwrap_or(digits.len())..];
        let (high, low) = digits.split_at(digits.len().saturating_sub(18));
        let low = low.iter().fold(0, |n, d| n * 10 + i64::from(d - b'0'));
        if high.is_empty() {
            let sum = if negative { point - low } else { point + low };
            let size = sum.unsigned_abs();
            let over = size >= LOW as u64;
            return Exponent {
                negative: sum < 0,
                high: over.then_some((b"1", 0)),
                low: size % LOW as u64,
            };
        }
        let moved = if negative { low - point } else { low + point };
        let carry = moved.div_euclid(LOW) as i8;
        let low = moved.rem_euclid(LOW) as u64;
        // One that is taken from a single 1 leaves nothing.
        let high = (high != b"1" || carry != -1).then_some((high, carry));
        Exponent {
            // Then there is a `low`, since `point` is much less than 10¹⁸.
            negative,
            high,
            low,
        }
    }

    /// The digits of `high` with its one added or taken away. None of them is
    /// a zero in front.
    fn high(self) -> impl Iterator<Item = u8> + use<'t> {
        let (digits, carry) = self.high.unwrap_or_default();
        // The digits after the last one that takes the carry go round.
        let (round, to) = if carry < 0 {
            (b'0', b'9')
        } else {
            (b'9', b'0')
        };
        let last = match carry {
            0 => None,
            _ => digits.iter().rposition(|d| *d != round),
        };
        let all_round = carry != 0 && last.is_none();
        let changed = digits.iter().enumerate().map(move |(i, &d)| match last {
            _ if carry == 0 || last.is_some_and(|last| i < last) => d,
            Some(last) if i == last => d.wrapping_add_signed(carry),
            _ => to,
        });
        let front = (all_round && carry > 0).then_some(b'1');
        let zero = carry < 0 && last == Some(0) && digits.first() == Some(&b'1');
        front.into_iter().chain(changed.skip(usize::from(zero)))
    }

    fn equals(self, other: Exponent<'_>) -> bool {
        self.negative == other.negative && self.low == other.low && self.high().eq(other.high())
    }
}

/// A `decimal` and how many digits stood after its point.
#[derive(Clone, Copy, PartialEq, Debug)]
pub(super) struct Written {
    pub(super) value: Decimal,
    pub(super) digits: usize,
}

/// Reads a `decimal` in its text form, which a number without an exponent has
/// too. How many digits stand after the point is told beside it, zeros
/// included, and beside a misfit too, for whoever has a limit of his own.
pub(super) fn decimal(text: &str) -> Result<Written, (Misfit, usize)> {
    let digits = match text.bytes().rposition(|b| b == b'.') {
        Some(point) => text.len() - point - 1,
        None => 0,
    };
    match text.parse::<Decimal>() {
        Ok(value) => Ok(Written { value, digits }),
        Err(ParseDecimalError::TooManyFractionDigits | ParseDecimalError::OutOfRange) => {
            Err((Misfit::Range, digits))
        }
        Err(_) => Err((Misfit::Type, 0)),
    }
}

#[cfg(test)]
mod tests {
    use std::hash::DefaultHasher;

    use super::super::scan::number;
    use super::*;

    #[track_caller]
    fn read(text: &str) -> Number<'_> {
        let n = number(text.as_bytes(), 0).unwrap();
        assert_eq!(n.len(), text.len());
        n
    }

    fn hash(n: Number<'_>) -> u64 {
        let mut hasher = DefaultHasher::new();
        n.hash(&mut hasher);
        hasher.finish()
    }

    #[test]
    fn an_exponent_takes_what_the_point_moves_at_any_size() {
        // Around each power of ten, where a digit is carried through all of
        // them, and around those with eighteen more in front.
        let mut exponents = vec![0, 7 * LOW as i128, 1_234_567 * LOW as i128];
        exponents.extend((0..37).map(|n| 10i128.pow(n)));
        let near = |x: i128| (-2..3).map(move |d| x + d);
        for x in exponents.into_iter().flat_map(near).flat_map(|x| [x, -x]) {
            let plain = format!("7e{x}");
            let (a, seen) = (read(&plain), hash(read(&plain)));
            for places in 0..22 {
                let zeros = "0".repeat(places);
                let shift = places as i128;
                for same in [
                    format!("7{zeros}e{}", x - shift),
                    format!("7.{zeros}0E{x}"),
                    format!("0.{zeros}7e{}", x + shift + 1),
                    format!("700.{zeros}0e{}", x - 2),
                ] {
                    assert!(read(&same).equals(a), "{same} and {plain}");
                    assert_eq!(hash(read(&same)), seen, "{same} and {plain}");
                }
            }
            for other in [x + 1, x - 1, -x + i128::from(x == 0)] {
                let other = format!("7e{other}");
                assert!(!read(&other).equals(a), "{other} and {plain}");
                assert_ne!(hash(read(&other)), seen, "{other} and {plain}");
            }
        }
    }

    #[test]
    fn a_long_number_is_the_same_float_as_a_shortened_one() {
        // The halfway points around numbers whose last bit is even or odd, a
        // little less and a little more, and what is no number at all.
        let halfway = "9007199254740993";
        let least = "24703282292062327208299514389286496166493016190843";
        let texts = [
            halfway.to_owned(),
            format!("{halfway}.{}1", "0".repeat(900)),
            format!("{halfway}{}", "0".repeat(280)),
            "9007199254740992.99999999999999999999999999999".into(),
            "9007199254740995".into(),
            format!("0.{}{least}", "0".repeat(323)),
            "17976931348623158e292".into(),
            "17976931348623157e292".into(),
            format!("0.{}5", "0".repeat(400)),
            "-0".into(),
            "-0.000".into(),
            "-0e7".into(),
            "-12.5e-3".into(),
            "120.0e+2".into(),
            "1e-99999999999999999999999".into(),
        ];
        for text in &texts {
            let expected: f64 = text.parse().unwrap();
            let got: f64 = read(text).shortened().parse().unwrap();
            assert_eq!(got.to_bits(), expected.to_bits(), "{text}");
        }
        // Those that `core` reads as another number.
        let zeros = "0".repeat(700_000);
        assert_eq!(read(&format!("1{zeros}e-700000")).float(), Ok(1.0));
        assert_eq!(read(&format!("0.{zeros}25e700001")).float(), Ok(2.5));
        assert_eq!(read(&format!("0.{zeros}25")).float(), Ok(0.0));
        assert_eq!(read(&format!("1{zeros}")).float(), Err(Misfit::Range));
    }
}
