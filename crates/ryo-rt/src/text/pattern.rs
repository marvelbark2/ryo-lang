//! Compiled patterns and the functions that take one (§6.7(4) and (5),
//! §26.4).

use std::borrow::Cow;
use std::fmt;
use std::sync::Arc;

use regex::{CaptureLocations, Regex, RegexBuilder};
use smallvec::SmallVec;

use super::re2::{self, PatternError, PatternErrorKind, Syntax};
use super::sweep::{Program, Sweep, after};
use super::{TextFault, count};
use crate::layout::MAX_LEN;

/// How often the searches of the `regex` crate may read a text between them,
/// and how many bytes more, before the rest of its matches are found in one
/// sweep. A search reads at most what is left of the text, a constant
/// number of times, so these searches together are linear in it; a search
/// for every match would not be. The bytes keep a short text, which has
/// nothing to gain from a sweep, with the crate.
const READS: usize = 16;
const SHORT: usize = 1 << 16;

/// The size, in bytes, that the `regex` crate may give each compiled form
/// of a pattern. [`re2::MAX_WEIGHT`] is the limit that counts: a pattern
/// within it stays below this one (`tests/text_pattern_syntax.rs`). What a
/// search sets aside is not part of it: see [`crate_keeps_groups`].
const ENGINE_BYTES: usize = 256 << 20;

/// Whether the `regex` crate is to find the groups of a pattern as well.
///
/// To do so, one of its engines keeps a table with a row for each step of
/// the pattern and a column for each group, and copies rows as it goes. It
/// makes the table at its full size for any search, also for one that asks
/// for no group. So the crate gets the groups only while that product is no
/// more than it is for the largest pattern without any; beyond, it finds
/// the matches, and [`Sweep::of_match`] their groups.
fn crate_keeps_groups(syntax: &Syntax) -> bool {
    syntax.weight.saturating_mul(syntax.groups + 1) <= re2::MAX_WEIGHT
}

/// How deep a pattern may nest and still be compiled on the caller's stack,
/// and the stack, for each level, of the thread that compiles a deeper one.
/// The `regex` crate compiles by recursion: a level can take 16 KiB of
/// stack in a build without optimisation, and a pattern may have
/// [`re2::MAX_NESTING`] of them.
const SHALLOW: u32 = 16;
const LEVEL_STACK: usize = 64 << 10;

/// A pattern `re"…"`, compiled once for all workers.
///
/// Searches change nothing a caller can see. The engine keeps scratch memory
/// in a pool inside, so a search allocates only until the pool is warm; a
/// search that wants groups takes memory for them as well, and so does a
/// sweep.
///
/// Threads that search one `Pattern` share its pool: each search writes to
/// it, and all but the first thread to search take a lock for that. A clone
/// shares what was compiled and has a pool of its own, so each worker is
/// given a clone ([`super::literal::Patterns`]). Making one takes less
/// than a microsecond, whatever the pattern.
#[derive(Clone)]
pub struct Pattern {
    text: Arc<str>,
    groups: usize,
    /// Finds the pattern within a text.
    within: Regex,
    /// Whether `within` has the groups: see [`crate_keeps_groups`].
    grouped: bool,
    /// Matches a whole text. It never has the groups.
    whole: Regex,
    /// For texts with many matches, and for groups `within` does not have.
    program: Arc<Program>,
}

impl Pattern {
    /// Compiles a pattern, or says why it is not valid.
    ///
    /// This is for the time an image loads, once for each pattern: it takes
    /// from tens of microseconds to, at the limits, a second or two. A
    /// pattern that nests deeply is compiled on a thread of its own, with
    /// the stack it needs: any stack will do here. If that thread cannot be
    /// started, the error is [`PatternErrorKind::NoThread`].
    pub fn new(text: &str) -> Result<Pattern, PatternError> {
        let syntax = re2::check(text)?;
        if syntax.depth <= SHALLOW {
            return Pattern::compile(text, &syntax);
        }
        Pattern::compile_apart(text, &syntax, LEVEL_STACK * syntax.depth as usize)
    }

    /// Compiles on a thread with a stack of `stack` bytes.
    fn compile_apart(text: &str, syntax: &Syntax, stack: usize) -> Result<Pattern, PatternError> {
        std::thread::scope(|scope| {
            let thread = std::thread::Builder::new()
                .stack_size(stack)
                .spawn_scoped(scope, || Pattern::compile(text, syntax));
            match thread {
                Ok(thread) => thread
                    .join()
                    .unwrap_or_else(|panic| std::panic::resume_unwind(panic)),
                Err(_) => Err(PatternError::about(PatternErrorKind::NoThread, text)),
            }
        })
    }

    fn compile(text: &str, syntax: &Syntax) -> Result<Pattern, PatternError> {
        Pattern::compile_as(text, syntax, crate_keeps_groups(syntax))
    }

    fn compile_as(text: &str, syntax: &Syntax, grouped: bool) -> Result<Pattern, PatternError> {
        let bare = syntax.to_engine_without_groups();
        let compile = |pattern: &str| {
            RegexBuilder::new(pattern)
                .size_limit(ENGINE_BYTES)
                .nest_limit(re2::ENGINE_NESTING)
                .build()
                // The check leaves the engine nothing but size to refuse.
                .map_err(|_| PatternError::about(PatternErrorKind::TooLarge, text))
        };
        Ok(Pattern {
            text: text.into(),
            groups: syntax.groups as usize,
            within: if grouped {
                compile(&syntax.to_engine())?
            } else {
                compile(&bare)?
            },
            grouped,
            whole: compile(&format!(r"\A(?:{bare})\z"))?,
            program: Arc::new(Program::new(syntax)),
        })
    }

    /// The pattern as it was written.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// How many groups it has.
    pub fn groups(&self) -> usize {
        self.groups
    }

    /// `s.matches(re)`, and the condition of `str(re"…")`: whether the
    /// whole of `s` matches.
    pub fn matches(&self, s: &str) -> bool {
        self.whole.is_match(s)
    }

    /// `s.find(re)`: the first match within `s`. Allocates only for a
    /// pattern with groups.
    pub fn find<'t>(&self, s: &'t str) -> Option<Match<'t>> {
        self.find_all(s).next()
    }

    /// `s.find_all(re)`: the matches within `s`, from left to right, none
    /// overlapping another, and no empty one right at the end of the match
    /// before it.
    ///
    /// Reading them all takes time linear in `s`.
    pub fn find_all<'p, 't>(&'p self, s: &'t str) -> Matches<'p, 't> {
        Matches {
            walk: Walk::new(self, s, true),
            seen: 0,
            position: 0,
        }
    }

    /// `s.replace_all(re, to)`: `s` with every match that
    /// [`Pattern::find_all`] gives replaced by `to`, in which `$1` to `$9`
    /// stand for what the groups matched; a group that took no part stands
    /// for nothing. Any other `$` is itself.
    ///
    /// Faults when `to` names a group the pattern does not have, whether or
    /// not there is a match, and when the result would be too long.
    pub fn replace_all<'t>(&self, s: &'t str, to: &str) -> Result<Cow<'t, str>, TextFault> {
        self.replace_within(s, to, MAX_LEN as usize)
    }

    pub(super) fn replace_within<'t>(
        &self,
        s: &'t str,
        to: &str,
        limit: usize,
    ) -> Result<Cow<'t, str>, TextFault> {
        let to = Replacement::new(to, self.groups)?;
        let mut walk = Walk::new(self, s, to.has_groups());
        let mut out = String::new();
        let mut copied = 0;
        let mut found = false;
        while let Some((start, end)) = walk.next() {
            if !found {
                found = true;
                out.reserve(s.len().min(limit));
            }
            let mut put = |part: &str| {
                if part.len() > limit - out.len() {
                    return Err(TextFault::TooLong);
                }
                out.push_str(part);
                Ok(())
            };
            put(&s[copied..start])?;
            for part in &to.parts {
                match *part {
                    Part::Text(text) => put(text)?,
                    Part::Group(n) => put(walk.group(n).unwrap_or(""))?,
                }
            }
            copied = end;
        }
        if !found {
            return Ok(Cow::Borrowed(s));
        }
        if s.len() - copied > limit - out.len() {
            return Err(TextFault::TooLong);
        }
        out.push_str(&s[copied..]);
        Ok(Cow::Owned(out))
    }
}

impl fmt::Debug for Pattern {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Pattern({:?})", self.text)
    }
}

/// A match of a pattern in a text: the value `Match` of §26.4.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Match<'t> {
    /// What matched.
    pub text: &'t str,
    /// The position of its first character: how many are before it.
    pub start: i64,
    /// The position after its last character.
    pub end: i64,
    /// What each group matched, `$1` first; `None` for one that took no
    /// part. The whole match is not among them.
    pub groups: SmallVec<[Option<&'t str>; 2]>,
}

/// The matches of a pattern in a text: see [`Pattern::find_all`].
pub struct Matches<'p, 't> {
    walk: Walk<'p, 't>,
    /// How far characters are counted, in bytes, and their number: the text
    /// is counted once, not once for each match.
    seen: usize,
    position: i64,
}

impl Matches<'_, '_> {
    fn count_to(&mut self, at: usize) -> i64 {
        self.position += count(&self.walk.text[self.seen..at]);
        self.seen = at;
        self.position
    }
}

impl<'t> Iterator for Matches<'_, 't> {
    type Item = Match<'t>;

    fn next(&mut self) -> Option<Match<'t>> {
        let (start, end) = self.walk.next()?;
        Some(Match {
            text: &self.walk.text[start..end],
            start: self.count_to(start),
            end: self.count_to(end),
            groups: (1..=self.walk.pattern.groups)
                .map(|n| self.walk.group(n))
                .collect(),
        })
    }
}

impl fmt::Debug for Matches<'_, '_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Matches")
            .field("pattern", &self.walk.pattern)
            .field("position", &self.position)
            .finish_non_exhaustive()
    }
}

/// Goes through the matches of a pattern in a text, as bytes.
struct Walk<'p, 't> {
    pattern: &'p Pattern,
    text: &'t str,
    /// Where the next search starts, or `None` when there is none.
    at: Option<usize>,
    last_end: Option<usize>,
    /// How many bytes the searches of the `regex` crate may still read.
    budget: usize,
    /// Whether groups are wanted.
    groups: bool,
    /// The crate's note of them, if it finds them.
    locations: Option<CaptureLocations>,
    /// What takes over after the crate's searches.
    sweep: Option<Box<Sweep<'p, 't>>>,
    /// The start and end of the last match and of its groups, in turn, as a
    /// sweep of the text or of the match gave them; empty before the first.
    slots: Vec<Option<usize>>,
}

impl<'p, 't> Walk<'p, 't> {
    fn new(pattern: &'p Pattern, text: &'t str, groups: bool) -> Walk<'p, 't> {
        let groups = groups && pattern.groups > 0;
        Walk {
            pattern,
            text,
            at: Some(0),
            last_end: None,
            budget: text.len().saturating_mul(READS).saturating_add(SHORT),
            groups,
            locations: (groups && pattern.grouped).then(|| pattern.within.capture_locations()),
            sweep: None,
            slots: Vec::new(),
        }
    }

    fn next(&mut self) -> Option<(usize, usize)> {
        while self.sweep.is_none()
            && let Some(at) = self.at
        {
            // One more than what is left, so that no search is free.
            let reads = self.text.len() - at + 1;
            let program = &*self.pattern.program;
            let slots = 2 * (self.pattern.groups + 1);
            if reads > self.budget {
                self.slots.resize(slots, None);
                let sweep = Sweep::new(program, self.text, self.at, self.last_end);
                self.sweep = Some(Box::new(sweep));
                break;
            }
            self.budget -= reads;
            let within = &self.pattern.within;
            let found = match &mut self.locations {
                Some(groups) => within.captures_read_at(groups, self.text, at),
                None => within.find_at(self.text, at),
            };
            let Some(found) = found else {
                self.at = None;
                break;
            };
            if found.is_empty() && self.last_end == Some(found.end()) {
                self.at = after(self.text, found.end());
                continue;
            }
            self.at = Some(found.end());
            self.last_end = self.at;
            let found = (found.start(), found.end());
            if self.groups && self.locations.is_none() {
                self.slots.resize(slots, None);
                Sweep::of_match(program, self.text, found.0, found.1).next(&mut self.slots);
                debug_assert_eq!(self.slots[0].zip(self.slots[1]), Some(found));
            }
            return Some(found);
        }
        let sweep = self.sweep.as_mut()?;
        if !sweep.next(&mut self.slots) {
            return None;
        }
        self.slots[0].zip(self.slots[1])
    }

    /// What group `n` matched in the last match.
    fn group(&self, n: usize) -> Option<&'t str> {
        let (start, end) = match &self.locations {
            Some(groups) if self.sweep.is_none() => groups.get(n)?,
            _ => self.slots[2 * n].zip(self.slots[2 * n + 1])?,
        };
        Some(&self.text[start..end])
    }
}

/// The `to` of `replace_all`, taken apart.
struct Replacement<'a> {
    parts: SmallVec<[Part<'a>; 4]>,
}

enum Part<'a> {
    Text(&'a str),
    Group(usize),
}

impl<'a> Replacement<'a> {
    fn new(to: &'a str, groups: usize) -> Result<Replacement<'a>, TextFault> {
        let mut parts = SmallVec::new();
        let mut rest = to;
        // Where to look for the next `$` in `rest`.
        let mut from = 0;
        while let Some(i) = rest[from..].find('$') {
            let i = from + i;
            match rest.as_bytes().get(i + 1) {
                Some(d @ b'1'..=b'9') => {
                    let n = usize::from(d - b'0');
                    if n > groups {
                        return Err(TextFault::NoSuchGroup);
                    }
                    if i > 0 {
                        parts.push(Part::Text(&rest[..i]));
                    }
                    parts.push(Part::Group(n));
                    rest = &rest[i + 2..];
                    from = 0;
                }
                _ => from = i + 1,
            }
        }
        if !rest.is_empty() {
            parts.push(Part::Text(rest));
        }
        Ok(Replacement { parts })
    }

    fn has_groups(&self) -> bool {
        self.parts.iter().any(|p| matches!(p, Part::Group(_)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The limit itself is 2 GiB: these reach the checks with a small one.

    #[test]
    fn a_replacement_past_the_limit_is_refused() {
        let p = Pattern::new("(b+)").unwrap();
        let replace = |s, to, limit| p.replace_within(s, to, limit);
        assert_eq!(replace("abba", "$1$1", 6).unwrap(), "abbbba");
        // Passed by a group, by a literal part, by the text after a match.
        assert_eq!(replace("abba", "$1$1", 4), Err(TextFault::TooLong));
        assert_eq!(replace("abba", "xxxx", 4), Err(TextFault::TooLong));
        assert_eq!(replace("abba", "xx", 3), Err(TextFault::TooLong));
        assert_eq!(replace("abba", "xx", 4).unwrap(), "axxa");
        assert_eq!(replace("abba", "", 2).unwrap(), "aa");
    }

    #[test]
    #[cfg_attr(miri, ignore = "the interpreter gives a thread any stack")]
    fn a_thread_that_cannot_start_is_not_the_patterns_fault() {
        let syntax = re2::check("a(b)").unwrap();
        let apart = |stack| Pattern::compile_apart("a(b)", &syntax, stack);
        assert_eq!(apart(1 << 20).unwrap().groups(), 1);
        let e = apart(usize::MAX / 4).unwrap_err();
        assert_eq!(e.kind, PatternErrorKind::NoThread);
        assert_eq!((e.start, e.end), (0, 4));
    }

    /// The matches with their groups, where the sweep takes over after
    /// `searches` of them.
    fn switched<'t>(p: &Pattern, text: &'t str, searches: usize) -> Vec<Match<'t>> {
        let mut matches = p.find_all(text);
        let mut found: Vec<_> = matches.by_ref().take(searches).collect();
        matches.walk.budget = 0;
        found.extend(matches);
        found
    }

    const PATTERNS: [&str; 14] = [
        "a*",
        "(a)|b*?",
        "(a|b)+|",
        r"\b",
        r"\B|(b)",
        "(?m)^|$",
        "(?m)^(.*)$",
        "x*",
        "",
        "é|(?:)",
        r"(\w)(\w)?",
        r"\Aa|\z",
        r"(a*?)(\b|$)",
        r"((a)|(b))*(\B)?",
    ];
    const TEXTS: [&str; 6] = ["", "a", "aab ba", "éa\n\nbé", "baé日ab\n", "bbaa"];

    #[test]
    #[cfg_attr(miri, ignore = "compiling a pattern takes seconds there")]
    fn the_sweep_takes_over_anywhere() {
        for pattern in PATTERNS {
            let p = Pattern::new(pattern).unwrap();
            for text in TEXTS {
                let expected = switched(&p, text, usize::MAX);
                for searches in 0..=expected.len() {
                    assert_eq!(
                        switched(&p, text, searches),
                        expected,
                        "{pattern:?} on {text:?} after {searches}"
                    );
                }
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "compiling a pattern takes seconds there")]
    fn the_groups_are_the_same_whoever_finds_them() {
        for pattern in PATTERNS {
            let syntax = re2::check(pattern).unwrap();
            assert!(crate_keeps_groups(&syntax));
            let [with, without] =
                [true, false].map(|g| Pattern::compile_as(pattern, &syntax, g).unwrap());
            assert_eq!(without.within.captures_len(), 1);
            for text in TEXTS {
                let expected = switched(&with, text, usize::MAX);
                for searches in 0..=expected.len() {
                    assert_eq!(
                        switched(&without, text, searches),
                        expected,
                        "{pattern:?} on {text:?} after {searches}"
                    );
                }
                for to in ["-", "[$1]"] {
                    assert_eq!(
                        without.replace_all(text, to),
                        with.replace_all(text, to),
                        "{pattern:?} on {text:?}"
                    );
                }
            }
        }
    }

    #[test]
    #[cfg_attr(miri, ignore = "reading a large pattern takes minutes there")]
    fn the_crate_keeps_the_groups_of_ordinary_patterns() {
        let keeps = |p: &str| crate_keeps_groups(&re2::check(p).unwrap());
        assert!(keeps(r"(\p{L}+)[ ,]+(\p{L}+)") && keeps(&r"(\w+),".repeat(50)));
        // A letter with a group around it has a weight of three, and what
        // holds them all one more: 544 × 182, and 547 × 183.
        assert!(keeps(&"(a)".repeat(181)) && !keeps(&"(a)".repeat(182)));
        assert!(!keeps(&"()".repeat(25_000)));
        // Without a group the largest pattern is as any other.
        assert!(keeps(&"a".repeat(re2::MAX_WEIGHT as usize - 1)));
    }
}
