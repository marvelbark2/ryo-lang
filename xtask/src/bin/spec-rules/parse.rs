//! Reading the specification into rules (registry format 1).
//!
//! The specification is Markdown written to a small, regular layout. This
//! module reads that layout one line at a time. The layouts listed under
//! "Refused" stop the run with an error naming the line; every other line of
//! §1 to §29 is read by the rules under "Rules", so a line that is neither
//! refused nor a block of its own becomes part of the text of the rule it is
//! in. The list is not every layout Markdown knows; see its end.
//!
//! # Scope
//!
//! A section is opened by a heading `## N. Title` (section `N`) or
//! `### N.M Title` (section `N.M`) with `N` from 1 to 29; a `### N.M` heading
//! must come under the heading of chapter `N`. §1 to §29 begins at the first
//! such heading. From there on, a `#` heading is one of two things:
//!
//! - **a Part heading between chapters** (`# Part II. …`): the next chapter
//!   heading after it is `## N.` with `N` from 1 to 29, and no text comes
//!   between them (other headings may);
//! - **the end of §1 to §29**, which is exactly one of the layouts the
//!   specification and the test fixture use: a Part heading `# Part …` whose
//!   next chapter heading is `## N.` with `N` from 30 (in the specification,
//!   `# Part VI.` before §30), with any text between them; or the heading
//!   `# Annexes`.
//!
//! Any other `#` heading inside §1 to §29 is refused (see "Refused"), so no
//! text of §1 to §29 is left out without an error. After the end, nothing
//! yields a rule, and a chapter heading `## N.` of §1 to §29 is an error;
//! after an end at `# Annexes`, which comes last, so is any `#` heading or
//! numbered chapter heading. One layout cannot be told from the real end: a
//! stray `# Part …` heading followed by a chapter `## N.` with `N` from 30
//! reads exactly as the end of §1 to §29.
//! Outside §1 to §29 (the front matter, Parts VI and VII, the annexes)
//! headings open nothing. Code fences are tracked everywhere, so a `#` line
//! inside a code block is never read as a heading.
//!
//! # Rules
//!
//! Inside a section, at column 0:
//!
//! - a line `N. …` begins a numbered **item**. It owns the lines indented
//!   under it (after blank lines too), and unindented lines that directly
//!   continue its text (Markdown "lazy" lines). Its id is `R-<s>-<n>`, where
//!   `n` is its position among the items of the section, so a list that
//!   restarts at `1.` continues the count. An indented `- (x) …` line under an
//!   item is a lettered sub-item `R-<s>-<n><x>`. Lettered sub-items and tables
//!   nested in an item are rules of their own, and their lines are not part
//!   of the item's text; everything else indented under the item (paragraphs,
//!   plain bullets, fenced code) is.
//! - a run of lines starting with `|` (at any indentation) is a **table**: a
//!   header line, a separator line, then one **row** per line,
//!   `R-<s>-T<t>-<r>`. Tables are numbered in order of appearance in the
//!   section, nested ones included.
//! - a fenced block marked `ebnf` in §2 or §3 defines one **production** per
//!   line `name = …` at column 0, with its indented continuation lines,
//!   `G-<name>`. Production names are unique across §2 and §3. Every other
//!   code block is informative and yields nothing.
//! - any other text is a **paragraph**, `R-<s>-P<p>`, unless it begins
//!   `*Note`, `*Example`, `*Rationale` or `*Recommendation` (informative).
//!   A top-level paragraph is its lines up to a blank line or a line that
//!   begins a block of its own.
//! - each **top-level bullet item** (`- …`, `* …` or `+ …` at column 0) is
//!   one paragraph rule, with its marker kept in its text: the bullet line,
//!   the lines indented under it (after blank lines too), and lazy lines.
//!   It is informative when its text after the marker begins `*Note` and so
//!   on, as above.
//! - each **block quote** is one paragraph rule, with its `>` markers kept in
//!   its text: its `>` lines and lazy lines, up to a blank line.
//! - A thematic break (`---`) after a blank line is nothing.
//!
//! A **lazy line** is an unindented line that directly follows a text line
//! of a numbered item, a lettered sub-item, a bullet item or a block quote
//! (including a paragraph indented under an item) and does not begin a block
//! of its own (a heading, a fence, a break, a table, an item, a bullet or a
//! quote). It belongs to the item, sub-item, bullet or quote it continues,
//! as Markdown reads it. This is the reading of format 1 for bullets, quotes
//! and lazy lines (specification issue candidate 2 of T-G-03, settled by the
//! integrator).
//!
//! A rule's text is its lines joined, with every run of white space collapsed
//! to one space and the ends trimmed; markers, pipes, fences and emphasis are
//! kept. Rules are ordered by section number, numerically, then by the line
//! on which they begin.
//!
//! # Refused
//!
//! Each of these stops the run with an error that names its line, because
//! Markdown would read it as structure the identifier scheme has no place
//! for, or because the text it holds would get no identifier:
//!
//! - inside a chapter of §1 to §29, a heading other than `## N.` (`N` from 1
//!   to 29), `### N.M` of that chapter, or a `#` heading; a section opened
//!   twice; a `### N.M` heading outside chapter `N`;
//! - once §1 has begun, text (code blocks included) under a `#` heading when
//!   a chapter heading `## N.` of §1 to §29 follows it: a Part heading must be
//!   followed directly by a chapter heading;
//! - once §1 has begun and before its end, a `#` heading that is neither a
//!   Part heading between chapters nor the end of §1 to §29 (see "Scope"):
//!   one followed by another `#` heading or by the end of the file before any
//!   chapter heading, or one that is not `# Part …` followed by a chapter
//!   `## N.` with `N` from 30. This includes a stray `#` heading in the last
//!   section of §29. The error names the `#` heading;
//! - after the end of §1 to §29, a chapter heading `## N.` with `N` from 1 to
//!   29; and when §1 to §29 ended at `# Annexes`, any later `#` heading or
//!   numbered chapter heading `## N.`: the annexes come last, so that
//!   `# Annexes` stands inside §1 to §29. The error names `# Annexes`;
//! - in §1 to §29 outside code, a code fence after the number of a numbered
//!   item or after `>` or bullet markers, on the same line (`1. ```…`,
//!   `> ```…`, `- ```…`): Markdown reads it as a code block inside the item,
//!   block quote or bullet, which the identifier scheme has no place for
//!   (its lines would otherwise be read as the text of a paragraph or item,
//!   and an `ebnf` block there would define no production). The opening line
//!   is named, even where a later fence line would be misread first;
//! - in §1 to §29 outside code, a table delimiter row (cells of `-`, each
//!   with an optional `:` at either end, separated by `|`) on a line that is
//!   not a table line, that is, written without a leading pipe (`--- | ---`)
//!   or after `>` or bullet markers: Markdown reads the lines around it as a
//!   table, whose rows would otherwise be read as paragraph text;
//! - in §1 to §29 outside code, a line that starts with a list number (digits,
//!   then `.` or `)`, then white space or the end of the line), after any
//!   indentation and any `>`, `-`, `*` or `+` markers, unless it is a numbered
//!   item `N. ` at column 0;
//! - in §1 to §29 outside code, a line written like a lettered sub-item (a
//!   `-`, `*` or `+` marker, then `(x)`) that is not an indented `- (x) ` line
//!   directly under a numbered item, and a heading marker after indentation;
//! - in §1 to §29 outside code, a line of only `=` or only `-` directly under
//!   another line, unless that line is blank, a heading or code (a setext
//!   heading underline, or a break with no blank line before it);
//! - a code fence in §1 to §29 whose language is `ebnf` in another case; a
//!   code block that is never closed; an `ebnf` block nested in an item of §2
//!   or §3; a code block or table nested in a lettered sub-item or a bullet,
//!   or indented directly after a paragraph; a lettered sub-item nested in a
//!   lettered sub-item; an indented code block, table or line that belongs to
//!   no item, bullet or paragraph;
//! - a table without a separator line under its header; lettered sub-items
//!   out of order;
//! - in an `ebnf` block of §2 or §3, a line that neither defines a production
//!   (`name = …` at column 0) nor continues one (indented), a production that
//!   does not end with its `;`, and a production defined twice.
//!
//! A layout not on this list is read by the rules above as text of the rule
//! it sits in: for example an unbulleted `(a) …` line, a list lettered
//! `a. …`, a line with pipes but no delimiter row under it, or an indented
//! line directly after a paragraph line.
//!
//! Every line is visited a bounded number of times, so reading is linear in
//! the size of the specification.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// The four kinds of rule of registry format 1.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    /// A numbered item, or a lettered sub-item of one.
    Item,
    /// A row of a table (header and separator lines excluded).
    Row,
    /// An EBNF production of §2 or §3.
    Production,
    /// A normative unnumbered paragraph.
    Paragraph,
}

impl Kind {
    /// The `kind` string of the registry.
    pub fn as_str(self) -> &'static str {
        match self {
            Kind::Item => "item",
            Kind::Row => "row",
            Kind::Production => "production",
            Kind::Paragraph => "paragraph",
        }
    }

    /// Every kind, in the order the summary reports them.
    pub const ALL: [Kind; 4] = [Kind::Item, Kind::Row, Kind::Production, Kind::Paragraph];
}

/// One rule of the specification.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rule {
    /// `R-2.1-1`, `R-3.9-1a`, `R-2.2-T1-2`, `R-1.1-P3` or `G-program`.
    pub id: String,
    /// The section number as written: `2`, `2.10`.
    pub section: String,
    /// The section number as numbers, for ordering: `[2, 10]`.
    pub section_key: Vec<u32>,
    /// The kind of rule.
    pub kind: Kind,
    /// The normalised text (white space collapsed, ends trimmed).
    pub text: String,
    /// The section's heading line without its `#` marks.
    pub heading: String,
    /// The 1-based line on which the rule begins.
    pub line: usize,
}

/// One `ebnf` block of §2 or §3, verbatim.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GrammarBlock {
    /// The heading line of the block's section, without its `#` marks.
    pub heading: String,
    /// The block's lines between its fences, exactly as written.
    pub lines: Vec<String>,
}

/// A numbered item whose written number differs from its position in its
/// section, because a list in the section restarts its numbering. Its id
/// follows the position, so a citation `§s(n)` that uses the written number
/// names a different item.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Renumbered {
    /// The item's section.
    pub section: String,
    /// The item's id.
    pub id: String,
    /// The number written in the specification.
    pub written: u64,
    /// The 1-based line of the item.
    pub line: usize,
}

/// Everything read from the specification.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Parsed {
    /// The rules, ordered by section number, then by line.
    pub rules: Vec<Rule>,
    /// The `ebnf` blocks of §2 and §3, in document order.
    pub grammar: Vec<GrammarBlock>,
    /// Items whose id number differs from their written number.
    pub renumbered: Vec<Renumbered>,
}

/// A place where the specification leaves the layout this reader knows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    /// The 1-based line of the problem.
    pub line: usize,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}: {}", self.line, self.message)
    }
}

impl std::error::Error for ParseError {}

type Result<T> = std::result::Result<T, ParseError>;

fn error<T>(line: usize, message: impl Into<String>) -> Result<T> {
    Err(ParseError {
        line,
        message: message.into(),
    })
}

/// Collapses every run of white space to one space and trims the ends.
pub fn normalise<'a>(lines: impl IntoIterator<Item = &'a str>) -> String {
    let mut out = String::new();
    for line in lines {
        for word in line.split_whitespace() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(word);
        }
    }
    out
}

/// One source line.
#[derive(Debug, Clone, Copy)]
struct Line<'a> {
    /// 1-based line number.
    no: usize,
    /// The line without its terminator.
    text: &'a str,
    /// The line without leading white space.
    body: &'a str,
}

impl<'a> Line<'a> {
    fn new(no: usize, text: &'a str) -> Self {
        Line {
            no,
            text,
            body: text.trim_start(),
        }
    }

    fn is_blank(&self) -> bool {
        self.body.is_empty()
    }

    fn indent(&self) -> usize {
        self.text.len() - self.body.len()
    }

    fn indented(&self) -> bool {
        !self.is_blank() && self.indent() > 0
    }

    /// An ATX heading: `#` marks at column 0, then a space.
    fn is_heading(&self) -> bool {
        let level = self.text.bytes().take_while(|&b| b == b'#').count();
        level > 0 && self.text[level..].starts_with(' ')
    }

    fn is_table(&self) -> bool {
        self.body.starts_with('|')
    }

    /// `---`, `***` or `___` (three or more) alone on a line.
    fn is_break(&self) -> bool {
        let t = self.text.trim_end();
        t.len() >= 3
            && ["-", "*", "_"]
                .iter()
                .any(|c| t.bytes().all(|b| b == c.as_bytes()[0]))
    }

    /// A bullet marker (`- `, `* ` or `+ `) that begins the body.
    fn is_bullet(&self) -> bool {
        let b = self.body.as_bytes();
        b.len() >= 2 && matches!(b[0], b'-' | b'*' | b'+') && b[1] == b' '
    }

    fn is_quote(&self) -> bool {
        self.body.starts_with('>')
    }

    /// The written number of a numbered item line `N. …` at column 0.
    fn item_number(&self) -> Option<u64> {
        if self.indent() != 0 {
            return None;
        }
        let digits = self.text.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || !self.text[digits..].starts_with(". ") {
            return None;
        }
        self.text[..digits].parse().ok()
    }

    /// The line's text after its indentation and after any block-quote (`>`)
    /// and bullet (`-`, `*` or `+`, then white space) markers.
    fn without_markers(&self) -> &'a str {
        strip_markers(self.body)
    }

    /// Whether the line starts with a list number, at any indentation and
    /// after any `>`, `-`, `*` or `+` markers, without being a numbered item
    /// `N. ` at column 0. Markdown reads such a line as an item of a numbered
    /// list that the identifier scheme has no place for.
    fn is_stray_number(&self) -> bool {
        starts_with_list_number(self.without_markers()) && self.item_number().is_none()
    }

    /// Whether the line is written like a lettered sub-item: after its
    /// indentation and any `>` markers, a bullet marker (`-`, `*` or `+`) and
    /// white space, possibly more than once, then `(x)` with a lower-case
    /// letter `x`, then white space or the end of the line.
    fn looks_lettered(&self) -> bool {
        let mut rest = self.body;
        loop {
            let b = rest.as_bytes();
            if b.first() == Some(&b'>') {
                rest = rest[1..].trim_start();
            } else if b.len() >= 2
                && matches!(b[0], b'-' | b'*' | b'+')
                && matches!(b[1], b' ' | b'\t')
            {
                rest = rest[2..].trim_start();
                let r = rest.as_bytes();
                if r.len() >= 3
                    && r[0] == b'('
                    && r[1].is_ascii_lowercase()
                    && r[2] == b')'
                    && matches!(r.get(3), None | Some(b' ' | b'\t'))
                {
                    return true;
                }
            } else {
                return false;
            }
        }
    }

    /// A heading marker (`#` marks, then a space) after indentation, which
    /// Markdown can read as a heading.
    fn is_indented_heading(&self) -> bool {
        let level = self.body.bytes().take_while(|&b| b == b'#').count();
        self.indent() > 0 && level > 0 && self.body[level..].starts_with([' ', '\t'])
    }

    /// A line of only `=` or only `-` (a setext heading underline when it is
    /// directly under a paragraph line).
    fn is_underline(&self) -> bool {
        let t = self.body.trim_end();
        !t.is_empty() && (t.bytes().all(|b| b == b'=') || t.bytes().all(|b| b == b'-'))
    }

    /// The letter of a lettered sub-item line `- (x) …` (indented).
    fn sub_item_letter(&self) -> Option<char> {
        if self.indent() == 0 {
            return None;
        }
        let rest = self.body.strip_prefix("- (")?;
        let mut chars = rest.chars();
        let letter = chars.next()?;
        (letter.is_ascii_lowercase() && chars.as_str().starts_with(") ")).then_some(letter)
    }

    /// The fence of a code-block opening line: its character, its length and
    /// its info string.
    fn fence_open(&self) -> Option<Fence<'a>> {
        fence_at(self.body)
    }

    /// Whether the line has a code fence after the number of a numbered item
    /// (`1. ```…`) or after `>` or bullet markers, which Markdown reads as a
    /// code block inside the item, block quote or bullet.
    fn has_marked_fence(&self) -> bool {
        let start = match self.item_number() {
            Some(_) => {
                let digits = self.text.bytes().take_while(u8::is_ascii_digit).count();
                // `item_number` saw `N. `, so `digits + 2` is in bounds.
                self.text[digits + 2..].trim_start()
            }
            None => self.body,
        };
        let rest = strip_markers(start);
        (start.len() != self.body.len() || rest.len() != start.len()) && fence_at(rest).is_some()
    }

    /// Whether the line holds a table delimiter row that the reader does not
    /// read as a table line: one written without a leading pipe, or after
    /// `>` or bullet markers. (Every line whose body starts with `|` is read
    /// as a table line, or refused.)
    fn has_stray_delimiter_row(&self) -> bool {
        !self.is_table() && is_delimiter_row(self.without_markers())
    }

    /// Whether this line closes a code block opened by `fence`.
    fn closes(&self, fence: &Fence<'_>) -> bool {
        let t = self.body.trim_end();
        t.len() >= fence.len && t.bytes().all(|b| b == fence.ch)
    }

    /// A line that begins a block of its own, which ends a paragraph and is
    /// not a lazy continuation line.
    fn starts_block(&self) -> bool {
        self.is_heading()
            || self.fence_open().is_some()
            || self.is_break()
            || self.is_table()
            || self.item_number().is_some()
            || self.is_bullet()
            || self.is_quote()
    }
}

/// A code fence.
#[derive(Debug, Clone, Copy)]
struct Fence<'a> {
    ch: u8,
    len: usize,
    info: &'a str,
}

impl Fence<'_> {
    /// The language of the block: the first word of its info string.
    fn language(&self) -> &str {
        self.info.split_whitespace().next().unwrap_or("")
    }
}

/// A section of §1 to §29 being read.
#[derive(Debug)]
struct Section {
    number: String,
    key: Vec<u32>,
    heading: String,
    items: u32,
    tables: u32,
    paragraphs: u32,
}

impl Section {
    fn chapter(&self) -> u32 {
        self.key[0]
    }
}

/// What a heading line does to the current section.
enum Heading {
    /// Opens a section of §1 to §29.
    Open {
        number: String,
        key: Vec<u32>,
        heading: String,
    },
    /// A chapter heading `## N.` with `N` from 30, read while no chapter is
    /// open: it may follow the Part heading that ends §1 to §29.
    After(u32),
    /// Closes the current section; nothing until the next section heading
    /// yields a rule.
    Close,
}

/// A `#` heading read once §1 has begun and before its end, while no chapter
/// heading has followed it yet.
#[derive(Debug, Clone, Copy)]
struct HashHeading<'a> {
    /// Its 1-based line.
    line: usize,
    /// The heading line as written.
    text: &'a str,
    /// Whether it is a Part heading `# Part …`.
    part: bool,
    /// The first line of text (code included) under it, if any.
    first_text: Option<usize>,
}

impl HashHeading<'_> {
    /// The error for a `#` heading inside §1 to §29 that neither starts a
    /// Part nor ends §1 to §29; `next` says what follows it.
    fn unrecognised<T>(&self, next: &str) -> Result<T> {
        error(
            self.line,
            format!(
                "the heading `{}` is inside §1 to §29 and is followed by {next}; inside §1 to \
                 §29 a `#` heading must either start a Part (be followed by a chapter heading \
                 `## N.` with N from 1 to 29, with no text between them) or end §1 to §29 (be a \
                 Part heading `# Part …` followed by a chapter heading `## N.` with N from 30, \
                 or be `# Annexes`), or the text under it gets no identifier",
                self.text
            ),
        )
    }
}

/// `s` after any block-quote (`>`) and bullet (`-`, `*` or `+`, then white
/// space) markers at its start, and the white space after each.
fn strip_markers(s: &str) -> &str {
    let mut rest = s;
    loop {
        let b = rest.as_bytes();
        if b.first() == Some(&b'>') {
            rest = rest[1..].trim_start();
        } else if b.len() >= 2 && matches!(b[0], b'-' | b'*' | b'+') && matches!(b[1], b' ' | b'\t')
        {
            rest = rest[2..].trim_start();
        } else {
            return rest;
        }
    }
}

/// Refuses a line with a code fence after an item number or after `>` or
/// bullet markers (see [`Line::has_marked_fence`]). Each reader calls it on
/// every line it takes, before it reads further, so that a fence it would
/// otherwise misread later (a closing fence read as an opening one) cannot
/// report another line first.
fn refuse_marked_fence(line: &Line<'_>) -> Result<()> {
    if line.has_marked_fence() {
        return error(
            line.no,
            "a code fence after a numbered item's number or a `>` or bullet marker, which \
             Markdown reads as a code block inside the item, block quote or bullet: inside §1 \
             to §29 a code block is written at column 0 or indented under a numbered item, or \
             its lines would be read as the text of a paragraph or item (and an `ebnf` block \
             would define no production)",
        );
    }
    Ok(())
}

/// The error for a `# Annexes` heading that ended §1 to §29 but is followed
/// by a `#` heading or a numbered chapter heading: the annexes come last, so
/// that `# Annexes` stands inside §1 to §29 and the text under it would be
/// left out.
fn stray_annexes<T>(line: usize, next: &str) -> Result<T> {
    error(
        line,
        format!(
            "the heading `# Annexes` ends §1 to §29 and starts the annexes, which come last, but \
             {next} follows it; a `# Annexes` heading inside §1 to §29 would leave the text under \
             it without an identifier"
        ),
    )
}

/// The code fence that `s` (a line without its indentation) opens, if any:
/// three or more backticks or tildes, then an info string, which for a
/// backtick fence holds no backtick.
fn fence_at(s: &str) -> Option<Fence<'_>> {
    let ch = match s.as_bytes().first()? {
        b'`' => b'`',
        b'~' => b'~',
        _ => return None,
    };
    let len = s.bytes().take_while(|&b| b == ch).count();
    if len < 3 {
        return None;
    }
    let info = s[len..].trim();
    if ch == b'`' && info.contains('`') {
        return None;
    }
    Some(Fence { ch, len, info })
}

/// Whether `s` is a table delimiter row in any of the forms GitHub-flavoured
/// Markdown accepts: cells of one or more `-`, each with an optional `:` at
/// either end, separated by at least one `|`, with an optional `|` at either
/// end (`--- | ---`, `:--|--:|`, `|---|`).
fn is_delimiter_row(s: &str) -> bool {
    let t = s.trim();
    if !t.contains('|') {
        return false;
    }
    let inner = t.strip_prefix('|').unwrap_or(t);
    let inner = inner.strip_suffix('|').unwrap_or(inner);
    !inner.is_empty()
        && inner.split('|').all(|cell| {
            let cell = cell.trim();
            let cell = cell.strip_prefix(':').unwrap_or(cell);
            let cell = cell.strip_suffix(':').unwrap_or(cell);
            !cell.is_empty() && cell.bytes().all(|b| b == b'-')
        })
}

/// Whether `s` begins with a list number: ASCII digits, then `.` or `)`, then
/// white space or the end of the text.
fn starts_with_list_number(s: &str) -> bool {
    let digits = s.bytes().take_while(u8::is_ascii_digit).count();
    let mut rest = s[digits..].bytes();
    digits > 0
        && matches!(rest.next(), Some(b'.' | b')'))
        && matches!(rest.next(), None | Some(b' ' | b'\t'))
}

/// Refuses a code fence whose language is `ebnf` in another case (`EBNF`,
/// `Ebnf`): the block would be read as informative code, so in §2 and §3 its
/// productions would get no identifier and miss the grammar output.
fn check_fence_language(line: &Line<'_>, fence: &Fence<'_>) -> Result<()> {
    let language = fence.language();
    if language != "ebnf" && language.eq_ignore_ascii_case("ebnf") {
        return error(
            line.no,
            format!(
                "a code block marked `{language}`: grammar blocks are marked `ebnf`, in lower \
                 case, and a block in any other case would be read as informative code"
            ),
        );
    }
    Ok(())
}

/// A run of ASCII digits with no leading zero, as a number.
fn section_part(s: &str) -> Option<u32> {
    if s.is_empty() || s.starts_with('0') || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// Reads a heading line. `chapter` is the chapter currently open, if any.
///
/// While a chapter of §1 to §29 is open, only three headings may follow: a
/// `#` heading, which closes it; `## N.` with `N` from 1 to 29; and
/// `### N.M` where `N` is the open chapter. Any other heading is an error,
/// because the text under it, up to the next section heading, would get no
/// identifier. With no chapter open, a heading other than `## N.` (in scope)
/// opens nothing; `## N.` with `N` from 30 is reported as [`Heading::After`].
fn read_heading(line: &Line<'_>, chapter: Option<u32>) -> Result<Heading> {
    let level = line.text.bytes().take_while(|&b| b == b'#').count();
    let heading = line.text[level..].trim().to_string();
    let first = heading.split(' ').next().unwrap_or("");
    let in_scope = |n: u32| (1..=29).contains(&n);
    // The text of an open chapter would be lost under this heading.
    let unknown = |what: &str| -> Result<Heading> {
        match chapter {
            Some(c) => error(
                line.no,
                format!(
                    "the heading `{}` inside chapter {c} is {what}; inside §1 to §29 a heading \
                     must be `## N.` (N from 1 to 29), `### {c}.M`, or a `#` heading that ends \
                     §1 to §29, or the text under it gets no identifier",
                    line.text.trim_end()
                ),
            ),
            None => Ok(Heading::Close),
        }
    };
    match level {
        1 => Ok(Heading::Close),
        2 => match first.strip_suffix('.').and_then(section_part) {
            Some(n) if in_scope(n) => Ok(Heading::Open {
                number: n.to_string(),
                key: vec![n],
                heading,
            }),
            Some(n) if chapter.is_none() => Ok(Heading::After(n)),
            Some(_) => unknown("a chapter after §29"),
            None => unknown("not a chapter heading"),
        },
        3 => {
            let parts = first
                .split_once('.')
                .and_then(|(major, minor)| Some((section_part(major)?, section_part(minor)?)));
            match parts {
                Some((n, m)) if in_scope(n) => {
                    if chapter != Some(n) {
                        return error(
                            line.no,
                            format!("section {n}.{m} is not under the heading of chapter {n}"),
                        );
                    }
                    Ok(Heading::Open {
                        number: format!("{n}.{m}"),
                        key: vec![n, m],
                        heading,
                    })
                }
                Some(_) => unknown("a section after §29"),
                None => unknown("not a section heading `### N.M`"),
            }
        }
        _ => unknown("below `###`, which has no place in the identifier scheme"),
    }
}

/// Whether a paragraph's text is informative: it begins with an emphasised
/// `Note`, `Example`, `Rationale` or `Recommendation`.
fn is_informative(body: &str) -> bool {
    let rest = body.trim_start_matches(['*', '_']);
    if rest.len() == body.len() {
        return false;
    }
    ["Note", "Example", "Rationale", "Recommendation"]
        .iter()
        .any(|word| {
            rest.strip_prefix(word)
                .is_some_and(|after| !after.starts_with(|c: char| c.is_alphanumeric()))
        })
}

/// The production name defined by a line `name = …` at column 0.
fn defines_production(text: &str) -> Option<&str> {
    let len = text
        .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .unwrap_or(text.len());
    let name = &text[..len];
    let first = name.chars().next()?;
    if !(first.is_ascii_alphabetic() || first == '_') {
        return None;
    }
    let after = text[len..].trim_start();
    (after.starts_with('=') && !after.starts_with("==")).then_some(name)
}

/// Whether a production's text ends at its first `;` outside quotes, and
/// that `;` is its last character.
fn ends_with_terminator(text: &str) -> bool {
    let mut quote: Option<char> = None;
    for (i, c) in text.char_indices() {
        match quote {
            Some(q) if c == q => quote = None,
            Some(_) => {}
            None if c == '"' || c == '\'' => quote = Some(c),
            None if c == ';' => return i + 1 == text.len(),
            None => {}
        }
    }
    false
}

/// Whether a table line is a header separator such as `|---|:---:|`.
fn is_separator(body: &str) -> bool {
    let t = body.trim_end();
    let Some(inner) = t.strip_prefix('|').and_then(|r| r.strip_suffix('|')) else {
        return false;
    };
    inner.split('|').all(|cell| {
        let cell = cell.trim();
        let cell = cell.strip_prefix(':').unwrap_or(cell);
        let cell = cell.strip_suffix(':').unwrap_or(cell);
        !cell.is_empty() && cell.bytes().all(|b| b == b'-')
    })
}

/// The reader's state.
struct Reader<'a> {
    lines: Vec<Line<'a>>,
    rules: Vec<Rule>,
    grammar: Vec<GrammarBlock>,
    renumbered: Vec<Renumbered>,
    /// Production name → (section, line) of its definition.
    productions: BTreeMap<String, (String, usize)>,
    /// Sections already opened.
    seen: BTreeSet<Vec<u32>>,
    /// Whether each line (by index) belongs to a code block, fences included.
    in_code: Vec<bool>,
    /// Whether each line (by index) begins a lettered sub-item.
    sub_item_starts: Vec<bool>,
}

/// Reads the specification's text.
pub fn parse(source: &str) -> std::result::Result<Parsed, ParseError> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    let lines: Vec<Line<'_>> = source
        .split('\n')
        .enumerate()
        .map(|(i, l)| Line::new(i + 1, l.strip_suffix('\r').unwrap_or(l)))
        .collect();
    let in_code = vec![false; lines.len()];
    let sub_item_starts = vec![false; lines.len()];
    let mut reader = Reader {
        lines,
        rules: Vec::new(),
        grammar: Vec::new(),
        renumbered: Vec::new(),
        productions: BTreeMap::new(),
        seen: BTreeSet::new(),
        in_code,
        sub_item_starts,
    };
    reader.read()?;
    let Reader {
        mut rules,
        grammar,
        renumbered,
        ..
    } = reader;
    rules.sort_by(|a, b| a.section_key.cmp(&b.section_key).then(a.line.cmp(&b.line)));
    let mut ids = BTreeSet::new();
    for rule in &rules {
        if !ids.insert(rule.id.as_str()) {
            return error(
                rule.line,
                format!("the identifier {} is given twice", rule.id),
            );
        }
    }
    Ok(Parsed {
        rules,
        grammar,
        renumbered,
    })
}

impl<'a> Reader<'a> {
    fn line(&self, i: usize) -> Line<'a> {
        self.lines[i]
    }

    fn len(&self) -> usize {
        self.lines.len()
    }

    /// The index of the first non-blank line at or after `i`.
    fn next_nonblank(&self, mut i: usize) -> Option<usize> {
        while i < self.len() {
            if !self.lines[i].is_blank() {
                return Some(i);
            }
            i += 1;
        }
        None
    }

    /// The index just past the code block whose opening fence is line `i`.
    /// Marks the block's lines, fences included, as code.
    fn skip_code(&mut self, i: usize, fence: &Fence<'_>) -> Result<usize> {
        let close = (i + 1..self.len())
            .find(|&j| self.lines[j].closes(fence))
            .ok_or_else(|| ParseError {
                line: self.lines[i].no,
                message: "this code block is never closed".to_string(),
            })?;
        self.in_code[i..=close].fill(true);
        Ok(close + 1)
    }

    /// Whether line `k` is text, of any block: not blank, not a heading, not
    /// in a code block.
    fn is_text(&self, k: usize) -> bool {
        let line = self.lines[k];
        !line.is_blank() && !line.is_heading() && !self.in_code[k]
    }

    /// Checks the lines `start..end` of a block of §1 to §29, once the block
    /// has been read, for lines outside code that Markdown reads as structure
    /// the identifier scheme has no place for. Every line of §1 to §29 that is
    /// not a heading belongs to one block, so every such line is checked.
    fn check_block_lines(&self, start: usize, end: usize) -> Result<()> {
        for k in start..end {
            if self.in_code[k] {
                continue;
            }
            let line = self.line(k);
            if line.is_stray_number() {
                return error(
                    line.no,
                    "a line that starts with a list number but is not a numbered item: an item \
                     is written `N. ` (a number, a full stop, a space) at column 0, and nests \
                     only lettered sub-items `- (x) `; this line (indented, after a `>`, `-`, \
                     `*` or `+` marker, or with `)` or without the space) would be read as \
                     part of another rule and get no identifier of its own",
                );
            }
            if line.looks_lettered() && !self.sub_item_starts[k] {
                return error(
                    line.no,
                    "a line written like a lettered sub-item that is not read as one: a \
                     lettered sub-item is an indented `- (x) ` line directly under a numbered \
                     item, and this one (at column 0, under another block, or with another \
                     marker or spacing) would get no identifier of its own",
                );
            }
            if line.is_indented_heading() {
                return error(
                    line.no,
                    "an indented heading, which Markdown can read as a heading and this reader \
                     reads as text: headings are written at column 0",
                );
            }
            if line.is_underline() && k > 0 && self.is_text(k - 1) {
                return error(
                    line.no,
                    "a line of only `=` or `-` directly under a line of text, which Markdown \
                     can read as a setext heading underline and this reader does not read: use \
                     a `##` or `###` heading, or put a blank line before a `---` break",
                );
            }
            refuse_marked_fence(&line)?;
            if line.has_stray_delimiter_row() {
                return error(
                    line.no,
                    "a table delimiter row without a leading pipe or after a `>` or bullet \
                     marker, which Markdown reads as part of a table: inside §1 to §29 every \
                     table line starts with `|` and stands outside block quotes and bullets, or \
                     its rows would be read as the text of a paragraph and get no identifier",
                );
            }
        }
        Ok(())
    }

    fn read(&mut self) -> Result<()> {
        let mut section: Option<Section> = None;
        // Whether a chapter of §1 to §29 has been opened.
        let mut begun = false;
        // The line of the heading that ended §1 to §29, once it has.
        let mut ended: Option<usize> = None;
        // The line of `# Annexes`, if §1 to §29 ended there. The annexes come
        // last, so no `#` heading and no numbered chapter may follow it.
        let mut annexes: Option<usize> = None;
        // Once §1 has begun and before its end: the latest `#` heading, until
        // the next chapter heading decides whether it starts a Part, ends
        // §1 to §29, or is refused.
        let mut pending: Option<HashHeading<'a>> = None;
        let mut i = 0;
        while i < self.len() {
            let line = self.line(i);
            if line.is_heading() {
                if let Some(a) = annexes
                    && line.text.starts_with("# ")
                {
                    return stray_annexes(a, &format!("the `#` heading at line {}", line.no));
                }
                if begun && ended.is_none() && line.text.starts_with("# ") {
                    if let Some(p) = pending {
                        return p.unrecognised(&format!(
                            "the `#` heading at line {} before any chapter heading",
                            line.no
                        ));
                    }
                    let title = line.text[2..].trim();
                    if title == "Annexes" {
                        ended = Some(line.no);
                        annexes = Some(line.no);
                    } else {
                        pending = Some(HashHeading {
                            line: line.no,
                            text: line.text.trim_end(),
                            part: title.starts_with("Part "),
                            first_text: None,
                        });
                    }
                    section = None;
                    i += 1;
                    continue;
                }
                let chapter = section.as_ref().map(Section::chapter);
                section = match read_heading(&line, chapter)? {
                    Heading::Close => None,
                    Heading::After(n) => {
                        if let Some(a) = annexes {
                            return stray_annexes(
                                a,
                                &format!("the heading of chapter {n} at line {}", line.no),
                            );
                        }
                        if let Some(p) = pending.take() {
                            if !p.part {
                                return p.unrecognised(&format!(
                                    "chapter {n} at line {}, but it is not a Part heading \
                                     `# Part …`",
                                    line.no
                                ));
                            }
                            ended = Some(p.line);
                        }
                        None
                    }
                    Heading::Open {
                        number,
                        key,
                        heading,
                    } => {
                        if let Some(a) = annexes {
                            return stray_annexes(
                                a,
                                &format!("the heading of chapter {number} at line {}", line.no),
                            );
                        }
                        if let Some(end) = ended {
                            return error(
                                line.no,
                                format!(
                                    "the heading of chapter {number} comes after the end of §1 \
                                     to §29 at line {end}, so the text under it would get no \
                                     identifier"
                                ),
                            );
                        }
                        if let Some(p) = pending.take()
                            && let Some(text) = p.first_text
                        {
                            return error(
                                text,
                                format!(
                                    "this text is under the `#` heading at line {}, and chapter \
                                     {number} follows at line {}, so the text belongs to no \
                                     section and would get no identifier; inside §1 to §29 a \
                                     `#` heading (a Part heading) must be followed directly by \
                                     a chapter heading `## N.`",
                                    p.line, line.no
                                ),
                            );
                        }
                        begun = true;
                        if !self.seen.insert(key.clone()) {
                            return error(line.no, format!("section {number} appears twice"));
                        }
                        Some(Section {
                            number,
                            key,
                            heading,
                            items: 0,
                            tables: 0,
                            paragraphs: 0,
                        })
                    }
                };
                i += 1;
                continue;
            }
            match section.as_mut() {
                None => {
                    if let Some(p) = pending.as_mut()
                        && p.first_text.is_none()
                        && !line.is_blank()
                    {
                        p.first_text = Some(line.no);
                    }
                    // Outside §1 to §29: only code fences matter, so that a
                    // `#` line in a code block is not read as a heading.
                    i = match line.fence_open() {
                        Some(fence) => self.skip_code(i, &fence)?,
                        None => i + 1,
                    };
                }
                Some(s) => {
                    let next = self.block(s, i)?;
                    self.check_block_lines(i, next)?;
                    i = next;
                }
            }
        }
        if let Some(p) = pending {
            return p.unrecognised("the end of the file before any chapter heading");
        }
        Ok(())
    }

    fn push(&mut self, s: &Section, id: String, kind: Kind, text: String, line: usize) {
        self.rules.push(Rule {
            id,
            section: s.number.clone(),
            section_key: s.key.clone(),
            kind,
            text,
            heading: s.heading.clone(),
            line,
        });
    }

    /// Reads the top-level block that starts at line `i` and returns the index
    /// of the line after it.
    fn block(&mut self, s: &mut Section, i: usize) -> Result<usize> {
        let line = self.line(i);
        if line.is_blank() {
            return Ok(i + 1);
        }
        if let Some(fence) = line.fence_open() {
            if line.indent() > 0 {
                return error(line.no, "an indented code block outside a list item");
            }
            return self.code_block(s, i, &fence);
        }
        if line.is_table() {
            if line.indent() > 0 {
                return error(line.no, "an indented table outside a list item");
            }
            return self.table(s, i);
        }
        if line.indent() > 0 {
            return error(
                line.no,
                "an indented line that belongs to no list item or paragraph",
            );
        }
        if line.is_break() {
            return Ok(i + 1);
        }
        if line.item_number().is_some() {
            return self.item(s, i);
        }
        if line.is_bullet() {
            return self.bullet(s, i);
        }
        if line.is_quote() {
            return self.quote(s, i);
        }
        self.paragraph(s, i)
    }

    /// A top-level code block: productions if it is an `ebnf` block of §2 or
    /// §3, otherwise nothing.
    fn code_block(&mut self, s: &mut Section, i: usize, fence: &Fence<'_>) -> Result<usize> {
        check_fence_language(&self.line(i), fence)?;
        let end = self.skip_code(i, fence)?;
        if fence.language() == "ebnf" && (2..=3).contains(&s.chapter()) {
            self.ebnf(s, i + 1, end - 1)?;
        }
        Ok(end)
    }

    /// The productions of the `ebnf` block whose lines are `start..end`.
    fn ebnf(&mut self, s: &Section, start: usize, end: usize) -> Result<()> {
        self.grammar.push(GrammarBlock {
            heading: s.heading.clone(),
            lines: self.lines[start..end]
                .iter()
                .map(|l| l.text.to_string())
                .collect(),
        });
        let mut current: Option<(&'a str, usize, Vec<&'a str>)> = None;
        for k in start..end {
            let line = self.line(k);
            if line.is_blank() {
                if let Some(p) = current.take() {
                    self.production(s, p)?;
                }
                continue;
            }
            if let Some(name) = defines_production(line.text) {
                if let Some(p) = current.take() {
                    self.production(s, p)?;
                }
                current = Some((name, line.no, vec![line.text]));
                continue;
            }
            match current.as_mut() {
                Some((_, _, lines)) if line.indent() > 0 => lines.push(line.text),
                _ => {
                    return error(
                        line.no,
                        "a line of an `ebnf` block that neither defines a production \
                         (`name = …` at column 0) nor continues one (indented)",
                    );
                }
            }
        }
        if let Some(p) = current.take() {
            self.production(s, p)?;
        }
        Ok(())
    }

    fn production(
        &mut self,
        s: &Section,
        (name, line, lines): (&str, usize, Vec<&str>),
    ) -> Result<()> {
        let text = normalise(lines);
        if !ends_with_terminator(&text) {
            return error(
                line,
                format!("production `{name}` does not end with `;` (or has text after its `;`)"),
            );
        }
        if let Some((section, first)) = self.productions.get(name) {
            return error(
                line,
                format!(
                    "production `{name}` is defined twice: in §{section} at line {first} \
                     and in §{} at line {line}; production names must be unique",
                    s.number
                ),
            );
        }
        self.productions
            .insert(name.to_string(), (s.number.clone(), line));
        self.push(s, format!("G-{name}"), Kind::Production, text, line);
        Ok(())
    }

    /// A table: header, separator, rows. `i` is its first line.
    fn table(&mut self, s: &mut Section, i: usize) -> Result<usize> {
        let mut end = i;
        while end < self.len() && self.lines[end].is_table() {
            end += 1;
        }
        let header = self.line(i);
        if end - i < 2 || !is_separator(self.lines[i + 1].body) {
            return error(
                header.no,
                "a table needs a header line followed by a separator line such as `|---|---|`",
            );
        }
        s.tables += 1;
        let t = s.tables;
        for (r, k) in (i + 2..end).enumerate() {
            let line = self.line(k);
            let id = format!("R-{}-T{t}-{}", s.number, r + 1);
            self.push(s, id, Kind::Row, normalise([line.body]), line.no);
        }
        Ok(end)
    }

    /// A numbered item at line `i`, with what is nested in it.
    fn item(&mut self, s: &mut Section, i: usize) -> Result<usize> {
        let first = self.line(i);
        let written = first.item_number().unwrap_or_default();
        s.items += 1;
        let n = s.items;
        let id = format!("R-{}-{n}", s.number);
        if u64::from(n) != written {
            self.renumbered.push(Renumbered {
                section: s.number.clone(),
                id: id.clone(),
                written,
                line: first.no,
            });
        }
        refuse_marked_fence(&first)?;
        let mut text = vec![first.text];
        let mut next_letter = b'a';
        // Whether the previous line was text of this item, which an
        // unindented line may continue lazily.
        let mut after_text = true;
        let mut j = i + 1;
        while j < self.len() {
            let line = self.line(j);
            if line.is_blank() {
                match self.next_nonblank(j) {
                    Some(k) if self.lines[k].indented() => {
                        j = k;
                        after_text = false;
                        continue;
                    }
                    _ => break,
                }
            }
            if line.indent() == 0 {
                if after_text && !line.starts_block() {
                    refuse_marked_fence(&line)?;
                    text.push(line.text);
                    j += 1;
                    continue;
                }
                break;
            }
            if let Some(fence) = line.fence_open() {
                check_fence_language(&line, &fence)?;
                if fence.language() == "ebnf" && (2..=3).contains(&s.chapter()) {
                    return error(
                        line.no,
                        "an `ebnf` block inside a list item: productions of §2 and §3 must be \
                         defined in top-level blocks",
                    );
                }
                let end = self.skip_code(j, &fence)?;
                text.extend(self.lines[j..end].iter().map(|l| l.text));
                j = end;
                after_text = false;
                continue;
            }
            if line.is_table() {
                j = self.table(s, j)?;
                after_text = false;
                continue;
            }
            if let Some(letter) = line.sub_item_letter() {
                if letter as u32 != u32::from(next_letter) {
                    return error(
                        line.no,
                        format!(
                            "lettered sub-item ({letter}) of {id} is out of order: expected ({})",
                            next_letter as char
                        ),
                    );
                }
                next_letter += 1;
                j = self.sub_item(s, j, &format!("{id}{letter}"))?;
                after_text = false;
                continue;
            }
            refuse_marked_fence(&line)?;
            text.push(line.text);
            after_text = true;
            j += 1;
        }
        self.push(s, id, Kind::Item, normalise(text), first.no);
        Ok(j)
    }

    /// A lettered sub-item at line `i`: its line, the lines indented deeper
    /// than its marker, and lazy continuation lines.
    fn sub_item(&mut self, s: &Section, i: usize, id: &str) -> Result<usize> {
        self.sub_item_starts[i] = true;
        let first = self.line(i);
        let marker = first.indent();
        refuse_marked_fence(&first)?;
        let mut text = vec![first.text];
        let mut after_text = true;
        let mut j = i + 1;
        while j < self.len() {
            let line = self.line(j);
            if line.is_blank() {
                match self.next_nonblank(j) {
                    Some(k) if self.lines[k].indent() > marker => {
                        j = k;
                        after_text = false;
                        continue;
                    }
                    _ => break,
                }
            }
            let lazy = line.indent() == 0 && after_text && !line.starts_block();
            if !(line.indent() > marker || lazy) {
                break;
            }
            if line.fence_open().is_some() || line.is_table() || line.sub_item_letter().is_some() {
                return error(
                    line.no,
                    format!("a code block, table or list nested in the lettered sub-item {id}"),
                );
            }
            refuse_marked_fence(&line)?;
            text.push(line.text);
            after_text = true;
            j += 1;
        }
        self.push(s, id.to_string(), Kind::Item, normalise(text), first.no);
        Ok(j)
    }

    /// Adds a paragraph rule unless the text is informative.
    fn paragraph_rule(&mut self, s: &mut Section, content: &str, text: Vec<&str>, line: usize) {
        if is_informative(content) {
            return;
        }
        s.paragraphs += 1;
        let id = format!("R-{}-P{}", s.number, s.paragraphs);
        self.push(s, id, Kind::Paragraph, normalise(text), line);
    }

    /// A plain paragraph at line `i`: its lines up to a blank line or a line
    /// that begins a block. Indented lines directly after it continue it.
    fn paragraph(&mut self, s: &mut Section, i: usize) -> Result<usize> {
        let first = self.line(i);
        refuse_marked_fence(&first)?;
        let mut text = vec![first.text];
        let mut j = i + 1;
        while j < self.len() {
            let line = self.line(j);
            if line.is_blank() {
                break;
            }
            if line.indent() > 0 && (line.fence_open().is_some() || line.is_table()) {
                return error(
                    line.no,
                    "an indented code block or table directly after a paragraph",
                );
            }
            if line.indent() == 0 && line.starts_block() {
                break;
            }
            refuse_marked_fence(&line)?;
            text.push(line.text);
            j += 1;
        }
        self.paragraph_rule(s, first.body, text, first.no);
        Ok(j)
    }

    /// A top-level bullet at line `i`: one paragraph with its indented and
    /// lazy continuation lines.
    fn bullet(&mut self, s: &mut Section, i: usize) -> Result<usize> {
        let first = self.line(i);
        refuse_marked_fence(&first)?;
        let mut text = vec![first.text];
        let mut after_text = true;
        let mut j = i + 1;
        while j < self.len() {
            let line = self.line(j);
            if line.is_blank() {
                match self.next_nonblank(j) {
                    Some(k) if self.lines[k].indented() => {
                        j = k;
                        after_text = false;
                        continue;
                    }
                    _ => break,
                }
            }
            if line.indent() == 0 && !(after_text && !line.starts_block()) {
                break;
            }
            if line.indent() > 0 && (line.fence_open().is_some() || line.is_table()) {
                return error(line.no, "a code block or table nested in a bullet");
            }
            refuse_marked_fence(&line)?;
            text.push(line.text);
            after_text = true;
            j += 1;
        }
        self.paragraph_rule(s, &first.body[2..], text, first.no);
        Ok(j)
    }

    /// A block quote at line `i`: its `>` lines and lazy continuation lines,
    /// as one paragraph.
    fn quote(&mut self, s: &mut Section, i: usize) -> Result<usize> {
        let first = self.line(i);
        refuse_marked_fence(&first)?;
        let mut text = vec![first.text];
        let mut j = i + 1;
        while j < self.len() {
            let line = self.line(j);
            if line.is_blank() {
                break;
            }
            let continues = line.is_quote() || (line.indent() == 0 && !line.starts_block());
            if !continues {
                break;
            }
            refuse_marked_fence(&line)?;
            text.push(line.text);
            j += 1;
        }
        let content = first.body.trim_start_matches('>').trim_start();
        self.paragraph_rule(s, content, text, first.no);
        Ok(j)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ids(spec: &str) -> Vec<String> {
        parse(spec)
            .expect("parses")
            .rules
            .into_iter()
            .map(|r| r.id)
            .collect()
    }

    fn text_of(spec: &str, id: &str) -> String {
        parse(spec)
            .expect("parses")
            .rules
            .into_iter()
            .find(|r| r.id == id)
            .unwrap_or_else(|| panic!("no rule {id}"))
            .text
    }

    fn err(spec: &str) -> ParseError {
        parse(spec).expect_err("must fail")
    }

    #[test]
    fn normalise_collapses_and_trims() {
        assert_eq!(normalise(["  a \t b  ", "", " c "]), "a b c");
        assert_eq!(normalise(Vec::<&str>::new()), "");
    }

    #[test]
    fn informative_paragraphs_need_emphasis_and_the_whole_word() {
        assert!(is_informative("*Note.* text"));
        assert!(is_informative("*Example.*"));
        assert!(is_informative("**Rationale.** text"));
        assert!(is_informative("_Recommendation_: text"));
        assert!(!is_informative("Note that this is normative."));
        assert!(!is_informative("*Notes and more*"));
        assert!(!is_informative("**Tags.**"));
    }

    #[test]
    fn production_terminator_is_found_outside_quotes() {
        assert!(ends_with_terminator(r#"sep = NEWLINE | ";" ;"#));
        assert!(ends_with_terminator(r#"PATH = '"' "/" '"' ;"#));
        assert!(!ends_with_terminator(r#"a = b ; c = d ;"#));
        assert!(!ends_with_terminator(r#"a = b"#));
    }

    #[test]
    fn bullets_and_block_quotes_are_paragraphs_one_each() {
        let spec = "## 1. A\n\n### 1.1 B\n\nLead.\n\n> **Quoted** line\n> and more.\n\n\
                    - first bullet\n  wrapped\n- second bullet\n\n*Note.* No.\n\n- *Note.* none\n";
        assert_eq!(ids(spec), ["R-1.1-P1", "R-1.1-P2", "R-1.1-P3", "R-1.1-P4"]);
        assert_eq!(text_of(spec, "R-1.1-P2"), "> **Quoted** line > and more.");
        assert_eq!(text_of(spec, "R-1.1-P3"), "- first bullet wrapped");
        assert_eq!(text_of(spec, "R-1.1-P4"), "- second bullet");
    }

    #[test]
    fn lazy_lines_continue_items_and_sub_items() {
        let spec =
            "## 2. A\n\n### 2.1 B\n\n1. one\ncontinued\n2. two\n   - (a) sub\nlazy\n   back\n";
        assert_eq!(ids(spec), ["R-2.1-1", "R-2.1-2", "R-2.1-2a"]);
        assert_eq!(text_of(spec, "R-2.1-1"), "1. one continued");
        // A line at the parent's indentation returns to the parent.
        assert_eq!(text_of(spec, "R-2.1-2"), "2. two back");
        assert_eq!(text_of(spec, "R-2.1-2a"), "- (a) sub lazy");
    }

    #[test]
    fn restarted_lists_are_reported() {
        let parsed = parse("## 4. A\n\n1. a\n2. b\n\nText.\n\n1. c\n").expect("parses");
        let ids: Vec<&str> = parsed.rules.iter().map(|r| r.id.as_str()).collect();
        assert_eq!(ids, ["R-4-1", "R-4-2", "R-4-P1", "R-4-3"]);
        assert_eq!(
            parsed.renumbered,
            [Renumbered {
                section: "4".into(),
                id: "R-4-3".into(),
                written: 1,
                line: 8
            }]
        );
    }

    #[test]
    fn a_hash_without_a_space_is_text() {
        assert_eq!(ids("## 1. A\n\n#hashtag text\n"), ["R-1-P1"]);
    }

    #[test]
    fn headings_in_out_of_scope_code_are_not_headings() {
        let spec = "## 30. Out\n\n```toml\n## 5. not a heading\n```\n\n1. no\n";
        assert!(ids(spec).is_empty());
    }

    #[test]
    fn layout_errors_name_their_line() {
        assert_eq!(err("## 1. A\n\n```ryo\nopen\n").line, 3);
        assert_eq!(err("## 1. A\n\n| a | b |\n| c | d |\n").line, 3);
        assert_eq!(err("## 1. A\n\n   stray\n").line, 3);
        assert_eq!(err("## 1. A\n\n### 2.1 B\n").line, 3);
        assert_eq!(err("## 1. A\n\n### 1.1 B\n\n### 1.1 C\n").line, 5);
        assert_eq!(err("## 1. A\n\n#### deep\n").line, 3);
        assert_eq!(err("## 3. G\n\n```ebnf\nstray line\n```\n").line, 4);
        assert_eq!(err("## 3. G\n\n```ebnf\na = b\n```\n").line, 4);
        assert_eq!(err("## 3. G\n\n1. x\n   - (b) skipped a\n").line, 4);
        assert_eq!(
            err("## 3. G\n\n1. x\n\n   ```ebnf\n   a = b ;\n   ```\n").line,
            5
        );
    }

    #[test]
    fn inside_a_chapter_only_known_headings_may_follow() {
        // Each heading would leave the text after it, up to the next section
        // heading, without an identifier.
        for (spec, line) in [
            (
                "## 2. A\n\n### 2.1 B\n\n### 2.1.1 C\n\n1. x\n\n## 3. D\n",
                5,
            ),
            (
                "## 2. A\n\n### 2.1 B\n\n## Interlude\n\n1. x\n\n## 3. D\n",
                5,
            ),
            ("## 2. A\n\n### Aside\n\n1. x\n\n### 2.1 B\n", 3),
            ("## 1. A\n\n### A.1 B\n\n1. x\n", 3),
            ("## 1. A\n\n## Annex A. B\n\n1. x\n", 3),
            ("## 29. A\n\n## 30. B\n\n1. x\n", 3),
            ("## 29. A\n\n### 30.1 B\n\n1. x\n", 3),
            ("## 2. A\n\n### 2.01 B\n\n1. x\n", 3),
        ] {
            let e = err(spec);
            assert_eq!(e.line, line, "{spec:?}: {e}");
        }
    }

    #[test]
    fn outside_the_chapters_other_headings_yield_nothing() {
        let spec = "# Title\n\nFront.\n\n## Status\n\n### Detail\n\nText.\n\n# Part I\n\n\
                    ## 1. A\n\n1. in\n\n### 1.1 B\n\n1. in\n\n# Part VI\n\nInformative.\n\n\
                    ## 30. C\n\n1. out\n\n### 30.1 D\n\n1. out\n\n# Annexes\n\n\
                    ## Annex A. E\n\n### A.1 F\n\n1. out\n";
        assert_eq!(ids(spec), ["R-1-1", "R-1.1-1"]);
    }

    #[test]
    fn numbered_lines_that_are_not_items_name_their_line() {
        for (spec, line) in [
            ("## 2. A\n\n1. x\n   2. nested\n", 4),
            ("## 2. A\n\n1. x\n\n   1. nested after a blank\n", 5),
            ("## 2. A\n\n1. x\n   2) nested\n", 4),
            (
                "## 2. A\n\n1. x\n   - (a) sub\n     1. under the sub-item\n",
                5,
            ),
            (
                "## 2. A\n\n1. x\n   - (a) sub\n1) lazy after the sub-item\n",
                5,
            ),
            ("## 2. A\n\n- bullet\n  1. under the bullet\n", 4),
            ("## 2. A\n\nText\n   2. continuing\n", 4),
            ("## 2. A\n\nText\n2) continuing\n", 4),
            ("## 2. A\n\n1) item\n", 3),
            ("## 2. A\n\n1. x\n2) lazy\n", 4),
            ("## 2. A\n\n1.\ttab\n", 3),
            ("## 2. A\n\n1.\n", 3),
            ("## 2. A\n\n> 1. quoted\n", 3),
            ("## 2. A\n\n> Quote\n> 2) quoted\n", 4),
            ("## 2. A\n\n- 1. bulleted\n", 3),
            ("## 2. A\n\n* > 2) mixed\n", 3),
        ] {
            let e = err(spec);
            assert_eq!(e.line, line, "{spec:?}: {e}");
            assert!(e.message.contains("list number"), "{spec:?}: {e}");
        }
    }

    #[test]
    fn numbers_that_are_not_list_markers_are_text() {
        // A number not followed by `.` or `)` and white space, a numbered
        // line in a code block, and one in a table cell are not refused.
        let spec = "## 2. A\n\n1. x\n   1.5 seconds\n   2.x\n\n```text\n   1. code\n2) code\n\
                    ```\n\n| a |\n|---|\n| 1. b |\n\n10x faster.\n";
        assert_eq!(ids(spec), ["R-2-1", "R-2-T1-1", "R-2-P1"]);
        assert_eq!(text_of(spec, "R-2-1"), "1. x 1.5 seconds 2.x");
        // Out of scope, nothing is read.
        assert!(ids("## 30. A\n\n   1. x\n2) y\n").is_empty());
    }

    #[test]
    fn lettered_lines_that_are_not_sub_items_name_their_line() {
        for (spec, line) in [
            ("## 3. A\n\n1. x\n- (a) at column 0\n", 4),
            ("## 3. A\n\n- (a) a top-level bullet\n", 3),
            ("## 3. A\n\nText\n   - (a) continuing a paragraph\n", 4),
            ("## 3. A\n\n- bullet\n  - (a) under a bullet\n", 4),
            ("## 3. A\n\n1. x\n   * (a) another marker\n", 4),
            ("## 3. A\n\n1. x\n   -  (a) another spacing\n", 4),
            ("## 3. A\n\n> - (a) quoted\n", 3),
        ] {
            let e = err(spec);
            assert_eq!(e.line, line, "{spec:?}: {e}");
            assert!(e.message.contains("lettered sub-item"), "{spec:?}: {e}");
        }
        // Under an item, `- (x) ` is a sub-item; `(x)` without a marker is text.
        assert_eq!(
            ids("## 3. A\n\n1. x\n   - (a) sub\n\n(b) text\n"),
            ["R-3-1", "R-3-1a", "R-3-P1"]
        );
    }

    #[test]
    fn indented_headings_name_their_line() {
        assert_eq!(err("## 2. A\n\n1. x\n  ## 3. B\n").line, 4);
        assert_eq!(err("## 2. A\n\nText\n   ### 2.1 B\n").line, 4);
        // In code, and without a space after the marks, it is not a heading.
        assert_eq!(
            ids("## 2. A\n\n1. x\n   #hash\n\n   ```sh\n   # comment\n   ```\n"),
            ["R-2-1"]
        );
    }

    #[test]
    fn underlines_directly_under_text_name_their_line() {
        assert_eq!(err("## 2. A\n\nTitle\n=====\n").line, 4);
        assert_eq!(err("## 2. A\n\nTitle\n---\n").line, 4);
        assert_eq!(err("## 2. A\n\n1. x\n   -\n").line, 4);
        assert_eq!(err("## 2. A\n\n| a |\n|---|\n| b |\n---\n").line, 6);
        // After a blank line, a heading or code, `---` is a break and `=` a
        // paragraph.
        let spec = "## 2. A\n\nText.\n\n---\n\n```text\nx\n```\n---\n\n### 2.1 B\n---\n\n===\n";
        assert_eq!(ids(spec), ["R-2-P1", "R-2.1-P1"]);
    }

    #[test]
    fn ebnf_in_another_case_names_its_line() {
        assert_eq!(err("## 2. A\n\n```EBNF\nx = a ;\n```\n").line, 3);
        assert_eq!(err("## 1. A\n\n~~~Ebnf\nx\n~~~\n").line, 3);
        assert_eq!(err("## 4. A\n\n1. x\n\n   ```eBNF\n   y\n   ```\n").line, 5);
        assert!(ids("## 30. A\n\n```EBNF\nx = a ;\n```\n").is_empty());
    }

    #[test]
    fn text_under_a_stray_hash_heading_before_a_chapter_names_its_line() {
        let e = err("## 1. A\n\n1. x\n\n# Interlude\n\n1. lost\n\n## 2. B\n");
        assert_eq!(e.line, 7);
        assert!(
            e.message.contains("line 5") && e.message.contains("line 9"),
            "{e}"
        );
        // A code block under it is text too; so is text under a later `##`.
        assert_eq!(
            err("## 1. A\n\n# Interlude\n\n```text\nx\n```\n\n## 2. B\n").line,
            5
        );
        assert_eq!(
            err("## 1. A\n\n# Interlude\n\n## Aside\n\nText.\n\n## 2. B\n").line,
            7
        );
        // Headings alone are not text: a Part heading may precede a chapter.
        assert_eq!(
            ids("## 1. A\n\n# Part II\n\n## Overview\n\n## 2. B\n\n1. y\n"),
            ["R-2-1"]
        );
        // Text before §1 begins, and after the last chapter, is not checked.
        let spec = "# Part I\n\nIntro.\n\n## 1. A\n\n1. x\n\n# Part VI\n\nInformative.\n\n\
                    ## 30. C\n\n1. out\n\n# Annexes\n\nMore.\n";
        assert_eq!(ids(spec), ["R-1-1"]);
    }

    #[test]
    fn a_stray_hash_heading_in_the_last_section_names_its_line() {
        // Followed by text, then the real end of §1 to §29.
        let e = err(
            "## 29. A\n\n### 29.1 B\n\n1. x\n\n# Interlude\n\n1. lost\n\n# Part VI\n\n## 30. C\n",
        );
        assert_eq!(e.line, 7, "{e}");
        assert!(e.message.contains("line 11"), "{e}");
        // Followed by text and the end of the file.
        assert_eq!(
            err("## 29. A\n\n### 29.1 B\n\n1. x\n\n# Interlude\n\nText.\n").line,
            7
        );
        // Followed by chapter 30, but not a Part heading.
        assert_eq!(
            err("## 29. A\n\n1. x\n\n# Interlude\n\nText.\n\n## 30. C\n").line,
            5
        );
        // A Part heading followed by another `#` heading, with no text.
        assert_eq!(
            err("## 29. A\n\n1. x\n\n# Part VI\n\n# Part VII\n\n## 33. C\n").line,
            5
        );
        // Inside an earlier chapter, followed by the end of the file.
        assert_eq!(err("## 4. A\n\n1. x\n\n# Interlude\n").line, 5);
    }

    #[test]
    fn after_the_end_of_the_chapters_a_chapter_heading_names_its_line() {
        assert_eq!(
            err("## 1. A\n\n1. x\n\n# Part VI\n\n## 30. B\n\n## 5. C\n\n1. y\n").line,
            9
        );
    }

    #[test]
    fn a_stray_annexes_heading_names_its_line() {
        // The annexes come last: a `#` heading or a numbered chapter after
        // `# Annexes` shows that it stands inside §1 to §29.
        for (spec, line) in [
            (
                "## 29. A\n\n### 29.1 B\n\n1. x\n\n# Annexes\n\n1. lost\n\n# Part VI\n\n## 30. C\n",
                7,
            ),
            ("## 29. A\n\n1. x\n\n# Annexes\n\n1. lost\n\n## 30. C\n", 5),
            ("## 1. A\n\n# Annexes\n\n## 2. B\n", 3),
        ] {
            let e = err(spec);
            assert_eq!(e.line, line, "{spec:?}: {e}");
            assert!(e.message.contains("# Annexes"), "{spec:?}: {e}");
        }
    }

    #[test]
    fn the_chapters_end_at_a_part_heading_before_chapter_30_or_at_the_annexes() {
        let spec = "## 29. A\n\n### 29.1 B\n\n1. x\n\n---\n\n# Part VI. Worked\n\nInformative.\n\n\
                    ## 30. C\n\n1. out\n\n# Part VII. More\n\n## 33. D\n\nText.\n\n# Annexes\n\n\
                    ## Annex A. E\n\n1. out\n";
        assert_eq!(ids(spec), ["R-29.1-1"]);
        assert_eq!(
            ids("## 29. A\n\n1. x\n\n# Annexes\n\nIntro.\n\n## Annex A. B\n\n1. out\n"),
            ["R-29-1"]
        );
        // Other headings may come between the Part heading and chapter 30.
        assert_eq!(
            ids("## 29. A\n\n1. x\n\n# Part VI\n\n## Overview\n\nText.\n\n## 30. C\n"),
            ["R-29-1"]
        );
    }

    #[test]
    fn code_fences_after_item_numbers_or_quote_or_bullet_markers_name_their_line() {
        for (spec, line) in [
            ("## 2. A\n\n> ```ebnf\n> x = a ;\n> ```\n", 3),
            ("## 1. A\n\nText.\n\n> Quote\n> ~~~text\n> y\n> ~~~\n", 6),
            ("## 2. A\n\n> > ```text\n> > y\n> > ```\n", 3),
            ("## 2. A\n\n- ```ebnf\nx = a ;\n```\n", 3),
            ("## 2. A\n\n1. x\n   > ```text\n   > y\n   > ```\n", 4),
            // The opening line is named even where the closing fence, read
            // on its own, would be refused or misread first.
            ("## 2. A\n\n- ```text\n  x\n  ```\n", 3),
            ("## 2. A\n\n1. ```ebnf\nx = a ;\n```\n", 3),
            ("## 2. A\n\n1. x\n   - ```text\n     y\n     ```\n", 4),
            ("## 2. A\n\nText\n   > ```text\n   y\n   ```\n", 4),
        ] {
            let e = err(spec);
            assert_eq!(e.line, line, "{spec:?}: {e}");
            assert!(e.message.contains("code fence"), "{spec:?}: {e}");
        }
        // Inline code with three backticks is not a fence, and a code block's
        // own lines are not checked.
        assert_eq!(ids("## 2. A\n\n> ```x``` is inline code.\n"), ["R-2-P1"]);
        assert!(ids("## 2. A\n\n```text\n> ```\n```\n").is_empty());
    }

    #[test]
    fn table_delimiter_rows_outside_tables_name_their_line() {
        for (spec, line) in [
            ("## 2. A\n\na | b\n--- | ---\nc | d\n", 4),
            ("## 2. A\n\nx\n\n:--|--:\n", 5),
            ("## 2. A\n\na |\n---|\n", 4),
            ("## 2. A\n\n> | a | b |\n> |---|---|\n> | c | d |\n", 4),
            ("## 2. A\n\n- --- | ---\n", 3),
            ("## 2. A\n\n1. x\n   a | b\n   --- | ---\n", 5),
        ] {
            let e = err(spec);
            assert_eq!(e.line, line, "{spec:?}: {e}");
            assert!(e.message.contains("delimiter row"), "{spec:?}: {e}");
        }
        assert!(is_delimiter_row("|:---:|---|") && is_delimiter_row(" - | - "));
        assert!(!is_delimiter_row("---") && !is_delimiter_row("|") && !is_delimiter_row("a | -"));
        // A table, a line with pipes and no delimiter row, and a break.
        assert_eq!(
            ids("## 2. A\n\n| a | b |\n|---|---|\n| c | d |\n\nx | y\n\n---\n"),
            ["R-2-T1-1", "R-2-P1"]
        );
    }

    #[test]
    fn lazy_lines_continue_bullets_quotes_and_nested_paragraphs() {
        let spec = "## 1. A\n\n- first\nlazy of first\n- second\n\n  indented after a blank\n\
                    lazy of second\n\n> quote\n> more\nlazy of quote\n\n1. item\n\n   nested \
                    paragraph\nlazy of nested\n";
        assert_eq!(ids(spec), ["R-1-P1", "R-1-P2", "R-1-P3", "R-1-1"]);
        assert_eq!(text_of(spec, "R-1-P1"), "- first lazy of first");
        assert_eq!(
            text_of(spec, "R-1-P2"),
            "- second indented after a blank lazy of second"
        );
        assert_eq!(text_of(spec, "R-1-P3"), "> quote > more lazy of quote");
        assert_eq!(
            text_of(spec, "R-1-1"),
            "1. item nested paragraph lazy of nested"
        );
    }

    #[test]
    fn duplicate_productions_name_both_places() {
        let e = err("## 2. A\n\n```ebnf\nx = a ;\n```\n\n## 3. B\n\n```ebnf\nx = b ;\n```\n");
        assert_eq!(e.line, 10);
        assert!(e.message.contains("`x`") && e.message.contains("§2") && e.message.contains("§3"));
    }

    #[test]
    fn ebnf_outside_sections_two_and_three_defines_nothing() {
        let spec = "## 1. A\n\n```ebnf\nx = a ;\n```\n\n## 4. B\n\n```ebnf\nx = b ;\n```\n";
        let parsed = parse(spec).expect("parses");
        assert!(parsed.rules.is_empty() && parsed.grammar.is_empty());
    }
}
