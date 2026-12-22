//! The builder of functions: it takes blocks of instructions, refuses what
//! breaks the contract, and computes what the tables of a function say.
//!
//! Lowering, the optimiser and tests write code through a [`FuncBuilder`];
//! nothing else makes a [`Function`] but reading an image. The maps of the
//! sites are never given by hand, so they cannot be wrong.
//!
//! # What it checks
//!
//! Beside the rules of the table ([`super::rules`]), which look at one
//! instruction:
//!
//! - **Full and empty.** Every register that is read or moved is full there,
//!   whichever way the code came. An owned register is not full when it is
//!   written, and none is when the function returns. The owned registers
//!   that are full are the same on all edges into a block.
//! - **Borrows.** While a borrowed register is still to be read, its owner
//!   is full, and is not moved, updated or written. An instruction does not
//!   move or update what another of its operands reads or borrows from. The
//!   handler of a site that updates an owner may read registers that borrowed
//!   from it earlier: an update that fails has changed nothing
//!   ([`super::inst`]). A handler that fills an owner anew may not: the
//!   unwinding has released the value that they borrowed from.
//! - **Handlers.** The entry of a handler is entered by failures alone. What
//!   it reads is full at every site that can fail into it. `rollback` is the
//!   first instruction of a catch handler, and of nothing else.
//!
//!   Which owned registers stay full on the way to a handler
//!   ([`Function::kept`]) is not said by lowering but found here: those that
//!   its code uses, those from which it reads or fills something borrowed,
//!   and those that another edge brings, full, to a block that the code
//!   comes to. Everything else is released before the entry.
//!   The second kind is there for deferred code: `defer close(x)` has `x`
//!   full where the call ends well, so its handler keeps `x` too, and both
//!   go on together.
//! - **Waiting.** A site that always waits stands in a suspending function.
//! - **Checks.** Every cycle of blocks passes a `signal_check`, those that go
//!   through a handler too.
//!
//! A register that is not owned and is not read again counts as empty from
//! there on: it has nothing to give back. So "equal on all edges" says for
//! such a register that it is full on each if it is read later.
//!
//! Blocks that cannot be reached are left out, and handlers to which nothing
//! can fail; the others keep their order. Lowering may so write the code
//! after a `return` without thinking of it.
//!
//! # How, and what it costs
//!
//! One backward pass over the blocks finds which registers are read later,
//! repeated for loops until nothing changes, and in a function with handlers
//! a second one which owned registers have to be full. One forward pass then
//! follows the owned registers, block by block, and writes the maps. The
//! sets of the blocks share their equal parts, and no operand is compared
//! with every other one, so the work grows with the code and not with its
//! square, also for a function of a hundred thousand blocks, for one of as
//! many handlers and for an instruction of as many operands
//! (`tests/lir_growth.rs`). If the forward pass refuses a function with
//! handlers, what they must keep besides what they ask for is looked for, and
//! it is made again. Both searches go on from what has changed alone, so
//! handlers that each make the next one keep something cost no more than
//! others; and each handler knows where every class of failure goes that
//! comes to it, so how deep they are nested does not count either.
//!
//! ## Alternatives rejected
//!
//! - **Maps given by lowering**: it knows them, roughly. A map with one
//!   register too few is a leak or a use after free, months later.
//! - **Errors from [`FuncBuilder::push`]**: most rules need the whole
//!   function, and lowering would have two places to handle errors, all of
//!   which are defects of its own. The first error is kept and
//!   [`FuncBuilder::finish`] returns it.
//! - **Handlers that keep all that is full at each of their sites**: the
//!   temporaries of a call would be kept too, and every arm would begin with
//!   their release.
//! - **Handlers that keep only what they read**: a variable whose last use
//!   is in deferred code is then full on the way out of it, and empty if
//!   that code fails. Lowering would have to know, at each such place, what
//!   the handlers around it read.
//! - **A type for each state of a register in Rust** (`Full<Reg>`): it
//!   cannot follow the edges of a graph that is data.
//! - **Block parameters** in place of registers that are full on an edge:
//!   the copies on each edge would have to be made by both back ends.

use core::fmt;
use std::collections::{BTreeSet, HashMap};

use super::abi::{FailureClass, Pass};
use super::func::{
    Block, FuncKind, Function, Handler, HandlerKind, Inlined, MAX_REGS, MAX_RESULTS, Parts, Pos,
    Signature, Site,
};
use super::id::{BlockId, FuncId, HandlerId, InlineId, Reg, TypeId};
use super::inst::{Inst, Op, Role};
use super::operand::Operand;
use super::reg::{Hold, RegDecl, RegType};
use super::rules::{Broken, Env, RuleError, Scope};
use super::sets::{RegSet, RegSetsWriter};
use super::table::{Raises, Waits};
use super::ty::TyRef;
use super::wire::{Bytes, List};

/// Why a function was refused.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct BuildError {
    /// The function's name.
    pub func: Box<str>,
    /// The block and the number of the instruction in it, as they were
    /// given to the builder; `None` for what is wrong with the function as a
    /// whole.
    pub place: Option<(BlockId, u32)>,
    /// What is wrong.
    pub kind: BuildErrorKind,
}

/// What is wrong with a function.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub enum BuildErrorKind {
    /// More parameters than a function can have
    /// ([`Signature::params_fit`]).
    TooManyParams,
    /// More than [`MAX_RESULTS`] results.
    TooManyResults,
    /// More than [`MAX_REGS`] registers, or 4 GiB of code.
    TooLarge,
    /// The declaration of a register does not hold together.
    Register(Reg, Broken),
    /// An instruction breaks a rule of the table.
    Rule(RuleError),
    /// An instruction before any block was started again after its end.
    AfterEnd,
    /// A block that is reached does not end.
    Unfinished(BlockId),
    /// A block that was never made.
    NoBlock(BlockId),
    /// A handler that was never made.
    NoHandler(HandlerId),
    /// A block goes to block 0.
    ToStart,
    /// A site that always waits, in a direct function.
    WaitInDirect,
    /// The register is read or moved where it is empty, on some way there.
    Empty(Reg),
    /// The owned register is written while it is full.
    Full(Reg),
    /// The register is written twice by one instruction, or updated and
    /// written: which value it then has is not said.
    Twice(Reg),
    /// The owned register is still full when the function returns.
    LostCount(Reg),
    /// The owned register is full on one edge into the block and empty on
    /// another, and no handler that keeps it would mend that.
    EdgesDisagree {
        /// The block.
        block: BlockId,
        /// The register.
        reg: Reg,
    },
    /// The owner is moved, updated or written while the borrowed register is
    /// still to be read, or is read by the same instruction.
    Borrowed {
        /// The owned register.
        owner: Reg,
        /// The register that borrows from it.
        by: Reg,
    },
    /// The register is moved or updated and also read by one instruction.
    MovedAndRead(Reg),
    /// The owner that a borrowed register names is empty when it is written.
    NoOwner {
        /// The owned register.
        owner: Reg,
        /// The register that names it.
        by: Reg,
    },
    /// A handler reads the register, which is empty when this site fails;
    /// or, at the entry of the handler, one that borrows from what the
    /// register of its failure held before, which is released then.
    EmptyInHandler {
        /// The handler.
        handler: HandlerId,
        /// The register.
        reg: Reg,
    },
    /// The register that receives a handler's failure is not one for failures.
    FailureRegister(HandlerId),
    /// Two handlers with one entry.
    SharedEntry(HandlerId),
    /// The entry of a handler is entered by an instruction that goes there.
    IntoHandler(BlockId),
    /// A `rollback` that is not the first instruction of a catch handler, or
    /// is given another failure than the one caught.
    Rollback,
    /// A cycle of blocks without a `signal_check`, through this block.
    NoCheck(BlockId),
}

impl fmt::Display for BuildError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "function `{}`", self.func)?;
        if let Some((b, i)) = self.place {
            write!(f, ", {b}, instruction {i}")?;
        }
        write!(f, ": {}", self.kind)
    }
}

impl BuildErrorKind {
    /// The register that is full or empty where it should not be, or whose
    /// value is still needed.
    fn reg(&self) -> Option<Reg> {
        use BuildErrorKind as K;
        match *self {
            K::Register(r, _)
            | K::Empty(r)
            | K::Full(r)
            | K::Twice(r)
            | K::LostCount(r)
            | K::MovedAndRead(r)
            | K::EdgesDisagree { reg: r, .. }
            | K::EmptyInHandler { reg: r, .. }
            | K::Borrowed { owner: r, .. }
            | K::NoOwner { owner: r, .. } => Some(r),
            K::TooManyParams
            | K::TooManyResults
            | K::TooLarge
            | K::Rule(_)
            | K::AfterEnd
            | K::Unfinished(_)
            | K::NoBlock(_)
            | K::NoHandler(_)
            | K::ToStart
            | K::WaitInDirect
            | K::FailureRegister(_)
            | K::SharedEntry(_)
            | K::IntoHandler(_)
            | K::Rollback
            | K::NoCheck(_) => None,
        }
    }
}

impl fmt::Display for BuildErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use BuildErrorKind as K;
        match self {
            K::TooManyParams => f.write_str("too many parameters"),
            K::TooManyResults => write!(f, "more than {MAX_RESULTS} results"),
            K::TooLarge => f.write_str("too large"),
            K::Register(r, _) => write!(f, "{r} cannot be declared so"),
            K::Rule(e) => write!(f, "{e}"),
            K::AfterEnd => f.write_str("the block has ended"),
            K::Unfinished(b) => write!(f, "{b} does not end"),
            K::NoBlock(b) => write!(f, "there is no {b}"),
            K::NoHandler(h) => write!(f, "there is no {h}"),
            K::ToStart => f.write_str("goes to the first block"),
            K::WaitInDirect => f.write_str("a direct function cannot wait"),
            K::Empty(r) => write!(f, "{r} is empty"),
            K::Full(r) => write!(f, "{r} is full, and its count would be lost"),
            K::Twice(r) => write!(f, "{r} is written twice"),
            K::LostCount(r) => write!(f, "{r} is still full at the return"),
            K::EdgesDisagree { block, reg } => {
                write!(
                    f,
                    "{reg} is full on one edge into {block} and empty on another"
                )
            }
            K::Borrowed { owner, by } => write!(f, "{by} still borrows from {owner}"),
            K::MovedAndRead(r) => write!(f, "{r} is changed and read at once"),
            K::NoOwner { owner, by } => write!(f, "{owner}, the owner of {by}, is empty"),
            K::EmptyInHandler { handler, reg } => {
                write!(f, "{handler} reads {reg}, which is empty when this fails")
            }
            K::FailureRegister(h) => write!(f, "{h} has no register for its failure"),
            K::SharedEntry(h) => write!(f, "{h} has the entry of another handler"),
            K::IntoHandler(b) => write!(f, "goes to {b}, the entry of a handler"),
            K::Rollback => f.write_str("a rollback out of its place"),
            K::NoCheck(b) => write!(f, "a cycle through {b} without a signal_check"),
        }
    }
}

impl std::error::Error for BuildError {}

/// The classes of failures that handlers take. A kind of handler that takes
/// one of them takes those before it too.
const CLASSES: [FailureClass; 3] = [
    FailureClass::Error,
    FailureClass::Fault,
    FailureClass::Signal,
];

/// A block as it was given.
#[derive(Clone, Debug, Default)]
struct Draft {
    code: Vec<u8>,
    /// Where each instruction begins.
    starts: Vec<u32>,
    /// For each site, its handler and position.
    sites: Vec<(Option<HandlerId>, Pos)>,
    ended: bool,
}

impl Draft {
    fn inst(&self, i: usize) -> Option<Inst<'_>> {
        let at = *self.starts.get(i)? as usize;
        Inst::decode(&mut Bytes::new(self.code.get(at..)?)).ok()
    }

    fn insts(&self) -> impl DoubleEndedIterator<Item = (usize, Inst<'_>)> + '_ {
        (0..self.starts.len()).filter_map(|i| Some((i, self.inst(i)?)))
    }
}

/// Builds one function (this module's notes).
#[derive(Clone, Debug)]
pub struct FuncBuilder {
    name: Box<str>,
    kind: FuncKind,
    pos: Pos,
    sig: Signature,
    regs: Vec<RegDecl>,
    blocks: Vec<Draft>,
    handlers: Vec<Handler>,
    /// For each handler, where a failure of each of [`CLASSES`] goes that
    /// comes to it: to itself, or to the next one outwards that takes it.
    takers: Vec<[Option<HandlerId>; 3]>,
    inlined: Vec<Inlined>,
    current: BlockId,
    protected: Option<HandlerId>,
    at: Pos,
    error: Option<(Option<(BlockId, u32)>, BuildErrorKind)>,
}

impl FuncBuilder {
    /// Begins a function that is declared at `pos`. Its parameters are its
    /// first registers, owned if they are moved, and block 0 is started.
    /// The types say which of them hold a count.
    pub fn new(
        env: &impl Env,
        name: impl Into<Box<str>>,
        kind: FuncKind,
        pos: Pos,
        sig: Signature,
    ) -> FuncBuilder {
        let regs = sig
            .params
            .iter()
            .map(|p| {
                let ty = RegType::Value(p.ty);
                RegDecl {
                    ty,
                    hold: match (ty.is_counted(env.types()), p.pass) {
                        (Some(true), Pass::Move) => Hold::Owned,
                        (Some(true), Pass::Borrow) => Hold::Borrowed(None),
                        _ => Hold::Plain,
                    },
                }
            })
            .collect();
        FuncBuilder {
            name: name.into(),
            kind,
            pos,
            sig,
            regs,
            blocks: vec![Draft::default()],
            handlers: Vec::new(),
            takers: Vec::new(),
            inlined: Vec::new(),
            current: BlockId(0),
            protected: None,
            at: pos,
            error: None,
        }
    }

    /// The register of parameter `i`.
    pub fn param(&self, i: u32) -> Reg {
        Reg(i)
    }

    /// Declares a register.
    pub fn reg(&mut self, decl: RegDecl) -> Reg {
        self.regs.push(decl);
        Reg(self.regs.len() as u32 - 1)
    }

    /// Declares a register for a scalar, a mark or a cursor.
    pub fn plain(&mut self, ty: impl Into<RegType>) -> Reg {
        self.reg(RegDecl {
            ty: ty.into(),
            hold: Hold::Plain,
        })
    }

    /// Declares a register that holds a count.
    pub fn owned(&mut self, ty: impl Into<RegType>) -> Reg {
        self.reg(RegDecl {
            ty: ty.into(),
            hold: Hold::Owned,
        })
    }

    /// Declares a register that borrows from the owned register `owner`.
    pub fn borrowed(&mut self, ty: impl Into<RegType>, owner: Reg) -> Reg {
        self.reg(RegDecl {
            ty: ty.into(),
            hold: Hold::Borrowed(Some(owner)),
        })
    }

    /// Declares a register that borrows from what outlives the frame: a
    /// borrowed parameter, a constant, a top-level `let`.
    pub fn lasting(&mut self, ty: impl Into<RegType>) -> Reg {
        self.reg(RegDecl {
            ty: ty.into(),
            hold: Hold::Borrowed(None),
        })
    }

    /// Makes a block, without starting it.
    pub fn block(&mut self) -> BlockId {
        self.blocks.push(Draft::default());
        BlockId(self.blocks.len() as u32 - 1)
    }

    /// The instructions that follow go into this block, after what it has.
    pub fn start(&mut self, b: BlockId) {
        if b.index() >= self.blocks.len() {
            self.fail(None, BuildErrorKind::NoBlock(b));
            return;
        }
        self.current = b;
    }

    /// Makes a handler. `outer` is one made before it.
    pub fn handler(
        &mut self,
        kind: HandlerKind,
        entry: BlockId,
        failure: Reg,
        outer: Option<HandlerId>,
    ) -> HandlerId {
        if let Some(o) = outer
            && o.index() >= self.handlers.len()
        {
            self.fail(None, BuildErrorKind::NoHandler(o));
        }
        if entry.index() >= self.blocks.len() {
            self.fail(None, BuildErrorKind::NoBlock(entry));
        }
        let id = HandlerId(self.handlers.len() as u32);
        let around = outer.and_then(|o| self.takers.get(o.index()));
        let around = around.copied().unwrap_or_default();
        self.takers.push(std::array::from_fn(|i| {
            if kind.takes(CLASSES[i]) {
                Some(id)
            } else {
                around[i]
            }
        }));
        self.handlers.push(Handler {
            kind,
            entry,
            failure,
            outer,
        });
        id
    }

    /// The sites that follow fail to this handler; `None` for the caller.
    pub fn protect(&mut self, handler: Option<HandlerId>) {
        if let Some(h) = handler
            && h.index() >= self.handlers.len()
        {
            self.fail(None, BuildErrorKind::NoHandler(h));
            return;
        }
        self.protected = handler;
    }

    /// The sites that follow have this position.
    pub fn at(&mut self, pos: Pos) {
        self.at = pos;
    }

    /// Notes that a call of `func` at `call` is replaced by its body: the
    /// positions of the body name what this returns.
    pub fn inline(&mut self, func: FuncId, call: Pos) -> InlineId {
        self.inlined.push(Inlined { func, call });
        InlineId(self.inlined.len() as u32 - 1)
    }

    /// Adds an instruction at the end of the current block.
    pub fn push(&mut self, inst: Inst<'_>) {
        let b = self.current;
        let i = self.blocks[b.index()].starts.len() as u32;
        if self.blocks[b.index()].ended {
            self.fail(Some((b, i)), BuildErrorKind::AfterEnd);
            return;
        }
        let info = inst.info();
        let site = (self.protected, self.at);
        let d = &mut self.blocks[b.index()];
        d.starts.push(d.code.len() as u32);
        inst.encode(&mut d.code);
        d.ended = info.ends;
        if info.is_site() {
            d.sites.push(site);
        }
        if d.code.len() > u32::MAX as usize {
            self.fail(None, BuildErrorKind::TooLarge);
        }
    }

    fn fail(&mut self, place: Option<(BlockId, u32)>, kind: BuildErrorKind) {
        self.error.get_or_insert((place, kind));
    }

    /// Calls `f` with each handler that a site can fail into, once, the inner
    /// ones first. `handler` is that of the site.
    fn failure_targets(
        &self,
        handler: Option<HandlerId>,
        raises: Raises,
        mut f: impl FnMut(HandlerId),
    ) {
        let Some(h) = handler else { return };
        let raised = [raises.error, raises.fault, raises.signal];
        let takers = self.takers[h.index()].iter().zip(raised);
        // Whoever takes a class takes those before it too, so each of the
        // three goes as far out as the one before it, or farther.
        let mut last = None;
        for (taker, raised) in takers {
            if raised && *taker != last {
                taker.iter().for_each(|h| f(*h));
                last = *taker;
            }
        }
    }

    /// Checks the function and computes its tables. `env` is the image that
    /// it becomes a part of: everything that its code names is there.
    pub fn finish(mut self, env: &impl Env) -> Result<Function, BuildError> {
        let error = match self.error.take() {
            Some(e) => e,
            None => match self.build(env) {
                Ok(f) => return Ok(f),
                Err(e) => e,
            },
        };
        Err(BuildError {
            func: self.name,
            place: error.0,
            kind: error.1,
        })
    }

    fn build(&self, env: &impl Env) -> Result<Function, Error> {
        use BuildErrorKind as K;
        let whole = |k: K| (None, k);
        if !self.sig.params_fit(env.types()) {
            return Err(whole(K::TooManyParams));
        }
        if self.sig.results.len() > MAX_RESULTS {
            return Err(whole(K::TooManyResults));
        }
        let code: usize = self.blocks.iter().map(|b| b.code.len()).sum();
        if self.regs.len() > MAX_REGS || code > u32::MAX as usize {
            return Err(whole(K::TooLarge));
        }
        let scope = Scope {
            env,
            regs: &self.regs,
            sig: &self.sig,
        };
        for (i, _) in self.regs.iter().enumerate() {
            let r = Reg(i as u32);
            scope.check_decl(r).map_err(|b| whole(K::Register(r, b)))?;
        }
        scope
            .check_params()
            .map_err(|b| whole(K::Register(Reg(0), b)))?;
        for t in &self.sig.results {
            if env.types().get(t.ty).is_none() {
                return Err(whole(K::Register(Reg(0), Broken::Missing)));
            }
        }

        let graph = Graph::of(self, &scope)?;
        let live = Live::of(self, &graph);
        let maps = Forward::run(self, &graph, &live)?;
        graph.check_cycles(self)?;
        Ok(self.assemble(&graph, &maps))
    }

    fn assemble(&self, graph: &Graph, maps: &Maps) -> Function {
        // The handlers that are left, and the one that stands for each.
        let mut handlers = Vec::new();
        let mut stands: Vec<Option<HandlerId>> = Vec::with_capacity(self.handlers.len());
        let mut kept = RegSetsWriter::new(&RegSet::new(self.regs.len()));
        for (h, set) in self.handlers.iter().zip(&maps.kept) {
            let outer = h.outer.and_then(|o| stands[o.index()]);
            match (graph.new_block(h.entry), set) {
                (Some(entry), Some(set)) => {
                    stands.push(Some(HandlerId(handlers.len() as u32)));
                    handlers.push(Handler { entry, outer, ..*h });
                    kept.push(set);
                }
                _ => stands.push(outer),
            }
        }

        let same_blocks = graph.order.len() == self.blocks.len();
        let empty = RegSet::new(self.regs.len());
        let (mut owned, mut live) = (RegSetsWriter::new(&empty), RegSetsWriter::new(&empty));
        let (mut code, mut blocks, mut sites) = (Vec::new(), Vec::new(), Vec::new());
        let mut waits = 0;
        for &b in &graph.order {
            let d = &self.blocks[b.index()];
            blocks.push(Block {
                start: code.len() as u32,
                site: sites.len() as u32,
            });
            let start = code.len() as u32;
            let mut site = 0;
            for (i, inst) in d.insts() {
                let info = inst.info();
                let at = if info.ends && !same_blocks {
                    // Only what ends a block names blocks.
                    let at = code.len() as u32;
                    graph.renumber(inst, &mut code);
                    at
                } else {
                    let from = d.starts[i] as usize;
                    let to = d.starts.get(i + 1).map_or(d.code.len(), |n| *n as usize);
                    code.extend_from_slice(&d.code[from..to]);
                    start + from as u32
                };
                if info.is_site() {
                    let (handler, pos) = d.sites[site];
                    let map = &maps.sites[b.index()][site];
                    owned.push(&map.owned);
                    sites.push(Site {
                        at,
                        handler: handler.and_then(|h| stands[h.index()]),
                        pos,
                        wait: map.live.as_ref().map(|l| {
                            live.push(l);
                            waits += 1;
                            waits - 1
                        }),
                    });
                    site += 1;
                }
            }
        }
        Function::from_parts(Parts {
            name: self.name.clone(),
            kind: self.kind,
            pos: self.pos,
            sig: self.sig.clone(),
            regs: self.regs.clone().into(),
            blocks: blocks.into(),
            code: code.into(),
            handlers: handlers.into(),
            sites: sites.into(),
            inlined: self.inlined.clone().into(),
            owned: owned.finish(),
            live: live.finish(),
            kept: kept.finish(),
        })
    }
}

type Error = (Option<(BlockId, u32)>, BuildErrorKind);

/// The blocks that are reached, and the edges between them.
struct Graph {
    /// The blocks that are reached, by their numbers.
    order: Vec<BlockId>,
    /// The place of each block in `order`.
    new: Vec<Option<u32>>,
    /// The blocks, each after those that it goes to, loops apart.
    post: Vec<BlockId>,
    /// For each block, the blocks that go to it, by a failure too.
    preds: Vec<Vec<BlockId>>,
    /// The handler that begins at a block.
    entry_of: Vec<Option<HandlerId>>,
}

impl Graph {
    fn of<E: Env + ?Sized>(f: &FuncBuilder, scope: &Scope<'_, E>) -> Result<Graph, Error> {
        use BuildErrorKind as K;
        let n = f.blocks.len();
        let mut entry_of = vec![None; n];
        for (i, h) in f.handlers.iter().enumerate() {
            let id = HandlerId(i as u32);
            let is_owned = f
                .regs
                .get(h.failure.index())
                .is_some_and(|r| r.ty == RegType::Failure && r.hold == Hold::Owned);
            if !is_owned {
                return Err((None, K::FailureRegister(id)));
            }
            if h.entry == BlockId(0) || entry_of[h.entry.index()].replace(id).is_some() {
                return Err((None, K::SharedEntry(id)));
            }
        }

        let mut graph = Graph {
            order: Vec::new(),
            new: vec![None; n],
            post: Vec::new(),
            preds: vec![Vec::new(); n],
            entry_of,
        };
        // Depth first, without recursion: a block and the edges left.
        let mut seen = vec![false; n];
        seen[0] = true;
        let mut stack = vec![(BlockId(0), graph.edges(f, scope, BlockId(0))?)];
        while let Some((b, edges)) = stack.last_mut() {
            let b = *b;
            match edges.pop() {
                Some(to) => {
                    graph.preds[to.index()].push(b);
                    if !std::mem::replace(&mut seen[to.index()], true) {
                        stack.push((to, graph.edges(f, scope, to)?));
                    }
                }
                None => {
                    graph.post.push(b);
                    stack.pop();
                }
            }
        }
        for (i, _) in seen.iter().enumerate().filter(|(_, s)| **s) {
            graph.new[i] = Some(graph.order.len() as u32);
            graph.order.push(BlockId(i as u32));
        }
        Ok(graph)
    }

    /// Checks the instructions of a block one by one, and gives the blocks
    /// that it goes to or fails into, each once.
    fn edges<E: Env + ?Sized>(
        &self,
        f: &FuncBuilder,
        scope: &Scope<'_, E>,
        b: BlockId,
    ) -> Result<Vec<BlockId>, Error> {
        use BuildErrorKind as K;
        let d = &f.blocks[b.index()];
        if !d.ended {
            return Err((None, K::Unfinished(b)));
        }
        let (mut edges, mut bad) = (Vec::new(), None);
        let mut site = 0;
        for (i, inst) in d.insts() {
            let place = Some((b, i as u32));
            scope.check(&inst).map_err(|e| (place, K::Rule(e)))?;
            let info = inst.info();
            if info.waits == Waits::Always && !f.sig.suspending {
                return Err((place, K::WaitInDirect));
            }
            if let Inst::Rollback { failure, .. } = inst {
                let handler = self.entry_of[b.index()].map(|h| f.handlers[h.index()]);
                let in_place = i == 0
                    && handler.is_some_and(|h| {
                        matches!(h.kind, HandlerKind::Catch { .. }) && h.failure == failure
                    });
                if !in_place {
                    return Err((place, K::Rollback));
                }
            }
            inst.for_each_successor(|to| {
                let kind = match self.entry_of.get(to.index()) {
                    None => K::NoBlock(to),
                    Some(Some(_)) => K::IntoHandler(to),
                    Some(None) if to == BlockId(0) => K::ToStart,
                    Some(None) => {
                        edges.push(to);
                        return;
                    }
                };
                bad.get_or_insert((place, kind));
            });
            if info.is_site() {
                f.failure_targets(d.sites[site].0, info.raises, |h| {
                    edges.push(f.handlers[h.index()].entry);
                });
                site += 1;
            }
        }
        if let Some(bad) = bad {
            return Err(bad);
        }
        edges.sort_unstable();
        edges.dedup();
        // They are taken from the end: the first block first.
        edges.reverse();
        Ok(edges)
    }

    fn new_block(&self, b: BlockId) -> Option<BlockId> {
        self.new[b.index()].map(BlockId)
    }

    /// Encodes an instruction with the new numbers of its blocks.
    fn renumber(&self, inst: Inst<'_>, code: &mut Vec<u8>) {
        let new = |b: BlockId| self.new_block(b).unwrap_or(b);
        let mut lists: Vec<Vec<BlockId>> = Vec::new();
        inst.for_each_operand(|_, o| {
            if let Operand::Blocks(bs) = o {
                lists.push(bs.iter().map(new).collect());
            }
        });
        let mut lists = lists.iter();
        let mut operands = Vec::with_capacity(6);
        inst.for_each_operand(|_, o| {
            operands.push(match o {
                Operand::Block(b) => Operand::Block(new(b)),
                Operand::Blocks(bs) => Operand::Blocks(lists.next().map_or(bs, |l| List::of(l))),
                o => o,
            });
        });
        Inst::from_operands(inst.op(), &operands)
            .unwrap_or(inst)
            .encode(code);
    }

    /// Whether every cycle passes a check. An edge counts as checked if the
    /// check of its block stands before the instruction that takes it.
    fn check_cycles(&self, f: &FuncBuilder) -> Result<(), Error> {
        let n = f.blocks.len();
        let mut edges: Vec<Vec<BlockId>> = vec![Vec::new(); n];
        for &b in &self.order {
            let d = &f.blocks[b.index()];
            let out = &mut edges[b.index()];
            let mut site = 0;
            for (_, inst) in d.insts() {
                if inst.op() == Op::SignalCheck {
                    break;
                }
                inst.for_each_successor(|to| out.push(to));
                let info = inst.info();
                if info.is_site() {
                    f.failure_targets(d.sites[site].0, info.raises, |h| {
                        out.push(f.handlers[h.index()].entry);
                    });
                    site += 1;
                }
            }
        }
        #[derive(Clone, Copy, PartialEq)]
        enum Mark {
            New,
            Open,
            Done,
        }
        let mut marks = vec![Mark::New; n];
        for &root in &self.order {
            if marks[root.index()] != Mark::New {
                continue;
            }
            marks[root.index()] = Mark::Open;
            let mut stack = vec![(root, 0)];
            while let Some((b, next)) = stack.last_mut() {
                match edges[b.index()].get(*next) {
                    Some(&to) => {
                        *next += 1;
                        match marks[to.index()] {
                            Mark::New => {
                                marks[to.index()] = Mark::Open;
                                stack.push((to, 0));
                            }
                            Mark::Open => return Err((None, BuildErrorKind::NoCheck(to))),
                            Mark::Done => {}
                        }
                    }
                    None => {
                        marks[b.index()] = Mark::Done;
                        stack.pop();
                    }
                }
            }
        }
        Ok(())
    }
}

/// Which registers are read later.
struct Live {
    /// At the start of each block.
    before: Vec<RegSet>,
    /// What each handler reads later, but the register of its failure, which
    /// it is given.
    handlers: Vec<RegSet>,
}

/// What an instruction does with its registers, once their holds are known.
#[derive(Default)]
struct Effects {
    reads: Vec<Reg>,
    moves: Vec<Reg>,
    updates: Vec<Reg>,
    writes: Vec<Reg>,
    on_first: Vec<Reg>,
}

impl Effects {
    fn of(&mut self, inst: &Inst<'_>, regs: &[RegDecl]) {
        for list in [
            &mut self.reads,
            &mut self.moves,
            &mut self.updates,
            &mut self.writes,
            &mut self.on_first,
        ] {
            list.clear();
        }
        inst.for_each_reg(|r, role, _| {
            match role {
                Role::Read => &mut self.reads,
                Role::Take if regs[r.index()].hold == Hold::Owned => &mut self.moves,
                Role::Take => &mut self.reads,
                Role::Move => &mut self.moves,
                Role::Update => &mut self.updates,
                Role::Write => &mut self.writes,
                Role::WriteOnFirst => &mut self.on_first,
            }
            .push(r);
        });
    }

    fn uses(&self) -> impl Iterator<Item = Reg> + '_ {
        self.reads
            .iter()
            .chain(&self.moves)
            .chain(&self.updates)
            .copied()
    }
}

impl Live {
    fn of(f: &FuncBuilder, graph: &Graph) -> Live {
        let empty = RegSet::new(f.regs.len());
        let mut live = Live {
            before: vec![empty.clone(); f.blocks.len()],
            handlers: vec![empty; f.handlers.len()],
        };
        let mut place = vec![0; f.blocks.len()];
        for (i, b) in graph.post.iter().enumerate() {
            place[b.index()] = i;
        }
        let mut effects = Effects::default();
        let mut work: BTreeSet<usize> = (0..graph.post.len()).collect();
        while let Some(i) = work.pop_first() {
            let b = graph.post[i];
            let before = live.block(f, b, &mut effects, |_, _| {});
            // It only grows from one time to the next, so what is new says
            // all, and the search for it stops at the first register.
            if before.first_missing(&live.before[b.index()]).is_none() {
                continue;
            }
            if let Some(h) = graph.entry_of[b.index()] {
                let mut reads = before.clone();
                reads.remove(f.handlers[h.index()].failure);
                live.handlers[h.index()] = reads;
            }
            live.before[b.index()] = before;
            work.extend(graph.preds[b.index()].iter().map(|p| place[p.index()]));
        }
        live
    }

    /// Goes through a block from its end, and gives the registers that are
    /// read at its start or later. `after` is told, for each instruction,
    /// what is read after it if it does not fail.
    fn block(
        &self,
        f: &FuncBuilder,
        b: BlockId,
        effects: &mut Effects,
        mut after: impl FnMut(usize, &RegSet),
    ) -> RegSet {
        let d = &f.blocks[b.index()];
        let mut live = RegSet::new(f.regs.len());
        let mut site = d.sites.len();
        for (i, inst) in d.insts().rev() {
            effects.of(&inst, &f.regs);
            let mut first = true;
            inst.for_each_successor(|to| {
                let to = &self.before[to.index()];
                if first && !effects.on_first.is_empty() {
                    let mut to = to.clone();
                    effects.on_first.iter().for_each(|r| to.remove(*r));
                    live.add_all(&to);
                } else {
                    live.add_all(to);
                }
                first = false;
            });
            after(i, &live);
            effects.writes.iter().for_each(|r| live.remove(*r));
            let info = inst.info();
            if info.is_site() {
                site -= 1;
                f.failure_targets(d.sites[site].0, info.raises, |h| {
                    live.add_all(&self.handlers[h.index()]);
                });
            }
            effects.uses().for_each(|r| live.insert(r));
        }
        live
    }
}

/// The maps of one site.
struct SiteMap {
    owned: RegSet,
    /// For one that can wait.
    live: Option<RegSet>,
}

struct Maps {
    /// By block and by site in it.
    sites: Vec<Vec<SiteMap>>,
    /// By handler; none for one that is not reached.
    kept: Vec<Option<RegSet>>,
}

/// Which registers borrow from each owned one.
struct Borrowers {
    of: Vec<Vec<Reg>>,
    /// Once more as sets, for the owners that have many.
    many: HashMap<Reg, RegSet>,
}

impl Borrowers {
    /// Up to so many are asked for one by one.
    const FEW: usize = 64;

    fn new(f: &FuncBuilder) -> Borrowers {
        let mut of = vec![Vec::new(); f.regs.len()];
        for (i, r) in f.regs.iter().enumerate() {
            if let Hold::Borrowed(Some(o)) = r.hold {
                of[o.index()].push(Reg(i as u32));
            }
        }
        let many = of.iter().enumerate().filter(|(_, by)| by.len() > Self::FEW);
        let many = many.map(|(o, by)| {
            let mut set = RegSet::new(f.regs.len());
            by.iter().for_each(|r| set.insert(*r));
            (Reg(o as u32), set)
        });
        Borrowers {
            many: many.collect(),
            of,
        }
    }

    /// The first register that borrows from `owner` and is in `live`.
    fn first(&self, owner: Reg, live: &RegSet) -> Option<Reg> {
        match self.many.get(&owner) {
            Some(by) => by.first_common(live),
            None => self.of[owner.index()]
                .iter()
                .copied()
                .find(|r| live.has(*r)),
        }
    }
}

/// What the operands of one instruction have done with each register so
/// far. An instruction can name as many registers as it likes, so they are
/// not compared with each other.
struct Named {
    /// For each register, the last instruction that read it, that changed it
    /// and that wrote it.
    read: Vec<u32>,
    changed: Vec<u32>,
    written: Vec<u32>,
    /// The last instruction that read a register borrowed from this one, and
    /// the register.
    lent: Vec<(u32, Reg)>,
    /// The number of the instruction. One function has fewer than 2³²: each
    /// takes a byte.
    now: u32,
}

impl Named {
    fn new(registers: usize) -> Named {
        Named {
            read: vec![0; registers],
            changed: vec![0; registers],
            written: vec![0; registers],
            lent: vec![(0, Reg(0)); registers],
            now: 0,
        }
    }
}

/// The forward pass: which owned registers are full.
struct Forward<'f> {
    f: &'f FuncBuilder,
    live: &'f Live,
    borrowers: &'f Borrowers,
    named: Named,
    /// The owned registers that are full at the start of each block, once an
    /// edge into it was seen.
    full: Vec<Option<RegSet>>,
    work: Vec<BlockId>,
}

impl<'f> Forward<'f> {
    fn run(f: &'f FuncBuilder, graph: &Graph, live: &'f Live) -> Result<Maps, Error> {
        let borrowers = Borrowers::new(f);
        for h in &f.handlers {
            // Unwinding releases what this register held before.
            if let Some(reg) = borrowers.first(h.failure, &live.before[h.entry.index()]) {
                let handler = graph.entry_of[h.entry.index()].unwrap_or(HandlerId(0));
                let kind = BuildErrorKind::EmptyInHandler { handler, reg };
                return Err((Some((h.entry, 0)), kind));
            }
        }
        let empty = RegSet::new(f.regs.len());

        // What is read later and never written on the way from the start is
        // read empty. That answers for every register that is not owned.
        let mut start = empty.clone();
        let mut unset = live.before[0].clone();
        for (i, r) in f.regs[..f.sig.params.len()].iter().enumerate() {
            let param = Reg(i as u32);
            unset.remove(param);
            if r.hold == Hold::Owned {
                start.insert(param);
            }
        }
        if let Some(r) = unset.first_missing(&empty) {
            return Err(empty_read(f, r));
        }

        let mut wanted = Wanted::of(f, graph);
        let pass = |kept: &[RegSet]| Forward::pass(f, graph, live, &borrowers, &start, kept);
        let first = match pass(&wanted.kept) {
            Err(first) if !f.handlers.is_empty() => first,
            maps => return maps,
        };
        wanted.agree(&start);
        pass(&wanted.kept).map_err(|second| match first.1 {
            // The handlers agree about this register now, and something else
            // is wrong.
            BuildErrorKind::EdgesDisagree { reg, .. } if second.1.reg() != Some(reg) => second,
            _ => first,
        })
    }

    /// Goes through the function once, with what each handler keeps.
    fn pass(
        f: &'f FuncBuilder,
        graph: &Graph,
        live: &'f Live,
        borrowers: &'f Borrowers,
        start: &RegSet,
        kept: &[RegSet],
    ) -> Result<Maps, Error> {
        let mut pass = Forward {
            f,
            live,
            borrowers,
            named: Named::new(f.regs.len()),
            full: vec![None; f.blocks.len()],
            work: vec![BlockId(0)],
        };
        let mut maps = Maps {
            sites: f.blocks.iter().map(|_| Vec::new()).collect(),
            kept: vec![None; f.handlers.len()],
        };
        for (i, h) in f.handlers.iter().enumerate() {
            if graph.new_block(h.entry).is_none() {
                continue;
            }
            let mut full = kept[i].clone();
            full.insert(h.failure);
            pass.full[h.entry.index()] = Some(full);
            pass.work.push(h.entry);
            maps.kept[i] = Some(kept[i].clone());
        }
        pass.full[0] = Some(start.clone());

        let mut effects = Effects::default();
        while let Some(b) = pass.work.pop() {
            let sites = pass.block(b, &maps.kept, &mut effects)?;
            maps.sites[b.index()] = sites;
        }
        Ok(maps)
    }

    fn block(
        &mut self,
        b: BlockId,
        kept: &[Option<RegSet>],
        effects: &mut Effects,
    ) -> Result<Vec<SiteMap>, Error> {
        use BuildErrorKind as K;
        let (f, live) = (self.f, self.live);
        let d = &f.blocks[b.index()];
        let mut after = vec![RegSet::new(f.regs.len()); d.starts.len()];
        live.block(f, b, effects, |i, set| after[i] = set.clone());
        let mut full = self.full[b.index()]
            .clone()
            .unwrap_or_else(|| RegSet::new(f.regs.len()));
        let mut sites: Vec<SiteMap> = Vec::with_capacity(d.sites.len());

        for (i, inst) in d.insts() {
            let bad = |k: K| (Some((b, i as u32)), k);
            let hold = |r: Reg| f.regs[r.index()].hold;
            let info = inst.info();
            effects.of(&inst, &f.regs);

            // What is used is full. The others were answered for as a whole.
            for r in effects.uses() {
                if hold(r) == Hold::Owned && !full.has(r) {
                    return Err(bad(K::Empty(r)));
                }
            }
            self.apart(effects, &after[i]).map_err(bad)?;
            effects.moves.iter().for_each(|r| full.remove(*r));

            if info.is_site() {
                let handler = d.sites[sites.len()].0;
                let mut on_failure = RegSet::new(f.regs.len());
                let mut missing = None;
                f.failure_targets(handler, info.raises, |h| {
                    let reads = &live.handlers[h.index()];
                    on_failure.add_all(reads);
                    if missing.is_some() {
                        return;
                    }
                    let owned = kept[h.index()]
                        .as_ref()
                        .and_then(|k| k.first_missing(&full));
                    let written = effects.writes.iter().copied().find(|r| reads.has(*r));
                    missing = owned
                        .or(written)
                        .map(|reg| K::EmptyInHandler { handler: h, reg });
                });
                if let Some(k) = missing {
                    return Err(bad(k));
                }
                let live = info.waits_in(f.sig.suspending).then(|| {
                    let mut live = after[i].clone();
                    effects.writes.iter().for_each(|r| live.remove(*r));
                    live.add_all(&on_failure);
                    live
                });
                sites.push(SiteMap {
                    owned: full.clone(),
                    live,
                });
            }

            self.write(&effects.writes, &after[i], &mut full)
                .map_err(bad)?;
            if !info.ends {
                continue;
            }
            if inst.op() == Op::Return
                && let Some(r) = full.first_missing(&RegSet::new(f.regs.len()))
            {
                return Err(bad(K::LostCount(r)));
            }
            let mut result = Ok(());
            let mut first = true;
            inst.for_each_successor(|to| {
                if result.is_ok() {
                    let mut full = full.clone();
                    if std::mem::take(&mut first) {
                        let after = &live.before[to.index()];
                        let write = self.write(&effects.on_first, after, &mut full);
                        result = write.map_err(bad);
                    }
                    if result.is_ok() {
                        result = self.edge(to, full).map_err(bad);
                    }
                }
            });
            result?;
        }
        Ok(sites)
    }

    /// Whether what the instruction changes is named by no other operand of
    /// it: a register that it moves or updates is not read too, nor is one
    /// that borrows from it, now or later (`after`).
    fn apart(&mut self, effects: &Effects, after: &RegSet) -> Result<(), BuildErrorKind> {
        use BuildErrorKind as K;
        let regs = &self.f.regs;
        let named = &mut self.named;
        named.now += 1;
        let now = named.now;
        for &r in &effects.reads {
            named.read[r.index()] = now;
            if let Hold::Borrowed(Some(o)) = regs[r.index()].hold
                && named.lent[o.index()].0 != now
            {
                named.lent[o.index()] = (now, r);
            }
        }
        for &r in effects.moves.iter().chain(&effects.updates) {
            let changed = std::mem::replace(&mut named.changed[r.index()], now);
            if regs[r.index()].hold != Hold::Owned {
                continue;
            }
            if named.read[r.index()] == now || changed == now {
                return Err(K::MovedAndRead(r));
            }
            let (read, by) = named.lent[r.index()];
            let by = (read == now).then_some(by);
            if let Some(by) = by.or_else(|| self.borrowers.first(r, after)) {
                return Err(K::Borrowed { owner: r, by });
            }
        }
        Ok(())
    }

    /// Fills the registers that an instruction writes, on one edge or on
    /// all. `after` is what is read later there. A register among it that
    /// borrows from an owner written here was filled before, from what the
    /// owner held then: no instruction gives a count and a part of it.
    fn write(
        &mut self,
        writes: &[Reg],
        after: &RegSet,
        full: &mut RegSet,
    ) -> Result<(), BuildErrorKind> {
        use BuildErrorKind as K;
        let now = self.named.now;
        for &r in writes {
            let moved = self.f.regs[r.index()].hold == Hold::Owned;
            let updated = self.named.changed[r.index()] == now && !moved;
            if std::mem::replace(&mut self.named.written[r.index()], now) == now || updated {
                return Err(K::Twice(r));
            }
            if self.f.regs[r.index()].hold == Hold::Owned {
                if full.has(r) {
                    return Err(K::Full(r));
                }
                if let Some(by) = self.borrowers.first(r, after) {
                    return Err(K::Borrowed { owner: r, by });
                }
                full.insert(r);
            }
        }
        for &r in writes {
            if let Hold::Borrowed(Some(o)) = self.f.regs[r.index()].hold
                && !full.has(o)
            {
                return Err(K::NoOwner { owner: o, by: r });
            }
        }
        Ok(())
    }

    /// Comes to a block with these owned registers full.
    fn edge(&mut self, to: BlockId, full: RegSet) -> Result<(), BuildErrorKind> {
        match &self.full[to.index()] {
            None => {
                self.full[to.index()] = Some(full);
                self.work.push(to);
                Ok(())
            }
            Some(before) => match before.first_difference(&full) {
                None => Ok(()),
                Some((reg, _)) => Err(BuildErrorKind::EdgesDisagree { block: to, reg }),
            },
        }
    }
}

/// Finds a read of a register that nothing has written, for the message.
fn empty_read(f: &FuncBuilder, r: Reg) -> Error {
    let mut seen = vec![false; f.blocks.len()];
    let mut work = vec![BlockId(0)];
    let mut effects = Effects::default();
    'blocks: while let Some(b) = work.pop() {
        if std::mem::replace(&mut seen[b.index()], true) {
            continue;
        }
        let d = &f.blocks[b.index()];
        let mut site = 0;
        for (i, inst) in d.insts() {
            effects.of(&inst, &f.regs);
            if effects.uses().any(|x| x == r) {
                return (Some((b, i as u32)), BuildErrorKind::Empty(r));
            }
            let info = inst.info();
            if info.is_site() {
                f.failure_targets(d.sites[site].0, info.raises, |h| {
                    work.push(f.handlers[h.index()].entry);
                });
                site += 1;
            }
            if effects.writes.contains(&r) {
                continue 'blocks;
            }
            let skip_first = effects.on_first.contains(&r);
            let mut first = true;
            inst.for_each_successor(|to| {
                if !(std::mem::take(&mut first) && skip_first) {
                    work.push(to);
                }
            });
        }
    }
    (None, BuildErrorKind::Empty(r))
}

/// Which owned registers have to be full.
///
/// Backwards from where they are needed: an owned register is wanted where
/// it is used later, where something borrowed from it is read or filled
/// later, and at a site whose handler keeps it. What is wanted at the entry
/// of a handler is what the handler keeps. The sets only grow, and a block is
/// looked at again only when one that it goes to or fails into wants more.
struct Wanted<'f> {
    f: &'f FuncBuilder,
    graph: &'f Graph,
    /// The place of each block in [`Graph::post`].
    place: Vec<usize>,
    /// At the start of each block.
    before: Vec<RegSet>,
    /// By each handler. The register of its failure, which it is given, is
    /// not among them.
    kept: Vec<RegSet>,
    /// The blocks to look at again, by their places.
    work: BTreeSet<usize>,
}

impl<'f> Wanted<'f> {
    /// What the code asks for. A function without handlers keeps nothing.
    fn of(f: &'f FuncBuilder, graph: &'f Graph) -> Wanted<'f> {
        let empty = RegSet::new(f.regs.len());
        let mut wanted = Wanted {
            f,
            graph,
            place: vec![0; f.blocks.len()],
            before: vec![empty.clone(); f.blocks.len()],
            kept: vec![empty; f.handlers.len()],
            work: BTreeSet::new(),
        };
        if f.handlers.is_empty() {
            return wanted;
        }
        for (i, b) in graph.post.iter().enumerate() {
            wanted.place[b.index()] = i;
        }
        wanted.work.extend(0..graph.post.len());
        let mut effects = Effects::default();
        while let Some(i) = wanted.work.pop_first() {
            wanted.look_at(graph.post[i], &mut effects);
        }
        wanted
    }

    /// Adds what is wanted for all edges into a block to agree: every
    /// register that is full there by some edge. A register that a handler
    /// keeps can so make another one keep it.
    ///
    /// What is full goes forwards from the start and from the handlers, and
    /// what is wanted goes backwards. Each goes on from what the other has
    /// changed: what is full first, and then one block that wants, the last
    /// one in the order of the code. So a long block with the sites of many
    /// handlers waits until these agree with each other.
    fn agree(&mut self, start: &RegSet) {
        let (f, graph) = (self.f, self.graph);
        let mut full = vec![RegSet::new(f.regs.len()); f.blocks.len()];
        full[0] = start.clone();
        for h in 0..f.handlers.len() {
            self.fill_entry(HandlerId(h as u32), &mut full);
        }
        // By the places of the blocks: the first in the code is the last.
        let mut ahead: BTreeSet<usize> = (0..graph.post.len()).collect();
        let mut effects = Effects::default();
        loop {
            if let Some(i) = ahead.pop_last() {
                let b = graph.post[i];
                let now = full[b.index()].clone();
                self.flow(b, now, &mut effects, |wanted, to, now| {
                    if now.first_missing(&full[to.index()]).is_some() {
                        full[to.index()].add_all(now);
                        ahead.insert(wanted.place[to.index()]);
                        wanted.want(to, now);
                    }
                });
            } else if let Some(i) = self.work.pop_first() {
                let b = graph.post[i];
                if let Some(h) = self.look_at(b, &mut effects) {
                    self.fill_entry(h, &mut full);
                    ahead.insert(i);
                }
            } else {
                return;
            }
        }
    }

    /// At the entry of a handler what it keeps is full, and its failure.
    fn fill_entry(&self, h: HandlerId, full: &mut [RegSet]) {
        let handler = &self.f.handlers[h.index()];
        let entry = &mut full[handler.entry.index()];
        *entry = self.kept[h.index()].clone();
        entry.insert(handler.failure);
    }

    /// Follows the owned registers that are full through a block, and gives
    /// those that are full on each edge out of it.
    fn flow(
        &mut self,
        b: BlockId,
        mut now: RegSet,
        effects: &mut Effects,
        mut edge: impl FnMut(&mut Self, BlockId, &RegSet),
    ) {
        let f = self.f;
        let owned = |r: &&Reg| f.regs[r.index()].hold == Hold::Owned;
        for (_, inst) in f.blocks[b.index()].insts() {
            effects.of(&inst, &f.regs);
            effects.moves.iter().for_each(|r| now.remove(*r));
            let writes = effects.writes.iter().filter(owned);
            writes.for_each(|r| now.insert(*r));
            let mut first = true;
            inst.for_each_successor(|to| {
                if std::mem::take(&mut first) && !effects.on_first.is_empty() {
                    let mut now = now.clone();
                    let writes = effects.on_first.iter().filter(owned);
                    writes.for_each(|r| now.insert(*r));
                    edge(self, to, &now);
                } else {
                    edge(self, to, &now);
                }
            });
        }
    }

    /// Works out what is wanted at the start of a block once more. If a
    /// handler then keeps more than before, it gives that.
    fn look_at(&mut self, b: BlockId, effects: &mut Effects) -> Option<HandlerId> {
        let now = self.block(b, effects);
        self.want(b, &now)
    }

    /// Adds registers to what is wanted at the start of a block. If a
    /// handler then keeps more than before, it gives that.
    fn want(&mut self, b: BlockId, more: &RegSet) -> Option<HandlerId> {
        let before = &mut self.before[b.index()];
        more.first_missing(before)?;
        before.add_all(more);
        let handler = self.graph.entry_of[b.index()];
        if let Some(h) = handler {
            let mut kept = before.clone();
            kept.remove(self.f.handlers[h.index()].failure);
            kept.first_missing(&self.kept[h.index()])?;
            self.kept[h.index()] = kept;
        }
        let preds = &self.graph.preds[b.index()];
        self.work
            .extend(preds.iter().map(|p| self.place[p.index()]));
        handler
    }

    /// Goes through a block from its end, and gives what is wanted at its
    /// start.
    fn block(&self, b: BlockId, effects: &mut Effects) -> RegSet {
        /// Undoes the writes: before them the registers are not wanted, but
        /// the owners of those that borrow are. What borrows from an owner
        /// that is written, and is read later, is refused by the forward pass.
        fn undo(regs: &[RegDecl], writes: &[Reg], now: &mut RegSet) {
            for r in writes {
                if let Hold::Borrowed(Some(o)) = regs[r.index()].hold {
                    now.insert(o);
                }
            }
            writes.iter().for_each(|r| now.remove(*r));
        }
        let f = self.f;
        let d = &f.blocks[b.index()];
        let mut now = RegSet::new(f.regs.len());
        let mut site = d.sites.len();
        for (_, inst) in d.insts().rev() {
            effects.of(&inst, &f.regs);
            let mut first = true;
            inst.for_each_successor(|to| {
                let to = &self.before[to.index()];
                if std::mem::take(&mut first) && !effects.on_first.is_empty() {
                    let mut to = to.clone();
                    undo(&f.regs, &effects.on_first, &mut to);
                    now.add_all(&to);
                } else {
                    now.add_all(to);
                }
            });
            undo(&f.regs, &effects.writes, &mut now);
            let info = inst.info();
            if info.is_site() {
                site -= 1;
                f.failure_targets(d.sites[site].0, info.raises, |h| {
                    now.add_all(&self.kept[h.index()]);
                });
            }
            for r in effects.uses() {
                match f.regs[r.index()].hold {
                    Hold::Owned => now.insert(r),
                    Hold::Borrowed(Some(o)) => now.insert(o),
                    Hold::Plain | Hold::Borrowed(None) => {}
                }
            }
        }
        now
    }
}

/// Shorthands for the types of registers.
impl RegType {
    /// A value of this type or `null`.
    pub const fn nullable(ty: TypeId) -> RegType {
        RegType::Value(TyRef::nullable(ty))
    }
}
