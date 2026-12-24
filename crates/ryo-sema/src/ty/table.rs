//! The type table.

use super::cycles;
use super::id::{Cond, DefId, Id, SiteId, SiteUse};
use super::kind::{
    CaseDecl, ColumnKind, Condition, Contents, DeclKind, Field, MapIds, Presence, Scalar,
    TableDecl, Ty, TyKind, TypeId, TypeParam,
};
use rustc_hash::{FxHashMap, FxHashSet, FxHasher};
use ryo_base::{Interner, Symbol};
use smallvec::SmallVec;
use std::cmp::Ordering;
use std::fmt;
use std::hash::{Hash, Hasher};

const HAS_ERROR: u8 = 1;
const HAS_PARAM: u8 = 2;
/// Set on a node whose identity is known.
const KNOWN: u8 = 4;
/// Set on a node for which `expand` has nothing left to do.
const EXPANDED: u8 = 8;
/// Set on a node in `Types::waiting`.
const WAITS: u8 = 16;
/// Set on a declared type with type arguments that is beyond the limit.
const REFUSED: u8 = 32;

/// How many instances of declared types a table prepares.
///
/// An instance is a declared type with type arguments, such as `Page<int>`,
/// and those count apart that are written apart. A declaration with long
/// contents counts as more than one: once more for every 32 places in them
/// that have to be filled for each instance. So the limit is one on memory,
/// too, whatever the declarations look like.
///
/// The number of instances can be exponential in the length of a program
/// (§1.4). [`Types::settle`] says what happens beyond the limit.
pub const INSTANCE_LIMIT: usize = 200_000;

/// How many places in the contents of a declaration are filled for each time
/// that an instance of it counts.
const PLACES: usize = 32;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Tag {
    Scalar,
    Void,
    Id,
    List,
    Map,
    Stream,
    Query,
    Nullable,
    Record,
    Function,
    Refined,
    Declared,
    Recursive,
    Param,
    Never,
    Null,
    Error,
    Placeholder,
}

const NOT_EXPANDED: &str =
    "a type read out of a declaration that grows needs a call of `expand` first";

/// A type in 12 bytes: what `a` and `b` are depends on the tag.
#[derive(Clone, Copy)]
struct Node {
    a: u32,
    b: u32,
    tag: Tag,
    flags: u8,
}

/// Lists of ids, one behind the other.
#[derive(Clone)]
struct Lists<T> {
    items: Vec<T>,
    ends: Vec<u32>,
}

impl<T: Copy> Lists<T> {
    fn new() -> Lists<T> {
        // List 0 is the empty list.
        Lists {
            items: Vec::new(),
            ends: vec![0],
        }
    }

    fn push(&mut self, list: &[T]) -> u32 {
        if list.is_empty() {
            return 0;
        }
        self.items.extend_from_slice(list);
        self.ends.push(number(self.items.len()));
        number(self.ends.len() - 1)
    }

    fn get(&self, list: u32) -> &[T] {
        let list = list as usize;
        let start = if list == 0 {
            0
        } else {
            self.ends[list - 1] as usize
        };
        &self.items[start..self.ends[list] as usize]
    }

    fn heap_bytes(&self) -> usize {
        self.items.capacity() * size_of::<T>() + self.ends.capacity() * size_of::<u32>()
    }
}

fn number(n: usize) -> u32 {
    u32::try_from(n).expect("a type table holds at most u32::MAX parts")
}

/// A definition as the table knows it.
#[derive(Clone)]
struct Def {
    path: Box<str>,
    decl: Option<Decl>,
}

#[derive(Clone)]
struct Decl {
    kind: DeclKind,
    name: Symbol,
    params: Box<[Symbol]>,
    contents: Option<Contents>,
    /// The fields a value has: of a table, an error, or `Error` and `Fault`.
    value: Option<Ty>,
    /// Whether it reaches itself.
    recursive: bool,
    /// Whether it reaches itself with ever larger type arguments.
    grows: bool,
    /// Whether [`Types::settle`] has seen its contents.
    settled: bool,
    /// Of an alias, once it is settled: whether `null` is a value of it.
    null: Option<HasNull>,
    /// How often one instance of it counts, and how many are prepared.
    weight: usize,
    instances: usize,
}

/// Whether `null` is a value of what an alias stands for, whatever its type
/// arguments are.
#[derive(Clone, Copy)]
enum HasNull {
    Yes,
    No,
    /// The alias stands for this type argument, which decides.
    Arg(u32),
}

/// What stands behind an alias with its type arguments.
#[derive(Clone, Copy)]
struct Behind {
    /// The first type on the way that is no such alias.
    names: Ty,
    /// The type without its `null`: the alias itself, if it has none.
    some: Ty,
}

/// The types of a program, its names, and the contents of its declared types.
///
/// The [module](super) says how the identity of a written type is found and
/// when that may be asked for.
#[derive(Clone)]
pub struct Types {
    names: Interner,
    nodes: Vec<Node>,
    /// The identity of each node, at its place; itself while unknown.
    identity: Vec<Ty>,
    fields: Vec<Field>,
    lists: Lists<Ty>,
    cond_lists: Lists<Cond>,
    /// Open addressing with linear probing: the number of a node plus one,
    /// or 0. Its length is 0 or a power of two.
    slots: Vec<u32>,
    params: Vec<TypeParam>,
    param_ids: FxHashMap<TypeParam, u32>,
    conditions: Vec<Condition>,
    condition_ids: FxHashMap<Condition, Cond>,
    uses: Vec<(SiteId, u32)>,
    use_ids: FxHashMap<(SiteId, Box<[Ty]>), SiteUse>,
    defs: Vec<Def>,
    /// How many definitions, and how many sites, were given each text.
    paths: FxHashMap<Box<str>, u32>,
    labels: FxHashMap<Box<str>, u32>,
    sites: Vec<Box<str>>,
    /// The contents of a generic declared type with its type arguments put
    /// in: one type for a record type or an alias, one for each case of an
    /// enum.
    expansions: FxHashMap<Ty, Box<[Ty]>>,
    /// What stands behind each alias, found when it gets its identity: the
    /// one behind it has its own by then, and nothing that is behind changes
    /// after that. One that reaches itself is not in here.
    behind: FxHashMap<Ty, Behind>,
    /// How much of [`INSTANCE_LIMIT`] is used, and whether more was asked for.
    used: usize,
    is_over_limit: bool,
    /// Types whose identity waits for contents, in the order interned.
    pending: Vec<Ty>,
    /// Types that `expand` could not finish for want of contents.
    waiting: Vec<Ty>,
    unsettled: Vec<DefId>,
    common: Common,
}

/// Names that the table itself uses.
#[derive(Clone, Copy)]
struct Common {
    id: Symbol,
    status: Symbol,
    name: Symbol,
    message: Symbol,
}

/// Aliases that lead only to each other, such as `type A = [A]`. From
/// [`Types::settle`] on they stand for the error type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasCycle {
    /// The aliases, in the order of their ids.
    pub aliases: Vec<DefId>,
}

impl Default for Types {
    fn default() -> Types {
        Types::new()
    }
}

impl fmt::Debug for Types {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Types")
            .field("types", &self.nodes.len())
            .field("names", &self.names.len())
            .field("definitions", &self.defs.len())
            .field("sites", &self.sites.len())
            .field("pending", &self.pending.len())
            .finish()
    }
}

impl Types {
    /// A table with the types that have no parts, which are the constants of
    /// [`Ty`].
    #[must_use]
    pub fn new() -> Types {
        let mut names = Interner::new();
        let common = Common {
            id: names.intern("id"),
            status: names.intern("status"),
            name: names.intern("name"),
            message: names.intern("message"),
        };
        let mut types = Types {
            names,
            nodes: Vec::new(),
            identity: Vec::new(),
            fields: Vec::new(),
            lists: Lists::new(),
            cond_lists: Lists::new(),
            slots: Vec::new(),
            params: Vec::new(),
            param_ids: FxHashMap::default(),
            conditions: Vec::new(),
            condition_ids: FxHashMap::default(),
            uses: Vec::new(),
            use_ids: FxHashMap::default(),
            defs: Vec::new(),
            paths: FxHashMap::default(),
            labels: FxHashMap::default(),
            sites: Vec::new(),
            expansions: FxHashMap::default(),
            behind: FxHashMap::default(),
            used: 0,
            is_over_limit: false,
            pending: Vec::new(),
            waiting: Vec::new(),
            unsettled: Vec::new(),
            common,
        };
        for scalar in Scalar::ALL {
            types.intern(TyKind::Scalar(scalar));
        }
        for kind in [
            TyKind::Void,
            TyKind::Never,
            TyKind::Null,
            TyKind::Error,
            TyKind::Placeholder,
        ] {
            types.intern(kind);
        }
        debug_assert_eq!(types.kind(Ty::PLACEHOLDER), TyKind::Placeholder);
        types
    }

    // ── Names, definitions and sites ───────────────────────────────────────

    /// The symbol of a name. Every symbol in a program comes from here.
    pub fn name(&mut self, text: &str) -> Symbol {
        self.names.intern(text)
    }

    /// The names.
    #[must_use]
    pub const fn names(&self) -> &Interner {
        &self.names
    }

    /// The text of a name.
    #[must_use]
    pub fn text(&self, name: Symbol) -> &str {
        self.names.resolve(name)
    }

    /// Adds a definition and returns its id: the next one. `path` is what
    /// printing calls it, such as `billing.Invoice`; a path that is taken
    /// gets `~2`, `~3` and so on behind it, so that no two print alike.
    pub fn add_def(&mut self, path: &str) -> DefId {
        let count = self.paths.entry(path.into()).or_insert(0);
        *count += 1;
        let path = if *count == 1 {
            path.into()
        } else {
            format!("{path}~{count}").into()
        };
        self.defs.push(Def { path, decl: None });
        DefId::new(self.defs.len() - 1)
    }

    /// How many definitions there are.
    #[must_use]
    pub fn def_count(&self) -> usize {
        self.defs.len()
    }

    /// The path a definition prints as.
    ///
    /// # Panics
    ///
    /// If the id is of another table.
    #[must_use]
    pub fn path(&self, def: DefId) -> &str {
        &self.defs[def.index()].path
    }

    /// Adds a site and returns its id: the next one. `label` is what printing
    /// calls it, such as `Page.size`; like a path it is made unique.
    pub fn add_site(&mut self, label: &str) -> SiteId {
        let count = self.labels.entry(label.into()).or_insert(0);
        *count += 1;
        let label = if *count == 1 {
            label.into()
        } else {
            format!("{label}~{count}").into()
        };
        self.sites.push(label);
        SiteId::new(self.sites.len() - 1)
    }

    /// How many sites there are.
    #[must_use]
    pub fn site_count(&self) -> usize {
        self.sites.len()
    }

    /// The label a site prints as.
    ///
    /// # Panics
    ///
    /// If the id is of another table.
    #[must_use]
    pub fn label(&self, site: SiteId) -> &str {
        &self.sites[site.index()]
    }

    /// Makes `def` a declared type. From here on it can be named, and as an
    /// enum, error, table or opaque type also compared.
    ///
    /// # Panics
    ///
    /// If `def` is a declared type already.
    pub fn declare(&mut self, def: DefId, kind: DeclKind, name: &str, params: &[&str]) {
        let name = self.names.intern(name);
        let params = params.iter().map(|p| self.names.intern(p)).collect();
        let slot = &mut self.defs[def.index()].decl;
        assert!(slot.is_none(), "{def:?} is declared already");
        *slot = Some(Decl {
            kind,
            name,
            params,
            contents: None,
            value: None,
            recursive: false,
            grows: false,
            settled: false,
            null: None,
            weight: 1,
            instances: 0,
        });
        self.unsettled.push(def);
    }

    /// Sets the contents of a declared type, once. They may name any type
    /// that is declared, itself included.
    ///
    /// # Panics
    ///
    /// If `def` is no declared type of this kind, or has contents.
    pub fn set_contents(&mut self, def: DefId, contents: Contents) {
        let value = match &contents {
            Contents::Table(table) => Some(self.row_fields(def, table)),
            Contents::Error(error) => Some(self.error_fields(error.fields)),
            Contents::Opaque(opaque) => opaque.fields,
            Contents::Record(_) | Contents::Alias(_) | Contents::Enum(_) => None,
        };
        let decl = self.decl_mut(def);
        assert!(
            decl.kind == contents.kind(),
            "contents of another kind for {def:?}"
        );
        assert!(decl.contents.is_none(), "{def:?} has contents already");
        decl.contents = Some(contents);
        decl.value = value;
    }

    /// The row as a record type: `id`, then the columns.
    fn row_fields(&mut self, def: DefId, table: &TableDecl) -> Ty {
        let row = self.declared(def, &[]);
        let id = self.id(row);
        let mut fields = vec![Field::required(self.common.id, id)];
        for column in &table.columns {
            let presence = match column.default {
                Some(site) => Presence::Default(self.site_use(site, &[])),
                None => Presence::Required,
            };
            fields.push(Field::new(column.name, column.ty, presence));
        }
        self.record(&fields)
    }

    /// The declared fields of an error, and those of the three that every
    /// error has and this one does not declare.
    fn error_fields(&mut self, declared: Ty) -> Ty {
        let mut fields = self.fields(declared).unwrap_or_default().to_vec();
        let Common {
            status,
            name,
            message,
            ..
        } = self.common;
        for (field, ty) in [(status, Ty::INT), (name, Ty::STR), (message, Ty::STR)] {
            if fields.iter().all(|f| f.name != field) {
                fields.push(Field::required(field, ty));
            }
        }
        self.record(&fields)
    }

    /// Takes in the contents set since the last call: finds the record types
    /// that reach themselves and gives every type its identity. Until then
    /// the identity of a type that holds a new record type or alias is
    /// unknown.
    ///
    /// Aliases that lead only to each other have no meaning: they are
    /// returned, and stand for the error type.
    ///
    /// Every declared type with type arguments that the contents lead to is
    /// prepared, up to [`INSTANCE_LIMIT`]. What is beyond the limit stands for
    /// the error type as well, and
    /// [`is_over_limit`](Types::is_over_limit) says that there is something.
    ///
    /// A call goes over what was declared and made since the last one, not
    /// over the whole table. It takes time linear in the contents and in the
    /// instances, with the exceptions that the [module](super#cost) names.
    ///
    /// # Panics
    ///
    /// If a declared type has no contents.
    pub fn settle(&mut self) -> Vec<AliasCycle> {
        // First the cycles that hold no record type; without them every
        // cycle left can be cut at a record type.
        let broken = self.alias_cycles();
        for &alias in broken.iter().flat_map(|cycle| &cycle.aliases) {
            self.decl_mut(alias).contents = Some(Contents::Alias(Ty::ERROR));
        }
        let new = std::mem::take(&mut self.unsettled);
        for group in self.cycles_among(&new, &|_| true) {
            for def in group {
                if self.is_record_decl(def) {
                    self.decl_mut(def).recursive = true;
                }
            }
        }
        self.mark_growing(&new);
        for &def in &new {
            let weight = 1 + self.places(def) / PLACES;
            let decl = self.decl_mut(def);
            decl.weight = weight;
            decl.settled = true;
        }
        self.find_nulls(&new);
        for ty in std::mem::take(&mut self.pending) {
            self.complete(ty);
        }
        for ty in std::mem::take(&mut self.waiting) {
            self.nodes[ty.index()].flags &= !WAITS;
            self.expand(ty);
        }
        broken
    }

    /// Finds the aliases that lead only to each other among the declarations
    /// that [`settle`](Types::settle) has not seen, and changes nothing. It
    /// is what `settle` will return, without the work of preparing types.
    ///
    /// # Panics
    ///
    /// If a declared type has no contents.
    #[must_use]
    pub fn alias_cycles(&self) -> Vec<AliasCycle> {
        for &def in &self.unsettled {
            assert!(
                self.decl(def).contents.is_some(),
                "{} has no contents",
                self.path(def)
            );
        }
        let groups = self.cycles_among(&self.unsettled, &|def| !self.is_record_decl(def));
        let mut found: Vec<AliasCycle> = groups
            .into_iter()
            .map(|mut aliases| {
                aliases.sort_unstable();
                AliasCycle { aliases }
            })
            .collect();
        found.sort_by_key(|cycle| cycle.aliases[0]);
        found
    }

    /// The groups of record types and aliases that name each other, among
    /// those of `new` that are kept.
    fn cycles_among(&self, new: &[DefId], keep: &dyn Fn(DefId) -> bool) -> Vec<Vec<DefId>> {
        let place: FxHashMap<DefId, usize> = new.iter().enumerate().map(|(n, &d)| (d, n)).collect();
        let edges: Vec<Vec<usize>> = new
            .iter()
            .map(|&def| {
                if !keep(def) {
                    return Vec::new();
                }
                let named = self.structural_names(self.contents_root(def)).into_iter();
                let named = named.filter(|&def| keep(def));
                named.filter_map(|def| place.get(&def).copied()).collect()
            })
            .collect();
        let groups = cycles::cyclic_groups(&edges).into_iter();
        groups
            .map(|group| group.into_iter().map(|n| new[n]).collect())
            .collect()
    }

    /// Finds which of the aliases among `new` have `null` as a value. That is
    /// known from the declarations alone, so that putting type arguments into
    /// a type does not have to prepare what stands behind them.
    ///
    /// An alias waits for the one that it names. No two wait for each other:
    /// those that would stand for the error type by now.
    fn find_nulls(&mut self, new: &[DefId]) {
        // The aliases that wait, each with the type that it has come to.
        let mut waiting: Vec<(DefId, Ty)> = Vec::new();
        for &def in new {
            if let Some(&Contents::Alias(target)) = self.contents(def)
                && self.decl(def).null.is_none()
            {
                waiting.push((def, target));
            }
            while let Some((alias, at)) = waiting.pop() {
                let null = match self.kind(at) {
                    TyKind::Nullable(_) | TyKind::Null => HasNull::Yes,
                    TyKind::Param(param) if param.owner == super::ParamOwner::Def(alias) => {
                        HasNull::Arg(param.index)
                    }
                    TyKind::Declared(to, args) => match (self.decl(to).null, self.contents(to)) {
                        (Some(HasNull::Arg(n)), _) => match args.get(n as usize) {
                            Some(&arg) => {
                                waiting.push((alias, arg));
                                continue;
                            }
                            None => HasNull::No,
                        },
                        (Some(known), _) => known,
                        (None, Some(&Contents::Alias(target))) => {
                            waiting.extend([(alias, at), (to, target)]);
                            continue;
                        }
                        (None, _) => HasNull::No,
                    },
                    _ => HasNull::No,
                };
                self.decl_mut(alias).null = Some(null);
            }
        }
    }

    /// Finds the declarations that lead to infinitely many types.
    ///
    /// A type parameter goes into every type that is written around it, and
    /// with such a type into the parameter of the declaration that it is an
    /// argument of. Each step to a type around another one gives a larger
    /// type, with one exception: a `?` on the parameter itself, since a second
    /// one changes nothing (§5.2(2)). Types without end come from the cycles
    /// that have a step to a larger type, and from nothing else.
    fn mark_growing(&mut self, new: &[DefId]) {
        // The nodes are the type parameters, and behind them the types that
        // hold one.
        let mut first = FxHashMap::default();
        let mut owners = Vec::new();
        for &def in new {
            first.insert(def, owners.len());
            owners.extend(self.decl(def).params.iter().map(|_| def));
        }
        if owners.is_empty() {
            return;
        }
        let mut edges: Vec<Vec<usize>> = vec![Vec::new(); owners.len()];
        let mut nodes: FxHashMap<Ty, usize> = FxHashMap::default();
        let mut node = |edges: &mut Vec<Vec<usize>>, ty: Ty| {
            *nodes.entry(ty).or_insert_with(|| {
                edges.push(Vec::new());
                edges.len() - 1
            })
        };
        let mut larger = Vec::new();
        for &def in new {
            if self.decl(def).params.is_empty() {
                continue;
            }
            for ty in self.open_parts(self.expansion_roots(def)) {
                let here = node(&mut edges, ty);
                let kind = self.kind(ty);
                if let TyKind::Param(param) = kind {
                    if param.owner == super::ParamOwner::Def(def) {
                        edges[first[&def] + param.index as usize].push(here);
                    }
                    continue;
                }
                self.each_part(ty, &mut |part| {
                    if self.has_param(part) {
                        let part_node = node(&mut edges, part);
                        edges[part_node].push(here);
                        let is_param = matches!(self.kind(part), TyKind::Param(_));
                        if !(is_param && matches!(kind, TyKind::Nullable(_))) {
                            larger.push((part_node, here));
                        }
                    }
                });
                if let TyKind::Declared(to, args) = kind
                    && let Some(&there) = first.get(&to)
                {
                    for (n, &arg) in args.iter().enumerate() {
                        if self.has_param(arg) {
                            let arg = node(&mut edges, arg);
                            edges[arg].push(there + n);
                        }
                    }
                }
            }
        }
        let mut group_of = vec![None; edges.len()];
        let groups = cycles::cyclic_groups(&edges);
        for (n, group) in groups.iter().enumerate() {
            for &node in group {
                group_of[node] = Some(n);
            }
        }
        let mut grows = vec![false; groups.len()];
        for (from, to) in larger {
            if let Some(group) = group_of[from]
                && group_of[to] == Some(group)
            {
                grows[group] = true;
            }
        }
        for (group, _) in groups.iter().zip(grows).filter(|one| one.1) {
            for &def in group.iter().filter_map(|&node| owners.get(node)) {
                self.decl_mut(def).grows = true;
            }
        }
    }

    /// How many places of a type an instance of a declaration has that are
    /// made for it: its roots, and those in the parts of the contents that
    /// hold a type parameter. A default and an invariant are used with all
    /// type arguments each time, and an invariant is a condition of the type
    /// as well, which takes about as much as eight places.
    fn places(&self, def: DefId) -> usize {
        let decl = self.decl(def);
        if decl.params.is_empty() {
            return 0;
        }
        let roots = self.expansion_roots(def);
        let (mut places, mut uses) = (roots.len(), 0);
        for ty in self.open_parts(roots) {
            self.each_part(ty, &mut |_| places += 1);
            if let TyKind::Record(fields) = self.kind(ty) {
                let has_default = |field: &&Field| matches!(field.presence(), Presence::Default(_));
                uses += fields.iter().filter(has_default).count();
            }
        }
        if let Some(Contents::Record(record)) = &decl.contents {
            uses += record.invariants.len();
            places += 8 * record.invariants.len();
        }
        places + uses * decl.params.len()
    }

    /// Whether the declarations lead to more instances than
    /// [`INSTANCE_LIMIT`]. Those beyond it stand for the error type, though
    /// nothing has been said about them: whoever makes types asks this at the
    /// end, and reports it.
    #[must_use]
    pub const fn is_over_limit(&self) -> bool {
        self.is_over_limit
    }

    /// How often the instances of a declared type that are prepared count
    /// for [`INSTANCE_LIMIT`].
    ///
    /// # Panics
    ///
    /// If `def` is no declared type.
    #[must_use]
    pub fn instances(&self, def: DefId) -> usize {
        self.decl(def).instances
    }

    /// The types that reading a value of a declared type can lead to: the
    /// contents of a record type or an alias, the payloads of an enum.
    fn expansion_roots(&self, def: DefId) -> SmallVec<[Ty; 4]> {
        match self.decl(def).contents.as_ref() {
            Some(Contents::Enum(cases)) => cases.iter().map(|case| case.payload).collect(),
            _ => self.contents_root(def).into_iter().collect(),
        }
    }

    /// Every type that these are written with, themselves included, each
    /// once.
    fn parts_below(&self, roots: impl IntoIterator<Item = Ty>) -> Vec<Ty> {
        let mut seen = FxHashSet::default();
        let mut stack: Vec<Ty> = roots.into_iter().collect();
        let mut found = Vec::new();
        while let Some(ty) = stack.pop() {
            if seen.insert(ty) {
                found.push(ty);
                self.each_part(ty, &mut |part| stack.push(part));
            }
        }
        found
    }

    /// Every type with a type parameter that these are written with,
    /// themselves included, each once.
    fn open_parts(&self, roots: impl IntoIterator<Item = Ty>) -> Vec<Ty> {
        let mut seen = FxHashSet::default();
        let mut stack: Vec<Ty> = roots.into_iter().collect();
        let mut found = Vec::new();
        while let Some(ty) = stack.pop() {
            if self.has_param(ty) && seen.insert(ty) {
                found.push(ty);
                self.each_part(ty, &mut |part| stack.push(part));
            }
        }
        found
    }

    /// Whether every declared type has contents that `settle` has seen.
    #[must_use]
    pub fn is_settled(&self) -> bool {
        self.unsettled.is_empty()
    }

    /// The type whose parts are the structure of a declared type, for the
    /// kinds that are compared by structure.
    fn contents_root(&self, def: DefId) -> Option<Ty> {
        match self.decl(def).contents.as_ref()? {
            Contents::Record(record) => Some(record.fields),
            Contents::Alias(target) => Some(*target),
            Contents::Enum(_) | Contents::Error(_) | Contents::Table(_) | Contents::Opaque(_) => {
                None
            }
        }
    }

    /// Whether a cycle can be cut at `def`: it declares a record type, with a
    /// body or as an alias of one written in place.
    fn is_record_decl(&self, def: DefId) -> bool {
        self.contents_root(def)
            .is_some_and(|ty| self.nodes[ty.index()].tag == Tag::Record)
    }

    /// The record types and aliases that a type names, in its type arguments
    /// too, but not in their contents.
    fn structural_names(&self, root: Option<Ty>) -> Vec<DefId> {
        self.parts_below(root)
            .into_iter()
            .filter_map(|ty| match self.kind(ty) {
                TyKind::Declared(def, _)
                    if matches!(self.decl(def).kind, DeclKind::Record | DeclKind::Alias) =>
                {
                    Some(def)
                }
                _ => None,
            })
            .collect()
    }

    // ── Reading declarations ───────────────────────────────────────────────

    fn decl(&self, def: DefId) -> &Decl {
        self.defs[def.index()]
            .decl
            .as_ref()
            .expect("a definition that is no declared type")
    }

    fn decl_mut(&mut self, def: DefId) -> &mut Decl {
        self.defs[def.index()]
            .decl
            .as_mut()
            .expect("a definition that is no declared type")
    }

    /// What a declared type is, or `None` for any other definition.
    #[must_use]
    pub fn decl_kind(&self, def: DefId) -> Option<DeclKind> {
        Some(self.defs.get(def.index())?.decl.as_ref()?.kind)
    }

    /// The name of a declared type.
    ///
    /// # Panics
    ///
    /// If `def` is no declared type.
    #[must_use]
    pub fn decl_name(&self, def: DefId) -> Symbol {
        self.decl(def).name
    }

    /// The type parameters of a declared type.
    ///
    /// # Panics
    ///
    /// If `def` is no declared type.
    #[must_use]
    pub fn decl_params(&self, def: DefId) -> &[Symbol] {
        &self.decl(def).params
    }

    /// The contents of a declared type as declared, with its type parameters
    /// in them; `None` before they are set, or if `def` is no declared type.
    #[must_use]
    pub fn contents(&self, def: DefId) -> Option<&Contents> {
        self.defs.get(def.index())?.decl.as_ref()?.contents.as_ref()
    }

    /// The contents of a table.
    #[must_use]
    pub fn table(&self, def: DefId) -> Option<&TableDecl> {
        match self.contents(def)? {
            Contents::Table(table) => Some(table),
            _ => None,
        }
    }

    /// Whether a record type reaches itself, so that it is identified by its
    /// declaration (SFI-58).
    ///
    /// # Panics
    ///
    /// If `def` is no declared type.
    #[must_use]
    pub fn is_recursive(&self, def: DefId) -> bool {
        self.decl(def).recursive
    }

    /// Whether a declared type names itself, directly or through others, with
    /// type arguments that hold its own as a part:
    /// `type Nest<T> { below: Nest<[T]>? }`. It leads to types without end, so
    /// [`expand`](Types::expand) prepares only the first of them. No other
    /// declaration needs a call of it.
    ///
    /// To pass its parameter on, or to put a `?` on it, is no growth:
    /// `type Two<T> { next: Two<T?>? }` leads to two types.
    ///
    /// The answer is known after [`settle`](Types::settle).
    ///
    /// # Panics
    ///
    /// If `def` is no declared type.
    #[must_use]
    pub fn grows(&self, def: DefId) -> bool {
        self.decl(def).grows
    }

    // ── Making types ───────────────────────────────────────────────────────

    /// `id<T>` for the row type or type parameter `row`.
    pub fn id(&mut self, row: Ty) -> Ty {
        self.intern(TyKind::Id(row))
    }

    /// `[T]`.
    pub fn list(&mut self, element: Ty) -> Ty {
        self.intern(TyKind::List(element))
    }

    /// `map<K, V>`.
    pub fn map(&mut self, key: Ty, value: Ty) -> Ty {
        self.intern(TyKind::Map(key, value))
    }

    /// `stream<T>`.
    pub fn stream(&mut self, item: Ty) -> Ty {
        self.intern(TyKind::Stream(item))
    }

    /// `query<T>`.
    pub fn query(&mut self, item: Ty) -> Ty {
        self.intern(TyKind::Query(item))
    }

    /// `T?`, which is `T` itself where `T` is nullable already (§5.2(2)).
    pub fn nullable(&mut self, ty: Ty) -> Ty {
        if self.is_nullable(ty) {
            ty
        } else {
            self.intern(TyKind::Nullable(ty))
        }
    }

    /// A record type written in place, with its fields in the order written.
    pub fn record(&mut self, fields: &[Field]) -> Ty {
        self.intern(TyKind::Record(fields))
    }

    /// `(A, B) -> R`.
    pub fn function(&mut self, params: &[Ty], result: Ty) -> Ty {
        self.intern(TyKind::Function(params, result))
    }

    /// `base` with these conditions beside those it has. Without conditions
    /// it is `base`.
    pub fn refined(&mut self, base: Ty, conditions: &[Condition]) -> Ty {
        if conditions.is_empty() {
            return base;
        }
        let ids: SmallVec<[Cond; 4]> = conditions.iter().map(|&c| self.condition_id(c)).collect();
        self.intern(TyKind::Refined(base, &ids))
    }

    /// A declared type by its name, with its type arguments.
    pub fn declared(&mut self, def: DefId, args: &[Ty]) -> Ty {
        let ty = self.intern(TyKind::Declared(def, args));
        self.expand(ty);
        ty
    }

    /// A type parameter.
    pub fn param(&mut self, param: TypeParam) -> Ty {
        self.intern(TyKind::Param(param))
    }

    /// The type parameter of a declared type at a place in its list.
    ///
    /// # Panics
    ///
    /// If `def` is no declared type, or has no such parameter.
    pub fn decl_param(&mut self, def: DefId, index: u32) -> Ty {
        let name = self.decl(def).params[index as usize];
        self.param(TypeParam {
            owner: super::ParamOwner::Def(def),
            index,
            name,
        })
    }

    /// The id of a condition.
    pub fn condition_id(&mut self, condition: Condition) -> Cond {
        let conditions = &mut self.conditions;
        *self.condition_ids.entry(condition).or_insert_with(|| {
            conditions.push(condition);
            Cond::new(conditions.len() - 1)
        })
    }

    /// The condition of an id.
    #[must_use]
    pub fn condition(&self, id: Cond) -> &Condition {
        &self.conditions[id.index()]
    }

    /// A site used with these type arguments.
    pub fn site_use(&mut self, site: SiteId, args: &[Ty]) -> SiteUse {
        if let Some(&id) = self.use_ids.get(&(site, args.into())) {
            return id;
        }
        let list = self.lists.push(args);
        self.uses.push((site, list));
        let id = SiteUse::new(self.uses.len() - 1);
        self.use_ids.insert((site, args.into()), id);
        id
    }

    /// The site of a use, and its type arguments.
    #[must_use]
    pub fn used_site(&self, id: SiteUse) -> (SiteId, &[Ty]) {
        let (site, list) = self.uses[id.index()];
        (site, self.lists.get(list))
    }

    /// The type `ty`, with the type parameters of `owner` replaced by `args`.
    /// Parameters of other owners, and those past the end of `args`, stay.
    pub fn substitute(&mut self, ty: Ty, owner: super::ParamOwner, args: &[Ty]) -> Ty {
        let ty = self.substitute_raw(ty, owner, args);
        self.identify(ty);
        self.expand(ty);
        ty
    }

    // ── Interning ──────────────────────────────────────────────────────────

    /// Interns a type and gives it its identity, if that can be known.
    fn intern(&mut self, kind: TyKind<'_>) -> Ty {
        let ty = self.intern_raw(kind);
        if self.nodes[ty.index()].flags & KNOWN == 0 && !self.complete(ty) {
            self.pending.push(ty);
        }
        ty
    }

    /// Interns a type and leaves its identity open.
    fn intern_raw(&mut self, kind: TyKind<'_>) -> Ty {
        let hash = hash(&kind);
        if let Some(ty) = self.find(&kind, hash) {
            return ty;
        }
        if (self.nodes.len() + 1) * 4 > self.slots.len() * 3 {
            self.grow();
        }
        let node = self.node(&kind);
        self.nodes.push(node);
        let ty = Ty::new(self.nodes.len() - 1);
        self.identity.push(ty);
        self.put(hash, number(ty.index() + 1));
        ty
    }

    fn find(&self, kind: &TyKind<'_>, hash: u64) -> Option<Ty> {
        let mask = self.slots.len().checked_sub(1)?;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the low bits choose the slot"
        )]
        let mut slot = hash as usize & mask;
        loop {
            match self.slots[slot] {
                0 => return None,
                n => {
                    let ty = Ty::new(n as usize - 1);
                    if self.kind(ty) == *kind {
                        return Some(ty);
                    }
                }
            }
            slot = (slot + 1) & mask;
        }
    }

    fn put(&mut self, hash: u64, n: u32) {
        let mask = self.slots.len() - 1;
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the low bits choose the slot"
        )]
        let mut slot = hash as usize & mask;
        while self.slots[slot] != 0 {
            slot = (slot + 1) & mask;
        }
        self.slots[slot] = n;
    }

    fn grow(&mut self) {
        let len = (self.slots.len() * 2).max(64);
        self.slots = vec![0; len];
        for n in 0..self.nodes.len() {
            let hash = hash(&self.kind(Ty::new(n)));
            self.put(hash, number(n + 1));
        }
    }

    fn node(&mut self, kind: &TyKind<'_>) -> Node {
        let one = |tag, ty: Ty| (tag, number(ty.index()), 0);
        let (tag, a, b) = match *kind {
            TyKind::Scalar(scalar) => (Tag::Scalar, scalar as u32, 0),
            TyKind::Void => (Tag::Void, 0, 0),
            TyKind::Id(ty) => one(Tag::Id, ty),
            TyKind::List(ty) => one(Tag::List, ty),
            TyKind::Map(key, value) => (Tag::Map, number(key.index()), number(value.index())),
            TyKind::Stream(ty) => one(Tag::Stream, ty),
            TyKind::Query(ty) => one(Tag::Query, ty),
            TyKind::Nullable(ty) => one(Tag::Nullable, ty),
            TyKind::Record(fields) => {
                let start = number(self.fields.len());
                self.fields.extend_from_slice(fields);
                (Tag::Record, start, number(fields.len()))
            }
            TyKind::Function(params, result) => (
                Tag::Function,
                self.lists.push(params),
                number(result.index()),
            ),
            TyKind::Refined(base, conditions) => (
                Tag::Refined,
                number(base.index()),
                self.cond_lists.push(conditions),
            ),
            TyKind::Declared(def, args) => {
                (Tag::Declared, number(def.index()), self.lists.push(args))
            }
            TyKind::Recursive(def, args) => {
                (Tag::Recursive, number(def.index()), self.lists.push(args))
            }
            TyKind::Param(param) => {
                let params = &mut self.params;
                let n = *self.param_ids.entry(param).or_insert_with(|| {
                    params.push(param);
                    number(params.len() - 1)
                });
                (Tag::Param, n, 0)
            }
            TyKind::Never => (Tag::Never, 0, 0),
            TyKind::Null => (Tag::Null, 0, 0),
            TyKind::Error => (Tag::Error, 0, 0),
            TyKind::Placeholder => (Tag::Placeholder, 0, 0),
        };
        let mut flags = match tag {
            Tag::Error => HAS_ERROR,
            Tag::Param => HAS_PARAM,
            _ => 0,
        };
        self.each_part_of(kind, &mut |part| {
            flags |= self.nodes[part.index()].flags & (HAS_ERROR | HAS_PARAM);
        });
        Node { a, b, tag, flags }
    }

    /// Calls `f` with every type that `ty` is written with: its parts, its
    /// type arguments, and those of its defaults and invariants.
    pub fn each_part(&self, ty: Ty, f: &mut dyn FnMut(Ty)) {
        self.each_part_of(&self.kind(ty), f);
    }

    fn each_part_of(&self, kind: &TyKind<'_>, f: &mut dyn FnMut(Ty)) {
        match *kind {
            TyKind::Id(ty)
            | TyKind::List(ty)
            | TyKind::Stream(ty)
            | TyKind::Query(ty)
            | TyKind::Nullable(ty) => f(ty),
            TyKind::Map(key, value) => {
                f(key);
                f(value);
            }
            TyKind::Record(fields) => {
                for field in fields {
                    f(field.ty);
                    if let Presence::Default(default) = field.presence() {
                        self.used_site(default).1.iter().for_each(|&ty| f(ty));
                    }
                }
            }
            TyKind::Function(params, result) => {
                params.iter().for_each(|&ty| f(ty));
                f(result);
            }
            TyKind::Refined(base, conditions) => {
                f(base);
                for &condition in conditions {
                    if let Condition::Invariant(line) = *self.condition(condition) {
                        self.used_site(line).1.iter().for_each(|&ty| f(ty));
                    }
                }
            }
            TyKind::Declared(_, args) | TyKind::Recursive(_, args) => {
                args.iter().for_each(|&ty| f(ty));
            }
            TyKind::Scalar(_)
            | TyKind::Void
            | TyKind::Param(_)
            | TyKind::Never
            | TyKind::Null
            | TyKind::Error
            | TyKind::Placeholder => {}
        }
    }

    // ── Identity ───────────────────────────────────────────────────────────

    /// Gives `root` its identity, and every type that needs one for it.
    /// Returns `false` if contents are missing.
    fn complete(&mut self, root: Ty) -> bool {
        let mut stack: SmallVec<[Ty; 8]> = SmallVec::new();
        stack.push(root);
        while let Some(&ty) = stack.last() {
            if self.is_known(ty) {
                stack.pop();
                continue;
            }
            if !self.has_structure(ty) {
                return false;
            }
            // The type arguments come before the contents that they are put
            // into, where `is_nullable` is asked about them.
            let before = stack.len();
            self.each_part(ty, &mut |part| {
                if !self.is_known(part) {
                    stack.push(part);
                }
            });
            if stack.len() > before {
                continue;
            }
            let expansion = self.structure(ty);
            if let Some(expansion) = expansion
                && !self.is_known(expansion)
            {
                stack.push(expansion);
                continue;
            }
            if let Some(expansion) = expansion {
                self.remember(ty, expansion);
            }
            let canonical = self.canonical(ty, expansion);
            // A canonical type is its own identity.
            self.identity[canonical.index()] = canonical;
            self.nodes[canonical.index()].flags |= KNOWN;
            self.identity[ty.index()] = canonical;
            let inherited = self.nodes[canonical.index()].flags & HAS_ERROR;
            self.nodes[ty.index()].flags |= KNOWN | inherited;
            stack.pop();
        }
        true
    }

    fn is_known(&self, ty: Ty) -> bool {
        self.nodes[ty.index()].flags & KNOWN != 0
    }

    /// The declaration of a declared type that is compared by structure.
    fn structural(&self, ty: Ty) -> Option<&Decl> {
        let node = self.nodes[ty.index()];
        if node.tag != Tag::Declared {
            return None;
        }
        let decl = self.decl(DefId::new(node.a as usize));
        matches!(decl.kind, DeclKind::Record | DeclKind::Alias).then_some(decl)
    }

    /// Whether the contents are settled that the structure of a type needs.
    fn has_structure(&self, ty: Ty) -> bool {
        self.structural(ty).is_none_or(|decl| decl.settled)
    }

    /// For a declared type that is compared by structure, the type with that
    /// structure.
    fn structure(&mut self, ty: Ty) -> Option<Ty> {
        let is_compared = self.structural(ty).is_some_and(|decl| !decl.recursive);
        is_compared.then(|| self.expand_one(ty)[0])
    }

    /// Remembers what stands behind `ty`, if that is an alias. Its contents,
    /// `next`, have their identity, so all that is behind them is known.
    fn remember(&mut self, ty: Ty, next: Ty) {
        if self
            .structural(ty)
            .is_some_and(|decl| decl.kind == DeclKind::Alias)
        {
            let names = self.resolve(next);
            let some = match self.kind(names) {
                TyKind::Nullable(part) => self.without_null(part),
                _ => ty,
            };
            self.behind.insert(ty, Behind { names, some });
        }
    }

    /// The identity of a type whose parts have theirs.
    fn canonical(&mut self, ty: Ty, expansion: Option<Ty>) -> Ty {
        let known = |types: &Types, ty: Ty| types.identity[ty.index()];
        match self.kind(ty) {
            TyKind::Id(part) => {
                let part = known(self, part);
                self.intern_raw(TyKind::Id(part))
            }
            TyKind::List(part) => {
                let part = known(self, part);
                self.intern_raw(TyKind::List(part))
            }
            TyKind::Stream(part) => {
                let part = known(self, part);
                self.intern_raw(TyKind::Stream(part))
            }
            TyKind::Query(part) => {
                let part = known(self, part);
                self.intern_raw(TyKind::Query(part))
            }
            TyKind::Map(key, value) => {
                let (key, value) = (known(self, key), known(self, value));
                self.intern_raw(TyKind::Map(key, value))
            }
            TyKind::Nullable(part) => {
                let part = known(self, part);
                match self.kind(part) {
                    TyKind::Nullable(_) | TyKind::Null => part,
                    _ => self.intern_raw(TyKind::Nullable(part)),
                }
            }
            TyKind::Record(fields) => {
                let mut sorted: SmallVec<[Field; 8]> = fields
                    .iter()
                    .map(|field| {
                        let ty = known(self, field.ty);
                        if field.is_optional() {
                            Field::optional(field.name, ty)
                        } else {
                            Field::required(field.name, ty)
                        }
                    })
                    .collect();
                sorted.sort_by(|a, b| self.text(a.name).cmp(self.text(b.name)));
                if sorted[..] == *fields {
                    ty
                } else {
                    self.intern_raw(TyKind::Record(&sorted))
                }
            }
            TyKind::Function(params, result) => {
                let params: SmallVec<[Ty; 8]> = params.iter().map(|&p| known(self, p)).collect();
                let result = known(self, result);
                self.intern_raw(TyKind::Function(&params, result))
            }
            TyKind::Refined(base, conditions) => {
                let conditions: SmallVec<[Cond; 4]> = conditions.into();
                let base = known(self, base);
                self.add_conditions(base, &conditions)
            }
            TyKind::Declared(def, args) => {
                let args: SmallVec<[Ty; 4]> = args.iter().map(|&a| known(self, a)).collect();
                let structure = match expansion {
                    Some(expansion) if known(self, expansion) == Ty::ERROR => return Ty::ERROR,
                    Some(expansion) => known(self, expansion),
                    None if self.decl(def).recursive => {
                        self.intern_raw(TyKind::Recursive(def, &args))
                    }
                    None => return self.intern_raw(TyKind::Declared(def, &args)),
                };
                // Interned here for the first time, it is known at once.
                self.identity[structure.index()] = structure;
                self.nodes[structure.index()].flags |= KNOWN;
                let lines: SmallVec<[SiteId; 4]> = match &self.decl(def).contents {
                    Some(Contents::Record(record)) => {
                        record.invariants.iter().map(|line| line.site).collect()
                    }
                    _ => SmallVec::new(),
                };
                let lines: SmallVec<[Cond; 4]> = lines
                    .into_iter()
                    .map(|site| {
                        let line = self.site_use(site, &args);
                        self.condition_id(Condition::Invariant(line))
                    })
                    .collect();
                self.add_conditions(structure, &lines)
            }
            TyKind::Scalar(_)
            | TyKind::Void
            | TyKind::Recursive(..)
            | TyKind::Param(_)
            | TyKind::Never
            | TyKind::Null
            | TyKind::Error
            | TyKind::Placeholder => ty,
        }
    }

    /// The identity `base` with conditions added to those it has, as a set in
    /// an order that depends on what they say only.
    fn add_conditions(&mut self, base: Ty, conditions: &[Cond]) -> Ty {
        if conditions.is_empty() {
            return base;
        }
        let (base, mut set): (Ty, SmallVec<[Cond; 8]>) = match self.kind(base) {
            TyKind::Refined(inner, present) => (inner, present.into()),
            _ => (base, SmallVec::new()),
        };
        for &condition in conditions {
            let condition = match *self.condition(condition) {
                Condition::Invariant(line) => {
                    let (site, args) = self.used_site(line);
                    let args: SmallVec<[Ty; 4]> =
                        args.iter().map(|a| self.identity[a.index()]).collect();
                    let line = self.site_use(site, &args);
                    self.condition_id(Condition::Invariant(line))
                }
                _ => condition,
            };
            if !set.contains(&condition) {
                set.push(condition);
            }
        }
        set.sort_by(|&a, &b| self.compare_conditions(a, b));
        self.intern_raw(TyKind::Refined(base, &set))
    }

    /// An order of conditions by what they say. Two uses of one line are
    /// ordered by their type arguments.
    fn compare_conditions(&self, a: Cond, b: Cond) -> Ordering {
        self.compare_condition_heads(a, b).then_with(|| {
            let mut pairs = Vec::new();
            self.pair_condition_parts(a, b, &mut pairs);
            self.compare_types(pairs)
        })
    }

    /// Compares what two conditions say beside the type arguments of an
    /// invariant.
    fn compare_condition_heads(&self, a: Cond, b: Cond) -> Ordering {
        const fn rank(condition: &Condition) -> u8 {
            match condition {
                Condition::Range { .. } => 0,
                Condition::Count { .. } => 1,
                Condition::Scale(_) => 2,
                Condition::Pattern(_) => 3,
                Condition::Invariant(_) => 4,
            }
        }
        match (self.condition(a), self.condition(b)) {
            (
                Condition::Range {
                    low,
                    high,
                    inclusive,
                },
                Condition::Range {
                    low: l,
                    high: h,
                    inclusive: i,
                },
            ) => (low, high, inclusive).cmp(&(l, h, i)),
            (
                Condition::Count {
                    low,
                    high,
                    inclusive,
                },
                Condition::Count {
                    low: l,
                    high: h,
                    inclusive: i,
                },
            ) => (low, high, inclusive).cmp(&(l, h, i)),
            (Condition::Scale(a), Condition::Scale(b)) => a.cmp(b),
            (Condition::Pattern(a), Condition::Pattern(b)) => self.text(*a).cmp(self.text(*b)),
            (Condition::Invariant(a), Condition::Invariant(b)) => {
                let ((a, some), (b, others)) = (self.used_site(*a), self.used_site(*b));
                a.cmp(&b).then(some.len().cmp(&others.len()))
            }
            (a, b) => rank(a).cmp(&rank(b)),
        }
    }

    fn pair_condition_parts(&self, a: Cond, b: Cond, pairs: &mut Vec<(Ty, Ty)>) {
        if let (Condition::Invariant(a), Condition::Invariant(b)) =
            (*self.condition(a), *self.condition(b))
        {
            let (a, b) = (self.used_site(a).1, self.used_site(b).1);
            pairs.extend(a.iter().copied().zip(b.iter().copied()).rev());
        }
    }

    /// The order of the first pair of identities that differ, the last pair
    /// first. It follows from what the types say: definitions and sites count
    /// by their place in the program, names by their text, and no number that
    /// interning gave out is looked at.
    fn compare_types(&self, mut pairs: Vec<(Ty, Ty)>) -> Ordering {
        let mut equal = FxHashSet::default();
        while let Some((a, b)) = pairs.pop() {
            if a == b || !equal.insert((a, b)) {
                continue;
            }
            let order = self.compare_type_heads(a, b);
            if order.is_ne() {
                return order;
            }
            // Equal heads have the same number of parts.
            let (mut left, mut right) = (Vec::new(), Vec::new());
            self.each_identity_part(a, &mut |part| left.push(part));
            self.each_identity_part(b, &mut |part| right.push(part));
            pairs.extend(left.into_iter().zip(right).rev());
            if let (TyKind::Refined(_, a), TyKind::Refined(_, b)) = (self.kind(a), self.kind(b)) {
                for (&a, &b) in a.iter().zip(b) {
                    self.pair_condition_parts(a, b, &mut pairs);
                }
            }
        }
        Ordering::Equal
    }

    /// The parts of an identity without those of its conditions.
    fn each_identity_part(&self, ty: Ty, f: &mut dyn FnMut(Ty)) {
        match self.kind(ty) {
            TyKind::Refined(base, _) => f(base),
            _ => self.each_part(ty, f),
        }
    }

    /// Compares two identities without their parts.
    fn compare_type_heads(&self, a: Ty, b: Ty) -> Ordering {
        let tags = self.nodes[a.index()].tag.cmp(&self.nodes[b.index()].tag);
        tags.then_with(|| match (self.kind(a), self.kind(b)) {
            (TyKind::Scalar(a), TyKind::Scalar(b)) => a.cmp(&b),
            (TyKind::Record(a), TyKind::Record(b)) => {
                let key = |field: &Field| (self.text(field.name), field.is_optional());
                a.iter().map(key).cmp(b.iter().map(key))
            }
            (TyKind::Function(a, _), TyKind::Function(b, _)) => a.len().cmp(&b.len()),
            (TyKind::Refined(_, a), TyKind::Refined(_, b)) => {
                let heads = a.iter().zip(b);
                a.len().cmp(&b.len()).then_with(|| {
                    heads
                        .map(|(&a, &b)| self.compare_condition_heads(a, b))
                        .find(|order| order.is_ne())
                        .unwrap_or(Ordering::Equal)
                })
            }
            (TyKind::Declared(a, _), TyKind::Declared(b, _))
            | (TyKind::Recursive(a, _), TyKind::Recursive(b, _)) => a.cmp(&b),
            // Two type parameters of one owner, or of two.
            (TyKind::Param(_), TyKind::Param(_)) => {
                self.show(a).to_string().cmp(&self.show(b).to_string())
            }
            _ => Ordering::Equal,
        })
    }

    /// The identity of a type, or `None` while the contents of a declaration
    /// it needs are not settled.
    #[must_use]
    pub fn try_identity(&self, ty: Ty) -> Option<TypeId> {
        self.is_known(ty)
            .then(|| TypeId::of(self.identity[ty.index()]))
    }

    /// The identity of a type: one read.
    ///
    /// # Panics
    ///
    /// If it is asked before [`settle`](Types::settle) for a type that holds
    /// a new record type or alias.
    #[inline]
    #[must_use]
    pub fn identity(&self, ty: Ty) -> TypeId {
        assert!(
            self.is_known(ty),
            "the identity of {ty:?} is asked before its contents are settled"
        );
        TypeId::of(self.identity[ty.index()])
    }

    /// Whether two types as written are one type: one comparison of ids.
    ///
    /// # Panics
    ///
    /// As [`identity`](Types::identity).
    #[inline]
    #[must_use]
    pub fn same(&self, a: Ty, b: Ty) -> bool {
        self.identity(a) == self.identity(b)
    }

    // ── Substitution and expansion ─────────────────────────────────────────

    fn substitute_raw(&mut self, root: Ty, owner: super::ParamOwner, args: &[Ty]) -> Ty {
        if !self.has_param(root) || args.is_empty() {
            return root;
        }
        let mut done: FxHashMap<Ty, Ty> = FxHashMap::default();
        let mut stack = vec![(root, false)];
        while let Some((ty, parts_done)) = stack.pop() {
            if done.contains_key(&ty) {
                continue;
            }
            if !self.has_param(ty) {
                done.insert(ty, ty);
            } else if let TyKind::Param(param) = self.kind(ty) {
                let arg = (param.owner == owner)
                    .then(|| args.get(param.index as usize))
                    .flatten();
                done.insert(ty, arg.copied().unwrap_or(ty));
            } else if parts_done {
                let owned = self.owned(ty);
                let new = self.rebuild(owned, &mut Replaced(&done));
                done.insert(ty, new);
            } else {
                stack.push((ty, true));
                self.each_part(ty, &mut |part| stack.push((part, false)));
            }
        }
        done[&root]
    }

    /// The contents of a declared type with its type arguments put in: the
    /// error type for each if it is beyond the limit.
    fn expand_one(&mut self, ty: Ty) -> SmallVec<[Ty; 4]> {
        if let Some(done) = self.expansions.get(&ty) {
            return done.as_ref().into();
        }
        let TyKind::Declared(def, args) = self.kind(ty) else {
            return SmallVec::new();
        };
        let args: SmallVec<[Ty; 4]> = args.into();
        let roots = self.expansion_roots(def);
        if args.is_empty() {
            return roots;
        }
        // One that is known by its declaration is read by its identity too,
        // which has its arguments in another writing. That comes first, so
        // that this one is not prepared without it.
        if let Some(plain) = self.plain_writing(ty)
            && plain != ty
        {
            self.expand_one(plain);
        }
        if !self.admit(ty, def) {
            return roots.iter().map(|_| Ty::ERROR).collect();
        }
        let owner = super::ParamOwner::Def(def);
        let new: SmallVec<[Ty; 4]> = roots
            .into_iter()
            .map(|root| self.substitute_raw(root, owner, &args))
            .collect();
        self.expansions.insert(ty, new.as_slice().into());
        new
    }

    /// The declared type with the arguments that the identity of `ty` has, if
    /// that is known and names a declaration.
    fn plain_writing(&mut self, ty: Ty) -> Option<Ty> {
        if !self.is_known(ty) {
            return None;
        }
        let mut identity = self.identity[ty.index()];
        if let TyKind::Refined(base, _) = self.kind(identity) {
            identity = base;
        }
        match self.kind(identity) {
            TyKind::Declared(..) => Some(identity),
            TyKind::Recursive(def, args) => {
                let args: SmallVec<[Ty; 4]> = args.into();
                let plain = self.intern_raw(TyKind::Declared(def, &args));
                self.identify(plain);
                Some(plain)
            }
            _ => None,
        }
    }

    /// Counts an instance that is to be prepared, unless that would be beyond
    /// the limit. From the first one that is, all are.
    fn admit(&mut self, ty: Ty, def: DefId) -> bool {
        let weight = self.decl(def).weight;
        if !self.is_over_limit && self.used + weight <= INSTANCE_LIMIT {
            self.used += weight;
            self.decl_mut(def).instances += weight;
            return true;
        }
        self.is_over_limit = true;
        self.nodes[ty.index()].flags |= REFUSED | HAS_ERROR;
        // One that is known by its declaration has an identity already, and
        // keeps it.
        let identity = self.identity[ty.index()];
        self.nodes[identity.index()].flags |= HAS_ERROR;
        false
    }

    /// Prepares `root` for reading: afterwards [`resolve`](Types::resolve),
    /// [`base`](Types::base), [`fields`](Types::fields) and
    /// [`payload`](Types::payload) answer for it, for its identity, and for
    /// every type that they lead to from there.
    ///
    /// The methods that make a type have called it already, and a
    /// [program](crate::hir::Program) has for every type that is in it. It is
    /// left to the caller for one sort of type only: one read out of the
    /// contents of a declaration that [`grows`](Types::grows), where it names a
    /// declaration that grows. There are types without end behind it, and each
    /// call prepares those up to the next such name. What that name stands for
    /// is known all the same: [`resolve`](Types::resolve),
    /// [`is_nullable`](Types::is_nullable) and
    /// [`without_null`](Types::without_null) answer for it.
    ///
    /// Each type is looked at twice at most: where it stands in the contents
    /// of a declaration that grows, and where it does not.
    ///
    /// While contents are missing, the rest is done by
    /// [`settle`](Types::settle).
    pub fn expand(&mut self, root: Ty) {
        // The types met, and whether each was within a declaration that grows
        // every time.
        let mut seen: FxHashMap<Ty, bool> = FxHashMap::default();
        let (mut cut, mut waits) = (false, false);
        let mut stack = vec![(root, false)];
        while let Some((ty, within)) = stack.pop() {
            if self.nodes[ty.index()].flags & EXPANDED != 0
                || seen.get(&ty).is_some_and(|&before| within || !before)
            {
                continue;
            }
            if let TyKind::Declared(def, args) | TyKind::Recursive(def, args) = self.kind(ty)
                && !args.is_empty()
            {
                let decl = self.decl(def);
                if !decl.settled {
                    waits = true;
                    continue;
                }
                if within && decl.grows {
                    cut = true;
                } else {
                    // An alias is what it stands for, and not a step on.
                    let is_alias = decl.kind == DeclKind::Alias && !decl.recursive;
                    let inside = within || decl.grows && !is_alias;
                    let args: SmallVec<[Ty; 4]> = args.into();
                    // An identity shares the expansion of the type as written.
                    let written = self.intern_raw(TyKind::Declared(def, &args));
                    self.identify(written);
                    for new in self.expand_one(written) {
                        self.identify(new);
                        stack.push((new, inside));
                    }
                }
            }
            seen.insert(ty, within);
            // What is written around the contents, the type arguments too, is
            // not within the declaration.
            if self.is_known(ty) {
                stack.push((self.identity[ty.index()], within));
            } else {
                waits = true;
            }
            self.each_part(ty, &mut |part| stack.push((part, within)));
        }
        let flags = &mut self.nodes[root.index()].flags;
        if waits {
            if *flags & WAITS == 0 {
                *flags |= WAITS;
                self.waiting.push(root);
            }
        } else {
            // What was met within a declaration that grows only is not done
            // for one who comes to it from elsewhere.
            for (ty, within) in seen {
                if !(cut && within) {
                    self.nodes[ty.index()].flags |= EXPANDED;
                }
            }
        }
    }

    // ── Reading types ──────────────────────────────────────────────────────

    /// What a type is, as written.
    #[must_use]
    pub fn kind(&self, ty: Ty) -> TyKind<'_> {
        let Node { a, b, tag, .. } = self.nodes[ty.index()];
        let part = |n: u32| Ty::new(n as usize);
        match tag {
            Tag::Scalar => TyKind::Scalar(Scalar::ALL[a as usize]),
            Tag::Void => TyKind::Void,
            Tag::Id => TyKind::Id(part(a)),
            Tag::List => TyKind::List(part(a)),
            Tag::Map => TyKind::Map(part(a), part(b)),
            Tag::Stream => TyKind::Stream(part(a)),
            Tag::Query => TyKind::Query(part(a)),
            Tag::Nullable => TyKind::Nullable(part(a)),
            Tag::Record => TyKind::Record(&self.fields[a as usize..(a + b) as usize]),
            Tag::Function => TyKind::Function(self.lists.get(a), part(b)),
            Tag::Refined => TyKind::Refined(part(a), self.cond_lists.get(b)),
            Tag::Declared => TyKind::Declared(DefId::new(a as usize), self.lists.get(b)),
            Tag::Recursive => TyKind::Recursive(DefId::new(a as usize), self.lists.get(b)),
            Tag::Param => TyKind::Param(self.params[a as usize]),
            Tag::Never => TyKind::Never,
            Tag::Null => TyKind::Null,
            Tag::Error => TyKind::Error,
            Tag::Placeholder => TyKind::Placeholder,
        }
    }

    /// Whether the type holds the error type, in its writing or through the
    /// structure of a record type or an alias it names; one read. A type that
    /// is identified by its declaration does not show what is in its contents.
    #[inline]
    #[must_use]
    pub fn has_error(&self, ty: Ty) -> bool {
        self.nodes[ty.index()].flags & HAS_ERROR != 0
    }

    /// Whether the type holds a type parameter; one read.
    #[inline]
    #[must_use]
    pub fn has_param(&self, ty: Ty) -> bool {
        self.nodes[ty.index()].flags & HAS_PARAM != 0
    }

    /// How many types are interned, identities included.
    #[must_use]
    pub fn len(&self) -> usize {
        self.nodes.len()
    }

    /// Whether the table is empty: never, for it starts with the constants.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.nodes.is_empty()
    }

    /// The expansion of a declared type, for reading.
    fn expansion(&self, ty: Ty, def: DefId, args: &[Ty], place: usize) -> Option<Ty> {
        let decl = self.decl(def);
        if args.is_empty() {
            return match decl.contents.as_ref()? {
                Contents::Enum(cases) => cases.get(place).map(|case| case.payload),
                _ => self.contents_root(def),
            };
        }
        let written = if self.nodes[ty.index()].tag == Tag::Declared {
            ty
        } else {
            let kind = TyKind::Declared(def, args);
            self.find(&kind, hash(&kind))?
        };
        if self.nodes[written.index()].flags & REFUSED != 0 {
            return Some(Ty::ERROR);
        }
        self.expansions.get(&written)?.get(place).copied()
    }

    /// The type behind the names of aliases. It may have aliases inside, and
    /// is one itself only where an alias of a record type reaches itself: that
    /// is known by its name, as a declared record type is. A declared type
    /// beyond [`INSTANCE_LIMIT`] is the error type.
    ///
    /// # Panics
    ///
    /// If the type was read out of the contents of a declaration that
    /// [`grows`](Types::grows), and [`expand`](Types::expand) was not called.
    #[must_use]
    pub fn resolve(&self, mut ty: Ty) -> Ty {
        while let TyKind::Declared(def, args) = self.kind(ty) {
            if self.nodes[ty.index()].flags & REFUSED != 0 {
                return Ty::ERROR;
            }
            let decl = self.decl(def);
            if decl.kind != DeclKind::Alias || !decl.settled || decl.recursive {
                break;
            }
            ty = match self.behind.get(&ty) {
                Some(behind) => behind.names,
                None => {
                    debug_assert!(!self.is_known(ty), "what is behind it was remembered");
                    self.expansion(ty, def, args, 0).expect(NOT_EXPANDED)
                }
            };
        }
        ty
    }

    /// Whether `null` is a value of the type. While an alias is not settled
    /// the answer for it is `false`; its identity is right all the same.
    #[must_use]
    pub fn is_nullable(&self, mut ty: Ty) -> bool {
        let has_null = |ty| matches!(self.kind(ty), TyKind::Nullable(_) | TyKind::Null);
        loop {
            if self.is_known(ty) {
                return has_null(self.identity[ty.index()]);
            }
            let TyKind::Declared(def, args) = self.kind(ty) else {
                return has_null(ty);
            };
            if self.nodes[ty.index()].flags & REFUSED != 0 {
                return false;
            }
            ty = match self.decl(def).null {
                Some(HasNull::Yes) => return true,
                Some(HasNull::Arg(n)) if (n as usize) < args.len() => args[n as usize],
                Some(HasNull::Arg(_) | HasNull::No) | None => return false,
            };
        }
    }

    /// The type without its `null`: what a test for `null` narrows to.
    #[must_use]
    pub fn without_null(&self, mut ty: Ty) -> Ty {
        while let TyKind::Nullable(part) = self.kind(self.resolve(ty)) {
            if let Some(behind) = self.behind.get(&ty) {
                return behind.some;
            }
            ty = part;
        }
        ty
    }

    /// The type without the conditions of its own: the base of §5.11, row 6.
    /// What is inside keeps its refinements. For a declared record type with
    /// invariants it is the type without them; any other type comes back as it
    /// is, an alias resolved.
    #[must_use]
    pub fn base(&self, ty: Ty) -> Ty {
        let mut ty = self.resolve(ty);
        while let TyKind::Refined(base, _) = self.kind(ty) {
            ty = self.resolve(base);
        }
        if let TyKind::Declared(def, args) = self.kind(ty)
            && let Some(Contents::Record(record)) = self.contents(def)
            && !record.invariants.is_empty()
        {
            if let TyKind::Refined(base, _) = self.kind(self.identity[ty.index()])
                && self.decl(def).recursive
            {
                return base;
            }
            return self.expansion(ty, def, args, 0).unwrap_or(ty);
        }
        ty
    }

    /// The conditions of a refinement, as the set that is its identity.
    ///
    /// # Panics
    ///
    /// As [`identity`](Types::identity).
    pub fn conditions(&self, ty: Ty) -> impl ExactSizeIterator<Item = &Condition> {
        let set = match self.kind(self.identity(ty).as_ty()) {
            TyKind::Refined(_, set) => set,
            _ => &[],
        };
        set.iter().map(|&c| self.condition(c))
    }

    /// The fields that can be read from a value of the type, in the order
    /// written or declared: of a record type, a row, an error, `Error` and
    /// `Fault`, through aliases and refinements. A row starts with `id`; an
    /// error ends with those of the three common fields that it does not
    /// declare. `None` for a type without fields.
    ///
    /// # Panics
    ///
    /// As [`resolve`](Types::resolve).
    #[must_use]
    pub fn fields(&self, ty: Ty) -> Option<&[Field]> {
        let mut ty = self.resolve(ty);
        while let TyKind::Refined(base, _) = self.kind(ty) {
            ty = self.resolve(base);
        }
        let ty = match self.kind(ty) {
            TyKind::Declared(def, args) | TyKind::Recursive(def, args) => {
                let decl = self.decl(def);
                match decl.kind {
                    DeclKind::Record | DeclKind::Alias => {
                        decl.contents.as_ref()?;
                        self.expansion(ty, def, args, 0).expect(NOT_EXPANDED)
                    }
                    DeclKind::Table | DeclKind::Error | DeclKind::Opaque => decl.value?,
                    DeclKind::Enum => return None,
                }
            }
            _ => ty,
        };
        match self.kind(ty) {
            TyKind::Record(fields) => Some(fields),
            _ => None,
        }
    }

    /// The fields that can be read from a value of an error, a table or a type
    /// of the library.
    pub(crate) fn value_fields(&self, def: DefId) -> Option<&[Field]> {
        self.fields(self.decl(def).value?)
    }

    /// The field of a type with this name.
    ///
    /// # Panics
    ///
    /// As [`resolve`](Types::resolve).
    #[must_use]
    pub fn field(&self, ty: Ty, name: Symbol) -> Option<&Field> {
        self.fields(ty)?.iter().find(|field| field.name == name)
    }

    /// The fields that a constructor of the type takes, in order: those of a
    /// record type, and the declared ones of an error.
    ///
    /// # Panics
    ///
    /// As [`resolve`](Types::resolve).
    #[must_use]
    pub fn constructor_fields(&self, ty: Ty) -> Option<&[Field]> {
        if let TyKind::Declared(def, _) = self.kind(self.base(ty))
            && let Some(contents) = self.contents(def)
        {
            match contents {
                Contents::Error(error) => return self.fields(error.fields),
                Contents::Table(_) | Contents::Opaque(_) => return None,
                Contents::Record(_) | Contents::Alias(_) | Contents::Enum(_) => {}
            }
        }
        self.fields(ty)
    }

    /// The cases of an enum, as declared, through aliases.
    #[must_use]
    pub fn cases(&self, ty: Ty) -> Option<&[CaseDecl]> {
        match self.kind(self.base(ty)) {
            TyKind::Declared(def, _) => match self.contents(def)? {
                Contents::Enum(cases) => Some(cases),
                _ => None,
            },
            _ => None,
        }
    }

    /// The payload fields of a case, with the type arguments put in. A case
    /// that has no payload has the empty list; a number that is no case of
    /// the type has `None`.
    ///
    /// # Panics
    ///
    /// As [`resolve`](Types::resolve).
    #[must_use]
    pub fn payload(&self, ty: Ty, case: u32) -> Option<&[Field]> {
        let ty = self.base(ty);
        let TyKind::Declared(def, args) = self.kind(ty) else {
            return None;
        };
        let cases = self.cases(ty)?;
        cases.get(case as usize)?;
        let payload = self
            .expansion(ty, def, args, case as usize)
            .expect(NOT_EXPANDED);
        self.fields(payload)
    }

    /// Whether the type is an enum whose cases are all without a payload.
    #[must_use]
    pub fn is_plain_enum(&self, ty: Ty) -> bool {
        self.cases(ty).is_some_and(|cases| {
            cases
                .iter()
                .all(|case| self.fields(case.payload).is_some_and(<[Field]>::is_empty))
        })
    }

    /// The table that a row type is of.
    #[must_use]
    pub fn row_table(&self, ty: Ty) -> Option<DefId> {
        match self.kind(self.resolve(ty)) {
            TyKind::Declared(def, _) if self.decl(def).kind == DeclKind::Table => Some(def),
            _ => None,
        }
    }

    /// The table that a to-one relation of `table` leads to.
    #[must_use]
    pub fn to_one(&self, table: DefId, relation: Symbol) -> Option<DefId> {
        match self.table(table)?.column(relation)?.kind {
            ColumnKind::ToOne { target, .. } => Some(target),
            ColumnKind::Stored => None,
        }
    }

    /// The bytes allocated for types, over capacity. Names, definitions with
    /// their contents, and the labels of sites are not in it: they are there
    /// once for each declaration, whatever is interned.
    #[must_use]
    pub fn heap_bytes(&self) -> usize {
        fn entries<K, V>(map: &FxHashMap<K, V>) -> usize {
            // A bucket and its control byte; at most 7 of 8 buckets are used.
            map.capacity() * 8 / 7 * (size_of::<(K, V)>() + 1)
        }
        self.nodes.capacity() * size_of::<Node>()
            + self.identity.capacity() * size_of::<Ty>()
            + self.fields.capacity() * size_of::<Field>()
            + self.lists.heap_bytes()
            + self.cond_lists.heap_bytes()
            + self.slots.capacity() * size_of::<u32>()
            + self.params.capacity() * size_of::<TypeParam>()
            + entries(&self.param_ids)
            + self.conditions.capacity() * size_of::<Condition>()
            + entries(&self.condition_ids)
            + self.uses.capacity() * size_of::<(SiteId, u32)>()
            + entries(&self.use_ids)
            + self
                .use_ids
                .keys()
                .map(|(_, args)| size_of_val::<[Ty]>(args))
                .sum::<usize>()
            + entries(&self.expansions)
            + self
                .expansions
                .values()
                .map(|e| size_of_val::<[Ty]>(e))
                .sum::<usize>()
            + entries(&self.behind)
            + (self.pending.capacity() + self.waiting.capacity()) * size_of::<Ty>()
    }

    /// Takes over from a copy that types were beyond the limit there: what
    /// was made with them holds the error type.
    pub(super) const fn share_limit(&mut self, copy: &Types) {
        self.is_over_limit |= copy.is_over_limit;
    }

    // ── Rebuilding with other ids ──────────────────────────────────────────

    /// The parts of a type by value, so that the table can be changed.
    pub(super) fn owned(&self, ty: Ty) -> Owned {
        match self.kind(ty) {
            TyKind::Record(fields) => Owned::Record(
                fields
                    .iter()
                    .map(|field| {
                        let default = match field.presence() {
                            Presence::Default(default) => Some(self.owned_use(default)),
                            Presence::Required | Presence::Optional => None,
                        };
                        (*field, default)
                    })
                    .collect(),
            ),
            TyKind::Function(params, result) => Owned::Function(params.into(), result),
            TyKind::Refined(base, conditions) => Owned::Refined(
                base,
                conditions
                    .iter()
                    .map(|&c| {
                        let condition = *self.condition(c);
                        let line = match condition {
                            Condition::Invariant(line) => Some(self.owned_use(line)),
                            _ => None,
                        };
                        let pattern = match condition {
                            Condition::Pattern(pattern) => Some(pattern),
                            _ => None,
                        };
                        (condition, line, pattern)
                    })
                    .collect(),
            ),
            TyKind::Declared(def, args) => Owned::Declared(def, args.into()),
            TyKind::Recursive(def, args) => Owned::Recursive(def, args.into()),
            TyKind::Id(part) => Owned::One(TyKind::Id, part),
            TyKind::List(part) => Owned::One(TyKind::List, part),
            TyKind::Stream(part) => Owned::One(TyKind::Stream, part),
            TyKind::Query(part) => Owned::One(TyKind::Query, part),
            TyKind::Nullable(part) => Owned::Nullable(part),
            TyKind::Map(key, value) => Owned::Map(key, value),
            TyKind::Param(param) => Owned::Param(param),
            TyKind::Scalar(_)
            | TyKind::Void
            | TyKind::Never
            | TyKind::Null
            | TyKind::Error
            | TyKind::Placeholder => Owned::Constant(ty),
        }
    }

    fn owned_use(&self, id: SiteUse) -> OwnedUse {
        let (site, args) = self.used_site(id);
        (site, args.into())
    }

    fn rebuild_use(&mut self, (site, args): &OwnedUse, map: &mut dyn MapIds) -> SiteUse {
        let args: SmallVec<[Ty; 4]> = args.iter().map(|&a| map.ty(a)).collect();
        self.site_use(map.site(*site), &args)
    }

    /// Interns a type like `owned`, with its ids mapped, without giving it an
    /// identity.
    pub(super) fn rebuild(&mut self, owned: Owned, map: &mut dyn MapIds) -> Ty {
        match owned {
            Owned::Constant(ty) => ty,
            Owned::One(make, part) => self.intern_raw(make(map.ty(part))),
            Owned::Map(key, value) => {
                let (key, value) = (map.ty(key), map.ty(value));
                self.intern_raw(TyKind::Map(key, value))
            }
            Owned::Nullable(part) => {
                let part = map.ty(part);
                if self.is_nullable(part) {
                    part
                } else {
                    self.intern_raw(TyKind::Nullable(part))
                }
            }
            Owned::Record(fields) => {
                let fields: SmallVec<[Field; 8]> = fields
                    .iter()
                    .map(|(field, default)| {
                        let presence = match default {
                            Some(default) => Presence::Default(self.rebuild_use(default, map)),
                            None => field.presence(),
                        };
                        Field::new(map.name(field.name), map.ty(field.ty), presence)
                    })
                    .collect();
                self.intern_raw(TyKind::Record(&fields))
            }
            Owned::Function(params, result) => {
                let params: SmallVec<[Ty; 8]> = params.iter().map(|&p| map.ty(p)).collect();
                let result = map.ty(result);
                self.intern_raw(TyKind::Function(&params, result))
            }
            Owned::Refined(base, conditions) => {
                let conditions: SmallVec<[Cond; 4]> = conditions
                    .iter()
                    .map(|(condition, line, pattern)| {
                        let condition = match (line, pattern) {
                            (Some(line), _) => Condition::Invariant(self.rebuild_use(line, map)),
                            (_, Some(pattern)) => Condition::Pattern(map.name(*pattern)),
                            (None, None) => *condition,
                        };
                        self.condition_id(condition)
                    })
                    .collect();
                let base = map.ty(base);
                self.intern_raw(TyKind::Refined(base, &conditions))
            }
            Owned::Declared(def, args) => {
                let args: SmallVec<[Ty; 4]> = args.iter().map(|&a| map.ty(a)).collect();
                self.intern_raw(TyKind::Declared(map.def(def), &args))
            }
            Owned::Recursive(def, args) => {
                let args: SmallVec<[Ty; 4]> = args.iter().map(|&a| map.ty(a)).collect();
                self.intern_raw(TyKind::Recursive(map.def(def), &args))
            }
            Owned::Param(param) => {
                let owner = match param.owner {
                    super::ParamOwner::Def(def) => super::ParamOwner::Def(map.def(def)),
                    super::ParamOwner::Entry(entry) => super::ParamOwner::Entry(entry.map_ids(map)),
                };
                let param = TypeParam {
                    owner,
                    index: param.index,
                    name: map.name(param.name),
                };
                self.intern_raw(TyKind::Param(param))
            }
        }
    }

    /// Gives a type that was rebuilt its identity.
    pub(super) fn identify(&mut self, ty: Ty) {
        if !self.is_known(ty) && !self.complete(ty) {
            self.pending.push(ty);
        }
    }
}

type OwnedUse = (SiteId, SmallVec<[Ty; 4]>);

/// A condition with the site of an invariant and the name of a pattern.
type OwnedCondition = (Condition, Option<OwnedUse>, Option<Symbol>);

pub(super) enum Owned {
    Constant(Ty),
    One(fn(Ty) -> TyKind<'static>, Ty),
    Map(Ty, Ty),
    Nullable(Ty),
    Record(SmallVec<[(Field, Option<OwnedUse>); 4]>),
    Function(SmallVec<[Ty; 8]>, Ty),
    Refined(Ty, SmallVec<[OwnedCondition; 2]>),
    Declared(DefId, SmallVec<[Ty; 4]>),
    Recursive(DefId, SmallVec<[Ty; 4]>),
    Param(TypeParam),
}

impl Owned {
    /// Calls `f` with every name the type itself is written with.
    pub(super) fn each_name(&self, f: &mut dyn FnMut(Symbol)) {
        match self {
            Owned::Record(fields) => fields.iter().for_each(|(field, _)| f(field.name)),
            Owned::Refined(_, conditions) => {
                conditions
                    .iter()
                    .filter_map(|(_, _, pattern)| *pattern)
                    .for_each(f);
            }
            Owned::Param(param) => {
                f(param.name);
                if let super::ParamOwner::Entry(entry) = param.owner {
                    entry.each_name(f);
                }
            }
            Owned::Constant(_)
            | Owned::One(..)
            | Owned::Map(..)
            | Owned::Nullable(_)
            | Owned::Function(..)
            | Owned::Declared(..)
            | Owned::Recursive(..) => {}
        }
    }
}

/// The mapper of a substitution: parts are looked up, nothing else changes.
struct Replaced<'a>(&'a FxHashMap<Ty, Ty>);

impl MapIds for Replaced<'_> {
    fn ty(&mut self, ty: Ty) -> Ty {
        self.0[&ty]
    }
}

fn hash(kind: &TyKind<'_>) -> u64 {
    let mut hasher = FxHasher::default();
    kind.hash(&mut hasher);
    hasher.finish()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The average and the greatest number of slots read to find a type.
    fn probes(types: &Types) -> (f64, usize) {
        let mask = types.slots.len() - 1;
        let (mut sum, mut most) = (0, 0);
        for n in 0..types.nodes.len() {
            let start = hash(&types.kind(Ty::new(n)));
            #[expect(clippy::cast_possible_truncation, reason = "as in `find`")]
            let mut slot = start as usize & mask;
            let mut reads = 1;
            while types.slots[slot] as usize != n + 1 {
                slot = (slot + 1) & mask;
                reads += 1;
            }
            sum += reads;
            most = most.max(reads);
        }
        (sum as f64 / types.nodes.len() as f64, most)
    }

    #[test]
    fn probes_do_not_grow() {
        for count in [1_000, 100_000] {
            let mut types = Types::new();
            let names: Vec<Symbol> = (0..1_000).map(|n| types.name(&format!("f{n}"))).collect();
            for n in 0..count {
                let list = types.list(if n % 2 == 0 { Ty::INT } else { Ty::STR });
                types.record(&[
                    Field::required(names[n % 1_000], list),
                    Field::optional(names[n / 1_000], Ty::BOOL),
                ]);
            }
            let (average, most) = probes(&types);
            assert!(
                average < 3.0 && most < 200,
                "{count} types: {average} on average, {most}"
            );
        }
    }
}
