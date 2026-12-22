//! What code and the runtime agree on about calls: how one ends, how a
//! failure is classed, what a native function's signature says, and how a
//! function is entered again after a wait.
//!
//! [`Status`], [`SignalKind`], [`FaultKind`], [`Pass`], [`TypeArg`],
//! [`ParamForm`], [`ValueOf`], [`ResultShape`] and [`CallTypes`] are the
//! twins of the types of the same names in `ryo_rt::abi`, with types of the
//! image where the runtime has slots. `crates/ryo-vm/tests/ir_contract.rs`
//! keeps them equal.
//!
//! # The three returns
//!
//! A call ends with a [`Status`]. *Done*: the results are in the callee's
//! frame, or in the words that the caller gave a native. *Failed*: the
//! failure is in the task's channel. *Waiting*, of the suspending forms
//! only: the future is in the channel, every frame from the chain's first
//! function to the one that waits is complete, and each names the site at
//! which it stands ([`super::frame`]).
//!
//! When the wait is over, the runtime goes on with the function that waited
//! and not with those that called it. It enters it by an [`Entry`]: *done at
//! site n*, its destinations already written by the runtime from the site
//! table, or *failed at site n*. When that function ends, its caller is
//! entered in the same way. *Start* is the entry of an ordinary call.
//!
//! ## Alternatives rejected
//!
//! - **Resuming the outermost frame, which calls the inner ones again** (as
//!   0.1 did): each resumption costs the depth of the chain, and every
//!   function carries a second path through each of its calls.
//! - **A continuation address in the frame**: an address belongs to one back
//!   end and one build; a site is known to both.
//! - **A status for a signal**: every caller would test for it. A signal is a
//!   failure, and the handler table tells it from the others.

use super::id::{SiteId, TypeId};
use super::ty::{Ret, TyRef};
use super::wire::{Bytes, List, Malformed, Wire, put_uint};

/// How a call ended, numbered as it is returned.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u32)]
pub enum Status {
    /// The results are written.
    Done = 0,
    /// The failure is in the channel.
    Failed = 1,
    /// The future is in the channel: a suspending call would wait.
    Waiting = 2,
}

impl Status {
    /// The status of a returned word.
    pub const fn from_word(w: u32) -> Option<Status> {
        Some(match w {
            0 => Status::Done,
            1 => Status::Failed,
            2 => Status::Waiting,
            _ => return None,
        })
    }
}

/// The signals (§11.5(1)).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SignalKind {
    /// Nobody waits for the result any more.
    Cancel,
    /// The time is up.
    Deadline,
    /// The transaction starts over.
    Retry,
}

/// The kinds of fault (§9.3(2)).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum FaultKind {
    /// `overflow`.
    Overflow,
    /// `division_by_zero`.
    DivisionByZero,
    /// `index`.
    Index,
    /// `refinement`.
    Refinement,
    /// `conversion`.
    Conversion,
    /// `encoding`.
    Encoding,
    /// `stored_data`.
    StoredData,
    /// `not_unique`.
    NotUnique,
    /// `stack_overflow`.
    StackOverflow,
    /// `expectation`.
    Expectation,
    /// `internal`.
    Internal,
}

impl FaultKind {
    /// Every kind, in the order of their numbers in packed code.
    pub const ALL: [FaultKind; 11] = [
        FaultKind::Overflow,
        FaultKind::DivisionByZero,
        FaultKind::Index,
        FaultKind::Refinement,
        FaultKind::Conversion,
        FaultKind::Encoding,
        FaultKind::StoredData,
        FaultKind::NotUnique,
        FaultKind::StackOverflow,
        FaultKind::Expectation,
        FaultKind::Internal,
    ];

    /// The name by which a program and a log know it.
    pub const fn name(self) -> &'static str {
        match self {
            FaultKind::Overflow => "overflow",
            FaultKind::DivisionByZero => "division_by_zero",
            FaultKind::Index => "index",
            FaultKind::Refinement => "refinement",
            FaultKind::Conversion => "conversion",
            FaultKind::Encoding => "encoding",
            FaultKind::StoredData => "stored_data",
            FaultKind::NotUnique => "not_unique",
            FaultKind::StackOverflow => "stack_overflow",
            FaultKind::Expectation => "expectation",
            FaultKind::Internal => "internal",
        }
    }
}

/// What a failure is, numbered as the instruction `failure_kind` gives it.
/// 0 is no failure: a failure register that holds none (`no_failure`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
#[repr(u32)]
pub enum FailureClass {
    /// There is none.
    None = 0,
    /// A thrown error.
    Error = 1,
    /// A fault.
    Fault = 2,
    /// A signal.
    Signal = 3,
}

/// How a reference argument is passed. It says nothing for a scalar.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Pass {
    /// Borrowed for the call.
    Borrow,
    /// Moved: the callee receives one count, and has it whatever the
    /// outcome.
    Move,
}

/// A type argument as a native's signature names it: number `index` of the
/// call's type arguments, or its nullable form.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TypeArg {
    /// Which, from 0.
    pub index: u8,
    /// Whether its nullable form is meant.
    pub nullable: bool,
}

impl TypeArg {
    /// Type argument `index` itself.
    pub const fn new(index: u8) -> TypeArg {
        TypeArg {
            index,
            nullable: false,
        }
    }

    /// Type argument `index`, with `null` beside its values.
    pub const fn nullable(index: u8) -> TypeArg {
        TypeArg {
            index,
            nullable: true,
        }
    }

    /// The type it stands for in a call with the type arguments `args`;
    /// `None` if there is no such argument, or if a `void` or `never` one is
    /// named in its nullable form.
    pub fn resolve(self, args: List<'_, Ret>) -> Option<Ret> {
        match args.at(usize::from(self.index))? {
            Ret::Value(t) => Some(Ret::Value(TyRef {
                ty: t.ty,
                nullable: t.nullable || self.nullable,
            })),
            r if self.nullable => {
                debug_assert!(r.value().is_none());
                None
            }
            r => Some(r),
        }
    }
}

/// What a native's signature says of a type that is no bare type argument.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SlotType {
    /// This type.
    Fixed(TyRef),
    /// A reference whose type differs from call to call: one built from a
    /// type argument (`[T]`), or a choice.
    Open {
        /// Whether `null` is a value.
        nullable: bool,
    },
}

/// The type of a native's parameter, or of a value it gives.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ValueOf {
    /// A type of its own.
    Slot(SlotType),
    /// The type that a type argument of the call stands for.
    Arg(TypeArg),
}

impl ValueOf {
    /// A fixed type.
    pub fn fixed(t: impl Into<TyRef>) -> ValueOf {
        ValueOf::Slot(SlotType::Fixed(t.into()))
    }

    /// A reference that the call says the type of; it is not null.
    pub const OPEN: ValueOf = ValueOf::Slot(SlotType::Open { nullable: false });
}

/// How a parameter of a native is written in its signature. The runtime's
/// twin carries the type of an ordinary parameter in the case; here it
/// stands beside it ([`NativeParam::ty`]).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ParamForm {
    /// `x: T`.
    Ordinary,
    /// A last parameter of function type.
    Block,
    /// `var xs: [T]`: the receiver of an updating function, moved.
    Receiver,
    /// `t: type<T>`: no parameter of the native, only a type argument.
    TypeArg,
    /// `j: job`: a `str` that names the job.
    Job,
    /// `...job`: a record of the job's arguments.
    JobArgs,
    /// `...context`: a record of the contexts set.
    Contexts,
    /// `name: A | B`: an object of any member.
    Choice,
}

/// One parameter of a native.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct NativeParam {
    /// How it is written.
    pub form: ParamForm,
    /// How it is passed.
    pub pass: Pass,
    /// Its type. For [`ParamForm::TypeArg`], which takes no value, it is
    /// [`ValueOf::OPEN`].
    pub ty: ValueOf,
}

impl NativeParam {
    /// An ordinary parameter, borrowed.
    pub const fn ordinary(ty: ValueOf) -> NativeParam {
        NativeParam {
            form: ParamForm::Ordinary,
            pass: Pass::Borrow,
            ty,
        }
    }

    /// The receiver of an updating function: a moved reference.
    pub const RECEIVER: NativeParam = NativeParam {
        form: ParamForm::Receiver,
        pass: Pass::Move,
        ty: ValueOf::OPEN,
    };

    /// Any other form, a borrowed reference.
    pub const fn of_form(form: ParamForm) -> NativeParam {
        NativeParam {
            form,
            pass: Pass::Borrow,
            ty: ValueOf::OPEN,
        }
    }
}

/// What a native's call yields.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum ResultShape {
    /// `void`.
    Void,
    /// `never`.
    Never,
    /// A value.
    Value(SlotType),
    /// A value of a type argument, which may be `void` or `never`.
    Arg(TypeArg),
    /// The updated receiver alone.
    Receiver,
    /// The receiver as it is now, and one more value. Such a native never
    /// waits.
    ReceiverAnd(ValueOf),
}

impl ResultShape {
    /// Whether it carries an updated receiver.
    pub const fn has_receiver(self) -> bool {
        matches!(self, ResultShape::Receiver | ResultShape::ReceiverAnd(_))
    }
}

/// A native function that an image calls: its name in the binding table,
/// and its signature.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct NativeDecl {
    /// The name by which the binding table has it (`std_coll_push`).
    pub symbol: Box<str>,
    /// Its parameters, those that only bind a type argument too.
    pub params: Box<[NativeParam]>,
    /// What a call yields.
    pub result: ResultShape,
    /// Whether it waits by itself. One that waits only because a function
    /// passed to it does (`xs.map(f)`) says no: whether a call of it can wait
    /// is then the checker's answer for that call, and either form is
    /// allowed.
    pub waits: bool,
}

/// The most parameters of a native, as in the runtime's table.
pub const MAX_NATIVE_PARAMS: usize = 64;

impl NativeDecl {
    /// Whether the forms stand in an order that a signature can have, as
    /// `ryo_rt::abi::check_forms` asks for, and only a receiver is moved,
    /// which a result then gives back. An updating native that also yields a
    /// value does not wait.
    pub(crate) fn check(&self) -> Result<(), &'static str> {
        let n = self.params.len();
        let (mut rest, mut values) = (false, 0);
        for (i, p) in self.params.iter().enumerate() {
            let last = i + 1 == n;
            let in_place = match p.form {
                ParamForm::Receiver => i == 0,
                ParamForm::Choice => i != 0,
                ParamForm::Block => last,
                ParamForm::JobArgs | ParamForm::Contexts => {
                    let before_block = i + 2 == n && self.params[i + 1].form == ParamForm::Block;
                    !std::mem::replace(&mut rest, true) && (last || before_block)
                }
                ParamForm::Ordinary | ParamForm::TypeArg | ParamForm::Job => true,
            };
            if !in_place {
                return Err("a parameter of a native out of its place");
            }
            if (p.pass == Pass::Move) != (p.form == ParamForm::Receiver) {
                return Err("a native moves its receiver and nothing else");
            }
            if p.form == ParamForm::TypeArg && p.ty != ValueOf::OPEN {
                return Err("a type argument has no type");
            }
            values += usize::from(p.form != ParamForm::TypeArg);
        }
        if values > MAX_NATIVE_PARAMS {
            return Err("more parameters than a native can have");
        }
        let updating = self
            .params
            .first()
            .is_some_and(|p| p.form == ParamForm::Receiver);
        if updating != self.result.has_receiver() {
            return Err("a receiver is given back, and nothing else is");
        }
        if self.waits && matches!(self.result, ResultShape::ReceiverAnd(_)) {
            return Err("a native that waits and updates yields no value");
        }
        Ok(())
    }

    /// Calls `f` with every type it names.
    pub(crate) fn for_each_type(&self, mut f: impl FnMut(TypeId)) {
        let mut of = |v: ValueOf| {
            if let ValueOf::Slot(SlotType::Fixed(t)) = v {
                f(t.ty);
            }
        };
        self.params.iter().for_each(|p| of(p.ty));
        match self.result {
            ResultShape::Value(s) => of(ValueOf::Slot(s)),
            ResultShape::ReceiverAnd(v) => of(v),
            ResultShape::Void
            | ResultShape::Never
            | ResultShape::Arg(_)
            | ResultShape::Receiver => {}
        }
    }
}

/// What a site needs to know of a plan. The plan itself is bytes that LIR
/// does not look into.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct PlanSig {
    /// The types of its operands, all borrowed.
    pub params: Box<[TyRef]>,
    /// The types of its results, at most two.
    pub results: Box<[TyRef]>,
    /// Whether running it can wait.
    pub waits: bool,
}

/// The types of one native call, as its caller knows them.
///
/// `result` is the type of a plain result or of the updated receiver, and is
/// stated whenever the call gives either; `value` is what an updating call
/// yields beside the receiver, and is stated for every updating call and for
/// no other. This is stricter than the runtime, which fills in some of them
/// from the type arguments, so that a site can be checked and compiled
/// without the native.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CallTypes<'a> {
    /// The type arguments, in the order of the type parameters.
    pub type_args: List<'a, Ret>,
    /// The type of the plain result or of the updated receiver.
    pub result: Option<TypeId>,
    /// What an updating call yields.
    pub value: Option<Ret>,
}

impl CallTypes<'_> {
    /// No types: a call that yields nothing.
    pub const NONE: CallTypes<'static> = CallTypes {
        type_args: List::EMPTY,
        result: None,
        value: None,
    };
}

impl<'a> CallTypes<'a> {
    /// The types of a call that yields a value of type `ty`.
    pub const fn result(ty: TypeId) -> CallTypes<'a> {
        CallTypes {
            type_args: List::EMPTY,
            result: Some(ty),
            value: None,
        }
    }

    /// The types of an updating call.
    pub const fn updating(receiver: TypeId, value: Ret) -> CallTypes<'a> {
        CallTypes {
            type_args: List::EMPTY,
            result: Some(receiver),
            value: Some(value),
        }
    }

    /// The same with these type arguments.
    pub const fn with_args(self, type_args: &'a [Ret]) -> CallTypes<'a> {
        CallTypes {
            type_args: List::of(type_args),
            ..self
        }
    }
}

/// Where a function begins or goes on: the word that both back ends take
/// when a frame is entered.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Entry {
    /// At its first instruction: the parameters are in the frame.
    Start,
    /// After a site whose wait ended well. Its destinations are written.
    Done(SiteId),
    /// At a site whose wait ended with a failure, which is in the channel:
    /// the function looks for a handler as if the instruction had failed at
    /// once.
    Failed(SiteId),
}

impl Entry {
    /// The entry as a word: 0 for the start, else the site after the lowest
    /// bit, which says whether it failed, one site on so that none is 0.
    pub const fn word(self) -> u64 {
        match self {
            Entry::Start => 0,
            Entry::Done(s) => (s.0 as u64 + 1) << 1,
            Entry::Failed(s) => (s.0 as u64 + 1) << 1 | 1,
        }
    }

    /// The entry of a word, if it is one.
    pub fn from_word(w: u64) -> Option<Entry> {
        if w == 0 {
            return Some(Entry::Start);
        }
        let site = SiteId(u32::try_from((w >> 1).checked_sub(1)?).ok()?);
        Some(if w & 1 == 0 {
            Entry::Done(site)
        } else {
            Entry::Failed(site)
        })
    }
}

fn bad(what: &'static str, found: u8) -> Malformed {
    Malformed::BadCase {
        what,
        found: u64::from(found),
    }
}

impl<'a> Wire<'a> for FaultKind {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(*self as u8);
    }

    fn get(b: &mut Bytes<'a>) -> Result<FaultKind, Malformed> {
        let n = b.byte()?;
        FaultKind::ALL
            .get(usize::from(n))
            .copied()
            .ok_or(bad("fault", n))
    }
}

/// The type, and `null` as the lowest bit.
impl<'a> Wire<'a> for TyRef {
    #[inline]
    fn put(&self, out: &mut Vec<u8>) {
        put_uint(out, u64::from(self.ty.0) << 1 | u64::from(self.nullable));
    }

    #[inline]
    fn get(b: &mut Bytes<'a>) -> Result<TyRef, Malformed> {
        let n = b.uint()?;
        Ok(TyRef {
            ty: TypeId(u32::try_from(n >> 1).map_err(|_| Malformed::TooLarge)?),
            nullable: n & 1 == 1,
        })
    }
}

/// `void` is 0, `never` 1, and a type follows them as [`TyRef`] is packed.
impl<'a> Wire<'a> for Ret {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            Ret::Void => out.push(0),
            Ret::Never => out.push(1),
            Ret::Value(t) => {
                put_uint(out, (u64::from(t.ty.0) << 1 | u64::from(t.nullable)) + 2);
            }
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<Ret, Malformed> {
        Ok(match b.uint()? {
            0 => Ret::Void,
            1 => Ret::Never,
            n => Ret::Value(TyRef {
                ty: TypeId(u32::try_from((n - 2) >> 1).map_err(|_| Malformed::TooLarge)?),
                nullable: n & 1 == 1,
            }),
        })
    }
}

impl<'a> Wire<'a> for Pass {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(match self {
            Pass::Borrow => 0,
            Pass::Move => 1,
        });
    }

    fn get(b: &mut Bytes<'a>) -> Result<Pass, Malformed> {
        match b.byte()? {
            0 => Ok(Pass::Borrow),
            1 => Ok(Pass::Move),
            n => Err(bad("way to pass", n)),
        }
    }
}

impl<'a> Wire<'a> for TypeArg {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(self.index);
        self.nullable.put(out);
    }

    fn get(b: &mut Bytes<'a>) -> Result<TypeArg, Malformed> {
        Ok(TypeArg {
            index: b.byte()?,
            nullable: bool::get(b)?,
        })
    }
}

impl<'a> Wire<'a> for SlotType {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            SlotType::Open { nullable } => out.push(u8::from(*nullable)),
            SlotType::Fixed(t) => {
                out.push(2);
                t.put(out);
            }
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<SlotType, Malformed> {
        Ok(match b.byte()? {
            n @ (0 | 1) => SlotType::Open { nullable: n == 1 },
            2 => SlotType::Fixed(TyRef::get(b)?),
            n => return Err(bad("type of a signature", n)),
        })
    }
}

impl<'a> Wire<'a> for ValueOf {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            ValueOf::Slot(s) => {
                out.push(0);
                s.put(out);
            }
            ValueOf::Arg(a) => {
                out.push(1);
                a.put(out);
            }
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<ValueOf, Malformed> {
        Ok(match b.byte()? {
            0 => ValueOf::Slot(SlotType::get(b)?),
            1 => ValueOf::Arg(TypeArg::get(b)?),
            n => return Err(bad("source of a type", n)),
        })
    }
}

impl<'a> Wire<'a> for ParamForm {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(match self {
            ParamForm::Ordinary => 0,
            ParamForm::Block => 1,
            ParamForm::Receiver => 2,
            ParamForm::TypeArg => 3,
            ParamForm::Job => 4,
            ParamForm::JobArgs => 5,
            ParamForm::Contexts => 6,
            ParamForm::Choice => 7,
        });
    }

    fn get(b: &mut Bytes<'a>) -> Result<ParamForm, Malformed> {
        Ok(match b.byte()? {
            0 => ParamForm::Ordinary,
            1 => ParamForm::Block,
            2 => ParamForm::Receiver,
            3 => ParamForm::TypeArg,
            4 => ParamForm::Job,
            5 => ParamForm::JobArgs,
            6 => ParamForm::Contexts,
            7 => ParamForm::Choice,
            n => return Err(bad("form of a parameter", n)),
        })
    }
}

impl<'a> Wire<'a> for NativeParam {
    fn put(&self, out: &mut Vec<u8>) {
        self.form.put(out);
        self.pass.put(out);
        self.ty.put(out);
    }

    fn get(b: &mut Bytes<'a>) -> Result<NativeParam, Malformed> {
        Ok(NativeParam {
            form: ParamForm::get(b)?,
            pass: Pass::get(b)?,
            ty: ValueOf::get(b)?,
        })
    }
}

impl<'a> Wire<'a> for ResultShape {
    fn put(&self, out: &mut Vec<u8>) {
        match self {
            ResultShape::Void => out.push(0),
            ResultShape::Never => out.push(1),
            ResultShape::Value(s) => {
                out.push(2);
                s.put(out);
            }
            ResultShape::Arg(a) => {
                out.push(3);
                a.put(out);
            }
            ResultShape::Receiver => out.push(4),
            ResultShape::ReceiverAnd(v) => {
                out.push(5);
                v.put(out);
            }
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<ResultShape, Malformed> {
        Ok(match b.byte()? {
            0 => ResultShape::Void,
            1 => ResultShape::Never,
            2 => ResultShape::Value(SlotType::get(b)?),
            3 => ResultShape::Arg(TypeArg::get(b)?),
            4 => ResultShape::Receiver,
            5 => ResultShape::ReceiverAnd(ValueOf::get(b)?),
            n => return Err(bad("shape of a result", n)),
        })
    }
}

/// The type arguments, the result, and the value: 0 for none, else one more
/// than [`Ret`] is packed.
impl<'a> Wire<'a> for CallTypes<'a> {
    fn put(&self, out: &mut Vec<u8>) {
        self.type_args.put(out);
        self.result.put(out);
        match self.value {
            None => out.push(0),
            Some(Ret::Void) => out.push(1),
            Some(Ret::Never) => out.push(2),
            Some(Ret::Value(t)) => {
                put_uint(out, (u64::from(t.ty.0) << 1 | u64::from(t.nullable)) + 3);
            }
        }
    }

    fn get(b: &mut Bytes<'a>) -> Result<CallTypes<'a>, Malformed> {
        Ok(CallTypes {
            type_args: List::get(b)?,
            result: Option::get(b)?,
            value: match b.uint()? {
                0 => None,
                1 => Some(Ret::Void),
                2 => Some(Ret::Never),
                n => Some(Ret::Value(TyRef {
                    ty: TypeId(u32::try_from((n - 3) >> 1).map_err(|_| Malformed::TooLarge)?),
                    nullable: (n - 3) & 1 == 1,
                })),
            },
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_entry_is_one_word() {
        for e in [
            Entry::Start,
            Entry::Done(SiteId(0)),
            Entry::Failed(SiteId(0)),
            Entry::Done(SiteId(7)),
            Entry::Failed(SiteId(u32::MAX)),
        ] {
            assert_eq!(Entry::from_word(e.word()), Some(e));
        }
        assert_eq!(Entry::from_word(1), None);
        assert_eq!(Entry::from_word(u64::MAX), None);
    }

    #[test]
    fn signatures_and_call_types_come_back() {
        fn back<T>(v: T)
        where
            T: for<'a> Wire<'a> + PartialEq + std::fmt::Debug,
        {
            let mut out = Vec::new();
            v.put(&mut out);
            let mut b = Bytes::new(&out);
            assert_eq!(T::get(&mut b).as_ref(), Ok(&v));
            assert!(b.is_end(), "{v:?}");
        }
        let t = TyRef::nullable(TypeId(300));
        for v in [
            ValueOf::fixed(t),
            ValueOf::OPEN,
            ValueOf::Slot(SlotType::Open { nullable: true }),
            ValueOf::Arg(TypeArg::nullable(3)),
        ] {
            back(v);
            back(ResultShape::ReceiverAnd(v));
            back(NativeParam::ordinary(v));
        }
        for form in [
            ParamForm::Ordinary,
            ParamForm::Block,
            ParamForm::Receiver,
            ParamForm::TypeArg,
            ParamForm::Job,
            ParamForm::JobArgs,
            ParamForm::Contexts,
            ParamForm::Choice,
        ] {
            back(NativeParam::of_form(form));
        }
        back(NativeParam::RECEIVER);
        for r in [
            ResultShape::Void,
            ResultShape::Never,
            ResultShape::Value(SlotType::Fixed(t)),
            ResultShape::Arg(TypeArg::new(0)),
            ResultShape::Receiver,
        ] {
            back(r);
        }
        for r in [Ret::Void, Ret::Never, Ret::Value(t)] {
            back(r);
            let args = [r, Ret::Void];
            for value in [None, Some(r)] {
                let c = CallTypes {
                    result: Some(TypeId(0)),
                    value,
                    ..CallTypes::NONE.with_args(&args)
                };
                let mut out = Vec::new();
                c.put(&mut out);
                assert_eq!(CallTypes::get(&mut Bytes::new(&out)), Ok(c));
            }
        }
        for k in FaultKind::ALL {
            back(k);
        }
    }

    #[test]
    fn a_type_argument_stands_for_a_type() {
        let int = Ret::Value(TyRef::of(TypeId::INT));
        let args = [int, Ret::Void];
        let args = List::of(&args);
        assert_eq!(TypeArg::new(0).resolve(args), Some(int));
        assert_eq!(
            TypeArg::nullable(0).resolve(args),
            Some(Ret::Value(TyRef::nullable(TypeId::INT)))
        );
        assert_eq!(TypeArg::new(1).resolve(args), Some(Ret::Void));
        assert_eq!(TypeArg::nullable(1).resolve(args), None);
        assert_eq!(TypeArg::new(2).resolve(args), None);
    }
}
