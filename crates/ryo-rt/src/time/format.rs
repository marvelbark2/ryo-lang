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

/// Checks a pattern that is a literal of the program, for the subject it
/// formats: the first part of it that means nothing is a compile error
/// (SF-10).
///
/// A pattern is read left to right. At each place, in this order:
///
/// - `[` copies the text up to the next `]` (§26.5).
/// - One of the patterns of §26.5 is replaced, the longest that matches:
///   `YYYY` (the year, at least four digits), `MMM` (`Jan` to `Dec`), `MM`
///   (the month, two digits), `DD` (the day, two digits), `ddd` (`Mon` to
///   `Sun`), `HH` (the hour, two digits), `mm` (the minute) and `ss` (the
///   second). So `MMMM` is `MMM` and then a lone `M`.
/// - Any character but an ASCII letter or a `[` is copied: `-`, `:`, a
///   space, a digit, a `]` outside brackets, a letter outside ASCII.
/// - What is left means nothing: an ASCII letter that begins no pattern
///   (`YY`, `hh`, a `T` that should be `[T]`); a `[` with no `]` after it;
///   and `HH`, `mm` or `ss` for a `date`, which has no time of day.
///
/// `format` takes a pattern computed at run time too, for which the
/// language defines no error. There a part that means nothing is copied as
/// it stands, the reading goes on after it, and the first such part is
/// reported beside the text, for the native to log as a warning (SF-10).
/// Both follow one reader, so a pattern this function accepts is one that
/// `format` reports nothing about.
pub fn check_pattern(pattern: &str, subject: PatternSubject) -> Result<(), PatternError> {
    let mut pieces = Pieces::new(pattern, subject);
    while pieces.next().is_some() {
        if let Some(problem) = pieces.problem {
            return Err(problem);
        }
    }
    Ok(())
}

/// What [`Time::format`] and [`Date::format`] give: always a text, and
/// what to warn about.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct Formatted {
    /// The formatted text.
    pub text: String,
    /// The first part of the pattern that means nothing, copied into the
    /// text as it stands. Always `None` for a pattern that [`check_pattern`]
    /// accepts.
    pub problem: Option<PatternError>,
}

impl Time {
    /// This instant in `zone`, formatted by `pattern` (§26.5,
    /// `t.format(pattern, zone)`), by the rules of [`check_pattern`]. No
    /// pattern is refused.
    pub fn format(self, pattern: &str, zone: &Zone) -> Formatted {
        let mut text = String::with_capacity(pattern.len() + 8);
        let problem = self.format_to(pattern, zone, &mut text);
        Formatted { text, problem }
    }

    /// As [`Time::format`], appending to `out` and returning the problem.
    /// Reads the pattern once; allocates only if `out` must grow.
    #[must_use = "a problem with the pattern is logged as a warning"]
    pub fn format_to(self, pattern: &str, zone: &Zone, out: &mut String) -> Option<PatternError> {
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
        write_pattern(pattern, PatternSubject::Time, &fields, out)
    }
}

impl Date {
    /// This date formatted by `pattern` (§26.5, `d.format(pattern)`), by
    /// the rules of [`check_pattern`]. No pattern is refused; `HH`, `mm`
    /// and `ss` mean nothing for a date and are copied.
    pub fn format(self, pattern: &str) -> Formatted {
        let mut text = String::with_capacity(pattern.len() + 8);
        let problem = self.format_to(pattern, &mut text);
        Formatted { text, problem }
    }

    /// As [`Date::format`], appending to `out` and returning the problem.
    /// Reads the pattern once; allocates only if `out` must grow.
    #[must_use = "a problem with the pattern is logged as a warning"]
    pub fn format_to(self, pattern: &str, out: &mut String) -> Option<PatternError> {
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
        write_pattern(pattern, PatternSubject::Date, &fields, out)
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

/// The pieces of a pattern. A part that means nothing is a piece that
/// copies it, and the first one is kept in `problem`. Linear in the length
/// of the pattern.
struct Pieces<'p> {
    pattern: &'p str,
    pos: usize,
    subject: PatternSubject,
    problem: Option<PatternError>,
    /// No `]` follows `pos`: found once, so that a pattern of many `[`
    /// is not searched to its end for each.
    no_close: bool,
}

impl<'p> Pieces<'p> {
    fn new(pattern: &'p str, subject: PatternSubject) -> Self {
        Pieces {
            pattern,
            pos: 0,
            subject,
            problem: None,
            no_close: false,
        }
    }

    /// Moves past the next `len` bytes, which mean nothing, and copies them.
    fn copy_meaningless(&mut self, len: usize, kind: PatternErrorKind) -> Piece<'p> {
        let offset = self.pos;
        self.problem.get_or_insert(PatternError { kind, offset });
        self.pos += len;
        Piece::Literal(&self.pattern[offset..self.pos])
    }
}

impl<'p> Iterator for Pieces<'p> {
    type Item = Piece<'p>;

    fn next(&mut self) -> Option<Piece<'p>> {
        let rest = &self.pattern[self.pos..];
        let first = *rest.as_bytes().first()?;
        if first == b'[' {
            let close = if self.no_close { None } else { rest.find(']') };
            let Some(close) = close else {
                self.no_close = true;
                return Some(self.copy_meaningless(1, PatternErrorKind::Unclosed));
            };
            self.pos += close + 1;
            return Some(Piece::Literal(&rest[1..close]));
        }
        if first.is_ascii_alphabetic() {
            let Some(&(token, piece)) = TOKENS.iter().find(|(t, _)| rest.starts_with(t)) else {
                let kind = PatternErrorKind::UnknownLetter(char::from(first));
                return Some(self.copy_meaningless(1, kind));
            };
            let time_of_day = matches!(piece, Piece::Hour | Piece::Minute | Piece::Second);
            if time_of_day && self.subject == PatternSubject::Date {
                let kind = PatternErrorKind::TimeOfDayInDate;
                return Some(self.copy_meaningless(token.len(), kind));
            }
            self.pos += token.len();
            return Some(piece);
        }
        // A run of characters that are copied. `[` and the ASCII letters are
        // single bytes that never occur inside a multi-byte character, so
        // the run ends on a boundary.
        let len = rest
            .bytes()
            .position(|b| b == b'[' || b.is_ascii_alphabetic())
            .unwrap_or(rest.len());
        self.pos += len;
        Some(Piece::Literal(&rest[..len]))
    }
}

/// Appends `f` formatted by `pattern` to `out`, and returns the first part
/// of the pattern that means nothing.
fn write_pattern(
    pattern: &str,
    subject: PatternSubject,
    f: &Fields,
    out: &mut String,
) -> Option<PatternError> {
    let mut pieces = Pieces::new(pattern, subject);
    for piece in &mut pieces {
        match piece {
            Piece::Literal(s) => out.push_str(s),
            Piece::Year => {
                let mut num = AsciiBuf::<24>::new();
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
    pieces.problem
}

/// Appends a number below 100 as two digits.
fn push2(out: &mut String, v: u8) {
    // Writing to a String does not fail.
    let _ = write!(out, "{v:02}");
}

#[cfg(test)]
mod tests {
    use super::*;
    use PatternErrorKind::{TimeOfDayInDate, Unclosed, UnknownLetter};

    fn date(y: i64, m: i64, d: i64) -> Date {
        Date::from_ymd(y, m, d).unwrap()
    }

    /// The text a pattern gives, which must be one that is not reported.
    fn clean(f: Formatted) -> String {
        assert_eq!(f.problem, None, "{}", f.text);
        f.text
    }

    fn problem(kind: PatternErrorKind, offset: usize) -> PatternError {
        PatternError { kind, offset }
    }

    #[test]
    fn every_pattern() {
        // 2024-03-05T07:08:09Z, a Tuesday.
        let t = Time::from_utc(2024, 3, 5, 7, 8, 9, 0).unwrap();
        let f = |pattern| clean(t.format(pattern, &Zone::utc()));
        assert_eq!(f("YYYY-MM-DD HH:mm:ss"), "2024-03-05 07:08:09");
        assert_eq!(f("ddd, DD MMM YYYY"), "Tue, 05 Mar 2024");
        assert_eq!(f("YYYY-MM-DD[T]HH:mm:ss[Z]"), "2024-03-05T07:08:09Z");
        assert_eq!(f("[YYYY is the year] YYYY"), "YYYY is the year 2024");
        assert_eq!(f(""), "");
        assert_eq!(f("[]"), "");
        assert_eq!(f("[[]"), "[");
        assert_eq!(f("à DD/MM — 12[h]"), "à 05/03 — 12h");
        assert_eq!(clean(date(1, 1, 1).format("YYYY")), "0001");
    }

    #[test]
    fn date_patterns() {
        let d = date(2024, 12, 25);
        assert_eq!(clean(d.format("ddd DD MMM YYYY")), "Wed 25 Dec 2024");
        assert_eq!(clean(d.format("YYYYMMDD")), "20241225");
    }

    #[test]
    fn a_close_outside_brackets_is_punctuation() {
        let d = date(2024, 12, 25);
        assert_eq!(clean(d.format("DD]")), "25]");
        assert_eq!(clean(d.format("[a]] DD")), "a] 25");
        assert_eq!(clean(d.format("]][x]")), "]]x");
        assert_eq!(check_pattern("12]", PatternSubject::Time), Ok(()));
    }

    #[test]
    fn longest_match_first() {
        let d = date(2024, 1, 2);
        // MMMMM is MMM then MM; MMMM is MMM then a lone M; DDD is DD then a
        // lone D.
        assert_eq!(clean(d.format("MMMMM")), "Jan01");
        assert_eq!(clean(d.format("MMM[M]")), "JanM");
        assert_eq!(clean(d.format("dddDD")), "Tue02");
        for (pattern, text, letter, offset) in [
            ("MMMM", "JanM", 'M', 3),
            ("DDD", "02D", 'D', 2),
            ("YYYYY", "2024Y", 'Y', 4),
        ] {
            let f = d.format(pattern);
            assert_eq!(f.text, text);
            assert_eq!(f.problem, Some(problem(UnknownLetter(letter), offset)));
        }
    }

    /// Each pattern with a part that means nothing: the check refuses it
    /// and names that part; `format` copies the part, reads on after it,
    /// and reports the same.
    #[test]
    fn parts_that_mean_nothing() {
        // 2024-03-05T07:08:09Z, a Tuesday.
        let t = Time::from_utc(2024, 3, 5, 7, 8, 9, 0).unwrap();
        for (pattern, text, kind, offset) in [
            ("YYYY-MM-DDTHH", "2024-03-05T07", UnknownLetter('T'), 10),
            ("HHh", "07h", UnknownLetter('h'), 2),
            ("YY", "YY", UnknownLetter('Y'), 0),
            ("hh:mm", "hh:08", UnknownLetter('h'), 0),
            ("dd DD", "dd 05", UnknownLetter('d'), 0),
            ("à DD — 12h", "à 05 — 12h", UnknownLetter('h'), 12),
            // The first of several is the one reported.
            ("q [YYYY", "q [2024", UnknownLetter('q'), 0),
            // An unclosed bracket is copied, and what follows it is read.
            ("DD [MMM", "05 [Mar", Unclosed, 3),
            ("[", "[", Unclosed, 0),
            ("[a] [", "a [", Unclosed, 4),
            ("DD[[ss", "05[[09", Unclosed, 2),
        ] {
            let f = t.format(pattern, &Zone::utc());
            assert_eq!(f.text, text, "{pattern}");
            assert_eq!(f.problem, Some(problem(kind, offset)), "{pattern}");
            assert_eq!(
                check_pattern(pattern, PatternSubject::Time),
                Err(problem(kind, offset)),
                "{pattern}"
            );
        }
        for (pattern, text, offset) in [
            ("YYYY HH", "2024 HH", 5),
            ("mm/YYYY", "mm/2024", 0),
            ("DDss", "05ss", 2),
        ] {
            let f = date(2024, 3, 5).format(pattern);
            assert_eq!(f.text, text);
            assert_eq!(f.problem, Some(problem(TimeOfDayInDate, offset)));
            assert_eq!(
                check_pattern(pattern, PatternSubject::Date),
                Err(problem(TimeOfDayInDate, offset))
            );
            assert_eq!(check_pattern(pattern, PatternSubject::Time), Ok(()));
        }
    }

    #[test]
    fn format_to_appends() {
        let mut out = String::from("kept");
        assert_eq!(Date::EPOCH.format_to(" YYYY", &mut out), None);
        assert_eq!(out, "kept 1970");
        assert_eq!(
            Date::EPOCH.format_to("q", &mut out),
            Some(problem(UnknownLetter('q'), 0))
        );
        assert_eq!(out, "kept 1970q");
    }

    #[test]
    #[cfg_attr(miri, ignore = "slow under Miri")]
    fn many_open_brackets_take_linear_time() {
        // Quadratic work on this pattern would take minutes.
        let pattern = "[".repeat(4 << 20);
        let f = Date::EPOCH.format(&pattern);
        assert_eq!(f.text, pattern);
        assert_eq!(f.problem, Some(problem(Unclosed, 0)));
    }
}
