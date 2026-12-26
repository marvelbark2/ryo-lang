//! What a program of the model does, over plain values: each value is a copy, a
//! variable is replaced, and nothing is counted. This is written from the rules
//! (§7.1, §7.4, §7.6 to §7.9), and knows nothing of the code.

use super::tree::{
    Arm, At, Block, Cmp, Expr, Kind, NOTE, Name, Op, Pat, Place, Program, S, Step, Stmt, Ty,
};
use ryo_ir::lir::abi::FaultKind;
use std::collections::BTreeMap;
use std::rc::Rc;

/// A value. The `null` of an optional field is that it is absent.
#[derive(Clone, Debug)]
pub enum V<'p> {
    Null,
    Int(i64),
    Str(String),
    Bool(bool),
    List(Vec<V<'p>>),
    Map(BTreeMap<String, V<'p>>),
    /// In the order of the declared fields.
    Record(Vec<V<'p>>),
    Case(usize, Vec<V<'p>>),
    Fun(Rc<Closure<'p>>),
}

#[derive(Debug)]
pub struct Closure<'p> {
    param: Name,
    body: &'p Expr,
    locals: Vec<Option<V<'p>>>,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Failed {
    pub kind: FaultKind,
    /// The functions in which it is, the innermost first, each with its place.
    pub trace: Vec<(String, At)>,
}

#[derive(Debug)]
pub enum Stop<'p> {
    Return(V<'p>),
    Break,
    Continue,
    Failed(Failed),
    /// It goes on for too long, or makes too much.
    Tired,
}

type Ends<'p, T> = Result<T, Stop<'p>>;

/// What a program did.
#[derive(Debug, PartialEq, Eq)]
pub struct Did {
    pub end: Result<String, Failed>,
    pub said: Vec<String>,
}

/// How many nodes a run evaluates at most.
const PATIENCE: u32 = 40_000;
/// How long a list or a text becomes at most.
const LONGEST: usize = 1_000;

struct Run<'p> {
    program: &'p Program,
    name: String,
    locals: Vec<Option<V<'p>>>,
    said: Vec<String>,
    left: u32,
}

/// Runs the last function of a program. `None` if it takes too long.
pub fn run(program: &Program) -> Option<Did> {
    let mut run = Run {
        program,
        name: "main".into(),
        locals: Vec::new(),
        said: Vec::new(),
        left: PATIENCE,
    };
    let last = program.funcs.len() - 1;
    let ended = run.call(last, &program.args, (0, 0));
    let end = match ended {
        Ok(value) => Ok(told(program.funcs[last].result, &value)),
        Err(Stop::Failed(mut failed)) => {
            failed.trace.pop();
            Err(failed)
        }
        Err(Stop::Tired) => return None,
        Err(other) => panic!("{other:?} leaves the program"),
    };
    let said = run.said;
    Some(Did { end, said })
}

impl<'p> Run<'p> {
    fn fail<T>(&self, kind: FaultKind, at: At) -> Ends<'p, T> {
        let trace = vec![(self.name.clone(), at)];
        Err(Stop::Failed(Failed { kind, trace }))
    }

    fn set(&mut self, name: Name, value: V<'p>) {
        let at = name as usize;
        if self.locals.len() <= at {
            self.locals.resize(at + 1, None);
        }
        self.locals[at] = Some(value);
    }

    fn get(&self, name: Name) -> &V<'p> {
        let value = self.locals.get(name as usize).and_then(Option::as_ref);
        value.expect("a name has a value")
    }

    /// Runs something in a function of its own, which is called at `at`.
    fn within<T>(
        &mut self,
        name: String,
        locals: Vec<Option<V<'p>>>,
        at: At,
        go: impl FnOnce(&mut Self) -> Ends<'p, T>,
    ) -> Ends<'p, T> {
        let locals = std::mem::replace(&mut self.locals, locals);
        let name = std::mem::replace(&mut self.name, name);
        let result = go(self);
        self.locals = locals;
        self.name = name;
        result.map_err(|stop| match stop {
            Stop::Failed(mut failed) => {
                failed.trace.push((self.name.clone(), at));
                Stop::Failed(failed)
            }
            other => other,
        })
    }

    fn call(&mut self, func: usize, args: &'p [Expr], at: At) -> Ends<'p, V<'p>> {
        let of = &self.program.funcs[func];
        let mut given = Vec::new();
        for (&(name, ty), arg) in of.params.iter().zip(args) {
            given.push((name, self.expr(arg, ty)?));
        }
        self.within(format!("f{func}"), Vec::new(), at, |run| {
            given
                .into_iter()
                .for_each(|(name, value)| run.set(name, value));
            match run.block(&of.body, of.result) {
                Err(Stop::Return(value)) => Ok(value),
                other => other,
            }
        })
    }

    /// The value of a block; `null` for one without, whose value nobody wants.
    fn block(&mut self, block: &'p Block, want: Ty) -> Ends<'p, V<'p>> {
        for stmt in &block.stmts {
            self.stmt(stmt)?;
        }
        match &block.value {
            Some(value) => self.expr(value, want),
            None => Ok(V::Null),
        }
    }

    fn int(&mut self, expr: &'p Expr) -> Ends<'p, i64> {
        match self.expr(expr, Ty::Int)? {
            V::Int(n) => Ok(n),
            other => panic!("{other:?} is no int"),
        }
    }

    fn flag(&mut self, expr: &'p Expr) -> Ends<'p, bool> {
        match self.expr(expr, Ty::Bool)? {
            V::Bool(b) => Ok(b),
            other => panic!("{other:?} is no bool"),
        }
    }

    fn text(&mut self, expr: &'p Expr) -> Ends<'p, String> {
        match self.expr(expr, Ty::Str)? {
            V::Str(text) => Ok(text),
            other => panic!("{other:?} is no str"),
        }
    }

    fn list(&mut self, expr: &'p Expr) -> Ends<'p, Vec<V<'p>>> {
        match self.expr(expr, expr.ty)? {
            V::List(items) => Ok(items),
            other => panic!("{other:?} is no list"),
        }
    }

    /// Two operands, the left one first.
    fn both(&mut self, [a, b]: &'p [Expr; 2]) -> Ends<'p, (V<'p>, V<'p>)> {
        Ok((self.expr(a, a.ty)?, self.expr(b, b.ty)?))
    }

    /// Evaluates an expression where a value of the type `want` stands. What has
    /// arms becomes that in each of them; all else at its end.
    fn expr(&mut self, expr: &'p Expr, want: Ty) -> Ends<'p, V<'p>> {
        self.left = self.left.checked_sub(1).ok_or(Stop::Tired)?;
        let value = match &expr.kind {
            Kind::If(cond, then, otherwise) => {
                let taken = if self.flag(cond)? { then } else { otherwise };
                return self.block(taken, want);
            }
            Kind::Block(block) => return self.block(block, want),
            Kind::Match(subject, arms) => return self.arms(subject, arms, want),
            _ => self.whole(expr)?,
        };
        if expr.ty != want {
            self.holds(want, &value, expr.at.get())?;
        }
        match &value {
            V::Str(text) if text.len() > LONGEST => Err(Stop::Tired),
            V::List(items) if items.len() > LONGEST => Err(Stop::Tired),
            _ => Ok(value),
        }
    }

    /// The conditions of a type.
    fn holds(&self, ty: Ty, value: &V<'p>, at: At) -> Ends<'p, ()> {
        let holds = match (ty, value) {
            (Ty::Small, V::Int(n)) => (0..=99).contains(n),
            (Ty::Few, V::List(items)) => items.len() <= 4,
            (Ty::Span, V::Record(fields)) => match fields[..] {
                [V::Int(low), V::Int(high)] => low <= high,
                _ => panic!("{fields:?} is no Span"),
            },
            (Ty::Crate, V::Record(fields)) => match &fields[2] {
                V::Record(span) => matches!(span[1], V::Int(high) if high < 50),
                other => panic!("{other:?} is no Span"),
            },
            _ => true,
        };
        if holds {
            Ok(())
        } else {
            self.fail(FaultKind::Refinement, at)
        }
    }

    fn whole(&mut self, expr: &'p Expr) -> Ends<'p, V<'p>> {
        let at = expr.at.get();
        Ok(match &expr.kind {
            Kind::Int(n) => V::Int(*n),
            Kind::Str(text) => V::Str((*text).into()),
            Kind::Bool(b) => V::Bool(*b),
            Kind::Null => V::Null,
            Kind::Local(name) => self.get(*name).clone(),
            Kind::Arith(op, both) => {
                let (a, b) = (self.int(&both[0])?, self.int(&both[1])?);
                let begin = both[0].at.get();
                let at = if *op == Op::Div {
                    (at, begin)
                } else {
                    (at, at)
                };
                V::Int(self.arith(*op, a, b, at)?)
            }
            Kind::Concat(both) => {
                let (a, b) = (self.text(&both[0])?, self.text(&both[1])?);
                V::Str(a + &b)
            }
            Kind::Neg(inner) => match self.int(inner)?.checked_neg() {
                Some(n) => V::Int(n),
                None => return self.fail(FaultKind::Overflow, at),
            },
            Kind::Not(inner) => V::Bool(!self.flag(inner)?),
            Kind::Compare(cmp, both) => {
                let (a, b) = self.both(both)?;
                V::Bool(match cmp {
                    Cmp::Eq => is_same(&a, &b),
                    Cmp::Ne => !is_same(&a, &b),
                    Cmp::Lt => is_less(&a, &b),
                    Cmp::Le => !is_less(&b, &a),
                    Cmp::Gt => is_less(&b, &a),
                    Cmp::Ge => !is_less(&a, &b),
                })
            }
            Kind::IsNull(inner, is_not) => {
                let value = self.expr(inner, inner.ty)?;
                V::Bool(matches!(value, V::Null) != *is_not)
            }
            Kind::And(both) => V::Bool(self.flag(&both[0])? && self.flag(&both[1])?),
            Kind::Or(both) => V::Bool(self.flag(&both[0])? || self.flag(&both[1])?),
            Kind::In(both) => {
                let (x, within) = self.both(both)?;
                V::Bool(match (&x, &within) {
                    (_, V::List(items)) => items.iter().any(|item| is_same(item, &x)),
                    (V::Str(key), V::Map(entries)) => entries.contains_key(key),
                    other => panic!("nothing is in {other:?}"),
                })
            }
            Kind::Between(all, inclusive) => {
                let [x, low, high] = &**all;
                let (x, low, high) = (self.int(x)?, self.int(low)?, self.int(high)?);
                V::Bool(low <= x && (x < high || *inclusive && x == high))
            }
            Kind::Is(subject, pat) => {
                let value = self.expr(subject, subject.ty)?;
                V::Bool(self.matches(pat, &value))
            }
            Kind::OrElse(both) => match self.expr(&both[0], both[0].ty)? {
                V::Null => self.expr(&both[1], both[1].ty)?,
                value => value,
            },
            Kind::Field(record, name) => {
                let value = self.expr(record, record.ty)?;
                field(record.ty, value, name)
            }
            Kind::Safe(record, name) => match self.expr(record, record.ty)? {
                V::Null => V::Null,
                value => field(Ty::Item, value, name),
            },
            Kind::Index(both) => match self.both(both)? {
                (V::List(items), V::Int(n)) => match place(&items, n) {
                    Some(n) => items[n].clone(),
                    None => return self.fail(FaultKind::Index, at),
                },
                (V::Map(entries), V::Str(key)) => entries.get(&key).cloned().unwrap_or(V::Null),
                other => panic!("{other:?} has no elements"),
            },
            Kind::Slice(all, inclusive) => {
                let [xs, from, to] = &**all;
                let items = self.list(xs)?;
                let (from, to) = (i128::from(self.int(from)?), i128::from(self.int(to)?));
                let end = if *inclusive { to + 1 } else { to };
                if !(0 <= from && from <= end && end <= items.len() as i128) {
                    return self.fail(FaultKind::Index, at);
                }
                V::List(items[from as usize..end as usize].to_vec())
            }
            Kind::List(items) => {
                let element = expr.ty.element().expect("a list");
                let items = items.iter().map(|item| self.expr(item, element));
                V::List(items.collect::<Result<_, _>>()?)
            }
            Kind::Map(entries) => {
                let mut made = BTreeMap::new();
                for (key, value) in entries {
                    made.insert((*key).to_owned(), self.expr(value, Ty::Int)?);
                }
                V::Map(made)
            }
            Kind::Record(from, given) => {
                let decls = expr.ty.fields();
                let mut fields = vec![V::Null; decls.len()];
                if let Some(from) = from {
                    match self.expr(from, expr.ty)? {
                        V::Record(before) => fields = before,
                        other => panic!("{other:?} is no record"),
                    }
                }
                for (name, value) in given {
                    let own = decls.iter().position(|(field, _)| field == name);
                    let own = own.expect("a field");
                    let want = if *name == NOTE { Ty::Str } else { decls[own].1 };
                    fields[own] = self.expr(value, want)?;
                }
                let value = V::Record(fields);
                self.holds(expr.ty, &value, at)?;
                value
            }
            Kind::Case(case, given) => {
                let decls = super::tree::CASES[*case].1;
                let values = given.iter().zip(decls);
                let values = values.map(|(value, (_, ty))| self.expr(value, *ty));
                V::Case(*case, values.collect::<Result<_, _>>()?)
            }
            Kind::Template(parts) => {
                let mut text = String::new();
                for part in parts {
                    match part {
                        Ok(own) => text += own,
                        Err(hole) => match self.expr(hole, hole.ty)? {
                            V::Int(n) => text += &n.to_string(),
                            V::Str(own) => text += &own,
                            other => panic!("{other:?} in a hole"),
                        },
                    }
                }
                V::Str(text)
            }
            Kind::Call(func, args) => self.call(*func, args, at)?,
            Kind::CallLocal(name, arg) => {
                let V::Fun(of) = self.get(*name).clone() else {
                    panic!("no function");
                };
                let arg = self.expr(arg, Ty::Int)?;
                let name = self.name.trim_end_matches(".lambda").to_owned() + ".lambda";
                self.within(name, of.locals.clone(), at, |run| {
                    run.set(of.param, arg);
                    run.expr(of.body, Ty::Int)
                })?
            }
            Kind::Lambda(param, body) => V::Fun(Rc::new(Closure {
                param: *param,
                body,
                locals: self.locals.clone(),
            })),
            Kind::Len(inner) => V::Int(match self.expr(inner, inner.ty)? {
                V::List(items) => items.len() as i64,
                V::Map(entries) => entries.len() as i64,
                V::Str(text) => text.chars().count() as i64,
                other => panic!("{other:?} has no length"),
            }),
            Kind::Pop(of) => {
                let keys = self.keys(of)?;
                let V::List(mut items) = self.read(of, &keys, at)? else {
                    panic!("no list");
                };
                let last = items.pop().unwrap_or(V::Null);
                self.write(of, &keys, V::List(items), at)?;
                last
            }
            Kind::If(..) | Kind::Block(_) | Kind::Match(..) => panic!("it has arms"),
        })
    }

    /// `at` is where the whole begins, and where the operator does.
    fn arith(&self, op: Op, a: i64, b: i64, at: (At, At)) -> Ends<'p, i64> {
        let result = match op {
            Op::Add => a.checked_add(b),
            Op::Sub => a.checked_sub(b),
            Op::Mul => a.checked_mul(b),
            Op::Div | Op::Rem if b == 0 => return self.fail(FaultKind::DivisionByZero, at.1),
            Op::Rem => Some(a.checked_rem(b).unwrap_or(0)),
            Op::Div => {
                // The quotient has 18 decimals; an `int` is whole.
                let (a, b, one) = (i128::from(a), i128::from(b), 10_i128.pow(18));
                let (quotient, rest) = ((a * one) / b, (a * one) % b);
                let up = match (rest.abs() * 2).cmp(&b.abs()) {
                    std::cmp::Ordering::Less => 0,
                    std::cmp::Ordering::Equal => quotient % 2 * quotient.signum(),
                    std::cmp::Ordering::Greater => 1,
                };
                let sign = if (a < 0) == (b < 0) { 1 } else { -1 };
                let units = quotient + up * sign;
                if units % one != 0 {
                    return self.fail(FaultKind::Conversion, at.0);
                }
                i64::try_from(units / one).ok()
            }
        };
        match result {
            Some(n) => Ok(n),
            None => self.fail(FaultKind::Overflow, at.1),
        }
    }

    fn arms(&mut self, subject: &'p Expr, arms: &'p [Arm], want: Ty) -> Ends<'p, V<'p>> {
        let value = self.expr(subject, subject.ty)?;
        for arm in arms {
            if self.matches(&arm.pat, &value)
                && match &arm.guard {
                    Some(guard) => self.flag(guard)?,
                    None => true,
                }
            {
                return self.expr(&arm.body, want);
            }
        }
        panic!("no arm takes {value:?}")
    }

    /// Whether a pattern matches; if so, its names have their values.
    fn matches(&mut self, pat: &'p Pat, value: &V<'p>) -> bool {
        match (pat, value) {
            (Pat::Any, _) => true,
            (Pat::Bind(name), _) => {
                self.set(*name, value.clone());
                true
            }
            (Pat::Or(sides), _) => sides.iter().any(|side| self.matches(side, value)),
            (Pat::Null, _) => matches!(value, V::Null),
            (_, V::Null) => false,
            (Pat::Int(n), V::Int(m)) => n == m,
            (Pat::Str(a), V::Str(b)) => a == b,
            (Pat::Range(low, high, inclusive), V::Int(n)) => {
                low <= n && (n < high || *inclusive && n == high)
            }
            (Pat::Case(case, fields), V::Case(own, values)) => {
                case == own && self.all(super::tree::CASES[*case].1, fields, values, false)
            }
            (Pat::Record(fields), V::Record(values)) => {
                let decls = if values.len() == 2 {
                    Ty::Span
                } else {
                    Ty::Item
                };
                self.all(decls.fields(), fields, values, true)
            }
            (Pat::List(items, rest), V::List(values)) => {
                let fits = match rest {
                    None => items.len() == values.len(),
                    Some(_) => items.len() <= values.len(),
                };
                let items = &items[..];
                if !fits || !items.iter().zip(values).all(|(p, v)| self.matches(p, v)) {
                    return false;
                }
                if let Some(Some(name)) = rest {
                    self.set(*name, V::List(values[items.len()..].to_vec()));
                }
                true
            }
            other => panic!("{other:?} do not fit"),
        }
    }

    /// Whether the patterns of the fields match. An optional one that a pattern
    /// names has to be there.
    fn all(
        &mut self,
        decls: &[(&str, Ty)],
        fields: &'p [(&'static str, Pat)],
        values: &[V<'p>],
        is_record: bool,
    ) -> bool {
        fields.iter().all(|(name, pat)| {
            let own = decls.iter().position(|(field, _)| field == name);
            let value = &values[own.expect("a field")];
            let is_absent = is_record && *name == NOTE && matches!(value, V::Null);
            !is_absent && self.matches(pat, value)
        })
    }

    /// The indexes and keys of a place, in order.
    fn keys(&mut self, place: &'p Place) -> Ends<'p, Vec<V<'p>>> {
        let mut keys = Vec::new();
        for step in &place.steps {
            keys.push(match step {
                Step::Field(ty, (name, _)) => {
                    let own = ty.fields().iter().position(|(field, _)| field == name);
                    V::Int(own.expect("a field") as i64)
                }
                Step::Element(at, _) => V::Int(self.int(at)?),
                Step::Entry(key) => V::Str(self.text(key)?),
            });
        }
        Ok(keys)
    }

    fn read(&self, of: &Place, keys: &[V<'p>], at: At) -> Ends<'p, V<'p>> {
        let mut value = self.get(of.root);
        for key in keys {
            value = match (value, key) {
                (V::List(items), V::Int(n)) => match place(items, *n) {
                    Some(n) => &items[n],
                    None => return self.fail(FaultKind::Index, at),
                },
                (V::Record(fields), V::Int(n)) => &fields[*n as usize],
                other => panic!("{other:?} is no step"),
            };
        }
        Ok(value.clone())
    }

    /// Replaces the variable, and checks the records that were gone through, the
    /// innermost first.
    fn write(&mut self, of: &Place, keys: &[V<'p>], new: V<'p>, at: At) -> Ends<'p, ()> {
        let mut root = self.get(of.root).clone();
        let mut value = &mut root;
        for key in keys {
            value = match (value, key) {
                (V::List(items), V::Int(n)) => match place(items, *n) {
                    Some(n) => &mut items[n],
                    None => return self.fail(FaultKind::Index, at),
                },
                (V::Record(fields), V::Int(n)) => &mut fields[*n as usize],
                (V::Map(entries), V::Str(key)) => entries.entry(key.clone()).or_insert(V::Null),
                other => panic!("{other:?} is no step"),
            };
        }
        *value = new;
        self.set(of.root, root);
        for (n, step) in of.steps.iter().enumerate().rev() {
            if let Step::Field(ty, _) = step {
                let record = self.read(of, &keys[..n], at)?;
                self.holds(*ty, &record, at)?;
            }
        }
        Ok(())
    }

    fn stmt(&mut self, stmt: &'p Stmt) -> Ends<'p, ()> {
        self.left = self.left.checked_sub(1).ok_or(Stop::Tired)?;
        let at = stmt.at.get();
        match &stmt.kind {
            S::Let(name, ty, value) | S::Var(name, ty, value) => {
                let value = self.expr(value, *ty)?;
                self.set(*name, value);
            }
            S::Take(pat, value, at) => {
                let value = self.expr(value, value.ty)?;
                self.take(pat, &value, at.get())?;
            }
            S::Assign(place, op, value) => {
                let keys = self.keys(place)?;
                let ty = place.ty();
                let new = match op {
                    None => self.expr(value, ty)?,
                    Some(op) => {
                        let old = self.read(place, &keys, at)?;
                        let new = match (old, self.expr(value, value.ty)?) {
                            (V::Int(a), V::Int(b)) => V::Int(self.arith(*op, a, b, (at, at))?),
                            (V::Str(a), V::Str(b)) => V::Str(a + &b),
                            other => panic!("{other:?} have no operator"),
                        };
                        self.holds(ty, &new, at)?;
                        new
                    }
                };
                self.write(place, &keys, new, at)?;
            }
            S::Push(place, value) => {
                let keys = self.keys(place)?;
                let ty = place.ty();
                let V::List(mut items) = self.read(place, &keys, at)? else {
                    panic!("no list");
                };
                items.push(self.expr(value, ty.element().expect("a list"))?);
                if items.len() > LONGEST {
                    return Err(Stop::Tired);
                }
                let new = V::List(items);
                self.holds(ty, &new, at)?;
                self.write(place, &keys, new, at)?;
            }
            S::Log(ty, value) => {
                let value = self.expr(value, *ty)?;
                self.said.push(told(*ty, &value));
            }
            S::Unused(value) => {
                self.expr(value, value.ty)?;
            }
            S::If(cond, then, otherwise) => {
                if self.flag(cond)? {
                    self.block(then, Ty::Int)?;
                } else if let Some(otherwise) = otherwise {
                    self.block(otherwise, Ty::Int)?;
                }
            }
            S::Match(subject, arms) => {
                self.arms(subject, arms, Ty::Int)?;
            }
            S::While(count, most, cond, body) => {
                self.set(*count, V::Int(0));
                let mut n = 0;
                while n < *most && self.flag(cond)? {
                    n += 1;
                    self.set(*count, V::Int(n));
                    if self.is_over(body)? {
                        break;
                    }
                }
            }
            S::Each(at, name, over, body) => {
                for (n, item) in self.list(over)?.into_iter().enumerate() {
                    if let Some(at) = at {
                        self.set(*at, V::Int(n as i64));
                    }
                    self.set(*name, item);
                    if self.is_over(body)? {
                        break;
                    }
                }
            }
            S::Entries(key, value, over, body) => {
                let V::Map(entries) = self.expr(over, Ty::Ages)? else {
                    panic!("no map");
                };
                for (k, v) in entries {
                    self.set(*key, V::Str(k));
                    self.set(*value, v);
                    if self.is_over(body)? {
                        break;
                    }
                }
            }
            S::Range(name, ends, inclusive, body) => {
                let (from, to) = (self.int(&ends[0])?, self.int(&ends[1])?);
                let mut next = i128::from(from);
                while next < i128::from(to) || *inclusive && next == i128::from(to) {
                    self.set(*name, V::Int(next as i64));
                    next += 1;
                    if self.is_over(body)? {
                        break;
                    }
                }
            }
            S::Return(value) => {
                let func = self.name[1..].parse::<usize>().expect("a function");
                let result = self.program.funcs[func].result;
                return Err(Stop::Return(self.expr(value, result)?));
            }
            S::Break => return Err(Stop::Break),
            S::Continue => return Err(Stop::Continue),
        }
        Ok(())
    }

    /// Goes once through the body of a loop. Whether that ends the loop.
    fn is_over(&mut self, body: &'p Block) -> Ends<'p, bool> {
        self.left = self.left.checked_sub(1).ok_or(Stop::Tired)?;
        match self.block(body, Ty::Int) {
            Ok(_) | Err(Stop::Continue) => Ok(false),
            Err(Stop::Break) => Ok(true),
            Err(stop) => Err(stop),
        }
    }

    /// Takes a value apart. Only the length of a list can be wrong, and an
    /// optional field that is absent is `null`.
    fn take(&mut self, pat: &'p Pat, value: &V<'p>, at: At) -> Ends<'p, ()> {
        match (pat, value) {
            (Pat::Record(fields), V::Record(values)) => {
                let ty = if values.len() == 2 {
                    Ty::Span
                } else {
                    Ty::Item
                };
                for (name, pat) in fields {
                    let own = ty.fields().iter().position(|(field, _)| field == name);
                    assert!(self.matches(pat, &values[own.expect("a field")]));
                }
                Ok(())
            }
            (Pat::List(..), V::List(_)) if !self.matches(pat, value) => {
                self.fail(FaultKind::Index, at)
            }
            (Pat::List(..), V::List(_)) => Ok(()),
            other => panic!("{other:?} is not taken apart"),
        }
    }
}

fn place(items: &[V<'_>], n: i64) -> Option<usize> {
    usize::try_from(n).ok().filter(|&n| n < items.len())
}

fn field<'p>(ty: Ty, value: V<'p>, name: &str) -> V<'p> {
    let own = ty.fields().iter().position(|(field, _)| *field == name);
    match value {
        V::Record(mut fields) => fields.swap_remove(own.expect("a field")),
        other => panic!("{other:?} has no fields"),
    }
}

fn is_same(a: &V<'_>, b: &V<'_>) -> bool {
    let all = |a: &[V<'_>], b: &[V<'_>]| {
        a.len() == b.len() && a.iter().zip(b).all(|(a, b)| is_same(a, b))
    };
    match (a, b) {
        (V::Null, V::Null) => true,
        (V::Null, _) | (_, V::Null) => false,
        (V::Int(a), V::Int(b)) => a == b,
        (V::Str(a), V::Str(b)) => a == b,
        (V::Bool(a), V::Bool(b)) => a == b,
        (V::List(a), V::List(b)) | (V::Record(a), V::Record(b)) => all(a, b),
        (V::Case(n, a), V::Case(m, b)) => n == m && all(a, b),
        (V::Map(a), V::Map(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b)
                    .all(|((k, v), (l, w))| k == l && is_same(v, w))
        }
        other => panic!("{other:?} are not compared"),
    }
}

fn is_less(a: &V<'_>, b: &V<'_>) -> bool {
    match (a, b) {
        (V::Int(a), V::Int(b)) => a < b,
        (V::Str(a), V::Str(b)) => a.chars().lt(b.chars()),
        other => panic!("{other:?} have no order"),
    }
}

/// What the function of the type tells of a value.
fn told(ty: Ty, value: &V<'_>) -> String {
    let list = |items: &[V<'_>], ty: Ty| {
        let items: String = items.iter().map(|item| told(ty, item) + ",").collect();
        format!("[{items}]")
    };
    let record = |ty: Ty, fields: &[V<'_>]| {
        let fields = fields.iter().zip(ty.fields());
        let fields: Vec<String> = fields.map(|(value, (_, ty))| told(*ty, value)).collect();
        format!("({})", fields.join(" "))
    };
    let maybe = |ty: Ty| match value {
        V::Null => "null".into(),
        value => format!("some {}", told(ty, value)),
    };
    match (ty, value) {
        (Ty::MaybeInt, _) => maybe(Ty::Int),
        (Ty::MaybeStr, _) => maybe(Ty::Str),
        (Ty::MaybeItem, _) => maybe(Ty::Item),
        (_, V::Int(n)) => n.to_string(),
        (_, V::Str(text)) => text.clone(),
        (_, V::Bool(b)) => if *b { "yes" } else { "no" }.into(),
        (_, V::List(items)) => list(items, ty.element().expect("a list")),
        (_, V::Map(entries)) => {
            let entries = entries
                .iter()
                .map(|(k, v)| format!("{k}={},", told(Ty::Int, v)));
            format!("[{}]", entries.collect::<String>())
        }
        (_, V::Record(fields)) => record(ty, fields),
        (_, V::Case(case, values)) => match (case, &values[..]) {
            (0, []) => "dot".into(),
            (1, [radius]) => format!("circle {}", told(Ty::Int, radius)),
            (2, [item, high]) => format!("box {} {}", told(Ty::Item, item), told(Ty::Int, high)),
            (3, [shape, by]) => {
                format!(
                    "owned ({}) {}",
                    told(Ty::Shape, shape),
                    told(Ty::MaybeStr, by)
                )
            }
            other => panic!("{other:?} is no Shape"),
        },
        other => panic!("{other:?} is not told"),
    }
}
