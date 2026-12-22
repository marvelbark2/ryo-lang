//! Writes the bodies of the fixtures.
//!
//! Each method makes one node. It takes the names, words and literals of the
//! source as it goes and never passes over one, so the tree cannot differ
//! from the text. Arguments are evaluated from left to right, which is the
//! order of the source. The implicit conversions of §5.11 are put in where a
//! type is expected, and types that follow from the parts of a node are not
//! written.

use super::super::*;
use super::read::{EntryPlace, Item, Place as Spot, Source, Tok, token};
use super::{EntryFacts, Fixture};
use crate::ty::{
    DefId, EntryRef, Field, LibraryPart, Name, Param, ParamOwner, Presence, ResultType, Signature,
    Ty, TyKind, TypeRef,
};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::{SourceDb, Span, Symbol};
use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;

pub(super) struct Pen {
    pub(super) sources: Vec<Source>,
    db: SourceDb,
    pub(super) p: RefCell<ProgramBuilder>,
    pub(super) source: Cell<usize>,
    /// A type that is read, but stands in no source.
    pub(super) aside: Cell<Option<&'static str>>,
    pub(super) at: Cell<usize>,
    pub(super) owner: Cell<Option<DefId>>,
    pub(super) type_params: RefCell<BTreeMap<String, Ty>>,
    /// The names in the types read since the last header or body.
    pub(super) mentions: RefCell<Vec<Mention>>,
    pub(super) defs: RefCell<BTreeMap<String, DefId>>,
    pub(super) items: Vec<Item>,
    pub(super) places: RefCell<Vec<(String, Spot)>>,
    pub(super) library: Vec<(LibraryPart, usize, usize, usize)>,
    pub(super) entry_names: RefCell<BTreeMap<String, EntryRef>>,
    pub(super) by_name: BTreeMap<String, Vec<EntryRef>>,
    pub(super) facts: Vec<EntryFacts>,
    pub(super) known: FxHashMap<EntryRef, LibraryEntry>,
    pub(super) places_of: FxHashMap<EntryRef, EntryPlace>,
    /// The entries that are written like a field.
    pub(super) members: RefCell<FxHashSet<EntryRef>>,
    /// The functions of the library that are written in Ryo.
    pub(super) preludes: Vec<(LibraryPart, String, DefId)>,
    pub(super) used: RefCell<Vec<EntryRef>>,
    pub(super) b: RefCell<Option<BodyBuilder>>,
    pub(super) body_kind: Cell<Option<BodyKind>>,
    pub(super) scope: RefCell<BTreeMap<String, LocalId>>,
    pub(super) its: RefCell<Vec<LocalId>>,
    pub(super) subjects: RefCell<Vec<Ty>>,
    pub(super) result: Cell<Option<Ty>>,
    pub(super) yields: Cell<Option<Ty>>,
    pub(super) pending: RefCell<Vec<LocalId>>,
    pub(super) case_names: RefCell<BTreeMap<PatId, Symbol>>,
}

/// What is given for a parameter: a value, a type or a job.
#[derive(Debug, Clone, Copy)]
pub(super) enum Given {
    Expr(ExprId),
    Type(TypeRef),
    Job(DefId, Span),
}

/// An argument as written.
#[derive(Debug, Clone, Copy)]
pub(super) struct A {
    pub(super) label: Option<Name>,
    pub(super) given: Given,
    /// Whether it is a trailing block.
    pub(super) trailing: bool,
}

impl From<ExprId> for A {
    fn from(expr: ExprId) -> A {
        A {
            label: None,
            given: Given::Expr(expr),
            trailing: false,
        }
    }
}

impl From<Given> for A {
    fn from(given: Given) -> A {
        A {
            label: None,
            given,
            trailing: false,
        }
    }
}

macro_rules! args {
    ($($arg:expr),* $(,)?) => { vec![$(super::pen::A::from($arg)),*] };
}
pub(super) use args;

/// A package: its name, its edition, and its modules with their files.
pub(super) type Files<'a> = &'a [(
    &'a str,
    &'a str,
    &'a [(&'a str, &'a [(&'a str, &'static str)])],
)];

/// The files below `assets`, by their paths there.
pub(super) type Assets = &'static [(&'static str, &'static str)];

/// Panics with every error of the verifier, if it finds one.
pub(super) fn accepted(name: &str, program: &Program, db: &SourceDb) {
    if let Err(errors) = program.verify() {
        let errors = errors.iter().map(|error| refusal(program, db, error));
        panic!("{name}:\n{}", errors.collect::<Vec<_>>().join("\n"));
    }
}

/// An error of the verifier with the source it is about.
fn refusal(program: &Program, db: &SourceDb, error: &HirError) -> String {
    let (body, node) = match error {
        HirError::WrongType { at, .. }
        | HirError::UnknownMember(at)
        | HirError::ValueMissed(at)
        | HirError::WrongDef { at, .. }
        | HirError::TypeArguments(at)
        | HirError::WrongUpdate(at)
        | HirError::ParameterMissing { at, .. }
        | HirError::WrongDefault { at, .. } => (at.body, Some(at.node)),
        HirError::BodyDiffers(body) => (*body, None),
        _ => return format!("{error:?}"),
    };
    let body = program.body(body);
    let span = node.map_or_else(|| body.expr(body.root).span, |node| body.span_of(node));
    let text = db.get(span.file).and_then(|file| file.slice(span.range));
    let ty = match error {
        HirError::WrongType { ty, .. } => program.types.show(*ty).to_string(),
        _ => String::new(),
    };
    let result = program.types.show(body.result);
    let owner = match body.owner {
        BodyOwner::Def(def) => program.types.path(def).to_owned(),
        BodyOwner::Site(site) => {
            let site = &program.sites()[site];
            format!("{} {:?}", program.types.path(site.owner), site.kind)
        }
        BodyOwner::EntryDefault { entry, .. } => program.types.show_entry(entry),
    };
    format!("{error:?} {ty}\n    in {owner} -> {result}: {text:?}")
}

impl Pen {
    /// Reads the declarations of the library and of the packages. Modules
    /// and files are given in their order (§4.1(5)).
    pub(super) fn new(builder: ProgramBuilder, library: &'static str, files: Files<'_>) -> Pen {
        let mut db = SourceDb::new();
        let file = db.add("library.ryo", library).expect("a source");
        let mut sources = vec![Source {
            file,
            text: library,
            module: None,
        }];
        let mut builder = builder;
        for &(package, edition, modules) in files {
            let id = builder.package(package, edition);
            for &(path, files) in modules {
                let first = sources.len();
                let mut own = Vec::new();
                for &(name, text) in files {
                    let full = format!("{package}/{}/{name}", path.replace('.', "/"));
                    let file = db.add(full.replace("//", "/"), text).expect("a source");
                    own.push(ModuleFile {
                        file,
                        name: name.into(),
                    });
                    sources.push(Source {
                        file,
                        text,
                        module: None,
                    });
                }
                let module = builder.module(id, path, own);
                for source in &mut sources[first..] {
                    source.module = Some(module);
                }
            }
        }
        let mut pen = Pen {
            sources,
            db,
            p: RefCell::new(builder),
            source: Cell::new(0),
            aside: Cell::new(None),
            at: Cell::new(0),
            owner: Cell::new(None),
            type_params: RefCell::default(),
            mentions: RefCell::default(),
            defs: RefCell::default(),
            items: Vec::new(),
            places: RefCell::default(),
            library: Vec::new(),
            entry_names: RefCell::default(),
            by_name: BTreeMap::new(),
            facts: Vec::new(),
            known: FxHashMap::default(),
            places_of: FxHashMap::default(),
            members: RefCell::default(),
            preludes: Vec::new(),
            used: RefCell::default(),
            b: RefCell::new(None),
            body_kind: Cell::new(None),
            scope: RefCell::default(),
            its: RefCell::default(),
            subjects: RefCell::default(),
            result: Cell::new(None),
            yields: Cell::new(None),
            pending: RefCell::default(),
            case_names: RefCell::default(),
        };
        let outside = LibraryPart::Prelude(pen.sym("prelude"));
        pen.items(0, Parent::Library(outside));
        for n in 1..pen.sources.len() {
            pen.items(n, Parent::Module(pen.sources[n].module.expect("a module")));
        }
        pen.declare();
        pen.headers();
        pen
    }

    pub(super) fn def(&self, name: &str) -> DefId {
        *self
            .defs
            .borrow()
            .get(name)
            .unwrap_or_else(|| panic!("nothing is called {name}"))
    }

    // ── Bodies ─────────────────────────────────────────────────────────────

    /// Writes the body with this name: the path of its declaration without
    /// the module, or the label of its site.
    pub(super) fn body(&self, key: &str, write: impl FnOnce(&Pen) -> ExprId) {
        self.body_for(key, &[], write);
    }

    /// Writes the body of a function for these type arguments.
    pub(super) fn body_for(&self, key: &str, args: &[Ty], write: impl FnOnce(&Pen) -> ExprId) {
        let named = |full: &str| {
            full.strip_suffix(key)
                .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
        };
        let places = self.places.borrow();
        let open = |place: &Spot| !place.done || !args.is_empty();
        let mut found = (0..places.len()).filter(|&n| named(&places[n].0) && open(&places[n].1));
        let n = found.next().unwrap_or_else(|| {
            let keys: Vec<&String> = places.iter().map(|(key, _)| key).collect();
            panic!("no body is called {key}: {keys:#?}")
        });
        assert_eq!(found.next(), None, "{key} names two bodies");
        drop(found);
        drop(places);
        self.write(n, args, write);
    }

    fn write(&self, n: usize, args: &[Ty], write: impl FnOnce(&Pen) -> ExprId) {
        let (key, place) = self.places.borrow()[n].clone();
        self.places.borrow_mut()[n].1.done = true;
        self.source.set(place.source);
        self.at.set(place.start);
        self.scope.borrow_mut().clear();
        let generic = |ty: Ty| {
            self.types(|t| match place.owner {
                BodyOwner::EntryDefault { .. } => ty,
                _ => t.substitute(ty, ParamOwner::Def(place.def), args),
            })
        };
        let names: Vec<Symbol> = {
            let p = self.p.borrow();
            let signature = match place.owner {
                BodyOwner::EntryDefault { .. } => None,
                _ => p.program().def(place.def).kind.signature(),
            };
            signature
                .iter()
                .flat_map(|s| &s.type_params)
                .map(|param| param.name.symbol)
                .collect()
        };
        self.type_params.borrow_mut().clear();
        for (&name, &ty) in names.iter().zip(args) {
            self.type_params.borrow_mut().insert(self.show(name), ty);
        }
        let span = self.span(place.start, place.end);
        self.mentions.borrow_mut().clear();
        self.owner.set(Some(place.def));
        let mut b = BodyBuilder::new(place.owner, place.kind, span).with_type_args(args.to_vec());
        for &(name, ty, span, origin) in &place.params {
            let local = b.param(name, generic(ty), span, origin);
            if let LocalOrigin::It(_) = origin {
                self.its.borrow_mut().push(local);
            } else {
                self.scope.borrow_mut().insert(self.show(name), local);
            }
        }
        self.b.replace(Some(b));
        self.body_kind.set(Some(place.kind));
        let expected = place.expected.map(generic);
        self.result.set(expected);
        let mut root = write(self);
        if let Some(expected) = expected {
            root = self.to(root, expected);
        }
        loop {
            let (tok, from, to) = token(self.text(), self.at.get());
            if tok == Tok::End || from >= place.end {
                break;
            }
            assert_eq!(tok, Tok::Mark, "{key}: not written: {}", self.place());
            self.at.set(to);
        }
        let result = expected.unwrap_or_else(|| self.ty_of(root));
        let b = self.b.take().expect("a body");
        let mut unused = b;
        let mut mentions = self.mentions.take();
        // A call is made after its arguments.
        mentions.sort_by_key(|name| match name {
            Mention::Type(TypeRef { span, .. }) | Mention::Client { span, .. } => span.start(),
            Mention::Field { name, .. } => name.span.start(),
        });
        for name in mentions {
            unused.mention(name);
        }
        // A default or a scope has only those parameters that it names.
        if matches!(place.kind, BodyKind::Default | BodyKind::Scope) {
            unused = Self::only_used(unused, &place, span, args);
        }
        let body = unused
            .finish(root, result, self.p.borrow().types())
            .unwrap_or_else(|error| panic!("{key}: {error}"));
        self.its.borrow_mut().clear();
        self.p.borrow_mut().body(body);
        self.known_result(&place, result);
    }

    /// The builder without the parameters that nothing reads: they are the
    /// first locals, so those after them move up.
    fn only_used(b: BodyBuilder, place: &Spot, span: Span, args: &[Ty]) -> BodyBuilder {
        let read: Vec<LocalId> = b
            .exprs()
            .iter()
            .filter_map(|(_, expr)| match expr.kind {
                ExprKind::Local(local) => Some(local),
                _ => None,
            })
            .collect();
        if place.params.len() == read.len() {
            return b;
        }
        assert!(b.locals().len() == place.params.len() && b.stmts().is_empty());
        let mut new = BodyBuilder::new(place.owner, place.kind, span).with_type_args(args.to_vec());
        let mut moved = BTreeMap::new();
        for (id, local) in b.locals().iter().filter(|(id, _)| read.contains(id)) {
            moved.insert(
                id,
                new.param(local.name, local.ty, local.span, local.origin),
            );
        }
        for (_, expr) in b.exprs().iter() {
            let mut expr = expr.clone();
            if let ExprKind::Local(local) = &mut expr.kind {
                *local = moved[local];
            }
            new.expr(expr.ty, expr.span, expr.kind);
        }
        new
    }

    /// Says what a `let` or a function without a written type turned out to
    /// have.
    fn known_result(&self, place: &Spot, result: Ty) {
        let BodyOwner::Def(def) = place.owner else {
            return;
        };
        let mut kind = self.p.borrow().program().def(def).kind.clone();
        match &mut kind {
            DefKind::Let(decl) => decl.ty = Some(result),
            DefKind::Function(decl)
                if decl.signature.type_params.is_empty()
                    && decl.signature.result == ResultType::Inferred(None) =>
            {
                decl.signature.result = ResultType::Inferred(Some(result));
            }
            _ => return,
        }
        self.p.borrow_mut().set_kind(def, kind);
    }

    /// Writes every body that is a plain literal, and those that `=> f`
    /// stands for, then ends.
    pub(super) fn finish(self, name: &'static str, assets: Assets) -> Fixture {
        let used = |place: &Spot| match place.owner {
            BodyOwner::EntryDefault { entry, .. } => self.used.borrow().contains(&entry),
            // A function of the library has bodies only for its calls.
            BodyOwner::Def(def) => self.preludes.iter().all(|(.., own)| *own != def),
            _ => true,
        };
        let count = self.places.borrow().len();
        for n in 0..count {
            let (key, place) = self.places.borrow()[n].clone();
            if place.done || !used(&place) {
                continue;
            }
            self.write(n, &[], |p| match place.owner {
                BodyOwner::Def(def) => p.handler_call(def, &place),
                _ => p
                    .plain(place.expected)
                    .unwrap_or_else(|| panic!("{key} is not written")),
            });
        }
        let Pen {
            p,
            db,
            used,
            known,
            preludes,
            mut facts,
            ..
        } = self;
        let mut p = p.into_inner();
        let used = used.into_inner();
        for entry in &used {
            p.entry(*entry, known[entry].clone());
            // A program that does without the body lacks the source.
            let name = p.types().text(entry.name);
            let own = |(part, own, _): &&(_, String, _)| *part == entry.part && own == name;
            if let Some(&(.., def)) = preludes.iter().find(own) {
                let bodies = p.program().bodies();
                let written = bodies
                    .ids()
                    .any(|id| bodies[id].owner == BodyOwner::Def(def));
                if written {
                    assert!(p.implement(*entry, def));
                }
            }
        }
        facts.retain(|facts| used.contains(&facts.entry));
        let program = p.finish_unchecked();
        accepted(name, &program, &db);
        Fixture {
            name,
            sources: db,
            program,
            library: facts,
            assets,
        }
    }

    /// The body of a route or handler written `=> f`: a call of `f` with
    /// what it is given.
    fn handler_call(&self, def: DefId, place: &Spot) -> ExprId {
        let handler = match &self.p.borrow().program().def(def).kind {
            DefKind::Route(RouteDecl {
                handler: Some(handler),
                ..
            })
            | DefKind::On(OnDecl {
                handler: Some(handler),
                ..
            }) => *handler,
            other => panic!("{other:?} is not written"),
        };
        let Target::Def(function) = handler.target else {
            panic!("a function")
        };
        self.at.set(place.end);
        let locals: Vec<(LocalId, Ty)> = self.b(|b| {
            b.locals()
                .iter()
                .map(|(id, local)| (id, local.ty))
                .collect()
        });
        let args = (0..)
            .zip(locals)
            .map(|(n, (local, ty))| {
                let value = self.b(|b| b.expr(ty, handler.name.span, ExprKind::Local(local)));
                Arg {
                    param: ArgParam::Param(n),
                    label: None,
                    value: ArgValue::Expr(value),
                }
            })
            .collect();
        let result = self
            .signature_of(Target::Def(function))
            .result
            .ty()
            .expect("the function comes first");
        let callee = Callee::Function {
            def: function,
            type_args: Vec::new(),
        };
        let call = Call {
            callee,
            args,
            defaults: Vec::new(),
            form: CallForm::Plain,
            name: handler.name.span,
        };
        self.b(|b| b.expr(result, handler.name.span, ExprKind::Call(call)))
    }

    /// A literal, `-` before one, a list of them, or a case of the expected
    /// enum; `None` for anything else.
    fn plain(&self, expected: Option<Ty>) -> Option<ExprId> {
        let (tok, text) = self.peek();
        let base = expected.map(|ty| self.types(|t| t.base(t.without_null(ty))));
        Some(match (tok, text) {
            (Tok::Number, _) => self.num(text),
            (_, "-") => {
                self.next();
                let number = self.num(self.peek().1);
                self.neg(number)
            }
            (Tok::Text, _) if !text.contains('{') => self.s(text),
            (_, "true" | "false") => self.yes(text),
            (_, "null") => self.null(),
            (_, "[:]") => {
                let (.., span) = self.next();
                self.b(|b| b.expr(base.unwrap(), span, ExprKind::Map(Vec::new())))
            }
            (_, "[") => {
                let TyKind::List(element) = self.kind(base?) else {
                    return None;
                };
                let start = self.next().2;
                let mut items = Vec::new();
                while self.peek().1 != "]" {
                    let item = self.plain(Some(element))?;
                    items.push(self.to(item, element));
                    self.eat(",");
                }
                let span = start.cover(self.next().2);
                self.b(|b| b.expr(base.unwrap(), span, ExprKind::List(items)))
            }
            (_, ".") => {
                let at = self.at.get();
                self.next();
                let word = self.peek().1;
                self.at.set(at);
                self.c(&format!(".{word}"), base?)
            }
            _ => return None,
        })
    }

    // ── Reading along ──────────────────────────────────────────────────────

    /// Takes `text`, which comes next, apart from marks and the words that
    /// join parts.
    pub(super) fn take(&self, text: &str) -> Span {
        let source = self.text();
        loop {
            let (tok, start, end) = token(source, self.at.get());
            if source[start..].starts_with(text) {
                let end = start + text.len();
                let inside = |c: char| c.is_ascii_alphanumeric() || c == '_';
                let whole = !text.ends_with(inside) || !source[end..].starts_with(inside);
                assert!(whole, "{text:?} at {}", self.place());
                self.at.set(end);
                return self.span(start, end);
            }
            // These words say how parts belong together, as marks do.
            let joins = ["in", "else", "is"].contains(&&source[start..end]);
            assert!(
                tok == Tok::Mark || joins,
                "expected {text:?} at {}",
                self.place()
            );
            self.at.set(end);
        }
    }

    /// Takes a word or mark and returns where it begins.
    pub(super) fn k(&self, word: &str) -> usize {
        self.take(word).start() as usize
    }

    /// Takes a name, with the path before it.
    pub(super) fn n(&self, name: &str) -> Name {
        let span = self.take(name);
        Name {
            symbol: self.sym(name.trim_start_matches('.')),
            span,
        }
    }

    /// Takes the closing mark `end`, over commas and opening parentheses.
    pub(super) fn close(&self, end: &str) -> usize {
        loop {
            let (_, found, span) = self.next();
            if found == end {
                return span.end() as usize;
            }
            assert!(
                ["(", ",", ";"].contains(&found),
                "expected {end} at {}",
                self.place()
            );
        }
    }

    pub(super) fn b<R>(&self, f: impl FnOnce(&mut BodyBuilder) -> R) -> R {
        f(self
            .b
            .borrow_mut()
            .as_mut()
            .expect("a body is being written"))
    }

    pub(super) fn ty_of(&self, expr: ExprId) -> Ty {
        self.b(|b| b.exprs()[expr].ty)
    }

    pub(super) fn span_of(&self, expr: ExprId) -> Span {
        self.b(|b| b.exprs()[expr].span)
    }

    pub(super) fn start(&self, expr: ExprId) -> usize {
        self.span_of(expr).start() as usize
    }

    pub(super) fn end(&self, expr: ExprId) -> usize {
        self.span_of(expr).end() as usize
    }

    pub(super) fn e(&self, ty: Ty, start: usize, end: usize, kind: ExprKind) -> ExprId {
        let span = self.span(start, end);
        self.b(|b| b.expr(ty, span, kind))
    }

    pub(super) fn stmt(&self, start: usize, end: usize, kind: StmtKind) -> StmtId {
        let span = self.span(start, end);
        self.b(|b| b.stmt(span, kind))
    }

    pub(super) fn kind(&self, ty: Ty) -> TyKind<'static> {
        self.types(|t| match t.kind(ty) {
            TyKind::List(a) => TyKind::List(a),
            TyKind::Map(a, b) => TyKind::Map(a, b),
            TyKind::Stream(a) => TyKind::Stream(a),
            TyKind::Query(a) => TyKind::Query(a),
            TyKind::Nullable(a) => TyKind::Nullable(a),
            TyKind::Id(a) => TyKind::Id(a),
            TyKind::Scalar(a) => TyKind::Scalar(a),
            TyKind::Declared(def, _) => TyKind::Declared(def, &[]),
            _ => TyKind::Void,
        })
    }

    /// The type that this text is, as if it stood in a header.
    pub(super) fn t(&self, text: &'static str) -> Ty {
        let at = self.at.replace(0);
        self.aside.set(Some(text));
        let known = self.mentions.borrow().len();
        let ty = self.ty().ty;
        // Nobody wrote it there.
        self.mentions.borrow_mut().truncate(known);
        self.aside.set(None);
        self.at.set(at);
        ty
    }

    // ── Literals ───────────────────────────────────────────────────────────

    fn literal(&self, kind: LiteralKind, text: &str, ty: Ty) -> ExprId {
        let span = self.take(text);
        let literal = Literal {
            kind,
            text: text.into(),
            value: None,
        };
        self.b(|b| b.expr(ty, span, ExprKind::Literal(literal)))
    }

    /// A number, of any kind.
    pub(super) fn num(&self, text: &str) -> ExprId {
        let ends = |ends: &[&str]| ends.iter().any(|end| text.ends_with(end));
        let (kind, ty) = if ends(&["kb", "mb", "gb"]) {
            (LiteralKind::Size, Ty::INT)
        } else if ends(&["f"]) && !text.starts_with("0x") {
            (LiteralKind::Float, Ty::FLOAT)
        } else if ends(&["s", "m", "h"]) || ends(&["d"]) && !text.starts_with("0x") {
            (LiteralKind::Duration, Ty::DURATION)
        } else if text.contains('.') {
            (LiteralKind::Decimal, Ty::DECIMAL)
        } else {
            (LiteralKind::Int, Ty::INT)
        };
        self.literal(kind, text, ty)
    }

    /// A text or another quoted literal without holes, delimiters included.
    pub(super) fn s(&self, text: &str) -> ExprId {
        let (kind, ty) = match text.split(['"', '\'']).next().unwrap() {
            "re" => (LiteralKind::Regex, self.t("Regex")),
            "cron" => (LiteralKind::Cron, self.t("Cron")),
            "sql" => (LiteralKind::Sql, self.t("Sql")),
            "sh" => (LiteralKind::Sh, self.t("Sh")),
            _ if text.starts_with('\'') => (LiteralKind::RawStr, Ty::STR),
            _ => (LiteralKind::Str, Ty::STR),
        };
        self.literal(kind, text, ty)
    }

    /// `true` or `false`.
    pub(super) fn yes(&self, text: &str) -> ExprId {
        let kind = if text == "true" {
            LiteralKind::True
        } else {
            LiteralKind::False
        };
        self.literal(kind, text, Ty::BOOL)
    }

    pub(super) fn null(&self) -> ExprId {
        self.literal(LiteralKind::Null, "null", Ty::NULL)
    }

    /// The opening of a literal with holes, or a text between them. Nothing
    /// is passed over before the text.
    pub(super) fn tt(&self, text: &str) -> TemplatePart {
        let at = self.at.get();
        let rest = &self.text()[at..];
        assert!(
            rest.starts_with(text),
            "expected {text:?} at {}",
            self.place()
        );
        let end = at + text.len();
        self.at.set(end);
        TemplatePart::Text(Text {
            text: text.into(),
            value: None,
            span: self.span(at, end),
        })
    }

    pub(super) fn th(&self, expr: ExprId) -> TemplatePart {
        self.close("}");
        TemplatePart::Hole(expr)
    }

    /// A literal with holes, whose opening `open` was taken at `start`.
    pub(super) fn tpl(&self, start: usize, parts: Vec<TemplatePart>) -> ExprId {
        let end = self.at.get() + 1;
        assert!(
            self.text()[self.at.get()..].starts_with('"'),
            "at {}",
            self.place()
        );
        self.at.set(end);
        let (kind, ty) = match self.text().as_bytes()[start] {
            b's' if self.text()[start..].starts_with("sql") => (TemplateKind::Sql, self.t("Sql")),
            b's' => (TemplateKind::Sh, self.t("Sh")),
            _ => (TemplateKind::Str, Ty::STR),
        };
        self.e(ty, start, end, ExprKind::Template(Template { kind, parts }))
    }

    // ── Names ──────────────────────────────────────────────────────────────

    /// A local; `it` is the innermost one.
    pub(super) fn v(&self, name: &str) -> ExprId {
        let span = self.take(name);
        self.local_at(name, span)
    }

    pub(super) fn local_at(&self, name: &str, span: Span) -> ExprId {
        let local = if name == "it" {
            *self.its.borrow().last().expect("it stands for something")
        } else {
            let scope = self.scope.borrow();
            *scope
                .get(name)
                .unwrap_or_else(|| panic!("no local is called {name}"))
        };
        self.b(|b| {
            let ty = b.locals()[local].ty;
            b.expr(ty, span, ExprKind::Local(local))
        })
    }

    /// A name from outside of the body, as a value.
    pub(super) fn g(&self, name: &str) -> ExprId {
        let span = self.take(name);
        self.global_at(name, span)
    }

    pub(super) fn global_at(&self, name: &str, span: Span) -> ExprId {
        let make = |ty: Ty, name: NameRef| self.b(|b| b.expr(ty, span, ExprKind::Name(name)));
        if name == "req" {
            return make(self.t("Request"), NameRef::Context(ContextRef::Request));
        }
        let found = self.defs.borrow().get(name).copied();
        let Some(def) = found.inspect(|&def| self.is_seen(None, name, def)) else {
            let entry = self.entry_names.borrow()[name];
            let ty = self.function_type(&self.known[&entry].signature);
            self.use_entry(entry);
            return make(
                ty,
                NameRef::Entry {
                    entry,
                    type_args: Vec::new(),
                },
            );
        };
        let kind = self.p.borrow().program().def(def).kind.clone();
        match kind {
            DefKind::Context(decl) => make(decl.ty.ty, NameRef::Context(ContextRef::Def(def))),
            DefKind::Let(decl) => make(decl.ty.expect("written before"), NameRef::Let(def)),
            DefKind::Function(decl) => {
                let ty = self.function_type(&decl.signature);
                make(
                    ty,
                    NameRef::Function {
                        def,
                        type_args: Vec::new(),
                    },
                )
            }
            DefKind::ClientFn(decl) => {
                self.mention_client(def, span);
                make(self.function_type(&decl.signature), NameRef::ClientFn(def))
            }
            DefKind::Table(_) => {
                let ty = self.types(|t| {
                    let row = t.declared(def, &[]);
                    t.query(row)
                });
                make(ty, NameRef::Table(def))
            }
            other => panic!("{name} is no value: {other:?}"),
        }
    }

    pub(super) fn use_entry(&self, entry: EntryRef) {
        let mut used = self.used.borrow_mut();
        if !used.contains(&entry) {
            used.push(entry);
        }
    }

    fn function_type(&self, signature: &Signature) -> Ty {
        let params: Vec<Ty> = signature.params.iter().filter_map(Param::ty).collect();
        let result = signature.result.ty().expect("written before");
        self.types(|t| t.function(&params, result))
    }

    /// A case without a payload, `.x` or `E.x`.
    pub(super) fn c(&self, name: &str, ty: Ty) -> ExprId {
        let span = self.take(name);
        let case = self.case_of(ty, name.rsplit('.').next().unwrap());
        self.b(|b| b.expr(ty, span, ExprKind::Name(NameRef::Case(case))))
    }

    pub(super) fn case_of(&self, ty: Ty, name: &str) -> u32 {
        let name = self.sym(name);
        self.types(|t| {
            let cases = t.cases(ty).expect("an enum");
            u32::try_from(cases.iter().position(|case| case.name == name).unwrap()).unwrap()
        })
    }

    /// A field named in an invariant.
    pub(super) fn own(&self, name: &str) -> ExprId {
        let span = self.take(name);
        let symbol = self.sym(name);
        let def = self.owner_of_site();
        let ty = self.types(|t| {
            let row = t.declared(def, &[]);
            let field = t.field(row, symbol).expect("a field");
            let (ty, optional) = (field.ty, field.is_optional());
            if optional { t.nullable(ty) } else { ty }
        });
        self.b(|b| b.expr(ty, span, ExprKind::OwnField(symbol)))
    }

    fn owner_of_site(&self) -> DefId {
        let places = self.places.borrow();
        let span = self.at.get();
        let at = |place: &Spot| {
            place.source == self.source.get() && place.start <= span && span <= place.end
        };
        places
            .iter()
            .rfind(|(_, place)| at(place))
            .expect("a site")
            .1
            .def
    }

    // ── Operators and paths ────────────────────────────────────────────────

    /// Says that `(` stood before the expression.
    pub(super) fn paren(&self, expr: ExprId) -> ExprId {
        self.expect(")");
        expr
    }

    fn between(&self, left: usize, op: &str, right: usize) {
        let gap = &self.text()[left..right];
        let found = gap.trim_matches(|c: char| c.is_whitespace() || "()".contains(c));
        assert_eq!(found, op, "at {}", self.place());
    }

    pub(super) fn bin(&self, left: ExprId, op: &str, right: ExprId) -> ExprId {
        self.between(self.end(left), op, self.start(right));
        let (start, end) = (self.start(left), self.end(right));
        let binary = |op| ExprKind::Binary { op, left, right };
        let logic = |op, right| ExprKind::Logic { op, left, right };
        let compare = [
            ("==", BinaryOp::Eq),
            ("!=", BinaryOp::Ne),
            ("<", BinaryOp::Lt),
            ("<=", BinaryOp::Le),
            (">", BinaryOp::Gt),
            (">=", BinaryOp::Ge),
        ];
        if let Some((_, op)) = compare.iter().find(|(text, _)| *text == op) {
            let (l, r) = (self.ty_of(left), self.ty_of(right));
            let (left, right) = if l == Ty::NULL || r == Ty::NULL {
                (left, right)
            } else {
                // Both sides get one type (§6.3).
                let ty = self.join(l, r).expect("one type on both sides");
                (self.to(left, ty), self.to(right, ty))
            };
            return self.e(
                Ty::BOOL,
                start,
                end,
                ExprKind::Binary {
                    op: *op,
                    left,
                    right,
                },
            );
        }
        match op {
            "&&" => return self.e(Ty::BOOL, start, end, logic(LogicOp::And, right)),
            "||" => return self.e(Ty::BOOL, start, end, logic(LogicOp::Or, right)),
            "??" => {
                let l = self.ty_of(left);
                let l = self.types(|t| t.without_null(l));
                let r = self.ty_of(right);
                let ty = self.join(l, r).expect("one type on both sides");
                let maybe = self.types(|t| t.nullable(ty));
                let (left, right) = (self.to(left, maybe), self.to(right, ty));
                let op = LogicOp::Coalesce;
                return self.e(ty, start, end, ExprKind::Logic { op, left, right });
            }
            _ => {}
        }
        let op = match op {
            "+" => BinaryOp::Add,
            "-" => BinaryOp::Sub,
            "*" => BinaryOp::Mul,
            "/" => BinaryOp::Div,
            "%" => BinaryOp::Rem,
            other => panic!("no operator is written {other}"),
        };
        let base = |ty| self.types(|t| t.base(ty));
        let (l, r) = (base(self.ty_of(left)), base(self.ty_of(right)));
        let ty = match (l, r) {
            (Ty::TIME, Ty::TIME) | (Ty::DATE, Ty::DATE) => Ty::DURATION,
            (Ty::TIME | Ty::DATE | Ty::DURATION, _) => l,
            (_, Ty::DURATION) => Ty::DURATION,
            _ => self
                .join(l, r)
                .unwrap_or_else(|| panic!("operands at {}", self.place())),
        };
        if l == r || ty == Ty::DECIMAL || ty == Ty::FLOAT {
            let numeric = [Ty::INT, Ty::DECIMAL, Ty::FLOAT, Ty::STR].contains(&ty);
            if numeric {
                let (left, right) = (self.to(left, ty), self.to(right, ty));
                return self.e(ty, start, end, ExprKind::Binary { op, left, right });
            }
        }
        self.e(ty, start, end, binary(op))
    }

    fn prefix(&self, mark: &str, operand: ExprId, op: UnaryOp, ty: Ty) -> ExprId {
        let before = self.text()[..self.start(operand)].trim_end_matches([' ', '(']);
        assert!(before.ends_with(mark), "at {}", self.place());
        let start = before.len() - mark.len();
        self.e(
            ty,
            start,
            self.end(operand),
            ExprKind::Unary { op, operand },
        )
    }

    pub(super) fn not(&self, operand: ExprId) -> ExprId {
        self.prefix("!", operand, UnaryOp::Not, Ty::BOOL)
    }

    pub(super) fn neg(&self, operand: ExprId) -> ExprId {
        let ty = self.ty_of(operand);
        self.prefix("-", operand, UnaryOp::Neg, ty)
    }

    pub(super) fn throw(&self, start: usize, error: ExprId) -> ExprId {
        self.e(Ty::NEVER, start, self.end(error), ExprKind::Throw(error))
    }

    pub(super) fn field(&self, subject: ExprId, name: &str) -> ExprId {
        let span = self.take(name);
        let symbol = self.sym(name);
        let of = self.ty_of(subject);
        // What is read through a relation may be missing with it (§18.4).
        let through = self.b(|b| matches!(b.exprs()[subject].kind, ExprKind::Relation { .. }));
        let ty = self.types(|t| {
            let maybe = through && t.is_nullable(of);
            let of = if maybe { t.without_null(of) } else { of };
            let found = t.field(of, symbol);
            let field = *found.unwrap_or_else(|| panic!("no field {name} of {}", t.show(of)));
            if field.is_optional() || maybe {
                t.nullable(field.ty)
            } else {
                field.ty
            }
        });
        let start = self.start(subject);
        self.e(
            ty,
            start,
            span.end() as usize,
            ExprKind::Field {
                subject,
                name: symbol,
            },
        )
    }

    /// A relation that is followed.
    pub(super) fn rel(&self, subject: ExprId, name: &str) -> ExprId {
        let span = self.take(name);
        self.rel_at(subject, name, self.start(subject), span)
    }

    pub(super) fn rel_at(&self, subject: ExprId, name: &str, start: usize, span: Span) -> ExprId {
        let symbol = self.sym(name);
        let of = self.ty_of(subject);
        let table = self
            .types(|t| t.row_table(t.without_null(of)))
            .expect("a row");
        let (row, maybe, many) = self.relation(table, symbol).expect("a relation");
        let ty = self.types(|t| {
            if many {
                t.query(row)
            } else if maybe || t.is_nullable(of) {
                t.nullable(row)
            } else {
                row
            }
        });
        self.e(
            ty,
            start,
            span.end() as usize,
            ExprKind::Relation {
                subject,
                name: symbol,
            },
        )
    }

    /// `x?.…`; `access` gets `x` without `null`.
    pub(super) fn safe(&self, subject: ExprId, access: impl FnOnce(ExprId) -> ExprId) -> ExprId {
        let (of, span) = (self.ty_of(subject), self.span_of(subject));
        let some = self.types(|t| t.without_null(of));
        let name = self.sym("_");
        let receiver = self.b(|b| b.local(name, some, span, LocalOrigin::Receiver));
        let value = self.b(|b| b.expr(some, span, ExprKind::Local(receiver)));
        assert!(
            self.text()[span.end() as usize..].starts_with("?."),
            "at {}",
            self.place()
        );
        let access = access(value);
        let ty = self.ty_of(access);
        let ty = self.types(|t| t.nullable(ty));
        let kind = ExprKind::Safe {
            subject,
            receiver,
            access,
        };
        self.e(ty, span.start() as usize, self.end(access), kind)
    }

    /// A path that was tested for `null` before.
    pub(super) fn some(&self, operand: ExprId) -> ExprId {
        let (of, span) = (self.ty_of(operand), self.span_of(operand));
        let ty = self.types(|t| t.without_null(of));
        assert_ne!(ty, of);
        self.b(|b| b.expr(ty, span, ExprKind::Narrow(operand)))
    }

    pub(super) fn range(&self, low: ExprId, high: ExprId) -> Range {
        let gap = self.text()[self.end(low)..self.start(high)].trim();
        assert!(gap == ".." || gap == "..<", "at {}", self.place());
        Range {
            low,
            high,
            inclusive: gap == "..",
        }
    }

    pub(super) fn in_values(&self, value: ExprId, values: ExprId) -> ExprId {
        let element = match self.kind(self.ty_of(values)) {
            TyKind::List(element) => element,
            _ => panic!("a list"),
        };
        let own = self.ty_of(value);
        let ty = self.join(own, element).expect("one type on both sides");
        let list = self.types(|t| t.list(ty));
        let (value, values) = (self.to(value, ty), self.to(values, list));
        self.within(value, Within::Values(values), self.end(values))
    }

    pub(super) fn in_range(&self, value: ExprId, mut range: Range) -> ExprId {
        let mut ty = self.ty_of(value);
        for end in [range.low, range.high] {
            ty = self.join(ty, self.ty_of(end)).expect("one type");
        }
        let value = self.to(value, ty);
        range.low = self.to(range.low, ty);
        range.high = self.to(range.high, ty);
        self.within(value, Within::Range(range), self.end(range.high))
    }

    fn within(&self, value: ExprId, within: Within, end: usize) -> ExprId {
        self.e(
            Ty::BOOL,
            self.start(value),
            end,
            ExprKind::In { value, within },
        )
    }

    pub(super) fn is(&self, value: ExprId, pat: PatId) -> ExprId {
        self.bind(pat, self.ty_of(value), false);
        let end = self.b(|b| b.pats()[pat].span.end()) as usize;
        self.e(
            Ty::BOOL,
            self.start(value),
            end,
            ExprKind::Is { value, pat },
        )
    }

    pub(super) fn index(&self, subject: ExprId, at: ExprId) -> ExprId {
        let end = self.close("]");
        let of = self.ty_of(subject);
        let base = self.types(|t| t.base(of));
        let (ty, at) = match self.kind(base) {
            TyKind::List(element) => (element, at),
            TyKind::Map(key, value) => (self.types(|t| t.nullable(value)), self.to(at, key)),
            _ => (Ty::INT, at),
        };
        self.e(
            ty,
            self.start(subject),
            end,
            ExprKind::Index {
                subject,
                at: At::One(at),
            },
        )
    }

    pub(super) fn slice(&self, subject: ExprId, range: Range) -> ExprId {
        let end = self.close("]");
        let kind = ExprKind::Index {
            subject,
            at: At::Range(range),
        };
        self.e(self.ty_of(subject), self.start(subject), end, kind)
    }

    // ── Conversions ────────────────────────────────────────────────────────

    pub(super) fn same(&self, a: Ty, b: Ty) -> bool {
        self.types(|t| t.same(a, b))
    }

    /// The join of two types (§5.11).
    pub(super) fn join(&self, a: Ty, b: Ty) -> Option<Ty> {
        if a == Ty::NEVER || a == Ty::ERROR {
            return Some(b);
        }
        if b == Ty::NEVER || b == Ty::ERROR || self.same(a, b) {
            return Some(a);
        }
        if a == Ty::VOID || b == Ty::VOID {
            return Some(Ty::VOID);
        }
        if a == Ty::NULL || b == Ty::NULL {
            let other = if a == Ty::NULL { b } else { a };
            return Some(self.types(|t| t.nullable(other)));
        }
        let strip = |ty| self.types(|t| (t.without_null(ty), t.is_nullable(ty)));
        let ((a, maybe_a), (b, maybe_b)) = (strip(a), strip(b));
        let base = |ty| self.types(|t| t.base(ty));
        let joined = if self.same(a, b) {
            a
        } else if self.same(base(a), base(b)) {
            base(a)
        } else {
            match (base(a), base(b)) {
                (Ty::INT, Ty::DECIMAL) | (Ty::DECIMAL, Ty::INT) => Ty::DECIMAL,
                (Ty::INT | Ty::DECIMAL, Ty::FLOAT) => Ty::FLOAT,
                (Ty::FLOAT, Ty::INT | Ty::DECIMAL) => Ty::FLOAT,
                _ => match (self.kind(a), self.kind(b)) {
                    (TyKind::Id(row), _) if self.same(row, b) => a,
                    (_, TyKind::Id(row)) if self.same(row, a) => b,
                    _ => return None,
                },
            }
        };
        Some(if maybe_a || maybe_b {
            self.types(|t| t.nullable(joined))
        } else {
            joined
        })
    }

    /// A literal or a string with holes: what the expected type makes a
    /// `float` or a `Url`.
    pub(super) fn is_written(&self, expr: ExprId) -> bool {
        let is_text = self.b(|b| matches!(b.exprs()[expr].kind, ExprKind::Template(_)));
        is_text || self.is_literal(expr)
    }

    /// A literal, or `-` before one: what is checked against a refinement
    /// when the program is compiled (§5.5(4)). A string with holes is none,
    /// and neither is a list or a map.
    pub(super) fn is_literal(&self, expr: ExprId) -> bool {
        self.b(|b| match &b.exprs()[expr].kind {
            ExprKind::Literal(_) => true,
            ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => {
                matches!(b.exprs()[*operand].kind, ExprKind::Literal(_))
            }
            _ => false,
        })
    }

    fn convert(&self, operand: ExprId, ty: Ty, conversion: Conversion) -> ExprId {
        let span = self.span_of(operand);
        self.b(|b| {
            b.expr(
                ty,
                span,
                ExprKind::Convert {
                    operand,
                    conversion,
                },
            )
        })
    }

    /// The expression as a `want`, by the rows of §5.11.
    pub(super) fn to(&self, expr: ExprId, want: Ty) -> ExprId {
        let from = self.ty_of(expr);
        if from == Ty::NEVER || from == Ty::ERROR || want == Ty::ERROR || self.same(from, want) {
            return expr;
        }
        if want == Ty::VOID {
            // The body of a lambda, or a whole body, whose value nobody uses.
            self.unused(expr);
            let yields = ![Ty::VOID, Ty::NEVER].contains(&self.ty_of(expr));
            return if yields {
                self.convert(expr, want, Conversion::Discard)
            } else {
                expr
            };
        }
        if self.push(expr, want) {
            return expr;
        }
        let (some, nullable) = self.types(|t| (t.without_null(want), t.is_nullable(want)));
        if nullable {
            if from == Ty::NULL {
                return self.convert(expr, want, Conversion::Nullable);
            }
            if self.types(|t| t.is_nullable(from)) {
                // Only a refinement inside may differ.
                return self.convert(expr, want, Conversion::Unrefine);
            }
            let inner = self.to(expr, some);
            return self.convert(inner, want, Conversion::Nullable);
        }
        let (base, from_base) = self.types(|t| (t.base(want), t.base(from)));
        if self.is_written(expr) && self.literal_as(expr, base) {
            return self.to(expr, want);
        }
        let refine = |expr| {
            let proved = self.is_literal(expr);
            self.convert(expr, want, Conversion::Refine { proved })
        };
        let conditions = |ty| self.types(|t| t.conditions(ty).len());
        if self.same(base, from_base) {
            return if conditions(want) > 0 {
                refine(expr)
            } else {
                self.convert(expr, want, Conversion::Unrefine)
            };
        }
        if from_base == Ty::INT && base == Ty::DECIMAL {
            let plain = self.to(expr, Ty::INT);
            let wide = self.convert(plain, Ty::DECIMAL, Conversion::IntToDecimal);
            return self.to(wide, want);
        }
        match self.kind(base) {
            TyKind::Id(row) if self.same(row, from) => {
                return self.convert(expr, want, Conversion::RowToId);
            }
            TyKind::Declared(def, _) if self.types(|t| t.path(def) == "Error") => {
                return self.convert(expr, want, Conversion::ToError);
            }
            TyKind::List(_) | TyKind::Map(..) => {
                // What is inside loses a refinement. A condition of the whole
                // that the value does not have is checked after that.
                let is_known = conditions(want) == 0
                    || self.types(|t| t.conditions(want).eq(t.conditions(from)));
                return if is_known {
                    self.convert(expr, want, Conversion::Unrefine)
                } else {
                    refine(self.convert(expr, base, Conversion::Unrefine))
                };
            }
            _ => {}
        }
        let fields = |ty| self.types(|t| t.fields(ty).map(<[Field]>::to_vec));
        let (Some(have), Some(need)) = (fields(from), fields(base)) else {
            let show = |ty| self.types(|t| t.show(ty).to_string());
            panic!("no {} from {} at {}", show(want), show(from), self.place());
        };
        let missing = |from: &[Field], names: &[Field]| -> Vec<Symbol> {
            let lacks = |f: &&Field| names.iter().all(|other| other.name != f.name);
            from.iter().filter(lacks).map(|f| f.name).collect()
        };
        let dropped = missing(&have, &need);
        let filled = need
            .iter()
            .filter(|f| matches!(f.presence(), Presence::Default(_)))
            .filter(|f| have.iter().all(|other| other.name != f.name))
            .map(|f| f.name)
            .collect();
        let conversion = Conversion::Record { dropped, filled };
        if conditions(want) > 0 {
            let plain = self.convert(expr, base, conversion);
            return refine(plain);
        }
        self.convert(expr, want, conversion)
    }

    /// Gives a literal the type that is expected of it (§5.10(2)).
    fn literal_as(&self, expr: ExprId, base: Ty) -> bool {
        let from = self.ty_of(expr);
        let address = matches!(self.kind(base), TyKind::Declared(def, _)
            if self.types(|t| ["Path", "Url"].contains(&t.path(def))));
        let fits = match base {
            Ty::DECIMAL => from == Ty::INT,
            Ty::FLOAT => from == Ty::INT || from == Ty::DECIMAL,
            _ => address && from == Ty::STR,
        };
        if fits {
            self.b(|b| {
                b.expr_mut(expr).ty = base;
                if let ExprKind::Unary { operand, .. } = b.exprs()[expr].kind {
                    b.expr_mut(operand).ty = base;
                }
            });
        }
        fits
    }

    /// Hands an expected type on to the branches of a construct, which then
    /// has that type. `false` for any other expression.
    fn push(&self, expr: ExprId, want: Ty) -> bool {
        let mut kind = self.b(|b| b.exprs()[expr].kind.clone());
        match &mut kind {
            ExprKind::Block(Block {
                value: Some(value), ..
            }) => *value = self.to(*value, want),
            ExprKind::If {
                then,
                otherwise: Some(otherwise),
                ..
            } => {
                *then = self.to(*then, want);
                *otherwise = self.to(*otherwise, want);
            }
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    arm.body = self.to(arm.body, want);
                }
            }
            ExprKind::Catch { operand, handler } => {
                *operand = self.to(*operand, want);
                match handler {
                    Handler::All { body, .. } => *body = self.to(*body, want),
                    Handler::Arms(arms) => {
                        for arm in arms {
                            arm.body = self.to(arm.body, want);
                        }
                    }
                }
            }
            ExprKind::Lambda(lambda) => {
                let TyResult::Function(result) = self.function_result(want) else {
                    return false;
                };
                let body = self.b(|b| b.lambdas()[*lambda].body);
                let body = self.to(body, result);
                self.b(|b| {
                    let lambda = b.lambda_mut(*lambda);
                    lambda.body = body;
                    lambda.result = result;
                });
            }
            ExprKind::List(items) => {
                let TyKind::List(element) = self.kind(self.types(|t| t.base(t.without_null(want))))
                else {
                    return false;
                };
                if self.types(|t| t.is_nullable(want) || t.conditions(want).len() > 0) {
                    return false;
                }
                for item in items {
                    *item = self.to(*item, element);
                }
            }
            _ => return false,
        }
        self.b(|b| {
            let expr = b.expr_mut(expr);
            expr.ty = want;
            expr.kind = kind;
        });
        true
    }

    fn function_result(&self, ty: Ty) -> TyResult {
        self.types(|t| match t.kind(t.resolve(ty)) {
            TyKind::Function(_, result) => TyResult::Function(result),
            _ => TyResult::Other,
        })
    }
}

enum TyResult {
    Function(Ty),
    Other,
}
