//! Reads the headers of the fixtures' sources: packages, declarations, types
//! and signatures, with their places.
//!
//! This is no parser of Ryo. It reads the sources of the fixtures, which are
//! known to be right, and stops with a panic at anything it does not expect.
//! Expressions are skipped and their places kept: the bodies are written by
//! hand, with [`Pen`].

use super::super::*;
use super::EntryFacts;
use super::pen::Pen;
use crate::ty::{
    CaseDecl, Column, ColumnKind, Condition, Contents, DeclKind, DefId, EntryRef, ErrorDecl, Field,
    FloatBits, Id, Invariant, Kind, LibraryPart, Name, Number, OpaqueDecl, Param, ParamDefault,
    ParamForm, ParamOwner, Policy, PolicyAction, Presence, RecordDecl, ResultType, Signature,
    SiteId, TableDecl, TableKey, ToMany, Ty, TyKind, TypeParam, TypeParamDecl, TypeRef, Types, Via,
};
use ryo_base::{FileId, Span, Symbol, TextRange};
use ryo_sig::{Effect, Effects};
use std::collections::BTreeMap;

/// A kind of token.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tok {
    Word,
    Number,
    Text,
    Mark,
    End,
}

/// A file of a fixture.
pub(super) struct Source {
    pub file: FileId,
    pub text: &'static str,
    pub module: Option<ModuleId>,
}

/// A declaration, found before its header is read.
#[derive(Debug, Clone)]
pub(super) struct Item {
    pub source: usize,
    pub def: DefId,
    pub word: String,
    /// Where its header begins, after the visibility.
    pub start: usize,
    pub end: usize,
}

/// Where a library entry may be called.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum EntryPlace {
    Anywhere,
    /// Only as the value of a top-level `let`.
    Let,
    /// Only in a test.
    Test,
}

/// Where the block or expression of a body begins, and what it can see.
#[derive(Debug, Clone)]
pub(super) struct Place {
    pub owner: BodyOwner,
    pub def: DefId,
    pub kind: BodyKind,
    pub source: usize,
    pub start: usize,
    pub end: usize,
    pub params: Vec<(Symbol, Ty, Span, LocalOrigin)>,
    /// The type that is expected of it, if there is one.
    pub expected: Option<Ty>,
    pub done: bool,
}

const MARKS: [&str; 24] = [
    "..<", "...", "..", ".{", "?.", "??", "?", "=>", "->", "==", "!=", "<=", ">=", "&&", "||",
    "+=", "-=", "*=", "/=", "%=", "</", "/>", "<>", "[:]",
];

/// The end of the string literal whose opening quote is at `at`.
fn text_end(text: &str, at: usize, holes: bool) -> usize {
    let bytes = text.as_bytes();
    let quote = bytes[at];
    let mut at = at + 1;
    loop {
        match bytes[at] {
            b'\\' => at += 2,
            b'{' if holes && quote == b'"' => at = closing(text, at),
            byte if byte == quote => return at + 1,
            _ => at += 1,
        }
    }
}

/// The end of what the bracket at `at` opens.
fn closing(text: &str, at: usize) -> usize {
    let mut depth = 0;
    let mut at = at;
    loop {
        let (tok, start, end) = token(text, at);
        assert!(tok != Tok::End, "a bracket is not closed: {}", &text[at..]);
        match &text[start..end] {
            "(" | "[" | "{" | ".{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            _ => {}
        }
        at = end;
        if depth == 0 {
            return at;
        }
    }
}

/// The next token at or after `at`: its kind, start and end.
pub(super) fn token(text: &str, mut at: usize) -> (Tok, usize, usize) {
    let bytes = text.as_bytes();
    loop {
        if at >= bytes.len() {
            return (Tok::End, bytes.len(), bytes.len());
        }
        if bytes[at].is_ascii_whitespace() {
            at += 1;
        } else if text[at..].starts_with("//") {
            at += text[at..].find('\n').unwrap_or(text.len() - at);
        } else {
            break;
        }
    }
    let word = |from: usize, dots: bool| {
        let rest = &bytes[from..];
        let mut end = 0;
        while end < rest.len()
            && (rest[end].is_ascii_alphanumeric()
                || rest[end] == b'_'
                || dots && rest[end] == b'.' && rest.get(end + 1).is_some_and(u8::is_ascii_digit))
        {
            end += 1;
        }
        from + end
    };
    let first = bytes[at];
    if first.is_ascii_digit() {
        return (Tok::Number, at, word(at, true));
    }
    if first.is_ascii_alphabetic() || first == b'_' {
        let end = word(at, false);
        let name = &text[at..end];
        if bytes.get(end) == Some(&b'"') && ["re", "cron", "sql", "sh"].contains(&name) {
            return (Tok::Text, at, text_end(text, end, name.starts_with('s')));
        }
        return (Tok::Word, at, end);
    }
    if first == b'"' || first == b'\'' {
        return (Tok::Text, at, text_end(text, at, true));
    }
    let mark = MARKS.iter().find(|mark| text[at..].starts_with(**mark));
    let len = mark.map_or_else(
        || text[at..].chars().next().unwrap().len_utf8(),
        |m| m.len(),
    );
    (Tok::Mark, at, at + len)
}

impl Pen {
    // ── Tokens ─────────────────────────────────────────────────────────────

    pub(super) fn text(&self) -> &'static str {
        self.aside
            .get()
            .unwrap_or(self.sources[self.source.get()].text)
    }

    pub(super) fn peek(&self) -> (Tok, &'static str) {
        let (tok, start, end) = token(self.text(), self.at.get());
        (tok, &self.text()[start..end])
    }

    pub(super) fn next(&self) -> (Tok, &'static str, Span) {
        let (tok, start, end) = token(self.text(), self.at.get());
        self.at.set(end);
        (tok, &self.text()[start..end], self.span(start, end))
    }

    pub(super) fn span(&self, start: usize, end: usize) -> Span {
        let offset = |at: usize| u32::try_from(at).unwrap();
        let file = self.sources[self.source.get()].file;
        Span::new(file, TextRange::new(offset(start), offset(end)))
    }

    /// Takes the next token if it is `text`.
    pub(super) fn eat(&self, text: &str) -> bool {
        let found = self.peek().1 == text;
        if found {
            self.next();
        }
        found
    }

    pub(super) fn expect(&self, text: &str) -> Span {
        let (_, found, span) = self.next();
        assert_eq!(found, text, "at {}", self.place());
        span
    }

    /// Where the reader is, for a panic.
    pub(super) fn place(&self) -> String {
        let (text, at) = (self.text(), self.at.get());
        let line = text[..at].lines().count();
        let rest: String = text[at..].chars().take(50).collect();
        format!("line {line}, before {rest:?}")
    }

    pub(super) fn sym(&self, text: &str) -> Symbol {
        self.p.borrow_mut().name(text)
    }

    pub(super) fn types<R>(&self, f: impl FnOnce(&mut Types) -> R) -> R {
        f(self.p.borrow_mut().types_mut())
    }

    /// The next token, which is a name.
    pub(super) fn word(&self) -> Name {
        let (tok, text, span) = self.next();
        assert_eq!(tok, Tok::Word, "a name at {}", self.place());
        Name {
            symbol: self.sym(text),
            span,
        }
    }

    pub(super) fn show(&self, name: Symbol) -> String {
        self.types(|types| types.text(name).to_owned())
    }

    /// Skips an expression in a header and returns where it was: it ends at a
    /// comma or closing bracket, at `until`, or where the line does.
    fn skip_expr(&self, until: &[&str]) -> (usize, usize) {
        let text = self.text();
        let start = token(text, self.at.get()).1;
        let mut end = start;
        loop {
            let (tok, from, to) = token(text, end);
            let found = &text[from..to];
            let ends = tok == Tok::End
                || [",", ")", "}", "]"].contains(&found)
                || until.contains(&found)
                || end > start && text[end..from].contains('\n');
            if ends {
                self.at.set(end);
                return (start, end);
            }
            end = if ["(", "[", "{", ".{"].contains(&found) {
                closing(text, from)
            } else {
                to
            };
        }
    }

    // ── Types ──────────────────────────────────────────────────────────────

    /// Reads the type at the current place.
    pub(super) fn ty(&self) -> TypeRef {
        let start = token(self.text(), self.at.get()).1;
        let mut ty = self.atom();
        if self.eat("?") {
            ty = self.types(|t| t.nullable(ty));
        }
        TypeRef {
            ty,
            span: self.span(start, self.at.get()),
        }
    }

    fn atom(&self) -> Ty {
        let (tok, text, span) = self.next();
        let ty = match (tok, text) {
            (_, "[") => {
                let element = self.ty().ty;
                self.expect("]");
                self.types(|t| t.list(element))
            }
            (_, "{") => return self.fields("}"),
            (_, "(") => {
                let mut params = Vec::new();
                while !self.eat(")") {
                    params.push(self.ty().ty);
                    self.eat(",");
                }
                if !self.eat("->") {
                    assert_eq!(params.len(), 1);
                    return params[0];
                }
                let result = self.ty().ty;
                return self.types(|t| t.function(&params, result));
            }
            (Tok::Word, name) => self.named(None, name, span),
            _ => panic!("a type at {}", self.place()),
        };
        let ty = self.refinement(ty);
        if self.eat(".{") {
            self.projection(ty)
        } else {
            ty
        }
    }

    /// The type parameter with this name of the declaration that is read. In
    /// a body it is not the type it stands for.
    fn param_named(&self, name: &str, bound: Ty) -> Ty {
        if self.types(|t| matches!(t.kind(bound), TyKind::Param(_))) {
            return bound;
        }
        let def = self.owner.get().expect("a declaration");
        let index = {
            let p = self.p.borrow();
            let signature = p.program().def(def).kind.signature();
            let params = &signature.expect("a function").type_params;
            let is_it = |param: &TypeParamDecl| p.types().text(param.name.symbol) == name;
            params.iter().position(is_it).expect("a type parameter")
        };
        let index = u32::try_from(index).unwrap();
        let (owner, name) = (ParamOwner::Def(def), self.sym(name));
        self.types(|t| t.param(TypeParam { owner, index, name }))
    }

    fn named_type(&self, ty: Ty, span: Span) {
        let name = Mention::Type(TypeRef { ty, span });
        self.mentions.borrow_mut().push(name);
    }

    /// The type with this name; `path` is what stands before its last part.
    fn named(&self, path: Option<&str>, name: &str, span: Span) -> Ty {
        // What is around a name comes before what is in it.
        let place = self.mentions.borrow().len();
        let mut args = Vec::new();
        if self.eat("<") {
            while !self.eat(">") {
                args.push(self.ty().ty);
                self.eat(",");
            }
        }
        let scalar = Scalars::by_name(name);
        match (name, args[..].first()) {
            ("id", Some(&row)) => self.types(|t| t.id(row)),
            ("map", Some(&key)) => self.types(|t| t.map(key, args[1])),
            ("stream", Some(&item)) => self.types(|t| t.stream(item)),
            ("query", Some(&item)) => self.types(|t| t.query(item)),
            _ => {
                if let Some(ty) = scalar {
                    return ty;
                }
                let bound = self.type_params.borrow().get(name).copied();
                if let Some(ty) = bound {
                    self.named_type(self.param_named(name, ty), span);
                    return ty;
                }
                if self.peek().1 == "." {
                    self.next();
                    let (_, last, span) = self.next();
                    return self.named(Some(name), last, span);
                }
                if name == "Missing" {
                    return Ty::ERROR;
                }
                let def = self.seen(path, name);
                let ty = self.types(|t| t.declared(def, &args));
                let name = Mention::Type(TypeRef { ty, span });
                self.mentions.borrow_mut().insert(place, name);
                ty
            }
        }
    }

    /// The declaration with this name, which has to be visible from the current
    /// file as it is written there (§4.3 to §4.5). The fixtures use no name
    /// twice, so only the levels need a check, not their order.
    pub(super) fn seen(&self, path: Option<&str>, name: &str) -> DefId {
        let def = self.def(name);
        self.is_seen(path, name, def);
        def
    }

    pub(super) fn is_seen(&self, path: Option<&str>, name: &str, def: DefId) {
        let source = &self.sources[self.source.get()];
        let (Some(here), None) = (source.module, self.aside.get()) else {
            return;
        };
        let p = self.p.borrow();
        let program = p.program();
        let Some(module) = program.module_of(def) else {
            // The prelude is seen everywhere. No fixture names a type of a
            // module of the library.
            return;
        };
        let (own, other) = (&program.modules()[here], &program.modules()[module]);
        let visibility = program.def(def).visibility;
        let is_above = own.package == other.package
            && (other.path.is_empty()
                || own
                    .path
                    .strip_prefix(&*other.path)
                    .is_some_and(|rest| rest.starts_with('.')));
        let imported = || {
            program.defs().iter().any(|(_, decl)| {
                let DefKind::Use(UseDecl {
                    names: Some(names), ..
                }) = &decl.kind
                else {
                    return false;
                };
                let brings = |used: &HeaderRef| used.target == Target::Def(def);
                decl.span.file == source.file && names.iter().any(brings)
            })
        };
        let seen = if module == here {
            visibility != Visibility::File || program.def(def).span.file == source.file
        } else if let Some(path) = path {
            let last = other.path.rsplit('.').next();
            visibility == Visibility::Public && last == path.rsplit('.').next()
        } else {
            visibility == Visibility::Public && (is_above || imported())
        };
        assert!(seen, "{name} is not visible at {}", self.place());
    }

    fn refinement(&self, ty: Ty) -> Ty {
        // `(` begins one only right after the type.
        if !self.text()[self.at.get()..].starts_with('(') {
            return ty;
        }
        self.expect("(");
        let base = self.types(|t| t.base(ty));
        let mut conditions = Vec::new();
        while !self.eat(")") {
            let (tok, text) = self.peek();
            if tok == Tok::Text {
                self.next();
                let pattern = ryo_syntax::lex::regex_value(text);
                conditions.push(Condition::Pattern(self.sym(&pattern)));
            } else if self.eat("scale") {
                self.expect(":");
                conditions.push(Condition::Scale(self.next().1.parse().unwrap()));
            } else {
                let bound = || {
                    let negative = self.eat("-");
                    let (tok, text) = self.peek();
                    (tok == Tok::Number).then(|| {
                        self.next();
                        number(base, text, negative)
                    })
                };
                let low = bound();
                let exclusive = self.eat("..<");
                assert!(exclusive || self.eat(".."), "a range at {}", self.place());
                let high = bound();
                let inclusive = !exclusive;
                conditions.push(
                    if [Ty::INT, Ty::DECIMAL, Ty::FLOAT, Ty::DURATION].contains(&base) {
                        Condition::Range {
                            low,
                            high,
                            inclusive,
                        }
                    } else {
                        let count = |bound: Option<Number>| {
                            bound.map(|bound| match bound {
                                Number::Int(count) => count,
                                _ => panic!("a count is an int"),
                            })
                        };
                        Condition::Count {
                            low: count(low),
                            high: count(high),
                            inclusive,
                        }
                    },
                );
            }
            self.eat(",");
        }
        self.types(|t| t.refined(ty, &conditions))
    }

    /// The fields of a record type written in place, up to `end`.
    fn fields(&self, end: &str) -> Ty {
        let (mut fields, mut names) = (Vec::new(), Vec::new());
        while !self.eat(end) {
            let name = self.word();
            let place = self.mentions.borrow().len();
            names.push((place + names.len(), name));
            let presence = if self.eat("?") {
                Presence::Optional
            } else {
                Presence::Required
            };
            self.expect(":");
            fields.push(Field::new(name.symbol, self.ty().ty, presence));
            self.eat(",");
        }
        let of = self.types(|t| t.record(&fields));
        for (place, name) in names {
            let name = Mention::Field { of, name };
            self.mentions.borrow_mut().insert(place, name);
        }
        of
    }

    /// `T.{ … }`, after the `.{`.
    fn projection(&self, ty: Ty) -> Ty {
        let mut fields = Vec::new();
        while !self.eat("}") {
            if self.eat("...") {
                let other = self.ty().ty;
                fields.extend(self.fields_of(other));
                self.eat(",");
                continue;
            }
            let name = self.word();
            let field = Mention::Field { of: ty, name };
            self.mentions.borrow_mut().push(field);
            let name = name.symbol;
            let optional = self.eat("?");
            let nested = self.eat(".{");
            let table = self.types(|t| t.row_table(ty));
            let relation = table.and_then(|def| self.relation(def, name));
            let (value, presence) = match relation {
                Some((row, maybe, many)) if nested => {
                    let mut value = self.projection(row);
                    if many {
                        value = self.types(|t| t.list(value));
                    } else if maybe {
                        value = self.types(|t| t.nullable(value));
                    }
                    (value, Presence::Required)
                }
                _ => {
                    let fields = self.fields_of(ty);
                    let field = fields.iter().find(|f| f.name == name).expect("a field");
                    let value = if nested {
                        self.projection(field.ty)
                    } else {
                        field.ty
                    };
                    (value, field.presence())
                }
            };
            let presence = if optional {
                Presence::Optional
            } else {
                presence
            };
            fields.push(Field::new(name, value, presence));
            self.eat(",");
        }
        self.types(|t| t.record(&fields))
    }

    /// The row type of a relation, whether it may be missing, and whether it
    /// is one to many.
    pub(super) fn relation(&self, table: DefId, name: Symbol) -> Option<(Ty, bool, bool)> {
        self.types(|t| {
            let decl = t.table(table)?;
            let (target, maybe, many) = match decl.column(name) {
                Some(column) => match column.kind {
                    ColumnKind::ToOne { target, .. } => (target, t.is_nullable(column.ty), false),
                    ColumnKind::Stored => return None,
                },
                None => (decl.to_many(name)?.target, false, true),
            };
            Some((t.declared(target, &[]), maybe, many))
        })
    }

    // ── Declarations ───────────────────────────────────────────────────────

    /// Finds the declarations of a file, those in groups and clients too.
    pub(super) fn items(&mut self, source: usize, parent: Parent) {
        self.source.set(source);
        let mut at = 0;
        let end = self.sources[source].text.len();
        self.items_in(source, &mut at, end, parent, true);
    }

    fn items_in(&mut self, source: usize, at: &mut usize, end: usize, parent: Parent, top: bool) {
        let text = self.sources[source].text;
        loop {
            let (tok, start, mut after) = token(text, *at);
            if tok == Tok::End || start >= end {
                return;
            }
            let mut word = &text[start..after];
            let mut header = start;
            let visibility = match word {
                "pub" => Visibility::Public,
                "private" => Visibility::File,
                _ => Visibility::Module,
            };
            if visibility != Visibility::Module {
                (_, header, after) = token(text, after);
                word = &text[header..after];
            }
            // It ends where a line ends outside of every bracket.
            let mut stop = after;
            loop {
                let (tok, from, to) = token(text, stop);
                let found = &text[from..to];
                if tok == Tok::End || from >= end || text[stop..from].contains('\n') {
                    break;
                }
                stop = if ["(", "[", "{", ".{"].contains(&found) {
                    closing(text, from)
                } else {
                    to
                };
            }
            *at = stop;
            let in_library = parent_is_library(parent);
            if ["prelude", "module", "require"].contains(&word) && (in_library || !top) {
                if word != "require" {
                    // The rest of the line: a label, or the path of a module.
                    let name = self.sym(text[after..stop].trim());
                    let part = if word == "prelude" {
                        LibraryPart::Prelude(name)
                    } else {
                        LibraryPart::Module(name)
                    };
                    let mut inner = stop;
                    let next = ["\nprelude ", "\nmodule "]
                        .iter()
                        .filter_map(|word| text[stop..].find(word))
                        .min()
                        .map_or(text.len(), |n| stop + n);
                    self.items_in(source, &mut inner, next, Parent::Library(part), top);
                    *at = next;
                }
                continue;
            }
            self.item(
                source,
                word,
                visibility,
                [start, header, after, stop],
                parent,
            );
        }
    }

    fn item(
        &mut self,
        source: usize,
        word: &str,
        visibility: Visibility,
        [start, header, after, end]: [usize; 4],
        parent: Parent,
    ) {
        let text = self.sources[source].text;
        let (tok, from, to) = token(text, after);
        let named = ![
            "use", "on", "test", "group", "get", "post", "put", "patch", "delete", "ws",
        ]
        .contains(&word);
        let name = (named && tok == Tok::Word).then(|| Name {
            symbol: self.sym(&text[from..to]),
            span: self.span(from, to),
        });
        let of = match tok {
            Tok::Text => format!(" {}", text[from..to].trim_matches('"')),
            Tok::Word if word != "group" => format!(" {}", &text[from..to]),
            _ => String::new(),
        };
        let what = &format!("{word}{of}");
        if let (Parent::Library(part), "fn") = (parent, word) {
            if visibility != Visibility::Public {
                // An entry is no definition.
                self.library.push((part, source, from, end));
                return;
            }
            // The function that a `prelude` entry runs. Its name is the
            // entry's, so nothing finds it by name.
            let what = &text[from..to];
            let span = self.span(start, end);
            let def = self
                .p
                .borrow_mut()
                .def(parent, name, what, span, visibility);
            self.items.push(Item {
                source,
                def,
                word: word.into(),
                start: header,
                end,
            });
            self.preludes.push((part, what.to_owned(), def));
            return;
        }
        let span = self.span(start, end);
        let visibility = if parent_is_library(parent) {
            Visibility::Public
        } else {
            visibility
        };
        let def = self
            .p
            .borrow_mut()
            .def(parent, name, what, span, visibility);
        if let Some(name) = name {
            let name = self.show(name.symbol);
            let key = match parent {
                Parent::Def(client) => {
                    let client = self.p.borrow().program().def(client).name.unwrap().symbol;
                    format!("{}.{name}", self.show(client))
                }
                _ => name,
            };
            let twice = self.defs.borrow_mut().insert(key, def);
            assert!(twice.is_none(), "the fixtures use a name once: {what}");
        }
        self.items.push(Item {
            source,
            def,
            word: word.into(),
            start: header,
            end,
        });
        if ["group", "client"].contains(&word) {
            let mut open = after;
            loop {
                let (_, from, to) = token(text, open);
                match &text[from..to] {
                    "with" => open = closing(text, token(text, to).1),
                    "{" => {
                        let mut inner = to;
                        self.items_in(source, &mut inner, end - 1, Parent::Def(def), false);
                        break;
                    }
                    _ => open = to,
                }
            }
        }
    }

    /// Declares the types among the items, so that headers can name them.
    pub(super) fn declare(&mut self) {
        for item in self.items.clone() {
            self.go(&item);
            let kind = match item.word.as_str() {
                "type" => {
                    let text = &self.text()[item.start..item.end];
                    let body = text.find('{').unwrap_or(usize::MAX);
                    let alias = text.find('=').is_some_and(|at| at < body);
                    if alias {
                        DeclKind::Alias
                    } else {
                        DeclKind::Record
                    }
                }
                "enum" => DeclKind::Enum,
                "error" => DeclKind::Error,
                "table" => DeclKind::Table,
                "opaque" => DeclKind::Opaque,
                _ => continue,
            };
            self.next();
            let name = self.next().1;
            let params = self.angle();
            let params: Vec<&str> = params.iter().map(String::as_str).collect();
            self.types(|t| t.declare(item.def, kind, name, &params));
        }
    }

    fn go(&self, item: &Item) {
        self.source.set(item.source);
        self.at.set(item.start);
        self.owner.set(Some(item.def));
        self.type_params.borrow_mut().clear();
        self.mentions.borrow_mut().clear();
    }

    /// `<A, B>`, if there is one.
    fn angle(&self) -> Vec<String> {
        let mut names = Vec::new();
        if self.eat("<") {
            while !self.eat(">") {
                names.push(self.next().1.to_owned());
                self.eat(",");
            }
        }
        names
    }

    /// Reads the headers in order. What a to-many relation leads through is
    /// known only when every table has been read.
    /// So the tables of a fixture stand before every type that projects one.
    pub(super) fn headers(&mut self) {
        self.entries();
        let mut tables = Vec::new();
        let last = self.items.iter().rposition(|item| item.word == "table");
        for (n, item) in self.items.clone().into_iter().enumerate() {
            self.go(&item);
            self.next();
            let kind = self.header(&item, &mut tables);
            {
                let mut p = self.p.borrow_mut();
                p.set_kind(item.def, kind);
                p.set_mentions(item.def, self.mentions.take());
            }
            if Some(n) == last {
                self.relations(std::mem::take(&mut tables));
            }
        }
        assert_eq!(self.types(Types::settle), []);
    }

    fn relations(&self, tables: Vec<Draft>) {
        let known: BTreeMap<DefId, Vec<Column>> = tables
            .iter()
            .map(|(def, table, _)| (*def, table.columns.clone()))
            .collect();
        for (def, mut table, many) in tables {
            for (name, target, via) in many {
                let to = |table: DefId, target: DefId| {
                    let mut found = known[&table].iter().filter(
                        |c| matches!(c.kind, ColumnKind::ToOne { target: t, .. } if t == target),
                    );
                    let one = found.next().expect("a relation back").name;
                    assert!(found.next().is_none(), "one relation back");
                    one
                };
                let via = match via {
                    None => Via::Field(to(target, def)),
                    Some(Ok(field)) => Via::Field(field),
                    Some(Err(join)) => Via::Table {
                        table: join,
                        near: to(join, def),
                        far: to(join, target),
                    },
                };
                table.many.push(ToMany { name, target, via });
            }
            self.types(|t| t.set_contents(def, Contents::Table(table)));
        }
    }

    /// The fields of a record or row type whose contents are read, whether
    /// or not all others are.
    fn fields_of(&self, ty: Ty) -> Vec<Field> {
        self.types(|t| {
            let mut ty = ty;
            while let TyKind::Declared(def, _) = t.kind(ty) {
                ty = match t.contents(def).expect("declared further up") {
                    Contents::Alias(to) => *to,
                    Contents::Record(record) => record.fields,
                    _ => break,
                };
            }
            t.fields(ty).expect("a record").to_vec()
        })
    }

    fn site(
        &self,
        kind: SiteKind,
        (start, end): (usize, usize),
        expected: Option<Ty>,
        params: &[(Symbol, Ty, Span, LocalOrigin)],
    ) -> SiteId {
        let def = self.owner.get().expect("a declaration");
        let site = self.p.borrow_mut().site(def, kind, self.span(start, end));
        let key = self.types(|t| t.label(site).to_owned());
        let place = Place {
            owner: BodyOwner::Site(site),
            def,
            kind: kind.body_kind(),
            source: self.source.get(),
            start,
            end,
            params: params.to_vec(),
            expected,
            done: false,
        };
        self.places.borrow_mut().push((key, place));
        site
    }

    /// The place of the body of a declaration, which begins here.
    fn body_place(
        &self,
        item: &Item,
        kind: BodyKind,
        params: Vec<(Symbol, Ty, Span, LocalOrigin)>,
        expected: Option<Ty>,
    ) {
        let key = self.types(|t| t.path(item.def).to_owned());
        let start = token(self.text(), self.at.get()).1;
        let place = Place {
            owner: BodyOwner::Def(item.def),
            def: item.def,
            kind,
            source: item.source,
            start,
            end: item.end,
            params,
            expected,
            done: false,
        };
        self.places.borrow_mut().push((key, place));
    }

    /// `(a: T = e, …)`, after the `(`.
    fn params(&self, owner: ParamOwner) -> Vec<Param> {
        let mut params: Vec<Param> = Vec::new();
        while !self.eat(")") {
            let updated = self.eat("var");
            let rest = self.eat("...");
            let name = self.word();
            let word = self.show(name.symbol);
            let nothing = Span::empty(name.span.file, name.span.end());
            let (form, type_span) = if rest {
                let form = if word == "job" {
                    ParamForm::JobRest
                } else {
                    ParamForm::ContextRest
                };
                (form, nothing)
            } else {
                self.expect(":");
                let place = self.at.get();
                match self.peek().1 {
                    "job" => {
                        self.next();
                        (ParamForm::Job, nothing)
                    }
                    "type" => {
                        self.next();
                        self.expect("<");
                        let of = self.next().1;
                        let ty = self.type_params.borrow()[of];
                        let param = self.types(|t| match t.kind(ty) {
                            TyKind::Param(param) => param,
                            _ => panic!("a type parameter"),
                        });
                        self.expect(">");
                        (ParamForm::Type(param.index), nothing)
                    }
                    _ => {
                        let first = self.ty();
                        let mut members = vec![first.ty];
                        while self.eat("|") {
                            members.push(self.ty().ty);
                        }
                        let form = match members[..] {
                            [ty] if updated => ParamForm::Updated(ty),
                            [ty] => ParamForm::Value(ty),
                            _ => ParamForm::Choice(members),
                        };
                        let start = token(self.text(), place).1;
                        (form, self.span(start, self.at.get()))
                    }
                }
            };
            let default = if self.eat("=") {
                let place = self.skip_expr(&[]);
                let n = u32::try_from(params.len()).unwrap();
                let expected = match &form {
                    ParamForm::Value(ty) => Some(*ty),
                    ParamForm::Choice(members) => Some(members[0]),
                    _ => None,
                };
                match owner {
                    ParamOwner::Def(_) => ParamDefault::Site(self.site(
                        SiteKind::ParamDefault(n),
                        place,
                        expected,
                        &earlier(&params),
                    )),
                    ParamOwner::Entry(entry) => {
                        let key = format!("{}#{n}", self.types(|t| t.show_entry(entry)));
                        let place = Place {
                            owner: BodyOwner::EntryDefault { entry, param: n },
                            def: DefId::new(0),
                            kind: BodyKind::Default,
                            source: self.source.get(),
                            start: place.0,
                            end: place.1,
                            params: Vec::new(),
                            expected,
                            done: false,
                        };
                        self.places.borrow_mut().push((key, place));
                        ParamDefault::Entry
                    }
                }
            } else {
                ParamDefault::None
            };
            params.push(Param {
                name,
                form,
                type_span,
                default,
            });
            self.eat(",");
        }
        params
    }

    fn signature(&self, owner: ParamOwner) -> Signature {
        let mut type_params = Vec::new();
        if self.eat("<") {
            while !self.eat(">") {
                let name = self.word();
                let bound = self.eat(":").then(|| {
                    let word = self.next().1;
                    *crate::ty::Bound::ALL
                        .iter()
                        .find(|bound| bound.name() == word)
                        .unwrap()
                });
                let index = u32::try_from(type_params.len()).unwrap();
                let ty = self.types(|t| {
                    t.param(TypeParam {
                        owner,
                        index,
                        name: name.symbol,
                    })
                });
                self.type_params
                    .borrow_mut()
                    .insert(self.show(name.symbol), ty);
                type_params.push(TypeParamDecl { name, bound });
                self.eat(",");
            }
        }
        self.expect("(");
        let params = self.params(owner);
        let result = if self.eat("->") {
            ResultType::Written(self.ty())
        } else {
            ResultType::Inferred(None)
        };
        Signature {
            type_params,
            params,
            result,
        }
    }

    fn route_path(&self) -> RoutePath {
        let (tok, text, span) = self.next();
        assert_eq!(tok, Tok::Text);
        let mut segments = Vec::new();
        let mut at = span.start() as usize + 1;
        for part in text
            .trim_matches('"')
            .split('/')
            .skip(1)
            .filter(|part| !part.is_empty())
        {
            at += 1;
            let name = |text: &str, at: usize| Name {
                symbol: self.sym(text),
                span: self.span(at, at + text.len()),
            };
            segments.push(
                match part
                    .strip_prefix('{')
                    .and_then(|part| part.strip_suffix('}'))
                {
                    None => Segment::Literal {
                        text: part.into(),
                        span: self.span(at, at + part.len()),
                    },
                    Some(inner) => match (inner.strip_suffix("..."), inner.split_once('.')) {
                        (Some(rest), _) => Segment::Rest(name(rest, at + 1)),
                        (None, Some((param, field))) => Segment::Param {
                            name: name(param, at + 1),
                            field: Some(name(field, at + 2 + param.len())),
                        },
                        (None, None) => Segment::Param {
                            name: name(inner, at + 1),
                            field: None,
                        },
                    },
                },
            );
            at += part.len();
        }
        RoutePath { segments, span }
    }

    /// `with { … }`, if it comes next.
    fn options(&self) -> Vec<OptionDecl> {
        let mut options = Vec::new();
        if self.eat("with") {
            self.expect("{");
            while !self.eat("}") {
                let name = self.word();
                self.expect(":");
                let place = self.skip_expr(&[]);
                let expected = match self.show(name.symbol).as_str() {
                    "public" | "safe" | "transaction" | "idempotent" => Some(Ty::BOOL),
                    "retries" | "concurrency" | "max_body" => Some(Ty::INT),
                    "timeout" | "backoff" | "unique" => Some(Ty::DURATION),
                    "queue" | "name" | "host" => Some(Ty::STR),
                    _ => None,
                };
                let site = self.site(SiteKind::Option(name.symbol), place, expected, &[]);
                options.push(OptionDecl { name, site });
                self.eat(",");
            }
        }
        options
    }

    /// `a.b.c`, and what its last name stands for.
    fn header_ref(&self) -> HeaderRef {
        let first = self.word();
        let mut span = first.span;
        let mut last = self.show(first.symbol);
        let mut path = None;
        while self.eat(".") {
            let next = self.word();
            span = span.cover(next.span);
            path = Some(std::mem::replace(&mut last, self.show(next.symbol)));
        }
        let text = &self.text()[span.start() as usize..span.end() as usize];
        let name = Name {
            symbol: self.sym(text),
            span,
        };
        let known = self.defs.borrow().get(&last).copied();
        let target = known.map_or(Target::Error, |def| {
            self.is_seen(path.as_deref(), &last, def);
            Target::Def(def)
        });
        HeaderRef { name, target }
    }

    pub(super) fn signature_of(&self, target: Target) -> Signature {
        let Target::Def(def) = target else {
            panic!("a function")
        };
        self.p
            .borrow()
            .program()
            .def(def)
            .kind
            .signature()
            .expect("a function above")
            .clone()
    }

    /// The header of a declaration. A function after `=>` has to stand before.
    fn header(&self, item: &Item, tables: &mut Vec<Draft>) -> DefKind {
        let def = item.def;
        match item.word.as_str() {
            "use" => self.use_decl(),
            "let" => {
                self.word();
                let written = self.eat(":").then(|| self.ty());
                self.expect("=");
                self.body_place(item, BodyKind::Let, Vec::new(), written.map(|w| w.ty));
                DefKind::Let(LetDecl {
                    written,
                    ty: written.map(|w| w.ty),
                    order: None,
                })
            }
            "fn" if matches!(self.p.borrow().program().def(def).parent, Parent::Def(_)) => {
                self.word();
                let signature = self.signature(ParamOwner::Def(def));
                self.expect("=");
                let verb = verb(self.next().1);
                let path = self.route_path();
                let origins = vec![None; signature.params.len()];
                let options = self.options();
                let signature = match signature.result {
                    ResultType::Inferred(_) => Signature {
                        result: ResultType::Inferred(Some(Ty::VOID)),
                        ..signature
                    },
                    ResultType::Written(_) => signature,
                };
                DefKind::ClientFn(ClientFnDecl {
                    signature,
                    verb,
                    path,
                    origins,
                    options,
                    errors: None,
                    effects: None,
                })
            }
            "fn" => {
                let name = self.word().symbol;
                let signature = self.signature(ParamOwner::Def(def));
                let expected = signature.result.ty();
                self.body_place(
                    item,
                    BodyKind::Function,
                    locals(&signature.params),
                    expected,
                );
                let component = self
                    .show(name)
                    .starts_with(|c: char| c.is_ascii_uppercase());
                DefKind::Function(FunctionDecl {
                    signature,
                    component,
                })
            }
            "type" | "enum" | "error" | "opaque" => self.type_header(item),
            "table" => {
                let (draft, parts) = self.table_header(def);
                tables.push(draft);
                DefKind::Table(TypeDecl { parts })
            }
            "group" => {
                let path = (self.peek().0 == Tok::Text).then(|| self.route_path());
                let options = self.options();
                let members = self.group_members(item);
                DefKind::Group(GroupDecl {
                    path,
                    options,
                    members,
                })
            }
            "context" => {
                self.word();
                self.expect(":");
                let ty = self.ty();
                self.body_place(item, BodyKind::Context, Vec::new(), Some(ty.ty));
                DefKind::Context(ContextDecl { ty })
            }
            "job" => {
                self.word();
                let mut signature = self.signature(ParamOwner::Def(def));
                signature.result = ResultType::Inferred(Some(Ty::VOID));
                let options = self.options();
                self.body_place(
                    item,
                    BodyKind::Job,
                    locals(&signature.params),
                    Some(Ty::VOID),
                );
                DefKind::Job(JobDecl { signature, options })
            }
            "on" => {
                let event = self.header_ref();
                let Target::Def(of) = event.target else {
                    panic!("an event")
                };
                let ty = self.types(|t| t.declared(of, &[]));
                let param = self.eat("(").then(|| {
                    let name = self.word();
                    self.expect(")");
                    name
                });
                let options = self.options();
                let handler = self.eat("=>").then(|| self.handler());
                let params = match (param, handler) {
                    (Some(name), _) => vec![(name.symbol, ty, name.span, LocalOrigin::Param(0))],
                    (None, Some((handler, _))) => locals(&self.signature_of(handler.target).params),
                    (None, None) => panic!("an event or a handler"),
                };
                self.body_place(item, BodyKind::Handler, params, Some(Ty::VOID));
                let handler = handler.map(|(handler, _)| handler);
                DefKind::On(OnDecl {
                    event,
                    param,
                    options,
                    handler,
                })
            }
            "client" => {
                self.word();
                let options = self.options();
                let functions = self.members(def);
                DefKind::Client(ClientDecl { options, functions })
            }
            "test" => {
                let title = self.next().1;
                let title = ryo_syntax::lex::string_value(title).into();
                self.body_place(item, BodyKind::Test, Vec::new(), Some(Ty::VOID));
                DefKind::Test(TestDecl { title })
            }
            verb => self.route(item, self::verb(verb)),
        }
    }

    /// The function after `=>`; the reader stays before it, for its name is
    /// the place of the call that is the body.
    fn handler(&self) -> (HeaderRef, usize) {
        let start = self.at.get();
        let handler = self.header_ref();
        self.at.set(start);
        (handler, start)
    }

    fn members(&self, parent: DefId) -> Vec<DefId> {
        let p = self.p.borrow();
        let defs = p.program().defs().iter();
        defs.filter(|(_, def)| def.parent == Parent::Def(parent))
            .map(|(id, _)| id)
            .collect()
    }

    fn group_members(&self, item: &Item) -> Vec<GroupMember> {
        self.expect("{");
        let mut members: Vec<(u32, GroupMember)> = self
            .members(item.def)
            .into_iter()
            .map(|def| {
                let start = self.p.borrow().program().def(def).span.start();
                (start, GroupMember::Def(def))
            })
            .collect();
        let inner: Vec<Span> = {
            let p = self.p.borrow();
            members
                .iter()
                .map(|(_, member)| match member {
                    GroupMember::Def(def) => p.program().def(*def).span,
                    GroupMember::Guard(_) => unreachable!(),
                })
                .collect()
        };
        while self.peek().1 != "}" {
            let start = token(self.text(), self.at.get()).1;
            match inner.iter().find(|span| span.start() as usize == start) {
                Some(span) => self.at.set(span.end() as usize),
                None => {
                    self.expect("require");
                    let (_, end) = self.skip_expr(&[]);
                    let site = self.site(SiteKind::Guard, (start, end), Some(Ty::VOID), &[]);
                    members.push((u32::try_from(start).unwrap(), GroupMember::Guard(site)));
                }
            }
        }
        members.sort_by_key(|(start, _)| *start);
        members.into_iter().map(|(_, member)| member).collect()
    }

    fn route(&self, item: &Item, verb: Verb) -> DefKind {
        let path = self.route_path();
        let mut params: Vec<RouteParam> = Vec::new();
        let mut seen: Vec<(Symbol, Ty, Span, LocalOrigin)> = Vec::new();
        if self.eat("(") {
            while !self.eat(")") {
                let name = self.word();
                self.expect(":");
                let ty = self.ty();
                let n = u32::try_from(params.len()).unwrap();
                let before: Vec<_> = seen
                    .iter()
                    .zip(0..)
                    .map(|(&(name, ty, span, _), n)| (name, ty, span, LocalOrigin::Earlier(n)))
                    .collect();
                let scope = self.eat("in").then(|| {
                    let place = self.skip_expr(&["="]);
                    self.site(SiteKind::Scope(n), place, None, &before)
                });
                let default = self.eat("=").then(|| {
                    let place = self.skip_expr(&[]);
                    self.site(SiteKind::ParamDefault(n), place, Some(ty.ty), &before)
                });
                seen.push((name.symbol, ty.ty, name.span, LocalOrigin::Param(n)));
                params.push(RouteParam {
                    name,
                    ty,
                    scope,
                    default,
                    origin: None,
                });
                self.eat(",");
            }
        }
        let options = self.options();
        let handler = self.eat("=>").then(|| self.handler().0);
        if let Some(handler) = &handler {
            let known = matches!(handler.target, Target::Def(_));
            let own = known.then(|| self.signature_of(handler.target).params);
            for param in own.into_iter().flatten() {
                let ty = TypeRef {
                    ty: param.ty().unwrap(),
                    span: param.type_span,
                };
                let n = u32::try_from(params.len()).unwrap();
                seen.push((
                    param.name.symbol,
                    ty.ty,
                    param.name.span,
                    LocalOrigin::Param(n),
                ));
                // The default stays with the function: a call that leaves the
                // argument out runs it.
                let default = None;
                params.push(RouteParam {
                    name: param.name,
                    ty,
                    scope: None,
                    default,
                    origin: None,
                });
            }
        }
        // What a socket's body yields is not used (§7.2(2)).
        let expected = (verb == Verb::Ws).then_some(Ty::VOID);
        self.body_place(item, BodyKind::Route, seen, expected);
        DefKind::Route(RouteDecl {
            verb,
            path,
            params,
            options,
            handler,
        })
    }

    fn use_decl(&self) -> DefKind {
        let mut path = self.word();
        while self.eat(".") {
            path.span = path.span.cover(self.word().span);
        }
        let text = &self.text()[path.span.start() as usize..path.span.end() as usize];
        path.symbol = self.sym(text);
        // Without `std` before it, a path finds a module of the library too.
        let is_root = text == "std";
        let full = if is_root {
            text.into()
        } else {
            format!("std.{text}")
        };
        let is_named = |label: Symbol| self.show(label) == full;
        let in_library = self
            .known
            .keys()
            .any(|entry| matches!(entry.part, LibraryPart::Module(label) if is_named(label)));
        let names = self.eat(".{").then(|| {
            let mut names = Vec::new();
            while !self.eat("}") {
                let name = self.word();
                let text = self.show(name.symbol);
                let entry = if is_root {
                    text.clone()
                } else {
                    format!("{}.{text}", self.show(path.symbol))
                };
                let entry = self.entry_names.borrow().get(&entry).copied();
                let target = match (self.defs.borrow().get(&text), entry) {
                    (Some(&def), _) => {
                        self.is_seen(Some(&self.show(path.symbol)), &text, def);
                        Target::Def(def)
                    }
                    (None, Some(entry)) => Target::Entry(entry),
                    (None, None) => Target::Error,
                };
                names.push(HeaderRef { name, target });
                self.eat(",");
            }
            names
        });
        let own = {
            let p = self.p.borrow();
            let mut modules = p.program().modules().iter();
            modules
                .find(|(_, module)| &*module.path == text)
                .map(|(id, _)| id)
        };
        let module = match own {
            Some(id) => UseModule::Module(id),
            None if in_library || is_root => UseModule::Library(self.sym(&full)),
            None => {
                assert!(text.starts_with("nowhere"), "no module {text}");
                UseModule::Error
            }
        };
        DefKind::Use(UseDecl {
            path,
            module,
            names,
        })
    }

    fn own_params(&self, def: DefId, parts: &mut Vec<HeaderPart>) {
        if self.eat("<") {
            let mut index = 0;
            while !self.eat(">") {
                let name = self.word();
                let ty = self.types(|t| t.decl_param(def, index));
                self.type_params
                    .borrow_mut()
                    .insert(self.show(name.symbol), ty);
                let (kind, span) = (PartKind::TypeParam, name.span);
                parts.push(HeaderPart {
                    kind,
                    name: Some(name),
                    ty: None,
                    span,
                });
                index += 1;
                self.eat(",");
            }
        }
    }

    /// Fields of a declared type up to `end`, with spreads and invariants.
    fn own_fields(
        &self,
        end: &str,
        of: PartKind,
        parts: &mut Vec<HeaderPart>,
    ) -> (Ty, Vec<Invariant>) {
        let (mut fields, mut invariants) = (Vec::new(), Vec::new());
        let case = match of {
            PartKind::Field(case) => case,
            _ => None,
        };
        while !self.eat(end) {
            let start = token(self.text(), self.at.get()).1;
            if self.eat("...") {
                let ty = self.ty();
                fields.extend(self.fields_of(ty.ty));
                let span = self.span(start, self.at.get());
                parts.push(HeaderPart {
                    kind: PartKind::Spread,
                    name: None,
                    ty: Some(ty),
                    span,
                });
            } else if self.peek().1 == "require" {
                invariants.push(self.invariant(parts));
            } else {
                let name = self.word();
                let optional = self.eat("?");
                self.expect(":");
                let ty = self.ty();
                let presence = if self.eat("=") {
                    let place = self.skip_expr(&[]);
                    let kind = SiteKind::FieldDefault {
                        case,
                        field: name.symbol,
                    };
                    let site = self.site(kind, place, Some(ty.ty), &[]);
                    Presence::Default(self.types(|t| t.site_use(site, &[])))
                } else if optional {
                    Presence::Optional
                } else {
                    Presence::Required
                };
                fields.push(Field::new(name.symbol, ty.ty, presence));
                let span = self.span(start, self.at.get());
                parts.push(HeaderPart {
                    kind: of,
                    name: Some(name),
                    ty: Some(ty),
                    span,
                });
            }
            self.eat(",");
        }
        (self.types(|t| t.record(&fields)), invariants)
    }

    fn invariant(&self, parts: &mut Vec<HeaderPart>) -> Invariant {
        let start = self.expect("require").start() as usize;
        let place = self.skip_expr(&["else"]);
        let site = self.site(SiteKind::Invariant, place, Some(Ty::BOOL), &[]);
        self.expect("else");
        let message = ryo_syntax::lex::string_value(self.next().1).into();
        let span = self.span(start, self.at.get());
        parts.push(HeaderPart {
            kind: PartKind::Invariant,
            name: None,
            ty: None,
            span,
        });
        Invariant { site, message }
    }

    fn type_header(&self, item: &Item) -> DefKind {
        let def = item.def;
        let mut parts = Vec::new();
        self.word();
        self.own_params(def, &mut parts);
        let kind = self.types(|t| t.decl_kind(def)).expect("declared");
        let contents = match kind {
            DeclKind::Alias => {
                self.expect("=");
                let ty = self.ty();
                let (kind, span) = (PartKind::Alias, ty.span);
                parts.push(HeaderPart {
                    kind,
                    name: None,
                    ty: Some(ty),
                    span,
                });
                Contents::Alias(ty.ty)
            }
            DeclKind::Record => {
                self.expect("{");
                let (fields, invariants) = self.own_fields("}", PartKind::Field(None), &mut parts);
                Contents::Record(RecordDecl { fields, invariants })
            }
            DeclKind::Enum => {
                self.expect("{");
                let mut cases = Vec::new();
                while !self.eat("}") {
                    let name = self.word();
                    let n = u32::try_from(cases.len()).unwrap();
                    let part = parts.len();
                    let (kind, span) = (PartKind::Case, name.span);
                    parts.push(HeaderPart {
                        kind,
                        name: Some(name),
                        ty: None,
                        span,
                    });
                    let payload = if self.eat("(") {
                        self.own_fields(")", PartKind::Field(Some(n)), &mut parts).0
                    } else {
                        self.types(|t| t.record(&[]))
                    };
                    parts[part].span = self.span(name.span.start() as usize, self.at.get());
                    cases.push(CaseDecl {
                        name: name.symbol,
                        payload,
                    });
                    self.eat(",");
                }
                Contents::Enum(cases)
            }
            DeclKind::Error => {
                let fields = if self.eat("(") {
                    self.own_fields(")", PartKind::Field(None), &mut parts).0
                } else {
                    self.types(|t| t.record(&[]))
                };
                self.expect("->");
                let (_, status, span) = self.next();
                parts.push(HeaderPart {
                    kind: PartKind::Status,
                    name: None,
                    ty: None,
                    span,
                });
                Contents::Error(ErrorDecl {
                    status: status.parse().unwrap(),
                    fields,
                })
            }
            DeclKind::Opaque => {
                let kind = if self.eat("handle") {
                    Kind::Handle
                } else {
                    self.expect("data");
                    Kind::Data
                };
                let encodable = kind == Kind::Data && !self.eat("noencode");
                let fields = self
                    .eat("{")
                    .then(|| self.own_fields("}", PartKind::Field(None), &mut parts).0);
                Contents::Opaque(OpaqueDecl {
                    kind,
                    encodable,
                    fields,
                })
            }
            DeclKind::Table => unreachable!("read elsewhere"),
        };
        self.types(|t| t.set_contents(def, contents));
        let decl = TypeDecl { parts };
        match kind {
            DeclKind::Enum => DefKind::Enum(decl),
            DeclKind::Error => DefKind::Error(decl),
            DeclKind::Opaque => DefKind::Opaque(decl),
            DeclKind::Alias | DeclKind::Record | DeclKind::Table => DefKind::Type(decl),
        }
    }

    fn stored_name(&self, parts: &mut Vec<HeaderPart>) -> Option<Symbol> {
        self.eat("as").then(|| {
            let (_, text, span) = self.next();
            let symbol = self.sym(&ryo_syntax::lex::string_value(text));
            let name = Some(Name { symbol, span });
            parts.push(HeaderPart {
                kind: PartKind::StoredName,
                name,
                ty: None,
                span,
            });
            symbol
        })
    }

    fn table_header(&self, def: DefId) -> (Draft, Vec<HeaderPart>) {
        let mut parts = Vec::new();
        self.word();
        let stored_name = self.stored_name(&mut parts);
        let mut table = TableDecl {
            stored_name,
            key: TableKey::Generated,
            columns: Vec::new(),
            many: Vec::new(),
            uniques: Vec::new(),
            indexes: Vec::new(),
            policies: Vec::new(),
            invariants: Vec::new(),
        };
        let mut many = Vec::new();
        self.expect("{");
        while !self.eat("}") {
            let start = token(self.text(), self.at.get()).1;
            let after = |at: usize| {
                let (_, _, end) = token(self.text(), at);
                let (_, from, to) = token(self.text(), end);
                &self.text()[from..to]
            };
            let word = self.peek().1;
            let column = after(self.at.get()) == ":";
            match word {
                "require" => table.invariants.push(self.invariant(&mut parts)),
                "index" | "unique" if !column => {
                    self.next();
                    self.expect("(");
                    let (mut columns, mut names) = (Vec::new(), Vec::new());
                    while !self.eat(")") {
                        let name = self.word();
                        let is_it = |c: &Column| c.name == name.symbol;
                        let at = table.columns.iter().position(is_it).unwrap();
                        columns.push(u32::try_from(at).unwrap());
                        let (kind, span) = (PartKind::KeyColumn, name.span);
                        names.push(HeaderPart {
                            kind,
                            name: Some(name),
                            ty: None,
                            span,
                        });
                        self.eat(",");
                    }
                    let index = word == "index";
                    let list = if index {
                        &mut table.indexes
                    } else {
                        &mut table.uniques
                    };
                    list.push(columns);
                    let kind = if index {
                        PartKind::Index
                    } else {
                        PartKind::Unique
                    };
                    let span = self.span(start, self.at.get());
                    parts.push(HeaderPart {
                        kind,
                        name: None,
                        ty: None,
                        span,
                    });
                    parts.extend(names);
                }
                "policy" if !column => {
                    self.next();
                    let action = match self.next().1 {
                        "read" => PolicyAction::Read,
                        "write" => PolicyAction::Write,
                        _ => PolicyAction::Create,
                    };
                    self.expect("=");
                    let place = self.skip_expr(&[]);
                    let it = self.sym("it");
                    let row = self.types(|t| t.declared(def, &[]));
                    let origin = LocalOrigin::It(ItRole::PolicyRow);
                    let param = (it, row, self.span(place.0, place.1), origin);
                    let site = self.site(SiteKind::Policy(action), place, Some(Ty::BOOL), &[param]);
                    table.policies.push(Policy { action, site });
                    let (kind, span) = (PartKind::Policy(action), self.span(start, place.1));
                    parts.push(HeaderPart {
                        kind,
                        name: None,
                        ty: None,
                        span,
                    });
                }
                _ => self.column(start, &mut table, &mut many, &mut parts),
            }
            self.eat(",");
        }
        ((def, table, many), parts)
    }

    fn column(
        &self,
        start: usize,
        table: &mut TableDecl,
        many: &mut Vec<DraftMany>,
        parts: &mut Vec<HeaderPart>,
    ) {
        let name = self.word();
        self.expect(":");
        let written = self.ty();
        let ty = written.ty;
        let row = |ty: Ty| self.types(|t| t.row_table(t.without_null(ty)));
        let element = self.types(|t| match t.kind(ty) {
            TyKind::List(element) => Some(element),
            _ => None,
        });
        if let Some(target) = element.and_then(row) {
            let part = parts.len();
            let span = written.span;
            let kind = PartKind::ToMany;
            parts.push(HeaderPart {
                kind,
                name: Some(name),
                ty: Some(written),
                span,
            });
            let via = self.eat("via").then(|| {
                let via = self.word();
                let (kind, span) = (PartKind::Via, via.span);
                parts.push(HeaderPart {
                    kind,
                    name: Some(via),
                    ty: None,
                    span,
                });
                let text = self.show(via.symbol);
                if text.starts_with(|c: char| c.is_ascii_uppercase()) {
                    Err(self.def(&text))
                } else {
                    Ok(via.symbol)
                }
            });
            parts[part].span = self.span(start, self.at.get());
            many.push((name.symbol, target, via));
            return;
        }
        let words = ["key", "unique", "cascade", "as"];
        let expected = match row(ty) {
            Some(_) => self.types(|t| {
                let row = t.without_null(ty);
                let id = t.id(row);
                if t.is_nullable(ty) {
                    t.nullable(id)
                } else {
                    id
                }
            }),
            None => ty,
        };
        let default = self.eat("=").then(|| {
            let place = self.skip_expr(&words);
            self.site(
                SiteKind::FieldDefault {
                    case: None,
                    field: name.symbol,
                },
                place,
                Some(expected),
                &[],
            )
        });
        let part = parts.len();
        let (kind, span) = (PartKind::Column, written.span);
        parts.push(HeaderPart {
            kind,
            name: Some(name),
            ty: Some(written),
            span,
        });
        let (mut unique, mut cascade, mut stored_name) = (false, false, None);
        loop {
            match self.peek().1 {
                "key" => {
                    self.next();
                    table.key = TableKey::Column(u32::try_from(table.columns.len()).unwrap());
                }
                "unique"
                    if !self.text()[self.at.get()..]
                        .trim_start()
                        .starts_with("unique(") =>
                {
                    self.next();
                    unique = true;
                }
                "cascade" => {
                    self.next();
                    cascade = true;
                }
                "as" => stored_name = self.stored_name(parts),
                _ => break,
            }
        }
        parts[part].span = self.span(start, self.at.get());
        let kind = match row(ty) {
            Some(target) => ColumnKind::ToOne { target, cascade },
            None => ColumnKind::Stored,
        };
        let name = name.symbol;
        table.columns.push(Column {
            name,
            ty: expected,
            kind,
            default,
            unique,
            stored_name,
        });
    }

    // ── The library ────────────────────────────────────────────────────────

    /// Reads the entries. Their errors are named, so the types come first.
    fn entries(&mut self) {
        let mut overloads: BTreeMap<(String, String), u32> = BTreeMap::new();
        for (part, source, start, end) in std::mem::take(&mut self.library) {
            self.source.set(source);
            self.at.set(start);
            self.type_params.borrow_mut().clear();
            let mut name = self.word();
            while self.eat(".") {
                name.span = name.span.cover(self.word().span);
            }
            let text = &self.text()[name.span.start() as usize..name.span.end() as usize];
            name.symbol = self.sym(text);
            let label = match part {
                LibraryPart::Module(label) | LibraryPart::Prelude(label) => label,
            };
            let count = overloads
                .entry((self.show(label), text.to_owned()))
                .or_default();
            let entry = EntryRef {
                part,
                name: name.symbol,
                overload: *count,
            };
            *count += 1;
            let mut signature = self.signature(ParamOwner::Entry(entry));
            if signature.result == ResultType::Inferred(None) {
                signature.result = ResultType::Inferred(Some(Ty::VOID));
            }
            let (mut errors, mut any) = (Vec::new(), false);
            let mut effects = Effects::NONE;
            let mut can_wait = false;
            let mut place = EntryPlace::Anywhere;
            let mut implementation = Implementation::Native;
            while self.at.get() < end {
                match self.next().1 {
                    "throws" => loop {
                        match self.next().1 {
                            "any" => any = true,
                            name => errors.push(self.def(name)),
                        }
                        if !self.eat(",") {
                            break;
                        }
                    },
                    "does" => loop {
                        let start = token(self.text(), self.at.get()).1;
                        self.next();
                        if self.eat(".") {
                            self.next();
                        }
                        let name = &self.text()[start..self.at.get()];
                        effects = effects.with(Effect::from_name(name).expect("an effect"));
                        if !self.eat(",") {
                            break;
                        }
                    },
                    "waits" => can_wait = true,
                    "toplevel" => place = EntryPlace::Let,
                    "test" => place = EntryPlace::Test,
                    "member" => {
                        self.members.borrow_mut().insert(entry);
                    }
                    "prelude" => {
                        implementation = Implementation::Prelude { function: None };
                        can_wait = true;
                    }
                    other => panic!("{other:?} after the entry {text}"),
                }
            }
            let errors = ErrorSet::of(errors, any);
            let known = LibraryEntry {
                signature,
                implementation,
            };
            let bare = self.show(name.symbol);
            let key = match part {
                LibraryPart::Module(module) => {
                    let module = self.show(module);
                    format!("{}.{bare}", module.trim_start_matches("std."))
                }
                LibraryPart::Prelude(_) => bare,
            };
            self.entry_names
                .borrow_mut()
                .entry(key.clone())
                .or_insert(entry);
            self.by_name.entry(key).or_default().push(entry);
            self.facts.push(EntryFacts {
                entry,
                errors,
                effects,
                can_wait,
                is_test: place == EntryPlace::Test,
            });
            self.places_of.insert(entry, place);
            self.known.insert(entry, known);
        }
    }
}

/// A table whose to-many relations are not resolved.
type Draft = (DefId, TableDecl, Vec<DraftMany>);
/// Its name, its target, and the field or table after `via`.
type DraftMany = (Symbol, DefId, Option<Result<Symbol, DefId>>);

const fn parent_is_library(parent: Parent) -> bool {
    matches!(parent, Parent::Library(_))
}

fn verb(word: &str) -> Verb {
    match word {
        "get" => Verb::Get,
        "post" => Verb::Post,
        "put" => Verb::Put,
        "patch" => Verb::Patch,
        "delete" => Verb::Delete,
        "ws" => Verb::Ws,
        other => panic!("no declaration begins with {other}"),
    }
}

/// The parameters as locals of the body.
fn locals(params: &[Param]) -> Vec<(Symbol, Ty, Span, LocalOrigin)> {
    (0..)
        .zip(params)
        .map(|(n, param)| {
            let ty = param.ty().expect("a parameter of a program has a type");
            (
                param.name.symbol,
                ty,
                param.name.span,
                LocalOrigin::Param(n),
            )
        })
        .collect()
}

fn earlier(params: &[Param]) -> Vec<(Symbol, Ty, Span, LocalOrigin)> {
    (0..)
        .zip(params)
        .filter_map(|(n, param)| {
            Some((
                param.name.symbol,
                param.ty()?,
                param.name.span,
                LocalOrigin::Earlier(n),
            ))
        })
        .collect()
}

/// The built-in types without parts.
struct Scalars;

impl Scalars {
    fn by_name(name: &str) -> Option<Ty> {
        Some(match name {
            "bool" => Ty::BOOL,
            "int" => Ty::INT,
            "decimal" => Ty::DECIMAL,
            "float" => Ty::FLOAT,
            "str" => Ty::STR,
            "bytes" => Ty::BYTES,
            "time" => Ty::TIME,
            "date" => Ty::DATE,
            "duration" => Ty::DURATION,
            "json" => Ty::JSON,
            "html" => Ty::HTML,
            "secret" => Ty::SECRET,
            "void" => Ty::VOID,
            _ => return None,
        })
    }
}

/// The microseconds of a duration such as `90m`.
pub(super) fn micros(text: &str) -> i64 {
    let digits = text.find(|c: char| c.is_ascii_alphabetic()).unwrap();
    let unit = match &text[digits..] {
        "ms" => 1_000,
        "s" => 1_000_000,
        "m" => 60_000_000,
        "h" => 3_600_000_000,
        "d" => 86_400_000_000,
        other => panic!("no unit is called {other}"),
    };
    text[..digits].parse::<i64>().unwrap() * unit
}

/// Units of 10⁻¹⁸.
pub(super) fn decimal_units(text: &str) -> i128 {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    format!("{whole}{fraction:0<18}")
        .replace('_', "")
        .parse()
        .unwrap()
}

fn number(base: Ty, text: &str, negative: bool) -> Number {
    let text = &text.replace('_', "");
    let sign = if negative { -1 } else { 1 };
    match base {
        Ty::DECIMAL => Number::Decimal(decimal_units(text) * i128::from(sign)),
        Ty::FLOAT => {
            let value: f64 = text.trim_end_matches('f').parse().unwrap();
            Number::Float(FloatBits::new(if negative { -value } else { value }).unwrap())
        }
        Ty::DURATION => Number::Duration(micros(text) * sign),
        _ => Number::Int(text.parse::<i64>().unwrap() * sign),
    }
}
