//! The types of the program, as an image has them.
//!
//! A [`Ty`] says what the source wrote: aliases, refinements, defaults and all.
//! What a register holds is less. So here a refinement is its base, an alias is
//! what it names, and a default is nothing.
//!
//! - A **structural** type (a list, a map, a record type, a function type) may
//!   have several entries: one for each name and order of fields with which it
//!   is written. The table takes them for one type.
//! - A **nominal** type has one entry: an enum and each of its cases, an error,
//!   the row of a table, an instance of an opaque type. It is found by its
//!   declaration and by the *shapes* of its type arguments. A shape is what is
//!   left of a type when its refinements, its aliases and the order of its
//!   fields are gone, so `Box<int(0..9)>` and `Box<int>` are one entry. A record
//!   type that reaches itself is known by its declaration as well.
//!
//! A nominal type is reserved before anything in it is looked at, since it may
//! reach itself. When [`Lowering::type_of`] returns, all that it reserved is
//! defined: the builder of functions asks for that.
//!
//! Types nest as deeply as a program likes, so nothing here recurses. The names
//! of entries are cut off at [`LONGEST`] characters: a record type with two
//! fields of another one, and so on for thirty levels, would have a name of a
//! billion.
//!
//! *Interim:* a declaration that names itself with a larger type argument
//! (`type Nest<T> { below: Nest<[T]>? }`) leads to types without end, and an
//! image has room for finitely many. A function that needs one is
//! [`missing`](Lowering::missing), as "a type without end".
//!
//! *Interim:* the values of `Regex`, `Atom`, `Cron`, `Sessions`, `Database`,
//! `Topic` and `Broadcast` have the class of functions, whatever the library
//! declares: they stand in constants and top-level `let`s, where no handle may.
//!
//! *Interim:* the application is the first package of the program. What another
//! one declares has the name of its package and a `:` before its own.
//!
//! ## Alternatives rejected
//!
//! - **One entry for each identity** ([`Types::identity`]): an identity has its
//!   fields in the order of their names, so a record would be laid out, and
//!   printed, in an order that nobody wrote.
//! - **Refinements in the table**: no instruction reads one. What checks a value
//!   is code, and what reads one from outside is a codec, which has them.
//! - **The declared type parameters as entries**, filled in by each call: a
//!   register has a width, which a parameter does not say.

use crate::lir::id::TypeId;
use crate::lir::rules::Env;
use crate::lir::ty::{FieldDecl, IdKey, Kind, OpaqueClass, Ret, TyRef};
use crate::lower::Lowering;
use ryo_base::Symbol;
use ryo_sema::hir::{Package, Parent, Program};
use ryo_sema::ty::{
    CaseDecl, Contents, DeclKind, DefId, Field, Kind as Class, Scalar, SiteId, TableDecl, TableKey,
    Ty, TyKind, Types,
};
use std::collections::HashMap;
use std::fmt::Write as _;
use std::rc::Rc;

/// How long the name of a type can be, in bytes.
const LONGEST: usize = 240;

/// What stands for a type that nothing is known of, and for the type of `null`
/// where no type is expected.
const NAMELESS: &str = "_";

/// What a type is without its refinements, its aliases and the order of its
/// fields. Two types with one shape are one to the runtime.
#[derive(Debug, PartialEq, Eq, Hash)]
enum Shape {
    Scalar(Scalar),
    Void,
    Never,
    Nameless,
    Id(DefId),
    List(u32),
    Map(u32, u32),
    Stream(u32),
    Query(u32),
    Nullable(u32),
    Record(Box<[(Symbol, u32, bool)]>),
    Function(Box<[u32]>, u32),
    Named(DefId, Box<[u32]>),
}

/// What is known of a type.
#[derive(Debug, Clone, Copy)]
struct Held {
    ret: Ret,
    shape: u32,
    /// Whether something in it leads to types without end.
    endless: bool,
}

/// A nominal type whose contents are still to be said.
#[derive(Debug)]
struct Open {
    def: DefId,
    /// The type, but for an error that nothing but a pattern names, and a table
    /// that nothing but its conditions does.
    ty: Option<Ty>,
    name: String,
    id: TypeId,
    cases: Box<[TypeId]>,
    args: Args,
}

/// What stands for the type parameters in a type that has some.
type Args = Option<Rc<[Ty]>>;

/// The types so far.
#[derive(Debug, Default)]
pub(in crate::lower) struct TypeMap {
    known: HashMap<Ty, Held>,
    shapes: HashMap<Shape, u32>,
    entries: HashMap<Kind, Vec<TypeId>>,
    named: HashMap<(DefId, Box<[u32]>), Held>,
    /// The names of nominal types, which are asked for before they are defined.
    names: HashMap<TypeId, Rc<str>>,
    open: Vec<Open>,
    /// The first type that was asked for and that no checked program has.
    pub(super) strange: Option<&'static str>,
}

/// What a use of a type is looked up in while it is worked out: what is known of
/// types without parameters, and what is found for the others with these
/// arguments.
struct Look<'l> {
    args: Args,
    found: &'l mut HashMap<Ty, Held>,
}

impl Lowering<'_, '_> {
    /// How the values of a type are held. All that it leads to is in the image
    /// when this returns.
    pub fn type_of(&mut self, ty: Ty) -> Ret {
        self.held(ty, None).ret
    }

    /// The same for the type of a value; `None` for `void` and `never`.
    pub fn value_type(&mut self, ty: Ty) -> Option<TyRef> {
        self.type_of(ty).value()
    }

    /// How the values of a type are held that names the type parameters of a
    /// declaration or an entry, for which these arguments stand.
    pub(in crate::lower) fn type_in(&mut self, ty: Ty, args: &[Ty]) -> Ret {
        let has_param = self.calls.program().types.has_param(ty);
        self.held(ty, has_param.then(|| args.into())).ret
    }

    /// Whether something in a type leads to types without end.
    pub(in crate::lower) fn is_endless(&mut self, ty: Ty) -> bool {
        self.held(ty, None).endless
    }

    fn held(&mut self, ty: Ty, args: Args) -> Held {
        if args.is_none()
            && let Some(&held) = self.made.types.known.get(&ty)
        {
            return held;
        }
        let mut found = HashMap::new();
        let mut look = Look {
            args,
            found: &mut found,
        };
        let held = self.work_out(ty, &mut look);
        self.define_all();
        held
    }

    fn known(&self, ty: Ty, look: &Look<'_>) -> Option<Held> {
        let known = look.found.get(&ty);
        known.or_else(|| self.made.types.known.get(&ty)).copied()
    }

    fn work_out(&mut self, root: Ty, look: &mut Look<'_>) -> Held {
        let types = &self.calls.program().types;
        let mut pending = vec![root];
        while let Some(&ty) = pending.last() {
            if self.known(ty, look).is_some() {
                pending.pop();
                continue;
            }
            let before = pending.len();
            parts(types, ty, &look.args, &mut |part| {
                if self.known(part, look).is_none() {
                    pending.push(part);
                }
            });
            if pending.len() > before {
                // The first part first, so that ids follow the source.
                pending[before..].reverse();
                continue;
            }
            let held = self.make(ty, look);
            if types.has_param(ty) {
                look.found.insert(ty, held);
            } else {
                self.made.types.known.insert(ty, held);
            }
            pending.pop();
        }
        self.part(root, look)
    }

    /// What is known of a part, which was worked out before the whole.
    fn part(&self, ty: Ty, look: &Look<'_>) -> Held {
        self.known(ty, look).unwrap_or(Held {
            ret: Ret::Never,
            shape: 0,
            endless: false,
        })
    }

    /// The type is one that nothing holds, so that the rest can be worked out,
    /// and the program is refused.
    fn strange(&mut self, what: &'static str) {
        self.made.types.strange.get_or_insert(what);
    }

    fn shape(&mut self, shape: Shape) -> u32 {
        // 0 is nobody's, for what is not known.
        let next = self.made.types.shapes.len() as u32 + 1;
        *self.made.types.shapes.entry(shape).or_insert(next)
    }

    fn make(&mut self, ty: Ty, look: &Look<'_>) -> Held {
        let program = self.calls.program();
        let types = &program.types;
        let behind = types.resolve(ty);
        if behind != ty {
            return self.part(behind, look);
        }
        let builtin = |id: TypeId, shape: u32| Held {
            ret: Ret::Value(TyRef::of(id)),
            shape,
            endless: false,
        };
        match types.kind(ty) {
            TyKind::Scalar(scalar) => {
                let shape = self.shape(Shape::Scalar(scalar));
                builtin(of_scalar(scalar), shape)
            }
            TyKind::Void => Held {
                ret: Ret::Void,
                shape: self.shape(Shape::Void),
                endless: false,
            },
            TyKind::Never | TyKind::Error => {
                if ty == Ty::ERROR {
                    self.strange("a type that an error was reported for");
                }
                Held {
                    ret: Ret::Never,
                    shape: self.shape(Shape::Never),
                    endless: false,
                }
            }
            TyKind::Null => {
                let id = self.nameless();
                let shape = self.shape(Shape::Nameless);
                Held {
                    ret: Ret::Value(TyRef::nullable(id)),
                    shape: self.shape(Shape::Nullable(shape)),
                    endless: false,
                }
            }
            TyKind::Placeholder => {
                let id = self.nameless();
                builtin(id, self.shape_of_nameless())
            }
            TyKind::Param(param) => match look.args.as_ref().and_then(|args| {
                let arg = args.get(param.index as usize)?;
                self.known(*arg, look)
            }) {
                Some(held) => held,
                None => {
                    self.strange("a type parameter that nothing stands for");
                    let id = self.nameless();
                    builtin(id, self.shape_of_nameless())
                }
            },
            TyKind::Refined(base, _) => self.part(base, look),
            TyKind::Nullable(some) => {
                let some = self.part(some, look);
                Held {
                    ret: match some.ret {
                        Ret::Value(t) => Ret::Value(t.or_null()),
                        other => other,
                    },
                    shape: self.shape(Shape::Nullable(some.shape)),
                    endless: some.endless,
                }
            }
            TyKind::Id(row) => {
                let Some(table) = types.row_table(row) else {
                    let id = self.nameless();
                    return builtin(id, self.shape_of_nameless());
                };
                self.id_of(table, look)
            }
            TyKind::List(elem) => {
                let elem = self.part(elem, look);
                let t = value(elem);
                let name = self.label(|l| {
                    l.text("[");
                    l.ty(t);
                    l.text("]");
                });
                self.whole(
                    name,
                    Kind::List { elem: t },
                    Shape::List(elem.shape),
                    &[elem],
                )
            }
            TyKind::Stream(item) => {
                let item = self.part(item, look);
                let t = value(item);
                let name = self.label(|l| l.of("stream", &[t]));
                let kind = Kind::Stream { item: t };
                self.whole(name, kind, Shape::Stream(item.shape), &[item])
            }
            TyKind::Query(row) => {
                let row = self.part(row, look);
                let t = value(row);
                let name = self.label(|l| l.of("query", &[t]));
                let kind = Kind::Query { row: t };
                self.whole(name, kind, Shape::Query(row.shape), &[row])
            }
            TyKind::Map(key, item) => {
                let (key, item) = (self.part(key, look), self.part(item, look));
                let (k, v) = (value(key), value(item));
                let name = self.label(|l| l.of("map", &[k, v]));
                let kind = Kind::Map { key: k, value: v };
                self.whole(name, kind, Shape::Map(key.shape, item.shape), &[key, item])
            }
            TyKind::Function(params, result) => {
                let params: Vec<Held> = params.iter().map(|&p| self.part(p, look)).collect();
                let result = self.part(result, look);
                let given: Vec<TyRef> = params.iter().copied().map(value).collect();
                let name = self.label(|l| l.function(&given, result.ret));
                let kind = Kind::Function {
                    params: given.into(),
                    result: result.ret,
                };
                let shapes = params.iter().map(|p| p.shape).collect();
                let shape = Shape::Function(shapes, result.shape);
                let endless = result.endless || params.iter().any(|p| p.endless);
                let held = self.whole(name, kind, shape, &[]);
                Held { endless, ..held }
            }
            TyKind::Record(fields) => self.record(None, fields, look),
            TyKind::Declared(def, args) | TyKind::Recursive(def, args) => {
                if is_structural(types, ty) {
                    let fields = types.fields(ty).unwrap_or_default();
                    self.record(Some((def, args)), fields, look)
                } else {
                    self.nominal(Some(ty), def, args, look)
                }
            }
        }
    }

    /// A record type that is known by its fields.
    fn record(
        &mut self,
        declared: Option<(DefId, &[Ty])>,
        fields: &[Field],
        look: &Look<'_>,
    ) -> Held {
        let (decls, endless) = self.fields(fields, look);
        let mut shape: Vec<(Symbol, u32, bool)> = fields
            .iter()
            .map(|f| (f.name, self.part(f.ty, look).shape, f.is_optional()))
            .collect();
        let types = &self.calls.program().types;
        shape.sort_by(|a, b| types.text(a.0).cmp(types.text(b.0)));
        let name = match declared {
            Some((def, args)) => self.instance(def, args, look),
            None => self.label(|l| l.record(&decls)),
        };
        let kind = Kind::Record {
            fields: decls,
            row_of: None,
        };
        let held = self.whole(name, kind, Shape::Record(shape.into()), &[]);
        Held { endless, ..held }
    }

    /// The type of the `id` of a table, when that of its key was worked out.
    fn id_of(&mut self, table: DefId, look: &Look<'_>) -> Held {
        let types = &self.calls.program().types;
        let known = key_type(types, table).map(|key| self.part(key, look).ret);
        let key = if let Some(Ret::Value(t)) = known {
            IdKey::Declared(t.ty)
        } else {
            let table = types.table(table);
            if !matches!(table.map(|table| table.key), Some(TableKey::Generated)) {
                self.strange("a key that is neither a number nor a text");
            }
            IdKey::Generated
        };
        let name = self.name_of(table);
        let kind = Kind::Id {
            table: name.as_str().into(),
            key,
        };
        let id = self.entry(format!("id<{name}>"), kind);
        Held {
            ret: Ret::Value(TyRef::of(id)),
            shape: self.shape(Shape::Id(table)),
            endless: false,
        }
    }

    /// What a row has: the `id`, then the columns. [`Types::fields`] says the same
    /// of the type of a row, which nobody has who knows only the table.
    fn row(&mut self, def: DefId, table: &TableDecl, look: &mut Look<'_>) -> Box<[FieldDecl]> {
        let types = &self.calls.program().types;
        if let Some(key) = key_type(types, def) {
            self.work_out(key, look);
        }
        let id = FieldDecl {
            name: "id".into(),
            ty: value(self.id_of(def, look)),
            optional: false,
        };
        let columns = table.columns.iter().map(|column| FieldDecl {
            name: types.text(column.name).into(),
            ty: value(self.work_out(column.ty, look)),
            optional: false,
        });
        std::iter::once(id).chain(columns).collect()
    }

    fn fields(&self, fields: &[Field], look: &Look<'_>) -> (Box<[FieldDecl]>, bool) {
        let types = &self.calls.program().types;
        let mut endless = false;
        let decls = fields.iter().map(|field| {
            let held = self.part(field.ty, look);
            endless |= held.endless;
            FieldDecl {
                name: types.text(field.name).into(),
                ty: value(held),
                optional: field.is_optional(),
            }
        });
        (decls.collect(), endless)
    }

    /// The type of the values of an error that a pattern names; `None` for
    /// `Fault`, which has no value among errors.
    pub(in crate::lower) fn error_type(&mut self, def: DefId) -> Option<TypeId> {
        let contents = self.calls.program().types.contents(def);
        if !matches!(contents, Some(Contents::Error(_))) {
            return None;
        }
        let mut found = HashMap::new();
        let look = Look {
            args: None,
            found: &mut found,
        };
        let held = self.nominal(None, def, &[], &look);
        self.define_all();
        held.ret.value().map(|ty| ty.ty)
    }

    /// The type of the values that a record declaration has with these type
    /// arguments: what its invariants are asked of.
    pub(in crate::lower) fn type_of_record(&mut self, def: DefId, args: &[Ty]) -> Option<TyRef> {
        let types = &self.calls.program().types;
        let fields = match types.contents(def) {
            Some(Contents::Record(record)) => types.fields(record.fields)?,
            Some(Contents::Table(_)) => return self.nominal_type(def),
            _ => return None,
        };
        let mut found = HashMap::new();
        let mut look = Look {
            args: Some(args.into()),
            found: &mut found,
        };
        for ty in args.iter().copied().chain(fields.iter().map(|f| f.ty)) {
            self.work_out(ty, &mut look);
        }
        let held = self.record(Some((def, args)), fields, &look);
        self.define_all();
        held.ret.value()
    }

    /// A type that is known by its name and has no type parameters: an opaque one
    /// of the library, or that of the rows of a table.
    pub(in crate::lower) fn nominal_type(&mut self, def: DefId) -> Option<TyRef> {
        let mut found = HashMap::new();
        let look = Look {
            args: None,
            found: &mut found,
        };
        let held = self.nominal(None, def, &[], &look);
        self.define_all();
        held.ret.value()
    }

    /// The type of a function value with these parameters and this result.
    pub(in crate::lower) fn function_type(&mut self, params: &[TyRef], result: Ret) -> TypeId {
        let name = self.label(|l| l.function(params, result));
        let kind = Kind::Function {
            params: params.into(),
            result,
        };
        self.entry(name, kind)
    }

    /// A record type with these fields, which is written nowhere.
    pub(in crate::lower) fn record_type(&mut self, fields: Box<[FieldDecl]>) -> TypeId {
        let name = self.label(|l| l.record(&fields));
        let kind = Kind::Record {
            fields,
            row_of: None,
        };
        self.entry(name, kind)
    }

    /// A type that is known by its declaration. What is in it is said later.
    fn nominal(&mut self, ty: Option<Ty>, def: DefId, args: &[Ty], look: &Look<'_>) -> Held {
        let program = self.calls.program();
        let types = &program.types;
        let given: Vec<Held> = args.iter().map(|&arg| self.part(arg, look)).collect();
        let key: Box<[u32]> = given.iter().map(|held| held.shape).collect();
        if let Some(&held) = self.made.types.named.get(&(def, key.clone())) {
            return held;
        }
        let shape = self.shape(Shape::Named(def, key.clone()));
        let name = self.instance(def, args, look);
        let endless = types.grows(def) || given.iter().any(|held| held.endless);
        let id = if let Some(kind) = at_once(program, def) {
            match kind.builtin() {
                Some(id) => id,
                None => self.image.add_type(name.as_str(), kind),
            }
        } else {
            let id = self.image.reserve_type();
            let cases = match ty.and_then(|ty| types.cases(ty)) {
                Some(cases) => cases.iter().map(|_| self.image.reserve_type()).collect(),
                None => Box::default(),
            };
            self.made.types.open.push(Open {
                def,
                ty,
                name: name.clone(),
                id,
                cases,
                args: look.args.clone(),
            });
            id
        };
        let held = Held {
            ret: Ret::Value(TyRef::of(id)),
            shape,
            endless,
        };
        self.made.types.names.insert(id, name.into());
        self.made.types.named.insert((def, key), held);
        held
    }

    fn define_all(&mut self) {
        while let Some(open) = self.made.types.open.pop() {
            self.define(&open);
        }
    }

    /// Says what is in a nominal type.
    fn define(&mut self, open: &Open) {
        let types = &self.calls.program().types;
        let mut found = HashMap::new();
        let mut look = Look {
            args: open.args.clone(),
            found: &mut found,
        };
        let name = &*open.name;
        let contents = types.contents(open.def);
        if open.cases.is_empty() {
            let fields = if let Some(Contents::Table(table)) = contents {
                self.row(open.def, table, &mut look)
            } else {
                let fields = match contents {
                    // Those that it does not declare follow from the type.
                    Some(Contents::Error(error)) => types.fields(error.fields),
                    _ => open.ty.and_then(|ty| types.fields(ty)),
                };
                if fields.is_none() {
                    self.strange("a type without what is in it");
                }
                let fields = fields.unwrap_or_default();
                for field in fields {
                    self.work_out(field.ty, &mut look);
                }
                self.fields(fields, &look).0
            };
            let kind = match contents {
                Some(Contents::Error(error)) => Kind::Error {
                    status: error.status,
                    fields,
                    default_message: Box::from(types.text(types.decl_name(open.def))),
                },
                Some(Contents::Table(_)) => Kind::Record {
                    fields,
                    row_of: Some(name.into()),
                },
                _ => Kind::Record {
                    fields,
                    row_of: None,
                },
            };
            self.image.define_type(open.id, name, kind);
            return;
        }
        let Some(ty) = open.ty else { return };
        let kind = Kind::Enum {
            cases: open.cases.clone(),
        };
        self.image.define_type(open.id, name, kind);
        for (index, &id) in (0..).zip(&open.cases) {
            let fields = types.payload(ty, index).unwrap_or_default();
            for field in fields {
                self.work_out(field.ty, &mut look);
            }
            let (fields, _) = self.fields(fields, &look);
            let cases = types.cases(ty).unwrap_or_default();
            let case = cases.get(index as usize).map_or("", |c| types.text(c.name));
            let kind = Kind::Case {
                parent: open.id,
                index,
                fields,
            };
            self.image.define_type(id, format!("{name}.{case}"), kind);
        }
    }

    /// The entry of a structural type.
    fn whole(&mut self, name: String, kind: Kind, shape: Shape, parts: &[Held]) -> Held {
        let shape = self.shape(shape);
        Held {
            ret: Ret::Value(TyRef::of(self.entry(name, kind))),
            shape,
            endless: parts.iter().any(|part| part.endless),
        }
    }

    /// A list of what no type of the program says, such as what is deferred.
    pub(in crate::lower) fn list_of(&mut self, elem: TyRef) -> TypeId {
        let name = self.label(|l| {
            l.text("[");
            l.ty(elem);
            l.text("]");
        });
        self.entry(name, Kind::List { elem })
    }

    /// The entry with this name and kind.
    pub(in crate::lower) fn entry(&mut self, name: String, kind: Kind) -> TypeId {
        let known = self.made.types.entries.get(&kind);
        let known = known.into_iter().flatten().copied().find(|&id| {
            let entry = self.image.types().get(id);
            entry.is_some_and(|entry| *entry.name == *name)
        });
        known.unwrap_or_else(|| {
            let id = self.image.add_type(name, kind.clone());
            self.made.types.entries.entry(kind).or_default().push(id);
            id
        })
    }

    fn nameless(&mut self) -> TypeId {
        let class = OpaqueClass::Data {
            encodable: true,
            constant_time: false,
        };
        self.entry(NAMELESS.into(), Kind::Opaque { class })
    }

    /// Whether it is the type of a `null` for which no type is expected.
    pub(in crate::lower) fn is_nameless(&self, id: TypeId) -> bool {
        let entry = self.image.types().get(id);
        entry.is_some_and(|entry| &*entry.name == NAMELESS)
    }

    fn shape_of_nameless(&mut self) -> u32 {
        self.shape(Shape::Nameless)
    }

    /// The name of a declared type with its type arguments.
    fn instance(&self, def: DefId, args: &[Ty], look: &Look<'_>) -> String {
        let name = self.name_of(def);
        if args.is_empty() {
            return name;
        }
        let given: Vec<Ret> = args.iter().map(|&a| self.part(a, look).ret).collect();
        self.label(|l| {
            l.text(&name);
            l.text("<");
            for (n, &ret) in given.iter().enumerate() {
                l.text(if n > 0 { ", " } else { "" });
                l.ret(ret);
            }
            l.text(">");
        })
    }

    fn label(&self, write: impl FnOnce(&mut Label<'_, '_, '_>)) -> String {
        let mut label = Label {
            whole: self,
            text: String::new(),
            is_full: false,
        };
        write(&mut label);
        label.text
    }

    /// The name of a declaration in the image: its path without the name of the
    /// application, or with that of its own package before a `:`.
    pub(in crate::lower) fn name_of(&self, def: DefId) -> String {
        let program = self.calls.program();
        qualified(program, def, program.types.path(def))
    }

    /// The same for something that a declaration has.
    pub(in crate::lower) fn name_of_site(&self, site: SiteId) -> String {
        let program = self.calls.program();
        let owner = program.sites()[site].owner;
        qualified(program, owner, program.types.label(site))
    }
}

/// A path that begins with the name of its package, as an image writes it.
fn qualified(program: &Program, def: DefId, path: &str) -> String {
    let Some(module) = program.module_of(def) else {
        return path.into();
    };
    let id = program.modules()[module].package;
    let package: &Package = &program.packages()[id];
    let package = program.types.text(package.name);
    let own = path.strip_prefix(package);
    let own = own.and_then(|p| p.strip_prefix('.')).unwrap_or(path);
    let is_first = program.packages().ids().next() == Some(id);
    if is_first {
        own.into()
    } else {
        format!("{package}:{own}")
    }
}

/// The use of a type where only a value can stand.
fn value(held: Held) -> TyRef {
    match held.ret {
        Ret::Value(t) => t,
        // Neither is the type of a part (§5.2).
        Ret::Void | Ret::Never => TyRef::of(TypeId::BOOL),
    }
}

const fn of_scalar(scalar: Scalar) -> TypeId {
    match scalar {
        Scalar::Bool => TypeId::BOOL,
        Scalar::Int => TypeId::INT,
        Scalar::Decimal => TypeId::DECIMAL,
        Scalar::Float => TypeId::FLOAT,
        Scalar::Str => TypeId::STR,
        Scalar::Bytes => TypeId::BYTES,
        Scalar::Time => TypeId::TIME,
        Scalar::Date => TypeId::DATE,
        Scalar::Duration => TypeId::DURATION,
        Scalar::Json => TypeId::JSON,
        Scalar::Html => TypeId::HTML,
        Scalar::Secret => TypeId::SECRET,
    }
}

/// The type of the column that is the key of a table.
fn key_type(types: &Types, table: DefId) -> Option<Ty> {
    let table = types.table(table)?;
    match table.key {
        TableKey::Generated => None,
        TableKey::Column(n) => {
            let ty = table.columns.get(n as usize)?.ty;
            // Any other could lead back to the table, and has no type to give.
            [Ty::INT, Ty::STR].contains(&types.base(ty)).then_some(ty)
        }
    }
}

/// Whether a declared type is a record type that is known by its fields.
fn is_structural(types: &Types, ty: Ty) -> bool {
    matches!(types.kind(ty), TyKind::Declared(def, _)
        if matches!(types.decl_kind(def), Some(DeclKind::Record | DeclKind::Alias))
            && !types.is_recursive(def))
}

/// What a nominal type is, if nothing in it has to be looked at.
fn at_once(program: &Program, def: DefId) -> Option<Kind> {
    let types = &program.types;
    let handle = Kind::Opaque {
        class: OpaqueClass::Handle,
    };
    if types.grows(def) {
        return Some(handle);
    }
    match types.contents(def) {
        Some(Contents::Enum(cases)) => is_plain(types, cases).then(|| Kind::PlainEnum {
            cases: cases.iter().map(|c| types.text(c.name).into()).collect(),
        }),
        Some(Contents::Opaque(opaque)) => {
            let of_library = matches!(program.def(def).parent, Parent::Library(_));
            let name = types.text(types.decl_name(def));
            let class = match (name, opaque.kind) {
                ("Error", _) if of_library => return Some(Kind::AnyError),
                (
                    "Regex" | "Raw" | "Atom" | "Cron" | "Sessions" | "Database" | "Topic"
                    | "Broadcast",
                    _,
                ) if of_library => OpaqueClass::Function,
                (_, Class::Data) => OpaqueClass::Data {
                    encodable: opaque.encodable,
                    constant_time: of_library && name == "Password",
                },
                (_, Class::Function) => OpaqueClass::Function,
                (_, Class::Handle | Class::NoValue | Class::Open) => OpaqueClass::Handle,
            };
            Some(Kind::Opaque { class })
        }
        Some(Contents::Record(_) | Contents::Alias(_) | Contents::Error(_)) => None,
        Some(Contents::Table(_)) => None,
        None => Some(handle),
    }
}

/// Whether no case of an enum has anything in it.
fn is_plain(types: &Types, cases: &[CaseDecl]) -> bool {
    let is_empty = |ty| types.fields(ty).is_none_or(<[Field]>::is_empty);
    cases.iter().all(|case| is_empty(case.payload))
}

/// Calls `f` with the types that have to be known before the type is.
fn parts(types: &Types, ty: Ty, args: &Args, f: &mut dyn FnMut(Ty)) {
    let behind = types.resolve(ty);
    if behind != ty {
        f(behind);
        return;
    }
    match types.kind(ty) {
        TyKind::Scalar(_)
        | TyKind::Void
        | TyKind::Never
        | TyKind::Null
        | TyKind::Error
        | TyKind::Placeholder => {}
        TyKind::Param(param) => {
            let arg = args.as_ref().and_then(|a| a.get(param.index as usize));
            arg.into_iter().for_each(|&arg| f(arg));
        }
        TyKind::Id(row) => {
            let key = types.row_table(row).and_then(|t| key_type(types, t));
            key.into_iter().for_each(f);
        }
        TyKind::List(part)
        | TyKind::Stream(part)
        | TyKind::Query(part)
        | TyKind::Nullable(part)
        | TyKind::Refined(part, _) => f(part),
        TyKind::Map(key, value) => {
            f(key);
            f(value);
        }
        TyKind::Function(params, result) => {
            params.iter().for_each(|&p| f(p));
            f(result);
        }
        TyKind::Record(fields) => fields.iter().for_each(|field| f(field.ty)),
        TyKind::Declared(_, given) | TyKind::Recursive(_, given) => {
            given.iter().for_each(|&arg| f(arg));
            if is_structural(types, ty) {
                let fields = types.fields(ty).unwrap_or_default();
                fields.iter().for_each(|field| f(field.ty));
            }
        }
    }
}

/// The name of a type, while it is written.
struct Label<'l, 'a, 'p> {
    whole: &'l Lowering<'a, 'p>,
    text: String,
    is_full: bool,
}

impl Label<'_, '_, '_> {
    fn text(&mut self, text: &str) {
        if self.is_full {
            return;
        }
        if self.text.len() + text.len() <= LONGEST {
            self.text.push_str(text);
            return;
        }
        let mut end = LONGEST - self.text.len();
        while !text.is_char_boundary(end) {
            end -= 1;
        }
        let _ = write!(self.text, "{}…", &text[..end]);
        self.is_full = true;
    }

    fn ty(&mut self, ty: TyRef) {
        let whole = self.whole;
        let types = whole.image.types();
        let name = match whole.made.types.names.get(&ty.ty) {
            Some(name) => name,
            None => types.get(ty.ty).map_or(NAMELESS, |entry| &entry.name),
        };
        let is_function = matches!(types.kind(ty.ty), Some(Kind::Function { .. }));
        match ty.nullable {
            true if is_function => {
                self.text("(");
                self.text(name);
                self.text(")?");
            }
            true => {
                self.text(name);
                self.text("?");
            }
            false => self.text(name),
        }
    }

    fn ret(&mut self, ret: Ret) {
        match ret {
            Ret::Void => self.text("void"),
            Ret::Never => self.text("never"),
            Ret::Value(t) => self.ty(t),
        }
    }

    fn function(&mut self, params: &[TyRef], result: Ret) {
        self.text("(");
        self.list(params);
        self.text(") -> ");
        self.ret(result);
    }

    fn record(&mut self, fields: &[FieldDecl]) {
        self.text("{ ");
        for (n, field) in fields.iter().enumerate() {
            self.text(if n > 0 { ", " } else { "" });
            self.text(&field.name);
            self.text(if field.optional { "?: " } else { ": " });
            self.ty(field.ty);
        }
        self.text(" }");
    }

    fn list(&mut self, types: &[TyRef]) {
        for (n, &ty) in types.iter().enumerate() {
            self.text(if n > 0 { ", " } else { "" });
            self.ty(ty);
        }
    }

    fn of(&mut self, name: &str, types: &[TyRef]) {
        self.text(name);
        self.text("<");
        self.list(types);
        self.text(">");
    }
}
