//! Types as they are written, and what is asked of them.

use super::Reader;
use super::tokens::{Tok, decimal_units, micros};
use ryo_sema::ty::{
    Condition, DeclKind, DefId, Field, FloatBits, Number, ParamOwner, Presence, Ty, TyKind, TypeRef,
};

impl Reader {
    pub(super) fn ty(&mut self) -> TypeRef {
        let start = self.here();
        let mut ty = self.atom();
        while self.eat("?") {
            ty = self.types().nullable(ty);
        }
        let span = self.span(start, self.at);
        TypeRef { ty, span }
    }

    fn atom(&mut self) -> Ty {
        let (tok, text, span) = self.next();
        let ty = match text.as_str() {
            "[" => {
                let element = self.ty().ty;
                self.expect("]");
                self.types().list(element)
            }
            "{" => {
                let mut fields = Vec::new();
                while !self.eat("}") {
                    let name = self.word().symbol;
                    let presence = if self.eat("?") {
                        Presence::Optional
                    } else {
                        Presence::Required
                    };
                    self.expect(":");
                    let ty = self.ty().ty;
                    fields.push(Field::new(name, ty, presence));
                    self.eat(",");
                }
                self.types().record(&fields)
            }
            "(" => {
                let mut params = Vec::new();
                while !self.eat(")") {
                    params.push(self.ty().ty);
                    self.eat(",");
                }
                if !self.eat("->") {
                    return params[0];
                }
                let result = self.ty().ty;
                return self.types().function(&params, result);
            }
            name if tok == Tok::Word => self.named(name),
            _ => panic!("a type at {}", self.place(span)),
        };
        self.refined(ty)
    }

    fn named(&mut self, name: &str) -> Ty {
        let mut args = Vec::new();
        if self.eat("<") {
            while !self.eat(">") {
                args.push(self.ty().ty);
                self.eat(",");
            }
        }
        match (name, &args[..]) {
            ("bool", _) => Ty::BOOL,
            ("int", _) => Ty::INT,
            ("decimal", _) => Ty::DECIMAL,
            ("float", _) => Ty::FLOAT,
            ("str", _) => Ty::STR,
            ("bytes", _) => Ty::BYTES,
            ("time", _) => Ty::TIME,
            ("date", _) => Ty::DATE,
            ("duration", _) => Ty::DURATION,
            ("json", _) => Ty::JSON,
            ("html", _) => Ty::HTML,
            ("secret", _) => Ty::SECRET,
            ("void", _) => Ty::VOID,
            ("never", _) => Ty::NEVER,
            ("id", &[row]) => self.types().id(row),
            ("map", &[key, value]) => self.types().map(key, value),
            ("stream", &[item]) => self.types().stream(item),
            ("query", &[row]) => self.types().query(row),
            _ => {
                if let Some(&ty) = self.params.get(name) {
                    return ty;
                }
                let Some(&def) = self.defs.get(name) else {
                    self.fail(&format!("no type is called {name}"));
                };
                self.types().declared(def, &args)
            }
        }
    }

    /// `(1..5)` right behind a type.
    fn refined(&mut self, ty: Ty) -> Ty {
        if !self.text[self.at..].starts_with('(') {
            return ty;
        }
        self.expect("(");
        let base = self.ty_table().base(ty);
        let mut conditions = Vec::new();
        while !self.eat(")") {
            let (tok, text) = self.peek();
            if tok == Tok::Text {
                self.next();
                let pattern = text.trim_start_matches("re").trim_matches('"').to_owned();
                conditions.push(Condition::Pattern(self.types().name(&pattern)));
            } else if self.eat("scale") {
                self.expect(":");
                conditions.push(Condition::Scale(self.next().1.parse().expect("a scale")));
            } else {
                let low = self.bound(base);
                let inclusive = !self.eat("..<");
                assert!(!inclusive || self.eat(".."));
                let high = self.bound(base);
                conditions.push(if is_number(base) {
                    Condition::Range {
                        low,
                        high,
                        inclusive,
                    }
                } else {
                    let count = |bound: Option<Number>| match bound {
                        Some(Number::Int(count)) => Some(count),
                        _ => None,
                    };
                    Condition::Count {
                        low: count(low),
                        high: count(high),
                        inclusive,
                    }
                });
            }
            self.eat(",");
        }
        self.types().refined(ty, &conditions)
    }

    fn bound(&mut self, base: Ty) -> Option<Number> {
        let is_negative = self.eat("-");
        let (tok, text) = self.peek();
        (tok == Tok::Number).then(|| {
            self.next();
            number(base, &text, is_negative)
        })
    }

    /// `<A, B>` of a declaration, if there is one.
    pub(super) fn angle(&mut self) -> Vec<String> {
        let mut names = Vec::new();
        if self.eat("<") {
            while !self.eat(">") {
                names.push(self.next().1);
                self.eat(",");
            }
        }
        names
    }

    // ── What a type is ─────────────────────────────────────────────────────

    pub(super) fn base(&self, ty: Ty) -> Ty {
        let types = self.ty_table();
        types.base(types.without_null(ty))
    }

    pub(super) fn is_same(&self, a: Ty, b: Ty) -> bool {
        let types = self.ty_table();
        a == b || types.try_identity(a).is_some() && types.try_identity(a) == types.try_identity(b)
    }

    /// Whether it is the library's type with this name.
    pub(super) fn is_library(&self, ty: Ty, name: &str) -> bool {
        ryo_sema::calls::acts::is_library_type(self.program(), ty, name)
    }

    pub(super) fn error_of(&self, ty: Ty) -> Option<DefId> {
        let types = self.ty_table();
        match types.kind(types.resolve(ty)) {
            TyKind::Declared(def, _) if types.decl_kind(def) == Some(DeclKind::Error) => Some(def),
            _ => None,
        }
    }

    /// The parameters and the result of a function type.
    pub(super) fn function_of(&self, ty: Ty) -> Option<(Vec<Ty>, Ty)> {
        match self.ty_table().kind(self.base(ty)) {
            TyKind::Function(params, result) => Some((params.to_vec(), result)),
            _ => None,
        }
    }

    pub(super) fn element_of(&self, ty: Ty) -> Option<Ty> {
        match self.ty_table().kind(self.base(ty)) {
            TyKind::List(element) => Some(element),
            _ => None,
        }
    }

    // ── Type parameters ────────────────────────────────────────────────────

    /// The type with what is known of the parameters put in.
    pub(super) fn put(&mut self, ty: Ty, owner: ParamOwner, known: &[Option<Ty>]) -> Ty {
        if known.is_empty() || !self.ty_table().has_param(ty) {
            return ty;
        }
        // One that is not known stays what it is.
        let mut args: Vec<Ty> = known.iter().map(|_| Ty::PLACEHOLDER).collect();
        let types = self.ty_table();
        let mut pending = vec![ty];
        while let Some(ty) = pending.pop() {
            if let TyKind::Param(param) = types.kind(ty) {
                args[param.index as usize] = ty;
            } else if types.has_param(ty) {
                types.each_part(ty, &mut |part| pending.push(part));
            }
        }
        for (arg, known) in args.iter_mut().zip(known) {
            *arg = known.unwrap_or(*arg);
        }
        self.types().substitute(ty, owner, &args)
    }

    /// Finds out what the parameters in `ty` stand for, from a type that is
    /// given for it.
    pub(super) fn unify(&self, ty: Ty, given: Ty, known: &mut [Option<Ty>]) {
        let types = self.ty_table();
        if !types.has_param(ty) || given == Ty::NULL || given == Ty::NEVER {
            return;
        }
        match (types.kind(ty), types.kind(types.resolve(given))) {
            (TyKind::Param(param), _) => {
                let known = &mut known[param.index as usize];
                if known.is_none() && !types.has_param(given) && given != Ty::VOID {
                    *known = Some(given);
                } else if known.is_none() && given == Ty::VOID {
                    *known = Some(Ty::VOID);
                }
            }
            (TyKind::Nullable(some), _) => self.unify(some, types.without_null(given), known),
            (TyKind::Refined(base, _), _) => self.unify(base, given, known),
            (_, TyKind::Refined(base, _)) => self.unify(ty, base, known),
            (TyKind::List(a), TyKind::List(b))
            | (TyKind::Stream(a), TyKind::Stream(b))
            | (TyKind::Query(a), TyKind::Query(b)) => self.unify(a, b, known),
            (TyKind::Map(k, v), TyKind::Map(l, w)) => {
                self.unify(k, l, known);
                self.unify(v, w, known);
            }
            (TyKind::Function(params, result), TyKind::Function(others, other)) => {
                for (&a, &b) in params.iter().zip(others) {
                    self.unify(a, b, known);
                }
                self.unify(result, other, known);
            }
            (TyKind::Declared(def, args), TyKind::Declared(other, others)) if def == other => {
                for (&a, &b) in args.iter().zip(others) {
                    self.unify(a, b, known);
                }
            }
            _ => {}
        }
    }
}

pub(super) fn is_number(base: Ty) -> bool {
    [Ty::INT, Ty::DECIMAL, Ty::FLOAT, Ty::DURATION].contains(&base)
}

pub(super) fn number(base: Ty, text: &str, is_negative: bool) -> Number {
    let sign = if is_negative { -1 } else { 1 };
    match base {
        Ty::DECIMAL => Number::Decimal(decimal_units(text) * i128::from(sign)),
        Ty::FLOAT => {
            let value: f64 = text.trim_end_matches('f').parse().expect("a float");
            let value = value * f64::from(sign as i32);
            Number::Float(FloatBits::new(value).expect("a float"))
        }
        Ty::DURATION => Number::Duration(micros(text) * sign),
        _ => Number::Int(text.replace('_', "").parse::<i64>().expect("an int") * sign),
    }
}
