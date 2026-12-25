//! What may be found in the values of a type, however deep.
//!
//! A type may hold itself, and one that [`Types::grows`] holds itself with
//! larger type arguments each time, so that there is no last one. Such a type
//! is followed as far as its contents are prepared. Beyond that the contents
//! of its declaration are looked at as they are written, once, and the type
//! arguments beside them. So every walk here ends, and none passes over
//! something that a value can hold.

use crate::hir::IdVec;
use crate::ty::{
    Contents, DeclKind, DefId, Id, ParamOwner, Presence, SiteUse, Ty, TyKind, Types, ids,
};
use rustc_hash::FxHashMap;

/// Looks for a kind of type in a type. `is` says which kind, and is asked about
/// the type itself and about everything that may be inside of its values.
///
/// It goes through everything but three: a row, a key and a function are asked
/// about, and what is behind them is not. The type arguments of a declared
/// type count as held. Who asks about many types keeps a [`Holds`].
#[must_use]
pub fn can_hold<'t>(types: &'t Types, ty: Ty, is: impl Fn(TyKind<'t>) -> bool) -> bool {
    Holds::new(types, is).ask(ty)
}

/// [`can_hold`] for one question about many types. Each part of them is looked
/// at once, also where they hold each other.
#[derive(Debug, Clone)]
pub struct Holds<'t, F> {
    types: &'t Types,
    is: F,
    known: FxHashMap<Part, bool>,
}

impl<'t, F: Fn(TyKind<'t>) -> bool> Holds<'t, F> {
    /// Starts with nothing known.
    #[must_use]
    pub fn new(types: &'t Types, is: F) -> Holds<'t, F> {
        Holds {
            types,
            is,
            known: FxHashMap::default(),
        }
    }

    /// Whether it holds for the type.
    #[must_use]
    pub fn ask(&mut self, ty: Ty) -> bool {
        let root = Part::of(ty);
        if let Some(&known) = self.known.get(&root) {
            return known;
        }
        let mut walk = Walk::from(root);
        let mut found = Vec::new();
        while let Some((place, part)) = walk.next() {
            let mut holds = part.asked(self.types).is_some_and(&self.is);
            part.each(self.types, &mut |held| {
                let Held::Part(held) = held else { return };
                match self.known.get(&held) {
                    Some(&known) => holds |= known,
                    None => _ = walk.add(place, held),
                }
            });
            if holds {
                found.push(place);
            }
        }
        let answers = walk.holders_of(found);
        let answer = answers[0];
        self.known.extend(walk.parts.into_iter().zip(answers));
        answer
    }
}

/// The parts that a type leads to, each once, as far as nothing is known of
/// them.
struct Walk {
    parts: Vec<Part>,
    places: FxHashMap<Part, usize>,
    /// For each part, by its place, those that hold it.
    holders: Vec<Vec<usize>>,
    next: usize,
}

impl Walk {
    fn from(root: Part) -> Walk {
        Walk {
            parts: vec![root],
            places: FxHashMap::from_iter([(root, 0)]),
            holders: vec![Vec::new()],
            next: 0,
        }
    }

    /// The next part to be looked at, with its place.
    fn next(&mut self) -> Option<(usize, Part)> {
        let place = self.next;
        let part = *self.parts.get(place)?;
        self.next += 1;
        Some((place, part))
    }

    /// Notes that the part at `holder` holds this one, whose place it says.
    fn add(&mut self, holder: usize, part: Part) -> usize {
        let place = *self.places.entry(part).or_insert(self.parts.len());
        if place == self.parts.len() {
            self.parts.push(part);
            self.holders.push(Vec::new());
        }
        self.holders[place].push(holder);
        place
    }

    /// For each part whether it is one of these or holds one, however deep.
    fn holders_of(&mut self, mut found: Vec<usize>) -> Vec<bool> {
        let mut answers = vec![false; self.parts.len()];
        while let Some(place) = found.pop() {
            if !std::mem::replace(&mut answers[place], true) {
                found.append(&mut self.holders[place]);
            }
        }
        answers
    }
}

ids! {
    /// The reading of a type from outside, or of a part of one. The program
    /// has one for each in which something happens then.
    DecoderId;
}

/// What a decoder meets in one part of a type.
#[derive(Debug, Default)]
pub(super) struct Decoded {
    /// The table whose key the part is, if that is looked up.
    pub(super) table: Option<DefId>,
    /// The defaults of the fields that may be absent (§24.4(1)).
    pub(super) defaults: Vec<SiteUse>,
    /// The decoders of what is in it, each once.
    pub(super) held: Vec<DecoderId>,
    /// Whether an error was reported in it.
    pub(super) has_error: bool,
}

/// The decoders of all types that were asked about. Types share those of what
/// they have in common, so that all of them together cost what the types are.
#[derive(Debug, Default)]
pub(super) struct Decoders {
    /// By the part, and by whether keys are looked up. `None` where nothing
    /// happens.
    known: FxHashMap<(Part, bool), Option<DecoderId>>,
    pub(super) all: IdVec<DecoderId, Decoded>,
}

impl Decoders {
    /// The decoder of a type, if anything happens in it: a field that may be
    /// absent has a default, a key is looked up, or there is an error.
    /// `looks_up` says of which tables, where keys are looked up at all.
    pub(super) fn ask(
        &mut self,
        types: &Types,
        ty: Ty,
        looks_up: Option<&dyn Fn(DefId) -> bool>,
    ) -> Option<DecoderId> {
        let root = Part::of(ty);
        let with_keys = looks_up.is_some();
        if let Some(&known) = self.known.get(&(root, with_keys)) {
            return known;
        }
        let mut walk = Walk::from(root);
        // What is in each part, and the places of the parts that it holds.
        let mut met: Vec<(Decoded, Vec<usize>)> = Vec::new();
        let mut found = Vec::new();
        while let Some((place, part)) = walk.next() {
            let (mut own, mut places) = (Decoded::default(), Vec::new());
            // An error behind a key or in a function is in no part of the type.
            own.has_error = matches!(part, Part::Type { ty, .. } if types.has_error(ty));
            if let Some(TyKind::Id(row)) = part.asked(types) {
                let table = types.row_table(row);
                own.table = table.filter(|&table| looks_up.is_some_and(|is| is(table)));
            }
            part.each(types, &mut |held| match held {
                Held::Default(site) => own.defaults.push(site),
                Held::Part(held) => match self.known.get(&(held, with_keys)) {
                    Some(&known) => own.held.extend(known),
                    None => places.push(walk.add(place, held)),
                },
            });
            let Decoded {
                table,
                defaults,
                held,
                has_error,
            } = &own;
            if *has_error || table.is_some() || !defaults.is_empty() || !held.is_empty() {
                found.push(place);
            }
            met.push((own, places));
        }
        let mut next = self.all.len();
        let ids: Vec<Option<DecoderId>> = walk
            .holders_of(found)
            .into_iter()
            .map(|has_one| {
                has_one.then(|| {
                    next += 1;
                    DecoderId::new(next - 1)
                })
            })
            .collect();
        for (&id, (mut own, places)) in ids.iter().zip(met) {
            if id.is_some() {
                own.held
                    .extend(places.iter().filter_map(|&place| ids[place]));
                own.held.sort_unstable();
                own.held.dedup();
                self.all.push(own);
            }
        }
        let parts = walk.parts.into_iter().map(|part| (part, with_keys));
        let answer = ids[0];
        self.known.extend(parts.zip(ids));
        answer
    }
}

/// A part of a type that is still to be looked at.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Part {
    Type {
        ty: Ty,
        /// Whether it was read out of the contents of a type that grows. There
        /// [`Types::expand`] has stopped at the next name of one.
        within: bool,
    },
    /// The contents of a declaration as they are written. Its type parameters
    /// in them stand for the arguments, which are parts of their own.
    Written(DefId),
}

/// What a part leads to.
enum Held {
    Part(Part),
    /// A field that may be left out has this default.
    Default(SiteUse),
}

impl Part {
    const fn of(ty: Ty) -> Part {
        Part::Type { ty, within: false }
    }

    /// The kind that a question is about, if the part is a type.
    fn asked(self, types: &Types) -> Option<TyKind<'_>> {
        let Part::Type { ty, .. } = self else {
            return None;
        };
        let kind = types.kind(ty);
        let is_filled = matches!(kind, TyKind::Param(param)
            if matches!(param.owner, ParamOwner::Def(def) if types.decl_kind(def).is_some()));
        (!is_filled).then_some(kind)
    }

    /// Calls `f` with all that it leads to at once.
    fn each(self, types: &Types, f: &mut dyn FnMut(Held)) {
        let (ty, within) = match self {
            Part::Type { ty, within } => (ty, within),
            Part::Written(def) => {
                let mut root = |ty| f(Held::Part(Part::of(ty)));
                match types.contents(def) {
                    Some(Contents::Record(record)) => root(record.fields),
                    Some(Contents::Alias(target)) => root(*target),
                    Some(Contents::Enum(cases)) => {
                        cases.iter().for_each(|case| root(case.payload));
                    }
                    Some(Contents::Error(_) | Contents::Table(_) | Contents::Opaque(_)) | None => {}
                }
                return;
            }
        };
        let mut part = |ty, within| f(Held::Part(Part::Type { ty, within }));
        match types.kind(ty) {
            TyKind::List(held)
            | TyKind::Stream(held)
            | TyKind::Query(held)
            | TyKind::Nullable(held)
            | TyKind::Refined(held, _) => part(held, within),
            TyKind::Map(key, value) => {
                part(key, within);
                part(value, within);
            }
            TyKind::Record(fields) => {
                for field in fields {
                    f(Held::Part(Part::Type {
                        ty: field.ty,
                        within,
                    }));
                    if let Presence::Default(site) = field.presence() {
                        f(Held::Default(site));
                    }
                }
            }
            TyKind::Declared(def, args) | TyKind::Recursive(def, args) => {
                let Some(kind) = types.decl_kind(def).filter(|&kind| kind != DeclKind::Table)
                else {
                    return;
                };
                args.iter().for_each(|&arg| part(arg, within));
                let grows = types.grows(def);
                // One without arguments was prepared by itself.
                let within = within && !args.is_empty();
                let is_name = kind == DeclKind::Alias && !types.is_recursive(def);
                if within && (grows || is_name) || is_name && args.is_empty() {
                    f(Held::Part(Part::Written(def)));
                    return;
                }
                if is_name {
                    part(types.resolve(ty), false);
                    return;
                }
                let within = within || grows && !args.is_empty();
                let cases = types.cases(ty).map_or(0, <[_]>::len);
                let payloads = (0..).take(cases).filter_map(|case| types.payload(ty, case));
                for field in payloads.chain(types.fields(ty)).flatten() {
                    f(Held::Part(Part::Type {
                        ty: field.ty,
                        within,
                    }));
                    if let Presence::Default(site) = field.presence() {
                        f(Held::Default(site));
                    }
                }
            }
            TyKind::Id(_)
            | TyKind::Function(..)
            | TyKind::Scalar(_)
            | TyKind::Void
            | TyKind::Param(_)
            | TyKind::Never
            | TyKind::Null
            | TyKind::Error
            | TyKind::Placeholder => {}
        }
    }
}
