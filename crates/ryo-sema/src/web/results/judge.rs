//! What becomes of a value of a type: the row that converts it, what that
//! does, and why it cannot be done.
//!
//! Every type is judged once. Whether a type holds something at any depth is
//! asked of [`Holds`], which looks at a part once however many types have it.
//! [`Types::encoding`] does not: it goes through the whole of each type that it
//! is asked about. So it is asked only where something is in the type that it
//! might refuse, and a program without mistakes does not pay for routes times
//! types.
//!
//! Not chosen: to take the first refusal out of a walk of its own. Which of
//! two mistakes in a type comes first is a question of §6.1(3), and it has one
//! answer in the tool.

use crate::calls::Holds;
use crate::calls::library::library_def;
use crate::hir::{Program, ResultRow};
use crate::ty::{Contents, Decided, DefId, Encoding, Kind, ParamOwner, Scalar, Ty, TyKind, Types};
use rustc_hash::{FxHashMap, FxHashSet};
use ryo_base::Symbol;
use ryo_sig::{Effect, Effects};

type Question<'p> = Holds<'p, Box<dyn Fn(TyKind<'p>) -> bool + 'p>>;

/// What the conversion of a value is.
#[derive(Debug, Clone, Copy)]
pub(super) struct Row {
    pub(super) row: ResultRow,
    pub(super) effects: Effects,
    pub(super) can_wait: bool,
}

impl Row {
    /// That of a place where nothing is written.
    pub(super) const VOID: Row = Row::plain(ResultRow::Void);

    const fn plain(row: ResultRow) -> Row {
        Row {
            row,
            effects: Effects::NONE,
            can_wait: false,
        }
    }
}

/// Why no response is made of a value.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Why {
    /// It may be `null`.
    Null,
    /// It is `bytes`.
    Bytes,
    /// It is or holds a `secret`, or an opaque type that is kept like one.
    Secret,
    /// It is or holds a row.
    Row,
    /// It is or holds something of this kind.
    NoData(Kind),
    /// It holds a map with such a key.
    MapKey,
    /// It is or holds a `Form`.
    Form,
}

/// Whose items are sent, if it is not the value itself.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Of {
    Value,
    Stream,
    Query,
}

#[derive(Debug, Clone, Copy)]
pub(super) struct Refusal {
    pub(super) why: Why,
    pub(super) of: Of,
    /// The type that was asked about: that of the value, or of the items.
    pub(super) asked: Ty,
    pub(super) found: Found,
}

/// The part of a type that decides, and where it stands.
#[derive(Debug, Clone, Copy)]
pub(super) struct Found {
    pub(super) part: Ty,
    pub(super) within: Option<DefId>,
    pub(super) field: Option<Symbol>,
}

/// What is known of the types of a program.
pub(super) struct Judge<'p> {
    types: &'p Types,
    response: DefId,
    form: Option<DefId>,
    markup: Question<'p>,
    /// Whether something is there that might be refused.
    suspect: Question<'p>,
    known: FxHashMap<Ty, (Row, Option<Refusal>)>,
}

impl<'p> Judge<'p> {
    pub(super) fn new(program: &'p Program, response: DefId) -> Judge<'p> {
        let types = &program.types;
        let form = library_def(program, "Form");
        Judge {
            types,
            response,
            form,
            markup: markup(program),
            suspect: Holds::new(types, Box::new(move |kind| is_suspect(types, form, kind))),
            known: FxHashMap::default(),
        }
    }

    /// The row for a value of this type, and why it is refused.
    pub(super) fn ask(&mut self, ty: Ty) -> (Row, Option<Refusal>) {
        if let Some(&known) = self.known.get(&ty) {
            return known;
        }
        let known = (self.row(ty), self.refusal(ty));
        self.known.insert(ty, known);
        known
    }

    fn row(&mut self, ty: Ty) -> Row {
        match self.types.kind(self.types.base(ty)) {
            TyKind::Declared(def, _) if def == self.response => Row::plain(ResultRow::Response),
            TyKind::Void => Row::VOID,
            TyKind::Scalar(Scalar::Html) => Row {
                can_wait: true,
                ..Row::plain(ResultRow::Html)
            },
            TyKind::Stream(_) => Row::plain(ResultRow::Stream),
            TyKind::Query(_) => Row {
                row: ResultRow::Query,
                effects: Effects::NONE.with(Effect::DbRead),
                can_wait: true,
            },
            _ => Row {
                can_wait: self.markup.ask(ty),
                ..Row::plain(ResultRow::Data)
            },
        }
    }

    fn refusal(&mut self, ty: Ty) -> Option<Refusal> {
        let types = self.types;
        if types.has_error(ty) {
            return None;
        }
        let whole = |why| {
            Some(Refusal {
                why,
                of: Of::Value,
                asked: ty,
                found: Found::itself(ty),
            })
        };
        if types.is_nullable(ty) {
            return whole(Why::Null);
        }
        let (of, asked) = match types.kind(types.base(ty)) {
            TyKind::Declared(def, _) if def == self.response => return None,
            TyKind::Void | TyKind::Scalar(Scalar::Html) => return None,
            TyKind::Scalar(Scalar::Bytes) => return whole(Why::Bytes),
            TyKind::Stream(item) => (Of::Stream, item),
            TyKind::Query(item) => (Of::Query, item),
            _ => (Of::Value, ty),
        };
        if !self.suspect.ask(asked) {
            return None;
        }
        let Decided {
            answer,
            part,
            within,
            field,
        } = types.encoding(asked);
        let mut found = Found {
            part,
            within,
            field,
        };
        let why = match answer {
            Encoding::Yes => {
                found = form_in(types, self.form?, asked)?;
                Why::Form
            }
            Encoding::Open => return None,
            Encoding::Secret | Encoding::Opaque => Why::Secret,
            Encoding::Row => Why::Row,
            Encoding::NotData(kind) => Why::NoData(kind),
            Encoding::MapKey => Why::MapKey,
        };
        Some(Refusal {
            why,
            of,
            asked,
            found,
        })
    }
}

impl Found {
    const fn itself(part: Ty) -> Found {
        Found {
            part,
            within: None,
            field: None,
        }
    }
}

/// Whether a type may hold markup, whose encoding can wait: `html`, a type
/// parameter, which may stand for one that does, or the library's `Error`, if
/// any error of the program has markup in it (§24.3, SFI-79).
fn markup(program: &Program) -> Question<'_> {
    let types = &program.types;
    let is_markup = |kind| matches!(kind, TyKind::Scalar(Scalar::Html) | TyKind::Param(_));
    let mut holds = Holds::new(types, is_markup);
    let has_marked_error = program.defs().ids().any(|id| match types.contents(id) {
        Some(Contents::Error(error)) => holds.ask(error.fields),
        _ => false,
    });
    let any_error = library_def(program, "Error").filter(|_| has_marked_error);
    Holds::new(
        types,
        Box::new(move |kind| {
            is_markup(kind) || matches!(kind, TyKind::Declared(def, _) if Some(def) == any_error)
        }),
    )
}

/// Whether [`Types::encoding`] might say anything but `Yes` of a type that
/// holds this, or of an enum as a key, or whether it is a `Form`.
fn is_suspect(types: &Types, form: Option<DefId>, kind: TyKind<'_>) -> bool {
    match kind {
        TyKind::Scalar(scalar) => scalar == Scalar::Secret,
        TyKind::Void
        | TyKind::Stream(_)
        | TyKind::Query(_)
        | TyKind::Function(..)
        | TyKind::Param(_) => true,
        TyKind::Map(key, _) => !matches!(
            types.kind(key),
            TyKind::Scalar(Scalar::Str | Scalar::Int | Scalar::Date) | TyKind::Id(_)
        ),
        TyKind::Declared(def, _) | TyKind::Recursive(def, _) => {
            Some(def) == form
                || match types.contents(def) {
                    Some(Contents::Table(_)) => true,
                    Some(Contents::Opaque(opaque)) => {
                        opaque.kind != Kind::Data || !opaque.encodable
                    }
                    _ => false,
                }
        }
        _ => false,
    }
}

/// The first `Form` in a type that can be encoded.
///
/// A declaration is read once, as it is written, and a type parameter in it
/// stands for every argument that the declaration was named with. So a type
/// that grows ends here too, and a parameter that no field uses holds nothing,
/// which [`Holds`] does not tell apart.
fn form_in(types: &Types, form: DefId, ty: Ty) -> Option<Found> {
    let mut open = vec![Found::itself(ty)];
    let mut seen = FxHashSet::default();
    let mut named: FxHashMap<DefId, Vec<(&[Ty], Found)>> = FxHashMap::default();
    let mut used: FxHashSet<(DefId, u32)> = FxHashSet::default();
    while let Some(at) = open.pop() {
        if !seen.insert(at.part) {
            continue;
        }
        let part = |part| Found { part, ..at };
        match types.kind(at.part) {
            TyKind::List(item) | TyKind::Nullable(item) | TyKind::Refined(item, _) => {
                open.push(part(item));
            }
            // No key is a `Form`.
            TyKind::Map(_, value) => open.push(part(value)),
            TyKind::Record(fields) => {
                open.extend(fields.iter().rev().map(|field| Found {
                    part: field.ty,
                    within: at.within,
                    field: Some(field.name),
                }));
            }
            TyKind::Declared(def, _) | TyKind::Recursive(def, _) if def == form => {
                return Some(at);
            }
            TyKind::Declared(def, args) | TyKind::Recursive(def, args) => {
                let before = named.entry(def).or_default();
                before.push((args, at));
                let is_first = before.len() == 1;
                let is_used = |(n, _): &(u32, &Ty)| used.contains(&(def, *n));
                let held = (0..).zip(args).filter(is_used);
                open.extend(held.map(|(_, &arg)| part(arg)));
                if !is_first {
                    continue;
                }
                let roots = match types.contents(def) {
                    Some(Contents::Record(record)) => vec![record.fields],
                    Some(Contents::Alias(target)) => vec![*target],
                    Some(Contents::Enum(cases)) => cases.iter().map(|one| one.payload).collect(),
                    Some(Contents::Error(error)) => vec![error.fields],
                    Some(Contents::Table(_) | Contents::Opaque(_)) | None => Vec::new(),
                };
                open.extend(roots.into_iter().rev().map(|part| Found {
                    part,
                    within: Some(def),
                    field: None,
                }));
            }
            TyKind::Param(param) => {
                let ParamOwner::Def(def) = param.owner else {
                    continue;
                };
                used.insert((def, param.index));
                for (args, from) in named.get(&def).into_iter().flatten() {
                    if let Some(&part) = args.get(param.index as usize) {
                        open.push(Found { part, ..*from });
                    }
                }
            }
            _ => {}
        }
    }
    None
}
