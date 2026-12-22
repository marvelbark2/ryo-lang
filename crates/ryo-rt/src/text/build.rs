//! Strings with holes (§7.11) and the text forms they need (§24.2).

use std::fmt::{self, Write as _};

use super::TextFault;
use crate::layout::{Decimal, MAX_LEN};

/// Builds a string with holes in one buffer (§7.11): the literal parts and
/// the text forms (§24.2) of the holes are appended in turn.
///
/// ```
/// use ryo_rt::text::TextBuilder;
///
/// let mut b = TextBuilder::new();
/// b.str("Order ").int(17).str(" paid: ").bool(true);
/// assert_eq!(b.finish(), Ok("Order 17 paid: true"));
/// ```
///
/// A hole of another type (`date`, `time`, `duration`, an `id`, an enum, a
/// `Path`) is appended with [`str`](TextBuilder::str), from the text its own
/// module writes.
///
/// The result has the limit of any `str` (§1.4). An append that would pass
/// it does nothing, nor does any after it, and [`TextBuilder::finish`]
/// returns the fault: the memory for a text that is too long is never
/// taken.
///
/// A builder can be used again after [`TextBuilder::clear`], which keeps the
/// buffer: a string that fits it is then built without allocating.
#[derive(Clone, Debug)]
pub struct TextBuilder {
    out: String,
    limit: usize,
    full: bool,
}

impl Default for TextBuilder {
    fn default() -> TextBuilder {
        TextBuilder::new()
    }
}

impl TextBuilder {
    /// An empty builder, without a buffer yet.
    pub const fn new() -> TextBuilder {
        TextBuilder {
            out: String::new(),
            limit: MAX_LEN as usize,
            full: false,
        }
    }

    /// An empty builder with room for `bytes`: a caller knows the size of
    /// the literal parts. The room is never more than a `str` can have.
    pub fn with_capacity(bytes: usize) -> TextBuilder {
        TextBuilder {
            out: String::with_capacity(bytes.min(MAX_LEN as usize)),
            ..TextBuilder::new()
        }
    }

    /// Appends text: a literal part, a `str` from a hole, or the text form
    /// of another value, written elsewhere.
    #[inline]
    pub fn str(&mut self, s: &str) -> &mut TextBuilder {
        if self.full || s.len() > self.limit - self.out.len() {
            self.full = true;
        } else {
            self.out.push_str(s);
        }
        self
    }

    /// Appends an `int`: its digits, after a `-` if it is negative.
    pub fn int(&mut self, n: i64) -> &mut TextBuilder {
        self.str(n.format_into(&mut fmt::NumBuffer::new()))
    }

    /// Appends a `bool`: `true` or `false`.
    pub fn bool(&mut self, b: bool) -> &mut TextBuilder {
        self.str(if b { "true" } else { "false" })
    }

    /// Appends a `float`, as [`FloatText`] writes it.
    pub fn float(&mut self, x: f64) -> &mut TextBuilder {
        if x.is_finite()
            && x != 0.0
            && let Some(text) = plain(ryu::Buffer::new().format_finite(x))
        {
            return self.str(text);
        }
        self.str(FloatText::new(x).as_str())
    }

    /// Appends a `decimal` whose static type has no scale:
    /// [`Decimal::write_text`].
    pub fn decimal(&mut self, d: Decimal) -> &mut TextBuilder {
        self.str(d.write_text(&mut [0; Decimal::TEXT_MAX]))
    }

    /// Appends a `decimal(scale: n)`: always `scale` digits after the point,
    /// and no point for a scale of 0. `scale` is that of the hole's static
    /// type, 0 to 18 (§5.5), and the value has no more digits than that;
    /// one that had would be rounded, as [`Decimal::fixed`] does.
    pub fn decimal_scaled(&mut self, d: Decimal, scale: u32) -> &mut TextBuilder {
        // `Fixed` writes any number of digits, one by one: too many are
        // refused before the first.
        if scale as usize > self.limit - self.out.len() {
            self.full = true;
            return self;
        }
        // The builder keeps the only error there is, a text too long.
        let _ = write!(Append(self), "{}", d.fixed(scale));
        self
    }

    /// The text built so far, or the fault if it would have been too long.
    pub fn finish(&self) -> Result<&str, TextFault> {
        if self.full {
            Err(TextFault::TooLong)
        } else {
            Ok(&self.out)
        }
    }

    /// Empties the builder and keeps its buffer.
    pub fn clear(&mut self) {
        self.out.clear();
        self.full = false;
    }
}

/// Lets a [`fmt::Display`] append to a builder, and stops it when the
/// builder is full.
struct Append<'b>(&'b mut TextBuilder);

impl fmt::Write for Append<'_> {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        self.0.str(s);
        if self.0.full { Err(fmt::Error) } else { Ok(()) }
    }
}

/// What `ryu` wrote, if ECMAScript lays it out the same: without an
/// exponent, and whole numbers without their `.0`.
fn plain(text: &str) -> Option<&str> {
    // An exponent is at most the last five bytes: `e-324`.
    let tail = &text.as_bytes()[text.len().saturating_sub(5)..];
    (!tail.contains(&b'e')).then(|| text.strip_suffix(".0").unwrap_or(text))
}

/// The text form of a `float` (§24.2): the shortest digits that read back
/// as the same number, laid out as ECMAScript lays out a Number.
///
/// Numbers from 10⁻⁶ up to, and without, 10²¹ are written without an
/// exponent, whole ones without a point: `0.1`, `100`,
/// `123456789012345680000`. Others are `1e-7`, `1.5e+300`. Zero is `0`, with
/// either sign. The words are `NaN`, `Infinity` and `-Infinity`.
///
/// Of two shortest texts equally near the number, the one whose last digit
/// is even is written, as ECMAScript recommends and its engines do
/// (`1947180663263639.2` for 1947180663263639.25). The standard library
/// writes the upper one, so its `Display` is not used here.
#[derive(Clone, Copy)]
pub struct FloatText {
    bytes: [u8; FloatText::MAX],
    len: u8,
}

impl FloatText {
    /// The most bytes a `float` takes: a sign, `0.00000` and 17 digits.
    pub const MAX: usize = 25;

    /// The text of `x`. Does not allocate.
    pub fn new(x: f64) -> FloatText {
        let mut t = FloatText {
            bytes: [0; FloatText::MAX],
            len: 0,
        };
        if x.is_nan() {
            t.put(b"NaN");
        } else if x.is_infinite() {
            t.put(if x < 0.0 { b"-Infinity" } else { b"Infinity" });
        } else if x == 0.0 {
            t.put(b"0");
        } else {
            let mut buffer = ryu::Buffer::new();
            let text = buffer.format_finite(x);
            match plain(text) {
                Some(text) => t.put(text.as_bytes()),
                None => t.exponent(text.as_bytes()),
            }
        }
        t
    }

    /// The text.
    pub fn as_str(&self) -> &str {
        // Only ASCII is ever put.
        std::str::from_utf8(&self.bytes[..usize::from(self.len)]).unwrap_or_default()
    }

    fn put(&mut self, text: &[u8]) {
        let at = usize::from(self.len);
        self.bytes[at..at + text.len()].copy_from_slice(text);
        self.len += text.len() as u8;
    }

    /// Lays out again what `ryu` wrote with an exponent: the digits are the
    /// same, but it changes to an exponent at other sizes, and leaves out
    /// the `+`.
    fn exponent(&mut self, text: &[u8]) {
        let e = text.iter().position(|&b| b == b'e').unwrap_or(text.len());
        let (mantissa, exponent) = (&text[..e], text.get(e + 1..).unwrap_or_default());
        let (sign, mantissa) = match mantissa.strip_prefix(b"-") {
            Some(m) => (&b"-"[..], m),
            None => (&b""[..], mantissa),
        };
        self.put(sign);
        // `d.ddd`, or a single `d`.
        let (first, rest) = (&mantissa[..1], mantissa.get(2..).unwrap_or_default());
        let (down, power) = match exponent.strip_prefix(b"-") {
            Some(p) => (true, p),
            None => (false, exponent),
        };
        let places = power
            .iter()
            .fold(0usize, |n, d| n * 10 + usize::from(d - b'0'));
        if down && places <= 6 {
            self.put(b"0.");
            self.put(&b"00000"[..places - 1]);
            self.put(first);
            self.put(rest);
        } else if !down && places < 21 {
            // ryu keeps numbers below 10¹⁶ without an exponent, so there are
            // no more digits than places.
            self.put(first);
            self.put(rest);
            self.put(&[b'0'; 20][..places.saturating_sub(rest.len())]);
        } else {
            self.put(first);
            if !rest.is_empty() {
                self.put(b".");
                self.put(rest);
            }
            self.put(if down { b"e-" } else { b"e+" });
            self.put(power);
        }
    }
}

impl fmt::Display for FloatText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.pad(self.as_str())
    }
}

impl fmt::Debug for FloatText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "FloatText({})", self.as_str())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn limited(limit: usize) -> TextBuilder {
        TextBuilder {
            limit,
            ..TextBuilder::new()
        }
    }

    #[test]
    fn an_append_past_the_limit_is_refused_and_takes_no_memory() {
        let mut b = limited(5);
        b.str("abc").int(42);
        assert_eq!(b.finish(), Ok("abc42"));
        let room = b.out.capacity();
        b.str(&"x".repeat(1000));
        assert_eq!(b.finish(), Err(TextFault::TooLong));
        assert_eq!(b.out.capacity(), room);
    }

    #[test]
    fn nothing_is_appended_after_a_refusal() {
        let mut b = limited(3);
        b.str("ab").str("cd").str("e");
        assert_eq!(b.finish(), Err(TextFault::TooLong));
        b.clear();
        assert_eq!(b.str("abc").finish(), Ok("abc"));
    }

    #[test]
    fn a_scaled_decimal_stops_at_the_limit() {
        let mut b = limited(100);
        b.decimal_scaled(Decimal::ONE, u32::MAX);
        assert_eq!(b.finish(), Err(TextFault::TooLong));
        // Refused before it was written, not when the room ran out.
        assert_eq!(b.out.capacity(), 0);
        // One that does not fit with its whole digits stops on the way.
        let mut b = limited(5);
        b.str("12").decimal_scaled(Decimal::ONE, 3).str("x");
        assert_eq!(b.finish(), Err(TextFault::TooLong));
        b.clear();
        assert_eq!(b.decimal_scaled(Decimal::ONE, 3).finish(), Ok("1.000"));
    }
}
