//! Expressions with their types, and the conversions between these.

use super::Reader;
use super::parse::{ArmOf, Ex, K, Part, Place, S, St};
use super::pats::{Against, kind_of_number, literal};
use super::tokens::decimal_units;
use ryo_base::Symbol;
use ryo_sema::hir::{
    Arg, ArgParam, ArgValue, Arm, At, BinaryOp, Block, BodyOwner, Branch, Call, CallForm, Callee,
    ContextRef, Conversion, DefKind, ExprId, ExprKind, GivenJob, Handler, LiteralKind, LocalId,
    LocalOrigin, LogicOp, NameRef, Otherwise, Over, PlaceRoot, PlaceStep, Range, RecordEntry,
    StepKind, StmtId, StmtKind, Template, TemplateKind, TemplatePart, Text, UnaryOp, Within,
};
use ryo_sema::ty::{
    Condition, DeclKind, DefId, Name, Number, Param, ParamDefault, ParamForm, ParamOwner, Presence,
    Signature, Ty, TyKind, TypeRef,
};

/// What is asked of an expression.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Want {
    Any,
    /// A value of this type. It says what `.a`, `[]` and `{ … }` are.
    Ty(Ty),
    /// Nothing: the value is let go.
    Unused,
}

impl Want {
    const fn ty(self) -> Option<Ty> {
        match self {
            Want::Ty(ty) => Some(ty),
            Want::Any | Want::Unused => None,
        }
    }
}

/// An argument whose type is not looked at yet.
struct Given<'a> {
    label: Option<Name>,
    ex: Option<&'a Ex>,
    /// The value before the dot.
    ready: Option<ExprId>,
}

impl Reader {
    // ── Whole bodies ───────────────────────────────────────────────────────

    /// The body whose text begins here.
    pub(super) fn whole(&mut self, expected: Option<Ty>) -> ExprId {
        let ex = if self.is_next("{") && self.is_block_of_function() {
            self.block()
        } else {
            self.parse()
        };
        let at = self.at;
        let root = self.root(&ex, expected);
        self.at = at;
        root
    }

    fn is_block_of_function(&self) -> bool {
        use ryo_sema::hir::BodyKind::{Default, Invariant, Let};
        ![Default, Invariant, Let].contains(&self.kind)
    }

    fn root(&mut self, ex: &Ex, expected: Option<Ty>) -> ExprId {
        match expected {
            Some(Ty::VOID) if matches!(ex.kind, K::Block(_)) => self.check(ex, Want::Unused),
            Some(Ty::VOID) => {
                let value = self.check(ex, Want::Unused);
                if [Ty::VOID, Ty::NEVER].contains(&self.ty_of(value)) {
                    value
                } else {
                    self.convert(value, Conversion::Discard, Ty::VOID)
                }
            }
            Some(ty) if !self.ty_table().has_param(ty) => self.given(ex, ty),
            _ => self.check(ex, Want::Any),
        }
    }

    pub(super) fn ty_of(&self, expr: ExprId) -> Ty {
        self.b.as_ref().expect("a body").exprs()[expr].ty
    }

    fn kind_of(&self, expr: ExprId) -> &ExprKind {
        &self.b.as_ref().expect("a body").exprs()[expr].kind
    }

    fn add(&mut self, at: Place, ty: Ty, kind: ExprKind) -> ExprId {
        let span = self.span(at.0, at.1);
        self.b().expr(ty, span, kind)
    }

    /// A value of this type.
    fn given(&mut self, ex: &Ex, ty: Ty) -> ExprId {
        let value = self.check(ex, Want::Ty(ty));
        self.to(value, ty)
    }

    // ── Conversions ────────────────────────────────────────────────────────

    fn convert(&mut self, operand: ExprId, conversion: Conversion, ty: Ty) -> ExprId {
        let span = self.b().exprs()[operand].span;
        let kind = ExprKind::Convert {
            operand,
            conversion,
        };
        self.b().expr(ty, span, kind)
    }

    /// The value as one of the type `want`. In what hands on the value of
    /// something inside, that is converted.
    pub(super) fn to(&mut self, value: ExprId, want: Ty) -> ExprId {
        let from = self.ty_of(value);
        if from == Ty::NEVER || self.is_same(from, want) {
            return value;
        }
        let mut kind = self.kind_of(value).clone();
        match &mut kind {
            ExprKind::Block(Block {
                value: Some(inner), ..
            }) => *inner = self.to(*inner, want),
            ExprKind::If {
                then,
                otherwise: Some(otherwise),
                ..
            } => {
                *then = self.to(*then, want);
                *otherwise = self.to(*otherwise, want);
            }
            ExprKind::If { then, .. } => *then = self.to(*then, want),
            ExprKind::Match { arms, .. } => {
                for arm in arms {
                    arm.body = self.to(arm.body, want);
                }
            }
            ExprKind::Catch { operand, handler } => {
                *operand = self.to(*operand, want);
                match handler {
                    Handler::All { body, .. } => *body = self.to(*body, want),
                    Handler::Arms(arms) => {
                        for arm in arms {
                            arm.body = self.to(arm.body, want);
                        }
                    }
                }
            }
            _ => return self.convert_to(value, from, want),
        }
        let expr = self.b().expr_mut(value);
        (expr.ty, expr.kind) = (want, kind);
        value
    }

    fn convert_to(&mut self, mut value: ExprId, from: Ty, want: Ty) -> ExprId {
        if from == Ty::NULL {
            return self.convert(value, Conversion::Nullable, want);
        }
        let is_nullable = self.ty_table().is_nullable(from);
        let own = self.ty_table().without_null(from);
        let some = self.ty_table().without_null(want);
        let wrap = |reader: &mut Reader, ty: Ty| {
            if is_nullable {
                reader.types().nullable(ty)
            } else {
                ty
            }
        };
        if !self.is_same(own, some) {
            let (base, to) = (self.base(own), self.base(some));
            let has_conditions = self.ty_table().conditions(some).len() > 0;
            let is_refined = self.ty_table().conditions(own).len() > 0;
            if self.is_loose(own, some, 0) {
                let ty = wrap(self, some);
                value = self.convert(value, Conversion::Unrefine, ty);
            } else {
                if (base, to) == (Ty::INT, Ty::DECIMAL) {
                    if self.widen(value) {
                        return self.to(value, want);
                    }
                    if is_refined {
                        let ty = wrap(self, base);
                        value = self.convert(value, Conversion::Unrefine, ty);
                    }
                    let ty = wrap(self, to);
                    value = self.convert(value, Conversion::IntToDecimal, ty);
                } else if self.is_library(some, "Error") && self.error_of(own).is_some() {
                    let ty = wrap(self, some);
                    value = self.convert(value, Conversion::ToError, ty);
                } else if matches!(self.ty_table().kind(to), TyKind::Id(_)) {
                    let ty = wrap(self, some);
                    value = self.convert(value, Conversion::RowToId, ty);
                } else if !self.is_same(base, to) {
                    let conversion = self.of_record(own, to);
                    let ty = wrap(self, to);
                    value = self.convert(value, conversion, ty);
                }
                if has_conditions {
                    let proved = self.is_proved(value, some);
                    let ty = wrap(self, some);
                    value = self.convert(value, Conversion::Refine { proved }, ty);
                }
            }
        }
        if self.ty_table().is_nullable(want) && !is_nullable {
            value = self.convert(value, Conversion::Nullable, want);
        }
        value
    }

    fn of_record(&mut self, own: Ty, to: Ty) -> Conversion {
        let have = self.fields_of(own);
        let need = self.fields_of(to);
        let has = |fields: &[ryo_sema::ty::Field], name| fields.iter().any(|f| f.name == name);
        let gone = have.iter().filter(|field| !has(&need, field.name));
        let dropped: Vec<Symbol> = gone.map(|field| field.name).collect();
        let mut filled = Vec::new();
        for field in need.iter().filter(|field| !has(&have, field.name)) {
            if let Presence::Default(site) = field.presence() {
                self.need_site(site);
                filled.push(field.name);
            } else {
                assert!(field.is_optional(), "a field is missing");
            }
        }
        let types = self.ty_table();
        assert!(
            !have.is_empty() && !need.is_empty(),
            "no {} from a {}",
            types.show(to),
            types.show(own)
        );
        Conversion::Record { dropped, filled }
    }

    fn need_site(&mut self, site: ryo_sema::ty::SiteUse) {
        let (site, args) = self.ty_table().used_site(site);
        let args = args.to_vec();
        self.need(BodyOwner::Site(site), &args);
    }

    /// Whether `to` is `from` with conditions left out at most.
    fn is_loose(&self, from: Ty, to: Ty, depth: u8) -> bool {
        if self.is_same(from, to) || depth > 8 {
            return true;
        }
        let types = self.ty_table();
        let (a, b) = (types.conditions(from), types.conditions(to));
        if b.len() > 0 && !a.eq(b) {
            return false;
        }
        let (from, to) = (types.base(from), types.base(to));
        let depth = depth + 1;
        match (types.kind(from), types.kind(to)) {
            _ if self.is_same(from, to) => true,
            (TyKind::List(a), TyKind::List(b)) | (TyKind::Nullable(a), TyKind::Nullable(b)) => {
                self.is_loose(a, b, depth)
            }
            (TyKind::Map(k, v), TyKind::Map(l, w)) => {
                self.is_loose(k, l, depth) && self.is_loose(v, w, depth)
            }
            _ => {
                let (have, need) = (types.fields(from), types.fields(to));
                let is_error = self.error_of(from).is_some() || self.is_library(to, "Error");
                have.zip(need)
                    .filter(|_| !is_error)
                    .is_some_and(|(have, need)| {
                        have.len() == need.len()
                            && have.iter().zip(need).all(|(a, b)| {
                                a.name == b.name
                                    && a.is_optional() == b.is_optional()
                                    && self.is_loose(a.ty, b.ty, depth)
                            })
                    })
            }
        }
    }

    /// Makes a number that is written a `decimal` or a `float` by itself.
    fn widen(&mut self, value: ExprId) -> bool {
        self.retype_number(value, Ty::DECIMAL)
    }

    fn retype_number(&mut self, value: ExprId, ty: Ty) -> bool {
        let is_number = match self.kind_of(value) {
            ExprKind::Literal(it) => match it.kind {
                LiteralKind::Int => true,
                LiteralKind::Decimal => ty != Ty::INT,
                _ => false,
            },
            &ExprKind::Unary {
                op: UnaryOp::Neg,
                operand,
            } => self.retype_number(operand, ty),
            _ => false,
        };
        if is_number {
            self.b().expr_mut(value).ty = ty;
        }
        is_number
    }

    /// Whether it is a literal that was measured.
    fn is_proved(&self, value: ExprId, ty: Ty) -> bool {
        let (is_negative, inner) = match self.kind_of(value) {
            &ExprKind::Unary { operand, .. } => (true, operand),
            _ => (false, value),
        };
        let ExprKind::Literal(it) = self.kind_of(inner) else {
            return false;
        };
        let base = self.base(ty);
        let holds = self
            .ty_table()
            .conditions(ty)
            .all(|condition| match condition {
                Condition::Range {
                    low,
                    high,
                    inclusive,
                } => {
                    let own = super::types::number(base, &it.text, is_negative);
                    let is_above = low.is_none_or(|low| low <= own);
                    let is_below = |high: Number| if *inclusive { own <= high } else { own < high };
                    is_above && high.is_none_or(is_below)
                }
                Condition::Count { low, high, .. } => {
                    let count = it.text.chars().count() as i64 - 2;
                    low.is_none_or(|low| low <= count) && high.is_none_or(|high| count <= high)
                }
                Condition::Scale(places) => {
                    decimal_units(&it.text) % 10_i128.pow(18 - u32::from(*places)) == 0
                }
                Condition::Pattern(_) => true,
                Condition::Invariant(_) => false,
            });
        assert!(holds, "{} is no value of its type", it.text);
        true
    }

    /// The type in which two values meet.
    fn join(&mut self, a: Ty, b: Ty) -> Ty {
        if a == Ty::NEVER || a == b {
            return b;
        }
        if b == Ty::NEVER {
            return a;
        }
        let types = self.ty_table();
        let is_nullable = types.is_nullable(a) || types.is_nullable(b);
        let (x, y) = (types.without_null(a), types.without_null(b));
        let joined = if [a, b].contains(&Ty::NULL) {
            if a == Ty::NULL { y } else { x }
        } else if self.is_same(x, y) || self.is_loose(y, x, 0) {
            x
        } else if self.is_loose(x, y, 0) {
            y
        } else {
            match (self.base(x), self.base(y)) {
                (Ty::DECIMAL, _) | (_, Ty::DECIMAL) => Ty::DECIMAL,
                (base, other) if self.is_same(base, other) => base,
                _ => self.fail("two types that meet"),
            }
        };
        if is_nullable || [a, b].contains(&Ty::NULL) {
            self.types().nullable(joined)
        } else {
            joined
        }
    }

    // ── Expressions ────────────────────────────────────────────────────────

    fn check(&mut self, ex: &Ex, want: Want) -> ExprId {
        let at = ex.at;
        let some = want.ty().map(|ty| self.ty_table().without_null(ty));
        let before = self.at;
        // Where a mistake is told from.
        self.at = at.0;
        let value = self.check_kind(ex, at, want, some);
        self.at = before;
        value
    }

    fn check_kind(&mut self, ex: &Ex, at: Place, want: Want, some: Option<Ty>) -> ExprId {
        match &ex.kind {
            K::Num(text) => {
                let kind = kind_of_number(text);
                let ty = match (kind, some.map(|ty| self.base(ty))) {
                    (LiteralKind::Int, Some(ty @ (Ty::DECIMAL | Ty::FLOAT))) => ty,
                    (LiteralKind::Decimal, Some(Ty::FLOAT)) | (LiteralKind::Float, _) => Ty::FLOAT,
                    (LiteralKind::Decimal, _) => Ty::DECIMAL,
                    (LiteralKind::Duration, _) => Ty::DURATION,
                    _ => Ty::INT,
                };
                self.add(at, ty, ExprKind::Literal(literal(kind, text)))
            }
            K::Text(text) => {
                let (kind, name) = match text.split('"').next() {
                    Some("re") => (LiteralKind::Regex, "Regex"),
                    Some("cron") => (LiteralKind::Cron, "Cron"),
                    _ if text.starts_with('\'') => (LiteralKind::RawStr, ""),
                    _ => (LiteralKind::Str, ""),
                };
                let mut ty = Ty::STR;
                if let Some(&def) = self.defs.get(name) {
                    ty = self.types().declared(def, &[]);
                } else if let Some(some) = some
                    && (self.is_library(some, "Path") || self.is_library(some, "Url"))
                {
                    ty = some;
                }
                self.add(at, ty, ExprKind::Literal(literal(kind, text)))
            }
            K::Template(parts) => {
                let parts = parts.iter().map(|part| match part {
                    Part::Text((start, end)) => TemplatePart::Text(Text {
                        text: self.text[*start..*end].into(),
                        value: None,
                        span: self.span(*start, *end),
                    }),
                    Part::Hole(ex) => TemplatePart::Hole(self.check(ex, Want::Any)),
                });
                let parts = parts.collect();
                let kind = TemplateKind::Str;
                self.add(at, Ty::STR, ExprKind::Template(Template { kind, parts }))
            }
            K::Bool(value) => {
                let (kind, text) = if *value {
                    (LiteralKind::True, "true")
                } else {
                    (LiteralKind::False, "false")
                };
                self.add(at, Ty::BOOL, ExprKind::Literal(literal(kind, text)))
            }
            K::Null => self.add(
                at,
                Ty::NULL,
                ExprKind::Literal(literal(LiteralKind::Null, "null")),
            ),
            K::Name(name) => self.name(at, *name, some),
            K::Case(name) => {
                let ty = some.unwrap_or_else(|| self.fail("a case of an unknown enum"));
                let ty = self.ty_table().base(ty);
                let case = self.case_of(ty, *name);
                self.add(at, ty, ExprKind::Name(NameRef::Case(case)))
            }
            K::Receiver => {
                let (_, local) = self
                    .scope
                    .iter()
                    .rfind(|(name, _)| name == "?")
                    .expect("it");
                self.read(at, *local)
            }
            K::Unary(UnaryOp::Not, operand) => {
                let op = UnaryOp::Not;
                let operand = self.given(operand, Ty::BOOL);
                self.add(at, Ty::BOOL, ExprKind::Unary { op, operand })
            }
            K::Unary(op, operand) => {
                let wanted = some.map(|ty| self.base(ty));
                let operand = self.check(operand, wanted.map_or(Want::Any, Want::Ty));
                let ty = self.ty_of(operand);
                let ty = self.ty_table().base(ty);
                let operand = self.to(operand, ty);
                self.add(at, ty, ExprKind::Unary { op: *op, operand })
            }
            K::Binary(op, left, right) => self.binary(at, *op, left, right),
            K::Logic(LogicOp::Coalesce, left, right) => {
                // What is refined is the whole.
                let left = match want {
                    Want::Ty(ty) if self.base(ty) == self.ty_table().without_null(ty) => {
                        self.check(left, want)
                    }
                    _ => self.check(left, Want::Any),
                };
                let own = self.ty_table().without_null(self.ty_of(left));
                let right = self.check(right, Want::Ty(own));
                let ty = self.join(own, self.ty_of(right));
                if self.ty_table().without_null(ty) == Ty::DECIMAL {
                    self.widen(right);
                }
                let nullable = self.types().nullable(ty);
                let left = self.to(left, nullable);
                let right = self.to(right, ty);
                let op = LogicOp::Coalesce;
                self.add(at, ty, ExprKind::Logic { op, left, right })
            }
            K::Logic(op, left, right) => {
                let left = self.given(left, Ty::BOOL);
                let right = self.given(right, Ty::BOOL);
                let op = *op;
                self.add(at, Ty::BOOL, ExprKind::Logic { op, left, right })
            }
            K::Range(..) => self.fail("a range is no value"),
            K::In(value, within) => self.within(at, value, within),
            K::Is(value, pat) => {
                let value = self.check(value, Want::Any);
                let against = Against {
                    ty: self.ty_of(value),
                    is_let: false,
                    is_thrown: false,
                    origin: LocalOrigin::Pattern,
                };
                let pat = self.pat(pat, against);
                self.add(at, Ty::BOOL, ExprKind::Is { value, pat })
            }
            K::Throw(thrown) => {
                let thrown = self.check(thrown, Want::Any);
                self.add(at, Ty::NEVER, ExprKind::Throw(thrown))
            }
            K::NotNull(operand) => {
                let operand = self.check(operand, Want::Any);
                let ty = self.ty_table().without_null(self.ty_of(operand));
                self.add(at, ty, ExprKind::Narrow(operand))
            }
            K::Field(subject, name) => self.field(at, subject, *name, some),
            K::Safe(subject, access) => {
                let subject = self.check(subject, Want::Any);
                let some = self.ty_table().without_null(self.ty_of(subject));
                let symbol = self.types().name("?");
                let span = self.b().exprs()[subject].span;
                let first = self.scope.len();
                let receiver = self.local(Name { symbol, span }, some, LocalOrigin::Receiver);
                let access = self.check(access, Want::Any);
                self.scope.truncate(first);
                let ty = self.ty_of(access);
                let ty = self.types().nullable(ty);
                let kind = ExprKind::Safe {
                    subject,
                    receiver,
                    access,
                };
                self.add(at, ty, kind)
            }
            K::Index(subject, index) => self.index(at, subject, index),
            K::Call(callee, args) => self.call(at, callee, args, some),
            K::Record(entries) => {
                let ty = some.unwrap_or_else(|| self.fail("a record of an unknown type"));
                self.record(at, self.ty_table().base(ty), entries)
            }
            K::List(items) => {
                let element = some.and_then(|ty| self.element_of(ty));
                let mut values = Vec::new();
                let mut own = Ty::NEVER;
                for item in items {
                    let value = self.check(item, element.map_or(Want::Any, Want::Ty));
                    if element.is_none() {
                        own = self.join(own, self.ty_of(value));
                    }
                    values.push(value);
                }
                let element = element.unwrap_or(own);
                let values = values.into_iter().map(|value| self.to(value, element));
                let values = values.collect();
                let ty = self.types().list(element);
                self.add(at, ty, ExprKind::List(values))
            }
            K::Map(entries) => {
                let known = some.map(|ty| self.base(ty));
                let known = known.and_then(|base| match self.ty_table().kind(base) {
                    TyKind::Map(key, value) => Some((base, key, value)),
                    _ => None,
                });
                let Some((base, key, value)) = known else {
                    return self.map_of_its_own(at, entries);
                };
                let entries = entries
                    .iter()
                    .map(|(own, given)| (self.given(own, key), self.given(given, value)));
                let entries = entries.collect();
                self.add(at, base, ExprKind::Map(entries))
            }
            K::Block(stmts) => self.check_block(at, stmts, want),
            K::If(cond, then, otherwise) => {
                let first = self.scope.len();
                let cond = self.given(cond, Ty::BOOL);
                let then = self.check(then, want);
                self.scope.truncate(first);
                let otherwise = otherwise.as_ref().map(|ex| self.check(ex, want));
                let ty = match otherwise {
                    Some(otherwise) => self.meet(&[then, otherwise], want),
                    None if want == Want::Unused || self.ty_of(then) == Ty::VOID => Ty::VOID,
                    None => {
                        let ty = self.ty_of(then);
                        self.types().nullable(ty)
                    }
                };
                let into = |reader: &mut Reader, branch: ExprId| match want {
                    Want::Unused => branch,
                    _ => reader.to(branch, ty),
                };
                let then = if ty == Ty::VOID {
                    then
                } else {
                    into(self, then)
                };
                let otherwise = otherwise.map(|branch| into(self, branch));
                let kind = ExprKind::If {
                    cond,
                    then,
                    otherwise,
                };
                self.add(at, ty, kind)
            }
            K::Match(subject, arms) => {
                let subject = self.check(subject, Want::Any);
                let against = Against {
                    ty: self.ty_of(subject),
                    is_let: false,
                    is_thrown: false,
                    origin: LocalOrigin::Pattern,
                };
                let mut made = self.arms_of(arms, against, want);
                let bodies: Vec<ExprId> = made.iter().map(|arm| arm.body).collect();
                let ty = self.meet(&bodies, want);
                if want != Want::Unused {
                    for arm in &mut made {
                        arm.body = self.to(arm.body, ty);
                    }
                }
                let arms = made;
                self.add(at, ty, ExprKind::Match { subject, arms })
            }
            K::Catch(operand, name, body) => {
                let mut operand = self.check(operand, want);
                let first = self.scope.len();
                let error = name.map(|name| {
                    let error = self.defs["Error"];
                    let ty = self.types().declared(error, &[]);
                    self.local(name, ty, LocalOrigin::Catch)
                });
                let mut body = self.check(body, want);
                self.scope.truncate(first);
                let ty = self.meet(&[operand, body], want);
                if want != Want::Unused {
                    operand = self.to(operand, ty);
                    body = self.to(body, ty);
                }
                let handler = Handler::All { error, body };
                self.add(at, ty, ExprKind::Catch { operand, handler })
            }
            K::CatchArms(operand, arms) => {
                let mut operand = self.check(operand, want);
                let error = self.defs["Error"];
                let against = Against {
                    ty: self.types().declared(error, &[]),
                    is_let: false,
                    is_thrown: true,
                    origin: LocalOrigin::Pattern,
                };
                let mut arms = self.arms_of(arms, against, want);
                let mut values = vec![operand];
                values.extend(arms.iter().map(|arm| arm.body));
                let ty = self.meet(&values, want);
                if want != Want::Unused {
                    operand = self.to(operand, ty);
                    for arm in &mut arms {
                        arm.body = self.to(arm.body, ty);
                    }
                }
                let handler = Handler::Arms(arms);
                self.add(at, ty, ExprKind::Catch { operand, handler })
            }
            K::For(names, over, body) => self.run_over(at, names, over, body),
            K::Lambda(params, body) => self.function(at, params, body, some),
        }
    }

    fn arms_of(&mut self, arms: &[ArmOf], against: Against, want: Want) -> Vec<Arm> {
        let mut made = Vec::new();
        for arm in arms {
            let first = self.scope.len();
            let pat = self.pat(&arm.pat, against);
            let guard = arm.guard.as_ref().map(|guard| self.given(guard, Ty::BOOL));
            let body = self.check(&arm.body, want);
            self.scope.truncate(first);
            let span = self.span(arm.at.0, arm.at.1);
            made.push(Arm {
                pat,
                guard,
                body,
                span,
            });
        }
        made
    }

    /// The type that the values of branches come together in.
    fn meet(&mut self, branches: &[ExprId], want: Want) -> Ty {
        let types: Vec<Ty> = branches.iter().map(|&branch| self.ty_of(branch)).collect();
        if types.iter().all(|&ty| ty == Ty::NEVER) {
            return Ty::NEVER;
        }
        if want == Want::Unused {
            return Ty::VOID;
        }
        if let Want::Ty(ty) = want
            && !self.ty_table().has_param(ty)
        {
            return ty;
        }
        types.into_iter().fold(Ty::NEVER, |a, b| self.join(a, b))
    }

    fn read(&mut self, at: Place, local: LocalId) -> ExprId {
        let ty = self.b().locals()[local].ty;
        self.add(at, ty, ExprKind::Local(local))
    }

    fn local_named(&self, name: Symbol) -> Option<LocalId> {
        let name = self.show(name);
        let found = self.scope.iter().rfind(|(known, _)| known == name);
        found.map(|(_, local)| *local)
    }

    fn name(&mut self, at: Place, name: Name, want: Option<Ty>) -> ExprId {
        if let Some(local) = self.local_named(name.symbol) {
            return self.read(at, local);
        }
        if let Some(def) = self.owner
            && self.ty_table().decl_kind(def).is_some()
        {
            let args: Vec<Ty> = self
                .ty_table()
                .decl_params(def)
                .to_vec()
                .iter()
                .map(|param| self.params[self.show(*param)])
                .collect();
            let ty = self.types().declared(def, &args);
            let fields = self.fields_of(ty);
            if let Some(field) = fields.iter().find(|field| field.name == name.symbol) {
                let ty = self.read_as(field.ty, field.is_optional());
                return self.add(at, ty, ExprKind::OwnField(name.symbol));
            }
        }
        let text = self.show(name.symbol).to_owned();
        if text == "request" {
            let def = self.defs["Request"];
            let ty = self.types().declared(def, &[]);
            let kind = NameRef::Context(ContextRef::Request);
            return self.add(at, ty, ExprKind::Name(kind));
        }
        if let Some(&def) = self.defs.get(&text) {
            match &self.program().def(def).kind {
                DefKind::Let(decl) => {
                    let ty = decl.ty.expect("a type");
                    return self.add(at, ty, ExprKind::Name(NameRef::Let(def)));
                }
                DefKind::Context(decl) => {
                    let ty = decl.ty.ty;
                    let kind = NameRef::Context(ContextRef::Def(def));
                    return self.add(at, ty, ExprKind::Name(kind));
                }
                DefKind::Function(decl) => {
                    let signature = decl.signature.clone();
                    let owner = ParamOwner::Def(def);
                    let (ty, type_args) = self.as_value(&signature, owner, want);
                    self.need(BodyOwner::Def(def), &type_args);
                    let kind = NameRef::Function { def, type_args };
                    return self.add(at, ty, ExprKind::Name(kind));
                }
                _ => {}
            }
        }
        let n = self.entries.iter().position(|entry| entry.name == text);
        let n = n.unwrap_or_else(|| self.fail("a name"));
        self.entry_as_value(at, n, want)
    }

    fn entry_as_value(&mut self, at: Place, n: usize, want: Option<Ty>) -> ExprId {
        self.use_entry(n);
        let entry = self.entries[n].entry;
        let signature = self.entries[n].known.signature.clone();
        let (ty, type_args) = self.as_value(&signature, ParamOwner::Entry(entry), want);
        self.need_entry(n, &type_args, &[]);
        let kind = NameRef::Entry { entry, type_args };
        self.add(at, ty, ExprKind::Name(kind))
    }

    /// The function type of a function that is not called.
    fn as_value(
        &mut self,
        signature: &Signature,
        owner: ParamOwner,
        want: Option<Ty>,
    ) -> (Ty, Vec<Ty>) {
        let params: Vec<Ty> = signature.params.iter().filter_map(Param::ty).collect();
        let result = signature.result.ty().expect("a result");
        let mut known = vec![None; signature.type_params.len()];
        if let Some((wanted, back)) = want.and_then(|ty| self.function_of(ty)) {
            for (&param, given) in params.iter().zip(wanted) {
                self.unify(param, given, &mut known);
            }
            self.unify(result, back, &mut known);
        }
        let params: Vec<Ty> = params
            .iter()
            .map(|&ty| self.put(ty, owner, &known))
            .collect();
        let result = self.put(result, owner, &known);
        let args = known.into_iter().map(|ty| ty.expect("a type argument"));
        let args = args.collect();
        (self.types().function(&params, result), args)
    }

    fn read_as(&mut self, ty: Ty, is_optional: bool) -> Ty {
        if is_optional {
            self.types().nullable(ty)
        } else {
            ty
        }
    }

    fn binary(&mut self, at: Place, op: BinaryOp, left: &Ex, right: &Ex) -> ExprId {
        use BinaryOp::{Add, Div, Eq, Ge, Gt, Le, Lt, Mul, Ne, Rem, Sub};
        let mut left = self.check(left, Want::Any);
        let own = self.ty_of(left);
        let hint = match op {
            Eq | Ne => Want::Ty(own),
            _ => Want::Any,
        };
        let mut right = self.check(right, hint);
        let other = self.ty_of(right);
        let compares = matches!(op, Eq | Ne | Lt | Le | Gt | Ge);
        if own == Ty::NULL || other == Ty::NULL {
            return self.add(at, Ty::BOOL, ExprKind::Binary { op, left, right });
        }
        if own == Ty::NEVER || other == Ty::NEVER {
            let ty = if compares { Ty::BOOL } else { Ty::INT };
            return self.add(at, ty, ExprKind::Binary { op, left, right });
        }
        // A number that is written takes the type of the other side.
        let (a, b) = (self.base(own), self.base(other));
        if [Ty::DECIMAL, Ty::FLOAT].contains(&b) && a != b {
            self.retype_number(left, b);
        }
        if [Ty::DECIMAL, Ty::FLOAT].contains(&a) && a != b {
            self.retype_number(right, a);
        }
        if compares {
            let ty = self.join(self.ty_of(left), self.ty_of(right));
            left = self.to(left, ty);
            right = self.to(right, ty);
            return self.add(at, Ty::BOOL, ExprKind::Binary { op, left, right });
        }
        let (a, b) = (self.base(self.ty_of(left)), self.base(self.ty_of(right)));
        let (l, r, ty) = match (op, a, b) {
            (Add | Sub | Mul | Rem, Ty::INT, Ty::INT) => (a, b, Ty::INT),
            (Div, Ty::INT, Ty::INT) | (Div, Ty::DURATION, Ty::DURATION) => (a, b, Ty::DECIMAL),
            (_, Ty::DECIMAL, _) | (_, _, Ty::DECIMAL) => (Ty::DECIMAL, Ty::DECIMAL, Ty::DECIMAL),
            (Sub, Ty::TIME, Ty::TIME) => (a, b, Ty::DURATION),
            (Mul, Ty::INT, Ty::DURATION) => (a, b, Ty::DURATION),
            (Mul | Div, Ty::DURATION, Ty::INT) => (a, b, a),
            _ => (a, b, a),
        };
        left = self.to(left, l);
        right = self.to(right, r);
        self.add(at, ty, ExprKind::Binary { op, left, right })
    }

    fn within(&mut self, at: Place, value: &Ex, within: &Ex) -> ExprId {
        if let K::Range(low, high, inclusive) = &within.kind {
            let value = self.check(value, Want::Any);
            let low = self.check(low, Want::Any);
            let high = self.check(high, Want::Any);
            let mut ty = self.ty_of(value);
            for end in [low, high] {
                if self.base(ty) == Ty::DECIMAL {
                    self.widen(end);
                }
                ty = self.join(ty, self.ty_of(end));
            }
            let value = self.to(value, ty);
            let within = Within::Range(Range {
                low: self.to(low, ty),
                high: self.to(high, ty),
                inclusive: *inclusive,
            });
            return self.add(at, Ty::BOOL, ExprKind::In { value, within });
        }
        let values = self.check(within, Want::Any);
        let base = self.base(self.ty_of(values));
        let element = match self.ty_table().kind(base) {
            TyKind::List(element) => element,
            TyKind::Map(key, _) => key,
            _ => self.fail("a list or a map"),
        };
        let mut value = self.check(value, Want::Ty(element));
        let own = self.ty_of(value);
        let is_wider = self.base(own) == Ty::DECIMAL && self.base(element) == Ty::INT
            || self.ty_table().is_nullable(own) && !self.ty_table().is_nullable(element);
        if !is_wider && !self.is_loose(element, own, 0) {
            value = self.to(value, element);
        }
        let within = Within::Values(values);
        self.add(at, Ty::BOOL, ExprKind::In { value, within })
    }

    fn field(&mut self, at: Place, subject: &Ex, name: Name, want: Option<Ty>) -> ExprId {
        if let K::Name(first) = &subject.kind
            && self.local_named(first.symbol).is_none()
        {
            let text = self.show(first.symbol).to_owned();
            if self.is_type_name(&text) {
                let ty = self.type_at(subject.at.0);
                let case = self.case_of(ty, name);
                return self.add(at, ty, ExprKind::Name(NameRef::Case(case)));
            }
            let full = format!("{text}.{}", self.show(name.symbol));
            if let Some(n) = self.entries.iter().position(|entry| entry.name == full) {
                return self.entry_as_value(at, n, want);
            }
        }
        let subject = self.check(subject, Want::Any);
        let ty = self.ty_of(subject);
        let name = name.symbol;
        let fields = self.fields_of(ty);
        let ty = match fields.iter().find(|field| field.name == name) {
            Some(field) => self.read_as(field.ty, field.is_optional()),
            // Every error has these.
            None => match self.show(name) {
                "status" => Ty::INT,
                "name" | "message" => Ty::STR,
                _ => self.fail("a field"),
            },
        };
        self.add(at, ty, ExprKind::Field { subject, name })
    }

    /// A map whose type is that of its entries.
    fn map_of_its_own(&mut self, at: Place, entries: &[(Ex, Ex)]) -> ExprId {
        let (mut key, mut value) = (Ty::NEVER, Ty::NEVER);
        let mut made = Vec::new();
        for (own, given) in entries {
            let (own, given) = (self.check(own, Want::Any), self.check(given, Want::Any));
            key = self.join(key, self.ty_of(own));
            value = self.join(value, self.ty_of(given));
            made.push((own, given));
        }
        let made = made.into_iter();
        let entries = made.map(|(own, given)| (self.to(own, key), self.to(given, value)));
        let entries = entries.collect();
        let ty = self.types().map(key, value);
        self.add(at, ty, ExprKind::Map(entries))
    }

    /// The type that is written at this place, up to a bracket: what follows
    /// one are arguments.
    fn type_at(&mut self, start: usize) -> Ty {
        let end = self.text[start..].find('(').map(|end| start + end);
        let head = self.text[..end.unwrap_or(self.text.len())].into();
        let text = std::mem::replace(&mut self.text, head);
        let before = std::mem::replace(&mut self.at, start);
        let ty = self.ty().ty;
        self.at = before;
        self.text = text;
        ty
    }

    fn index(&mut self, at: Place, subject: &Ex, index: &Ex) -> ExprId {
        let subject = self.check(subject, Want::Any);
        let base = self.base(self.ty_of(subject));
        if let K::Range(low, high, inclusive) = &index.kind {
            let range = Range {
                low: self.given(low, Ty::INT),
                high: self.given(high, Ty::INT),
                inclusive: *inclusive,
            };
            let kind = ExprKind::Index {
                subject,
                at: At::Range(range),
            };
            return self.add(at, base, kind);
        }
        let (index, ty) = match self.ty_table().kind(base) {
            TyKind::List(element) => (self.given(index, Ty::INT), element),
            TyKind::Map(key, value) => {
                let index = self.given(index, key);
                (index, self.types().nullable(value))
            }
            _ => self.fail("a list or a map"),
        };
        let kind = ExprKind::Index {
            subject,
            at: At::One(index),
        };
        self.add(at, ty, kind)
    }

    fn record(&mut self, at: Place, ty: Ty, entries: &[(Option<Name>, Ex)]) -> ExprId {
        let known = self
            .ty_table()
            .constructor_fields(ty)
            .expect("a record")
            .to_vec();
        let mut made = Vec::new();
        let mut has = vec![false; known.len()];
        for (name, ex) in entries {
            let Some(name) = name else {
                let value = self.check(ex, Want::Any);
                for own in self.fields_of(self.ty_of(value)) {
                    if let Some(n) = known.iter().position(|field| field.name == own.name) {
                        // One that may be absent gives none that must be there.
                        has[n] |= !own.is_optional() || known[n].is_optional();
                    }
                }
                made.push(RecordEntry::Spread(value));
                continue;
            };
            let n = known.iter().position(|field| field.name == name.symbol);
            let n = n.unwrap_or_else(|| self.fail("a field"));
            has[n] = true;
            let ty = known[n].ty;
            let value = self.given(ex, ty);
            made.push(RecordEntry::Field { name: *name, value });
        }
        let defaults = self.left_out(&known, &has);
        let entries = made;
        self.add(at, ty, ExprKind::Record { entries, defaults })
    }

    fn left_out(&mut self, known: &[ryo_sema::ty::Field], has: &[bool]) -> Vec<u32> {
        let mut defaults = Vec::new();
        for ((n, field), has) in (0..).zip(known).zip(has) {
            if let (Presence::Default(site), false) = (field.presence(), has) {
                self.need_site(site);
                defaults.push(n);
            }
        }
        defaults
    }

    // ── Calls ──────────────────────────────────────────────────────────────

    fn call(
        &mut self,
        at: Place,
        callee: &Ex,
        args: &[(Option<Name>, Ex)],
        want: Option<Ty>,
    ) -> ExprId {
        let given: Vec<Given<'_>> = args
            .iter()
            .map(|(label, ex)| Given {
                label: *label,
                ex: Some(ex),
                ready: None,
            })
            .collect();
        match &callee.kind {
            K::Name(name)
                if self.local_named(name.symbol).is_none() && !self.is_let(name.symbol) =>
            {
                let text = self.show(name.symbol).to_owned();
                self.call_name(
                    at,
                    *name,
                    (&text, callee.at.0),
                    given,
                    CallForm::Plain,
                    want,
                )
            }
            K::Case(name) => {
                let ty = want.unwrap_or_else(|| self.fail("a case of an unknown enum"));
                let ty = self.ty_table().base(ty);
                self.construct_case(at, ty, *name, &given)
            }
            K::Field(subject, name) => {
                if let K::Name(first) = &subject.kind
                    && self.local_named(first.symbol).is_none()
                {
                    let text = self.show(first.symbol).to_owned();
                    let own = self.show(name.symbol).to_owned();
                    let is_type = self.is_type_name(&text)
                        || ["int", "decimal", "float", "bool", "date"].contains(&text.as_str());
                    if is_type {
                        let ty = self.type_at(subject.at.0);
                        return match own.as_str() {
                            "parse" => {
                                let value = self.given(&args[0].1, Ty::STR);
                                self.finish_call(
                                    at,
                                    ty,
                                    Callee::Parse(ty),
                                    vec![(0, None, value)],
                                    *name,
                                )
                            }
                            "cases" => {
                                let list = self.types().list(ty);
                                self.finish_call(at, list, Callee::Cases(ty), Vec::new(), *name)
                            }
                            _ => self.construct_case(at, ty, *name, &given),
                        };
                    }
                    let full = format!("{text}.{own}");
                    if self.entries.iter().any(|entry| entry.name == full) {
                        return self.call_name(at, *name, (&full, 0), given, CallForm::Plain, want);
                    }
                }
                self.call_method(at, subject, *name, given, want)
            }
            _ => {
                let function = self.check(callee, Want::Any);
                self.call_value(at, function, &given)
            }
        }
    }

    /// Whether a name is that of a `let` of the program.
    fn is_let(&self, name: Symbol) -> bool {
        let def = self.defs.get(self.show(name));
        def.is_some_and(|&def| matches!(self.program().def(def).kind, DefKind::Let(_)))
    }

    fn call_value(&mut self, at: Place, function: ExprId, given: &[Given<'_>]) -> ExprId {
        let (params, result) = self
            .function_of(self.ty_of(function))
            .unwrap_or_else(|| self.fail("a function"));
        let name = self.b().exprs()[function].span;
        let args = (0..).zip(params).zip(given).map(|((n, ty), arg)| Arg {
            param: ArgParam::Position(n),
            label: None,
            value: ArgValue::Expr(self.given(arg.ex.expect("an argument"), ty)),
        });
        let call = Call {
            args: args.collect(),
            callee: Callee::Value(function),
            defaults: Vec::new(),
            form: CallForm::Plain,
            name,
        };
        self.add(at, result, ExprKind::Call(call))
    }

    /// `x.f(y)`, where `f` is a function or a field that holds one.
    fn call_method<'a>(
        &mut self,
        at: Place,
        subject: &'a Ex,
        name: Name,
        mut given: Vec<Given<'a>>,
        want: Option<Ty>,
    ) -> ExprId {
        let text = self.show(name.symbol).to_owned();
        let is_updating = self.entries.iter().any(|entry| {
            let first = entry.known.signature.params.first();
            entry.name == text
                && matches!(first, Some(p) if matches!(p.form, ParamForm::Updated(_)))
        });
        let ready = if is_updating {
            None
        } else {
            let value = self.check(subject, Want::Any);
            let fields = self.fields_of(self.ty_of(value));
            if let Some(field) = fields.iter().find(|field| field.name == name.symbol) {
                let ty = self.read_as(field.ty, field.is_optional());
                let end = name.span.range.end() as usize;
                let kind = ExprKind::Field {
                    subject: value,
                    name: name.symbol,
                };
                let function = self.add((at.0, end), ty, kind);
                return self.call_value(at, function, &given);
            }
            Some(value)
        };
        given.insert(
            0,
            Given {
                label: None,
                ex: Some(subject),
                ready,
            },
        );
        self.call_name(at, name, (&text, 0), given, CallForm::Dot, want)
    }

    /// `text` is the whole name, with where it begins if it can be a type's.
    fn call_name(
        &mut self,
        at: Place,
        name: Name,
        (text, type_at): (&str, usize),
        mut given: Vec<Given<'_>>,
        form: CallForm,
        want: Option<Ty>,
    ) -> ExprId {
        let converted = match text {
            "int" => Some((Ty::INT, None)),
            "decimal" => Some((Ty::DECIMAL, Some(Ty::INT))),
            "float" => Some((Ty::FLOAT, Some(Ty::INT))),
            "str" => Some((Ty::STR, None)),
            _ => None,
        };
        if let Some((ty, _)) = converted {
            let value = self.check(given[0].ex.expect("an argument"), Want::Any);
            let own = self.ty_of(value);
            let base = self.ty_table().base(own);
            let value = if ty == Ty::STR {
                value
            } else {
                self.to(value, base)
            };
            return self.finish_call(at, ty, Callee::Convert, vec![(0, None, value)], name);
        }
        if let Some(&def) = self.defs.get(text) {
            match self.ty_table().decl_kind(def) {
                Some(DeclKind::Error) => {
                    let ty = self.types().declared(def, &[]);
                    let known = self.fields_of(ty);
                    return self.construct(at, ty, Callee::Error(def), &known, name, &given);
                }
                Some(_) => {
                    let ty = self.type_at(type_at);
                    let known = self.ty_table().constructor_fields(ty).expect("a record");
                    let known = known.to_vec();
                    return self.construct(at, ty, Callee::Record(ty), &known, name, &given);
                }
                None => {}
            }
            let (signature, is_job) = match &self.program().def(def).kind {
                DefKind::Function(decl) => (decl.signature.clone(), false),
                DefKind::Job(decl) => (decl.signature.clone(), true),
                _ => self.fail("a function"),
            };
            let owner = ParamOwner::Def(def);
            let made = self.arguments(&signature, owner, &mut given, want);
            for &param in &made.defaults {
                let ParamDefault::Site(site) = signature.params[param as usize].default else {
                    unreachable!("a default");
                };
                self.need(BodyOwner::Site(site), &made.type_args);
            }
            self.need(BodyOwner::Def(def), &made.type_args);
            let type_args = made.type_args;
            let callee = if is_job {
                Callee::Job(def)
            } else {
                Callee::Function { def, type_args }
            };
            let call = Call {
                callee,
                args: made.args,
                defaults: made.defaults,
                form,
                name: name.span,
            };
            return self.add(at, made.result, ExprKind::Call(call));
        }
        self.call_entry(at, name, text, given, form, want)
    }

    fn call_entry(
        &mut self,
        at: Place,
        name: Name,
        text: &str,
        mut given: Vec<Given<'_>>,
        form: CallForm,
        want: Option<Ty>,
    ) -> ExprId {
        let named = |(n, entry): (usize, &super::Entry)| (entry.name == text).then_some(n);
        let all: Vec<usize> = self.entries.iter().enumerate().filter_map(named).collect();
        let n = match all[..] {
            [] => self.fail("a function"),
            [n] => n,
            _ => {
                // The first argument says which of them it is.
                let first = &mut given[0];
                let value = match first.ready {
                    Some(value) => value,
                    None => self.check(first.ex.expect("an argument"), Want::Any),
                };
                first.ready = Some(value);
                let own = self.base(self.ty_of(value));
                let takes = |n: &&usize| {
                    let param = &self.entries[**n].known.signature.params[0];
                    param.ty().is_some_and(|ty| self.is_alike(ty, own))
                };
                *all.iter()
                    .find(takes)
                    .unwrap_or_else(|| self.fail("an overload"))
            }
        };
        self.use_entry(n);
        let entry = self.entries[n].entry;
        let signature = self.entries[n].known.signature.clone();
        let is_updating = matches!(
            signature.params.first().map(|param| &param.form),
            Some(ParamForm::Updated(_))
        );
        let owner = ParamOwner::Entry(entry);
        let mut place = None;
        let mut known = Vec::new();
        if is_updating {
            let receiver = given.remove(0);
            let made = self.place_of(receiver.ex.expect("a variable"));
            known = vec![None; signature.type_params.len()];
            let ty = signature.params[0].ty().expect("a type");
            self.unify(ty, self.base(made.ty()), &mut known);
            place = Some(made);
        }
        let made = self.arguments_from(&signature, owner, &mut given, want, known);
        for &param in &made.defaults {
            self.need(BodyOwner::EntryDefault { entry, param }, &made.type_args);
        }
        self.need_entry(n, &made.type_args, &made.choices);
        let call = Call {
            callee: Callee::Library {
                entry,
                type_args: made.type_args,
                job: made.job,
                choices: made.choices,
            },
            args: made.args,
            defaults: made.defaults,
            form,
            name: name.span,
        };
        let kind = match place {
            Some(place) => ExprKind::Update { place, call },
            None => ExprKind::Call(call),
        };
        self.add(at, made.result, kind)
    }

    /// The body of an entry that is written in Ryo.
    fn need_entry(&mut self, n: usize, args: &[Ty], choices: &[(u32, Ty)]) {
        let entry = self.entries[n].entry;
        if let Some(def) = ryo_sema::calls::acts::written_in_ryo(self.program(), entry) {
            let args = args
                .iter()
                .copied()
                .chain(choices.iter().map(|(_, ty)| *ty));
            let args: Vec<Ty> = args.collect();
            self.need(BodyOwner::Def(def), &args);
        }
    }

    /// Whether two types are of one kind, whatever is in them.
    fn is_alike(&self, ty: Ty, given: Ty) -> bool {
        let types = self.ty_table();
        match (types.kind(ty), types.kind(given)) {
            (TyKind::Param(_), _)
            | (TyKind::List(_), TyKind::List(_))
            | (TyKind::Map(..), TyKind::Map(..)) => true,
            _ => ty == given,
        }
    }

    fn construct_case(&mut self, at: Place, ty: Ty, name: Name, given: &[Given<'_>]) -> ExprId {
        let case = self.case_of(ty, name);
        let known = self
            .ty_table()
            .payload(ty, case)
            .expect("a payload")
            .to_vec();
        self.construct(at, ty, Callee::Case(case), &known, name, given)
    }

    fn construct(
        &mut self,
        at: Place,
        ty: Ty,
        callee: Callee,
        known: &[ryo_sema::ty::Field],
        name: Name,
        given: &[Given<'_>],
    ) -> ExprId {
        let mut has = vec![false; known.len()];
        let mut args = Vec::new();
        for arg in given {
            let n = match arg.label {
                Some(label) => known.iter().position(|field| field.name == label.symbol),
                None => has.iter().position(|has| !has),
            };
            let n = n.unwrap_or_else(|| self.fail("an argument"));
            has[n] = true;
            let ty = known[n].ty;
            let value = self.given(arg.ex.expect("an argument"), ty);
            args.push(Arg {
                param: ArgParam::Param(n as u32),
                label: arg.label,
                value: ArgValue::Expr(value),
            });
        }
        let defaults = self.left_out(known, &has);
        let call = Call {
            callee,
            args,
            defaults,
            form: CallForm::Plain,
            name: name.span,
        };
        self.add(at, ty, ExprKind::Call(call))
    }

    fn finish_call(
        &mut self,
        at: Place,
        ty: Ty,
        callee: Callee,
        args: Vec<(u32, Option<Name>, ExprId)>,
        name: Name,
    ) -> ExprId {
        let args = args.into_iter().map(|(n, label, value)| Arg {
            param: ArgParam::Param(n),
            label,
            value: ArgValue::Expr(value),
        });
        let call = Call {
            callee,
            args: args.collect(),
            defaults: Vec::new(),
            form: CallForm::Plain,
            name: name.span,
        };
        self.add(at, ty, ExprKind::Call(call))
    }

    fn arguments(
        &mut self,
        signature: &Signature,
        owner: ParamOwner,
        given: &mut [Given<'_>],
        want: Option<Ty>,
    ) -> Made {
        let known = vec![None; signature.type_params.len()];
        self.arguments_from(signature, owner, given, want, known)
    }

    /// Finds the parameter of each argument, and what the type parameters
    /// stand for.
    fn arguments_from(
        &mut self,
        signature: &Signature,
        owner: ParamOwner,
        given: &mut [Given<'_>],
        want: Option<Ty>,
        mut known: Vec<Option<Ty>>,
    ) -> Made {
        let params = &signature.params;
        known.resize(signature.type_params.len(), None);
        let mut has: Vec<bool> = params
            .iter()
            .map(|param| matches!(param.form, ParamForm::Updated(_) | ParamForm::ContextRest))
            .collect();
        let (mut args, mut choices) = (Vec::new(), Vec::new());
        let mut job: Option<(DefId, Signature, Vec<bool>)> = None;
        // The types, once all type arguments are known.
        let mut to: Vec<(usize, Ty)> = Vec::new();
        for arg in given {
            let labelled = |label: Name| params.iter().position(|p| p.name.symbol == label.symbol);
            let free =
                || (0..params.len()).find(|&n| !has[n] || params[n].form == ParamForm::JobRest);
            let n = match arg.label {
                Some(label) => labelled(label),
                None => free(),
            };
            let rest = || {
                params
                    .iter()
                    .position(|param| param.form == ParamForm::JobRest)
            };
            let ex = arg.ex.expect("an argument");
            let Some(n) = n
                .filter(|&n| params[n].form != ParamForm::JobRest)
                .or_else(rest)
            else {
                // The only one left that takes a label is a context.
                let label = arg.label.unwrap_or_else(|| self.fail("an argument"));
                let def = self.defs[self.show(label.symbol)];
                let DefKind::Context(decl) = &self.program().def(def).kind else {
                    self.fail("a context");
                };
                let ty = decl.ty.ty;
                args.push(Arg {
                    param: ArgParam::Context(ContextRef::Def(def)),
                    label: arg.label,
                    value: ArgValue::Expr(self.given(ex, ty)),
                });
                continue;
            };
            has[n] = true;
            let mut param = ArgParam::Param(n as u32);
            let value = match &params[n].form {
                ParamForm::Value(ty) => {
                    let hint = self.put(*ty, owner, &known);
                    let value = match arg.ready {
                        Some(value) => value,
                        None => self.check(ex, Want::Ty(hint)),
                    };
                    self.unify(*ty, self.ty_of(value), &mut known);
                    to.push((args.len(), *ty));
                    ArgValue::Expr(value)
                }
                ParamForm::Choice(members) => {
                    let value = self.check(ex, Want::Any);
                    let own = self.ty_of(value);
                    let member = members.iter().find(|&&ty| self.is_same(ty, self.base(own)));
                    let member = *member.unwrap_or_else(|| self.fail("a member"));
                    choices.push((n as u32, member));
                    ArgValue::Expr(self.to(value, member))
                }
                ParamForm::Type(place) => {
                    let ty = self.type_at(ex.at.0);
                    known[*place as usize] = Some(ty);
                    let span = self.span(ex.at.0, ex.at.1);
                    ArgValue::Type(TypeRef { ty, span })
                }
                ParamForm::Job => {
                    let K::Name(name) = &ex.kind else {
                        self.fail("a job");
                    };
                    let def = self.defs[self.show(name.symbol)];
                    let signature = self.program().def(def).kind.signature();
                    let signature = signature.expect("a job").clone();
                    let count = signature.params.len();
                    job = Some((def, signature, vec![false; count]));
                    let span = name.span;
                    ArgValue::Job { def, span }
                }
                ParamForm::JobRest => {
                    let (_, signature, has) = job.as_mut().expect("a job before");
                    let of = |label: Name| {
                        let own = |param: &Param| param.name.symbol == label.symbol;
                        signature.params.iter().position(own)
                    };
                    let n = match arg.label {
                        Some(label) => of(label),
                        None => has.iter().position(|has| !has),
                    };
                    let n = n.expect("a parameter of the job");
                    has[n] = true;
                    param = ArgParam::JobParam(n as u32);
                    let ty = signature.params[n].ty().expect("a value");
                    ArgValue::Expr(self.given(ex, ty))
                }
                ParamForm::Updated(_) | ParamForm::ContextRest => self.fail("a value"),
            };
            args.push(Arg {
                param,
                label: arg.label,
                value,
            });
        }
        let result = signature.result.ty().expect("a result");
        if let Some(want) = want {
            self.unify(result, want, &mut known);
        }
        // One that only parameters mention that are left out stands for nothing.
        let type_args: Vec<Ty> = known
            .iter()
            .map(|known| known.unwrap_or(Ty::PLACEHOLDER))
            .collect();
        for (n, ty) in to {
            let ty = self.types().substitute(ty, owner, &type_args);
            let ArgValue::Expr(value) = args[n].value else {
                unreachable!("a value");
            };
            args[n].value = ArgValue::Expr(self.to(value, ty));
        }
        let defaults = (0..)
            .zip(params)
            .zip(&has)
            .filter_map(|((n, param), has)| (!has && param.default.is_some()).then_some(n));
        let defaults = defaults.collect();
        let job = job.map(|(def, signature, has)| {
            let mut defaults = Vec::new();
            for ((n, param), has) in (0..).zip(&signature.params).zip(has) {
                if let (false, ParamDefault::Site(site)) = (has, param.default) {
                    self.need(BodyOwner::Site(site), &[]);
                    defaults.push(n);
                }
            }
            GivenJob { def, defaults }
        });
        Made {
            args,
            defaults,
            result: self.types().substitute(result, owner, &type_args),
            type_args,
            choices,
            job,
        }
    }

    // ── Places, loops, functions ───────────────────────────────────────────

    fn place_of(&mut self, ex: &Ex) -> ryo_sema::hir::Place {
        let mut path = Vec::new();
        let mut first = ex;
        loop {
            match &first.kind {
                K::Field(subject, _) | K::Index(subject, _) => {
                    path.push(first);
                    first = subject;
                }
                K::Name(_) => break,
                _ => self.fail("a place"),
            }
        }
        let K::Name(name) = &first.kind else {
            unreachable!("a name");
        };
        let local = self.local_named(name.symbol);
        let local = local.unwrap_or_else(|| self.fail("a variable"));
        let root_ty = self.b().locals()[local].ty;
        let mut ty = root_ty;
        let mut steps = Vec::new();
        for step in path.into_iter().rev() {
            let kind = match &step.kind {
                K::Field(_, name) => {
                    let fields = self.fields_of(ty);
                    let field = fields.iter().find(|field| field.name == name.symbol);
                    let field = field.unwrap_or_else(|| self.fail("a field"));
                    ty = self.read_as(field.ty, field.is_optional());
                    StepKind::Field(name.symbol)
                }
                K::Index(_, index) => {
                    let base = self.base(ty);
                    let (key, inner) = match self.ty_table().kind(base) {
                        TyKind::List(element) => (Ty::INT, element),
                        TyKind::Map(key, value) => (key, value),
                        _ => self.fail("a list or a map"),
                    };
                    ty = inner;
                    StepKind::Index(self.given(index, key))
                }
                _ => unreachable!("a step"),
            };
            let span = self.span(step.at.0, step.at.1);
            steps.push(PlaceStep { kind, ty, span });
        }
        ryo_sema::hir::Place {
            root: PlaceRoot::Local(local),
            root_ty,
            steps,
            root_span: self.span(first.at.0, first.at.1),
            span: self.span(ex.at.0, ex.at.1),
        }
    }

    fn run_over(&mut self, at: Place, names: &[Name], over: &Ex, body: &Ex) -> ExprId {
        let (over, types) = if let K::Range(low, high, inclusive) = &over.kind {
            let range = Range {
                low: self.given(low, Ty::INT),
                high: self.given(high, Ty::INT),
                inclusive: *inclusive,
            };
            (Over::Range(range), vec![Ty::INT])
        } else {
            let over = self.check(over, Want::Any);
            let base = self.base(self.ty_of(over));
            match self.ty_table().kind(base) {
                TyKind::List(element) if names.len() == 1 => (Over::List(over), vec![element]),
                TyKind::List(element) => (Over::List(over), vec![Ty::INT, element]),
                TyKind::Map(key, value) => (Over::Map(over), vec![key, value]),
                TyKind::Stream(item) => (Over::Stream(over), vec![item]),
                TyKind::Query(item) => (Over::Query(over), vec![item]),
                _ => self.fail("a sequence"),
            }
        };
        assert_eq!(names.len(), types.len(), "the names of a loop");
        let first = self.scope.len();
        let names = names.iter().zip(types);
        let names = names.map(|(&name, ty)| self.local(name, ty, LocalOrigin::For));
        let names = names.collect();
        let body = self.check(body, Want::Unused);
        self.scope.truncate(first);
        let kind = ExprKind::For {
            over,
            names,
            body,
            yields: false,
        };
        self.add(at, Ty::VOID, kind)
    }

    fn function(
        &mut self,
        at: Place,
        params: &[(Name, Option<TypeRef>)],
        body: &Ex,
        want: Option<Ty>,
    ) -> ExprId {
        let wanted = want.and_then(|ty| self.function_of(ty));
        let first = self.scope.len();
        let mut locals = Vec::new();
        let mut types = Vec::new();
        for (n, (name, ty)) in params.iter().enumerate() {
            let own = ty.map(|ty| ty.ty);
            let ty = own.or_else(|| wanted.as_ref().map(|(params, _)| params[n]));
            let ty = ty.unwrap_or_else(|| self.fail("the type of a parameter"));
            types.push(ty);
            locals.push(self.local(*name, ty, LocalOrigin::Lambda(n as u32)));
        }
        let result = wanted.map(|(_, result)| result);
        let result = result.filter(|&ty| !self.ty_table().has_param(ty));
        let before = std::mem::replace(&mut self.result, result);
        let body = self.root(body, result);
        self.result = before;
        self.scope.truncate(first);
        let result = result.unwrap_or_else(|| self.ty_of(body));
        let span = self.span(at.0, at.1);
        let lambda = self.b().lambda(locals, body, result, span);
        let ty = self.types().function(&types, result);
        self.add(at, ty, ExprKind::Lambda(lambda))
    }

    // ── Statements ─────────────────────────────────────────────────────────

    fn check_block(&mut self, at: Place, stmts: &[St], want: Want) -> ExprId {
        let first = self.scope.len();
        let mut made = Vec::new();
        let mut value = None;
        for (n, stmt) in stmts.iter().enumerate() {
            match &stmt.kind {
                S::Ex(ex) if n + 1 == stmts.len() => value = Some(self.check(ex, want)),
                _ => made.push(self.statement_of(stmt)),
            }
        }
        self.scope.truncate(first);
        let last = made
            .last()
            .map(|&stmt| &self.b.as_ref().expect("a body").stmts()[stmt].kind);
        let ends = matches!(
            last,
            Some(StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue)
        );
        let ty = match value {
            Some(value) => match (self.ty_of(value), want) {
                (Ty::NEVER, _) => Ty::NEVER,
                (_, Want::Unused) => Ty::VOID,
                (ty, _) => ty,
            },
            None if ends => Ty::NEVER,
            None => Ty::VOID,
        };
        let stmts = made;
        self.add(at, ty, ExprKind::Block(Block { stmts, value }))
    }

    fn statement_of(&mut self, stmt: &St) -> StmtId {
        let first = self.scope.len();
        let kind = match &stmt.kind {
            S::Let(pat, ty, value) => {
                let value = match ty {
                    Some(ty) => self.given(value, ty.ty),
                    None => self.check(value, Want::Any),
                };
                self.scope.truncate(first);
                let against = Against {
                    ty: ty.map_or_else(|| self.ty_of(value), |ty| ty.ty),
                    is_let: true,
                    is_thrown: false,
                    origin: LocalOrigin::Let,
                };
                let pat = self.pat(pat, against);
                let ty = *ty;
                StmtKind::Let { pat, ty, value }
            }
            S::Var(name, ty, value) => {
                let value = match ty {
                    Some(ty) => self.given(value, ty.ty),
                    None => {
                        let value = self.check(value, Want::Any);
                        let base = self.ty_of(value);
                        self.to(value, base)
                    }
                };
                self.scope.truncate(first);
                let own = ty.map_or_else(|| self.ty_of(value), |ty| ty.ty);
                let local = self.local(*name, own, LocalOrigin::Var);
                let ty = *ty;
                StmtKind::Var { local, ty, value }
            }
            S::Assign(place, op, value) => {
                let place = self.place_of(place);
                let ty = place.ty();
                let value = match op {
                    None => self.given(value, ty),
                    Some(op) => {
                        let base = self.base(ty);
                        let value = self.check(value, Want::Ty(base));
                        let other = match (op, base) {
                            (BinaryOp::Mul | BinaryOp::Div, Ty::DURATION) => Ty::INT,
                            (_, Ty::TIME) => Ty::DURATION,
                            _ => base,
                        };
                        self.to(value, other)
                    }
                };
                let op = *op;
                StmtKind::Assign { place, op, value }
            }
            S::While(cond, body) => {
                let cond = self.given(cond, Ty::BOOL);
                let body = self.check(body, Want::Unused);
                StmtKind::While { cond, body }
            }
            S::Return(None) => StmtKind::Return(None),
            S::Return(Some(value)) => {
                let value = match self.result {
                    Some(ty) if ty != Ty::VOID => self.given(value, ty),
                    _ => self.check(value, Want::Any),
                };
                StmtKind::Return(Some(value))
            }
            S::Break => StmtKind::Break,
            S::Continue => StmtKind::Continue,
            S::Require(cond, otherwise) => {
                let cond = self.given(cond, Ty::BOOL);
                // The statements behind it have its names, and the error does not.
                let names = self.scope.split_off(first);
                let otherwise = match otherwise {
                    None => Otherwise::Bare,
                    Some(ex) => {
                        let value = self.check(ex, Want::Any);
                        if self.ty_of(value) == Ty::STR {
                            Otherwise::Message(value)
                        } else {
                            Otherwise::Error(value)
                        }
                    }
                };
                self.scope.truncate(first);
                self.scope.extend(names);
                StmtKind::Require { cond, otherwise }
            }
            S::Defer(ex) => StmtKind::Defer(self.check(ex, Want::Unused)),
            S::Parallel(branches) => {
                let mut made = Vec::new();
                for (at, pat, ex) in branches {
                    let before = self.result.take();
                    let unused = pat.is_none().then_some(Ty::VOID);
                    let body = self.root(ex, unused);
                    self.result = before;
                    let result = unused.unwrap_or_else(|| self.ty_of(body));
                    let span = self.span(ex.at.0, ex.at.1);
                    let lambda = self.b().lambda(Vec::new(), body, result, span);
                    let span = self.span(at.0, at.1);
                    made.push((pat, lambda, result, span));
                }
                self.scope.truncate(first);
                let branches = made.into_iter().map(|(pat, lambda, ty, span)| Branch {
                    pat: pat.as_ref().map(|pat| {
                        let against = Against {
                            ty,
                            is_let: true,
                            is_thrown: false,
                            origin: LocalOrigin::Let,
                        };
                        self.pat(pat, against)
                    }),
                    ty: None,
                    lambda,
                    span,
                });
                StmtKind::Parallel(branches.collect())
            }
            S::Ex(ex) => {
                let value = self.check(ex, Want::Unused);
                self.scope.truncate(first);
                StmtKind::Expr(value)
            }
        };
        let names_last = matches!(
            stmt.kind,
            S::Let(..) | S::Var(..) | S::Require(..) | S::Parallel(_)
        );
        if !names_last {
            self.scope.truncate(first);
        }
        let span = self.span(stmt.at.0, stmt.at.1);
        self.b().stmt(span, kind)
    }
}

struct Made {
    args: Vec<Arg>,
    defaults: Vec<u32>,
    result: Ty,
    type_args: Vec<Ty>,
    choices: Vec<(u32, Ty)>,
    job: Option<GivenJob>,
}
