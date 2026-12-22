//! Reading the specification's Markdown: blocks, code spans, calls,
//! citations, and the keys of the names they hold. The rules are in the
//! documentation of the parent module.

use super::{
    ChapterSurface, Occurrence, Origin, Outside, OutsideKey, Reading, Row, SPEC_NOT_TEST_ONLY,
    SPEC_TEST_LIST, Written, outside_text,
};
use std::collections::{BTreeMap, BTreeSet};

/// One block of Markdown text.
enum Block<'b, 't> {
    /// A `###` heading line: a subsection starts.
    Heading(&'t str),
    /// The rows of a table, each trimmed at its start.
    Table(&'b [&'t str]),
    /// A paragraph or a list item, its lines joined by one space.
    Prose(&'b str),
}

/// Walks `text`, from its first `###` heading if `from_heading`, and calls
/// `each` with every `###` heading, table and paragraph. Other headings and
/// fenced code blocks are skipped; a heading, a fence, a blank line, a table
/// row and the start of a list item each end the paragraph before them.
fn walk<'t>(text: &'t str, from_heading: bool, mut each: impl FnMut(Block<'_, 't>)) {
    let mut in_fence = false;
    let mut started = !from_heading;
    let mut rows: Vec<&'t str> = Vec::new();
    let mut paragraph = String::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        let fence = trimmed.starts_with("```");
        if in_fence {
            in_fence = !fence;
            continue;
        }
        let is_table = trimmed.starts_with('|');
        if !is_table && !rows.is_empty() {
            each(Block::Table(&rows));
            rows.clear();
        }
        let starts_block = fence
            || line.starts_with('#')
            || is_table
            || trimmed.is_empty()
            || starts_list_item(trimmed);
        if starts_block && !paragraph.is_empty() {
            each(Block::Prose(&paragraph));
            paragraph.clear();
        }
        if fence {
            in_fence = true;
            continue;
        }
        if line.starts_with("### ") {
            started = true;
            each(Block::Heading(line));
            continue;
        }
        if !started || line.starts_with('#') || trimmed.is_empty() {
            continue;
        }
        if is_table {
            rows.push(trimmed);
        } else {
            if !paragraph.is_empty() {
                paragraph.push(' ');
            }
            paragraph.push_str(trimmed);
        }
    }
    if !rows.is_empty() {
        each(Block::Table(&rows));
    }
    if !paragraph.is_empty() {
        each(Block::Prose(&paragraph));
    }
}

/// The number of a `### <number> <title>` heading, such as `26.2`.
pub(super) fn heading_number(line: &str) -> &str {
    line.strip_prefix("### ")
        .unwrap_or(line)
        .split(' ')
        .next()
        .unwrap_or("")
        .trim()
}

fn starts_list_item(line: &str) -> bool {
    line.starts_with("- ") || line.starts_with("* ") || starts_numbered_item(line)
}

/// Whether `line` starts an item of a numbered list, as `12. ` does.
pub(super) fn starts_numbered_item(line: &str) -> bool {
    let digits = line.bytes().take_while(u8::is_ascii_digit).count();
    digits > 0 && line[digits..].starts_with(". ")
}

/// The places of a function's or a member's key in a cited section: the
/// receiver it is called on or read from, and the table row that names it
/// (see [`Occurrence`]).
type Places = BTreeSet<(Option<String>, Option<Row>)>;

/// The keys a reference's reading finds in a cited section.
#[derive(Default)]
pub(super) struct Found {
    /// Function and member keys, each with its places.
    pub(super) functions: BTreeMap<String, Places>,
    /// Type keys.
    pub(super) types: BTreeSet<String>,
    /// For a table reading, whether a table with the header was found.
    pub(super) table: bool,
}

impl Found {
    /// For every function and member key, how many table rows name it.
    pub(super) fn rows(&self) -> BTreeMap<String, usize> {
        self.functions
            .iter()
            .map(|(key, places)| {
                let rows: BTreeSet<&Row> = places.iter().filter_map(|p| p.1.as_ref()).collect();
                (key.clone(), rows.len())
            })
            .collect()
    }
}

/// Reads names and keeps what it found in a [`ChapterSurface`].
pub(super) struct Extractor<'m> {
    modules: &'m [&'m str],
    pub(super) out: ChapterSurface,
    type_like: BTreeSet<String>,
    /// The number of the subsection being read, such as `26.2`, or the
    /// label of the outside row.
    section: String,
    /// Whether `section` is a subsection or an outside row.
    origin: Origin,
    /// The tables of that subsection read so far.
    tables: u32,
}

impl<'m> Extractor<'m> {
    pub(super) fn new(modules: &'m [&'m str]) -> Extractor<'m> {
        Extractor {
            modules,
            out: ChapterSurface::default(),
            type_like: BTreeSet::new(),
            section: String::new(),
            origin: Origin::Chapter,
            tables: 0,
        }
    }

    /// Reads the chapter's own text (rules 1 to 6).
    pub(super) fn chapter(&mut self, chapter: &str) {
        walk(chapter, true, |block| match block {
            Block::Heading(line) => {
                self.section = heading_number(line).to_owned();
                self.tables = 0;
            }
            Block::Table(rows) => {
                self.tables += 1;
                self.table(rows);
            }
            Block::Prose(paragraph) => self.prose(paragraph),
        });
    }

    /// Counts a function or a member named in the current subsection or
    /// outside row. A table row is kept only for a function of the prelude
    /// named without a receiver; for any other key the row adds nothing to
    /// the count.
    fn function(&mut self, key: String, receiver: Option<String>, row: Option<Row>) {
        let row = row.filter(|_| receiver.is_none() && !key.contains('.'));
        self.occurrence(&key, receiver, row);
        if key.starts_with('.') {
            self.out.members.insert(key);
        } else {
            self.out.functions.insert(key);
        }
    }

    fn occurrence(&mut self, key: &str, receiver: Option<String>, row: Option<Row>) {
        self.out
            .occurrences
            .entry(key.to_owned())
            .or_default()
            .insert(Occurrence {
                section: self.section.clone(),
                receiver,
                row,
                origin: self.origin,
            });
    }

    /// The body row `index` (from 0) of the current table of the current
    /// subsection.
    fn row(&self, index: usize) -> Row {
        Row {
            source: self.section.clone(),
            table: self.tables,
            row: u32::try_from(index + 1).unwrap_or(u32::MAX),
        }
    }

    /// Counts a type named in the current subsection or outside row.
    fn type_name(&mut self, name: &str) {
        self.occurrence(name, None, None);
        self.out.types.insert(name.to_owned());
    }

    /// Takes in the keys a reference found, as names of subsection `from`,
    /// less those in `left_out`; returns the keys taken in.
    pub(super) fn take_in(
        &mut self,
        from: &str,
        found: &Found,
        left_out: &[&str],
    ) -> BTreeSet<String> {
        let section = std::mem::replace(&mut self.section, from.to_owned());
        let mut names = BTreeSet::new();
        for (key, places) in &found.functions {
            if left_out.contains(&key.as_str()) {
                continue;
            }
            for (receiver, row) in places {
                self.function(key.clone(), receiver.clone(), row.clone());
            }
            names.insert(key.clone());
        }
        for key in &found.types {
            if !left_out.contains(&key.as_str()) {
                self.type_name(key);
                names.insert(key.clone());
            }
        }
        self.section = section;
        names
    }

    /// Reads the cited section `id` (whose text is `section`) as `reading`
    /// says. The keys found are returned, not added to the chapter's names.
    pub(super) fn cited(&mut self, section: &str, id: &str, reading: Reading) -> Found {
        let mut found = Found::default();
        let mut tables = 0u32;
        walk(section, true, |block| match (block, reading) {
            (Block::Table(rows), Reading::Table(header)) => {
                tables += 1;
                let rows: Vec<Vec<&str>> = rows.iter().map(|r| cells(r)).collect();
                if rows.first().and_then(|h| h.first()).map(|c| c.trim()) != Some(header) {
                    return;
                }
                found.table = true;
                for (index, row) in rows[body_start(&rows)..].iter().enumerate() {
                    let Some(cell) = row.first() else { continue };
                    let place = Row {
                        source: id.to_owned(),
                        table: tables,
                        row: u32::try_from(index + 1).unwrap_or(u32::MAX),
                    };
                    for span in code_spans(cell) {
                        let span = span.trim();
                        if is_upper_name(span) {
                            // A single letter is a type variable.
                            if span.len() >= 2 {
                                found.types.insert(span.to_owned());
                            }
                            continue;
                        }
                        for (key, receiver) in self.span_functions(span, true) {
                            found
                                .functions
                                .entry(key)
                                .or_default()
                                .insert((receiver, Some(place.clone())));
                        }
                    }
                }
            }
            (Block::Table(_), Reading::Prose) => tables += 1,
            (Block::Prose(paragraph), Reading::Prose) => {
                for span in code_spans(paragraph) {
                    for (key, receiver) in self.span_functions(span, false) {
                        found
                            .functions
                            .entry(key)
                            .or_default()
                            .insert((receiver, None));
                    }
                }
            }
            _ => {}
        });
        found
    }

    /// Takes in the keys of the outside row `row` of the specification
    /// `spec`, each after checking that the place its label names writes it.
    /// It runs after the chapter and its references are read, because a key
    /// that is the same as one of the chapter's is looked up there.
    pub(super) fn outside(&mut self, spec: &str, row: &Outside) {
        let label = row.label;
        let mut names = BTreeSet::new();
        let mut faults = Vec::new();
        self.section = label.to_owned();
        if let Some(text) = outside_text(spec, label) {
            for key in row.keys {
                match self.outside_key(text, key) {
                    Ok(name) => {
                        names.insert(name);
                    }
                    Err(fault) => faults.push(format!("§{label}: {fault}")),
                }
            }
        } else {
            faults.push(format!("§{label}: the specification has no §{label}"));
        }
        self.out.reference_faults.extend(faults);
        self.out.outside.insert(label.to_owned(), names);
    }

    /// Counts one key of the current outside row, whose text is `text`, and
    /// returns it; or says why the row is wrong.
    fn outside_key(&mut self, text: &str, key: &OutsideKey) -> Result<String, String> {
        let written = key.written;
        if !writes(text, written) {
            return Err(format!("it does not write `{written}`"));
        }
        let is_type = matches!(written, Written::Name(name) if is_upper_name(name));
        let named = match written {
            Written::Call(path) => self.path(path, false),
            Written::Name(name) if is_type => Some((name.to_owned(), None)),
            Written::Name(path) => self.path(path, true),
            Written::Field(name) => Some((format!(".{name}"), None)),
            Written::Component(name) => Some((name.to_owned(), None)),
        };
        let Some((name, receiver)) = named else {
            return Err(format!("`{written}` is the name of a module"));
        };
        self.origin = match key.same_as {
            None => Origin::New,
            Some(subsection) => {
                let given = self.out.occurrences.get(&name).is_some_and(|places| {
                    places
                        .iter()
                        .any(|o| o.origin == Origin::Chapter && o.section == subsection)
                });
                if !given {
                    return Err(format!(
                        "`{written}` is the same as a key of §{subsection}, which does not give `{name}`"
                    ));
                }
                Origin::SameAs
            }
        };
        if is_type {
            self.type_name(&name);
        } else {
            self.function(name.clone(), receiver, None);
        }
        Ok(name)
    }

    pub(super) fn finish(mut self) -> ChapterSurface {
        let named = |o: &BTreeSet<Occurrence>| o.iter().any(|o| o.section == SPEC_TEST_LIST);
        if self.out.occurrences.values().any(named)
            && !self
                .out
                .occurrences
                .get(SPEC_NOT_TEST_ONLY)
                .is_some_and(named)
        {
            self.out.reference_faults.insert(format!(
                "§{SPEC_TEST_LIST}: it does not name `{SPEC_NOT_TEST_ONLY}`, the function that needs no `test` mark"
            ));
        }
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
        let kind = header.first().map_or("", |c| c.trim());
        for (index, row) in rows[body_start(&rows)..].iter().enumerate() {
            for (i, cell) in row.iter().enumerate() {
                self.throws(cell);
                self.collect_type_like(cell);
                if i == 0 {
                    match kind {
                        "Type" => {
                            for span in code_spans(cell) {
                                let name = leading_upper(span);
                                if !name.is_empty() {
                                    self.type_name(name);
                                }
                            }
                        }
                        "Function" => {
                            let place = self.row(index);
                            for span in code_spans(cell) {
                                for (key, receiver) in self.span_functions(span, true) {
                                    self.function(key, receiver, Some(place.clone()));
                                }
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
            for (key, receiver) in self.span_functions(span, false) {
                self.function(key, receiver, None);
            }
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
                if listing
                    && is_path(text)
                    && let Some((key, receiver)) = self.path(text, true)
                {
                    self.function(key, receiver, None);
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

    /// Rules 3 and 4 for one code span: the function and member keys it
    /// gives, each with its receiver. A span without a call names a function
    /// or a member only in a table's first column (`first_column`), as a
    /// bare name or path.
    fn span_functions(&mut self, span: &str, first_column: bool) -> Vec<(String, Option<String>)> {
        let calls = calls(span);
        if calls.is_empty() {
            let span = span.trim();
            if first_column && is_path(span) {
                return self.path(span, true).into_iter().collect();
            }
            return Vec::new();
        }
        calls
            .into_iter()
            .filter_map(|(qualifier, name)| self.key(qualifier, name, false))
            .collect()
    }

    /// The key and receiver of a bare name or path (`bare`) or of a call's
    /// callee.
    fn path(&mut self, path: &str, bare: bool) -> Option<(String, Option<String>)> {
        let (qualifier, name) = match path.rsplit_once('.') {
            Some((q, n)) => (Some(q), n),
            None => (None, path),
        };
        self.key(qualifier, name, bare)
    }

    /// The key of `qualifier.name`, with the receiver it is called on or
    /// read from: a bare path on a receiver is a member (rule 4) and has a
    /// key with a leading dot, and every other name is a function. `None`
    /// for a bare module name, which names the module (rule 6).
    fn key(
        &mut self,
        qualifier: Option<&str>,
        name: &str,
        bare: bool,
    ) -> Option<(String, Option<String>)> {
        match qualifier {
            None if bare && self.modules.contains(&name) => {
                self.out.modules_used.insert(name.to_owned());
                None
            }
            None => Some((name.to_owned(), None)),
            Some(q) if q.starts_with(|c: char| c.is_ascii_uppercase()) => {
                Some((format!("{q}.{name}"), None))
            }
            Some(q) if self.modules.contains(&q) => {
                self.out.modules_used.insert(q.to_owned());
                Some((format!("{q}.{name}"), None))
            }
            Some(q) => {
                self.out.receivers.insert(q.to_owned());
                let key = if bare {
                    format!(".{name}")
                } else {
                    name.to_owned()
                };
                Some((key, Some(q.to_owned())))
            }
        }
    }

    /// Rule 2: error names after `throw` or `throws`.
    fn throws(&mut self, text: &str) {
        let mut active = false;
        for (piece, code) in pieces(text) {
            if code {
                if active && is_upper_name(piece) {
                    self.type_name(piece);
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

/// The code spans of the first column of every table of `section` whose
/// first header cell is `header`.
pub(super) fn first_column(section: &str, header: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    walk(section, true, |block| {
        let Block::Table(rows) = block else { return };
        let rows: Vec<Vec<&str>> = rows.iter().map(|r| cells(r)).collect();
        if rows.first().and_then(|h| h.first()).map(|c| c.trim()) != Some(header) {
            return;
        }
        for row in &rows[body_start(&rows)..] {
            let spans = row.first().into_iter().flat_map(|cell| code_spans(cell));
            out.extend(spans.map(|span| span.trim().to_owned()));
        }
    });
    out
}

/// Whether a code span of `text`, in a table or outside one, writes a name
/// in the form `written`.
fn writes(text: &str, written: Written) -> bool {
    let mut found = false;
    let mut look = |text: &str| {
        found |= code_spans(text).any(|span| span_writes(span.trim(), written));
    };
    walk(text, false, |block| match block {
        Block::Heading(_) => {}
        Block::Table(rows) => rows.iter().for_each(|row| look(row)),
        Block::Prose(paragraph) => look(paragraph),
    });
    found
}

fn span_writes(span: &str, written: Written) -> bool {
    match written {
        Written::Call(path) => {
            let callee = match path.rsplit_once('.') {
                Some((qualifier, name)) => (Some(qualifier), name),
                None => (None, path),
            };
            calls(span).contains(&callee)
        }
        Written::Name(name) => span == name,
        Written::Field(name) => span
            .strip_prefix(name)
            .is_some_and(|rest| rest.starts_with(':')),
        Written::Component(name) => span
            .strip_prefix('<')
            .and_then(|tag| tag.strip_prefix(name))
            .is_some_and(|rest| !rest.starts_with(is_ident_char)),
    }
}

/// The citations in `text`: `§` and a section number (`§9.2` for
/// `§9.2(4)`), and `Annex` and an annex or its section (`Annex B.1`).
pub(super) fn citations(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for (i, _) in text.match_indices('§') {
        let number = section_number(&text[i + '§'.len_utf8()..], u8::is_ascii_digit);
        if !number.is_empty() {
            out.push(format!("§{number}"));
        }
    }
    for (i, _) in text.match_indices("Annex ") {
        let number = section_number(&text[i + "Annex ".len()..], u8::is_ascii_uppercase);
        if !number.is_empty() {
            out.push(format!("Annex {number}"));
        }
    }
    out
}

/// The section number at the start of `s`: a first segment whose first
/// byte satisfies `first` (then digits, if it is a digit), then `.` and
/// digits any number of times. A `.` not followed by a digit ends it.
fn section_number(s: &str, first: fn(&u8) -> bool) -> &str {
    let bytes = s.as_bytes();
    if !bytes.first().is_some_and(first) {
        return "";
    }
    let mut end = 1;
    if bytes[0].is_ascii_digit() {
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
    }
    while bytes.get(end) == Some(&b'.') && bytes.get(end + 1).is_some_and(u8::is_ascii_digit) {
        end += 1;
        while bytes.get(end).is_some_and(u8::is_ascii_digit) {
            end += 1;
        }
    }
    &s[..end]
}

fn is_throw(word: &str) -> bool {
    word.eq_ignore_ascii_case("throw") || word.eq_ignore_ascii_case("throws")
}

/// The index of a table's first body row: after the header and, if there
/// is one, the delimiter row.
fn body_start(rows: &[Vec<&str>]) -> usize {
    if rows.get(1).is_some_and(|r| is_separator(r)) {
        2
    } else {
        1.min(rows.len())
    }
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

/// Whether `s` is one UPPER token (§2.4): `[A-Z][A-Za-z0-9]*`.
fn is_upper_name(s: &str) -> bool {
    s.starts_with(|c: char| c.is_ascii_uppercase()) && s.bytes().all(|b| b.is_ascii_alphanumeric())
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

#[cfg(test)]
mod tests {
    use super::{citations, section_number};

    #[test]
    fn citations_are_read_without_trailing_punctuation() {
        assert_eq!(
            citations("See §9.2(4), §13. and Annex B.1; §26.15. Not § 3 or Annex b."),
            ["§9.2", "§13", "§26.15", "Annex B.1"]
        );
        assert_eq!(section_number("19.2.1x", u8::is_ascii_digit), "19.2.1");
        assert_eq!(section_number("B.", u8::is_ascii_uppercase), "B");
        assert_eq!(section_number("x", u8::is_ascii_digit), "");
    }
}
