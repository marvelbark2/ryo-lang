//! `Weekday` and `Civil`, the two standard types §26.5 gives the
//! functions that take a `time` or a `date` apart.

use crate::layout::Duration;

/// A day of the week: the standard plain enum `Weekday`, whose cases are
/// `monday` to `sunday` in that order (§26.5). The discriminant is the
/// case's index in declaration order, which is the value a plain enum
/// holds in its slot (plan ch. 4.5).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
#[repr(u8)]
pub enum Weekday {
    /// `monday`, index 0.
    Monday = 0,
    /// `tuesday`, index 1.
    Tuesday = 1,
    /// `wednesday`, index 2.
    Wednesday = 2,
    /// `thursday`, index 3.
    Thursday = 3,
    /// `friday`, index 4.
    Friday = 4,
    /// `saturday`, index 5.
    Saturday = 5,
    /// `sunday`, index 6.
    Sunday = 6,
}

impl Weekday {
    /// Every weekday, in declaration order.
    pub const ALL: [Weekday; 7] = [
        Weekday::Monday,
        Weekday::Tuesday,
        Weekday::Wednesday,
        Weekday::Thursday,
        Weekday::Friday,
        Weekday::Saturday,
        Weekday::Sunday,
    ];

    /// The case's index in declaration order: 0 for `monday` to 6 for
    /// `sunday`.
    #[inline]
    pub const fn index(self) -> u32 {
        self as u32
    }

    /// The case of index `index`, if there is one.
    #[inline]
    pub const fn from_index(index: u32) -> Option<Weekday> {
        if index < 7 {
            Some(Weekday::ALL[index as usize])
        } else {
            None
        }
    }

    /// The case's name in a Ryo program: `monday` to `sunday`.
    pub const fn name(self) -> &'static str {
        match self {
            Weekday::Monday => "monday",
            Weekday::Tuesday => "tuesday",
            Weekday::Wednesday => "wednesday",
            Weekday::Thursday => "thursday",
            Weekday::Friday => "friday",
            Weekday::Saturday => "saturday",
            Weekday::Sunday => "sunday",
        }
    }

    /// The English three-letter name that the pattern `ddd` writes
    /// (§26.5): `Mon` to `Sun`.
    pub const fn short_name(self) -> &'static str {
        match self {
            Weekday::Monday => "Mon",
            Weekday::Tuesday => "Tue",
            Weekday::Wednesday => "Wed",
            Weekday::Thursday => "Thu",
            Weekday::Friday => "Fri",
            Weekday::Saturday => "Sat",
            Weekday::Sunday => "Sun",
        }
    }
}

/// The English three-letter name of a month (1 to 12) that the pattern
/// `MMM` writes (§26.5): `Jan` to `Dec`.
///
/// # Panics
///
/// If `month` is not 1 to 12: the callers have it from the calendar.
pub(crate) const fn month_short_name(month: u8) -> &'static str {
    const NAMES: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    NAMES[month as usize - 1]
}

/// A `time` taken apart in a zone: the standard record type `Civil` of
/// §26.5 (`t.civil(zone)`).
///
/// The fields are the wall-clock reading in the zone at that instant and
/// the zone's offset from UTC then (local time = UTC + `offset`). Because
/// the offset is applied to the instant, the wall-clock date of an instant
/// near either end of the range of `time` may fall in year 0 or 10000;
/// those years are still given as they are.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Civil {
    /// The year.
    pub year: i32,
    /// The month, 1 to 12.
    pub month: u8,
    /// The day of the month, 1 to 31.
    pub day: u8,
    /// The hour, 0 to 23.
    pub hour: u8,
    /// The minute, 0 to 59.
    pub minute: u8,
    /// The second, 0 to 59 (there are no leap seconds, §6.8(1)).
    pub second: u8,
    /// The microsecond within the second, 0 to 999,999.
    pub micro: u32,
    /// The day of the week.
    pub weekday: Weekday,
    /// The zone's offset from UTC at that instant.
    pub offset: Duration,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn weekday_indices_follow_declaration_order() {
        for (i, w) in Weekday::ALL.iter().enumerate() {
            assert_eq!(w.index() as usize, i);
            assert_eq!(Weekday::from_index(i as u32), Some(*w));
        }
        assert_eq!(Weekday::from_index(7), None);
        assert_eq!(Weekday::Monday.name(), "monday");
        assert_eq!(Weekday::Sunday.short_name(), "Sun");
    }

    #[test]
    fn month_names() {
        assert_eq!(month_short_name(1), "Jan");
        assert_eq!(month_short_name(9), "Sep");
        assert_eq!(month_short_name(12), "Dec");
    }
}
