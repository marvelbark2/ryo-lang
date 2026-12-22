//! The parser of one manifest file.
//!
//! The parser checks the syntax of one file, in the order README section 9.1
//! gives: its lines, its header, the names' grammar, the split of each
//! signature, the form of each type entry, which detail line may stand and
//! is due, and the content of each. It also checks the rules that need the
//! header: a module holds no type, no function of a type, no component and
//! no updating receiver. Rules that relate entries or files to each other
//! (duplicates, file names, native symbols) are checked by
//! [`Library::new`].
//!
//! It walks the text line by line. Every string of the result borrows from
//! the text.
//!
//! [`Library::new`]: super::Library::new

use super::error::{Detail, DuplicateKind, Location, ManifestError, ManifestErrorKind, NameKind};
use super::model::{
    Definition, Effect, Effects, Entry, Function, Implementation, Kind, Mark, Marks, Module,
    NameList, Namespace, ParamForm, Type,
};
use super::signature::{Brackets, balance, group, has_default, split};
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

/// The keyword of an entry line.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Keyword {
    Fn,
    Type,
    Enum,
    Error,
}

impl Keyword {
    /// The keyword of a line that begins with `word` and a space.
    fn new(word: &str) -> Option<Keyword> {
        match word {
            "fn" => Some(Keyword::Fn),
            "type" => Some(Keyword::Type),
            "enum" => Some(Keyword::Enum),
            "error" => Some(Keyword::Error),
            _ => None,
        }
    }
}

/// An entry whose detail lines are still being read: a function or an opaque
/// type, and the detail line due next.
struct Open<'a> {
    entry: Entry<'a>,
    next: Detail,
}

impl<'a> Open<'a> {
    /// The complete entry, whose last line ends at byte `end`.
    fn finish(self, end: usize) -> Entry<'a> {
        let mut entry = self.entry;
        match &mut entry {
            Entry::Function(f) => f.range = range(f.range.start() as usize, end),
            Entry::Type(t) => t.range = range(t.range.start() as usize, end),
        }
        entry
    }
}

/// What stands above an entry line.
struct Above<'a> {
    /// Every line since the entry before it, or since the header.
    leading: &'a str,
    /// The doc block directly above.
    doc: Option<&'a str>,
}

const INDENT: &str = "    ";

/// The characters that end a word on a `marks` line.
const MARK_ENDS: [char; 3] = [' ', '\t', ','];

impl<'a> Parser<'a> {
    fn error(&self, start: usize, end: usize, kind: ManifestErrorKind) -> ManifestError {
        ManifestError::new(self.file, self.text, range(start, end), kind)
    }

    /// Refuses a text of `len` bytes if a [`TextRange`] cannot address all
    /// of it. The length is an argument because no test can hold such a text.
    fn addressable(&self, len: usize) -> Result<(), ManifestError> {
        match u32::try_from(len) {
            Ok(_) => Ok(()),
            Err(_) => Err(self.error(0, 0, ManifestErrorKind::TooLarge)),
        }
    }

    fn run(self) -> Result<Module<'a>, ManifestError> {
        let text = self.text;
        self.addressable(text.len())?;
        if text.starts_with('\u{FEFF}') {
            return Err(self.error(0, 3, ManifestErrorKind::ByteOrderMark));
        }
        let lines = text.bytes().filter(|&b| b == b'\n').count();
        let mut entries = Vec::with_capacity(lines / 4 + 1);
        let mut header: Option<(Namespace<'a>, TextRange)> = None;
        let mut leading = "";
        let mut trivia_start = 0usize;
        let mut open: Option<Open<'a>> = None;
        // The definition on the line directly above, and the start and end
        // of the doc block that ends there.
        let mut defined: Option<&'a str> = None;
        let mut doc: Option<(usize, usize)> = None;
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

            let defined_above = defined.take();
            let doc_above = doc.take();
            if line.starts_with([' ', '\t']) {
                if open.is_none() && defined_above.is_none() {
                    let kind = if header.is_none() {
                        ManifestErrorKind::MissingHeader
                    } else {
                        ManifestErrorKind::DetailOutsideEntry
                    };
                    return Err(self.error(pos, end, kind));
                }
                let width = line.len() - line.trim_start_matches([' ', '\t']).len();
                if width != INDENT.len() || !line.starts_with(INDENT) {
                    return Err(self.error(pos, pos + width, ManifestErrorKind::Indentation));
                }
                let (line, at) = (&line[INDENT.len()..], pos + INDENT.len());
                if let Some(name) = defined_above {
                    return Err(self.detail_of_definition(name, line, at));
                }
                if let Some(mut o) = open.take() {
                    let module = matches!(header, Some((Namespace::Module { .. }, _)));
                    if self.detail(&mut o, line, at, module)? {
                        entries.push(o.finish(end));
                        trivia_start = next_line;
                    } else {
                        open = Some(o);
                    }
                }
            } else if let Some(o) = &open {
                return Err(self.error(
                    pos,
                    pos,
                    ManifestErrorKind::MissingDetail { expected: o.next },
                ));
            } else if line.is_empty() {
                // It ends a doc block above it.
            } else if line.starts_with('#') {
                if doc_above.is_some() {
                    return Err(self.error(pos, end, ManifestErrorKind::CommentInDocBlock));
                }
            } else if line.starts_with("///") {
                let start = doc_above.map_or(pos, |(start, _)| start);
                doc = Some((start, end));
            } else {
                // A header or an entry line is its keyword and a space
                // (README section 2, rule 4): a bare keyword begins in no
                // known way.
                let word = match line.split_once(' ') {
                    Some((word, _)) => word,
                    None => "",
                };
                if let "module" | "prelude" = word {
                    if header.is_some() {
                        return Err(self.error(pos, end, ManifestErrorKind::MisplacedHeader));
                    }
                    header = Some(self.header(line, pos)?);
                    leading = &text[..pos];
                    trivia_start = next_line;
                } else if let Some(keyword) = Keyword::new(word) {
                    let Some((namespace, _)) = header else {
                        return Err(self.error(pos, end, ManifestErrorKind::MissingHeader));
                    };
                    let module = matches!(namespace, Namespace::Module { .. });
                    let above = Above {
                        leading: &text[trivia_start..pos],
                        doc: doc_above.map(|(start, end)| &text[start..end]),
                    };
                    let entry = if keyword == Keyword::Fn {
                        Entry::Function(self.function(line, pos, above, module)?)
                    } else {
                        Entry::Type(self.type_entry(keyword, word, line, pos, above)?)
                    };
                    if module {
                        self.outside_prelude(&entry)?;
                    }
                    let next = match &entry {
                        Entry::Function(_) => Some(Detail::Effects),
                        Entry::Type(t) => match t.definition {
                            Definition::Opaque(_) => Some(Detail::Kind),
                            Definition::Alias
                            | Definition::Record
                            | Definition::Enum
                            | Definition::Error => None,
                        },
                    };
                    match next {
                        Some(next) => open = Some(Open { entry, next }),
                        None => {
                            defined = Some(entry.full_name());
                            entries.push(entry);
                            trivia_start = next_line;
                        }
                    }
                } else {
                    return Err(self.error(pos, end, ManifestErrorKind::UnknownLine));
                }
            }
            pos = next_line;
        }

        if let Some(o) = &open {
            return Err(self.error(
                text.len(),
                text.len(),
                ManifestErrorKind::MissingDetail { expected: o.next },
            ));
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

    /// In a module file, refuses a type and a function of a type, once
    /// their line has passed its own grammar: types and their functions
    /// belong to the prelude (README section 4). Reported at the type's
    /// name, or at the function's owner.
    fn outside_prelude(&self, entry: &Entry<'a>) -> Result<(), ManifestError> {
        let name = match entry {
            Entry::Type(t) => t.name,
            Entry::Function(f) => match f.owner {
                Some(owner) => owner,
                None => return Ok(()),
            },
        };
        let start = entry.name_range().start() as usize;
        Err(self.error(
            start,
            start + name.len(),
            ManifestErrorKind::TypeInModule {
                name: name.to_owned(),
            },
        ))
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
        // The caller has seen the keyword and its space.
        let start = keyword.len() + 1;
        let name = &line[start..];
        let valid = match kind {
            NameKind::ModulePath => name.strip_prefix("std.").is_some_and(is_lower_name),
            _ => is_lower_name(name),
        };
        if !valid {
            return Err(self.error(
                pos + start,
                pos + line.len(),
                ManifestErrorKind::InvalidName {
                    kind,
                    found: name.to_owned(),
                },
            ));
        }
        if kind == NameKind::ModulePath
            && let Some(fixed) = name.strip_prefix("std.").filter(|n| is_fixed_name(n))
        {
            return Err(self.error(
                pos + start + "std.".len(),
                pos + line.len(),
                ManifestErrorKind::FixedName {
                    kind,
                    name: fixed.to_owned(),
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
        above: Above<'a>,
        module: bool,
    ) -> Result<Function<'a>, ManifestError> {
        // The caller has seen `fn` and its space.
        let start = 3;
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
            None if is_lower_name(token) || is_upper_name(token) => (None, token),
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
        if is_fixed_name(name) {
            return Err(self.error(
                name_end - name.len(),
                name_end,
                ManifestErrorKind::FixedName {
                    kind: NameKind::Function,
                    name: name.to_owned(),
                },
            ));
        }
        if module && is_upper_name(name) {
            return Err(self.error(
                name_start,
                name_end,
                ManifestErrorKind::UpperNameInModule {
                    name: name.to_owned(),
                },
            ));
        }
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
        let (params, result_start) = split(signature, name_end, module)
            .map_err(|(start, end, kind)| self.error(start, end, kind))?;
        Ok(Function {
            leading: above.leading,
            doc: above.doc,
            range: range(pos, line_end),
            declaration: line,
            owner,
            name,
            full_name: token,
            name_range: range(name_start, name_end),
            signature,
            signature_range: range(name_end, line_end),
            params,
            result_range: range(result_start, line_end),
            effects: Effects::NONE,
            effects_range: range(line_end, line_end),
            errors: NameList::default(),
            errors_range: range(line_end, line_end),
            marks: Marks::default(),
            implementation: Implementation::Prelude,
            implementation_range: range(line_end, line_end),
        })
    }

    /// `type <Name>[<params>]`, alone or with ` = <type>` or ` {<fields>}`,
    /// `enum <Name>[<params>] {<cases>}` or
    /// `error <Name>[(<fields>)] -> <status>`. The detail lines of an opaque
    /// type come later. `word` is the keyword as written.
    fn type_entry(
        &self,
        keyword: Keyword,
        word: &str,
        line: &'a str,
        pos: usize,
        above: Above<'a>,
    ) -> Result<Type<'a>, ManifestError> {
        // The caller has seen the keyword and its space.
        let start = word.len() + 1;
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
        if keyword != Keyword::Error
            && let Some(inner_and_more) = after.strip_prefix('<')
        {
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
        let definition = match keyword {
            Keyword::Error => self.error_definition(after, at)?,
            _ => self.type_definition(keyword, after, at)?,
        };
        Ok(Type {
            leading: above.leading,
            doc: above.doc,
            range: range(pos, pos + line.len()),
            declaration: line,
            name: token,
            name_range: range(name_start, name_end),
            params,
            params_range,
            definition,
            implementation: None,
        })
    }

    /// What follows the name and the parameters on a `type` or an `enum`
    /// line: `after`, which begins at byte `at`. The kind of an opaque type
    /// is filled in from its `kind` line.
    fn type_definition(
        &self,
        keyword: Keyword,
        after: &str,
        at: usize,
    ) -> Result<Definition, ManifestError> {
        let line_end = at + after.len();
        if after.is_empty() {
            return match keyword {
                Keyword::Enum => Err(self.error(at, at, ManifestErrorKind::MalformedDefinition)),
                _ => Ok(Definition::Opaque(Kind::Handle)),
            };
        }
        if after.starts_with(" {") {
            let body = &after[1..];
            let end = group(body, Brackets::WithoutAngles)
                .map_err(|offset| self.unbalanced(at + 1 + offset))?;
            self.nothing_after(&body[end..], at + 1 + end)?;
            return Ok(match keyword {
                Keyword::Enum => Definition::Enum,
                _ => Definition::Record,
            });
        }
        if keyword == Keyword::Type
            && let Some(text) = after.strip_prefix(" = ")
            && !text.is_empty()
            && !text.starts_with([' ', '\t'])
        {
            let start = line_end - text.len();
            balance(text, Brackets::WithoutAngles)
                .map_err(|offset| self.unbalanced(start + offset))?;
            return Ok(Definition::Alias);
        }
        Err(self.error(at, line_end, ManifestErrorKind::MalformedTypeLine))
    }

    /// What follows the name on an `error` line: `after`, which begins at
    /// byte `at`.
    fn error_definition(&self, after: &str, at: usize) -> Result<Definition, ManifestError> {
        let line_end = at + after.len();
        let malformed = |start: usize, end: usize| {
            Err(self.error(start, end, ManifestErrorKind::MalformedDefinition))
        };
        let list = if after.starts_with('(') {
            group(after, Brackets::WithoutAngles).map_err(|offset| self.unbalanced(at + offset))?
        } else {
            0
        };
        let (after, at) = (&after[list..], at + list);
        if after.is_empty() {
            return malformed(at, at);
        }
        let Some(written) = after.strip_prefix(" ->") else {
            return Err(self.error(at, line_end, ManifestErrorKind::MalformedTypeLine));
        };
        let at = at + " ->".len();
        if written.is_empty() {
            return malformed(at, at);
        }
        let Some(value) = written
            .strip_prefix(' ')
            .filter(|v| !v.starts_with([' ', '\t']))
        else {
            return malformed(at, line_end);
        };
        let at = at + 1;
        let status = first_word(value);
        let valid = status.len() == 3
            && status.bytes().all(|b| b.is_ascii_digit())
            && matches!(status.as_bytes()[0], b'4' | b'5');
        if !valid {
            return malformed(at, at + status.len());
        }
        self.nothing_after(&value[status.len()..], at + status.len())?;
        Ok(Definition::Error)
    }

    /// The fault of a bracket or a string of a definition, at byte `at`,
    /// that is left open or wrongly closed.
    fn unbalanced(&self, at: usize) -> ManifestError {
        self.error(at, at + 1, ManifestErrorKind::MalformedDefinition)
    }

    /// Refuses text after a complete definition: `rest`, which begins at
    /// byte `at`.
    fn nothing_after(&self, rest: &str, at: usize) -> Result<(), ManifestError> {
        if rest.is_empty() {
            return Ok(());
        }
        let end = at + rest.len();
        let start = end - rest.trim_start_matches(' ').len();
        Err(self.error(start, end, ManifestErrorKind::MalformedDefinition))
    }

    /// The fault of a detail line (without its indentation) directly after
    /// the definition of type `name`, which has none.
    fn detail_of_definition(&self, name: &str, line: &str, pos: usize) -> ManifestError {
        let word = first_word(line);
        let kind = match word {
            "kind" => ManifestErrorKind::KindNotAllowed,
            "marks" => ManifestErrorKind::MarksOnType,
            "native" | "builtin" => ManifestErrorKind::NativeDefinedType {
                name: name.to_owned(),
            },
            _ => ManifestErrorKind::UnexpectedDetail {
                expected: None,
                found: word.to_owned(),
            },
        };
        self.error(pos, pos + line.len(), kind)
    }

    /// One detail line (without its indentation) of the open entry, in a
    /// file that is a module's if `module`. Returns whether the entry is
    /// complete.
    fn detail(
        &self,
        open: &mut Open<'a>,
        line: &'a str,
        pos: usize,
        module: bool,
    ) -> Result<bool, ManifestError> {
        let expected = open.next;
        let word = first_word(line);
        let whole = |kind| Err(self.error(pos, pos + line.len(), kind));
        // Whether the keyword can stand under the entry at all.
        match (&open.entry, word) {
            (Entry::Function(_), "builtin") => return whole(ManifestErrorKind::BuiltinOnFunction),
            (Entry::Type(_), "marks") => return whole(ManifestErrorKind::MarksOnType),
            (Entry::Type(_), "native" | "builtin") if expected == Detail::Kind => {
                return whole(ManifestErrorKind::KindMissing);
            }
            _ => {}
        }
        // Whether it is the line due, or a `marks` line where one may stand.
        let due = match &open.entry {
            Entry::Function(f) => match expected {
                Detail::Effects => word == "effects",
                Detail::Errors => word == "errors",
                _ => {
                    matches!(word, "native" | "prelude") || (word == "marks" && f.marks.is_empty())
                }
            },
            Entry::Type(_) => match expected {
                Detail::Kind => word == "kind",
                _ => matches!(word, "native" | "builtin"),
            },
        };
        let alone = line.len() == word.len();
        let found = match word {
            // These take nothing after them.
            "prelude" | "builtin" if due && !alone => Some(line),
            _ if !due => Some(word),
            _ => None,
        };
        if let Some(found) = found {
            return whole(ManifestErrorKind::UnexpectedDetail {
                expected: Some(expected),
                found: found.to_owned(),
            });
        }

        // The word ends at a space or a tab, and only a space separates it
        // from its value.
        if !alone && !line[word.len()..].starts_with(' ') {
            let start = pos + word.len();
            return Err(self.error(start, start + 1, ManifestErrorKind::Separator));
        }

        let at = pos + if alone { word.len() } else { word.len() + 1 };
        let value = &line[at - pos..];
        let value_range = range(at, pos + line.len());
        let line_range = range(pos, pos + line.len());
        match &mut open.entry {
            Entry::Function(f) => match word {
                "effects" => {
                    f.effects = self.effects(value, at)?;
                    f.effects_range = value_range;
                    open.next = Detail::Errors;
                    return Ok(false);
                }
                "errors" => {
                    f.errors = self.errors(value, at)?;
                    f.errors_range = value_range;
                    open.next = Detail::Implementation;
                    return Ok(false);
                }
                "marks" => {
                    let member_fault = if f.owner.is_some() {
                        Some(ManifestErrorKind::MemberWithOwner)
                    } else if !is_lower_name(f.name) {
                        Some(ManifestErrorKind::MemberNameNotLower)
                    } else {
                        let read = match f.params[..] {
                            [] => module,
                            [p] => {
                                !module
                                    && p.form == ParamForm::Ordinary
                                    && !has_default(&self.text[p.range.to_usize()])
                            }
                            _ => false,
                        };
                        (!read).then_some(ManifestErrorKind::MemberArity)
                    };
                    f.marks = self.marks(value, at, member_fault)?;
                    return Ok(false);
                }
                "prelude" => {
                    if f.marks.contains(Mark::Waits) {
                        return whole(ManifestErrorKind::WaitsWithoutNative);
                    }
                    f.implementation = Implementation::Prelude;
                    f.implementation_range = line_range;
                }
                _ => {
                    f.implementation = self.native(value, at)?;
                    f.implementation_range = line_range;
                }
            },
            Entry::Type(t) => match word {
                "kind" => {
                    let Some(kind) = Kind::from_text(value) else {
                        return Err(self.error(
                            at,
                            pos + line.len(),
                            ManifestErrorKind::UnknownKind {
                                found: value.to_owned(),
                            },
                        ));
                    };
                    t.definition = Definition::Opaque(kind);
                    open.next = Detail::Implementation;
                    return Ok(false);
                }
                "builtin" => t.implementation = Some((Implementation::Builtin, line_range)),
                _ => t.implementation = Some((self.native(value, at)?, line_range)),
            },
        }
        Ok(true)
    }

    /// The value of a `native` line.
    fn native(&self, value: &'a str, at: usize) -> Result<Implementation<'a>, ManifestError> {
        if !is_lower_name(value) {
            return Err(self.error(
                at,
                at + value.len(),
                ManifestErrorKind::InvalidName {
                    kind: NameKind::NativeSymbol,
                    found: value.to_owned(),
                },
            ));
        }
        Ok(Implementation::Native { symbol: value })
    }

    /// The value of a `marks` line. `member_fault` is what is wrong with the
    /// mark `member` on this function, if anything is: only a function with a
    /// lower-case name and no owner, with one plain parameter in the prelude
    /// and none in a module, can be read without a call.
    fn marks(
        &self,
        value: &str,
        at: usize,
        member_fault: Option<ManifestErrorKind>,
    ) -> Result<Marks, ManifestError> {
        if value.is_empty() {
            return Err(self.error(
                at,
                at,
                ManifestErrorKind::EmptyList {
                    detail: Detail::Marks,
                },
            ));
        }
        let mut marks = Marks::default();
        let mut last: Option<Mark> = None;
        let mut member = None;
        let mut offset = 0usize;
        while offset < value.len() {
            // One space between two marks, and nothing before the first.
            let rest = &value[offset..];
            let gap = rest.len() - rest.trim_start_matches(MARK_ENDS).len();
            if rest[..gap] != *(if offset == 0 { "" } else { " " }) {
                let start = at + offset;
                return Err(self.error(start, start + gap, ManifestErrorKind::Separator));
            }
            let rest = &rest[gap..];
            let written = &rest[..rest.find(MARK_ENDS).unwrap_or(rest.len())];
            let start = at + offset + gap;
            let end = start + written.len();
            let Some(mark) = Mark::from_name(written) else {
                return Err(self.error(
                    start,
                    end,
                    ManifestErrorKind::UnknownMark {
                        found: written.to_owned(),
                    },
                ));
            };
            if marks.contains(mark) {
                return Err(self.error(start, end, ManifestErrorKind::DuplicateMark { mark }));
            }
            if let Some(previous) = last.filter(|p| *p > mark) {
                return Err(self.error(
                    start,
                    end,
                    ManifestErrorKind::MarkOrder { mark, previous },
                ));
            }
            if mark == Mark::Member {
                member = Some((start, end));
            }
            marks = marks.with(mark);
            last = Some(mark);
            offset = end - at;
        }
        match (member, member_fault) {
            (Some((start, end)), Some(kind)) => Err(self.error(start, end, kind)),
            _ => Ok(marks),
        }
    }

    /// The value of an `effects` line.
    fn effects(&self, value: &'a str, at: usize) -> Result<Effects, ManifestError> {
        if value.is_empty() {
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
    fn errors(&self, value: &'a str, at: usize) -> Result<NameList<'a>, ManifestError> {
        if value.is_empty() {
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
    /// the items before it. White space before a comma is a fault of the
    /// separator, reported at the comma once the item before it has passed
    /// `each`; the item is given without it.
    fn list(
        &self,
        value: &'a str,
        at: usize,
        mut each: impl FnMut(&'a str, usize, Earlier<'a>) -> Result<(), ManifestError>,
    ) -> Result<(), ManifestError> {
        let mut start = 0usize;
        loop {
            let comma = value[start..].find(',').map(|i| start + i);
            let written = &value[start..comma.unwrap_or(value.len())];
            // Only white space before a comma is the separator's; at the end
            // of the list it belongs to the item (`<A, B >`) and fails it.
            let item = match comma {
                Some(_) => written.trim_end_matches([' ', '\t']),
                None => written,
            };
            each(item, at + start, Earlier(&value[..start]))?;
            let Some(comma) = comma else { return Ok(()) };
            let after = &value[comma + 1..];
            if item.len() != written.len()
                || !after.starts_with(' ')
                || after[1..].starts_with([' ', '\t'])
            {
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

/// The text of `line` up to its first space or tab.
fn first_word(line: &str) -> &str {
    line.split([' ', '\t']).next().unwrap_or(line)
}

/// The byte range from `start` to `end` of a file's text.
pub(crate) fn range(start: usize, end: usize) -> TextRange {
    // The text's length fits in a u32 (checked first), so the offsets do.
    TextRange::new(
        u32::try_from(start).unwrap_or(u32::MAX),
        u32::try_from(end).unwrap_or(u32::MAX),
    )
}

/// The lower-case names §4.7 fixes. A declaration of one is a compile
/// error in a program; the manifest takes the reading that accepts fewer
/// (common preamble, rule 5) and refuses them as function and module names.
/// `_` is not a `lower_name` and needs no entry.
pub(crate) const FIXED_NAMES: [&str; 3] = ["children", "req", "std"];

fn is_fixed_name(name: &str) -> bool {
    FIXED_NAMES.contains(&name)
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

#[cfg(test)]
mod tests {
    use super::{FIXED_NAMES, Parser, is_lower_name, parse};
    use crate::{ManifestErrorKind, NameKind};

    /// The refusal of a text of 4 GiB, and its place (README section 9.2).
    #[test]
    fn a_text_is_at_most_as_long_as_a_range_can_address() {
        let parser = Parser {
            file: "x.sig",
            text: "",
        };
        let longest = u32::MAX as usize;
        assert_eq!(parser.addressable(0), Ok(()));
        assert_eq!(parser.addressable(longest), Ok(()));
        let e = parser.addressable(longest + 1).unwrap_err();
        assert_eq!(e.kind(), &ManifestErrorKind::TooLarge);
        assert_eq!(
            e.to_string(),
            "x.sig:1:1: the file is longer than 4 GiB - 1 bytes"
        );
    }

    /// The list holds the lower-case names §4.7 fixes and no other. The
    /// fourth name of §4.7 breaks the grammar of names, which refuses it
    /// first (SFI-78).
    #[test]
    fn the_fixed_names_are_three() {
        assert_eq!(FIXED_NAMES, ["children", "req", "std"]);
        assert!(FIXED_NAMES.into_iter().all(is_lower_name));
        assert!(!is_lower_name("_"));
        for name in FIXED_NAMES {
            let text = format!("prelude x\nfn {name}() -> void\n");
            let fault = parse("x.sig", &text).map(|_| ());
            assert_eq!(
                fault.map_err(|e| e.kind().clone()),
                Err(ManifestErrorKind::FixedName {
                    kind: NameKind::Function,
                    name: name.to_owned(),
                })
            );
        }
    }
}
