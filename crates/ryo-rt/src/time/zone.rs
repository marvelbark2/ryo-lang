//! Time zones (§26.5) from the IANA time-zone database bundled into the
//! binary, so that the zones never depend on the machine (§1.3 makes the
//! database's version implementation-defined and reported:
//! [`TZDB_VERSION`]).
//!
//! The database is read through `jiff`, whose bundled copy is the one
//! `jiff-tzdb` carries. `jiff` is used only to answer "what offset is in
//! force at this instant" and "which offsets can this wall-clock time
//! have"; the calendar, the range checks and the choice of instant in a
//! gap or a fold (§26.5, `d.at`) are this module's own, and no `jiff` type
//! appears in its interface.

use std::fmt;
use std::sync::OnceLock;

use jiff::Timestamp;
use jiff::civil::DateTime;
use jiff::tz::{AmbiguousOffset, Offset, TimeZone, TimeZoneDatabase};

use super::calendar::MICROS_PER_SECOND;
use super::error::{TimeFault, UnknownZone};
use crate::layout::{Duration, Time};

/// The version of the IANA time-zone database bundled into this build
/// (§1.3), such as `2026f`: the release that `jiff-tzdb`, the crate whose
/// data `jiff` bundles, says it carries.
///
/// A build of `jiff-tzdb` that does not know its release does not compile
/// here, so the version is always reported.
pub const TZDB_VERSION: &str = match jiff_tzdb::VERSION {
    Some(version) => version,
    None => panic!("jiff-tzdb does not say which release of the database it carries"),
};

/// A time zone of the bundled database, resolved from its IANA name
/// (§26.5).
///
/// Cloning a zone is cheap (a reference count). Resolving a name parses the
/// zone's data on its first use in the process; after that it takes the
/// database's lock for reading, which every worker shares, and a binary
/// search. A caller that knows its zones in advance, such as those a program
/// names in literals, resolves each once and keeps the `Zone`.
#[derive(Clone)]
pub struct Zone {
    tz: TimeZone,
}

impl Zone {
    /// `UTC`, the default zone of the functions of §26.5. No lookup.
    pub const fn utc() -> Zone {
        Zone { tz: TimeZone::UTC }
    }

    /// The zone named `name`, which must be a name the bundled database
    /// has, spelt exactly (case included): `"Europe/Paris"`, not
    /// `"europe/paris"`. A name the database does not have is
    /// [`UnknownZone`], which §26.5 makes the error `Invalid`.
    ///
    /// The first lookup of a name parses its data (and allocates); later
    /// ones find it in the database's cache.
    pub fn lookup(name: &str) -> Result<Zone, UnknownZone> {
        if name == "UTC" {
            return Ok(Zone::utc());
        }
        let tz = TimeZoneDatabase::bundled()
            .get(name)
            .map_err(|_| UnknownZone)?;
        // The database matches names without regard to case and knows the
        // non-IANA name `Etc/Unknown`; neither is a name it has.
        if tz.is_unknown() || tz.iana_name() != Some(name) {
            return Err(UnknownZone);
        }
        Ok(Zone { tz })
    }

    /// The zone's IANA name.
    pub fn name(&self) -> &str {
        self.tz.iana_name().unwrap_or("UTC")
    }

    /// The offset from UTC in force at `t` in this zone: local time is
    /// `t + offset`.
    pub fn offset_at(&self, t: Time) -> Duration {
        Duration(self.offset_micros(t.0))
    }

    /// The offset in force at the instant `micros`, in microseconds.
    ///
    /// `jiff` represents instants up to 9999-12-30T22:00:00Z, a little
    /// over a day short of the end of the range of `time` (§6.8(1)); an
    /// instant after that is looked up at that limit. That is exact for
    /// the bundled database, in which no zone changes its offset after
    /// 9999-12-29 (a test checks every zone).
    pub(crate) fn offset_micros(&self, micros: i64) -> i64 {
        let (lo, hi) = jiff_range();
        let ts = Timestamp::from_microsecond(micros.clamp(lo, hi))
            .expect("an instant within jiff's range");
        offset_to_micros(self.tz.to_offset(ts))
    }

    /// The instant at which the wall clock of this zone reads `local`
    /// (microseconds since that clock read midnight of 1970-01-01), the
    /// civil fields of which are given in `dt`, by the rule of §26.5 for
    /// `d.at`: in a gap, the instant at which the clocks jumped; in a fold,
    /// the first of the two instants. The result may lie outside the range
    /// of `time`; the caller checks.
    pub(crate) fn instant_of_local(&self, local: i64, dt: DateTime) -> i64 {
        match self.tz.to_ambiguous_timestamp(dt).offset() {
            AmbiguousOffset::Unambiguous { offset } => local - offset_to_micros(offset),
            AmbiguousOffset::Fold { before, after } => {
                // The earlier instant is the one taken with the larger
                // offset.
                let a = local - offset_to_micros(before);
                let b = local - offset_to_micros(after);
                a.min(b)
            }
            AmbiguousOffset::Gap { before, after } => self.first_instant_after_gap(
                local,
                offset_to_micros(before),
                offset_to_micros(after),
            ),
        }
    }

    /// The instant of the transition that skips `local`: the clocks moved
    /// from `before` to `after` (`after > before`), so the transition lies
    /// after `local - after` (when the offset was still `before`) and at or
    /// before `local - before`. A binary search over that window finds the
    /// first instant whose offset is no longer `before`. The window is as
    /// long as the gap, a day at most in the database (Pacific/Apia skipped
    /// 2011-12-30), so this takes about 37 offset lookups; it runs only for
    /// a wall-clock time in a gap.
    fn first_instant_after_gap(&self, local: i64, before: i64, after: i64) -> i64 {
        let mut lo = local - after;
        let mut hi = local - before;
        debug_assert!(lo < hi, "a gap moves the clocks forward");
        debug_assert_eq!(self.offset_micros(lo), before);
        debug_assert_ne!(self.offset_micros(hi), before);
        while hi - lo > 1 {
            let mid = lo + (hi - lo) / 2;
            if self.offset_micros(mid) == before {
                lo = mid;
            } else {
                hi = mid;
            }
        }
        hi
    }

    /// Resolves the wall-clock moment `year-month-day hour:minute:second`
    /// (already checked to exist in the calendar) to a `time`, or the fault
    /// `overflow` if it falls outside the range of `time` (§6.8(4)).
    pub(crate) fn resolve(
        &self,
        local: i64,
        fields: (i64, u8, u8, u8, u8, u8),
    ) -> Result<Time, TimeFault> {
        let (year, month, day, hour, minute, second) = fields;
        let year = i16::try_from(year).map_err(|_| TimeFault::Overflow)?;
        // Every field is in range for jiff: years 1 to 9999, a day that
        // exists, hours below 24, minutes and seconds below 60.
        let dt = DateTime::new(
            year,
            month as i8,
            day as i8,
            hour as i8,
            minute as i8,
            second as i8,
            0,
        )
        .map_err(|_| TimeFault::Conversion)?;
        let t = Time(self.instant_of_local(local, dt));
        if t.in_range() {
            Ok(t)
        } else {
            Err(TimeFault::Overflow)
        }
    }
}

impl PartialEq for Zone {
    /// Two zones are equal when they have the same name.
    fn eq(&self, other: &Zone) -> bool {
        self.name() == other.name()
    }
}

impl Eq for Zone {}

impl fmt::Debug for Zone {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("Zone").field(&self.name()).finish()
    }
}

impl Default for Zone {
    /// `UTC`.
    fn default() -> Zone {
        Zone::utc()
    }
}

/// Every zone name of the bundled database, sorted by byte value. Built
/// once, on first use.
pub fn zone_names() -> &'static [Box<str>] {
    static NAMES: OnceLock<Vec<Box<str>>> = OnceLock::new();
    NAMES.get_or_init(|| {
        let mut names: Vec<Box<str>> = TimeZoneDatabase::bundled()
            .available()
            .map(|n| Box::from(n.as_str()))
            .collect();
        names.sort();
        names.dedup();
        names
    })
}

fn offset_to_micros(offset: Offset) -> i64 {
    i64::from(offset.seconds()) * MICROS_PER_SECOND
}

/// The instants `jiff` accepts from a count of microseconds: its range
/// in whole seconds (the last instant it represents has a fraction that
/// `Timestamp::from_microsecond` refuses).
fn jiff_range() -> (i64, i64) {
    (
        Timestamp::MIN.as_second() * MICROS_PER_SECOND,
        Timestamp::MAX.as_second() * MICROS_PER_SECOND,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_are_exact() {
        assert_eq!(Zone::lookup("Europe/Paris").unwrap().name(), "Europe/Paris");
        assert_eq!(Zone::lookup("UTC").unwrap(), Zone::utc());
        assert_eq!(Zone::lookup("europe/paris"), Err(UnknownZone));
        assert_eq!(Zone::lookup("utc"), Err(UnknownZone));
        assert_eq!(Zone::lookup("Etc/Unknown"), Err(UnknownZone));
        assert_eq!(Zone::lookup(""), Err(UnknownZone));
        assert_eq!(Zone::lookup("Mars/Olympus_Mons"), Err(UnknownZone));
        assert_eq!(Zone::lookup("+01:00"), Err(UnknownZone));
        assert_eq!(Zone::lookup("EST5EDT,M3.2.0,M11.1.0"), Err(UnknownZone));
    }

    #[test]
    fn every_listed_name_resolves_to_itself() {
        let names = zone_names();
        assert!(names.len() > 300, "{} zones", names.len());
        assert!(names.windows(2).all(|w| w[0] < w[1]));
        // A few of them under Miri, where reading a zone's data is slow.
        for name in names.iter().step_by(if cfg!(miri) { 100 } else { 1 }) {
            let zone = Zone::lookup(name).unwrap_or_else(|_| panic!("{name}"));
            assert_eq!(zone.name(), &**name);
        }
    }

    #[test]
    fn offsets() {
        let paris = Zone::lookup("Europe/Paris").unwrap();
        // 2024-01-15T12:00:00Z (winter, +01:00) and 2024-07-15T12:00:00Z
        // (summer, +02:00).
        assert_eq!(paris.offset_at(Time(1_705_320_000_000_000)), Duration::HOUR);
        assert_eq!(
            paris.offset_at(Time(1_721_044_800_000_000)),
            Duration(2 * Duration::HOUR.0)
        );
        assert_eq!(Zone::utc().offset_at(Time::MAX), Duration::ZERO);
        assert_eq!(Zone::utc().offset_at(Time::MIN), Duration::ZERO);
    }

    #[test]
    fn debug_shows_the_name() {
        assert_eq!(format!("{:?}", Zone::utc()), "Zone(\"UTC\")");
    }
}
