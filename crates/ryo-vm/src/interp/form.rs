//! The translated form of a function: [`Body`].
//!
//! One [`Op`] for each instruction, at the same place in the order of the
//! code, so that an op, its instruction and its site are found by one
//! number, the *place*. Registers are offsets in the frame, blocks are
//! places, and what an instruction needs to know of a type is looked up.
//!
//! An op has a fixed size, and what is longer stands in tables of the
//! function, flat, to which it has a [`List`]. The ops of loops and of
//! arithmetic have the offsets themselves; those that work by the type of a
//! register name its [`Place`].
//!
//! All of it takes no more than a constant times the code. Nearly every table
//! has entries for what an instruction names, or for a register or a handler.
//! What an instruction does *not* name are the registers that are full while
//! it runs: the image has them packed ([`ryo_ir::lir::sets`]), since a function
//! with n sites and n registers that stay full would list n² of them. They are
//! written out here ([`Full`]), for a failure to go by, as long as a function
//! has [`ROOM`] for that. What is spent of it is what it takes to read them
//! from the image, which is no less than what the lists take, so the time of
//! a translation has the same bound as its memory. A function with a dozen
//! full registers at each site has room for all of them.
//!
//! At the sites behind, a failure reads the map of the image. That costs a few
//! allocations, and with hundreds of full registers far more than the rest of
//! the failure: up to the square of their number, since
//! [`ryo_ir::lir::sets::RegSets::get`] can copy the set for each change.
//!
//! ## Alternatives rejected
//!
//! - **What is full at each site written out always**: a function that makes
//!   8,000 texts one after the other, and then a list of them, would take 260
//!   MB, and more than a second at its first call.
//! - **The maps of the image at every failure**: they are decoded into vectors.
//!   A failure that goes through two small functions takes half as long again.
//! - **The instructions themselves** ([`ryo_ir::lir::inst::Inst`]), decoded
//!   each time or once: each access would go through the layout of the frame,
//!   and a failure through the tables of handlers.
//! - **A chain of closures or of function pointers**, one for each
//!   instruction: with tail calls that is the faster kind of interpreter,
//!   without them each op costs a call and a return, and Rust promises no
//!   tail calls yet. A `match` in one loop is what the compiler makes a
//!   jump table of, and the state of the loop stays in registers.
//! - **Several instructions in one op**: the loop would be faster by some
//!   part, while the comparison step by step with another back end (T-VM-02)
//!   needs a place after each instruction.

use core::fmt;
use core::marker::PhantomData;

use ryo_ir::lir::abi::FaultKind;
use ryo_ir::lir::func::{FuncKind, Pos};
use ryo_ir::lir::id::{FuncId, HandlerId, NativeId, PlanId, Reg, TypeId};
use ryo_ir::lir::operand::CheckMode;
use ryo_ir::lir::ty::Ret;
use ryo_rt::desc::DescId;
use ryo_rt::layout::{Repr, Slot};

/// No site: what [`Body::site_of`] says of an instruction without one.
pub(super) const NO_SITE: u32 = u32::MAX;

/// How many registers a function reads as full, for each of its sites, on an
/// average ([`Full`]). They are listed once, and once more at most for each
/// class of failure that has a handler of its own.
pub(super) const ROOM: usize = 16;

/// A run of entries in one of the tables of a [`Body`].
pub(super) struct List<T> {
    at: u32,
    len: u32,
    _of: PhantomData<fn() -> T>,
}

impl<T> Clone for List<T> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<T> Copy for List<T> {}

impl<T> fmt::Debug for List<T> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..+{}", self.at, self.len)
    }
}

impl<T> List<T> {
    pub const EMPTY: List<T> = List {
        at: 0,
        len: 0,
        _of: PhantomData,
    };

    /// Appends `items` to `table`.
    pub fn add(table: &mut Vec<T>, items: impl IntoIterator<Item = T>) -> List<T> {
        let at = table.len();
        table.extend(items);
        List {
            at: u32::try_from(at).expect("a function smaller than 4 Gi entries"),
            len: (table.len() - at) as u32,
            _of: PhantomData,
        }
    }

    #[inline]
    pub fn of(self, table: &[T]) -> &[T] {
        &table[self.at as usize..][..self.len as usize]
    }

    pub fn len(self) -> usize {
        self.len as usize
    }
}

/// The number of a [`Place`] in [`Body::places`]: that of the register.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct R(pub u32);

/// What a register holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Holds {
    /// A value of the language.
    Value { slot: Slot, ty: DescId },
    /// A failure, or none.
    Failure,
    /// A mark.
    Mark,
    /// A cursor.
    Cursor,
    /// A reader.
    Reader,
}

/// A register: where it lies and what it holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Place {
    /// Its first word.
    pub(super) at: u32,
    /// The number of its words.
    pub(super) words: u32,
    pub(super) holds: Holds,
    /// Whether it holds a count when it is full.
    pub(super) owned: bool,
}

impl Place {
    /// Whether it holds a reference, or `null` of one.
    pub(super) fn is_ref(&self) -> bool {
        matches!(self.holds, Holds::Value { slot, .. } if slot.repr == Repr::Ref)
    }

    /// The slot and the static type, if it holds a value of the language.
    pub(super) fn value(&self) -> Option<(Slot, DescId)> {
        match self.holds {
            Holds::Value { slot, ty } => Some((slot, ty)),
            _ => None,
        }
    }

    /// What has to be given back of an owned register when it is full.
    pub(super) fn release(&self) -> Release {
        Release {
            at: self.at,
            what: match self.holds {
                Holds::Value { .. } => Counted::Object,
                Holds::Failure => Counted::Failure,
                Holds::Reader => Counted::Reader,
                Holds::Mark | Holds::Cursor => unreachable!("an owned register without a count"),
            },
        }
    }
}

/// What has to be given back, in a register that is full.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct Release {
    pub at: u32,
    pub what: Counted,
}

/// What an owned register holds.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Counted {
    Object,
    Failure,
    Reader,
}

/// A handler.
#[derive(Clone, Copy, Debug)]
pub(super) struct Catch {
    /// The place of its first instruction.
    pub entry: u32,
    /// The register that receives the failure.
    pub failure: u32,
}

/// What is full at a site, written out from the maps of the image.
#[derive(Clone, Copy, Debug)]
pub(super) struct Full {
    /// The owned registers that are full during the instruction.
    pub owned: List<Release>,
    /// Those of them that the handler for each class does not keep.
    pub given_up: [List<Release>; 3],
}

/// What a failure or a wait needs to know of an instruction.
#[derive(Clone, Copy, Debug)]
pub(super) struct Site {
    /// The place of the instruction.
    pub place: u32,
    pub pos: Pos,
    /// Whether it can wait, in this function.
    pub waits: bool,
    /// The handler that takes a failure: an error, a fault, a signal.
    pub catches: [Option<HandlerId>; 3],
    /// Where the results of a call go, word by word.
    pub results: List<u32>,
    /// What is full, if the function has room for it. Otherwise the maps of
    /// the image say so, under the number of the site.
    pub full: Option<Full>,
    /// In a debug build: the owned registers that the instruction moves, by
    /// their first words.
    pub moved: List<u32>,
    /// In a debug build, for a site that can wait: the words of registers
    /// that are neither owned nor read after the wait, if there is room.
    pub dead: Option<List<u32>>,
}

/// A field of a new object.
#[derive(Clone, Copy, Debug)]
pub(super) enum Field {
    Value(R),
    Absent,
    /// The field of an object of this static type in this register.
    Of {
        object: u32,
        ty: DescId,
        field: u32,
    },
}

/// A step of a path.
#[derive(Clone, Copy, Debug)]
pub(super) enum Step {
    /// To a field of an object of this static type.
    Field { ty: DescId, field: u32 },
    /// To the element with the number in this register.
    Index { at: u32, proved: bool },
    /// To the entry with the key in this register.
    Key(R),
    /// To the same object, of this case.
    Case(DescId),
}

/// A part of a text.
#[derive(Clone, Copy, Debug)]
pub(super) enum Part {
    Const(u32),
    Value { from: R, form: TextForm },
}

/// How the text form of a type is written and read.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum TextForm {
    Str,
    Bool,
    Int,
    Float,
    /// With so many places, if it says how many.
    Decimal(Option<u8>),
    Date,
    Time,
    Duration,
    /// A plain enum.
    Enum(DescId),
    /// A generated id. The number is that of its prefix in
    /// [`Body::prefixes`].
    Id(u32),
    /// By its type's own function; it is only written.
    Opaque,
}

/// How long something is found.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Measure {
    Text,
    Bytes,
    List,
    Map,
}

/// What two values are joined as.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Join {
    Text,
    Bytes,
    List,
}

/// `new_closure`.
#[derive(Clone, Debug)]
pub(super) struct NewClosure {
    pub dst: u32,
    pub func: FuncId,
    pub ty: TypeId,
    /// What is captured, word by word.
    pub captures: List<u32>,
    /// The owned registers among the captures.
    pub moved: List<Release>,
}

/// `call_native` and `call_native_wait`.
#[derive(Clone, Debug)]
pub(super) struct NativeCall {
    pub native: NativeId,
    // The types of the call.
    pub type_args: Box<[Ret]>,
    pub result: Option<TypeId>,
    pub value: Option<Ret>,
    /// The arguments, word by word.
    pub args: List<u32>,
    /// The registers among them that are moved.
    pub moved: List<Release>,
    /// The results, word by word.
    pub results: List<u32>,
}

/// `run_plan` and `run_plan_wait`.
#[derive(Clone, Copy, Debug)]
pub(super) struct RunPlan {
    pub plan: PlanId,
    /// Whether it is of a kind that is run.
    pub runs: bool,
    /// The operands, word by word.
    pub args: List<u32>,
    /// The registers of the operands.
    pub operands: List<Place>,
    pub wanted: List<Place>,
}

/// One instruction. The names are those of [`ryo_ir::lir::inst::Inst`], and
/// so are those of the operands; an operand that is a plain number is the
/// first word of a register.
#[derive(Clone, Copy, Debug)]
pub(super) enum Op {
    /// `const` of one word that is no reference.
    Word {
        dst: u32,
        bits: u64,
    },
    /// `const` of any other form.
    Const {
        dst: R,
        value: u32,
    },
    LetGet {
        dst: R,
        id: u32,
    },
    /// `copy` of one word.
    Copy1 {
        dst: u32,
        src: u32,
    },
    Copy {
        dst: u32,
        src: u32,
        words: u32,
    },
    /// `move`: every owned register has one word.
    Move {
        dst: u32,
        src: u32,
    },
    Retain {
        dst: u32,
        src: u32,
    },
    Release(Release),

    IntAdd {
        dst: u32,
        a: u32,
        b: u32,
    },
    IntSub {
        dst: u32,
        a: u32,
        b: u32,
    },
    IntMul {
        dst: u32,
        a: u32,
        b: u32,
    },
    IntRem {
        dst: u32,
        a: u32,
        b: u32,
    },
    IntDiv {
        dst: u32,
        a: u32,
        b: u32,
    },
    IntNeg {
        dst: u32,
        a: u32,
    },
    DecAdd {
        dst: u32,
        a: u32,
        b: u32,
    },
    DecSub {
        dst: u32,
        a: u32,
        b: u32,
    },
    DecMul {
        dst: u32,
        a: u32,
        b: u32,
    },
    DecDiv {
        dst: u32,
        a: u32,
        b: u32,
    },
    DecRem {
        dst: u32,
        a: u32,
        b: u32,
    },
    DecNeg {
        dst: u32,
        a: u32,
    },
    FloatAdd {
        dst: u32,
        a: u32,
        b: u32,
    },
    FloatSub {
        dst: u32,
        a: u32,
        b: u32,
    },
    FloatMul {
        dst: u32,
        a: u32,
        b: u32,
    },
    FloatDiv {
        dst: u32,
        a: u32,
        b: u32,
    },
    FloatRem {
        dst: u32,
        a: u32,
        b: u32,
    },
    FloatNeg {
        dst: u32,
        a: u32,
    },
    DurationAdd {
        dst: u32,
        a: u32,
        b: u32,
    },
    DurationSub {
        dst: u32,
        a: u32,
        b: u32,
    },
    DurationNeg {
        dst: u32,
        a: u32,
    },
    DurationMul {
        dst: u32,
        a: u32,
        n: u32,
    },
    DurationDiv {
        dst: u32,
        a: u32,
        n: u32,
    },
    DurationRatio {
        dst: u32,
        a: u32,
        b: u32,
    },
    TimeAdd {
        dst: u32,
        t: u32,
        d: u32,
    },
    TimeSub {
        dst: u32,
        t: u32,
        d: u32,
    },
    TimeDiff {
        dst: u32,
        a: u32,
        b: u32,
    },
    Not {
        dst: u32,
        a: u32,
    },
    Concat {
        join: Join,
        dst: u32,
        left: u32,
        moved: bool,
        right: u32,
    },

    /// `eq` of two values that are one word each and equal if their words
    /// are.
    EqWord {
        dst: u32,
        a: u32,
        b: u32,
    },
    /// `eq` and `eq_any`: only the second one is a site.
    Eq {
        dst: u32,
        a: R,
        b: R,
    },
    /// `lt` of two numbers of one signed word.
    LtWord {
        dst: u32,
        a: u32,
        b: u32,
    },
    Lt {
        dst: u32,
        a: R,
        b: R,
    },
    /// `le` of two numbers of one signed word.
    LeWord {
        dst: u32,
        a: u32,
        b: u32,
    },
    Le {
        dst: u32,
        a: R,
        b: R,
    },
    /// `list_contains` and `list_contains_any`: only the second one is a
    /// site.
    ListContains {
        dst: u32,
        list: u32,
        value: R,
    },
    MapHas {
        dst: u32,
        map: u32,
        key: R,
    },

    IntToDec {
        dst: u32,
        a: u32,
    },
    IntToFloat {
        dst: u32,
        a: u32,
    },
    DecToInt {
        dst: u32,
        a: u32,
    },
    DecToFloat {
        dst: u32,
        a: u32,
    },
    FloatToInt {
        dst: u32,
        a: u32,
    },
    FloatToDec {
        dst: u32,
        a: u32,
    },
    Parse {
        dst: R,
        text: u32,
        form: TextForm,
    },
    ToNullable {
        dst: R,
        src: R,
        moved: bool,
    },
    IsNull {
        dst: u32,
        value: R,
    },
    FromNullable {
        dst: R,
        src: R,
        moved: bool,
    },

    TextBuild {
        dst: u32,
        parts: List<Part>,
    },

    Len {
        dst: u32,
        value: u32,
        of: Measure,
    },
    DecPlaces {
        dst: u32,
        value: u32,
    },
    Matches {
        dst: u32,
        text: u32,
        pattern: u32,
    },
    Check {
        cond: u32,
        message: u32,
    },

    NewObject {
        dst: u32,
        ty: DescId,
        fields: List<Field>,
    },
    NewList {
        dst: u32,
        ty: DescId,
        items: List<R>,
    },
    /// The entries: a key, its value, the next key and so on.
    NewMap {
        dst: u32,
        ty: DescId,
        entries: List<R>,
    },
    /// The number is that of [`Body::closures`].
    NewClosure(u32),
    FieldGet {
        dst: R,
        object: u32,
        ty: DescId,
        field: u32,
    },
    FieldPresent {
        dst: u32,
        object: u32,
        ty: DescId,
        field: u32,
    },
    Store {
        root: u32,
        path: List<Step>,
        value: R,
    },
    SetAbsent {
        root: u32,
        path: List<Step>,
    },
    ListGet {
        dst: R,
        list: u32,
        index: u32,
        proved: bool,
    },
    ListSlice {
        dst: u32,
        list: u32,
        from: u32,
        to: u32,
        inclusive: bool,
    },
    MapGet {
        dst: R,
        map: u32,
        key: R,
    },
    ListAppend {
        list: u32,
        value: R,
    },
    CaseIndex {
        dst: u32,
        value: R,
    },
    IsType {
        dst: u32,
        value: u32,
        ty: DescId,
    },
    AsType {
        dst: u32,
        value: u32,
        moved: bool,
        ty: DescId,
    },
    ErrorStatus {
        dst: u32,
        error: u32,
    },
    ErrorName {
        dst: u32,
        error: u32,
    },
    ErrorMessage {
        dst: u32,
        error: u32,
    },

    ListNext {
        item: R,
        list: u32,
        at: u32,
        body: u32,
        done: u32,
    },
    MapStart {
        dst: u32,
    },
    MapNext {
        key: R,
        value: R,
        map: u32,
        cursor: u32,
        body: u32,
        done: u32,
    },
    RangeNext {
        at: u32,
        end: u32,
        inclusive: bool,
        body: u32,
        done: u32,
    },
    ReaderOpen {
        dst: u32,
        source: u32,
    },
    /// The item is checked as the one place of `wanted`.
    ReaderNext {
        more: u32,
        item: R,
        wanted: List<Place>,
        reader: u32,
    },
    SignalCheck {
        mode: CheckMode,
    },

    /// `call` and `call_wait`. The arguments word by word, and the owned
    /// registers among them that are moved.
    Call {
        func: u32,
        args: List<u32>,
        moved: List<Release>,
    },
    /// `call_native` and `call_native_wait`; the number is that of
    /// [`Body::natives`].
    CallNative(u32),
    /// The callee is the first argument. All are borrowed.
    CallValue {
        args: List<u32>,
    },
    /// The function values have one word each.
    Parallel {
        branches: List<u32>,
        wanted: List<Place>,
    },
    /// `context_get` and `context_get_wait`.
    ContextGet {
        dst: R,
        context: u32,
    },
    /// `run_plan` and `run_plan_wait`; the number is that of [`Body::plans`].
    RunPlan(u32),

    Throw {
        error: u32,
    },
    Fault {
        kind: FaultKind,
        message: u32,
    },
    Rethrow {
        failure: u32,
    },
    NoFailure {
        dst: u32,
    },
    FailureKind {
        dst: u32,
        failure: u32,
    },
    FailureError {
        dst: u32,
        failure: u32,
        moved: bool,
    },
    FaultName {
        dst: u32,
        failure: u32,
    },
    FaultMessage {
        dst: u32,
        failure: u32,
    },
    JoinFailures {
        dst: u32,
        earlier: u32,
        later: u32,
    },

    Savepoint {
        dst: u32,
    },
    ReleaseSavepoint {
        mark: u32,
    },
    Rollback {
        mark: u32,
        failure: u32,
    },

    Jump {
        to: u32,
    },
    Branch {
        cond: u32,
        then: u32,
        otherwise: u32,
    },
    Switch {
        value: u32,
        targets: List<u32>,
        otherwise: u32,
    },
    /// The values word by word.
    Return {
        values: List<u32>,
    },

    BytesGet {
        dst: u32,
        bytes: u32,
        index: u32,
        proved: bool,
    },
    BytesSlice {
        dst: u32,
        bytes: u32,
        from: u32,
        to: u32,
        inclusive: bool,
    },

    Exchange {
        dst: R,
        root: u32,
        path: List<Step>,
        value: R,
    },
}

/// A translated function.
#[derive(Debug)]
pub(crate) struct Body {
    pub(super) func: FuncId,
    pub(super) kind: FuncKind,
    /// Whether it is in the suspending form.
    pub(super) suspending: bool,
    /// The words of a frame.
    pub(super) words: u32,
    /// The words of the results, which begin at [`RESULTS`].
    pub(super) result_words: u32,
    /// The results, as if they were registers.
    pub(super) results: Box<[Place]>,
    /// The words of the parameters. They are the first registers, and stand
    /// behind the results.
    pub(super) param_words: u32,
    /// The parameters whose count comes with the call.
    pub(super) moved_params: Box<[Release]>,

    pub(super) ops: Box<[Op]>,
    /// The offset in the packed code of the instruction of each op.
    pub(super) code_at: Box<[u32]>,
    /// The site of each op, or [`NO_SITE`].
    pub(super) site_of: Box<[u32]>,
    pub(super) sites: Box<[Site]>,
    /// The handlers by their numbers.
    pub(super) handlers: Box<[Catch]>,
    /// The registers by their numbers.
    pub(super) places: Box<[Place]>,
    /// In a debug build, all owned registers, each with its first word.
    pub(super) owned: Box<[(Reg, u32)]>,

    // What the lists of ops and sites are runs of.
    pub(super) offsets: Vec<u32>,
    pub(super) regs: Vec<R>,
    pub(super) releases: Vec<Release>,
    pub(super) fields: Vec<Field>,
    pub(super) steps: Vec<Step>,
    pub(super) parts: Vec<Part>,
    /// What an instruction wants of the runtime, or lends it.
    pub(super) wanted: Vec<Place>,
    pub(super) closures: Vec<NewClosure>,
    pub(super) natives: Vec<NativeCall>,
    pub(super) plans: Vec<RunPlan>,
    /// What stands before the digits of an id.
    pub(super) prefixes: Vec<Box<str>>,
}

/// Where the results begin.
pub(super) const RESULTS: u32 = ryo_ir::lir::frame::HEADER_WORDS;

impl Body {
    /// One without anything yet.
    pub(super) fn empty(func: FuncId, kind: FuncKind, suspending: bool) -> Body {
        Body {
            func,
            kind,
            suspending,
            words: 0,
            result_words: 0,
            results: Box::default(),
            param_words: 0,
            moved_params: Box::default(),
            ops: Box::default(),
            code_at: Box::default(),
            site_of: Box::default(),
            sites: Box::default(),
            handlers: Box::default(),
            places: Box::default(),
            owned: Box::default(),
            offsets: Vec::new(),
            regs: Vec::new(),
            releases: Vec::new(),
            fields: Vec::new(),
            steps: Vec::new(),
            parts: Vec::new(),
            wanted: Vec::new(),
            closures: Vec::new(),
            natives: Vec::new(),
            plans: Vec::new(),
            prefixes: Vec::new(),
        }
    }

    /// Where the parameters begin.
    #[inline]
    pub(super) fn params_at(&self) -> u32 {
        RESULTS + self.result_words
    }

    #[inline]
    pub(super) fn place(&self, r: R) -> &Place {
        &self.places[r.0 as usize]
    }
}
