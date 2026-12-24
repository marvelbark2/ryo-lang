//! Which types have an order, and what is wrong with type arguments.

use crate::ty::{
    Contents, DeclKind, DefId, IdMap, ParamOwner, Scalar, Ty, TyKind, TypeParam, Types,
};
use rustc_hash::{FxHashMap, FxHashSet};

/// Whether the values of a type have an order (§6.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Order {
    /// They have.
    Yes,
    /// They have none.
    No,
    /// That depends on what this type parameter stands for.
    Open(TypeParam),
}

/// Whether a type has an order.
///
/// A type that stands for a mistake has one: whatever is wrong was said. The
/// same holds for the type of an expression that gives no value. The answer
/// is one for all writings of a type.
///
/// # Panics
///
/// If the type table is not settled.
#[must_use]
pub fn order(types: &Types, ty: Ty) -> Order {
    Orders::default().of(types, ty)
}

/// The orders that were asked for. The one of a list is that of its elements,
/// so a list of lists would be gone through for each type around it.
#[derive(Debug, Default)]
pub(super) struct Orders {
    known: FxHashMap<Ty, Order>,
}

impl Orders {
    fn of(&mut self, types: &Types, ty: Ty) -> Order {
        let mut ty = types.identity(ty).as_ty();
        let mut around = Vec::new();
        let order = loop {
            if let Some(&known) = self.known.get(&ty) {
                break known;
            }
            around.push(ty);
            match types.kind(ty) {
                TyKind::Scalar(scalar) => {
                    break match scalar {
                        Scalar::Json | Scalar::Html | Scalar::Secret => Order::No,
                        Scalar::Bool
                        | Scalar::Int
                        | Scalar::Decimal
                        | Scalar::Float
                        | Scalar::Str
                        | Scalar::Bytes
                        | Scalar::Time
                        | Scalar::Date
                        | Scalar::Duration => Order::Yes,
                    };
                }
                TyKind::Id(_) | TyKind::Never | TyKind::Error | TyKind::Placeholder => {
                    break Order::Yes;
                }
                TyKind::List(part) | TyKind::Nullable(part) | TyKind::Refined(part, _) => ty = part,
                TyKind::Declared(..) if types.is_plain_enum(ty) => break Order::Yes,
                TyKind::Param(param) => break Order::Open(param),
                TyKind::Declared(..)
                | TyKind::Recursive(..)
                | TyKind::Record(_)
                | TyKind::Map(..)
                | TyKind::Function(..)
                | TyKind::Stream(_)
                | TyKind::Query(_)
                | TyKind::Void
                | TyKind::Null => break Order::No,
            }
        };
        self.known.extend(around.into_iter().map(|ty| (ty, order)));
        order
    }

    /// What is wrong with a type as the key of a map.
    pub(super) fn of_key(&mut self, types: &Types, key: Ty) -> Option<Fault> {
        let is_wrong = !types.has_error(key) && self.of(types, key) == Order::No;
        is_wrong.then_some(Fault::NoOrder(key))
    }
}

/// What is wrong in a type that is well formed otherwise.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Fault {
    /// The key of a map has no order (§5.3(2)). The type is the key, or the
    /// type argument that the key of a declared type is made of.
    NoOrder(Ty),
    /// The argument of `id` is no table (§5.1). The type is that argument, or
    /// the one of a declared type that becomes it.
    NoTable(Ty),
}

/// What a declaration asks of the types that are put in for its type
/// parameters: some of them become the key of a map or the table of an `id`.
#[derive(Debug, Clone, Default)]
pub(super) struct Asked {
    of: IdMap<DefId, Vec<Ask>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct Ask {
    order: bool,
    table: bool,
}

impl Asked {
    /// Finds it for every declaration with type parameters, going against the
    /// uses: what asks something of its parameter asks it of the parameter
    /// that is put in there.
    pub(super) fn read(types: &Types, defs: &[DefId], orders: &mut Orders) -> Asked {
        let mut asked = Asked::default();
        // For the parameter of a declaration, those that are put in for it.
        let mut order_from: FxHashMap<(DefId, u32), Vec<(DefId, u32)>> = FxHashMap::default();
        let mut table_from = order_from.clone();
        let mut work: Vec<(bool, DefId, u32)> = Vec::new();
        for &def in defs {
            let count = types.decl_params(def).len();
            if count == 0 {
                continue;
            }
            asked.of.insert(def, vec![Ask::default(); count]);
            let own = |param: TypeParam| param.owner == ParamOwner::Def(def);
            let mut open = |ty| match orders.of(types, ty) {
                Order::Open(param) if own(param) => Some(param.index),
                _ => None,
            };
            let row = |ty| match types.kind(types.identity(ty).as_ty()) {
                TyKind::Param(param) if own(param) => Some(param.index),
                _ => None,
            };
            for ty in open_parts(types, roots(types, def)) {
                match types.kind(ty) {
                    TyKind::Map(key, _) => work.extend(open(key).map(|n| (true, def, n))),
                    TyKind::Id(of) => work.extend(row(of).map(|n| (false, def, n))),
                    TyKind::Declared(to, args) => {
                        for (n, &arg) in (0..).zip(args) {
                            if let Some(from) = open(arg) {
                                order_from.entry((to, n)).or_default().push((def, from));
                            }
                            if let Some(from) = row(arg) {
                                table_from.entry((to, n)).or_default().push((def, from));
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
        while let Some((is_order, def, n)) = work.pop() {
            let Some(ask) = asked
                .of
                .get_mut(def)
                .and_then(|all| all.get_mut(n as usize))
            else {
                continue;
            };
            let known = if is_order {
                &mut ask.order
            } else {
                &mut ask.table
            };
            if std::mem::replace(known, true) {
                continue;
            }
            let from = if is_order { &order_from } else { &table_from };
            let from = from.get(&(def, n)).into_iter().flatten();
            work.extend(from.map(|&(def, n)| (is_order, def, n)));
        }
        asked
    }

    /// What is wrong with the type argument at a place of a declaration.
    pub(super) fn of_arg(
        &self,
        types: &Types,
        orders: &mut Orders,
        def: DefId,
        n: usize,
        arg: Ty,
    ) -> Option<Fault> {
        let ask = self.of.get(def)?.get(n)?;
        let order = ask.order.then(|| orders.of_key(types, arg)).flatten();
        order.or_else(|| ask.table.then(|| of_id(types, arg)).flatten())
    }

    /// The first thing that is wrong in a type, in the order in which it is
    /// written.
    pub(super) fn fault(&self, types: &Types, ty: Ty) -> Option<Fault> {
        let mut orders = Orders::default();
        let mut seen: FxHashSet<Ty> = FxHashSet::default();
        let mut stack = vec![ty];
        while let Some(ty) = stack.pop() {
            if !seen.insert(ty) {
                continue;
            }
            let fault = match types.kind(ty) {
                TyKind::Map(key, _) => orders.of_key(types, key),
                TyKind::Id(of) => of_id(types, of),
                TyKind::Declared(def, args) => {
                    let mut args = args.iter().enumerate();
                    args.find_map(|(n, &arg)| self.of_arg(types, &mut orders, def, n, arg))
                }
                _ => None,
            };
            if fault.is_some() {
                return fault;
            }
            let from = stack.len();
            types.each_part(ty, &mut |part| stack.push(part));
            stack[from..].reverse();
        }
        None
    }
}

/// What is wrong with a type as the argument of `id`.
pub(super) fn of_id(types: &Types, of: Ty) -> Option<Fault> {
    let kind = types.kind(types.identity(of).as_ty());
    let is_wrong = match kind {
        TyKind::Declared(def, _) => types.decl_kind(def) != Some(DeclKind::Table),
        TyKind::Param(_) | TyKind::Error | TyKind::Placeholder => false,
        _ => !types.has_error(of),
    };
    is_wrong.then_some(Fault::NoTable(of))
}

/// The types that the contents of a declaration are written with.
pub(super) fn roots(types: &Types, def: DefId) -> Vec<Ty> {
    match types.contents(def) {
        Some(Contents::Alias(ty)) => vec![*ty],
        Some(Contents::Record(record)) => vec![record.fields],
        Some(Contents::Error(error)) => vec![error.fields],
        Some(Contents::Enum(cases)) => cases.iter().map(|case| case.payload).collect(),
        Some(Contents::Table(table)) => table.columns.iter().map(|column| column.ty).collect(),
        Some(Contents::Opaque(opaque)) => opaque.fields.into_iter().collect(),
        None => Vec::new(),
    }
}

/// Every type with a type parameter that these are written with, themselves
/// included, each once.
fn open_parts(types: &Types, roots: Vec<Ty>) -> Vec<Ty> {
    let mut seen: FxHashSet<Ty> = FxHashSet::default();
    let mut stack = roots;
    let mut found = Vec::new();
    while let Some(ty) = stack.pop() {
        if types.has_param(ty) && seen.insert(ty) {
            found.push(ty);
            types.each_part(ty, &mut |part| stack.push(part));
        }
    }
    found
}
