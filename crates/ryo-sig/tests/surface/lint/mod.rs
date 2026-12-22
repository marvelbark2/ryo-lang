//! The library-surface lint: the names §26 gives against the manifest.
//!
//! It finds what the specification gives the library and the manifest lacks,
//! and the reverse. It reads one chapter of the specification (the one whose
//! heading starts with `## 26.`), follows the chapter's references into the
//! sections it takes names from, adds the outside rows (the library names
//! that other sections define and the chapter does not mention), takes every
//! function, member and type so named, takes every entry of the manifest,
//! and compares the two sets of names both ways. A tracked gap file (sorted,
//! one name per line) lists the names the manifest does not have yet; the
//! lint is a ratchet against it.
//! It also checks two facts of the entries written: which of them update
//! their receiver, and which are marked `test` (see Checks).
//!
//! The lint is part of the test target `surface` and never of the library
//! (D-48). It reads the manifest as any other crate does, through the public
//! items of [`ryo_sig`], and it is outside that crate's frozen contract: how
//! it reads the specification follows the specification.
//!
//! Three inputs say how the specification is read: the module names, the
//! references and the outside rows. [`SPEC_MODULES`], [`SPEC_REFERENCES`]
//! and [`SPEC_OUTSIDE`] are those of the real specification; tests of the
//! lint pass invented ones. The lint checks all three against the text each
//! time it runs: a module name never used, a reference that no longer
//! matches, or an outside key that its section does not write, fails it. A
//! citation that no reference follows is only reported, so a new citation in
//! the chapter needs a reader of the report (see References).
//!
//! # Names
//!
//! A name is compared by a key:
//!
//! | Named as | Key |
//! |---|---|
//! | a type, `Topic<T, K>` | `Topic` |
//! | a prelude function, `len(xs)` | `len` |
//! | a function on a receiver, `xs.len()` | `len` (§4.6: the same function) |
//! | a member of a value, `req.path` | `.path` |
//! | a module's function, `math.exp(x)` | `math.exp` |
//! | a module's member, `mail.sent` | `mail.sent` |
//! | a type's function, `Password.hash(s)` | `Password.hash` |
//!
//! Module functions keep their module, so `http.get` and `m.get` stay two
//! names; dropping the module would let one hide the absence of the other.
//! A member is read without a call (SFI-67). Its key has a leading dot, so
//! that it is counted apart from the function of the same name: `headers` is
//! a function of a request and `.headers` a member of a test response, and
//! the library needs both. A module's member needs no dot, because no
//! function of the module can have its name.
//! Receivers are dropped from the key, so the key of a prelude function is
//! the name a program calls it by; the receivers are counted instead (see
//! Overloads).
//!
//! The chapter writes a module's function and a receiver's method alike
//! (`q.f(a)`), and lists no modules, so which qualifiers are modules is an
//! input of the lint: the caller passes the module names. Any other
//! lower-case qualifier is a receiver; an upper-case one is a type. A module
//! name that neither the chapter nor a section it cites uses is reported, so
//! the list cannot go stale silently.
//!
//! On the manifest's side, an entry of a prelude part is keyed by its name
//! (`len`, `Password.hash`, `Topic`), with a leading dot if it has the mark
//! `member`, and a function of `module std.math`, marked or not, by `math.`
//! and its name. So only a `member` entry meets a member key. Types and the
//! functions of a type are declared only
//! in prelude parts (the parser refuses them in a module), as §26 writes
//! every type and every type's function without a module.
//!
//! # What the chapter names
//!
//! The lint reads the chapter from its first `###` heading to its end (the
//! text before the first section states conventions), skipping headings and
//! fenced code blocks. It reads code spans (text between single backticks
//! on one line) and Markdown tables, and takes:
//!
//! 1. **Types**: in a table whose first header cell is `Type`, every code
//!    span of the first column names a type, by its leading upper-case name.
//! 2. **Errors**: in a table cell or a sentence, the code spans that hold
//!    only an upper-case name and follow the word `throw` or `throws` (any
//!    case) before the sentence ends at `.` or `;`, name error types.
//! 3. **Functions, called**: a name or a dotted path, outside string
//!    literals, followed at once by `(`, or by one space and `{`, is a
//!    function, when it stands in a code span of the first column of a table
//!    whose first header cell is `Function`, or in a code span outside
//!    tables. Calls in other columns (results that mention `f(x)`) do not
//!    count.
//! 4. **Functions and members, by name**: in the first column of a
//!    `Function` table, a code span that is a bare name or dotted path names
//!    a function, unless its qualifier is a receiver: `d.year` names the
//!    member `.year`.
//! 5. **Functions, listed**: in a sentence where the word `functions` comes
//!    before a colon, the bare names and paths in code spans after the colon
//!    name functions, unless a path's qualifier is a receiver: such a path
//!    names a member, as in rule 4.
//! 6. **Modules**: where rule 4 or 5 would take a bare name that is a module
//!    name, the name stands for the module (§26.15 lists `request` among the
//!    test functions, meaning the module of the test client), not for a
//!    function, and counts as a use of the module.
//!
//! Tables with another first header cell are not read; their header is
//! reported. Upper-case code spans that none of these rules takes (other
//! than single letters, which the chapter uses for type variables) are
//! reported too, so that nothing the chapter names is dropped unseen.
//!
//! # Overloads
//!
//! One key can stand for several functions: `len` is called on a list, a
//! map, a `str` and `bytes`. The lint therefore records, for every key, its
//! **occurrences** ([`ChapterSurface::occurrences`]): the subsection that
//! names it (for a name a reference takes in, the citing subsection, so
//! that a name the chapter writes and the cited section repeats counts
//! once); for a function called on a receiver variable, or a member read
//! from one, the variable (`xs` in `xs.len()`); and for a function of the
//! prelude named without a receiver in the first column of a table, the
//! table row ([`Row`]). A key **needs** ([`ChapterSurface::required`]) one
//! manifest entry for each distinct (subsection, receiver), plus, if some
//! occurrence has no receiver, as many as the rows that the one table giving
//! it most rows gives it, and at least one. So `len` needs four, `take`
//! three (`xs.take` in one subsection, `s.take` in two, a `str` and a
//! stream), `redirect` two (two rows of one table, to a `Path` and to a
//! `Url`), `text` five (`b.text`, `j.text`, `r.text` of a test response and
//! two rows of one table), and a type, a module's function or a type's
//! function one, however many places name it. Rows of different tables are
//! not added up: a name the chapter writes in its own table and a cited
//! table repeats is one function. What the outside rows ask for is added on
//! top (see Outside rows). A key is missing while the manifest has fewer
//! entries with it than it needs, so a missing overload stays in the gap
//! list.
//!
//! The count is a lower bound. It cannot tell which entry answers which
//! occurrence, so an entry for a type §26 does not ask for can stand in for
//! one it does; overloads stated in prose ("for `decimal` and `float`"), in
//! one row, or in rows of two tables count once. No later stage compares
//! the manifest with §26 (`ryo-sema` checks the manifest's signatures, not
//! §26's), so these remain for the reviewer of the task that writes the
//! entries, row by row.
//!
//! [`Lint::gaps_within`] looks at some subsections and outside rows only,
//! such as those one task writes: it gives each key whose entries are fewer
//! than the occurrences inside them need.
//! `s.take` of the stream subsection does not count against the text
//! subsection, so a task is not held to subsections it does not write.
//!
//! # References
//!
//! The chapter takes some names in by citing the section that defines them
//! (the errors of §9.2, the updating methods of Annex B.1). A [`Reference`]
//! names the citing subsection (`26.1`), the cited section (`9.2`, or `B.1`
//! for an annex) and where in it the names stand ([`Reading`]):
//!
//! - [`Reading::Table`] with a header word: the first column of every table
//!   of the cited section whose first header cell is that word. A code span
//!   that holds only an upper-case name names a type, unless it is a single
//!   letter (a type variable), which names nothing; any other span names
//!   functions and members by rules 3, 4 and 6.
//! - [`Reading::Prose`]: the calls in code spans outside tables (rule 3).
//!
//! Rules 2 and 5 are not applied in a cited section, and nothing in one is
//! reported as an upper-case name or an unread table. The keys a reference
//! finds, less those it leaves out ([`Reference::left_out`]), join the
//! chapter's names.
//!
//! A reference fails the lint ([`ChapterSurface::reference_faults`]) when
//! the chapter has no subsection with its number, the subsection does not
//! cite its section, the specification has no such section, its reading
//! finds nothing, or a key it leaves out is not found. Every citation of the
//! chapter that no reference follows is reported for review
//! ([`ChapterSurface::citations_not_followed`]), so a new reference in the
//! chapter shows up there.
//!
//! # Outside rows
//!
//! The chapter is not the whole library: other sections define names that it
//! neither gives nor cites (SFI-69). An [`Outside`] row lists the keys of
//! one such place. Its **label** is the number of the section (`11.7`), or
//! of one item of the section's numbered list (`29.6(4)`), and the labels
//! stand wherever a subsection's number can: in [`Occurrence::section`],
//! [`Lint::gaps_within`] and the report's gaps by subsection, after the
//! subsections. Each key ([`OutsideKey`]) is given in the form its place
//! writes it ([`Written`]), and is one of two kinds:
//!
//! - **new**: it needs an entry of its own, also where the chapter has the
//!   name. `bearer` needs two entries, one for §26.9 and one for §23.2;
//! - **the same as** a key of the chapter ([`OutsideKey::same_as`]): it
//!   adds no needed entry. A row's own gaps still show it, since the entry
//!   the chapter needs is the row's entry too.
//!
//! What a row asks for never counts in a subsection's gaps.
//!
//! A row fails the lint, as a reference does, when the specification has no
//! such place, when a code span there does not write one of its keys, or
//! when a key said to be the same as one of a subsection is not given by
//! that subsection.
//!
//! Names that come from constructs of the language are never entries and
//! have no row; [`SPEC_OUTSIDE`] lists them.
//!
//! # Checks
//!
//! Two checks look at the entries written. Neither says anything about an
//! entry that is absent, which is a gap already, so an empty library passes
//! both. A failure is a [`Finding`].
//!
//! - **Updating functions** ([`Finding::Updating`]). The key of every entry
//!   whose receiver is written with `var` is a `Call` row of Annex B.1; and
//!   a key of Annex B.1 that is not missing has as many such entries as
//!   rows. A surface that no reference took Annex B.1 into
//!   ([`ChapterSurface::updating`]) has nothing to compare with, and the
//!   check is not made.
//! - **Test marks** ([`Finding::TestMarks`]). The marks a key needs are the
//!   entries it needs when only its occurrences in [`SPEC_TEST_PLACES`] are
//!   counted. A key that is not missing has at least that many entries
//!   marked `test`, and a key with no such occurrence has none. The check
//!   is by key and by count, because one key can have entries of both kinds:
//!   `text`, `send` and `close` do. It looks at functions and members only,
//!   since a type entry carries no mark. [`SPEC_NOT_TEST_ONLY`] is the one
//!   exception: it needs no mark and may have none. A surface that has
//!   [`SPEC_TEST_LIST`] and does not find that name in it fails as a
//!   reference does.
//!
//! The names with a fixed meaning (§4.7) are refused by the parser, so no
//! manifest that reaches the lint has one (SFI-78). [`Lint`] sees no text of
//! §4.7; a test of its own calls [`check_fixed_names`], which compares
//! [`SPEC_FIXED_NAMES`] with the specification.
//!
//! # Rejected alternatives
//!
//! - **A list of the names the chapter takes in by reference.** It would
//!   not change when the cited section does; reading the section does, and
//!   the faults above catch a reading that no longer matches.
//! - **Following every citation.** The chapter also cites sections for
//!   background, and whole chapters (§12 to §20) whose code spans name
//!   program examples, not library functions; their names would pass as the
//!   library's. Each reference is a reviewed decision, and the citations not
//!   followed are listed.
//! - **Reading the outside sections by the chapter's rules.** Their code
//!   spans name examples, parameters and results beside the library's names,
//!   and no rule tells them apart; a row names its keys, and the check
//!   against the text catches a key that is renamed or removed there. It
//!   does not see a name added there, which stays with the reviewer.
//! - **Keys with signatures or receiver types.** The chapter writes a
//!   receiver as a variable (`xs.len()`), and its type, if at all, in prose
//!   ("`xs` is a `[T]`"), so neither can be read reliably; counting
//!   occurrences needs neither.
//! - **Matching each entry to an occurrence by its first parameter's name**
//!   (an entry `len(xs: [T])` answers `xs.len()`). It would attribute every
//!   entry exactly, but it binds the manifest's parameter names to the
//!   chapter's variable letters, breaks where the receiver is a name with a
//!   fixed meaning (`req`, §4.7), and still cannot separate `s.take` on a
//!   `str` from `s.take` on a stream. The count catches the same missing
//!   overloads without a naming rule.
//! - **One gap file per subsection.** A key can be named in several
//!   subsections; per-subsection files would list it in each, and filling
//!   it would edit files of subsections a task does not write.
//!   [`Lint::gaps_within`] gives the per-subsection view instead.

mod extract;
mod reading;

pub use reading::{
    SPEC_FIXED_NAMES, SPEC_MODULES, SPEC_NOT_TEST_ONLY, SPEC_OUTSIDE, SPEC_REFERENCES,
    SPEC_TEST_LIST, SPEC_TEST_PLACES, SPEC_UPDATING,
};

use extract::{Extractor, citations, heading_number, starts_numbered_item};
use ryo_sig::{Entry, Function, Library, Mark, Namespace};
use std::collections::{BTreeMap, BTreeSet};
use std::fmt::{self, Write as _};

/// The chapter of `spec` whose heading starts with `## <number>.`: from that
/// line up to the next line that starts with `## `, or the end. Lines inside
/// fenced code blocks are not headings. `None` if there is no such chapter.
#[must_use]
pub fn chapter<'s>(spec: &'s str, number: &str) -> Option<&'s str> {
    let heading = format!("## {number}.");
    block(
        spec,
        |line| line.starts_with(&heading),
        |line| line.starts_with("## "),
    )
}

/// The section of `spec` whose heading is `### <id>` followed by a space or
/// the end of the line, such as `### 9.2 Errors` for `9.2` or
/// `### B.1 Updating methods` for `B.1`: from that line up to the next line
/// that starts with `### ` or `## `, or the end. Lines inside fenced code
/// blocks are not headings. `None` if there is no such section.
///
/// It also finds a subsection in a chapter's text.
#[must_use]
pub fn section<'s>(spec: &'s str, id: &str) -> Option<&'s str> {
    let heading = format!("### {id}");
    block(
        spec,
        |line| {
            line.strip_prefix(&heading)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(' '))
        },
        |line| line.starts_with("### ") || line.starts_with("## "),
    )
}

/// The text of `spec` that the outside label `label` names: a section
/// (`11.7`), or one item of the section's numbered list (`29.6(4)`), from
/// its number up to the next item of that list, or the end. `None` if there
/// is no such place.
fn outside_text<'s>(spec: &'s str, label: &str) -> Option<&'s str> {
    let Some((id, number)) = label.strip_suffix(')').and_then(|l| l.split_once('(')) else {
        return section(spec, label);
    };
    let first = format!("{number}. ");
    block(
        section(spec, id)?,
        |line| line.starts_with(&first),
        starts_numbered_item,
    )
}

/// The text from the first line, outside fenced code, for which `starts`
/// holds, up to the next such line for which `ends` holds, or the end.
fn block(spec: &str, starts: impl Fn(&str) -> bool, ends: impl Fn(&str) -> bool) -> Option<&str> {
    let mut in_fence = false;
    let mut start = None;
    let mut offset = 0usize;
    for line in spec.split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        if content.trim_start().starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence {
            if start.is_none() && starts(content) {
                start = Some(offset);
            } else if start.is_some() && ends(content) {
                return start.map(|s| &spec[s..offset]);
            }
        }
        offset += line.len();
    }
    start.map(|s| &spec[s..])
}

/// A section that the chapter takes names from by citing it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reference {
    /// The number of the chapter's subsection that cites the section, such
    /// as `26.1`.
    pub from: &'static str,
    /// The cited section's number: `9.2`, or `B.1` for a section of an
    /// annex. The subsection cites it as `§9.2` or `Annex B.1`.
    pub section: &'static str,
    /// Where in the cited section the names stand.
    pub reading: Reading,
    /// Keys the reading finds that the citation does not take in. Each must
    /// be found, so the list cannot go stale.
    pub left_out: &'static [&'static str],
}

impl Reference {
    /// A reference that leaves nothing out.
    #[must_use]
    pub const fn new(from: &'static str, section: &'static str, reading: Reading) -> Reference {
        Reference {
            from,
            section,
            reading,
            left_out: &[],
        }
    }

    /// The reference, leaving out `keys`.
    #[must_use]
    pub const fn leaving_out(self, keys: &'static [&'static str]) -> Reference {
        Reference {
            left_out: keys,
            ..self
        }
    }

    /// The citation as the chapter writes it: `§9.2`, or `Annex B.1`.
    #[must_use]
    pub fn citation(&self) -> String {
        if self.section.starts_with(|c: char| c.is_ascii_digit()) {
            format!("§{}", self.section)
        } else {
            format!("Annex {}", self.section)
        }
    }

    /// The reference's label in reports: `§26.1 -> §9.2`.
    #[must_use]
    pub fn label(&self) -> String {
        format!("§{} -> {}", self.from, self.citation())
    }
}

/// Where in a cited section the names a [`Reference`] takes in stand.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Reading {
    /// The first column of every table whose first header cell is this word
    /// (`Error`, `Function`, `Member`, ...).
    Table(&'static str),
    /// The calls in code spans outside tables.
    Prose,
}

/// A place outside the chapter that defines names of the library, with
/// their keys (see "Outside rows" in the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outside {
    /// The place: a section's number (`11.7`), or an item of its numbered
    /// list (`29.6(4)`).
    pub label: &'static str,
    /// The keys the place gives.
    pub keys: &'static [OutsideKey],
}

impl Outside {
    /// The row of the place `label`.
    #[must_use]
    pub const fn new(label: &'static str, keys: &'static [OutsideKey]) -> Outside {
        Outside { label, keys }
    }
}

/// One key of an [`Outside`] row.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct OutsideKey {
    /// How the place writes the name.
    pub written: Written,
    /// The subsection of the chapter that gives the same function or
    /// member; `None` if the key needs an entry of its own.
    pub same_as: Option<&'static str>,
}

impl OutsideKey {
    /// A new key, written in the form `written`.
    const fn new(written: Written) -> OutsideKey {
        OutsideKey {
            written,
            same_as: None,
        }
    }

    /// A function, written as a call: `a.get`, `db.open`, `env`.
    #[must_use]
    pub const fn call(path: &'static str) -> OutsideKey {
        OutsideKey::new(Written::Call(path))
    }

    /// A type, a value's member or a module's member, written alone:
    /// `TestSocket`, `s.status`, `mail.sent`.
    #[must_use]
    pub const fn name(path: &'static str) -> OutsideKey {
        OutsideKey::new(Written::Name(path))
    }

    /// A member, written as a field with its type: `size`.
    #[must_use]
    pub const fn field(name: &'static str) -> OutsideKey {
        OutsideKey::new(Written::Field(name))
    }

    /// A function used as a component: `Json`.
    #[must_use]
    pub const fn component(name: &'static str) -> OutsideKey {
        OutsideKey::new(Written::Component(name))
    }

    /// The key, being the function or member that the chapter's subsection
    /// `subsection` gives already.
    #[must_use]
    pub const fn same_as(self, subsection: &'static str) -> OutsideKey {
        OutsideKey {
            same_as: Some(subsection),
            ..self
        }
    }
}

/// How the place of an [`Outside`] row writes a name. The form gives the
/// key, and it is what the lint looks for in the place's code spans.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Written {
    /// A call of this name or path: `a.get(...)`.
    Call(&'static str),
    /// A code span that holds only this name or path.
    Name(&'static str),
    /// A code span that starts with this name and a colon: `size: ...`.
    Field(&'static str),
    /// A code span that starts with a tag of this name: `<Json ...`.
    Component(&'static str),
}

impl fmt::Display for Written {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Written::Call(path) => write!(f, "{path}()"),
            Written::Name(name) => f.write_str(name),
            Written::Field(name) => write!(f, "{name}:"),
            Written::Component(name) => write!(f, "<{name}>"),
        }
    }
}

/// Where an [`Occurrence`] comes from, which decides how it counts (see
/// "Outside rows" in the module documentation).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Origin {
    /// The chapter, or a section it takes names from.
    Chapter,
    /// A new key of an outside row: it needs an entry of its own.
    New,
    /// A key of an outside row that is the same as one of the chapter's.
    SameAs,
}

/// One place that names a function, a member or a type: the subsection or
/// the outside row; for a function called on a receiver variable, or a
/// member read from one, the variable; and for a prelude function written
/// without one in a table's first column, the table row.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Occurrence {
    /// The number of the chapter's subsection that names it, such as `26.2`;
    /// for a name a reference takes in, the citing subsection
    /// ([`Reference::from`]); for a key of an outside row, the row's label
    /// ([`Outside::label`]).
    pub section: String,
    /// The variable a function is called on or a member is read from, `xs`
    /// in `xs.len()`; `None` for a type, a module's or a type's function, a
    /// member written as a field, and a function called or listed without a
    /// receiver.
    pub receiver: Option<String>,
    /// For a function of the prelude named without a receiver in the first
    /// column of a table (the chapter's `Function` tables, or a table a
    /// reference reads), that table row; `None` for every other place.
    pub row: Option<Row>,
    /// Whether the chapter or an outside row names it.
    pub origin: Origin,
}

impl Occurrence {
    /// The occurrence as reports write it: `§26.2 xs`; for a row,
    /// `§26.3 table 1 row 2`, or `§26.9 (§13.2 table 1 row 4)` for a row of
    /// a cited section; `§26.2` for any other place.
    #[must_use]
    pub fn label(&self) -> String {
        match (&self.receiver, &self.row) {
            (Some(r), _) => format!("§{} {r}", self.section),
            (None, Some(row)) if row.source == self.section => {
                format!("§{} table {} row {}", self.section, row.table, row.row)
            }
            (None, Some(row)) => format!(
                "§{} (§{} table {} row {})",
                self.section, row.source, row.table, row.row
            ),
            (None, None) => format!("§{}", self.section),
        }
    }
}

/// A body row of a table the lint read.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Row {
    /// The section whose text holds the table: a subsection of the chapter
    /// (`26.3`), or the section a reference reads (`13.2`).
    pub source: String,
    /// The table's place among the tables of that section, from 1.
    pub table: u32,
    /// The row's place among the table's body rows, from 1.
    pub row: u32,
}

/// The functions, members and types a chapter and the outside rows name,
/// with what the lint saw but did not count.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ChapterSurface {
    /// The functions' keys, from the chapter, the references it follows and
    /// the outside rows. A module's member (`mail.sent`) is among them.
    pub functions: BTreeSet<String>,
    /// The keys of the members of values, each with its leading dot, from
    /// the same places.
    pub members: BTreeSet<String>,
    /// The types' keys (the standard types and the errors named), from the
    /// same places.
    pub types: BTreeSet<String>,
    /// For every key of [`functions`](Self::functions),
    /// [`members`](Self::members) and [`types`](Self::types), the places
    /// that name it (see "Overloads" in the module documentation).
    pub occurrences: BTreeMap<String, BTreeSet<Occurrence>>,
    /// For each reference followed, by its label (`§26.1 -> §9.2`), the keys
    /// it took in.
    pub references: BTreeMap<String, BTreeSet<String>>,
    /// For each outside row, by its label, the keys it gives.
    pub outside: BTreeMap<String, BTreeSet<String>>,
    /// For each function of Annex B.1, by its key, how many rows of the
    /// annex have it; `None` if no reference took the annex in.
    pub updating: Option<BTreeMap<String, usize>>,
    /// Why a reference could not be followed, or an outside row or a
    /// constant of the lint does not match the specification, one message
    /// each; any fails the lint.
    pub reference_faults: BTreeSet<String>,
    /// The chapter's citations that no reference follows, labelled by the
    /// citing subsection (`§26.1 -> §11.7`; `§26 -> ...` before the first
    /// subsection). Reported, not counted.
    pub citations_not_followed: BTreeSet<String>,
    /// Upper-case names in the chapter's code spans that no rule takes as a
    /// type.
    pub other_type_like: BTreeSet<String>,
    /// Lower-case qualifiers read as receivers.
    pub receivers: BTreeSet<String>,
    /// The module names given that qualify some name, or stand alone where
    /// rule 4 or 5 applies.
    pub modules_used: BTreeSet<String>,
    /// The module names given that are never used.
    pub unused_modules: BTreeSet<String>,
    /// The first header cell of every table of the chapter not read.
    pub unread_tables: BTreeSet<String>,
}

impl ChapterSurface {
    /// Every key: functions, members and types.
    #[must_use]
    pub fn names(&self) -> BTreeSet<String> {
        [&self.functions, &self.members, &self.types]
            .into_iter()
            .flatten()
            .cloned()
            .collect()
    }

    /// For every key, how many manifest entries it needs: one for each
    /// receiver it has in each subsection, and, if some place names it
    /// without a receiver, as many as the rows of the one table that gives
    /// it most rows, and at least one (see "Overloads" in the module
    /// documentation); and on top of these, what each outside row needs.
    /// Every key needs at least one.
    #[must_use]
    pub fn required(&self) -> BTreeMap<String, usize> {
        self.names()
            .into_iter()
            .map(|key| {
                let n = self
                    .occurrences
                    .get(&key)
                    .map_or(0, |o| required_count(o, None));
                (key, n.max(1))
            })
            .collect()
    }

    /// As [`required`](Self::required), counting only the occurrences in
    /// the subsections and outside rows `sections` (such as `["26.1",
    /// "11.7"]`); a key with no occurrence there is left out.
    #[must_use]
    pub fn required_within(&self, sections: &[&str]) -> BTreeMap<String, usize> {
        self.occurrences
            .iter()
            .filter_map(|(key, o)| {
                let n = required_count(o, Some(sections));
                (n > 0).then(|| (key.clone(), n))
            })
            .collect()
    }

    /// The subsections with an occurrence, in numeric order (`26.2` before
    /// `26.10`), and after them the outside rows with one, likewise.
    #[must_use]
    pub fn sections(&self) -> Vec<String> {
        let places: BTreeSet<(bool, Vec<u64>, &str)> = self
            .occurrences
            .values()
            .flatten()
            .map(place_order)
            .collect();
        places
            .into_iter()
            .map(|(_, _, section)| section.to_owned())
            .collect()
    }
}

/// By table (its section and its place there), the rows that name a key.
type TableRows<'a> = BTreeMap<(&'a str, u32), BTreeSet<u32>>;

/// The entries `occurrences` need, counting only those in `within` if
/// given: each distinct (subsection or outside row, receiver); and for the
/// occurrences without a receiver, once for the chapter and once for each
/// outside row, the most rows any one table gives the key, or one if no
/// table row names it. An occurrence that is the same as one of the chapter
/// adds nothing to these, and asks for one entry where it stands alone.
fn required_count(occurrences: &BTreeSet<Occurrence>, within: Option<&[&str]>) -> usize {
    let mut receivers: BTreeSet<(&str, &str)> = BTreeSet::new();
    // By place (the chapter as a whole, or an outside row), the rows that
    // name the key without a receiver.
    let mut without: BTreeMap<Option<&str>, TableRows<'_>> = BTreeMap::new();
    let mut same = false;
    for o in occurrences {
        if within.is_some_and(|w| !w.contains(&o.section.as_str())) {
            continue;
        }
        let place = match o.origin {
            Origin::Chapter => None,
            Origin::New => Some(o.section.as_str()),
            Origin::SameAs => {
                same = true;
                continue;
            }
        };
        if let Some(r) = &o.receiver {
            receivers.insert((&o.section, r));
            continue;
        }
        let rows = without.entry(place).or_default();
        if let Some(row) = &o.row {
            rows.entry((&row.source, row.table))
                .or_default()
                .insert(row.row);
        }
    }
    let unqualified: usize = without
        .values()
        .map(|tables| tables.values().map(BTreeSet::len).max().unwrap_or(1))
        .sum();
    (receivers.len() + unqualified).max(usize::from(same))
}

/// The order of an occurrence's place: the subsections by number (`26.2`
/// before `26.10`), then the outside rows by number (`29.6(3)` before
/// `29.6(4)`).
fn place_order(o: &Occurrence) -> (bool, Vec<u64>, &str) {
    let numbers = o
        .section
        .split(['.', '('])
        .map(|part| part.trim_end_matches(')').parse().unwrap_or(u64::MAX))
        .collect();
    (o.origin != Origin::Chapter, numbers, &o.section)
}

/// Reads the functions, members and types `chapter`'s own text names (see
/// the module documentation for the rules), following no reference.
/// `modules` are the qualifiers that are modules of the library.
#[must_use]
pub fn extract(chapter: &str, modules: &[&str]) -> ChapterSurface {
    let mut x = Extractor::new(modules);
    x.chapter(chapter);
    x.finish()
}

/// Reads chapter 26 of the whole specification `spec`, as [`extract`] does,
/// follows `references` into the sections they cite, and adds the keys of
/// the rows `outside` (see the module documentation). `None` if `spec` has
/// no chapter 26.
#[must_use]
pub fn extract_spec(
    spec: &str,
    modules: &[&str],
    references: &[Reference],
    outside: &[Outside],
) -> Option<ChapterSurface> {
    let chapter_text = chapter(spec, "26")?;
    let mut x = Extractor::new(modules);
    x.chapter(chapter_text);
    let mut followed = BTreeSet::new();
    for r in references {
        let label = r.label();
        followed.insert(label.clone());
        let citation = r.citation();
        let Some(citing) = section(chapter_text, r.from) else {
            x.out
                .reference_faults
                .insert(format!("{label}: the chapter has no §{}", r.from));
            continue;
        };
        if !citations(citing).contains(&citation) {
            x.out
                .reference_faults
                .insert(format!("{label}: §{} does not cite {citation}", r.from));
            continue;
        }
        let Some(cited) = section(spec, r.section) else {
            x.out
                .reference_faults
                .insert(format!("{label}: the specification has no {citation}"));
            continue;
        };
        let found = x.cited(cited, r.section, r.reading);
        if let Reading::Table(header) = r.reading
            && !found.table
        {
            x.out.reference_faults.insert(format!(
                "{label}: {citation} has no table whose first header cell is `{header}`"
            ));
            continue;
        }
        let names = x.take_in(r.from, &found, r.left_out);
        for key in r.left_out {
            if !found.functions.contains_key(*key) && !found.types.contains(*key) {
                x.out.reference_faults.insert(format!(
                    "{label}: `{key}` is left out, but {citation} does not give it"
                ));
            }
        }
        if names.is_empty() {
            x.out
                .reference_faults
                .insert(format!("{label}: {citation} gives no name"));
        }
        if r.section == SPEC_UPDATING {
            x.out.updating = Some(found.rows());
        }
        x.out.references.insert(label, names);
    }
    for row in outside {
        x.outside(spec, row);
    }
    for (number, text) in subsections(chapter_text) {
        for citation in citations(text) {
            let label = format!("§{number} -> {citation}");
            if !followed.contains(&label) {
                x.out.citations_not_followed.insert(label);
            }
        }
    }
    Some(x.finish())
}

/// The chapter's text cut at its `###` headings: (`26` and the text before
/// the first, then each subsection's number and text).
fn subsections(chapter_text: &str) -> Vec<(String, &str)> {
    let mut out = Vec::new();
    let mut number = chapter_text
        .strip_prefix("## ")
        .and_then(|h| h.split('.').next())
        .unwrap_or("")
        .to_owned();
    let mut start = 0usize;
    let mut offset = 0usize;
    let mut in_fence = false;
    for line in chapter_text.split_inclusive('\n') {
        if line.trim_start().starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence && line.starts_with("### ") {
            out.push((number, &chapter_text[start..offset]));
            number = heading_number(line.trim_end()).to_owned();
            start = offset;
        }
        offset += line.len();
    }
    out.push((number, &chapter_text[start..]));
    out
}

/// The keys of every entry of the library (see the module documentation).
#[must_use]
pub fn manifest_names(library: &Library<'_>) -> BTreeSet<String> {
    manifest_counts(library).into_keys().collect()
}

/// For every key of the library's entries, how many entries have it (see
/// the module documentation).
#[must_use]
pub fn manifest_counts(library: &Library<'_>) -> BTreeMap<String, usize> {
    tallies(library)
        .into_iter()
        .map(|(key, tally)| (key, tally.entries))
        .collect()
}

/// What the entries of one key come to.
#[derive(Debug, Clone, Copy, Default)]
struct Tally {
    /// The entries.
    entries: usize,
    /// The entries whose receiver is written with `var`.
    updating: usize,
    /// The entries marked `test`.
    test_marked: usize,
}

fn tallies(library: &Library<'_>) -> BTreeMap<String, Tally> {
    let mut out: BTreeMap<String, Tally> = BTreeMap::new();
    for module in library.modules() {
        for entry in module.entries() {
            match entry {
                Entry::Type(t) => out.entry(t.name().to_owned()).or_default().entries += 1,
                Entry::Function(f) => {
                    let tally = out.entry(function_key(module.namespace(), f)).or_default();
                    tally.entries += 1;
                    tally.updating += usize::from(f.updates_receiver());
                    tally.test_marked += usize::from(f.marks().contains(Mark::Test));
                }
            }
        }
    }
    out
}

/// The key of a function entry of `namespace`.
fn function_key(namespace: Namespace<'_>, f: &Function<'_>) -> String {
    match (f.owner(), namespace) {
        (Some(_), _) => f.full_name().to_owned(),
        (None, Namespace::Prelude { .. }) if f.marks().contains(Mark::Member) => {
            format!(".{}", f.name())
        }
        (None, Namespace::Prelude { .. }) => f.name().to_owned(),
        (None, Namespace::Module { path }) => {
            let module_name = path.strip_prefix("std.").unwrap_or(path);
            format!("{module_name}.{}", f.name())
        }
    }
}

/// An entry, or the entries of one key, that the lint's checks refuse (see
/// "Checks" in the module documentation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Finding {
    /// The entries whose receiver is written with `var` are not those of
    /// Annex B.1.
    Updating {
        /// The key.
        key: String,
        /// Its entries whose receiver is written with `var`.
        entries: usize,
        /// Its rows in Annex B.1.
        rows: usize,
    },
    /// The entries marked `test` are not those of [`SPEC_TEST_PLACES`].
    TestMarks {
        /// The key.
        key: String,
        /// Its entries marked `test`.
        marked: usize,
        /// The marked entries it needs; if none, it may have none.
        needed: usize,
    },
}

impl fmt::Display for Finding {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Finding::Updating { key, entries, rows } => write!(
                f,
                "Updating: `{key}` has {}, and Annex {SPEC_UPDATING} has {} for it",
                counted(*entries, "`var` entry", "`var` entries"),
                counted(*rows, "row", "rows"),
            ),
            Finding::TestMarks {
                key,
                marked,
                needed: 0,
            } => write!(
                f,
                "TestMarks: `{key}` has {} marked `test`, and may have none",
                counted(*marked, "entry", "entries"),
            ),
            Finding::TestMarks {
                key,
                marked,
                needed,
            } => write!(
                f,
                "TestMarks: `{key}` has {} marked `test`, and needs {needed}",
                counted(*marked, "entry", "entries"),
            ),
        }
    }
}

/// `1 row`, `2 rows`.
fn counted(n: usize, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

/// The two checks of the entries written, over keys in order; `missing` are
/// the keys the lint reports as missing.
fn findings(
    surface: &ChapterSurface,
    tallies: &BTreeMap<String, Tally>,
    missing: &[String],
) -> Vec<Finding> {
    let is_missing = |key: &String| missing.contains(key);
    let of = |key: &String| tallies.get(key).copied().unwrap_or_default();
    let mut out = Vec::new();
    if let Some(updating) = &surface.updating {
        let keys: BTreeSet<&String> = updating.keys().chain(tallies.keys()).collect();
        for key in keys {
            let rows = updating.get(key).copied().unwrap_or(0);
            let entries = of(key).updating;
            let wrong = if rows == 0 {
                entries > 0
            } else {
                !is_missing(key) && entries != rows
            };
            if wrong {
                out.push(Finding::Updating {
                    key: key.clone(),
                    entries,
                    rows,
                });
            }
        }
    }
    let mut needs = surface.required_within(SPEC_TEST_PLACES);
    needs.retain(|key, _| !surface.types.contains(key) && key != SPEC_NOT_TEST_ONLY);
    let keys: BTreeSet<&String> = needs.keys().chain(tallies.keys()).collect();
    for key in keys {
        let needed = needs.get(key).copied().unwrap_or(0);
        let marked = of(key).test_marked;
        let wrong = if needed == 0 {
            marked > 0
        } else {
            !is_missing(key) && marked < needed
        };
        if wrong {
            out.push(Finding::TestMarks {
                key: key.clone(),
                marked,
                needed,
            });
        }
    }
    out
}

/// Checks that the names with a fixed meaning that the specification `spec`
/// lists, in the first column of the `Name` table of §4.7, are those of
/// [`SPEC_FIXED_NAMES`].
///
/// # Errors
///
/// The names on one side only, or that there is no such section.
pub fn check_fixed_names(spec: &str) -> Result<(), String> {
    let text = section(spec, "4.7").ok_or("the specification has no §4.7")?;
    let listed = extract::first_column(text, "Name");
    let known: BTreeSet<String> = SPEC_FIXED_NAMES.iter().map(|n| (*n).to_owned()).collect();
    if listed == known {
        return Ok(());
    }
    let added: Vec<&String> = listed.difference(&known).collect();
    let gone: Vec<&String> = known.difference(&listed).collect();
    Err(format!(
        "§4.7 lists {added:?}, which the lint does not know, and lacks {gone:?}"
    ))
}

/// The two differences between the chapter's names and the manifest's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Gaps {
    /// Named by the chapter, with fewer entries in the manifest than the
    /// chapter needs (none, or fewer than its overloads); sorted.
    pub missing: Vec<String>,
    /// In the manifest, not named by the chapter; sorted.
    pub extra: Vec<String>,
}

/// Compares the entries the chapter needs for each key (from
/// [`ChapterSurface::required`] or [`ChapterSurface::required_within`])
/// with the entries the manifest has for each key (from
/// [`manifest_counts`]).
#[must_use]
pub fn gaps(required: &BTreeMap<String, usize>, manifest: &BTreeMap<String, usize>) -> Gaps {
    Gaps {
        missing: required
            .iter()
            .filter(|(key, n)| manifest.get(*key).copied().unwrap_or(0) < **n)
            .map(|(key, _)| key.clone())
            .collect(),
        extra: manifest
            .keys()
            .filter(|key| !required.contains_key(*key))
            .cloned()
            .collect(),
    }
}

/// What the ratchet rejects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Ratchet {
    /// Missing from the manifest and not in the gap file; sorted.
    pub new_gaps: Vec<String>,
    /// In the gap file but no longer missing: now in the manifest, or no
    /// longer named by the chapter; sorted.
    pub stale: Vec<String>,
    /// In the manifest but not named by the chapter; sorted.
    pub extra: Vec<String>,
}

impl Ratchet {
    /// Whether nothing is rejected.
    #[must_use]
    pub fn passes(&self) -> bool {
        self.new_gaps.is_empty() && self.stale.is_empty() && self.extra.is_empty()
    }
}

/// Checks the gaps against the names of the gap file.
#[must_use]
pub fn ratchet(gaps: &Gaps, expected: &BTreeSet<String>) -> Ratchet {
    let missing: BTreeSet<&String> = gaps.missing.iter().collect();
    Ratchet {
        new_gaps: gaps
            .missing
            .iter()
            .filter(|n| !expected.contains(*n))
            .cloned()
            .collect(),
        stale: expected
            .iter()
            .filter(|n| !missing.contains(n))
            .cloned()
            .collect(),
        extra: gaps.extra.clone(),
    }
}

/// Reads a gap file: keys sorted in byte order, so that the member keys,
/// with their leading dot, come first; one per line, each line ended by
/// `\n`, nothing else.
///
/// # Errors
///
/// The first line that breaks the format, as a message with its line number.
pub fn parse_gap_file(text: &str) -> Result<BTreeSet<String>, String> {
    let mut out = BTreeSet::new();
    let mut previous: Option<&str> = None;
    if !text.is_empty() && !text.ends_with('\n') {
        return Err("the gap file's last line has no line break".to_owned());
    }
    for (i, line) in text.lines().enumerate() {
        let n = i + 1;
        if line.is_empty() || line.trim() != line || line.contains(char::is_whitespace) {
            return Err(format!(
                "gap file line {n}: expected one name without white space"
            ));
        }
        if let Some(p) = previous
            && p >= line
        {
            return Err(format!(
                "gap file line {n}: `{line}` is not after `{p}` (sorted, no repeats)"
            ));
        }
        previous = Some(line);
        out.insert(line.to_owned());
    }
    Ok(out)
}

/// The text of a gap file holding `names` (any order; repeats are dropped).
#[must_use]
pub fn gap_file<'n>(names: impl IntoIterator<Item = &'n String>) -> String {
    let sorted: BTreeSet<&String> = names.into_iter().collect();
    let mut out = String::new();
    for n in sorted {
        out.push_str(n);
        out.push('\n');
    }
    out
}

/// One run of the lint.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lint {
    /// What the chapter names.
    pub surface: ChapterSurface,
    /// The manifest's keys, each with the number of entries that have it.
    pub manifest: BTreeMap<String, usize>,
    /// The differences both ways.
    pub gaps: Gaps,
    /// The ratchet's verdict against the gap file.
    pub ratchet: Ratchet,
    /// What the checks of the entries written refuse.
    pub findings: Vec<Finding>,
}

impl Lint {
    /// Compares `surface` (from [`extract`] or [`extract_spec`]) with the
    /// manifest of `library`, and the gaps with `expected_gaps`, the gap
    /// file's names.
    #[must_use]
    pub fn new(
        surface: ChapterSurface,
        library: &Library<'_>,
        expected_gaps: &BTreeSet<String>,
    ) -> Lint {
        let tallies = tallies(library);
        let manifest = manifest_counts(library);
        let gaps = gaps(&surface.required(), &manifest);
        let ratchet = ratchet(&gaps, expected_gaps);
        let findings = findings(&surface, &tallies, &gaps.missing);
        Lint {
            surface,
            manifest,
            gaps,
            ratchet,
            findings,
        }
    }

    /// Runs the lint on a chapter's own text, following no reference:
    /// `chapter` is the chapter's text, `modules` the qualifiers that are
    /// modules, `expected_gaps` the gap file's names.
    #[must_use]
    pub fn run(
        chapter: &str,
        modules: &[&str],
        library: &Library<'_>,
        expected_gaps: &BTreeSet<String>,
    ) -> Lint {
        Lint::new(extract(chapter, modules), library, expected_gaps)
    }

    /// The keys that the subsections and outside rows `sections` name and
    /// the manifest does not cover: those whose entries are fewer than the
    /// occurrences there need ([`ChapterSurface::required_within`]); sorted.
    /// Empty when the manifest is complete for those places, as far as names
    /// and counts can tell.
    #[must_use]
    pub fn gaps_within(&self, sections: &[&str]) -> Vec<String> {
        gaps(&self.surface.required_within(sections), &self.manifest).missing
    }

    /// Whether the ratchet passes, every module name given is used, every
    /// reference and outside row matched, and the checks refuse nothing.
    #[must_use]
    pub fn passes(&self) -> bool {
        self.ratchet.passes()
            && self.surface.unused_modules.is_empty()
            && self.surface.reference_faults.is_empty()
            && self.findings.is_empty()
    }

    /// The report: totals, the full gap list both ways, the references
    /// followed, the outside rows, what was not counted, what the checks
    /// refuse, and the ratchet's verdict, with the lines to delete from the
    /// gap file. Deterministic.
    #[must_use]
    pub fn report(&self) -> String {
        let s = &self.surface;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "library surface: the chapter names {} ({}, {}, {}); the manifest names {}",
            s.names().len(),
            counted(s.functions.len(), "function", "functions"),
            counted(s.members.len(), "member", "members"),
            counted(s.types.len(), "type", "types"),
            self.manifest.len()
        );
        list(
            &mut out,
            "named by the chapter, missing from the manifest",
            &self.gaps.missing,
        );
        list(
            &mut out,
            "in the manifest, not named by the chapter",
            &self.gaps.extra,
        );
        let required = s.required();
        let overloads: Vec<String> = required
            .iter()
            .filter(|(_, n)| **n > 1)
            .map(|(key, n)| {
                let mut occurrences: Vec<&Occurrence> =
                    s.occurrences.get(key).into_iter().flatten().collect();
                occurrences
                    .sort_by(|a, b| place_order(a).cmp(&place_order(b)).then_with(|| a.cmp(b)));
                let places: Vec<String> = occurrences.iter().map(|o| o.label()).collect();
                let have = self.manifest.get(key).copied().unwrap_or(0);
                format!("{key}: {have} of {n} ({})", places.join(", "))
            })
            .collect();
        list(
            &mut out,
            "keys that need more than one entry (entries in the manifest of entries needed)",
            &overloads,
        );
        let sections = s.sections();
        let _ = writeln!(out, "gaps by subsection: {}", sections.len());
        for section in &sections {
            let missing: BTreeSet<String> =
                self.gaps_within(&[section.as_str()]).into_iter().collect();
            line(&mut out, &format!("§{section}"), &missing);
        }
        let _ = writeln!(out, "references followed: {}", s.references.len());
        for (label, names) in &s.references {
            line(&mut out, label, names);
        }
        let faults: Vec<String> = s.reference_faults.iter().cloned().collect();
        list(&mut out, "reference faults", &faults);
        let _ = writeln!(out, "outside rows: {}", s.outside.len());
        for (label, names) in &s.outside {
            line(&mut out, &format!("§{label}"), names);
        }
        let _ = writeln!(out, "not counted, for review:");
        line(&mut out, "other upper-case names", &s.other_type_like);
        line(
            &mut out,
            "tables not read (first header cell)",
            &s.unread_tables,
        );
        line(
            &mut out,
            "citations not followed",
            &s.citations_not_followed,
        );
        line(&mut out, "qualifiers read as receivers", &s.receivers);
        line(&mut out, "qualifiers read as modules", &s.modules_used);
        line(&mut out, "module names never used", &s.unused_modules);
        let findings: Vec<String> = self.findings.iter().map(Finding::to_string).collect();
        list(&mut out, "refused by the checks", &findings);
        let r = &self.ratchet;
        let _ = writeln!(
            out,
            "ratchet: {} new gaps, {} stale gap-file entries, {} extra",
            r.new_gaps.len(),
            r.stale.len(),
            r.extra.len()
        );
        list(&mut out, "new gaps", &r.new_gaps);
        list(
            &mut out,
            "stale gap-file entries, lines to delete from the gap file",
            &r.stale,
        );
        out
    }
}

fn list(out: &mut String, title: &str, names: &[String]) {
    let _ = writeln!(out, "{title}: {}", names.len());
    for n in names {
        let _ = writeln!(out, "    {n}");
    }
}

fn line(out: &mut String, title: &str, names: &BTreeSet<String>) {
    let joined: Vec<&str> = names.iter().map(String::as_str).collect();
    let shown = if joined.is_empty() {
        "(none)".to_owned()
    } else {
        joined.join(", ")
    };
    let _ = writeln!(out, "    {title}: {shown}");
}
