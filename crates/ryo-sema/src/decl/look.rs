//! Seeing through names before the type table does.
//!
//! What a spread brings, what a projection finds and what a refinement
//! restricts is behind the names of aliases, and the contents of a
//! declaration have to be written down with it. The type table looks through
//! an alias only when it is settled, after all contents are there. So this
//! goes through the contents by itself, with type arguments beside the type
//! they are to be put into, and says which contents it lacks.
//!
//! After the table is settled it gives the same answers, so that a type can
//! be read then too.

use super::heads::{Heads, Root};
use super::refine::Limits;
use super::relation::{Relation, of_column, of_many};
use crate::ty::{
    Condition, Contents, DeclKind, DefId, Field, Id, IdMap, ParamOwner, Presence, SiteUse, Ty,
    TyKind, Types,
};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::Symbol;
use smallvec::SmallVec;
use std::rc::Rc;

/// A set of definitions.
#[derive(Debug, Clone, Default)]
pub(super) struct DefSet(Vec<bool>);

impl DefSet {
    pub(super) fn insert(&mut self, def: DefId) {
        let n = def.index();
        if self.0.len() <= n {
            self.0.resize(n + 1, false);
        }
        self.0[n] = true;
    }

    pub(super) fn contains(&self, def: DefId) -> bool {
        self.0.get(def.index()).copied().unwrap_or(false)
    }
}

/// Type arguments for the type parameters of a declaration.
#[derive(Debug, Clone)]
pub(super) struct Env {
    def: DefId,
    args: Rc<[Ty]>,
}

/// A type that is no alias, and what its type parameters stand for.
#[derive(Debug, Clone)]
pub(super) struct Seen {
    pub(super) ty: Ty,
    env: Option<Env>,
    /// The last alias on the way, if it is one that names the type.
    by: Option<DefId>,
}

/// What has to be known first.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Need {
    /// The contents of a declaration.
    Contents(DefId),
    /// What an alias stands for, through the aliases behind it.
    Root(DefId),
}

/// On whose behalf something is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum From {
    /// The contents of a declaration, which need what is looked at.
    Declaration(DefId),
    /// An alias, which names it and needs nothing of it.
    Alias(DefId),
    /// Anything else.
    Elsewhere,
}

/// What a type offers to a spread and to a projection.
#[derive(Debug, Clone)]
pub(super) enum Shape {
    Fields(Fields),
    /// The error type: whatever is wrong has its report.
    Broken,
    /// The type cannot be known without the declaration that asks for it.
    Cut,
    /// It has no fields.
    Other,
}

/// The fields of a record type or a row.
#[derive(Debug, Clone)]
pub(super) struct Fields {
    /// The type that was looked at.
    pub(super) ty: Ty,
    /// The record type that holds the fields.
    record: Ty,
    env: Option<Env>,
    table: Option<DefId>,
    /// Whether fields are missing because of a mistake.
    pub(super) incomplete: bool,
}

/// What a name of a record type or a row stands for.
#[derive(Debug, Clone, Copy)]
pub(super) enum Member {
    /// A field, with the relation that it is.
    Field(Field, Option<Relation>),
    /// A relation to many rows, which is no field.
    Many(Relation),
}

/// The values that a refined type is one of.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Base {
    Int,
    Decimal,
    Float,
    Duration,
    Str,
    Bytes,
    List,
    Map,
    /// A type that no condition fits.
    Other,
    /// The error type.
    Broken,
}

/// What is known of a refined type: what it refines, and what the ranges
/// leave.
#[derive(Debug, Clone, Copy)]
pub(super) struct Refined {
    pub(super) base: Base,
    pub(super) limits: Limits,
}

/// What stands around the fields that a projection goes into: a `?`, or a
/// list with its conditions, or both.
#[derive(Debug, Clone, Default)]
pub(super) struct Inside {
    is_nullable: bool,
    list: Option<List>,
}

#[derive(Debug, Clone, Default)]
struct List {
    /// The conditions, those that were written first behind.
    conditions: Vec<Vec<Condition>>,
    has_nullable: bool,
}

impl Inside {
    /// The rows that a relation to many leads to.
    pub(super) fn rows() -> Inside {
        Inside {
            is_nullable: false,
            list: Some(List::default()),
        }
    }

    /// The row that a relation to one leads to.
    pub(super) const fn row(is_nullable: bool) -> Inside {
        Inside {
            is_nullable,
            list: None,
        }
    }

    /// Puts it around another type.
    pub(super) fn wrap(self, types: &mut Types, mut ty: Ty) -> Ty {
        if let Some(list) = self.list {
            if list.has_nullable {
                ty = types.nullable(ty);
            }
            ty = types.list(ty);
            for conditions in list.conditions.iter().rev() {
                ty = types.refined(ty, conditions);
            }
        }
        if self.is_nullable {
            ty = types.nullable(ty);
        }
        ty
    }
}

/// Where the names of a list of fields are found, if it is long.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Names {
    Fields(Ty),
    Many(DefId),
}

/// Lists up to this length are searched from the front.
const SHORT: usize = 8;

/// What was found out by looking.
#[derive(Debug, Default)]
pub(super) struct Looks {
    pub(super) heads: Heads,
    /// The group of each declaration that is among those that need each
    /// other: none of them can look at another one of its group.
    pub(super) groups: IdMap<DefId, u32>,
    /// Declarations that lack a name.
    pub(super) incomplete: DefSet,
    /// Which declaration looks at which, and which alias names which.
    pub(super) needs: Vec<(DefId, DefId)>,
    pub(super) names: Vec<(DefId, DefId)>,
    /// What turned out to need itself.
    denied: FxHashSet<(DefId, DefId)>,
    roots: FxHashMap<DefId, Seen>,
    rows: FxHashMap<DefId, Ty>,
    refined: FxHashMap<Ty, Refined>,
    places: FxHashMap<Names, FxHashMap<Symbol, u32>>,
}

impl Looks {
    pub(super) fn new(heads: Heads, groups: IdMap<DefId, u32>, incomplete: DefSet) -> Looks {
        Looks {
            heads,
            groups,
            incomplete,
            ..Looks::default()
        }
    }

    /// Says that a declaration can look at another one no more: it is being
    /// read itself, and needs the first.
    pub(super) fn deny(&mut self, from: DefId, to: DefId) {
        self.denied.insert((from, to));
    }

    /// Whether a declaration may be looked at.
    fn consult(&mut self, from: From, to: DefId) -> bool {
        match from {
            From::Elsewhere => true,
            From::Alias(from) => {
                self.names.push((from, to));
                true
            }
            From::Declaration(from) => {
                self.needs.push((from, to));
                let group = self.groups.get(from);
                (group.is_none() || group != self.groups.get(to))
                    && !self.denied.contains(&(from, to))
            }
        }
    }

    // ── Aliases ────────────────────────────────────────────────────────────

    /// The type behind the names of aliases. `None` if the one who asks is
    /// needed for it.
    pub(super) fn see(
        &mut self,
        types: &mut Types,
        from: From,
        mut ty: Ty,
    ) -> Result<Option<Seen>, Need> {
        let mut env: Option<Env> = None;
        let mut by = None;
        loop {
            match types.kind(ty) {
                TyKind::Param(param) => {
                    let arg = env.as_ref().and_then(|env| {
                        let own = param.owner == ParamOwner::Def(env.def);
                        own.then(|| env.args.get(param.index as usize).copied())?
                    });
                    env = None;
                    match arg {
                        // Whoever wrote the argument names it.
                        Some(arg) => (ty, by) = (arg, None),
                        None => return Ok(Some(Seen { ty, env, by })),
                    }
                }
                TyKind::Declared(def, args) if types.decl_kind(def) == Some(DeclKind::Alias) => {
                    let args: SmallVec<[Ty; 4]> = args.into();
                    if !self.consult(from, def) {
                        return Ok(None);
                    }
                    let Some(root) = self.roots.get(&def).cloned() else {
                        return Err(Need::Root(def));
                    };
                    let args = self.put_all(types, &args, env.as_ref());
                    let own = (!args.is_empty()).then_some(Env { def, args });
                    env = match root.env {
                        None => own,
                        Some(inner) => {
                            let args = self.put_all(types, &inner.args, own.as_ref());
                            Some(Env { args, ..inner })
                        }
                    };
                    ty = root.ty;
                    by = Some(root.by.unwrap_or(def));
                }
                _ => return Ok(Some(Seen { ty, env, by })),
            }
        }
    }

    /// Finds what an alias stands for, which its contents say.
    pub(super) fn find_root(&mut self, types: &mut Types, alias: DefId) -> Result<(), Need> {
        if self.roots.contains_key(&alias) {
            return Ok(());
        }
        let Some(Contents::Alias(target)) = types.contents(alias) else {
            return Err(Need::Contents(alias));
        };
        let target = *target;
        let root = self.see(types, From::Alias(alias), target)?;
        self.roots.insert(alias, root.unwrap_or(NOTHING));
        Ok(())
    }

    /// Says that an alias leads to nothing but itself.
    pub(super) fn has_no_root(&mut self, alias: DefId) {
        self.roots.insert(alias, NOTHING);
    }

    // ── Type arguments ─────────────────────────────────────────────────────

    /// The type with its type arguments put in.
    pub(super) fn close(&self, types: &mut Types, seen: &Seen) -> Ty {
        self.put(types, seen.ty, seen.env.as_ref(), &mut FxHashMap::default())
    }

    fn put_all(&self, types: &mut Types, list: &[Ty], env: Option<&Env>) -> Rc<[Ty]> {
        let mut done = FxHashMap::default();
        list.iter()
            .map(|&ty| self.put(types, ty, env, &mut done))
            .collect()
    }

    /// Puts type arguments into a type. It gives what the type table will
    /// give once it is settled: a `?` after something that has one falls away
    /// if that is an alias, too.
    fn put(
        &self,
        types: &mut Types,
        root: Ty,
        env: Option<&Env>,
        done: &mut FxHashMap<Ty, Ty>,
    ) -> Ty {
        let Some(env) = env.filter(|_| types.has_param(root)) else {
            return root;
        };
        let mut stack = vec![(root, false)];
        while let Some((ty, parts_done)) = stack.pop() {
            if done.contains_key(&ty) {
                continue;
            }
            if !types.has_param(ty) {
                done.insert(ty, ty);
            } else if let TyKind::Param(param) = types.kind(ty) {
                let own = param.owner == ParamOwner::Def(env.def);
                let arg = own.then(|| env.args.get(param.index as usize)).flatten();
                done.insert(ty, arg.copied().unwrap_or(ty));
            } else if parts_done {
                let new = self.rebuild(types, ty, done);
                done.insert(ty, new);
            } else {
                stack.push((ty, true));
                types.each_part(ty, &mut |part| stack.push((part, false)));
            }
        }
        done[&root]
    }

    /// The type made again from its new parts.
    fn rebuild(&self, types: &mut Types, ty: Ty, done: &FxHashMap<Ty, Ty>) -> Ty {
        let new = |ty: Ty| done.get(&ty).copied().unwrap_or(ty);
        let all = |list: &[Ty]| -> SmallVec<[Ty; 4]> { list.iter().map(|&ty| new(ty)).collect() };
        match types.kind(ty) {
            TyKind::Id(part) => {
                let part = new(part);
                types.id(part)
            }
            TyKind::List(part) => {
                let part = new(part);
                types.list(part)
            }
            TyKind::Stream(part) => {
                let part = new(part);
                types.stream(part)
            }
            TyKind::Query(part) => {
                let part = new(part);
                types.query(part)
            }
            TyKind::Map(key, value) => {
                let (key, value) = (new(key), new(value));
                types.map(key, value)
            }
            TyKind::Nullable(part) => {
                let part = new(part);
                if self.is_nullable(types, part) {
                    part
                } else {
                    types.nullable(part)
                }
            }
            TyKind::Record(fields) => {
                let fields: Vec<Field> = fields.to_vec();
                let fields: Vec<Field> = fields
                    .into_iter()
                    .map(|field| {
                        let presence = match field.presence() {
                            Presence::Default(default) => {
                                Presence::Default(default_with(types, default, &new))
                            }
                            other => other,
                        };
                        Field::new(field.name, new(field.ty), presence)
                    })
                    .collect();
                types.record(&fields)
            }
            TyKind::Function(params, result) => {
                let (params, result) = (all(params), new(result));
                types.function(&params, result)
            }
            TyKind::Refined(base, conditions) => {
                let base = new(base);
                let conditions: SmallVec<[Condition; 4]> = conditions
                    .iter()
                    .map(|&one| *types.condition(one))
                    .collect();
                types.refined(base, &conditions)
            }
            TyKind::Declared(def, args) => {
                let args = all(args);
                types.declared(def, &args)
            }
            _ => ty,
        }
    }

    /// Whether `null` is a value of a type, through aliases that have no
    /// contents yet.
    fn is_nullable(&self, types: &Types, mut ty: Ty) -> bool {
        if types.is_settled() {
            return types.is_nullable(ty);
        }
        loop {
            match types.kind(ty) {
                TyKind::Nullable(_) | TyKind::Null => return true,
                TyKind::Declared(def, args) if types.decl_kind(def) == Some(DeclKind::Alias) => {
                    let head = self.heads.of(def);
                    match head.root {
                        _ if head.is_nullable => return true,
                        Root::Param(n) => match args.get(n as usize) {
                            Some(&arg) => ty = arg,
                            None => return false,
                        },
                        Root::Table(_) | Root::Other => return false,
                    }
                }
                _ => return false,
            }
        }
    }

    // ── Fields ─────────────────────────────────────────────────────────────

    /// The fields that a type has, if it is a record type or a row.
    pub(super) fn shape(&mut self, types: &mut Types, from: From, ty: Ty) -> Result<Shape, Need> {
        let Some(seen) = self.see(types, from, ty)? else {
            return Ok(Shape::Cut);
        };
        let mut fields = Fields {
            ty,
            record: seen.ty,
            env: seen.env,
            table: None,
            incomplete: false,
        };
        match types.kind(seen.ty) {
            TyKind::Error => return Ok(Shape::Broken),
            TyKind::Record(_) => {}
            TyKind::Declared(def, args) => {
                let kind = types.decl_kind(def);
                if !matches!(kind, Some(DeclKind::Record | DeclKind::Table)) {
                    return Ok(Shape::Other);
                }
                let args: SmallVec<[Ty; 4]> = args.into();
                if let Some(by) = seen.by {
                    self.names.push((by, def));
                }
                if !self.consult(from, def) {
                    return Ok(Shape::Cut);
                }
                fields.record = match types.contents(def) {
                    None => return Err(Need::Contents(def)),
                    Some(Contents::Record(record)) => record.fields,
                    Some(_) => self.row(types, def),
                };
                fields.table = (kind == Some(DeclKind::Table)).then_some(def);
                let args = self.put_all(types, &args, fields.env.as_ref());
                fields.env = (!args.is_empty()).then_some(Env { def, args });
                fields.incomplete = self.incomplete.contains(def);
            }
            _ => return Ok(Shape::Other),
        }
        Ok(Shape::Fields(fields))
    }

    /// The row of a table as a record type.
    fn row(&mut self, types: &mut Types, table: DefId) -> Ty {
        if let Some(&row) = self.rows.get(&table) {
            return row;
        }
        let row = types.declared(table, &[]);
        let fields = types.fields(row).unwrap_or_default().to_vec();
        let record = types.record(&fields);
        self.rows.insert(table, record);
        record
    }

    /// Every field, as it is with the type arguments.
    pub(super) fn all(&self, types: &mut Types, of: &Fields) -> Vec<Field> {
        let TyKind::Record(fields) = types.kind(of.record) else {
            return Vec::new();
        };
        let fields = fields.to_vec();
        if of.env.is_none() {
            return fields;
        }
        let mut done = FxHashMap::default();
        fields
            .into_iter()
            .map(|field| self.put_field(types, field, of.env.as_ref(), &mut done))
            .collect()
    }

    fn put_field(
        &self,
        types: &mut Types,
        field: Field,
        env: Option<&Env>,
        done: &mut FxHashMap<Ty, Ty>,
    ) -> Field {
        let ty = self.put(types, field.ty, env, done);
        let presence = match field.presence() {
            Presence::Default(default) => {
                let (site, args) = types.used_site(default);
                let args: SmallVec<[Ty; 4]> = args.into();
                let args: SmallVec<[Ty; 4]> = args
                    .into_iter()
                    .map(|arg| self.put(types, arg, env, done))
                    .collect();
                Presence::Default(types.site_use(site, &args))
            }
            other => other,
        };
        Field::new(field.name, ty, presence)
    }

    /// What a name of the type stands for.
    pub(super) fn member(
        &mut self,
        types: &mut Types,
        of: &Fields,
        name: Symbol,
    ) -> Option<Member> {
        let place = match types.kind(of.record) {
            TyKind::Record(fields) => {
                let places = &mut self.places;
                let named = fields.iter().map(|field| field.name);
                place_in(places, Names::Fields(of.record), named, name)
            }
            _ => None,
        };
        let table = of
            .table
            .and_then(|table| Some((table, types.table(table)?)));
        let Some(n) = place else {
            let (def, table) = table?;
            let named = table.many.iter().map(|one| one.name);
            let place = place_in(&mut self.places, Names::Many(def), named, name)?;
            return Some(Member::Many(of_many(&table.many[place])));
        };
        // A row has its `id` before the columns.
        let column = table.and_then(|(_, table)| table.columns.get(n.checked_sub(1)?));
        let relation = column.and_then(|column| of_column(types, column));
        let TyKind::Record(fields) = types.kind(of.record) else {
            return None;
        };
        let field = fields[n];
        let field = self.put_field(types, field, of.env.as_ref(), &mut FxHashMap::default());
        Some(Member::Field(field, relation))
    }

    /// What a projection goes into: the fields of a type, through a `?`, and
    /// through a list. A list of lists has no fields to choose from.
    pub(super) fn inside(
        &mut self,
        types: &mut Types,
        from: From,
        mut ty: Ty,
    ) -> Result<(Inside, Shape), Need> {
        let mut around = Inside::default();
        let mut conditions = Vec::new();
        loop {
            let Some(seen) = self.see(types, from, ty)? else {
                return Ok((around, Shape::Cut));
            };
            let part = match types.kind(seen.ty) {
                TyKind::Nullable(part) if conditions.is_empty() => {
                    match &mut around.list {
                        Some(list) => list.has_nullable = true,
                        None => around.is_nullable = true,
                    }
                    part
                }
                TyKind::Refined(base, own) if around.list.is_none() => {
                    let own = own.iter().map(|&one| *types.condition(one));
                    conditions.push(own.collect());
                    base
                }
                TyKind::List(part) if around.list.is_none() => {
                    around.list = Some(List {
                        conditions: std::mem::take(&mut conditions),
                        has_nullable: false,
                    });
                    part
                }
                _ => {
                    let shape = self.shape(types, from, ty)?;
                    return Ok((around, shape));
                }
            };
            ty = self.close(types, &Seen { ty: part, ..seen });
        }
    }

    // ── Refinements ────────────────────────────────────────────────────────

    /// What a type is as the base of conditions. `None` if the one who asks
    /// is needed for it.
    pub(super) fn base(
        &mut self,
        types: &mut Types,
        from: From,
        ty: Ty,
    ) -> Result<Option<Refined>, Need> {
        let Some(seen) = self.see(types, from, ty)? else {
            return Ok(None);
        };
        // The refinements down to one that is known, or to the base.
        let mut chain: SmallVec<[Ty; 4]> = SmallVec::new();
        let mut at = seen.ty;
        let mut known = loop {
            if let Some(&known) = self.refined.get(&at) {
                break known;
            }
            match types.kind(at) {
                TyKind::Refined(inner, _) => {
                    chain.push(at);
                    match self.see(types, from, inner)? {
                        Some(seen) => at = seen.ty,
                        None => return Ok(None),
                    }
                }
                kind => {
                    let base = plain(&kind);
                    let limits = Limits::none(base);
                    break Refined { base, limits };
                }
            }
        };
        while let Some(ty) = chain.pop() {
            if let TyKind::Refined(_, conditions) = types.kind(ty) {
                for &condition in conditions {
                    known.limits = known.limits.with(types.condition(condition));
                }
            }
            self.refined.insert(ty, known);
        }
        Ok(Some(known))
    }
}

/// What an alias stands for that leads to nothing.
const NOTHING: Seen = Seen {
    ty: Ty::ERROR,
    env: None,
    by: None,
};

fn default_with(types: &mut Types, default: SiteUse, new: &dyn Fn(Ty) -> Ty) -> SiteUse {
    let (site, args) = types.used_site(default);
    let args: SmallVec<[Ty; 4]> = args.iter().map(|&ty| new(ty)).collect();
    types.site_use(site, &args)
}

fn place_in(
    places: &mut FxHashMap<Names, FxHashMap<Symbol, u32>>,
    list: Names,
    names: impl ExactSizeIterator<Item = Symbol> + Clone,
    name: Symbol,
) -> Option<usize> {
    if names.len() <= SHORT {
        return names.clone().position(|one| one == name);
    }
    let known = places
        .entry(list)
        .or_insert_with(|| names.clone().zip(0..).collect());
    known.get(&name).map(|&n| n as usize)
}

/// The base that a type without conditions is.
fn plain(kind: &TyKind<'_>) -> Base {
    use crate::ty::Scalar;
    match kind {
        TyKind::Scalar(Scalar::Int) => Base::Int,
        TyKind::Scalar(Scalar::Decimal) => Base::Decimal,
        TyKind::Scalar(Scalar::Float) => Base::Float,
        TyKind::Scalar(Scalar::Duration) => Base::Duration,
        TyKind::Scalar(Scalar::Str) => Base::Str,
        TyKind::Scalar(Scalar::Bytes) => Base::Bytes,
        TyKind::List(_) => Base::List,
        TyKind::Map(..) => Base::Map,
        TyKind::Error => Base::Broken,
        _ => Base::Other,
    }
}
