//! What the instruction table says of each instruction: the vocabulary of
//! [`super::inst::INSTRUCTIONS`].

use super::abi::FaultKind;
use super::id::TypeId;
use super::inst::Op;

/// What the table says of one instruction.
#[derive(Clone, Copy, Debug)]
pub struct OpInfo {
    /// The instruction.
    pub op: Op,
    /// Its name in listings and in the text form. It never changes.
    pub name: &'static str,
    /// What it is about.
    pub group: Group,
    /// Its operands, in the order in which they are packed.
    pub operands: &'static [OperandInfo],
    /// The faults that it raises itself. What it calls can end with others.
    pub faults: &'static [FaultKind],
    /// The classes of failures that it can end with, of what it calls too.
    pub raises: Raises,
    /// Whether it calls a function or a native.
    pub calls: bool,
    /// Whether it can wait.
    pub waits: Waits,
    /// Whether it ends a block.
    pub ends: bool,
}

impl OpInfo {
    /// Whether it is a site: it can fail, call or wait.
    #[inline]
    pub const fn is_site(&self) -> bool {
        self.calls || self.raises.any() || !matches!(self.waits, Waits::Never)
    }

    /// Whether it can wait in a function that is `suspending`, or direct.
    #[inline]
    pub const fn waits_in(&self, suspending: bool) -> bool {
        match self.waits {
            Waits::Never => false,
            Waits::Always => true,
            Waits::InSuspending => suspending,
        }
    }

    /// The operand of this name and its place.
    pub fn operand(&self, name: &str) -> Option<(usize, &'static OperandInfo)> {
        self.operands
            .iter()
            .enumerate()
            .find(|(_, o)| o.name == name)
    }
}

/// The classes of failures that an instruction can end with. They decide
/// which handlers it can reach.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Raises {
    /// A thrown error.
    pub error: bool,
    /// A fault.
    pub fault: bool,
    /// A signal.
    pub signal: bool,
}

impl Raises {
    /// It does not fail.
    pub const NONE: Raises = Raises {
        error: false,
        fault: false,
        signal: false,
    };
    /// An error only.
    pub const ERROR: Raises = Raises {
        error: true,
        ..Raises::NONE
    };
    /// A fault only.
    pub const FAULT: Raises = Raises {
        fault: true,
        ..Raises::NONE
    };
    /// A signal only.
    pub const SIGNAL: Raises = Raises {
        signal: true,
        ..Raises::NONE
    };
    /// Any of the three.
    pub const ALL: Raises = Raises {
        error: true,
        fault: true,
        signal: true,
    };

    /// Whether there is one.
    #[inline]
    pub const fn any(self) -> bool {
        self.error || self.fault || self.signal
    }
}

/// Whether an instruction can wait.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Waits {
    /// No.
    Never,
    /// Yes: only a suspending function may hold it.
    Always,
    /// In a suspending function yes, and in a direct one no.
    InSuspending,
}

/// What an instruction is about.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub enum Group {
    /// Constants, copies, moves and counts.
    Values,
    /// Arithmetic.
    Arithmetic,
    /// Equality, order, membership.
    Comparison,
    /// Between types, and to and from nullable.
    Conversion,
    /// Text.
    Text,
    /// The checks behind refinements.
    Refinement,
    /// Records, cases, errors, lists, maps, closures.
    Data,
    /// The steps of loops, and the check that begins an iteration.
    Iteration,
    /// Calls, contexts and plans.
    Calls,
    /// Failures.
    Failure,
    /// Savepoints.
    Savepoints,
    /// Between blocks, and out of the function.
    Control,
}

/// One operand of an instruction.
#[derive(Clone, Copy, Debug)]
pub struct OperandInfo {
    /// Its name: that of the field of [`super::inst::Inst`].
    pub name: &'static str,
    /// What happens to the registers in it.
    pub access: Access,
    /// What its type must be.
    pub rule: TypeRule,
}

/// What an instruction does with the registers of an operand.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Access {
    /// It names no register.
    None,
    /// Read. The register stays full.
    Read,
    /// Read from a plain register; from an owned one the count is moved. A
    /// borrowed register has no count to give and is refused.
    Take,
    /// The same, of an owned register only.
    Move,
    /// Each use says whether it is a read or a move.
    Choose,
    /// Read and changed in place, and full afterwards. An instruction that
    /// fails has found so before any change, so the register then holds what
    /// it held. A reference is owned.
    Update,
    /// Written when the instruction is done.
    Write(Gives),
    /// Written when the instruction goes to the first of its blocks, and on
    /// no other edge.
    WriteOnFirst(Gives),
}

/// What an instruction writes, if it has a count.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Gives {
    /// One count, which the register then holds: it is owned.
    Count,
    /// Something that lives as long as what this operand holds: the register
    /// is borrowed, from the same owner.
    PartOf(&'static str),
    /// Something that outlives every frame: the register is borrowed.
    Frozen,
    /// What this operand held: a count if it was moved, else a part of it.
    Follows(&'static str),
}

/// What the type of an operand must be. A name stands for another operand
/// of the same instruction.
///
/// Where a rule relates two types, the side that receives the value is the
/// declared one of [`super::ty::TypeTable::accepts`]: the register that is
/// written, or the place that a read register's value goes to.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum TypeRule {
    /// No register: what the operand names is there, and nothing more is
    /// asked.
    There,
    /// Any register, of the language or not.
    Any,
    /// A value that is one reference.
    Reference,
    /// This built-in type, without `null`.
    Is(TypeId),
    /// What this register holds.
    Same(&'static str),
    /// Comparable with this register: either type accepts the other.
    Like(&'static str),
    /// A type of data (§6.1).
    Data,
    /// A type of data that no value of type `Error` is part of, `null` or not.
    Comparable,
    /// A type with an order (§6.3), without `null`.
    Ordered,
    /// A nullable type.
    Nullable,
    /// A type without `null`.
    NotNull,
    /// The nullable form of this register's type.
    NullableOf(&'static str),
    /// This register's type without `null`.
    NotNullOf(&'static str),
    /// The type of this constant.
    ConstOf(&'static str),
    /// A constant `str`.
    StrConst,
    /// The type of this top-level `let`.
    LetOf(&'static str),
    /// The type of this context.
    ContextOf(&'static str),
    /// The nullable form of a scalar type, or of `str` or an `id`: a type
    /// with a text form that is read.
    Parsed,
    /// Constant `str`s, and values that have a text form, without `null`: of
    /// a scalar type, of `str` or an `id`, or of an opaque type that is data,
    /// may leave the program, and is not compared in constant time. Places
    /// are given for a `decimal` only.
    TextParts,
    /// `str`, `bytes` or a list, without `null`.
    Joined,
    /// A list, a map, `str` or `bytes`, without `null`.
    Sized,
    /// A list, without `null`.
    List,
    /// The same, of elements as for [`TypeRule::Data`].
    ListOfData,
    /// The same, of elements as for [`TypeRule::Comparable`].
    ListOfComparable,
    /// A map, without `null`.
    Map,
    /// The element of this list.
    ElemOf(&'static str),
    /// The key of this map.
    KeyOf(&'static str),
    /// The value of this map.
    ValueOf(&'static str),
    /// The value of this map, or `null`.
    MaybeValueOf(&'static str),
    /// Keys and values of this map.
    EntriesOf(&'static str),
    /// The type operand of this name, without `null`.
    New(&'static str),
    /// A type that `new_object` makes: a record, a case or an error.
    Made,
    /// One entry for each field of this type.
    FieldsOf(&'static str),
    /// The environment of a closure.
    Environment,
    /// One value for each capture of this environment.
    CapturesOf(&'static str),
    /// A function whose first parameter is this environment, and whose
    /// others and result are those of its function type.
    BodyOf(&'static str),
    /// An object with fields: a record, a case, an error or an environment,
    /// without `null`.
    Object,
    /// A field of this object.
    FieldIn(&'static str),
    /// A field of this object that may be absent.
    OptionalFieldIn(&'static str),
    /// What reading this field gives ([`super::ty::FieldDecl::read`]).
    ReadOf {
        /// The object.
        object: &'static str,
        /// The field.
        field: &'static str,
    },
    /// A list, a map, a record or an enum, without `null`: something with
    /// places in it.
    Places,
    /// Steps that lead from this register to a place. A key is the last
    /// step, and a case stands before a field.
    PathIn(&'static str),
    /// The same, ending at a field that may be absent.
    PathToOptional(&'static str),
    /// The same, ending at a field or an element, and not at an entry of a
    /// map.
    PathToHeld(&'static str),
    /// The type of the place that this path leads to.
    PlaceAt {
        /// The register it starts from.
        root: &'static str,
        /// The path.
        path: &'static str,
    },
    /// What reading that place gives: its type, or for a field that may be
    /// absent the nullable form of it.
    PlaceRead {
        /// The register it starts from.
        root: &'static str,
        /// The path.
        path: &'static str,
    },
    /// An enum, plain or with payloads, without `null`.
    Enum,
    /// `Error` or an enum with payloads, without `null`: a value that has
    /// one of several types.
    Sum,
    /// An error type, or a case, that a value of this register can have.
    MemberOf(&'static str),
    /// `Error` or an error type, without `null`.
    ErrorValue,
    /// A `query` or a `stream`, without `null`.
    Source,
    /// A reader of this source.
    ReaderOf(&'static str),
    /// A reader.
    Reader,
    /// The nullable form of what this reader yields.
    MaybeItemOf(&'static str),
    /// A map cursor.
    Cursor,
    /// A failure.
    Failure,
    /// The mark of a savepoint.
    Mark,
    /// The parameters of this function, by its signature: a moved one is
    /// moved, every other is read.
    ParamsOf(&'static str),
    /// The results of this function.
    ResultsOf(&'static str),
    /// A direct function.
    DirectFunction,
    /// The parameters of this native with these types.
    NativeParamsOf {
        /// The native.
        native: &'static str,
        /// The types of the call.
        types: &'static str,
    },
    /// The results of this native with these types.
    NativeResultsOf {
        /// The native.
        native: &'static str,
        /// The types of the call.
        types: &'static str,
    },
    /// The types of a call of this native.
    CallTypesOf(&'static str),
    /// A native that does not wait by itself.
    DirectNative,
    /// A native that may wait: any but one that gives back a receiver and a
    /// value.
    SuspendingNative,
    /// A function value, without `null`.
    Callee,
    /// The parameters of this function value's type.
    ArgsOf(&'static str),
    /// The result of this function value's type.
    ReturnOf(&'static str),
    /// Function values without parameters, and their results.
    Branches,
    /// The parameters of this plan.
    PlanParamsOf(&'static str),
    /// The results of this plan.
    PlanResultsOf(&'static str),
    /// A plan that does not wait.
    DirectPlan,
    /// A context whose body does not wait, or that has none.
    DirectContext,
    /// The results of the function that the instruction stands in.
    Returned,
}
