//! The size of an image, and the time to write and to read one.
//!
//! There is no front end yet, so the program is generated, from a fixed
//! seed: 5,000 functions of 10 lines in 100 files, 60,000 constants and
//! 10,000 types. A line is made of statements in the shapes of the examples
//! (`ryo_ir::lir::examples`) and has 10 instructions, or 20 in the second
//! program; one in five is a site, with a position of its own. What a
//! statement names is drawn from the whole program. The code of a real one
//! names what is near, so an index takes as many bytes here as it can.
//!
//! The sections that belong to other parts of the system (plans, surface,
//! tables, `sql`, assets) are empty: `read` does not look into them, so they
//! cost what it costs to hash and to copy their bytes.
//!
//! Beside what criterion measures, a table is printed for each program: the
//! MiB, the bytes for an instruction, and the median times to write and to
//! read, the latter in its three parts. The hash is part of every read.
//!
//! Run it with `cargo bench -p ryo-ir --bench image`.

use std::hint::black_box;
use std::time::{Duration, Instant};

use criterion::{Criterion, criterion_group, criterion_main};
use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder, ReadTimes, Section};
use ryo_ir::lir::abi::{CallTypes, NativeDecl, NativeParam, ResultShape, SlotType, ValueOf};
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::func::{FuncKind, HandlerKind, Param, Pos, Signature};
use ryo_ir::lir::id::{BlockId, ConstId, FieldId, FuncId, NativeId, Reg, SourceId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::operand::{CheckMode, FieldInit, Step, TextPart};
use ryo_ir::lir::reg::{RegType, Use};
use ryo_ir::lir::ty::{FieldDecl, Kind, TyRef};
use ryo_ir::lir::wire::List;

const FUNCTIONS: usize = 5_000;
const LINES: usize = 10;
const CONSTANTS: usize = 60_000;
const TYPES: usize = 10_000;
const FILES: usize = 100;
/// How many record types the parameters of functions have. A function calls
/// those whose record is its own.
const RECORDS: usize = 500;

/// SplitMix64.
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    fn of<T: Copy>(&mut self, items: &[T]) -> T {
        items[self.below(items.len())]
    }

    fn name(&mut self) -> String {
        format!("{}_{}", self.of(&WORDS), self.of(&WORDS))
    }
}

const WORDS: [&str; 24] = [
    "user", "order", "total", "name", "email", "invoice", "status", "created", "price", "count",
    "address", "city", "product", "stock", "session", "token", "account", "role", "comment",
    "title", "page", "tag", "author", "limit",
];

/// A record type, and where its fields `name`, `count` and `price` are.
#[derive(Clone, Copy)]
struct Record {
    ty: TypeId,
    name: FieldId,
    count: FieldId,
    price: FieldId,
}

/// What the code can name.
struct World {
    list: TypeId,
    counts: TypeId,
    records: Vec<Record>,
    errors: Vec<TypeId>,
    enums: Vec<TypeId>,
    texts: Vec<ConstId>,
    ints: Vec<ConstId>,
    amounts: Vec<ConstId>,
    /// Values of the enums, each with its type.
    cases: Vec<(ConstId, TypeId)>,
    before: ConstId,
    trim: NativeId,
    funcs: Vec<FuncId>,
}

fn add_types(b: &mut ImageBuilder, r: &mut Random, w: &mut World) {
    let str = TyRef::of(TypeId::STR);
    let scalars = [
        TypeId::INT,
        TypeId::STR,
        TypeId::BOOL,
        TypeId::DECIMAL,
        TypeId::TIME,
    ];
    let mut n = w.counts.index() + 1;
    while n < TYPES {
        let name = format!("{}{n}", r.name());
        let kind = match r.below(20) {
            0..8 => {
                let mut fields = vec![
                    FieldDecl::new("name", str),
                    FieldDecl::new("count", TypeId::INT),
                    FieldDecl::new("price", TypeId::DECIMAL),
                ];
                for i in 0..r.below(5) {
                    let ty = TyRef::of(r.of(&scalars));
                    let ty = if r.below(4) == 0 { ty.or_null() } else { ty };
                    let field = FieldDecl::new(format!("{}{i}", r.name()), ty);
                    fields.insert(r.below(fields.len() + 1), field);
                }
                let at = |name: &str| {
                    let i = fields.iter().position(|f| &*f.name == name);
                    FieldId(i.expect("it is one of them") as u32)
                };
                w.records.push(Record {
                    ty: TypeId(n as u32),
                    name: at("name"),
                    count: at("count"),
                    price: at("price"),
                });
                Kind::Record {
                    fields: fields.into(),
                    row_of: None,
                }
            }
            8..12 if !w.records.is_empty() => {
                let of = r.of(&w.records).ty.into();
                if n.is_multiple_of(2) {
                    Kind::List { elem: of }
                } else {
                    let key = str;
                    Kind::Map { key, value: of }
                }
            }
            12..15 => {
                w.errors.push(TypeId(n as u32));
                Kind::Error {
                    status: 400,
                    fields: [FieldDecl::new("what", str)].into(),
                    default_message: "This cannot be done.".into(),
                }
            }
            15..17 if n + 4 < TYPES => {
                // An enum with payloads has a type for each case.
                let parent = b.reserve_type();
                let cases = (0..3).map(|index| {
                    let fields = (0..index).map(|_| FieldDecl::new(r.name(), str)).take(1);
                    let fields = fields.collect();
                    let kind = Kind::Case {
                        parent,
                        index,
                        fields,
                    };
                    b.add_type(r.name(), kind)
                });
                let cases = cases.collect();
                b.define_type(parent, name, Kind::Enum { cases });
                n += 4;
                continue;
            }
            _ => {
                w.enums.push(TypeId(n as u32));
                let cases = 3 + r.below(4);
                let cases = (0..cases).map(|i| format!("{}{i}", r.of(&WORDS)).into());
                Kind::PlainEnum {
                    cases: cases.collect(),
                }
            }
        };
        b.add_type(name, kind);
        n += 1;
    }
}

fn add_constants(b: &mut ImageBuilder, r: &mut Random, w: &mut World) {
    // Equal ones are one, so it takes a few more than there are to be.
    let mut last = 0;
    let mut add = |ty, value| {
        let k = b.add_constant(Constant::new(ty, value));
        last = last.max(k.index());
        (k, last)
    };
    w.before = add(TypeId::INT, ConstValue::Int(-1)).0;
    for i in 1_i64.. {
        let (_, last) = match r.below(20) {
            0..11 => {
                let mut s = r.name();
                (0..r.below(3)).for_each(|_| s = format!("{s} {}", r.of(&WORDS)));
                let k = add(TypeId::STR, ConstValue::Str(format!("{s} {i}").into()));
                w.texts.push(k.0);
                k
            }
            11..15 => {
                let k = add(TypeId::INT, ConstValue::Int(i + (1 << r.below(20))));
                w.ints.push(k.0);
                k
            }
            15..17 => {
                let cents = r.below(1_000_000) as i128;
                let k = add(
                    TypeId::DECIMAL,
                    ConstValue::Decimal(cents * 10_i128.pow(16)),
                );
                w.amounts.push(k.0);
                k
            }
            17 if w.texts.len() > 8 => {
                let items = (0..2 + r.below(6)).map(|_| r.of(&w.texts)).collect();
                add(w.list, ConstValue::List(items))
            }
            _ => {
                let ty = r.of(&w.enums);
                let k = add(ty, ConstValue::Case(r.below(3) as u32));
                w.cases.push((k.0, ty));
                k
            }
        };
        if last + 1 == CONSTANTS {
            break;
        }
    }
}

/// One function while it is written.
struct Writer<'a> {
    f: FuncBuilder,
    w: &'a World,
    r: &'a mut Random,
    index: usize,
    place: Pos,
    insts: usize,
    sites: usize,
    record: Record,
    ints: [Reg; 3],
    amount: Reg,
    texts: [Reg; 2],
    list: Reg,
    value: Reg,
}

impl Writer<'_> {
    fn push(&mut self, inst: Inst<'_>) {
        self.insts += 1;
        if inst.info().is_site() {
            self.sites += 1;
            self.place.at.column += 3 + self.r.below(12) as u32;
        }
        self.f.at(self.place);
        self.f.push(inst);
    }

    /// The variable gets what is in `src`.
    fn assign(&mut self, dst: Reg, src: Reg) {
        self.push(Inst::Release { value: dst });
        self.push(Inst::Move { dst, src });
    }

    fn copy(&mut self, src: Reg) {
        let dst = self.r.of(&self.ints);
        self.push(Inst::Copy { dst, src });
    }

    fn jump(&mut self, to: BlockId) {
        self.push(Inst::Jump { to });
    }

    fn copy_of(&mut self, src: Reg) -> Reg {
        let dst = self.f.owned(TypeId::STR);
        self.push(Inst::Retain { dst, src });
        dst
    }

    fn literal(&mut self) -> Reg {
        let dst = self.f.lasting(TypeId::STR);
        let value = self.r.of(&self.w.texts);
        self.push(Inst::Const { dst, value });
        dst
    }

    fn less(&mut self) -> Reg {
        let dst = self.f.plain(TypeId::BOOL);
        let (a, b) = (self.r.of(&self.ints), self.r.of(&self.ints));
        self.push(Inst::Lt { dst, a, b });
        dst
    }

    fn call(&mut self) -> Reg {
        let new = self.f.owned(TypeId::STR);
        let func = self.index % RECORDS + RECORDS * self.r.below(FUNCTIONS / RECORDS);
        let func = self.w.funcs[func];
        let (text, n) = (self.r.of(&self.texts), self.r.of(&self.ints));
        let args = [text, n, self.list, self.f.param(3), self.value];
        self.push(Inst::Call {
            results: List::of(&[new]),
            func,
            args: List::of(&args.map(Use::read)),
        });
        new
    }

    /// Statements up to so many instructions, one in five a site.
    fn statements(&mut self, end: usize) {
        while self.insts < end {
            let left = end - self.insts;
            if self.sites * 5 < self.insts && left >= 3 {
                self.with_a_site(left);
            } else {
                self.without(left);
            }
        }
    }

    fn with_a_site(&mut self, left: usize) {
        match self.r.below(if left < 6 { 8 } else { 10 }) {
            // n = n + m
            0 => {
                let new = self.f.plain(TypeId::INT);
                let (a, b) = (self.r.of(&self.ints), self.r.of(&self.ints));
                self.push(Inst::IntAdd { dst: new, a, b });
                self.copy(new);
            }
            // amount = amount + value.price
            1 => {
                let price = self.f.plain(TypeId::DECIMAL);
                let new = self.f.plain(TypeId::DECIMAL);
                self.push(Inst::FieldGet {
                    dst: price,
                    object: self.value,
                    field: self.record.price,
                });
                let (dst, a) = (self.amount, self.amount);
                self.push(Inst::DecAdd {
                    dst: new,
                    a,
                    b: price,
                });
                self.push(Inst::Copy { dst, src: new });
            }
            // text = "order {n} of {text}"
            2 | 3 => {
                let new = self.f.owned(TypeId::STR);
                let part = |reg| TextPart::Value { reg, places: None };
                let parts = [
                    TextPart::Const(self.r.of(&self.w.texts)),
                    part(self.r.of(&self.ints)),
                    TextPart::Const(self.r.of(&self.w.texts)),
                    part(self.r.of(&self.texts)),
                ];
                self.push(Inst::TextBuild {
                    dst: new,
                    parts: List::of(&parts),
                });
                let dst = self.r.of(&self.texts);
                self.assign(dst, new);
            }
            // list = list + ["order"]
            4 => {
                let item = self.literal();
                let value = self.copy_of(item);
                let list = self.list;
                self.push(Inst::ListAppend { list, value });
            }
            // value.name = text
            5 => {
                let src = self.r.of(&self.texts);
                let value = self.copy_of(src);
                self.push(Inst::Store {
                    root: self.value,
                    path: List::of(&[Step::Field(self.record.name)]),
                    value,
                });
            }
            // text = trim(text)
            6 => {
                let new = self.f.owned(TypeId::STR);
                let text = self.r.of(&self.texts);
                self.push(Inst::CallNative {
                    results: List::of(&[new]),
                    native: self.w.trim,
                    types: CallTypes::result(TypeId::STR),
                    args: List::of(&[Use::read(text)]),
                });
                let dst = self.r.of(&self.texts);
                self.assign(dst, new);
            }
            // text = f(text, n, list, counts, value)
            7 => {
                let new = self.call();
                let dst = self.r.of(&self.texts);
                self.assign(dst, new);
            }
            // if n < m { throw Bad("order") }
            8 => {
                let cond = self.less();
                let [then, otherwise] = [(); 2].map(|()| self.f.block());
                self.push(Inst::Branch {
                    cond,
                    then,
                    otherwise,
                });
                self.f.start(then);
                let item = self.literal();
                let what = self.copy_of(item);
                let ty = self.r.of(&self.w.errors);
                let error = self.f.owned(ty);
                self.push(Inst::NewObject {
                    dst: error,
                    ty,
                    fields: List::of(&[FieldInit::Value(what)]),
                });
                self.push(Inst::Throw { error });
                self.f.start(otherwise);
            }
            // text = f(…) catch _ => text
            _ => {
                let [entry, join] = [(); 2].map(|()| self.f.block());
                let failure = self.f.owned(RegType::Failure);
                let kind = HandlerKind::Catch { faults: false };
                let h = self.f.handler(kind, entry, failure, None);
                self.f.protect(Some(h));
                let new = self.call();
                self.f.protect(None);
                let dst = self.r.of(&self.texts);
                self.assign(dst, new);
                self.jump(join);
                self.f.start(entry);
                self.push(Inst::Release { value: failure });
                self.jump(join);
                self.f.start(join);
            }
        }
    }

    fn without(&mut self, left: usize) {
        let most = [0, 1, 3, 4, 5, 6, 6, 6, 6, 7][left.min(9)];
        match self.r.below(most) {
            // n = m
            0 => {
                let src = self.r.of(&self.ints);
                self.copy(src);
            }
            // n = value.count
            1 => {
                let new = self.f.plain(TypeId::INT);
                self.push(Inst::FieldGet {
                    dst: new,
                    object: self.value,
                    field: self.record.count,
                });
                self.copy(new);
            }
            // n = 12
            2 => {
                let new = self.f.plain(TypeId::INT);
                let value = self.r.of(&self.w.ints);
                self.push(Inst::Const { dst: new, value });
                self.copy(new);
            }
            // text = text
            3 => {
                let src = self.r.of(&self.texts);
                let new = self.copy_of(src);
                let dst = self.r.of(&self.texts);
                self.assign(dst, new);
            }
            // if n < m { n = m }
            4 => {
                let cond = self.less();
                let [then, otherwise] = [(); 2].map(|()| self.f.block());
                self.push(Inst::Branch {
                    cond,
                    then,
                    otherwise,
                });
                self.f.start(then);
                let src = self.r.of(&self.ints);
                self.copy(src);
                self.jump(otherwise);
                self.f.start(otherwise);
            }
            // if counts[text] == null { n = m }
            5 => {
                let count = self.f.plain(TyRef::of(TypeId::INT).or_null());
                let cond = self.f.plain(TypeId::BOOL);
                let key = self.r.of(&self.texts);
                self.push(Inst::MapGet {
                    dst: count,
                    map: self.f.param(3),
                    key,
                });
                self.push(Inst::IsNull {
                    dst: cond,
                    value: count,
                });
                let [then, otherwise] = [(); 2].map(|()| self.f.block());
                self.push(Inst::Branch {
                    cond,
                    then,
                    otherwise,
                });
                self.f.start(then);
                let src = self.r.of(&self.ints);
                self.copy(src);
                self.jump(otherwise);
                self.f.start(otherwise);
            }
            // match status { a => …, b => …, c => … }
            _ => {
                let (value, ty) = self.r.of(&self.w.cases);
                let subject = self.f.plain(ty);
                let index = self.f.plain(TypeId::INT);
                self.push(Inst::Const {
                    dst: subject,
                    value,
                });
                self.push(Inst::CaseIndex {
                    dst: index,
                    value: subject,
                });
                let arms = [(); 3].map(|()| self.f.block());
                let join = self.f.block();
                self.push(Inst::Switch {
                    value: index,
                    targets: List::of(&arms),
                    otherwise: join,
                });
                for arm in arms {
                    self.f.start(arm);
                    let src = self.r.of(&self.ints);
                    self.copy(src);
                    self.jump(join);
                }
                self.f.start(join);
            }
        }
    }

    /// The whole body: so many instructions on each of its lines. A `for`
    /// goes over four of them.
    fn body(&mut self, size: usize) {
        for i in 0..3 {
            let value = self.r.of(&self.w.ints);
            let dst = self.ints[i];
            self.push(Inst::Const { dst, value });
        }
        let (value, dst) = (self.r.of(&self.w.amounts), self.amount);
        self.push(Inst::Const { dst, value });
        for (dst, src) in [
            (self.texts[0], self.f.param(0)),
            (self.texts[1], self.f.param(0)),
            (self.list, self.f.param(2)),
            (self.value, self.f.param(4)),
        ] {
            self.push(Inst::Retain { dst, src });
        }
        let mut around = None;
        for line in 0..LINES {
            self.place.at.line += u32::from(line > 0);
            self.place.at.column = 4;
            let end = (line + 1) * size;
            match line {
                3 => {
                    let [head, body, done] = [(); 3].map(|()| self.f.block());
                    let held = self.f.owned(self.w.list);
                    let at = self.f.plain(TypeId::INT);
                    let item = self.f.borrowed(TypeId::STR, held);
                    let src = self.f.param(2);
                    self.push(Inst::Retain { dst: held, src });
                    let value = self.w.before;
                    self.push(Inst::Const { dst: at, value });
                    self.jump(head);
                    self.f.start(head);
                    self.push(Inst::ListNext {
                        item,
                        list: held,
                        at,
                        body,
                        done,
                    });
                    self.f.start(body);
                    self.push(Inst::SignalCheck {
                        mode: CheckMode::Deliver,
                    });
                    let dst = self.ints[0];
                    self.push(Inst::Len { dst, value: item });
                    around = Some((head, done, held));
                    self.statements(end);
                }
                6 => {
                    self.statements(end - 2);
                    let (head, done, held) = around.take().expect("the loop");
                    self.jump(head);
                    self.f.start(done);
                    self.push(Inst::Release { value: held });
                }
                9 => {
                    self.statements(end - 4);
                    for value in [self.texts[1], self.list, self.value] {
                        self.push(Inst::Release { value });
                    }
                    self.push(Inst::Return {
                        values: List::of(&[self.texts[0]]),
                    });
                }
                _ => self.statements(end),
            }
        }
        assert_eq!(self.insts, size * LINES);
    }
}

/// A program with so many instructions on a line, and how many of them are
/// sites.
fn program(size: usize) -> (Image, usize) {
    let mut r = Random(2026);
    let mut b = ImageBuilder::new([0; 32]);
    let str = TyRef::of(TypeId::STR);
    let files: Vec<SourceId> = (0..FILES)
        .map(|i| b.add_file(format!("src/{}_{i}.ryo", WORDS[i % WORDS.len()])))
        .collect();
    let int = TyRef::of(TypeId::INT);
    let mut w = World {
        list: b.add_type("[str]", Kind::List { elem: str }),
        counts: b.add_type(
            "{str: int}",
            Kind::Map {
                key: str,
                value: int,
            },
        ),
        records: Vec::new(),
        errors: Vec::new(),
        enums: Vec::new(),
        texts: Vec::new(),
        ints: Vec::new(),
        amounts: Vec::new(),
        cases: Vec::new(),
        before: ConstId(0),
        trim: b.add_native(NativeDecl {
            symbol: "std_text_trim".into(),
            params: [NativeParam::ordinary(ValueOf::fixed(TypeId::STR))].into(),
            result: ResultShape::Value(SlotType::Fixed(str)),
            waits: false,
        }),
        funcs: Vec::new(),
    };
    add_types(&mut b, &mut r, &mut w);
    add_constants(&mut b, &mut r, &mut w);
    let records: Vec<Record> = (0..RECORDS).map(|_| r.of(&w.records)).collect();
    let signature = |i: usize| {
        let params = [str, int, w.list.into(), w.counts.into()].map(Param::borrowed);
        let record = Param::borrowed(records[i % RECORDS].ty);
        Signature::direct([&params[..], &[record]].concat(), [str])
    };
    w.funcs = (0..FUNCTIONS).map(|i| b.declare(signature(i))).collect();
    let mut sites = 0;
    for i in 0..FUNCTIONS {
        let place = Pos::new(files[i * FILES / FUNCTIONS], (i % 50 * 12) as u32, 4);
        let name = format!("{}{i}", r.name());
        let mut f = FuncBuilder::new(&b, name, FuncKind::Function, place, signature(i));
        let record = records[i % RECORDS];
        let mut writer = Writer {
            ints: [(); 3].map(|()| f.plain(TypeId::INT)),
            amount: f.plain(TypeId::DECIMAL),
            texts: [(); 2].map(|()| f.owned(TypeId::STR)),
            list: f.owned(w.list),
            value: f.owned(record.ty),
            f,
            w: &w,
            r: &mut r,
            index: i,
            place,
            insts: 0,
            sites: 0,
            record,
        };
        writer.body(size);
        sites += writer.sites;
        let f = writer.f.finish(&b).unwrap_or_else(|e| panic!("{e}"));
        b.define(w.funcs[i], f);
    }
    let image = b.finish().unwrap_or_else(|e| panic!("{e}"));
    assert_eq!(image.types().len(), TYPES);
    assert_eq!(image.constants().len(), CONSTANTS);
    (image, sites)
}

/// The length of each section, from the head of the file.
fn sections(bytes: &[u8]) -> Vec<(Section, u64)> {
    let entry = |i| {
        let at = 80 + 12 * i;
        let len = bytes[at + 4..at + 12].try_into().expect("eight bytes");
        (Section::ALL[i], u64::from_le_bytes(len))
    };
    (0..Section::ALL.len()).map(entry).collect()
}

fn median(mut times: Vec<Duration>) -> f64 {
    times.sort_unstable();
    times[times.len() / 2].as_secs_f64() * 1e3
}

fn report(size: usize, image: &Image, sites: usize) {
    const TIMES: usize = 31;
    let bytes = image.to_bytes();
    let insts = FUNCTIONS * LINES * size;
    let mib = |n: u64| n as f64 / (1 << 20) as f64;
    println!("\n{} lines, {size} instructions a line", FUNCTIONS * LINES);
    println!("  {insts} instructions, {sites} of them sites");
    println!("  image {:8.2} MiB", mib(bytes.len() as u64));
    for (section, len) in sections(&bytes).into_iter().filter(|(_, len)| *len > 1) {
        println!("    {:<12}{:8.2} MiB", format!("{section:?}"), mib(len));
        if section == Section::Functions {
            let code: usize = image.functions().iter().map(|f| f.code_len()).sum();
            let each = |n: usize| n as f64 / insts as f64;
            println!("      {:.2} bytes an instruction", each(len as usize));
            println!("      {:.2} of them code", each(code));
        }
    }
    let writes = (0..TIMES).map(|_| {
        let start = Instant::now();
        black_box(image.to_bytes());
        start.elapsed()
    });
    println!("  write {:8.2} ms", median(writes.collect()));
    let reads = (0..TIMES).map(|_| {
        let start = Instant::now();
        let (image, times) = Image::read_timed(&bytes).expect("what was written");
        let all = start.elapsed();
        black_box(image);
        (all, times)
    });
    let reads: Vec<(Duration, ReadTimes)> = reads.collect();
    let part = |f: fn(&(Duration, ReadTimes)) -> Duration| median(reads.iter().map(f).collect());
    println!("  read  {:8.2} ms", part(|(all, _)| *all));
    println!("    hash   {:8.2} ms", part(|(_, t)| t.hash));
    println!("    decode {:8.2} ms", part(|(_, t)| t.decode));
    println!("    check  {:8.2} ms", part(|(_, t)| t.check));
}

fn image(c: &mut Criterion) {
    for size in [10, 20] {
        let (image, sites) = program(size);
        let bytes = image.to_bytes();
        assert!(Image::read(&bytes).expect("what was written").to_bytes() == bytes);
        report(size, &image, sites);
        let mut g = c.benchmark_group(format!("image/{size}"));
        g.sample_size(20);
        g.bench_function("write", |b| b.iter(|| image.to_bytes()));
        g.bench_function("read", |b| {
            b.iter_with_large_drop(|| Image::read(&bytes).expect("what was written"));
        });
        g.finish();
    }
}

criterion_group!(benches, image);
criterion_main!(benches);
