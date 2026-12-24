//! Seeing through names before the type table does.
//!
//! What a spread brings, what a projection finds and what a refinement
//! restricts is behind the names of aliases, and the contents of a
//! declaration have to be written down with it. The type table looks through
//! an alias only when it is settled, after all contents are there. So this
//! goes through the contents by itself, and says which contents it lacks.
//!
//! Where an alias leads is found once for each alias, without type arguments:
//! to one of its type parameters, or to a type. Only who needs that type has
//! the arguments put in, one alias after the other. The braces of a projection
//! go through each `?` on the way as well. Where that leads is another
//! question about the alias, and it is answered once too.
//!
//! Whoever looks through a type may have to wait at each name in it, and goes
//! on from there when that is known. So no name is asked for again, however
//! long the way is.
//!
//! What is made in this way can be far more than what is written. So the types
//! with type arguments that are written out are counted, up to
//! [`LOOK_LIMIT`]. What is beyond it reads as the error type.
//!
//! After the table is settled it gives the same answers, so that a type can
//! be read then too.

use super::heads::{Heads, Root};
use super::path::{Done, Path, Where};
use super::refine::Limits;
use super::relation::{Relation, of_column, of_many};
use crate::ty::{
    Condition, Contents, DeclKind, DefId, Field, Id, IdMap, ParamOwner, Presence, SiteUse, Ty,
    TyKind, Types,
};
use rustc_hash::FxHashMap;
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

/// How many parts of types a program can write out at most by looking through
/// type arguments (§1.4), in declared types and in bodies together.
///
/// A spread of a declaration with type parameters, a projection and a
/// refinement of one write its types out with the arguments put in. Each such
/// type counts as one, and as one more for each of its own parts. Without a
/// limit a short program could fill the memory: in a chain of declarations
/// that give each other a longer argument, each has all that the ones before
/// it have.
pub const LOOK_LIMIT: usize = 1_000_000;

/// Type arguments for the type parameters of a declaration.
#[derive(Debug, Clone)]
struct Env {
    def: DefId,
    args: Rc<[Ty]>,
}

/// What is gone through on the way behind a type.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Way {
    /// The names of aliases.
    Names,
    /// These, and each `?`.
    Nulls,
}

/// Where an alias leads.
#[derive(Debug, Clone, Copy)]
struct Lead {
    to: To,
    /// Whether a `?` was gone through.
    is_nullable: bool,
    /// The last alias behind it, if there is one that names the type.
    by: Option<DefId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum To {
    /// To what is given for this type parameter.
    Arg(u32),
    /// To a type that is no alias.
    Type,
    /// To a type with a `?`, by names alone. Which one it is depends on the
    /// type arguments, since a `?` on one that has a `?` falls away. But
    /// nothing is asked of such a type, whichever it is.
    Nullable,
    /// Nowhere.
    Nothing,
}

const NOWHERE: Lead = Lead {
    to: To::Nothing,
    is_nullable: false,
    by: None,
};

/// What stands behind a type.
#[derive(Debug, Clone, Copy)]
struct Behind {
    /// By names, the type that is no alias. Through each `?`, what stands
    /// behind the last of them, as it is named there.
    ty: Ty,
    /// Whether a `?` was gone through.
    is_nullable: bool,
}

/// Where somebody has come to who looks through a type.
#[derive(Debug, Clone, Copy)]
struct Walk {
    start: Ty,
    way: Way,
    /// The type that is reached.
    at: Ty,
    /// The type as it was named: the first one, or what a `?` or a list has
    /// inside.
    named: Ty,
    /// The last alias on the way, if it is one that names the type.
    by: Option<DefId>,
    /// Whether there was a `?` around it all.
    is_nullable: bool,
    /// The list that was gone into, with its conditions.
    list: Option<Ty>,
    /// Whether there was a `?` around its elements.
    has_nullable: bool,
}

impl Walk {
    const fn new(start: Ty, way: Way) -> Walk {
        Walk {
            start,
            way,
            at: start,
            named: start,
            by: None,
            is_nullable: false,
            list: None,
            has_nullable: false,
        }
    }

    /// Goes to what is behind a `?`.
    const fn through_null(&mut self, part: Ty) {
        match self.list {
            Some(_) => self.has_nullable = true,
            None => self.is_nullable = true,
        }
        (self.named, self.at) = (part, part);
    }

    /// Goes to the elements of the list that is reached.
    const fn enter_list(&mut self, element: Ty) {
        self.list = Some(self.at);
        (self.named, self.at) = (element, element);
        self.by = None;
        self.way = Way::Nulls;
    }

    /// What was gone through.
    fn around(&self) -> Inside {
        Inside {
            is_nullable: self.is_nullable,
            list: self.list.map(|ty| List {
                of: Some(ty),
                has_nullable: self.has_nullable,
            }),
        }
    }
}

/// What the next step through a type finds.
enum Step {
    /// There is more to go through.
    On,
    /// The type that is reached is no alias, or one of a type with a `?` that
    /// is not gone through.
    Here,
    /// The alias that is reached leads to such a type.
    Behind(DefId, Lead),
    /// The alias leads nowhere.
    Nothing,
    /// The one who looks is needed to know it.
    Cut,
}

/// What has to be known first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Need {
    /// The contents of a declaration.
    Contents(DefId),
    /// Where an alias leads.
    Lead(DefId, Way),
}

impl Need {
    pub(super) const fn def(self) -> DefId {
        let (Need::Contents(def) | Need::Lead(def, _)) = self;
        def
    }
}

/// Whether something can be looked at.
enum Ask {
    /// It is done, if it is there.
    Yes,
    /// It cannot be known without the one who asks.
    Never,
    /// It was begun, and is not done.
    Later,
}

/// How much was written out.
#[derive(Debug, Default)]
struct Tally {
    count: usize,
    /// How much of it for the type arguments of each declaration.
    of: IdMap<DefId, usize>,
    is_over: bool,
}

impl Tally {
    /// Counts a type with some parts. `false` if there are too many.
    fn admit(&mut self, def: DefId, parts: usize) -> bool {
        if self.is_over || self.count + 1 + parts > LOOK_LIMIT {
            self.is_over = true;
            return false;
        }
        self.count += 1 + parts;
        match self.of.get_mut(def) {
            Some(count) => *count += 1 + parts,
            None => {
                self.of.insert(def, 1 + parts);
            }
        }
        true
    }
}

/// On whose behalf something is looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum From {
    /// The contents of a declaration, which need what is looked at.
    Declaration(DefId),
    /// The question where an alias leads. It names what is looked at, and
    /// needs nothing of it.
    Alias(DefId, Way),
    /// Anything else, when all declarations have contents.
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
    /// The type without any conditions, behind all names.
    plain: Ty,
}

/// What stands around the fields that a projection goes into: a `?`, or a
/// list with its conditions, or both.
#[derive(Debug, Clone, Copy, Default)]
pub(super) struct Inside {
    is_nullable: bool,
    list: Option<List>,
}

#[derive(Debug, Clone, Copy, Default)]
struct List {
    /// The list that has the conditions, if there may be any.
    of: Option<Ty>,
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
    /// The group of each declaration that is known to need another one that
    /// needs it: none of them can look at another one of its group.
    pub(super) groups: IdMap<DefId, u32>,
    /// Declarations that lack a name.
    pub(super) incomplete: DefSet,
    /// Which declaration looks at which, and which alias names which.
    pub(super) needs: Vec<(DefId, DefId)>,
    pub(super) names: Vec<(DefId, DefId)>,
    /// The declarations that turned out to need each other.
    pub(super) in_ring: DefSet,
    /// What was begun and is not done.
    path: Path,
    /// The looks that wait. Nobody has more than one at a time.
    walks: FxHashMap<From, Walk>,
    leads: FxHashMap<(DefId, Way), Lead>,
    /// What stands behind types that somebody has looked through.
    behind: FxHashMap<(Ty, Way), Behind>,
    tally: Tally,
    rows: FxHashMap<DefId, Ty>,
    refined: FxHashMap<Ty, Refined>,
    /// A list of something else with all conditions of a list.
    same_conditions: FxHashMap<(Ty, Ty), Ty>,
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

    /// Begins to count anew what is written out.
    pub(super) fn count_anew(&mut self) {
        if self.tally.is_over {
            // Some of what was found out is the error type for that reason
            // alone.
            self.behind.clear();
            self.refined.clear();
            self.same_conditions.clear();
        }
        self.tally = Tally::default();
    }

    /// If too much was written out, the declaration of which it is the most.
    pub(super) fn over_limit(&self, types: &Types) -> Option<DefId> {
        if !self.tally.is_over {
            return None;
        }
        let of = &self.tally.of;
        let all = (0..types.def_count()).map(DefId::new);
        // The first of those with as many.
        all.rev().max_by_key(|&def| of.get(def).copied())
    }

    // ── What needs what ────────────────────────────────────────────────────

    /// Asks for something on behalf of a declaration that is read, or of
    /// anything else.
    fn ask(&mut self, from: From, need: Need) -> Ask {
        match from {
            From::Elsewhere => Ask::Yes,
            From::Alias(from, _) => {
                // It only wants to know where the other one leads. If that one
                // is of a ring that is not done, the two are of the same: who
                // asks for this one next must find it there.
                self.names.push((from, need.def()));
                match self.path.find(need) {
                    Where::Earlier => Ask::Later,
                    Where::Here | Where::Away => Ask::Yes,
                }
            }
            From::Declaration(from) => {
                let to = need.def();
                self.needs.push((from, to));
                let group = self.groups.get(from);
                if group.is_some() && group == self.groups.get(to) {
                    return Ask::Never;
                }
                match self.path.find(need) {
                    Where::Here => {
                        self.path.deny();
                        Ask::Never
                    }
                    Where::Earlier => Ask::Later,
                    Where::Away => Ask::Yes,
                }
            }
        }
    }

    /// Begins something that is needed.
    pub(super) fn begin(&mut self, need: Need) {
        self.path.begin(need);
    }

    /// What to go on with.
    pub(super) fn next(&self) -> Option<Need> {
        self.path.next()
    }

    /// Says what the next one needs first, or that it is done.
    pub(super) fn went_on(&mut self, need: Option<Need>) {
        let done = match need {
            Some(need) => self.path.wait(need),
            None => self.path.done(),
        };
        let Some(Done { members, is_ring }) = done else {
            return;
        };
        for one in members {
            if is_ring {
                self.in_ring.insert(one.def());
            }
            if let Need::Lead(alias, way) = one {
                // What is left has waited for others of its kind alone.
                self.leads.entry((alias, way)).or_insert(NOWHERE);
                self.walks.remove(&From::Alias(alias, way));
            }
        }
    }

    // ── Aliases ────────────────────────────────────────────────────────────

    /// Goes on with the look of somebody, from where it had to wait.
    fn look<T>(
        &mut self,
        from: From,
        begin: Walk,
        go: impl FnOnce(&mut Looks, &mut Walk) -> Result<T, Need>,
    ) -> Result<T, Need> {
        let mut walk = self.walks.remove(&from).unwrap_or(begin);
        debug_assert_eq!(walk.start, begin.start, "who has to wait asks again");
        let found = go(self, &mut walk);
        if found.is_err() {
            self.walks.insert(from, walk);
        }
        found
    }

    /// Goes through one name, or through one `?`.
    fn step(&mut self, types: &Types, from: From, walk: &mut Walk) -> Result<Step, Need> {
        if let TyKind::Nullable(part) = types.kind(walk.at)
            && walk.way == Way::Nulls
        {
            walk.through_null(part);
            return Ok(Step::On);
        }
        let Some((alias, args)) = alias_of(types, walk.at) else {
            return Ok(Step::Here);
        };
        let need = Need::Lead(alias, walk.way);
        match self.ask(from, need) {
            Ask::Yes => {}
            Ask::Never => return Ok(Step::Cut),
            Ask::Later => return Err(need),
        }
        let lead = match self.leads.get(&(alias, walk.way)) {
            Some(&lead) => lead,
            None if from == From::Elsewhere => self.find(types, alias, walk.way),
            None => return Err(need),
        };
        Ok(match lead.to {
            To::Arg(n) => {
                walk.at = args.get(n as usize).copied().unwrap_or(Ty::ERROR);
                if lead.is_nullable {
                    walk.through_null(walk.at);
                }
                Step::On
            }
            To::Type => Step::Behind(alias, lead),
            To::Nullable => Step::Here,
            To::Nothing => Step::Nothing,
        })
    }

    /// Goes on to the end of the way. `false` if the one who looks is needed
    /// for it.
    fn follow(&mut self, types: &mut Types, from: From, walk: &mut Walk) -> Result<bool, Need> {
        loop {
            match self.step(types, from, walk)? {
                Step::On => {}
                Step::Here => return Ok(true),
                Step::Behind(alias, lead) => {
                    let found = self.behind(types, walk.at, walk.way);
                    walk.by = Some(lead.by.unwrap_or(alias));
                    if found.is_nullable {
                        walk.through_null(found.ty);
                    } else {
                        walk.at = found.ty;
                    }
                    return Ok(true);
                }
                Step::Nothing => {
                    walk.at = Ty::ERROR;
                    return Ok(true);
                }
                Step::Cut => return Ok(false),
            }
        }
    }

    /// The type behind the names of aliases. Either somebody who had to wait
    /// has looked at it before, or all declarations have contents.
    fn root(&mut self, types: &mut Types, ty: Ty) -> Ty {
        let mut walk = Walk::new(ty, Way::Names);
        let end = self.follow(types, From::Elsewhere, &mut walk);
        debug_assert_eq!(end, Ok(true), "nobody waits, and nobody is in the way");
        walk.at
    }

    /// Finds where an alias leads, which its contents say.
    pub(super) fn find_lead(&mut self, types: &Types, alias: DefId, way: Way) -> Result<(), Need> {
        if self.leads.contains_key(&(alias, way)) {
            return Ok(());
        }
        // The contents can be there while the ring that they are of is not
        // done. Then this is of the ring, too.
        let need = Need::Contents(alias);
        let target = match types.contents(alias) {
            Some(&Contents::Alias(target)) if self.path.find(need) != Where::Earlier => target,
            _ => return Err(need),
        };
        let from = From::Alias(alias, way);
        let lead = self.look(from, Walk::new(target, way), |looks, walk| {
            loop {
                let (to, by) = match looks.step(types, from, walk)? {
                    Step::On => continue,
                    Step::Behind(next, lead) => (To::Type, Some(lead.by.unwrap_or(next))),
                    Step::Nothing | Step::Cut => (To::Nothing, None),
                    Step::Here => match types.kind(walk.at) {
                        TyKind::Param(param) if param.owner == ParamOwner::Def(alias) => {
                            (To::Arg(param.index), None)
                        }
                        // By names alone it is one with a `?`.
                        TyKind::Nullable(_) => (To::Nullable, None),
                        _ if alias_of(types, walk.at).is_some() => (To::Nullable, None),
                        _ => (To::Type, None),
                    },
                };
                return Ok(Lead {
                    to,
                    is_nullable: walk.is_nullable,
                    by,
                });
            }
        })?;
        self.leads.insert((alias, way), lead);
        Ok(())
    }

    /// Finds where an alias leads when all declarations have contents.
    fn find(&mut self, types: &Types, alias: DefId, way: Way) -> Lead {
        debug_assert_eq!(self.next(), None, "no declaration is being read");
        self.begin(Need::Lead(alias, way));
        while let Some(next) = self.next() {
            let need = match next {
                Need::Lead(alias, way) => self.find_lead(types, alias, way).err(),
                // Nobody will give them, so what waits for them leads nowhere.
                Need::Contents(_) => Some(next),
            };
            self.went_on(need);
        }
        self.leads.get(&(alias, way)).copied().unwrap_or(NOWHERE)
    }

    /// What stands behind an alias that leads to a type. What is on the way is
    /// gone through one by one: each of these is a type that others may come
    /// through too.
    fn behind(&mut self, types: &mut Types, ty: Ty, way: Way) -> Behind {
        // The types on the way, and whether there was a `?` behind each.
        let mut passed: SmallVec<[(Ty, bool); 4]> = SmallVec::new();
        let mut at = ty;
        let mut end = loop {
            if let Some(&known) = self.behind.get(&(at, way)) {
                break known;
            }
            if let TyKind::Nullable(part) = types.kind(at)
                && way == Way::Nulls
            {
                passed.push((at, true));
                at = part;
                continue;
            }
            let Some((alias, args)) = alias_of(types, at) else {
                break Behind {
                    ty: at,
                    is_nullable: false,
                };
            };
            let Some(&lead) = self.leads.get(&(alias, way)) else {
                break BROKEN;
            };
            match (lead.to, types.contents(alias)) {
                (To::Arg(n), _) => {
                    passed.push((at, lead.is_nullable));
                    at = args.get(n as usize).copied().unwrap_or(Ty::ERROR);
                }
                (To::Type, Some(&Contents::Alias(target))) => {
                    passed.push((at, false));
                    let env = (!args.is_empty()).then(|| Env {
                        def: alias,
                        args: Rc::from(&*args),
                    });
                    at = self.put(types, target, env.as_ref(), &mut FxHashMap::default());
                }
                _ => break BROKEN,
            }
        };
        for (ty, has_null) in passed.into_iter().rev() {
            end = match way {
                Way::Names => end,
                Way::Nulls if end.is_nullable => end,
                Way::Nulls => Behind {
                    ty: if has_null { end.ty } else { ty },
                    is_nullable: has_null,
                },
            };
            self.behind.insert((ty, way), end);
        }
        end
    }

    // ── Type arguments ─────────────────────────────────────────────────────

    /// Puts type arguments into a type. It gives what the type table will
    /// give once it is settled: a `?` after something that has one falls away
    /// if that is an alias, too.
    fn put(
        &mut self,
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
                let from = stack.len();
                stack.push((ty, true));
                types.each_part(ty, &mut |part| stack.push((part, false)));
                if !self.tally.admit(env.def, stack.len() - from - 1) {
                    return Ty::ERROR;
                }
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

    /// Whether a type is a row of a table, through aliases that have no contents
    /// yet.
    pub(super) fn is_row(&self, types: &Types, mut ty: Ty) -> bool {
        loop {
            match types.kind(ty) {
                TyKind::Declared(def, args) => match types.decl_kind(def) {
                    Some(DeclKind::Table) => return true,
                    Some(DeclKind::Alias) => match self.heads.of(def).root {
                        Root::Table(_) => return true,
                        Root::Param(n) => match args.get(n as usize) {
                            Some(&arg) => ty = arg,
                            None => return false,
                        },
                        Root::Other => return false,
                    },
                    _ => return false,
                },
                _ => return false,
            }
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
        let begin = Walk::new(ty, Way::Names);
        self.look(from, begin, |looks, walk| looks.shape_at(types, from, walk))
    }

    fn shape_at(&mut self, types: &mut Types, from: From, walk: &mut Walk) -> Result<Shape, Need> {
        if !self.follow(types, from, walk)? {
            return Ok(Shape::Cut);
        }
        let mut fields = Fields {
            ty: walk.named,
            record: walk.at,
            env: None,
            table: None,
            incomplete: false,
        };
        match types.kind(walk.at) {
            TyKind::Error => return Ok(Shape::Broken),
            TyKind::Record(_) => {}
            TyKind::Declared(def, args) => {
                let kind = types.decl_kind(def);
                if !matches!(kind, Some(DeclKind::Record | DeclKind::Table)) {
                    return Ok(Shape::Other);
                }
                let args: SmallVec<[Ty; 4]> = args.into();
                if let Some(by) = walk.by {
                    self.names.push((by, def));
                }
                let need = Need::Contents(def);
                match self.ask(from, need) {
                    Ask::Yes => {}
                    Ask::Never => return Ok(Shape::Cut),
                    Ask::Later => return Err(need),
                }
                fields.record = match types.contents(def) {
                    None => return Err(need),
                    Some(Contents::Record(record)) => record.fields,
                    Some(_) => self.row(types, def),
                };
                fields.table = (kind == Some(DeclKind::Table)).then_some(def);
                fields.env = (!args.is_empty()).then(|| Env {
                    def,
                    args: Rc::from(&*args),
                });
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
    pub(super) fn all(&mut self, types: &mut Types, of: &Fields) -> Vec<Field> {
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
        &mut self,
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
        ty: Ty,
    ) -> Result<(Inside, Shape), Need> {
        self.look(from, Walk::new(ty, Way::Nulls), |looks, walk| {
            loop {
                if walk.way == Way::Nulls {
                    if !looks.follow(types, from, walk)? {
                        return Ok((walk.around(), Shape::Cut));
                    }
                    walk.way = Way::Names;
                }
                if !looks.follow(types, from, walk)? {
                    return Ok((walk.around(), Shape::Cut));
                }
                if walk.list.is_none()
                    && let plain = looks.refined(types, walk.at).plain
                    && let TyKind::List(element) = types.kind(plain)
                {
                    walk.enter_list(element);
                    continue;
                }
                let shape = looks.shape_at(types, from, walk)?;
                return Ok((walk.around(), shape));
            }
        })
    }

    /// Puts around another type what a projection has gone through.
    pub(super) fn wrap(&mut self, types: &mut Types, around: Inside, mut ty: Ty) -> Ty {
        if let Some(list) = around.list {
            if list.has_nullable {
                ty = types.nullable(ty);
            }
            ty = types.list(ty);
            if let Some(of) = list.of {
                ty = self.with_conditions(types, of, ty);
            }
        }
        if around.is_nullable {
            ty = types.nullable(ty);
        }
        ty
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
        self.look(from, Walk::new(ty, Way::Names), |looks, walk| {
            let is_seen = looks.follow(types, from, walk)?;
            Ok(is_seen.then(|| looks.refined(types, walk.at)))
        })
    }

    /// What is known of a type that is no alias. Whoever wrote a condition has
    /// looked at what it is put on, so nothing has to wait.
    fn refined(&mut self, types: &mut Types, ty: Ty) -> Refined {
        // The refinements down to one that is known, or to the base.
        let mut chain: SmallVec<[Ty; 4]> = SmallVec::new();
        let mut at = ty;
        let mut known = loop {
            if let Some(&known) = self.refined.get(&at) {
                break known;
            }
            match types.kind(at) {
                TyKind::Refined(inner, _) => {
                    chain.push(at);
                    at = self.root(types, inner);
                }
                kind => {
                    let base = plain(&kind);
                    break Refined {
                        base,
                        limits: Limits::none(base),
                        plain: at,
                    };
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
        known
    }

    /// Puts all conditions of a list on another one, those that were written
    /// first in front.
    fn with_conditions(&mut self, types: &mut Types, of: Ty, ty: Ty) -> Ty {
        if let Some(&known) = self.same_conditions.get(&(of, ty)) {
            return known;
        }
        let mut lists: SmallVec<[SmallVec<[Condition; 2]>; 4]> = SmallVec::new();
        let mut at = of;
        while let TyKind::Refined(inner, own) = types.kind(at) {
            lists.push(own.iter().map(|&one| *types.condition(one)).collect());
            at = self.root(types, inner);
        }
        let all: Vec<Condition> = lists.into_iter().rev().flatten().collect();
        let new = types.refined(ty, &all);
        self.same_conditions.insert((of, ty), new);
        new
    }
}

/// What stands behind something that is not known. A `?` around it changes
/// nothing.
const BROKEN: Behind = Behind {
    ty: Ty::ERROR,
    is_nullable: true,
};

/// The alias that a type names, with its type arguments.
fn alias_of(types: &Types, ty: Ty) -> Option<(DefId, SmallVec<[Ty; 4]>)> {
    match types.kind(ty) {
        TyKind::Declared(def, args) if types.decl_kind(def) == Some(DeclKind::Alias) => {
            Some((def, args.into()))
        }
        _ => None,
    }
}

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
