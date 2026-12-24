//! The model: it evaluates the statements of a program over plain values.

use std::collections::{BTreeMap, VecDeque};

use ryo_rt::abi::testing::EffectEvent;

use super::{Catch, Cond, Does, Expr, Op, Program, Reply, Stmt, Ty, What, Which};

/// How a program is run.
#[derive(Clone, Copy, Debug)]
pub struct Setting {
    /// The steps of a turn. `None` is more than any program takes.
    pub budget: Option<u32>,
    /// A signal comes at this step.
    pub at_step: Option<u64>,
    /// A signal comes in this wait.
    pub at_wait: Option<usize>,
    /// The frames that there is room for.
    pub room: u64,
}

impl Default for Setting {
    fn default() -> Setting {
        Setting {
            budget: None,
            at_step: None,
            at_wait: None,
            room: u64::MAX,
        }
    }
}

/// What a run shows, in the words of the harness.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Expected {
    pub end: String,
    pub calls: Vec<u32>,
    pub logged: Vec<String>,
    pub waits: Vec<String>,
    pub steps: u64,
    pub deepest: u64,
    pub asked: Vec<String>,
    pub effects: Vec<EffectEvent>,
}

/// The largest work, and the largest values, of a program that is run.
const FUEL: u32 = 4_000;
const LONGEST: usize = 400;

#[derive(Clone, PartialEq, Eq, Debug)]
enum V {
    Int(i64),
    Str(String),
    List(Vec<V>),
    Map(BTreeMap<String, i64>),
    Pair(String, i64),
}

impl V {
    /// What a local has before it is set.
    fn first(ty: Ty) -> V {
        match ty {
            Ty::Int => V::Int(0),
            Ty::Str => V::Str("x".into()),
            Ty::Ints => V::List(vec![V::Int(5), V::Int(6), V::Int(7)]),
            Ty::Names => V::List(["x", "y", "z"].map(|s| V::Str(s.into())).into()),
            Ty::Counts => V::Map([("a".into(), 1), ("b".into(), 2)].into()),
            Ty::Pair => V::Pair("x".into(), 5),
            Ty::Pairs => V::List(vec![V::first(Ty::Pair); 3]),
        }
    }

    fn int(&self) -> i64 {
        match self {
            V::Int(n) => *n,
            v => panic!("{v:?} is no `int`"),
        }
    }

    fn str(&self) -> &str {
        match self {
            V::Str(s) => s,
            v => panic!("{v:?} is no `str`"),
        }
    }

    fn list(&mut self) -> &mut Vec<V> {
        match self {
            V::List(l) => l,
            v => panic!("{v:?} is no list"),
        }
    }

    fn shown(&self) -> String {
        let int = |n: &i64| format!("Int({n})");
        match self {
            V::Int(n) => int(n),
            V::Str(s) => format!("{s:?}"),
            V::List(l) => {
                let all: Vec<_> = l.iter().map(V::shown).collect();
                format!("[{}]", all.join(", "))
            }
            V::Map(m) => {
                let all = m.iter().map(|(k, n)| format!("{k:?}: {}", int(n)));
                format!("{{{}}}", all.collect::<Vec<_>>().join(", "))
            }
            V::Pair(name, n) => format!("pair(name: {name:?}, count: {})", int(n)),
        }
    }
}

#[derive(Clone, PartialEq, Eq, Debug)]
enum Why {
    Oops(String),
    Fault(&'static str),
    Signal,
}

/// A failure: what, where, and the calls that it has given up.
#[derive(Clone, Debug)]
struct Fail {
    why: Why,
    at: u32,
    calls: Vec<u32>,
}

impl Fail {
    fn shown(&self) -> String {
        match &self.why {
            Why::Oops(s) => format!("oops(what: {s:?}) at {}:1", self.at),
            Why::Fault(name) => format!("{name} at {}:1", self.at),
            Why::Signal => "Cancel".into(),
        }
    }
}

enum Stop {
    Fail(Fail),
    /// The program is too much.
    TooMuch,
}

type Done<T> = Result<T, Stop>;

fn fault<T>(name: &'static str, at: u32) -> Done<T> {
    fail(Why::Fault(name), at)
}

fn fail<T>(why: Why, at: u32) -> Done<T> {
    Err(Stop::Fail(Fail {
        why,
        at,
        calls: Vec::new(),
    }))
}

/// The state of the task.
struct Task<'a> {
    program: &'a Program,
    setting: &'a Setting,
    answers: VecDeque<super::Answer>,
    /// The steps until the next slow one, and whether a yield is owed.
    left: u64,
    owed: bool,
    /// A signal has come and is not delivered.
    signal: bool,
    depth: u64,
    marks: u64,
    fuel: u32,
    out: Expected,
}

/// A function that is being evaluated.
struct Scope {
    vars: Vec<V>,
    suspending: bool,
    /// In deferred code, where checks hold signals back.
    holds: bool,
}

/// Evaluates the program. `None` if it is too much.
pub fn eval(program: &Program, setting: &Setting) -> Option<Expected> {
    let mut task = Task {
        program,
        setting,
        answers: program.answers.clone().into(),
        left: 0,
        owed: false,
        signal: false,
        depth: 0,
        marks: 0,
        fuel: FUEL,
        out: Expected {
            end: String::new(),
            calls: Vec::new(),
            logged: Vec::new(),
            waits: Vec::new(),
            steps: 0,
            deepest: 0,
            asked: Vec::new(),
            effects: Vec::new(),
        },
    };
    task.left = task.turn();
    let last = program.funcs.len() - 1;
    if setting.room == 0 {
        // Even the first call is one too many, and it has no place.
        task.out.end = "failed stack_overflow at no place".into();
        return Some(task.out);
    }
    match task.call(last, Vec::new()) {
        Ok(v) => task.out.end = format!("done {}", v.shown()),
        Err(Stop::Fail(f)) => {
            task.out.end = format!("failed {}", f.shown());
            task.out.calls = f.calls;
        }
        Err(Stop::TooMuch) => return None,
    }
    Some(task.out)
}

impl Task<'_> {
    fn turn(&self) -> u64 {
        self.setting.budget.map_or(1 << 40, u64::from)
    }

    fn burn(&mut self) -> Done<()> {
        self.fuel = self.fuel.checked_sub(1).ok_or(Stop::TooMuch)?;
        Ok(())
    }

    /// The task waits here. `holds` if no signal may come of it.
    fn wait(&mut self, at: u32, holds: bool) -> Done<()> {
        if self.setting.at_wait == Some(self.out.waits.len()) {
            self.signal = true;
        }
        let delivered = self.signal && !holds;
        let told = if delivered { ", Cancel" } else { "" };
        let steps = self.out.steps;
        self.out.waits.push(format!("{at}:1 after {steps}{told}"));
        self.signal &= holds;
        // Others have had their turn. A signal that is still there makes the
        // next check a slow one.
        self.owed = false;
        self.left = if self.signal { 1 } else { self.turn() };
        match delivered {
            true => fail(Why::Signal, at),
            false => Ok(()),
        }
    }

    /// The start of an iteration.
    fn check(&mut self, at: u32, s: &Scope) -> Done<()> {
        let comes = self.setting.at_step == Some(self.out.steps);
        self.signal |= comes;
        self.out.steps += 1;
        self.left -= 1;
        if self.left > 0 && !comes && !(s.suspending && self.owed) {
            return Ok(());
        }
        if self.signal && !s.holds {
            self.signal = false;
            self.owed = false;
            self.left = self.turn();
            return fail(Why::Signal, at);
        }
        if s.suspending {
            return self.wait(at, s.holds);
        }
        self.owed = true;
        self.left = if self.signal { 1 } else { self.turn() };
        Ok(())
    }

    fn call(&mut self, func: usize, args: Vec<V>) -> Done<V> {
        let f = &self.program.funcs[func];
        self.depth += 1;
        self.out.deepest = self.out.deepest.max(self.depth);
        let mut scope = Scope {
            vars: args,
            suspending: f.suspending,
            holds: false,
        };
        scope.vars.extend(f.locals.iter().map(|ty| V::first(*ty)));
        let v = match self.all(&f.body, &mut scope) {
            Ok(()) => self.expr(&f.last, &mut scope),
            Err(stop) => Err(stop),
        };
        self.depth -= 1;
        v
    }

    fn all(&mut self, body: &[Stmt], s: &mut Scope) -> Done<()> {
        body.iter().try_for_each(|stmt| self.stmt(stmt, s))
    }

    fn stmt(&mut self, stmt: &Stmt, s: &mut Scope) -> Done<()> {
        self.burn()?;
        let at = stmt.id;
        match &stmt.does {
            Does::Set(v, e) => s.vars[*v] = self.expr(e, s)?,
            Does::Push(v, e) => {
                let e = self.expr(e, s)?;
                let list = s.vars[*v].list();
                if list.len() >= LONGEST {
                    return Err(Stop::TooMuch);
                }
                list.push(e);
            }
            Does::SetAt(v, i, e) => {
                let (i, e) = (self.expr(i, s)?.int(), self.expr(e, s)?);
                *element(&mut s.vars[*v], i, at)? = e;
            }
            Does::SetKey(v, k, e) => {
                let (k, e) = (self.expr(k, s)?, self.expr(e, s)?.int());
                let V::Map(m) = &mut s.vars[*v] else {
                    panic!("a map");
                };
                m.insert(k.str().into(), e);
            }
            Does::SetField(v, which, e) => {
                let e = self.expr(e, s)?;
                set_field(&mut s.vars[*v], *which, e);
            }
            Does::SetIn(v, i, which, e) => {
                let (i, e) = (self.expr(i, s)?.int(), self.expr(e, s)?);
                set_field(element(&mut s.vars[*v], i, at)?, *which, e);
            }
            Does::Take(x, v, i, e) => {
                let (i, e) = (self.expr(i, s)?.int(), self.expr(e, s)?);
                let old = std::mem::replace(element(&mut s.vars[*v], i, at)?, e);
                s.vars[*x] = old;
            }
            Does::If(cond, then, otherwise) => {
                let yes = match cond {
                    Cond::Less(a, b) => match (self.expr(a, s)?, self.expr(b, s)?) {
                        (V::Int(a), V::Int(b)) => a < b,
                        (a, b) => a.str() < b.str(),
                    },
                    Cond::Same(a, b) => self.expr(a, s)? == self.expr(b, s)?,
                };
                self.all(if yes { then } else { otherwise }, s)?;
            }
            Does::Repeat(v, n, body) => {
                for i in 0..*n {
                    self.check(at, s)?;
                    s.vars[*v] = V::Int(i);
                    self.all(body, s)?;
                }
            }
            Does::Each(x, v, body) => {
                for e in s.vars[*v].list().clone() {
                    self.check(at, s)?;
                    s.vars[*x] = e;
                    self.all(body, s)?;
                }
            }
            Does::Entries(k, n, v, body) => {
                let V::Map(m) = s.vars[*v].clone() else {
                    panic!("a map");
                };
                for (key, count) in m {
                    self.check(at, s)?;
                    s.vars[*k] = V::Str(key);
                    s.vars[*n] = V::Int(count);
                    self.all(body, s)?;
                }
            }
            Does::Throw(e) => {
                let e = self.expr(e, s)?;
                return fail(Why::Oops(e.str().into()), at);
            }
            Does::Catch(c) => self.catch(c, s)?,
            Does::Defer(body, last) => {
                let done = self.all(body, s);
                let held = std::mem::replace(&mut s.holds, true);
                let done = match (done, self.all(last, s)) {
                    (Err(Stop::TooMuch), _) | (_, Err(Stop::TooMuch)) => {
                        return Err(Stop::TooMuch);
                    }
                    (Err(Stop::Fail(first)), Err(Stop::Fail(second))) => {
                        // A signal goes on before anything else.
                        let swap = second.why == Why::Signal && first.why != Why::Signal;
                        let (goes, stays) = match swap {
                            true => (second, first),
                            false => (first, second),
                        };
                        self.out.logged.push(stays.shown());
                        Err(Stop::Fail(goes))
                    }
                    (first, second) => first.and(second),
                };
                s.holds = held;
                done?;
            }
        }
        Ok(())
    }

    fn catch(&mut self, c: &Catch, s: &mut Scope) -> Done<()> {
        let mark = c.savepoint.then(|| {
            self.marks += 1;
            self.out.effects.push(EffectEvent::Mark(self.marks));
            self.marks
        });
        let failed = match self.all(&c.body, s) {
            Ok(()) => {
                self.out.effects.extend(mark.map(EffectEvent::Release));
                return Ok(());
            }
            Err(Stop::TooMuch) => return Err(Stop::TooMuch),
            Err(Stop::Fail(f)) => f,
        };
        let said = match &failed.why {
            Why::Oops(what) => what.clone(),
            Why::Fault(name) if c.faults => (*name).into(),
            _ => return Err(Stop::Fail(failed)),
        };
        let undone = mark.map(|mark| EffectEvent::RollBack { mark, dropped: 0 });
        self.out.effects.extend(undone);
        s.vars[c.said] = V::Str(said);
        self.all(&c.arm, s)
    }

    /// Two operands, the left one first.
    fn two(&mut self, a: &Expr, b: &Expr, s: &mut Scope) -> Done<(V, V)> {
        Ok((self.expr(a, s)?, self.expr(b, s)?))
    }

    fn each(&mut self, all: &[Expr], s: &mut Scope) -> Done<Vec<V>> {
        all.iter().map(|e| self.expr(e, s)).collect()
    }

    fn expr(&mut self, e: &Expr, s: &mut Scope) -> Done<V> {
        self.burn()?;
        let at = e.id;
        Ok(match &e.what {
            What::Int(n) => V::Int(*n),
            What::Str(text) => V::Str((*text).into()),
            What::Var(v) => s.vars[*v].clone(),
            What::Op(op, a, b) => {
                let (a, b) = self.two(a, b, s)?;
                let (a, b) = (a.int(), b.int());
                let n = match op {
                    Op::Add => a.checked_add(b),
                    Op::Sub => a.checked_sub(b),
                    Op::Mul => a.checked_mul(b),
                    Op::Rem if b == 0 => return fault("division_by_zero", at),
                    // It has the sign of `a`, and no overflow: `a % -1` is 0.
                    Op::Rem => Some(a.wrapping_rem(b)),
                };
                match n {
                    Some(n) => V::Int(n),
                    None => return fault("overflow", at),
                }
            }
            What::Len(e) => V::Int(match self.expr(e, s)? {
                V::Str(s) => s.chars().count(),
                V::List(l) => l.len(),
                V::Map(m) => m.len(),
                v => panic!("{v:?} has no length"),
            } as i64),
            What::At(v, i) => {
                let i = self.expr(i, s)?.int();
                element(&mut s.vars[*v], i, at)?.clone()
            }
            What::CountAt(v, k, otherwise) => {
                let k = self.expr(k, s)?;
                match &s.vars[*v] {
                    V::Map(m) => V::Int(m.get(k.str()).copied().unwrap_or(*otherwise)),
                    v => panic!("{v:?} is no map"),
                }
            }
            What::Count(v) => match &s.vars[*v] {
                V::Pair(_, n) => V::Int(*n),
                v => panic!("{v:?} is no pair"),
            },
            What::Name(v) => match &s.vars[*v] {
                V::Pair(name, _) => V::Str(name.clone()),
                v => panic!("{v:?} is no pair"),
            },
            What::Concat(a, b) => {
                let (a, b) = self.two(a, b, s)?;
                text(a.str().to_owned() + b.str())?
            }
            What::Text(parts) => {
                let parts = self.each(parts, s)?.into_iter().map(|v| match v {
                    V::Int(n) => n.to_string(),
                    v => v.str().into(),
                });
                text(parts.collect())?
            }
            What::List(all) => V::List(self.each(all, s)?),
            What::Slice(v, from, to) => {
                let (from, to) = self.two(from, to, s)?;
                let (from, to) = (from.int(), to.int());
                let list = s.vars[*v].list();
                if from < 0 || to < from || to > list.len() as i64 {
                    return fault("index", at);
                }
                V::List(list[from as usize..to as usize].to_vec())
            }
            What::Map(entries) => {
                let mut m = BTreeMap::new();
                let mut all = Vec::new();
                for (k, n) in entries {
                    all.push(self.two(k, n, s)?);
                }
                // The later one of two with the same key stays.
                m.extend(all.iter().map(|(k, n)| (k.str().to_owned(), n.int())));
                V::Map(m)
            }
            What::Pair(name, count) => {
                let (name, count) = self.two(name, count, s)?;
                V::Pair(name.str().into(), count.int())
            }
            What::Call(func, args) => {
                let args = self.each(args, s)?;
                if self.depth >= self.setting.room {
                    return fault("stack_overflow", at);
                }
                match self.call(*func, args) {
                    Err(Stop::Fail(mut f)) => {
                        f.calls.push(at);
                        return Err(Stop::Fail(f));
                    }
                    done => done?,
                }
            }
            What::Plan(a, b) => {
                let (a, b) = self.two(a, b, s)?;
                let asked = format!("plan p0({}, {})", a.shown(), b.shown());
                self.out.asked.push(asked);
                let answer = self.answers.pop_front().ok_or(Stop::TooMuch)?;
                for _ in 0..answer.waits {
                    self.wait(at, false)?;
                }
                match answer.reply {
                    Reply::Int(n) => V::Int(n),
                    Reply::Oops(what) => return fail(Why::Oops(what.into()), at),
                    Reply::Fault => return fault("not_unique", at),
                }
            }
        })
    }
}

fn text(s: String) -> Done<V> {
    match s.len() > LONGEST {
        true => Err(Stop::TooMuch),
        false => Ok(V::Str(s)),
    }
}

/// The element of a list, or the fault at this place.
fn element(list: &mut V, i: i64, at: u32) -> Done<&mut V> {
    let found = usize::try_from(i).ok();
    match found.and_then(|i| list.list().get_mut(i)) {
        Some(v) => Ok(v),
        None => fault("index", at),
    }
}

fn set_field(pair: &mut V, which: Which, value: V) {
    match (pair, which, value) {
        (V::Pair(name, _), Which::Name, V::Str(s)) => *name = s,
        (V::Pair(_, count), Which::Count, V::Int(n)) => *count = n,
        other => panic!("{other:?}"),
    }
}
