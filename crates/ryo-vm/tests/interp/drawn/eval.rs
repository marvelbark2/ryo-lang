//! What an instruction means, over plain values: a register has a copy of its
//! value, whoever holds the count, and an update makes another value.

use std::collections::{BTreeMap, VecDeque};

use ryo_ir::image::{ConstValue, Image};
use ryo_ir::lir::abi::FailureClass;
use ryo_ir::lir::func::{FuncKind, Function};
use ryo_ir::lir::id::{BlockId, ConstId, ContextId, FieldId, FuncId, HandlerId, Reg, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::operand::{CheckMode, FieldInit, Step, TextPart};
use ryo_ir::lir::ty::Kind;
use ryo_ir::lir::wire::List;
use ryo_rt::layout::{Decimal, Scalar};

use crate::interp_cases::{Answer, Reply};

/// How a program is run.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Setting {
    /// A signal comes at this step.
    pub at_step: Option<u64>,
    /// The frames that there is room for.
    pub room: u64,
}

/// What a run shows, in the words of the harness.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Expected {
    pub end: String,
    pub calls: Vec<u32>,
    pub logged: Vec<String>,
    pub asked: Vec<String>,
    pub steps: u64,
    pub deepest: u64,
}

/// The most instructions of a run, and the most parts of a value.
const FUEL: u32 = 20_000;
const LARGEST: usize = 400;

#[derive(Clone, PartialEq, Debug)]
enum V {
    Null,
    Int(i64),
    Bool(bool),
    /// In units of its last place.
    Decimal(i128),
    Str(String),
    List(Vec<V>),
    /// Its keys are texts.
    Map(BTreeMap<String, V>),
    /// `None` is an absent field.
    Obj(TypeId, Vec<Option<V>>),
    Failure(Option<Box<Fail>>),
    /// How many entries of a map have been given.
    Cursor(usize),
}

#[derive(Clone, PartialEq, Debug)]
enum Why {
    Error(V),
    /// Its message, if this file knows it.
    Fault(&'static str, Option<String>),
    Signal,
}

/// A failure: what, the line that it is from, and the calls that it has ended.
#[derive(Clone, PartialEq, Debug)]
struct Fail {
    why: Why,
    began: Option<u32>,
    calls: Vec<u32>,
}

impl Fail {
    fn new(why: Why) -> Box<Fail> {
        Box::new(Fail {
            why,
            began: None,
            calls: Vec::new(),
        })
    }

    fn class(&self) -> FailureClass {
        match self.why {
            Why::Error(_) => FailureClass::Error,
            Why::Fault(..) => FailureClass::Fault,
            Why::Signal => FailureClass::Signal,
        }
    }
}

enum Stop {
    /// A failure that begins here, or that a call gives up on.
    Fail(Box<Fail>),
    /// One that was caught goes on.
    Again(Box<Fail>),
    /// It takes too long, gets too large, or reads what is not known here.
    TooMuch,
}

fn fault<T>(name: &'static str) -> Result<T, Stop> {
    Err(Stop::Fail(Fail::new(Why::Fault(name, None))))
}

/// Where the code goes on.
enum Go {
    Next,
    To(BlockId),
    Return(Vec<V>),
}

impl V {
    fn int(&self) -> i64 {
        match self {
            V::Int(n) => *n,
            v => panic!("{v:?} is no `int`"),
        }
    }

    fn bool(&self) -> bool {
        match self {
            V::Bool(b) => *b,
            v => panic!("{v:?} is no `bool`"),
        }
    }

    fn str(&self) -> &str {
        match self {
            V::Str(s) => s,
            v => panic!("{v:?} is no `str`"),
        }
    }

    fn list(&self) -> &Vec<V> {
        match self {
            V::List(l) => l,
            v => panic!("{v:?} is no list"),
        }
    }

    fn map(&self) -> &BTreeMap<String, V> {
        match self {
            V::Map(m) => m,
            v => panic!("{v:?} is no map"),
        }
    }

    fn obj(&self) -> (TypeId, &Vec<Option<V>>) {
        match self {
            V::Obj(ty, fields) => (*ty, fields),
            v => panic!("{v:?} has no fields"),
        }
    }

    fn size(&self) -> usize {
        1 + match self {
            V::Str(s) => s.len() / 8,
            V::List(l) => l.iter().map(V::size).sum(),
            V::Map(m) => m.values().map(V::size).sum(),
            V::Obj(_, fields) => fields.iter().flatten().map(V::size).sum(),
            _ => 0,
        }
    }

    /// As two `int`s or two texts are ordered.
    fn less(&self, other: &V) -> bool {
        match (self, other) {
            (V::Int(a), V::Int(b)) => a < b,
            (V::Str(a), V::Str(b)) => a < b,
            other => panic!("{other:?} have no order"),
        }
    }
}

/// The turn, and what is seen of it.
pub struct Machine<'i> {
    image: &'i Image,
    setting: Setting,
    answers: VecDeque<Answer>,
    contexts: BTreeMap<u32, Result<V, Why>>,
    logged: Vec<String>,
    asked: Vec<String>,
    steps: u64,
    /// A signal has come and is not delivered yet.
    due: bool,
    depth: u64,
    deepest: u64,
    fuel: u32,
}

/// What a run of `entry` shows. `None` if it is too much.
pub fn eval(
    image: &Image,
    entry: FuncId,
    args: &[ConstId],
    answers: &[Answer],
    setting: Setting,
) -> Option<Expected> {
    let mut m = Machine {
        image,
        setting,
        answers: answers.iter().cloned().collect(),
        contexts: BTreeMap::new(),
        logged: Vec::new(),
        asked: Vec::new(),
        steps: 0,
        due: false,
        depth: 0,
        deepest: 0,
        fuel: FUEL,
    };
    let args = args.iter().map(|k| m.constant(*k)).collect();
    let (end, calls) = match m.call(entry, args) {
        Ok(values) => {
            let all: Vec<_> = values.iter().map(|v| m.shown(v)).collect();
            let all = if all.is_empty() {
                "nothing".into()
            } else {
                all.join(", ")
            };
            (format!("done {all}"), Vec::new())
        }
        Err(Stop::Fail(f) | Stop::Again(f)) => {
            (format!("failed {}", m.shown_failure(&f)), f.calls.clone())
        }
        Err(Stop::TooMuch) => return None,
    };
    Some(Expected {
        end,
        calls,
        logged: m.logged,
        asked: m.asked,
        steps: m.steps,
        deepest: m.deepest,
    })
}

impl Machine<'_> {
    fn constant(&self, k: ConstId) -> V {
        let k = &self.image.constants()[k.index()];
        match &k.value {
            ConstValue::Null => V::Null,
            ConstValue::Bool(b) => V::Bool(*b),
            ConstValue::Int(n) => V::Int(*n),
            ConstValue::Decimal(units) => V::Decimal(*units),
            ConstValue::Str(s) => V::Str(s.to_string()),
            ConstValue::List(items) => V::List(items.iter().map(|k| self.constant(*k)).collect()),
            ConstValue::Map(entries) => {
                let one = |(k, v): &(ConstId, ConstId)| {
                    (self.constant(*k).str().to_string(), self.constant(*v))
                };
                V::Map(entries.iter().map(one).collect())
            }
            ConstValue::Object(fields) => {
                let one = |k: &Option<ConstId>| k.map(|k| self.constant(k));
                V::Obj(k.ty.ty, fields.iter().map(one).collect())
            }
            other => panic!("{other:?} is not drawn"),
        }
    }

    fn shown(&self, v: &V) -> String {
        let types = self.image.types();
        match v {
            V::Null => "null".into(),
            V::Int(n) => format!("Int({n})"),
            V::Bool(b) => format!("Bool({b})"),
            V::Decimal(units) => format!("{:?}", Scalar::Decimal(Decimal(*units))),
            V::Str(s) => format!("{s:?}"),
            V::List(l) => {
                let all: Vec<_> = l.iter().map(|v| self.shown(v)).collect();
                format!("[{}]", all.join(", "))
            }
            V::Map(m) => {
                let all = m.iter().map(|(k, v)| format!("{k:?}: {}", self.shown(v)));
                format!("{{{}}}", all.collect::<Vec<_>>().join(", "))
            }
            V::Obj(ty, fields) => {
                let e = types.get(*ty).expect("a type");
                let all = types.fields(*ty).iter().zip(fields).map(|(d, v)| match v {
                    None => format!("{} absent", d.name),
                    Some(v) => format!("{}: {}", d.name, self.shown(v)),
                });
                format!("{}({})", e.name, all.collect::<Vec<_>>().join(", "))
            }
            V::Failure(_) | V::Cursor(_) => panic!("{v:?} is not shown"),
        }
    }

    fn shown_failure(&self, f: &Fail) -> String {
        let what = match &f.why {
            Why::Error(e) => self.shown(e),
            Why::Fault(name, _) => (*name).into(),
            Why::Signal => return "Cancel".into(),
        };
        match f.began {
            Some(line) => format!("{what} at {line}:1"),
            None => format!("{what} at no place"),
        }
    }

    /// Calls a function; the call is one too many, or the frame goes when it
    /// has ended.
    fn call(&mut self, func: FuncId, args: Vec<V>) -> Result<Vec<V>, Stop> {
        if self.depth == self.setting.room {
            return fault("stack_overflow");
        }
        self.depth += 1;
        self.deepest = self.deepest.max(self.depth);
        let ended = self.body(func, args);
        self.depth -= 1;
        ended
    }

    fn body(&mut self, func: FuncId, args: Vec<V>) -> Result<Vec<V>, Stop> {
        let image = self.image;
        let f = &image.functions()[func.index()];
        let mut regs: Vec<Option<V>> = vec![None; f.regs().len()];
        for (r, v) in regs.iter_mut().zip(args) {
            *r = Some(v);
        }
        let mut block = BlockId(0);
        'block: loop {
            for i in f.code(block) {
                let (failed, new) = match self.step(f, &mut regs, i.inst) {
                    Ok(Go::Next) => continue,
                    Ok(Go::To(b)) => {
                        block = b;
                        continue 'block;
                    }
                    Ok(Go::Return(values)) => return Ok(values),
                    Err(Stop::TooMuch) => return Err(Stop::TooMuch),
                    Err(Stop::Fail(f)) => (f, true),
                    Err(Stop::Again(f)) => (f, false),
                };
                let mut failed = failed;
                let site = f.site(i.site.expect("what fails is a site"));
                let site = site.expect("a site of the function");
                if new && f.kind() != FuncKind::Added {
                    let line = site.pos.at.line;
                    match failed.began {
                        None => failed.began = Some(line),
                        Some(_) => failed.calls.push(line),
                    }
                }
                match taker(f, site.handler, failed.class()) {
                    None => return Err(Stop::Fail(failed)),
                    Some(h) => {
                        let h = &f.handlers()[h.index()];
                        // What it does not keep is not to be read any more.
                        let kept = f.kept().to_vec(site_handler(f, h.entry));
                        for (n, r) in regs.iter_mut().enumerate() {
                            let owned = f.regs()[n].hold == ryo_ir::lir::reg::Hold::Owned;
                            if owned && kept.binary_search(&Reg(n as u32)).is_err() {
                                *r = None;
                            }
                        }
                        regs[h.failure.index()] = Some(V::Failure(Some(failed)));
                        block = h.entry;
                        continue 'block;
                    }
                }
            }
            panic!("a block without an end");
        }
    }

    /// Whether the signal comes at this wait.
    fn delivered(&mut self) -> Result<(), Stop> {
        if core::mem::take(&mut self.due) {
            return Err(Stop::Fail(Fail::new(Why::Signal)));
        }
        Ok(())
    }

    fn plan(&mut self, name: String, waits: bool, args: Vec<V>) -> Result<Option<V>, Stop> {
        let args: Vec<_> = args.iter().map(|v| self.shown(v)).collect();
        self.asked.push(format!("plan {name}({})", args.join(", ")));
        let Some(answer) = self.answers.pop_front() else {
            return Err(Stop::TooMuch);
        };
        if answer.waits > 0 {
            if !waits {
                return fault("internal");
            }
            self.delivered()?;
        }
        match &answer.reply {
            Reply::Values(v) => Ok(v.first().map(|k| self.constant(*k))),
            Reply::Error(k) => Err(Stop::Fail(Fail::new(Why::Error(self.constant(*k))))),
            Reply::Fault(k) => fault(k.name()),
            Reply::Query(_) => panic!("no query is drawn"),
        }
    }

    fn context(&mut self, c: ContextId) -> Result<V, Stop> {
        self.asked.push(format!("context {c}"));
        if let Some(held) = self.contexts.get(&c.0) {
            return held.clone().map_err(|why| Stop::Fail(Fail::new(why)));
        }
        let body = self.image.contexts()[c.index()].body.expect("a body");
        let ended = self.call(body, Vec::new());
        let (held, class) = match &ended {
            Ok(values) => (Ok(values[0].clone()), String::new()),
            Err(Stop::TooMuch) => return Err(Stop::TooMuch),
            Err(Stop::Fail(f) | Stop::Again(f)) => {
                // The call that is one too many has no body to report.
                let entered = self.depth < self.setting.room;
                if f.class() == FailureClass::Signal || !entered {
                    self.asked.push(format!("no report of {c}"));
                    return ended.map(|mut v| v.remove(0));
                }
                (Err(f.why.clone()), format!(": {:?}", f.class()))
            }
        };
        self.asked.push(format!("report of {c}{class}"));
        self.contexts.insert(c.0, held);
        ended.map(|mut v| v.remove(0))
    }

    fn log(&mut self, f: &Fail) {
        let shown = self.shown_failure(f);
        self.logged.push(shown);
    }

    #[expect(clippy::too_many_lines, reason = "one arm for each instruction")]
    fn step(&mut self, f: &Function, regs: &mut [Option<V>], inst: Inst<'_>) -> Result<Go, Stop> {
        self.fuel = self.fuel.checked_sub(1).ok_or(Stop::TooMuch)?;
        let types = self.image.types();
        // An operand is read from here, also if it is moved: all of them are
        // read before anything is written.
        let get = |r: Reg| -> V { regs[r.index()].clone().expect("a full register") };
        let int = |r: Reg| get(r).int();
        let math = |v: Option<i64>| v.map(V::Int).map_or_else(|| fault("overflow"), Ok);
        let (dst, v) = match inst {
            Inst::Const { dst, value } => (dst, self.constant(value)),
            Inst::Copy { dst, src } | Inst::Move { dst, src } | Inst::Retain { dst, src } => {
                (dst, get(src))
            }
            Inst::Release { value } => {
                get(value);
                regs[value.index()] = None;
                return Ok(Go::Next);
            }
            Inst::IntAdd { dst, a, b } => (dst, math(int(a).checked_add(int(b)))?),
            Inst::IntSub { dst, a, b } => (dst, math(int(a).checked_sub(int(b)))?),
            Inst::IntMul { dst, a, b } => (dst, math(int(a).checked_mul(int(b)))?),
            Inst::IntNeg { dst, a } => (dst, math(int(a).checked_neg())?),
            Inst::IntRem { dst, a, b } => match int(b) {
                0 => return fault("division_by_zero"),
                n => (dst, V::Int(int(a).wrapping_rem(n))),
            },
            Inst::Not { dst, a } => (dst, V::Bool(!get(a).bool())),
            Inst::Concat { dst, left, right } => {
                let joined = match (get(left.reg), get(right)) {
                    (V::Str(a), V::Str(b)) => V::Str(a + &b),
                    (V::List(mut a), V::List(b)) => {
                        a.extend(b);
                        V::List(a)
                    }
                    other => panic!("{other:?} are not joined"),
                };
                (dst, joined)
            }
            Inst::Eq { dst, a, b } => (dst, V::Bool(get(a) == get(b))),
            Inst::Lt { dst, a, b } => (dst, V::Bool(get(a).less(&get(b)))),
            Inst::Le { dst, a, b } => (dst, V::Bool(!get(b).less(&get(a)))),
            Inst::ListContains { dst, list, value } => {
                (dst, V::Bool(get(list).list().contains(&get(value))))
            }
            Inst::MapHas { dst, map, key } => {
                (dst, V::Bool(get(map).map().contains_key(get(key).str())))
            }
            Inst::ToNullable { dst, src } => (dst, get(src.reg)),
            Inst::IsNull { dst, value } => (dst, V::Bool(get(value) == V::Null)),
            Inst::FromNullable { dst, src } => match get(src.reg) {
                V::Null => return fault("internal"),
                v => (dst, v),
            },
            Inst::TextBuild { dst, parts } => {
                let mut text = String::new();
                for p in parts.iter() {
                    let v = match p {
                        TextPart::Const(k) => self.constant(k),
                        TextPart::Value { reg, .. } => get(reg),
                    };
                    match v {
                        V::Str(s) => text.push_str(&s),
                        V::Int(n) => text.push_str(&n.to_string()),
                        V::Bool(b) => text.push_str(&b.to_string()),
                        v => panic!("{v:?} has no text form here"),
                    }
                }
                (dst, V::Str(text))
            }
            Inst::Len { dst, value } => {
                let n = match get(value) {
                    V::Str(s) => s.chars().count(),
                    V::List(l) => l.len(),
                    V::Map(m) => m.len(),
                    v => panic!("{v:?} has no length"),
                };
                (dst, V::Int(n as i64))
            }
            Inst::Check { cond, message } => {
                if get(cond).bool() {
                    return Ok(Go::Next);
                }
                let message = self.constant(message).str().to_string();
                let why = Why::Fault("refinement", Some(message));
                return Err(Stop::Fail(Fail::new(why)));
            }
            Inst::NewObject { dst, ty, fields } => {
                let one = |x| match x {
                    FieldInit::Value(r) => Some(get(r)),
                    FieldInit::Absent => None,
                    FieldInit::Of { record, field } => get(record).obj().1[field.index()].clone(),
                };
                (dst, V::Obj(ty, fields.iter().map(one).collect()))
            }
            Inst::NewList { dst, items } => (dst, V::List(items.iter().map(get).collect())),
            Inst::NewMap { dst, entries } => {
                let one =
                    |p: ryo_ir::lir::operand::Pair| (get(p.key).str().to_string(), get(p.value));
                (dst, V::Map(entries.iter().map(one).collect()))
            }
            Inst::FieldGet { dst, object, field } => {
                let field = get(object).obj().1[field.index()].clone();
                (dst, field.unwrap_or(V::Null))
            }
            Inst::FieldPresent { dst, object, field } => {
                (dst, V::Bool(get(object).obj().1[field.index()].is_some()))
            }
            Inst::Store { root, path, value } => {
                let mut v = get(root);
                let put = Put::Value(get(value));
                change(&mut v, path, &get, put)?;
                (root, v)
            }
            Inst::SetAbsent { root, path } => {
                let mut v = get(root);
                change(&mut v, path, &get, Put::Absent)?;
                (root, v)
            }
            Inst::Exchange {
                dst,
                root,
                path,
                value,
            } => {
                let mut v = get(root);
                let old = change(&mut v, path, &get, Put::Value(get(value)))?;
                empty_moved(f, regs, inst);
                regs[root.index()] = Some(v);
                (dst, old)
            }
            Inst::ListGet {
                dst,
                list,
                index,
                proved,
            } => (dst, at(get(list).list(), int(index), proved)?.clone()),
            Inst::ListSlice {
                dst,
                list,
                from,
                to,
                inclusive,
            } => {
                let l = get(list);
                let to = int(to).saturating_add(i64::from(inclusive));
                let part = usize::try_from(int(from))
                    .ok()
                    .zip(usize::try_from(to).ok());
                match part.and_then(|(from, to)| l.list().get(from..to)) {
                    Some(part) => (dst, V::List(part.to_vec())),
                    None => return fault("index"),
                }
            }
            Inst::MapGet { dst, map, key } => {
                let v = get(map).map().get(get(key).str()).cloned();
                (dst, v.unwrap_or(V::Null))
            }
            Inst::ListAppend { list, value } => {
                let V::List(mut l) = get(list) else {
                    panic!("no list");
                };
                l.push(get(value));
                (list, V::List(l))
            }
            Inst::CaseIndex { dst, value } => {
                let ty = get(value).obj().0;
                let Some(Kind::Case { index, .. }) = types.kind(ty) else {
                    panic!("no case");
                };
                (dst, V::Int(i64::from(*index)))
            }
            Inst::IsType { dst, value, ty } => (dst, V::Bool(get(value).obj().0 == ty)),
            Inst::AsType { dst, value, ty } => {
                let v = get(value.reg);
                if v.obj().0 != ty {
                    return fault("internal");
                }
                (dst, v)
            }
            Inst::ErrorName { dst, error } => {
                let ty = get(error).obj().0;
                let name = &types.get(ty).expect("a type").name;
                (dst, V::Str(name.to_string()))
            }
            Inst::ErrorStatus { dst, error } => {
                let Some(Kind::Error { status, .. }) = types.kind(get(error).obj().0) else {
                    panic!("no error");
                };
                (dst, V::Int(i64::from(*status)))
            }
            Inst::ListNext {
                item,
                list,
                at,
                body,
                done,
            } => {
                let next = int(at) + 1;
                let l = get(list);
                let Some(v) = l.list().get(next as usize) else {
                    return Ok(Go::To(done));
                };
                regs[at.index()] = Some(V::Int(next));
                regs[item.index()] = Some(v.clone());
                return Ok(Go::To(body));
            }
            Inst::MapStart { dst, .. } => (dst, V::Cursor(0)),
            Inst::MapNext {
                key,
                value,
                map,
                cursor,
                body,
                done,
            } => {
                let V::Cursor(n) = get(cursor) else {
                    panic!("no cursor");
                };
                let m = get(map);
                let Some((k, v)) = m.map().iter().nth(n) else {
                    return Ok(Go::To(done));
                };
                regs[cursor.index()] = Some(V::Cursor(n + 1));
                regs[key.index()] = Some(V::Str(k.clone()));
                regs[value.index()] = Some(v.clone());
                return Ok(Go::To(body));
            }
            Inst::RangeNext {
                at,
                end,
                inclusive,
                body,
                done,
            } => {
                let (n, end) = (int(at), int(end));
                let more = match inclusive {
                    true => n < end,
                    false => n < end && n + 1 < end,
                };
                if !more {
                    return Ok(Go::To(done));
                }
                regs[at.index()] = Some(V::Int(n + 1));
                return Ok(Go::To(body));
            }
            Inst::SignalCheck { mode } => {
                self.due |= self.setting.at_step == Some(self.steps);
                self.steps += 1;
                if mode == CheckMode::Deliver {
                    self.delivered()?;
                }
                return Ok(Go::Next);
            }
            Inst::Call {
                results,
                func,
                args,
            }
            | Inst::CallWait {
                results,
                func,
                args,
            } => {
                let args = args.iter().map(|u| get(u.reg)).collect();
                let values = self.call(func, args)?;
                empty_moved(f, regs, inst);
                for (r, v) in results.iter().zip(values) {
                    regs[r.index()] = Some(v);
                }
                return Ok(Go::Next);
            }
            Inst::ContextGet { dst, context } | Inst::ContextGetWait { dst, context } => {
                (dst, self.context(context)?)
            }
            Inst::RunPlan {
                results,
                plan,
                args,
            }
            | Inst::RunPlanWait {
                results,
                plan,
                args,
            } => {
                let waits = matches!(inst, Inst::RunPlanWait { .. });
                let args = args.iter().map(get).collect();
                let v = self.plan(plan.to_string(), waits, args)?;
                if let (Some(r), Some(v)) = (results.iter().next(), v) {
                    regs[r.index()] = Some(v);
                }
                return Ok(Go::Next);
            }
            Inst::Throw { error } => return Err(Stop::Fail(Fail::new(Why::Error(get(error))))),
            Inst::Fault { kind, message } => {
                let why = Why::Fault(kind.name(), Some(get(message).str().to_string()));
                return Err(Stop::Fail(Fail::new(why)));
            }
            Inst::Rethrow { failure } => match get(failure) {
                V::Failure(Some(f)) => return Err(Stop::Again(f)),
                _ => return fault("internal"),
            },
            Inst::NoFailure { dst } => (dst, V::Failure(None)),
            Inst::FailureKind { dst, failure } => {
                let V::Failure(f) = get(failure) else {
                    panic!("no failure register");
                };
                (dst, V::Int(f.map_or(0, |f| f.class() as i64)))
            }
            Inst::FailureError { dst, failure } => match get(failure.reg) {
                V::Failure(Some(f)) => match f.why {
                    Why::Error(e) => (dst, e),
                    _ => return fault("internal"),
                },
                _ => return fault("internal"),
            },
            Inst::FaultName { dst, failure } => match get(failure) {
                V::Failure(Some(f)) => match f.why {
                    Why::Fault(name, _) => (dst, V::Str(name.into())),
                    _ => return fault("internal"),
                },
                _ => return fault("internal"),
            },
            Inst::FaultMessage { dst, failure } => match get(failure) {
                V::Failure(Some(f)) => match f.why {
                    Why::Fault(_, Some(message)) => (dst, V::Str(message)),
                    Why::Fault(_, None) => return Err(Stop::TooMuch),
                    _ => return fault("internal"),
                },
                _ => return fault("internal"),
            },
            Inst::JoinFailures {
                dst,
                earlier,
                later,
            } => {
                let (V::Failure(a), V::Failure(b)) = (get(earlier), get(later)) else {
                    panic!("no failure registers");
                };
                let signal = |f: &Fail| f.class() == FailureClass::Signal;
                let goes_on = match (a, b) {
                    (None, b) => b,
                    (a, None) => a,
                    (Some(a), Some(b)) if signal(&b) && !signal(&a) => {
                        self.log(&a);
                        Some(b)
                    }
                    (Some(a), Some(b)) => {
                        self.log(&b);
                        Some(a)
                    }
                };
                (dst, V::Failure(goes_on))
            }
            Inst::Jump { to } => return Ok(Go::To(to)),
            Inst::Branch {
                cond,
                then,
                otherwise,
            } => return Ok(Go::To(if get(cond).bool() { then } else { otherwise })),
            Inst::Switch {
                value,
                targets,
                otherwise,
            } => {
                let n = usize::try_from(int(value)).ok();
                let to = n.and_then(|n| targets.iter().nth(n));
                return Ok(Go::To(to.unwrap_or(otherwise)));
            }
            Inst::Return { values } => return Ok(Go::Return(values.iter().map(get).collect())),
            other => panic!("{other:?} is not drawn"),
        };
        if v.size() > LARGEST {
            return Err(Stop::TooMuch);
        }
        empty_moved(f, regs, inst);
        regs[dst.index()] = Some(v);
        Ok(Go::Next)
    }
}

/// The handler that takes a failure of this class, from `h` outwards.
fn taker(f: &Function, mut h: Option<HandlerId>, class: FailureClass) -> Option<HandlerId> {
    while let Some(id) = h {
        let handler = &f.handlers()[id.index()];
        if handler.kind.takes(class) {
            return Some(id);
        }
        h = handler.outer;
    }
    None
}

/// The number of the handler with this entry: no two have the same here.
fn site_handler(f: &Function, entry: BlockId) -> usize {
    let mut all = f.handlers().iter();
    all.position(|h| h.entry == entry).expect("a handler")
}

fn empty_moved(f: &Function, regs: &mut [Option<V>], inst: Inst<'_>) {
    use ryo_ir::lir::inst::Role;
    use ryo_ir::lir::reg::Hold;
    inst.for_each_reg(|r, role, _| {
        let owned = f.regs()[r.index()].hold == Hold::Owned;
        if role == Role::Move || role == Role::Take && owned {
            regs[r.index()] = None;
        }
    });
}

fn at(list: &[V], i: i64, proved: bool) -> Result<&V, Stop> {
    let there = usize::try_from(i).ok().and_then(|i| list.get(i));
    match there {
        Some(v) => Ok(v),
        None if proved => fault("internal"),
        None => fault("index"),
    }
}

enum Put {
    Value(V),
    Absent,
}

/// Changes what is at the end of `path`, and gives what was there. An error
/// may leave half a change, which nobody sees.
fn change(root: &mut V, path: List<'_, Step>, get: &dyn Fn(Reg) -> V, put: Put) -> Result<V, Stop> {
    let mut v = root;
    let last = path.len() - 1;
    for (i, step) in path.iter().enumerate() {
        match (step, v) {
            (Step::Case(ty), at) => {
                if at.obj().0 != ty {
                    return fault("internal");
                }
                v = at;
            }
            (Step::Key(k), V::Map(m)) => {
                let Put::Value(new) = put else {
                    panic!("an entry is made absent");
                };
                let old = m.insert(get(k).str().to_string(), new);
                return Ok(old.unwrap_or(V::Null));
            }
            (Step::Field(FieldId(f)), V::Obj(_, fields)) => {
                let field = &mut fields[f as usize];
                if i == last {
                    let new = match put {
                        Put::Value(v) => Some(v),
                        Put::Absent => None,
                    };
                    return Ok(core::mem::replace(field, new).unwrap_or(V::Null));
                }
                match field {
                    None | Some(V::Null) => return fault("internal"),
                    Some(below) => v = below,
                }
            }
            (Step::Index { at: r, proved }, V::List(l)) => {
                let n = get(r).int();
                at(l, n, proved)?;
                let elem = &mut l[n as usize];
                if i == last {
                    let Put::Value(new) = put else {
                        panic!("an element is made absent");
                    };
                    return Ok(core::mem::replace(elem, new));
                }
                if *elem == V::Null {
                    return fault("internal");
                }
                v = elem;
            }
            (step, at) => panic!("{step:?} from {at:?}"),
        }
    }
    unreachable!("the last step returns")
}
