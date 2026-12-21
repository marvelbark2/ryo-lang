//! The parser of one manifest file.
//!
//! The parser checks the syntax of one file: its lines, its header, the
//! shape of each entry, the names' grammar, the effects and the order of
//! lists. Rules that relate entries or files to each other (duplicates,
//! file names, native symbols) are checked by [`Library::new`].
//!
//! It walks the text once, line by line, and allocates one vector: the
//! entries. Every string of the result borrows from the text.
//!
//! [`Library::new`]: super::Library::new

use super::error::{Detail, DuplicateKind, Location, ManifestError, ManifestErrorKind, NameKind};
use super::model::{
    Effect, Effects, Entry, Function, Implementation, Module, NameList, Namespace, Type,
};
use ryo_base::TextRange;

/// Parses one manifest file. `file` is the file's name, used in errors and
/// kept in the result; `text` is its content.
///
/// # Errors
///
/// The first fault in the text, with its line and column (see
/// `std/sig/README.md` for the rules).
pub fn parse<'a>(file: &'a str, text: &'a str) -> Result<Module<'a>, ManifestError> {
    Parser { file, text }.run()
}

struct Parser<'a> {
    file: &'a str,
    text: &'a str,
}

/// An entry whose detail lines are still being read.
enum Open<'a> {
    Function(Function<'a>, Detail),
    Type(Type<'a>),
}

impl<'a> Open<'a> {
    fn next(&self) -> Detail {
        match self {
            Open::Function(_, next) => *next,
            Open::Type(_) => Detail::Implementation,
        }
    }

    /// The complete entry, whose last line ends at byte `end`.
    fn finish(self, end: usize) -> Entry<'a> {
        match self {
            Open::Function(mut f, _) => {
                f.range = range(f.range.start() as usize, end);
                Entry::Function(f)
            }
            Open::Type(mut t) => {
                t.range = range(t.range.start() as usize, end);
                Entry::Type(t)
            }
        }
    }
}

const INDENT: &str = "    ";

impl<'a> Parser<'a> {
    fn error(&self, start: usize, end: usize, kind: ManifestErrorKind) -> ManifestError {
        ManifestError::new(self.file, self.text, range(start, end), kind)
    }

    fn run(self) -> Result<Module<'a>, ManifestError> {
        let text = self.text;
        if u32::try_from(text.len()).is_err() {
            return Err(self.error(0, 0, ManifestErrorKind::TooLarge));
        }
        if text.starts_with('\u{FEFF}') {
            return Err(self.error(0, 3, ManifestErrorKind::ByteOrderMark));
        }
        let lines = text.bytes().filter(|&b| b == b'\n').count();
        let mut entries = Vec::with_capacity(lines / 4 + 1);
        let mut header: Option<(Namespace<'a>, TextRange)> = None;
        let mut leading = "";
        let mut trivia_start = 0usize;
        let mut open: Option<Open<'a>> = None;
        let mut pos = 0usize;

        while pos < text.len() {
            let Some(nl) = text[pos..].find('\n').map(|i| pos + i) else {
                return Err(self.error(
                    text.len(),
                    text.len(),
                    ManifestErrorKind::MissingFinalNewline,
                ));
            };
            let end = if nl > pos && text.as_bytes()[nl - 1] == b'\r' {
                nl - 1
            } else {
                nl
            };
            let line = &text[pos..end];
            let next_line = nl + 1;
            if let Some(i) = line.find('\r') {
                return Err(self.error(pos + i, pos + i + 1, ManifestErrorKind::CarriageReturn));
            }
            let trimmed = line.trim_end_matches([' ', '\t']);
            if trimmed.len() != line.len() {
                return Err(self.error(
                    pos + trimmed.len(),
                    end,
                    ManifestErrorKind::TrailingWhitespace,
                ));
            }

            if line.is_empty() || line.starts_with('#') {
                if let Some(o) = &open {
                    return Err(self.missing(o.next(), pos));
                }
            } else if line.starts_with([' ', '\t']) {
                let Some(o) = open.as_mut() else {
                    let kind = if header.is_none() {
                        ManifestErrorKind::MissingHeader
                    } else {
                        ManifestErrorKind::DetailOutsideEntry
                    };
                    return Err(self.error(pos, end, kind));
                };
                let width = line.len() - line.trim_start_matches([' ', '\t']).len();
                if width != INDENT.len() || !line.starts_with(INDENT) {
                    return Err(self.error(pos, pos + width, ManifestErrorKind::Indentation));
                }
                let done = self.detail(o, &line[INDENT.len()..], pos + INDENT.len())?;
                if done {
                    if let Some(o) = open.take() {
                        entries.push(o.finish(end));
                    }
                    trivia_start = next_line;
                }
            } else {
                if let Some(o) = &open {
                    return Err(self.missing(o.next(), pos));
                }
                let word = line.split(' ').next().unwrap_or(line);
                match word {
                    "module" | "prelude" => {
                        if header.is_some() {
                            return Err(self.error(pos, end, ManifestErrorKind::MisplacedHeader));
                        }
                        header = Some(self.header(line, pos)?);
                        leading = &text[..pos];
                        trivia_start = next_line;
                    }
                    "fn" | "type" => {
                        if header.is_none() {
                            return Err(self.error(pos, end, ManifestErrorKind::MissingHeader));
                        }
                        let leading = &text[trivia_start..pos];
                        open = Some(if word == "fn" {
                            Open::Function(self.function(line, pos, leading)?, Detail::Effects)
                        } else {
                            Open::Type(self.type_entry(line, pos, leading)?)
                        });
                    }
                    _ => return Err(self.error(pos, end, ManifestErrorKind::UnknownLine)),
                }
            }
            pos = next_line;
        }

        if let Some(o) = &open {
            return Err(self.missing(o.next(), text.len()));
        }
        let Some((namespace, namespace_range)) = header else {
            return Err(self.error(text.len(), text.len(), ManifestErrorKind::MissingHeader));
        };
        Ok(Module {
            file: self.file,
            text,
            leading,
            namespace,
            namespace_range,
            entries,
            trailing: &text[trivia_start..],
        })
    }

    fn missing(&self, expected: Detail, at: usize) -> ManifestError {
        self.error(at, at, ManifestErrorKind::MissingDetail { expected })
    }

    /// `module std.<name>` or `prelude <label>`.
    fn header(
        &self,
        line: &'a str,
        pos: usize,
    ) -> Result<(Namespace<'a>, TextRange), ManifestError> {
        let (keyword, kind) = if line.starts_with("module") {
            ("module", NameKind::ModulePath)
        } else {
            ("prelude", NameKind::PreludeLabel)
        };
        let start = (keyword.len() + 1).min(line.len());
        let name = &line[start..];
        let valid = match kind {
            NameKind::ModulePath => name.strip_prefix("std.").is_some_and(is_lower_name),
            _ => is_lower_name(name),
        };
        if line.len() <= keyword.len() || !valid {
            return Err(self.error(
                pos + start,
                pos + line.len(),
                ManifestErrorKind::InvalidName {
                    kind,
                    found: name.to_owned(),
                },
            ));
        }
        let namespace = match kind {
            NameKind::ModulePath => Namespace::Module { path: name },
            _ => Namespace::Prelude { label: name },
        };
        Ok((namespace, range(pos + start, pos + line.len())))
    }

    /// `fn <name><signature>`; the detail lines come later.
    fn function(
        &self,
        line: &'a str,
        pos: usize,
        leading: &'a str,
    ) -> Result<Function<'a>, ManifestError> {
        let start = 3.min(line.len());
        let rest = &line[start..];
        let token_len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_' || c == '.'))
            .unwrap_or(rest.len());
        let token = &rest[..token_len];
        let name_start = pos + start;
        let name_end = name_start + token_len;
        let (owner, name) = match token.split_once('.') {
            Some((owner, name)) if is_upper_name(owner) && is_lower_name(name) => {
                (Some(owner), name)
            }
            None if is_lower_name(token) => (None, token),
            _ => {
                return Err(self.error(
                    name_start,
                    name_end,
                    ManifestErrorKind::InvalidName {
                        kind: NameKind::Function,
                        found: token.to_owned(),
                    },
                ));
            }
        };
        let signature = &rest[token_len..];
        let Some(first) = signature.chars().next() else {
            return Err(self.error(name_end, name_end, ManifestErrorKind::MissingSignature));
        };
        if first != '(' && first != '<' {
            return Err(self.error(
                name_end,
                name_end + first.len_utf8(),
                ManifestErrorKind::SignatureStart { found: first },
            ));
        }
        let line_end = pos + line.len();
        Ok(Function {
            leading,
            range: range(pos, line_end),
            owner,
            name,
            full_name: token,
            name_range: range(name_start, name_end),
            signature,
            signature_range: range(name_end, line_end),
            effects: Effects::NONE,
            effects_range: range(line_end, line_end),
            errors: NameList::default(),
            errors_range: range(line_end, line_end),
            implementation: Implementation::Prelude,
            implementation_range: range(line_end, line_end),
        })
    }

    /// `type <Name>[<params>][ = <definition>]`; the detail line comes later.
    fn type_entry(
        &self,
        line: &'a str,
        pos: usize,
        leading: &'a str,
    ) -> Result<Type<'a>, ManifestError> {
        let start = 5.min(line.len());
        let rest = &line[start..];
        let token_len = rest
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(rest.len());
        let token = &rest[..token_len];
        let name_start = pos + start;
        let name_end = name_start + token_len;
        if !is_upper_name(token) {
            return Err(self.error(
                name_start,
                name_end,
                ManifestErrorKind::InvalidName {
                    kind: NameKind::Type,
                    found: token.to_owned(),
                },
            ));
        }
        let mut after = &rest[token_len..];
        let mut at = name_end;
        let mut params = NameList::default();
        let mut params_range = None;
        if let Some(inner_and_more) = after.strip_prefix('<') {
            let Some(close) = inner_and_more.find('>') else {
                return Err(self.error(at, pos + line.len(), ManifestErrorKind::MalformedTypeLine));
            };
            let inner = &inner_and_more[..close];
            self.list(inner, at + 1, |item, item_start, earlier| {
                if !is_upper_name(item) {
                    return Err(self.error(
                        item_start,
                        item_start + item.len(),
                        ManifestErrorKind::InvalidName {
                            kind: NameKind::TypeParameter,
                            found: item.to_owned(),
                        },
                    ));
                }
                if let Some(first) = earlier.iter_with_offsets().find(|(n, _)| *n == item) {
                    let first_start = at + 1 + first.1;
                    return Err(self.error(
                        item_start,
                        item_start + item.len(),
                        ManifestErrorKind::Duplicate {
                            kind: DuplicateKind::TypeParameter,
                            name: item.to_owned(),
                            first: Location::new(
                                self.file,
                                self.text,
                                range(first_start, first_start + item.len()),
                            ),
                        },
                    ));
                }
                Ok(())
            })?;
            params = NameList::new(inner);
            let end = at + 1 + close + 1;
            params_range = Some(range(at, end));
            after = &inner_and_more[close + 1..];
            at = end;
        }
        let mut definition = None;
        let mut definition_range = None;
        if !after.is_empty() {
            match after.strip_prefix(" = ") {
                Some(def) if !def.is_empty() && !def.starts_with([' ', '\t']) => {
                    definition = Some(def);
                    definition_range = Some(range(at + 3, pos + line.len()));
                }
                _ => {
                    return Err(self.error(
                        at,
                        pos + line.len(),
                        ManifestErrorKind::MalformedTypeLine,
                    ));
                }
            }
        }
        let line_end = pos + line.len();
        Ok(Type {
            leading,
            range: range(pos, line_end),
            name: token,
            name_range: range(name_start, name_end),
            params,
            params_range,
            definition,
            definition_range,
            implementation: Implementation::Prelude,
            implementation_range: range(line_end, line_end),
        })
    }

    /// One detail line (without its indentation) of the open entry. Returns
    /// whether the entry is complete.
    fn detail(
        &self,
        open: &mut Open<'a>,
        line: &'a str,
        pos: usize,
    ) -> Result<bool, ManifestError> {
        let expected = open.next();
        let keyword = line.split(' ').next().unwrap_or(line);
        let wanted = match expected {
            Detail::Effects => keyword == "effects",
            Detail::Errors => keyword == "errors",
            Detail::Implementation => keyword == "native" || keyword == "prelude",
        };
        if !wanted {
            return Err(self.error(
                pos,
                pos + line.len(),
                ManifestErrorKind::UnexpectedDetail {
                    expected,
                    found: line.to_owned(),
                },
            ));
        }
        let value_start = (keyword.len() + 1).min(line.len());
        let value = &line[value_start..];
        let value_range = range(pos + value_start, pos + line.len());
        match expected {
            Detail::Effects => {
                let effects = self.effects(line, value, pos + value_start)?;
                if let Open::Function(f, next) = open {
                    f.effects = effects;
                    f.effects_range = value_range;
                    *next = Detail::Errors;
                }
                Ok(false)
            }
            Detail::Errors => {
                let errors = self.errors(line, value, pos + value_start)?;
                if let Open::Function(f, next) = open {
                    f.errors = errors;
                    f.errors_range = value_range;
                    *next = Detail::Implementation;
                }
                Ok(false)
            }
            Detail::Implementation => {
                let implementation = if keyword == "prelude" {
                    if line.len() != keyword.len() {
                        return Err(self.error(
                            pos,
                            pos + line.len(),
                            ManifestErrorKind::UnexpectedDetail {
                                expected,
                                found: line.to_owned(),
                            },
                        ));
                    }
                    Implementation::Prelude
                } else {
                    if line.len() <= keyword.len() || !is_lower_name(value) {
                        return Err(self.error(
                            pos + value_start,
                            pos + line.len(),
                            ManifestErrorKind::InvalidName {
                                kind: NameKind::NativeSymbol,
                                found: value.to_owned(),
                            },
                        ));
                    }
                    Implementation::Native { symbol: value }
                };
                let implementation_range = range(pos, pos + line.len());
                match open {
                    Open::Function(f, _) => {
                        f.implementation = implementation;
                        f.implementation_range = implementation_range;
                    }
                    Open::Type(t) => {
                        t.implementation = implementation;
                        t.implementation_range = implementation_range;
                    }
                }
                Ok(true)
            }
        }
    }

    /// The value of an `effects` line.
    fn effects(&self, line: &str, value: &'a str, at: usize) -> Result<Effects, ManifestError> {
        if line.len() <= "effects".len() || value.is_empty() {
            return Err(self.error(
                at,
                at,
                ManifestErrorKind::EmptyList {
                    detail: Detail::Effects,
                },
            ));
        }
        if value == "none" {
            return Ok(Effects::NONE);
        }
        let mut effects = Effects::NONE;
        let mut last: Option<Effect> = None;
        self.list(value, at, |item, item_start, _| {
            let item_end = item_start + item.len();
            if item == "none" {
                return Err(self.error(
                    item_start,
                    item_end,
                    ManifestErrorKind::NoneNotAlone {
                        detail: Detail::Effects,
                    },
                ));
            }
            let Some(effect) = Effect::from_name(item) else {
                return Err(self.error(
                    item_start,
                    item_end,
                    ManifestErrorKind::UnknownEffect {
                        found: item.to_owned(),
                    },
                ));
            };
            if effects.contains(effect) {
                return Err(self.error(
                    item_start,
                    item_end,
                    ManifestErrorKind::Repeated {
                        detail: Detail::Effects,
                        item: item.to_owned(),
                    },
                ));
            }
            if let Some(previous) = last.filter(|p| *p > effect) {
                return Err(self.error(
                    item_start,
                    item_end,
                    ManifestErrorKind::OutOfOrder {
                        detail: Detail::Effects,
                        item: item.to_owned(),
                        previous: previous.name().to_owned(),
                    },
                ));
            }
            effects = effects.with(effect);
            last = Some(effect);
            Ok(())
        })?;
        Ok(effects)
    }

    /// The value of an `errors` line.
    fn errors(&self, line: &str, value: &'a str, at: usize) -> Result<NameList<'a>, ManifestError> {
        if line.len() <= "errors".len() || value.is_empty() {
            return Err(self.error(
                at,
                at,
                ManifestErrorKind::EmptyList {
                    detail: Detail::Errors,
                },
            ));
        }
        if value == "none" {
            return Ok(NameList::default());
        }
        let mut last: Option<&str> = None;
        self.list(value, at, |item, item_start, earlier| {
            let item_end = item_start + item.len();
            if item == "none" {
                return Err(self.error(
                    item_start,
                    item_end,
                    ManifestErrorKind::NoneNotAlone {
                        detail: Detail::Errors,
                    },
                ));
            }
            if !is_upper_name(item) {
                return Err(self.error(
                    item_start,
                    item_end,
                    ManifestErrorKind::InvalidName {
                        kind: NameKind::Error,
                        found: item.to_owned(),
                    },
                ));
            }
            if earlier.iter().any(|e| e == item) {
                return Err(self.error(
                    item_start,
                    item_end,
                    ManifestErrorKind::Repeated {
                        detail: Detail::Errors,
                        item: item.to_owned(),
                    },
                ));
            }
            if let Some(previous) = last.filter(|p| *p > item) {
                return Err(self.error(
                    item_start,
                    item_end,
                    ManifestErrorKind::OutOfOrder {
                        detail: Detail::Errors,
                        item: item.to_owned(),
                        previous: previous.to_owned(),
                    },
                ));
            }
            last = Some(item);
            Ok(())
        })?;
        Ok(NameList::new(value))
    }

    /// Splits `value` (at byte `at` of the text) into items separated by
    /// `", "`, and calls `each` with every item, its offset in the text and
    /// the items before it.
    fn list(
        &self,
        value: &'a str,
        at: usize,
        mut each: impl FnMut(&'a str, usize, Earlier<'a>) -> Result<(), ManifestError>,
    ) -> Result<(), ManifestError> {
        let mut start = 0usize;
        loop {
            let comma = value[start..].find(',').map(|i| start + i);
            let item = &value[start..comma.unwrap_or(value.len())];
            each(item, at + start, Earlier(&value[..start]))?;
            let Some(comma) = comma else { return Ok(()) };
            let after = &value[comma + 1..];
            if !after.starts_with(' ') || after[1..].starts_with([' ', '\t']) {
                return Err(self.error(at + comma, at + comma + 1, ManifestErrorKind::Separator));
            }
            start = comma + 2;
        }
    }
}

/// The items of a list before the current one (with their separators).
#[derive(Clone, Copy)]
struct Earlier<'a>(&'a str);

impl<'a> Earlier<'a> {
    fn iter(self) -> impl Iterator<Item = &'a str> {
        self.iter_with_offsets().map(|(n, _)| n)
    }

    /// Each earlier item with its offset in the list.
    fn iter_with_offsets(self) -> impl Iterator<Item = (&'a str, usize)> {
        let mut offset = 0usize;
        self.0.split(", ").filter(|s| !s.is_empty()).map(move |s| {
            let item = (s, offset);
            offset += s.len() + 2;
            item
        })
    }
}

fn range(start: usize, end: usize) -> TextRange {
    // The text's length fits in a u32 (checked first), so the offsets do.
    TextRange::new(
        u32::try_from(start).unwrap_or(u32::MAX),
        u32::try_from(end).unwrap_or(u32::MAX),
    )
}

/// `[a-z][a-z0-9_]*`
pub(crate) fn is_lower_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_lowercase())
        && bytes.all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
}

/// `[A-Z][A-Za-z0-9]*`
pub(crate) fn is_upper_name(s: &str) -> bool {
    let mut bytes = s.bytes();
    bytes.next().is_some_and(|b| b.is_ascii_uppercase()) && bytes.all(|b| b.is_ascii_alphanumeric())
}
