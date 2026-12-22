//! The maps of a function, worked out a second time.
//!
//! The builder finds them with sets of registers that it carries from block
//! to block until nothing changes. This file asks for one register at a time
//! and follows the paths, from the rules of `lir::func` and `lir::inst`
//! alone: is there a way from here on which the register is read before it is
//! written? It is slow, and shares no code with the builder. The examples
//! and programs made at random must get the same answers from both.

use std::collections::BTreeSet;

use ryo_ir::image::Image;
use ryo_ir::lir::abi::FailureClass;
use ryo_ir::lir::examples;
use ryo_ir::lir::func::{Function, Signature};
use ryo_ir::lir::id::{BlockId, HandlerId, Reg, SiteId};
use ryo_ir::lir::inst::{Inst, Role};
use ryo_ir::lir::reg::{Hold, RegType};
use ryo_ir::lir::ty::{Kind, TypeTable};

#[path = "lir_gen.rs"]
mod programs;

/// The words of a register, said again from the rule: one for a reference
/// and for each scalar but `decimal` and a UUID, which have two; one more
/// for a scalar that can be null.
fn words(types: &TypeTable, t: RegType) -> u32 {
    let t = match t {
        RegType::Value(t) => t,
        RegType::Failure | RegType::Mark | RegType::Reader(_) => return 1,
        RegType::Cursor => return 2,
    };
    let scalar = match types.kind(t.ty).unwrap() {
        Kind::Decimal => 2,
        Kind::Bool | Kind::Int | Kind::Float | Kind::Time | Kind::Date | Kind::Duration => 1,
        // Its number.
        Kind::PlainEnum { .. } => 1,
        // The examples and programs have no `id` of a UUID.
        _ => return 1,
    };
    scalar + u32::from(t.nullable)
}

/// The end of a header, results and registers laid out one after the other.
fn offsets(types: &TypeTable, sig: &Signature, f: &Function) -> (Vec<u32>, Vec<u32>, u32) {
    let mut at = 2;
    let mut place = |n: u32| {
        at += n;
        at - n
    };
    let of = |t| words(types, RegType::Value(t));
    let results = sig.results.iter().map(|t| place(of(*t))).collect();
    let regs = f.regs().iter().map(|r| place(words(types, r.ty))).collect();
    (results, regs, at)
}

/// A place in the code: the number of an instruction, counted through all
/// blocks.
type Point = usize;

/// What is known of one instruction.
struct Step<'a> {
    inst: Inst<'a>,
    site: Option<SiteId>,
    /// What it does with the registers that it names.
    does: Vec<(Reg, Does)>,
    /// Where it goes when it is done, and whether that is the edge on which
    /// `WriteOnFirst` writes.
    next: Vec<(Point, bool)>,
    /// The handlers that a failure of it can go to.
    handlers: BTreeSet<HandlerId>,
}

struct Code<'a> {
    f: &'a Function,
    steps: Vec<Step<'a>>,
    /// The first instruction of each block.
    starts: Vec<Point>,
    /// What each handler keeps.
    kept: Vec<BTreeSet<Reg>>,
}

/// What an instruction does with one register: whether it reads it, whether
/// it takes it away, and on which of its edges it writes it.
#[derive(Clone, Copy, Default)]
struct Does {
    reads: bool,
    moves: bool,
    writes: bool,
    writes_on_first: bool,
}

/// What a site does with its registers.
fn effects(f: &Function, inst: &Inst<'_>) -> Vec<(Reg, Does)> {
    let mut all: Vec<(Reg, Does)> = Vec::new();
    inst.for_each_reg(|r, role, _| {
        let i = all.iter().position(|(x, _)| *x == r).unwrap_or_else(|| {
            all.push((r, Does::default()));
            all.len() - 1
        });
        let d = &mut all[i].1;
        match role {
            Role::Read | Role::Update => d.reads = true,
            Role::Take => {
                d.reads = true;
                d.moves |= f.reg(r).unwrap().hold == Hold::Owned;
            }
            Role::Move => {
                d.reads = true;
                d.moves = true;
            }
            Role::Write => d.writes = true,
            Role::WriteOnFirst => d.writes_on_first = true,
        }
    });
    all
}

/// The handlers that a failure at a site can go to.
fn handlers(f: &Function, s: SiteId, inst: &Inst<'_>) -> BTreeSet<HandlerId> {
    let raises = inst.info().raises;
    let classes = [
        (raises.error, FailureClass::Error),
        (raises.fault, FailureClass::Fault),
        (raises.signal, FailureClass::Signal),
    ];
    let classes = classes.into_iter().filter(|(raised, _)| *raised);
    classes
        .filter_map(|(_, class)| f.handler_for(s, class))
        .collect()
}

/// A set of points.
struct Seen(Vec<bool>);

impl Seen {
    /// Whether it is new.
    fn insert(&mut self, at: Point) -> bool {
        !std::mem::replace(&mut self.0[at], true)
    }
}

/// The states, empty or full, in which a way comes to each point.
type States = Vec<[bool; 2]>;

impl<'a> Code<'a> {
    fn new(f: &'a Function) -> Code<'a> {
        let blocks = (0..f.blocks()).map(|b| f.code(BlockId(b)).collect::<Vec<_>>());
        let blocks: Vec<_> = blocks.collect();
        let mut starts = vec![0];
        for b in &blocks {
            starts.push(starts.last().unwrap() + b.len());
        }
        let steps = blocks.into_iter().flatten().enumerate().map(|(at, i)| {
            let mut next = Vec::new();
            if i.inst.info().ends {
                i.inst
                    .for_each_successor(|b| next.push((starts[b.index()], next.is_empty())));
            } else {
                next.push((at + 1, false));
            }
            Step {
                inst: i.inst,
                site: i.site,
                does: effects(f, &i.inst),
                next,
                handlers: i.site.map_or(BTreeSet::new(), |s| handlers(f, s, &i.inst)),
            }
        });
        let mut code = Code {
            f,
            steps: steps.collect(),
            starts: starts.clone(),
            kept: Vec::new(),
        };
        code.find_kept();
        code
    }

    fn seen(&self) -> Seen {
        Seen(vec![false; self.steps.len()])
    }

    fn does(&self, at: Point, r: Reg) -> Does {
        let does = self.steps[at].does.iter().find(|(x, _)| *x == r);
        does.map_or(Does::default(), |(_, d)| *d)
    }

    fn entry(&self, h: HandlerId) -> (Point, Reg) {
        let handler = self.f.handlers()[h.index()];
        (self.starts[handler.entry.index()], handler.failure)
    }

    /// The owned registers that each handler keeps: those that its code
    /// reads, and those that come full to a place that it comes to with the
    /// register as it was. The second rule can add to itself, so it is asked
    /// until it adds nothing.
    fn find_kept(&mut self) {
        let owned = self.owned();
        let all = (0..self.f.handlers().len()).map(|h| HandlerId(h as u32));
        let all: Vec<HandlerId> = all.collect();
        for &h in &all {
            let (entry, failure) = self.entry(h);
            let reads = |r: &Reg| *r != failure && self.read_from(vec![entry], *r);
            self.kept
                .push(owned.iter().copied().filter(reads).collect());
        }
        loop {
            let mut more = Vec::new();
            for &r in &owned {
                let states = self.states(r);
                for &h in &all {
                    let (entry, failure) = self.entry(h);
                    let kept = failure == r || self.kept[h.index()].contains(&r);
                    if !kept && self.untouched_from(entry, r, &states) {
                        more.push((h, r));
                    }
                }
            }
            if more.is_empty() {
                return;
            }
            for (h, r) in more {
                self.kept[h.index()].insert(r);
            }
        }
    }

    /// Whether some way from a point comes to the start of a block to which
    /// `r` can come full, or to a site that fails to a handler which keeps
    /// `r`, with nothing done to `r` before it.
    fn untouched_from(&self, from: Point, r: Reg, states: &States) -> bool {
        let mut seen = self.seen();
        let mut open = vec![from];
        while let Some(at) = open.pop() {
            if !seen.insert(at) {
                continue;
            }
            let step = &self.steps[at];
            let kept = |h: &HandlerId| self.kept[h.index()].contains(&r);
            let starts = self.starts.binary_search(&at).is_ok();
            if starts && states[at][1] || step.handlers.iter().any(kept) {
                return true;
            }
            let d = self.does(at, r);
            for &(to, first) in &step.next {
                if !(d.reads || d.writes || first && d.writes_on_first) {
                    open.push(to);
                }
            }
        }
        false
    }

    fn states(&self, r: Reg) -> States {
        let mut seen = vec![[false; 2]; self.steps.len()];
        let param = r.index() < self.f.signature().params.len();
        let mut open = vec![(0, param)];
        while let Some((at, full)) = open.pop() {
            if std::mem::replace(&mut seen[at][usize::from(full)], true) {
                continue;
            }
            let d = self.does(at, r);
            for &(to, first) in &self.steps[at].next {
                let writes = d.writes || first && d.writes_on_first;
                open.push((to, full && !d.moves || writes));
            }
            for h in &self.steps[at].handlers {
                let (entry, failure) = self.entry(*h);
                open.push((entry, failure == r || self.kept[h.index()].contains(&r)));
            }
        }
        seen
    }

    /// Whether `r` is read on some way from these points before something
    /// else is in it.
    fn read_from(&self, from: Vec<Point>, r: Reg) -> bool {
        let mut seen = self.seen();
        let mut open = from;
        while let Some(at) = open.pop() {
            if !seen.insert(at) {
                continue;
            }
            let d = self.does(at, r);
            if d.reads {
                return true;
            }
            for &(to, first) in &self.steps[at].next {
                if !(d.writes || first && d.writes_on_first) {
                    open.push(to);
                }
            }
            // What failed has written nothing, and left its destinations
            // empty: there is nothing to read then.
            if !d.writes {
                open.extend(self.entered(at, r));
            }
        }
        false
    }

    /// The entries of the handlers of a point, but not those whose failure
    /// goes to `r`.
    fn entered(&self, at: Point, r: Reg) -> Vec<Point> {
        let entries = self.steps[at].handlers.iter().map(|h| self.entry(*h));
        let entries = entries.filter(|(_, failure)| *failure != r);
        entries.map(|(entry, _)| entry).collect()
    }

    /// Whether the owned register `r` is full before each point. Every way
    /// must come with the same answer, find it full where it is read, and
    /// not write over it.
    fn full(&self, r: Reg) -> Vec<bool> {
        let states = self.states(r).into_iter().enumerate();
        let full = states.map(|(at, [empty, full])| {
            assert!(empty != full, "{r} is empty: {empty}, full: {full} at {at}");
            let d = self.does(at, r);
            assert!(full || !d.reads, "{r} is read and empty at {at}");
            let writes = d.writes || d.writes_on_first;
            assert!(!full || !writes || d.moves, "{r} is overwritten at {at}");
            for h in &self.steps[at].handlers {
                let kept = self.kept[h.index()].contains(&r);
                assert!(!kept || full && !d.moves, "{h} finds no {r} at {at}");
            }
            full
        });
        full.collect()
    }

    fn owned(&self) -> Vec<Reg> {
        let regs = self.f.regs().iter().enumerate();
        let owned = regs.filter(|(_, d)| d.hold == Hold::Owned);
        owned.map(|(i, _)| Reg(i as u32)).collect()
    }
}

fn check_function(image: &Image, f: &Function) {
    let name = f.name();
    let code = Code::new(f);
    let layout = ryo_ir::lir::frame::FrameLayout::of(image.types(), f.signature(), f.regs());
    let layout = layout.unwrap();
    let (results, regs, end) = offsets(image.types(), f.signature(), f);
    for (i, at) in results.iter().enumerate() {
        assert_eq!(layout.result(i), Some(*at), "{name}");
    }
    for (i, at) in regs.iter().enumerate() {
        assert_eq!(layout.reg(Reg(i as u32)), Some(*at), "{name}");
    }
    assert_eq!(layout.words(), end, "{name}");

    let owned = code.owned();
    let full: Vec<_> = owned.iter().map(|r| code.full(*r)).collect();
    let all = (0..f.regs().len()).map(|r| Reg(r as u32));
    let all: Vec<Reg> = all.collect();
    for (h, _) in f.handlers().iter().enumerate() {
        let kept: Vec<Reg> = code.kept[h].iter().copied().collect();
        assert_eq!(f.kept().to_vec(h), kept, "{name} h{h}");
    }
    let mut sites = 0;
    for (at, step) in code.steps.iter().enumerate() {
        let Some(s) = step.site else { continue };
        sites += 1;
        // Full before it, and not moved by it.
        let regs = owned.iter().zip(&full);
        let regs = regs.filter(|(r, full)| full[at] && !code.does(at, **r).moves);
        let expected: Vec<Reg> = regs.map(|(r, _)| *r).collect();
        assert_eq!(f.owned().to_vec(s.index()), expected, "{name} {s}");
        let wait = f.site(s).unwrap().wait;
        let waits = step.inst.info().waits_in(f.signature().suspending);
        assert_eq!(wait.is_some(), waits, "{name} {s}");
        let Some(w) = wait else { continue };
        // Read after it, however it ends.
        let later = all.iter().copied().filter(|r| {
            let mut from: Vec<Point> = step.next.iter().map(|(to, _)| *to).collect();
            from.extend(code.entered(at, *r));
            !code.does(at, *r).writes && code.read_from(from, *r)
        });
        let later: Vec<Reg> = later.collect();
        assert_eq!(f.live().to_vec(w as usize), later, "{name} {s}");
    }
    assert_eq!(sites, f.sites().len());
}

#[test]
fn the_maps_of_the_examples_are_right() {
    for e in examples::all() {
        e.image
            .functions()
            .iter()
            .for_each(|f| check_function(&e.image, f));
    }
}

#[test]
fn the_maps_of_any_program_are_right() {
    programs::for_each_program(|_, image| {
        image
            .functions()
            .iter()
            .for_each(|f| check_function(image, f));
    });
}

/// What stands beside each example is what its functions have.
#[test]
fn the_tables_of_the_examples_are_theirs() {
    let regs = |v: Vec<Reg>| v.into_iter().map(|r| r.0).collect::<Vec<_>>();
    for e in examples::all() {
        assert_eq!(e.tables.len(), e.image.functions().len(), "{}", e.name);
        for (t, f) in e.tables.iter().zip(e.image.functions()) {
            let name = f.name();
            let (results, at, end) = offsets(e.image.types(), f.signature(), f);
            assert_eq!(
                (t.results, t.regs, t.words),
                (&*results, &*at, end),
                "{name}"
            );
            assert_eq!(t.kept.len(), f.handlers().len(), "{name}");
            for (i, kept) in t.kept.iter().enumerate() {
                assert_eq!(*kept, regs(f.kept().to_vec(i)), "{name}");
            }
            assert_eq!(t.sites.len(), f.sites().len(), "{name}");
            for (i, (t, s)) in t.sites.iter().zip(f.sites()).enumerate() {
                let inst = f.instr(s.at).unwrap().inst;
                let mut writes = Vec::new();
                inst.for_each_written(|r, _, _| writes.push(r.0));
                let live = s.wait.map(|w| regs(f.live().to_vec(w as usize)));
                assert_eq!(t.op, inst.info().name, "{name} s{i}");
                assert_eq!(t.at, (s.pos.at.line, s.pos.at.column), "{name} s{i}");
                assert_eq!(t.handler, s.handler.map(|h| h.0), "{name} s{i}");
                assert_eq!(t.writes, writes, "{name} s{i}");
                assert_eq!(t.owned, regs(f.owned().to_vec(i)), "{name} s{i}");
                assert_eq!(t.live, live.as_deref(), "{name} s{i}");
            }
        }
    }
}
