//! Writes a program as LIR, as a lowering would: each operand in a register
//! of its own, the counts that the contract asks for, and deferred code once
//! for each way out.

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::{FaultKind, PlanSig};
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::func::{FuncKind, HandlerKind, Param, Pos, Signature};
use ryo_ir::lir::id::{
    BlockId, ConstId, FieldId, FuncId, HandlerId, PlanId, Reg, SourceId, TypeId,
};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::operand::{CheckMode, FieldInit, Pair, Step, TextPart};
use ryo_ir::lir::reg::{RegType, Use};
use ryo_ir::lir::ty::{FieldDecl, Kind, TyRef};
use ryo_ir::lir::wire::List;

use super::{Catch, Cond, Does, Expr, Func, Op, Program, Reply, Stmt, Ty, What, Which};
use crate::interp_cases as given;

const NAME: FieldId = FieldId(0);
const COUNT: FieldId = FieldId(1);

/// The image, and what the program needs of it.
struct Parts {
    image: ImageBuilder,
    ints: TypeId,
    names: TypeId,
    counts: TypeId,
    pair: TypeId,
    pairs: TypeId,
    oops: TypeId,
    plan: PlanId,
    ids: Vec<FuncId>,
}

impl Parts {
    fn new() -> Parts {
        let mut image = ImageBuilder::new([0; 32]);
        image.add_file("src/model.ryo");
        let (int, str) = (TyRef::of(TypeId::INT), TyRef::of(TypeId::STR));
        let ints = image.add_type("[int]", Kind::List { elem: int });
        let names = image.add_type("[str]", Kind::List { elem: str });
        let map = Kind::Map {
            key: str,
            value: int,
        };
        let counts = image.add_type("map<str, int>", map);
        let fields = [FieldDecl::new("name", str), FieldDecl::new("count", int)];
        let record = Kind::Record {
            fields: fields.into(),
            row_of: None,
        };
        let pair = image.add_type("pair", record);
        let elem = TyRef::of(pair);
        let pairs = image.add_type("[pair]", Kind::List { elem });
        let error = Kind::Error {
            status: 400,
            fields: [FieldDecl::new("what", str)].into(),
            default_message: "oops".into(),
        };
        let oops = image.add_type("oops", error);
        let sig = PlanSig {
            params: [int, str].into(),
            results: [int].into(),
            waits: true,
        };
        let plan = image.add_plan(sig, 4, b"a plan");
        Parts {
            image,
            ints,
            names,
            counts,
            pair,
            pairs,
            oops,
            plan,
            ids: Vec::new(),
        }
    }

    fn ty(&self, ty: Ty) -> TypeId {
        match ty {
            Ty::Int => TypeId::INT,
            Ty::Str => TypeId::STR,
            Ty::Ints => self.ints,
            Ty::Names => self.names,
            Ty::Counts => self.counts,
            Ty::Pair => self.pair,
            Ty::Pairs => self.pairs,
        }
    }

    fn constant(&mut self, ty: TypeId, value: ConstValue) -> ConstId {
        self.image.add_constant(Constant::new(ty, value))
    }

    fn int(&mut self, n: i64) -> ConstId {
        self.constant(TypeId::INT, ConstValue::Int(n))
    }

    fn str(&mut self, s: &str) -> ConstId {
        self.constant(TypeId::STR, ConstValue::Str(s.into()))
    }

    /// What a local has at first.
    fn first(&mut self, ty: Ty) -> ConstId {
        let value = match ty {
            Ty::Int => ConstValue::Int(0),
            Ty::Str => ConstValue::Str("x".into()),
            Ty::Ints => ConstValue::List([5, 6, 7].map(|n| self.int(n)).into()),
            Ty::Names => ConstValue::List(["x", "y", "z"].map(|s| self.str(s)).into()),
            Ty::Counts => {
                let entry = |(k, n)| (self.str(k), self.int(n));
                ConstValue::Map([("a", 1), ("b", 2)].map(entry).into())
            }
            Ty::Pair => {
                let (name, count) = (self.str("x"), self.int(5));
                ConstValue::Object([Some(name), Some(count)].into())
            }
            Ty::Pairs => {
                let pair = self.first(Ty::Pair);
                ConstValue::List([pair; 3].into())
            }
        };
        self.constant(self.ty(ty), value)
    }
}

fn signature(parts: &Parts, f: &Func) -> Signature {
    let param = |(ty, moved): &(Ty, bool)| match *moved && *ty != Ty::Int {
        true => Param::moved(parts.ty(*ty)),
        false => Param::borrowed(parts.ty(*ty)),
    };
    let params: Vec<_> = f.params.iter().map(param).collect();
    let results = [TyRef::of(parts.ty(f.result))];
    match f.suspending {
        true => Signature::suspending(params, results),
        false => Signature::direct(params, results),
    }
}

/// The image of a program, the function to run, and the answers to its
/// plans.
pub fn lower(p: &Program) -> (Image, FuncId, Vec<given::Answer>) {
    let mut parts = Parts::new();
    for f in &p.funcs {
        let id = parts.image.declare(signature(&parts, f));
        parts.ids.push(id);
    }
    for (i, f) in p.funcs.iter().enumerate() {
        let sig = signature(&parts, f);
        let name = format!("f{i}");
        let builder = FuncBuilder::new(&parts.image, name, FuncKind::Function, place(1), sig);
        let mut lower = Lower {
            f: builder,
            parts: &mut parts,
            funcs: &p.funcs,
            func: f,
            vars: Vec::new(),
            outer: None,
            holds: false,
        };
        lower.function();
        let builder = lower.f;
        let made = builder.finish(&parts.image);
        let made = made.unwrap_or_else(|e| panic!("the lowering is wrong: {e}"));
        parts.image.define(parts.ids[i], made);
    }
    let answers = p.answers.iter().map(|a| {
        let reply = match a.reply {
            Reply::Int(n) => given::Reply::Values(vec![parts.int(n)]),
            Reply::Oops(what) => {
                let what = parts.str(what);
                let oops = parts.oops;
                let error = ConstValue::Object([Some(what)].into());
                given::Reply::Error(parts.constant(oops, error))
            }
            Reply::Fault => given::Reply::Fault(FaultKind::NotUnique),
        };
        let waits = a.waits;
        given::Answer { waits, reply }
    });
    let answers = answers.collect();
    let entry = *parts.ids.last().expect("a function");
    let image = parts.image.finish();
    let image = image.unwrap_or_else(|e| panic!("the lowering is wrong: {e}"));
    (image, entry, answers)
}

fn place(line: u32) -> Pos {
    Pos::new(SourceId(0), line, 1)
}

/// A value in a register. One that is `owned` is nobody else's: whoever uses
/// it moves or releases it.
#[derive(Clone, Copy)]
struct Val {
    reg: Reg,
    owned: bool,
}

struct Lower<'a> {
    f: FuncBuilder,
    parts: &'a mut Parts,
    funcs: &'a [Func],
    func: &'a Func,
    /// The register of each variable.
    vars: Vec<Reg>,
    /// The handler around the code that is being written.
    outer: Option<HandlerId>,
    holds: bool,
}

impl Lower<'_> {
    fn function(&mut self) {
        let params = self.func.params.len();
        for i in 0..params {
            let param = self.f.param(i as u32);
            self.vars.push(param);
        }
        for ty in &self.func.locals {
            let first = self.parts.first(*ty);
            let from = self.constant(*ty, first);
            let var = self.reg(*ty);
            match ty {
                Ty::Int => self.f.push(Inst::Copy {
                    dst: var,
                    src: from,
                }),
                _ => self.f.push(Inst::Retain {
                    dst: var,
                    src: from,
                }),
            }
            self.vars.push(var);
        }
        self.all(&self.func.body);
        let last = self.expr(&self.func.last);
        let last = self.own(self.func.result, last);
        for v in 0..self.vars.len() {
            if self.is_owned(v) {
                self.f.push(Inst::Release {
                    value: self.vars[v],
                });
            }
        }
        self.f.push(Inst::Return {
            values: List::of(&[last]),
        });
    }

    /// A register that keeps a value of this type.
    fn reg(&mut self, ty: Ty) -> Reg {
        let id = self.parts.ty(ty);
        match ty {
            Ty::Int => self.f.plain(id),
            _ => self.f.owned(id),
        }
    }

    fn plain(&mut self, ty: TypeId) -> Reg {
        self.f.plain(ty)
    }

    /// Whether the variable holds a count.
    fn is_owned(&self, v: usize) -> bool {
        let moved = self.func.params.get(v).is_none_or(|(_, moved)| *moved);
        moved && self.func.ty(v) != Ty::Int
    }

    /// A register for what is read out of a variable.
    fn part_of(&mut self, v: usize, ty: Ty) -> Reg {
        let id = self.parts.ty(ty);
        match ty {
            Ty::Int => self.f.plain(id),
            _ if self.is_owned(v) => self.f.borrowed(id, self.vars[v]),
            _ => self.f.lasting(id),
        }
    }

    fn constant(&mut self, ty: Ty, value: ConstId) -> Reg {
        let id = self.parts.ty(ty);
        let dst = match ty {
            Ty::Int => self.f.plain(id),
            _ => self.f.lasting(id),
        };
        self.f.push(Inst::Const { dst, value });
        dst
    }

    fn number(&mut self, n: i64) -> Reg {
        let n = self.parts.int(n);
        self.constant(Ty::Int, n)
    }

    /// The value with a count that can be given away.
    fn own(&mut self, ty: Ty, v: Val) -> Reg {
        if v.owned || ty == Ty::Int {
            return v.reg;
        }
        let dst = self.reg(ty);
        self.f.push(Inst::Retain { dst, src: v.reg });
        dst
    }

    fn done_with(&mut self, v: Val) {
        if v.owned {
            self.f.push(Inst::Release { value: v.reg });
        }
    }

    /// Gives a variable a new value.
    fn set(&mut self, v: usize, value: Val) {
        let (ty, dst) = (self.func.ty(v), self.vars[v]);
        let src = self.own(ty, value);
        if ty == Ty::Int {
            self.f.push(Inst::Copy { dst, src });
        } else {
            self.f.push(Inst::Release { value: dst });
            self.f.push(Inst::Move { dst, src });
        }
    }

    fn at(&mut self, id: u32) {
        self.f.at(place(id));
    }

    fn jump(&mut self, to: BlockId) {
        self.f.push(Inst::Jump { to });
    }

    fn check(&mut self, id: u32) {
        self.at(id);
        let mode = match self.holds {
            true => CheckMode::Hold,
            false => CheckMode::Deliver,
        };
        self.f.push(Inst::SignalCheck { mode });
    }

    /// Writes something whose failures go to this handler.
    fn within(&mut self, handler: HandlerId, write: impl FnOnce(&mut Self)) {
        let outer = self.outer.replace(handler);
        self.f.protect(self.outer);
        write(self);
        self.outer = outer;
        self.f.protect(outer);
    }

    fn all(&mut self, all: &[Stmt]) {
        for stmt in all {
            self.stmt(stmt);
        }
    }

    fn stmt(&mut self, stmt: &Stmt) {
        let id = stmt.id;
        match &stmt.does {
            Does::Set(v, e) => {
                let value = self.expr(e);
                self.set(*v, value);
            }
            Does::Push(v, e) => {
                let value = self.expr(e);
                let value = self.own(e.ty, value);
                self.at(id);
                let list = self.vars[*v];
                self.f.push(Inst::ListAppend { list, value });
            }
            Does::SetAt(v, i, e) => {
                let at = self.expr(i).reg;
                let step = Step::Index { at, proved: false };
                self.store(id, *v, &[step], e);
            }
            Does::SetKey(v, k, e) => {
                let key = self.expr(k);
                self.store(id, *v, &[Step::Key(key.reg)], e);
                self.done_with(key);
            }
            Does::SetField(v, which, e) => self.store(id, *v, &[field(*which)], e),
            Does::SetIn(v, i, which, e) => {
                let at = self.expr(i).reg;
                let step = Step::Index { at, proved: false };
                self.store(id, *v, &[step, field(*which)], e);
            }
            Does::Take(x, v, i, e) => {
                let at = self.expr(i).reg;
                let value = self.expr(e);
                let value = self.own(e.ty, value);
                let dst = self.reg(e.ty);
                self.at(id);
                self.f.push(Inst::Exchange {
                    dst,
                    root: self.vars[*v],
                    path: List::of(&[Step::Index { at, proved: false }]),
                    value,
                });
                let owned = e.ty != Ty::Int;
                self.set(*x, Val { reg: dst, owned });
            }
            Does::If(cond, a, b) => self.choose(cond, a, b),
            Does::Repeat(v, n, body) => {
                let (at, zero, end) = (self.plain(TypeId::INT), self.number(0), self.number(*n));
                self.f.push(Inst::Copy { dst: at, src: zero });
                let any = self.plain(TypeId::BOOL);
                self.f.push(Inst::Lt {
                    dst: any,
                    a: at,
                    b: end,
                });
                let (again, done) = (self.f.block(), self.f.block());
                self.f.push(Inst::Branch {
                    cond: any,
                    then: again,
                    otherwise: done,
                });
                self.f.start(again);
                self.check(id);
                let dst = self.vars[*v];
                self.f.push(Inst::Copy { dst, src: at });
                self.all(body);
                self.f.push(Inst::RangeNext {
                    at,
                    end,
                    inclusive: false,
                    body: again,
                    done,
                });
                self.f.start(done);
            }
            Does::Each(x, v, body) => {
                let (ty, elem) = (self.func.ty(*v), self.func.ty(*x));
                let whole = Val {
                    reg: self.vars[*v],
                    owned: false,
                };
                // The loop goes through the list as it was.
                let list = self.own(ty, whole);
                let (at, before) = (self.plain(TypeId::INT), self.number(-1));
                self.f.push(Inst::Copy {
                    dst: at,
                    src: before,
                });
                let item = self.parts.ty(elem);
                let item = match elem {
                    Ty::Int => self.f.plain(item),
                    _ => self.f.borrowed(item, list),
                };
                let [next, inside, done] = [(); 3].map(|()| self.f.block());
                self.jump(next);
                self.f.start(next);
                self.f.push(Inst::ListNext {
                    item,
                    list,
                    at,
                    body: inside,
                    done,
                });
                self.f.start(inside);
                self.check(id);
                let value = Val {
                    reg: item,
                    owned: false,
                };
                self.set(*x, value);
                self.all(body);
                self.jump(next);
                self.f.start(done);
                self.f.push(Inst::Release { value: list });
            }
            Does::Entries(k, n, v, body) => {
                let whole = Val {
                    reg: self.vars[*v],
                    owned: false,
                };
                let map = self.own(Ty::Counts, whole);
                let cursor = self.f.plain(RegType::Cursor);
                self.f.push(Inst::MapStart { dst: cursor, map });
                let key = self.f.borrowed(TypeId::STR, map);
                let value = self.plain(TypeId::INT);
                let [next, inside, done] = [(); 3].map(|()| self.f.block());
                self.jump(next);
                self.f.start(next);
                self.f.push(Inst::MapNext {
                    key,
                    value,
                    map,
                    cursor,
                    body: inside,
                    done,
                });
                self.f.start(inside);
                self.check(id);
                for (var, reg) in [(*k, key), (*n, value)] {
                    self.set(var, Val { reg, owned: false });
                }
                self.all(body);
                self.jump(next);
                self.f.start(done);
                self.f.push(Inst::Release { value: map });
            }
            Does::Throw(e) => {
                let what = self.expr(e);
                let what = self.own(Ty::Str, what);
                let ty = self.parts.oops;
                let error = self.f.owned(ty);
                let fields = [FieldInit::Value(what)];
                self.f.push(Inst::NewObject {
                    dst: error,
                    ty,
                    fields: List::of(&fields),
                });
                self.at(id);
                self.f.push(Inst::Throw { error });
                // What follows is never reached.
                let after = self.f.block();
                self.f.start(after);
            }
            Does::Catch(c) => self.catch(id, c),
            Does::Defer(body, last) => self.defer(id, body, last),
        }
    }

    fn store(&mut self, id: u32, v: usize, path: &[Step], e: &Expr) {
        let value = self.expr(e);
        let value = self.own(e.ty, value);
        self.at(id);
        self.f.push(Inst::Store {
            root: self.vars[v],
            path: List::of(path),
            value,
        });
    }

    fn choose(&mut self, cond: &Cond, a: &[Stmt], b: &[Stmt]) {
        let dst = self.plain(TypeId::BOOL);
        let (Cond::Less(x, y) | Cond::Same(x, y)) = cond;
        let (x, y) = (self.expr(x), self.expr(y));
        let (l, r) = (x.reg, y.reg);
        self.f.push(match cond {
            Cond::Less(..) => Inst::Lt { dst, a: l, b: r },
            Cond::Same(..) => Inst::Eq { dst, a: l, b: r },
        });
        self.done_with(x);
        self.done_with(y);
        let [then, otherwise, join] = [(); 3].map(|()| self.f.block());
        self.f.push(Inst::Branch {
            cond: dst,
            then,
            otherwise,
        });
        for (block, body) in [(then, a), (otherwise, b)] {
            self.f.start(block);
            self.all(body);
            self.jump(join);
        }
        self.f.start(join);
    }

    fn catch(&mut self, id: u32, c: &Catch) {
        let mark = c.savepoint.then(|| {
            let dst = self.f.plain(RegType::Mark);
            self.at(id);
            self.f.push(Inst::Savepoint { dst });
            dst
        });
        let failure = self.f.owned(RegType::Failure);
        let [entry, error, fault, said, join] = [(); 5].map(|()| self.f.block());
        let kind = HandlerKind::Catch { faults: c.faults };
        let h = self.f.handler(kind, entry, failure, self.outer);
        self.within(h, |l| l.all(&c.body));
        if let Some(mark) = mark {
            self.at(id);
            self.f.push(Inst::ReleaseSavepoint { mark });
        }
        self.jump(join);

        self.f.start(entry);
        if let Some(mark) = mark {
            self.at(id);
            self.f.push(Inst::Rollback { mark, failure });
        }
        let (class, one) = (self.plain(TypeId::INT), self.number(1));
        self.f.push(Inst::FailureKind {
            dst: class,
            failure,
        });
        let is_error = self.plain(TypeId::BOOL);
        self.f.push(Inst::Eq {
            dst: is_error,
            a: class,
            b: one,
        });
        self.f.push(Inst::Branch {
            cond: is_error,
            then: error,
            otherwise: fault,
        });
        let text = self.f.owned(TypeId::STR);
        self.f.start(error);
        self.at(id);
        let any = self.f.borrowed(TypeId::ERROR, failure);
        self.f.push(Inst::FailureError {
            dst: any,
            failure: Use::read(failure),
        });
        let oops = self.f.borrowed(self.parts.oops, failure);
        self.f.push(Inst::AsType {
            dst: oops,
            value: Use::read(any),
            ty: self.parts.oops,
        });
        let what = self.f.borrowed(TypeId::STR, failure);
        self.f.push(Inst::FieldGet {
            dst: what,
            object: oops,
            field: FieldId(0),
        });
        self.f.push(Inst::Retain {
            dst: text,
            src: what,
        });
        self.jump(said);
        self.f.start(fault);
        self.at(id);
        self.f.push(Inst::FaultName { dst: text, failure });
        self.jump(said);
        self.f.start(said);
        self.set(
            c.said,
            Val {
                reg: text,
                owned: true,
            },
        );
        self.f.push(Inst::Release { value: failure });
        self.all(&c.arm);
        self.jump(join);
        self.f.start(join);
    }

    fn defer(&mut self, id: u32, body: &[Stmt], last: &[Stmt]) {
        let failure = self.f.owned(RegType::Failure);
        let later = self.f.owned(RegType::Failure);
        let [failed, again, join] = [(); 3].map(|()| self.f.block());
        let h = self
            .f
            .handler(HandlerKind::Cleanup, failed, failure, self.outer);
        self.within(h, |l| l.all(body));
        let held = std::mem::replace(&mut self.holds, true);
        self.all(last);
        self.jump(join);

        self.f.start(failed);
        let h = self
            .f
            .handler(HandlerKind::Cleanup, again, later, self.outer);
        self.within(h, |l| l.all(last));
        self.at(id);
        self.f.push(Inst::Rethrow { failure });
        self.f.start(again);
        self.f.push(Inst::JoinFailures {
            dst: failure,
            earlier: failure,
            later,
        });
        self.at(id);
        self.f.push(Inst::Rethrow { failure });
        self.holds = held;
        self.f.start(join);
    }

    fn each(&mut self, all: &[Expr]) -> Vec<Val> {
        all.iter().map(|e| self.expr(e)).collect()
    }

    fn expr(&mut self, e: &Expr) -> Val {
        let borrowed = |reg| Val { reg, owned: false };
        let made = |reg| Val {
            reg,
            owned: e.ty != Ty::Int,
        };
        match &e.what {
            What::Int(n) => borrowed(self.number(*n)),
            What::Str(s) => {
                let s = self.parts.str(s);
                borrowed(self.constant(Ty::Str, s))
            }
            What::Var(v) => borrowed(self.vars[*v]),
            What::Op(op, a, b) => {
                let (a, b) = (self.expr(a).reg, self.expr(b).reg);
                let dst = self.plain(TypeId::INT);
                self.at(e.id);
                self.f.push(match op {
                    Op::Add => Inst::IntAdd { dst, a, b },
                    Op::Sub => Inst::IntSub { dst, a, b },
                    Op::Mul => Inst::IntMul { dst, a, b },
                    Op::Rem => Inst::IntRem { dst, a, b },
                });
                borrowed(dst)
            }
            What::Len(of) => {
                let of = self.expr(of);
                let dst = self.plain(TypeId::INT);
                self.f.push(Inst::Len { dst, value: of.reg });
                self.done_with(of);
                borrowed(dst)
            }
            What::At(v, i) => {
                let index = self.expr(i).reg;
                let dst = self.part_of(*v, e.ty);
                self.at(e.id);
                self.f.push(Inst::ListGet {
                    dst,
                    list: self.vars[*v],
                    index,
                    proved: false,
                });
                borrowed(dst)
            }
            What::CountAt(v, k, otherwise) => {
                let key = self.expr(k);
                let found = self.f.plain(RegType::nullable(TypeId::INT));
                self.f.push(Inst::MapGet {
                    dst: found,
                    map: self.vars[*v],
                    key: key.reg,
                });
                self.done_with(key);
                let (dst, none) = (self.plain(TypeId::INT), self.plain(TypeId::BOOL));
                self.f.push(Inst::IsNull {
                    dst: none,
                    value: found,
                });
                let [then, there, join] = [(); 3].map(|()| self.f.block());
                self.f.push(Inst::Branch {
                    cond: none,
                    then,
                    otherwise: there,
                });
                self.f.start(then);
                let src = self.number(*otherwise);
                self.f.push(Inst::Copy { dst, src });
                self.jump(join);
                self.f.start(there);
                self.at(e.id);
                self.f.push(Inst::FromNullable {
                    dst,
                    src: Use::read(found),
                });
                self.jump(join);
                self.f.start(join);
                borrowed(dst)
            }
            What::Count(v) | What::Name(v) => {
                let dst = self.part_of(*v, e.ty);
                self.f.push(Inst::FieldGet {
                    dst,
                    object: self.vars[*v],
                    field: if e.ty == Ty::Int { COUNT } else { NAME },
                });
                borrowed(dst)
            }
            What::Concat(a, b) => {
                let (a, b) = (self.expr(a), self.expr(b));
                let dst = self.reg(Ty::Str);
                self.at(e.id);
                // What nobody else has can be used up.
                let left = match a.owned {
                    true => Use::take(a.reg),
                    false => Use::read(a.reg),
                };
                let right = b.reg;
                self.f.push(Inst::Concat { dst, left, right });
                self.done_with(b);
                made(dst)
            }
            What::Text(parts) => {
                let values = self.each(parts);
                let parts = values.iter().map(|v| TextPart::Value {
                    reg: v.reg,
                    places: None,
                });
                let parts: Vec<_> = parts.collect();
                let dst = self.reg(Ty::Str);
                self.at(e.id);
                let parts = List::of(&parts);
                self.f.push(Inst::TextBuild { dst, parts });
                values.into_iter().for_each(|v| self.done_with(v));
                made(dst)
            }
            What::List(all) => {
                let values = self.each(all);
                let elem = e.ty.elem();
                let items: Vec<_> = values.into_iter().map(|v| self.own(elem, v)).collect();
                let dst = self.reg(e.ty);
                let items = List::of(&items);
                self.f.push(Inst::NewList { dst, items });
                made(dst)
            }
            What::Slice(v, from, to) => {
                let (from, to) = (self.expr(from).reg, self.expr(to).reg);
                let dst = self.reg(e.ty);
                self.at(e.id);
                self.f.push(Inst::ListSlice {
                    dst,
                    list: self.vars[*v],
                    from,
                    to,
                    inclusive: false,
                });
                made(dst)
            }
            What::Map(entries) => {
                let mut values = Vec::new();
                for (k, n) in entries {
                    values.push((self.expr(k), self.expr(n)));
                }
                let entries = values.into_iter().map(|(k, n)| Pair {
                    key: self.own(Ty::Str, k),
                    value: n.reg,
                });
                let entries: Vec<_> = entries.collect();
                let dst = self.reg(e.ty);
                let entries = List::of(&entries);
                self.f.push(Inst::NewMap { dst, entries });
                made(dst)
            }
            What::Pair(name, count) => {
                let (name, count) = (self.expr(name), self.expr(count));
                let name = self.own(Ty::Str, name);
                let dst = self.reg(e.ty);
                let fields = [FieldInit::Value(name), FieldInit::Value(count.reg)];
                self.f.push(Inst::NewObject {
                    dst,
                    ty: self.parts.pair,
                    fields: List::of(&fields),
                });
                made(dst)
            }
            What::Call(func, args) => {
                let values = self.each(args);
                let callee = &self.funcs[*func];
                let mut uses = Vec::new();
                for (v, (ty, moved)) in values.iter().zip(&callee.params) {
                    uses.push(match *moved && *ty != Ty::Int {
                        true => Use::take(self.own(*ty, *v)),
                        false => Use::read(v.reg),
                    });
                }
                let dst = self.reg(e.ty);
                self.at(e.id);
                let (results, args) = (&[dst][..], List::of(&uses));
                let (results, func) = (List::of(results), self.parts.ids[*func]);
                self.f.push(match callee.suspending {
                    true => Inst::CallWait {
                        results,
                        func,
                        args,
                    },
                    false => Inst::Call {
                        results,
                        func,
                        args,
                    },
                });
                for (v, u) in values.iter().zip(&uses) {
                    if !u.moved {
                        self.done_with(*v);
                    }
                }
                made(dst)
            }
            What::Plan(a, b) => {
                let (a, b) = (self.expr(a), self.expr(b));
                let dst = self.plain(TypeId::INT);
                self.at(e.id);
                self.f.push(Inst::RunPlanWait {
                    results: List::of(&[dst]),
                    plan: self.parts.plan,
                    args: List::of(&[a.reg, b.reg]),
                });
                self.done_with(b);
                borrowed(dst)
            }
        }
    }
}

fn field(which: Which) -> Step {
    Step::Field(match which {
        Which::Name => NAME,
        Which::Count => COUNT,
    })
}
