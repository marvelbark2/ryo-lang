//! Patterns, and what they bind.

use super::Reader;
use super::parse::{P, Pt};

use ryo_sema::hir::{
    FieldPat, Literal, LiteralKind, LocalId, LocalOrigin, PatId, PatKind, PatLiteral, Rest,
};
use ryo_sema::ty::{Contents, DeclKind, Field, Name, Ty};

/// What a pattern is matched against.
#[derive(Clone, Copy)]
pub(super) struct Against {
    pub(super) ty: Ty,
    /// In a `let`, an optional field may be `null`.
    pub(super) is_let: bool,
    /// Whether it is what an operand of `catch` throws, a fault included.
    pub(super) is_thrown: bool,
    pub(super) origin: LocalOrigin,
}

impl Reader {
    /// Builds a pattern, whose names are in reach from then on.
    pub(super) fn pat(&mut self, pat: &Pt, against: Against) -> PatId {
        let first = self.scope.len();
        self.pat_from(pat, against, first)
    }

    /// `first` is where the names of the whole pattern begin: the sides of an
    /// or-pattern share them.
    fn pat_from(&mut self, pat: &Pt, against: Against, first: usize) -> PatId {
        let span = self.span(pat.at.0, pat.at.1);
        let whole = against.ty;
        let some = self.ty_table().without_null(whole);
        let (ty, kind) = match &pat.kind {
            P::Any => (whole, PatKind::Wildcard),
            P::Error(name, fields) => {
                let error = self.defs[self.show(name.symbol)];
                let ty = self.types().declared(error, &[]);
                let known = self.ty_table().fields(ty).expect("an error").to_vec();
                let fields = self.field_pats(fields, &known, against, first);
                let name = name.span;
                let kind = PatKind::ErrorType {
                    error,
                    name,
                    fields,
                };
                let is_other = against.is_thrown && self.is_library(ty, "Fault");
                (if is_other { ty } else { some }, kind)
            }
            P::Name(name) => match self.defs.get(self.show(name.symbol)) {
                Some(&error) if self.is_library(some, "Error") => {
                    let kind = PatKind::ErrorType {
                        error,
                        name: name.span,
                        fields: Vec::new(),
                    };
                    let ty = self.types().declared(error, &[]);
                    let is_other = against.is_thrown && self.is_library(ty, "Fault");
                    (if is_other { ty } else { some }, kind)
                }
                _ => {
                    let local = self.bind(*name, whole, against.origin, first);
                    (whole, PatKind::Bind(local))
                }
            },
            P::Null => {
                let literal = pat_literal(LiteralKind::Null, false, "null");
                (whole, PatKind::Literal(literal))
            }
            P::Bool(value) => {
                let (kind, text) = if *value {
                    (LiteralKind::True, "true")
                } else {
                    (LiteralKind::False, "false")
                };
                (some, PatKind::Literal(pat_literal(kind, false, text)))
            }
            P::Num(is_negative, text) => {
                let literal = pat_literal(kind_of_number(text), *is_negative, text);
                (some, PatKind::Literal(literal))
            }
            P::Text(text) => {
                let literal = pat_literal(LiteralKind::Str, false, text);
                (some, PatKind::Literal(literal))
            }
            P::Range(low, high, inclusive) => {
                let end = |end: &(bool, String)| pat_literal(kind_of_number(&end.1), end.0, &end.1);
                let kind = PatKind::Range {
                    low: end(low),
                    high: end(high),
                    inclusive: *inclusive,
                };
                (some, kind)
            }
            P::Case(name, fields) => {
                let case = self.case_of(some, *name);
                let known = self.ty_table().payload(some, case).expect("a payload");
                let known = known.to_vec();
                let fields = self.field_pats(fields, &known, against, first);
                let kind = PatKind::Case {
                    case,
                    name: name.span,
                    fields,
                };
                (some, kind)
            }
            P::Record(fields) => {
                let known = self.ty_table().fields(some).expect("a record").to_vec();
                let fields = self.field_pats(fields, &known, against, first);
                (some, PatKind::Record(fields))
            }
            P::List(items, rest) => {
                let element = self.element_of(some).expect("a list");
                let inner = Against {
                    ty: element,
                    ..against
                };
                let items = items.iter().map(|item| self.pat_from(item, inner, first));
                let items = items.collect();
                let rest = rest.map(|((start, end), name)| {
                    let base = self.base(some);
                    let local = name.map(|name| self.bind(name, base, against.origin, first));
                    let span = self.span(start, end);
                    Rest { local, span }
                });
                (some, PatKind::List { items, rest })
            }
            P::Or(sides) => {
                let sides = sides.iter().map(|side| self.pat_from(side, against, first));
                let sides = sides.collect();
                (whole, PatKind::Or(sides))
            }
        };
        self.b().pat(ty, span, kind)
    }

    fn field_pats(
        &mut self,
        fields: &[(Name, Option<Pt>)],
        known: &[Field],
        against: Against,
        first: usize,
    ) -> Vec<FieldPat> {
        let mut pats = Vec::new();
        for (name, pat) in fields {
            let field = known.iter().find(|field| field.name == name.symbol);
            let field = field.unwrap_or_else(|| self.fail("a field of a pattern"));
            let mut ty = field.ty;
            if against.is_let && field.is_optional() {
                ty = self.types().nullable(ty);
            }
            let inner = Against {
                ty,
                is_thrown: false,
                ..against
            };
            let pat = match pat {
                Some(pat) => self.pat_from(pat, inner, first),
                None => {
                    let local = self.bind(*name, ty, against.origin, first);
                    self.b().pat(ty, name.span, PatKind::Bind(local))
                }
            };
            pats.push(FieldPat { name: *name, pat });
        }
        pats
    }

    fn bind(&mut self, name: Name, ty: Ty, origin: LocalOrigin, first: usize) -> LocalId {
        let text = self.show(name.symbol).to_owned();
        let known = self.scope[first..].iter().find(|(known, _)| *known == text);
        if let Some(&(_, local)) = known {
            return local;
        }
        self.local(name, ty, origin)
    }

    pub(super) fn local(&mut self, name: Name, ty: Ty, origin: LocalOrigin) -> LocalId {
        let text = self.show(name.symbol).to_owned();
        let local = self.b().local(name.symbol, ty, name.span, origin);
        self.scope.push((text, local));
        local
    }

    pub(super) fn case_of(&self, ty: Ty, name: Name) -> u32 {
        let types = self.ty_table();
        let base = types.base(types.without_null(ty));
        let cases = types.cases(base).expect("an enum");
        let place = cases.iter().position(|case| case.name == name.symbol);
        place.unwrap_or_else(|| self.fail("a case")) as u32
    }

    /// The fields of an error, or of what the library calls one.
    pub(super) fn fields_of(&self, ty: Ty) -> Vec<Field> {
        let types = self.ty_table();
        let ty = types.resolve(types.without_null(ty));
        let declared = match types.kind(ty) {
            ryo_sema::ty::TyKind::Declared(def, _) => types.contents(def),
            _ => None,
        };
        let fields = match declared {
            Some(Contents::Error(error)) => types.fields(error.fields),
            Some(Contents::Opaque(opaque)) => opaque.fields.and_then(|it| types.fields(it)),
            _ => types.fields(ty),
        };
        fields.unwrap_or_default().to_vec()
    }

    pub(super) fn is_type_name(&self, name: &str) -> bool {
        let def = self.defs.get(name);
        def.is_some_and(|&def| {
            let kind = self.ty_table().decl_kind(def);
            kind.is_some_and(|kind| kind != DeclKind::Error)
        }) || self.params.contains_key(name)
    }
}

/// What a number that is written so is.
pub(super) fn kind_of_number(text: &str) -> LiteralKind {
    let ends = |ends: &[&str]| ends.iter().any(|end| text.ends_with(end));
    if ends(&["f"]) {
        LiteralKind::Float
    } else if ends(&["s", "m", "h", "d"]) {
        LiteralKind::Duration
    } else if ends(&["kb", "mb", "gb"]) {
        LiteralKind::Size
    } else if text.contains('.') {
        LiteralKind::Decimal
    } else {
        LiteralKind::Int
    }
}

pub(super) fn literal(kind: LiteralKind, text: &str) -> Literal {
    Literal {
        kind,
        text: text.into(),
        value: None,
    }
}

fn pat_literal(kind: LiteralKind, negative: bool, text: &str) -> PatLiteral {
    PatLiteral {
        negative,
        literal: literal(kind, text),
    }
}
