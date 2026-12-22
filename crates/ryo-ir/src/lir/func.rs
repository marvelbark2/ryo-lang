//! A function: its signature, registers, blocks, handlers and sites, and
//! the code itself.
//!
//! # Blocks and code
//!
//! A function is a list of blocks, and starts at block 0, to which nothing
//! goes back. A block is a run of instructions of which only the last one
//! ends it. The code of all blocks lies in one byte string, each instruction
//! in the packed form of [`super::inst::Inst::encode`]. Blocks have no
//! parameters: values pass between them in registers.
//!
//! # Sites
//!
//! A site is an instruction that may do more than go on: fail, call or
//! wait. Sites are numbered in the order of the code, so an instruction does
//! not state its number, and [`Function::code`] gives it. What belongs to a
//! site is beside the code: the handler, the position, and two maps of
//! registers.
//!
//! - [`Function::owned`]: the owned registers that are full *during* the
//!   instruction, after it moved its operands and before it writes. When it
//!   fails, or when a task that waits at it is dropped, these are what has to
//!   be released.
//! - [`Function::live`], for a site that can wait: the registers that are
//!   full during the wait and read after it, on either way on. Together with
//!   the owned ones they are what the frame must hold before the function
//!   returns [`super::abi::Status::Waiting`], and what it reads back when it
//!   is entered again.
//!
//! The destinations of a site are those of its instruction
//! ([`Function::instr`] at [`Site::at`]): stating them twice would allow the
//! two to differ.
//!
//! # Handlers
//!
//! A handler ([`Handler`]) is an entry block, the register that receives the
//! failure, the next outer handler, and a kind. Outer handlers come first in
//! the list. When a site fails:
//!
//! 1. From the site's handler outwards, take the first one that
//!    [takes](HandlerKind::takes) this class of failure.
//! 2. Release the registers of the site's owned map that are not among the
//!    handler's [kept](Function::kept) ones, in ascending order.
//! 3. Write the failure to the handler's register and go to its entry.
//! 4. If there is none, release all of the map and return
//!    [`super::abi::Status::Failed`] with the failure in the channel.
//!
//! A handler is entered in no other way, and the failure register, though
//! owned, is empty before. Nothing is executed when protected code is
//! entered or left.
//!
//! # Positions
//!
//! A [`Pos`] is a place in a file of the program. An optimiser that puts the
//! body of one function into another keeps the positions of the body and
//! says where the call stood: [`Function::inlined`] lists such places, and a
//! position names one of them, which can itself be inside another.
//!
//! # How it is packed
//!
//! Code stays packed in memory and is read in place, by whoever walks it.
//! An interpreter that wants something faster to dispatch on translates a
//! function when it is first called, into a form of its own with offsets in
//! place of registers; a compiler reads it once.
//!
//! ## Alternatives rejected
//!
//! - **A vector of instructions in memory** (`Vec<Inst>`): an instruction
//!   has 96 bytes there and about 4 packed (`benches/image.rs`), so a program
//!   of a million would keep some 90 MiB, most of it for functions that are
//!   never called. Lists would be allocations of their own besides.
//! - **Words of 32 bits** in place of bytes: an instruction has two or three
//!   operands, most below 128, so nearly each would grow from one byte to
//!   four. It would save the branch for each operand, which only the first
//!   call pays.
//! - **The packed bytes as the interpreter's code**: the format would then
//!   be bound to what is fast to run, and could not change without it.
//! - **Handler ranges over the code**, as class files have them: an
//!   optimiser that moves an instruction would have to split ranges, while
//!   here the handler goes along.
//! - **A position for each instruction**: only a site can show one.

use core::fmt;

use ryo_base::Position;

use super::abi::{FailureClass, Pass};
use super::id::{BlockId, FuncId, HandlerId, InlineId, Reg, SiteId, SourceId, TypeId};
use super::inst::Inst;
use super::limits::{Counts, Limits, index};
use super::reg::{Hold, RegDecl, RegType};
use super::sets::RegSets;
use super::ty::TyRef;
use super::wire::{Bytes, Malformed, Wire, put_int, put_text, put_uint};

/// The most parameters of a function: those that the language allows
/// (§1.4), and the function object of a closure's body.
pub const MAX_PARAMS: usize = 256;

/// The most results of a function: an updated receiver and a value.
pub const MAX_RESULTS: usize = 2;

/// The most registers of a function. Every offset in a frame then fits in 32
/// bits. A source file has at most 4 Mi characters, and lowering makes a few
/// registers for each token.
pub const MAX_REGS: usize = 1 << 28;

/// A parameter of a function.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Param {
    /// Its type.
    pub ty: TyRef,
    /// How it is passed, if it is a reference.
    pub pass: Pass,
}

impl Param {
    /// A borrowed parameter.
    pub fn borrowed(ty: impl Into<TyRef>) -> Param {
        Param {
            ty: ty.into(),
            pass: Pass::Borrow,
        }
    }

    /// A moved parameter.
    pub fn moved(ty: impl Into<TyRef>) -> Param {
        Param {
            ty: ty.into(),
            pass: Pass::Move,
        }
    }
}

/// What a caller knows of a function.
#[derive(Clone, PartialEq, Eq, Hash, Debug, Default)]
pub struct Signature {
    /// The parameters. The first one of a closure's body is the function
    /// object.
    pub params: Box<[Param]>,
    /// The results: none, a value, or an updated receiver and a value.
    pub results: Box<[TyRef]>,
    /// Whether it can wait. A direct function never returns
    /// [`super::abi::Status::Waiting`].
    pub suspending: bool,
}

impl Signature {
    /// A direct function.
    pub fn direct(params: impl Into<Box<[Param]>>, results: impl Into<Box<[TyRef]>>) -> Signature {
        Signature {
            params: params.into(),
            results: results.into(),
            suspending: false,
        }
    }

    /// A suspending function.
    pub fn suspending(
        params: impl Into<Box<[Param]>>,
        results: impl Into<Box<[TyRef]>>,
    ) -> Signature {
        Signature {
            suspending: true,
            ..Signature::direct(params, results)
        }
    }
}

/// What a function is, for a trace and a log.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum FuncKind {
    /// A declared function.
    Function,
    /// A lambda or a trailing block.
    Lambda,
    /// The initialiser of a top-level `let`.
    Let,
    /// The body of a context.
    Context,
    /// The body of a declaration that the runtime starts: a route, a job, a
    /// test.
    Entry,
    /// One that lowering added. A trace leaves it out.
    Added,
}

/// A place in the program.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Pos {
    /// The file.
    pub file: SourceId,
    /// The place in it, in characters ([`ryo_base::Encoding::Utf32`]).
    pub at: Position,
    /// If the code stands here because a call was replaced by the body of
    /// its function: which of the function's list of such calls.
    pub inlined: Option<InlineId>,
}

impl Pos {
    /// A place in a file, both from 0.
    pub const fn new(file: SourceId, line: u32, column: u32) -> Pos {
        Pos {
            file,
            at: Position::new(line, column),
            inlined: None,
        }
    }
}

/// `src0:3:9`, counted from 0, and `@i2` for an inlined one.
impl fmt::Display for Pos {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}:{}", self.file, self.at.line, self.at.column)?;
        match self.inlined {
            Some(i) => write!(f, "@{i}"),
            None => Ok(()),
        }
    }
}

/// A call that was replaced by the body of its function.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Inlined {
    /// The function whose body it is.
    pub func: FuncId,
    /// Where the call stood. If that is itself in an inlined body, it names
    /// one before it in the list.
    pub call: Pos,
}

/// Which failures a handler takes.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum HandlerKind {
    /// The arms of a `catch`.
    Catch {
        /// Whether an arm names `Fault` (§9.4(3)).
        faults: bool,
    },
    /// Work that is done whatever the failure is, which then goes on.
    Cleanup,
}

impl HandlerKind {
    /// Whether it takes a failure of this class.
    pub const fn takes(self, class: FailureClass) -> bool {
        match (self, class) {
            (_, FailureClass::None) => false,
            (HandlerKind::Cleanup, _) => true,
            (HandlerKind::Catch { .. }, FailureClass::Error) => true,
            (HandlerKind::Catch { faults }, FailureClass::Fault) => faults,
            (HandlerKind::Catch { .. }, FailureClass::Signal) => false,
        }
    }
}

/// A handler (this module's notes).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Handler {
    /// What it takes.
    pub kind: HandlerKind,
    /// Where it begins.
    pub entry: BlockId,
    /// The register that receives the failure.
    pub failure: Reg,
    /// The next handler around it, which comes before it in the list.
    pub outer: Option<HandlerId>,
}

/// What belongs to a site beside its maps.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Site {
    /// Where its instruction is in the code.
    pub at: u32,
    /// The innermost handler around it; `None` for the caller.
    pub handler: Option<HandlerId>,
    /// The position that a failure shows.
    pub pos: Pos,
    /// For a site that can wait: its number among those.
    pub wait: Option<u32>,
}

/// Where a block is.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) struct Block {
    /// Its first instruction in the code.
    pub(crate) start: u32,
    /// The first site in it or after it.
    pub(crate) site: u32,
}

/// The parts that a [`Function`] is made of.
#[derive(Clone, PartialEq, Eq, Debug)]
pub(crate) struct Parts {
    pub(crate) name: Box<str>,
    pub(crate) kind: FuncKind,
    pub(crate) pos: Pos,
    pub(crate) sig: Signature,
    pub(crate) regs: Box<[RegDecl]>,
    pub(crate) blocks: Box<[Block]>,
    pub(crate) code: Box<[u8]>,
    pub(crate) handlers: Box<[Handler]>,
    pub(crate) sites: Box<[Site]>,
    pub(crate) inlined: Box<[Inlined]>,
    pub(crate) owned: RegSets,
    pub(crate) live: RegSets,
    pub(crate) kept: RegSets,
}

/// A function of a program (this module's notes). It is made by a
/// [`super::builder::FuncBuilder`], or read from an image.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Function(Parts);

/// An instruction in its place.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Instr<'a> {
    /// Where it is in the code.
    pub at: u32,
    /// Where the next one is.
    pub next: u32,
    /// Its site, if it is one.
    pub site: Option<SiteId>,
    /// The instruction.
    pub inst: Inst<'a>,
}

/// The instructions of a block ([`Function::code`]).
#[derive(Clone, Debug)]
pub struct Code<'a> {
    code: &'a [u8],
    at: u32,
    site: u32,
    done: bool,
}

impl<'a> Iterator for Code<'a> {
    type Item = Instr<'a>;

    #[inline]
    fn next(&mut self) -> Option<Instr<'a>> {
        if self.done {
            return None;
        }
        let mut b = Bytes::new(self.code.get(self.at as usize..)?);
        let inst = Inst::decode(&mut b).ok()?;
        let info = inst.info();
        let at = self.at;
        self.at += b.at() as u32;
        self.done = info.ends;
        let site = info.is_site().then_some(SiteId(self.site));
        self.site += u32::from(site.is_some());
        Some(Instr {
            at,
            next: self.at,
            site,
            inst,
        })
    }
}

impl Function {
    pub(crate) fn from_parts(parts: Parts) -> Function {
        Function(parts)
    }

    /// Its name.
    pub fn name(&self) -> &str {
        &self.0.name
    }

    /// What it is.
    pub fn kind(&self) -> FuncKind {
        self.0.kind
    }

    /// Where it is declared.
    pub fn pos(&self) -> Pos {
        self.0.pos
    }

    /// What a caller knows of it.
    pub fn signature(&self) -> &Signature {
        &self.0.sig
    }

    /// Its registers, the parameters first.
    pub fn regs(&self) -> &[RegDecl] {
        &self.0.regs
    }

    /// The declaration of a register.
    pub fn reg(&self, r: Reg) -> Option<RegDecl> {
        self.0.regs.get(r.index()).copied()
    }

    /// The number of its blocks.
    pub fn blocks(&self) -> u32 {
        self.0.blocks.len() as u32
    }

    /// The instructions of a block; none if there is no such block.
    pub fn code(&self, b: BlockId) -> Code<'_> {
        match self.0.blocks.get(b.index()) {
            Some(b) => Code {
                code: &self.0.code,
                at: b.start,
                site: b.site,
                done: false,
            },
            None => Code {
                code: &[],
                at: 0,
                site: 0,
                done: true,
            },
        }
    }

    /// The instruction at a place in the code: that of a site
    /// ([`Site::at`]), or the one after it, where a function goes on.
    pub fn instr(&self, at: u32) -> Option<Instr<'_>> {
        let b = self.0.blocks.partition_point(|b| b.start <= at);
        let first = self.0.blocks.get(b.checked_sub(1)?)?.site as usize;
        let sites = self.0.sites.get(first..)?;
        let site = first + sites.partition_point(|s| s.at < at);
        Code {
            code: &self.0.code,
            at,
            site: site as u32,
            done: false,
        }
        .next()
    }

    /// The bytes of the code.
    pub fn code_len(&self) -> usize {
        self.0.code.len()
    }

    /// Its handlers, outer ones first.
    pub fn handlers(&self) -> &[Handler] {
        &self.0.handlers
    }

    /// Its sites, in the order of the code.
    pub fn sites(&self) -> &[Site] {
        &self.0.sites
    }

    /// A site.
    pub fn site(&self, s: SiteId) -> Option<&Site> {
        self.0.sites.get(s.index())
    }

    /// The calls that were replaced by bodies.
    pub fn inlined(&self) -> &[Inlined] {
        &self.0.inlined
    }

    /// For each site, the owned registers that are full during it.
    pub fn owned(&self) -> &RegSets {
        &self.0.owned
    }

    /// For each site that can wait, by [`Site::wait`], the registers that
    /// are read after the wait.
    pub fn live(&self) -> &RegSets {
        &self.0.live
    }

    /// For each handler, the owned registers that stay full when it is
    /// entered. The register of the failure is not among them.
    pub fn kept(&self) -> &RegSets {
        &self.0.kept
    }

    /// The handler to which a failure of this class at site `s` goes; `None`
    /// for the caller.
    pub fn handler_for(&self, s: SiteId, class: FailureClass) -> Option<HandlerId> {
        let mut next = self.site(s)?.handler;
        while let Some(h) = next {
            let handler = self.0.handlers.get(h.index())?;
            if handler.kind.takes(class) {
                return Some(h);
            }
            next = handler.outer;
        }
        None
    }

    /// The bytes that its maps take.
    pub fn maps_len(&self) -> usize {
        self.0.owned.packed_len() + self.0.live.packed_len() + self.0.kept.packed_len()
    }
}

/// Why the bytes of a function are refused.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum BadFunction {
    Malformed(Malformed),
    /// An index past the end of what it points into.
    Index(&'static str, u64),
    /// Something is not in the order or number in which it has to be.
    Order(&'static str),
}

impl From<Malformed> for BadFunction {
    fn from(m: Malformed) -> BadFunction {
        BadFunction::Malformed(m)
    }
}

/// Positions are written as the difference from the one before: most are on
/// the same line or the next.
#[derive(Clone, Copy)]
pub(crate) struct PosDelta {
    file: SourceId,
    line: u32,
    inlined: Option<InlineId>,
}

impl PosDelta {
    pub(crate) const START: PosDelta = PosDelta {
        file: SourceId(0),
        line: 0,
        inlined: None,
    };

    pub(crate) fn put(&mut self, out: &mut Vec<u8>, p: Pos) {
        let moved = p.file != self.file || p.inlined != self.inlined;
        let line = i64::from(p.at.line) - i64::from(self.line);
        put_int(out, line * 2 + i64::from(moved));
        put_uint(out, u64::from(p.at.column));
        if moved {
            p.file.put(out);
            p.inlined.put(out);
        }
        *self = PosDelta {
            file: p.file,
            line: p.at.line,
            inlined: p.inlined,
        };
    }

    pub(crate) fn get(&mut self, b: &mut Bytes<'_>) -> Result<Pos, Malformed> {
        let n = b.int()?;
        let line = i64::from(self.line)
            .checked_add(n >> 1)
            .and_then(|l| u32::try_from(l).ok())
            .ok_or(Malformed::TooLarge)?;
        let column = b.u32()?;
        self.line = line;
        if n & 1 == 1 {
            let (file, inlined) = (SourceId::get(b)?, Option::get(b)?);
            if (file, inlined) == (self.file, self.inlined) {
                return Err(Malformed::Overlong);
            }
            (self.file, self.inlined) = (file, inlined);
        }
        Ok(Pos {
            file: self.file,
            at: Position::new(line, column),
            inlined: self.inlined,
        })
    }
}

impl<'a> Wire<'a> for FuncKind {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(match self {
            FuncKind::Function => 0,
            FuncKind::Lambda => 1,
            FuncKind::Let => 2,
            FuncKind::Context => 3,
            FuncKind::Entry => 4,
            FuncKind::Added => 5,
        });
    }

    fn get(b: &mut Bytes<'a>) -> Result<FuncKind, Malformed> {
        Ok(match b.byte()? {
            0 => FuncKind::Function,
            1 => FuncKind::Lambda,
            2 => FuncKind::Let,
            3 => FuncKind::Context,
            4 => FuncKind::Entry,
            5 => FuncKind::Added,
            n => {
                return Err(Malformed::BadCase {
                    what: "kind of a function",
                    found: u64::from(n),
                });
            }
        })
    }
}

impl<'a> Wire<'a> for HandlerKind {
    fn put(&self, out: &mut Vec<u8>) {
        out.push(match self {
            HandlerKind::Catch { faults: false } => 0,
            HandlerKind::Catch { faults: true } => 1,
            HandlerKind::Cleanup => 2,
        });
    }

    fn get(b: &mut Bytes<'a>) -> Result<HandlerKind, Malformed> {
        Ok(match b.byte()? {
            0 => HandlerKind::Catch { faults: false },
            1 => HandlerKind::Catch { faults: true },
            2 => HandlerKind::Cleanup,
            n => {
                return Err(Malformed::BadCase {
                    what: "kind of a handler",
                    found: u64::from(n),
                });
            }
        })
    }
}

impl Function {
    /// Appends the packed form. What follows from the code is left out: the
    /// starts of the blocks, and the places and numbers of the sites.
    pub(crate) fn put(&self, out: &mut Vec<u8>) {
        let p = &self.0;
        put_text(out, &p.name);
        p.kind.put(out);
        let mut pos = PosDelta::START;
        pos.put(out, p.pos);
        put_uint(
            out,
            (p.sig.params.len() as u64) << 1 | u64::from(p.sig.suspending),
        );
        for x in &p.sig.params {
            x.ty.put(out);
            x.pass.put(out);
        }
        out.push(p.sig.results.len() as u8);
        p.sig.results.iter().for_each(|t| t.put(out));
        put_uint(out, p.regs.len() as u64);
        p.regs.iter().for_each(|r| r.put(out));
        put_uint(out, p.inlined.len() as u64);
        for i in &p.inlined {
            i.func.put(out);
            pos.put(out, i.call);
        }
        put_uint(out, p.blocks.len() as u64);
        put_uint(out, p.code.len() as u64);
        out.extend_from_slice(&p.code);
        put_uint(out, p.handlers.len() as u64);
        for h in &p.handlers {
            h.kind.put(out);
            h.entry.put(out);
            h.failure.put(out);
            h.outer.put(out);
        }
        put_uint(out, p.sites.len() as u64);
        for s in &p.sites {
            s.handler.put(out);
            pos.put(out, s.pos);
        }
        put_uint(out, p.live.len() as u64);
        p.owned.put(out);
        p.live.put(out);
        p.kept.put(out);
    }

    /// Reads one. What it names is not looked at yet: that is
    /// [`Function::check`]'s, without which the function is not to be used.
    pub(crate) fn get(b: &mut Bytes<'_>) -> Result<Function, BadFunction> {
        let name = b.text()?.into();
        let kind = FuncKind::get(b)?;
        let mut delta = PosDelta::START;
        let pos = delta.get(b)?;

        let n = b.uint()?;
        let suspending = n & 1 == 1;
        if n >> 1 > MAX_PARAMS as u64 {
            return Err(BadFunction::Order("number of parameters"));
        }
        let params = (0..n >> 1)
            .map(|_| {
                Ok(Param {
                    ty: TyRef::get(b)?,
                    pass: Pass::get(b)?,
                })
            })
            .collect::<Result<Box<[Param]>, Malformed>>()?;
        let n = b.byte()?;
        if usize::from(n) > MAX_RESULTS {
            return Err(BadFunction::Order("number of results"));
        }
        let results = (0..n)
            .map(|_| TyRef::get(b))
            .collect::<Result<Box<[TyRef]>, Malformed>>()?;

        let n = b.count()?;
        if n > MAX_REGS || n < params.len() {
            return Err(BadFunction::Order("number of registers"));
        }
        let regs = (0..n)
            .map(|_| RegDecl::get(b))
            .collect::<Result<Box<[RegDecl]>, Malformed>>()?;

        let n = b.count()?;
        let mut inlined = Vec::with_capacity(n);
        for _ in 0..n {
            inlined.push(Inlined {
                func: FuncId::get(b)?,
                call: delta.get(b)?,
            });
        }

        let n_blocks = b.uint()?;
        let n = b.count()?;
        let code: Box<[u8]> = b.take(n)?.into();
        if n_blocks > n as u64 || n_blocks == 0 || n > u32::MAX as usize {
            return Err(BadFunction::Order("number of blocks"));
        }

        let n = b.count()?;
        let mut handlers = Vec::with_capacity(n);
        for _ in 0..n {
            handlers.push(Handler {
                kind: HandlerKind::get(b)?,
                entry: BlockId::get(b)?,
                failure: Reg::get(b)?,
                outer: Option::get(b)?,
            });
        }

        let n = b.count()?;
        let mut sites = Vec::with_capacity(n);
        for _ in 0..n {
            sites.push(Site {
                at: 0,
                handler: Option::get(b)?,
                pos: delta.get(b)?,
                wait: None,
            });
        }
        let waits = b.uint()?;
        if waits > n as u64 {
            return Err(BadFunction::Order("number of sites that wait"));
        }

        let is_owned = |r: Reg| regs.get(r.index()).is_some_and(|d| d.hold == Hold::Owned);
        let owned = RegSets::read(b, sites.len(), is_owned)?;
        let live = RegSets::read(b, waits as usize, |r| r.index() < regs.len())?;
        let kept = RegSets::read(b, handlers.len(), is_owned)?;
        let empty = Block { start: 0, site: 0 };
        Ok(Function(Parts {
            name,
            kind,
            pos,
            sig: Signature {
                params,
                results,
                suspending,
            },
            regs,
            blocks: vec![empty; n_blocks as usize].into(),
            code,
            handlers: handlers.into(),
            sites: sites.into(),
            inlined: inlined.into(),
            owned,
            live,
            kept,
        }))
    }

    /// Checks that every index in it is in range, and notes where the blocks
    /// and sites are, so that nothing can fail afterwards.
    pub(crate) fn check(&mut self, counts: &Counts) -> Result<(), BadFunction> {
        self.check_tables(counts)?;
        self.check_code(counts)
    }

    fn check_tables(&self, counts: &Counts) -> Result<(), BadFunction> {
        let p = &self.0;
        // No list here is longer than the code, or than the 32 bits of an
        // index into it.
        let regs = p.regs.len() as u32;
        let ty = |t: TypeId| index("type", t.0, counts.types);
        let position = |x: &Pos, inlined: usize| {
            index("file", x.file.0, counts.files)?;
            x.inlined
                .map_or(Ok(()), |i| index("inlined call", i.0, inlined as u32))
        };
        position(&p.pos, 0)?;
        p.sig.results.iter().try_for_each(|t| ty(t.ty))?;
        for (i, r) in p.regs.iter().enumerate() {
            match r.ty {
                RegType::Value(t) => ty(t.ty)?,
                RegType::Reader(t) => ty(t)?,
                RegType::Failure | RegType::Mark | RegType::Cursor => {}
            }
            if let Some(x) = p.sig.params.get(i)
                && r.ty != RegType::Value(x.ty)
            {
                return Err(BadFunction::Order("type of a parameter's register"));
            }
            if let Hold::Borrowed(Some(o)) = r.hold {
                index("register", o.0, regs)?;
            }
        }
        for (i, x) in p.inlined.iter().enumerate() {
            index("function", x.func.0, counts.funcs)?;
            position(&x.call, i)?;
        }
        for (i, h) in p.handlers.iter().enumerate() {
            index("block", h.entry.0, p.blocks.len() as u32)?;
            index("register", h.failure.0, regs)?;
            if let Some(o) = h.outer {
                index("handler", o.0, i as u32)?;
            }
        }
        for s in &p.sites {
            if let Some(h) = s.handler {
                index("handler", h.0, p.handlers.len() as u32)?;
            }
            position(&s.pos, p.inlined.len())?;
        }
        Ok(())
    }

    /// Walks the code once: every instruction is one, every index in it is
    /// in range, and there are as many blocks and sites as the tables say.
    /// It notes where they are, so that nothing can fail afterwards.
    fn check_code(&mut self, counts: &Counts) -> Result<(), BadFunction> {
        let p = &mut self.0;
        let n_blocks = p.blocks.len() as u32;
        let limits = Limits {
            image: *counts,
            regs: p.regs.len() as u32,
            blocks: n_blocks,
        };
        let (mut block, mut site, mut waits) = (0u32, 0u32, 0u32);
        let mut c = Bytes::new(&p.code);
        while !c.is_end() {
            let here = p
                .blocks
                .get_mut(block as usize)
                .ok_or(BadFunction::Order("number of blocks"))?;
            *here = Block {
                start: c.at() as u32,
                site,
            };
            block += 1;
            loop {
                let at = c.at() as u32;
                let info = Inst::check_packed(&mut c, &limits)?.info();
                if info.is_site() {
                    let here = p
                        .sites
                        .get_mut(site as usize)
                        .ok_or(BadFunction::Order("number of sites"))?;
                    here.at = at;
                    site += 1;
                    if info.waits_in(p.sig.suspending) {
                        here.wait = Some(waits);
                        waits += 1;
                    }
                }
                if info.ends {
                    break;
                }
            }
        }
        if block != n_blocks {
            return Err(BadFunction::Order("number of blocks"));
        }
        if site as usize != p.sites.len() {
            return Err(BadFunction::Order("number of sites"));
        }
        if waits as usize != p.live.len() {
            return Err(BadFunction::Order("number of sites that wait"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn positions_come_back_and_have_one_form() {
        let at = |file, line, column, inlined: Option<u32>| Pos {
            inlined: inlined.map(InlineId),
            ..Pos::new(SourceId(file), line, column)
        };
        let all = [
            at(0, 0, 0, None),
            at(0, 7, 3, None),
            at(0, 2, 300, None),
            at(4, 2, 0, None),
            at(4, u32::MAX, u32::MAX, None),
            at(4, 0, 1, Some(3)),
            at(0, 0, 1, None),
        ];
        let (mut out, mut w) = (Vec::new(), PosDelta::START);
        all.iter().for_each(|p| w.put(&mut out, *p));
        let (mut b, mut r) = (Bytes::new(&out), PosDelta::START);
        for p in all {
            assert_eq!(r.get(&mut b), Ok(p));
        }
        assert!(b.is_end());
        // The next line, and the same file and inlined call stated again.
        let mut again = PosDelta::START;
        assert_eq!(
            again.get(&mut Bytes::new(&[6, 0, 0, 0])),
            Err(Malformed::Overlong)
        );
    }

    #[test]
    fn a_handler_takes_what_its_kind_says() {
        use FailureClass::{Error, Fault, None as Nothing, Signal};
        let takes = |k: HandlerKind| [Nothing, Error, Fault, Signal].map(|c| k.takes(c));
        assert_eq!(
            takes(HandlerKind::Catch { faults: false }),
            [false, true, false, false]
        );
        assert_eq!(
            takes(HandlerKind::Catch { faults: true }),
            [false, true, true, false]
        );
        assert_eq!(takes(HandlerKind::Cleanup), [false, true, true, true]);
    }
}
