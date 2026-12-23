//! The verifier: it refuses an ill-formed function before any back end sees
//! it (§11.1).
//!
//! [`verify`] is for a whole image, [`verify_function`] for whoever changes
//! one function. Both read what is there and compute nothing that is kept.
//!
//! # What it relies on
//!
//! A function has a *form*, which [`Image::read`](crate::image::Image::read),
//! [`ImageBuilder::finish`](crate::image::ImageBuilder::finish) and the
//! parser of [`text`](crate::text) check: every index names something, the
//! code can be decoded, the last block ends, there are as many sites and maps
//! as the code asks for, and each map is packed in its one form. None of that
//! is looked at again here, and no [`Reason`] exists for it.
//!
//! **If you write a pass:** `verify_function` takes a function that has this
//! form. One that a [`FuncBuilder`](crate::lir::builder::FuncBuilder) made
//! from what your pass changed has it. The verifier relies on nothing else
//! about the function: not that it is reached, not that a register is full
//! where it is used, not that a map is right.
//!
//! # What it refuses, and in which order
//!
//! The first refusal is given, and it is the same each time:
//!
//! 1. the declarations of the registers, in their order ([`Reason::Register`]);
//!    then the parameters ([`Reason::Param`]);
//! 2. the handlers, in their order, each for [`Reason::FailureRegister`],
//!    [`Reason::SharedEntry`] and [`Reason::FailureKept`];
//! 3. the instructions, in the order of the code, each by itself:
//!    [`Reason::Rule`], [`Reason::WaitInDirect`], [`Reason::Rollback`], and
//!    for each block that it goes to [`Reason::ToStart`] or
//!    [`Reason::IntoHandler`];
//! 4. the blocks that no way comes to: the first one ([`Reason::Unreached`]);
//! 5. the cycles without a check ([`Reason::NoCheck`]);
//! 6. what flows. The blocks are gone through in the order of a search from
//!    block 0, each before those that it goes to but for the ways back of
//!    loops, and in each block the instructions in turn. Of one instruction:
//!    1. each register that it uses, in the order of its operands:
//!       [`Reason::Empty`], [`Reason::Borrowed`];
//!    2. if it moves or updates an owned register, once more each that it
//!       uses: [`Reason::MovedAndRead`], [`Reason::Borrowed`];
//!    3. each register that it writes: [`Reason::Twice`], [`Reason::Full`];
//!    4. once more each of those: [`Reason::NoOwner`];
//!    5. of a `return`: [`Reason::LostCount`];
//!    6. each block that it goes to: [`Reason::EdgesDisagree`];
//! 7. the maps of the sites, in the order of the sites, and of each one
//!    [`Reason::EmptyInHandler`], [`Reason::OwnedMap`] and
//!    [`Reason::LiveMap`]. Of several registers for which a map is wrong it
//!    is the one with the lowest number.
//!
//! So a map is only spoken of in a function whose code is right: a mistake
//! in the code nearly always makes a map wrong too, and the code is where
//! it has to be mended. For the same reason a handler that keeps its own
//! failure register is refused early: that register is not full at the sites
//! either.
//!
//! # What it computes
//!
//! A function is read once, into the uses and writes of each instruction and
//! into its edges, those of failures included (`code.rs`). A failure goes to
//! the innermost handler around the site that takes it; each handler
//! says for each class who that is, so nothing walks outwards at a site.
//! Then, with sets of registers (`set.rs`):
//!
//! - *Which owned registers are full* where a block begins. That follows from
//!   any one edge, since all have to agree, so one pass finds it and compares
//!   the others. At a handler it is what the handler keeps, and the failure.
//! - *Which other registers may be empty*, and *of which that borrow the
//!   content may be gone*: the least sets that hold on every edge, found in
//!   sweeps over the blocks (`graph.rs`), and for what these leave by taking
//!   blocks out of the graph (`shrink.rs`). They grow, so union is all that
//!   the sweeps need; "written on every way" would need intersection.
//! - *Which registers are read later*, for a function with sites that wait:
//!   the same against the edges.
//!
//! That the builder does the like is no reason to share its code: a mistake
//! there would then be one here.
//!
//! # Time and memory
//!
//! With n for code, edges and packed maps together, a function takes time
//! and memory in proportion to n · log n where sets of neighbours differ in
//! what the code between them names. The sets are four words for a function
//! with up to 256 registers, and for a larger one trees that share what they
//! have in common; sites next to each other are never compared as a whole:
//! what was known at the last one is passed over. So long code with
//! many registers full, many edges into one block, handlers inside each
//! other, and many registers that borrow from one owner that is changed often
//! (its borrowers are one range) stay in that bound.
//!
//! So do loops, inside each other or not, whatever leaves them and where, and
//! most cycles that can be entered in several places. A function without
//! loops is settled by one sweep over its blocks and an ordinary one by few.
//! For one that is not after three times its blocks and edges, the blocks are
//! taken out of the graph one by one (`shrink.rs`), at a bounded number of
//! set operations for each. The tests double each of these shapes and count.
//!
//! There are two ways out of that bound:
//!
//! - *Sets that share nothing*: many edges between blocks, each with other
//!   registers written on the way to it, and these scattered over the
//!   numbers. Then a set operation costs one step for each 64 registers, and
//!   there are some of them for each edge. A set of its own for an edge costs
//!   as much memory; without this it is in proportion to the code.
//! - *Blocks that cannot be taken out at that price*: cycles that go through
//!   each other so that every block has many ways in and many out, more than
//!   any front end makes of a program. By turns they are visited, and taken
//!   out at a higher price, so that a function takes little longer than the
//!   shorter of the two would: the set operations are for each pair of a way
//!   in and a way out, and no longer for each edge. Only when sixteen times
//!   as many ways have been made as there were blocks and edges is what is
//!   left visited to the end, each block again for what is new to it: at
//!   worst twice for every register. No function is known that comes to this:
//!   long rows, grids, layers that go back and forth, graphs made at random
//!   and these together took at most some twenty visits for each block, and
//!   about a quarter of the ways that there may be.
//!
//! Where one function does both, they multiply.
//!
//! Nothing is recursive but the walk through a set, which is six levels deep
//! at most.
//!
//! It allocates: a few lists for each function, and nodes of sets for one
//! with more than 256 registers.
//!
//! # Alternatives rejected
//!
//! - **Computing the maps anew and comparing bytes**: simple, and it refuses
//!   a live map that names a register more than it must, which does no harm
//!   and which a pass that moves code may leave. It also says that a map is
//!   wrong and not in which register.
//! - **Bit vectors for each block**: registers × blocks, 5 GB for a function
//!   of 200,000 lines.
//! - **One analysis for each register** (from its uses back to its writes):
//!   in proportion to the blocks for each register that lives long.
//! - **A bit "gone" for the owner in place of its borrowers**: an owner that
//!   is filled anew would make what borrowed from its last content good
//!   again.
//! - **Refusing at the write of the owner**, as the builder does where the
//!   borrowed register is read later: that needs to know what is read later
//!   in every function, and here only those that wait pay for it.
//! - **Collecting all refusals**: after the first one the state is a guess.

mod code;
mod flow;
mod graph;
#[cfg(test)]
mod growth;
mod maps;
mod set;
mod shrink;

use core::fmt;

use crate::image::Image;
use crate::lir::func::Function;
use crate::lir::id::{BlockId, FuncId, HandlerId, Reg};
use crate::lir::rules::{Broken, Env, RuleError};

/// The block and the number of the instruction in it, where there is one.
type At = Option<(BlockId, u32)>;

/// Why a function is refused.
#[derive(Clone, PartialEq, Eq, Debug)]
#[non_exhaustive]
pub struct Refusal {
    /// The function.
    pub func: FuncId,
    /// Its name.
    pub name: Box<str>,
    /// The block and the number of the instruction in it, from 0. None where
    /// the function as a whole is wrong.
    pub place: Option<(BlockId, u32)>,
    /// What is wrong.
    pub reason: Reason,
}

/// What is wrong with a function.
///
/// Its cases are all there are, so that a test can match them without a
/// wildcard and shows that it knows each.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Reason {
    /// The declaration of a register does not hold together.
    Register(Reg, Broken),
    /// A parameter that is moved is in a register that does not own, or one
    /// that is borrowed in a register that does.
    Param(Reg),

    /// The register that receives the failure of a handler is not an owned
    /// one for failures.
    FailureRegister(HandlerId),
    /// The entry of a handler is the first block, or that of another
    /// handler.
    SharedEntry(HandlerId),
    /// An instruction goes to block 0.
    ToStart,
    /// An instruction goes to the entry of a handler.
    IntoHandler(BlockId),
    /// No way from block 0 comes to this block, by a failure either.
    Unreached(BlockId),
    /// A cycle of blocks without a `signal_check`, through this block.
    NoCheck(BlockId),

    /// An instruction breaks a rule of the table.
    Rule(RuleError),
    /// An instruction that always waits, in a direct function.
    WaitInDirect,
    /// A `rollback` that is not the first instruction of a catch handler, or
    /// is given another failure than the one caught.
    Rollback,

    /// The register is used where, on some way there, nothing was written to
    /// it or its content was moved away.
    Empty(Reg),
    /// The owned register is written while it is full.
    Full(Reg),
    /// One instruction writes the register twice, or updates and writes it:
    /// which value it then has is not said.
    Twice(Reg),
    /// One instruction moves or updates the owned register and uses it
    /// besides.
    MovedAndRead(Reg),
    /// A register that borrows is written while its owner is empty.
    NoOwner {
        /// The owned register.
        owner: Reg,
        /// The register that borrows from it.
        by: Reg,
    },
    /// The register is used after its owner lost or changed, on some way,
    /// what it borrowed from; or by the instruction that does so.
    Borrowed {
        /// The owned register.
        owner: Reg,
        /// The register that borrows from it.
        by: Reg,
    },
    /// The owned register is still full when the function returns.
    LostCount(Reg),
    /// The edges into the block do not agree on whether the owned register is
    /// full.
    EdgesDisagree {
        /// The block.
        block: BlockId,
        /// The register.
        reg: Reg,
    },

    /// The handler keeps the register, which is empty when this site fails.
    EmptyInHandler {
        /// The handler.
        handler: HandlerId,
        /// The register.
        reg: Reg,
    },
    /// The handler keeps the register that its failure is written to.
    FailureKept(HandlerId),
    /// The owned map of the site is wrong in this register.
    OwnedMap {
        /// The register.
        reg: Reg,
        /// It is full and the map lacks it; if not, the map has it and it is
        /// empty.
        missing: bool,
    },
    /// The live map of the site is wrong in this register.
    LiveMap {
        /// The register.
        reg: Reg,
        /// It is read later and the map lacks it; if not, the map has it,
        /// nothing reads it, and the owned map does not have it either.
        missing: bool,
    },
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "function {} `{}`", self.func, self.name)?;
        if let Some((b, i)) = self.place {
            write!(f, ", {b}, instruction {i}")?;
        }
        write!(f, ": {}", self.reason)
    }
}

impl std::error::Error for Refusal {}

impl fmt::Display for Reason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use Reason as R;
        match self {
            R::Register(r, _) => write!(f, "{r} cannot be declared so"),
            R::Param(r) => write!(f, "{r} is not held as the parameter is passed"),
            R::FailureRegister(h) => write!(f, "{h} has no register for its failure"),
            R::SharedEntry(h) => {
                write!(
                    f,
                    "the entry of {h} is the first block or another handler's"
                )
            }
            R::ToStart => f.write_str("goes to the first block"),
            R::IntoHandler(b) => write!(f, "goes to {b}, the entry of a handler"),
            R::Unreached(b) => write!(f, "nothing comes to {b}"),
            R::NoCheck(b) => write!(f, "a cycle through {b} without a signal_check"),
            R::Rule(e) => write!(f, "{e}"),
            R::WaitInDirect => f.write_str("a direct function cannot wait"),
            R::Rollback => f.write_str("a rollback out of its place"),
            R::Empty(r) => write!(f, "{r} is empty"),
            R::Full(r) => write!(f, "{r} is full, and its count would be lost"),
            R::Twice(r) => write!(f, "{r} is written twice"),
            R::MovedAndRead(r) => write!(f, "{r} is changed and read at once"),
            R::NoOwner { owner, by } => write!(f, "{owner}, the owner of {by}, is empty"),
            R::Borrowed { owner, by } => {
                write!(f, "what {by} borrowed from {owner} is gone")
            }
            R::LostCount(r) => write!(f, "{r} is still full at the return"),
            R::EdgesDisagree { block, reg } => write!(
                f,
                "the edges into {block} do not agree on whether {reg} is full"
            ),
            R::EmptyInHandler { handler, reg } => {
                write!(f, "{handler} keeps {reg}, which is empty when this fails")
            }
            R::FailureKept(h) => write!(f, "{h} keeps the register of its own failure"),
            R::OwnedMap { reg, missing: true } => write!(f, "the owned map lacks {reg}"),
            R::OwnedMap { reg, .. } => write!(f, "the owned map has {reg}, which is empty"),
            R::LiveMap { reg, missing: true } => {
                write!(f, "the live map lacks {reg}, which is read later")
            }
            R::LiveMap { reg, .. } => {
                write!(f, "the live map has {reg}, which nothing reads later")
            }
        }
    }
}

/// Verifies every function of an image, in their order, and gives the first
/// refusal.
pub fn verify(image: &Image) -> Result<(), Refusal> {
    for (i, f) in image.functions().iter().enumerate() {
        verify_function(image, FuncId(i as u32), f)?;
    }
    Ok(())
}

/// Verifies one function, for a pass that changed it.
///
/// `env` is the image that the function is part of, finished or being built,
/// and `id` its number there, which is only repeated in the refusal. The
/// function must have the form that this module's notes name; one from a
/// [`FuncBuilder`](crate::lir::builder::FuncBuilder), from the parser of
/// [`text`](crate::text) or from a finished image has it.
pub fn verify_function(env: &(impl Env + ?Sized), id: FuncId, f: &Function) -> Result<(), Refusal> {
    let work = checked(env, f).map_err(|(place, reason)| Refusal {
        func: id,
        name: f.name().into(),
        place,
        reason,
    });
    work.map(|_| ())
}

/// What the analyses did, for the tests that count it.
#[derive(Debug)]
#[cfg_attr(not(test), allow(dead_code))]
struct Work {
    /// How often blocks were visited, over all sweeps, for what is written
    /// and what is gone, and for what is read later.
    along: usize,
    against: usize,
}

fn checked(env: &(impl Env + ?Sized), f: &Function) -> Result<Work, (At, Reason)> {
    let code = code::Code::read(env, f)?;
    let graph = graph::Graph::of(&code);
    if let Some(b) = graph.unreached() {
        return Err((None, Reason::Unreached(BlockId(b))));
    }
    if let Some(b) = graph.unchecked(&code) {
        return Err((None, Reason::NoCheck(BlockId(b))));
    }
    let owned = flow::check(&code, &graph, f.signature().params.len())?;
    let later = maps::Later::of(&code, &graph, f, graph.enough(&code));
    maps::check(&code, f, &owned, &later)?;
    Ok(Work {
        along: owned.visits,
        against: later.visits,
    })
}
