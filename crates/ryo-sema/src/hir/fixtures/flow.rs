//! The second half of [`Pen`]: calls, control flow, patterns, statements,
//! data and markup.

use super::super::*;
use super::pen::{A, Given, Pen};
use super::read::{EntryPlace, Tok, token};
use crate::ty::{
    Contents, DeclKind, DefId, EntryRef, Field, Name, ParamForm, ParamOwner, Presence, TableKey,
    Ty, TyKind, TypeParam, TypeRef, Types,
};
use ryo_base::{Span, Symbol};

/// How a call names what it calls.
enum Named {
    Def(DefId),
    Entries(Vec<EntryRef>),
}

/// The names and types of the parameters of a callee, and which have a
/// default.
struct Slot {
    name: Symbol,
    ty: Option<Ty>,
    default: bool,
    /// Whether it may be missing: an optional field, or `...job` and the like.
    optional: bool,
    /// Whether it is `...job` or `...context`.
    rest: bool,
}

impl Pen {
    // ── Arguments ──────────────────────────────────────────────────────────

    /// `label: value`.
    pub(super) fn l(&self, label: Name, value: impl Into<A>) -> A {
        A {
            label: Some(label),
            ..value.into()
        }
    }

    /// The name of a type as an argument.
    pub(super) fn tyarg(&self, name: &str) -> Given {
        let span = self.take(name);
        let at = self.at.get();
        self.at.set(span.start() as usize);
        let ty = self.ty();
        assert_eq!(self.at.get(), at, "{name}");
        Given::Type(ty)
    }

    /// The name of a type as the type of a key: a table's stands for its id
    /// (§5.13(5)).
    pub(super) fn key_type(&self, name: &str) -> Given {
        let Given::Type(mut of) = self.tyarg(name) else {
            unreachable!()
        };
        of.ty = self.types(|t| match t.row_table(of.ty) {
            Some(_) => t.id(of.ty),
            None => of.ty,
        });
        Given::Type(of)
    }

    /// The name of a job as an argument.
    pub(super) fn job(&self, name: &str) -> Given {
        Given::Job(self.seen(None, name), self.take(name))
    }

    fn slots_of(&self, fields: &[Field]) -> Vec<Slot> {
        fields
            .iter()
            .map(|field| Slot {
                name: field.name,
                ty: Some(field.ty),
                default: matches!(field.presence(), Presence::Default(_)),
                optional: field.presence() == Presence::Optional,
                rest: false,
            })
            .collect()
    }

    /// Gives each argument its parameter and type, and finds the defaults
    /// that run.
    fn place_args(&self, slots: &[Slot], args: Vec<A>, first: usize) -> (Vec<Arg>, Vec<u32>) {
        let mut taken = vec![false; slots.len()];
        let mut placed = Vec::new();
        let mut next = first;
        for arg in args {
            let n = match arg.label {
                Some(label) => slots
                    .iter()
                    .position(|slot| slot.name == label.symbol)
                    .unwrap_or_else(|| panic!("no parameter at {}", self.place())),
                None if arg.trailing => slots.len() - 1,
                None => next,
            };
            next = n + 1;
            taken[n] = true;
            let value = match arg.given {
                Given::Expr(expr) => {
                    ArgValue::Expr(slots[n].ty.map_or(expr, |ty| self.to(expr, ty)))
                }
                Given::Type(ty) => ArgValue::Type(ty),
                Given::Job(def, span) => ArgValue::Job { def, span },
            };
            let param = ArgParam::Param(u32::try_from(n).unwrap());
            placed.push(Arg {
                param,
                label: arg.label,
                value,
            });
        }
        let defaults = (0..)
            .zip(slots)
            .filter(|(n, slot)| slot.default && !taken[*n as usize])
            .map(|(n, _)| n)
            .collect();
        for (slot, taken) in slots[first..].iter().zip(&taken[first..]) {
            let fine = *taken || slot.default || slot.optional;
            assert!(
                fine,
                "{} is missing at {}",
                self.show(slot.name),
                self.place()
            );
        }
        (placed, defaults)
    }

    /// The end of a call: after its trailing block, or its `)`.
    fn call_end(&self, args: &[A]) -> usize {
        match args.last() {
            Some(A { trailing: true, .. }) => self.at.get(),
            _ => self.close(")"),
        }
    }

    // ── Calls ──────────────────────────────────────────────────────────────

    /// `name(args)`: a function, a job, a constructor or a library entry.
    pub(super) fn f(&self, name: Name, args: Vec<A>) -> ExprId {
        let end = self.call_end(&args);
        self.call(
            name,
            name.span.start() as usize,
            end,
            args,
            CallForm::Plain,
            &[],
        )
    }

    /// The same for a function whose type arguments do not follow from the
    /// arguments alone.
    pub(super) fn f_with(&self, name: Name, given: &[Ty], args: Vec<A>) -> ExprId {
        let end = self.call_end(&args);
        self.call(
            name,
            name.span.start() as usize,
            end,
            args,
            CallForm::Plain,
            given,
        )
    }

    /// The same for a generic function without a written result: each body
    /// has its own.
    pub(super) fn f_yields(&self, name: Name, result: Ty, args: Vec<A>) -> ExprId {
        self.yields.set(Some(result));
        let call = self.f(name, args);
        self.yields.set(None);
        call
    }

    /// `x.name(args)`.
    pub(super) fn m(&self, subject: ExprId, name: Name, args: Vec<A>) -> ExprId {
        let end = self.call_end(&args);
        let start = self.start(subject);
        let mut all = vec![A::from(subject)];
        all.extend(args);
        self.call(name, start, end, all, CallForm::Dot, &[])
    }

    /// `j.name(args)`, where `j` is a job.
    pub(super) fn enqueue(&self, job: Given, name: Name, args: Vec<A>) -> ExprId {
        let end = self.call_end(&args);
        let Given::Job(_, span) = job else {
            panic!("a job")
        };
        let mut all = vec![A::from(job)];
        all.extend(args);
        self.call(name, span.start() as usize, end, all, CallForm::Dot, &[])
    }

    /// `x.name` that is a call.
    pub(super) fn bare(&self, subject: ExprId, name: Name) -> ExprId {
        let (start, end) = (self.start(subject), name.span.end() as usize);
        self.call(
            name,
            start,
            end,
            vec![A::from(subject)],
            CallForm::Bare,
            &[],
        )
    }

    /// A call of a function value.
    pub(super) fn call_value(&self, callee: ExprId, args: Vec<A>) -> ExprId {
        let end = self.call_end(&args);
        let (params, result) =
            self.types(
                |t| match t.kind(t.resolve(self.b(|b| b.exprs()[callee].ty))) {
                    TyKind::Function(params, result) => (params.to_vec(), result),
                    _ => panic!("no function"),
                },
            );
        let args = (0..)
            .zip(args.into_iter().zip(params))
            .map(|(n, (arg, ty))| {
                let Given::Expr(value) = arg.given else {
                    panic!("a value")
                };
                let value = ArgValue::Expr(self.to(value, ty));
                Arg {
                    param: ArgParam::Position(n),
                    label: None,
                    value,
                }
            })
            .collect();
        let callee_kind = Callee::Value(callee);
        let call = Call {
            callee: callee_kind,
            args,
            defaults: Vec::new(),
            form: CallForm::Plain,
            name: self.span_of(callee),
        };
        self.e(result, self.start(callee), end, ExprKind::Call(call))
    }

    /// The client before the name of one of its functions, if `def` is one.
    pub(super) fn mention_client(&self, def: DefId, name: Span) {
        let p = self.p.borrow();
        let program = p.program();
        if let (DefKind::ClientFn(_), Parent::Def(def)) =
            (&program.def(def).kind, program.def(def).parent)
        {
            let client = program.def(def).name.expect("the name of a client");
            let len = p.types().text(client.symbol).len();
            let start = name.start() as usize;
            let span = self.span(start, start + len);
            self.mentions
                .borrow_mut()
                .push(Mention::Client { def, span });
        }
    }

    fn named_as(&self, name: Name) -> Named {
        let text = self.show(name.symbol);
        let known = self.defs.borrow().get(&text).copied();
        if let Some(def) = known {
            let kind = self.p.borrow().program().def(def).kind.clone();
            if !matches!(kind, DefKind::Opaque(_)) {
                self.is_seen(None, &text, def);
                self.mention_client(def, name.span);
                return Named::Def(def);
            }
        }
        // A name taken from a module by a `use` of the file stands without it.
        let used = || {
            let file = self.sources[self.source.get()].file;
            let p = self.p.borrow();
            let brought = p.program().defs().iter().find_map(|(_, def)| {
                let DefKind::Use(UseDecl { names, .. }) = &def.kind else {
                    return None;
                };
                let is_it = |used: &&HeaderRef| used.name.symbol == name.symbol;
                let used = names.iter().flatten().find(is_it)?;
                (def.span.file == file).then_some(used.target)
            });
            let Some(Target::Entry(entry)) = brought else {
                return None;
            };
            self.by_name.values().find(|all| all.contains(&entry))
        };
        let entries = self.by_name.get(&text).or_else(used);
        Named::Entries(
            entries
                .unwrap_or_else(|| panic!("nothing is called {text}"))
                .clone(),
        )
    }

    fn call(
        &self,
        name: Name,
        start: usize,
        end: usize,
        args: Vec<A>,
        form: CallForm,
        given: &[Ty],
    ) -> ExprId {
        let make = |ty: Ty, callee: Callee, args: Vec<Arg>, defaults: Vec<u32>| {
            self.e(
                ty,
                start,
                end,
                ExprKind::Call(Call {
                    callee,
                    args,
                    defaults,
                    form,
                    name: name.span,
                }),
            )
        };
        let conversion = match self.show(name.symbol).as_str() {
            "int" => Some(Ty::INT),
            "decimal" => Some(Ty::DECIMAL),
            "float" => Some(Ty::FLOAT),
            "str" => Some(Ty::STR),
            _ => None,
        };
        if let Some(ty) = conversion {
            let [
                A {
                    given: Given::Expr(value),
                    ..
                },
            ] = args[..]
            else {
                panic!("one value")
            };
            let (param, value) = (ArgParam::Param(0), ArgValue::Expr(value));
            return make(
                ty,
                Callee::Convert,
                vec![Arg {
                    param,
                    label: None,
                    value,
                }],
                Vec::new(),
            );
        }
        let def = match self.named_as(name) {
            Named::Def(def) => def,
            Named::Entries(entries) => {
                let (callee, args, defaults, ty) = self.library_call(&entries, args, given, None);
                let Callee::Library { entry, .. } = callee else {
                    unreachable!()
                };
                let is_member = self.members.borrow().contains(&entry);
                assert_eq!(is_member, form == CallForm::Bare, "at {}", self.place());
                return make(ty, callee, args, defaults);
            }
        };
        let kind = self.p.borrow().program().def(def).kind.clone();
        match &kind {
            DefKind::Type(_) => {
                let ty = self.types(|t| t.declared(def, given));
                let fields = self.types(|t| t.constructor_fields(ty).unwrap().to_vec());
                let (args, defaults) = self.place_args(&self.slots_of(&fields), args, 0);
                make(ty, Callee::Record(ty), args, defaults)
            }
            DefKind::Error(_) => {
                let ty = self.types(|t| t.declared(def, &[]));
                let fields = self.types(|t| match t.contents(def) {
                    Some(Contents::Error(error)) => t.fields(error.fields).unwrap().to_vec(),
                    _ => panic!("an error"),
                });
                let (args, defaults) = self.place_args(&self.slots_of(&fields), args, 0);
                make(ty, Callee::Error(def), args, defaults)
            }
            _ => {
                let signature = kind.signature().expect("something to call").clone();
                let mut binds = vec![None; signature.type_params.len()];
                for (bind, given) in binds.iter_mut().zip(given) {
                    *bind = Some(*given);
                }
                let owner = ParamOwner::Def(def);
                self.infer(owner, &signature.params, &args, &mut binds);
                let type_args: Vec<Ty> = binds
                    .iter()
                    .map(|ty| ty.expect("known from the arguments"))
                    .collect();
                let slots: Vec<Slot> = signature
                    .params
                    .iter()
                    .map(|param| Slot {
                        name: param.name.symbol,
                        ty: param
                            .ty()
                            .map(|ty| self.types(|t| t.substitute(ty, owner, &type_args))),
                        default: param.default.is_some(),
                        optional: false,
                        rest: false,
                    })
                    .collect();
                let (args, defaults) = self.place_args(&slots, args, 0);
                let known = signature.result.ty().or(self.yields.get());
                let result = known.expect("written before");
                let result = self.types(|t| t.substitute(result, owner, &type_args));
                let callee = match kind {
                    DefKind::Job(_) => Callee::Job(def),
                    DefKind::ClientFn(_) => Callee::ClientFn(def),
                    _ => Callee::Function { def, type_args },
                };
                make(result, callee, args, defaults)
            }
        }
    }

    /// Finds type arguments from the types of the arguments.
    fn infer(
        &self,
        owner: ParamOwner,
        params: &[crate::ty::Param],
        args: &[A],
        binds: &mut [Option<Ty>],
    ) {
        let mut next = usize::from(matches!(
            params.first().map(|p| &p.form),
            Some(ParamForm::Updated(_))
        ));
        for arg in args {
            let n = match arg.label {
                Some(label) => match params.iter().position(|p| p.name.symbol == label.symbol) {
                    Some(n) => n,
                    None => continue,
                },
                None if arg.trailing => params.len() - 1,
                None => next,
            };
            next = n + 1;
            let Some(param) = params.get(n) else { continue };
            match (&param.form, arg.given) {
                (ParamForm::Type(index), Given::Type(ty)) => binds[*index as usize] = Some(ty.ty),
                (ParamForm::Value(ty), Given::Expr(expr)) => {
                    let actual = self.ty_of(expr);
                    self.types(|t| unify(t, owner, *ty, actual, binds));
                }
                _ => {}
            }
        }
    }

    /// Whether a value of type `from` could be given for `want`.
    fn could_be(&self, from: Ty, want: Ty) -> bool {
        self.types(|t| {
            let strip = |ty| t.base(t.without_null(ty));
            let (bare, target) = (strip(from), strip(want));
            if from == Ty::NULL {
                return t.is_nullable(want);
            }
            // A type parameter may stand for a nullable type.
            let open = matches!(t.kind(target), TyKind::Param(_));
            if t.is_nullable(from) && !t.is_nullable(want) && !open {
                return false;
            }
            if from == Ty::NEVER || t.has_param(want) {
                return match (t.kind(bare), t.kind(target)) {
                    (_, TyKind::Param(_)) | (TyKind::Never, _) => true,
                    (TyKind::Declared(a, _), TyKind::Declared(b, _)) => a == b,
                    (a, b) => std::mem::discriminant(&a) == std::mem::discriminant(&b),
                };
            }
            t.same(bare, target)
                || bare == Ty::INT && target == Ty::DECIMAL
                || matches!((t.kind(bare), t.kind(target)),
                    (TyKind::Function(a, _), TyKind::Function(b, _)) if a.len() == b.len())
                || matches!(t.kind(target), TyKind::Id(row) if t.same(row, bare))
        })
    }

    /// The same for an expression: a text literal may be an address.
    fn could_give(&self, expr: ExprId, want: Ty) -> bool {
        let start = self.start(expr) + 1;
        let url = self.text()[start..].starts_with("http");
        let address = self.t(if url { "Url" } else { "Path" });
        let from = self.ty_of(expr);
        let bare = self.types(|t| t.base(t.without_null(want)));
        self.could_be(from, want)
            || from == Ty::STR && self.is_written(expr) && self.same(bare, address)
    }

    fn library_call(
        &self,
        entries: &[EntryRef],
        args: Vec<A>,
        given: &[Ty],
        place: Option<Ty>,
    ) -> (Callee, Vec<Arg>, Vec<u32>, Ty) {
        let first = usize::from(place.is_some());
        let fits = |entry: &EntryRef| {
            let params = &self.known[entry].signature.params;
            if let (Some(ty), Some(ParamForm::Updated(want))) =
                (place, params.first().map(|p| &p.form))
                && !self.could_be(ty, *want)
            {
                return false;
            }
            let rest = params
                .iter()
                .any(|p| matches!(p.form, ParamForm::JobRest | ParamForm::ContextRest));
            let mut given = vec![false; params.len()];
            for (n, arg) in args.iter().enumerate() {
                let n = match arg.label {
                    Some(label) => params.iter().position(|p| p.name.symbol == label.symbol),
                    None if arg.trailing => Some(params.len() - 1),
                    None => Some(n + first),
                };
                let Some(param) = n.and_then(|n| params.get(n)) else {
                    if rest {
                        continue;
                    }
                    return false;
                };
                given[n.unwrap()] = true;
                let fine = match (&param.form, arg.given) {
                    (ParamForm::Value(ty), Given::Expr(expr)) => self.could_give(expr, *ty),
                    (ParamForm::Choice(members), Given::Expr(expr)) => {
                        members.iter().any(|&ty| self.could_give(expr, ty))
                    }
                    (ParamForm::Type(_), Given::Type(_)) | (ParamForm::Job, Given::Job(..)) => true,
                    (ParamForm::JobRest | ParamForm::ContextRest, _) => true,
                    _ => false,
                };
                if !fine {
                    return false;
                }
            }
            params.iter().zip(&given).skip(first).all(|(p, given)| {
                let open = matches!(p.form, ParamForm::JobRest | ParamForm::ContextRest);
                *given || p.default.is_some() || open
            })
        };
        let entry = *entries.iter().find(|entry| fits(entry)).unwrap_or_else(|| {
            let types: Vec<String> = args
                .iter()
                .map(|arg| match arg.given {
                    Given::Expr(expr) => {
                        let ty = self.ty_of(expr);
                        self.types(|t| t.show(ty).to_string())
                    }
                    _ => "a name".into(),
                })
                .collect();
            let name = self.types(|t| t.show_entry(entries[0]));
            panic!("no {name} for {types:?} at {}", self.place())
        });
        self.use_entry(entry);
        let kind = self.body_kind.get();
        let fine = match self.places_of[&entry] {
            EntryPlace::Anywhere => true,
            EntryPlace::Let => kind == Some(BodyKind::Let),
            EntryPlace::Test => kind == Some(BodyKind::Test),
        };
        assert!(fine, "not here: {}", self.place());
        let signature = self.known[&entry].signature.clone();
        let owner = ParamOwner::Entry(entry);
        let mut binds = vec![None; signature.type_params.len()];
        for (bind, given) in binds.iter_mut().zip(given) {
            *bind = Some(*given);
        }
        if let (Some(ty), Some(ParamForm::Updated(want))) =
            (place, signature.params.first().map(|p| &p.form))
        {
            self.types(|t| unify(t, owner, *want, ty, &mut binds));
        }
        self.infer(owner, &signature.params, &args, &mut binds);
        // These yield or compare base types, whatever they are given.
        let of_base = ["expect_eq", "sum", "sum_of", "abs"];
        if of_base.contains(&self.show(entry.name).as_str()) {
            for ty in binds.iter_mut().flatten() {
                *ty = self.types(|t| t.base(*ty));
            }
        }
        let type_args: Vec<Ty> = binds
            .into_iter()
            .map(|ty| ty.unwrap_or(Ty::PLACEHOLDER))
            .collect();
        let put = |ty: Ty| self.types(|t| t.substitute(ty, owner, &type_args));

        let mut slots = Vec::new();
        let mut choices = Vec::new();
        for (n, param) in (0..).zip(&signature.params) {
            let ty = match &param.form {
                ParamForm::Value(ty) => Some(put(*ty)),
                ParamForm::Choice(members) => {
                    let own = args.iter().enumerate().find(|(at, arg)| match arg.label {
                        Some(label) => label.symbol == param.name.symbol,
                        None => at + first == n as usize,
                    });
                    let member = match own {
                        Some((
                            _,
                            A {
                                given: Given::Expr(expr),
                                ..
                            },
                        )) => *members
                            .iter()
                            .find(|&&ty| self.could_give(*expr, ty))
                            .unwrap(),
                        _ => members[0],
                    };
                    if own.is_some() || param.default.is_some() {
                        choices.push((n, put(member)));
                    }
                    Some(put(member))
                }
                _ => None,
            };
            let default = param.default.is_some();
            let rest = matches!(param.form, ParamForm::JobRest | ParamForm::ContextRest);
            slots.push(Slot {
                name: param.name.symbol,
                ty,
                default,
                optional: rest,
                rest,
            });
        }
        // What belongs to the open parameter is taken out first.
        let job = args.iter().find_map(|arg| match arg.given {
            Given::Job(def, _) => Some(def),
            _ => None,
        });
        let job_rest = signature
            .params
            .iter()
            .any(|p| p.form == ParamForm::JobRest);
        let context_rest = signature
            .params
            .iter()
            .any(|p| p.form == ParamForm::ContextRest);
        let is_open = |n: usize, arg: &A| match arg.label {
            Some(label) => slots
                .iter()
                .all(|slot| slot.rest || slot.name != label.symbol),
            None => !arg.trailing && slots.get(n).is_none_or(|slot| slot.rest),
        };
        let mut own = Vec::new();
        let mut open = Vec::new();
        for (n, arg) in args.into_iter().enumerate() {
            if (job_rest || context_rest) && is_open(n, &arg) {
                open.push((own.len() + open.len(), arg));
            } else {
                own.push(arg);
            }
        }
        let (mut placed, defaults) = self.place_args(&slots, own, first);
        let mut job_defaults = Vec::new();
        if let (true, Some(job)) = (job_rest, job) {
            let Some(params) = self.p.borrow().program().def(job).kind.signature().cloned() else {
                panic!("a job")
            };
            let fields: Vec<Slot> = params
                .params
                .iter()
                .map(|param| Slot {
                    name: param.name.symbol,
                    ty: param.ty(),
                    default: param.default.is_some(),
                    optional: false,
                    rest: false,
                })
                .collect();
            let places: Vec<usize> = open.iter().map(|(at, _)| *at).collect();
            let args = open.drain(..).map(|(_, arg)| arg).collect();
            let (args, defaults) = self.place_args(&fields, args, 0);
            for (at, arg) in places.into_iter().zip(args) {
                let ArgParam::Param(n) = arg.param else {
                    unreachable!()
                };
                placed.insert(
                    at,
                    Arg {
                        param: ArgParam::JobParam(n),
                        ..arg
                    },
                );
            }
            job_defaults = defaults;
        }
        for (at, arg) in open {
            let label = arg.label.expect("a context");
            let def = self.seen(None, &self.show(label.symbol));
            let DefKind::Context(decl) = self.p.borrow().program().def(def).kind.clone() else {
                panic!("a context")
            };
            let Given::Expr(value) = arg.given else {
                panic!("a value")
            };
            let value = ArgValue::Expr(self.to(value, decl.ty.ty));
            let param = ArgParam::Context(ContextRef::Def(def));
            placed.insert(
                at,
                Arg {
                    param,
                    label: Some(label),
                    value,
                },
            );
        }
        let job = job.map(|def| GivenJob {
            def,
            defaults: job_defaults,
        });
        let result = put(signature.result.ty().expect("a library entry has a result"));
        let callee = Callee::Library {
            entry,
            type_args,
            job,
            choices,
        };
        (callee, placed, defaults, result)
    }

    /// `T.parse(text)`; `name` is that of the type.
    pub(super) fn parse(&self, name: Name, text: ExprId) -> ExprId {
        let end = self.close(")");
        let ty = self.rows(&self.show(name.symbol));
        let text = self.to(text, Ty::STR);
        let (param, value) = (ArgParam::Param(0), ArgValue::Expr(text));
        let args = vec![Arg {
            param,
            label: None,
            value,
        }];
        let (callee, form) = (Callee::Parse(ty), CallForm::Dot);
        let call = Call {
            callee,
            args,
            defaults: Vec::new(),
            form,
            name: name.span,
        };
        self.e(ty, name.span.start() as usize, end, ExprKind::Call(call))
    }

    /// `E.cases()`, after the `cases`.
    pub(super) fn cases(&self, name: Name, word: Name) -> ExprId {
        let end = self.close(")");
        assert_eq!(self.show(word.symbol), "cases");
        let ty = self.rows(&self.show(name.symbol));
        let list = self.types(|t| t.list(ty));
        let (callee, form) = (Callee::Cases(ty), CallForm::Dot);
        let call = Call {
            callee,
            args: Vec::new(),
            defaults: Vec::new(),
            form,
            name: name.span,
        };
        self.e(list, name.span.start() as usize, end, ExprKind::Call(call))
    }

    /// `.x(args)` or `E.x(args)`.
    pub(super) fn case(&self, name: Name, ty: Ty, args: Vec<A>) -> ExprId {
        let end = self.call_end(&args);
        let text = self.show(name.symbol);
        if let Some((path, _)) = text.rsplit_once('.')
            && !path.is_empty()
        {
            let start = name.span.start() as usize;
            let span = self.span(start, start + path.len());
            let known = Mention::Type(TypeRef { ty, span });
            self.mentions.borrow_mut().push(known);
        }
        let case = self.case_of(ty, text.rsplit('.').next().unwrap());
        let fields = self.types(|t| t.payload(ty, case).unwrap().to_vec());
        let (args, defaults) = self.place_args(&self.slots_of(&fields), args, 0);
        let call = Call {
            callee: Callee::Case(case),
            args,
            defaults,
            form: CallForm::Plain,
            name: name.span,
        };
        self.e(ty, name.span.start() as usize, end, ExprKind::Call(call))
    }

    // ── Lambdas ────────────────────────────────────────────────────────────

    /// Declares a local that can be named from here on.
    fn declare_local(&self, name: Name, ty: Ty, origin: LocalOrigin) -> LocalId {
        let local = self.b(|b| b.local(name.symbol, ty, name.span, origin));
        self.scope
            .borrow_mut()
            .insert(self.show(name.symbol), local);
        local
    }

    /// The parameter of a lambda at the place `n`.
    pub(super) fn lp(&self, n: u32, name: &str, ty: Ty) -> LocalId {
        self.declare_local(self.n(name), ty, LocalOrigin::Lambda(n))
    }

    /// The same with its type.
    pub(super) fn lp_as(&self, n: u32, name: &str) -> LocalId {
        let name = self.n(name);
        self.expect(":");
        let ty = self.ty();
        let local = self.declare_local(name, ty.ty, LocalOrigin::Lambda(n));
        self.b(|b| b.local_mut(local).written = Some(ty.span));
        local
    }

    /// `it` in a block that says no parameter.
    pub(super) fn it(&self, ty: Ty) -> LocalId {
        self.its_name(ItRole::Param, ty, token(self.text(), self.at.get()).1)
    }

    fn its_name(&self, role: ItRole, ty: Ty, start: usize) -> LocalId {
        let name = self.sym("it");
        let span = self.span(start, start);
        let local = self.b(|b| b.local(name, ty, span, LocalOrigin::It(role)));
        self.its.borrow_mut().push(local);
        local
    }

    /// `(x) => e`; `start` is where it begins.
    pub(super) fn lam(&self, start: usize, params: Vec<LocalId>, body: ExprId) -> ExprId {
        self.lambda(start, self.end(body), params, body)
    }

    fn lambda(&self, start: usize, end: usize, params: Vec<LocalId>, body: ExprId) -> ExprId {
        let result = self.ty_of(body);
        let span = self.span(start, end);
        let (types, id) = self.b(|b| {
            let types: Vec<Ty> = params.iter().map(|&local| b.locals()[local].ty).collect();
            (types, b.lambda(params.clone(), body, result, span))
        });
        let ty = self.types(|t| t.function(&types, result));
        let last = self.its.borrow().last().copied();
        if last.is_some() && params.last().copied() == last {
            self.its.borrow_mut().pop();
        }
        self.b(|b| b.expr(ty, span, ExprKind::Lambda(id)))
    }

    /// The type of the elements of a local.
    pub(super) fn item_of(&self, name: &str) -> Ty {
        let local = self.scope.borrow()[name];
        let ty = self.b(|b| b.locals()[local].ty);
        match self.kind(self.types(|t| t.base(ty))) {
            TyKind::List(item) | TyKind::Query(item) | TyKind::Stream(item) => item,
            _ => panic!("{name} has no elements"),
        }
    }

    /// Where the next token stands.
    pub(super) fn here(&self) -> usize {
        token(self.text(), self.at.get()).1
    }

    /// A trailing block, whose `{` was taken at `start`.
    pub(super) fn tb(&self, start: usize, params: Vec<LocalId>, body: ExprId) -> A {
        let end = self.at.get();
        let expr = self.lambda(start, end, params, body);
        A {
            label: None,
            given: Given::Expr(expr),
            trailing: true,
        }
    }

    // ── Blocks ─────────────────────────────────────────────────────────────

    /// A block, whose `{` was taken at `start`.
    pub(super) fn block(&self, start: usize, stmts: Vec<StmtId>, value: Option<ExprId>) -> ExprId {
        let end = self.close("}");
        let last = stmts.last().filter(|_| value.is_none());
        let is_value =
            last.is_some_and(|&stmt| self.b(|b| matches!(b.stmts()[stmt].kind, StmtKind::Expr(_))));
        assert!(
            !is_value,
            "the last expression is the value: {}",
            self.place()
        );
        let ends = |stmt: StmtId| {
            self.b(|b| {
                matches!(
                    b.stmts()[stmt].kind,
                    StmtKind::Return(_) | StmtKind::Break | StmtKind::Continue
                )
            })
        };
        let ty = match value {
            Some(value) => self.ty_of(value),
            None if stmts.last().is_some_and(|&stmt| ends(stmt)) => Ty::NEVER,
            None => Ty::VOID,
        };
        self.e(ty, start, end, ExprKind::Block(Block { stmts, value }))
    }

    /// `{ e }`.
    pub(super) fn b1(&self, start: usize, value: ExprId) -> ExprId {
        self.block(start, Vec::new(), Some(value))
    }

    pub(super) fn if_(
        &self,
        start: usize,
        cond: ExprId,
        then: ExprId,
        otherwise: Option<ExprId>,
    ) -> ExprId {
        let yields = self.ty_of(then);
        let (ty, then, otherwise) = match otherwise {
            Some(other) => {
                let ty = self.join(yields, self.ty_of(other)).unwrap_or(Ty::VOID);
                (
                    ty,
                    self.branch_as(then, ty),
                    Some(self.branch_as(other, ty)),
                )
            }
            None if [Ty::VOID, Ty::NEVER].contains(&yields) => (Ty::VOID, then, None),
            None => {
                let ty = self.types(|t| t.nullable(yields));
                (ty, self.to(then, ty), None)
            }
        };
        let end = self.end(otherwise.unwrap_or(then));
        self.e(
            ty,
            start,
            end,
            ExprKind::If {
                cond,
                then,
                otherwise,
            },
        )
    }

    /// An `if` that is a result of a route and whose branches share no type.
    pub(super) fn if_apart(
        &self,
        start: usize,
        cond: ExprId,
        then: ExprId,
        other: ExprId,
    ) -> ExprId {
        assert_eq!(self.join(self.ty_of(then), self.ty_of(other)), None);
        let kind = ExprKind::If {
            cond,
            then,
            otherwise: Some(other),
        };
        self.e(self.t("Response"), start, self.end(other), kind)
    }

    /// Says what the patterns that follow are matched against.
    pub(super) fn subj(&self, expr: ExprId) -> ExprId {
        self.subjects.borrow_mut().push(self.ty_of(expr));
        expr
    }

    pub(super) fn match_(&self, start: usize, subject: ExprId, arms: Vec<Arm>) -> ExprId {
        let end = self.close("}");
        self.subjects.borrow_mut().pop();
        let (ty, arms) = self.join_arms(Ty::NEVER, arms);
        self.e(ty, start, end, ExprKind::Match { subject, arms })
    }

    fn join_arms(&self, first: Ty, mut arms: Vec<Arm>) -> (Ty, Vec<Arm>) {
        let ty = arms.iter().fold(first, |ty, arm| {
            self.join(ty, self.ty_of(arm.body)).unwrap_or(Ty::VOID)
        });
        for arm in &mut arms {
            arm.body = self.branch_as(arm.body, ty);
        }
        (ty, arms)
    }

    /// A branch of a construct of type `ty`. With `void` nothing uses its
    /// value; so it is where the branches have no join, which is allowed only
    /// in statement position.
    fn branch_as(&self, branch: ExprId, ty: Ty) -> ExprId {
        if ty == Ty::VOID {
            self.unused(branch);
            branch
        } else {
            self.to(branch, ty)
        }
    }

    /// Says that nothing uses the value of an expression (§7.2): a block and
    /// the constructs with branches then yield none, and what is in them
    /// keeps its type.
    pub(super) fn unused(&self, expr: ExprId) {
        let kind = self.b(|b| b.exprs()[expr].kind.clone());
        let mut open = false;
        let mut inside = |part: ExprId| {
            self.unused(part);
            open |= self.ty_of(part) != Ty::NEVER;
        };
        match kind {
            ExprKind::Block(Block {
                value: Some(value), ..
            }) => inside(value),
            ExprKind::If {
                then, otherwise, ..
            } => {
                inside(then);
                match otherwise {
                    Some(otherwise) => inside(otherwise),
                    None => open = true,
                }
            }
            ExprKind::Match { arms, .. } => arms.iter().for_each(|arm| inside(arm.body)),
            ExprKind::Catch { operand, handler } => {
                inside(operand);
                match handler {
                    Handler::All { body, .. } => inside(body),
                    Handler::Arms(arms) => arms.iter().for_each(|arm| inside(arm.body)),
                }
            }
            ExprKind::Convert { .. } => panic!("a value is used or not: {}", self.place()),
            _ => return,
        }
        let ty = if open { Ty::VOID } else { Ty::NEVER };
        self.b(|b| b.expr_mut(expr).ty = ty);
    }

    /// The condition of an arm.
    pub(super) fn when(&self, cond: impl FnOnce(&Pen) -> ExprId) -> Option<ExprId> {
        self.k("if");
        Some(cond(self))
    }

    /// An arm. `pat` comes from [`Pen::pat`], so that its names have types.
    pub(super) fn arm(&self, pat: PatId, guard: Option<ExprId>, body: ExprId) -> Arm {
        let start = self.b(|b| b.pats()[pat].span.start()) as usize;
        Arm {
            pat,
            guard,
            body,
            span: self.span(start, self.end(body)),
        }
    }

    /// `e catch x => …`; without a name for `_`.
    pub(super) fn catch(&self, operand: ExprId, error: Option<LocalId>, body: ExprId) -> ExprId {
        let ty = self
            .join(self.ty_of(operand), self.ty_of(body))
            .unwrap_or(Ty::VOID);
        let handler = Handler::All {
            error,
            body: self.branch_as(body, ty),
        };
        let (start, end) = (self.start(operand), self.end(body));
        let operand = self.branch_as(operand, ty);
        self.e(ty, start, end, ExprKind::Catch { operand, handler })
    }

    /// The name of a caught error.
    pub(super) fn error_name(&self, name: &str) -> Option<LocalId> {
        self.k("catch");
        let ty = self.t("Error");
        Some(self.declare_local(self.n(name), ty, LocalOrigin::Catch))
    }

    /// `catch {`, whose arms match errors.
    pub(super) fn catches(&self, operand: ExprId) -> ExprId {
        self.k("catch");
        self.k("{");
        self.subjects.borrow_mut().push(self.t("Error"));
        operand
    }

    /// `e catch { … }`, with `operand` from [`Pen::catches`].
    pub(super) fn catch_arms(&self, operand: ExprId, arms: Vec<Arm>) -> ExprId {
        let end = self.close("}");
        self.subjects.borrow_mut().pop();
        let (ty, arms) = self.join_arms(self.ty_of(operand), arms);
        let start = self.start(operand);
        let operand = self.branch_as(operand, ty);
        self.e(
            ty,
            start,
            end,
            ExprKind::Catch {
                operand,
                handler: Handler::Arms(arms),
            },
        )
    }

    /// A name of a `for`. Its type is known at [`Pen::ov`].
    pub(super) fn each(&self, name: &str) -> LocalId {
        let local = self.declare_local(self.n(name), Ty::ERROR, LocalOrigin::For);
        self.pending.borrow_mut().push(local);
        local
    }

    fn give_names(&self, types: &[Ty]) {
        let names = std::mem::take(&mut *self.pending.borrow_mut());
        // One name for a map or list with two is refused before.
        let skip = types.len() - names.len();
        for (local, ty) in names.into_iter().zip(&types[skip..]) {
            self.b(|b| b.local_mut(local).ty = *ty);
        }
    }

    /// What a `for` runs over.
    pub(super) fn ov(&self, over: ExprId) -> Over {
        let ty = self.ty_of(over);
        let base = self.types(|t| t.base(ty));
        match self.kind(base) {
            TyKind::List(element) => {
                self.give_names(&[Ty::INT, element]);
                Over::List(over)
            }
            TyKind::Map(key, value) => {
                self.give_names(&[key, value]);
                Over::Map(over)
            }
            TyKind::Stream(item) => {
                self.give_names(&[item]);
                Over::Stream(over)
            }
            TyKind::Query(item) => {
                self.give_names(&[item]);
                Over::Query(over)
            }
            _ => panic!("nothing to run over at {}", self.place()),
        }
    }

    pub(super) fn ov_range(&self, range: Range) -> Over {
        self.give_names(&[Ty::INT]);
        Over::Range(range)
    }

    pub(super) fn for_(
        &self,
        start: usize,
        names: Vec<LocalId>,
        over: Over,
        body: ExprId,
    ) -> ExprId {
        self.unused(body);
        let kind = ExprKind::For {
            over,
            names,
            body,
            yields: false,
        };
        self.e(Ty::VOID, start, self.end(body), kind)
    }

    /// A `for` in markup, which yields a list.
    pub(super) fn for_list(
        &self,
        start: usize,
        names: Vec<LocalId>,
        over: Over,
        body: ExprId,
    ) -> ExprId {
        let element = self.ty_of(body);
        let ty = self.types(|t| t.list(element));
        self.e(
            ty,
            start,
            self.end(body),
            ExprKind::For {
                over,
                names,
                body,
                yields: true,
            },
        )
    }

    // ── Statements ─────────────────────────────────────────────────────────

    /// `let x = e`, or with a type.
    pub(super) fn let_(
        &self,
        start: usize,
        name: Name,
        ty: Option<TypeRef>,
        value: ExprId,
    ) -> StmtId {
        let value = ty.map_or(value, |ty| self.to(value, ty.ty));
        let of = self.ty_of(value);
        let local = self.declare_local(name, of, LocalOrigin::Let);
        let pat = self.b(|b| b.pat(of, name.span, PatKind::Bind(local)));
        self.stmt(start, self.end(value), StmtKind::Let { pat, ty, value })
    }

    /// `let { … } = e`.
    pub(super) fn let_pat(&self, start: usize, pat: PatId, value: ExprId) -> StmtId {
        self.bind(pat, self.ty_of(value), true);
        self.stmt(
            start,
            self.end(value),
            StmtKind::Let {
                pat,
                ty: None,
                value,
            },
        )
    }

    pub(super) fn var(
        &self,
        start: usize,
        name: Name,
        ty: Option<TypeRef>,
        value: ExprId,
    ) -> StmtId {
        let value = ty.map_or(value, |ty| self.to(value, ty.ty));
        let local = self.declare_local(name, self.ty_of(value), LocalOrigin::Var);
        self.stmt(start, self.end(value), StmtKind::Var { local, ty, value })
    }

    /// `: T` after the name of a local.
    pub(super) fn of(&self) -> Option<TypeRef> {
        self.expect(":");
        Some(self.ty())
    }

    pub(super) fn set(&self, place: Place, op: &str, value: ExprId) -> StmtId {
        let gap = &self.text()[place.span.end() as usize..self.start(value)];
        assert_eq!(
            gap.trim_matches([' ', '(', '[', '{']),
            op,
            "at {}",
            self.place()
        );
        let ty = place.ty();
        let op = match op {
            "=" => None,
            "+=" => Some(BinaryOp::Add),
            "-=" => Some(BinaryOp::Sub),
            "*=" => Some(BinaryOp::Mul),
            "/=" => Some(BinaryOp::Div),
            _ => Some(BinaryOp::Rem),
        };
        let value = self.to(value, ty);
        let kind = StmtKind::Assign { place, op, value };
        let (start, end) = match &kind {
            StmtKind::Assign { place, value, .. } => {
                (place.span.start() as usize, self.end(*value))
            }
            _ => unreachable!(),
        };
        self.stmt(start, end, kind)
    }

    /// `x`, then steps.
    pub(super) fn place_(&self, name: &str) -> Place {
        let span = self.take(name);
        let local = self.scope.borrow()[name];
        let root_ty = self.b(|b| b.locals()[local].ty);
        Place {
            root: PlaceRoot::Local(local),
            root_ty,
            steps: Vec::new(),
            root_span: span,
            span,
        }
    }

    pub(super) fn step(&self, mut place: Place, name: &str) -> Place {
        let end = self.take(name);
        let symbol = self.sym(name);
        let of = place.ty();
        // One that may be absent takes what reading it yields.
        let ty = self.types(|t| {
            let field = *t.field(of, symbol).expect("a field");
            if field.is_optional() {
                t.nullable(field.ty)
            } else {
                field.ty
            }
        });
        place.span = place.span.cover(end);
        place.steps.push(PlaceStep {
            kind: StepKind::Field(symbol),
            ty,
            span: end,
        });
        place
    }

    pub(super) fn step_at(&self, mut place: Place, at: ExprId) -> Place {
        let end = self.close("]");
        let of = place.ty();
        let (ty, at) = match self.kind(self.types(|t| t.base(of))) {
            TyKind::List(element) => (element, at),
            // What the entry is set to; reading it would give a `V?`.
            TyKind::Map(key, value) => (value, self.to(at, key)),
            _ => panic!("a list or a map"),
        };
        let span = self.span(self.start(at) - 1, end);
        place.span = place.span.cover(span);
        place.steps.push(PlaceStep {
            kind: StepKind::Index(at),
            ty,
            span,
        });
        place
    }

    /// `x.push(…)` and the like.
    pub(super) fn up(&self, place: Place, name: Name, args: Vec<A>) -> ExprId {
        let end = self.call_end(&args);
        let Named::Entries(entries) = self.named_as(name) else {
            panic!("a library entry")
        };
        let entries: Vec<EntryRef> = entries
            .into_iter()
            .filter(|entry| {
                let first = self.known[entry].signature.params.first().map(|p| &p.form);
                matches!(first, Some(ParamForm::Updated(_)))
            })
            .collect();
        let (callee, args, defaults, ty) = self.library_call(&entries, args, &[], Some(place.ty()));
        let call = Call {
            callee,
            args,
            defaults,
            form: CallForm::Dot,
            name: name.span,
        };
        let start = place.span.start() as usize;
        self.e(ty, start, end, ExprKind::Update { place, call })
    }

    pub(super) fn while_(&self, start: usize, cond: ExprId, body: ExprId) -> StmtId {
        self.unused(body);
        self.stmt(start, self.end(body), StmtKind::While { cond, body })
    }

    pub(super) fn ret(&self, start: usize, value: Option<ExprId>) -> StmtId {
        let value = value.map(|value| self.result.get().map_or(value, |ty| self.to(value, ty)));
        let end = value.map_or(start + "return".len(), |value| self.end(value));
        self.stmt(start, end, StmtKind::Return(value))
    }

    pub(super) fn break_(&self) -> StmtId {
        let start = self.k("break");
        self.stmt(start, self.at.get(), StmtKind::Break)
    }

    pub(super) fn continue_(&self) -> StmtId {
        let start = self.k("continue");
        self.stmt(start, self.at.get(), StmtKind::Continue)
    }

    /// `require c`, with an error or a message after `else`.
    pub(super) fn require(&self, start: usize, cond: ExprId, other: Option<ExprId>) -> StmtId {
        let end = self.end(other.unwrap_or(cond));
        let otherwise = match other {
            None => Otherwise::Bare,
            Some(other) if self.ty_of(other) == Ty::STR => Otherwise::Message(other),
            Some(other) => Otherwise::Error(other),
        };
        self.stmt(start, end, StmtKind::Require { cond, otherwise })
    }

    /// The body of a guard: its one `require`.
    pub(super) fn guard(&self, cond: impl FnOnce(&Pen) -> (ExprId, Option<ExprId>)) -> ExprId {
        let start = self.k("require");
        let (cond, other) = cond(self);
        let stmt = self.require(start, cond, other);
        let block = Block {
            stmts: vec![stmt],
            value: None,
        };
        self.e(
            Ty::VOID,
            start,
            self.end(other.unwrap_or(cond)),
            ExprKind::Block(block),
        )
    }

    pub(super) fn defer(&self, start: usize, body: ExprId) -> StmtId {
        self.unused(body);
        self.stmt(start, self.end(body), StmtKind::Defer(body))
    }

    /// An expression as a statement that is not the last of its block.
    pub(super) fn x(&self, expr: ExprId) -> StmtId {
        self.unused(expr);
        self.stmt(self.start(expr), self.end(expr), StmtKind::Expr(expr))
    }

    /// `let x = e` in a `parallel`.
    pub(super) fn branch_let(&self, start: usize, name: Name, value: ExprId) -> Branch {
        let ty = self.ty_of(value);
        let local = self.declare_local(name, ty, LocalOrigin::Let);
        let pat = self.b(|b| b.pat(ty, name.span, PatKind::Bind(local)));
        self.branch_of(start, Some(pat), value)
    }

    /// An expression in a `parallel`.
    pub(super) fn branch(&self, value: ExprId) -> Branch {
        self.branch_of(self.start(value), None, value)
    }

    fn branch_of(&self, start: usize, pat: Option<PatId>, value: ExprId) -> Branch {
        let (span, result) = (self.span_of(value), self.ty_of(value));
        let lambda = self.b(|b| b.lambda(Vec::new(), value, result, span));
        Branch {
            pat,
            ty: None,
            lambda,
            span: self.span(start, self.end(value)),
        }
    }

    pub(super) fn parallel(&self, start: usize, branches: Vec<Branch>) -> StmtId {
        let end = self.close("}");
        self.stmt(start, end, StmtKind::Parallel(branches))
    }

    // ── Patterns ───────────────────────────────────────────────────────────

    fn new_pat(&self, start: usize, end: usize, kind: PatKind) -> PatId {
        let span = self.span(start, end);
        self.b(|b| b.pat(Ty::ERROR, span, kind))
    }

    pub(super) fn wild(&self) -> PatId {
        let start = self.k("_");
        self.new_pat(start, start + 1, PatKind::Wildcard)
    }

    pub(super) fn bound(&self, name: &str) -> PatId {
        let name = self.n(name);
        let local = self.declare_local(name, Ty::ERROR, LocalOrigin::Pattern);
        let (start, end) = (name.span.start() as usize, name.span.end() as usize);
        self.new_pat(start, end, PatKind::Bind(local))
    }

    /// A name that an earlier alternative binds, too.
    fn again(&self, name: &str) -> PatId {
        let span = self.take(name);
        let local = self.scope.borrow()[name];
        self.new_pat(
            span.start() as usize,
            span.end() as usize,
            PatKind::Bind(local),
        )
    }

    fn pat_literal(&self, text: &str) -> (PatLiteral, usize) {
        let start = self.here();
        let negative = text.starts_with('-');
        if negative {
            self.k("-");
        }
        let text = text.trim_start_matches('-');
        let (tok, ..) = token(text, 0);
        let kind = match (tok, text) {
            (Tok::Text, _) => LiteralKind::Str,
            (_, "true") => LiteralKind::True,
            (_, "false") => LiteralKind::False,
            (_, "null") => LiteralKind::Null,
            (_, number) if number.contains('.') => LiteralKind::Decimal,
            (_, number) if number.ends_with(|c: char| c.is_ascii_alphabetic()) => {
                LiteralKind::Duration
            }
            _ => LiteralKind::Int,
        };
        self.take(text);
        (
            PatLiteral {
                negative,
                literal: Literal {
                    kind,
                    text: text.into(),
                    value: None,
                },
            },
            start,
        )
    }

    pub(super) fn lit(&self, text: &str) -> PatId {
        let (literal, start) = self.pat_literal(text);
        self.new_pat(start, self.at.get(), PatKind::Literal(literal))
    }

    pub(super) fn between_lits(&self, low: &str, op: &str, high: &str) -> PatId {
        let (low, start) = self.pat_literal(low);
        self.k(op);
        let (high, _) = self.pat_literal(high);
        let kind = PatKind::Range {
            low,
            high,
            inclusive: op == "..",
        };
        self.new_pat(start, self.at.get(), kind)
    }

    /// `.x`, `E.x`, or an error type; with fields if there are some.
    pub(super) fn of_case(&self, name: Name, fields: Option<Vec<FieldPat>>) -> PatId {
        let end = match fields {
            Some(_) => self.close(")"),
            None => name.span.end() as usize,
        };
        let fields = fields.unwrap_or_default();
        let place = name.span;
        let text = self.show(name.symbol);
        let known = self.defs.borrow().get(&text).copied();
        if let Some(def) = known {
            self.is_seen(None, &text, def);
        }
        let kind = match known {
            Some(error)
                if text == "Fault"
                    || self.types(|t| t.decl_kind(error)) == Some(DeclKind::Error) =>
            {
                PatKind::ErrorType {
                    error,
                    name: place,
                    fields,
                }
            }
            _ => PatKind::Case {
                case: 0,
                name: place,
                fields,
            },
        };
        let pat = self.new_pat(name.span.start() as usize, end, kind);
        let case = self.sym(text.rsplit('.').next().unwrap());
        self.case_names.borrow_mut().insert(pat, case);
        pat
    }

    /// `name: p`.
    pub(super) fn fp(&self, name: Name, pat: PatId) -> FieldPat {
        FieldPat { name, pat }
    }

    /// `name`, bound to a local of that name.
    pub(super) fn fb(&self, name: &str) -> FieldPat {
        let pat = self.bound(name);
        let span = self.b(|b| b.pats()[pat].span);
        FieldPat {
            name: Name {
                symbol: self.sym(name),
                span,
            },
            pat,
        }
    }

    /// The same for a name that an earlier alternative binds, too.
    pub(super) fn fb_again(&self, name: &str) -> FieldPat {
        let pat = self.again(name);
        let span = self.b(|b| b.pats()[pat].span);
        FieldPat {
            name: Name {
                symbol: self.sym(name),
                span,
            },
            pat,
        }
    }

    /// `{ … }`, whose `{` was taken at `start`.
    pub(super) fn of_record(&self, start: usize, fields: Vec<FieldPat>) -> PatId {
        let end = self.close("}");
        self.new_pat(start, end, PatKind::Record(fields))
    }

    /// `[ … ]`, whose `[` was taken at `start`.
    pub(super) fn of_list(&self, start: usize, items: Vec<PatId>, rest: Option<Rest>) -> PatId {
        let end = self.close("]");
        self.new_pat(start, end, PatKind::List { items, rest })
    }

    /// `...` or `...name`.
    pub(super) fn rest(&self, name: Option<&str>) -> Option<Rest> {
        let start = self.k("...");
        let local =
            name.map(|name| self.declare_local(self.n(name), Ty::ERROR, LocalOrigin::Pattern));
        Some(Rest {
            local,
            span: self.span(start, self.at.get()),
        })
    }

    pub(super) fn any_of(&self, pats: Vec<PatId>) -> PatId {
        let span = |pat: PatId| self.b(|b| b.pats()[pat].span);
        let (first, last) = (span(pats[0]), span(*pats.last().unwrap()));
        self.new_pat(
            first.start() as usize,
            last.end() as usize,
            PatKind::Or(pats),
        )
    }

    /// Gives a pattern the type of the innermost subject.
    pub(super) fn pat(&self, pat: PatId) -> PatId {
        let ty = *self.subjects.borrow().last().expect("a subject");
        self.bind(pat, ty, false);
        pat
    }

    /// Gives a pattern, those in it and their names the types that follow
    /// from what is matched.
    pub(super) fn bind(&self, pat: PatId, ty: Ty, is_let: bool) {
        let mut kind = self.b(|b| b.pats()[pat].kind.clone());
        let name = |local: LocalId, ty: Ty| {
            self.b(|b| {
                let local = b.local_mut(local);
                local.ty = ty;
                if is_let {
                    local.origin = LocalOrigin::Let;
                }
            });
        };
        let of_fields = |found: Vec<Field>, pats: &[FieldPat]| {
            for field in pats {
                let found = found
                    .iter()
                    .find(|f| f.name == field.name.symbol)
                    .expect("a field");
                // A `let` binds what may be missing; another pattern matches
                // only if it is there (§7.3(3), §7.9).
                let nullable = found.is_optional() && is_let;
                let ty = self.types(|t| {
                    if nullable {
                        t.nullable(found.ty)
                    } else {
                        found.ty
                    }
                });
                self.bind(field.pat, ty, is_let);
            }
        };
        let some = self.types(|t| t.without_null(ty));
        let mut ty = ty;
        match &mut kind {
            PatKind::Bind(local) => name(*local, ty),
            PatKind::Case { case, fields, .. } => {
                let own = self.case_names.borrow()[&pat];
                *case = self.case_of(some, &self.show(own));
                of_fields(
                    self.types(|t| t.payload(some, *case).unwrap().to_vec()),
                    fields,
                );
            }
            PatKind::ErrorType { error, fields, .. } => {
                let found = self.types(|t| match t.contents(*error) {
                    Some(Contents::Error(error)) => t.fields(error.fields).unwrap().to_vec(),
                    Some(Contents::Opaque(fault)) => {
                        let fields = fault.fields.expect("a fault has fields");
                        t.fields(fields).unwrap().to_vec()
                    }
                    _ => panic!("an error"),
                });
                of_fields(found, fields);
                if self.types(|t| t.decl_kind(*error)) == Some(DeclKind::Opaque) {
                    // A fault is no `Error` (§9.3).
                    ty = self.types(|t| t.declared(*error, &[]));
                }
            }
            PatKind::Record(fields) => {
                of_fields(self.types(|t| t.fields(some).unwrap().to_vec()), fields);
            }
            PatKind::List { items, rest } => {
                let TyKind::List(element) = self.kind(self.types(|t| t.base(some))) else {
                    panic!("a list")
                };
                for item in items {
                    self.bind(*item, element, is_let);
                }
                if let Some(Rest {
                    local: Some(local), ..
                }) = rest
                {
                    name(*local, self.types(|t| t.list(element)));
                }
            }
            PatKind::Or(pats) => {
                for pat in pats {
                    self.bind(*pat, ty, is_let);
                }
            }
            PatKind::Wildcard | PatKind::Literal(_) | PatKind::Range { .. } => {}
            PatKind::Error(_) => {}
        }
        let null = |literal: &PatLiteral| literal.literal.kind == LiteralKind::Null;
        let ty = match &kind {
            PatKind::Case { .. }
            | PatKind::Record(_)
            | PatKind::List { .. }
            | PatKind::Range { .. } => some,
            PatKind::Literal(literal) if !null(literal) => some,
            _ => ty,
        };
        self.b(|b| {
            let pat = b.pat_mut(pat);
            pat.ty = ty;
            pat.kind = kind;
        });
    }

    // ── Records and data ───────────────────────────────────────────────────

    /// `name: e` in a record or projection.
    pub(super) fn r(&self, name: Name, value: ExprId) -> RecordEntry {
        RecordEntry::Field { name, value }
    }

    /// `name`, for `name: name`.
    pub(super) fn r1(&self, name: &str) -> RecordEntry {
        let span = self.take(name);
        let known = self.scope.borrow().contains_key(name);
        let value = if known {
            self.local_at(name, span)
        } else {
            self.global_at(name, span)
        };
        RecordEntry::Field {
            name: Name {
                symbol: self.sym(name),
                span,
            },
            value,
        }
    }

    /// `...e`.
    pub(super) fn r_all(&self, value: ExprId) -> RecordEntry {
        RecordEntry::Spread(value)
    }

    /// `{ … }`, whose `{` was taken at `start`, with a type of its own.
    pub(super) fn rec(&self, start: usize, entries: Vec<RecordEntry>) -> ExprId {
        let end = self.close("}");
        let mut fields: Vec<Field> = Vec::new();
        let mut put = |field: Field| match fields.iter_mut().find(|f| f.name == field.name) {
            Some(old) => *old = field,
            None => fields.push(field),
        };
        for entry in &entries {
            match entry {
                RecordEntry::Field { name, value } => {
                    put(Field::new(
                        name.symbol,
                        self.ty_of(*value),
                        Presence::Required,
                    ));
                }
                RecordEntry::Spread(value) => {
                    let of = self.ty_of(*value);
                    self.types(|t| t.fields(of).unwrap().to_vec())
                        .into_iter()
                        .for_each(&mut put);
                }
            }
        }
        let ty = self.types(|t| t.record(&fields));
        self.e(
            ty,
            start,
            end,
            ExprKind::Record {
                entries,
                defaults: Vec::new(),
            },
        )
    }

    /// `{ … }` where a `ty` is expected: its fields say the types of the
    /// entries, and defaults fill what is left out.
    pub(super) fn rec_as(&self, start: usize, ty: Ty, entries: Vec<RecordEntry>) -> ExprId {
        let end = self.close("}");
        let fields = self.types(|t| t.constructor_fields(ty).expect("a record").to_vec());
        let entries = self.entries_as(&fields, entries);
        let mut given = Vec::new();
        for entry in &entries {
            match entry {
                RecordEntry::Field { name, .. } => given.push(name.symbol),
                RecordEntry::Spread(value) => {
                    let of = self.ty_of(*value);
                    given.extend(self.types(|t| {
                        t.fields(of)
                            .unwrap()
                            .iter()
                            .map(|f| f.name)
                            .collect::<Vec<_>>()
                    }));
                }
            }
        }
        let defaults = (0..)
            .zip(&fields)
            .filter(|(_, f)| matches!(f.presence(), Presence::Default(_)))
            .filter(|(_, f)| !given.contains(&f.name))
            .map(|(n, _)| n)
            .collect();
        self.e(ty, start, end, ExprKind::Record { entries, defaults })
    }

    fn entries_as(&self, fields: &[Field], entries: Vec<RecordEntry>) -> Vec<RecordEntry> {
        entries
            .into_iter()
            .map(|entry| match entry {
                RecordEntry::Field { name, value } => {
                    let field = fields.iter().find(|f| f.name == name.symbol);
                    let ty = field
                        .unwrap_or_else(|| panic!("a field at {}", self.place()))
                        .ty;
                    RecordEntry::Field {
                        name,
                        value: self.to(value, ty),
                    }
                }
                spread => spread,
            })
            .collect()
    }

    /// The values of columns, for `insert` and `update`: a record of what is
    /// given, with the types of the columns.
    pub(super) fn row(&self, start: usize, table: &str, entries: Vec<RecordEntry>) -> ExprId {
        let def = self.seen(None, table);
        let fields = self.types(|t| {
            let row = t.declared(def, &[]);
            t.fields(row).expect("a row").to_vec()
        });
        let entries = self.entries_as(&fields, entries);
        self.rec(start, entries)
    }

    pub(super) fn list(&self, start: usize, items: Vec<ExprId>) -> ExprId {
        let end = self.close("]");
        let element = items.iter().fold(Ty::NEVER, |ty, &item| {
            self.join(ty, self.ty_of(item)).expect("a join")
        });
        let items = items
            .into_iter()
            .map(|item| self.to(item, element))
            .collect();
        let ty = self.types(|t| t.list(element));
        self.e(ty, start, end, ExprKind::List(items))
    }

    /// An empty list or map of this type.
    pub(super) fn empty(&self, text: &str, ty: Ty) -> ExprId {
        let start = self.k(text);
        let end = start + text.len();
        self.at.set(end);
        let kind = if text == "[:]" {
            ExprKind::Map(Vec::new())
        } else {
            ExprKind::List(Vec::new())
        };
        self.e(ty, start, end, kind)
    }

    pub(super) fn map(&self, start: usize, entries: Vec<(ExprId, ExprId)>) -> ExprId {
        let end = self.close("]");
        let join = |ty, expr| self.join(ty, self.ty_of(expr)).expect("a join");
        let key = entries
            .iter()
            .fold(Ty::NEVER, |ty, (key, _)| join(ty, *key));
        let value = entries
            .iter()
            .fold(Ty::NEVER, |ty, (_, value)| join(ty, *value));
        let entries = entries
            .into_iter()
            .map(|(k, v)| (self.to(k, key), self.to(v, value)))
            .collect();
        let ty = self.types(|t| t.map(key, value));
        self.e(ty, start, end, ExprKind::Map(entries))
    }

    /// The declared type with this name, such as the row type of a table.
    pub(super) fn rows(&self, table: &str) -> Ty {
        let def = self.seen(None, table);
        self.types(|t| t.declared(def, &[]))
    }

    /// Begins `x.{`: what stands in it can read `it`.
    pub(super) fn proj(&self, subject: ExprId) -> (ExprId, LocalId) {
        self.k(".{");
        let mut ty = self.ty_of(subject);
        ty = self.types(|t| t.without_null(ty));
        if let TyKind::List(item) | TyKind::Query(item) = self.kind(ty) {
            ty = item;
        }
        let start = self.start(subject);
        (subject, self.its_name(ItRole::Subject, ty, start))
    }

    /// `x.{ … }`, with the pair that [`Pen::proj`] gave.
    pub(super) fn projected(
        &self,
        (subject, it): (ExprId, LocalId),
        entries: Vec<ProjectEntry>,
    ) -> ExprId {
        let end = self.close("}");
        assert_eq!(self.its.borrow_mut().pop(), Some(it));
        let of = self.ty_of(subject);
        let item = self.b(|b| b.locals()[it].ty);
        let mut fields = Vec::new();
        for entry in &entries {
            match entry {
                ProjectEntry::Field { name, value } => {
                    let mut ty = self.ty_of(*value);
                    if let TyKind::Query(row) = self.kind(ty) {
                        ty = self.types(|t| t.list(row));
                    }
                    // A field that is copied keeps its presence.
                    let copied = self.b(|b| match b.exprs()[*value].kind {
                        ExprKind::Field { subject, name }
                            if matches!(b.exprs()[subject].kind,
                                ExprKind::Local(local) if local == it) =>
                        {
                            Some(name)
                        }
                        _ => None,
                    });
                    let field =
                        copied.and_then(|name| self.types(|t| t.field(item, name).copied()));
                    let row = self.types(|t| t.row_table(item).is_some());
                    fields.push(match field {
                        Some(field) if !row => Field::new(name.symbol, field.ty, field.presence()),
                        _ => Field::new(name.symbol, ty, Presence::Required),
                    });
                }
                ProjectEntry::Spread(ty) => {
                    fields.extend(self.types(|t| t.fields(ty.ty).unwrap().to_vec()));
                }
            }
        }
        let ty = self.types(|t| {
            let record = t.record(&fields);
            let bare = t.without_null(of);
            let new = match t.kind(bare) {
                TyKind::List(_) => t.list(record),
                TyKind::Query(_) => t.query(record),
                _ => record,
            };
            if t.is_nullable(of) {
                t.nullable(new)
            } else {
                new
            }
        });
        let start = self.start(subject);
        self.e(
            ty,
            start,
            end,
            ExprKind::Project {
                subject,
                it,
                entries,
            },
        )
    }

    /// `name`, which reads the field, or the id behind a relation.
    pub(super) fn p1(&self, name: &str) -> ProjectEntry {
        let span = self.take(name);
        let value = self.of_it(name, span, false);
        ProjectEntry::Field {
            name: Name {
                symbol: self.sym(name),
                span,
            },
            value,
        }
    }

    /// `name` with something after it, such as `name.{ … }`: that name, and
    /// what it reads from `it`.
    pub(super) fn pr(&self, name: &str) -> (Name, ExprId) {
        let span = self.take(name);
        (
            Name {
                symbol: self.sym(name),
                span,
            },
            self.of_it(name, span, true),
        )
    }

    fn of_it(&self, name: &str, span: Span, follow: bool) -> ExprId {
        let it = self.local_at("it", span);
        let of = self.ty_of(it);
        let symbol = self.sym(name);
        let start = span.start() as usize;
        let table = self.types(|t| t.row_table(of));
        let relation = follow && table.is_some_and(|table| self.relation(table, symbol).is_some());
        if relation {
            return self.rel_at(it, name, start, span);
        }
        let ty = self.types(|t| {
            let field = *t
                .field(of, symbol)
                .unwrap_or_else(|| panic!("no field {name}"));
            if field.is_optional() {
                t.nullable(field.ty)
            } else {
                field.ty
            }
        });
        self.e(
            ty,
            start,
            span.end() as usize,
            ExprKind::Field {
                subject: it,
                name: symbol,
            },
        )
    }

    /// `name: e` in a projection.
    pub(super) fn pv(&self, name: Name, value: ExprId) -> ProjectEntry {
        ProjectEntry::Field { name, value }
    }

    /// `...T`.
    pub(super) fn p_all(&self, name: &str) -> ProjectEntry {
        let Given::Type(ty) = self.tyarg(name) else {
            unreachable!()
        };
        ProjectEntry::Spread(ty)
    }

    /// The name of a table before an operation.
    pub(super) fn tab(&self, name: &str) -> (Subject, usize) {
        let span = self.take(name);
        (
            Subject::Table {
                def: self.seen(None, name),
                span,
            },
            span.start() as usize,
        )
    }

    /// A value before an operation.
    pub(super) fn on(&self, value: ExprId) -> (Subject, usize) {
        (Subject::Value(value), self.start(value))
    }

    /// The changes of an `update`. There `it` stands for the row as it is
    /// stored.
    pub(super) fn stored(&self, table: &str) -> LocalId {
        let row = self.rows(table);
        self.its_name(ItRole::StoredRow, row, self.here())
    }

    /// An operation of a table, a row, a query or an `sql` literal. The type
    /// follows from its name (§17.5, §18.2, §18.7).
    pub(super) fn op(&self, on: (Subject, usize), name: Name, args: Vec<A>) -> ExprId {
        self.op_it(on, name, None, args)
    }

    pub(super) fn op_it(
        &self,
        (subject, start): (Subject, usize),
        name: Name,
        it: Option<LocalId>,
        args: Vec<A>,
    ) -> ExprId {
        let end = self.call_end(&args);
        if it.is_some() {
            assert_eq!(self.its.borrow_mut().pop(), it);
        }
        let (of, is_query) = match subject {
            Subject::Table { def, .. } => (self.types(|t| t.declared(def, &[])), true),
            Subject::Value(expr) => {
                let ty = self.ty_of(expr);
                match self.kind(ty) {
                    TyKind::Query(item) => (item, true),
                    _ => (ty, false),
                }
            }
            Subject::Markup => panic!("markup has tags"),
        };
        let key = |arg: &A| {
            let Given::Expr(expr) = arg.given else {
                panic!("a value")
            };
            let ty = self.ty_of(expr);
            self.types(|t| match t.kind(ty) {
                TyKind::Function(_, result) => result,
                _ => ty,
            })
        };
        let base = |ty| self.types(|t| t.base(ty));
        let word = self.show(name.symbol);
        let sql = self.types(|t| t.show(of).to_string()) == "Sql";
        let row_arg = |args: &[A]| match args[0].given {
            Given::Type(ty) => ty.ty,
            _ => panic!("a type"),
        };
        let ty = match word.as_str() {
            "all" | "first" | "one" | "scalar" if sql => {
                let row = row_arg(&args);
                self.types(|t| match word.as_str() {
                    "all" => t.list(row),
                    "first" => t.nullable(row),
                    _ => row,
                })
            }
            "run" => Ty::INT,
            "where" | "order_by" | "limit" | "offset" => self.types(|t| t.query(of)),
            "all" => self.types(|t| t.list(of)),
            "first" | "find" => self.types(|t| t.nullable(of)),
            "one" | "get" | "insert" | "upsert" => of,
            "update" if !is_query => of,
            "delete" if !is_query => Ty::VOID,
            "insert_many" | "count" | "update" | "delete" => Ty::INT,
            "exists" => Ty::BOOL,
            "sum" => base(key(&args[0])),
            // One of the values, so a refinement of theirs holds (§18.7).
            "min" | "max" => {
                let ty = key(&args[0]);
                self.types(|t| t.nullable(ty))
            }
            "avg" => {
                let ty = if base(key(&args[0])) == Ty::FLOAT {
                    Ty::FLOAT
                } else {
                    Ty::DECIMAL
                };
                self.types(|t| t.nullable(ty))
            }
            "id" => self.types(|t| t.id(of)),
            "page" => {
                let page = self.def("Page");
                self.types(|t| t.declared(page, &[of]))
            }
            "batches" => self.types(|t| {
                let list = t.list(of);
                t.stream(list)
            }),
            other => panic!("no operation is called {other}"),
        };
        let args = self.open_args(&args, |n, label, given| {
            let label_is = |name| label.is_some_and(|label| self.show(label) == name);
            match word.as_str() {
                // `where(f: v)` compares, and the two sides get one type.
                "where" => {
                    let field = self.types(|t| t.field(of, label?).copied())?;
                    self.join(field.ty, given)
                }
                "get" | "find" => Some(self.types(|t| t.id(of))),
                "id" => Some(self.key_of(of)),
                "limit" | "offset" | "batches" => Some(Ty::INT),
                "page" if label_is("size") || label.is_none() && n == 1 => Some(Ty::INT),
                "page" => Some(self.types(|t| t.nullable(Ty::STR))),
                _ => None,
            }
        });
        self.e(
            ty,
            start,
            end,
            ExprKind::Operation {
                subject,
                name,
                args,
                it,
            },
        )
    }

    /// What `T.id(v)` takes (§17.4).
    fn key_of(&self, row: Ty) -> Ty {
        self.types(|t| {
            let table = t.row_table(row).and_then(|def| t.table(def));
            let table = table.expect("a table");
            match table.key {
                TableKey::Generated => Ty::STR,
                TableKey::Column(n) => table.columns[n as usize].ty,
            }
        })
    }

    /// The arguments of an operation; `expected` gets the place, the label and
    /// the type of a value.
    fn open_args(
        &self,
        args: &[A],
        expected: impl Fn(u32, Option<Symbol>, Ty) -> Option<Ty>,
    ) -> Vec<Arg> {
        (0..)
            .zip(args)
            .map(|(n, arg)| {
                let param = match arg.label {
                    Some(label) => ArgParam::Label(label.symbol),
                    None => ArgParam::Position(n),
                };
                let value = match arg.given {
                    Given::Expr(expr) => {
                        let label = arg.label.map(|label| label.symbol);
                        let want = expected(n, label, self.ty_of(expr));
                        ArgValue::Expr(want.map_or(expr, |ty| self.to(expr, ty)))
                    }
                    Given::Type(ty) => ArgValue::Type(ty),
                    Given::Job(def, span) => ArgValue::Job { def, span },
                };
                Arg {
                    param,
                    label: arg.label,
                    value,
                }
            })
            .collect()
    }

    // ── Markup ─────────────────────────────────────────────────────────────

    /// The `>` or `/>` that ends a tag.
    pub(super) fn gt(&self) -> bool {
        loop {
            let (_, found, _) = self.next();
            match found {
                ">" => return true,
                "/>" => return false,
                "}" => {}
                _ => panic!("the end of a tag at {}", self.place()),
            }
        }
    }

    /// `name="…"` or `name={…}`.
    pub(super) fn at(&self, name: &str, value: impl FnOnce(&Pen) -> ExprId) -> Attr {
        let name = self.attr_name(name);
        self.expect("=");
        let value = value(self);
        let value = match self.show(name.symbol).as_str() {
            "href" | "src" | "action" | "formaction" | "poster" | "cite" => {
                let nullable = self.types(|t| t.is_nullable(self.b(|b| b.exprs()[value].ty)));
                let text = self.types(|t| t.base(self.b(|b| b.exprs()[value].ty))) == Ty::STR;
                if text && !nullable {
                    self.address(value)
                } else {
                    value
                }
            }
            _ => value,
        };
        Attr {
            name,
            value: Some(value),
        }
    }

    /// A name alone.
    pub(super) fn flag(&self, name: &str) -> Attr {
        Attr {
            name: self.attr_name(name),
            value: None,
        }
    }

    fn attr_name(&self, name: &str) -> Name {
        self.eat("}");
        let start = self.here();
        assert!(
            self.text()[start..].starts_with(name),
            "{name} at {}",
            self.place()
        );
        self.at.set(start + name.len());
        Name {
            symbol: self.sym(name),
            span: self.span(start, start + name.len()),
        }
    }

    /// A text literal where a path or URL is expected (§13.5).
    fn address(&self, value: ExprId) -> ExprId {
        let start = self.start(value) + 1;
        let url = self.text()[start..].starts_with("http");
        let ty = self.t(if url { "Url" } else { "Path" });
        self.b(|b| b.expr_mut(value).ty = ty);
        value
    }

    /// `<name attributes>children</name>`; `start` is that of its `<`.
    pub(super) fn el(
        &self,
        start: usize,
        name: Name,
        attrs: Vec<Attr>,
        open: bool,
        children: Vec<Child>,
    ) -> ExprId {
        self.end_tag(open, name);
        let element = Element {
            name,
            attrs,
            children,
        };
        self.e(Ty::HTML, start, self.at.get(), ExprKind::Element(element))
    }

    /// Reads the closing tag, if one is needed, and gives the place of the
    /// name in it.
    fn end_tag(&self, open: bool, name: Name) -> Option<Span> {
        let text = self.show(name.symbol);
        const VOID: [&str; 13] = [
            "area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source",
            "track", "wbr",
        ];
        if !open || VOID.contains(&text.as_str()) {
            return None;
        }
        self.expect("</");
        let close = self.take(&text);
        self.expect(">");
        Some(close)
    }

    /// `<>`.
    pub(super) fn open_group(&self) -> usize {
        self.k("<>")
    }

    /// `<>…</>`.
    pub(super) fn group(&self, start: usize, children: Vec<Child>) -> ExprId {
        self.expect("</");
        self.expect(">");
        self.e(Ty::HTML, start, self.at.get(), ExprKind::Fragment(children))
    }

    /// A tag that calls a component. Attributes are arguments; content is
    /// the argument `children`.
    pub(super) fn tag(
        &self,
        start: usize,
        name: Name,
        mut args: Vec<A>,
        open: bool,
        children: Vec<Child>,
    ) -> ExprId {
        let first = self.at_of_children(&children);
        let inner = self.at.get();
        let close = self.end_tag(open, name);
        let named = self.named_as(name);
        if let Named::Entries(entries) = &named {
            args = self.further(&self.known[&entries[0]].signature.params, args);
        }
        let declares = match named {
            Named::Def(def) => {
                let p = self.p.borrow();
                let signature = p.program().def(def).kind.signature().expect("a component");
                let is_children =
                    |param: &crate::ty::Param| p.types().text(param.name.symbol) == "children";
                signature.params.iter().any(is_children)
            }
            Named::Entries(_) => false,
        };
        assert!(declares || children.is_empty(), "at {}", self.place());
        if declares {
            let children = self.e(
                Ty::HTML,
                first.unwrap_or(inner),
                inner,
                ExprKind::Fragment(children),
            );
            args.push(A {
                label: Some(self.implied("children", inner)),
                ..A::from(children)
            });
        }
        self.call(
            name,
            start,
            self.at.get(),
            args,
            CallForm::Tag { close },
            &[],
        )
    }

    /// Gathers the attributes that no parameter has the name of into one
    /// argument, `attributes` (§15.3(5)).
    fn further(&self, params: &[crate::ty::Param], args: Vec<A>) -> Vec<A> {
        let is_own = |arg: &A| {
            let label = arg.label.expect("an attribute has a name").symbol;
            params.iter().any(|param| param.name.symbol == label)
        };
        let Some(place) = args.iter().position(|arg| !is_own(arg)) else {
            return args;
        };
        let (mut own, further): (Vec<A>, Vec<A>) = args.into_iter().partition(is_own);
        let ty = self.t("{ name: str, value: str? }");
        let fields = self.types(|t| t.fields(ty).unwrap().to_vec());
        let nowhere = |symbol: Symbol, at: Name| Name {
            symbol,
            span: self.span(at.span.start() as usize, at.span.start() as usize),
        };
        let first = further[0].label.unwrap();
        let mut whole = first.span;
        let mut records = Vec::new();
        for arg in further {
            let (label, Given::Expr(value)) = (arg.label.unwrap(), arg.given) else {
                panic!("a value")
            };
            // The braces around a hole belong to the attribute.
            let end = match token(self.text(), self.end(value)) {
                (_, from, to) if &self.text()[from..to] == "}" => to,
                _ => self.end(value),
            };
            let span = self.span(label.span.start() as usize, end);
            whole = whole.cover(span);
            let literal = Literal {
                kind: LiteralKind::Str,
                text: format!("\"{}\"", self.show(label.symbol)).into(),
                value: None,
            };
            let name = self.b(|b| b.expr(Ty::STR, label.span, ExprKind::Literal(literal)));
            let entries = fields.iter().zip([name, value]);
            let entries = entries.map(|(field, value)| RecordEntry::Field {
                name: nowhere(field.name, label),
                value: self.to(value, field.ty),
            });
            let kind = ExprKind::Record {
                entries: entries.collect(),
                defaults: Vec::new(),
            };
            records.push(self.b(|b| b.expr(ty, span, kind)));
        }
        let list = self.types(|t| t.list(ty));
        let list = self.b(|b| b.expr(list, whole, ExprKind::List(records)));
        let label = nowhere(self.sym("attributes"), first);
        own.insert(place, self.l(label, list));
        own
    }

    fn implied(&self, name: &str, at: usize) -> Name {
        Name {
            symbol: self.sym(name),
            span: self.span(at, at),
        }
    }

    fn at_of_children(&self, children: &[Child]) -> Option<usize> {
        children.first().map(|child| match child {
            Child::Text(text) | Child::Raw(text) | Child::Comment(text) => {
                text.span.start() as usize
            }
            Child::Hole(expr) | Child::Markup(expr) => self.start(*expr),
        })
    }

    /// `name="…"` or `name={…}` of a component.
    pub(super) fn arg(&self, name: &str, value: impl FnOnce(&Pen) -> ExprId) -> A {
        let name = self.attr_name(name);
        self.expect("=");
        self.l(name, value(self))
    }

    /// Takes the `{` of a hole whose value begins with one, too.
    pub(super) fn hole(&self) {
        self.expect("{");
    }

    /// A name alone, for `true`.
    pub(super) fn arg_flag(&self, name: &str) -> A {
        let name = self.attr_name(name);
        let literal = Literal {
            kind: LiteralKind::True,
            text: "true".into(),
            value: None,
        };
        let value = self.b(|b| b.expr(Ty::BOOL, name.span, ExprKind::Literal(literal)));
        self.l(name, value)
    }

    /// A tag that is a construct of markup, such as `Deferred` (§14.6).
    pub(super) fn construct(&self, start: usize, name: Name, args: Vec<A>, open: bool) -> ExprId {
        assert!(!open);
        let args = self.open_args(&args, |_, _, _| None);
        let subject = Subject::Markup;
        let kind = ExprKind::Operation {
            subject,
            name,
            args,
            it: None,
        };
        self.e(Ty::HTML, start, self.at.get(), kind)
    }

    /// The component that `of` names.
    pub(super) fn component(&self, name: &str) -> A {
        let label = self.attr_name("of");
        self.expect("=");
        self.l(label, self.g(name))
    }

    /// Text up to the next hole or tag; `text` is what it says without the
    /// white space around it.
    pub(super) fn tx(&self, text: &str) -> Child {
        let start = self.at.get();
        let rest = &self.text()[start..];
        let end = start + rest.find(['{', '<']).expect("a tag");
        let found = &self.text()[start..end];
        assert_eq!(found.trim(), text.trim(), "at {}", self.place());
        self.at.set(end);
        Child::Text(Text {
            text: found.into(),
            value: None,
            span: self.span(start, end),
        })
    }

    /// The content of `script` or `style`.
    pub(super) fn raw(&self) -> Child {
        let start = self.at.get();
        let end = start + self.text()[start..].find("</").expect("the end tag");
        self.at.set(end);
        let text = self.text()[start..end].into();
        Child::Raw(Text {
            text,
            value: None,
            span: self.span(start, end),
        })
    }

    pub(super) fn comment(&self) -> Child {
        let start = self.at.get()
            + self.text()[self.at.get()..]
                .find("<!--")
                .expect("a comment");
        assert!(
            self.text()[self.at.get()..start].trim().is_empty(),
            "at {}",
            self.place()
        );
        let end = start + self.text()[start..].find("-->").expect("its end") + 3;
        self.at.set(end);
        let text = self.text()[start..end].into();
        Child::Comment(Text {
            text,
            value: None,
            span: self.span(start, end),
        })
    }

    /// `{e}`. The hole's `{` was passed over by `e`.
    pub(super) fn h(&self, expr: ExprId) -> Child {
        self.close("}");
        Child::Hole(expr)
    }

    /// Markup in markup.
    pub(super) fn mk(&self, expr: ExprId) -> Child {
        Child::Markup(expr)
    }

    // ── Errors ─────────────────────────────────────────────────────────────

    /// Something that could not be checked: the text is taken as it is.
    pub(super) fn bad(&self, text: &str, parts: Vec<ExprId>) -> ExprId {
        let start = match parts.first() {
            Some(&part) => self.start(part),
            None => self.here(),
        };
        let from = self.at.get() + self.text()[self.at.get()..].find(text).expect("the text");
        assert!(
            self.text()[self.at.get()..from].trim().is_empty(),
            "at {}",
            self.place()
        );
        self.at.set(from + text.len());
        self.e(Ty::ERROR, start, self.at.get(), ExprKind::Error(parts))
    }

    /// A call of something that is not known.
    pub(super) fn call_bad(&self, callee: ExprId, args: Vec<ExprId>) -> ExprId {
        let end = self.close(")");
        let mut parts = vec![callee];
        parts.extend(args);
        self.e(Ty::ERROR, self.start(callee), end, ExprKind::Error(parts))
    }

    /// An operator between two that are not known.
    pub(super) fn both_bad(&self, left: ExprId, right: ExprId) -> ExprId {
        let (start, end) = (self.start(left), self.end(right));
        self.e(Ty::ERROR, start, end, ExprKind::Error(vec![left, right]))
    }

    /// The same for a pattern.
    pub(super) fn bad_pat(&self, text: &str) -> PatId {
        let start = self.k(text);
        self.new_pat(start, start + text.len(), PatKind::Error(Vec::new()))
    }

    /// A place that starts at a name that nothing declares.
    pub(super) fn bad_place(&self, name: &str) -> Place {
        let start = self.here();
        assert!(
            self.text()[start..].starts_with(name),
            "at {}",
            self.place()
        );
        self.at.set(start + name.len());
        let span = self.span(start, start + name.len());
        Place {
            root: PlaceRoot::Error(Vec::new()),
            root_ty: Ty::ERROR,
            steps: Vec::new(),
            root_span: span,
            span,
        }
    }

    /// A step to a field that the type does not have.
    pub(super) fn bad_step(&self, mut place: Place, name: &str) -> Place {
        let start = self.here();
        let from = start + self.text()[start..].find(name).expect("the name");
        self.at.set(from + name.len());
        let span = self.span(from, from + name.len());
        place.span = place.span.cover(span);
        place.steps.push(PlaceStep {
            kind: StepKind::Error(Vec::new()),
            ty: Ty::ERROR,
            span,
        });
        place
    }
}

/// Finds what the type parameters of `owner` in `want` stand for, if a value
/// of type `from` is given.
fn unify(types: &mut Types, owner: ParamOwner, want: Ty, from: Ty, binds: &mut [Option<Ty>]) {
    if from == Ty::NULL || from == Ty::ERROR {
        return;
    }
    enum Shape {
        Bind(TypeParam),
        Pairs(Vec<(Ty, Ty)>),
        Nothing,
    }
    let bare = types.resolve(from);
    let shape = match (types.kind(want), types.kind(bare)) {
        (TyKind::Param(param), _) => Shape::Bind(param),
        (TyKind::Nullable(a), TyKind::Nullable(b)) => Shape::Pairs(vec![(a, b)]),
        (TyKind::Nullable(a), _) => Shape::Pairs(vec![(a, from)]),
        (_, TyKind::Refined(base, _)) => Shape::Pairs(vec![(want, base)]),
        (TyKind::List(a), TyKind::List(b))
        | (TyKind::Stream(a), TyKind::Stream(b))
        | (TyKind::Query(a), TyKind::Query(b))
        | (TyKind::Id(a), TyKind::Id(b)) => Shape::Pairs(vec![(a, b)]),
        (TyKind::Map(a, b), TyKind::Map(c, d)) => Shape::Pairs(vec![(a, c), (b, d)]),
        (TyKind::Function(a, x), TyKind::Function(b, y)) => {
            let mut pairs: Vec<(Ty, Ty)> = a.iter().copied().zip(b.iter().copied()).collect();
            pairs.push((x, y));
            Shape::Pairs(pairs)
        }
        (TyKind::Declared(a, xs), TyKind::Declared(b, ys)) if a == b => {
            Shape::Pairs(xs.iter().copied().zip(ys.iter().copied()).collect())
        }
        _ => Shape::Nothing,
    };
    match shape {
        Shape::Bind(param) if param.owner == owner => {
            let bind = &mut binds[param.index as usize];
            if bind.is_none() || *bind == Some(Ty::NEVER) {
                *bind = Some(from);
            }
        }
        Shape::Pairs(pairs) => {
            for (want, from) in pairs {
                unify(types, owner, want, from, binds);
            }
        }
        Shape::Bind(_) | Shape::Nothing => {}
    }
}
