//! The one verifier: everything that the constructors leave to the caller.

use super::body::{Body, BodyKind, BodyOwner};
use super::decl::{
    Def, DefKind, GroupMember, HeaderRef, Implementation, LibraryEntry, Mention, Parent, Site,
    SiteKind, Target, UseDecl, UseModule, Visibility,
};
use super::node::{ArgParam, ArgValue, Call, Callee, Conversion, Expr, ExprKind, NameRef};
use super::program::Program;
use super::tree::{self, TreeError};
use super::typed::Fate;
use super::walk::Node;
use super::{BodyId, ContextRef};
use crate::ty::{
    Contents, DeclKind, DefId, EntryRef, Field, Id, LibraryPart, MapIds, ParamDefault, ParamForm,
    ParamOwner, Presence, Signature, SiteId, Ty, TyKind, Types,
};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::Symbol;
use std::borrow::Cow;
use std::cmp::Ordering;
use std::fmt;

/// A node of a body of the program.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NodeAt {
    /// The body.
    pub body: BodyId,
    /// The node in it.
    pub node: Node,
}

/// An id that belongs to no part of the program it was found in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ForeignId {
    /// Of a definition.
    Def(DefId),
    /// Of a site.
    Site(SiteId),
    /// Of a type.
    Type(Ty),
    /// Of a name.
    Name(Symbol),
    /// Of a module.
    Module(super::ModuleId),
}

/// Why a program is malformed. No program source leads to one of these: they
/// are mistakes of whoever builds the program, by hand or in a later pass.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum HirError {
    /// The type table has more or fewer definitions than the program: they
    /// are added with [`ProgramBuilder::def`](super::ProgramBuilder::def)
    /// alone, which adds to both. Nothing else is looked at then.
    DefCount {
        /// Those of the program.
        defs: usize,
        /// Those of the type table.
        in_types: usize,
    },
    /// The nodes of a body are no tree, or its locals are not declared once.
    Tree {
        /// The body.
        body: BodyId,
        /// What is wrong.
        error: TreeError,
    },
    /// A body names an id that the program does not have.
    ForeignInBody {
        /// The body.
        body: BodyId,
        /// The id.
        id: ForeignId,
    },
    /// The header of a definition names an id that the program does not have.
    ForeignInHeader {
        /// The definition.
        def: DefId,
        /// The id.
        id: ForeignId,
    },
    /// A site names an id that the program does not have.
    ForeignInSite {
        /// The site.
        site: SiteId,
        /// The id.
        id: ForeignId,
    },
    /// What is known of a library entry names an id that the program does not
    /// have.
    ForeignInEntry {
        /// The entry.
        entry: EntryRef,
        /// The id.
        id: ForeignId,
    },
    /// Nothing was said about what a definition declares.
    KindMissing(DefId),
    /// A declared type has no contents, or they are not settled.
    ContentsMissing(DefId),
    /// A definition of a type is declared as another kind of type, or not at
    /// all, in the type table.
    KindDiffers(DefId),
    /// A header does not say what it has to agree with: its parts and the
    /// contents of the type that it declares differ, or a client function has
    /// not one origin for each parameter.
    HeaderDiffers(DefId),
    /// A name in a header stands for something that cannot be there: an event
    /// that is no `type` and no `enum`, a handler that is no function, an
    /// import from another module or of some of the functions with its name, or
    /// a name in a written type that is no type or no field.
    WrongName(DefId),
    /// A mention in a body names no type, no field of its type or no client.
    WrongMention(BodyId),
    /// A `use` names a library entry that the program says nothing about.
    UnknownImport {
        /// The `use`.
        def: DefId,
        /// The entry.
        entry: EntryRef,
    },
    /// The function that a `prelude` entry runs is none, or has other
    /// parameters.
    WrongFunction(EntryRef),
    /// A definition is numbered before one that stands before it in the
    /// source.
    DefOrder {
        /// The definition with the lower number.
        first: DefId,
        /// The one after it.
        second: DefId,
    },
    /// A site is numbered before one that stands before it.
    SiteOrder {
        /// The site with the lower number.
        first: SiteId,
        /// The one after it.
        second: SiteId,
    },
    /// The files of a module, or the modules of a package, are not in their
    /// order.
    ModuleOrder(super::ModuleId),
    /// A definition stands in one that cannot have it.
    WrongParent(DefId),
    /// A site is named by a header that it does not belong to, or as another
    /// kind of expression.
    WrongSite {
        /// The definition with the header.
        def: DefId,
        /// The site.
        site: SiteId,
    },
    /// A body is of another kind than its owner asks for, or its owner has
    /// none.
    WrongOwner(BodyId),
    /// The body of a guard is not a block with one `require` in it.
    WrongGuard(BodyId),
    /// Two bodies have one owner and the same type arguments.
    BodyTwice(BodyId),
    /// Something has no body that needs one: what is declared without type
    /// parameters, or an instance that a body calls, names or evaluates as a
    /// default.
    BodyMissing {
        /// Whose body it would be.
        owner: BodyOwner,
        /// Its type arguments.
        type_args: Vec<Ty>,
    },
    /// The parameters or the result of a body are not those that its owner
    /// declares.
    BodyDiffers(BodyId),
    /// A body has more or fewer type arguments than its owner has parameters.
    BodyArguments(BodyId),
    /// A definition of the wrong kind is named, such as a table as a callee.
    WrongDef {
        /// Where.
        at: NodeAt,
        /// The definition.
        def: DefId,
    },
    /// A library entry that the program says nothing about.
    UnknownEntry {
        /// Where; `None` for one that owns a body.
        at: Option<NodeAt>,
        /// The entry.
        entry: EntryRef,
    },
    /// A callee has more or fewer type arguments than it has parameters.
    TypeArguments(NodeAt),
    /// An argument of a callee with named parameters has no parameter, or not
    /// one that takes such an argument.
    ArgumentWithoutParameter {
        /// The call.
        at: NodeAt,
        /// The argument's place among those written.
        arg: u32,
    },
    /// Two arguments have the same parameter.
    ArgumentTwice {
        /// The call.
        at: NodeAt,
        /// The parameter's place.
        param: u32,
    },
    /// A parameter has neither an argument nor a default.
    ParameterMissing {
        /// The call.
        at: NodeAt,
        /// The parameter's place.
        param: u32,
    },
    /// A default runs that does not exist, or although there is an argument,
    /// or out of order.
    WrongDefault {
        /// The call or literal.
        at: NodeAt,
        /// The parameter's or field's place.
        param: u32,
    },
    /// A call of a library entry lacks the member type of a choice, or has one
    /// that the parameter does not offer.
    WrongChoice {
        /// The call.
        at: NodeAt,
        /// The parameter's place.
        param: u32,
    },
    /// An updating call is not one of an entry of form 6, or such an entry is
    /// called without a place.
    WrongUpdate(NodeAt),
    /// A place starts at a local that cannot be assigned.
    NotAVariable(NodeAt),
    /// A case, field or relation that the type does not have.
    UnknownMember(NodeAt),
    /// A block ends with an expression that is kept as a statement and not as
    /// the block's value.
    ValueMissed(NodeAt),
    /// A node has a type that does not follow from what it is, or that does
    /// not fit where the node stands: a value that something takes has the
    /// type asked for or `never`, for anything else needs a conversion. The
    /// documentation of [`hir`](super#errors) lists what is checked.
    WrongType {
        /// The node.
        at: NodeAt,
        /// The type it has.
        ty: Ty,
    },
}

impl fmt::Display for HirError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            HirError::Tree { body, error } => write!(f, "{body:?}: {error}"),
            other => write!(f, "malformed program: {other:?}"),
        }
    }
}

impl std::error::Error for HirError {}

/// Finds ids that the program lacks by walking as if to map them.
struct Foreign<'p> {
    program: &'p Program,
    found: Option<ForeignId>,
}

impl<'p> Foreign<'p> {
    fn new(program: &'p Program) -> Foreign<'p> {
        Foreign {
            program,
            found: None,
        }
    }

    fn check(&mut self, known: bool, id: ForeignId) {
        if !known {
            self.found.get_or_insert(id);
        }
    }
}

impl MapIds for Foreign<'_> {
    fn ty(&mut self, ty: Ty) -> Ty {
        self.check(ty.index() < self.program.types.len(), ForeignId::Type(ty));
        ty
    }

    fn def(&mut self, def: DefId) -> DefId {
        self.check(def.index() < self.program.defs.len(), ForeignId::Def(def));
        def
    }

    fn site(&mut self, site: SiteId) -> SiteId {
        self.check(
            site.index() < self.program.sites.len(),
            ForeignId::Site(site),
        );
        site
    }

    fn name(&mut self, name: Symbol) -> Symbol {
        self.check(
            name.index() < self.program.types.names().len(),
            ForeignId::Name(name),
        );
        name
    }
}

pub(super) fn program(program: &Program) -> Result<(), Vec<HirError>> {
    let (defs, in_types) = (program.defs.len(), program.types.def_count());
    if defs != in_types {
        // A type may then name a definition that the program lacks.
        return Err(vec![HirError::DefCount { defs, in_types }]);
    }
    let mut errors = Vec::new();
    headers(program, &mut errors);
    // What follows reads what the headers name.
    if errors.is_empty() {
        let mut scratch = None;
        let mut whole = true;
        for (id, body) in program.bodies.iter() {
            if let Err(error) = tree::check(body) {
                errors.push(HirError::Tree { body: id, error });
                whole = false;
                continue;
            }
            let mut foreign = Foreign::new(program);
            body.clone().map_ids(&mut foreign);
            if let Some(found) = foreign.found {
                errors.push(HirError::ForeignInBody {
                    body: id,
                    id: found,
                });
                whole = false;
                continue;
            }
            owner(program, id, body, &mut errors);
            if !body.mentions.iter().all(|it| is_named(program, it)) {
                errors.push(HirError::WrongMention(id));
            }
            let types = &program.types;
            let (errors, scratch) = (&mut errors, &mut scratch);
            Nodes {
                program,
                types,
                id,
                body,
                errors,
                scratch,
                fates: vec![Fate::Used; body.exprs.len()],
                responds: false,
                yielded: false,
            }
            .check();
        }
        // It reads every id in the bodies.
        if whole {
            missing(program, &mut errors);
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

// ── Headers ────────────────────────────────────────────────────────────────

fn headers(program: &Program, errors: &mut Vec<HirError>) {
    for (id, module) in program.modules.iter() {
        let sorted = module
            .files
            .windows(2)
            .all(|pair| pair[0].name < pair[1].name);
        let after =
            |other: &super::ModuleId| *other < id && program.modules[*other].path >= module.path;
        let package = program.packages.get(module.package);
        if !sorted || package.is_none_or(|p| p.modules.iter().any(after)) {
            errors.push(HirError::ModuleOrder(id));
        }
    }
    let ids: Vec<DefId> = program.defs.ids().collect();
    for pair in ids.windows(2) {
        if program
            .source_order(pair[0], pair[1])
            .is_some_and(|order| order != Ordering::Less)
        {
            errors.push(HirError::DefOrder {
                first: pair[0],
                second: pair[1],
            });
        }
    }
    let sites: Vec<(SiteId, &Site)> = program.sites.iter().collect();
    for pair in sites.windows(2) {
        let place = |site: &Site| (site.owner, site.span.range.start());
        if place(pair[0].1) > place(pair[1].1) {
            errors.push(HirError::SiteOrder {
                first: pair[0].0,
                second: pair[1].0,
            });
        }
    }
    for (id, site) in program.sites.iter() {
        let (mut foreign, mut site) = (Foreign::new(program), *site);
        site.map_ids(&mut foreign);
        if let Some(found) = foreign.found {
            errors.push(HirError::ForeignInSite {
                site: id,
                id: found,
            });
        }
    }
    let functions = public_functions(program);
    for (id, def) in program.defs.iter() {
        let right_parent = match def.parent {
            Parent::Library(_) => true,
            // Whether there is such a module is asked in `header`.
            Parent::Module(_) => !matches!(def.kind, DefKind::ClientFn(_) | DefKind::Opaque(_)),
            Parent::Def(parent) => match program.defs.get(parent).map(|d| &d.kind) {
                Some(DefKind::Group(group)) => {
                    parent < id
                        && matches!(def.kind, DefKind::Route(_) | DefKind::Group(_))
                        && group.members.contains(&GroupMember::Def(id))
                }
                Some(DefKind::Client(client)) => {
                    parent < id
                        && matches!(def.kind, DefKind::ClientFn(_))
                        && client.functions.contains(&id)
                }
                _ => false,
            },
        };
        if !right_parent {
            errors.push(HirError::WrongParent(id));
        }
        header(program, id, &functions, errors);
    }
    library(program, errors);
}

/// The `pub` functions of every module by their names, in the order of their
/// ids.
type Functions = FxHashMap<(super::ModuleId, Symbol), Vec<DefId>>;

fn public_functions(program: &Program) -> Functions {
    let mut functions = Functions::default();
    for (id, def) in program.defs.iter() {
        if let (Parent::Module(module), Some(name), DefKind::Function(_), Visibility::Public) =
            (def.parent, def.name, &def.kind, def.visibility)
        {
            functions.entry((module, name.symbol)).or_default().push(id);
        }
    }
    functions
}

fn header(program: &Program, def: DefId, functions: &Functions, errors: &mut Vec<HirError>) {
    let header = &program.defs[def];
    if let Some(id) = foreign_in(program, header) {
        errors.push(HirError::ForeignInHeader { def, id });
        return;
    }
    let mut sites: Vec<(SiteId, SiteKind)> = Vec::new();
    for option in header.kind.options() {
        sites.push((option.site, SiteKind::Option(option.name.symbol)));
    }
    if let Some(signature) = header.kind.signature() {
        for (n, param) in (0..).zip(&signature.params) {
            if let ParamDefault::Site(site) = param.default {
                sites.push((site, SiteKind::ParamDefault(n)));
            }
        }
    }
    let mut holds = true;
    let mut parts = None;
    let declared: &[DeclKind] = match &header.kind {
        DefKind::Use(decl) => {
            imports(program, def, decl, functions, errors);
            &[]
        }
        DefKind::Route(route) => {
            for (n, param) in (0..).zip(&route.params) {
                sites.extend(param.scope.map(|site| (site, SiteKind::Scope(n))));
                sites.extend(param.default.map(|site| (site, SiteKind::ParamDefault(n))));
            }
            holds = route.handler.is_none_or(|item| is_function(program, item));
            &[]
        }
        DefKind::Group(group) => {
            sites.extend(group.members.iter().filter_map(|member| match member {
                GroupMember::Def(_) => None,
                GroupMember::Guard(site) => Some((*site, SiteKind::Guard)),
            }));
            &[]
        }
        DefKind::On(on) => {
            // An event is known by the declaration of its type (§22.4(1)).
            holds = match on.event.target {
                Target::Def(event) => matches!(
                    program.types.decl_kind(event),
                    Some(DeclKind::Record | DeclKind::Alias | DeclKind::Enum)
                ),
                Target::Entry(_) => false,
                Target::Error => true,
            } && on.handler.is_none_or(|item| is_function(program, item));
            &[]
        }
        DefKind::ClientFn(function) => {
            if function.origins.len() != function.signature.params.len() {
                errors.push(HirError::HeaderDiffers(def));
            }
            &[]
        }
        DefKind::Type(decl) => {
            parts = Some(&decl.parts);
            &[DeclKind::Record, DeclKind::Alias]
        }
        DefKind::Enum(decl) => {
            parts = Some(&decl.parts);
            &[DeclKind::Enum]
        }
        DefKind::Error(decl) => {
            parts = Some(&decl.parts);
            &[DeclKind::Error]
        }
        DefKind::Table(decl) => {
            parts = Some(&decl.parts);
            &[DeclKind::Table]
        }
        DefKind::Opaque(decl) => {
            parts = Some(&decl.parts);
            &[DeclKind::Opaque]
        }
        DefKind::Let(_)
        | DefKind::Context(_)
        | DefKind::Function(_)
        | DefKind::Job(_)
        | DefKind::Client(_)
        | DefKind::Test(_) => &[],
    };
    if !holds || !header.mentions.iter().all(|it| is_named(program, it)) {
        errors.push(HirError::WrongName(def));
    }
    match (program.types.decl_kind(def), parts) {
        (None, None) => {}
        (Some(kind), Some(parts)) if declared.contains(&kind) => {
            let contents = program.types.contents(def);
            let Some(contents) = contents.filter(|_| program.types.is_settled()) else {
                errors.push(HirError::ContentsMissing(def));
                return;
            };
            let mut own = contents.clone();
            let mut foreign = Foreign::new(program);
            super::map::contents(&mut own, &mut foreign);
            if let Some(id) = foreign.found {
                errors.push(HirError::ForeignInHeader { def, id });
                return;
            }
            contents_sites(program, def, contents, &mut sites);
            if !super::parts::agree(&program.types, def, parts, contents) {
                errors.push(HirError::HeaderDiffers(def));
            }
        }
        _ => errors.push(HirError::KindDiffers(def)),
    }
    for (site, kind) in sites {
        let found = &program.sites[site];
        if found.owner != def || found.kind != kind {
            errors.push(HirError::WrongSite { def, site });
        }
    }
}

/// Whether a mention is of a type, a field or a client that there is.
fn is_named(program: &Program, name: &Mention) -> bool {
    let types = &program.types;
    match *name {
        Mention::Type(ty) => matches!(types.kind(ty.ty), TyKind::Declared(..) | TyKind::Param(_)),
        Mention::Field { of, name } => is_member(types, of, name.symbol),
        Mention::Client { def, .. } => matches!(program.defs[def].kind, DefKind::Client(_)),
    }
}

/// An id in a header that the program does not have.
fn foreign_in(program: &Program, header: &Def) -> Option<ForeignId> {
    let mut foreign = Foreign::new(program);
    let mut module = None;
    header.clone().map_ids(&mut foreign, &mut |id| {
        if id.index() >= program.modules.len() {
            module.get_or_insert(ForeignId::Module(id));
        }
        id
    });
    foreign.found.or(module)
}

fn is_function(program: &Program, item: HeaderRef) -> bool {
    match item.target {
        Target::Def(def) => matches!(program.defs[def].kind, DefKind::Function(_)),
        Target::Entry(_) => false,
        Target::Error => true,
    }
}

/// Whether a type has a field or a relation with this name.
pub(super) fn is_member(types: &Types, ty: Ty, name: Symbol) -> bool {
    let ty = types.without_null(ty);
    let table = types.row_table(ty).and_then(|def| types.table(def));
    types.has_error(ty)
        || types.field(ty, name).is_some()
        || table.is_some_and(|table| table.column(name).is_some() || table.to_many(name).is_some())
}

/// The names of a `use` are declared in the module that its path leads to. If
/// that is one of the program's own, a name stands for all functions called so
/// that every module can see, each of them once, in the order of their ids
/// (§4.6(4)).
/// The entry of one from the library is known to the program, in whichever
/// overload.
fn imports(
    program: &Program,
    def: DefId,
    decl: &UseDecl,
    functions: &Functions,
    errors: &mut Vec<HirError>,
) {
    // The root of the library has the names of the prelude (§4.5(3)).
    let is_of = |part: LibraryPart, path: Symbol| match part {
        LibraryPart::Prelude(_) => program.types.text(path) == "std",
        LibraryPart::Module(own) => own == path,
    };
    let names = decl.names.as_deref().unwrap_or_default();
    let mut holds = names.chunk_by(|a, b| a.name == b.name).all(|one| {
        let is_listed = |def: &DefId| one.iter().any(|name| name.target == Target::Def(*def));
        one.is_sorted_by(|a, b| match (a.target, b.target) {
            (Target::Def(a), Target::Def(b)) => a < b,
            _ => false,
        }) && one.iter().all(|name| {
            let all = match (name.target, decl.module) {
                (Target::Def(used), UseModule::Module(module)) => {
                    let used = &program.defs[used];
                    let is_function = matches!(used.kind, DefKind::Function(_));
                    let own = used.name.filter(|_| is_function);
                    own.and_then(|own| functions.get(&(module, own.symbol)))
                }
                _ => None,
            };
            all.is_none_or(|all| all.iter().all(is_listed))
        })
    });
    for name in names {
        match (name.target, decl.module) {
            (Target::Error, _) => {}
            (Target::Def(used), UseModule::Module(module)) => {
                holds &= program.defs[used].parent == Parent::Module(module);
            }
            (Target::Def(used), UseModule::Library(path)) => {
                holds &= matches!(program.defs[used].parent, Parent::Library(part)
                    if is_of(part, path));
            }
            (Target::Entry(entry), UseModule::Library(path)) => {
                holds &= is_of(entry.part, path);
                let is_it = |(known, _): &(EntryRef, LibraryEntry)| {
                    (known.part, known.name) == (entry.part, entry.name)
                };
                if !program.library.iter().any(is_it) {
                    errors.push(HirError::UnknownImport { def, entry });
                }
            }
            (Target::Entry(_), UseModule::Module(_))
            | (Target::Def(_) | Target::Entry(_), UseModule::Error) => holds = false,
        }
    }
    if !holds {
        errors.push(HirError::WrongName(def));
    }
}

/// What the program knows of the library: its ids, and that a `prelude` entry
/// has a function with the parameters of the entry.
fn library(program: &Program, errors: &mut Vec<HirError>) {
    for (entry, known) in &program.library {
        let mut foreign = Foreign::new(program);
        let _ = entry.map_ids(&mut foreign);
        known.clone().map_ids(&mut foreign);
        if let Some(id) = foreign.found {
            let entry = *entry;
            errors.push(HirError::ForeignInEntry { entry, id });
            continue;
        }
        let Implementation::Prelude {
            function: Some(def),
        } = known.implementation
        else {
            continue;
        };
        let holds = match &program.defs[def].kind {
            DefKind::Function(function) => {
                function.signature.params.len() == known.signature.params.len()
            }
            _ => false,
        };
        if !holds {
            errors.push(HirError::WrongFunction(*entry));
        }
    }
}

/// The sites in the contents of a declared type.
fn contents_sites(
    program: &Program,
    def: DefId,
    contents: &Contents,
    sites: &mut Vec<(SiteId, SiteKind)>,
) {
    let types = &program.types;
    // A field that a spread brings in keeps the site of the type it is from.
    let mut own = |case: Option<u32>, ty: Ty| {
        for field in types.fields(ty).unwrap_or_default() {
            if let Presence::Default(default) = field.presence() {
                let site = types.used_site(default).0;
                if program.sites.get(site).is_some_and(|s| s.owner == def) {
                    let field = field.name;
                    sites.push((site, SiteKind::FieldDefault { case, field }));
                }
            }
        }
    };
    let invariants = match contents {
        Contents::Record(record) => {
            own(None, record.fields);
            &record.invariants[..]
        }
        Contents::Alias(ty) => {
            if let TyKind::Record(_) = types.kind(*ty) {
                own(None, *ty);
            }
            &[]
        }
        Contents::Enum(cases) => {
            for (n, case) in (0..).zip(cases) {
                own(Some(n), case.payload);
            }
            &[]
        }
        Contents::Error(error) => {
            own(None, error.fields);
            &[]
        }
        Contents::Table(table) => {
            for column in &table.columns {
                let (case, field) = (None, column.name);
                sites.extend(
                    column
                        .default
                        .map(|s| (s, SiteKind::FieldDefault { case, field })),
                );
            }
            sites.extend(
                table
                    .policies
                    .iter()
                    .map(|p| (p.site, SiteKind::Policy(p.action))),
            );
            &table.invariants[..]
        }
        Contents::Opaque(_) => &[],
    };
    sites.extend(
        invariants
            .iter()
            .map(|line| (line.site, SiteKind::Invariant)),
    );
}

/// Finds the owners without a body: what is declared without type parameters,
/// and each combination of type arguments that a body calls for.
fn missing(program: &Program, errors: &mut Vec<HirError>) {
    let mut needed: Vec<(BodyOwner, Cow<'_, [Ty]>)> = Vec::new();
    let is_generic = |def: DefId| {
        let params = program.defs[def].kind.signature().map(|s| &s.type_params);
        let own = params.is_some_and(|params| !params.is_empty());
        let declared = program.types.decl_kind(def).is_some();
        own || declared && !program.types.decl_params(def).is_empty()
    };
    for (id, def) in program.defs.iter() {
        if def.kind.body_kind().is_some() && !is_generic(id) {
            needed.push((BodyOwner::Def(id), Cow::default()));
        }
    }
    for (id, site) in program.sites.iter() {
        if !is_generic(site.owner) {
            needed.push((BodyOwner::Site(id), Cow::default()));
        }
    }
    for (_, body) in program.bodies.iter() {
        for expr in body.exprs.iter().map(|(_, expr)| expr) {
            needed_by(program, expr, &mut needed);
        }
    }
    let mut seen = FxHashSet::default();
    for (owner, args) in needed {
        // A default may have one body for all type arguments.
        let is_default = match owner {
            BodyOwner::Def(_) => false,
            BodyOwner::Site(site) => program.sites[site].kind.body_kind() == BodyKind::Default,
            BodyOwner::EntryDefault { .. } => true,
        };
        let found = program.body_of(owner, &args).is_some()
            || is_default && program.body_of(owner, &[]).is_some()
            || args.iter().any(|&ty| program.types.has_error(ty));
        if !found && seen.insert((owner, args.clone())) {
            errors.push(HirError::BodyMissing {
                owner,
                type_args: args.into_owned(),
            });
        }
    }
}

/// The bodies that run when an expression is evaluated, of what has type
/// parameters.
fn needed_by<'p>(
    program: &'p Program,
    expr: &'p Expr,
    needed: &mut Vec<(BodyOwner, Cow<'p, [Ty]>)>,
) {
    let types = &program.types;
    // The function of a `prelude` entry, whose bodies are in the program.
    // Each member chosen is one more of its type arguments.
    let of_entry = |entry: EntryRef, args: &'p [Ty], choices: &[(u32, Ty)]| {
        let Implementation::Prelude { function } = program.entry(entry)?.implementation else {
            return None;
        };
        let mut args = Cow::Borrowed(args);
        if !choices.is_empty() {
            args.to_mut().extend(choices.iter().map(|&(_, ty)| ty));
        }
        Some((BodyOwner::Def(function?), args))
    };
    let of_fields = |fields: Option<&'p [Field]>, defaults: &[u32]| {
        let fields = defaults.iter().filter_map(|&n| fields?.get(n as usize));
        let sites = fields.filter_map(|field| match field.presence() {
            Presence::Default(default) => Some(types.used_site(default)),
            _ => None,
        });
        let owners = sites.map(|(site, args)| (BodyOwner::Site(site), Cow::Borrowed(args)));
        owners.collect::<Vec<_>>()
    };
    let of_params = |signature: Option<&'p Signature>, defaults: &[u32], args: &'p [Ty]| {
        let params = defaults
            .iter()
            .filter_map(|&n| signature?.params.get(n as usize));
        let sites = params.filter_map(|param| match param.default {
            ParamDefault::Site(site) => Some((BodyOwner::Site(site), Cow::Borrowed(args))),
            _ => None,
        });
        sites.collect::<Vec<_>>()
    };
    match &expr.kind {
        ExprKind::Record { defaults, .. } => {
            needed.extend(of_fields(types.constructor_fields(expr.ty), defaults));
        }
        ExprKind::Convert {
            conversion: Conversion::Record { filled, .. },
            ..
        } => {
            let fields = types.fields(expr.ty).unwrap_or_default();
            let place = |name: &Symbol| fields.iter().position(|field| field.name == *name);
            let places = filled.iter().filter_map(place);
            let places: Vec<u32> = places.filter_map(|n| n.try_into().ok()).collect();
            needed.extend(of_fields(Some(fields), &places));
        }
        ExprKind::Name(NameRef::Function { def, type_args }) => {
            needed.push((BodyOwner::Def(*def), Cow::Borrowed(type_args)));
        }
        ExprKind::Name(NameRef::Entry { entry, type_args }) => {
            needed.extend(of_entry(*entry, type_args, &[]));
        }
        ExprKind::Call(call) | ExprKind::Update { call, .. } => {
            match &call.callee {
                Callee::Function { def, type_args } => {
                    let signature = program.defs[*def].kind.signature();
                    needed.extend(of_params(signature, &call.defaults, type_args));
                    needed.push((BodyOwner::Def(*def), Cow::Borrowed(type_args)));
                }
                Callee::Library {
                    entry,
                    type_args,
                    choices,
                    ..
                } => {
                    for &param in &call.defaults {
                        let owner = BodyOwner::EntryDefault {
                            entry: *entry,
                            param,
                        };
                        needed.push((owner, Cow::Borrowed(type_args)));
                    }
                    needed.extend(of_entry(*entry, type_args, choices));
                }
                Callee::Record(ty) => {
                    needed.extend(of_fields(types.constructor_fields(*ty), &call.defaults));
                }
                Callee::Case(case) => {
                    needed.extend(of_fields(types.payload(expr.ty, *case), &call.defaults));
                }
                // These have no type parameters.
                Callee::Job(_) | Callee::ClientFn(_) | Callee::Error(_) => {}
                Callee::Value(_) | Callee::Convert | Callee::Parse(_) | Callee::Cases(_) => {}
            }
        }
        _ => {}
    }
}

// ── Bodies ─────────────────────────────────────────────────────────────────

fn owner(program: &Program, id: BodyId, body: &Body, errors: &mut Vec<HirError>) {
    let (kind, params) = match body.owner {
        BodyOwner::Def(def) => {
            let kind = &program.defs[def].kind;
            (
                kind.body_kind(),
                kind.signature().map_or(0, |s| s.type_params.len()),
            )
        }
        BodyOwner::Site(site) => {
            let Site { owner, kind, .. } = program.sites[site];
            let params = match program.types.decl_kind(owner) {
                Some(_) => program.types.decl_params(owner).len(),
                None => program.defs[owner]
                    .kind
                    .signature()
                    .map_or(0, |s| s.type_params.len()),
            };
            (Some(kind.body_kind()), params)
        }
        BodyOwner::EntryDefault { entry, param } => {
            let Some(known) = program.entry(entry) else {
                errors.push(HirError::UnknownEntry { at: None, entry });
                return;
            };
            let param = known.signature.params.get(param as usize);
            let kind = param.filter(|p| p.default == crate::ty::ParamDefault::Entry);
            (
                kind.map(|_| super::BodyKind::Default),
                known.signature.type_params.len(),
            )
        }
    };
    if kind != Some(body.kind) {
        errors.push(HirError::WrongOwner(id));
    } else if body.kind == super::BodyKind::Guard && !is_guard(body) {
        errors.push(HirError::WrongGuard(id));
    }
    // A default that does not depend on the type parameters may have one body
    // for all.
    let of_default = body.kind == super::BodyKind::Default && body.type_args.is_empty();
    if body.type_args.len() != params && !of_default {
        errors.push(HirError::BodyArguments(id));
    }
    if program.body_of(body.owner, &body.type_args) != Some(id) {
        errors.push(HirError::BodyTwice(id));
    }
}

fn is_guard(body: &Body) -> bool {
    let ExprKind::Block(block) = &body.exprs[body.root].kind else {
        return false;
    };
    let [only] = block.stmts[..] else {
        return false;
    };
    let is_require = matches!(body.stmts[only].kind, super::StmtKind::Require { .. });
    is_require && block.value.is_none()
}

/// The check of one body. What the type of a node follows from is in
/// [`typed`](super::typed).
pub(super) struct Nodes<'p> {
    pub(super) program: &'p Program,
    pub(super) types: &'p Types,
    pub(super) id: BodyId,
    pub(super) body: &'p Body,
    pub(super) errors: &'p mut Vec<HirError>,
    /// A copy of the types, in which types of headers are given type
    /// arguments.
    pub(super) scratch: &'p mut Option<Types>,
    /// What becomes of the value of each expression.
    pub(super) fates: Vec<Fate>,
    /// Whether the results become responses.
    pub(super) responds: bool,
    /// Whether one of them has a value, or stands for none.
    pub(super) yielded: bool,
}

impl Nodes<'_> {
    pub(super) fn require(&mut self, holds: bool, error: HirError) {
        if !holds {
            self.errors.push(error);
        }
    }

    pub(super) fn def_is(&mut self, at: NodeAt, def: DefId, holds: impl FnOnce(&DefKind) -> bool) {
        let holds = holds(&self.program.defs[def].kind);
        self.require(holds, HirError::WrongDef { at, def });
    }

    pub(super) fn context(&mut self, at: NodeAt, context: ContextRef) {
        if let ContextRef::Def(def) = context {
            self.def_is(at, def, |kind| matches!(kind, DefKind::Context(_)));
        }
    }

    // ── Calls ──────────────────────────────────────────────────────────────

    /// A call whose type is `ty`; for an updating one, `updates` is the type
    /// of its place.
    pub(super) fn call(&mut self, at: NodeAt, call: &Call, ty: Ty, updates: Option<Ty>) {
        let types = self.types;
        let wrong = HirError::WrongType { at, ty };
        let library = matches!(call.callee, Callee::Library { .. });
        if updates.is_some() && !library {
            self.errors.push(HirError::WrongUpdate(at));
        }
        match &call.callee {
            Callee::Function { def, type_args } => {
                self.def_is(at, *def, |kind| matches!(kind, DefKind::Function(_)));
                self.signed(at, call, ty, *def, type_args);
            }
            Callee::Job(def) => {
                self.def_is(at, *def, |kind| matches!(kind, DefKind::Job(_)));
                self.signed(at, call, ty, *def, &[]);
            }
            Callee::ClientFn(def) => {
                self.def_is(at, *def, |kind| matches!(kind, DefKind::ClientFn(_)));
                self.signed(at, call, ty, *def, &[]);
            }
            Callee::Library { entry, .. } => match self.program.entry(*entry) {
                Some(known) => self.library(at, call, ty, known, updates),
                None => {
                    self.errors.push(HirError::UnknownEntry {
                        at: Some(at),
                        entry: *entry,
                    });
                }
            },
            Callee::Error(def) => {
                self.def_is(at, *def, |kind| matches!(kind, DefKind::Error(_)));
                let is_it = matches!(types.kind(types.resolve(ty)), TyKind::Declared(of, _)
                    if of == *def);
                self.require(is_it || ty == Ty::ERROR, wrong);
                if let Some(Contents::Error(error)) = self.types.contents(*def) {
                    let fields = self.types.fields(error.fields).unwrap_or_default();
                    self.constructor(at, call, fields);
                }
            }
            Callee::Record(record) => {
                self.require(self.fits(ty, *record), wrong);
                match self.types.constructor_fields(*record) {
                    Some(fields) => self.constructor(at, call, fields),
                    None => self.errors.push(HirError::UnknownMember(at)),
                }
            }
            Callee::Case(case) => match self.types.payload(ty, *case) {
                Some(fields) => self.constructor(at, call, fields),
                None => self.errors.push(HirError::UnknownMember(at)),
            },
            Callee::Convert => {
                // The rows of §5.13(3). Which types have a text form is not
                // asked here.
                let takes = match types.resolve(ty) {
                    Ty::INT => Some([Ty::DECIMAL, Ty::FLOAT]),
                    Ty::DECIMAL => Some([Ty::INT, Ty::FLOAT]),
                    Ty::FLOAT => Some([Ty::INT, Ty::DECIMAL]),
                    made => {
                        self.require([Ty::STR, Ty::ERROR].contains(&made), wrong);
                        None
                    }
                };
                self.arguments(at, call, &[true]);
                self.given(call, |nodes, _| {
                    let [first, second] = takes?;
                    let ArgValue::Expr(value) = call.args[0].value else {
                        return None;
                    };
                    let is_second = nodes.fits(nodes.body.exprs[value].ty, second);
                    Some(if is_second { second } else { first })
                });
            }
            Callee::Parse(parsed) => {
                self.require(self.fits(ty, *parsed), wrong);
                self.arguments(at, call, &[true]);
                self.given(call, |_, n| (n == 0).then_some(Ty::STR));
            }
            Callee::Cases(of) => {
                let holds = matches!(types.kind(types.resolve(ty)), TyKind::List(element)
                    if self.fits(element, *of));
                self.require(holds || ty == Ty::ERROR, wrong);
                self.arguments(at, call, &[]);
            }
            Callee::Value(function) => {
                let known = match types.kind(types.resolve(self.of(*function))) {
                    TyKind::Function(params, result) => {
                        self.require(self.fits(ty, result), wrong);
                        Some(params)
                    }
                    kind => {
                        self.require(kind == TyKind::Error, wrong);
                        None
                    }
                };
                for (arg, item) in (0..).zip(&call.args) {
                    let holds = item.param == ArgParam::Position(arg)
                        && known.is_none_or(|params| params.len() > arg as usize);
                    let ArgValue::Expr(value) = item.value else {
                        self.errors
                            .push(HirError::ArgumentWithoutParameter { at, arg });
                        continue;
                    };
                    self.require(holds, HirError::ArgumentWithoutParameter { at, arg });
                    if let Some(&param) = known.and_then(|params| params.get(arg as usize)) {
                        self.is(value, param);
                    }
                }
                let rest = known.map_or(0, <[Ty]>::len);
                for param in call.args.len()..rest {
                    let param = u32::try_from(param).unwrap_or(u32::MAX);
                    self.errors.push(HirError::ParameterMissing { at, param });
                }
            }
        }
    }

    /// Checks the types of the arguments that are values against those of the
    /// parameters: `known` has the type for the parameter at a place, with
    /// the type arguments put in.
    fn given(&mut self, call: &Call, mut known: impl FnMut(&mut Self, u32) -> Option<Ty>) {
        for arg in &call.args {
            if let (ArgParam::Param(n), &ArgValue::Expr(value)) = (arg.param, &arg.value)
                && let Some(ty) = known(self, n)
            {
                let value = match &self.body.exprs[value].kind {
                    ExprKind::ResultConversion(result) if n == 0 && self.answers(call) => {
                        self.fates[value.index()] = Fate::Given;
                        result.operand.unwrap_or(value)
                    }
                    _ => value,
                };
                self.is(value, ty);
            }
        }
    }

    /// Whether it is a call of `respond` or `created`, whose first argument
    /// becomes a response (§13.2).
    fn answers(&self, call: &Call) -> bool {
        matches!(&call.callee, Callee::Library { entry, .. }
            if matches!(entry.part, LibraryPart::Prelude(_))
                && matches!(self.types.text(entry.name), "respond" | "created"))
    }

    /// The type of what a function yields for these type arguments. For one
    /// that states no result and whose result depends on them it is that of
    /// the body.
    pub(super) fn yields(
        &mut self,
        signature: &Signature,
        owner: ParamOwner,
        args: &[Ty],
    ) -> Option<Ty> {
        match (signature.result.ty(), owner) {
            (Some(ty), _) => Some(self.put(ty, owner, args)),
            (None, ParamOwner::Def(def)) => {
                let body = self.program.body_of(BodyOwner::Def(def), args)?;
                Some(self.program.bodies[body].result)
            }
            (None, ParamOwner::Entry(_)) => None,
        }
    }

    /// A call of a function, a job or a client function.
    fn signed(&mut self, at: NodeAt, call: &Call, ty: Ty, def: DefId, args: &[Ty]) {
        let Some(signature) = self.program.defs[def].kind.signature() else {
            return;
        };
        self.require(
            signature.type_params.len() == args.len(),
            HirError::TypeArguments(at),
        );
        let owner = ParamOwner::Def(def);
        self.given(call, |nodes, n| {
            let ty = signature.params.get(n as usize)?.ty()?;
            Some(nodes.put(ty, owner, args))
        });
        if let Some(own) = self.yields(signature, owner, args) {
            self.require(self.fits(ty, own), HirError::WrongType { at, ty });
        }
        let needed: Vec<bool> = signature
            .params
            .iter()
            .map(|param| !param.default.is_some())
            .collect();
        self.arguments(at, call, &needed);
        self.defaults(at, call, |n| {
            signature
                .params
                .get(n)
                .is_some_and(|param| param.default.is_some())
        });
    }

    fn constructor(&mut self, at: NodeAt, call: &Call, fields: &[crate::ty::Field]) {
        let needed: Vec<bool> = fields
            .iter()
            .map(|f| f.presence() == Presence::Required)
            .collect();
        self.arguments(at, call, &needed);
        self.given(call, |_, n| Some(fields.get(n as usize)?.ty));
        self.defaults(at, call, |n| {
            fields
                .get(n)
                .is_some_and(|f| matches!(f.presence(), Presence::Default(_)))
        });
    }

    /// Checks that every argument is a value for a parameter of its own, and
    /// that no parameter is missing that is `needed`.
    fn arguments(&mut self, at: NodeAt, call: &Call, needed: &[bool]) {
        let mut given = vec![false; needed.len()];
        for (arg, item) in (0..).zip(&call.args) {
            match item.param {
                ArgParam::Param(n)
                    if (n as usize) < needed.len() && matches!(item.value, ArgValue::Expr(_)) =>
                {
                    let twice = std::mem::replace(&mut given[n as usize], true);
                    self.require(!twice, HirError::ArgumentTwice { at, param: n });
                }
                _ => self
                    .errors
                    .push(HirError::ArgumentWithoutParameter { at, arg }),
            }
        }
        for (param, (given, needed)) in (0..).zip(given.iter().zip(needed)) {
            self.require(*given || !needed, HirError::ParameterMissing { at, param });
        }
    }

    /// Checks that the defaults that run are those of the parameters that are
    /// left out.
    fn defaults(&mut self, at: NodeAt, call: &Call, has: impl Fn(usize) -> bool) {
        let mut last = None;
        for &param in &call.defaults {
            let given = call
                .args
                .iter()
                .any(|arg| arg.param == ArgParam::Param(param));
            let holds = has(param as usize) && !given && last < Some(param);
            self.require(holds, HirError::WrongDefault { at, param });
            last = Some(param);
        }
    }

    fn library(
        &mut self,
        at: NodeAt,
        call: &Call,
        ty: Ty,
        known: &LibraryEntry,
        updates: Option<Ty>,
    ) {
        let Callee::Library {
            entry,
            type_args,
            job,
            choices,
        } = &call.callee
        else {
            return;
        };
        let signature = &known.signature;
        self.require(
            signature.type_params.len() == type_args.len(),
            HirError::TypeArguments(at),
        );
        let form = |n: u32| signature.params.get(n as usize).map(|p| &p.form);
        let updated = matches!(form(0), Some(ParamForm::Updated(_)));
        self.require(updated == updates.is_some(), HirError::WrongUpdate(at));
        let owner = ParamOwner::Entry(*entry);
        if let (Some(ParamForm::Updated(own)), Some(place)) = (form(0), updates) {
            let own = self.put(*own, owner, type_args);
            // The place may be a refinement: the result is checked against it.
            let holds = self.fits(self.types.base(place), own);
            self.require(holds, HirError::WrongType { at, ty: place });
        }
        self.given(call, |nodes, n| match form(n)? {
            ParamForm::Value(ty) => Some(nodes.put(*ty, owner, type_args)),
            ParamForm::Choice(_) => {
                let chosen = choices.iter().find(|(param, _)| *param == n);
                chosen.map(|(_, ty)| *ty)
            }
            _ => None,
        });
        if let Some(own) = self.yields(signature, owner, type_args) {
            self.require(self.fits(ty, own), HirError::WrongType { at, ty });
        }

        let job_signature = job.as_ref().and_then(|job| {
            self.program.defs[job.def]
                .kind
                .signature()
                .filter(|_| matches!(self.program.defs[job.def].kind, DefKind::Job(_)))
        });
        if let Some(job) = job
            && job_signature.is_none()
        {
            self.errors.push(HirError::WrongDef { at, def: job.def });
        }
        let rest = |rest: &ParamForm| signature.params.iter().any(|p| p.form == *rest);
        let mut given = vec![false; signature.params.len()];
        let mut given_to_job = vec![false; job_signature.map_or(0, |s| s.params.len())];
        for (arg, item) in (0..).zip(&call.args) {
            let mut twice = None;
            let holds = match (item.param, &item.value) {
                (ArgParam::Param(n), value) => {
                    let holds = match form(n) {
                        Some(ParamForm::Value(_) | ParamForm::Choice(_)) => {
                            matches!(value, ArgValue::Expr(_))
                        }
                        Some(ParamForm::Type(place)) => {
                            let found = type_args.get(*place as usize);
                            matches!(value, ArgValue::Type(ty) if found == Some(&ty.ty))
                        }
                        Some(ParamForm::Job) => {
                            let found = job.as_ref().map(|job| job.def);
                            matches!(value, ArgValue::Job { def, .. } if found == Some(*def))
                        }
                        Some(
                            ParamForm::Updated(_) | ParamForm::JobRest | ParamForm::ContextRest,
                        )
                        | None => false,
                    };
                    if holds && std::mem::replace(&mut given[n as usize], true) {
                        twice = Some(n);
                    }
                    holds
                }
                (ArgParam::JobParam(n), ArgValue::Expr(value)) if rest(&ParamForm::JobRest) => {
                    let param = job_signature.and_then(|s| s.params.get(n as usize)?.ty());
                    if let Some(ty) = param {
                        self.is(*value, ty);
                    }
                    match given_to_job.get_mut(n as usize) {
                        Some(given) => {
                            if std::mem::replace(given, true) {
                                twice = Some(n);
                            }
                            true
                        }
                        None => false,
                    }
                }
                (ArgParam::Context(context), ArgValue::Expr(value)) => {
                    self.context(at, context);
                    if let Some(ty) = self.context_type(context) {
                        self.is(*value, ty);
                    }
                    rest(&ParamForm::ContextRest)
                }
                _ => false,
            };
            self.require(holds, HirError::ArgumentWithoutParameter { at, arg });
            if let Some(param) = twice {
                self.errors.push(HirError::ArgumentTwice { at, param });
            }
        }
        for (n, param) in (0..).zip(&signature.params) {
            let needed = match param.form {
                ParamForm::Updated(_) | ParamForm::JobRest | ParamForm::ContextRest => false,
                _ => !param.default.is_some(),
            };
            self.require(
                given[n as usize] || !needed,
                HirError::ParameterMissing { at, param: n },
            );
            if let ParamForm::Choice(members) = &param.form {
                let runs = given[n as usize] || call.defaults.contains(&n);
                let chosen = choices.iter().find(|(param, _)| *param == n);
                let holds = match chosen {
                    None => !runs,
                    Some((_, ty)) => {
                        runs && members
                            .iter()
                            .any(|&member| self.member_is(member, *entry, type_args, *ty))
                    }
                };
                self.require(holds, HirError::WrongChoice { at, param: n });
            }
        }
        for (param, _) in choices {
            let holds = matches!(form(*param), Some(ParamForm::Choice(_)));
            self.require(holds, HirError::WrongChoice { at, param: *param });
        }
        self.defaults(at, call, |n| {
            signature
                .params
                .get(n)
                .is_some_and(|param| param.default.is_some())
        });
        if let (Some(job), Some(signature)) = (job, job_signature)
            && rest(&ParamForm::JobRest)
        {
            for (n, param) in (0..).zip(&signature.params) {
                let runs = job.defaults.contains(&n);
                let given = given_to_job[n as usize];
                self.require(given || runs, HirError::ParameterMissing { at, param: n });
                self.require(
                    !runs || (!given && param.default.is_some()),
                    HirError::WrongDefault { at, param: n },
                );
            }
        }
    }

    /// Whether `ty` is the member `member` of a choice, with the type
    /// arguments of the call put in.
    fn member_is(&mut self, member: Ty, entry: EntryRef, args: &[Ty], ty: Ty) -> bool {
        let member = self.put(member, ParamOwner::Entry(entry), args);
        self.fits(ty, member)
    }
}
