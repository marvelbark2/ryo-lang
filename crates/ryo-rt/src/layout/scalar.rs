//! Scalar kinds, their representation types and their encoding in words.
//!
//! The representation types ([`Decimal`], [`Time`], [`Date`], [`Duration`],
//! [`Uuid`]) fix the bits of each scalar of §6. Their arithmetic belongs to
//! the tasks that own those types (numbers T-RT-04, time T-RT-06), which
//! add methods to these types from their own modules.

use super::slot::{Storage, Word};

/// The most cases a plain enum may have in this implementation (§1.4
/// requires at least 255). A plain enum of at most 256 cases is stored in
/// one byte, of more in two.
pub const MAX_ENUM_CASES: u32 = 65_536;

/// The kind of a scalar: what its bits mean.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ScalarKind {
    /// `bool`.
    Bool,
    /// `int`: a signed 64-bit integer (§6.4).
    Int,
    /// `float`: IEEE 754 binary64 (§6.6).
    Float,
    /// `time`: an i64 of microseconds since the Unix epoch, UTC (§6.8(1)).
    Time,
    /// `date`: days from 1970-01-01 (§6.8(2)).
    Date,
    /// `duration`: signed microseconds (§6.8(3)).
    Duration,
    /// A plain enum (§5.6(3)): the case's index in declaration order.
    Enum {
        /// The number of cases, at most [`MAX_ENUM_CASES`].
        cases: u32,
    },
    /// `decimal`: a signed 128-bit count of 10⁻¹⁸ (§6.5(1)).
    Decimal,
    /// A generated `id`: the 16 bytes of a UUID version 7 (§17.4(2)).
    Uuid,
}

impl ScalarKind {
    /// How a value of this kind is stored.
    #[inline]
    pub const fn storage(self) -> Storage {
        match self {
            ScalarKind::Bool => Storage::U8,
            ScalarKind::Int | ScalarKind::Time | ScalarKind::Duration => Storage::I64,
            ScalarKind::Float => Storage::F64,
            ScalarKind::Date => Storage::I32,
            ScalarKind::Enum { cases } => {
                if cases <= 256 {
                    Storage::U8
                } else {
                    Storage::U16
                }
            }
            ScalarKind::Decimal => Storage::I128,
            ScalarKind::Uuid => Storage::U128,
        }
    }
}

/// A `decimal`: the number `n × 10⁻¹⁸` for the signed 128-bit `n` it holds
/// (§6.5(1)). Every `i128` is a valid decimal; the derived order is the
/// numeric order of §6.3.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
#[repr(transparent)]
pub struct Decimal(pub i128);

impl Decimal {
    /// Digits after the point (§6.5(1)).
    pub const SCALE: u32 = 18;
    /// The number one: `10¹⁸` units.
    pub const ONE: Decimal = Decimal(1_000_000_000_000_000_000);
    /// The smallest decimal.
    pub const MIN: Decimal = Decimal(i128::MIN);
    /// The largest decimal.
    pub const MAX: Decimal = Decimal(i128::MAX);

    /// The two words of the value: low, then high.
    #[inline]
    pub const fn to_words(self) -> [Word; 2] {
        split128(self.0 as u128)
    }

    /// The decimal held by two words (low, then high).
    #[inline]
    pub const fn from_words(lo: Word, hi: Word) -> Decimal {
        Decimal(join128(lo, hi) as i128)
    }
}

/// A `time`: a signed count of microseconds since the Unix epoch, leap
/// seconds not counted (§6.8(1)). Valid values lie in [`Time::MIN`]..=[`Time::MAX`], the years
/// 0001 to 9999.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
#[repr(transparent)]
pub struct Time(pub i64);

impl Time {
    /// 0001-01-01T00:00:00Z.
    pub const MIN: Time = Time(-62_135_596_800_000_000);
    /// 9999-12-31T23:59:59.999999Z.
    pub const MAX: Time = Time(253_402_300_799_999_999);

    /// Whether the value lies in the range of §6.8(1).
    #[inline]
    pub const fn in_range(self) -> bool {
        self.0 >= Time::MIN.0 && self.0 <= Time::MAX.0
    }
}

/// A `date`: days from 1970-01-01 in the proleptic Gregorian calendar
/// (§6.8(2)). Valid values lie in [`Date::MIN`]..=[`Date::MAX`].
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
#[repr(transparent)]
pub struct Date(pub i32);

impl Date {
    /// 0001-01-01.
    pub const MIN: Date = Date(-719_162);
    /// 9999-12-31.
    pub const MAX: Date = Date(2_932_896);

    /// Whether the value lies in the range of §6.8(2).
    #[inline]
    pub const fn in_range(self) -> bool {
        self.0 >= Date::MIN.0 && self.0 <= Date::MAX.0
    }
}

/// A `duration`, in microseconds (§6.8(3)). Every `i64` is a valid
/// duration.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
#[repr(transparent)]
pub struct Duration(pub i64);

/// A generated key (§17.4(2)): the 16 bytes of a UUID version 7, held as
/// the unsigned 128-bit number they spell in big-endian order. The numeric
/// order of the number is therefore the order of the bytes, which is the
/// order §6.3 gives generated keys.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug, Default)]
#[repr(transparent)]
pub struct Uuid(pub u128);

impl Uuid {
    /// The key whose 16 bytes, in order, are `bytes`.
    #[inline]
    pub const fn from_bytes(bytes: [u8; 16]) -> Uuid {
        Uuid(u128::from_be_bytes(bytes))
    }

    /// The key's 16 bytes, in order.
    #[inline]
    pub const fn to_bytes(self) -> [u8; 16] {
        self.0.to_be_bytes()
    }

    /// The two words of the value: low, then high.
    #[inline]
    pub const fn to_words(self) -> [Word; 2] {
        split128(self.0)
    }

    /// The key held by two words (low, then high).
    #[inline]
    pub const fn from_words(lo: Word, hi: Word) -> Uuid {
        Uuid(join128(lo, hi))
    }
}

#[inline]
const fn split128(v: u128) -> [Word; 2] {
    [Word::from_bits(v as u64), Word::from_bits((v >> 64) as u64)]
}

#[inline]
const fn join128(lo: Word, hi: Word) -> u128 {
    (lo.bits() as u128) | ((hi.bits() as u128) << 64)
}

/// One non-null scalar value, decoded.
///
/// The `PartialEq` and `Eq` of this type compare representations (a
/// `float` by its bits), which is what tests of layouts need. The equality
/// of §6.3, under which `NaN` equals `NaN` and `-0` equals `+0`, belongs to
/// T-RT-03.
#[derive(Clone, Copy, Debug)]
pub enum Scalar {
    /// A `bool`.
    Bool(bool),
    /// An `int`.
    Int(i64),
    /// A `float`.
    Float(f64),
    /// A `time`.
    Time(Time),
    /// A `date`.
    Date(Date),
    /// A `duration`.
    Duration(Duration),
    /// A plain enum case, by index in declaration order.
    Enum(u32),
    /// A `decimal`.
    Decimal(Decimal),
    /// A generated `id`.
    Uuid(Uuid),
}

impl PartialEq for Scalar {
    fn eq(&self, other: &Scalar) -> bool {
        match (*self, *other) {
            (Scalar::Bool(a), Scalar::Bool(b)) => a == b,
            (Scalar::Int(a), Scalar::Int(b)) => a == b,
            (Scalar::Float(a), Scalar::Float(b)) => a.to_bits() == b.to_bits(),
            (Scalar::Time(a), Scalar::Time(b)) => a == b,
            (Scalar::Date(a), Scalar::Date(b)) => a == b,
            (Scalar::Duration(a), Scalar::Duration(b)) => a == b,
            (Scalar::Enum(a), Scalar::Enum(b)) => a == b,
            (Scalar::Decimal(a), Scalar::Decimal(b)) => a == b,
            (Scalar::Uuid(a), Scalar::Uuid(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Scalar {}

impl Scalar {
    /// Whether this value is of kind `kind` (for an enum case: whether its
    /// index is below the number of cases).
    #[inline]
    pub const fn is_of(self, kind: ScalarKind) -> bool {
        match (self, kind) {
            (Scalar::Bool(_), ScalarKind::Bool)
            | (Scalar::Int(_), ScalarKind::Int)
            | (Scalar::Float(_), ScalarKind::Float)
            | (Scalar::Time(_), ScalarKind::Time)
            | (Scalar::Date(_), ScalarKind::Date)
            | (Scalar::Duration(_), ScalarKind::Duration)
            | (Scalar::Decimal(_), ScalarKind::Decimal)
            | (Scalar::Uuid(_), ScalarKind::Uuid) => true,
            (Scalar::Enum(i), ScalarKind::Enum { cases }) => i < cases,
            _ => false,
        }
    }

    /// Writes the value's words (one or two) to the front of `out`.
    ///
    /// # Panics
    ///
    /// If `out` is shorter than the value's words.
    #[inline]
    pub fn write_words(self, out: &mut [Word]) {
        match self {
            Scalar::Bool(v) => out[0] = Word::from_bool(v),
            Scalar::Int(v) => out[0] = Word::from_i64(v),
            Scalar::Float(v) => out[0] = Word::from_f64(v),
            Scalar::Time(v) => out[0] = Word::from_i64(v.0),
            Scalar::Date(v) => out[0] = Word::from_i64(i64::from(v.0)),
            Scalar::Duration(v) => out[0] = Word::from_i64(v.0),
            Scalar::Enum(v) => out[0] = Word::from_bits(u64::from(v)),
            Scalar::Decimal(v) => out[..2].copy_from_slice(&v.to_words()),
            Scalar::Uuid(v) => out[..2].copy_from_slice(&v.to_words()),
        }
    }

    /// Reads a value of kind `kind` from the front of `words`. Returns
    /// `None` if the words are not a value of that kind: a `bool` other
    /// than `0` or `1`, a `date` outside `i32`, an enum index out of range.
    ///
    /// # Panics
    ///
    /// If `words` is shorter than the kind's words.
    pub fn read_words(kind: ScalarKind, words: &[Word]) -> Option<Scalar> {
        let w = words[0];
        Some(match kind {
            ScalarKind::Bool => match w.bits() {
                0 => Scalar::Bool(false),
                1 => Scalar::Bool(true),
                _ => return None,
            },
            ScalarKind::Int => Scalar::Int(w.as_i64()),
            ScalarKind::Float => Scalar::Float(w.as_f64()),
            ScalarKind::Time => Scalar::Time(Time(w.as_i64())),
            ScalarKind::Date => Scalar::Date(Date(i32::try_from(w.as_i64()).ok()?)),
            ScalarKind::Duration => Scalar::Duration(Duration(w.as_i64())),
            ScalarKind::Enum { cases } => {
                let i = u32::try_from(w.bits()).ok()?;
                if i >= cases {
                    return None;
                }
                Scalar::Enum(i)
            }
            ScalarKind::Decimal => Scalar::Decimal(Decimal::from_words(w, words[1])),
            ScalarKind::Uuid => Scalar::Uuid(Uuid::from_words(w, words[1])),
        })
    }

    /// The bytes of the value as stored in memory with `storage`, in the
    /// first `storage.size()` bytes of the result (little-endian; low word
    /// first for two-word values).
    pub(crate) fn to_mem(self, storage: Storage) -> [u8; 16] {
        let mut b = [0u8; 16];
        let mut w = [Word::ZERO; 2];
        self.write_words(&mut w);
        let lo = w[0].bits().to_le_bytes();
        match storage {
            Storage::U8 => b[0] = lo[0],
            Storage::U16 => b[..2].copy_from_slice(&lo[..2]),
            Storage::I32 => b[..4].copy_from_slice(&lo[..4]),
            Storage::I64 | Storage::F64 | Storage::Ptr => b[..8].copy_from_slice(&lo),
            Storage::I128 | Storage::U128 => {
                b[..8].copy_from_slice(&lo);
                b[8..].copy_from_slice(&w[1].bits().to_le_bytes());
            }
        }
        b
    }

    /// Decodes a value of kind `kind` from its stored bytes.
    pub(crate) fn from_mem(kind: ScalarKind, b: &[u8; 16]) -> Option<Scalar> {
        let lo = |n: usize| {
            let mut x = [0u8; 8];
            x[..n].copy_from_slice(&b[..n]);
            u64::from_le_bytes(x)
        };
        let words = match kind.storage() {
            Storage::U8 => [Word::from_bits(lo(1)), Word::ZERO],
            Storage::U16 => [Word::from_bits(lo(2)), Word::ZERO],
            Storage::I32 => [Word::from_i64(i64::from(lo(4) as u32 as i32)), Word::ZERO],
            Storage::I64 | Storage::F64 | Storage::Ptr => [Word::from_bits(lo(8)), Word::ZERO],
            Storage::I128 | Storage::U128 => {
                let mut hi = [0u8; 8];
                hi.copy_from_slice(&b[8..]);
                [
                    Word::from_bits(lo(8)),
                    Word::from_bits(u64::from_le_bytes(hi)),
                ]
            }
        };
        Scalar::read_words(kind, &words)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ranges_of_6_8_match_the_calendar() {
        // 9999-12-31T23:59:59.999999Z is one microsecond before
        // 10000-01-01T00:00:00Z = 253 402 300 800 s after the epoch.
        assert_eq!(Time::MAX.0 + 1, 253_402_300_800 * 1_000_000);
        // 0001-01-01 is 719 162 days before 1970-01-01.
        assert_eq!(Time::MIN.0, i64::from(Date::MIN.0) * 86_400 * 1_000_000);
        // 10000-01-01 is day 2 932 897.
        assert_eq!(
            (Time::MAX.0 + 1) / 86_400_000_000,
            i64::from(Date::MAX.0) + 1
        );
    }

    #[test]
    fn memory_round_trip_for_every_kind() {
        let cases = [
            (ScalarKind::Bool, Scalar::Bool(true)),
            (ScalarKind::Int, Scalar::Int(-5)),
            (ScalarKind::Float, Scalar::Float(-0.0)),
            (ScalarKind::Time, Scalar::Time(Time::MIN)),
            (ScalarKind::Date, Scalar::Date(Date(-1))),
            (ScalarKind::Duration, Scalar::Duration(Duration(i64::MIN))),
            (ScalarKind::Enum { cases: 300 }, Scalar::Enum(299)),
            (ScalarKind::Decimal, Scalar::Decimal(Decimal(-2))),
            (ScalarKind::Uuid, Scalar::Uuid(Uuid(u128::MAX - 7))),
        ];
        for (kind, v) in cases {
            let b = v.to_mem(kind.storage());
            assert_eq!(Scalar::from_mem(kind, &b), Some(v), "{kind:?}");
            for (i, byte) in b.iter().enumerate() {
                if i >= kind.storage().size() as usize {
                    assert_eq!(*byte, 0, "{kind:?} wrote past its width");
                }
            }
        }
    }
}
