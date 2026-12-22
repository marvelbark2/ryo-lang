//! Kind and encodability (§6.1), with the part that decides.

use super::id::DefId;
use super::kind::{Contents, Decided, Encoding, Kind, ParamOwner, Scalar, Ty, TyKind, TypeParam};
use super::table::Types;
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::Symbol;

/// A part to look at: the type, whether it stands as the key of a map that
/// is to be encoded, and where it was found.
#[derive(Clone, Copy)]
struct Part {
    ty: Ty,
    key: bool,
    within: Option<DefId>,
    field: Option<Symbol>,
}

/// The parts of a type, each once, through the contents of what it names.
///
/// Contents are read as declared, with their type parameters in them. A type
/// parameter that is met leads to the arguments the declaration was named
/// with. So a declaration that names itself with ever larger arguments is
/// walked in as many steps as it has parts.
struct Parts {
    stack: Vec<Part>,
    seen: FxHashSet<(Ty, bool)>,
    /// The arguments each declaration was named with.
    named: FxHashMap<DefId, Vec<(Vec<Ty>, Part)>>,
    /// The type parameters met in contents.
    used: FxHashSet<(DefId, u32, bool)>,
    /// The type parameters of the question itself.
    open: FxHashSet<TypeParam>,
}

impl Parts {
    fn new(types: &Types, root: Ty) -> Parts {
        let mut open = FxHashSet::default();
        let (mut met, mut stack) = (FxHashSet::default(), vec![root]);
        while let Some(ty) = stack.pop() {
            if types.has_param(ty) && met.insert(ty) {
                if let TyKind::Param(param) = types.kind(ty) {
                    open.insert(param);
                }
                types.each_part(ty, &mut |part| stack.push(part));
            }
        }
        Parts {
            stack: vec![Part {
                ty: root,
                key: false,
                within: None,
                field: None,
            }],
            seen: FxHashSet::default(),
            named: FxHashMap::default(),
            used: FxHashSet::default(),
            open,
        }
    }

    fn next(&mut self) -> Option<Part> {
        loop {
            let part = self.stack.pop()?;
            if self.seen.insert((part.ty, part.key)) {
                return Some(part);
            }
        }
    }

    /// Adds parts that are to be looked at next, in this order.
    fn push(&mut self, parts: impl DoubleEndedIterator<Item = Part>) {
        self.stack.extend(parts.rev());
    }

    /// Follows a declared type into the type that holds its contents.
    fn enter(&mut self, part: Part, def: DefId, args: &[Ty], roots: Vec<Ty>) {
        let first = !self.named.contains_key(&def);
        self.named
            .entry(def)
            .or_default()
            .push((args.to_vec(), part));
        for (index, &ty) in args.iter().enumerate().rev() {
            let index = u32::try_from(index).unwrap_or(u32::MAX);
            for key in [false, true] {
                if self.used.contains(&(def, index, key)) {
                    self.stack.push(Part { ty, key, ..part });
                }
            }
        }
        if first {
            self.push(roots.into_iter().map(|ty| Part {
                ty,
                key: part.key,
                within: Some(def),
                field: None,
            }));
        }
    }

    /// Follows a type parameter to its arguments; `false` if it is open.
    fn param(&mut self, part: Part, param: TypeParam) -> bool {
        let ParamOwner::Def(def) = param.owner else {
            return false;
        };
        if self.open.contains(&param) {
            return false;
        }
        let Some(named) = self.named.get(&def) else {
            return false;
        };
        self.used.insert((def, param.index, part.key));
        for (args, from) in named {
            if let Some(&ty) = args.get(param.index as usize) {
                self.stack.push(Part {
                    ty,
                    key: part.key,
                    ..*from
                });
            }
        }
        true
    }
}

impl Types {
    /// What the values of a type are (§6.1), and the part that decides: the
    /// first, in the order written, that is not data. An enum or an error is
    /// data only if its fields are (SFI-119).
    ///
    /// The answer is one for all writings of a type. The part, its declaration
    /// and its field are those of the writing asked about: an identity has its
    /// fields in another order and has lost the names. So a message asks with
    /// the type as written.
    ///
    /// The contents of what the type names must be set.
    #[must_use]
    pub fn value_kind(&self, ty: Ty) -> Decided<Kind> {
        let mut parts = Parts::new(self, ty);
        let mut open = None;
        while let Some(part) = parts.next() {
            let decided = |answer| Decided {
                answer,
                part: part.ty,
                within: part.within,
                field: part.field,
            };
            match self.step(&mut parts, part) {
                Step::Data => {}
                Step::Not(kind) => return decided(kind),
                Step::Open => open = open.or(Some(decided(Kind::Open))),
            }
        }
        open.unwrap_or(Decided {
            answer: Kind::Data,
            part: ty,
            within: None,
            field: None,
        })
    }

    /// Whether values of a type can be encoded at a boundary other than the
    /// database (§6.1(3), §24.3), and the part that decides: the first, in
    /// the order written, that cannot. As with
    /// [`value_kind`](Types::value_kind), a message asks with the type as
    /// written.
    ///
    /// The contents of what the type names must be set.
    #[must_use]
    pub fn encoding(&self, ty: Ty) -> Decided<Encoding> {
        let mut parts = Parts::new(self, ty);
        let mut open = None;
        while let Some(part) = parts.next() {
            let decided = |answer| Decided {
                answer,
                part: part.ty,
                within: part.within,
                field: part.field,
            };
            if part.key && !matches!(self.kind(part.ty), TyKind::Param(_)) {
                if !self.is_member_name(part.ty) {
                    return decided(Encoding::MapKey);
                }
                continue;
            }
            match self.kind(part.ty) {
                TyKind::Scalar(Scalar::Secret) => return decided(Encoding::Secret),
                TyKind::Declared(def, _) => match self.contents(def) {
                    Some(Contents::Table(_)) => return decided(Encoding::Row),
                    Some(Contents::Opaque(opaque))
                        if opaque.kind == Kind::Data && !opaque.encodable =>
                    {
                        return decided(Encoding::Opaque);
                    }
                    _ => {}
                },
                TyKind::Map(key, value) => {
                    parts.push(
                        [
                            Part {
                                ty: key,
                                key: true,
                                ..part
                            },
                            Part { ty: value, ..part },
                        ]
                        .into_iter(),
                    );
                    continue;
                }
                _ => {}
            }
            match self.step(&mut parts, part) {
                Step::Data => {}
                Step::Not(kind) => return decided(Encoding::NotData(kind)),
                Step::Open => open = open.or(Some(decided(Encoding::Open))),
            }
        }
        open.unwrap_or(Decided {
            answer: Encoding::Yes,
            part: ty,
            within: None,
            field: None,
        })
    }

    /// Whether a map with this key has a member name in JSON for each entry
    /// (§24.3).
    fn is_member_name(&self, key: Ty) -> bool {
        let key = self.base(key);
        match self.kind(key) {
            TyKind::Scalar(Scalar::Str | Scalar::Int | Scalar::Date)
            | TyKind::Id(_)
            | TyKind::Error
            | TyKind::Placeholder => true,
            _ => self.is_plain_enum(key),
        }
    }

    /// Looks at one part and adds the parts that it is made of.
    fn step(&self, parts: &mut Parts, part: Part) -> Step {
        let one = |ty| [Part { ty, ..part }].into_iter();
        match self.kind(part.ty) {
            TyKind::Scalar(_)
            | TyKind::Id(_)
            | TyKind::Never
            | TyKind::Null
            | TyKind::Error
            | TyKind::Placeholder => {}
            TyKind::Void => return Step::Not(Kind::NoValue),
            TyKind::Stream(_) => return Step::Not(Kind::Handle),
            TyKind::Query(_) | TyKind::Function(..) => return Step::Not(Kind::Function),
            TyKind::List(ty) | TyKind::Nullable(ty) | TyKind::Refined(ty, _) => {
                parts.push(one(ty));
            }
            TyKind::Map(key, value) => {
                parts.push([key, value].into_iter().map(|ty| Part { ty, ..part }));
            }
            TyKind::Record(fields) => {
                parts.push(fields.iter().map(|field| Part {
                    ty: field.ty,
                    field: Some(field.name),
                    ..part
                }));
            }
            TyKind::Declared(def, args) | TyKind::Recursive(def, args) => {
                let roots = match self.contents(def) {
                    Some(Contents::Record(record)) => vec![record.fields],
                    Some(Contents::Alias(target)) => vec![*target],
                    Some(Contents::Enum(cases)) => cases.iter().map(|c| c.payload).collect(),
                    Some(Contents::Error(error)) => vec![error.fields],
                    Some(Contents::Opaque(opaque)) if opaque.kind != Kind::Data => {
                        return Step::Not(opaque.kind);
                    }
                    Some(Contents::Table(_) | Contents::Opaque(_)) | None => Vec::new(),
                };
                parts.enter(part, def, args, roots);
            }
            TyKind::Param(param) => {
                if !parts.param(part, param) {
                    return Step::Open;
                }
            }
        }
        Step::Data
    }
}

enum Step {
    /// Data, if its parts are.
    Data,
    /// Not data, whatever its parts are.
    Not(Kind),
    /// It depends on an open type parameter.
    Open,
}
