//! Reading a written type.
//!
//! The reader is a stack of what is left to do and a stack of the types that
//! are done, so that it can stop wherever it needs a declaration that has not
//! been read, and go on from there later. A step that can stop takes nothing
//! from the stacks before it knows that it will not.

use super::fields::{InPlace, in_place, presence};
use super::heads::args_in;
use super::look::{Base, Fields, From, Inside, Looks, Member, Need, Shape};
use super::refine::conditions;
use super::report::{self, quote};
use super::tree::{At, Tree, is_label, is_type};
use crate::hir::Mention;
use crate::names::Builtin;
use crate::ty::{
    DefId, Field, ParamOwner, Presence, SiteId, SiteUse, Ty, TypeParam, TypeRef, Types,
};
use rustc_hash::FxHashMap;
use ryo_base::{Diagnostic, Span, Symbol, codes};
use ryo_syntax::kinds::SyntaxKind;

/// What a name in a written type stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Meaning {
    /// A type of the language.
    Builtin(Builtin),
    /// A type parameter.
    Param {
        /// What declares it.
        owner: ParamOwner,
        /// Its place in the list.
        index: u32,
    },
    /// A declared type.
    Declared(DefId),
    /// Nothing, and there is a report about it.
    Error,
    /// Something that is no type. The words say what it is, as in "a module".
    Other(&'static str),
}

/// Who knows what the names in a tree stand for.
pub trait Meanings {
    /// What the name whose token begins at an offset of the file stands for,
    /// if it is written in a type. For a name with a path before it this is
    /// the last token.
    fn meaning(&self, start: u32, word: &str) -> Meaning;
}

/// What can be checked only once all contents are known.
#[derive(Debug, Clone)]
pub(super) enum Check {
    /// The key of a map.
    Key(TypeRef),
    /// The type argument of `id`.
    Id(TypeRef),
    /// The type arguments of a declared type.
    Args(DefId, Box<[TypeRef]>),
    /// What `...U` brings into a projection.
    Brought(Brought),
}

/// The fields that `...U` brings into a projection of a type.
#[derive(Debug, Clone)]
pub(super) struct Brought {
    /// The place of `U`.
    pub(super) at: Span,
    /// The type whose fields are chosen from.
    pub(super) of: Ty,
    /// Whether that type lacks fields because of a mistake.
    pub(super) is_incomplete: bool,
    pub(super) fields: Box<[Field]>,
}

/// The sites of the defaults in record types that are written in place.
#[derive(Clone, Copy)]
pub(super) enum Sites<'s> {
    /// There are none.
    None,
    /// They are not made yet. Any one stands for all, in a type table that is
    /// thrown away.
    Any,
    Of(DefId, &'s FxHashMap<(DefId, u32), SiteId>),
}

/// What a type is read with.
pub(super) struct Room<'r> {
    pub(super) tree: &'r Tree<'r>,
    pub(super) names: &'r dyn Meanings,
    pub(super) types: &'r mut Types,
    pub(super) looks: &'r mut Looks,
    pub(super) from: From,
    pub(super) sites: Sites<'r>,
    /// The type parameters of the declaration around it.
    pub(super) params: &'r [Ty],
    pub(super) reports: &'r mut Vec<Diagnostic>,
    pub(super) checks: &'r mut Vec<Check>,
    /// The types that the defaults of fields must have.
    pub(super) defaults: &'r mut Vec<(SiteId, Ty)>,
}

impl Room<'_> {
    pub(super) fn report(&mut self, what: Diagnostic) {
        self.reports.push(what);
    }

    /// The site of the default of a field of a type, as the field has it.
    pub(super) fn default(&mut self, at: At, ty: Ty) -> Option<SiteUse> {
        let site = self.site(at)?;
        self.defaults.push((site, ty));
        Some(self.types.site_use(site, self.params))
    }

    /// The site of an expression.
    pub(super) fn site(&self, at: At) -> Option<SiteId> {
        match self.sites {
            Sites::None => None,
            Sites::Any => Some(crate::ty::Id::new(0)),
            Sites::Of(owner, all) => all.get(&(owner, self.tree.start(at))).copied(),
        }
    }

    pub(super) fn ref_of(&self, ty: Ty, at: At) -> TypeRef {
        let span = self.tree.span(at);
        TypeRef { ty, span }
    }
}

/// A type that is being read.
#[derive(Debug, Default)]
pub(super) struct Reader {
    work: Vec<Do>,
    done: Vec<Ty>,
    levels: Vec<Level>,
    /// The names in it.
    pub(super) mentions: Vec<Mention>,
    /// Whether it is a projection that lost names.
    pub(super) is_lost: bool,
}

/// What is left to do. Whatever a step uses is done and on top of the other
/// stack when its turn comes.
#[derive(Debug, Clone, Copy)]
enum Do {
    /// Reads what is written. `void` says whether it may be `void`.
    Type {
        at: At,
        void: bool,
    },
    /// Something that the parser could not read.
    Missing,
    Named {
        at: At,
        args: u32,
        void: bool,
    },
    List,
    Null,
    Function {
        params: u32,
    },
    Record(At),
    Refine(At),
    /// Opens the projection of a type. `of` is where the type stands.
    Project {
        list: At,
        of: Span,
    },
    /// The entries of the innermost projection.
    Entries,
    /// `...U` in it.
    Brought(At),
    /// Throws a type away: what is around it is refused.
    Drop,
}

/// A projection that is being read.
#[derive(Debug)]
struct Level {
    /// The next entry, and the end of the list.
    at: At,
    end: At,
    of: Fields,
    fields: Vec<Field>,
    names: FxHashMap<Symbol, Span>,
    /// What the name of the next entry stands for, while the look behind it
    /// waits.
    member: Option<Option<Member>>,
    /// Whether an entry is missing that would have brought names.
    lost: bool,
    /// The entry that it is for, if it is not the outermost.
    entry: Option<Entry>,
}

#[derive(Debug)]
struct Entry {
    name: Symbol,
    presence: Presence,
    around: Inside,
}

impl Reader {
    /// Begins to read a type.
    pub(super) fn begin(&mut self, at: At, void: bool) {
        self.work.push(Do::Type { at, void });
    }

    /// Reads on, up to the end or to something that has to be known first.
    pub(super) fn run(&mut self, room: &mut Room<'_>) -> Result<Ty, Need> {
        while let Some(&next) = self.work.last() {
            match next {
                Do::Project { list, of } => self.project(room, list, of)?,
                Do::Entries => self.entries(room)?,
                Do::Brought(at) => self.brought(room, at)?,
                Do::Refine(list) => {
                    let ty = self.top();
                    let base = room.looks.base(room.types, room.from, ty)?;
                    self.work.pop();
                    self.done.pop();
                    self.done.push(match base {
                        // No condition fits a row, whatever else is known of
                        // it. A column of this type is a relation.
                        None if room.looks.is_row(room.types, ty) => ty,
                        None => Ty::ERROR,
                        Some(base) if base.base == Base::Broken => ty,
                        Some(base) => {
                            let found = conditions(
                                room.tree,
                                room.names,
                                list,
                                base,
                                room.types,
                                room.reports,
                            );
                            room.types.refined(ty, &found)
                        }
                    });
                }
                other => {
                    self.work.pop();
                    self.step(room, other);
                }
            }
        }
        Ok(self.done.pop().unwrap_or(Ty::ERROR))
    }

    fn top(&self) -> Ty {
        self.done.last().copied().unwrap_or(Ty::ERROR)
    }

    fn take(&mut self, count: u32) -> Vec<Ty> {
        let at = self.done.len().saturating_sub(count as usize);
        self.done.split_off(at)
    }

    fn read(&mut self, at: Option<At>, void: bool) {
        self.work.push(match at {
            Some(at) => Do::Type { at, void },
            None => Do::Missing,
        });
    }

    /// The steps that need nothing.
    fn step(&mut self, room: &mut Room<'_>, step: Do) {
        let ty = match step {
            Do::Type { at, void } => return self.open(room, at, void),
            Do::Missing => Ty::ERROR,
            Do::Named { at, args, void } => {
                let args = self.take(args);
                self.named(room, at, &args, void)
            }
            Do::List => {
                let element = self.take(1);
                room.types.list(element[0])
            }
            Do::Null => {
                let part = self.take(1);
                room.types.nullable(part[0])
            }
            Do::Function { params } => {
                let mut parts = self.take(params + 1);
                let result = parts.pop().unwrap_or(Ty::ERROR);
                room.types.function(&parts, result)
            }
            Do::Record(at) => self.record(room, at),
            Do::Drop => {
                self.done.pop();
                return;
            }
            Do::Refine(_) | Do::Project { .. } | Do::Entries | Do::Brought(_) => return,
        };
        self.done.push(ty);
    }

    /// Takes a type apart. What is done first is pushed last.
    fn open(&mut self, room: &Room<'_>, at: At, void: bool) {
        use SyntaxKind as K;
        let tree = room.tree;
        let inside = |at| tree.children(at).find(|&one| is_type(tree.kind(one)));
        match tree.kind(at) {
            K::LOWER | K::UPPER | K::QUAL_UPPER => {
                self.work.push(Do::Named { at, args: 0, void });
            }
            K::NAMED_TYPE => {
                let after = |kind| tree.child(at, kind);
                let list = after(K::TYPE_ARGS);
                if let Some(list) = after(K::TYPE_PROJ) {
                    // What is chosen from is all that stands before it.
                    let of = tree.children(at).take_while(|&one| one != list);
                    let of = of.map(|one| tree.span(one)).reduce(Span::cover);
                    let of = of.unwrap_or(tree.span(at));
                    self.work.push(Do::Project { list, of });
                }
                if let Some(list) = after(K::REFINEMENT) {
                    self.work.push(Do::Refine(list));
                }
                let args: Vec<At> =
                    list.map_or_else(Vec::new, |list| args_in(tree, list).collect());
                self.work.push(Do::Named {
                    at,
                    args: args.len() as u32,
                    // Nothing can be done with it.
                    void: void && tree.children(at).count() == 1,
                });
                for &arg in args.iter().rev() {
                    self.read(Some(arg), false);
                }
            }
            K::LIST_TYPE => {
                if let Some(list) = tree.child(at, K::REFINEMENT) {
                    self.work.push(Do::Refine(list));
                }
                self.work.push(Do::List);
                self.read(inside(at), false);
            }
            K::RECORD_TYPE => {
                self.work.push(Do::Record(at));
                let fields: Vec<At> = tree.of_kind(at, K::FIELD).collect();
                for &field in fields.iter().rev() {
                    self.read(tree.written_type(field), false);
                }
            }
            K::FN_TYPE => {
                let result = tree.after(at, K::THIN_ARROW);
                let params = tree.children(at);
                let params = params.take_while(|&one| tree.kind(one) != K::THIN_ARROW);
                let params = params
                    .filter(|&one| !matches!(tree.kind(one), K::L_PAREN | K::R_PAREN | K::COMMA));
                let params: Vec<At> = params.collect();
                self.work.push(Do::Function {
                    params: params.len() as u32,
                });
                self.read(result, true);
                for &param in params.iter().rev() {
                    self.read(Some(param), false);
                }
            }
            K::TYPE_ATOM => self.read(inside(at), void),
            K::TYPE => {
                self.work.push(Do::Null);
                self.read(inside(at), false);
            }
            _ => self.done.push(Ty::ERROR),
        }
    }

    fn named(&mut self, room: &mut Room<'_>, at: At, args: &[Ty], void: bool) -> Ty {
        let tree = room.tree;
        let name = last_name(tree, at);
        let (span, word) = (tree.span(name), tree.word(name));
        let list = tree.child(at, SyntaxKind::TYPE_ARGS);
        let refs = |room: &Room<'_>| -> Box<[TypeRef]> {
            let places = list.into_iter().flat_map(|list| args_in(tree, list));
            let refs = args.iter().zip(places);
            refs.map(|(&ty, at)| room.ref_of(ty, at)).collect()
        };
        let count = |takes| report::type_args(span, word, takes, args.len());
        let ty = match room.names.meaning(tree.start(name), word) {
            Meaning::Error => return Ty::ERROR,
            Meaning::Other(what) => {
                room.report(report::no_type(span, word, what));
                return Ty::ERROR;
            }
            Meaning::Builtin(builtin) => {
                let (code, form) = match (builtin, args) {
                    (Builtin::Id, &[row]) => {
                        room.checks.push(Check::Id(refs(room)[0]));
                        return room.types.id(row);
                    }
                    (Builtin::Map, &[key, value]) => {
                        room.checks.push(Check::Key(refs(room)[0]));
                        return room.types.map(key, value);
                    }
                    (Builtin::Stream, &[item]) => return room.types.stream(item),
                    (Builtin::Query, &[item]) => return room.types.query(item),
                    (Builtin::Id, _) => (codes::TYP0003, "id<T>"),
                    (Builtin::Map, _) => (codes::TYP0004, "map<K, V>"),
                    (Builtin::Stream, _) => (codes::TYP0005, "stream<T>"),
                    (Builtin::Query, _) => (codes::TYP0006, "query<T>"),
                    (Builtin::Void, []) if !void => {
                        room.report(report::void(span));
                        return Ty::ERROR;
                    }
                    (_, []) => return constant(builtin),
                    _ => {
                        room.report(count(0));
                        return Ty::ERROR;
                    }
                };
                let what = report::word_args(code, span, word, form, args.len());
                room.report(what);
                return Ty::ERROR;
            }
            Meaning::Param { owner, index } => {
                if !args.is_empty() {
                    room.report(count(0));
                    return Ty::ERROR;
                }
                let name = room.types.name(word);
                room.types.param(TypeParam { owner, index, name })
            }
            Meaning::Declared(def) => {
                if room.types.decl_kind(def).is_none() {
                    return Ty::ERROR;
                }
                let takes = room.types.decl_params(def).len();
                if takes != args.len() {
                    room.report(count(takes));
                    return Ty::ERROR;
                }
                if !args.is_empty() {
                    room.checks.push(Check::Args(def, refs(room)));
                }
                room.types.declared(def, args)
            }
        };
        self.mentions.push(Mention::Type(TypeRef { ty, span }));
        ty
    }

    /// A record type that is written in place.
    fn record(&mut self, room: &mut Room<'_>, at: At) -> Ty {
        let tree = room.tree;
        let InPlace { fields, is_whole } = in_place(tree, at);
        let written = self.take(fields.len() as u32);
        let mut found = Vec::with_capacity(fields.len());
        let mut names = Vec::with_capacity(fields.len());
        for (field, ty) in fields.iter().zip(written) {
            let Some(label) = field.label else { continue };
            if let Some(first) = field.first {
                let (span, first) = (tree.span(label), tree.span(first));
                let word = tree.word(label);
                room.report(report::twice(codes::TYP0009, span, "a field", word, first));
                continue;
            }
            let name = tree.name(label, room.types);
            let presence = presence(room, field.at, label, ty);
            found.push(Field::new(name.symbol, ty, presence));
            names.push(name);
        }
        if !is_whole {
            return Ty::ERROR;
        }
        let record = room.types.record(&found);
        let names = names.into_iter();
        let names = names.map(|name| Mention::Field { of: record, name });
        self.mentions.extend(names);
        record
    }

    // ── Projections ────────────────────────────────────────────────────────

    fn project(&mut self, room: &mut Room<'_>, list: At, of: Span) -> Result<(), Need> {
        let ty = self.top();
        let shape = room.looks.shape(room.types, room.from, ty)?;
        self.work.pop();
        self.done.pop();
        match shape {
            Shape::Fields(fields) => self.level(room, list, fields, None),
            Shape::Broken | Shape::Cut => self.refused(room, list),
            Shape::Other => {
                let word = &room.tree.text_of(of);
                room.report(report::projection_of(of, &quote(word)));
                self.refused(room, list);
            }
        }
        Ok(())
    }

    /// The error type, for a projection that is refused. The types in it are
    /// read all the same: they can be wrong by themselves.
    fn refused(&mut self, room: &Room<'_>, list: At) {
        self.done.push(Ty::ERROR);
        self.pass(room, list);
    }

    /// Reads the types in the entries of a projection and forgets them.
    fn pass(&mut self, room: &Room<'_>, list: At) {
        let tree = room.tree;
        let mut found = Vec::new();
        let mut at = list + 1;
        while at < tree.next(list) {
            if tree.kind(at) == SyntaxKind::TPROJ
                && let Some(ty) = tree.after(at, SyntaxKind::DOT_DOT_DOT)
            {
                found.push(ty);
                at = tree.next(at);
            } else {
                at += 1;
            }
        }
        for &at in found.iter().rev() {
            self.work.push(Do::Drop);
            self.read(Some(at), false);
        }
    }

    fn level(&mut self, room: &Room<'_>, list: At, of: Fields, entry: Option<Entry>) {
        let tree = room.tree;
        // The first element opens the list, however it is written.
        let mut entries = tree.children(list).skip(1);
        self.levels.push(Level {
            at: tree.next(list + 1),
            end: tree.next(list),
            of,
            fields: Vec::new(),
            names: FxHashMap::default(),
            member: None,
            lost: entries.any(|one| tree.kind(one) == SyntaxKind::ERROR),
            entry,
        });
        self.work.push(Do::Entries);
    }

    /// Reads the entries of the innermost projection, up to one that has to
    /// be read by other steps first.
    fn entries(&mut self, room: &mut Room<'_>) -> Result<(), Need> {
        let tree = room.tree;
        while let Some(level) = self.levels.last_mut() {
            if level.at >= level.end {
                self.work.pop();
                self.close(room);
                return Ok(());
            }
            let at = level.at;
            let (label, optional, list) = match tree.kind(at) {
                SyntaxKind::TPROJ => {
                    if let Some(ty) = tree.after(at, SyntaxKind::DOT_DOT_DOT) {
                        level.at = tree.next(at);
                        self.work.push(Do::Brought(ty));
                        self.read(Some(ty), false);
                        return Ok(());
                    }
                    let optional = tree.child(at, SyntaxKind::QUESTION).is_some();
                    let list = tree.child(at, SyntaxKind::TYPE_PROJ);
                    (tree.label(at), optional, list)
                }
                kind if is_label(kind) => (Some(at), false, None),
                _ => (None, false, None),
            };
            let Some(label) = label else {
                level.at = tree.next(at);
                continue;
            };
            let opened = self.entry(room, label, optional, list)?;
            // The entry is done with: only now is it left behind.
            let outer = self.levels.len() - 1 - usize::from(opened);
            self.levels[outer].at = tree.next(at);
            if opened || list.is_some() {
                return Ok(());
            }
        }
        self.work.pop();
        Ok(())
    }

    /// Reads one entry with a name. Says whether it opened a projection.
    fn entry(
        &mut self,
        room: &mut Room<'_>,
        label: At,
        optional: bool,
        list: Option<At>,
    ) -> Result<bool, Need> {
        let tree = room.tree;
        let name = tree.name(label, room.types);
        let word = tree.word(label);
        let level = self.levels.last_mut().expect("an entry is in a projection");
        if let Some(&first) = level.names.get(&name.symbol) {
            let what = report::twice(codes::TYP0009, name.span, "a field", word, first);
            room.report(what);
            if let Some(list) = list {
                self.pass(room, list);
            }
            return Ok(false);
        }
        let code = match (list, optional) {
            (Some(_), _) => codes::TYP0025,
            (None, true) => codes::TYP0024,
            (None, false) => codes::TYP0023,
        };
        let member = *level
            .member
            .get_or_insert_with(|| room.looks.member(room.types, &level.of, name.symbol));
        let mut refused = None;
        let mut presence = Presence::Required;
        let mut ty = Ty::ERROR;
        let mut inside = None;
        match member {
            None if level.of.incomplete => {}
            None => {
                let of = report::shown(room.types, level.of.ty);
                refused = Some(report::no_field(code, name.span, &of, word));
            }
            Some(Member::Many(_)) if list.is_none() => {
                refused = Some(report::many_alone(code, name.span, word));
            }
            Some(Member::Many(relation)) => {
                let around = Inside::rows();
                let row = room.types.declared(relation.target, &[]);
                inside = Some((around, room.looks.shape(room.types, room.from, row)?));
            }
            Some(Member::Field(field, relation)) => {
                ty = field.ty;
                presence = match (field.presence(), list) {
                    // What the default gives is no projection of it.
                    (Presence::Default(_), Some(_)) => Presence::Required,
                    (presence, _) => presence,
                };
                if list.is_some() {
                    inside = Some(match relation {
                        Some(relation) => {
                            let row = room.types.declared(relation.target, &[]);
                            let shape = room.looks.shape(room.types, room.from, row)?;
                            (Inside::row(relation.nullable), shape)
                        }
                        None => room.looks.inside(room.types, room.from, field.ty)?,
                    });
                }
            }
        }
        // Nothing has to be known any more.
        level.member = None;
        if optional {
            presence = Presence::Optional;
        }
        level.names.insert(name.symbol, name.span);
        let of = level.of.ty;
        let mut opens = None;
        if let Some((around, shape)) = inside {
            ty = Ty::ERROR;
            match shape {
                Shape::Fields(fields) => opens = Some((around, fields)),
                Shape::Broken | Shape::Cut => {}
                Shape::Other => refused = Some(report::no_inside(name.span, word)),
            }
        }
        if member.is_some() && refused.is_none() {
            self.mentions.push(Mention::Field { of, name });
        }
        if let Some(what) = refused {
            room.report(what);
        }
        if let (Some((around, fields)), Some(list)) = (opens, list) {
            let name = name.symbol;
            let entry = Entry {
                name,
                presence,
                around,
            };
            self.level(room, list, fields, Some(entry));
            return Ok(true);
        }
        level.fields.push(Field::new(name.symbol, ty, presence));
        if let Some(list) = list {
            self.pass(room, list);
        }
        Ok(false)
    }

    /// `...U` in the innermost projection.
    fn brought(&mut self, room: &mut Room<'_>, at: At) -> Result<(), Need> {
        let ty = self.top();
        let shape = room.looks.shape(room.types, room.from, ty)?;
        self.work.pop();
        self.done.pop();
        let span = room.tree.span(at);
        let level = self.levels.last_mut().expect("`...U` is in a projection");
        let fields = match shape {
            // Names would be missing in it.
            Shape::Fields(fields) if fields.incomplete => None,
            Shape::Fields(fields) => Some(room.looks.all(room.types, &fields)),
            Shape::Broken | Shape::Cut => None,
            Shape::Other => {
                room.report(report::brought_other(span, &quote(room.tree.word(at))));
                None
            }
        };
        let Some(mut fields) = fields else {
            level.lost = true;
            return Ok(());
        };
        let (mut twice, mut first) = (Vec::new(), None);
        fields.retain(|field| match level.names.get(&field.name) {
            Some(&place) => {
                twice.push(room.types.text(field.name).to_owned());
                first = first.or(Some(place));
                false
            }
            None => true,
        });
        if let Some(first) = first {
            room.report(report::spread_twice(span, &twice, first));
        }
        level
            .names
            .extend(fields.iter().map(|field| (field.name, span)));
        level.fields.extend_from_slice(&fields);
        room.checks.push(Check::Brought(Brought {
            at: span,
            of: level.of.ty,
            is_incomplete: level.of.incomplete,
            fields: fields.into(),
        }));
        Ok(())
    }

    /// Ends the innermost projection.
    fn close(&mut self, room: &mut Room<'_>) {
        let level = self.levels.pop().expect("a projection is open");
        let record = if level.lost {
            Ty::ERROR
        } else {
            room.types.record(&level.fields)
        };
        match (level.entry, self.levels.last_mut()) {
            (Some(entry), Some(outer)) => {
                let ty = room.looks.wrap(room.types, entry.around, record);
                let field = Field::new(entry.name, ty, entry.presence);
                outer.fields.push(field);
            }
            _ => {
                self.is_lost = level.lost && self.work.is_empty();
                self.done.push(record);
            }
        }
    }
}

/// The token of a type's name that says what it stands for.
pub(super) fn last_name(tree: &Tree<'_>, at: At) -> At {
    let mut name = at;
    if tree.kind(name) == SyntaxKind::NAMED_TYPE {
        name += 1;
    }
    if tree.kind(name) == SyntaxKind::QUAL_UPPER {
        let parts = tree.of_kind(name, SyntaxKind::UPPER);
        name = parts.last().unwrap_or(name);
    }
    name
}

/// The type of a word that takes no type arguments.
const fn constant(word: Builtin) -> Ty {
    match word {
        Builtin::Bool => Ty::BOOL,
        Builtin::Int => Ty::INT,
        Builtin::Decimal => Ty::DECIMAL,
        Builtin::Float => Ty::FLOAT,
        Builtin::Str => Ty::STR,
        Builtin::Bytes => Ty::BYTES,
        Builtin::Time => Ty::TIME,
        Builtin::Date => Ty::DATE,
        Builtin::Duration => Ty::DURATION,
        Builtin::Json => Ty::JSON,
        Builtin::Html => Ty::HTML,
        Builtin::Secret => Ty::SECRET,
        Builtin::Void => Ty::VOID,
        Builtin::Id | Builtin::Map | Builtin::Stream | Builtin::Query => Ty::ERROR,
    }
}
