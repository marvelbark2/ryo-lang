//! `t.format(pattern, zone)` and `d.format(pattern)` (§26.5). The rules a
//! pattern follows are stated on [`check_pattern`].

use std::fmt::Write as _;

use super::civil::{Weekday, month_short_name};
use super::error::{PatternError, PatternErrorKind};
use super::text::AsciiBuf;
use super::zone::Zone;
use crate::layout::{Date, Time};

/// What a pattern formats: an instant in a zone, or a date.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum PatternSubject {
    /// A `time` (`t.format`): every pattern of §26.5 applies.
    Time,
    /// A `date` (`d.format`): no `HH`, `mm` or `ss`.
    Date,
}

/// Checks `pattern` for the subject it formats, as `format` would,
/// without formatting anything: for a compiler that checks a literal
/// pattern, and as the statement of the rules.
///
/// A pattern is read left to right. At each place, in this order:
///
/// - `[` copies the text up to the next `]` (§26.5); a `[` with no `]`
///   after it is refused.
/// - One of the patterns of §26.5, longest first: `YYYY` (the year, at
///   least four digits), `MMM` (`Jan` to `Dec`), `MM` (the month, two
///   digits), `DD` (the day, two digits), `ddd` (`Mon` to `Sun`), `HH`
///   (the hour, two digits), `mm` (the minute) and `ss` (the second).
///   So `MMMM` is `MMM` then a lone `M`, which is refused.
/// - Any other ASCII letter, and a `]` outside brackets, is refused:
///   §26.5 says what the patterns and brackets do and nothing of other
///   letters, so no pattern is accepted whose meaning would have to be
///   guessed (`YY`, `D`, `hh`; a literal `T` is written `[T]`).
/// - Any other character (`-`, `:`, `/`, `,`, a space, a digit, a
///   non-ASCII character) is copied.
///
/// For a `date` ([`PatternSubject::Date`]), `HH`, `mm` and `ss` are
/// refused: a date has no time of day.
pub fn check_pattern(pattern: &str, subject: PatternSubject) -> Result<(), PatternError> {
    for piece in Pieces::new(pattern, subject) {
        piece?;
    }
    Ok(())
}

impl Time {
    /// This instant in `zone`, formatted by `pattern` (§26.5,
    /// `t.format(pattern, zone)`), or the reason [`check_pattern`] refuses
    /// the pattern.
    pub fn format(self, pattern: &str, zone: &Zone) -> Result<String, PatternError> {
        let mut out = String::with_capacity(pattern.len() + 8);
        self.format_to(pattern, zone, &mut out)?;
        Ok(out)
    }

    /// As [`Time::format`], appending to `out`, which is left unchanged if
    /// the pattern is refused. Allocates only if `out` must grow.
    pub fn format_to(
        self,
        pattern: &str,
        zone: &Zone,
        out: &mut String,
    ) -> Result<(), PatternError> {
        check_pattern(pattern, PatternSubject::Time)?;
        let c = self.civil(zone);
        let fields = Fields {
            year: i64::from(c.year),
            month: c.month,
            day: c.day,
            weekday: c.weekday,
            hour: c.hour,
            minute: c.minute,
            second: c.second,
        };
        write_pieces(pattern, PatternSubject::Time, &fields, out);
        Ok(())
    }
}

impl Date {
    /// This date formatted by `pattern` (§26.5, `d.format(pattern)`), or
    /// the reason [`check_pattern`] refuses the pattern (which includes the
    /// time-of-day patterns `HH`, `mm` and `ss`).
    pub fn format(self, pattern: &str) -> Result<String, PatternError> {
        let mut out = String::with_capacity(pattern.len() + 8);
        self.format_to(pattern, &mut out)?;
        Ok(out)
    }

    /// As [`Date::format`], appending to `out`, which is left unchanged if
    /// the pattern is refused. Allocates only if `out` must grow.
    pub fn format_to(self, pattern: &str, out: &mut String) -> Result<(), PatternError> {
        check_pattern(pattern, PatternSubject::Date)?;
        let (year, month, day) = self.ymd();
        let fields = Fields {
            year: i64::from(year),
            month,
            day,
            weekday: self.weekday(),
            hour: 0,
            minute: 0,
            second: 0,
        };
        write_pieces(pattern, PatternSubject::Date, &fields, out);
        Ok(())
    }
}

/// The fields a pattern can show.
struct Fields {
    year: i64,
    month: u8,
    day: u8,
    weekday: Weekday,
    hour: u8,
    minute: u8,
    second: u8,
}

/// One piece of a pattern.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Piece<'p> {
    Literal(&'p str),
    Year,
    MonthName,
    Month,
    Day,
    WeekdayName,
    Hour,
    Minute,
    Second,
}

/// The patterns of §26.5 and what they write, longest first among those
/// that share a letter.
const TOKENS: [(&str, Piece<'static>); 8] = [
    ("YYYY", Piece::Year),
    ("MMM", Piece::MonthName),
    ("MM", Piece::Month),
    ("DD", Piece::Day),
    ("ddd", Piece::WeekdayName),
    ("HH", Piece::Hour),
    ("mm", Piece::Minute),
    ("ss", Piece::Second),
];

/// The pieces of a pattern, or the first reason it is refused.
struct Pieces<'p> {
    pattern: &'p str,
    pos: usize,
    subject: PatternSubject,
    failed: bool,
}

impl<'p> Pieces<'p> {
    fn new(pattern: &'p str, subject: PatternSubject) -> Self {
        Pieces {
            pattern,
            pos: 0,
            subject,
            failed: false,
        }
    }

    fn fail(
        &mut self,
        kind: PatternErrorKind,
        offset: usize,
    ) -> Option<Result<Piece<'p>, PatternError>> {
        self.failed = true;
        Some(Err(PatternError { kind, offset }))
    }
}

impl<'p> Iterator for Pieces<'p> {
    type Item = Result<Piece<'p>, PatternError>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.failed {
            return None;
        }
        let rest = &self.pattern[self.pos..];
        let start = self.pos;
        let first = *rest.as_bytes().first()?;
        match first {
            b'[' => {
                let Some(close) = rest[1..].find(']') else {
                    return self.fail(PatternErrorKind::Unclosed, start);
                };
                self.pos += close + 2;
                Some(Ok(Piece::Literal(&rest[1..=close])))
            }
            b']' => self.fail(PatternErrorKind::StrayClose, start),
            b if b.is_ascii_alphabetic() => {
                let Some(&(text, piece)) = TOKENS.iter().find(|(t, _)| rest.starts_with(t)) else {
                    return self.fail(PatternErrorKind::UnknownLetter(char::from(b)), start);
                };
                if self.subject == PatternSubject::Date
                    && matches!(piece, Piece::Hour | Piece::Minute | Piece::Second)
                {
                    return self.fail(PatternErrorKind::TimeOfDayInDate, start);
                }
                self.pos += text.len();
                Some(Ok(piece))
            }
            _ => {
                // A run of characters that are copied. `[`, `]` and ASCII
                // letters are single bytes that never occur inside a
                // multi-byte character, so the run ends on a boundary.
                let len = rest
                    .bytes()
                    .position(|b| b == b'[' || b == b']' || b.is_ascii_alphabetic())
                    .unwrap_or(rest.len());
                self.pos += len;
                Some(Ok(Piece::Literal(&rest[..len])))
            }
        }
    }
}

/// Writes an already checked pattern.
fn write_pieces(pattern: &str, subject: PatternSubject, f: &Fields, out: &mut String) {
    for piece in Pieces::new(pattern, subject) {
        let Ok(piece) = piece else {
            // The caller checked the pattern.
            debug_assert!(false, "an unchecked pattern");
            return;
        };
        let mut num = AsciiBuf::<24>::new();
        match piece {
            Piece::Literal(s) => out.push_str(s),
            Piece::Year => {
                num.push_year(f.year);
                out.push_str(num.as_str());
            }
            Piece::MonthName => out.push_str(month_short_name(f.month)),
            Piece::Month => push2(out, f.month),
            Piece::Day => push2(out, f.day),
            Piece::WeekdayName => out.push_str(f.weekday.short_name()),
            Piece::Hour => push2(out, f.hour),
            Piece::Minute => push2(out, f.minute),
            Piece::Second => push2(out, f.second),
        }
    }
}

/// Appends a number below 100 as two digits.
fn push2(out: &mut String, v: u8) {
    // Writing to a String does not fail.
    let _ = write!(out, "{v:02}");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i64, m: i64, d: i64) -> Date {
        Date::from_ymd(y, m, d).unwrap()
    }

    fn kind(pattern: &str, subject: PatternSubject) -> PatternErrorKind {
        check_pattern(pattern, subject).unwrap_err().kind
    }

    #[test]
    fn every_pattern() {
        // 2024-03-05T07:08:09Z, a Tuesday.
        let t = Time::from_utc(2024, 3, 5, 7, 8, 9, 0).unwrap();
        let utc = Zone::utc();
        assert_eq!(
            t.format("YYYY-MM-DD HH:mm:ss", &utc).unwrap(),
            "2024-03-05 07:08:09"
        );
        assert_eq!(
            t.format("ddd, DD MMM YYYY", &utc).unwrap(),
            "Tue, 05 Mar 2024"
        );
        assert_eq!(
            t.format("YYYY-MM-DD[T]HH:mm:ss[Z]", &utc).unwrap(),
            "2024-03-05T07:08:09Z"
        );
        assert_eq!(
            t.format("[YYYY is the year] YYYY", &utc).unwrap(),
            "YYYY is the year 2024"
        );
        assert_eq!(t.format("", &utc).unwrap(), "");
        assert_eq!(t.format("[]", &utc).unwrap(), "");
        assert_eq!(t.format("[[]", &utc).unwrap(), "[");
        assert_eq!(
            t.format("à DD/MM — 12h", &utc).map_err(|e| e.kind),
            Err(PatternErrorKind::UnknownLetter('h'))
        );
        assert_eq!(t.format("à DD/MM — 12[h]", &utc).unwrap(), "à 05/03 — 12h");
        assert_eq!(date(1, 1, 1).format("YYYY").unwrap(), "0001");
    }

    #[test]
    fn date_patterns() {
        let d = date(2024, 12, 25);
        assert_eq!(d.format("ddd DD MMM YYYY").unwrap(), "Wed 25 Dec 2024");
        assert_eq!(d.format("YYYYMMDD").unwrap(), "20241225");
        assert_eq!(
            d.format("YYYY-MM-DD HH:mm").map_err(|e| e.kind),
            Err(PatternErrorKind::TimeOfDayInDate)
        );
    }

    #[test]
    fn longest_match_first() {
        let d = date(2024, 1, 2);
        // MMMM is MMM then a lone M; DDD is DD then a lone D.
        assert_eq!(
            kind("MMMM", PatternSubject::Date),
            PatternErrorKind::UnknownLetter('M')
        );
        assert_eq!(
            kind("DDD", PatternSubject::Date),
            PatternErrorKind::UnknownLetter('D')
        );
        assert_eq!(
            kind("YYYYY", PatternSubject::Date),
            PatternErrorKind::UnknownLetter('Y')
        );
        // MMMMM is MMM then MM.
        assert_eq!(d.format("MMMMM").unwrap(), "Jan01");
        assert_eq!(d.format("MMM[M]").unwrap(), "JanM");
        assert_eq!(d.format("dddDD").unwrap(), "Tue02");
    }

    #[test]
    fn refusals() {
        assert_eq!(
            kind("YY", PatternSubject::Time),
            PatternErrorKind::UnknownLetter('Y')
        );
        assert_eq!(
            kind("hh", PatternSubject::Time),
            PatternErrorKind::UnknownLetter('h')
        );
        assert_eq!(
            kind("dd", PatternSubject::Time),
            PatternErrorKind::UnknownLetter('d')
        );
        assert_eq!(
            kind("SS", PatternSubject::Time),
            PatternErrorKind::UnknownLetter('S')
        );
        assert_eq!(
            kind("[abc", PatternSubject::Time),
            PatternErrorKind::Unclosed
        );
        assert_eq!(
            kind("abc]", PatternSubject::Time),
            PatternErrorKind::UnknownLetter('a')
        );
        assert_eq!(
            kind("12]", PatternSubject::Time),
            PatternErrorKind::StrayClose
        );
        assert_eq!(
            check_pattern("YYYY-MM-DD x", PatternSubject::Time)
                .unwrap_err()
                .offset,
            11
        );
        assert_eq!(
            kind("HH", PatternSubject::Date),
            PatternErrorKind::TimeOfDayInDate
        );
        assert_eq!(
            kind("mm", PatternSubject::Date),
            PatternErrorKind::TimeOfDayInDate
        );
        assert_eq!(
            kind("ss", PatternSubject::Date),
            PatternErrorKind::TimeOfDayInDate
        );
        assert!(check_pattern("HH:mm:ss", PatternSubject::Time).is_ok());
    }

    #[test]
    fn output_is_unchanged_on_refusal() {
        let mut out = String::from("kept");
        assert!(Date::EPOCH.format_to("YYYY q", &mut out).is_err());
        assert_eq!(out, "kept");
        Date::EPOCH.format_to(" YYYY", &mut out).unwrap();
        assert_eq!(out, "kept 1970");
    }
}
