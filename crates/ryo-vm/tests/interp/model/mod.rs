//! Random programs against a model of them.
//!
//! A program is a value of [`Program`]: functions made of statements, whose
//! values are numbers, texts, lists, maps and records. They call each other,
//! loop, catch, defer and wait. `make` draws one, `lower` writes it as LIR through
//! `FuncBuilder`, and `eval` evaluates the *statements*, over plain Rust
//! values, and says everything that a run shows: its end with the place, the
//! calls given up, the log, the steps at each wait, what the runtime is
//! asked, and the savepoints. `eval` knows no LIR and shares nothing with
//! the interpreter.
//!
//! A run that differs is made smaller, one change at a time, while it still
//! differs, and what is left is printed with its seed.

mod eval;
mod lower;
mod make;

use core::fmt;
use std::panic::{AssertUnwindSafe, catch_unwind};

use ryo_ir::lir::examples::{End, Run};
use ryo_rt::abi::SignalKind;
use ryo_rt::signal::MAX_DEPTH;
use ryo_vm::interp::testing::GiveUp;

use crate::harness::{Seen, Way, load};
use crate::interp_cases::{Case, CaseRun, Script};
use eval::{Expected, Setting};
use make::Random;

/// The types of a program.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Ty {
    Int,
    Str,
    /// `[int]`.
    Ints,
    /// `[str]`.
    Names,
    /// `map<str, int>`.
    Counts,
    /// A record of `name: str` and `count: int`.
    Pair,
    /// `[pair]`.
    Pairs,
}

impl Ty {
    pub const ALL: [Ty; 7] = [
        Ty::Int,
        Ty::Str,
        Ty::Ints,
        Ty::Names,
        Ty::Counts,
        Ty::Pair,
        Ty::Pairs,
    ];

    /// The elements of a list.
    fn elem(self) -> Ty {
        match self {
            Ty::Ints => Ty::Int,
            Ty::Names => Ty::Str,
            Ty::Pairs => Ty::Pair,
            ty => panic!("{ty:?} is no list"),
        }
    }
}

/// An expression. Its number is the line of its place.
#[derive(Clone)]
pub struct Expr {
    pub id: u32,
    pub ty: Ty,
    pub what: What,
}

/// On one line, for a program is long enough.
impl fmt::Debug for Expr {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{:?}", self.id, self.what)
    }
}

/// Which `int` operation.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Op {
    Add,
    Sub,
    Mul,
    Rem,
}

#[derive(Clone, Debug)]
pub enum What {
    Int(i64),
    Str(&'static str),
    /// A variable: its number in the function.
    Var(usize),
    Op(Op, Box<Expr>, Box<Expr>),
    /// The length of a text, a list or a map.
    Len(Box<Expr>),
    /// The element of a list variable.
    At(usize, Box<Expr>),
    /// What a map variable has for a key, or this number.
    CountAt(usize, Box<Expr>, i64),
    /// The fields of a pair variable.
    Count(usize),
    Name(usize),
    Concat(Box<Expr>, Box<Expr>),
    /// The text of `int`s and `str`s.
    Text(Vec<Expr>),
    /// A new list.
    List(Vec<Expr>),
    /// The part `from..to` of a list variable.
    Slice(usize, Box<Expr>, Box<Expr>),
    /// A new map.
    Map(Vec<(Expr, Expr)>),
    /// A new pair.
    Pair(Box<Expr>, Box<Expr>),
    Call(usize, Vec<Expr>),
    /// What the runtime answers next.
    Plan(Box<Expr>, Box<Expr>),
}

#[derive(Clone, Debug)]
pub enum Cond {
    /// Of two `int`s or two `str`s.
    Less(Expr, Expr),
    /// Of two values of one type.
    Same(Expr, Expr),
}

/// Which field of a pair.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Which {
    Name,
    Count,
}

/// A statement.
#[derive(Clone, Debug)]
pub struct Stmt {
    pub id: u32,
    pub does: Does,
}

#[derive(Clone, Debug)]
pub enum Does {
    Set(usize, Expr),
    /// `v.push(e)`.
    Push(usize, Expr),
    /// `v[i] = e`.
    SetAt(usize, Expr, Expr),
    /// `v[key] = e` of a map.
    SetKey(usize, Expr, Expr),
    /// `v.field = e`.
    SetField(usize, Which, Expr),
    /// `v[i].field = e`.
    SetIn(usize, Expr, Which, Expr),
    /// `x = v[i]`, and `v[i] = e` at once.
    Take(usize, usize, Expr, Expr),
    If(Cond, Vec<Stmt>, Vec<Stmt>),
    /// So many times, with the number in a variable.
    Repeat(usize, i64, Vec<Stmt>),
    /// For each element of a list variable, as it is at the start.
    Each(usize, usize, Vec<Stmt>),
    /// For each entry of a map variable, as it is at the start.
    Entries(usize, usize, usize, Vec<Stmt>),
    /// Throws the error `oops` with this text.
    Throw(Expr),
    Catch(Catch),
    /// The first part, and the second whatever becomes of the first.
    Defer(Vec<Stmt>, Vec<Stmt>),
}

#[derive(Clone, Debug)]
pub struct Catch {
    /// It takes faults too.
    pub faults: bool,
    /// It is a savepoint.
    pub savepoint: bool,
    pub body: Vec<Stmt>,
    /// This variable gets the text of the error, or the name of the fault.
    pub said: usize,
    pub arm: Vec<Stmt>,
}

/// A function. Its variables are its parameters and then its locals.
#[derive(Clone, Debug)]
pub struct Func {
    /// The types of the parameters, and whether they are moved. The others
    /// are not changed.
    pub params: Vec<(Ty, bool)>,
    pub locals: Vec<Ty>,
    pub result: Ty,
    pub suspending: bool,
    pub body: Vec<Stmt>,
    pub last: Expr,
}

impl Func {
    fn ty(&self, var: usize) -> Ty {
        match self.params.get(var) {
            Some((ty, _)) => *ty,
            None => self.locals[var - self.params.len()],
        }
    }
}

/// What the runtime answers to a plan.
#[derive(Clone)]
pub struct Answer {
    pub waits: u32,
    pub reply: Reply,
}

impl fmt::Debug for Answer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} waits, {:?}", self.waits, self.reply)
    }
}

#[derive(Clone, Debug)]
pub enum Reply {
    Int(i64),
    Oops(&'static str),
    Fault,
}

/// A program: each function calls earlier ones only, and the last one is
/// run. It has no parameters.
#[derive(Clone, Debug)]
pub struct Program {
    pub funcs: Vec<Func>,
    pub answers: Vec<Answer>,
}

// ---- the comparison ----

/// The part of [`Seen`] that the model says.
fn seen(s: &Seen) -> Expected {
    Expected {
        end: s.end.clone(),
        calls: s.calls.iter().map(|p| p.at.line).collect(),
        logged: s.logged.clone(),
        waits: s.waits.clone(),
        steps: s.steps,
        deepest: s.deepest,
        asked: s.asked.clone(),
        effects: s.effects.clone(),
    }
}

fn case(p: &Program) -> Case {
    let (image, entry, plans) = lower::lower(p);
    let script = Script {
        plans,
        ..Script::default()
    };
    let run = Run {
        about: "the program",
        args: Vec::new(),
        // The model says what it is.
        end: End::Done(Vec::new()),
        logged: Vec::new(),
        waits: Vec::new(),
    };
    Case {
        name: "model".into(),
        image,
        entry,
        runs: vec![CaseRun { run, script }],
    }
}

/// How many programs and runs there were of each kind of [`LEAST`].
#[derive(Clone, Copy, Default, Debug)]
struct Tally([usize; 8]);

/// What is counted, and how many there have to be.
const LEAST: [(&str, usize); 8] = [
    ("programs", 1_900),
    ("programs that end well", 700),
    ("runs", 10_000),
    ("runs that fail by themselves", 1_000),
    ("runs that log", 400),
    ("runs that wait", 1_000),
    ("runs that a signal ends", 1_000),
    ("runs that are too deep", 500),
];

/// Runs a program in several ways, drawn from `seed`, and compares each with
/// the model. An error says what differs.
fn compare(p: &Program, seed: u64, tally: &mut Tally) -> Result<(), String> {
    let plain = Setting::default();
    let Some(whole) = eval::eval(p, &plain) else {
        // It takes too long, or makes something too large.
        return Ok(());
    };
    tally.0[0] += 1;
    tally.0[1] += usize::from(whole.end.starts_with("done"));
    let case = case(p);
    let mut random = Random::new(seed);
    load(&case, |l| {
        let mut play = |setting: &Setting| -> Result<Option<Expected>, String> {
            let Some(expected) = eval::eval(p, setting) else {
                return Ok(None);
            };
            let way = Way {
                budget: setting.budget,
                at_step: setting.at_step.map(|n| (n, SignalKind::Cancel)),
                at_wait: setting.at_wait.map(|n| (n, SignalKind::Cancel)),
                frames: MAX_DEPTH - setting.room.min(MAX_DEPTH),
                ..Way::PLAIN
            };
            let got = seen(&l.play(case.entry, &case.runs[0], &way));
            if got != expected {
                return Err(format!(
                    "{setting:?}\nthe model:       {expected:?}\nthe interpreter: {got:?}"
                ));
            }
            let end = &expected.end;
            let signal = end == "failed Cancel";
            let deep = end.contains("stack_overflow");
            let failed = end.starts_with("failed") && !signal && !deep;
            let (logs, waits) = (!expected.logged.is_empty(), !expected.waits.is_empty());
            let kinds = [true, failed, logs, waits, signal, deep];
            for (n, is) in tally.0[2..].iter_mut().zip(kinds) {
                *n += usize::from(is);
            }
            Ok(Some(expected))
        };
        play(&plain)?;
        for budget in [1, 2 + random.below(6) as u32] {
            let budget = Some(budget);
            let cut = Setting { budget, ..plain };
            let Some(cut_up) = play(&cut)? else { continue };
            if whole.steps > 0 {
                let at_step = Some(random.below(whole.steps as usize) as u64);
                play(&Setting { at_step, ..cut })?;
            }
            let waits = cut_up.waits.len();
            if waits > 0 {
                let n = random.below(waits);
                play(&Setting {
                    at_wait: Some(n),
                    ..cut
                })?;
                for give_up in [GiveUp::Waiting(n as u32), GiveUp::Ended(n as u32)] {
                    let way = Way {
                        budget,
                        give_up,
                        ..Way::PLAIN
                    };
                    let got = l.play(case.entry, &case.runs[0], &way);
                    let so_far = got.end == "given up"
                        && got.waits[..] == cut_up.waits[..=n]
                        && cut_up.logged.starts_with(&got.logged)
                        && cut_up.asked.starts_with(&got.asked)
                        && cut_up.effects.starts_with(&got.effects);
                    if !so_far {
                        return Err(format!("{give_up}: {got:?}\nthe model: {cut_up:?}"));
                    }
                }
            }
        }
        let room = random.below(whole.deepest as usize + 1) as u64;
        play(&Setting { room, ..plain })?;
        Ok(())
    })
}

/// The same, with a panic as an error too.
fn differs(p: &Program, seed: u64) -> Option<String> {
    let run = || compare(p, seed, &mut Tally::default());
    match catch_unwind(run) {
        Ok(found) => found.err(),
        Err(payload) => Some(match payload.downcast::<String>() {
            Ok(message) => format!("a panic: {message}"),
            Err(_) => "a panic".into(),
        }),
    }
}

/// Makes a program that differs as small as single changes can.
fn smallest(mut p: Program, seed: u64) -> Program {
    let mut n = 0;
    loop {
        let mut smaller = p.clone();
        if !make::reduce(&mut smaller, n) {
            return p;
        }
        if differs(&smaller, seed).is_some() {
            // What comes before this change was tried on a larger program,
            // so a second round can find more; it is not worth the time.
            p = smaller;
        } else {
            n += 1;
        }
    }
}

/// The seeds of the programs. A test prints the one that fails.
const FIRST: u64 = 0x5eed_0000;
/// Miri has time for a few.
const PROGRAMS: u64 = if cfg!(miri) { 2 } else { 2_000 };
const THREADS: u64 = if cfg!(miri) { 1 } else { 4 };

/// Runs every program of a part of the seeds.
fn part(n: u64) -> Result<Tally, String> {
    let mut tally = Tally::default();
    for seed in (FIRST + n..FIRST + PROGRAMS).step_by(THREADS as usize) {
        let p = make::program(seed);
        let run = AssertUnwindSafe(|| compare(&p, seed, &mut tally));
        if !matches!(catch_unwind(run), Ok(Ok(()))) {
            let p = smallest(p, seed);
            let what = differs(&p, seed).unwrap_or("it does not any more".into());
            return Err(format!(
                "seed {seed:#x} differs:\n{what}\nthe smallest program:\n{p:#?}"
            ));
        }
    }
    Ok(tally)
}

#[test]
fn random_programs_do_what_the_model_says() {
    let mut all = Tally::default();
    std::thread::scope(|s| {
        let parts: Vec<_> = (0..THREADS).map(|n| s.spawn(move || part(n))).collect();
        for part in parts {
            let part = part.join().expect("it catches panics");
            let part = part.unwrap_or_else(|e| panic!("{e}"));
            for (n, more) in all.0.iter_mut().zip(part.0) {
                *n += more;
            }
        }
    });
    println!("{all:?}");
    if cfg!(miri) {
        // So few programs need not have anything in particular.
        return;
    }
    // The programs are worth something: enough of each kind of end.
    for (n, (what, least)) in all.0.iter().zip(LEAST) {
        assert!(*n >= least, "too few {what}: {all:?}");
    }
}
