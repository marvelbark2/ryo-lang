//! What a program of the model does, over plain values: each value is a copy, a
//! variable is replaced, and nothing is counted. This is written from the rules
//! (§7.1, §7.4, §7.6 to §7.9), and knows nothing of the code.

use super::tree::{
    Arm, At, BY, BY_DEFAULT, Block, CONTEXTS, Cmp, Expr, Kind, NOTE, Name, Op, Pat, Place, Program,
    S, Step, Stmt, Ty,
};
use crate::programs::LIBRARY;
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

type Locals<'p> = Vec<Option<V<'p>>>;

#[derive(Debug)]
pub enum Closure<'p> {
    /// The name of its function, its parameter, its body, and what is captured:
    /// here that is all there is. The last one says how many hold one another.
    Lambda(String, Name, &'p Expr, Locals<'p>, usize),
    /// A function of the program.
    Func(usize),
}

impl Closure<'_> {
    fn depth(&self) -> usize {
        match self {
            Closure::Lambda(.., depth) => *depth,
            Closure::Func(_) => 0,
        }
    }
}

/// What a program ends with that gives no value.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Why {
    Fault(FaultKind),
    /// The error of a text that is not of the type.
    Invalid,
}

impl Why {
    pub fn told(self) -> String {
        match self {
            Why::Fault(kind) => format!("fault {}", kind.name()),
            Why::Invalid => "error Invalid".into(),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Failed {
    pub why: Why,
    /// The chains of functions in which it is, the innermost first, each
    /// function with its place. A native that calls back begins a new chain.
    pub traces: Vec<Vec<(String, At)>>,
}

/// Who calls a function.
#[derive(Clone, Copy, PartialEq, Eq)]
enum By {
    Code,
    Native,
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
    /// How many objects the contexts keep.
    pub kept: u64,
}

/// How many nodes a run evaluates at most.
const PATIENCE: u32 = 40_000;
/// How long a list or a text becomes at most.
const LONGEST: usize = 1_000;
/// How many lambdas hold one another at most.
const DEEPEST: usize = 100;

struct Run<'p> {
    program: &'p Program,
    name: String,
    /// What the function gives.
    result: Ty,
    locals: Locals<'p>,
    contexts: [Option<V<'p>>; CONTEXTS.len()],
    said: Vec<String>,
    left: u32,
}

/// Runs the last function of a program. `None` if it takes too long.
pub fn run(program: &Program) -> Option<Did> {
    let mut run = Run {
        program,
        name: "main".into(),
        result: Ty::Str,
        locals: Vec::new(),
        contexts: [None, None],
        said: Vec::new(),
        left: PATIENCE,
    };
    let last = program.funcs.len() - 1;
    let ended = run.call(last, &program.args, (0, 0));
    let end = match ended {
        Ok(value) => Ok(told(program.funcs[last].result, &value)),
        Err(Stop::Failed(failed)) => Err(failed),
        Err(Stop::Tired) => return None,
        Err(other) => panic!("{other:?} leaves the program"),
    };
    // The text of the first one is made, and the second one is a number.
    let kept = u64::from(run.contexts[0].is_some());
    let said = run.said;
    Some(Did { end, said, kept })
}

impl<'p> Run<'p> {
    fn fail<T>(&self, kind: FaultKind, at: At) -> Ends<'p, T> {
        self.ends(Why::Fault(kind), at)
    }

    fn ends<T>(&self, why: Why, at: At) -> Ends<'p, T> {
        let traces = vec![vec![(self.name.clone(), at)]];
        Err(Stop::Failed(Failed { why, traces }))
    }

    fn set(&mut self, name: Name, value: V<'p>) {
        put(&mut self.locals, name, value);
    }

    fn get(&self, name: Name) -> &V<'p> {
        let value = self.locals.get(name as usize).and_then(Option::as_ref);
        value.expect("a name has a value")
    }

    /// Runs something in a function of its own, which is called at `at`.
    fn within<T>(
        &mut self,
        (name, result, locals): (String, Ty, Locals<'p>),
        (by, at): (By, At),
        go: impl FnOnce(&mut Self) -> Ends<'p, T>,
    ) -> Ends<'p, T> {
        let locals = std::mem::replace(&mut self.locals, locals);
        let name = std::mem::replace(&mut self.name, name);
        let own = std::mem::replace(&mut self.result, result);
        let ended = go(self);
        (self.locals, self.name, self.result) = (locals, name, own);
        ended.map_err(|stop| match stop {
            Stop::Failed(mut failed) => {
                if by == By::Native {
                    failed.traces.push(Vec::new());
                }
                let trace = failed.traces.last_mut().expect("a chain");
                trace.push((self.name.clone(), at));
                Stop::Failed(failed)
            }
            other => other,
        })
    }

    /// The arguments in the order written, and then the defaults of the
    /// parameters that have none, each of which sees those before it.
    fn call(&mut self, func: usize, args: &'p [(usize, Expr)], at: At) -> Ends<'p, V<'p>> {
        let params = &self.program.funcs[func].params;
        let mut given: Vec<Option<V<'p>>> = params.iter().map(|_| None).collect();
        for (n, arg) in args {
            given[*n] = Some(self.expr(arg, params[*n].ty)?);
        }
        let mut locals = Vec::new();
        for (n, param) in params.iter().enumerate() {
            let value = match given[n].take() {
                Some(value) => value,
                None => {
                    let default = param.default.as_ref().expect("an argument or a default");
                    let own = (format!("f{func}.param{n}"), param.ty, locals.clone());
                    self.within(own, (By::Code, at), |run| run.expr(default, param.ty))?
                }
            };
            put(&mut locals, param.name, value);
        }
        self.enter(func, locals, (By::Code, at))
    }

    fn enter(&mut self, func: usize, locals: Locals<'p>, from: (By, At)) -> Ends<'p, V<'p>> {
        let of = &self.program.funcs[func];
        let own = (format!("f{func}"), of.result, locals);
        self.within(own, from, |run| returned(run.block(&of.body, of.result)))
    }

    fn call_value(&mut self, f: &V<'p>, arg: V<'p>, from: (By, At)) -> Ends<'p, V<'p>> {
        let V::Fun(of) = f else {
            panic!("{f:?} is no function");
        };
        match &**of {
            Closure::Func(func) => {
                let mut locals = Vec::new();
                put(&mut locals, self.program.funcs[*func].params[0].name, arg);
                self.enter(*func, locals, from)
            }
            Closure::Lambda(name, param, body, captured, _) => {
                let mut locals = captured.clone();
                put(&mut locals, *param, arg);
                self.within((name.clone(), Ty::Int, locals), from, |run| {
                    returned(run.expr(body, Ty::Int))
                })
            }
        }
    }

    /// The name of a lambda of the function that runs. They have numbers, which
    /// are not told here.
    fn lambda(&self) -> String {
        self.name.trim_end_matches(".lambda").to_owned() + ".lambda"
    }

    fn context(&mut self, n: usize) -> V<'p> {
        if let Some(value) = &self.contexts[n] {
            return value.clone();
        }
        self.said.push(CONTEXTS[n].0.into());
        let value = match n {
            0 => V::Str("Ann".into()),
            _ => match self.context(0) {
                V::Str(text) => V::Int(text.len() as i64),
                other => panic!("{other:?} is no str"),
            },
        };
        self.contexts[n] = Some(value.clone());
        value
    }

    /// The default of the field that has one.
    fn by(&mut self) -> V<'p> {
        self.said.push(format!("default {BY_DEFAULT}"));
        V::Int(BY_DEFAULT)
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
        let mut value = match &expr.kind {
            Kind::If(cond, then, otherwise) => {
                let taken = if self.flag(cond)? { then } else { otherwise };
                return self.block(taken, want);
            }
            Kind::Block(block) => return self.block(block, want),
            Kind::Match(subject, arms) => return self.arms(subject, arms, want),
            _ => self.whole(expr)?,
        };
        if let (Ty::Span, Ty::Wide, V::Record(fields)) = (expr.ty, want, &mut value) {
            fields.extend([self.by(), V::Null]);
        }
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
            (Ty::Wide, V::Record(fields)) => matches!(fields[2], V::Int(by) if by < 50),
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
                let place = |name: &str| decls.iter().position(|(field, _)| *field == name);
                let mut fields: Vec<Option<V<'p>>> = decls.iter().map(|_| None).collect();
                if let Some(from) = from {
                    let V::Record(before) = self.expr(from, from.ty)? else {
                        panic!("no record");
                    };
                    for ((name, _), value) in from.ty.fields().iter().zip(before) {
                        fields[place(name).expect("a field")] = Some(value);
                    }
                }
                for (name, value) in given {
                    let own = place(name).expect("a field");
                    let want = if *name == NOTE { Ty::Str } else { decls[own].1 };
                    fields[own] = Some(self.expr(value, want)?);
                }
                let fields = fields.into_iter().zip(decls);
                let fields = fields.map(|(value, (name, _))| match value {
                    Some(value) => value,
                    None if *name == BY => self.by(),
                    None => V::Null,
                });
                let value = V::Record(fields.collect());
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
                let f = self.get(*name).clone();
                let arg = self.expr(arg, Ty::Int)?;
                self.call_value(&f, arg, (By::Code, at))?
            }
            Kind::Lambda(param, body) => {
                let locals = self.locals.clone();
                let held = locals.iter().flatten().filter_map(|value| match value {
                    V::Fun(of) => Some(of.depth()),
                    _ => None,
                });
                let depth = 1 + held.max().unwrap_or(0);
                if depth > DEEPEST {
                    return Err(Stop::Tired);
                }
                let name = self.lambda();
                V::Fun(Rc::new(Closure::Lambda(name, *param, body, locals, depth)))
            }
            Kind::Func(func) => V::Fun(Rc::new(Closure::Func(*func))),
            Kind::Apply(block) => {
                let own = (self.lambda(), expr.ty, self.locals.clone());
                self.within(own, (By::Native, at), |run| {
                    returned(run.block(block, expr.ty))
                })?
            }
            Kind::Twice(both) => {
                let (x, f) = self.both(both)?;
                let (inner, outer) = in_twice();
                let own = ("twice_in_ryo<int>".to_owned(), Ty::Int, Vec::new());
                self.within(own, (By::Code, at), |run| {
                    let x = run.call_value(&f, x, (By::Code, inner))?;
                    run.call_value(&f, x, (By::Code, outer))
                })?
            }
            Kind::Mapped(both) => {
                let (V::List(items), f) = self.both(both)? else {
                    panic!("no list");
                };
                let items = items.into_iter();
                let items = items.map(|item| self.call_value(&f, item, (By::Native, at)));
                V::List(items.collect::<Result<_, _>>()?)
            }
            Kind::Fetch(inner) => V::Str(self.text(inner)?),
            Kind::Parse(ty, inner) => {
                let text = self.text(inner)?;
                match text.parse::<i64>() {
                    Ok(n) if *ty != Ty::Small || (0..=99).contains(&n) => V::Int(n),
                    _ => return self.ends(Why::Invalid, at),
                }
            }
            Kind::Context(n) => self.context(*n),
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
            (Pat::Record(ty, fields), V::Record(values)) => {
                self.all(ty.fields(), fields, values, true)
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
            S::Defer(..) => {}
            S::Parallel(branches) => {
                // None of them waits, so each comes to its end in its turn.
                let mut values = Vec::new();
                for (name, value) in branches {
                    let own = (self.lambda(), value.ty, self.locals.clone());
                    let of = |run: &mut Self| run.expr(value, value.ty);
                    values.push((*name, self.within(own, (By::Native, at), of)?));
                }
                for (name, value) in values {
                    self.set(name, value);
                }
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
            S::Return(value) => return Err(Stop::Return(self.expr(value, self.result)?)),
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
            (Pat::Record(ty, fields), V::Record(values)) => {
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

fn put<'p>(locals: &mut Locals<'p>, name: Name, value: V<'p>) {
    let at = name as usize;
    if locals.len() <= at {
        locals.resize(at + 1, None);
    }
    locals[at] = Some(value);
}

/// The end of a function: that of its body, or of a `return` in it.
fn returned<'p>(end: Ends<'p, V<'p>>) -> Ends<'p, V<'p>> {
    match end {
        Err(Stop::Return(value)) => Ok(value),
        other => other,
    }
}

/// Where the function of the library calls what it is given: the call that is
/// the argument of the other one, and that.
fn in_twice() -> (At, At) {
    let calls = "f(f(x))";
    let mut lines = (0..).zip(LIBRARY.lines());
    let (line, column) = lines
        .find_map(|(n, line)| Some((n, line.find(calls)? as u32)))
        .expect("it is in the library");
    ((line, column + 2), (line, column))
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
