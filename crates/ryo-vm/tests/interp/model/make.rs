//! Draws programs, and makes them smaller.

use super::{Answer, Catch, Cond, Does, Expr, Func, Op, Program, Reply, Stmt, Ty, What, Which};

/// Splitmix64: the same numbers for the same seed, everywhere.
pub struct Random(u64);

impl Random {
    pub fn new(seed: u64) -> Random {
        Random(seed)
    }

    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    /// A number below `n`.
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    /// Whether one of `n` equal chances has come.
    fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    fn of<T: Copy>(&mut self, all: &[T]) -> T {
        all[self.below(all.len())]
    }
}

const TEXTS: [&str; 6] = ["", "a", "b", "ab", "é", "zz"];

/// Draws the program of a seed.
pub fn program(seed: u64) -> Program {
    let mut random = Random::new(seed);
    let count = 1 + random.below(4);
    let savepoints = random.one_in(2);
    let mut make = Make {
        random,
        next: 1,
        funcs: Vec::new(),
        stmts: 0,
        suspending: false,
        params: Vec::new(),
        types: Vec::new(),
        savepoints,
    };
    for i in 0..count {
        let f = make.func(i + 1 == count);
        make.funcs.push(f);
    }
    let answers = (0..60).map(|_| {
        let random = &mut make.random;
        let reply = match random.below(16) {
            0 => Reply::Oops(random.of(&TEXTS)),
            1 => Reply::Fault,
            _ => Reply::Int(random.below(5) as i64 - 1),
        };
        let waits = random.below(3) as u32;
        Answer { waits, reply }
    });
    let answers = answers.collect();
    Program {
        funcs: make.funcs,
        answers,
    }
}

/// The most statements of a program.
const STMTS: usize = 120;

struct Make {
    random: Random,
    /// The number of the next expression or statement.
    next: u32,
    funcs: Vec<Func>,
    stmts: usize,
    /// Of the function that is drawn: whether it can wait, its parameters,
    /// and the types of all its variables.
    suspending: bool,
    params: Vec<(Ty, bool)>,
    types: Vec<Ty>,
    /// Whether what the program does has to be undone, so that each `catch`
    /// around it is a savepoint (§19.5(1)).
    savepoints: bool,
}

impl Make {
    fn func(&mut self, last: bool) -> Func {
        let params = match last {
            true => 0,
            false => self.random.below(4),
        };
        self.params = (0..params)
            .map(|_| (self.random.of(&Ty::ALL), self.random.one_in(2)))
            .collect();
        // One of each type, so that there is always something to change.
        let mut locals = Ty::ALL.to_vec();
        for _ in 0..self.random.below(4) {
            locals.push(self.random.of(&Ty::ALL));
        }
        self.suspending = last || !self.random.one_in(3);
        let params = self.params.iter().map(|p| p.0);
        self.types = params.chain(locals.iter().copied()).collect();
        let body = self.block(3);
        let result = self.random.of(&Ty::ALL);
        Func {
            params: self.params.clone(),
            locals,
            result,
            suspending: self.suspending,
            body,
            last: self.expr(result, 2),
        }
    }

    fn id(&mut self) -> u32 {
        self.next += 1;
        self.next - 1
    }

    /// A variable of this type, if there is one that can be read, or changed.
    fn var(&mut self, ty: Ty, changes: bool) -> usize {
        let fits = |v: &usize| {
            let free = self.params.get(*v).is_none_or(|(_, moved)| *moved);
            self.types[*v] == ty && (free || !changes)
        };
        let all: Vec<_> = (0..self.types.len()).filter(fits).collect();
        self.random.of(&all)
    }

    fn block(&mut self, depth: usize) -> Vec<Stmt> {
        let n = self.random.below(if depth == 3 { 9 } else { 4 });
        let mut all = Vec::new();
        for _ in 0..n {
            if self.stmts < STMTS {
                self.stmts += 1;
                all.push(self.stmt(depth));
            }
        }
        all
    }

    fn stmt(&mut self, depth: usize) -> Stmt {
        let id = self.id();
        let which = self.random.of(&[Which::Name, Which::Count]);
        let field = match which {
            Which::Name => Ty::Str,
            Which::Count => Ty::Int,
        };
        let list = self.random.of(&[Ty::Ints, Ty::Names, Ty::Pairs]);
        // The deeper, the fewer that have others in them.
        let kinds = if depth == 0 { 11 } else { 21 };
        let does = match self.random.below(kinds) {
            0..=3 => {
                let ty = self.random.of(&Ty::ALL);
                Does::Set(self.var(ty, true), self.expr(ty, 3))
            }
            4 | 5 => Does::Push(self.var(list, true), self.expr(list.elem(), 2)),
            6 => {
                let (v, i) = (self.var(list, true), self.index());
                Does::SetAt(v, i, self.expr(list.elem(), 2))
            }
            7 => {
                let (v, k) = (self.var(Ty::Counts, true), self.expr(Ty::Str, 1));
                Does::SetKey(v, k, self.expr(Ty::Int, 2))
            }
            8 => Does::SetField(self.var(Ty::Pair, true), which, self.expr(field, 2)),
            9 => {
                let (v, i) = (self.var(Ty::Pairs, true), self.index());
                Does::SetIn(v, i, which, self.expr(field, 2))
            }
            10 => match self.random.below(6) {
                0 => Does::Throw(self.expr(Ty::Str, 1)),
                _ => {
                    let (x, v) = (self.var(list.elem(), true), self.var(list, true));
                    let i = self.index();
                    Does::Take(x, v, i, self.expr(list.elem(), 2))
                }
            },
            11 | 12 => {
                let ty = self.random.of(&Ty::ALL);
                let cond = match self.random.below(3) {
                    0 => Cond::Less(self.expr(Ty::Int, 2), self.expr(Ty::Int, 2)),
                    1 => Cond::Less(self.expr(Ty::Str, 2), self.expr(Ty::Str, 2)),
                    _ => Cond::Same(self.expr(ty, 1), self.expr(ty, 1)),
                };
                Does::If(cond, self.block(depth - 1), self.block(depth - 1))
            }
            13 | 14 => {
                let n = self.random.below(5) as i64;
                Does::Repeat(self.var(Ty::Int, true), n, self.block(depth - 1))
            }
            15 => {
                let (x, v) = (self.var(list.elem(), true), self.var(list, false));
                Does::Each(x, v, self.block(depth - 1))
            }
            16 => {
                let (k, n) = (self.var(Ty::Str, true), self.var(Ty::Int, true));
                let v = self.var(Ty::Counts, false);
                Does::Entries(k, n, v, self.block(depth - 1))
            }
            17 | 18 => Does::Catch(Catch {
                faults: self.random.one_in(2),
                // It can wait.
                savepoint: self.suspending && self.savepoints,
                body: self.block(depth - 1),
                said: self.var(Ty::Str, true),
                arm: self.block(depth - 1),
            }),
            _ => Does::Defer(self.block(depth - 1), self.block(depth - 1)),
        };
        Stmt { id, does }
    }

    /// An `int` that is often the place of an element.
    fn index(&mut self) -> Expr {
        match self.random.below(30) {
            0 => self.expr(Ty::Int, 1),
            _ => {
                let n = self.random.of(&[0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 2, 3]);
                self.node(Ty::Int, What::Int(n))
            }
        }
    }

    fn node(&mut self, ty: Ty, what: What) -> Expr {
        let id = self.id();
        Expr { id, ty, what }
    }

    fn boxed(&mut self, ty: Ty, depth: usize) -> Box<Expr> {
        Box::new(self.expr(ty, depth))
    }

    fn some(&mut self, ty: Ty, depth: usize) -> Vec<Expr> {
        (0..self.random.below(4))
            .map(|_| self.expr(ty, depth))
            .collect()
    }

    fn expr(&mut self, ty: Ty, depth: usize) -> Expr {
        if depth > 0
            && self.random.one_in(5)
            && let Some(call) = self.call(ty, depth - 1)
        {
            return self.node(ty, call);
        }
        if depth == 0 || self.random.one_in(4) {
            let what = match self.random.below(3) {
                0 => constant(ty, &mut self.random),
                _ => What::Var(self.var(ty, false)),
            };
            return self.node(ty, what);
        }
        let d = depth - 1;
        let what = match ty {
            Ty::Int => match self.random.below(8) {
                0..=2 => {
                    let op = self.random.of(&[
                        Op::Add,
                        Op::Add,
                        Op::Add,
                        Op::Sub,
                        Op::Sub,
                        Op::Mul,
                        Op::Rem,
                    ]);
                    let a = self.boxed(ty, d);
                    let b = match op {
                        Op::Rem if !self.random.one_in(8) => {
                            let n = self.random.of(&[-3, -1, 2, 7]);
                            Box::new(self.node(ty, What::Int(n)))
                        }
                        _ => self.boxed(ty, d),
                    };
                    What::Op(op, a, b)
                }
                3 => {
                    let of = self.random.of(&[Ty::Str, Ty::Ints, Ty::Counts, Ty::Pairs]);
                    What::Len(self.boxed(of, d))
                }
                4 => What::At(self.var(Ty::Ints, false), Box::new(self.index())),
                5 => {
                    let v = self.var(Ty::Counts, false);
                    What::CountAt(v, self.boxed(Ty::Str, d), 7)
                }
                6 if self.suspending => What::Plan(self.boxed(ty, d), self.boxed(Ty::Str, d)),
                _ => What::Count(self.var(Ty::Pair, false)),
            },
            Ty::Str => match self.random.below(5) {
                0 => What::Concat(self.boxed(ty, d), self.boxed(ty, d)),
                1 => What::At(self.var(Ty::Names, false), Box::new(self.index())),
                2 => What::Name(self.var(Ty::Pair, false)),
                _ => {
                    let mut parts = self.some(Ty::Int, d);
                    parts.extend(self.some(ty, d));
                    What::Text(parts)
                }
            },
            Ty::Ints | Ty::Names | Ty::Pairs => match self.random.below(3) {
                0 => {
                    let v = self.var(ty, false);
                    let zero = self.node(Ty::Int, What::Int(0));
                    let from = match self.random.below(3) {
                        0 => self.index(),
                        _ => zero,
                    };
                    What::Slice(v, Box::new(from), Box::new(self.index()))
                }
                _ => {
                    // Rarely an empty one, for then nothing can be taken out.
                    let mut all = self.some(ty.elem(), d);
                    if all.is_empty() && !self.random.one_in(4) {
                        all.push(self.expr(ty.elem(), d));
                    }
                    What::List(all)
                }
            },
            Ty::Counts => {
                let n = self.random.below(4);
                let entry = |_| (self.expr(Ty::Str, d), self.expr(Ty::Int, d));
                What::Map((0..n).map(entry).collect())
            }
            Ty::Pair => match self.random.below(3) {
                0 => What::At(self.var(Ty::Pairs, false), Box::new(self.index())),
                _ => What::Pair(self.boxed(Ty::Str, d), self.boxed(Ty::Int, d)),
            },
        };
        self.node(ty, what)
    }

    /// A call of an earlier function that gives this type, if there is one
    /// that the function here can call.
    fn call(&mut self, ty: Ty, depth: usize) -> Option<What> {
        let fits = |f: &Func| f.result == ty && (self.suspending || !f.suspending);
        let all: Vec<_> = (0..self.funcs.len())
            .filter(|i| fits(&self.funcs[*i]))
            .collect();
        if all.is_empty() {
            return None;
        }
        let func = self.random.of(&all);
        let params = self.funcs[func].params.clone();
        let args = params.iter().map(|(ty, _)| self.expr(*ty, depth)).collect();
        Some(What::Call(func, args))
    }
}

/// A value of the type that is written down.
fn constant(ty: Ty, random: &mut Random) -> What {
    match ty {
        Ty::Int => What::Int(match random.below(40) {
            0 => i64::MAX,
            1 => i64::MIN,
            n => (n % 9) as i64 - 3,
        }),
        Ty::Str => What::Str(random.of(&TEXTS)),
        _ => simplest(ty, 0),
    }
}

/// The simplest value of a type. `id` is for the parts that it may have.
fn simplest(ty: Ty, id: u32) -> What {
    let part = |ty| {
        Box::new(Expr {
            id,
            ty,
            what: simplest(ty, id),
        })
    };
    match ty {
        Ty::Int => What::Int(1),
        Ty::Str => What::Str("a"),
        Ty::Ints | Ty::Names | Ty::Pairs => What::List(Vec::new()),
        Ty::Counts => What::Map(Vec::new()),
        Ty::Pair => What::Pair(part(Ty::Str), part(Ty::Int)),
    }
}

// ---- smaller programs ----

/// Makes the `n`th of all single changes that make a program smaller.
/// `false` if there are not so many.
pub fn reduce(p: &mut Program, n: usize) -> bool {
    let mut n = n;
    p.funcs
        .iter_mut()
        .rev()
        .any(|f| reduce_all(&mut f.body, &mut n) || reduce_expr(&mut f.last, &mut n))
}

/// Whether this change is the one, which counts down to it.
fn now(n: &mut usize) -> bool {
    let now = *n == 0;
    *n = n.wrapping_sub(1);
    now
}

fn reduce_all(all: &mut Vec<Stmt>, n: &mut usize) -> bool {
    for i in 0..all.len() {
        if now(n) {
            all.remove(i);
            return true;
        }
        // What stands inside in its place.
        let inner: Vec<&Vec<Stmt>> = match &all[i].does {
            Does::If(_, a, b) | Does::Defer(a, b) => vec![a, b],
            Does::Catch(c) => vec![&c.body, &c.arm],
            Does::Repeat(.., a) | Does::Each(.., a) | Does::Entries(.., a) => vec![a],
            _ => vec![],
        };
        for inner in inner {
            if !inner.is_empty() && now(n) {
                let inner = inner.clone();
                all.splice(i..=i, inner);
                return true;
            }
        }
        let found = match &mut all[i].does {
            Does::Set(_, e) | Does::Push(_, e) | Does::SetField(.., e) | Does::Throw(e) => {
                reduce_expr(e, n)
            }
            Does::SetAt(_, a, b)
            | Does::SetKey(_, a, b)
            | Does::SetIn(_, a, _, b)
            | Does::Take(.., a, b) => reduce_expr(a, n) || reduce_expr(b, n),
            Does::If(Cond::Less(x, y) | Cond::Same(x, y), a, b) => {
                reduce_expr(x, n) || reduce_expr(y, n) || reduce_all(a, n) || reduce_all(b, n)
            }
            Does::Repeat(.., a) | Does::Each(.., a) | Does::Entries(.., a) => reduce_all(a, n),
            Does::Catch(c) => reduce_all(&mut c.body, n) || reduce_all(&mut c.arm, n),
            Does::Defer(a, b) => reduce_all(a, n) || reduce_all(b, n),
        };
        if found {
            return true;
        }
    }
    false
}

fn reduce_expr(e: &mut Expr, n: &mut usize) -> bool {
    let simple = match &e.what {
        What::Int(_) | What::Str(_) | What::Var(_) => true,
        What::List(all) => all.is_empty(),
        What::Map(all) => all.is_empty(),
        _ => false,
    };
    if simple {
        return false;
    }
    if !matches!(e.what, What::Pair(..)) && now(n) {
        e.what = simplest(e.ty, e.id);
        return true;
    }
    match &mut e.what {
        What::Op(_, a, b)
        | What::Concat(a, b)
        | What::Slice(_, a, b)
        | What::Pair(a, b)
        | What::Plan(a, b) => reduce_expr(a, n) || reduce_expr(b, n),
        What::Len(a) | What::At(_, a) | What::CountAt(_, a, _) => reduce_expr(a, n),
        What::Text(all) | What::List(all) => {
            for i in 0..all.len() {
                if now(n) {
                    all.remove(i);
                    return true;
                }
            }
            all.iter_mut().any(|e| reduce_expr(e, n))
        }
        What::Call(_, all) => all.iter_mut().any(|e| reduce_expr(e, n)),
        What::Map(all) => {
            for i in 0..all.len() {
                if now(n) {
                    all.remove(i);
                    return true;
                }
            }
            all.iter_mut()
                .any(|(k, v)| reduce_expr(k, n) || reduce_expr(v, n))
        }
        What::Int(_) | What::Str(_) | What::Var(_) | What::Count(_) | What::Name(_) => false,
    }
}
