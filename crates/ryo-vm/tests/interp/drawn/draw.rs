//! Draws functions instruction by instruction.
//!
//! It keeps a set of the registers that are full, as the builder does, and
//! takes operands from it. Where it is wrong the builder refuses the function,
//! and another is drawn.

use std::collections::BTreeSet;

use ryo_ir::image::{ConstValue, Constant, ImageBuilder};
use ryo_ir::lir::abi::{FaultKind, Pass, PlanSig};
use ryo_ir::lir::builder::{BuildError, FuncBuilder};
use ryo_ir::lir::func::{FuncKind, Function, HandlerKind, Param, Pos, Signature};
use ryo_ir::lir::id::{BlockId, ConstId, ContextId, FieldId, FuncId, HandlerId, PlanId, Reg};
use ryo_ir::lir::id::{SourceId, TypeId};
use ryo_ir::lir::inst::{Inst, Role};
use ryo_ir::lir::operand::{CheckMode, FieldInit, Pair, Step, TextPart};
use ryo_ir::lir::reg::{Hold, RegDecl, RegType, Use};
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::ty::{FieldDecl, Kind, Repr, TyRef};
use ryo_ir::lir::wire::List;

/// Splitmix64.
#[derive(Clone)]
pub struct Random(pub u64);

impl Random {
    /// A number below `n`.
    pub fn below(&mut self, n: usize) -> usize {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        ((z ^ (z >> 31)) % n as u64) as usize
    }

    /// Whether one of `n` equal chances has come.
    pub fn one_in(&mut self, n: usize) -> bool {
        self.below(n) == 0
    }

    pub fn of<T: Copy>(&mut self, all: &[T]) -> Option<T> {
        match all.len() {
            0 => None,
            n => Some(all[self.below(n)]),
        }
    }
}

/// What the functions of a program can name.
pub struct World {
    pub image: ImageBuilder,
    /// The types of values, null and not.
    types: Vec<TyRef>,
    constants: Vec<(ConstId, Constant)>,
    functions: Vec<(FuncId, Signature)>,
    contexts: Vec<(ContextId, TyRef, bool)>,
    /// Two plans for each type, that take a value of it and give a `pair?`:
    /// one that can wait and one that cannot.
    plans: Vec<(PlanId, PlanSig)>,
    pair: TypeId,
    dot: TypeId,
    boxed: TypeId,
    row: TypeId,
    oops: TypeId,
}

fn of(ty: TypeId) -> TyRef {
    TyRef::of(ty)
}

impl World {
    pub fn new() -> World {
        let mut image = ImageBuilder::new([0; 32]);
        image.add_file("src/drawn.ryo");
        let (int, str) = (of(TypeId::INT), of(TypeId::STR));
        let record = |fields: Vec<FieldDecl>| Kind::Record {
            fields: fields.into(),
            row_of: None,
        };
        let pair = record(vec![
            FieldDecl::new("name", str),
            FieldDecl::new("count", int),
            FieldDecl::optional("note", str),
        ]);
        let pair = image.add_type("pair", pair);
        let shape = image.reserve_type();
        let mut case = |name: &str, index, fields: Vec<FieldDecl>| {
            let kind = Kind::Case {
                parent: shape,
                index,
                fields: fields.into(),
            };
            image.add_type(name, kind)
        };
        let dot = case("shape.dot", 0, vec![]);
        let boxed = vec![
            FieldDecl::new("side", int),
            FieldDecl::optional("label", str),
            FieldDecl::new("of", pair),
        ];
        let boxed = case("shape.box", 1, boxed);
        let cases = [dot, boxed].into();
        image.define_type(shape, "shape", Kind::Enum { cases });
        let strs = image.add_type("[str]", Kind::List { elem: str });
        let maybe = TyRef::nullable(pair);
        let pairs = image.add_type("[pair?]", Kind::List { elem: maybe });
        let numbers = Kind::List {
            elem: TyRef::nullable(TypeId::DECIMAL),
        };
        let numbers = image.add_type("[decimal?]", numbers);
        let map = |value| Kind::Map { key: str, value };
        let counts = image.add_type("map<str, int>", map(int));
        let named = image.add_type("map<str, pair>", map(of(pair)));
        let row = record(vec![
            FieldDecl::new("pair", pair),
            FieldDecl::new("spare", maybe),
            FieldDecl::optional("other", pair),
            FieldDecl::optional("price", TyRef::nullable(TypeId::DECIMAL)),
            FieldDecl::new("shape", shape),
            FieldDecl::new("strs", strs),
            FieldDecl::new("counts", counts),
        ]);
        let row = image.add_type("row", row);
        let rows = image.add_type("[row]", Kind::List { elem: of(row) });
        let oops = Kind::Error {
            status: 418,
            fields: [
                FieldDecl::new("what", str),
                FieldDecl::optional("pair", pair),
            ]
            .into(),
            default_message: "".into(),
        };
        let oops = image.add_type("oops", oops);
        let types = [
            TypeId::INT,
            TypeId::DECIMAL,
            TypeId::BOOL,
            TypeId::STR,
            TypeId::ERROR,
            pair,
            shape,
            dot,
            boxed,
            strs,
            pairs,
            numbers,
            counts,
            named,
            row,
            rows,
            oops,
        ];
        let types: Vec<_> = types
            .iter()
            .flat_map(|t| [TyRef::of(*t), TyRef::nullable(*t)])
            .collect();
        let mut world = World {
            image,
            types,
            constants: Vec::new(),
            functions: Vec::new(),
            contexts: Vec::new(),
            plans: Vec::new(),
            pair,
            dot,
            boxed,
            row,
            oops,
        };
        world.add_constants([strs, pairs, numbers, counts, named, rows]);
        for t in world.types.clone() {
            for waits in [false, true] {
                let sig = PlanSig {
                    params: [t].into(),
                    results: [maybe].into(),
                    waits,
                };
                let id = world.image.add_plan(sig.clone(), 4, b"a plan");
                world.plans.push((id, sig));
            }
        }
        world
    }

    /// Two or three of each type, and `null`.
    fn add_constants(&mut self, lists: [TypeId; 6]) {
        use ConstValue as K;
        let [strs, pairs, numbers, counts, named, rows] = lists;
        let (pair, row, oops) = (self.pair, self.row, self.oops);
        let mut k = |ty: TyRef, value| {
            let k = Constant::new(ty, value);
            let id = self.image.add_constant(k.clone());
            self.constants.push((id, k));
            id
        };
        for b in [true, false] {
            k(of(TypeId::BOOL), K::Bool(b));
        }
        for n in [1, 3, -1, 6, 7, i64::MAX] {
            k(of(TypeId::INT), K::Int(n));
        }
        let [zero, two] = [0, 2].map(|n| k(of(TypeId::INT), K::Int(n)));
        let [_, a, b, e] = ["", "a", "b", "é"].map(|s| k(of(TypeId::STR), K::Str(s.into())));
        // As many units of the last place.
        let units = [0, -1, 6 << 70].map(K::Decimal);
        for units in units.clone() {
            k(of(TypeId::DECIMAL), units);
        }
        let price = TyRef::nullable(TypeId::DECIMAL);
        let maybe = TyRef::nullable(pair);
        let [_, _, six] = units.map(|v| k(price, v));
        let null = k(price, K::Null);
        let bob = K::Object([Some(b), Some(zero), Some(e)].into());
        let nobody = k(maybe, K::Null);
        let maybe_bob = k(maybe, bob.clone());
        let bob = k(of(pair), bob);
        let ann = k(of(pair), K::Object([Some(a), Some(two), None].into()));
        let none = k(of(strs), K::List([].into()));
        let ab = k(of(strs), K::List([a, b].into()));
        for items in [vec![maybe_bob, nobody], vec![]] {
            k(of(pairs), K::List(items.into()));
        }
        for items in [vec![six, null], vec![null]] {
            k(of(numbers), K::List(items.into()));
        }
        let empty = k(of(counts), K::Map([].into()));
        let few = k(of(counts), K::Map([(a, two), (b, zero)].into()));
        for entries in [vec![(b, bob)], vec![(a, ann), (e, bob)]] {
            k(of(named), K::Map(entries.into()));
        }
        let dot = k(of(self.dot), K::Object([].into()));
        let boxed = K::Object([Some(two), None, Some(bob)].into());
        let boxed = k(of(self.boxed), boxed);
        let plain = [
            Some(ann),
            Some(nobody),
            None,
            None,
            Some(dot),
            Some(ab),
            Some(few),
        ];
        let full = [
            Some(bob),
            Some(maybe_bob),
            Some(ann),
            Some(null),
            Some(boxed),
            Some(none),
            Some(empty),
        ];
        let [plain, full] = [plain, full].map(|r| k(of(row), K::Object(r.into())));
        for items in [vec![plain, full], vec![full]] {
            k(of(rows), K::List(items.into()));
        }
        for fields in [[Some(a), None], [Some(b), Some(ann)]] {
            k(of(oops), K::Object(fields.into()));
        }
        for t in self.types.iter().filter(|t| t.nullable) {
            let value = self.constants.iter().find(|(_, k)| k.ty == of(t.ty));
            let value = value.map(|(_, k)| k.value.clone());
            for value in value.into_iter().chain([K::Null]) {
                let k = Constant::new(*t, value);
                let id = self.image.add_constant(k.clone());
                self.constants.push((id, k));
            }
        }
    }

    /// One of the constants.
    fn known(&self, k: &Constant) -> ConstId {
        let found = self.constants.iter().find(|(_, x)| x == k);
        found.unwrap_or_else(|| panic!("no constant {k:?}")).0
    }

    /// The constants whose values are of this type.
    pub fn constants_of(&self, t: TyRef) -> Vec<ConstId> {
        let types = self.image.types();
        let fits = |(_, k): &&(ConstId, Constant)| types.accepts_use(t, k.ty);
        self.constants
            .iter()
            .filter(fits)
            .map(|(k, _)| *k)
            .collect()
    }

    fn counted(&self, t: TyRef) -> bool {
        self.image.types().repr(t.ty) == Some(Repr::Ref)
    }

    /// What a plan can give, and the errors that it can fail with.
    pub fn answers(&self) -> [Vec<ConstId>; 2] {
        [TyRef::nullable(self.pair), of(self.oops)].map(|t| self.constants_of(t))
    }

    /// The parameters of a function.
    pub fn params(&self, f: FuncId) -> &[Param] {
        &self.functions[f.index()].1.params
    }

    /// Adds a function that calls those before it. `entry` is the one that is
    /// run. An error is a function that the builder refuses.
    pub fn draw(&mut self, r: &mut Random, entry: bool) -> Result<FuncId, BuildError> {
        let context = !entry && r.one_in(4);
        let kind = match r.below(4) {
            _ if context => FuncKind::Context,
            0 if !entry => FuncKind::Added,
            _ => FuncKind::Function,
        };
        let any = |r: &mut Random, types: &[TyRef]| types[r.below(types.len())];
        let params: Vec<_> = (0..if context { 0 } else { r.below(4) })
            .map(|_| {
                let ty = any(r, &self.types);
                let pass = match r.one_in(2) && self.counted(ty) {
                    true => Pass::Move,
                    false => Pass::Borrow,
                };
                Param { ty, pass }
            })
            .collect();
        let results = if entry || context { 1 } else { r.below(3) };
        let results: Vec<_> = (0..results).map(|_| any(r, &self.types)).collect();
        let sig = Signature {
            params: params.into(),
            results: results.into(),
            suspending: entry || r.one_in(2),
        };
        // Nothing is left of a function that is refused.
        let before = self.functions.len() as u32;
        let f = Draw::new(self, r, before, kind, sig.clone()).function()?;
        let id = self.image.declare(sig.clone());
        assert_eq!(id.0, before, "each function that is declared is there");
        self.image.define(id, f);
        if context {
            let name = format!("context {id}");
            let c = self.image.add_context(name, sig.results[0], Some(id));
            self.contexts.push((c, sig.results[0], sig.suspending));
        }
        self.functions.push((id, sig));
        Ok(id)
    }
}

/// A block that is to be drawn: what is full there, and the handlers that its
/// sites can have.
struct Todo {
    block: BlockId,
    full: BTreeSet<Reg>,
    allowed: Vec<usize>,
    /// It ends the function.
    last: bool,
    /// The head of the loop that it is in.
    head: Option<BlockId>,
}

struct Draw<'w, 'x> {
    w: &'w World,
    r: &'x mut Random,
    b: FuncBuilder,
    sig: Signature,
    decls: Vec<RegDecl>,
    full: BTreeSet<Reg>,
    /// The operands that the next instruction moves.
    taken: Vec<Reg>,
    handlers: Vec<(HandlerId, BTreeSet<Reg>)>,
    allowed: Vec<usize>,
    head: Option<BlockId>,
    /// The blocks that code can go back to.
    known: Vec<(BlockId, BTreeSet<Reg>)>,
    todo: Vec<Todo>,
    /// The blocks that there may be.
    room: usize,
    line: u32,
    /// Full all the time: how often code can go back, 1 and 0.
    base: [Reg; 3],
}

impl<'w, 'x> Draw<'w, 'x> {
    fn new(w: &'w World, r: &'x mut Random, id: u32, kind: FuncKind, sig: Signature) -> Self {
        let line = 1 + id * 10_000;
        let pos = Pos::new(SourceId(0), line, 1);
        let b = FuncBuilder::new(&w.image, format!("f{id}"), kind, pos, sig.clone());
        let decls = sig.params.iter().map(|p| RegDecl {
            ty: p.ty.into(),
            hold: match (w.counted(p.ty), p.pass) {
                (false, _) => Hold::Plain,
                (true, Pass::Move) => Hold::Owned,
                (true, Pass::Borrow) => Hold::Borrowed(None),
            },
        });
        let mut draw = Draw {
            w,
            b,
            decls: decls.collect(),
            full: (0..sig.params.len() as u32).map(Reg).collect(),
            sig,
            taken: Vec::new(),
            handlers: Vec::new(),
            allowed: Vec::new(),
            head: None,
            known: Vec::new(),
            todo: Vec::new(),
            room: 2 + r.below(24),
            r,
            line,
            base: [Reg(0); 3],
        };
        for (i, n) in [6, 1, 0].into_iter().enumerate() {
            let dst = draw.new_reg(of(TypeId::INT).into(), Hold::Plain);
            let k = Constant::new(TypeId::INT, ConstValue::Int(n));
            let value = draw.w.known(&k);
            draw.emit(Inst::Const { dst, value });
            draw.base[i] = dst;
        }
        draw
    }

    fn function(mut self) -> Result<Function, BuildError> {
        for _ in 0..self.r.below(6) {
            let t = self.r.of(&self.w.types).expect("a type");
            self.made(t);
            self.taken.clear();
        }
        self.block(false);
        while let Some(t) = self.todo.pop() {
            self.b.start(t.block);
            self.full = t.full;
            self.allowed = t.allowed;
            self.head = t.head;
            self.block(t.last);
        }
        let w = self.w;
        self.b.finish(&w.image)
    }

    // ---- registers ----

    fn new_reg(&mut self, ty: RegType, hold: Hold) -> Reg {
        let decl = RegDecl { ty, hold };
        self.decls.push(decl);
        self.b.reg(decl)
    }

    fn hold(&self, r: Reg) -> Hold {
        self.decls[r.index()].hold
    }

    fn ty(&self, r: Reg) -> Option<TyRef> {
        self.decls[r.index()].ty.value()
    }

    /// The registers that can be an operand beside those that are taken.
    fn there(&self) -> Vec<Reg> {
        let taken = |r: &Reg| self.taken.contains(r);
        let gone = |r: &Reg| match self.hold(*r) {
            Hold::Borrowed(Some(o)) => taken(&o),
            _ => taken(r),
        };
        self.full.iter().copied().filter(|r| !gone(r)).collect()
    }

    /// One of them that is so.
    fn find(&mut self, is: impl Fn(&Self, Reg) -> bool) -> Option<Reg> {
        let all: Vec<_> = self.there().into_iter().filter(|r| is(self, *r)).collect();
        self.r.of(&all)
    }

    fn kind(&self, r: Reg) -> Option<&'w Kind> {
        let t = self.ty(r)?;
        (!t.nullable).then(|| self.w.image.types().kind(t.ty))?
    }

    fn is(&self, r: Reg, t: TyRef) -> bool {
        let types = self.w.image.types();
        self.ty(r).is_some_and(|u| types.accepts_use(t, u))
    }

    /// A register that receives a value with a count, or a scalar.
    fn dst(&mut self, t: TyRef) -> Reg {
        let counted = self.w.counted(t);
        let hold = if counted { Hold::Owned } else { Hold::Plain };
        self.empty(t.into(), hold)
    }

    /// One of this type and hold that may be written.
    fn empty(&mut self, ty: RegType, hold: Hold) -> Reg {
        let all = (0..self.decls.len() as u32).map(Reg);
        let is = |r: &Reg| {
            let d = self.decls[r.index()];
            let full = self.full.contains(r) && !self.taken.contains(r);
            let free = hold != Hold::Owned || !full;
            d.ty == ty && d.hold == hold && free && !self.base.contains(r)
        };
        let all: Vec<_> = all.filter(is).collect();
        match self.r.one_in(4) {
            false => self.r.of(&all),
            true => None,
        }
        .unwrap_or_else(|| self.new_reg(ty, hold))
    }

    /// One that borrows from what `from` borrows from, or is.
    fn borrowing(&mut self, t: TyRef, from: Reg) -> Reg {
        if !self.w.counted(t) {
            return self.dst(t);
        }
        let owner = match self.hold(from) {
            Hold::Borrowed(o) => o,
            _ => Some(from),
        };
        self.empty(t.into(), Hold::Borrowed(owner))
    }

    /// A register with a value of this type.
    fn read(&mut self, t: TyRef) -> Reg {
        let there = self.find(|d, r| d.is(r, t));
        match there {
            Some(r) if !self.r.one_in(6) => r,
            _ => self.constant(t),
        }
    }

    fn constant(&mut self, t: TyRef) -> Reg {
        let hold = match self.w.counted(t) {
            true => Hold::Borrowed(None),
            false => Hold::Plain,
        };
        // Not one that is an operand already.
        let dst = self.new_reg(t.into(), hold);
        let value = self.r.of(&self.w.constants_of(t));
        let value = value.expect("a constant of each type");
        self.emit(Inst::Const { dst, value });
        dst
    }

    /// The message of a fault, which is never empty.
    fn message(&mut self) -> ConstId {
        let is = |(_, k): &&(ConstId, Constant)| match &k.value {
            ConstValue::Str(s) => k.ty == of(TypeId::STR) && !s.is_empty(),
            _ => false,
        };
        let all = self.w.constants.iter().filter(is).map(|(id, _)| *id);
        self.r.of(&all.collect::<Vec<_>>()).expect("a text")
    }

    /// A register whose value the next instruction takes.
    fn take(&mut self, t: TyRef) -> Reg {
        let is = |d: &Self, r: Reg| !matches!(d.hold(r), Hold::Borrowed(_)) && d.is(r, t);
        let there = self.find(is);
        let r = match there {
            Some(r) if !self.r.one_in(6) => r,
            _ => self.made(t),
        };
        if self.hold(r) == Hold::Owned {
            self.taken.push(r);
        }
        r
    }

    /// One that has just been filled.
    fn made(&mut self, t: TyRef) -> Reg {
        let src = self.read(t);
        if self.hold(src) == Hold::Plain {
            return src;
        }
        let dst = self.new_reg(t.into(), Hold::Owned);
        match self.hold(src) {
            _ if self.ty(src) != Some(t) => {
                // A case, where the enum is wanted.
                let value = self.r.of(&self.w.constants_of(t)).expect("a constant");
                let from = self.new_reg(t.into(), Hold::Borrowed(None));
                self.emit(Inst::Const { dst: from, value });
                self.emit(Inst::Retain { dst, src: from });
            }
            _ => self.emit(Inst::Retain { dst, src }),
        }
        dst
    }

    /// Reads a register, or moves it if it is owned.
    fn choose(&mut self, r: Reg) -> Use {
        if self.hold(r) == Hold::Owned && self.r.one_in(2) {
            self.taken.push(r);
            return Use::take(r);
        }
        Use::read(r)
    }

    // ---- instructions ----

    /// Adds an instruction, with a handler if it can fail, and keeps account
    /// of what is full.
    fn emit(&mut self, inst: Inst<'_>) {
        let mut gone = Vec::new();
        let (mut updated, mut written) = (Vec::new(), Vec::new());
        inst.for_each_reg(|r, role, _| {
            let owned = self.hold(r) == Hold::Owned;
            match role {
                Role::Move => gone.push(r),
                Role::Take if owned => gone.push(r),
                Role::Update if owned => updated.push(r),
                Role::Write => written.push(r),
                _ => {}
            }
        });
        for r in gone {
            self.full.remove(&r);
            self.end_borrows(r);
        }
        if inst.info().is_site() {
            let handler = self.handler();
            self.b.protect(handler);
            self.line += 1;
            self.b.at(Pos::new(SourceId(0), self.line, 1));
        }
        self.b.push(inst);
        for r in updated {
            self.end_borrows(r);
        }
        for r in written {
            self.end_borrows(r);
            self.full.insert(r);
        }
        if !matches!(inst, Inst::Const { .. } | Inst::Retain { .. }) {
            self.taken.clear();
        }
    }

    fn end_borrows(&mut self, owner: Reg) {
        let decls = &self.decls;
        self.full
            .retain(|r| decls[r.index()].hold != Hold::Borrowed(Some(owner)));
    }

    /// The handler of a site at which `full` is full.
    fn handler(&mut self) -> Option<HandlerId> {
        let fits = |i: &usize| self.handlers[*i].1.is_subset(&self.full);
        let known: Vec<_> = self.allowed.iter().copied().filter(fits).collect();
        let outer = self.r.of(&known).map(|i| self.handlers[i].0);
        let often = if outer.is_some() { 6 } else { 2 };
        if !self.r.one_in(often) || self.room == 0 {
            return if self.r.one_in(12) { None } else { outer };
        }
        self.room -= 1;
        let kind = match self.r.below(3) {
            0 => HandlerKind::Cleanup,
            n => HandlerKind::Catch { faults: n == 1 },
        };
        let entry = self.b.block();
        let failure = self.new_reg(RegType::Failure, Hold::Owned);
        let mut kept: BTreeSet<_> = self.base.into();
        for r in self.full.clone() {
            // An owner that was made after what borrows from it comes too late.
            let has_owner = match self.hold(r) {
                Hold::Borrowed(Some(o)) => kept.contains(&o),
                _ => true,
            };
            if has_owner && self.r.one_in(2) {
                kept.insert(r);
            }
        }
        let h = self.b.handler(kind, entry, failure, outer);
        let mut full = kept.clone();
        full.insert(failure);
        self.todo.push(Todo {
            block: entry,
            full,
            allowed: self.allowed.clone(),
            last: false,
            head: None,
        });
        self.handlers.push((h, kept));
        self.allowed.push(self.handlers.len() - 1);
        Some(h)
    }

    /// Draws the rest of the current block.
    fn block(&mut self, last: bool) {
        for _ in 0..if last { 1 } else { 1 + self.r.below(12) } {
            self.taken.clear();
            self.line_of_code();
        }
        self.taken.clear();
        self.end(last);
    }

    /// One instruction and what it needs; or none, if there is nothing to do
    /// it with.
    fn line_of_code(&mut self) -> Option<()> {
        let (int, bool, str) = (of(TypeId::INT), of(TypeId::BOOL), of(TypeId::STR));
        let types = self.w.image.types();
        let any = self.w.types[self.r.below(self.w.types.len())];
        match self.r.below(52) {
            0 => {
                self.constant(any);
            }
            1 => {
                let src = self.find(|d, r| d.hold(r) == Hold::Plain && d.ty(r).is_some())?;
                let dst = self.dst(self.ty(src)?);
                self.emit(Inst::Copy { dst, src });
            }
            2 => {
                let src = self.find(|d, r| d.hold(r) == Hold::Owned)?;
                self.taken.push(src);
                let dst = self.empty(self.decls[src.index()].ty, Hold::Owned);
                self.emit(Inst::Move { dst, src });
            }
            3 | 4 => {
                let borrowed = |d: &Self, r: Reg| d.hold(r) != Hold::Plain && d.ty(r).is_some();
                let src = self.find(borrowed)?;
                let dst = self.dst(self.ty(src)?);
                self.emit(Inst::Retain { dst, src });
            }
            5 => {
                let value = self.find(|d, r| d.hold(r) == Hold::Owned)?;
                self.emit(Inst::Release { value });
            }
            6..=8 => {
                let (a, b) = (self.read(int), self.read(int));
                let dst = self.dst(int);
                let n = self.r.below(5);
                self.emit(match n {
                    0 => Inst::IntAdd { dst, a, b },
                    1 => Inst::IntSub { dst, a, b },
                    2 => Inst::IntMul { dst, a, b },
                    3 => Inst::IntRem { dst, a, b },
                    _ => Inst::IntNeg { dst, a },
                });
            }
            9 | 10 => {
                let ordered = self.r.one_in(2);
                let t = match ordered {
                    true => self.r.of(&[int, str])?,
                    false => any,
                };
                if !types.is_comparable(t.ty) {
                    return None;
                }
                let (a, b) = (self.read(t), self.read(t));
                let dst = self.dst(bool);
                let n = self.r.below(2);
                self.emit(match n {
                    _ if !ordered => Inst::Eq { dst, a, b },
                    0 => Inst::Lt { dst, a, b },
                    _ => Inst::Le { dst, a, b },
                });
            }
            11 => {
                let a = self.read(bool);
                let dst = self.dst(bool);
                self.emit(Inst::Not { dst, a });
            }
            12 | 13 => {
                let is = |d: &Self, r| matches!(d.kind(r), Some(Kind::List { .. } | Kind::Str));
                let left = self.find(is)?;
                let t = self.ty(left)?;
                let left = self.choose(left);
                let right = self.read(t);
                let dst = self.dst(t);
                self.emit(Inst::Concat { dst, left, right });
            }
            14 => {
                let list = self.find(|d, r| matches!(d.kind(r), Some(Kind::List { .. })))?;
                let Some(Kind::List { elem }) = self.kind(list) else {
                    return None;
                };
                let value = self.read(*elem);
                let dst = self.dst(bool);
                self.emit(Inst::ListContains { dst, list, value });
            }
            15 => {
                let map = self.find(|d, r| matches!(d.kind(r), Some(Kind::Map { .. })))?;
                let key = self.read(str);
                let dst = self.dst(bool);
                self.emit(Inst::MapHas { dst, map, key });
            }
            16 | 17 => {
                let src = self.find(|d, r| d.ty(r).is_some())?;
                let t = self.ty(src)?;
                let src = self.choose(src);
                let to = TyRef {
                    ty: t.ty,
                    nullable: !t.nullable,
                };
                let dst = match src.moved {
                    true => self.dst(to),
                    false => self.borrowing(to, src.reg),
                };
                self.emit(match t.nullable {
                    false => Inst::ToNullable { dst, src },
                    true => Inst::FromNullable { dst, src },
                });
            }
            18 => {
                let value = self.find(|d, r| d.ty(r).is_some_and(|t| t.nullable))?;
                let dst = self.dst(bool);
                self.emit(Inst::IsNull { dst, value });
            }
            19 | 20 => {
                let mut parts = Vec::new();
                for _ in 0..self.r.below(4) {
                    let t = self.r.of(&[int, bool, str])?;
                    parts.push(TextPart::Value {
                        reg: self.read(t),
                        places: None,
                    });
                }
                if self.r.one_in(2) {
                    parts.push(TextPart::Const(self.r.of(&self.w.constants_of(str))?));
                }
                let dst = self.dst(str);
                self.emit(Inst::TextBuild {
                    dst,
                    parts: List::of(&parts),
                });
            }
            21 => {
                let sized = |d: &Self, r| {
                    matches!(
                        d.kind(r),
                        Some(Kind::Str | Kind::List { .. } | Kind::Map { .. })
                    )
                };
                let value = self.find(sized)?;
                let dst = self.dst(int);
                self.emit(Inst::Len { dst, value });
            }
            22 => {
                let cond = self.read(bool);
                let message = self.message();
                self.emit(Inst::Check { cond, message });
            }
            23..=25 => self.new_object()?,
            26 => self.new_list_or_map()?,
            27 | 28 => {
                let object = self.find(|d, r| !d.fields(r).is_empty())?;
                let fields = self.fields(object);
                let n = self.r.below(fields.len());
                let (field, f) = (FieldId(n as u32), &fields[n]);
                if f.optional && self.r.one_in(3) {
                    let dst = self.dst(bool);
                    self.emit(Inst::FieldPresent { dst, object, field });
                    return Some(());
                }
                let dst = self.borrowing(or_null(f), object);
                self.emit(Inst::FieldGet { dst, object, field });
            }
            29..=33 => self.update()?,
            34 | 35 => self.element()?,
            36 => {
                let of_enum = |d: &Self, r: Reg| {
                    let kind = d.ty(r).filter(|t| !t.nullable);
                    let kind = kind.and_then(|t| types.kind(t.ty));
                    matches!(kind, Some(Kind::Enum { .. })) || d.is_error(r)
                };
                let value = self.find(of_enum)?;
                let error = self.is_error(value);
                let ty = match error {
                    true => self.w.oops,
                    false => self.r.of(&[self.w.dot, self.w.boxed])?,
                };
                match self.r.below(4) {
                    0 if !error => {
                        let dst = self.dst(int);
                        self.emit(Inst::CaseIndex { dst, value });
                    }
                    1 => {
                        let dst = self.dst(bool);
                        self.emit(Inst::IsType { dst, value, ty });
                    }
                    _ => {
                        let value = self.choose(value);
                        let dst = match value.moved {
                            true => self.dst(of(ty)),
                            false => self.borrowing(of(ty), value.reg),
                        };
                        self.emit(Inst::AsType { dst, value, ty });
                    }
                }
            }
            37 => {
                let error = self.read(of(TypeId::ERROR));
                if self.r.one_in(2) {
                    let dst = self.dst(str);
                    self.emit(Inst::ErrorName { dst, error });
                } else {
                    let dst = self.dst(int);
                    self.emit(Inst::ErrorStatus { dst, error });
                }
            }
            38 => self.check(),
            39..=41 => self.call()?,
            42..=45 => self.plan()?,
            46..=49 => self.failure()?,
            _ => {
                let (context, t, waits) = self.r.of(&self.w.contexts)?;
                if waits && !self.sig.suspending {
                    return None;
                }
                let dst = self.dst(t);
                self.emit(match self.sig.suspending {
                    true => Inst::ContextGetWait { dst, context },
                    false => Inst::ContextGet { dst, context },
                });
            }
        }
        Some(())
    }

    fn is_error(&self, r: Reg) -> bool {
        self.ty(r) == Some(of(TypeId::ERROR))
    }

    fn fields(&self, r: Reg) -> &'w [FieldDecl] {
        let types = self.w.image.types();
        match self.ty(r) {
            Some(t) if !t.nullable => types.fields(t.ty),
            _ => &[],
        }
    }

    fn check(&mut self) {
        let mode = match self.r.one_in(4) {
            true => CheckMode::Hold,
            false => CheckMode::Deliver,
        };
        self.emit(Inst::SignalCheck { mode });
    }

    fn new_object(&mut self) -> Option<()> {
        let w = self.w;
        let ty = self.r.of(&[w.pair, w.boxed, w.row, w.oops, w.dot])?;
        let decls = w.image.types().fields(ty);
        let mut fields = Vec::new();
        for (n, d) in decls.iter().enumerate() {
            let field = FieldId(n as u32);
            // Another object of the type, which stays as it is.
            let record = self.find(|d, r| d.ty(r) == Some(of(ty)));
            fields.push(match (record, self.r.below(5)) {
                (Some(record), 0 | 1) => FieldInit::Of { record, field },
                (_, 2) if d.optional => FieldInit::Absent,
                _ => FieldInit::Value(self.take(d.ty)),
            });
        }
        // What is read may have been taken since.
        let there = self.there();
        let read = |f: &FieldInit| match f {
            FieldInit::Of { record, .. } => there.contains(record),
            _ => true,
        };
        if !fields.iter().all(read) {
            return None;
        }
        let dst = self.dst(of(ty));
        self.emit(Inst::NewObject {
            dst,
            ty,
            fields: List::of(&fields),
        });
        Some(())
    }

    fn new_list_or_map(&mut self) -> Option<()> {
        let types = self.w.image.types();
        let t = self.w.types[self.r.below(self.w.types.len())];
        let (t, n) = (of(t.ty), self.r.below(4));
        match types.kind(t.ty)? {
            Kind::List { elem } => {
                let items: Vec<_> = (0..n).map(|_| self.take(*elem)).collect();
                let dst = self.dst(t);
                self.emit(Inst::NewList {
                    dst,
                    items: List::of(&items),
                });
            }
            Kind::Map { key, value } => {
                let entries = (0..n).map(|_| Pair {
                    key: self.take(*key),
                    value: self.take(*value),
                });
                let entries: Vec<_> = entries.collect();
                let dst = self.dst(t);
                self.emit(Inst::NewMap {
                    dst,
                    entries: List::of(&entries),
                });
            }
            _ => return None,
        }
        Some(())
    }

    /// `store`, `set_absent`, `exchange` or `list_append`.
    fn update(&mut self) -> Option<()> {
        let types = self.w.image.types();
        let root = self.find(|d, r| {
            let t = d.ty(r).filter(|t| !t.nullable);
            let kind = t.and_then(|t| types.kind(t.ty));
            let places = matches!(
                kind,
                Some(Kind::List { .. } | Kind::Map { .. } | Kind::Enum { .. })
            );
            d.hold(r) == Hold::Owned && (places || !d.fields(r).is_empty())
        })?;
        // Nothing that is borrowed from it can be read by the same
        // instruction, nor it itself.
        self.taken.push(root);
        let mut t = self.ty(root)?;
        if let Some(Kind::List { elem }) = types.kind(t.ty)
            && self.r.one_in(3)
        {
            let value = self.take(*elem);
            self.emit(Inst::ListAppend { list: root, value });
            return Some(());
        }
        let mut path = Vec::new();
        let mut optional;
        loop {
            let kind = types.kind(t.ty)?;
            let fields = types.fields(t.ty);
            optional = false;
            let place = match kind {
                Kind::List { elem } => {
                    let at = self.read(of(TypeId::INT));
                    let proved = self.r.one_in(4);
                    path.push(Step::Index { at, proved });
                    *elem
                }
                Kind::Map { value, .. } => {
                    path.push(Step::Key(self.read(of(TypeId::STR))));
                    t = *value;
                    break;
                }
                Kind::Enum { .. } => {
                    path.push(Step::Case(self.w.boxed));
                    t = of(self.w.boxed);
                    continue;
                }
                _ if fields.is_empty() => return None,
                _ => {
                    let n = self.r.below(fields.len());
                    path.push(Step::Field(FieldId(n as u32)));
                    optional = fields[n].optional;
                    fields[n].ty
                }
            };
            t = place;
            let kind = types.kind(t.ty);
            let goes_on = matches!(
                kind,
                Some(Kind::List { .. } | Kind::Map { .. } | Kind::Enum { .. })
            ) || !types.fields(t.ty).is_empty();
            if !goes_on || self.r.one_in(3) {
                break;
            }
        }
        let entry = matches!(path.last(), Some(Step::Key(_)));
        if optional && self.r.one_in(3) {
            self.emit(Inst::SetAbsent {
                root,
                path: List::of(&path),
            });
            return Some(());
        }
        let value = self.take(t);
        if !entry && self.r.one_in(2) {
            let was = TyRef {
                ty: t.ty,
                nullable: t.nullable || optional,
            };
            // `root` is not emptied, so it is no place for the result.
            self.taken.retain(|r| *r != root);
            let dst = self.dst(was);
            self.emit(Inst::Exchange {
                dst,
                root,
                path: List::of(&path),
                value,
            });
        } else {
            self.emit(Inst::Store {
                root,
                path: List::of(&path),
                value,
            });
        }
        Some(())
    }

    /// Reads from a list or a map.
    fn element(&mut self) -> Option<()> {
        let is = |d: &Self, r| matches!(d.kind(r), Some(Kind::List { .. } | Kind::Map { .. }));
        let from = self.find(is)?;
        match self.kind(from)? {
            Kind::List { elem } if !self.r.one_in(4) => {
                let index = self.read(of(TypeId::INT));
                let dst = self.borrowing(*elem, from);
                let proved = self.r.one_in(4);
                self.emit(Inst::ListGet {
                    dst,
                    list: from,
                    index,
                    proved,
                });
            }
            Kind::List { .. } => {
                let (a, b) = (self.read(of(TypeId::INT)), self.read(of(TypeId::INT)));
                let dst = self.dst(self.ty(from)?);
                let inclusive = self.r.one_in(2);
                self.emit(Inst::ListSlice {
                    dst,
                    list: from,
                    from: a,
                    to: b,
                    inclusive,
                });
            }
            Kind::Map { value, .. } => {
                let key = self.read(of(TypeId::STR));
                let dst = self.borrowing(TyRef::nullable(value.ty), from);
                self.emit(Inst::MapGet {
                    dst,
                    map: from,
                    key,
                });
            }
            _ => return None,
        }
        Some(())
    }

    fn call(&mut self) -> Option<()> {
        let functions = &self.w.functions;
        if functions.is_empty() {
            return None;
        }
        let (func, sig) = &functions[self.r.below(functions.len())];
        if sig.suspending && !self.sig.suspending {
            return None;
        }
        let mut args = vec![Use::read(Reg(0)); sig.params.len()];
        for moved in [true, false] {
            for (arg, p) in args.iter_mut().zip(&sig.params) {
                if moved && p.pass == Pass::Move {
                    *arg = Use::take(self.take(p.ty));
                } else if !moved && p.pass == Pass::Borrow {
                    *arg = Use::read(self.read(p.ty));
                }
            }
        }
        let mut results: Vec<Reg> = Vec::new();
        for t in &sig.results {
            let mut dst = self.dst(*t);
            while results.contains(&dst) {
                dst = self.dst(*t);
            }
            results.push(dst);
        }
        let (func, results, args) = (*func, List::of(&results), List::of(&args));
        let waits = sig.suspending || self.sig.suspending && !self.r.one_in(4);
        self.emit(match waits {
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
        Some(())
    }

    /// Shows a value to a plan.
    fn plan(&mut self) -> Option<()> {
        let (plan, sig) = &self.w.plans[self.r.below(self.w.plans.len())];
        if sig.waits && !self.sig.suspending {
            return None;
        }
        // Something that has been made.
        let arg = self.find(|d, r| d.is(r, sig.params[0]))?;
        let results: Vec<_> = sig.results.iter().map(|t| self.dst(*t)).collect();
        let (plan, args) = (*plan, [arg]);
        let (results, args) = (List::of(&results), List::of(&args));
        self.emit(match sig.waits {
            false => Inst::RunPlan {
                results,
                plan,
                args,
            },
            true => Inst::RunPlanWait {
                results,
                plan,
                args,
            },
        });
        Some(())
    }

    /// Something with a failure.
    fn failure(&mut self) -> Option<()> {
        let is = |d: &Self, r: Reg| d.decls[r.index()].ty == RegType::Failure;
        let Some(failure) = self.find(is) else {
            let dst = self.empty(RegType::Failure, Hold::Owned);
            self.emit(Inst::NoFailure { dst });
            return Some(());
        };
        let (int, str) = (of(TypeId::INT), of(TypeId::STR));
        match self.r.below(5) {
            0 => {
                let dst = self.dst(int);
                self.emit(Inst::FailureKind { dst, failure });
            }
            1 => {
                let failure = self.choose(failure);
                let dst = match failure.moved {
                    true => self.dst(of(TypeId::ERROR)),
                    false => self.borrowing(of(TypeId::ERROR), failure.reg),
                };
                self.emit(Inst::FailureError { dst, failure });
            }
            2 => {
                let dst = self.dst(str);
                let message = self.r.one_in(4);
                self.emit(match message {
                    true => Inst::FaultMessage { dst, failure },
                    false => Inst::FaultName { dst, failure },
                });
            }
            _ => {
                self.taken.push(failure);
                let Some(later) = self.find(is) else {
                    let dst = self.empty(RegType::Failure, Hold::Owned);
                    if dst != failure {
                        self.emit(Inst::NoFailure { dst });
                    }
                    return Some(());
                };
                self.taken.push(later);
                let dst = self.empty(RegType::Failure, Hold::Owned);
                self.emit(Inst::JoinFailures {
                    dst,
                    earlier: failure,
                    later,
                });
            }
        }
        Some(())
    }

    // ---- the ends of blocks ----

    /// A new block that begins with what is full now, and these.
    fn next(&mut self, and: &[Reg]) -> BlockId {
        self.room = self.room.saturating_sub(1);
        let block = self.b.block();
        let mut full = self.full.clone();
        full.extend(and);
        self.todo.push(Todo {
            block,
            full,
            allowed: self.allowed.clone(),
            last: self.room == 0,
            head: self.head,
        });
        block
    }

    fn end(&mut self, last: bool) {
        if let Some(head) = self.head
            && !last
            && !self.r.one_in(4)
            && self.back(head).is_some()
        {
            return;
        }
        let ended = match self.r.below(12) {
            _ if last || self.room == 0 => None,
            0 | 1 => {
                let cond = self.read(of(TypeId::BOOL));
                let (then, otherwise) = (self.next(&[]), self.next(&[]));
                self.emit(Inst::Branch {
                    cond,
                    then,
                    otherwise,
                });
                Some(())
            }
            2 => {
                let value = self.read(of(TypeId::INT));
                let targets: Vec<_> = (0..self.r.below(4)).map(|_| self.next(&[])).collect();
                let otherwise = self.next(&[]);
                self.emit(Inst::Switch {
                    value,
                    targets: List::of(&targets),
                    otherwise,
                });
                Some(())
            }
            3 => {
                let to = self.next(&[]);
                self.known.push((to, self.full.clone()));
                self.emit(Inst::Jump { to });
                Some(())
            }
            4..=6 => self.walk(),
            7 => {
                let at = self.constant(of(TypeId::INT));
                let end = self.read(of(TypeId::INT));
                let inclusive = self.r.one_in(2);
                let (body, done) = (self.next(&[]), self.next(&[]));
                self.emit(Inst::RangeNext {
                    at,
                    end,
                    inclusive,
                    body,
                    done,
                });
                Some(())
            }
            8 => {
                let known: Vec<_> = self.known.iter().map(|k| k.0).collect();
                let to = self.r.of(&known);
                to.and_then(|to| self.back(to))
            }
            _ => None,
        };
        if ended.is_none() {
            self.leave();
        }
    }

    /// A loop over a list or a map.
    fn walk(&mut self) -> Option<()> {
        let is = |d: &Self, r| matches!(d.kind(r), Some(Kind::List { .. } | Kind::Map { .. }));
        let over = self.find(is)?;
        let kind = self.kind(over)?;
        let at = match kind {
            Kind::List { .. } => {
                let dst = self.new_reg(of(TypeId::INT).into(), Hold::Plain);
                let before = Constant::new(TypeId::INT, ConstValue::Int(-1));
                let value = self.w.known(&before);
                self.emit(Inst::Const { dst, value });
                dst
            }
            _ => {
                let dst = self.empty(RegType::Cursor, Hold::Plain);
                self.emit(Inst::MapStart { dst, map: over });
                dst
            }
        };
        self.room = self.room.saturating_sub(1);
        let head = self.b.block();
        self.known.push((head, self.full.clone()));
        self.emit(Inst::Jump { to: head });
        self.b.start(head);
        let around = self.head.replace(head);
        match kind {
            Kind::List { elem } => {
                let item = self.borrowing(*elem, over);
                let body = self.next(&[item]);
                self.head = around;
                let done = self.next(&[]);
                self.emit(Inst::ListNext {
                    item,
                    list: over,
                    at,
                    body,
                    done,
                });
            }
            Kind::Map { key, value: v } => {
                let key = self.borrowing(*key, over);
                let mut value = self.borrowing(*v, over);
                while value == key {
                    value = self.borrowing(*v, over);
                }
                let body = self.next(&[key, value]);
                self.head = around;
                let done = self.next(&[]);
                self.emit(Inst::MapNext {
                    key,
                    value,
                    map: over,
                    cursor: at,
                    body,
                    done,
                });
            }
            _ => unreachable!("a list or a map"),
        }
        Some(())
    }

    /// Goes back to a block that was begun, some times.
    fn back(&mut self, to: BlockId) -> Option<()> {
        let (_, full) = self.known.iter().find(|k| k.0 == to)?;
        let full = full.clone();
        let missing: Vec<_> = full.difference(&self.full).copied().collect();
        let can = |r: &Reg| match (self.decls[r.index()].ty, self.hold(*r)) {
            (RegType::Failure, _) => true,
            (RegType::Value(_), hold) => !matches!(hold, Hold::Borrowed(Some(_))),
            _ => false,
        };
        if !missing.iter().all(can) {
            return None;
        }
        for dst in missing {
            let decl = self.decls[dst.index()];
            let Some(t) = decl.ty.value() else {
                self.emit(Inst::NoFailure { dst });
                continue;
            };
            let value = self.r.of(&self.w.constants_of(t)).expect("a constant");
            if decl.hold == Hold::Owned {
                let src = self.new_reg(t.into(), Hold::Borrowed(None));
                self.emit(Inst::Const { dst: src, value });
                self.emit(Inst::Retain { dst, src });
            } else {
                self.emit(Inst::Const { dst, value });
            }
        }
        for value in self.full.difference(&full).copied().collect::<Vec<_>>() {
            if self.hold(value) == Hold::Owned {
                self.emit(Inst::Release { value });
            }
        }
        self.check();
        let [left, one, zero] = self.base;
        self.emit(Inst::IntSub {
            dst: left,
            a: left,
            b: one,
        });
        let cond = self.new_reg(of(TypeId::BOOL).into(), Hold::Plain);
        self.emit(Inst::Lt {
            dst: cond,
            a: left,
            b: zero,
        });
        let then = self.next(&[]);
        let end = self.todo.last_mut().expect("the block just made");
        end.last = true;
        self.emit(Inst::Branch {
            cond,
            then,
            otherwise: to,
        });
        Some(())
    }

    /// Returns or fails.
    fn leave(&mut self) {
        let is = |d: &Self, r: Reg| d.decls[r.index()].ty == RegType::Failure;
        match self.r.below(8) {
            0 => {
                let error = self.made(of(TypeId::ERROR));
                self.emit(Inst::Throw { error });
                return;
            }
            1 => {
                let kind = self.r.of(&FaultKind::ALL).expect("a kind");
                let value = self.message();
                let str = of(TypeId::STR);
                let mut message = self.new_reg(str.into(), Hold::Borrowed(None));
                self.emit(Inst::Const {
                    dst: message,
                    value,
                });
                if self.r.one_in(2) {
                    let dst = self.dst(str);
                    self.emit(Inst::Retain { dst, src: message });
                    message = dst;
                }
                self.emit(Inst::Fault { kind, message });
                return;
            }
            2 | 3 => {
                if let Some(failure) = self.find(is) {
                    self.emit(Inst::Rethrow { failure });
                    return;
                }
            }
            _ => {}
        }
        for _ in 0..2 {
            self.plan();
        }
        let results = self.sig.results.clone();
        let values: Vec<_> = results.iter().map(|t| self.take(*t)).collect();
        for value in self.full.clone() {
            if self.hold(value) == Hold::Owned && !values.contains(&value) {
                self.b.push(Inst::Release { value });
                self.full.remove(&value);
            }
        }
        self.b.push(Inst::Return {
            values: List::of(&values),
        });
    }
}

fn or_null(f: &FieldDecl) -> TyRef {
    TyRef {
        ty: f.ty.ty,
        nullable: f.ty.nullable || f.optional,
    }
}
