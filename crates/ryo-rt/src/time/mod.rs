//! `time`, `date` and `duration` (§6.8): their arithmetic, the functions
//! of §26.5 that take them apart and put them together in a time zone,
//! their text forms, and the clock that `now()` reads (§29.6) (T-RT-06).
//!
//! The three representation types are the T-RT-01 contract's
//! ([`crate::layout::Time`], [`crate::layout::Date`],
//! [`crate::layout::Duration`]); this module adds their behaviour as
//! inherent methods and trait implementations, so a value keeps the one
//! representation the layouts fix.
//!
//! # What is here
//!
//! | Need | Item |
//! |---|---|
//! | Arithmetic that faults `overflow` outside the range (§6.8(4)) | `checked_*` on [`Time`], [`Duration`]; [`Date::add_days`], [`Date::add_months`] |
//! | The operator rows of §6.10 with a `duration` on the left of `/` | [`Duration::checked_div`] (by an `int`), [`Duration::checked_ratio`] (by a `duration`) |
//! | `make_date`, `d.year`, `d.month`, `d.day`, `d.weekday()`, `a.days_until(b)` | [`Date::from_ymd`], [`Date::year`], [`Date::month`], [`Date::day`], [`Date::weekday`], [`Date::days_until`] |
//! | `t.date(zone)`, `t.civil(zone)`, `d.at(h, m, s, zone)` | [`Time::date`], [`Time::civil`] ([`Civil`], [`Weekday`]), [`Date::at`] |
//! | `x.seconds()`, `x.minutes()`, `x.hours()` | [`Duration::as_seconds`], [`Duration::as_minutes`], [`Duration::as_hours`] |
//! | `t.format(pattern, zone)`, `d.format(pattern)` | [`Time::format`], [`Date::format`] ([`Formatted`]); [`check_pattern`] for a literal pattern |
//! | Zones and the database version (§1.3) | [`Zone`], [`zone_names`], [`TZDB_VERSION`] |
//! | `now()`, `today(zone)`, `freeze_time`, `advance_time` | [`Clock`], [`SystemClock`], [`TestClock`] |
//! | The `DURATION` literal (§2.6(4)) | [`Duration::parse_literal`] |
//! | Text forms (§24.2) | `write_text` and `parse_text` on each type, which `Display` and `FromStr` call |
//!
//! Every operation that can fail returns a typed error: a [`TimeFault`]
//! for the faults of §9.3, which a native raises with
//! [`TimeFault::into_fault`]; [`UnknownZone`] for a zone the database does
//! not have, which a native throws as `Invalid` (§26.5); a [`ParseError`]
//! for a text that is refused; a [`PatternError`] for a literal pattern that
//! is refused, or as a warning beside the text of any other.
//!
//! # Text forms
//!
//! Those of §24.2, which holes, JSON, paths, forms, environment values and
//! `T.parse` share:
//!
//! - `time`: `2024-05-01T08:30:00.000000Z`. Read: any RFC 3339 offset (`Z`,
//!   `+05:30`, `-08:00`), no fraction or one to six digits of it, no leap
//!   second. An instant in range is read even where its wall clock shows
//!   the year 0000.
//! - `date`: `2024-05-01`.
//! - `duration`: ISO 8601 in hours, minutes and seconds (`PT1H30M`,
//!   `-PT0.5S`, `PT0S`). Read: the same, and a count of days first
//!   (`P1DT2H`, `P7D`). [`Duration::parse_text`] says what is refused where
//!   §24.2 leaves a choice.
//!
//! The literal form of a `duration` (`90m`, §2.6(4)) is not a text form;
//! only [`Duration::parse_literal`] reads it.
//!
//! Each writer produces one text per value (the forms are canonical), and
//! each reader reads every text its writer produces back to the same
//! value, across the whole range; the tests check this for generated
//! values and the edges of each range.
//!
//! # Zones
//!
//! The IANA database is bundled into the binary through `jiff` with the
//! feature `tzdb-bundle-always` and read only through
//! `TimeZoneDatabase::bundled`, never the machine's copy, so a program
//! gives the same answers on every machine. Its version is
//! [`TZDB_VERSION`], as reported by `jiff-tzdb`, the crate `jiff` takes the
//! data from. `jiff` answers two questions only (the offset at an
//! instant, the possible offsets of a wall-clock time); the calendar, the
//! range checks and the choice of instant in a gap or fold are this
//! module's.
//!
//! # Cost
//!
//! Arithmetic, field access, civil conversions, the text forms (written
//! into a buffer on the stack, read in one pass) and reading a clock do
//! not allocate. Two things do: `format` returns a new `String`
//! (`format_to` appends to the caller's and allocates only if it must
//! grow), and the first lookup of each zone name parses its data, which
//! the database then keeps; later lookups take a read lock and clone a
//! reference count. A wall-clock time inside a gap costs a binary search
//! of about 37 offset lookups.
//!
//! # Design note
//!
//! ## Decisions
//!
//! - **Behaviour on the contract's types.** The representations are
//!   frozen in `layout`, whose note gives their arithmetic to this task;
//!   wrapping them in new types here would give each value two Rust types
//!   and force conversions at every native.
//! - **Faults as values.** Arithmetic returns `Result<_, TimeFault>`
//!   rather than raising: the interpreter, the native tier and the natives
//!   each turn a fault into their own unwinding, and a `Result` costs
//!   nothing on the path that succeeds.
//! - **The calendar is closed-form arithmetic** on day numbers (no table,
//!   no loop), valid for any `i64` day, so a word outside the range never
//!   panics: it is rejected by a range check.
//! - **One reader of patterns.** [`check_pattern`] and `format` walk a
//!   pattern with the same iterator, so what is a compile error in a literal
//!   is exactly what is reported as a warning at run time (SF-10), and
//!   `format` reads its pattern once.
//! - **The strict reading of a `duration`.** Where §24.2 leaves a choice,
//!   the reader takes only what the writer could have written: accepting
//!   more later breaks no program, accepting less would.
//! - **Exact zone names.** The database matches names without regard to
//!   case; §26.5 speaks of names the database has, so `europe/paris` is
//!   refused, as is `Etc/Unknown`, which the library knows but the
//!   database does not have.
//!
//! ## Alternatives rejected
//!
//! - **The machine's zone database** (`/usr/share/zoneinfo`, `jiff`'s
//!   default): answers would change with the machine and its updates, and
//!   §1.3 asks for one reported version.
//! - **`jiff`'s own disambiguation** for `d.at`: its "compatible" rule
//!   moves a time in a gap forward by the gap's length (02:30 becomes
//!   03:30), where §26.5 asks for the instant of the jump itself (03:00).
//! - **`jiff` timestamps as the representation, or `jiff` types in the
//!   interface**: `jiff` stops a little over a day before the end of the
//!   range of `time`, and its types would tie every consumer to it.
//! - **A floating-point or nanosecond representation** (the 0.1 model
//!   used floats of nanoseconds and `chrono`): §6.8 fixes signed 64-bit
//!   microseconds; floats lose precision and nanoseconds cover only about
//!   584 years.
//! - **The machine's local zone anywhere** (0.1's `now()` read it): every
//!   zone is an argument, `UTC` by default (§26.5).
//! - **Saturating or wrapping arithmetic**: §6.8(4) makes leaving the
//!   range a fault.
//! - **`num::decimal::div` for the ratio of two durations**: it gives the
//!   same result through a 192-bit dividend; here the exact dividend fits
//!   128 bits, and the function stays `const`.
//! - **A parsed form of a pattern**, built once for a literal: it would
//!   allocate, and save only the reading that is done while writing.
//! - **Refusing an unknown letter at run time**: a typo such as `YY` prints
//!   itself, but §26.5 defines no error for it (SF-10), so it is reported
//!   beside the text and logged.
//! - **`chrono`**: unmaintained (see the workspace manifest); `jiff` is the
//!   approved crate.

#![warn(missing_docs)]
#![forbid(unsafe_code)]

mod calendar;
mod civil;
mod clock;
mod date;
mod duration;
mod error;
mod format;
mod instant;
mod text;
mod zone;

pub use crate::layout::{Date, Duration, Time};
pub use civil::{Civil, Weekday};
pub use clock::{Clock, SystemClock, TestClock};
pub use error::{
    ParseError, ParseErrorKind, PatternError, PatternErrorKind, TimeFault, UnknownZone,
};
pub use format::{Formatted, PatternSubject, check_pattern};
pub use zone::{TZDB_VERSION, Zone, zone_names};
