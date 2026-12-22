//! Ranges (§7.6, §7.7): no value of the language, so nothing here is an
//! object. A range is the state of a `for` ([`IntRange`]), the bounds of a
//! sub-list ([`bounds`]) or a test of membership ([`range_contains`]).

use core::cmp::Ordering;
use core::fmt;
use core::iter::FusedIterator;
use core::ops::Range;

use super::CollError;
use crate::abi::Item;
use crate::cmp;
use crate::desc::OwnerBodies;

/// Whether the end of a range belongs to it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum RangeEnd {
    /// `a..b`: it does.
    Included,
    /// `a..<b`: it does not.
    Excluded,
}

/// The operator, as a program writes it.
impl fmt::Display for RangeEnd {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            RangeEnd::Included => "..",
            RangeEnd::Excluded => "..<",
        })
    }
}

/// The part of a sequence of `len` items that a range names, by the rule of
/// §7.6(4), or [`CollError::Range`]. No bound overflows, whatever the two
/// numbers are.
///
/// ```
/// use ryo_rt::coll::{RangeEnd, bounds};
///
/// assert_eq!(bounds(1, 2, RangeEnd::Included, 4), Ok(1..3));
/// assert_eq!(bounds(1, 2, RangeEnd::Excluded, 4), Ok(1..2));
/// assert!(bounds(0, i64::MAX, RangeEnd::Included, 4).is_err());
/// ```
pub fn bounds(from: i64, to: i64, end: RangeEnd, len: usize) -> Result<Range<usize>, CollError> {
    let stop = match end {
        // One past the largest `int` is past the end of any sequence too.
        RangeEnd::Included => to.checked_add(1),
        RangeEnd::Excluded => Some(to),
    };
    let start = usize::try_from(from).ok();
    let stop = stop.and_then(|s| usize::try_from(s).ok());
    match (start, stop) {
        (Some(start), Some(stop)) if start <= stop && stop <= len => Ok(start..stop),
        _ => Err(CollError::Range { from, to, end, len }),
    }
}

/// The state of a `for` over a range of `int`s (§7.7(1)): what is left to
/// give. A plain value, so a task that is suspended in the body keeps it.
///
/// It gives nothing where the end is less than the start, and stops after
/// the largest `int` without passing it.
///
/// ```
/// use ryo_rt::coll::{IntRange, RangeEnd};
///
/// let r = IntRange::new(1, 3, RangeEnd::Included);
/// assert_eq!(r.collect::<Vec<_>>(), [1, 2, 3]);
/// assert_eq!(IntRange::new(3, 3, RangeEnd::Excluded).next(), None);
/// ```
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct IntRange {
    /// The next item and the last one, unless `done`.
    next: i64,
    last: i64,
    done: bool,
}

impl IntRange {
    /// The items from `from` to `to`.
    #[inline]
    pub const fn new(from: i64, to: i64, end: RangeEnd) -> IntRange {
        let (last, done) = match end {
            RangeEnd::Included => (to, from > to),
            // Where there is an item, `to` is above some `int`, so one less
            // does not overflow.
            RangeEnd::Excluded => (to.wrapping_sub(1), from >= to),
        };
        IntRange {
            next: from,
            last,
            done,
        }
    }

    /// How many items are left: up to 2⁶⁴.
    pub const fn left(&self) -> u128 {
        if self.done {
            0
        } else {
            (self.last as i128 - self.next as i128) as u128 + 1
        }
    }
}

impl Iterator for IntRange {
    type Item = i64;

    #[inline]
    fn next(&mut self) -> Option<i64> {
        if self.done {
            return None;
        }
        let v = self.next;
        if v == self.last {
            self.done = true;
        } else {
            self.next = v + 1;
        }
        Some(v)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match usize::try_from(self.left()) {
            Ok(n) => (n, Some(n)),
            Err(_) => (usize::MAX, None),
        }
    }
}

impl FusedIterator for IntRange {}

/// `x in from..to` and `x in from..<to`, over any ordered type, by the
/// order of §6.3. The three are values of one type, and none of them is
/// `null`: the checker refuses an operand or a bound that can be
/// (§6.3(3), SFI-263).
///
/// A `null` given all the same is no error here. It takes the place that
/// the order gives it, before every value: as `x` it lies in no range that
/// begins at a value, as `from` it leaves the range open below, and as `to`
/// it leaves nothing but `null` itself.
///
/// ```
/// use ryo_rt::abi::Item;
/// use ryo_rt::coll::{RangeEnd, range_contains};
/// use ryo_rt::layout::Scalar;
///
/// let n = |v| Item::Scalar(Scalar::Float(v));
/// assert_eq!(range_contains(n(0.0), n(1.0), RangeEnd::Included, n(1.0)), Ok(true));
/// assert_eq!(range_contains(n(0.0), n(1.0), RangeEnd::Excluded, n(1.0)), Ok(false));
/// ```
pub fn range_contains<'v>(
    from: Item<'v>,
    to: Item<'v>,
    end: RangeEnd,
    x: Item<'v>,
) -> Result<bool, CollError> {
    // Both ends are compared whatever the first says, so that a pair the
    // checker should have refused never passes unseen.
    let low = cmp::cmp(&OwnerBodies, from, x)?;
    let high = cmp::cmp(&OwnerBodies, x, to)?;
    Ok(low != Ordering::Greater
        && match end {
            RangeEnd::Included => high != Ordering::Greater,
            RangeEnd::Excluded => high == Ordering::Less,
        })
}
