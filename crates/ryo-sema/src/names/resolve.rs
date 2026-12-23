//! The names inside of the declarations of one file.
//!
//! A walk over the packed tree with a list of what is still to do, so that
//! neither a deep tree nor a long chain of operators needs a deep stack.
//! Every step of [`Do`] is small, and the steps of a node are written down in
//! the order in which the text has them, which is the order in which they
//! are done.
//!
//! What is bound stands in one table by name, [`Resolver::near`]. Opening a
//! scope marks the place in a list of what was there before each change, and
//! closing it undoes the list down to the mark: a scope costs what is bound
//! in it, however much is around it.

use super::flat::{At, Flat};
use super::report::{self, Fixed};
use super::scope::{FileAt, Scopes};
use super::table::{
    Binder, Binding, BindingId, Called, CalledId, Candidate, CandidateList, FileNames, Inner, Item,
    Lookup, Missing, Outer, Resolution,
};
use crate::hir::ContextRef;
use crate::ty::{DefId, Id, Types};
use rustc_hash::FxHashMap;
use ryo_base::{Diagnostic, Span, Symbol, TextRange, codes};
use ryo_syntax::kinds::{SyntaxKind, WordClass};

/// What a name stands for inside of a declaration.
#[derive(Debug, Clone, Copy)]
enum Near {
    Binding {
        id: BindingId,
        /// Whether it was refused because nothing may see it. It is there
        /// so that its uses have no report of their own, and is in nobody's
        /// way.
        stray: bool,
    },
    TypeParam(u32),
    OwnField,
    /// The binding of a branch of a `parallel` that is open.
    Branch {
        parallel: u32,
        branch: u32,
        at: At,
    },
}

/// From which on what is bound can be seen. What stands in an option, in a
/// default or in the arguments of a refinement sees nothing that is bound
/// around it.
#[derive(Debug, Clone, Copy, Default)]
struct Floor {
    bindings: u32,
    parallels: u32,
    /// Whether fields of an invariant are not seen either.
    fields: bool,
}

/// A step.
#[derive(Debug, Clone, Copy)]
enum Do {
    /// A declaration.
    Decl(At),
    /// An expression, a statement or a part of one.
    Expr(At),
    /// A condition: an expression whose last pattern after `is` may bind
    /// names if `seen` says so.
    Cond {
        at: At,
        seen: bool,
    },
    /// A written type.
    Type(At),
    /// A pattern, which binds names in the scope that is open. `seen` says
    /// whether anything can use them.
    Pattern {
        at: At,
        seen: bool,
    },
    /// Binds the name of a token.
    Bind(At, Binder),
    /// Binds the names of a `let` or a `var`.
    Let(At, Binder),
    /// Opens a scope.
    Open,
    /// Closes the scope that was opened last.
    Close,
    /// Closes a scope of an expression: names that were refused go on in the
    /// scope around it.
    CloseExpr,
    /// Something that sees no local, and what is seen again after it.
    Outside(At),
    Floor(Floor),
    /// The next branch of the innermost `parallel`.
    Branch(u32),
    EndParallel,
    /// Makes the fields of a record or a table known to its invariants.
    Fields(At),
    EndFields,
}

/// What is left of the scopes that were opened.
#[derive(Debug, Clone, Copy)]
struct Mark {
    undo: usize,
    stray: usize,
}

/// The parts of a [`Resolver`] that are kept from one file to the next, for
/// their memory alone.
#[derive(Debug, Default)]
pub(super) struct Room {
    memo: FxHashMap<Symbol, Lookup>,
    lists: FxHashMap<Symbol, CandidateList>,
    near: FxHashMap<Symbol, Near>,
    undo: Vec<(Symbol, Option<Near>)>,
    marks: Vec<Mark>,
    stray: Vec<(Symbol, BindingId)>,
    work: Vec<Do>,
    parallels: Vec<u32>,
    spine: Vec<At>,
}

/// A file and what is around it.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place<'a> {
    pub(super) scopes: &'a Scopes,
    pub(super) from: FileAt,
    pub(super) flat: &'a Flat,
    pub(super) text: &'a str,
}

/// Resolves the names inside of the declarations of a file.
///
/// The result depends on the tree of the file and on the scopes, and on
/// nothing else. `types` is there for the symbols of the names.
pub(super) fn file(
    place: Place<'_>,
    types: &mut Types,
    room: &mut Room,
    diagnostics: &mut Vec<Diagnostic>,
) -> FileNames {
    let Place {
        scopes,
        from,
        flat,
        text,
    } = place;
    room.memo.clear();
    room.lists.clear();
    let mut resolver = Resolver {
        scopes,
        from,
        flat,
        text,
        types,
        room,
        diagnostics,
        out: FileNames::new(scopes.files[from].file),
        floor: Floor::default(),
        owner: None,
        is_component: false,
        open_fields: false,
        unparsed: false,
        in_end_tag: false,
    };
    for item in flat.children(0) {
        if flat.kind(item) == SyntaxKind::ITEM {
            let decl = flat
                .children(item)
                .find(|&one| super::flat::declares(flat.kind(one)));
            if let Some(decl) = decl {
                resolver.unparsed = scopes.decl_at(from, decl).syntax.unparsed;
                resolver.run(Do::Decl(decl));
            }
        }
    }
    resolver.out
}

struct Resolver<'a> {
    scopes: &'a Scopes,
    from: FileAt,
    flat: &'a Flat,
    text: &'a str,
    types: &'a mut Types,
    room: &'a mut Room,
    diagnostics: &'a mut Vec<Diagnostic>,
    out: FileNames,
    floor: Floor,
    /// The declaration whose type parameters are open.
    owner: Option<DefId>,
    /// Whether the parameters are those of a component.
    is_component: bool,
    /// Whether an unknown name can be a field that a spread brings.
    open_fields: bool,
    /// Whether the parser found a mistake in the top-level declaration. Its
    /// names are resolved as far as it goes, and nothing is said about them.
    unparsed: bool,
    /// Whether the names are those of an end tag, whose mistakes were reported
    /// at the start tag.
    in_end_tag: bool,
}

impl<'a> Resolver<'a> {
    fn run(&mut self, first: Do) {
        self.room.work.push(first);
        while let Some(step) = self.room.work.pop() {
            match step {
                Do::Decl(at) => self.decl(at),
                Do::Expr(at) => self.expr(at),
                Do::Cond { at, seen } => self.cond(at, seen),
                Do::Type(at) => self.ty(at),
                Do::Pattern { at, seen } => self.pattern(at, seen),
                Do::Bind(at, binder) => {
                    self.bind(at, binder);
                }
                Do::Let(at, binder) => {
                    for name in self.bound(at) {
                        self.bind(name, binder);
                    }
                }
                Do::Open => self.open(),
                Do::Close => self.close(),
                Do::CloseExpr => self.close_expr(),
                Do::Outside(at) => {
                    let before = self.floor;
                    self.floor = Floor {
                        bindings: self.out.bindings.len() as u32,
                        parallels: self.room.parallels.len() as u32,
                        fields: true,
                    };
                    self.plan(|work, _| work.extend([Do::Expr(at), Do::Floor(before)]));
                }
                Do::Floor(floor) => self.floor = floor,
                Do::Branch(branch) => {
                    if let Some(innermost) = self.room.parallels.last_mut() {
                        *innermost = branch;
                    }
                }
                Do::EndParallel => {
                    self.room.parallels.pop();
                }
                Do::Fields(body) => self.fields(body),
                Do::EndFields => self.open_fields = false,
            }
        }
    }

    /// Writes down steps in the order in which they are to be done.
    fn plan(&mut self, steps: impl FnOnce(&mut Vec<Do>, &'a Flat)) {
        let from = self.room.work.len();
        steps(&mut self.room.work, self.flat);
        self.room.work[from..].reverse();
    }

    // ── Scopes ─────────────────────────────────────────────────────────────

    fn open(&mut self) {
        self.room.marks.push(Mark {
            undo: self.room.undo.len(),
            stray: self.room.stray.len(),
        });
    }

    fn close(&mut self) {
        let mark = self.undo();
        self.room.stray.truncate(mark.stray);
    }

    fn close_expr(&mut self) {
        let mark = self.undo();
        for n in mark.stray..self.room.stray.len() {
            let (name, id) = self.room.stray[n];
            self.set(name, Near::Binding { id, stray: true });
        }
    }

    fn undo(&mut self) -> Mark {
        let mark = self.room.marks.pop().expect("a scope is closed once");
        for (name, before) in self.room.undo.drain(mark.undo..).rev() {
            match before {
                Some(before) => self.room.near.insert(name, before),
                None => self.room.near.remove(&name),
            };
        }
        mark
    }

    fn set(&mut self, name: Symbol, near: Near) {
        let before = self.room.near.insert(name, near);
        self.room.undo.push((name, before));
    }

    /// What a name stands for inside of the declaration, as far as this
    /// place sees it.
    fn near(&self, name: Symbol) -> Option<Near> {
        let near = *self.room.near.get(&name)?;
        let seen = match near {
            Near::Binding { id, .. } => id.index() as u32 >= self.floor.bindings,
            Near::TypeParam(_) => true,
            Near::OwnField => !self.floor.fields,
            // In its own branch, the binding begins after its statement.
            Near::Branch {
                parallel, branch, ..
            } => {
                parallel >= self.floor.parallels && self.room.parallels[parallel as usize] != branch
            }
        };
        seen.then_some(near)
    }

    /// Whether a name in an invariant may be a field that only the types
    /// show: that is left open.
    fn may_be_field(&self, at: At) -> bool {
        self.open_fields && !self.floor.fields && self.flat.kind(at) == SyntaxKind::LOWER
    }

    // ── Names ──────────────────────────────────────────────────────────────

    fn word(&self, at: At) -> &'a str {
        self.flat.text(at, self.text)
    }

    fn symbol(&mut self, at: At) -> Symbol {
        let word = self.word(at);
        self.types.name(word)
    }

    fn span(&self, at: At) -> Span {
        let elem = self.flat.get(at);
        self.span_of(elem.start, elem.end)
    }

    fn span_of(&self, start: u32, end: u32) -> Span {
        Span::new(self.out.file, TextRange::new(start, end))
    }

    fn binding_span(&self, id: BindingId) -> Span {
        let binding = self.out.bindings[id.index()];
        let len = self.types.text(binding.name).len() as u32;
        self.span_of(binding.at, binding.at + len)
    }

    fn note(&mut self, at: At, resolution: Resolution) {
        let start = self.flat.get(at).start;
        self.out.entries.push((start, resolution));
    }

    fn item(&mut self, at: At, item: Item) {
        self.note(at, Resolution::Item(item));
    }

    fn report(&mut self, report: Diagnostic) {
        if !(self.unparsed || self.in_end_tag) {
            self.diagnostics.push(report);
        }
    }

    /// Says that the name at a place stands for nothing.
    fn fail(&mut self, at: At, report: Diagnostic) {
        self.report(report);
        self.item(at, Item::Error);
    }

    fn lookup(&mut self, name: Symbol) -> Lookup {
        let (scopes, from) = (self.scopes, self.from);
        let known = self.room.memo.entry(name);
        *known.or_insert_with(|| scopes.lookup(from, name))
    }

    fn candidates(&mut self, name: Symbol) -> CandidateList {
        if let Some(&known) = self.room.lists.get(&name) {
            return known;
        }
        let start = self.out.candidates.len();
        self.scopes
            .candidates(self.from, name, &mut self.out.candidates);
        let list = CandidateList {
            start: start as u32,
            len: (self.out.candidates.len() - start) as u32,
        };
        self.room.lists.insert(name, list);
        list
    }

    /// What a module or a package is called in a report.
    fn kind_of(item: Item) -> &'static str {
        match item {
            Item::Package(_) => "a package",
            Item::LibraryModule(_) => "a module of the library",
            Item::Std => "the library",
            Item::Step(_) => "a directory",
            _ => "a module",
        }
    }

    /// The report of a name that a lookup does not find; `None` if there is
    /// a reason to say nothing.
    fn missing(&self, at: At, found: Lookup, is_head: bool) -> Option<Diagnostic> {
        match found {
            Lookup::Found(_) => None,
            Lookup::Hidden(def) => Some(self.hidden(at, def)),
            Lookup::Nothing(why) => why
                .is_mistake(is_head)
                .then(|| report::unknown(self.span(at), self.word(at))),
        }
    }

    fn hidden(&self, at: At, def: DefId) -> Diagnostic {
        let decl = &self.scopes.decls[self.scopes.by_def[&def]];
        let (span, word) = (self.span(at), self.word(at));
        report::hidden(codes::NAM0003, span, word, self.scopes, self.from, decl)
    }

    fn not_found(&mut self, at: At, found: Lookup, is_head: bool) {
        match self.missing(at, found, is_head) {
            Some(report) => self.fail(at, report),
            None => self.item(at, Item::Error),
        }
    }

    fn module_as_value(&mut self, at: At, item: Item) {
        let report = report::module_as_value(self.span(at), self.word(at), Self::kind_of(item));
        self.fail(at, report);
    }

    fn is_fixed(&self, name: Symbol) -> bool {
        Fixed::of(self.scopes.standard.words, name).is_some()
    }

    /// Refuses a name that is a variable of a neighbouring branch. If it is a
    /// fixed name, the report where it is bound is the only one.
    fn other_branch(&mut self, at: At, bound: At) {
        let name = self.symbol(at);
        if self.is_fixed(name) {
            return self.item(at, Item::Error);
        }
        let report = report::other_branch(self.span(at), self.word(at), self.span(bound));
        self.fail(at, report);
    }

    /// What a fixed name means here, whatever another branch wrongly binds:
    /// `req` is a value, and `std` leads to something if a `.` follows it.
    fn fixed_item(&mut self, name: Symbol, is_head: bool) -> Option<Item> {
        match self.is_fixed(name).then(|| self.lookup(name))? {
            Lookup::Found(item) => Some(item).filter(|item| is_head || !item.is_module()),
            _ => None,
        }
    }

    /// Resolves a name that stands for itself, not called and not the head of
    /// a path.
    fn value(&mut self, at: At) {
        if let Some(item) = self.name(at, false) {
            self.module_as_value(at, item);
        }
    }

    /// Resolves a name. A module is given back and not written down: what it
    /// is depends on what follows.
    fn name(&mut self, at: At, is_head: bool) -> Option<Item> {
        let name = self.symbol(at);
        match self.near(name) {
            Some(Near::Binding { id, .. }) => self.note(at, Resolution::Binding(id)),
            Some(Near::TypeParam(index)) => self.type_param(at, index),
            Some(Near::OwnField) => self.note(at, Resolution::OwnField(name)),
            Some(Near::Branch { at: bound, .. }) => match self.fixed_item(name, is_head) {
                Some(item) if item.is_module() => return Some(item),
                Some(item) => self.item(at, item),
                None => self.other_branch(at, bound),
            },
            None if self.may_be_field(at) => {}
            None => match self.lookup(name) {
                Lookup::Found(item) if item.is_module() => return Some(item),
                Lookup::Found(item) => self.item(at, item),
                missing => self.not_found(at, missing, is_head),
            },
        }
        None
    }

    fn type_param(&mut self, at: At, index: u32) {
        let owner = self.owner.expect("a declaration has the type parameter");
        self.note(at, Resolution::TypeParam { owner, index });
    }

    /// Resolves a name that is called.
    fn called(&mut self, at: At) {
        let name = self.symbol(at);
        let inner = match self.near(name) {
            Some(Near::Binding { id, .. }) => Some(Inner::Binding(id)),
            Some(Near::OwnField) => Some(Inner::OwnField(name)),
            Some(Near::TypeParam(index)) => return self.type_param(at, index),
            Some(Near::Branch { at: bound, .. }) => return self.other_branch(at, bound),
            None if self.may_be_field(at) => return,
            None => None,
        };
        let outer = match self.lookup(name) {
            Lookup::Found(item) => {
                let candidates = match item {
                    Item::Functions(_) | Item::LibraryFunctions(_) | Item::Def(_) => {
                        Some(self.candidates(name))
                    }
                    _ => None,
                };
                // A definition is a candidate if it is a `let`.
                let candidates = candidates.filter(|list| match item {
                    Item::Def(def) => {
                        self.out.candidates(*list).first() == Some(&Candidate::Let(def))
                    }
                    _ => true,
                });
                match candidates {
                    Some(list) => Outer::Candidates(list),
                    None if inner.is_none() && item == Item::Error => {
                        return self.item(at, Item::Error);
                    }
                    None if inner.is_none() && item.is_module() => {
                        return self.module_as_value(at, item);
                    }
                    None => Outer::Item(item),
                }
            }
            missing if inner.is_none() => return self.not_found(at, missing, false),
            _ => Outer::Candidates(CandidateList { start: 0, len: 0 }),
        };
        self.call(at, Called { inner, outer });
    }

    /// The name after the `.` of a call, where what is before it is no
    /// module. Which functions it can be is known once the types are, but a
    /// local with the name may be meant too, or would be if it were not that
    /// of another branch. A fixed name is never that of another branch.
    fn dot_called(&mut self, at: At) {
        if self.flat.kind(at) != SyntaxKind::LOWER {
            return;
        }
        let name = self.symbol(at);
        let inner = match self.near(name) {
            Some(Near::Binding { id, .. }) => Inner::Binding(id),
            Some(Near::Branch { at: bound, .. }) if !self.is_fixed(name) => Inner::OtherBranch {
                at: self.flat.get(bound).start,
            },
            Some(Near::TypeParam(_) | Near::OwnField | Near::Branch { .. }) | None => return,
        };
        let called = Called {
            inner: Some(inner),
            outer: Outer::Candidates(self.candidates(name)),
        };
        self.call(at, called);
    }

    fn call(&mut self, at: At, called: Called) {
        let id = CalledId::new(self.out.called.len());
        self.out.called.push(called);
        self.note(at, Resolution::Called(id));
    }

    /// Resolves a name in a module. A module in it is given back.
    fn member(&mut self, at: At, within: Item, before: &str) -> Option<Item> {
        let name = self.symbol(at);
        match self.scopes.member(self.from, within, name) {
            Lookup::Found(item) if item.is_module() => return Some(item),
            Lookup::Found(item) => self.item(at, item),
            Lookup::Hidden(def) => {
                let report = self.hidden(at, def);
                self.fail(at, report);
            }
            Lookup::Nothing(why) => self.no_member(at, why, before),
        }
        None
    }

    fn no_member(&mut self, at: At, why: Missing, before: &str) {
        if !why.is_mistake(false) {
            return self.item(at, Item::Error);
        }
        let report = report::no_member(self.span(at), self.word(at), &format!("`{before}`"));
        self.fail(at, report);
    }

    /// Resolves a name of a type, a tag, a handler or an event that may be
    /// qualified: what stands before the last part can only be a module.
    fn path(&mut self, at: At) {
        let is_name =
            |at: &At| matches!(self.flat.kind(*at), SyntaxKind::LOWER | SyntaxKind::UPPER);
        // One that breaks off ends in something that is no name.
        let last = self.flat.children(at).last().filter(is_name);
        let mut within: Option<(Item, &str)> = None;
        for part in self.flat.children(at).filter(is_name) {
            let Some((item, before)) = within else {
                if Some(part) == last {
                    return self.value(part);
                }
                let head = self.head(part);
                within = Some((head, self.word(part)));
                continue;
            };
            let word = self.word(part);
            if item == Item::Error {
                self.item(part, Item::Error);
            } else if Some(part) == last {
                if let Some(module) = self.member(part, item, before) {
                    self.module_as_value(part, module);
                }
            } else {
                let name = self.symbol(part);
                let next = self.scopes.module_in(self.from, item, name);
                match next {
                    Some(next) => self.item(part, next),
                    None => {
                        let why = self.scopes.missing_in(self.from, item, name);
                        self.no_member(part, why, before);
                    }
                }
                within = Some((next.unwrap_or(Item::Error), word));
            }
        }
    }

    fn head(&mut self, at: At) -> Item {
        let name = self.symbol(at);
        if let Some(item) = self.scopes.head(self.from, name, true) {
            self.item(at, item);
            return item;
        }
        if self.scopes.missing(self.from, name).is_mistake(true) {
            let report = report::unknown_head(self.span(at), self.word(at));
            self.fail(at, report);
        } else {
            self.item(at, Item::Error);
        }
        Item::Error
    }

    // ── Declarations ───────────────────────────────────────────────────────

    fn decl(&mut self, at: At) {
        use SyntaxKind as K;
        let flat = self.flat;
        let kind = flat.kind(at);
        self.owner = Some(self.scopes.decl_at(self.from, at).syntax.def);
        // Its name is what follows the keyword: its result can be an `UPPER`
        // too.
        let name = flat.children(at).nth(1);
        self.is_component =
            kind == K::FN_DECL && name.is_some_and(|name| flat.kind(name) == K::UPPER);
        if matches!(kind, K::FN_DECL | K::TYPE_DECL | K::ENUM_DECL) {
            self.open();
            if let Some(list) = flat.child(at, K::TYPE_PARAMS) {
                self.type_params(list);
            }
        }
        self.plan(|work, _| match kind {
            K::LET_DECL => {
                work.extend(flat.after(at, K::COLON).map(Do::Type));
                work.extend(flat.after(at, K::EQ).map(Do::Expr));
            }
            K::FN_DECL => {
                params(work, flat, flat.child(at, K::PARAMS), true);
                work.extend(flat.after(at, K::THIN_ARROW).map(Do::Type));
                work.extend(flat.child(at, K::BLOCK).map(Do::Expr));
                work.push(Do::Close);
            }
            K::TYPE_DECL => {
                work.extend(flat.after(at, K::EQ).map(Do::Type));
                if let Some(body) = flat.child(at, K::RECORD_BODY) {
                    members(work, flat, body);
                }
                work.push(Do::Close);
            }
            K::ENUM_DECL => {
                for case in flat.children(at).filter(|&one| flat.kind(one) == K::CASE) {
                    params(work, flat, flat.child(case, K::PARAMS), false);
                }
                work.push(Do::Close);
            }
            K::ERROR_DECL => params(work, flat, flat.child(at, K::PARAMS), false),
            K::TABLE_DECL => members(work, flat, at),
            K::CONTEXT_DECL => {
                work.extend(flat.written_type(at).map(Do::Type));
                work.extend(flat.child(at, K::BLOCK).map(Do::Expr));
            }
            K::TEST_DECL => work.extend(flat.child(at, K::BLOCK).map(Do::Expr)),
            K::JOB_DECL => {
                options(work, flat, at);
                work.push(Do::Open);
                params(work, flat, flat.child(at, K::PARAMS), true);
                work.extend(flat.child(at, K::BLOCK).map(Do::Expr));
                work.push(Do::Close);
            }
            K::ROUTE_DECL => {
                options(work, flat, at);
                work.push(Do::Open);
                params(work, flat, flat.child(at, K::ROUTE_PARAMS), true);
                work.extend(flat.child(at, K::BLOCK).map(Do::Expr));
                work.push(Do::Close);
                work.extend(flat.child(at, K::QUAL_LOWER).map(Do::Expr));
            }
            K::ON_DECL => {
                let event = flat.children(at).nth(1);
                let event = event.filter(|&one| matches!(flat.kind(one), K::UPPER | K::QUAL_UPPER));
                work.extend(event.map(Do::Expr));
                options(work, flat, at);
                work.push(Do::Open);
                let name = flat.after(at, K::L_PAREN);
                let name = name.filter(|&one| flat.kind(one) == K::LOWER);
                work.extend(name.map(|name| Do::Bind(name, Binder::Event)));
                work.extend(flat.child(at, K::BLOCK).map(Do::Expr));
                work.push(Do::Close);
                work.extend(flat.child(at, K::QUAL_LOWER).map(Do::Expr));
            }
            K::GROUP_DECL => {
                options(work, flat, at);
                // Nothing can use what a guard binds. The names are refused
                // there, and known to the routes and groups in this one, so
                // that none is reported for them again. The options stand
                // outside.
                work.push(Do::Open);
                let guards = flat.children(at);
                for guard in guards.filter(|&one| flat.kind(one) == K::REQUIRE_STMT) {
                    work.extend(flat.children(guard).skip(1).map(Do::Expr));
                }
                let is_member = |one: &At| matches!(flat.kind(*one), K::ROUTE_DECL | K::GROUP_DECL);
                work.extend(flat.children(at).filter(is_member).map(Do::Decl));
                work.push(Do::Close);
            }
            K::CLIENT_DECL => {
                options(work, flat, at);
                for one in flat
                    .children(at)
                    .filter(|&one| flat.kind(one) == K::CLIENT_FN)
                {
                    options(work, flat, one);
                    work.push(Do::Open);
                    params(work, flat, flat.child(one, K::PARAMS), true);
                    work.push(Do::Close);
                    work.extend(flat.after(one, K::THIN_ARROW).map(Do::Type));
                }
            }
            _ => {}
        });
    }

    fn type_params(&mut self, list: At) {
        let mut first: FxHashMap<Symbol, At> = FxHashMap::default();
        let all = self.flat.children(list);
        let all = all.filter(|&one| self.flat.kind(one) == SyntaxKind::UPPER);
        for (index, at) in (0..).zip(all) {
            let name = self.symbol(at);
            if let Some(&other) = first.get(&name) {
                let (span, other) = (self.span(at), self.span(other));
                self.report(report::type_param_twice(span, self.word(at), other));
                continue;
            }
            first.insert(name, at);
            self.set(name, Near::TypeParam(index));
        }
    }

    /// Makes the fields of a record type or the columns of a table known, and
    /// the `id` that a row has besides them.
    fn fields(&mut self, body: At) {
        let flat = self.flat;
        if flat.kind(body) == SyntaxKind::TABLE_DECL {
            let id = self.types.name("id");
            self.set(id, Near::OwnField);
        }
        for member in flat.children(body) {
            match flat.kind(member) {
                SyntaxKind::FIELD | SyntaxKind::COLUMN => {
                    let label = flat.children(member).next();
                    if let Some(label) = label.filter(|&one| flat.kind(one) == SyntaxKind::LOWER) {
                        let name = self.symbol(label);
                        self.set(name, Near::OwnField);
                    }
                }
                SyntaxKind::SPREAD => self.open_fields = true,
                _ => {}
            }
        }
    }

    // ── Types ──────────────────────────────────────────────────────────────

    fn ty(&mut self, at: At) {
        use SyntaxKind as K;
        let flat = self.flat;
        match flat.kind(at) {
            K::LOWER => {
                if let Some(word) = super::table::Builtin::from_text(self.word(at)) {
                    self.item(at, Item::Builtin(word));
                }
            }
            K::UPPER => self.value(at),
            K::QUAL_UPPER => self.path(at),
            K::ERROR => {}
            // The labels stay open; `...T` names a type.
            K::TYPE_PROJ => self.plan(|work, _| {
                for one in flat.children(at).filter(|&one| flat.kind(one) == K::TPROJ) {
                    work.extend(flat.after(one, K::DOT_DOT_DOT).map(Do::Type));
                    work.extend(flat.child(one, K::TYPE_PROJ).map(Do::Type));
                }
            }),
            K::REFINEMENT => self.plan(|work, _| {
                for one in flat
                    .children(at)
                    .filter(|&one| flat.kind(one) == K::REFINE_ARG)
                {
                    work.extend(flat.after(one, K::COLON).map(Do::Outside));
                }
            }),
            K::RECORD_TYPE => self.plan(|work, _| {
                for one in flat.children(at).filter(|&one| flat.kind(one) == K::FIELD) {
                    work.extend(flat.written_type(one).map(Do::Type));
                    work.extend(flat.after(one, K::EQ).map(Do::Outside));
                }
            }),
            kind if kind.is_token() => {}
            _ => self.plan(|work, _| work.extend(flat.children(at).map(Do::Type))),
        }
    }

    // ── Expressions and statements ─────────────────────────────────────────

    fn expr(&mut self, at: At) {
        use SyntaxKind as K;
        let flat = self.flat;
        let is_error = |at: &At| flat.kind(*at) == K::ERROR;
        match flat.kind(at) {
            K::LOWER | K::UPPER => self.value(at),
            K::QUAL_LOWER | K::QUAL_UPPER => self.path(at),
            K::POSTFIX => self.postfix(at),
            K::ERROR => {}
            // `.case` belongs to an enum that only the types show.
            K::PRIMARY => {
                let inner = flat.after(at, K::L_PAREN);
                self.plan(|work, _| work.extend(inner.map(Do::Expr)));
            }
            K::AND_EXPR => self.plan(|work, _| {
                work.extend([Do::Open, Do::Cond { at, seen: false }, Do::CloseExpr]);
            }),
            K::COMPARE if flat.child(at, K::IS_KW).is_some() => self.cond(at, false),
            K::BLOCK => self.plan(|work, _| {
                work.push(Do::Open);
                work.extend(flat.children(at).map(Do::Expr));
                work.push(Do::Close);
            }),
            K::LET_STMT | K::VAR_STMT => self.plan(|work, _| {
                value_of(work, flat, at);
                work.push(let_step(flat, at));
            }),
            K::PLACE => {
                let mut parts = flat.children(at);
                if let Some(root) = parts.next().filter(|&one| flat.kind(one) == K::LOWER) {
                    self.value(root);
                }
                self.plan(|work, _| indexes(work, flat, at));
            }
            K::FOR_STMT => self.plan(|work, _| {
                work.extend(flat.child(at, K::HEAD_EXPR).map(Do::Expr));
                work.push(Do::Open);
                let names = flat.children(at).filter(|&one| flat.kind(one) == K::LOWER);
                work.extend(names.map(|name| Do::Bind(name, Binder::For)));
                work.extend(flat.child(at, K::BLOCK).map(Do::Expr));
                work.push(Do::Close);
            }),
            K::IF_EXPR | K::WHILE_STMT => self.plan(|work, _| {
                // What a condition binds is there for the block after it.
                let mut open = false;
                for child in flat.children(at) {
                    match flat.kind(child) {
                        K::HEAD_EXPR => {
                            let cond = Do::Cond {
                                at: child,
                                seen: true,
                            };
                            work.extend([Do::Open, cond]);
                            open = true;
                        }
                        K::BLOCK => {
                            work.push(Do::Expr(child));
                            if std::mem::take(&mut open) {
                                work.push(Do::CloseExpr);
                            }
                        }
                        _ => {}
                    }
                }
                if open {
                    work.push(Do::CloseExpr);
                }
            }),
            K::REQUIRE_STMT => self.require(at),
            K::PARALLEL_STMT => self.parallel(at),
            K::LAMBDA => self.plan(|work, _| {
                work.push(Do::Open);
                let head = flat.child(at, K::LAMBDA_HEAD);
                let bare = flat.children(at).next();
                let bare = bare.filter(|&one| flat.kind(one) == K::LOWER);
                lambda_params(work, flat, head);
                work.extend(bare.map(|name| Do::Bind(name, Binder::Lambda)));
                work.extend(flat.after(at, K::FAT_ARROW).map(Do::Expr));
                work.push(Do::Close);
            }),
            K::TRAILING_BLOCK => self.plan(|work, _| {
                work.push(Do::Open);
                lambda_params(work, flat, flat.child(at, K::BLOCK_PARAMS));
                work.extend(flat.children(at).map(Do::Expr));
                work.push(Do::Close);
            }),
            // Its names were bound already.
            K::BLOCK_PARAMS => {}
            K::HANDLER => self.plan(|work, _| {
                work.push(Do::Open);
                let name = flat.children(at).next();
                let name = name.filter(|&one| flat.kind(one) == K::LOWER);
                work.extend(name.map(|name| Do::Bind(name, Binder::Catch)));
                work.extend(flat.after(at, K::FAT_ARROW).map(Do::Expr));
                let arms = flat.children(at).filter(|&one| flat.kind(one) == K::ARM);
                work.extend(arms.map(Do::Expr));
                work.push(Do::Close);
            }),
            K::ARM => self.plan(|work, _| {
                work.push(Do::Open);
                let pattern = flat.child(at, K::PATTERN);
                work.extend(pattern.map(|at| Do::Pattern { at, seen: true }));
                work.extend(flat.after(at, K::IF_KW).map(Do::Expr));
                work.extend(flat.after(at, K::FAT_ARROW).map(Do::Expr));
                work.push(Do::Close);
            }),
            // The label stays open.
            K::ARG => self.plan(|work, _| work.extend(flat.after(at, K::COLON).map(Do::Expr))),
            K::REC_ENTRY => self.plan(|work, _| {
                work.extend(flat.after(at, K::COLON).map(Do::Expr));
                work.extend(flat.after(at, K::DOT_DOT_DOT).map(Do::Expr));
            }),
            K::PROJECTION => self.plan(|work, _| {
                let entries = flat.children(at);
                work.extend(
                    entries
                        .filter(|&one| flat.kind(one) == K::PROJ_ENTRY)
                        .map(Do::Expr),
                );
            }),
            K::PROJ_ENTRY => self.proj_entry(at),
            K::ELEMENT => self.element(at),
            K::ATTRIBUTE => self.plan(|work, _| {
                work.extend(flat.after(at, K::EQ).map(Do::Expr));
            }),
            // Every other node has expressions and nothing else in it, and
            // every other token is no name.
            kind if kind.is_token() => {}
            _ => self.plan(|work, _| {
                work.extend(flat.children(at).filter(|one| !is_error(one)).map(Do::Expr));
            }),
        }
    }

    /// A chain of suffixes, from the innermost outward. Each name behind a
    /// module is sought in that module, until one is something else.
    fn postfix(&mut self, at: At) {
        use SyntaxKind as K;
        let flat = self.flat;
        let mut spine = std::mem::take(&mut self.room.spine);
        spine.clear();
        let mut head = at;
        while flat.kind(head) == K::POSTFIX {
            spine.push(head);
            head += 1;
        }
        // The first element of the suffix of a node.
        let suffix = |node: At| flat.children(node).nth(1);
        let suffix_kind = |n: usize| {
            let node = n.checked_sub(1).map(|n| spine[n]);
            node.and_then(suffix).map(|one| flat.kind(one))
        };
        let is_call = |kind: Option<K>| matches!(kind, Some(K::CALL_ARGS | K::TRAILING_BLOCK));
        let is_name = |at: At| matches!(flat.kind(at), K::LOWER | K::UPPER);

        let from = self.room.work.len();
        let next = suffix_kind(spine.len());
        let mut within: Option<(Item, &str)> = None;
        if !is_name(head) {
            self.room.work.push(Do::Expr(head));
        } else if is_call(next) {
            self.called(head);
        } else if next == Some(K::DOT) {
            if let Some(item) = self.name(head, true) {
                self.item(head, item);
                within = Some((item, self.word(head)));
            }
        } else {
            self.value(head);
        }
        for n in (0..spine.len()).rev() {
            let next = suffix_kind(n);
            let mut parts = flat.children(spine[n]).skip(1);
            let Some(first) = parts.next() else {
                continue;
            };
            match flat.kind(first) {
                K::DOT | K::QUESTION_DOT => {
                    let name = match parts.next() {
                        Some(name) if is_name(name) => name,
                        // Something that does not belong there, with its
                        // report.
                        other => {
                            within = None;
                            self.room.work.extend(other.map(Do::Expr));
                            continue;
                        }
                    };
                    let Some((item, before)) = within.take() else {
                        if is_call(next) {
                            self.dot_called(name);
                        }
                        continue;
                    };
                    let Some(module) = self.member(name, item, before) else {
                        continue;
                    };
                    if next == Some(K::DOT) {
                        self.item(name, module);
                        within = Some((module, self.word(name)));
                    } else {
                        self.module_as_value(name, module);
                    }
                }
                K::L_BRACK => self.room.work.extend(parts.next().map(Do::Expr)),
                _ => self.room.work.push(Do::Expr(first)),
            }
        }
        self.room.work[from..].reverse();
        self.room.spine = spine;
    }

    /// A condition, or an operand of a chain of `&&`. A name that a test
    /// binds is seen by what follows it in the chain, and by what follows the
    /// condition if `seen` says so. Parentheses change nothing. That a name
    /// reaches more than the next operand is an interim reading, and so is
    /// what is said of parentheses.
    fn cond(&mut self, at: At, seen: bool) {
        use SyntaxKind as K;
        let flat = self.flat;
        match flat.kind(at) {
            K::HEAD_EXPR => self.plan(|work, _| {
                work.extend(flat.children(at).map(|at| Do::Cond { at, seen }));
            }),
            K::PRIMARY if flat.child(at, K::L_PAREN).is_some() => self.plan(|work, _| {
                let inner = flat.after(at, K::L_PAREN);
                work.extend(inner.map(|at| Do::Cond { at, seen }));
            }),
            K::AND_EXPR => self.plan(|work, _| {
                let right = flat.after(at, K::AMP_AMP);
                let left = flat.children(at).next();
                work.extend(left.map(|at| Do::Cond { at, seen: true }));
                work.extend(right.map(|at| Do::Cond { at, seen }));
            }),
            K::COMPARE if flat.child(at, K::IS_KW).is_some() => self.plan(|work, _| {
                work.extend(flat.children(at).next().map(Do::Expr));
                let pattern = flat.child(at, K::PATTERN);
                work.extend(pattern.map(|at| Do::Pattern { at, seen }));
            }),
            _ => self.plan(|work, _| work.push(Do::Expr(at))),
        }
    }

    /// `require`. With an `else`, and nothing but a test in the condition,
    /// the statements that follow see what the test binds, and the `else`
    /// does not. That any other `require` binds nothing for them is an interim
    /// reading.
    fn require(&mut self, at: At) {
        use SyntaxKind as K;
        let flat = self.flat;
        let Some(cond) = flat.children(at).nth(1) else {
            return;
        };
        let otherwise = flat.after(at, K::ELSE_KW);
        let mut test = cond;
        while flat.kind(test) == K::PRIMARY
            && let Some(inner) = flat.after(test, K::L_PAREN)
        {
            test = inner;
        }
        let pattern = flat.child(test, K::PATTERN);
        let pattern = pattern.filter(|_| flat.kind(test) == K::COMPARE);
        self.plan(|work, _| match (pattern, otherwise) {
            (Some(pattern), Some(otherwise)) => {
                work.extend(flat.children(test).next().map(Do::Expr));
                work.push(Do::Expr(otherwise));
                work.push(Do::Pattern {
                    at: pattern,
                    seen: true,
                });
            }
            _ => {
                work.push(Do::Expr(cond));
                work.extend(otherwise.map(Do::Expr));
            }
        });
    }

    /// `parallel`. The names of its own `let`s are there after the block, and
    /// in no other branch.
    fn parallel(&mut self, at: At) {
        use SyntaxKind as K;
        let flat = self.flat;
        let Some(block) = flat.child(at, K::BLOCK) else {
            return;
        };
        let is_let = |at: &At| matches!(flat.kind(*at), K::LET_STMT | K::VAR_STMT);
        self.open();
        let parallel = self.room.parallels.len() as u32;
        // The branches count from 1, so that 0 is none of them.
        self.room.parallels.push(0);
        for (branch, one) in (1..).zip(flat.children(block)) {
            if !is_let(&one) {
                continue;
            }
            for at in self.bound(let_binding(flat, one)) {
                let name = self.symbol(at);
                // A local that is there already is another mistake, and so is
                // a second branch that binds the name. A binding of a branch
                // around this one stays out of reach.
                if self.near(name).is_none() {
                    let near = Near::Branch {
                        parallel,
                        branch,
                        at,
                    };
                    self.set(name, near);
                }
            }
        }
        self.plan(|work, _| {
            for (branch, one) in (1..).zip(flat.children(block)) {
                work.extend([Do::Branch(branch), Do::Open]);
                if is_let(&one) {
                    value_of(work, flat, one);
                } else {
                    work.push(Do::Expr(one));
                }
                work.push(Do::Close);
            }
            work.extend([Do::EndParallel, Do::Close]);
            work.extend(
                flat.children(block)
                    .filter(is_let)
                    .map(|one| let_step(flat, one)),
            );
        });
    }

    /// An entry of a projection. A field stays open, but what is written in
    /// the suffixes after it does not.
    fn proj_entry(&mut self, at: At) {
        use SyntaxKind as K;
        let flat = self.flat;
        let mut children = flat.children(at);
        let first = children.next().map(|one| flat.kind(one));
        let second = children.next();
        if first == Some(K::DOT_DOT_DOT) {
            return self.plan(|work, _| work.extend(second.map(Do::Type)));
        }
        if second.is_some_and(|one| flat.kind(one) == K::COLON) {
            return self.plan(|work, _| work.extend(children.next().map(Do::Expr)));
        }
        let mut parts = flat.children(at).skip(1).peekable();
        while let Some(part) = parts.next() {
            if matches!(flat.kind(part), K::DOT | K::QUESTION_DOT)
                && let Some(name) = parts.next()
                && let Some(&call) = parts.peek()
                && matches!(flat.kind(call), K::CALL_ARGS | K::TRAILING_BLOCK)
            {
                self.dot_called(name);
            }
        }
        self.plan(|work, _| {
            indexes(work, flat, at);
            work.extend(
                flat.children(at)
                    .skip(1)
                    .filter(|&one| {
                        matches!(
                            flat.kind(one),
                            K::CALL_ARGS | K::TRAILING_BLOCK | K::PROJECTION
                        )
                    })
                    .map(Do::Expr),
            );
        });
    }

    /// An element. The name in its end tag means what the one in its start
    /// tag means, and a mistake in it has one report.
    fn element(&mut self, at: At) {
        use SyntaxKind as K;
        let flat = self.flat;
        for child in flat.children(at) {
            match flat.kind(child) {
                K::END_TAG_START => self.in_end_tag = true,
                K::UPPER => self.value(child),
                K::TAG_NAME => self.path(child),
                _ => {}
            }
        }
        self.in_end_tag = false;
        self.plan(|work, _| {
            let nodes = flat.children(at).filter(|&one| {
                matches!(
                    flat.kind(one),
                    K::ATTRIBUTE | K::HOLE | K::ELEMENT | K::FRAGMENT
                )
            });
            work.extend(nodes.map(Do::Expr));
        });
    }

    // ── Bindings ───────────────────────────────────────────────────────────

    /// The names that the left side of a `let` binds. A reserved word that
    /// stands for itself is reported.
    fn bound(&mut self, at: At) -> Vec<At> {
        use SyntaxKind as K;
        let flat = self.flat;
        if flat.kind(at) == K::LOWER {
            return vec![at];
        }
        let mut names = Vec::new();
        for child in flat.children(at) {
            match flat.kind(child) {
                K::LOWER => names.push(child),
                K::BIND_FIELD => match flat.after(child, K::COLON) {
                    Some(name) if flat.kind(name) == K::LOWER => names.push(name),
                    Some(_) => {}
                    None => names.extend(flat.children(child).next()),
                },
                _ => {}
            }
        }
        names
    }

    /// Binds the name of a token in the scope that is open.
    fn bind(&mut self, at: At, binder: Binder) -> Option<BindingId> {
        self.bind_as(at, binder, false)
    }

    fn bind_as(&mut self, at: At, binder: Binder, stray: bool) -> Option<BindingId> {
        let (span, word) = (self.span(at), self.word(at));
        if self.flat.kind(at) != SyntaxKind::LOWER {
            let class = self.flat.kind(at).word_class();
            if class == Some(WordClass::Reserved) {
                self.report(report::reserved(span, word));
            }
            return None;
        }
        let name = self.types.name(word);
        if let Some(fixed) = Fixed::of(self.scopes.standard.words, name) {
            let is_children = fixed == Fixed::Children;
            if !(is_children && binder == Binder::Param && self.is_component) {
                let what = match binder {
                    Binder::Param => "a parameter",
                    _ => "a local",
                };
                self.report(fixed.report(span, what));
            } else if let Some(Near::Binding { id, .. }) = self.near(name) {
                let first = self.binding_span(id);
                self.report(report::local_twice(span, word, first));
            }
        } else if stray {
            // It has its report.
        } else if let Some(Near::Binding { id, stray: false }) = self.near(name) {
            let first = self.binding_span(id);
            self.report(report::local_twice(span, word, first));
        } else if let Lookup::Found(Item::Context(context)) = self.lookup(name) {
            let place = match context {
                ContextRef::Request => None,
                ContextRef::Def(def) => {
                    let decl = &self.scopes.decls[self.scopes.by_def[&def]];
                    decl.name.map(|name| name.span)
                }
            };
            self.report(report::local_like_context(span, word, place));
        }
        let id = BindingId::new(self.out.bindings.len());
        self.out.bindings.push(Binding {
            name,
            at: span.range.start(),
            binder,
        });
        self.set(name, Near::Binding { id, stray });
        if stray {
            self.room.stray.push((name, id));
        }
        self.note(at, Resolution::Binding(id));
        Some(id)
    }

    /// Binds the names of a pattern in the scope that is open, and resolves
    /// the names of types in it.
    ///
    /// The names are gathered first: one that several alternatives bind is
    /// one local. Binding a fixed name is a mistake whether or not something
    /// can use it, and that is the only one that is reported.
    fn pattern(&mut self, at: At, seen: bool) {
        let mut names = PatternNames::default();
        self.pattern_names(at, &mut names);
        let mut firsts = names.found.iter().filter(|one| one.same.is_none());
        let first = firsts.find(|one| !self.is_fixed(one.name));
        if let (false, Some(first)) = (seen, first) {
            let report = report::bound_for_nothing(self.span(first.at), self.word(first.at));
            self.report(report);
        }
        let mut ids: Vec<Option<BindingId>> = Vec::with_capacity(names.found.len());
        for one in &names.found {
            let id = match one.same {
                Some(same) => {
                    let id = ids[same];
                    if let Some(id) = id {
                        self.note(one.at, Resolution::Binding(id));
                    }
                    id
                }
                None => self.bind_as(one.at, Binder::Pattern, !seen),
            };
            ids.push(id);
        }
    }

    fn pattern_names(&mut self, at: At, names: &mut PatternNames) {
        use SyntaxKind as K;
        let flat = self.flat;
        let mut work = vec![Part::Pattern(at)];
        while let Some(part) = work.pop() {
            let from = work.len();
            match part {
                Part::Pattern(at) => {
                    let several = flat.child(at, K::PIPE).is_some();
                    let all = flat.children(at);
                    let all = all.filter(|&one| !matches!(flat.kind(one), K::PIPE | K::ERROR));
                    if several {
                        names.begin();
                        for one in all {
                            work.extend([Part::Alt(one), Part::EndAlt]);
                        }
                        work.push(Part::End);
                    } else {
                        work.extend(all.map(Part::Alt));
                    }
                }
                Part::Alt(at) => match flat.kind(at) {
                    K::LOWER => {
                        let name = self.symbol(at);
                        names.add(at, name, self.is_fixed(name));
                    }
                    K::ALT | K::PAT_FIELDS | K::LIST_PATS | K::REST => {
                        let mut children = flat.children(at).peekable();
                        // `.case` belongs to an enum that only the types show.
                        if children.next_if(|&one| flat.kind(one) == K::DOT).is_some() {
                            children.next();
                        }
                        work.extend(children.map(Part::Alt));
                    }
                    K::UPPER => self.value(at),
                    K::QUAL_UPPER => self.path(at),
                    K::FIELD_PAT => work.extend(flat.after(at, K::COLON).map(Part::Alt)),
                    K::PATTERN => work.push(Part::Pattern(at)),
                    kind if kind.word_class() == Some(WordClass::Reserved)
                        && !matches!(kind, K::TRUE_KW | K::FALSE_KW | K::NULL_KW) =>
                    {
                        self.report(report::reserved(self.span(at), self.word(at)));
                    }
                    _ => {}
                },
                Part::EndAlt => {
                    if let Some((at, first)) = names.end_alternative() {
                        let (span, word) = (self.span(at), self.word(at));
                        self.report(report::alternatives(span, word, first));
                    }
                }
                Part::End => names.end(),
            }
            work[from..].reverse();
        }
    }
}

/// A part of a pattern that is still to be read.
enum Part {
    Pattern(At),
    /// An alternative or anything in one.
    Alt(At),
    EndAlt,
    End,
}

/// A name that a pattern binds.
struct Found {
    at: At,
    name: Symbol,
    /// The one in an earlier alternative that it is the same local as.
    same: Option<usize>,
    /// Whether an alternative that lacks it is not reported: it is a fixed
    /// name, or a pattern inside of this one was reported for lacking it.
    excused: bool,
}

/// The names of a pattern, and the alternatives that are open.
#[derive(Default)]
struct PatternNames {
    found: Vec<Found>,
    open: Vec<Alternatives>,
}

struct Alternatives {
    /// The names of the alternatives so far, with the last that has each.
    names: FxHashMap<Symbol, (usize, u32)>,
    /// How many of them every alternative has to have.
    needed: usize,
    /// The number of the one that is being read, and where its names begin.
    number: u32,
    start: usize,
    reported: bool,
}

impl PatternNames {
    fn add(&mut self, at: At, name: Symbol, excused: bool) {
        self.found.push(Found {
            at,
            name,
            same: None,
            excused,
        });
    }

    fn begin(&mut self) {
        self.open.push(Alternatives {
            names: FxHashMap::default(),
            needed: 0,
            number: 0,
            start: self.found.len(),
            reported: false,
        });
    }

    /// Compares the alternative that ends with those before it. Gives the
    /// first name that not all of them bind, and whether an earlier one has
    /// it; at most once for each pattern, and once for each name.
    fn end_alternative(&mut self) -> Option<(At, bool)> {
        let open = self.open.last_mut()?;
        let needed = open.needed;
        let (mut shared, mut extra) = (0, None);
        for n in open.start..self.found.len() {
            let one = &self.found[n];
            if one.same.is_some() {
                continue;
            }
            match open.names.get_mut(&one.name) {
                None => {
                    open.names.insert(one.name, (n, open.number));
                    if !one.excused {
                        open.needed += 1;
                        extra = extra.or(Some(n));
                    }
                }
                // Twice in one alternative: binding it will show it.
                Some((_, last)) if *last == open.number => {}
                Some((first, last)) => {
                    *last = open.number;
                    shared += usize::from(!self.found[*first].excused);
                    self.found[n].same = Some(*first);
                }
            }
        }
        let number = open.number;
        open.number += 1;
        open.start = self.found.len();
        if number == 0 || open.reported {
            return None;
        }
        let lost = || {
            let lost = open.names.values().filter(|one| one.1 != number);
            lost.map(|one| one.0)
                .filter(|&n| !self.found[n].excused)
                .min()
        };
        let lost = || (shared < needed).then(lost).flatten();
        let report = extra.map(|n| (n, false));
        let (n, first) = report.or_else(|| lost().map(|n| (n, true)))?;
        open.reported = true;
        self.found[n].excused = true;
        Some((self.found[n].at, first))
    }

    fn end(&mut self) {
        self.open.pop();
    }
}

// ── Steps ──────────────────────────────────────────────────────────────────

/// The parameters of a declaration. Each is bound after its type and its
/// default, so that a default sees those before it; those of a case or an
/// error are fields, and `bind` is false.
fn params(work: &mut Vec<Do>, flat: &Flat, list: Option<At>, bind: bool) {
    use SyntaxKind as K;
    for param in list.into_iter().flat_map(|list| flat.children(list)) {
        if !matches!(flat.kind(param), K::PARAM | K::ROUTE_PARAM) {
            continue;
        }
        work.extend(flat.written_type(param).map(Do::Type));
        work.extend(flat.after(param, K::IN_KW).map(Do::Expr));
        work.extend(flat.after(param, K::EQ).map(Do::Expr));
        let name = flat.children(param).next().filter(|_| bind);
        let name = name.filter(|&one| flat.kind(one) == K::LOWER);
        work.extend(name.map(|name| Do::Bind(name, Binder::Param)));
    }
}

/// The members of a record type or a table: types and defaults, which see no
/// field, and then the invariants, which do.
fn members(work: &mut Vec<Do>, flat: &Flat, body: At) {
    use SyntaxKind as K;
    let mut invariants = false;
    for member in flat.children(body) {
        match flat.kind(member) {
            K::FIELD | K::COLUMN => {
                work.extend(flat.written_type(member).map(Do::Type));
                work.extend(flat.after(member, K::EQ).map(Do::Expr));
                let mods = flat.children(member);
                for one in mods.filter(|&one| flat.kind(one) == K::COLUMN_MOD) {
                    work.extend(flat.child(one, K::UPPER).map(Do::Type));
                }
            }
            K::SPREAD => work.extend(flat.after(member, K::DOT_DOT_DOT).map(Do::Type)),
            K::POLICY_DECL => work.extend(flat.after(member, K::EQ).map(Do::Expr)),
            K::INVARIANT => invariants = true,
            _ => {}
        }
    }
    if invariants {
        work.extend([Do::Open, Do::Fields(body)]);
        for member in flat.children(body) {
            if flat.kind(member) == K::INVARIANT {
                work.push(Do::Open);
                work.extend(flat.children(member).nth(1).map(Do::Expr));
                work.push(Do::Close);
            }
        }
        work.extend([Do::EndFields, Do::Close]);
    }
}

/// The options of a declaration: a record, whose labels stay open, and in
/// which a name alone is a value as in any other.
fn options(work: &mut Vec<Do>, flat: &Flat, decl: At) {
    let options = flat.child(decl, SyntaxKind::OPTIONS);
    let record = options.and_then(|one| flat.child(one, SyntaxKind::RECORD_LIT));
    work.extend(record.map(Do::Expr));
}

/// The left side of a `let` or a `var`.
fn let_binding(flat: &Flat, at: At) -> At {
    // A statement without one has something else there, which binds nothing.
    flat.children(at).nth(1).unwrap_or(at)
}

fn let_step(flat: &Flat, at: At) -> Do {
    let binder = match flat.kind(at) {
        SyntaxKind::VAR_STMT => Binder::Var,
        _ => Binder::Let,
    };
    Do::Let(let_binding(flat, at), binder)
}

/// The type and the value of a `let` or a `var`.
fn value_of(work: &mut Vec<Do>, flat: &Flat, at: At) {
    work.extend(flat.after(at, SyntaxKind::COLON).map(Do::Type));
    work.extend(flat.after(at, SyntaxKind::EQ).map(Do::Expr));
}

fn lambda_params(work: &mut Vec<Do>, flat: &Flat, list: Option<At>) {
    for one in list.into_iter().flat_map(|list| flat.children(list)) {
        let name = match flat.kind(one) {
            SyntaxKind::LOWER => Some(one),
            SyntaxKind::LAMBDA_PARAM => {
                work.extend(flat.after(one, SyntaxKind::COLON).map(Do::Type));
                let name = flat.children(one).next();
                name.filter(|&name| flat.kind(name) == SyntaxKind::LOWER)
            }
            _ => None,
        };
        work.extend(name.map(|name| Do::Bind(name, Binder::Lambda)));
    }
}

/// The expressions in square brackets among the children of a node.
fn indexes(work: &mut Vec<Do>, flat: &Flat, at: At) {
    let mut children = flat.children(at);
    while let Some(child) = children.next() {
        if flat.kind(child) == SyntaxKind::L_BRACK {
            work.extend(children.next().map(Do::Expr));
        }
    }
}
