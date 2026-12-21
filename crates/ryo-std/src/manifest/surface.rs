//! The library-surface lint: the names §26 gives against the manifest.
//!
//! The lint is the conformance check of the library's surface. It reads one
//! chapter of the specification (the one whose heading starts with `## 26.`),
//! takes every function and type the chapter names, takes every entry of the
//! manifest, and compares the two sets of names both ways. A tracked gap file
//! (sorted, one name per line) lists the chapter's names the manifest does
//! not have yet; the lint is a ratchet against it.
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
//! | a module's function, `math.exp(x)` | `math.exp` |
//! | a type's function, `Password.hash(s)` | `Password.hash` |
//!
//! Module functions keep their module, so `http.get` and `m.get` stay two
//! names; dropping the module would let one hide the absence of the other.
//! Receivers are dropped, so the key of a prelude function is the name a
//! program calls it by. Keys compare names, not signatures: `len` is present
//! once any prelude entry is named `len`, whatever its receiver's type.
//!
//! The chapter writes a module's function and a receiver's method alike
//! (`q.f(a)`), and lists no modules, so which qualifiers are modules is an
//! input of the lint: the caller passes the module names. Any other
//! lower-case qualifier is a receiver; an upper-case one is a type. A module
//! name that the chapter never uses is reported, so the list cannot go
//! stale silently.
//!
//! On the manifest's side, an entry of a prelude part is keyed by its name
//! (`len`, `Password.hash`); a function of `module std.math` by `math.` and
//! its name, unless it is a type's function; a type by its name, whatever
//! file declares it.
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
//! 4. **Functions, by name**: in the first column of a `Function` table, a
//!    code span that is a bare name or dotted path names a function, unless
//!    its qualifier is a receiver: `d.year` is a property and is reported,
//!    not counted.
//! 5. **Functions, listed**: in a sentence where the word `functions` comes
//!    before a colon, the bare names and paths in code spans after the colon
//!    name functions.
//!
//! Tables with another first header cell are not read; their header is
//! reported. Upper-case code spans that none of these rules takes (other
//! than single letters, which the chapter uses for type variables) are
//! reported too, so that nothing the chapter names is dropped unseen.

use super::library::Library;
use super::model::{Entry, Namespace};
use std::collections::BTreeSet;
use std::fmt::Write as _;

/// The chapter of `spec` whose heading starts with `## <number>.`: from that
/// line up to the next line that starts with `## `, or the end. Lines inside
/// fenced code blocks are not headings. `None` if there is no such chapter.
#[must_use]
pub fn chapter<'s>(spec: &'s str, number: &str) -> Option<&'s str> {
    let heading = format!("## {number}.");
    let mut in_fence = false;
    let mut start = None;
    let mut offset = 0usize;
    for line in spec.split_inclusive('\n') {
        let content = line.trim_end_matches(['\n', '\r']);
        if content.trim_start().starts_with("```") {
            in_fence = !in_fence;
        } else if !in_fence {
            if start.is_none() && content.starts_with(&heading) {
                start = Some(offset);
            } else if start.is_some() && content.starts_with("## ") {
                return start.map(|s| &spec[s..offset]);
            }
        }
        offset += line.len();
    }
    start.map(|s| &spec[s..])
}

/// The functions and types a chapter names, with what the lint saw but did
/// not count.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct ChapterSurface {
    /// The functions' keys.
    pub functions: BTreeSet<String>,
    /// The types' keys (the standard types and the errors named).
    pub types: BTreeSet<String>,
    /// Receiver-qualified names without a call in a `Function` table, such as
    /// `d.year`: properties, not counted.
    pub properties: BTreeSet<String>,
    /// Upper-case names in code spans that no rule takes as a type.
    pub other_type_like: BTreeSet<String>,
    /// Lower-case qualifiers read as receivers.
    pub receivers: BTreeSet<String>,
    /// The module names given that qualify some name in the chapter.
    pub modules_used: BTreeSet<String>,
    /// The module names given that qualify nothing in the chapter.
    pub unused_modules: BTreeSet<String>,
    /// The first header cell of every table not read.
    pub unread_tables: BTreeSet<String>,
}

impl ChapterSurface {
    /// Every key: functions and types.
    #[must_use]
    pub fn names(&self) -> BTreeSet<String> {
        self.functions.union(&self.types).cloned().collect()
    }
}

/// Reads the functions and types `chapter` names (see the module
/// documentation for the rules). `modules` are the qualifiers that are
/// modules of the library.
#[must_use]
pub fn extract(chapter: &str, modules: &[&str]) -> ChapterSurface {
    let mut x = Extractor {
        modules,
        out: ChapterSurface::default(),
        type_like: BTreeSet::new(),
    };
    let mut in_fence = false;
    let mut started = false;
    let mut table: Vec<&str> = Vec::new();
    let mut paragraph = String::new();
    for line in chapter.lines() {
        let trimmed = line.trim_start();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let is_table = trimmed.starts_with('|');
        if !is_table && !table.is_empty() {
            x.table(&table);
            table.clear();
        }
        let starts_block =
            line.starts_with('#') || is_table || trimmed.is_empty() || starts_list_item(trimmed);
        if starts_block && !paragraph.is_empty() {
            x.prose(&paragraph);
            paragraph.clear();
        }
        if line.starts_with("### ") {
            started = true;
            continue;
        }
        if !started || line.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        if is_table {
            table.push(trimmed);
        } else {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(trimmed);
        }
    }
    if !table.is_empty() {
        x.table(&table);
    }
    if !paragraph.is_empty() {
        x.prose(&paragraph);
    }
    x.finish()
}

fn starts_list_item(line: &str) -> bool {
    if line.starts_with("- ") || line.starts_with("* ") {
        return true;
    }
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && line[digits..].starts_with(". ")
}

struct Extractor<'m> {
    modules: &'m [&'m str],
    out: ChapterSurface,
    type_like: BTreeSet<String>,
}

impl Extractor<'_> {
    fn finish(mut self) -> ChapterSurface {
        for name in &self.type_like {
            if !self.out.types.contains(name) {
                self.out.other_type_like.insert(name.clone());
            }
        }
        for m in self.modules {
            if !self.out.modules_used.contains(*m) {
                self.out.unused_modules.insert((*m).to_owned());
            }
        }
        self.out
    }

    fn table(&mut self, rows: &[&str]) {
        let rows: Vec<Vec<&str>> = rows.iter().map(|r| cells(r)).collect();
        let Some(header) = rows.first() else { return };
        let body_from = if rows.get(1).is_some_and(|r| is_separator(r)) {
            2
        } else {
            1
        };
        let kind = header.first().map_or("", |c| c.trim());
        for row in &rows[body_from..] {
            for (i, cell) in row.iter().enumerate() {
                self.throws(cell);
                self.collect_type_like(cell);
                if i == 0 {
                    match kind {
                        "Type" => {
                            for span in code_spans(cell) {
                                let name = leading_upper(span);
                                if !name.is_empty() {
                                    self.out.types.insert(name.to_owned());
                                }
                            }
                        }
                        "Function" => {
                            for span in code_spans(cell) {
                                self.function_span(span, true);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
        if kind != "Type" && kind != "Function" {
            self.out.unread_tables.insert(kind.to_owned());
        }
    }

    fn prose(&mut self, paragraph: &str) {
        self.throws(paragraph);
        self.collect_type_like(paragraph);
        for span in code_spans(paragraph) {
            self.function_span(span, false);
        }
        for sentence in sentences(paragraph) {
            self.function_list(sentence);
        }
    }

    /// Rule 5: a sentence where `functions` comes before a colon.
    fn function_list(&mut self, sentence: &str) {
        let mut seen_word = false;
        let mut listing = false;
        for (text, code) in pieces(sentence) {
            if code {
                if listing && is_path(text) {
                    self.path(text, true);
                }
                continue;
            }
            let mut word_start = None;
            for (i, c) in text
                .char_indices()
                .chain(std::iter::once((text.len(), ' ')))
            {
                if c.is_alphabetic() {
                    word_start.get_or_insert(i);
                    continue;
                }
                if let Some(s) = word_start.take() {
                    seen_word |= text[s..i].eq_ignore_ascii_case("functions");
                }
                listing |= seen_word && c == ':';
            }
        }
    }

    /// Rules 3 and 4 for one code span.
    fn function_span(&mut self, span: &str, first_column: bool) {
        let calls = calls(span);
        if calls.is_empty() {
            if first_column && is_path(span.trim()) {
                self.path(span.trim(), true);
            }
            return;
        }
        for (qualifier, name) in calls {
            self.key(qualifier, name, false);
        }
    }

    /// A bare name or path that names a function, unless its qualifier is a
    /// receiver (then it is a property).
    fn path(&mut self, path: &str, bare: bool) {
        let (qualifier, name) = match path.rsplit_once('.') {
            Some((q, n)) => (Some(q), n),
            None => (None, path),
        };
        self.key(qualifier, name, bare);
    }

    fn key(&mut self, qualifier: Option<&str>, name: &str, bare: bool) {
        let key = match qualifier {
            None => name.to_owned(),
            Some(q) if q.starts_with(|c: char| c.is_ascii_uppercase()) => format!("{q}.{name}"),
            Some(q) if self.modules.contains(&q) => {
                self.out.modules_used.insert(q.to_owned());
                format!("{q}.{name}")
            }
            Some(q) => {
                self.out.receivers.insert(q.to_owned());
                if bare {
                    self.out.properties.insert(format!("{q}.{name}"));
                    return;
                }
                name.to_owned()
            }
        };
        self.out.functions.insert(key);
    }

    /// Rule 2: error names after `throw` or `throws`.
    fn throws(&mut self, text: &str) {
        let mut active = false;
        for (piece, code) in pieces(text) {
            if code {
                if active && is_upper_name(piece) {
                    self.out.types.insert(piece.to_owned());
                }
                continue;
            }
            let bytes = piece.as_bytes();
            let mut word_start = None;
            for (i, c) in piece.char_indices() {
                if c.is_alphabetic() {
                    word_start.get_or_insert(i);
                    continue;
                }
                if let Some(s) = word_start.take() {
                    active |= is_throw(&piece[s..i]);
                }
                if (c == '.' || c == ';')
                    && bytes.get(i + 1).is_none_or(|b| b.is_ascii_whitespace())
                {
                    active = false;
                }
            }
            if let Some(s) = word_start {
                active |= is_throw(&piece[s..]);
            }
        }
    }

    fn collect_type_like(&mut self, text: &str) {
        for span in code_spans(text) {
            let span = span.trim();
            let name = leading_upper(span);
            if name.len() < 2 {
                continue;
            }
            let rest = &span[name.len()..];
            let rest = rest.strip_suffix('?').unwrap_or(rest);
            let generic = rest.starts_with('<') && rest.ends_with('>');
            if rest.is_empty() || generic {
                self.type_like.insert(name.to_owned());
            }
        }
    }
}

fn is_throw(word: &str) -> bool {
    word.eq_ignore_ascii_case("throw") || word.eq_ignore_ascii_case("throws")
}

/// The cells of a table row, split at `|` outside code spans.
fn cells(row: &str) -> Vec<&str> {
    let row = row.trim();
    let row = row.strip_prefix('|').unwrap_or(row);
    let row = row.strip_suffix('|').unwrap_or(row);
    let mut out = Vec::new();
    let mut in_code = false;
    let mut start = 0usize;
    for (i, c) in row.char_indices() {
        match c {
            '`' => in_code = !in_code,
            '|' if !in_code => {
                out.push(&row[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&row[start..]);
    out
}

fn is_separator(row: &[&str]) -> bool {
    !row.is_empty()
        && row.iter().all(|c| {
            let c = c.trim().trim_start_matches(':').trim_end_matches(':');
            !c.is_empty() && c.bytes().all(|b| b == b'-')
        })
}

/// The text split into (piece, is code span) in order.
fn pieces(text: &str) -> Vec<(&str, bool)> {
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(open) = rest.find('`') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('`') else { break };
        out.push((&rest[..open], false));
        out.push((&after[..close], true));
        rest = &after[close + 1..];
    }
    out.push((rest, false));
    out
}

fn code_spans(text: &str) -> impl Iterator<Item = &str> {
    pieces(text).into_iter().filter(|p| p.1).map(|p| p.0)
}

/// Splits prose at `.` or `;` followed by white space, outside code spans.
fn sentences(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut in_code = false;
    let mut start = 0usize;
    let bytes = text.as_bytes();
    for (i, c) in text.char_indices() {
        match c {
            '`' => in_code = !in_code,
            '.' | ';' if !in_code && bytes.get(i + 1).is_none_or(|b| b.is_ascii_whitespace()) => {
                out.push(&text[start..=i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    if start < text.len() {
        out.push(&text[start..]);
    }
    out
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

/// `[A-Z][A-Za-z0-9]*`
fn is_upper_name(s: &str) -> bool {
    super::parse::is_upper_name(s)
}

/// The upper-case name at the start of `s`, or "".
fn leading_upper(s: &str) -> &str {
    let s = s.trim_start();
    if !s.starts_with(|c: char| c.is_ascii_uppercase()) {
        return "";
    }
    let end = s
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(s.len());
    &s[..end]
}

/// Whether `s` is a name or names joined by dots, and nothing else.
fn is_path(s: &str) -> bool {
    !s.is_empty()
        && s.split('.')
            .all(|seg| seg.starts_with(is_ident_start) && seg.chars().all(is_ident_char))
}

/// The calls in a code span: each (qualifier, name) of a path followed at
/// once by `(`, or by one space and `{`. String literals are skipped.
fn calls(span: &str) -> Vec<(Option<&str>, &str)> {
    let mut out = Vec::new();
    let chars: Vec<(usize, char)> = span.char_indices().collect();
    let mut i = 0usize;
    let mut prev: Option<char> = None;
    while i < chars.len() {
        let (at, c) = chars[i];
        if c == '"' {
            // Skip to the closing quote.
            i += 1;
            while i < chars.len() && chars[i].1 != '"' {
                i += 1;
            }
            prev = Some('"');
            i += 1;
            continue;
        }
        let starts = is_ident_start(c) && !prev.is_some_and(|p| is_ident_char(p) || p == '.');
        if !starts {
            prev = Some(c);
            i += 1;
            continue;
        }
        // Read the path: ident ( '.' ident )*
        let mut j = i;
        loop {
            while j < chars.len() && is_ident_char(chars[j].1) {
                j += 1;
            }
            if j + 1 < chars.len() && chars[j].1 == '.' && is_ident_start(chars[j + 1].1) {
                j += 1;
                continue;
            }
            break;
        }
        let end = chars.get(j).map_or(span.len(), |p| p.0);
        let path = &span[at..end];
        let next = chars.get(j).map(|p| p.1);
        let block = next == Some(' ') && chars.get(j + 1).map(|p| p.1) == Some('{');
        if next == Some('(') || block {
            match path.rsplit_once('.') {
                Some((q, n)) => out.push((Some(q), n)),
                None => out.push((None, path)),
            }
        }
        prev = chars.get(j.saturating_sub(1)).map(|p| p.1);
        i = j;
    }
    out
}

/// The keys of every entry of the library (see the module documentation).
#[must_use]
pub fn manifest_names(library: &Library<'_>) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for module in library.modules() {
        for entry in module.entries() {
            let key = match entry {
                Entry::Type(t) => t.name().to_owned(),
                Entry::Function(f) => match (f.owner(), module.namespace()) {
                    (Some(_), _) | (None, Namespace::Prelude { .. }) => f.full_name().to_owned(),
                    (None, Namespace::Module { path }) => {
                        let module_name = path.strip_prefix("std.").unwrap_or(path);
                        format!("{module_name}.{}", f.name())
                    }
                },
            };
            out.insert(key);
        }
    }
    out
}

/// The two differences between the chapter's names and the manifest's.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct Gaps {
    /// Named by the chapter, absent from the manifest; sorted.
    pub missing: Vec<String>,
    /// In the manifest, not named by the chapter; sorted.
    pub extra: Vec<String>,
}

/// Compares the chapter's names with the manifest's.
#[must_use]
pub fn gaps(chapter: &BTreeSet<String>, manifest: &BTreeSet<String>) -> Gaps {
    Gaps {
        missing: chapter.difference(manifest).cloned().collect(),
        extra: manifest.difference(chapter).cloned().collect(),
    }
}

/// What the ratchet rejects.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
#[non_exhaustive]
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

/// Reads a gap file: names sorted in byte order, one per line, each line
/// ended by `\n`, nothing else.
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
#[non_exhaustive]
pub struct Lint {
    /// What the chapter names.
    pub surface: ChapterSurface,
    /// The manifest's keys.
    pub manifest: BTreeSet<String>,
    /// The differences both ways.
    pub gaps: Gaps,
    /// The ratchet's verdict against the gap file.
    pub ratchet: Ratchet,
}

impl Lint {
    /// Runs the lint: `chapter` is the chapter's text, `modules` the
    /// qualifiers that are modules, `expected_gaps` the gap file's names.
    #[must_use]
    pub fn run(
        chapter: &str,
        modules: &[&str],
        library: &Library<'_>,
        expected_gaps: &BTreeSet<String>,
    ) -> Lint {
        let surface = extract(chapter, modules);
        let manifest = manifest_names(library);
        let gaps = gaps(&surface.names(), &manifest);
        let ratchet = ratchet(&gaps, expected_gaps);
        Lint {
            surface,
            manifest,
            gaps,
            ratchet,
        }
    }

    /// Whether the ratchet passes and every module name given is used.
    #[must_use]
    pub fn passes(&self) -> bool {
        self.ratchet.passes() && self.surface.unused_modules.is_empty()
    }

    /// The report: totals, the full gap list both ways, what was not
    /// counted, and the ratchet's verdict. Deterministic.
    #[must_use]
    pub fn report(&self) -> String {
        let s = &self.surface;
        let mut out = String::new();
        let _ = writeln!(
            out,
            "library surface: the chapter names {} ({} functions, {} types); the manifest names {}",
            s.functions.len() + s.types.len(),
            s.functions.len(),
            s.types.len(),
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
        let _ = writeln!(out, "not counted, for review:");
        line(&mut out, "properties", &s.properties);
        line(&mut out, "other upper-case names", &s.other_type_like);
        line(
            &mut out,
            "tables not read (first header cell)",
            &s.unread_tables,
        );
        line(&mut out, "qualifiers read as receivers", &s.receivers);
        line(&mut out, "qualifiers read as modules", &s.modules_used);
        line(&mut out, "module names never used", &s.unused_modules);
        let r = &self.ratchet;
        let _ = writeln!(
            out,
            "ratchet: {} new gaps, {} stale gap-file entries, {} extra",
            r.new_gaps.len(),
            r.stale.len(),
            r.extra.len()
        );
        list(&mut out, "new gaps", &r.new_gaps);
        list(&mut out, "stale gap-file entries", &r.stale);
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
