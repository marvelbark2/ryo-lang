//! A model of the machine that runs LIR, and the ten examples run on it.
//!
//! The model is as plain as it can be and checks what a fast back end takes
//! on trust. Its registers are words of real frames, at the offsets of
//! [`FrameLayout`]; its objects have counts. What the contract calls empty
//! it fills with junk: a register that was moved or never written, every
//! destination of an instruction that failed, and after a wait every
//! register that the site's map does not name. So a map that lacks a
//! register shows as a wrong result. Before each site it compares the owned
//! registers that are in fact full with the map, and at the end of a run
//! every count must have been given back.
//!
//! It knows the instructions that the examples and the small functions at the
//! end of this file use, and stops at any other.

use std::collections::VecDeque;
use std::fmt::Write as _;

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder};
use ryo_ir::lir::abi::{Entry, FailureClass, FaultKind, SignalKind, Status};
use ryo_ir::lir::budget::{Budget, Pending, Slow};
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::examples::{self, End, Example, Fails, Run, Wait};
use ryo_ir::lir::frame::{CALLER_WORD, FrameLayout, FrameSite, SITE_WORD};
use ryo_ir::lir::func::{FuncKind, Function, HandlerKind, Pos, Signature};
use ryo_ir::lir::id::{BlockId, ConstId, FuncId, Reg, SiteId, SourceId, TypeId};
use ryo_ir::lir::inst::{Inst, Op, Role};
use ryo_ir::lir::operand::{FieldInit, Operand, Step, TextPart};
use ryo_ir::lir::reg::{Hold, RegType};
use ryo_ir::lir::ty::{Kind, Repr, TyRef, TypeTable};
use ryo_ir::lir::wire::List;

/// What stands in a register that is empty.
const JUNK: u64 = 0xDEAD_DEAD_DEAD_DEAD;

type Words = Vec<u64>;

/// What an object holds.
#[derive(Clone, Debug)]
enum Data {
    Str(String),
    List(Vec<Words>),
    /// In the order of the keys.
    Map(Vec<(Words, Words)>),
    /// The fields, or the captures; `None` for an absent one.
    Object(Vec<Option<Words>>),
    /// A function value, whose captures are its fields.
    Function(FuncId, Vec<Option<Words>>),
    Failure(Failed),
}

/// A failure on its way.
#[derive(Clone, Debug)]
struct Failed {
    what: What,
    at: Pos,
    /// The calls that it unwound, for the log.
    calls: Vec<(FuncId, SiteId)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum What {
    /// The word of the error.
    Error(u64),
    Fault(FaultKind),
    Signal(SignalKind),
}

impl What {
    fn class(self) -> FailureClass {
        match self {
            What::Error(_) => FailureClass::Error,
            What::Fault(_) => FailureClass::Fault,
            What::Signal(_) => FailureClass::Signal,
        }
    }
}

#[derive(Clone, Debug)]
struct Cell {
    /// `None` for a frozen object.
    count: Option<u32>,
    /// `Error` for a failure, which has no type of the language.
    ty: TypeId,
    data: Data,
}

/// A frame, and beside it what a real one does not have: which registers
/// are full.
#[derive(Clone, Debug)]
struct Frame {
    words: Words,
    full: Vec<bool>,
}

/// What the runtime decides, and what goes wrong in a run.
#[derive(Clone, Copy)]
struct Ways {
    /// A full budget.
    steps_in_full: u32,
    /// Whether `parallel` waits for its branches.
    parallel_waits: bool,
    /// The step at which a signal is raised.
    signal_at: Option<u64>,
    /// The number of the site, of all that are executed, that fails with a
    /// fault, whatever it would do.
    fault_at: Option<u64>,
    /// How many entries a map can have.
    entries: usize,
}

const PLAIN: Ways = Ways {
    steps_in_full: 1000,
    parallel_waits: false,
    signal_at: None,
    fault_at: None,
    entries: usize::MAX,
};

/// How a `parallel` ended whose function waits for it.
type Joined = Result<Vec<(Reg, Words)>, u64>;

/// What the task has beside its frames.
struct Task {
    ways: Ways,
    /// The sites executed.
    sites: u64,
    /// A signal that was raised and not delivered.
    signal: bool,
    joined: Option<Joined>,
    /// The frame and block that the trace named last.
    shown: Option<(u64, BlockId)>,
    budget: Budget,
    steps: u64,
    /// The waits that the run says there are, and those that came.
    expected: VecDeque<Wait>,
    waits: Vec<Wait>,
    /// Of the wait that is on: the innermost frame.
    waiting: u64,
    /// Whether it was a check that yielded.
    yielded: bool,
    logged: Vec<Failed>,
    /// The failure that a status `Failed` stands for.
    channel: Option<u64>,
    /// The caller of the frame that was given up last.
    caller_of_failed: u64,
    marks: Vec<u64>,
    next_mark: u64,
    /// The mark that a `release_savepoint` or a `rollback` under way ends.
    /// The runtime keeps it during a wait: the code does not read it again.
    ending: Option<u64>,
    /// How many objects were copied because others held them too.
    copies: u32,
}

/// The fault for a place outside a list or `bytes`.
fn outside(proved: bool) -> FaultKind {
    if proved {
        FaultKind::Internal
    } else {
        FaultKind::Index
    }
}

/// How an instruction went.
enum Went {
    On,
    To(BlockId),
    Returned,
    Failed,
    Waits,
}

struct Machine<'a> {
    image: &'a Image,
    layouts: Vec<FrameLayout>,
    cells: Vec<Option<Cell>>,
    constants: Vec<Words>,
    frames: Vec<Option<Frame>>,
    task: Task,
    /// The steps through the run, if they are wanted.
    trace: Option<String>,
}

fn decimal(w: &[u64]) -> i128 {
    (u128::from(w[1]) << 64 | u128::from(w[0])) as i128
}

fn decimal_words(n: i128) -> Words {
    vec![n as u128 as u64, (n as u128 >> 64) as u64]
}

const ONE: i128 = 10i128.pow(18);

fn decimal_text(n: i128, places: Option<u8>) -> String {
    let sign = if n < 0 { "-" } else { "" };
    let (whole, part) = (
        n.unsigned_abs() / ONE as u128,
        n.unsigned_abs() % ONE as u128,
    );
    let part = format!("{part:018}");
    match places {
        // No example has one to round.
        Some(p) => {
            let (kept, rest) = part.split_at(usize::from(p));
            assert!(rest.bytes().all(|b| b == b'0'));
            format!("{sign}{whole}.{kept}")
        }
        None => {
            let part = part.trim_end_matches('0');
            let point = if part.is_empty() { "" } else { "." };
            format!("{sign}{whole}{point}{part}")
        }
    }
}

impl<'a> Machine<'a> {
    fn new(image: &'a Image, ways: Ways) -> Machine<'a> {
        let layouts = image
            .functions()
            .iter()
            .map(|f| FrameLayout::of(image.types(), f.signature(), f.regs()).expect("a frame"));
        let mut m = Machine {
            image,
            layouts: layouts.collect(),
            cells: Vec::new(),
            constants: Vec::new(),
            frames: Vec::new(),
            task: Task {
                ways,
                sites: 0,
                signal: false,
                joined: None,
                shown: None,
                budget: Budget::full(ways.steps_in_full),
                steps: 0,
                expected: VecDeque::new(),
                waits: Vec::new(),
                waiting: 0,
                yielded: false,
                logged: Vec::new(),
                channel: None,
                caller_of_failed: 0,
                marks: Vec::new(),
                next_mark: 0,
                ending: None,
                copies: 0,
            },
            trace: None,
        };
        for c in image.constants() {
            let words = m.freeze(c.ty, &c.value);
            m.constants.push(words);
        }
        m
    }

    fn types(&self) -> &'a TypeTable {
        self.image.types()
    }

    // ---- objects ----

    fn new_cell(&mut self, count: Option<u32>, ty: TypeId, data: Data) -> u64 {
        self.cells.push(Some(Cell { count, ty, data }));
        self.cells.len() as u64
    }

    fn alloc(&mut self, ty: TypeId, data: Data) -> u64 {
        self.new_cell(Some(1), ty, data)
    }

    fn cell(&self, w: u64) -> &Cell {
        assert!(w != 0, "null is no object");
        let cell = self.cells.get(w as usize - 1);
        cell.expect("a reference").as_ref().expect("a live object")
    }

    fn cell_mut(&mut self, w: u64) -> &mut Cell {
        self.cells[w as usize - 1].as_mut().expect("a live object")
    }

    /// The value of a constant, frozen: this is the load's work.
    fn freeze(&mut self, ty: TyRef, value: &ConstValue) -> Words {
        let of = |m: &Machine<'_>, k: &ryo_ir::lir::id::ConstId| m.constants[k.index()].clone();
        let frozen = |m: &mut Machine<'_>, data| vec![m.new_cell(None, ty.ty, data)];
        let mut words = match value {
            ConstValue::Null => {
                return vec![0; self.types().slot(ty).unwrap().words() as usize];
            }
            ConstValue::Bool(b) => vec![u64::from(*b)],
            ConstValue::Int(n) | ConstValue::Duration(n) => vec![*n as u64],
            ConstValue::Decimal(n) => decimal_words(*n),
            ConstValue::Str(s) => return frozen(self, Data::Str(s.to_string())),
            ConstValue::List(items) => {
                let items = items.iter().map(|k| of(self, k)).collect();
                return frozen(self, Data::List(items));
            }
            ConstValue::Map(entries) => {
                let entries = entries.iter().map(|(k, v)| (of(self, k), of(self, v)));
                let mut entries: Vec<_> = entries.collect();
                entries.sort_by_key(|(k, _)| self.key(k));
                return frozen(self, Data::Map(entries));
            }
            ConstValue::Object(fields) => {
                let fields = fields.iter().map(|k| k.as_ref().map(|k| of(self, k)));
                let fields = fields.collect();
                return frozen(self, Data::Object(fields));
            }
            ConstValue::Function(f) => {
                return frozen(self, Data::Function(*f, Vec::new()));
            }
            other => panic!("no example has a constant like {other:?}"),
        };
        if ty.nullable {
            words.push(1);
        }
        words
    }

    /// The text of a key, by which a map is ordered.
    fn key(&self, w: &[u64]) -> String {
        self.str(w).to_owned()
    }

    fn str(&self, w: &[u64]) -> &str {
        match &self.cell(w[0]).data {
            Data::Str(s) => s,
            other => panic!("a `str` and not {other:?}"),
        }
    }

    fn is_reference(&self, t: TyRef) -> bool {
        matches!(self.types().repr(t.ty), Some(Repr::Ref))
    }

    fn retain(&mut self, w: u64) {
        if w != 0
            && let Some(n) = &mut self.cell_mut(w).count
        {
            *n += 1;
        }
    }

    /// Gives a count back; the last one frees the object and what it holds.
    fn release(&mut self, w: u64) {
        if w == 0 {
            return;
        }
        match &mut self.cell_mut(w).count {
            None => return,
            Some(1) => {}
            Some(n) => {
                *n -= 1;
                return;
            }
        }
        for part in self.parts(w) {
            self.release(part);
        }
        self.cells[w as usize - 1] = None;
    }

    /// The references that an object holds.
    fn parts(&self, w: u64) -> Vec<u64> {
        let cell = self.cell(w);
        let of = |t: TyRef, w: &Words| self.is_reference(t).then(|| w[0]);
        let of_fields = |fields: &[Option<Words>]| -> Vec<u64> {
            let types = self.types().fields(cell.ty).iter().map(|f| f.ty);
            let held = types.zip(fields);
            held.filter_map(|(t, w)| of(t, w.as_ref()?)).collect()
        };
        match (&cell.data, self.types().kind(cell.ty)) {
            (Data::Str(_), _) => Vec::new(),
            (Data::List(items), Some(Kind::List { elem })) => {
                items.iter().filter_map(|w| of(*elem, w)).collect()
            }
            (Data::Map(entries), Some(Kind::Map { key, value })) => {
                let each = entries.iter();
                each.flat_map(|(k, v)| [of(*key, k), of(*value, v)])
                    .flatten()
                    .collect()
            }
            (Data::Object(fields) | Data::Function(_, fields), _) => of_fields(fields),
            (Data::Failure(f), _) => match f.what {
                What::Error(e) => vec![e],
                What::Fault(_) | What::Signal(_) => Vec::new(),
            },
            (data, kind) => panic!("{data:?} is no {kind:?}"),
        }
    }

    /// An object that holds the same and that only the caller has: this one,
    /// if so. It takes a count and gives one.
    fn unshared(&mut self, w: u64) -> u64 {
        if self.cell(w).count == Some(1) {
            return w;
        }
        for part in self.parts(w) {
            self.retain(part);
        }
        let Cell { ty, data, .. } = self.cell(w).clone();
        let copy = self.alloc(ty, data);
        self.task.copies += 1;
        self.release(w);
        copy
    }

    /// The value as text: what the trace shows, and equal for equal values
    /// of one type.
    fn show(&self, t: TyRef, w: &[u64]) -> String {
        let Some(slot) = self.types().slot(t) else {
            return "?".into();
        };
        assert_eq!(w.len(), slot.words() as usize);
        let null = match slot.repr {
            Repr::Ref => w[0] == 0,
            Repr::Scalar(_) => t.nullable && w[w.len() - 1] == 0,
        };
        if null {
            assert!(t.nullable && w.iter().all(|w| *w == 0));
            return "null".into();
        }
        match (self.types().kind(t.ty).unwrap(), slot.repr) {
            (Kind::Bool, _) => (w[0] == 1).to_string(),
            (Kind::Decimal, _) => decimal_text(decimal(w), None),
            (_, Repr::Scalar(_)) => (w[0] as i64).to_string(),
            (_, Repr::Ref) => self.show_object(w[0]),
        }
    }

    fn show_object(&self, w: u64) -> String {
        let cell = self.cell(w);
        let types = self.types();
        let name = &types.get(cell.ty).unwrap().name;
        let fields = |values: &[Option<Words>]| {
            let fields = types.fields(cell.ty).iter().zip(values);
            let fields: Vec<_> = fields
                .filter_map(|(f, w)| Some(format!("{}: {}", f.name, self.show(f.ty, w.as_ref()?))))
                .collect();
            fields.join(", ")
        };
        match (&cell.data, types.kind(cell.ty)) {
            (Data::Str(s), _) => format!("{s:?}"),
            (Data::List(items), Some(Kind::List { elem })) => {
                let items: Vec<_> = items.iter().map(|w| self.show(*elem, w)).collect();
                format!("[{}]", items.join(", "))
            }
            (Data::Map(entries), Some(Kind::Map { key, value })) => {
                let entries = entries.iter();
                let entries: Vec<_> = entries
                    .map(|(k, v)| format!("{}: {}", self.show(*key, k), self.show(*value, v)))
                    .collect();
                format!("{{{}}}", entries.join(", "))
            }
            (Data::Object(values), _) => format!("{name}({})", fields(values)),
            (Data::Function(f, values), _) => format!("{f} with ({})", fields(values)),
            (Data::Failure(f), _) => match f.what {
                What::Error(e) => self.show_object(e),
                What::Fault(k) => format!("the fault {}", k.name()),
                What::Signal(k) => format!("the signal {k:?}"),
            },
            (data, kind) => panic!("{data:?} is no {kind:?}"),
        }
    }

    // ---- frames ----

    fn frame(&self, frame: u64) -> &Frame {
        self.frames[frame as usize - 1].as_ref().expect("a frame")
    }

    fn frame_mut(&mut self, frame: u64) -> &mut Frame {
        self.frames[frame as usize - 1].as_mut().expect("a frame")
    }

    fn func_of(&self, frame: u64) -> FuncId {
        FrameSite::from_word(self.frame(frame).words[SITE_WORD as usize]).func
    }

    fn function(&self, frame: u64) -> &'a Function {
        self.image.function(self.func_of(frame)).unwrap()
    }

    /// Makes the frame of a call. The caller does so, and copies the
    /// arguments: it needs no more than the signature.
    fn call_frame(&mut self, caller: u64, func: FuncId, args: &[Words]) -> u64 {
        let f = self.image.function(func).unwrap();
        let params = f.signature().params.len();
        assert_eq!(args.len(), params);
        let known = FrameLayout::of(self.types(), f.signature(), &f.regs()[..params]).unwrap();
        let mut frame = Frame {
            words: vec![JUNK; self.layouts[func.index()].words() as usize],
            full: vec![false; f.regs().len()],
        };
        frame.words[CALLER_WORD as usize] = caller;
        let site = SiteId(0);
        frame.words[SITE_WORD as usize] = FrameSite { func, site }.word();
        for (i, arg) in args.iter().enumerate() {
            let at = known.reg(Reg(i as u32)).unwrap() as usize;
            frame.words[at..at + arg.len()].copy_from_slice(arg);
            frame.full[i] = true;
        }
        self.frames.push(Some(frame));
        self.frames.len() as u64
    }

    fn place(&self, frame: u64, r: Reg) -> std::ops::Range<usize> {
        let layout = &self.layouts[self.func_of(frame).index()];
        let at = layout.reg(r).expect("a register") as usize;
        let ty = self.function(frame).reg(r).unwrap().ty;
        let words = match ty {
            RegType::Value(t) => self.types().slot(t).unwrap().words(),
            RegType::Failure | RegType::Mark | RegType::Reader(_) => 1,
            RegType::Cursor => 2,
        };
        at..at + words as usize
    }

    fn get(&self, frame: u64, r: Reg) -> Words {
        let at = self.place(frame, r);
        self.frame(frame).words[at].to_vec()
    }

    fn set(&mut self, frame: u64, r: Reg, words: &[u64]) {
        let at = self.place(frame, r);
        assert_eq!(at.len(), words.len());
        let decl = self.function(frame).reg(r).unwrap();
        let f = self.frame_mut(frame);
        assert!(
            decl.hold != Hold::Owned || !f.full[r.index()],
            "{r} is full"
        );
        f.words[at].copy_from_slice(words);
        f.full[r.index()] = true;
        if self.trace.is_some() {
            let text = match decl.ty {
                RegType::Value(t) => self.show(t, words),
                RegType::Failure => self.show_object(words[0]),
                RegType::Mark | RegType::Cursor | RegType::Reader(_) => format!("{words:?}"),
            };
            self.note(&format!("{r} = {text}"));
        }
    }

    fn empty(&mut self, frame: u64, r: Reg) {
        let at = self.place(frame, r);
        let f = self.frame_mut(frame);
        f.words[at].fill(JUNK);
        f.full[r.index()] = false;
    }

    /// The owned registers that are full.
    fn owned(&self, frame: u64) -> Vec<Reg> {
        let regs = self
            .function(frame)
            .regs()
            .iter()
            .zip(&self.frame(frame).full);
        let owned = regs
            .enumerate()
            .filter(|(_, (d, full))| **full && d.hold == Hold::Owned);
        owned.map(|(i, _)| Reg(i as u32)).collect()
    }

    /// The caller takes the results out of the frame and gives it back.
    fn results(&mut self, callee: u64) -> Vec<Words> {
        let func = self.func_of(callee);
        let sig = self.image.function(func).unwrap().signature();
        assert_eq!(self.owned(callee), [], "a return leaves nothing owned");
        let results = sig.results.iter().enumerate().map(|(i, t)| {
            let at = self.layouts[func.index()].result(i).unwrap() as usize;
            let words = self.types().slot(*t).unwrap().words() as usize;
            self.frame(callee).words[at..at + words].to_vec()
        });
        let results = results.collect();
        self.frames[callee as usize - 1] = None;
        results
    }

    // ---- failures ----

    fn raise(&mut self, what: What, at: Pos) -> Went {
        let failed = Failed {
            what,
            at,
            calls: Vec::new(),
        };
        let w = self.alloc(TypeId::ERROR, Data::Failure(failed));
        assert!(self.task.channel.replace(w).is_none());
        Went::Failed
    }

    fn failure(&self, w: u64) -> &Failed {
        match &self.cell(w).data {
            Data::Failure(f) => f,
            other => panic!("a failure and not {other:?}"),
        }
    }

    /// A site has failed, with the failure in the channel: goes to the
    /// handler, by the tables alone, or gives the frame up.
    fn unwind(&mut self, frame: u64, s: SiteId) -> Option<BlockId> {
        let f = self.function(frame);
        let func = self.func_of(frame);
        let w = self.task.channel.expect("a failure in the channel");
        let class = self.failure(w).what.class();
        assert_eq!(self.owned(frame), f.owned().to_vec(s.index()));
        let handler = f.handler_for(s, class);
        let kept = handler.map_or(Vec::new(), |h| f.kept().to_vec(h.index()));
        for r in f.owned().to_vec(s.index()) {
            if !kept.contains(&r) {
                let held = self.get(frame, r);
                self.release(held[0]);
                self.empty(frame, r);
            }
        }
        match handler {
            Some(h) => {
                self.task.channel = None;
                let handler = f.handlers()[h.index()];
                self.note(&format!("to {h}"));
                self.set(frame, handler.failure, &[w]);
                Some(handler.entry)
            }
            None => {
                self.note(&format!("{} fails", f.name()));
                let Data::Failure(failed) = &mut self.cell_mut(w).data else {
                    panic!("a failure");
                };
                failed.calls.push((func, s));
                let gone = self.frames[frame as usize - 1].take().unwrap();
                self.task.caller_of_failed = gone.words[CALLER_WORD as usize];
                None
            }
        }
    }

    // ---- running ----

    fn note(&mut self, text: &str) {
        if let Some(t) = &mut self.trace {
            let line = t.lines().last().map_or(0, |l| l.chars().count());
            if t.ends_with('\u{1}') {
                t.pop();
                let _ = write!(t, "{:1$}  {text}", "", 52usize.saturating_sub(line - 1));
                t.push('\u{2}');
            } else if t.ends_with('\u{2}') {
                t.pop();
                let _ = write!(t, ", {text}");
                t.push('\u{2}');
            } else {
                let _ = writeln!(t, "{:52}  {text}", "");
            }
        }
    }

    fn note_inst(&mut self, frame: u64, at: u32, inst: &Inst<'_>) {
        let (func, f) = (self.func_of(frame), self.function(frame));
        let Some(t) = &mut self.trace else {
            return;
        };
        while t.ends_with(['\u{1}', '\u{2}']) {
            t.pop();
            t.push('\n');
        }
        // The place is written where it changes.
        let starts = (0..f.blocks()).map(BlockId);
        let mut starts = starts.rev();
        let place = starts.find(|b| f.code(*b).next().unwrap().at <= at);
        let place = (frame, place.unwrap());
        let label = if self.task.shown.replace(place) == Some(place) {
            String::new()
        } else {
            format!("{func} {}", place.1)
        };
        let _ = write!(t, "{label:<8}{inst}\u{1}");
    }

    /// Runs a function from an entry until it returns, in one of three ways.
    fn enter(&mut self, frame: u64, entry: Entry) -> Status {
        assert_eq!(Entry::from_word(entry.word()), Some(entry));
        let f = self.function(frame);
        let start = |b: BlockId| f.code(b).next().unwrap().at;
        let mut at = match entry {
            Entry::Start => start(BlockId(0)),
            Entry::Done(s) => f.instr(f.site(s).unwrap().at).unwrap().next,
            Entry::Failed(s) => match self.unwind(frame, s) {
                Some(b) => start(b),
                None => return Status::Failed,
            },
        };
        loop {
            let i = f.instr(at).unwrap();
            self.note_inst(frame, at, &i.inst);
            // What it reads is there; what it moves is gone, however it ends.
            let mut moved: Vec<Reg> = Vec::new();
            i.inst.for_each_reg(|r, role, _| {
                let reads = !matches!(role, Role::Write | Role::WriteOnFirst);
                assert!(!reads || self.frame(frame).full[r.index()], "{r} is empty");
                let owned = f.reg(r).unwrap().hold == Hold::Owned;
                if role == Role::Move || role == Role::Take && owned {
                    moved.push(r);
                }
            });
            let before = self.frame(frame).clone();
            for r in &moved {
                self.empty(frame, *r);
            }
            if let Some(s) = i.site {
                assert_eq!(
                    self.owned(frame),
                    f.owned().to_vec(s.index()),
                    "{} {s}",
                    f.name()
                );
                let word = FrameSite {
                    func: self.func_of(frame),
                    site: s,
                };
                self.frame_mut(frame).words[SITE_WORD as usize] = word.word();
            }
            // It reads its operands as they were.
            let read = |r: Reg| before.words[self.place(frame, r)].to_vec();
            let regs: Vec<Words> = (0..f.regs().len()).map(|r| read(Reg(r as u32))).collect();
            self.task.sites += u64::from(i.site.is_some());
            let faults = |_: &SiteId| self.task.ways.fault_at == Some(self.task.sites);
            let went = if let Some(s) = i.site.filter(faults) {
                // What it moved is its own to give back.
                for r in moved {
                    self.release(regs[r.index()][0]);
                }
                let at = f.site(s).unwrap().pos;
                self.raise(What::Fault(FaultKind::Internal), at)
            } else {
                self.step(frame, f, i.site, &i.inst, &regs)
            };
            match went {
                Went::On => at = i.next,
                Went::To(b) => {
                    // So that the trace names it again.
                    self.task.shown = None;
                    at = start(b);
                }
                Went::Returned => return Status::Done,
                Went::Waits => {
                    assert!(f.signature().suspending);
                    return Status::Waiting;
                }
                Went::Failed => {
                    i.inst.for_each_written(|r, _, _| self.empty(frame, r));
                    match self.unwind(frame, i.site.expect("only a site fails")) {
                        Some(b) => at = start(b),
                        None => return Status::Failed,
                    }
                }
            }
        }
    }

    /// Whether the run says that this site waits now.
    fn waits_here(&self, frame: u64, s: SiteId) -> bool {
        let next = self.task.expected.front();
        next.is_some_and(|w| (w.func, w.site, w.steps) == (self.func_of(frame), s, self.task.steps))
    }

    fn wait(&mut self, frame: u64, yielded: bool) -> Went {
        self.note(if yielded { "yields" } else { "waits" });
        self.task.waiting = frame;
        self.task.yielded = yielded;
        Went::Waits
    }

    /// Calls a function in the direct or the suspending form: both are the
    /// same until it returns that it would wait.
    fn call(&mut self, frame: u64, func: FuncId, args: &[Words], dst: &[Reg]) -> Went {
        let callee = self.call_frame(frame, func, args);
        match self.enter(callee, Entry::Start) {
            Status::Done => {
                let results = self.results(callee);
                self.note("back");
                for (r, w) in dst.iter().zip(results) {
                    self.set(frame, *r, &w);
                }
                Went::On
            }
            Status::Failed => Went::Failed,
            Status::Waiting => Went::Waits,
        }
    }

    /// Runs a chain of frames to its end, waits and all.
    fn drive(&mut self, first: u64, mut status: Status) -> Result<Vec<Words>, u64> {
        let mut frame = first;
        loop {
            // The end of a frame is the end of its caller's site.
            match status {
                Status::Waiting => {
                    let innermost = self.task.waiting;
                    let entry = self.wake(innermost);
                    frame = innermost;
                    status = self.enter(frame, entry);
                }
                Status::Done => {
                    let caller = self.frame(frame).words[CALLER_WORD as usize];
                    let results = self.results(frame);
                    if caller == 0 {
                        return Ok(results);
                    }
                    let site = FrameSite::from_word(self.frame(caller).words[SITE_WORD as usize]);
                    let s = self.function(caller).site(site.site).unwrap();
                    let i = self.function(caller).instr(s.at).unwrap();
                    let mut results = results.into_iter();
                    i.inst.for_each_written(|r, _, _| {
                        self.set(caller, r, &results.next().unwrap());
                    });
                    frame = caller;
                    status = self.enter(frame, Entry::Done(site.site));
                }
                Status::Failed => {
                    let caller = self.task.caller_of_failed;
                    if caller == 0 {
                        return Err(self.task.channel.take().unwrap());
                    }
                    let site = FrameSite::from_word(self.frame(caller).words[SITE_WORD as usize]);
                    frame = caller;
                    status = self.enter(frame, Entry::Failed(site.site));
                }
            }
        }
    }

    /// The wait is over: notes it, throws away what no map names, writes the
    /// destinations or the signal, and says how the function goes on.
    fn wake(&mut self, frame: u64) -> Entry {
        let site = FrameSite::from_word(self.frame(frame).words[SITE_WORD as usize]).site;
        let mut signal = None;
        if !self.task.yielded {
            let expected = self.task.expected.pop_front().expect("a wait less");
            let f = self.function(frame);
            let map = f.site(site).unwrap().wait.expect("a map of what is read");
            signal = expected.signal;
            self.task.waits.push(Wait {
                func: self.func_of(frame),
                site,
                live: f.live().to_vec(map as usize),
                steps: self.task.steps,
                signal,
            });
        }
        // The whole chain is in its frames now, and in nothing else.
        let mut next = frame;
        while next != 0 {
            let site = FrameSite::from_word(self.frame(next).words[SITE_WORD as usize]).site;
            let f = self.function(next);
            let map = f.site(site).unwrap().wait.expect("a map of what is read");
            let mut held = f.live().to_vec(map as usize);
            held.extend(f.owned().to_vec(site.index()));
            for r in (0..f.regs().len()).map(|r| Reg(r as u32)) {
                if !held.contains(&r) {
                    self.empty(next, r);
                }
            }
            next = self.frame(next).words[CALLER_WORD as usize];
        }
        self.task.budget = Budget::after_wait(self.task.ways.steps_in_full, self.pending());
        match self.task.joined.take() {
            Some(Ok(results)) => {
                for (r, words) in results {
                    self.set(frame, r, &words);
                }
            }
            Some(Err(e)) => {
                self.task.channel = Some(e);
                return Entry::Failed(site);
            }
            None => {}
        }
        if let Some(kind) = signal {
            let at = self.function(frame).site(site).unwrap().pos;
            self.raise(What::Signal(kind), at);
            return Entry::Failed(site);
        }
        let s = self.function(frame).site(site).unwrap();
        if let Inst::Savepoint { dst } = self.function(frame).instr(s.at).unwrap().inst {
            let mark = self.mark();
            self.set(frame, dst, &[mark]);
        }
        self.finish_effect(frame, site);
        Entry::Done(site)
    }

    fn pending(&self) -> Pending {
        if self.task.signal {
            Pending::Due
        } else {
            Pending::None
        }
    }

    fn mark(&mut self) -> u64 {
        self.task.next_mark += 1;
        self.task.marks.push(self.task.next_mark);
        self.task.next_mark
    }

    /// Ends a savepoint, once its instruction has not waited or has.
    fn finish_effect(&mut self, frame: u64, site: SiteId) {
        let f = self.function(frame);
        let inst = f.instr(f.site(site).unwrap().at).unwrap().inst;
        let newest = match inst {
            Inst::ReleaseSavepoint { .. } => true,
            // A fault that an inner `catch` let pass has left its mark.
            Inst::Rollback { .. } => false,
            _ => return,
        };
        let mark = self.task.ending.take().expect("a mark that ends");
        let marks = &mut self.task.marks;
        let at = marks.iter().position(|m| *m == mark);
        let at = at.expect("a savepoint that has not ended");
        assert!(!newest || at + 1 == marks.len());
        marks.truncate(at);
    }

    /// One instruction. `w` is what the registers held before it.
    fn step(
        &mut self,
        frame: u64,
        f: &'a Function,
        site: Option<SiteId>,
        inst: &Inst<'_>,
        w: &[Words],
    ) -> Went {
        let ty = |r: Reg| match f.reg(r).unwrap().ty {
            RegType::Value(t) => t,
            other => panic!("a value and not {other:?}"),
        };
        let v = |r: Reg| &w[r.index()];
        let int = |r: Reg| v(r)[0] as i64;
        let at = || f.site(site.unwrap()).unwrap().pos;
        let fault = |m: &mut Self, kind| {
            // The table says which ones an instruction raises itself.
            let info = inst.info();
            let is_stated = info.calls || info.op == Op::Fault || info.faults.contains(&kind);
            assert!(is_stated, "{inst} does not end with {kind:?}");
            m.raise(What::Fault(kind), at())
        };
        let choose = |yes: bool, a: BlockId, b: BlockId| Went::To(if yes { a } else { b });
        macro_rules! int_op {
            ($dst:expr, $value:expr, $kind:ident) => {
                match $value {
                    Some(n) => self.set(frame, $dst, &[n as u64]),
                    None => return fault(self, FaultKind::$kind),
                }
            };
        }
        match *inst {
            Inst::Const { dst, value } => {
                let words = self.constants[value.index()].clone();
                self.set(frame, dst, &words);
            }
            Inst::Copy { dst, src } | Inst::Move { dst, src } => self.set(frame, dst, v(src)),
            Inst::Retain { dst, src } => {
                self.retain(v(src)[0]);
                self.set(frame, dst, v(src));
            }
            Inst::Release { value } => self.release(v(value)[0]),
            Inst::IntAdd { dst, a, b } => int_op!(dst, int(a).checked_add(int(b)), Overflow),
            Inst::IntSub { dst, a, b } => int_op!(dst, int(a).checked_sub(int(b)), Overflow),
            Inst::IntRem { dst, a, b } => {
                let rem = (int(b) != 0).then(|| int(a).wrapping_rem(int(b)));
                int_op!(dst, rem, DivisionByZero);
            }
            Inst::IntNeg { dst, a } => int_op!(dst, int(a).checked_neg(), Overflow),
            Inst::IntDiv { dst, a, b } => {
                if int(b) == 0 {
                    return fault(self, FaultKind::DivisionByZero);
                }
                let n = i128::from(int(a)) * ONE;
                assert_eq!(n % i128::from(int(b)), 0, "no example rounds");
                self.set(frame, dst, &decimal_words(n / i128::from(int(b))));
            }
            Inst::DecToInt { dst, a } => {
                assert_eq!(decimal(v(a)) % ONE, 0, "no example rounds");
                self.set(frame, dst, &[(decimal(v(a)) / ONE) as i64 as u64]);
            }
            Inst::IntToDec { dst, a } => {
                self.set(frame, dst, &decimal_words(i128::from(int(a)) * ONE));
            }
            Inst::DecAdd { dst, a, b } => {
                self.set(frame, dst, &decimal_words(decimal(v(a)) + decimal(v(b))));
            }
            Inst::DecMul { dst, a, b } => {
                let product = decimal(v(a)) * decimal(v(b));
                assert_eq!(product % ONE, 0, "no example rounds");
                self.set(frame, dst, &decimal_words(product / ONE));
            }
            Inst::Lt { dst, a, b } | Inst::Le { dst, a, b } => {
                let order = match ty(a).ty {
                    TypeId::INT => int(a).cmp(&int(b)),
                    TypeId::DECIMAL => decimal(v(a)).cmp(&decimal(v(b))),
                    other => panic!("no example orders {other}"),
                };
                let or_equal = matches!(inst, Inst::Le { .. });
                let yes = order.is_lt() || or_equal && order.is_eq();
                self.set(frame, dst, &[u64::from(yes)]);
            }
            Inst::Eq { dst, a, b } => {
                let same = self.show(ty(a), v(a)) == self.show(ty(b), v(b));
                self.set(frame, dst, &[u64::from(same)]);
            }
            Inst::ListContains { dst, list, value } => {
                let wanted = self.show(ty(value), v(value));
                let has = self
                    .items(v(list))
                    .iter()
                    .any(|w| self.show(ty(value), w) == wanted);
                self.set(frame, dst, &[u64::from(has)]);
            }
            Inst::Parse { dst, text } => {
                let words = match self.str(v(text)).parse::<i64>() {
                    Ok(n) => [n as u64, 1],
                    Err(_) => [0, 0],
                };
                self.set(frame, dst, &words);
            }
            Inst::ToNullable { dst, src } => {
                let mut words = v(src.reg).clone();
                if !self.is_reference(ty(dst)) {
                    words.push(1);
                }
                self.set(frame, dst, &words);
            }
            Inst::FromNullable { dst, src } => {
                let mut words = v(src.reg).clone();
                if !self.is_reference(ty(dst)) {
                    assert_eq!(words.pop(), Some(1));
                }
                self.set(frame, dst, &words);
            }
            Inst::IsNull { dst, value } => {
                let null = self.show(ty(value), v(value)) == "null";
                self.set(frame, dst, &[u64::from(null)]);
            }
            Inst::Len { dst, value } => {
                let n = match &self.cell(v(value)[0]).data {
                    Data::Str(s) => s.chars().count(),
                    Data::List(items) => items.len(),
                    Data::Map(entries) => entries.len(),
                    other => panic!("{other:?} has no length"),
                };
                self.set(frame, dst, &[n as u64]);
            }
            Inst::Check { cond, .. } => {
                if v(cond)[0] == 0 {
                    return fault(self, FaultKind::Refinement);
                }
            }
            Inst::TextBuild { dst, parts } => {
                let mut text = String::new();
                for p in parts.iter() {
                    match p {
                        TextPart::Const(k) => {
                            let words = &self.constants[k.index()];
                            text.push_str(self.str(words));
                        }
                        TextPart::Value { reg, places } => match ty(reg).ty {
                            TypeId::STR => text.push_str(self.str(v(reg))),
                            TypeId::DECIMAL => {
                                text.push_str(&decimal_text(decimal(v(reg)), places));
                            }
                            _ => text.push_str(&self.show(ty(reg), v(reg))),
                        },
                    }
                }
                let word = self.alloc(TypeId::STR, Data::Str(text));
                self.set(frame, dst, &[word]);
            }
            Inst::Concat { dst, left, right } => {
                assert!(!left.moved, "no example moves it");
                let text = format!("{}{}", self.str(v(left.reg)), self.str(v(right)));
                let word = self.alloc(TypeId::STR, Data::Str(text));
                self.set(frame, dst, &[word]);
            }
            Inst::NewObject { dst, ty, fields } => {
                let fields = fields.iter().map(|x| match x {
                    FieldInit::Value(r) => Some(v(r).clone()),
                    other => panic!("no example has {other:?}"),
                });
                let fields = fields.collect();
                let word = self.alloc(ty, Data::Object(fields));
                self.set(frame, dst, &[word]);
            }
            Inst::NewList { dst, items } => {
                let items = items.iter().map(|r| v(r).clone()).collect();
                let word = self.alloc(ty(dst).ty, Data::List(items));
                self.set(frame, dst, &[word]);
            }
            Inst::NewMap { dst, entries } => {
                assert!(entries.is_empty(), "no example has entries");
                let word = self.alloc(ty(dst).ty, Data::Map(Vec::new()));
                self.set(frame, dst, &[word]);
            }
            Inst::NewClosure {
                dst,
                func,
                ty,
                captures,
            } => {
                let captures = captures.iter().map(|r| Some(v(r).clone())).collect();
                let word = self.alloc(ty, Data::Function(func, captures));
                self.set(frame, dst, &[word]);
            }
            Inst::FieldGet { dst, object, field } => {
                let words = match &self.cell(v(object)[0]).data {
                    Data::Object(fields) | Data::Function(_, fields) => fields[field.index()]
                        .clone()
                        .expect("no example has an absent field"),
                    other => panic!("{other:?} has no fields"),
                };
                self.set(frame, dst, &words);
            }
            Inst::CaseIndex { dst, value } => {
                let index = match self.types().kind(self.cell(v(value)[0]).ty) {
                    Some(Kind::Case { index, .. }) => *index,
                    other => panic!("{other:?} is no case"),
                };
                self.set(frame, dst, &[u64::from(index)]);
            }
            Inst::IsType { dst, value, ty } => {
                let same = self.cell(v(value)[0]).ty == ty;
                self.set(frame, dst, &[u64::from(same)]);
            }
            Inst::AsType { dst, value, ty } => {
                assert_eq!(self.cell(v(value.reg)[0]).ty, ty);
                self.set(frame, dst, v(value.reg));
            }
            Inst::ListGet {
                dst,
                list,
                index,
                proved,
            } => {
                let items = self.items(v(list));
                let item = usize::try_from(int(index)).ok().and_then(|i| items.get(i));
                match item.cloned() {
                    Some(words) => self.set(frame, dst, &words),
                    None => return fault(self, outside(proved)),
                }
            }
            Inst::ListAppend { list, value } => {
                let word = self.unshared(v(list)[0]);
                match &mut self.cell_mut(word).data {
                    Data::List(items) => items.push(v(value).clone()),
                    other => panic!("{other:?} is no list"),
                }
                self.update(frame, list, word);
            }
            Inst::MapGet { dst, map, key } => {
                let wanted = self.key(v(key));
                let entries = self.entries(v(map)).iter();
                let mut found = entries.filter(|(k, _)| self.key(k) == wanted);
                let words = match found.next() {
                    Some((_, value)) => {
                        let mut words = value.clone();
                        if !self.is_reference(ty(dst)) {
                            words.push(1);
                        }
                        words
                    }
                    None => vec![0; self.types().slot(ty(dst)).unwrap().words() as usize],
                };
                self.set(frame, dst, &words);
            }
            Inst::Store { root, path, value } => {
                let path: Vec<Step> = path.iter().collect();
                if let Err(kind) = self.look(v(root)[0], &path, w) {
                    let value = v(value)[0];
                    if self.moves(f, inst, "value") {
                        self.release(value);
                    }
                    return fault(self, kind);
                }
                let (word, old) = self.store(v(root)[0], &path, w, v(value));
                if let Some(old) = old.filter(|_| self.moves(f, inst, "value")) {
                    self.release(old[0]);
                }
                self.update(frame, root, word);
            }
            Inst::Exchange {
                dst,
                root,
                path,
                value,
            } => {
                let path: Vec<Step> = path.iter().collect();
                if let Err(kind) = self.look(v(root)[0], &path, w) {
                    let value = v(value)[0];
                    if self.moves(f, inst, "value") {
                        self.release(value);
                    }
                    return fault(self, kind);
                }
                let (word, old) = self.store(v(root)[0], &path, w, v(value));
                self.update(frame, root, word);
                self.set(frame, dst, &old.expect("no function has an absent field"));
            }
            Inst::ListNext {
                item,
                list,
                at,
                body,
                done,
            } => {
                let next = int(at) + 1;
                let words = self.items(v(list)).get(next as usize).cloned();
                let Some(words) = words else {
                    return Went::To(done);
                };
                self.set(frame, at, &[next as u64]);
                self.set(frame, item, &words);
                return Went::To(body);
            }
            Inst::MapStart { dst, .. } => self.set(frame, dst, &[0, 0]),
            Inst::MapNext {
                key,
                value,
                map,
                cursor,
                body,
                done,
            } => {
                let at = v(cursor)[0];
                let entry = self.entries(v(map)).get(at as usize).cloned();
                let Some((k, x)) = entry else {
                    return Went::To(done);
                };
                self.set(frame, cursor, &[at + 1, 0]);
                self.set(frame, key, &k);
                self.set(frame, value, &x);
                return Went::To(body);
            }
            Inst::RangeNext {
                at,
                end,
                inclusive,
                body,
                done,
            } => {
                // The end may be the largest `int`, so it compares first.
                if int(at) >= int(end) || !inclusive && int(at) + 1 == int(end) {
                    return Went::To(done);
                }
                self.set(frame, at, &[(int(at) + 1) as u64]);
                return Went::To(body);
            }
            Inst::SignalCheck { mode } => {
                self.task.steps += 1;
                if self.task.ways.signal_at == Some(self.task.steps) {
                    self.task.signal = true;
                    self.task.budget = self.task.budget.spend();
                }
                let suspending = f.signature().suspending;
                let (next, slow) = self.task.budget.step(suspending);
                self.task.budget = next;
                if slow {
                    let steps = self.task.ways.steps_in_full;
                    let (word, slow) = Budget::slow(steps, suspending, mode, self.pending());
                    self.task.budget = word;
                    match slow {
                        Slow::Yield => return self.wait(frame, true),
                        Slow::GoOn => {}
                        Slow::Deliver => {
                            self.task.signal = false;
                            return self.raise(What::Signal(SignalKind::Cancel), at());
                        }
                    }
                }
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
                let args: Vec<Words> = args.iter().map(|u| v(u.reg).clone()).collect();
                let results: Vec<Reg> = results.iter().collect();
                return self.call(frame, func, &args, &results);
            }
            Inst::CallValue {
                results,
                callee,
                args,
            } => {
                let Data::Function(func, _) = &self.cell(v(callee)[0]).data else {
                    panic!("a function value");
                };
                let func = *func;
                let mut all = vec![v(callee).clone()];
                all.extend(args.iter().map(|r| v(r).clone()));
                let results: Vec<Reg> = results.iter().collect();
                return self.call(frame, func, &all, &results);
            }
            Inst::CallNative {
                results,
                native,
                args,
                ..
            } => {
                let symbol = &*self.image.natives()[native.index()].symbol;
                assert_eq!(symbol, "std_coll_remove_at");
                let args: Vec<_> = args.iter().map(|u| u.reg).collect();
                let (list, index) = (v(args[0])[0], int(args[1]));
                if index < 0 || index as usize >= self.items(&[list]).len() {
                    // It was given the count, whatever happens.
                    self.release(list);
                    return fault(self, FaultKind::Index);
                }
                let word = self.unshared(list);
                let Data::List(items) = &mut self.cell_mut(word).data else {
                    panic!("a list");
                };
                let item = items.remove(index as usize);
                let results: Vec<Reg> = results.iter().collect();
                self.set(frame, results[0], &[word]);
                self.set(frame, results[1], &item);
            }
            Inst::CallNativeWait { native, .. } => {
                let symbol = &*self.image.natives()[native.index()].symbol;
                assert_eq!(symbol, "std_turns_sleep");
                assert!(self.waits_here(frame, site.unwrap()), "a wait too many");
                return self.wait(frame, false);
            }
            Inst::Parallel { branches } => {
                let bodies = branches.iter().map(|b| (v(b.body).clone(), b.result));
                let joined = self.run_branches(bodies.collect(), &|m, r| m.is_reference(ty(r)));
                if self.task.ways.parallel_waits {
                    self.task.joined = Some(joined);
                    return self.wait(frame, true);
                }
                match joined {
                    Ok(results) => {
                        for (r, words) in results {
                            self.set(frame, r, &words);
                        }
                    }
                    Err(e) => {
                        self.task.channel = Some(e);
                        return Went::Failed;
                    }
                }
            }
            Inst::Throw { error } => return self.raise(What::Error(v(error)[0]), at()),
            Inst::Rethrow { failure } => {
                self.task.channel = Some(v(failure)[0]);
                return Went::Failed;
            }
            Inst::FailureKind { dst, failure } => {
                let class = self.failure(v(failure)[0]).what.class();
                self.set(frame, dst, &[class as u64]);
            }
            Inst::FailureError { dst, failure } => {
                assert!(!failure.moved, "no example takes it");
                match self.failure(v(failure.reg)[0]).what {
                    What::Error(e) => self.set(frame, dst, &[e]),
                    other => panic!("{other:?} has no error"),
                }
            }
            Inst::JoinFailures {
                dst,
                earlier,
                later,
            } => {
                let (first, second) = (v(earlier)[0], v(later)[0]);
                let class = |m: &Self, w| m.failure(w).what.class();
                let signal = FailureClass::Signal;
                let later_wins = class(self, second) == signal && class(self, first) != signal;
                let (stays, logged) = if later_wins {
                    (second, first)
                } else {
                    (first, second)
                };
                self.log(logged);
                self.set(frame, dst, &[stays]);
            }
            Inst::Savepoint { dst } => {
                if self.waits_here(frame, site.unwrap()) {
                    return self.wait(frame, false);
                }
                let mark = self.mark();
                self.set(frame, dst, &[mark]);
            }
            Inst::ReleaseSavepoint { .. } | Inst::Rollback { .. } => {
                let mark = match *inst {
                    Inst::ReleaseSavepoint { mark } | Inst::Rollback { mark, .. } => mark,
                    _ => unreachable!(),
                };
                self.task.ending = Some(v(mark)[0]);
                if self.waits_here(frame, site.unwrap()) {
                    return self.wait(frame, false);
                }
                self.finish_effect(frame, site.unwrap());
            }
            Inst::Jump { to } => return Went::To(to),
            Inst::Branch {
                cond,
                then,
                otherwise,
            } => return choose(v(cond)[0] == 1, then, otherwise),
            Inst::Switch {
                value,
                targets,
                otherwise,
            } => {
                let target = targets.iter().nth(int(value) as usize);
                return Went::To(target.unwrap_or(otherwise));
            }
            Inst::Return { values } => {
                let layout = &self.layouts[self.func_of(frame).index()];
                let places: Vec<_> = (0..values.len()).map(|i| layout.result(i)).collect();
                for (r, at) in values.iter().zip(places) {
                    let at = at.unwrap() as usize;
                    let words = v(r);
                    self.frame_mut(frame).words[at..at + words.len()].copy_from_slice(words);
                }
                return Went::Returned;
            }
            other => panic!("no example has `{other}`"),
        }
        Went::On
    }

    /// Runs the branches of a `parallel`, one after the other, each as a
    /// chain of its own.
    fn run_branches(
        &mut self,
        branches: Vec<(Words, Option<Reg>)>,
        is_reference: &dyn Fn(&Self, Reg) -> bool,
    ) -> Joined {
        let (mut results, mut first) = (Vec::new(), None);
        for (body, result) in branches {
            let Data::Function(func, _) = &self.cell(body[0]).data else {
                panic!("a function value");
            };
            let func = *func;
            let chain = self.call_frame(0, func, &[body]);
            let status = self.enter(chain, Entry::Start);
            match self.drive(chain, status) {
                Ok(r) => results.extend(result.into_iter().zip(r)),
                Err(e) if first.is_none() => first = Some(e),
                Err(e) => self.log(e),
            }
        }
        let Some(e) = first else {
            return Ok(results);
        };
        for (r, words) in results {
            if is_reference(self, r) {
                self.release(words[0]);
            }
        }
        Err(e)
    }

    /// Writes what an instruction that changes in place leaves.
    fn update(&mut self, frame: u64, r: Reg, word: u64) {
        self.frame_mut(frame).full[r.index()] = false;
        self.set(frame, r, &[word]);
    }

    fn items(&self, list: &[u64]) -> &[Words] {
        match &self.cell(list[0]).data {
            Data::List(items) => items,
            other => panic!("{other:?} is no list"),
        }
    }

    fn entries(&self, map: &[u64]) -> &[(Words, Words)] {
        match &self.cell(map[0]).data {
            Data::Map(entries) => entries,
            other => panic!("{other:?} is no map"),
        }
    }

    /// Whether the operand `name` is of a register whose count is taken.
    fn moves(&self, f: &Function, inst: &Inst<'_>, name: &str) -> bool {
        match inst.operand(name) {
            Some(Operand::Reg(r)) => f.reg(r).unwrap().hold == Hold::Owned,
            other => panic!("a register and not {other:?}"),
        }
    }

    /// Walks a path to its end and changes nothing: why a store through it
    /// fails, if it does.
    fn look(&self, root: u64, path: &[Step], w: &[Words]) -> Result<(), FaultKind> {
        let mut at = root;
        for (i, step) in path.iter().enumerate() {
            let last = i + 1 == path.len();
            if at == 0 {
                return Err(FaultKind::Internal);
            }
            let part = match (*step, &self.cell(at).data) {
                (Step::Case(ty), _) if self.cell(at).ty == ty => continue,
                (Step::Case(_), _) => return Err(FaultKind::Internal),
                (Step::Field(f), Data::Object(fields)) => fields[f.index()].clone(),
                (Step::Index { at, proved }, Data::List(items)) => {
                    let i = usize::try_from(w[at.index()][0] as i64).ok();
                    let item = i.and_then(|i| items.get(i));
                    Some(item.ok_or(outside(proved))?.clone())
                }
                (Step::Key(r), Data::Map(entries)) if last => {
                    let wanted = self.key(&w[r.index()]);
                    let is_new = !entries.iter().any(|(k, _)| self.key(k) == wanted);
                    let full = entries.len() >= self.task.ways.entries;
                    if is_new && full {
                        return Err(FaultKind::Overflow);
                    }
                    return Ok(());
                }
                (step, data) => panic!("no place at {step:?} in {data:?}"),
            };
            if !last {
                at = part.map_or(0, |w| w[0]);
            }
        }
        Ok(())
    }

    /// Stores through a path that was looked at, and copies the shared
    /// objects on the way. Takes a count of the root and gives one of the
    /// new one, and what was in the place.
    fn store(
        &mut self,
        root: u64,
        path: &[Step],
        w: &[Words],
        value: &Words,
    ) -> (u64, Option<Words>) {
        let (step, rest) = path.split_first().expect("a step");
        if let Step::Case(ty) = step {
            assert_eq!(self.cell(root).ty, *ty);
            return self.store(root, rest, w, value);
        }
        let word = self.unshared(root);
        let old = match (*step, &self.cell(word).data) {
            (Step::Field(f), Data::Object(fields)) => fields[f.index()].clone(),
            (Step::Index { at, .. }, Data::List(items)) => {
                Some(items[w[at.index()][0] as usize].clone())
            }
            (Step::Key(r), Data::Map(entries)) => {
                let wanted = self.key(&w[r.index()]);
                let mut entries = entries.iter();
                let old = entries.find(|(k, _)| self.key(k) == wanted);
                old.map(|(_, v)| v.clone())
            }
            other => panic!("no place at {other:?}"),
        };
        let (new, old) = if rest.is_empty() {
            (value.clone(), old)
        } else {
            let (word, old) = self.store(old.unwrap()[0], rest, w, value);
            (vec![word], old)
        };
        let key = match step {
            Step::Key(r) => Some((w[r.index()].clone(), self.key(&w[r.index()]))),
            _ => None,
        };
        let place = key.as_ref().map(|(_, wanted)| {
            let entries = self.entries(&[word]);
            entries.binary_search_by_key(wanted, |(k, _)| self.key(k))
        });
        match (&mut self.cell_mut(word).data, *step) {
            (Data::Object(fields), Step::Field(f)) => fields[f.index()] = Some(new),
            (Data::List(items), Step::Index { at, .. }) => {
                items[w[at.index()][0] as usize] = new;
            }
            (Data::Map(entries), Step::Key(_)) => match place.unwrap() {
                Ok(i) => entries[i].1 = new,
                Err(i) => {
                    let key = key.unwrap().0;
                    entries.insert(i, (key.clone(), new));
                    // The map holds a count of its new key.
                    self.retain(key[0]);
                }
            },
            other => panic!("no place at {other:?}"),
        }
        (word, old)
    }

    fn log(&mut self, w: u64) {
        let failed = self.failure(w).clone();
        if let What::Error(e) = failed.what {
            self.retain(e);
        }
        self.release(w);
        self.task.logged.push(failed);
    }

    /// Whether a failure is the one that a run says.
    fn assert_fails(&self, failed: &Failed, expected: &Fails) {
        match (failed.what, expected) {
            (What::Error(e), Fails::Error { error, at }) => {
                let expected = self.constants[error.index()][0];
                assert_eq!(self.show_object(e), self.show_object(expected));
                assert_eq!(failed.at, *at);
            }
            (What::Fault(k), Fails::Fault { kind, at }) => {
                assert_eq!((k, failed.at), (*kind, *at));
            }
            (What::Signal(k), Fails::Signal(kind)) => assert_eq!(k, *kind),
            (what, expected) => panic!("{what:?} and not {expected:?}"),
        }
    }
}

/// Begins and drives a run, and gives what is left at its end.
fn start<'a>(image: &'a Image, entry: FuncId, run: &Run, ways: Ways, trace: bool) -> Ended<'a> {
    let mut m = Machine::new(image, ways);
    let constants = m.cells.len();
    m.task.expected = run.waits.iter().cloned().collect();
    m.trace = trace.then(String::new);
    let args = run.args.iter().map(|k| m.constants[k.index()].clone());
    let args: Vec<Words> = args.collect();
    let frame = m.call_frame(0, entry, &args);
    let status = m.enter(frame, Entry::Start);
    let end = m.drive(frame, status);
    Ended { m, constants, end }
}

/// A run that has ended.
struct Ended<'a> {
    m: Machine<'a>,
    /// How many objects the constants are.
    constants: usize,
    end: Result<Vec<Words>, u64>,
}

impl Ended<'_> {
    /// Gives back what the run gave, and checks that nothing else is left:
    /// no count, no frame, no failure on its way.
    fn close(mut self, entry: FuncId, about: &str) {
        let m = &mut self.m;
        match self.end {
            Ok(results) => {
                let types = &m.image.function(entry).unwrap().signature().results;
                for (t, words) in types.iter().zip(results) {
                    if m.is_reference(*t) {
                        m.release(words[0]);
                    }
                }
            }
            Err(w) => m.release(w),
        }
        for failed in std::mem::take(&mut m.task.logged) {
            if let What::Error(e) = failed.what {
                m.release(e);
            }
        }
        assert_eq!(m.task.channel, None, "{about}");
        assert!(m.frames.iter().all(Option::is_none), "{about}");
        let left: Vec<_> = m.cells[self.constants..].iter().flatten().collect();
        assert!(left.is_empty(), "{about}: {left:?}");
    }
}

/// Runs a run and checks all that it says. Gives the steps, if wanted.
fn check(image: &Image, entry: FuncId, run: &Run, ways: Ways, trace: bool) -> String {
    let mut e = start(image, entry, run, ways, trace);
    let m = &e.m;
    match (&run.end, &e.end) {
        (End::Done(expected), Ok(results)) => {
            let types = &image.function(entry).unwrap().signature().results;
            assert_eq!(results.len(), expected.len());
            for ((t, words), k) in types.iter().zip(results).zip(expected) {
                let expected = &m.constants[k.index()];
                assert_eq!(m.show(*t, words), m.show(*t, expected), "{}", run.about);
            }
        }
        (End::Failed(expected), Err(w)) => {
            m.assert_fails(m.failure(*w), expected);
            let calls = &m.failure(*w).calls;
            let last = calls.last().map(|(f, _)| *f);
            assert_eq!(last, Some(entry), "it left the entry");
        }
        (expected, end) => panic!("{}: {end:?} and not {expected:?}", run.about),
    }
    assert_eq!(m.task.logged.len(), run.logged.len(), "{}", run.about);
    for (failed, expected) in m.task.logged.iter().zip(&run.logged) {
        m.assert_fails(failed, expected);
    }
    assert_eq!(m.task.waits, run.waits, "{}", run.about);
    assert!(m.task.marks.is_empty() || e.end.is_err());
    let trace = e.m.trace.take().unwrap_or_default();
    e.close(entry, run.about);
    trace.replace(['\u{1}', '\u{2}'], "\n")
}

fn run_all(e: &Example, image: &Image, ways: Ways) {
    for run in &e.runs {
        check(image, e.entry, run, ways, false);
    }
}

#[test]
fn every_run_ends_as_it_says() {
    for e in examples::all() {
        run_all(&e, &e.image, PLAIN);
    }
}

/// How often a task yields makes no difference to anything but the yields:
/// not to the results, nor to the steps at which something else waits.
#[test]
fn a_run_does_not_depend_on_when_it_yields() {
    for e in examples::all() {
        for steps_in_full in [1, 2, 3, 7] {
            for parallel_waits in [false, true] {
                let ways = Ways {
                    steps_in_full,
                    parallel_waits,
                    ..PLAIN
                };
                run_all(&e, &e.image, ways);
            }
        }
    }
}

/// What comes out of the file runs as what went in.
#[test]
fn every_run_ends_as_it_says_after_a_round_trip() {
    for e in examples::all() {
        let image = Image::read(&e.image.to_bytes()).unwrap();
        run_all(&e, &image, PLAIN);
    }
}

/// A signal at any step ends the run, at that check or, if that one holds
/// it, at a later one; or the run is over before one delivers it. The maps
/// of every check are right, for nothing is left.
#[test]
fn a_signal_at_any_step_leaves_nothing() {
    for e in examples::all() {
        for run in &e.runs {
            let steps = start(&e.image, e.entry, run, PLAIN, false).m.task.steps;
            for at in 1..=steps {
                let ways = Ways {
                    signal_at: Some(at),
                    ..PLAIN
                };
                let ended = start(&e.image, e.entry, run, ways, false);
                let delivered = match &ended.end {
                    Ok(_) => false,
                    Err(w) => matches!(ended.m.failure(*w).what, What::Signal(_)),
                };
                assert_ne!(delivered, ended.m.task.signal, "{}: {}", e.name, run.about);
                // Only `close_in_order` has checks that hold a signal back.
                assert!(delivered || e.name == "close_in_order");
                ended.close(e.entry, run.about);
            }
        }
    }
}

/// Whichever site fails, its tables lead out, and nothing is left.
#[test]
fn a_fault_at_any_site_leaves_nothing() {
    let mut tried = 0;
    for e in examples::all() {
        for run in &e.runs {
            let sites = start(&e.image, e.entry, run, PLAIN, false).m.task.sites;
            for at in 1..=sites {
                let ways = Ways {
                    fault_at: Some(at),
                    ..PLAIN
                };
                start(&e.image, e.entry, run, ways, false).close(e.entry, run.about);
                tried += 1;
            }
        }
    }
    assert!(tried > 300, "{tried}");
}

#[test]
fn only_what_an_example_needs_is_in_it() {
    for e in examples::all() {
        let natives: Vec<_> = e.image.natives().iter().map(|n| &*n.symbol).collect();
        assert_eq!(natives, e.needs.natives, "{}", e.name);
        let (mut closures, mut tasks) = (false, !natives.is_empty());
        for f in e.image.functions() {
            for i in (0..f.blocks()).flat_map(|b| f.code(BlockId(b))) {
                closures |= matches!(
                    i.inst,
                    Inst::NewClosure { .. } | Inst::CallValue { .. } | Inst::Parallel { .. }
                );
                tasks |= matches!(i.inst, Inst::Parallel { .. });
            }
        }
        assert_eq!(
            (closures, tasks),
            (e.needs.closures, e.needs.tasks),
            "{}",
            e.name
        );
    }
}

// ---- small functions beside the examples ----

/// A program of one function, and what its tests name.
struct Small {
    image: Image,
    entry: FuncId,
}

const STR: TypeId = TypeId::STR;
const INT: TypeId = TypeId::INT;
/// `[str]`, `[[str]]`, `map<str, int>`, a list of such maps, and the
/// constants: a text, 0, 1, `false`, an empty list, another text and a map
/// with one entry.
const WORDS: TypeId = TypeId(13);
const GROUPS: TypeId = TypeId(14);
const COUNTS: TypeId = TypeId(15);
const TABLES: TypeId = TypeId(16);
const K_TEXT: ConstId = ConstId(0);
const K_0: ConstId = ConstId(1);
const K_1: ConstId = ConstId(2);
const K_NO: ConstId = ConstId(3);
const K_EMPTY: ConstId = ConstId(4);
const K_OTHER: ConstId = ConstId(5);
const K_COUNTS: ConstId = ConstId(6);

/// A suspending function without parameters that gives an `int`.
fn small(write: impl FnOnce(&mut FuncBuilder)) -> Small {
    let mut b = ImageBuilder::new([0; 32]);
    b.add_file("src/main.ryo");
    let words = Kind::List {
        elem: TyRef::of(STR),
    };
    assert_eq!(b.add_type("[str]", words), WORDS);
    let groups = Kind::List {
        elem: TyRef::of(WORDS),
    };
    assert_eq!(b.add_type("[[str]]", groups), GROUPS);
    let counts = Kind::Map {
        key: TyRef::of(STR),
        value: TyRef::of(INT),
    };
    assert_eq!(b.add_type("map<str, int>", counts), COUNTS);
    let tables = Kind::List {
        elem: TyRef::of(COUNTS),
    };
    assert_eq!(b.add_type("[map<str, int>]", tables), TABLES);
    for (ty, value) in [
        (STR, ConstValue::Str("four".into())),
        (INT, ConstValue::Int(0)),
        (INT, ConstValue::Int(1)),
        (TypeId::BOOL, ConstValue::Bool(false)),
        (WORDS, ConstValue::List([].into())),
        (STR, ConstValue::Str("other".into())),
        (COUNTS, ConstValue::Map([(K_TEXT, K_1)].into())),
    ] {
        b.add_constant(Constant::new(ty, value));
    }
    let sig = Signature::suspending([], [TyRef::of(INT)]);
    let entry = b.declare(sig.clone());
    let pos = Pos::new(SourceId(0), 0, 0);
    let mut f = FuncBuilder::new(&b, "small", FuncKind::Function, pos, sig);
    write(&mut f);
    let f = f.finish(&b).unwrap_or_else(|e| panic!("{e}"));
    b.define(entry, f);
    let image = b.finish().unwrap_or_else(|e| panic!("{e}"));
    Small { image, entry }
}

impl Small {
    /// Runs it, gives its number and how many objects it copied, and checks
    /// that nothing is left.
    fn run(&self, ways: Ways) -> (i64, u32) {
        let run = Run {
            about: "small",
            args: vec![],
            end: End::Done(vec![]),
            waits: vec![],
            logged: vec![],
        };
        let ended = start(&self.image, self.entry, &run, ways, false);
        let copies = ended.m.task.copies;
        assert!(ended.m.task.marks.is_empty(), "{:?}", ended.m.task.marks);
        let Ok(results) = &ended.end else {
            panic!("it fails");
        };
        let n = results[0][0] as i64;
        ended.close(self.entry, "small");
        (n, copies)
    }
}

fn constant(f: &mut FuncBuilder, ty: TypeId, value: ConstId) -> Reg {
    let dst = if ty == STR || ty == WORDS {
        f.lasting(ty)
    } else {
        f.plain(ty)
    };
    f.push(Inst::Const { dst, value });
    dst
}

/// Ends the function with its number.
fn give(f: &mut FuncBuilder, n: Reg) {
    f.push(Inst::Return {
        values: List::of(&[n]),
    });
}

fn text(f: &mut FuncBuilder) -> Reg {
    let (dst, src) = (f.owned(STR), constant(f, STR, K_TEXT));
    f.push(Inst::Retain { dst, src });
    dst
}

/// An inner `catch` that takes no fault lets one pass. Its mark is left
/// behind, and the rollback of the outer one ends both.
#[test]
fn a_rollback_ends_the_savepoints_begun_after_its_own() {
    let small = small(|f| {
        let (outer, inner) = (f.plain(RegType::Mark), f.plain(RegType::Mark));
        let (failure, other) = (f.owned(RegType::Failure), f.owned(RegType::Failure));
        let (caught, passed) = (f.block(), f.block());
        let all = f.handler(HandlerKind::Catch { faults: true }, caught, failure, None);
        let errors = HandlerKind::Catch { faults: false };
        let errors = f.handler(errors, passed, other, Some(all));
        let no = constant(f, TypeId::BOOL, K_NO);
        f.push(Inst::Savepoint { dst: outer });
        f.protect(Some(all));
        f.push(Inst::Savepoint { dst: inner });
        f.protect(Some(errors));
        f.push(Inst::Check {
            cond: no,
            message: K_TEXT,
        });
        // An error would come here: that is what the handler is for.
        let message = constant(f, STR, K_TEXT);
        f.push(Inst::Fault {
            kind: FaultKind::Internal,
            message,
        });
        f.protect(None);
        for (entry, mark, failure, value) in
            [(caught, outer, failure, K_1), (passed, inner, other, K_0)]
        {
            f.start(entry);
            f.push(Inst::Rollback { mark, failure });
            f.push(Inst::Release { value: failure });
            let n = constant(f, INT, value);
            give(f, n);
        }
    });
    assert_eq!(small.run(PLAIN), (1, 0));
}

/// A list grows by an element, which can fail, and the handler reads what was
/// borrowed from the list before: the update that failed has left the very
/// list in place.
#[test]
fn a_handler_reads_what_was_borrowed_before_an_update_failed() {
    let small = small(|f| {
        let failure = f.owned(RegType::Failure);
        let caught = f.block();
        let h = f.handler(HandlerKind::Catch { faults: true }, caught, failure, None);
        let list = f.owned(WORDS);
        let (first, second) = (text(f), text(f));
        f.push(Inst::NewList {
            dst: list,
            items: List::of(&[first]),
        });
        let (zero, item) = (constant(f, INT, K_0), f.borrowed(STR, list));
        f.push(Inst::ListGet {
            dst: item,
            list,
            index: zero,
            proved: false,
        });
        f.protect(Some(h));
        f.push(Inst::ListAppend {
            list,
            value: second,
        });
        f.protect(None);
        f.push(Inst::Release { value: list });
        give(f, zero);
        f.start(caught);
        f.push(Inst::Release { value: failure });
        let n = f.plain(INT);
        f.push(Inst::Len {
            dst: n,
            value: item,
        });
        f.push(Inst::Release { value: list });
        give(f, n);
    });
    assert_eq!(small.run(PLAIN), (0, 0));
    // The second site is the update.
    let ways = Ways {
        fault_at: Some(2),
        ..PLAIN
    };
    assert_eq!(small.run(ways), (4, 0));
    let f = small.image.function(small.entry).unwrap();
    let list = f
        .regs()
        .iter()
        .position(|d| d.hold == Hold::Owned && d.ty == RegType::from(WORDS));
    assert_eq!(f.kept().to_vec(0), [Reg(list.unwrap() as u32)]);
}

/// `tables[0]["other"] = 1` where the map has one entry and `tables` is held
/// twice. If the map is full, that is found before a level is copied: the
/// handler reads the map through the very list that it was borrowed from.
#[test]
fn a_full_map_is_found_before_anything_is_copied() {
    let small = small(|f| {
        let failure = f.owned(RegType::Failure);
        let caught = f.block();
        let h = f.handler(HandlerKind::Catch { faults: true }, caught, failure, None);
        let (counts, tables, twice) = (f.owned(COUNTS), f.owned(TABLES), f.owned(TABLES));
        let (zero, one) = (constant(f, INT, K_0), constant(f, INT, K_1));
        let one_entry = f.lasting(COUNTS);
        f.push(Inst::Const {
            dst: one_entry,
            value: K_COUNTS,
        });
        f.push(Inst::Retain {
            dst: counts,
            src: one_entry,
        });
        f.push(Inst::NewList {
            dst: tables,
            items: List::of(&[counts]),
        });
        f.push(Inst::Retain {
            dst: twice,
            src: tables,
        });
        let (before, n) = (f.borrowed(COUNTS, tables), f.plain(INT));
        f.push(Inst::ListGet {
            dst: before,
            list: tables,
            index: zero,
            proved: true,
        });
        let other = constant(f, STR, K_OTHER);
        f.protect(Some(h));
        f.push(Inst::Store {
            root: tables,
            path: List::of(&[
                Step::Index {
                    at: zero,
                    proved: true,
                },
                Step::Key(other),
            ]),
            value: one,
        });
        f.protect(None);
        f.push(Inst::Release { value: tables });
        f.push(Inst::Release { value: twice });
        give(f, zero);
        f.start(caught);
        f.push(Inst::Release { value: failure });
        f.push(Inst::Release { value: twice });
        f.push(Inst::Len {
            dst: n,
            value: before,
        });
        f.push(Inst::Release { value: tables });
        give(f, n);
    });
    // The list and the map are copied where the entry is added.
    assert_eq!(
        small.run(Ways {
            entries: 2,
            ..PLAIN
        }),
        (0, 2)
    );
    assert_eq!(
        small.run(Ways {
            entries: 1,
            ..PLAIN
        }),
        (1, 0)
    );
}

/// `groups[0].push(text)` twice, the list taken out of its place or copied
/// out of it.
fn push_in_place(taken_out: bool) -> Small {
    small(|f| {
        let (groups, words, first) = (f.owned(GROUPS), f.owned(WORDS), text(f));
        f.push(Inst::NewList {
            dst: words,
            items: List::of(&[first]),
        });
        f.push(Inst::NewList {
            dst: groups,
            items: List::of(&[words]),
        });
        let at = constant(f, INT, K_0);
        let place = [Step::Index { at, proved: false }];
        let path = List::of(&place);
        for _ in 0..2 {
            let list = f.owned(WORDS);
            if taken_out {
                let (empty, none) = (f.owned(WORDS), constant(f, WORDS, K_EMPTY));
                f.push(Inst::Retain {
                    dst: empty,
                    src: none,
                });
                f.push(Inst::Exchange {
                    dst: list,
                    root: groups,
                    path,
                    value: empty,
                });
            } else {
                let there = f.borrowed(WORDS, groups);
                f.push(Inst::ListGet {
                    dst: there,
                    list: groups,
                    index: at,
                    proved: false,
                });
                f.push(Inst::Retain {
                    dst: list,
                    src: there,
                });
            }
            let value = text(f);
            f.push(Inst::ListAppend { list, value });
            f.push(Inst::Store {
                root: groups,
                path,
                value: list,
            });
        }
        let (there, n) = (f.borrowed(WORDS, groups), f.plain(INT));
        f.push(Inst::ListGet {
            dst: there,
            list: groups,
            index: at,
            proved: true,
        });
        f.push(Inst::Len {
            dst: n,
            value: there,
        });
        f.push(Inst::Release { value: groups });
        give(f, n);
    })
}

/// An updating call on an element: with the list taken out of its place it
/// is changed as it is, and with a count of its own it is copied each time.
/// Whichever site fails, nothing is left.
#[test]
fn a_list_taken_out_of_its_place_is_not_copied() {
    assert_eq!(push_in_place(true).run(PLAIN), (3, 0));
    assert_eq!(push_in_place(false).run(PLAIN), (3, 2));
    for taken_out in [true, false] {
        let small = push_in_place(taken_out);
        let run = Run {
            about: "small",
            args: vec![],
            end: End::Done(vec![]),
            waits: vec![],
            logged: vec![],
        };
        let sites = start(&small.image, small.entry, &run, PLAIN, false)
            .m
            .task
            .sites;
        assert_eq!(sites, 7);
        for at in 1..=sites {
            let ways = Ways {
                fault_at: Some(at),
                ..PLAIN
            };
            let ended = start(&small.image, small.entry, &run, ways, false);
            assert!(ended.end.is_err());
            ended.close(small.entry, "small");
        }
    }
}

/// A place that was wrongly said to be proved is a defect of the code, and
/// not what the program did.
#[test]
fn a_wrong_proof_is_the_fault_internal() {
    for proved in [false, true] {
        let small = small(|f| {
            let (list, at) = (f.owned(WORDS), constant(f, INT, K_1));
            let first = text(f);
            f.push(Inst::NewList {
                dst: list,
                items: List::of(&[first]),
            });
            let value = text(f);
            f.push(Inst::Store {
                root: list,
                path: List::of(&[Step::Index { at, proved }]),
                value,
            });
            f.push(Inst::Release { value: list });
            give(f, at);
        });
        let expected = if proved {
            FaultKind::Internal
        } else {
            FaultKind::Index
        };
        let run = Run {
            about: "small",
            args: vec![],
            end: End::Failed(Fails::Fault {
                kind: expected,
                at: Pos::new(SourceId(0), 0, 0),
            }),
            waits: vec![],
            logged: vec![],
        };
        check(&small.image, small.entry, &run, PLAIN, false);
    }
}

// ---- the pages ----

/// Which run each page shows.
const SHOWN: [usize; 10] = [0, 0, 3, 1, 0, 1, 2, 1, 0, 2];

/// Puts `text` in the first fenced block under `heading`.
fn fill(page: &mut String, heading: &str, text: &str) {
    let missing = || -> ! { panic!("no block under `{heading}`") };
    let find = |page: &str, what: &str, from: usize| match page[from..].find(what) {
        Some(at) => from + at,
        None => missing(),
    };
    let head = find(page, &format!("\n{heading}\n"), 0);
    let open = find(page, "\n```", head) + 1;
    let start = find(page, "\n", open) + 1;
    // An empty block closes on its first line.
    let end = find(page, "```", start);
    let text = text.trim_end();
    page.replace_range(start..end, &format!("{text}\n"));
}

/// The pages show what the examples are. With `UPDATE_LISTINGS` set, this
/// writes them anew instead of comparing.
#[test]
fn the_pages_show_the_examples() {
    let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lir/examples");
    let update = std::env::var_os("UPDATE_LISTINGS").is_some();
    for (e, i) in examples::all().iter().zip(SHOWN) {
        let file = folder.join(format!("{}.md", e.name));
        let page = std::fs::read_to_string(&file).unwrap();
        let run = &e.runs[i];
        let steps = check(&e.image, e.entry, run, PLAIN, true);
        let listing = e.listing();
        let mut new = page.clone();
        fill(&mut new, "# Source", e.source);
        fill(&mut new, "# The code", &listing.code);
        fill(&mut new, "# The frames", &listing.frames);
        fill(&mut new, "# The sites", &listing.sites);
        fill(&mut new, "# One run", &format!("{}\n\n{steps}", run.about));
        if update {
            std::fs::write(&file, new).unwrap();
        } else {
            assert!(
                new == page,
                "{} is out of date: run this test with UPDATE_LISTINGS=1",
                e.name
            );
        }
    }
}

/// The shapes that the pages show for a compiler are written by hand. What
/// can be told without a compiler is checked: there is one for each
/// function; each of its blocks is reached and is given as many values as it
/// takes; a value is made once, and on every way to where it is read; and
/// every site is named. The entries of a function that waits are those of the
/// sites at which it can. A word of the frame is that of the register named beside
/// it.
#[test]
fn the_compiled_shapes_hold_together() {
    let mut offsets = 0;
    for e in examples::all() {
        let folder = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src/lir/examples");
        let page = std::fs::read_to_string(folder.join(format!("{}.md", e.name))).unwrap();
        let (_, shape) = page.split_once("\n# In Cranelift\n").unwrap();
        let shapes: Vec<&str> = shape
            .split("\nfunction ")
            .skip(1)
            .map(|s| s.split("\n```").next().unwrap())
            .collect();
        assert_eq!(shapes.len(), e.image.functions().len(), "{}", e.name);
        for (i, (f, text)) in e.image.functions().iter().zip(shapes).enumerate() {
            let what = format!("{} f{i}", e.name);
            assert!(text.starts_with(&format!("f{i} ")), "{what}: {text}");
            shape_holds(f, text, &what);
            let layout = FrameLayout::of(e.image.types(), f.signature(), f.regs()).unwrap();
            // `load v1[@3]  ; r0`: that is where register 0 is.
            for l in text.lines() {
                let Some((_, word)) = l.split_once("v1[@") else {
                    continue;
                };
                let (word, rest) = word.split_once(']').unwrap();
                if let Some(r) = numbers(rest, "r").first() {
                    let at = layout.reg(Reg(*r)).unwrap();
                    assert_eq!(at.to_string(), word, "{what}: `{l}`");
                    offsets += 1;
                }
            }
        }
    }
    assert!(offsets > 50, "{offsets}");
}

/// The numbers after each `prefix` that begins a word.
fn numbers(text: &str, prefix: &str) -> Vec<u32> {
    let mut found = Vec::new();
    let mut before = ' ';
    for (at, c) in text.char_indices() {
        if !before.is_alphanumeric()
            && before != '_'
            && let Some(rest) = text[at..].strip_prefix(prefix)
        {
            let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
            let after = rest[digits.len()..].chars().next();
            if !digits.is_empty() && !after.is_some_and(char::is_alphanumeric) {
                found.push(digits.parse().unwrap());
            }
        }
        before = c;
    }
    found
}

/// A block of a shape.
#[derive(Default)]
struct Shape {
    /// How many values it takes.
    takes: usize,
    /// What it makes, its parameters first.
    makes: Vec<u32>,
    /// What it reads of what it does not make itself before.
    reads: Vec<u32>,
    /// Where it goes, and how many values it passes.
    goes: Vec<(u32, usize)>,
}

fn shape_holds(f: &Function, text: &str, what: &str) {
    let mut blocks = std::collections::BTreeMap::<u32, Shape>::new();
    let (mut made, mut sites) = (Vec::new(), Vec::new());
    let mut open = None;
    for l in text.lines().skip(1).filter(|l| !l.trim().is_empty()) {
        sites.extend(numbers(l, "s"));
        let code = l.split(';').next().unwrap().trim_end();
        if code.starts_with("block") {
            assert!(open.is_none(), "{what}: a block goes on into `{code}`");
            let makes = numbers(code, "v");
            made.extend_from_slice(&makes);
            let block = Shape {
                takes: makes.len(),
                makes,
                ..Shape::default()
            };
            let n = numbers(code, "block")[0];
            assert!(blocks.insert(n, block).is_none(), "{what}: block{n} twice");
            open = Some(n);
            continue;
        }
        let b = open.unwrap_or_else(|| panic!("{what}: `{code}` is in no block"));
        let b = blocks.get_mut(&b).unwrap();
        let (written, read) = code.split_once(" = ").unwrap_or(("", code));
        let reads = numbers(read, "v").into_iter();
        b.reads.extend(reads.filter(|v| !b.makes.contains(v)));
        b.makes.extend(numbers(written, "v"));
        made.extend(numbers(written, "v"));
        // `block3(v1, v2)` passes two values.
        for (at, _) in read.match_indices("block") {
            let to = &read[at + "block".len()..];
            let digits = to.chars().take_while(char::is_ascii_digit).count();
            let args = to[digits..].strip_prefix('(').map_or(0, |a| {
                let list = a.split(')').next().unwrap();
                list.split(',').count()
            });
            b.goes.push((to[..digits].parse().unwrap(), args));
        }
        let op = read.trim_start().split(' ').next().unwrap();
        if matches!(op, "jump" | "brif" | "br_table" | "return" | "trap") {
            open = None;
        } else {
            assert!(b.goes.is_empty(), "{what}: `{code}` goes to a block");
        }
    }
    assert!(open.is_none(), "{what}: the last block does not end");
    let all = made.len();
    made.sort_unstable();
    made.dedup();
    assert_eq!(made.len(), all, "{what}: a value is made twice");
    // What is made on every way to a block.
    let mut there = std::collections::BTreeMap::from([(0, Vec::new())]);
    let mut again = true;
    while std::mem::take(&mut again) {
        for (n, b) in &blocks {
            let Some(before) = there.get(n) else { continue };
            let after: Vec<u32> = [&before[..], &b.makes].concat();
            for (to, passed) in &b.goes {
                let takes = blocks.get(to).map(|b| b.takes);
                assert_eq!(takes, Some(*passed), "{what}: block{n} to block{to}");
                let mut known = after.clone();
                if let Some(old) = there.get(to) {
                    known.retain(|v| old.contains(v));
                    if known.len() == old.len() {
                        continue;
                    }
                }
                there.insert(*to, known);
                again = true;
            }
        }
    }
    for (n, b) in &blocks {
        let known = there.get(n);
        let known = known.unwrap_or_else(|| panic!("{what}: block{n} is not reached"));
        for v in &b.reads {
            assert!(known.contains(v), "{what}: block{n} reads v{v} too soon");
        }
    }
    // A function that can wait begins with a switch over the words of its
    // entries, and traps for a word that is none.
    let entry = text.lines().find(|l| l.contains("br_table v2,"));
    assert_eq!(entry.is_some(), f.signature().suspending, "{what}");
    if let Some(l) = entry {
        let to = numbers(l, "block");
        let known = |n: usize| {
            let site = |s: SiteId| f.site(s).is_some_and(|s| s.wait.is_some());
            Entry::from_word(n as u64).is_some_and(|e| match e {
                Entry::Start => true,
                Entry::Done(s) | Entry::Failed(s) => site(s),
            })
        };
        for (n, b) in to[1..].iter().enumerate() {
            assert_eq!(*b != to[0], known(n), "{what}: entry {n}");
        }
        assert!((to.len() - 1..=2 * f.sites().len() + 1).all(|n| !known(n)));
    }
    sites.sort_unstable();
    sites.dedup();
    let expected: Vec<u32> = (0..f.sites().len() as u32).collect();
    assert_eq!(sites, expected, "{what}: the sites that are shown");
}
