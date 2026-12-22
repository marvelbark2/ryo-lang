//! The rules of the instruction table, applied to one instruction: whether
//! its operands are there, have the types that [`TypeRule`] asks for, and
//! are held as [`Access`] and [`Gives`] ask.
//!
//! These are the rules that need no flow of control. The builder applies
//! them to everything it takes, and the verifier of an image that was read
//! can do the same. Which registers are full where is
//! [`super::builder`]'s.
//!
//! A checker of a rule matches [`TypeRule`] without a wildcard, so a rule
//! that the table uses cannot be forgotten here.
//!
//! ## Alternatives rejected
//!
//! - **A function for each instruction**: a hundred functions that say in
//!   code what the table says in data, and can differ from it.
//! - **Checking in the constructors of instructions**: an instruction is
//!   data that a reader makes from bytes, too.

use core::fmt;

use super::abi::{NativeDecl, ParamForm, Pass, PlanSig, ResultShape, SlotType, ValueOf};
use super::func::Signature;
use super::id::{ConstId, ContextId, FuncId, LetId, NativeId, PatternId, PlanId, Reg, TypeId};
use super::inst::Inst;
use super::operand::{FieldInit, Operand, Step, TextPart};
use super::reg::{Hold, RegDecl, RegType, Use};
use super::table::{Access, Gives, OperandInfo, TypeRule};
use super::ty::{FieldDecl, Kind, OpaqueClass, Repr, Ret, TyRef, TypeTable};
use super::wire::List;

/// What code refers to: the image that it is part of, finished or being
/// built. Each answer is `None` for an index that names nothing.
pub trait Env {
    /// The types.
    fn types(&self) -> &TypeTable;

    /// The signature of a function.
    fn signature(&self, f: FuncId) -> Option<&Signature>;

    /// The type of a constant.
    fn const_type(&self, k: ConstId) -> Option<TyRef>;

    /// The type of a top-level `let`.
    fn let_type(&self, l: LetId) -> Option<TyRef>;

    /// The type of a context, and whether its body can wait.
    fn context(&self, c: ContextId) -> Option<(TyRef, bool)>;

    /// A native.
    fn native(&self, n: NativeId) -> Option<&NativeDecl>;

    /// The signature of a plan.
    fn plan_sig(&self, p: PlanId) -> Option<&PlanSig>;

    /// Whether there is such a pattern.
    fn has_pattern(&self, p: PatternId) -> bool;
}

/// An instruction that breaks a rule of the table.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct RuleError {
    /// The operand, by its name in the table.
    pub operand: &'static str,
    /// What is wrong with it.
    pub broken: Broken,
}

/// How an operand breaks a rule.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum Broken {
    /// It names something that is not there.
    Missing,
    /// It has another type than the rule allows.
    Type(TypeRule),
    /// It has another number of elements.
    Count {
        /// How many there have to be.
        expected: usize,
        /// How many there are.
        given: usize,
    },
    /// The register would receive a count and is not owned.
    NotOwned(Reg),
    /// The register would receive a borrowed reference and is not borrowed.
    NotBorrowed(Reg),
    /// The register borrows from another owner than it names.
    Owner {
        /// The register.
        reg: Reg,
        /// The owned register that it borrows from.
        from: Reg,
    },
    /// The register has no count to give.
    NoCount(Reg),
    /// An argument is moved where the parameter borrows, or read where it
    /// takes the count.
    Pass(Reg),
}

impl fmt::Display for RuleError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "operand `{}`: ", self.operand)?;
        match self.broken {
            Broken::Missing => f.write_str("names nothing"),
            Broken::Type(rule) => write!(f, "the type is not {rule:?}"),
            Broken::Count { expected, given } => write!(f, "{given} elements for {expected}"),
            Broken::NotOwned(r) => write!(f, "{r} would receive a count and is not owned"),
            Broken::NotBorrowed(r) => {
                write!(
                    f,
                    "{r} would receive a borrowed reference and is not borrowed"
                )
            }
            Broken::Owner { reg, from } => {
                write!(f, "{reg} borrows from {from} and names another owner")
            }
            Broken::NoCount(r) => write!(f, "{r} has no count to give"),
            Broken::Pass(r) => write!(f, "{r} is not passed as the parameter asks"),
        }
    }
}

impl std::error::Error for RuleError {}

/// The function that an instruction stands in, as far as the rules ask.
pub struct Scope<'x, E: ?Sized> {
    /// What it refers to.
    pub env: &'x E,
    /// The registers.
    pub regs: &'x [RegDecl],
    /// The signature.
    pub sig: &'x Signature,
}

impl<E: ?Sized> fmt::Debug for Scope<'_, E> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Scope")
            .field("regs", &self.regs)
            .field("sig", &self.sig)
            .finish_non_exhaustive()
    }
}

impl<E: Env + ?Sized> Scope<'_, E> {
    /// Whether `inst` keeps the rules of the table for its operands, or the
    /// first one that it breaks.
    pub fn check(&self, inst: &Inst<'_>) -> Result<(), RuleError> {
        let mut result = Ok(());
        inst.for_each_operand(|info, o| {
            if result.is_ok() {
                let c = Check {
                    scope: self,
                    inst,
                    info,
                };
                result = c.operand(o).map_err(|broken| RuleError {
                    operand: info.name,
                    broken,
                });
            }
        });
        result
    }

    /// Whether a register may be declared so: its type is there, it is
    /// plain exactly if its type has no count, a failure and a reader are
    /// owned, and an owner is an owned register.
    pub fn check_decl(&self, r: Reg) -> Result<(), Broken> {
        let Some(d) = self.regs.get(r.index()) else {
            return Err(Broken::Missing);
        };
        let counted = d.ty.is_counted(self.env.types()).ok_or(Broken::Missing)?;
        match d.hold {
            Hold::Plain if counted => Err(Broken::NotOwned(r)),
            Hold::Owned | Hold::Borrowed(_) if !counted => Err(Broken::NoCount(r)),
            Hold::Borrowed(_) if d.ty.value().is_none() => Err(Broken::NotOwned(r)),
            Hold::Borrowed(Some(o)) => match self.regs.get(o.index()) {
                None => Err(Broken::Missing),
                Some(x) if x.hold == Hold::Owned => Ok(()),
                Some(_) => Err(Broken::Owner { reg: r, from: o }),
            },
            Hold::Plain | Hold::Owned | Hold::Borrowed(None) => Ok(()),
        }
    }

    /// Whether the parameters are the first registers, with their types and
    /// held as they are passed.
    pub fn check_params(&self) -> Result<(), Broken> {
        for (i, p) in self.sig.params.iter().enumerate() {
            let r = Reg(i as u32);
            let d = self.regs.get(i).ok_or(Broken::Missing)?;
            if d.ty != RegType::Value(p.ty) {
                return Err(Broken::Type(TypeRule::Same("parameter")));
            }
            let fits = match (d.hold, p.pass) {
                (Hold::Plain, _) => true,
                (Hold::Owned, pass) => pass == Pass::Move,
                (Hold::Borrowed(o), pass) => pass == Pass::Borrow && o.is_none(),
            };
            if !fits {
                return Err(Broken::Pass(r));
            }
        }
        Ok(())
    }
}

/// One operand under its rule.
struct Check<'c, 'x, 'a, E: ?Sized> {
    scope: &'c Scope<'x, E>,
    inst: &'c Inst<'a>,
    info: &'static OperandInfo,
}

/// Where a path ends.
struct Place<'x> {
    ty: TyRef,
    field: Option<&'x FieldDecl>,
}

impl<'x, 'a, E: Env + ?Sized> Check<'_, 'x, 'a, E> {
    fn types(&self) -> &'x TypeTable {
        self.scope.env.types()
    }

    /// The failure of this operand's rule.
    fn broken(&self) -> Broken {
        Broken::Type(self.info.rule)
    }

    fn ensure(&self, ok: bool) -> Result<(), Broken> {
        if ok { Ok(()) } else { Err(self.broken()) }
    }

    fn decl(&self, r: Reg) -> Result<RegDecl, Broken> {
        self.scope
            .regs
            .get(r.index())
            .copied()
            .ok_or(Broken::Missing)
    }

    /// The type of a register that holds a value.
    fn value(&self, r: Reg) -> Result<TyRef, Broken> {
        self.decl(r)?.ty.value().ok_or(self.broken())
    }

    /// The same, without `null`, and what it is.
    fn kind(&self, r: Reg) -> Result<&'x Kind, Broken> {
        let t = self.value(r)?;
        self.ensure(!t.nullable)?;
        self.types().kind(t.ty).ok_or(Broken::Missing)
    }

    fn kind_of(&self, t: TypeId) -> Result<&'x Kind, Broken> {
        self.types().kind(t).ok_or(Broken::Missing)
    }

    fn named(&self, name: &str) -> Result<Operand<'a>, Broken> {
        self.inst.operand(name).ok_or(Broken::Missing)
    }

    fn named_reg(&self, name: &str) -> Result<Reg, Broken> {
        match self.named(name)? {
            Operand::Reg(r) => Ok(r),
            Operand::Use(u) => Ok(u.reg),
            _ => Err(Broken::Missing),
        }
    }

    fn named_type(&self, name: &str) -> Result<TypeId, Broken> {
        match self.named(name)? {
            Operand::Type(t) => Ok(t),
            _ => Err(Broken::Missing),
        }
    }

    /// Whether the value passes from the side that gives it to the side that
    /// receives it: from `other` to a register that is written, and from one
    /// that is read to `other`.
    fn flows(&self, r: Reg, other: TyRef) -> Result<(), Broken> {
        let t = self.value(r)?;
        let ok = match self.info.access {
            Access::Write(_) | Access::WriteOnFirst(_) => self.types().accepts_use(t, other),
            Access::None
            | Access::Read
            | Access::Take
            | Access::Move
            | Access::Choose
            | Access::Update => self.types().accepts_use(other, t),
        };
        self.ensure(ok)
    }

    fn all_flow(
        &self,
        regs: impl ExactSizeIterator<Item = Reg>,
        others: &[TyRef],
    ) -> Result<(), Broken> {
        count(others.len(), regs.len())?;
        for (r, t) in regs.zip(others) {
            self.flows(r, *t)?;
        }
        Ok(())
    }

    fn operand(&self, o: Operand<'a>) -> Result<(), Broken> {
        match o {
            Operand::Reg(r) => self.reg(r)?,
            Operand::Use(u) => self.reg(u.reg)?,
            Operand::Regs(rs) => self.regs(rs)?,
            Operand::Uses(us) => self.uses(us)?,
            Operand::Parts(ps) => {
                for p in ps {
                    self.part(p)?;
                }
            }
            Operand::Fields(fs) => self.fields(fs)?,
            Operand::Pairs(ps) => {
                let TypeRule::EntriesOf(map) = self.info.rule else {
                    return Err(self.broken());
                };
                let Kind::Map { key, value } = self.kind(self.named_reg(map)?)? else {
                    return Err(self.broken());
                };
                for p in ps {
                    self.flows(p.key, *key)?;
                    self.flows(p.value, *value)?;
                }
            }
            Operand::Path(path) => {
                let root = match self.info.rule {
                    TypeRule::PathIn(root)
                    | TypeRule::PathToOptional(root)
                    | TypeRule::PathToHeld(root) => root,
                    _ => return Err(self.broken()),
                };
                let end = self.walk(self.named_reg(root)?, path)?;
                match self.info.rule {
                    TypeRule::PathToOptional(_) => {
                        self.ensure(end.field.is_some_and(|f| f.optional))?;
                    }
                    TypeRule::PathToHeld(_) => {
                        self.ensure(!matches!(path.iter().last(), Some(Step::Key(_))))?;
                    }
                    _ => {}
                }
            }
            Operand::Branches(bs) => {
                for b in bs {
                    let Kind::Function { params, result } = self.function(b.body)? else {
                        return Err(self.broken());
                    };
                    count(0, params.len())?;
                    match (b.result, result.value()) {
                        (Some(r), Some(t)) => {
                            let to = self.value(r)?;
                            self.ensure(self.types().accepts_use(to, t))?;
                            self.gives(r, Gives::Count)?;
                        }
                        (None, None) => {}
                        (r, t) => {
                            return count(usize::from(t.is_some()), usize::from(r.is_some()));
                        }
                    }
                }
            }
            Operand::Type(_)
            | Operand::Field(_)
            | Operand::Const(_)
            | Operand::Let(_)
            | Operand::Context(_)
            | Operand::Func(_)
            | Operand::Native(_)
            | Operand::Pattern(_)
            | Operand::Plan(_)
            | Operand::Types(_) => self.thing(o)?,
            Operand::Block(_)
            | Operand::Blocks(_)
            | Operand::Fault(_)
            | Operand::Check(_)
            | Operand::Flag(_) => self.ensure(self.info.rule == TypeRule::There)?,
        }
        self.holds(o)
    }

    /// The rule of a single register.
    fn reg(&self, r: Reg) -> Result<(), Broken> {
        let d = self.decl(r)?;
        match self.info.rule {
            TypeRule::Any => Ok(()),
            TypeRule::Reference => {
                let t = self.value(r)?;
                let repr = self.types().repr(t.ty).ok_or(Broken::Missing)?;
                self.ensure(repr == Repr::Ref)
            }
            TypeRule::Is(t) => self.flows(r, TyRef::of(t)),
            TypeRule::Same(other) => {
                let o = self.decl(self.named_reg(other)?)?;
                match (d.ty, o.ty) {
                    (RegType::Value(_), RegType::Value(o)) => self.flows(r, o),
                    (a, b) => self.ensure(a == b),
                }
            }
            TypeRule::Like(other) => {
                let (a, b) = (self.value(r)?, self.value(self.named_reg(other)?)?);
                let types = self.types();
                self.ensure(types.accepts_use(a, b) || types.accepts_use(b, a))
            }
            TypeRule::Data => {
                let t = self.value(r)?;
                self.ensure(self.types().is_data(t.ty))
            }
            TypeRule::Comparable => {
                let t = self.value(r)?;
                self.ensure(self.types().is_comparable(t.ty))
            }
            TypeRule::Ordered => {
                let t = self.value(r)?;
                self.ensure(!t.nullable && self.types().is_ordered(t.ty))
            }
            TypeRule::Nullable => {
                let t = self.value(r)?;
                self.ensure(t.nullable)
            }
            TypeRule::NotNull => {
                let t = self.value(r)?;
                self.ensure(!t.nullable)
            }
            TypeRule::NullableOf(o) => self.flows(r, self.value(self.named_reg(o)?)?.or_null()),
            TypeRule::NotNullOf(o) => self.flows(r, self.value(self.named_reg(o)?)?.not_null()),
            TypeRule::ConstOf(o) => match self.named(o)? {
                Operand::Const(k) => {
                    self.flows(r, self.scope.env.const_type(k).ok_or(Broken::Missing)?)
                }
                _ => Err(self.broken()),
            },
            TypeRule::LetOf(o) => match self.named(o)? {
                Operand::Let(l) => {
                    self.flows(r, self.scope.env.let_type(l).ok_or(Broken::Missing)?)
                }
                _ => Err(self.broken()),
            },
            TypeRule::ContextOf(o) => match self.named(o)? {
                Operand::Context(c) => {
                    self.flows(r, self.scope.env.context(c).ok_or(Broken::Missing)?.0)
                }
                _ => Err(self.broken()),
            },
            TypeRule::Parsed => {
                let t = self.value(r)?;
                self.ensure(t.nullable && self.is_read(t.ty))
            }
            TypeRule::Joined => self.ensure(matches!(
                self.kind(r)?,
                Kind::Str | Kind::Bytes | Kind::List { .. }
            )),
            TypeRule::Sized => self.ensure(matches!(
                self.kind(r)?,
                Kind::Str | Kind::Bytes | Kind::List { .. } | Kind::Map { .. }
            )),
            TypeRule::List => self.ensure(matches!(self.kind(r)?, Kind::List { .. })),
            TypeRule::ListOfData => match self.kind(r)? {
                Kind::List { elem } => self.ensure(self.types().is_data(elem.ty)),
                _ => Err(self.broken()),
            },
            TypeRule::ListOfComparable => match self.kind(r)? {
                Kind::List { elem } => self.ensure(self.types().is_comparable(elem.ty)),
                _ => Err(self.broken()),
            },
            TypeRule::Map => self.ensure(matches!(self.kind(r)?, Kind::Map { .. })),
            TypeRule::ElemOf(list) => {
                let elem = self.elem(list)?;
                self.flows(r, elem)
            }
            TypeRule::KeyOf(map) => self.flows(r, self.entry(map)?.0),
            TypeRule::ValueOf(map) => self.flows(r, self.entry(map)?.1),
            TypeRule::MaybeValueOf(map) => self.flows(r, self.entry(map)?.1.or_null()),
            TypeRule::New(ty) => self.flows(r, TyRef::of(self.named_type(ty)?)),
            TypeRule::Object => self.ensure(self.kind(r)?.has_fields()),
            TypeRule::ReadOf { object, field } => {
                let f = self.field(object, self.named(field)?)?;
                self.flows(r, f.read())
            }
            TypeRule::Places => self.ensure(matches!(
                self.kind(r)?,
                Kind::List { .. }
                    | Kind::Map { .. }
                    | Kind::Record { .. }
                    | Kind::Enum { .. }
                    | Kind::Case { .. }
                    | Kind::Error { .. }
            )),
            TypeRule::PlaceAt { root, path } | TypeRule::PlaceRead { root, path } => {
                let Operand::Path(p) = self.named(path)? else {
                    return Err(self.broken());
                };
                let end = self.walk(self.named_reg(root)?, p)?;
                self.flows(
                    r,
                    match (self.info.rule, end.field) {
                        (TypeRule::PlaceRead { .. }, Some(f)) => f.read(),
                        _ => end.ty,
                    },
                )
            }
            TypeRule::Enum => self.ensure(matches!(
                self.kind(r)?,
                Kind::PlainEnum { .. } | Kind::Enum { .. }
            )),
            TypeRule::Sum => {
                self.ensure(matches!(self.kind(r)?, Kind::AnyError | Kind::Enum { .. }))
            }
            TypeRule::ErrorValue => {
                self.ensure(matches!(self.kind(r)?, Kind::AnyError | Kind::Error { .. }))
            }
            TypeRule::Source => self.ensure(matches!(
                self.kind(r)?,
                Kind::Query { .. } | Kind::Stream { .. }
            )),
            TypeRule::ReaderOf(source) => {
                let s = self.value(self.named_reg(source)?)?;
                match d.ty {
                    RegType::Reader(t) => self.ensure(self.types().same_type(t, s.ty)),
                    _ => Err(self.broken()),
                }
            }
            TypeRule::Reader => self.ensure(matches!(d.ty, RegType::Reader(_))),
            TypeRule::MaybeItemOf(reader) => match self.decl(self.named_reg(reader)?)?.ty {
                RegType::Reader(t) => match self.kind_of(t)? {
                    Kind::Query { row: item } | Kind::Stream { item } => {
                        self.flows(r, item.or_null())
                    }
                    _ => Err(self.broken()),
                },
                _ => Err(self.broken()),
            },
            TypeRule::Cursor => self.ensure(d.ty == RegType::Cursor),
            TypeRule::Failure => self.ensure(d.ty == RegType::Failure),
            TypeRule::Mark => self.ensure(d.ty == RegType::Mark),
            TypeRule::Callee => self.function(r).map(drop),
            TypeRule::There
            | TypeRule::StrConst
            | TypeRule::TextParts
            | TypeRule::EntriesOf(_)
            | TypeRule::Made
            | TypeRule::FieldsOf(_)
            | TypeRule::Environment
            | TypeRule::CapturesOf(_)
            | TypeRule::BodyOf(_)
            | TypeRule::FieldIn(_)
            | TypeRule::OptionalFieldIn(_)
            | TypeRule::PathIn(_)
            | TypeRule::PathToOptional(_)
            | TypeRule::PathToHeld(_)
            | TypeRule::MemberOf(_)
            | TypeRule::ParamsOf(_)
            | TypeRule::ResultsOf(_)
            | TypeRule::DirectFunction
            | TypeRule::NativeParamsOf { .. }
            | TypeRule::NativeResultsOf { .. }
            | TypeRule::CallTypesOf(_)
            | TypeRule::DirectNative
            | TypeRule::SuspendingNative
            | TypeRule::ArgsOf(_)
            | TypeRule::ReturnOf(_)
            | TypeRule::Branches
            | TypeRule::PlanParamsOf(_)
            | TypeRule::PlanResultsOf(_)
            | TypeRule::DirectPlan
            | TypeRule::DirectContext
            | TypeRule::Returned => Err(self.broken()),
        }
    }

    /// The rule of a list of registers.
    fn regs(&self, rs: List<'a, Reg>) -> Result<(), Broken> {
        match self.info.rule {
            TypeRule::ElemOf(list) => {
                let elem = self.elem(list)?;
                rs.iter().try_for_each(|r| self.flows(r, elem))
            }
            TypeRule::CapturesOf(ty) => {
                let Kind::Closure { captures, .. } = self.kind_of(self.named_type(ty)?)? else {
                    return Err(self.broken());
                };
                count(captures.len(), rs.len())?;
                rs.iter()
                    .zip(captures)
                    .try_for_each(|(r, c)| self.flows(r, c.ty))
            }
            TypeRule::ResultsOf(f) => self.all_flow(rs.iter(), &self.signature(f)?.results),
            TypeRule::NativeResultsOf { native, types } => {
                let n = self.native(native)?;
                let Operand::Types(t) = self.named(types)? else {
                    return Err(self.broken());
                };
                let result = |nullable| {
                    t.result
                        .map(|ty| TyRef { ty, nullable })
                        .ok_or(self.broken())
                };
                let mut want = Vec::with_capacity(2);
                match n.result {
                    ResultShape::Void | ResultShape::Never => {}
                    ResultShape::Value(SlotType::Fixed(t)) => want.push(t),
                    ResultShape::Value(SlotType::Open { nullable }) => want.push(result(nullable)?),
                    ResultShape::Arg(a) => {
                        want.extend(a.resolve(t.type_args).ok_or(self.broken())?.value());
                    }
                    ResultShape::Receiver => want.push(result(false)?),
                    ResultShape::ReceiverAnd(_) => {
                        want.push(result(false)?);
                        want.extend(t.value.ok_or(self.broken())?.value());
                    }
                }
                self.all_flow(rs.iter(), &want)
            }
            TypeRule::ArgsOf(callee) => {
                let Kind::Function { params, .. } = self.function(self.named_reg(callee)?)? else {
                    return Err(self.broken());
                };
                self.all_flow(rs.iter(), params)
            }
            TypeRule::ReturnOf(callee) => {
                let Kind::Function { result, .. } = self.function(self.named_reg(callee)?)? else {
                    return Err(self.broken());
                };
                self.all_flow(rs.iter(), result.value().as_slice())
            }
            TypeRule::PlanParamsOf(p) => self.all_flow(rs.iter(), &self.plan(p)?.params),
            TypeRule::PlanResultsOf(p) => self.all_flow(rs.iter(), &self.plan(p)?.results),
            TypeRule::Returned => self.all_flow(rs.iter(), &self.scope.sig.results),
            _ => Err(self.broken()),
        }
    }

    /// The rule of a list of arguments, each read or moved.
    fn uses(&self, us: List<'a, Use>) -> Result<(), Broken> {
        match self.info.rule {
            TypeRule::ParamsOf(f) => {
                let params = &self.signature(f)?.params;
                count(params.len(), us.len())?;
                us.iter()
                    .zip(params)
                    .try_for_each(|(u, p)| self.argument(u, p.pass, Some(p.ty)))
            }
            TypeRule::NativeParamsOf { native, types } => {
                let n = self.native(native)?;
                let Operand::Types(t) = self.named(types)? else {
                    return Err(self.broken());
                };
                let mut args = us.iter();
                let mut expected = 0;
                for p in &n.params {
                    if p.form == ParamForm::TypeArg {
                        continue;
                    }
                    let ty = match p.ty {
                        ValueOf::Slot(SlotType::Fixed(t)) => Some(t),
                        ValueOf::Slot(SlotType::Open { .. }) => None,
                        ValueOf::Arg(a) => match a.resolve(t.type_args).ok_or(self.broken())? {
                            Ret::Value(t) => Some(t),
                            // It takes no word and has no argument.
                            Ret::Void | Ret::Never => continue,
                        },
                    };
                    expected += 1;
                    let Some(u) = args.next() else { continue };
                    self.argument(u, p.pass, ty)?;
                    let given = self.value(u.reg)?;
                    if let ValueOf::Slot(open @ SlotType::Open { .. }) = p.ty {
                        self.ensure(self.is_open(open, given))?;
                    }
                    let kind = self.kind_of(given.ty)?;
                    self.ensure(match p.form {
                        ParamForm::Receiver => {
                            let r = t.result.ok_or(self.broken())?;
                            self.types().same_type(r, given.ty)
                        }
                        ParamForm::Block => {
                            matches!(kind, Kind::Function { .. } | Kind::Closure { .. })
                        }
                        ParamForm::Job => matches!(kind, Kind::Str),
                        ParamForm::JobArgs | ParamForm::Contexts => {
                            matches!(kind, Kind::Record { .. })
                        }
                        // The object of a choice says which member it is of,
                        // and the declaration does not name them.
                        ParamForm::Ordinary | ParamForm::Choice | ParamForm::TypeArg => true,
                    })?;
                }
                count(expected, us.len())
            }
            _ => Err(self.broken()),
        }
    }

    /// Whether a value of this type is in a slot whose type the declaration
    /// leaves open: such a slot is a reference, and says whether it can be
    /// `null`.
    fn is_open(&self, slot: SlotType, t: TyRef) -> bool {
        matches!(slot, SlotType::Open { nullable } if nullable == t.nullable)
            && self.types().repr(t.ty) == Some(Repr::Ref)
    }

    /// An argument for a parameter that is passed so and has this type, if
    /// it is fixed.
    fn argument(&self, u: Use, pass: Pass, ty: Option<TyRef>) -> Result<(), Broken> {
        if let Some(t) = ty {
            self.flows(u.reg, t)?;
        }
        let counted = self
            .decl(u.reg)?
            .ty
            .is_counted(self.types())
            .ok_or(Broken::Missing)?;
        if u.moved == (counted && pass == Pass::Move) {
            Ok(())
        } else {
            Err(Broken::Pass(u.reg))
        }
    }

    fn part(&self, p: TextPart) -> Result<(), Broken> {
        match p {
            TextPart::Const(k) => {
                let t = self.scope.env.const_type(k).ok_or(Broken::Missing)?;
                self.ensure(t == TyRef::of(TypeId::STR))
            }
            TextPart::Value { reg, places } => {
                let t = self.value(reg)?;
                let places = match places {
                    None => true,
                    Some(n) => n <= 18 && matches!(self.kind_of(t.ty)?, Kind::Decimal),
                };
                let opaque = matches!(
                    self.kind_of(t.ty)?,
                    Kind::Opaque {
                        class: OpaqueClass::Data {
                            encodable: true,
                            constant_time: false,
                        },
                    }
                );
                self.ensure(!t.nullable && places && (opaque || self.is_read(t.ty)))
            }
        }
    }

    /// Whether `parse` reads values of a type: of a scalar one, of `str` or
    /// of an `id`. An opaque type is read by a function of its owner.
    fn is_read(&self, t: TypeId) -> bool {
        matches!(self.types().repr(t), Some(Repr::Scalar(_)))
            || matches!(self.types().kind(t), Some(Kind::Str | Kind::Id { .. }))
    }

    fn fields(&self, fs: List<'a, FieldInit>) -> Result<(), Broken> {
        let TypeRule::FieldsOf(ty) = self.info.rule else {
            return Err(self.broken());
        };
        let fields = self.kind_of(self.named_type(ty)?)?.fields();
        count(fields.len(), fs.len())?;
        for (init, f) in fs.iter().zip(fields) {
            match init {
                FieldInit::Value(r) => self.flows(r, f.ty)?,
                FieldInit::Absent => self.ensure(f.optional)?,
                FieldInit::Of { record, field } => {
                    let from = self.kind(record)?;
                    let g = from.fields().get(field.index()).ok_or(Broken::Missing)?;
                    self.ensure(
                        self.types().accepts_use(f.ty, g.ty) && (f.optional || !g.optional),
                    )?;
                }
            }
        }
        Ok(())
    }

    /// An operand that names something of the image.
    fn thing(&self, o: Operand<'a>) -> Result<(), Broken> {
        let env = self.scope.env;
        let there = |ok: bool| if ok { Ok(()) } else { Err(Broken::Missing) };
        // It is there, whatever the rule.
        match o {
            Operand::Type(t) => there(self.types().get(t).is_some())?,
            Operand::Const(k) => there(env.const_type(k).is_some())?,
            Operand::Let(l) => there(env.let_type(l).is_some())?,
            Operand::Context(c) => there(env.context(c).is_some())?,
            Operand::Func(f) => there(env.signature(f).is_some())?,
            Operand::Native(n) => there(env.native(n).is_some())?,
            Operand::Pattern(p) => there(env.has_pattern(p))?,
            Operand::Plan(p) => there(env.plan_sig(p).is_some())?,
            _ => {}
        }
        match (self.info.rule, o) {
            (TypeRule::There, _) => Ok(()),
            (TypeRule::StrConst, Operand::Const(k)) => {
                self.ensure(env.const_type(k) == Some(TyRef::of(TypeId::STR)))
            }
            (TypeRule::Made, Operand::Type(t)) => self.ensure(matches!(
                self.kind_of(t)?,
                Kind::Record { .. } | Kind::Case { .. } | Kind::Error { .. }
            )),
            (TypeRule::Environment, Operand::Type(t)) => {
                self.ensure(matches!(self.kind_of(t)?, Kind::Closure { .. }))
            }
            (TypeRule::MemberOf(value), Operand::Type(t)) => {
                let v = self.value(self.named_reg(value)?)?;
                let ok = match (self.kind_of(v.ty)?, self.kind_of(t)?) {
                    (Kind::AnyError, Kind::Error { .. }) => true,
                    (Kind::Enum { .. }, Kind::Case { parent, .. }) => *parent == v.ty,
                    _ => false,
                };
                self.ensure(ok)
            }
            (TypeRule::BodyOf(ty), Operand::Func(f)) => {
                let env_ty = self.named_type(ty)?;
                let Kind::Closure { function, .. } = self.kind_of(env_ty)? else {
                    return Err(self.broken());
                };
                let Kind::Function { params, result } = self.kind_of(*function)? else {
                    return Err(self.broken());
                };
                let sig = env.signature(f).ok_or(Broken::Missing)?;
                self.ensure(is_body(self.types(), sig, env_ty, params, *result))
            }
            (TypeRule::FieldIn(object), _) => self.field(object, o).map(drop),
            (TypeRule::OptionalFieldIn(object), _) => self.ensure(self.field(object, o)?.optional),
            (TypeRule::DirectFunction, Operand::Func(f)) => {
                self.ensure(env.signature(f).is_some_and(|s| !s.suspending))
            }
            (TypeRule::DirectNative, Operand::Native(n)) => {
                self.ensure(env.native(n).is_some_and(|n| !n.waits))
            }
            (TypeRule::SuspendingNative, Operand::Native(n)) => self.ensure(
                env.native(n)
                    .is_some_and(|n| !matches!(n.result, ResultShape::ReceiverAnd(_))),
            ),
            (TypeRule::DirectPlan, Operand::Plan(p)) => {
                self.ensure(env.plan_sig(p).is_some_and(|p| !p.waits))
            }
            (TypeRule::DirectContext, Operand::Context(c)) => {
                self.ensure(env.context(c).is_some_and(|(_, waits)| !waits))
            }
            (TypeRule::CallTypesOf(native), Operand::Types(t)) => {
                let n = self.native(native)?;
                let known = |r: Ret| r.value().is_none_or(|t| self.types().get(t.ty).is_some());
                there(
                    t.type_args.iter().chain(t.value).all(known)
                        && t.result.is_none_or(|r| self.types().get(r).is_some()),
                )?;
                let same = |t: Option<TypeId>, u: TyRef| {
                    t.is_some_and(|t| self.types().same_type(t, u.ty))
                };
                let same_ret = |a: Ret, b: Ret| match (a, b) {
                    (Ret::Value(a), Ret::Value(b)) => {
                        a.nullable == b.nullable && self.types().same_type(a.ty, b.ty)
                    }
                    (a, b) => a == b,
                };
                let ok = match n.result {
                    ResultShape::Void | ResultShape::Never => {
                        t.result.is_none() && t.value.is_none()
                    }
                    ResultShape::Value(SlotType::Fixed(u)) => {
                        same(t.result, u) && t.value.is_none()
                    }
                    ResultShape::Value(open @ SlotType::Open { nullable }) => {
                        t.value.is_none()
                            && t.result
                                .is_some_and(|ty| self.is_open(open, TyRef { ty, nullable }))
                    }
                    ResultShape::Arg(a) => {
                        t.value.is_none()
                            && match a.resolve(t.type_args) {
                                None => false,
                                Some(Ret::Value(u)) => same(t.result, u),
                                Some(Ret::Void | Ret::Never) => t.result.is_none(),
                            }
                    }
                    ResultShape::Receiver => t.result.is_some() && t.value == Some(Ret::Void),
                    ResultShape::ReceiverAnd(v) => {
                        t.result.is_some()
                            && match (v, t.value) {
                                (_, None) => false,
                                (ValueOf::Slot(SlotType::Fixed(u)), Some(v)) => {
                                    same_ret(v, Ret::Value(u))
                                }
                                (ValueOf::Slot(open @ SlotType::Open { .. }), Some(v)) => {
                                    v.value().is_some_and(|v| self.is_open(open, v))
                                }
                                (ValueOf::Arg(a), Some(v)) => {
                                    a.resolve(t.type_args).is_some_and(|a| same_ret(v, a))
                                }
                            }
                    }
                };
                self.ensure(ok)
            }
            _ => Err(self.broken()),
        }
    }

    fn elem(&self, list: &str) -> Result<TyRef, Broken> {
        match self.kind(self.named_reg(list)?)? {
            Kind::List { elem } => Ok(*elem),
            _ => Err(self.broken()),
        }
    }

    fn entry(&self, map: &str) -> Result<(TyRef, TyRef), Broken> {
        match self.kind(self.named_reg(map)?)? {
            Kind::Map { key, value } => Ok((*key, *value)),
            _ => Err(self.broken()),
        }
    }

    fn field(&self, object: &str, field: Operand<'a>) -> Result<&'x FieldDecl, Broken> {
        let Operand::Field(f) = field else {
            return Err(self.broken());
        };
        self.kind(self.named_reg(object)?)?
            .fields()
            .get(f.index())
            .ok_or(Broken::Missing)
    }

    fn signature(&self, name: &str) -> Result<&'x Signature, Broken> {
        match self.named(name)? {
            Operand::Func(f) => self.scope.env.signature(f).ok_or(Broken::Missing),
            _ => Err(self.broken()),
        }
    }

    fn native(&self, name: &str) -> Result<&'x NativeDecl, Broken> {
        match self.named(name)? {
            Operand::Native(n) => self.scope.env.native(n).ok_or(Broken::Missing),
            _ => Err(self.broken()),
        }
    }

    fn plan(&self, name: &str) -> Result<&'x PlanSig, Broken> {
        match self.named(name)? {
            Operand::Plan(p) => self.scope.env.plan_sig(p).ok_or(Broken::Missing),
            _ => Err(self.broken()),
        }
    }

    /// The function type of a function value.
    fn function(&self, r: Reg) -> Result<&'x Kind, Broken> {
        match self.kind(r)? {
            k @ Kind::Function { .. } => Ok(k),
            Kind::Closure { function, .. } => match self.kind_of(*function)? {
                k @ Kind::Function { .. } => Ok(k),
                _ => Err(self.broken()),
            },
            _ => Err(self.broken()),
        }
    }

    /// The place that a path leads to.
    fn walk(&self, root: Reg, path: List<'a, Step>) -> Result<Place<'x>, Broken> {
        let mut at = Place {
            ty: self.value(root)?,
            field: None,
        };
        let n = path.len();
        self.ensure(n > 0)?;
        for (i, step) in path.iter().enumerate() {
            let last = i + 1 == n;
            let kind = self.kind_of(at.ty.ty)?;
            at = match (step, kind) {
                (
                    Step::Field(f),
                    Kind::Record { fields, .. }
                    | Kind::Case { fields, .. }
                    | Kind::Error { fields, .. },
                ) => {
                    let f = fields.get(f.index()).ok_or(Broken::Missing)?;
                    Place {
                        ty: f.ty,
                        field: Some(f),
                    }
                }
                (Step::Index { at: r, .. }, Kind::List { elem }) => {
                    self.ensure(self.value(r)? == TyRef::of(TypeId::INT))?;
                    Place {
                        ty: *elem,
                        field: None,
                    }
                }
                (Step::Key(r), Kind::Map { key, value }) if last => {
                    self.ensure(self.types().accepts_use(*key, self.value(r)?))?;
                    Place {
                        ty: *value,
                        field: None,
                    }
                }
                (Step::Case(t), Kind::Enum { .. }) if !last => {
                    let Kind::Case { parent, .. } = self.kind_of(t)? else {
                        return Err(self.broken());
                    };
                    self.ensure(*parent == at.ty.ty)?;
                    Place {
                        ty: TyRef::of(t),
                        field: None,
                    }
                }
                _ => return Err(self.broken()),
            };
        }
        Ok(at)
    }

    /// Whether the registers of an operand are held as it needs.
    fn holds(&self, o: Operand<'a>) -> Result<(), Broken> {
        let takes = |r: Reg| match self.decl(r)?.hold {
            Hold::Borrowed(_) => Err(Broken::NoCount(r)),
            Hold::Owned | Hold::Plain => Ok(()),
        };
        let owned = |r: Reg| match self.decl(r)?.hold {
            Hold::Owned => Ok(()),
            Hold::Borrowed(_) | Hold::Plain => Err(Broken::NoCount(r)),
        };
        match (self.info.access, o) {
            (Access::Take | Access::Update, Operand::Reg(r)) => takes(r),
            (Access::Take, Operand::Regs(rs)) => rs.iter().try_for_each(takes),
            (Access::Take, Operand::Fields(fs)) => fs.iter().try_for_each(|f| match f {
                FieldInit::Value(r) => takes(r),
                FieldInit::Absent | FieldInit::Of { .. } => Ok(()),
            }),
            (Access::Take, Operand::Pairs(ps)) => ps
                .iter()
                .try_for_each(|p| takes(p.key).and_then(|()| takes(p.value))),
            (Access::Move, Operand::Reg(r)) => owned(r),
            (Access::Choose, Operand::Use(u)) if u.moved => owned(u.reg),
            (Access::Choose, Operand::Uses(us)) => {
                us.iter().filter(|u| u.moved).try_for_each(|u| owned(u.reg))
            }
            (Access::Write(g) | Access::WriteOnFirst(g), Operand::Reg(r)) => self.gives(r, g),
            (Access::Write(g) | Access::WriteOnFirst(g), Operand::Regs(rs)) => {
                rs.iter().try_for_each(|r| self.gives(r, g))
            }
            _ => Ok(()),
        }
    }

    /// Whether a register that is written is held as what it receives.
    fn gives(&self, r: Reg, gives: Gives) -> Result<(), Broken> {
        let hold = self.decl(r)?.hold;
        if hold == Hold::Plain {
            return Ok(());
        }
        let source = match gives {
            Gives::Count => None,
            Gives::Frozen => {
                return match hold {
                    Hold::Borrowed(_) => Ok(()),
                    _ => Err(Broken::NotBorrowed(r)),
                };
            }
            Gives::PartOf(name) => Some(self.named_reg(name)?),
            Gives::Follows(name) => match self.named(name)? {
                Operand::Use(u) if u.moved => None,
                Operand::Use(u) => Some(u.reg),
                _ => return Err(Broken::Missing),
            },
        };
        let Some(source) = source else {
            return match hold {
                Hold::Owned => Ok(()),
                _ => Err(Broken::NotOwned(r)),
            };
        };
        let Hold::Borrowed(owner) = hold else {
            return Err(Broken::NotBorrowed(r));
        };
        let root = match self.decl(source)?.hold {
            Hold::Owned => Some(source),
            Hold::Borrowed(o) => o,
            Hold::Plain => return Err(self.broken()),
        };
        match root {
            Some(from) if owner != Some(from) => Err(Broken::Owner { reg: r, from }),
            _ => Ok(()),
        }
    }
}

fn count(expected: usize, given: usize) -> Result<(), Broken> {
    if expected == given {
        Ok(())
    } else {
        Err(Broken::Count { expected, given })
    }
}

/// Whether a function with this signature can be what a function value of
/// the environment `env` runs: the function object first, then the
/// parameters of the function type, all borrowed, and its result.
pub fn is_body(
    types: &TypeTable,
    sig: &Signature,
    env: TypeId,
    params: &[TyRef],
    result: Ret,
) -> bool {
    let Some((first, rest)) = sig.params.split_first() else {
        return false;
    };
    first.ty == TyRef::of(env)
        && sig.params.iter().all(|p| p.pass == Pass::Borrow)
        && rest.len() == params.len()
        && rest
            .iter()
            .zip(params)
            .all(|(p, t)| types.accepts_use(p.ty, *t))
        && match (&*sig.results, result) {
            ([], Ret::Void | Ret::Never) => true,
            ([r], Ret::Value(t)) => types.accepts_use(t, *r),
            _ => false,
        }
}
