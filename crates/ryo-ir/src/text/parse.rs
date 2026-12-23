//! The parser.

use core::ops::Range;
use std::collections::BTreeSet;

use ryo_base::Position;

use super::error::{ParseError, ParseErrorKind as K};
use super::print::{is_written, kind_word};
use super::scan::{Result, Scan};
use crate::image::ImageErrorKind;
use crate::lir::abi::{CallTypes, FaultKind, Pass};
use crate::lir::builder::{BuildError, FuncBuilder};
use crate::lir::func::{
    BadFunction, Block, FuncKind, Function, Handler, HandlerKind, Inlined, MAX_PARAMS, MAX_REGS,
    MAX_RESULTS, Param, Parts, Pos, Signature, Site,
};
use crate::lir::id::{
    BlockId, ConstId, ContextId, FieldId, FuncId, HandlerId, InlineId, LetId, NativeId, PatternId,
    PlanId, Reg, SourceId, TypeId,
};
use crate::lir::inst::{Inst, Op};
use crate::lir::limits::Counts;
use crate::lir::operand::{Branch, CheckMode, FieldInit, Operand, Pair, Step, TextPart};
use crate::lir::reg::{Hold, RegDecl, RegType, Use};
use crate::lir::rules::Env;
use crate::lir::sets::{RegSet, RegSets, RegSetsWriter};
use crate::lir::table::OperandInfo;
use crate::lir::ty::{Ret, TyRef, TypeTable};
use crate::lir::wire::{Bytes, List};

/// Reads the functions of a text, in its order, each with its id, ready for
/// [`ImageBuilder::define`](crate::image::ImageBuilder::define). `env` is the
/// image that they become a part of: its types and constants are there, and
/// its functions are declared.
///
/// A function that is given back has the form that
/// [`Image::read`](crate::image::Image::read) asks for, but for the numbers
/// of files, of which an [`Env`] knows nothing. Whether its types, its flow
/// and its maps are right is not looked at: that is
/// [`crate::verify`]'s.
pub fn parse(
    text: &str,
    env: &impl Env,
) -> core::result::Result<Vec<(FuncId, Function)>, ParseError> {
    functions(text, env, false, |env, draft| {
        let at = draft.at;
        let error = |e| (at, K::Form(e));
        draft.function(env).map_err(error)
    })
}

/// Reads functions that are written by hand: the same text without maps. They
/// are built by a [`FuncBuilder`], which refuses what is ill-formed and
/// computes the maps. A block or a handler that nothing reaches is left out,
/// and those after it change their numbers.
pub fn assemble(
    text: &str,
    env: &impl Env,
) -> core::result::Result<Vec<(FuncId, Function)>, ParseError> {
    functions(text, env, true, |env, draft| draft.build(env))
}

fn functions<E: Env>(
    text: &str,
    env: &E,
    by_hand: bool,
    make: impl Fn(&E, Draft) -> Result<Function>,
) -> core::result::Result<Vec<(FuncId, Function)>, ParseError> {
    let mut p = Parser {
        s: Scan::new(text),
        env,
        by_hand,
        lists: Lists::default(),
        seen: BTreeSet::new(),
    };
    let mut all = Vec::new();
    let result = loop {
        match p.next() {
            Ok(None) => break Ok(all),
            Ok(Some(draft)) => {
                let id = draft.id;
                match make(env, draft) {
                    Ok(f) => all.push((id, f)),
                    Err(e) => break Err(e),
                }
            }
            Err(e) => break Err(e),
        }
    };
    result.map_err(|e| p.s.error(e))
}

/// A function as its text gives it.
struct Draft {
    id: FuncId,
    /// Where `fn` stands.
    at: usize,
    name: String,
    kind: FuncKind,
    pos: Pos,
    sig: Signature,
    regs: Vec<RegDecl>,
    /// Where the declaration of each parameter's register stands.
    params: Vec<usize>,
    inlined: Vec<Inlined>,
    handlers: Vec<Handler>,
    kept: Sets,
    /// For each block, how many instructions come before it.
    blocks: Vec<usize>,
    code: Vec<u8>,
    sites: Vec<Site>,
    owned: Sets,
    live: Sets,
    /// Where each instruction stands. Only [`Draft::build`] asks.
    insts: Vec<usize>,
}

impl Draft {
    fn function(self, env: &impl Env) -> core::result::Result<Function, ImageErrorKind> {
        let mut f = Function::from_parts(Parts {
            name: self.name.into(),
            kind: self.kind,
            pos: self.pos,
            sig: self.sig,
            regs: self.regs.into(),
            blocks: vec![Block { start: 0, site: 0 }; self.blocks.len()].into(),
            code: self.code.into(),
            handlers: self.handlers.into(),
            sites: self.sites.into(),
            inlined: self.inlined.into(),
            owned: self.owned.finish(),
            live: self.live.finish(),
            kept: self.kept.finish(),
        });
        // The parser has compared the indices with what `env` has.
        let all = Counts {
            files: u32::MAX,
            types: u32::MAX,
            funcs: u32::MAX,
            consts: u32::MAX,
            lets: u32::MAX,
            contexts: u32::MAX,
            natives: u32::MAX,
            patterns: u32::MAX,
            plans: u32::MAX,
        };
        match f.check(&all, env.types()) {
            Ok(()) => Ok(f),
            Err(BadFunction::Malformed(m)) => Err(ImageErrorKind::Malformed(m)),
            Err(BadFunction::Index(what, found)) => Err(ImageErrorKind::Index { what, found }),
            Err(BadFunction::Order(what)) => Err(ImageErrorKind::Structure(what)),
        }
    }

    fn build(self, env: &impl Env) -> Result<Function> {
        for (i, (p, at)) in self.sig.params.iter().zip(&self.params).enumerate() {
            let hold = match (RegType::Value(p.ty).is_counted(env.types()), p.pass) {
                (Some(true), Pass::Move) => Hold::Owned,
                (Some(true), Pass::Borrow) => Hold::Borrowed(None),
                _ => Hold::Plain,
            };
            if self.regs.get(i).is_some_and(|r| r.hold != hold) {
                return Err((*at, K::Held(Reg(i as u32))));
            }
        }
        let n_params = self.sig.params.len();
        let mut f = FuncBuilder::new(env, self.name, self.kind, self.pos, self.sig);
        for r in self.regs.iter().skip(n_params) {
            f.reg(*r);
        }
        (1..self.blocks.len()).for_each(|_| {
            f.block();
        });
        for x in &self.inlined {
            f.inline(x.func, x.call);
        }
        for h in &self.handlers {
            f.handler(h.kind, h.entry, h.failure, h.outer);
        }
        let mut code = Bytes::new(&self.code);
        let mut sites = self.sites.iter();
        let mut n = 0;
        for b in 0..self.blocks.len() {
            f.start(BlockId(b as u32));
            let end = self.blocks.get(b + 1).copied();
            while !code.is_end() && Some(n) != end {
                let Ok(inst) = Inst::decode(&mut code) else {
                    // It was encoded from an instruction.
                    return Err((self.at, K::Expected("an instruction")));
                };
                if inst.info().is_site()
                    && let Some(s) = sites.next()
                {
                    f.protect(s.handler);
                    f.at(s.pos);
                }
                f.push(inst);
                n += 1;
            }
        }
        f.finish(env).map_err(|e: BuildError| {
            let place = e.place.and_then(|(b, i)| {
                let first = *self.blocks.get(b.index())?;
                self.insts.get(first + i as usize)
            });
            (place.copied().unwrap_or(self.at), K::Build(Box::new(e)))
        })
    }
}

/// The sets of one map while they are read. A set is made from the one before
/// it, with which it shares what is equal, so that packing it costs what the
/// two differ in; reading it costs its length.
struct Sets {
    out: RegSetsWriter,
    set: RegSet,
    last: Vec<Reg>,
}

impl Sets {
    fn new(registers: usize) -> Sets {
        let empty = RegSet::new(registers);
        Sets {
            out: RegSetsWriter::new(&empty),
            set: empty,
            last: Vec::new(),
        }
    }

    /// `next` is in ascending order. It is given back as room for another.
    fn push(&mut self, next: Vec<Reg>) -> Vec<Reg> {
        let (mut old, mut new) = (self.last.iter().peekable(), next.iter().peekable());
        loop {
            match (old.peek(), new.peek()) {
                (Some(a), Some(b)) if a == b => {
                    old.next();
                    new.next();
                }
                (Some(a), b) if b.is_none_or(|b| a < b) => {
                    self.set.remove(**a);
                    old.next();
                }
                (_, Some(b)) => {
                    self.set.insert(**b);
                    new.next();
                }
                (_, None) => break,
            }
        }
        self.out.push(&self.set);
        core::mem::replace(&mut self.last, next)
    }

    fn finish(self) -> RegSets {
        self.out.finish()
    }
}

/// Indices that were named before the last of their kind stood in the text.
/// An index is compared with the number of all of them at the end. The first
/// that is too large is larger than all before it, so only those that were
/// the largest so far are kept.
#[derive(Default)]
struct Ahead(Vec<(u32, usize)>);

impl Ahead {
    fn name(&mut self, n: u32, at: usize) {
        if self.0.last().is_none_or(|(most, _)| n > *most) {
            self.0.push((n, at));
        }
    }

    fn check(&self, what: &'static str, count: usize) -> Result<()> {
        match self.0.iter().find(|(n, _)| *n as usize >= count) {
            Some(&(found, at)) => Err((at, K::Index { what, found })),
            None => Ok(()),
        }
    }
}

/// An operand while the instruction is read: its elements are in [`Lists`].
#[derive(Clone)]
enum Given {
    One(Operand<'static>),
    Regs(Range<usize>),
    Uses(Range<usize>),
    Parts(Range<usize>),
    Fields(Range<usize>),
    Pairs(Range<usize>),
    Path(Range<usize>),
    Branches(Range<usize>),
    Blocks(Range<usize>),
    Types {
        args: Range<usize>,
        result: Option<TypeId>,
        value: Option<Ret>,
    },
}

/// The elements of the operands of one instruction, by their kind. The room
/// is used again for the next.
#[derive(Default)]
struct Lists {
    regs: Vec<Reg>,
    uses: Vec<Use>,
    parts: Vec<TextPart>,
    fields: Vec<FieldInit>,
    pairs: Vec<Pair>,
    steps: Vec<Step>,
    branches: Vec<Branch>,
    blocks: Vec<BlockId>,
    rets: Vec<Ret>,
    given: Vec<Given>,
}

impl Lists {
    fn clear(&mut self) {
        self.regs.clear();
        self.uses.clear();
        self.parts.clear();
        self.fields.clear();
        self.pairs.clear();
        self.steps.clear();
        self.branches.clear();
        self.blocks.clear();
        self.rets.clear();
        self.given.clear();
    }

    fn operand(&self, given: &Given) -> Operand<'_> {
        let of = |r: &Range<usize>| r.clone();
        match given {
            Given::One(o) => *o,
            Given::Regs(r) => Operand::Regs(List::of(&self.regs[of(r)])),
            Given::Uses(r) => Operand::Uses(List::of(&self.uses[of(r)])),
            Given::Parts(r) => Operand::Parts(List::of(&self.parts[of(r)])),
            Given::Fields(r) => Operand::Fields(List::of(&self.fields[of(r)])),
            Given::Pairs(r) => Operand::Pairs(List::of(&self.pairs[of(r)])),
            Given::Path(r) => Operand::Path(List::of(&self.steps[of(r)])),
            Given::Branches(r) => Operand::Branches(List::of(&self.branches[of(r)])),
            Given::Blocks(r) => Operand::Blocks(List::of(&self.blocks[of(r)])),
            Given::Types {
                args,
                result,
                value,
            } => Operand::Types(CallTypes {
                type_args: List::of(&self.rets[of(args)]),
                result: *result,
                value: *value,
            }),
        }
    }
}

/// The code of an instruction of which every operand is the number 0, or a
/// list without elements.
const ZEROS: usize = 64;

/// Which case each operand of an instruction has. The table has the operands'
/// names and rules and not their cases, so an instruction is made that has
/// them: every operand has a value that is packed as zeros.
fn cases(op: Op, code: &mut [u8; ZEROS]) -> Option<Inst<'_>> {
    code[0] = op as u8;
    Inst::decode(&mut Bytes::new(code)).ok()
}

struct Parser<'t, 'e, E> {
    s: Scan<'t>,
    env: &'e E,
    /// Whether the text is for [`assemble`].
    by_hand: bool,
    lists: Lists,
    /// The functions read so far.
    seen: BTreeSet<FuncId>,
}

/// What the lines of a function name.
struct Names {
    regs: Vec<RegDecl>,
    handlers: usize,
    inlined: usize,
    blocks: Ahead,
}

impl Names {
    fn is_owned(&self, r: Reg) -> bool {
        let decl = self.regs.get(r.index());
        decl.is_some_and(|d| d.hold == Hold::Owned)
    }
}

impl<E: Env> Parser<'_, '_, E> {
    fn types(&self) -> &TypeTable {
        self.env.types()
    }

    /// The next function, if there is one.
    fn next(&mut self) -> Result<Option<Draft>> {
        self.s.empty_lines()?;
        if self.s.is_end() {
            return Ok(None);
        }
        let at = self.s.place();
        if !self.s.eat_word("fn") {
            return self.s.expected("a function");
        }
        let (id, name, kind, pos, sig) = self.head()?;
        self.s.end_of_line()?;
        let (regs, params) = self.regs(&sig)?;
        let mut names = Names {
            regs,
            handlers: 0,
            inlined: 0,
            blocks: Ahead::default(),
        };
        let inlined = self.inlined(&mut names)?;
        let mut d = Draft {
            id,
            at,
            name,
            kind,
            pos,
            sig,
            regs: Vec::new(),
            params,
            inlined,
            handlers: Vec::new(),
            kept: Sets::new(names.regs.len()),
            blocks: Vec::new(),
            code: Vec::new(),
            sites: Vec::new(),
            owned: Sets::new(names.regs.len()),
            live: Sets::new(names.regs.len()),
            insts: Vec::new(),
        };
        self.handlers(&mut names, &mut d)?;
        self.blocks(&mut names, &mut d)?;
        names.blocks.check("block", d.blocks.len())?;
        d.regs = names.regs;
        Ok(Some(d))
    }

    /// What stands on the first line, after `fn`.
    fn head(&mut self) -> Result<(FuncId, String, FuncKind, Pos, Signature)> {
        let at = self.s.place();
        let id = self.func()?;
        if !self.seen.insert(id) {
            return Err((at, K::Again(id)));
        }
        let name = self.s.quoted()?;
        let kind = [
            FuncKind::Function,
            FuncKind::Lambda,
            FuncKind::Let,
            FuncKind::Context,
            FuncKind::Entry,
            FuncKind::Added,
        ];
        let Some(kind) = kind.into_iter().find(|k| self.s.eat_word(kind_word(*k))) else {
            return self.s.expected("a kind of function");
        };
        let pos = self.pos(0)?;
        let at = self.s.place();
        let suspending = self.s.eat_word("suspending");
        if !suspending && !self.s.eat_word("direct") {
            return self.s.expected("`direct` or `suspending`");
        }
        let list = self.s.place();
        let mut params = Vec::new();
        self.list("(", ")", |p| {
            let ty = p.ty_ref()?;
            let pass = if p.s.eat_word("borrow") {
                Pass::Borrow
            } else if p.s.eat_word("move") {
                Pass::Move
            } else {
                return p.s.expected("`borrow` or `move`");
            };
            params.push(Param { ty, pass });
            // One more than any function has is enough to refuse it.
            if params.len() > MAX_PARAMS {
                return Err((list, K::TooMany("parameters")));
            }
            Ok(())
        })?;
        self.s.mark("->")?;
        let after = self.s.place();
        let mut results = Vec::new();
        self.list("(", ")", |p| {
            results.push(p.ty_ref()?);
            if results.len() > MAX_RESULTS {
                return Err((after, K::TooMany("results")));
            }
            Ok(())
        })?;
        let sig = Signature {
            params: params.into(),
            results: results.into(),
            suspending,
        };
        if !sig.params_fit(self.types()) {
            return Err((list, K::TooMany("parameters")));
        }
        if self.env.signature(id) != Some(&sig) {
            return Err((at, K::Signature));
        }
        Ok((id, name, kind, pos, sig))
    }

    /// The registers, and where those of the parameters stand.
    fn regs(&mut self, sig: &Signature) -> Result<(Vec<RegDecl>, Vec<usize>)> {
        let mut regs = Vec::new();
        let mut params = Vec::new();
        let mut owners = Ahead::default();
        loop {
            self.s.empty_lines()?;
            let param = sig.params.get(regs.len());
            let is_this = |p: &Param, r: &RegDecl| r.ty == RegType::Value(p.ty);
            let missing = K::ParamRegister(Reg(regs.len() as u32));
            if !self.s.is_index("r") {
                if param.is_some() {
                    return Err((self.s.place(), missing));
                }
                owners.check("register", regs.len())?;
                return Ok((regs, params));
            }
            let at = self.next_number("r", "register", regs.len())?;
            if regs.len() >= MAX_REGS {
                return Err((at, K::TooMany("registers")));
            }
            self.s.mark(":")?;
            let decl = self.decl(&mut owners)?;
            if let Some(p) = param {
                if !is_this(p, &decl) {
                    return Err((at, missing));
                }
                params.push(at);
            }
            regs.push(decl);
            self.s.end_of_line()?;
        }
    }

    fn decl(&mut self, owners: &mut Ahead) -> Result<RegDecl> {
        let hold = if self.s.eat_word("own") {
            Hold::Owned
        } else if self.s.eat_word("ref") {
            if self.s.eat("(") {
                let at = self.s.place();
                let owner = self.s.index("r", "a register")?;
                owners.name(owner, at);
                self.s.mark(")")?;
                Hold::Borrowed(Some(Reg(owner)))
            } else {
                Hold::Borrowed(None)
            }
        } else {
            Hold::Plain
        };
        let ty = if self.s.eat_word("failure") {
            RegType::Failure
        } else if self.s.eat_word("mark") {
            RegType::Mark
        } else if self.s.eat_word("cursor") {
            RegType::Cursor
        } else if self.s.eat_word("reader") {
            self.s.mark("(")?;
            let ty = self.ty()?;
            self.s.mark(")")?;
            RegType::Reader(ty)
        } else {
            RegType::Value(self.ty_ref()?)
        };
        Ok(RegDecl { ty, hold })
    }

    fn inlined(&mut self, names: &mut Names) -> Result<Vec<Inlined>> {
        let mut all = Vec::new();
        loop {
            self.s.empty_lines()?;
            if !self.s.is_index("i") {
                names.inlined = all.len();
                return Ok(all);
            }
            self.next_number("i", "inlined call", all.len())?;
            self.s.mark(":")?;
            let func = self.func()?;
            self.s.mark("@")?;
            let call = self.pos(all.len())?;
            all.push(Inlined { func, call });
            self.s.end_of_line()?;
        }
    }

    fn handlers(&mut self, names: &mut Names, d: &mut Draft) -> Result<()> {
        loop {
            self.s.empty_lines()?;
            if !self.s.is_index("h") {
                return Ok(());
            }
            self.next_number("h", "handler", names.handlers)?;
            self.s.mark(":")?;
            let kind = if self.s.eat_word("cleanup") {
                HandlerKind::Cleanup
            } else if self.s.eat_word("catch") {
                HandlerKind::Catch {
                    faults: self.s.eat_word("faults"),
                }
            } else {
                return self.s.expected("a kind of handler");
            };
            let entry = self.block(names)?;
            let failure = self.reg(names)?;
            let outer = if self.s.eat_word("outer") {
                Some(self.handler(names)?)
            } else {
                None
            };
            let kept = self.map(names, "keeps", true)?;
            self.lists.regs = d.kept.push(kept);
            d.handlers.push(Handler {
                kind,
                entry,
                failure,
                outer,
            });
            names.handlers += 1;
            self.s.end_of_line()?;
        }
    }

    fn blocks(&mut self, names: &mut Names, d: &mut Draft) -> Result<()> {
        // The last block and where it stands, until an instruction ends it.
        let mut open = None;
        let mut insts = 0;
        loop {
            self.s.empty_lines()?;
            let at = self.s.place();
            let is_block = self.s.is_index("b");
            if is_block || self.s.is_end() || self.s.eat_word("fn") {
                if let Some((b, at)) = open {
                    return Err((at, K::NoEnd(b)));
                }
                if !is_block {
                    self.s.back(at);
                    let none = d.blocks.is_empty();
                    return if none {
                        Err((d.at, K::NoBlock))
                    } else {
                        Ok(())
                    };
                }
                self.next_number("b", "block", d.blocks.len())?;
                open = Some((BlockId(d.blocks.len() as u32), at));
                d.blocks.push(insts);
                self.s.mark(":")?;
            } else {
                match open {
                    None if d.blocks.is_empty() => return self.s.expected("a block"),
                    None => return Err((at, K::AfterEnd)),
                    Some(_) => {}
                }
                if self.inst(names, d)? {
                    open = None;
                }
                insts += 1;
                if self.by_hand {
                    d.insts.push(at);
                }
            }
            self.s.end_of_line()?;
        }
    }

    /// The line of an instruction, and whether it ends the block.
    fn inst(&mut self, names: &mut Names, d: &mut Draft) -> Result<bool> {
        self.lists.clear();
        let start = self.s.place();
        if self.s.is_index("r") {
            loop {
                let r = self.reg(names)?;
                self.lists.regs.push(r);
                if !self.s.eat(",") {
                    break;
                }
            }
            self.s.mark("=")?;
        }
        let at = self.s.place();
        let Some(op) = Op::from_name(self.s.word()) else {
            return Err((at, K::Instruction));
        };
        let info = op.info();
        let written = self.lists.regs.len();
        let mut code = [0; ZEROS];
        let Some(cases) = cases(op, &mut code) else {
            return Err((at, K::Instruction));
        };
        let (mut taken, mut result, mut first) = (0, Ok(()), true);
        cases.for_each_operand(|info, case| {
            if result.is_err() {
                return;
            }
            let given = if is_written(info.access) {
                // Registers that are written, as one operand, are all that
                // the instruction writes.
                let n = match case {
                    Operand::Regs(_) => written - taken,
                    _ => 1,
                };
                let range = taken..taken + n;
                taken += n;
                match self.lists.regs.get(range.clone()) {
                    Some(&[r]) if !matches!(case, Operand::Regs(_)) => {
                        Ok(Given::One(Operand::Reg(r)))
                    }
                    Some(_) => Ok(Given::Regs(range)),
                    None => Err((start, K::Results)),
                }
            } else {
                let comma = if core::mem::take(&mut first) {
                    Ok(())
                } else {
                    self.s.mark(",")
                };
                comma.and_then(|()| self.operand(names, info, case))
            };
            match given {
                Ok(given) => self.lists.given.push(given),
                Err(e) => result = Err(e),
            }
        });
        result?;
        if taken != written {
            return Err((start, K::Results));
        }
        let given = self.lists.given.iter();
        let operands: Vec<_> = given.map(|g| self.lists.operand(g)).collect();
        let Some(inst) = Inst::from_operands(op, &operands) else {
            return Err((at, K::Instruction));
        };
        inst.encode(&mut d.code);
        if info.is_site() {
            self.site(names, d, info.waits_in(d.sig.suspending))?;
        } else if !self.s.is_line_end() {
            let at = self.s.place();
            let of_a_site = self.s.eat("@")
                || self.s.is_index("h")
                || matches!(self.s.word(), "owned" | "live");
            return Err(if of_a_site {
                (at, K::NotASite)
            } else {
                (at, K::Expected("the end of the line"))
            });
        }
        Ok(info.ends)
    }

    /// What follows an instruction that is a site.
    fn site(&mut self, names: &mut Names, d: &mut Draft, waits: bool) -> Result<()> {
        if !self.s.eat("@") {
            let kind = if self.s.is_line_end() || self.s.is_index("h") {
                K::NoPosition
            } else {
                K::Expected("@")
            };
            return Err((self.s.place(), kind));
        }
        let pos = self.pos(names.inlined)?;
        let handler = if self.s.is_index("h") {
            Some(self.handler(names)?)
        } else {
            None
        };
        d.sites.push(Site {
            at: 0,
            handler,
            pos,
            wait: None,
        });
        let owned = self.map(names, "owned", true)?;
        self.lists.regs = d.owned.push(owned);
        let at = self.s.place();
        let is_there = self.s.eat_word("live");
        self.s.back(at);
        if waits {
            let live = self.map(names, "live", false)?;
            self.lists.regs = d.live.push(live);
        } else if is_there {
            return Err((at, K::NotWaiting));
        }
        Ok(())
    }

    /// A map: nothing, or its name and registers.
    fn map(&mut self, names: &Names, name: &str, owned: bool) -> Result<Vec<Reg>> {
        let mut set = core::mem::take(&mut self.lists.regs);
        set.clear();
        let at = self.s.place();
        if !self.s.eat_word(name) {
            return Ok(set);
        }
        if self.by_hand {
            return Err((at, K::Map));
        }
        self.list("(", ")", |p| {
            let at = p.s.place();
            let r = p.reg(names)?;
            if set.last().is_some_and(|last| *last >= r) {
                return Err((at, K::Unordered(r)));
            }
            if owned && !names.is_owned(r) {
                return Err((at, K::NotOwned(r)));
            }
            set.push(r);
            Ok(())
        })?;
        Ok(set)
    }

    /// Elements with commas between them.
    fn list(
        &mut self,
        open: &'static str,
        close: &'static str,
        mut element: impl FnMut(&mut Self) -> Result<()>,
    ) -> Result<()> {
        self.s.mark(open)?;
        if self.s.eat(close) {
            return Ok(());
        }
        loop {
            element(self)?;
            if !self.s.eat(",") {
                return self.s.mark(close);
            }
        }
    }

    /// The same, of elements that go into one of the lists.
    fn elements<T>(
        &mut self,
        (open, close): (&'static str, &'static str),
        of: fn(&mut Lists) -> &mut Vec<T>,
        mut element: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Range<usize>> {
        let start = of(&mut self.lists).len();
        self.list(open, close, |p| {
            let x = element(p)?;
            of(&mut p.lists).push(x);
            Ok(())
        })?;
        Ok(start..of(&mut self.lists).len())
    }

    /// An operand of the case that `case` has.
    fn operand(
        &mut self,
        names: &mut Names,
        info: &'static OperandInfo,
        case: Operand<'_>,
    ) -> Result<Given> {
        const ROUND: (&str, &str) = ("(", ")");
        const SQUARE: (&str, &str) = ("[", "]");
        const CURLY: (&str, &str) = ("{", "}");
        let env = self.env;
        Ok(Given::One(match case {
            Operand::Reg(_) => Operand::Reg(self.reg(names)?),
            Operand::Use(_) => Operand::Use(self.reg_use(names)?),
            Operand::Regs(_) => {
                let regs = self.elements(ROUND, |l| &mut l.regs, |p| p.reg(names))?;
                return Ok(Given::Regs(regs));
            }
            Operand::Uses(_) => {
                let uses = self.elements(ROUND, |l| &mut l.uses, |p| p.reg_use(names))?;
                return Ok(Given::Uses(uses));
            }
            Operand::Parts(_) => {
                let parts = self.elements(SQUARE, |l| &mut l.parts, |p| p.text_part(names))?;
                return Ok(Given::Parts(parts));
            }
            Operand::Fields(_) => {
                let fields = self.elements(CURLY, |l| &mut l.fields, |p| p.field_init(names))?;
                return Ok(Given::Fields(fields));
            }
            Operand::Pairs(_) => {
                let pairs = self.elements(
                    CURLY,
                    |l| &mut l.pairs,
                    |p| {
                        let key = p.reg(names)?;
                        p.s.mark(":")?;
                        let value = p.reg(names)?;
                        Ok(Pair { key, value })
                    },
                )?;
                return Ok(Given::Pairs(pairs));
            }
            Operand::Branches(_) => {
                let branches = self.elements(
                    SQUARE,
                    |l| &mut l.branches,
                    |p| {
                        let first = p.reg(names)?;
                        Ok(if p.s.eat("=") {
                            Branch {
                                body: p.reg(names)?,
                                result: Some(first),
                            }
                        } else {
                            Branch {
                                body: first,
                                result: None,
                            }
                        })
                    },
                )?;
                return Ok(Given::Branches(branches));
            }
            Operand::Blocks(_) => {
                let blocks = self.elements(SQUARE, |l| &mut l.blocks, |p| p.block(names))?;
                return Ok(Given::Blocks(blocks));
            }
            Operand::Path(_) => return self.path(names),
            Operand::Types(_) => return self.call_types(),
            Operand::Block(_) => Operand::Block(self.block(names)?),
            Operand::Type(_) => Operand::Type(self.ty()?),
            Operand::Field(_) => Operand::Field(FieldId(self.s.index(".", "a field")?)),
            Operand::Const(_) => Operand::Const(self.constant()?),
            Operand::Let(_) => Operand::Let(LetId(
                self.named("let", "let", |n| env.let_type(LetId(n)).is_some())?,
            )),
            Operand::Context(_) => {
                Operand::Context(ContextId(
                    self.named("ctx", "context", |n| env.context(ContextId(n)).is_some())?,
                ))
            }
            Operand::Func(_) => Operand::Func(self.func()?),
            Operand::Native(_) => Operand::Native(NativeId(
                self.named("n", "native", |n| env.native(NativeId(n)).is_some())?,
            )),
            Operand::Pattern(_) => {
                Operand::Pattern(PatternId(
                    self.named("re", "pattern", |n| env.has_pattern(PatternId(n)))?,
                ))
            }
            Operand::Plan(_) => Operand::Plan(PlanId(
                self.named("p", "plan", |n| env.plan_sig(PlanId(n)).is_some())?,
            )),
            Operand::Fault(_) => {
                let at = self.s.place();
                let name = self.s.word();
                let kind = FaultKind::ALL.into_iter().find(|k| k.name() == name);
                Operand::Fault(kind.ok_or((at, K::Expected("a kind of fault")))?)
            }
            Operand::Check(_) => {
                if self.s.eat_word("deliver") {
                    Operand::Check(CheckMode::Deliver)
                } else if self.s.eat_word("hold") {
                    Operand::Check(CheckMode::Hold)
                } else {
                    return self.s.expected("`deliver` or `hold`");
                }
            }
            Operand::Flag(_) => {
                if !self.s.eat_word(info.name) {
                    return self.s.expected(info.name);
                }
                self.s.mark("=")?;
                if self.s.eat_word("true") {
                    Operand::Flag(true)
                } else if self.s.eat_word("false") {
                    Operand::Flag(false)
                } else {
                    return self.s.expected("`true` or `false`");
                }
            }
        }))
    }

    /// The steps to a place, or `[]`.
    fn path(&mut self, names: &mut Names) -> Result<Given> {
        let start = self.lists.steps.len();
        loop {
            let step = if self.s.is_index(".") {
                Step::Field(FieldId(self.s.index(".", "a field")?))
            } else if self.s.eat("[") {
                if self.lists.steps.len() == start && self.s.eat("]") {
                    break;
                }
                let step = if self.s.eat_word("key") {
                    Step::Key(self.reg(names)?)
                } else {
                    Step::Index {
                        proved: self.s.eat_word("proved"),
                        at: self.reg(names)?,
                    }
                };
                self.s.mark("]")?;
                step
            } else if self.s.eat_word("as") {
                Step::Case(self.ty()?)
            } else if self.lists.steps.len() == start {
                return self.s.expected("a path");
            } else {
                break;
            };
            self.lists.steps.push(step);
        }
        Ok(Given::Path(start..self.lists.steps.len()))
    }

    /// The types of a native call.
    fn call_types(&mut self) -> Result<Given> {
        let start = self.lists.rets.len();
        self.s.mark("<")?;
        if !matches!(self.s.peek(), Some(b'-' | b'&' | b'>')) {
            loop {
                let ret = self.ret()?;
                self.lists.rets.push(ret);
                if !self.s.eat(",") {
                    break;
                }
            }
        }
        let args = start..self.lists.rets.len();
        let result = self.s.eat("->").then(|| self.ty()).transpose()?;
        let value = self.s.eat("&").then(|| self.ret()).transpose()?;
        self.s.mark(">")?;
        Ok(Given::Types {
            args,
            result,
            value,
        })
    }

    fn ret(&mut self) -> Result<Ret> {
        Ok(if self.s.eat_word("void") {
            Ret::Void
        } else if self.s.eat_word("never") {
            Ret::Never
        } else {
            Ret::Value(self.ty_ref()?)
        })
    }

    fn reg_use(&mut self, names: &Names) -> Result<Use> {
        Ok(Use {
            moved: self.s.eat_word("move"),
            reg: self.reg(names)?,
        })
    }

    fn text_part(&mut self, names: &Names) -> Result<TextPart> {
        if self.s.is_index("k") {
            return Ok(TextPart::Const(self.constant()?));
        }
        if !self.s.is_index("r") {
            return self.s.expected("a constant or a register");
        }
        let reg = self.reg(names)?;
        let mut places = None;
        if self.s.follows(":") {
            let at = self.s.place();
            places = Some(u8::try_from(self.s.number()?).map_err(|_| (at, K::Number))?);
        }
        Ok(TextPart::Value { reg, places })
    }

    fn field_init(&mut self, names: &Names) -> Result<FieldInit> {
        if self.s.eat_word("absent") {
            return Ok(FieldInit::Absent);
        }
        if !self.s.is_index("r") {
            return self.s.expected("a register or `absent`");
        }
        let reg = self.reg(names)?;
        Ok(if self.s.is_index(".") {
            FieldInit::Of {
                record: reg,
                field: FieldId(self.s.index(".", "a field")?),
            }
        } else {
            FieldInit::Value(reg)
        })
    }

    /// A position in a function with so many inlined calls. There are no
    /// blanks in it.
    fn pos(&mut self, inlined: usize) -> Result<Pos> {
        // No image has so many files, so the last number is that of none.
        let file = self.named("src", "file", |n| n < u32::MAX)?;
        let mut number = || {
            if self.s.follows(":") {
                self.s.number()
            } else {
                self.s.expected("a line and a column")
            }
        };
        let (line, column) = (number()?, number()?);
        let inlined = if self.s.follows("@") {
            let is_there = |n| (n as usize) < inlined;
            Some(InlineId(self.named("i", "inlined call", is_there)?))
        } else {
            None
        };
        Ok(Pos {
            file: SourceId(file),
            at: Position::new(line, column),
            inlined,
        })
    }

    /// The number of the next register, inlined call, handler or block, and
    /// where it stands.
    fn next_number(&mut self, prefix: &str, what: &'static str, next: usize) -> Result<usize> {
        let at = self.s.place();
        let n = self.s.index(prefix, what)?;
        if n as usize == next {
            Ok(at)
        } else {
            let expected = next as u32;
            Err((at, K::Next { what, expected }))
        }
    }

    /// An index of something that is there.
    fn named(
        &mut self,
        prefix: &str,
        what: &'static str,
        is_there: impl Fn(u32) -> bool,
    ) -> Result<u32> {
        let at = self.s.place();
        let found = self.s.index(prefix, what)?;
        if is_there(found) {
            Ok(found)
        } else {
            Err((at, K::Index { what, found }))
        }
    }

    fn reg(&mut self, names: &Names) -> Result<Reg> {
        let is_there = |n| (n as usize) < names.regs.len();
        self.named("r", "register", is_there).map(Reg)
    }

    /// A block, which may stand later in the text.
    fn block(&mut self, names: &mut Names) -> Result<BlockId> {
        let at = self.s.place();
        let b = self.s.index("b", "block")?;
        names.blocks.name(b, at);
        Ok(BlockId(b))
    }

    fn handler(&mut self, names: &Names) -> Result<HandlerId> {
        let is_there = |n| (n as usize) < names.handlers;
        self.named("h", "handler", is_there).map(HandlerId)
    }

    fn func(&mut self) -> Result<FuncId> {
        let env = self.env;
        let is_there = |n| env.signature(FuncId(n)).is_some();
        self.named("f", "function", is_there).map(FuncId)
    }

    fn constant(&mut self) -> Result<ConstId> {
        let env = self.env;
        let is_there = |n| env.const_type(ConstId(n)).is_some();
        self.named("k", "constant", is_there).map(ConstId)
    }

    /// A type. One that is reserved and not defined yet is one.
    fn ty(&mut self) -> Result<TypeId> {
        let count = self.types().len();
        self.named("t", "type", |n| (n as usize) < count)
            .map(TypeId)
    }

    fn ty_ref(&mut self) -> Result<TyRef> {
        let ty = self.ty()?;
        Ok(TyRef {
            ty,
            nullable: self.s.follows("?"),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The parser depends on it for each operation there is.
    #[test]
    fn every_operation_has_a_form_that_is_all_zeros() {
        for &op in Op::ALL {
            let mut code = [0; ZEROS];
            let inst = cases(op, &mut code).unwrap_or_else(|| panic!("{op:?}"));
            assert_eq!(inst.op(), op);
            // Half of the room is enough, so the end of it is not near.
            let mut half = Bytes::new(&code[..ZEROS / 2]);
            assert!(Inst::decode(&mut half).is_ok(), "{op:?}");
        }
    }
}
