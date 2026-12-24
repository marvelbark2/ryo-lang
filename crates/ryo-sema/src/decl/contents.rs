//! The contents of one declaration, and the parts of its header.

use super::columns::{Class, Member, Members};
use super::fields::{Listed, listed, presence};
use super::look::{Base, Need, Shape};
use super::number;
use super::read::{Reader, Room};
use super::report::{self, quote};
use super::source::Place;
use super::tree::{At, Tree, is_label};
use crate::hir::{HeaderPart, Mention, PartKind};
use crate::ty::{
    CaseDecl, Column, ColumnKind, Contents, DeclKind, DefId, ErrorDecl, Field, Invariant, Name,
    Policy, PolicyAction, RecordDecl, TableDecl, TableKey, ToMany, Ty, TypeRef,
};
use rustc_hash::FxHashMap;
use ryo_base::{Span, Symbol, codes};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::lex::string_value;

/// Says what is wrong with a field: where its name is, the name, and its type.
type Refuse<'r> = &'r dyn Fn(Span, &str, Option<At>) -> Option<ryo_base::Diagnostic>;

/// A type that is written, and the names in it.
#[derive(Debug, Clone)]
pub(super) struct WrittenAt {
    pub(super) at: At,
    pub(super) ty: Ty,
    pub(super) mentions: Vec<Mention>,
}

/// A declaration that is being read.
#[derive(Debug)]
pub(super) struct Reading {
    pub(super) def: DefId,
    pub(super) place: Place,
    kind: DeclKind,
    /// What has to be read before the contents can be put together, and how
    /// much of it is done.
    work: Vec<Work>,
    next: usize,
    reader: Option<Reader>,
    /// The types that are done, in order.
    pub(super) written: Vec<WrittenAt>,
    types: FxHashMap<At, Ty>,
    spreads: FxHashMap<At, Shape>,
    /// The type of the `message` of an error, if it is no `str`.
    message: Option<At>,
    is_lost: bool,
}

#[derive(Debug, Clone, Copy)]
enum Work {
    Type(At),
    /// The fields of a type that a spread names.
    Spread(At),
    /// The type of the `message` of an error.
    Message(At),
}

/// What a declaration says.
pub(super) struct Header {
    pub(super) contents: Contents,
    pub(super) parts: Vec<HeaderPart>,
    /// How many fields each spread has brought.
    pub(super) brought: Vec<usize>,
    /// The members that are left out.
    pub(super) left: Vec<At>,
    /// Whether names are missing because of it.
    pub(super) is_incomplete: bool,
}

impl Reading {
    pub(super) fn new(def: DefId, place: Place, kind: DeclKind, tree: &Tree<'_>) -> Reading {
        Reading {
            def,
            place,
            kind,
            work: work(tree, place.at, kind),
            next: 0,
            reader: None,
            written: Vec::new(),
            types: FxHashMap::default(),
            spreads: FxHashMap::default(),
            message: None,
            is_lost: false,
        }
    }

    /// Reads the types, up to the end or to something that has to be known
    /// first.
    pub(super) fn run(&mut self, room: &mut Room<'_>) -> Result<(), Need> {
        while let Some(&work) = self.work.get(self.next) {
            match work {
                Work::Type(at) => {
                    let reader = self.reader.get_or_insert_with(|| {
                        let mut reader = Reader::default();
                        reader.begin(at, false);
                        reader
                    });
                    let ty = reader.run(room)?;
                    let reader = self.reader.take().unwrap_or_default();
                    self.is_lost |= reader.is_lost && self.kind == DeclKind::Alias;
                    self.types.insert(at, ty);
                    self.written.push(WrittenAt {
                        at,
                        ty,
                        mentions: reader.mentions,
                    });
                }
                Work::Spread(at) => {
                    let shape = room.looks.shape(room.types, room.from, self.ty(at))?;
                    self.spreads.insert(at, shape);
                }
                Work::Message(at) => {
                    let base = room.looks.base(room.types, room.from, self.ty(at))?;
                    let is_str = base.is_none_or(|it| matches!(it.base, Base::Str | Base::Broken));
                    self.message = (!is_str).then_some(at);
                }
            }
            self.next += 1;
        }
        Ok(())
    }

    fn ty(&self, at: At) -> Ty {
        self.types.get(&at).copied().unwrap_or(Ty::ERROR)
    }

    /// Puts the contents together.
    pub(super) fn finish(&mut self, room: &mut Room<'_>, table: Option<&Members>) -> Header {
        let mut made = Made {
            is_incomplete: self.is_lost,
            ..Made::default()
        };
        let (tree, at) = (room.tree, self.place.at);
        for param in tree.type_params(at) {
            let name = tree.name(param, room.types);
            made.part(PartKind::TypeParam, Some(name), None, name.span);
        }
        let contents = match self.kind {
            DeclKind::Record => self.record(room, &mut made),
            DeclKind::Enum => self.cases(room, &mut made),
            DeclKind::Error => self.error(room, &mut made),
            DeclKind::Table => self.table(room, &mut made, table.unwrap_or(&Members::default())),
            DeclKind::Alias | DeclKind::Opaque => {
                let target = tree.after(at, SyntaxKind::EQ);
                let ty = target.map_or(Ty::ERROR, |target| self.ty(target));
                let span = target.map_or(end_of(tree, at), |target| tree.span(target));
                made.part(PartKind::Alias, None, Some(TypeRef { ty, span }), span);
                Contents::Alias(ty)
            }
        };
        Header {
            contents,
            parts: made.parts,
            brought: made.brought,
            left: made.left,
            is_incomplete: made.is_incomplete,
        }
    }

    fn record(&self, room: &mut Room<'_>, made: &mut Made) -> Contents {
        let tree = room.tree;
        let mut fields = FieldList::default();
        let body = tree.child(self.place.at, SyntaxKind::RECORD_BODY);
        let mut invariants = Vec::new();
        for at in body.into_iter().flat_map(|body| tree.children(body)) {
            match tree.kind(at) {
                SyntaxKind::FIELD => self.field(room, made, &mut fields, at, None, &|_, _, _| None),
                SyntaxKind::SPREAD => self.spread(room, made, &mut fields, at),
                SyntaxKind::INVARIANT => invariants.extend(invariant(room, made, at)),
                _ => {}
            }
        }
        Contents::Record(RecordDecl {
            fields: room.types.record(&fields.all),
            invariants,
        })
    }

    /// A field, unless there is one with its name. `refuse` says what is
    /// wrong with a name: its type is the error type then.
    fn field(
        &self,
        room: &mut Room<'_>,
        made: &mut Made,
        list: &mut FieldList,
        at: At,
        case: Option<u32>,
        refuse: Refuse<'_>,
    ) {
        let tree = room.tree;
        let Some(label) = tree.label(at) else {
            made.is_incomplete = true;
            return;
        };
        let name = tree.name(label, room.types);
        let word = tree.word(label);
        if let Some(&first) = list.names.get(&name.symbol) {
            let code = codes::TYP0009;
            room.report(report::twice(code, name.span, "a field", word, first));
            made.left.push(at);
            return;
        }
        let place = tree.written_type(at);
        let mut ty = place.map_or(Ty::ERROR, |place| self.ty(place));
        if let Some(what) = refuse(name.span, word, place) {
            room.report(what);
            ty = Ty::ERROR;
        }
        let presence = presence(room, at, label, ty);
        list.names.insert(name.symbol, name.span);
        list.all.push(Field::new(name.symbol, ty, presence));
        let span = place.map_or(name.span, |place| tree.span(place));
        let ty = TypeRef { ty, span };
        made.part(PartKind::Field(case), Some(name), Some(ty), tree.span(at));
    }

    /// `...T` in a record type. It brings all fields of `T` or none.
    fn spread(&self, room: &mut Room<'_>, made: &mut Made, list: &mut FieldList, at: At) {
        let tree = room.tree;
        let place = tree.after(at, SyntaxKind::DOT_DOT_DOT);
        let shape = place.and_then(|place| self.spreads.get(&place));
        let (Some(place), Some(shape)) = (place, shape) else {
            made.lose(at);
            return;
        };
        let span = tree.span(place);
        let fields = match shape {
            Shape::Fields(fields) => fields,
            Shape::Broken | Shape::Cut => return made.lose(at),
            Shape::Other => {
                room.report(report::spread_of(span, &quote(tree.word(place))));
                return made.lose(at);
            }
        };
        let brought = room.looks.all(room.types, fields);
        let place_of = |field: &Field| list.names.get(&field.name).copied();
        if let Some(first) = brought.iter().find_map(place_of) {
            let twice = brought.iter().filter(|field| place_of(field).is_some());
            let twice = twice.map(|field| room.types.text(field.name).to_owned());
            let twice: Vec<String> = twice.collect();
            room.report(report::spread_twice(span, &twice, first));
            return made.lose(at);
        }
        made.is_incomplete |= fields.incomplete;
        let names = brought.iter().map(|field| (field.name, span));
        list.names.extend(names);
        made.brought.push(brought.len());
        list.all.extend(brought);
        let ty = room.ref_of(self.ty(place), place);
        made.part(PartKind::Spread, None, Some(ty), tree.span(at));
    }

    fn cases(&self, room: &mut Room<'_>, made: &mut Made) -> Contents {
        let tree = room.tree;
        let mut cases = Vec::new();
        for Listed { at, label, first } in listed(tree, tree.of_kind(self.place.at, CASE)) {
            let Some(label) = label else {
                made.is_incomplete = true;
                continue;
            };
            let name = tree.name(label, room.types);
            if let Some(first) = first {
                let (code, word) = (codes::TYP0018, tree.word(label));
                let first = tree.span(first);
                room.report(report::twice(code, name.span, "a case", word, first));
                made.left.push(at);
                continue;
            }
            made.part(PartKind::Case, Some(name), None, name.span);
            let case = Some(cases.len() as u32);
            let mut fields = FieldList::default();
            for field in params(tree, at) {
                self.field(room, made, &mut fields, field, case, &|span, word, _| {
                    (word == "type").then(|| report::tag_field(span))
                });
            }
            cases.push(CaseDecl {
                name: name.symbol,
                payload: room.types.record(&fields.all),
            });
        }
        Contents::Enum(cases)
    }

    fn error(&self, room: &mut Room<'_>, made: &mut Made) -> Contents {
        let (tree, at) = (room.tree, self.place.at);
        let mut fields = FieldList::default();
        for field in params(tree, at) {
            self.field(room, made, &mut fields, field, None, &|span, word, ty| {
                let is_reserved = RESERVED.contains(&word);
                let is_other = word == "message" && ty.is_some() && ty == self.message;
                match ty {
                    _ if is_reserved => Some(report::reserved_field(span, word)),
                    Some(ty) if is_other => Some(report::message_field(tree.span(ty))),
                    _ => None,
                }
            });
        }
        let number = tree.child(at, SyntaxKind::INT);
        let status = number.map(|number| {
            let read = number::read(tree.kind(number), tree.word(number));
            let status = match read {
                Some(Ok(number::Number::Int(status))) => u16::try_from(status).ok(),
                _ => None,
            };
            let status = status.filter(|status| (400..=599).contains(status));
            if status.is_none() {
                room.report(report::status(tree.span(number)));
            }
            status.unwrap_or(500)
        });
        let span = number.map_or(end_of(tree, at), |number| tree.span(number));
        made.part(PartKind::Status, None, None, span);
        Contents::Error(ErrorDecl {
            status: status.unwrap_or(500),
            fields: room.types.record(&fields.all),
        })
    }

    // ── Tables ─────────────────────────────────────────────────────────────

    fn table(&self, room: &mut Room<'_>, made: &mut Made, members: &Members) -> Contents {
        let (tree, at) = (room.tree, self.place.at);
        let mut table = TableDecl {
            stored_name: stored_name(room, made, at),
            key: TableKey::Generated,
            columns: Vec::new(),
            many: Vec::new(),
            uniques: Vec::new(),
            indexes: Vec::new(),
            policies: Vec::new(),
            invariants: Vec::new(),
        };
        let mut columns = members.all.iter();
        let mut actions: Vec<(PolicyAction, Span)> = Vec::new();
        for at in tree.children(at) {
            match tree.kind(at) {
                SyntaxKind::COLUMN => {
                    let member = columns.next().filter(|member| member.listed.at == at);
                    if let Some(member) = member {
                        self.column(room, made, &mut table, member);
                    }
                }
                kind @ (SyntaxKind::INDEX_DECL | SyntaxKind::UNIQUE_DECL) => {
                    let names = tree.of_kind(at, SyntaxKind::LOWER);
                    let names: Vec<Name> = names.map(|at| tree.name(at, room.types)).collect();
                    let columns = names.iter().map(|name| members.column(name.symbol));
                    let Some(columns) = columns.collect::<Option<Vec<u32>>>() else {
                        made.lose(at);
                        continue;
                    };
                    let (kind, list) = match kind {
                        SyntaxKind::INDEX_DECL => (PartKind::Index, &mut table.indexes),
                        _ => (PartKind::Unique, &mut table.uniques),
                    };
                    list.push(columns);
                    made.part(kind, None, None, tree.span(at));
                    for name in names {
                        made.part(PartKind::KeyColumn, Some(name), None, name.span);
                    }
                }
                SyntaxKind::POLICY_DECL => {
                    let Some((word, action)) = action_of(tree, at) else {
                        made.lose(at);
                        continue;
                    };
                    let span = tree.span(word);
                    let first = actions.iter().find(|one| one.0 == action);
                    if let Some(&(_, first)) = first {
                        let (code, word) = (codes::TYP0038, tree.word(word));
                        room.report(report::twice(code, span, "a policy to", word, first));
                        made.left.push(at);
                        continue;
                    }
                    actions.push((action, span));
                    let site = tree.default(at).and_then(|value| room.site(value));
                    let Some(site) = site else {
                        made.lose(at);
                        continue;
                    };
                    table.policies.push(Policy { action, site });
                    made.part(PartKind::Policy(action), None, None, tree.span(at));
                }
                SyntaxKind::INVARIANT => table.invariants.extend(invariant(room, made, at)),
                _ => {}
            }
        }
        Contents::Table(table)
    }

    fn column(&self, room: &mut Room<'_>, made: &mut Made, table: &mut TableDecl, member: &Member) {
        let (tree, at) = (room.tree, member.listed.at);
        let Some(label) = member.listed.label else {
            made.is_incomplete = true;
            return;
        };
        let name = tree.name(label, room.types);
        if let Some(first) = member.listed.first {
            let (code, word) = (codes::TYP0009, tree.word(label));
            let first = tree.span(first);
            room.report(report::twice(code, name.span, "a column", word, first));
            made.left.push(at);
            return;
        }
        if !member.is_kept {
            made.lose(at);
            return;
        }
        let place = tree.written_type(at);
        let ty = place.map_or(Ty::ERROR, |place| self.ty(place));
        let span = place.map_or(name.span, |place| tree.span(place));
        let written = Some(TypeRef { ty, span });
        let has = |kind| tree.child(at, kind).is_some();
        let (kind, stored) = match member.class {
            Class::Many { via: None, .. } => return made.lose(at),
            Class::Many {
                target,
                via: Some(via),
            } => {
                table.many.push(ToMany {
                    name: name.symbol,
                    target,
                    via,
                });
                made.part(PartKind::ToMany, Some(name), written, tree.span(at));
                if let Some(via) = via_name(tree, at) {
                    let via = tree.name(via, room.types);
                    made.part(PartKind::Via, Some(via), None, via.span);
                }
                return;
            }
            Class::Stored => (ColumnKind::Stored, ty),
            Class::One {
                target,
                is_nullable,
            } => {
                let cascade = has(SyntaxKind::CASCADE_KW);
                let row = room.types.declared(target, &[]);
                let id = room.types.id(row);
                let ty = if is_nullable {
                    room.types.nullable(id)
                } else {
                    id
                };
                (ColumnKind::ToOne { target, cascade }, ty)
            }
        };
        if has(SyntaxKind::KEY_KW) && table.key == TableKey::Generated {
            table.key = TableKey::Column(table.columns.len() as u32);
        }
        made.part(PartKind::Column, Some(name), written, tree.span(at));
        let mut mods = tree.of_kind(at, SyntaxKind::COLUMN_MOD);
        let named = mods.find_map(|one| stored_name(room, made, one));
        let default = tree.default(at).and_then(|value| room.site(value));
        room.defaults.extend(default.map(|site| (site, stored)));
        table.columns.push(Column {
            name: name.symbol,
            ty: stored,
            kind,
            default,
            unique: has(SyntaxKind::UNIQUE_KW),
            stored_name: named,
        });
    }
}

const CASE: SyntaxKind = SyntaxKind::CASE;

/// The names that a response about an error has for something else.
const RESERVED: [&str; 6] = ["status", "name", "type", "title", "detail", "instance"];

/// What is read of a declaration, in the order in which it is written.
fn work(tree: &Tree<'_>, at: At, kind: DeclKind) -> Vec<Work> {
    use SyntaxKind as K;
    let mut work = Vec::new();
    let of = |work: &mut Vec<Work>, member| work.extend(tree.written_type(member).map(Work::Type));
    match kind {
        DeclKind::Record => {
            let body = tree.child(at, K::RECORD_BODY);
            for member in body.into_iter().flat_map(|body| tree.children(body)) {
                match tree.kind(member) {
                    K::FIELD => of(&mut work, member),
                    K::SPREAD => {
                        if let Some(ty) = tree.after(member, K::DOT_DOT_DOT) {
                            work.extend([Work::Type(ty), Work::Spread(ty)]);
                        }
                    }
                    _ => {}
                }
            }
        }
        DeclKind::Alias | DeclKind::Opaque => {
            work.extend(tree.after(at, K::EQ).map(Work::Type));
        }
        DeclKind::Enum => {
            for case in tree.of_kind(at, K::CASE) {
                params(tree, case).for_each(|field| of(&mut work, field));
            }
        }
        DeclKind::Error => {
            let mut has_message = false;
            for field in params(tree, at) {
                of(&mut work, field);
                let is_message = tree
                    .label(field)
                    .is_some_and(|it| tree.word(it) == "message");
                if is_message && !has_message {
                    work.extend(tree.written_type(field).map(Work::Message));
                    has_message = true;
                }
            }
        }
        DeclKind::Table => tree
            .of_kind(at, K::COLUMN)
            .for_each(|column| of(&mut work, column)),
    }
    work
}

/// The parameters of a declaration or a case.
pub(super) fn params<'t>(tree: &'t Tree<'_>, at: At) -> impl Iterator<Item = At> + 't {
    let list = tree.child(at, SyntaxKind::PARAMS);
    list.into_iter()
        .flat_map(|list| tree.of_kind(list, SyntaxKind::PARAM))
}

/// The action of a policy, with the word for it.
pub(super) fn action_of(tree: &Tree<'_>, policy: At) -> Option<(At, PolicyAction)> {
    let word = tree.after(policy, SyntaxKind::POLICY_KW)?;
    let action = match tree.word(word) {
        _ if !is_label(tree.kind(word)) => return None,
        "read" => PolicyAction::Read,
        "write" => PolicyAction::Write,
        "create" => PolicyAction::Create,
        _ => return None,
    };
    Some((word, action))
}

/// The name after `via`.
pub(super) fn via_name(tree: &Tree<'_>, column: At) -> Option<At> {
    let mut mods = tree.of_kind(column, SyntaxKind::COLUMN_MOD);
    mods.find_map(|one| tree.after(one, SyntaxKind::VIA_KW))
}

/// An empty place at the end of an element.
fn end_of(tree: &Tree<'_>, at: At) -> Span {
    Span::empty(tree.file(), tree.span(at).end())
}

/// The fields of a record type so far, and where their names are.
#[derive(Default)]
struct FieldList {
    all: Vec<Field>,
    names: FxHashMap<Symbol, Span>,
}

/// What is made of a header.
#[derive(Default)]
struct Made {
    parts: Vec<HeaderPart>,
    brought: Vec<usize>,
    left: Vec<At>,
    is_incomplete: bool,
}

impl Made {
    fn part(&mut self, kind: PartKind, name: Option<Name>, ty: Option<TypeRef>, span: Span) {
        self.parts.push(HeaderPart {
            kind,
            name,
            ty,
            span,
        });
    }

    /// Leaves out a member that is not the second of two.
    fn lose(&mut self, at: At) {
        self.left.push(at);
        self.is_incomplete = true;
    }
}

/// A `require` line.
fn invariant(room: &mut Room<'_>, made: &mut Made, at: At) -> Option<Invariant> {
    let tree = room.tree;
    let condition = condition_of(tree, at)?;
    let site = room.site(condition)?;
    let message = tree.child(at, SyntaxKind::STRING);
    let message = message.map_or_else(String::new, |text| string_value(tree.word(text)).into());
    made.part(PartKind::Invariant, None, None, tree.span(at));
    Some(Invariant {
        site,
        message: message.into(),
    })
}

/// The condition of a `require` line.
pub(super) fn condition_of(tree: &Tree<'_>, invariant: At) -> Option<At> {
    tree.after(invariant, SyntaxKind::REQUIRE_KW)
        .filter(|&one| !matches!(tree.kind(one), SyntaxKind::ERROR | SyntaxKind::ELSE_KW))
}

/// The name in the database that stands after `as`.
fn stored_name(room: &mut Room<'_>, made: &mut Made, at: At) -> Option<Symbol> {
    let tree = room.tree;
    let text = tree.after(at, SyntaxKind::AS_KW)?;
    if tree.kind(text) != SyntaxKind::STRING {
        return None;
    }
    let symbol = room.types.name(&string_value(tree.word(text)));
    let span = tree.span(text);
    let name = Name { symbol, span };
    made.part(PartKind::StoredName, Some(name), None, span);
    Some(symbol)
}
