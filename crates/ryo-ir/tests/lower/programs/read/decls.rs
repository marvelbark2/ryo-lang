//! Declarations: first their names, then their headers, then their bodies.

use super::tokens::{Tok, closing, holes, token};
use super::{Entry, Reader, Spot};
use ryo_base::{Span, Symbol};
use ryo_sema::hir::fixtures::{self, EntryFacts};
use ryo_sema::hir::{
    BodyBuilder, BodyKind, BodyOwner, ContextDecl, DefKind, ErrorSet, FunctionDecl, HeaderPart,
    Implementation, JobDecl, LetDecl, LibraryEntry, LocalOrigin, ModuleFile, Parent, PartKind,
    RouteDecl, RouteParam, RoutePath, Segment, SiteKind, TestDecl, TypeDecl, Verb, Visibility,
};
use ryo_sema::ty::{
    CaseDecl, Column, ColumnKind, Contents, DeclKind, DefId, EntryRef, ErrorDecl, Field, Invariant,
    Kind, LibraryPart, Name, OpaqueDecl, Param, ParamDefault, ParamForm, ParamOwner, Presence,
    RecordDecl, ResultType, Signature, SiteId, TableDecl, TableKey, Ty, TypeParam, TypeParamDecl,
    TypeRef,
};

const WORDS: [&str; 11] = [
    "type", "enum", "error", "opaque", "table", "fn", "let", "context", "route", "job", "test",
];

/// A declaration, by its name alone.
struct Item {
    file: usize,
    /// Where it goes on behind its first word.
    at: usize,
    word: String,
    parent: Parent,
    def: Option<DefId>,
}

impl Reader {
    /// Reads what both files declare, but no body.
    pub(super) fn declarations(&mut self) {
        let label = self.types().name("types");
        let mut items = Vec::new();
        self.names(0, Parent::Library(LibraryPart::Prelude(label)), &mut items);
        let package = self.p.package("app", "2026");
        let file = ModuleFile {
            file: self.files[1],
            name: "main.ryo".into(),
        };
        let module = self.p.module(package, "", vec![file]);
        self.names(1, Parent::Module(module), &mut items);
        for item in &items {
            self.header(item);
        }
        let cycles = self.types().settle();
        assert!(cycles.is_empty(), "an alias names itself");
    }

    /// Finds the declarations of a file. Each begins at the start of a line.
    fn names(&mut self, file: usize, mut parent: Parent, items: &mut Vec<Item>) {
        self.go_to(file, 0);
        let text = self.text.clone();
        let mut starts = Vec::new();
        let mut at = 0;
        for line in text.split_inclusive('\n') {
            if line.starts_with(|c: char| c.is_ascii_alphabetic()) {
                starts.push(at);
            }
            at += line.len();
        }
        for (n, &start) in starts.iter().enumerate() {
            let until = starts.get(n + 1).map_or(text.len(), |&next| next);
            let end = start + text[start..until].trim_end().len();
            self.at = start;
            let word = self.next().1;
            if word == "prelude" || word == "module" {
                let start = self.here();
                let end = start + text[start..].find('\n').unwrap_or(text.len() - start);
                let label = self.types().name(text[start..end].trim());
                parent = Parent::Library(match word.as_str() {
                    "prelude" => LibraryPart::Prelude(label),
                    _ => LibraryPart::Module(label),
                });
                continue;
            }
            let at = self.at;
            let is_entry = !WORDS.contains(&word.as_str());
            let mut item = Item {
                file,
                at: if is_entry { start } else { at },
                word: if is_entry { "entry".into() } else { word },
                parent,
                def: None,
            };
            if !is_entry {
                item.def = Some(self.declare(&item, self.span(start, end)));
            }
            items.push(item);
        }
    }

    fn declare(&mut self, item: &Item, span: Span) -> DefId {
        let word = item.word.as_str();
        let name = (self.peek().0 == Tok::Word && word != "route").then(|| self.word());
        let what = match word {
            "route" => "route",
            _ => "test",
        };
        let def = self
            .p
            .def(item.parent, name, what, span, Visibility::Module);
        let Some(name) = name else { return def };
        let name = self.show(name.symbol).to_owned();
        let kind = match word {
            "type" => {
                let at = self.at;
                self.angle();
                let is_alias = self.is_next("=");
                self.at = at;
                if is_alias {
                    DeclKind::Alias
                } else {
                    DeclKind::Record
                }
            }
            "enum" => DeclKind::Enum,
            "error" => DeclKind::Error,
            "opaque" => DeclKind::Opaque,
            "table" => DeclKind::Table,
            _ => {
                let is_ours = matches!(item.parent, Parent::Module(_));
                let key = if is_ours { name } else { format!("fn {name}") };
                self.defs.insert(key, def);
                return def;
            }
        };
        let params = self.angle();
        let params: Vec<&str> = params.iter().map(String::as_str).collect();
        self.types().declare(def, kind, &name, &params);
        self.defs.insert(name, def);
        def
    }

    fn header(&mut self, item: &Item) {
        self.go_to(item.file, item.at);
        self.params.clear();
        self.owner = item.def;
        let Some(def) = item.def else {
            let Parent::Library(part) = item.parent else {
                self.fail("a declaration");
            };
            return self.entry(part);
        };
        let is_ours = matches!(item.parent, Parent::Module(_));
        let kind = match item.word.as_str() {
            "fn" => {
                self.word();
                let signature = self.signature(ParamOwner::Def(def));
                self.body_of_function(def, &signature, BodyKind::Function, is_ours);
                DefKind::Function(FunctionDecl {
                    signature,
                    component: false,
                })
            }
            "job" => {
                self.word();
                let signature = self.signature(ParamOwner::Def(def));
                self.body_of_function(def, &signature, BodyKind::Job, true);
                DefKind::Job(JobDecl {
                    signature,
                    options: Vec::new(),
                })
            }
            "let" => {
                self.word();
                self.expect(":");
                let written = self.ty();
                self.expect("=");
                let place = self.skip_expr(&[]);
                self.spot(def, BodyKind::Let, place, Vec::new(), Some(written.ty));
                DefKind::Let(LetDecl {
                    written: Some(written),
                    ty: Some(written.ty),
                    order: None,
                })
            }
            "context" => {
                self.word();
                self.expect(":");
                let ty = self.ty();
                let place = self.block_place();
                self.spot(def, BodyKind::Context, place, Vec::new(), Some(ty.ty));
                DefKind::Context(ContextDecl { ty })
            }
            "test" => {
                let title = self.next().1.trim_matches('"').into();
                let place = self.block_place();
                self.spot(def, BodyKind::Test, place, Vec::new(), Some(Ty::VOID));
                DefKind::Test(TestDecl { title })
            }
            "route" => self.route(def),
            _ => self.type_header(def),
        };
        self.p.set_kind(def, kind);
    }

    /// Where the block that begins here stands.
    fn block_place(&mut self) -> (usize, usize) {
        assert!(self.is_next("{"), "a block");
        let start = self.here();
        self.at = closing(&self.text, start);
        (start, self.at)
    }

    fn spot(
        &mut self,
        def: DefId,
        kind: BodyKind,
        (start, end): (usize, usize),
        params: Vec<(Symbol, Ty, Span, LocalOrigin)>,
        expected: Option<Ty>,
    ) {
        self.spots.push(Spot {
            owner: BodyOwner::Def(def),
            def: Some(def),
            kind,
            file: self.file,
            start,
            end,
            params,
            expected,
        });
        self.todo.push_back((self.spots.len() - 1, Vec::new()));
    }

    fn body_of_function(
        &mut self,
        def: DefId,
        signature: &Signature,
        kind: BodyKind,
        is_needed: bool,
    ) {
        let place = self.block_place();
        let params = (0..).zip(&signature.params).map(|(n, param)| {
            let ty = param.ty().expect("a value");
            (
                param.name.symbol,
                ty,
                param.name.span,
                LocalOrigin::Param(n),
            )
        });
        let params = params.collect();
        self.spot(def, kind, place, params, signature.result.ty());
        if !is_needed || !signature.type_params.is_empty() {
            self.todo.pop_back();
        }
    }

    fn route(&mut self, def: DefId) -> DefKind {
        let verb = match self.next().1.as_str() {
            "GET" => Verb::Get,
            "POST" => Verb::Post,
            other => panic!("no verb is called {other}"),
        };
        let (_, start, end) = token(&self.text, self.at);
        self.at = end;
        let span = self.span(start, end);
        let text = self.text[start..end].trim_matches('"').to_owned();
        let segments = text.split('/').filter(|part| !part.is_empty());
        let segments = segments.map(|part| match part.strip_prefix(':') {
            Some(name) => Segment::Param {
                name: Name {
                    symbol: self.p.types_mut().name(name),
                    span,
                },
                field: None,
            },
            None => Segment::Literal {
                text: part.into(),
                span,
            },
        });
        let path = RoutePath {
            segments: segments.collect(),
            span,
        };
        let (mut params, mut seen) = (Vec::new(), Vec::new());
        if self.eat("(") {
            while !self.eat(")") {
                let name = self.word();
                self.expect(":");
                let ty = self.ty();
                let n = params.len() as u32;
                seen.push((name.symbol, ty.ty, name.span, LocalOrigin::Param(n)));
                params.push(RouteParam {
                    name,
                    ty,
                    scope: None,
                    default: None,
                    origin: None,
                });
                self.eat(",");
            }
        }
        let place = self.block_place();
        self.spot(def, BodyKind::Route, place, seen, None);
        DefKind::Route(RouteDecl {
            verb,
            path,
            params,
            options: Vec::new(),
            handler: None,
        })
    }

    // ── Signatures ─────────────────────────────────────────────────────────

    /// The type parameters, the parameters and the result.
    fn signature(&mut self, owner: ParamOwner) -> Signature {
        let mut type_params = Vec::new();
        if self.eat("<") {
            while !self.eat(">") {
                let name = self.word();
                let param = TypeParam {
                    owner,
                    index: type_params.len() as u32,
                    name: name.symbol,
                };
                let ty = self.types().param(param);
                let text = self.show(name.symbol).to_owned();
                self.params.insert(text, ty);
                type_params.push(TypeParamDecl { name, bound: None });
                self.eat(",");
            }
        }
        self.expect("(");
        let mut params: Vec<Param> = Vec::new();
        while !self.eat(")") {
            let n = params.len() as u32;
            let param = self.param(owner, n, &type_params, &params);
            params.push(param);
            self.eat(",");
        }
        let result = if self.eat("->") {
            ResultType::Written(self.ty())
        } else {
            ResultType::Inferred(Some(Ty::VOID))
        };
        Signature {
            type_params,
            params,
            result,
        }
    }

    fn param(
        &mut self,
        owner: ParamOwner,
        n: u32,
        type_params: &[TypeParamDecl],
        before: &[Param],
    ) -> Param {
        let is_rest = self.eat("...");
        let is_updated = !is_rest && self.is_next("var") && self.eat("var");
        let name = self.word();
        let nowhere = Span::empty(name.span.file, name.span.range.end());
        if is_rest {
            let form = match self.show(name.symbol) {
                "job" => ParamForm::JobRest,
                _ => ParamForm::ContextRest,
            };
            return Param {
                name,
                form,
                type_span: nowhere,
                default: ParamDefault::None,
            };
        }
        self.expect(":");
        let start = self.here();
        let form = if self.is_next("job") && self.eat("job") {
            ParamForm::Job
        } else if self.is_next("type") {
            self.eat("type");
            self.expect("<");
            let of = self.word().symbol;
            self.expect(">");
            let index = type_params.iter().position(|p| p.name.symbol == of);
            ParamForm::Type(index.expect("a type parameter") as u32)
        } else {
            let mut types = vec![self.ty().ty];
            while self.eat("|") {
                types.push(self.ty().ty);
            }
            match types[..] {
                [ty] if is_updated => ParamForm::Updated(ty),
                [ty] => ParamForm::Value(ty),
                _ => ParamForm::Choice(types),
            }
        };
        let type_span = self.span(start, self.at);
        let mut default = ParamDefault::None;
        if self.eat("=") {
            let place = self.skip_expr(&[]);
            let expected = match &form {
                ParamForm::Value(ty) => Some(*ty),
                _ => None,
            };
            let earlier = (0..).zip(before).filter_map(|(n, param)| {
                let origin = LocalOrigin::Earlier(n);
                Some((param.name.symbol, param.ty()?, param.name.span, origin))
            });
            let earlier: Vec<_> = earlier.collect();
            default = match owner {
                ParamOwner::Def(def) => {
                    let kind = SiteKind::ParamDefault(n);
                    ParamDefault::Site(self.site(def, kind, place, expected, earlier))
                }
                ParamOwner::Entry(entry) => {
                    let owner = BodyOwner::EntryDefault { entry, param: n };
                    self.site_spot(owner, None, BodyKind::Default, place, expected, earlier);
                    ParamDefault::Entry
                }
            };
        }
        Param {
            name,
            form,
            type_span,
            default,
        }
    }

    /// An expression in a header.
    fn site(
        &mut self,
        def: DefId,
        kind: SiteKind,
        place: (usize, usize),
        expected: Option<Ty>,
        earlier: Vec<(Symbol, Ty, Span, LocalOrigin)>,
    ) -> SiteId {
        let span = self.span(place.0, place.1);
        let site = self.p.site(def, kind, span);
        let owner = BodyOwner::Site(site);
        self.site_spot(owner, Some(def), kind.body_kind(), place, expected, earlier);
        if self.params.is_empty() {
            self.todo.push_back((self.spots.len() - 1, Vec::new()));
        }
        site
    }

    /// A default has only those parameters that it names.
    fn site_spot(
        &mut self,
        owner: BodyOwner,
        def: Option<DefId>,
        kind: BodyKind,
        (start, end): (usize, usize),
        expected: Option<Ty>,
        mut params: Vec<(Symbol, Ty, Span, LocalOrigin)>,
    ) {
        params.retain(|(name, ..)| self.names_it(start, end, self.show(*name)));
        self.spots.push(Spot {
            owner,
            def,
            kind,
            file: self.file,
            start,
            end,
            params,
            expected,
        });
    }

    fn names_it(&self, mut at: usize, end: usize, name: &str) -> bool {
        let mut is_member = false;
        while at < end {
            let (tok, from, to) = token(&self.text, at);
            let text = &self.text[from..to];
            if tok == Tok::Word && text == name && !is_member {
                return true;
            }
            if tok == Tok::Text && text.starts_with('"') {
                let holes = holes(&self.text, from, to);
                if holes
                    .into_iter()
                    .any(|(at, end)| self.names_it(at, end, name))
                {
                    return true;
                }
            }
            is_member = text == ".";
            at = to;
        }
        false
    }

    // ── Entries of the library ─────────────────────────────────────────────

    /// Gives an entry the effect with this name. No name for its type is in reach
    /// here, so it is that of an entry that is known to have it.
    fn give_effect(facts: &mut EntryFacts, name: &str) {
        let known = match name {
            "publish" => fixtures::harbour(),
            _ => fixtures::reading_room(),
        };
        let all = known.library.iter().flat_map(|facts| facts.effects.iter());
        facts.effects = all.filter(|effect| effect.name() == name).collect();
        let is_there = facts.effects.iter().next().is_some();
        assert!(is_there, "no entry has the effect {name}");
    }

    /// `name<T>(…) -> R throws A, B waits prelude effects db.read`
    fn entry(&mut self, part: LibraryPart) {
        let name = self.word();
        let bare = self.show(name.symbol).to_owned();
        let full = match part {
            LibraryPart::Prelude(_) => bare,
            LibraryPart::Module(path) => {
                format!("{}.{bare}", self.show(path).trim_start_matches("std."))
            }
        };
        let same = self.entries.iter().filter(|entry| entry.name == full);
        let entry = EntryRef {
            part,
            name: name.symbol,
            overload: same.count() as u32,
        };
        let signature = self.signature(ParamOwner::Entry(entry));
        let mut implementation = Implementation::Native;
        let (mut errors, mut can_wait) = (Vec::new(), false);
        let mut effect = None;
        while self.here() < self.text.len() && !self.text[self.at..self.here()].contains('\n') {
            match self.next().1.as_str() {
                "throws" | "," => {
                    let error = self.word().symbol;
                    let error = self.show(error);
                    errors.push(self.defs[error]);
                }
                "waits" => can_wait = true,
                "prelude" => {
                    can_wait = true;
                    implementation = Implementation::Prelude { function: None };
                }
                "effects" => {
                    let start = self.here();
                    self.next();
                    while self.eat(".") {
                        self.next();
                    }
                    effect = Some(self.text[start..self.at].to_owned());
                }
                _ => self.fail("the end of an entry"),
            }
        }
        let mut facts = EntryFacts {
            entry,
            errors: ErrorSet::of(errors, false),
            effects: Default::default(),
            can_wait,
            is_test: false,
        };
        if let Some(name) = effect {
            Reader::give_effect(&mut facts, &name);
        }
        self.entries.push(Entry {
            name: full,
            entry,
            known: LibraryEntry {
                signature,
                implementation,
            },
            facts,
        });
    }

    /// Makes an entry known to the program.
    pub(super) fn use_entry(&mut self, n: usize) {
        let entry = self.entries[n].entry;
        if self.program().entry(entry).is_some() {
            return;
        }
        let known = self.entries[n].known.clone();
        let is_prelude = matches!(known.implementation, Implementation::Prelude { .. });
        self.p.entry(entry, known);
        let key = format!("fn {}", self.entries[n].name);
        if let (true, Some(&def)) = (is_prelude, self.defs.get(&key)) {
            assert!(self.p.implement(entry, def));
        }
    }

    // ── Types ──────────────────────────────────────────────────────────────

    fn type_header(&mut self, def: DefId) -> DefKind {
        self.word();
        let mut parts = Vec::new();
        if self.eat("<") {
            let mut index = 0;
            while !self.eat(">") {
                let name = self.word();
                let ty = self.types().decl_param(def, index);
                let text = self.show(name.symbol).to_owned();
                self.params.insert(text, ty);
                parts.push(part(PartKind::TypeParam, Some(name), None, name.span));
                index += 1;
                self.eat(",");
            }
        }
        let kind = self.ty_table().decl_kind(def).expect("a type");
        let contents = match kind {
            DeclKind::Alias => {
                self.expect("=");
                let ty = self.ty();
                parts.push(part(PartKind::Alias, None, Some(ty), ty.span));
                Contents::Alias(ty.ty)
            }
            DeclKind::Record => {
                self.expect("{");
                let (fields, invariants) = self.fields(def, "}", None, &mut parts);
                Contents::Record(RecordDecl { fields, invariants })
            }
            DeclKind::Enum => {
                self.expect("{");
                let mut cases = Vec::new();
                while !self.eat("}") {
                    let name = self.word();
                    let n = cases.len() as u32;
                    parts.push(part(PartKind::Case, Some(name), None, name.span));
                    let payload = if self.eat("(") {
                        self.fields(def, ")", Some(n), &mut parts).0
                    } else {
                        self.types().record(&[])
                    };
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
                    self.fields(def, ")", None, &mut parts).0
                } else {
                    self.types().record(&[])
                };
                self.expect("->");
                let (_, status, span) = self.next();
                parts.push(part(PartKind::Status, None, None, span));
                Contents::Error(ErrorDecl {
                    status: status.parse().expect("a status"),
                    fields,
                })
            }
            DeclKind::Opaque => {
                let kind = match self.next().1.as_str() {
                    "data" => Kind::Data,
                    "function" => Kind::Function,
                    _ => Kind::Handle,
                };
                let fields = self
                    .eat("{")
                    .then(|| self.fields(def, "}", None, &mut parts).0);
                Contents::Opaque(OpaqueDecl {
                    kind,
                    encodable: kind == Kind::Data,
                    fields,
                })
            }
            DeclKind::Table => self.table(def, &mut parts),
        };
        self.types().set_contents(def, contents);
        let decl = TypeDecl { parts };
        match kind {
            DeclKind::Alias | DeclKind::Record => DefKind::Type(decl),
            DeclKind::Enum => DefKind::Enum(decl),
            DeclKind::Error => DefKind::Error(decl),
            DeclKind::Opaque => DefKind::Opaque(decl),
            DeclKind::Table => DefKind::Table(decl),
        }
    }

    /// A table of columns alone, one of which may be the `key`.
    fn table(&mut self, def: DefId, parts: &mut Vec<HeaderPart>) -> Contents {
        self.expect("{");
        let (mut columns, mut invariants) = (Vec::new(), Vec::new());
        let mut key = TableKey::Generated;
        while !self.eat("}") {
            if self.is_next("require") {
                invariants.push(self.invariant(def, parts));
                continue;
            }
            let mut name = self.word();
            if !self.is_next(":") {
                // It was `key`.
                name = self.word();
                key = TableKey::Column(columns.len() as u32);
            }
            self.expect(":");
            let ty = self.ty();
            parts.push(part(PartKind::Column, Some(name), Some(ty), ty.span));
            columns.push(Column {
                name: name.symbol,
                ty: ty.ty,
                kind: ColumnKind::Stored,
                default: None,
                unique: false,
                stored_name: None,
            });
            self.eat(",");
        }
        Contents::Table(TableDecl {
            stored_name: None,
            key,
            columns,
            many: Vec::new(),
            uniques: Vec::new(),
            indexes: Vec::new(),
            policies: Vec::new(),
            invariants,
        })
    }

    /// `require c else "text"`
    fn invariant(&mut self, def: DefId, parts: &mut Vec<HeaderPart>) -> Invariant {
        let start = self.here();
        self.expect("require");
        let place = self.skip_expr(&["else"]);
        let site = self.site(def, SiteKind::Invariant, place, Some(Ty::BOOL), Vec::new());
        self.expect("else");
        let message = self.next().1.trim_matches('"').into();
        let span = self.span(start, self.at);
        parts.push(part(PartKind::Invariant, None, None, span));
        Invariant { site, message }
    }

    fn fields(
        &mut self,
        def: DefId,
        end: &str,
        case: Option<u32>,
        parts: &mut Vec<HeaderPart>,
    ) -> (Ty, Vec<Invariant>) {
        let (mut fields, mut invariants) = (Vec::new(), Vec::new());
        while !self.eat(end) {
            if self.is_next("require") {
                invariants.push(self.invariant(def, parts));
                continue;
            }
            let name = self.word();
            let mut presence = Presence::Required;
            if self.eat("?") {
                presence = Presence::Optional;
            }
            self.expect(":");
            let ty = self.ty();
            if self.eat("=") {
                let place = self.skip_expr(&[]);
                let field = name.symbol;
                let kind = SiteKind::FieldDefault { case, field };
                let site = self.site(def, kind, place, Some(ty.ty), Vec::new());
                let args: Vec<Ty> = (0..self.params.len() as u32)
                    .map(|index| self.p.types_mut().decl_param(def, index))
                    .collect();
                presence = Presence::Default(self.types().site_use(site, &args));
            }
            parts.push(part(PartKind::Field(case), Some(name), Some(ty), ty.span));
            fields.push(Field::new(name.symbol, ty.ty, presence));
            self.eat(",");
        }
        (self.types().record(&fields), invariants)
    }

    // ── Bodies ─────────────────────────────────────────────────────────────

    /// Reads the bodies, and those that they need in turn.
    pub(super) fn bodies(&mut self) {
        while let Some((n, args)) = self.todo.pop_front() {
            let spot = self.spots[n].clone();
            if self.done.insert((spot.owner, args.clone())) {
                self.body(&spot, &args);
            }
        }
    }

    /// Asks for a body with these type arguments.
    pub(super) fn need(&mut self, owner: BodyOwner, args: &[Ty]) {
        let place = self.spots.iter().position(|spot| spot.owner == owner);
        let n = place.unwrap_or_else(|| panic!("no body of {owner:?}"));
        self.todo.push_back((n, args.to_vec()));
    }

    fn body(&mut self, spot: &Spot, args: &[Ty]) {
        self.go_to(spot.file, spot.start);
        self.params.clear();
        self.scope.clear();
        let owner = match (spot.owner, spot.def) {
            (BodyOwner::EntryDefault { entry, .. }, _) => ParamOwner::Entry(entry),
            (_, Some(def)) => ParamOwner::Def(def),
            _ => unreachable!("a site has an owner"),
        };
        self.name_type_args(spot, args);
        let mut b = BodyBuilder::new(spot.owner, spot.kind, self.span(spot.start, spot.end));
        b = b.with_type_args(args.to_vec());
        for &(name, ty, span, origin) in &spot.params {
            let ty = self.types().substitute(ty, owner, args);
            let local = b.param(name, ty, span, origin);
            let name = self.show(name).to_owned();
            self.scope.push((name, local));
        }
        self.b = Some(b);
        self.kind = spot.kind;
        self.owner = spot.def;
        let expected = spot.expected;
        let expected = expected.map(|ty| self.types().substitute(ty, owner, args));
        self.result = expected;
        let root = self.whole(expected);
        assert!(self.here() >= spot.end, "something is left of a body");
        let result = expected.unwrap_or_else(|| self.ty_of(root));
        let b = self.b.take().expect("a body");
        let body = b.finish(root, result, self.p.types());
        let body = body.unwrap_or_else(|error| panic!("{:?}: {error}", spot.owner));
        self.p.body(body);
    }

    /// In the body of an instance the type parameters are what they stand for.
    fn name_type_args(&mut self, spot: &Spot, args: &[Ty]) {
        let Some(def) = spot.def else { return };
        let signature = self.program().def(def).kind.signature();
        let names: Vec<Symbol> = match signature {
            Some(signature) => {
                let params = signature.type_params.iter();
                params.map(|param| param.name.symbol).collect()
            }
            None if self.ty_table().decl_kind(def).is_some() => {
                self.ty_table().decl_params(def).to_vec()
            }
            None => Vec::new(),
        };
        for (&name, &ty) in names.iter().zip(args) {
            let name = self.show(name).to_owned();
            self.params.insert(name, ty);
        }
    }
}

const fn part(kind: PartKind, name: Option<Name>, ty: Option<TypeRef>, span: Span) -> HeaderPart {
    HeaderPart {
        kind,
        name,
        ty,
        span,
    }
}
