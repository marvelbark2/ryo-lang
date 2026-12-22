//! Ten functions lowered by hand, one for each construct of control: what
//! the instruction set looks like in use, for whoever lowers to it, runs it
//! or compiles it.
//!
//! They are data. [`all`] gives for each its source, its image, what it
//! needs beside a plain interpreter, some runs with what must come out, and
//! the tables of its frames and sites. An interpreter and a compiler are
//! right about an example when every [`Run`] ends as it says.
//!
//! The code and the runs are written by hand, the runs from the source and
//! not from what the code did. The tables are the builder's, recorded so that
//! a change of it shows. The tests of this crate run every example on a small
//! model of the machine, and work the tables out a second time by an analysis
//! that shares nothing with the builder's.
//!
//! | | Shows |
//! |---|---|
//! | [`digit_sum`] | `while`, the arithmetic of `int`, its faults |
//! | [`find_name`] | `for` over a list with its places, `&&`, `\|\|`, `break`, `continue`, `return` out of the loop |
//! | [`describe`](mod@describe) | `match` with payloads, a pattern inside another, a guard, `?.`, `??`, text |
//! | [`count_words`] | `for` over a map and a range, a store through a path, a refined variable |
//! | [`make_and_call`] | a closure whose captures take one to three words, a function as a value |
//! | [`parse_or_zero`] | a call that throws, the arms of a `catch`, a failure that no arm takes |
//! | [`close_in_order`] | `defer`: always, on a condition, and in two loops |
//! | [`store_or_skip`] | a savepoint round a `catch` |
//! | [`load_both`] | `parallel` |
//! | [`drain_slowly`] | an updating call, and a native that waits |
//!
//! The page of each shows its source and five listings: the code, the
//! frames with the offset of each register, the sites, one run step by step
//! as an interpreter takes it, and the shape of what a compiler makes of it.
//! All but the last come from [`Example::listing`] and the model, and a test
//! keeps them up to date (`UPDATE_LISTINGS=1` writes them anew).
//!
//! # How to read a listing
//!
//! `r5 @8 int` is register 5, at word 8 of its frame. After the type stands
//! how it is held: nothing for a plain one, `owned`, `borrows r3` for one
//! that borrows from the owned register 3, and `lasting` for one that
//! borrows from what outlives the frame. `move r5` in an instruction is an
//! operand that is moved. A site shows its position from 1, as an editor
//! does; the handler to which it fails, or `caller`; the owned registers
//! that are full during it; and if it can wait, those that are read after
//! the wait.
//!
//! The listing is for people. The text form that is read back is another
//! module's.
//!
//! # How the shape in Cranelift is written
//!
//! By hand, for a compiler that does not exist yet: what the frames, the
//! sites and the maps ask of one, not what one gave. The tests check that a
//! shape holds together (its blocks, its values, its sites and the words of
//! the frame), and nobody has compiled it.
//!
//! - Every function takes the task (`v0`), its frame (`v1`) and the word of
//!   its entry (`v2`), and gives a status. A direct function leaves `v2`
//!   alone. It takes it so that a call through a value need not know which
//!   kind it calls.
//! - Registers are values. `load v1[@5]` and `store v7, v1[@5]` are word 5 of
//!   the frame. The parameters come from there and the results go there.
//! - Nothing is saved before a call. Where one returns 2, for *would wait*,
//!   its cold block writes what the maps of the site name to the frame and
//!   returns 2 as well. A block that is *done* at a site loads it again, and
//!   one that has *failed* there loads the owned ones, to release them.
//!   Before a suspending call the site is written to word 1 (`store s0,
//!   v1[@1]`).
//! - A constant or a name stands where the value of it would. `overflow at
//!   s3` is one word, the kind of a fault and its site, from which `fault`
//!   makes the failure.
//! - `count_down v0[budget]` takes one step and says whether the check is
//!   slow ([`super::budget`]). [`digit_sum`] writes it out for a direct
//!   function.
//! - `call x` is a call into the runtime, whose names are made up here;
//!   `call f0` one of compiled code. The instructions are Cranelift's
//!   otherwise. A block marked `cold` is laid out behind the others.
//! - A note names the block, the registers and the sites that a line comes
//!   from. A site that is only in a note emits nothing.
//!
//! The parser takes the sources (`tests/lir_sources.rs`). No checker has seen
//! them yet, and no lowering has made this code from them: it says what the
//! code is meant to be.

use core::fmt::Write as _;

use super::abi::{FaultKind, SignalKind};
use super::builder::FuncBuilder;
use super::frame::FrameLayout;
use super::func::{FuncKind, Function, HandlerKind, Pos, Signature};
use super::id::{ConstId, FuncId, HandlerId, Reg, SiteId, SourceId, TypeId};
use super::inst::Inst;
use super::operand::Operand;
use super::reg::{Hold, RegDecl, RegType};
use super::ty::{TyRef, TypeTable};
use super::wire::List;
use crate::image::{ConstValue, Constant, Image, ImageBuilder};

pub mod close_in_order;
pub mod count_words;
pub mod describe;
pub mod digit_sum;
pub mod drain_slowly;
pub mod find_name;
pub mod load_both;
pub mod make_and_call;
pub mod parse_or_zero;
pub mod store_or_skip;

/// A function lowered by hand (this module's notes).
#[derive(Clone, Debug)]
pub struct Example {
    /// The name of its function.
    pub name: &'static str,
    /// The source of its one file.
    pub source: &'static str,
    /// The program. The identity of its library is all zeros.
    pub image: Image,
    /// The function that the runs call.
    pub entry: FuncId,
    /// What a plain interpreter does not have.
    pub needs: Needs,
    /// What must come out.
    pub runs: Vec<Run>,
    /// The frame and the sites of each function, in the order of their ids.
    pub tables: &'static [FuncTable],
}

/// What an example needs beyond scalars, objects and calls of functions.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Needs {
    /// Function values.
    pub closures: bool,
    /// Natives, by their symbols.
    pub natives: &'static [&'static str],
    /// Something that can wait and be waited for.
    pub tasks: bool,
}

impl Needs {
    /// Nothing.
    pub const NOTHING: Needs = Needs {
        closures: false,
        natives: &[],
        tasks: false,
    };
}

/// One run of an example. Every value is a constant of its image.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Run {
    /// What it is about.
    pub about: &'static str,
    /// The arguments.
    pub args: Vec<ConstId>,
    /// How it ends.
    pub end: End,
    /// What is logged on the way, in order: failures that came after
    /// another one.
    pub logged: Vec<Fails>,
    /// The waits of the run, in order, for an example that says which there
    /// are ([`store_or_skip`] and [`drain_slowly`]). In the others nothing
    /// has to wait, though the `parallel` of [`load_both`] may.
    pub waits: Vec<Wait>,
}

/// How a run ends.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum End {
    /// With these results.
    Done(Vec<ConstId>),
    /// With a failure.
    Failed(Fails),
}

/// A failure, and where it began.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Fails {
    /// An error.
    Error {
        /// The error.
        error: ConstId,
        /// The place of the `throw` or `require`.
        at: Pos,
    },
    /// A fault.
    Fault {
        /// Its kind.
        kind: FaultKind,
        /// The place of what failed.
        at: Pos,
    },
    /// A signal.
    Signal(SignalKind),
}

/// A suspension.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Wait {
    /// The function that waits.
    pub func: FuncId,
    /// The site at which it does.
    pub site: SiteId,
    /// The registers that are read after it: what the frame has to hold.
    pub live: Vec<Reg>,
    /// How many times a `signal_check` was executed before it.
    pub steps: u64,
    /// The signal with which the wait ends; `None` if it ends well.
    pub signal: Option<SignalKind>,
}

/// The frame of a function, and what belongs to its sites.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FuncTable {
    /// The words of its frame.
    pub words: u32,
    /// The first word of each result.
    pub results: &'static [u32],
    /// The first word of each register.
    pub regs: &'static [u32],
    /// Its sites.
    pub sites: &'static [SiteTable],
    /// For each handler, the owned registers that stay full on the way to
    /// it.
    pub kept: &'static [&'static [u32]],
}

/// What belongs to a site.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct SiteTable {
    /// The name of its instruction.
    pub op: &'static str,
    /// The line and column, from 0.
    pub at: (u32, u32),
    /// The handler to which it fails first; `None` for the caller.
    pub handler: Option<u32>,
    /// The registers that it writes when it is done.
    pub writes: &'static [u32],
    /// The owned registers that are full during it.
    pub owned: &'static [u32],
    /// If it can wait, the registers that are read after it.
    pub live: Option<&'static [u32]>,
}

/// All ten, in the order of this module's table.
pub fn all() -> Vec<Example> {
    vec![
        digit_sum::example(),
        find_name::example(),
        describe::example(),
        count_words::example(),
        make_and_call::example(),
        parse_or_zero::example(),
        close_in_order::example(),
        store_or_skip::example(),
        load_both::example(),
        drain_slowly::example(),
    ]
}

/// What the examples are made with: the image, and the source in which
/// positions are found.
struct Kit {
    image: ImageBuilder,
    source: &'static str,
    file: SourceId,
}

impl Kit {
    fn new(name: &str, source: &'static str) -> Kit {
        let mut image = ImageBuilder::new([0; 32]);
        let file = image.add_file(format!("src/{name}.ryo"));
        Kit {
            image,
            source,
            file,
        }
    }

    /// The place of the `^` in `marked`, which without it is a part of the
    /// source that is there once.
    fn at(&self, marked: &str) -> Pos {
        let mark = marked.find('^').expect("a mark");
        let text = marked.replacen('^', "", 1);
        let mut found = self.source.match_indices(&text);
        let (start, _) = found.next().expect("a part of the source");
        assert!(found.next().is_none(), "`{text}` is there twice");
        let before = &self.source[..start + mark];
        let line = before.matches('\n').count();
        let column = before.chars().rev().take_while(|c| *c != '\n').count();
        Pos::new(self.file, line as u32, column as u32)
    }

    fn constant(&mut self, ty: impl Into<TyRef>, value: ConstValue) -> ConstId {
        self.image.add_constant(Constant::new(ty, value))
    }

    fn int(&mut self, n: i64) -> ConstId {
        self.constant(TypeId::INT, ConstValue::Int(n))
    }

    fn bool(&mut self, b: bool) -> ConstId {
        self.constant(TypeId::BOOL, ConstValue::Bool(b))
    }

    /// A `decimal` of so many hundredths.
    fn cents(&mut self, n: i64) -> ConstId {
        let value = ConstValue::Decimal(i128::from(n) * 10i128.pow(16));
        self.constant(TypeId::DECIMAL, value)
    }

    fn str(&mut self, s: &str) -> ConstId {
        self.constant(TypeId::STR, ConstValue::Str(s.into()))
    }

    /// A list of `str`, of this type.
    fn strs(&mut self, ty: TypeId, items: &[&str]) -> ConstId {
        let items = items.iter().map(|s| self.str(s)).collect();
        self.constant(ty, ConstValue::List(items))
    }

    /// A record, a case or an error with these fields, all present.
    fn object(&mut self, ty: TypeId, fields: &[ConstId]) -> ConstId {
        let fields = fields.iter().map(|k| Some(*k)).collect();
        self.constant(ty, ConstValue::Object(fields))
    }

    /// Begins a function that stands at `at`.
    fn func(&self, name: &str, kind: FuncKind, at: &str, sig: &Signature) -> FuncBuilder {
        FuncBuilder::new(&self.image, name, kind, self.at(at), sig.clone())
    }

    /// Ends a function: it is what `id` was declared for.
    fn define(&mut self, id: FuncId, f: FuncBuilder) {
        let f = f.finish(&self.image).unwrap_or_else(|e| panic!("{e}"));
        self.image.define(id, f);
    }

    fn finish(self) -> Image {
        self.image.finish().unwrap_or_else(|e| panic!("{e}"))
    }
}

/// Shorthands for the instructions that every example has many of.
impl FuncBuilder {
    fn konst(&mut self, dst: Reg, value: ConstId) {
        self.push(Inst::Const { dst, value });
    }

    fn jump(&mut self, to: super::id::BlockId) {
        self.push(Inst::Jump { to });
    }

    fn branch(&mut self, cond: Reg, then: super::id::BlockId, otherwise: super::id::BlockId) {
        self.push(Inst::Branch {
            cond,
            then,
            otherwise,
        });
    }

    fn ret(&mut self, values: &[Reg]) {
        self.push(Inst::Return {
            values: List::of(values),
        });
    }
}

/// A run without anything logged or awaited.
fn run(about: &'static str, args: Vec<ConstId>, end: End) -> Run {
    Run {
        about,
        args,
        end,
        logged: Vec::new(),
        waits: Vec::new(),
    }
}

/// The name of a type as the listing shows it.
fn type_name(types: &TypeTable, t: TyRef) -> String {
    let name = types.get(t.ty).map_or("?", |e| &*e.name);
    format!("{name}{}", if t.nullable { "?" } else { "" })
}

fn reg_type(types: &TypeTable, t: RegType) -> String {
    match t {
        RegType::Value(t) => type_name(types, t),
        RegType::Failure => "failure".into(),
        RegType::Mark => "mark".into(),
        RegType::Cursor => "cursor".into(),
        RegType::Reader(t) => format!("reader of {}", type_name(types, TyRef::of(t))),
    }
}

fn hold_name(d: RegDecl) -> String {
    match d.hold {
        Hold::Plain => String::new(),
        Hold::Owned => " owned".into(),
        Hold::Borrowed(Some(o)) => format!(" borrows {o}"),
        Hold::Borrowed(None) => " lasting".into(),
    }
}

/// The value of a constant, short. A part that has parts itself is shown by
/// its id, so that the text is not longer than what the constant names.
fn constant_text(image: &Image, k: ConstId) -> String {
    let part = |k: &ConstId| {
        let has_parts = image.constant(*k).is_some_and(|c| match &c.value {
            ConstValue::List(items) => !items.is_empty(),
            ConstValue::Map(entries) => !entries.is_empty(),
            ConstValue::Object(values) => !values.is_empty(),
            _ => false,
        });
        if has_parts {
            k.to_string()
        } else {
            constant_text(image, *k)
        }
    };
    let Some(c) = image.constant(k) else {
        return "?".into();
    };
    let name = type_name(image.types(), c.ty.not_null());
    match &c.value {
        ConstValue::Null => "null".into(),
        ConstValue::Bool(b) => b.to_string(),
        ConstValue::Int(n) | ConstValue::Time(n) | ConstValue::Date(n) => n.to_string(),
        ConstValue::Duration(n) => format!("{n}us"),
        ConstValue::Decimal(n) => decimal_text(*n),
        ConstValue::Float(bits) => f64::from_bits(*bits).to_string(),
        ConstValue::Uuid(n) => format!("{n:032x}"),
        ConstValue::Case(n) => format!("{name} {n}"),
        ConstValue::Str(s) => format!("{s:?}"),
        ConstValue::Bytes(b) => format!("{} bytes", b.len()),
        ConstValue::List(items) => {
            format!(
                "[{}]",
                items.iter().map(part).collect::<Vec<_>>().join(", ")
            )
        }
        ConstValue::Map(entries) => {
            let entries: Vec<_> = entries
                .iter()
                .map(|(k, v)| format!("{}: {}", part(k), part(v)))
                .collect();
            format!("{{{}}}", entries.join(", "))
        }
        ConstValue::Object(values) => {
            let fields = image.types().fields(c.ty.ty).iter().zip(values);
            let fields: Vec<_> = fields
                .filter_map(|(f, v)| Some(format!("{}: {}", f.name, part(v.as_ref()?))))
                .collect();
            format!("{name}({})", fields.join(", "))
        }
        ConstValue::Function(f) => format!("the function {f}"),
        ConstValue::FromText(s) => format!("{name} of {s:?}"),
        ConstValue::FromNumber(n) => format!("{name} {n}"),
    }
}

/// A count of 10⁻¹⁸ in the fewest digits.
pub(crate) fn decimal_text(n: i128) -> String {
    let one = 10u128.pow(18);
    let (whole, part) = (n.unsigned_abs() / one, n.unsigned_abs() % one);
    let sign = if n < 0 { "-" } else { "" };
    let text = format!("{sign}{whole}.{part:018}");
    text.trim_end_matches('0').trim_end_matches('.').into()
}

fn reg_list(regs: impl IntoIterator<Item = Reg>) -> String {
    let regs: Vec<_> = regs.into_iter().map(|r| r.to_string()).collect();
    if regs.is_empty() {
        "nothing".into()
    } else {
        regs.join(" ")
    }
}

/// The three listings of an example that its tables and code give.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Listing {
    /// The functions, block by block.
    pub code: String,
    /// The frames.
    pub frames: String,
    /// The sites and handlers.
    pub sites: String,
}

impl Example {
    /// What its page shows of its functions.
    pub fn listing(&self) -> Listing {
        let mut all = Listing {
            code: String::new(),
            frames: String::new(),
            sites: String::new(),
        };
        for (i, f) in self.image.functions().iter().enumerate() {
            let id = FuncId(i as u32);
            for text in [&mut all.code, &mut all.frames, &mut all.sites] {
                if !text.is_empty() {
                    text.push('\n');
                }
            }
            self.code(&mut all.code, id, f);
            self.frame(&mut all.frames, id, f);
            self.sites(&mut all.sites, id, f);
        }
        all
    }

    fn head(&self, id: FuncId, f: &Function) -> String {
        let sig = f.signature();
        let types = self.image.types();
        let params: Vec<_> = (0..sig.params.len()).map(|i| Reg(i as u32)).collect();
        let results: Vec<_> = sig.results.iter().map(|t| type_name(types, *t)).collect();
        let results = match &*results {
            [] => "void".into(),
            r => r.join(", "),
        };
        let kind = if sig.suspending {
            "suspending"
        } else {
            "direct"
        };
        let params: Vec<_> = params
            .iter()
            .map(|r| format!("{r}: {}", type_name(types, sig.params[r.index()].ty)))
            .collect();
        format!(
            "{id} {} ({}) -> {results}, {kind}",
            f.name(),
            params.join(", ")
        )
    }

    fn code(&self, out: &mut String, id: FuncId, f: &Function) {
        let _ = writeln!(out, "{}", self.head(id, f));
        for b in 0..f.blocks() {
            let b = super::id::BlockId(b);
            let entry = f.handlers().iter().position(|h| h.entry == b);
            match entry {
                Some(h) => {
                    let _ = writeln!(out, "{b}:  entry of h{h}");
                }
                None => {
                    let _ = writeln!(out, "{b}:");
                }
            }
            for i in f.code(b) {
                let site = i.site.map_or(String::new(), |s| s.to_string());
                let mut line = format!("  {site:<4} {}", i.inst);
                if let Some(note) = self.note(&i.inst) {
                    let _ = write!(
                        line,
                        "{:1$}; {note}",
                        "",
                        58usize.saturating_sub(line.len())
                    );
                }
                let _ = writeln!(out, "{line}");
            }
        }
    }

    /// What the indices of an instruction stand for.
    fn note(&self, inst: &Inst<'_>) -> Option<String> {
        let mut notes = Vec::new();
        inst.for_each_operand(|_, o| match o {
            Operand::Const(k) => notes.push(constant_text(&self.image, k)),
            Operand::Type(t) => notes.push(type_name(self.image.types(), TyRef::of(t))),
            Operand::Func(f) => {
                notes.extend(self.image.function(f).map(|f| f.name().to_owned()));
            }
            Operand::Native(n) => {
                notes.extend(
                    self.image
                        .natives()
                        .get(n.index())
                        .map(|n| (*n.symbol).into()),
                );
            }
            Operand::Parts(ps) => {
                for p in ps {
                    if let super::operand::TextPart::Const(k) = p {
                        notes.push(constant_text(&self.image, k));
                    }
                }
            }
            _ => {}
        });
        (!notes.is_empty()).then(|| notes.join(", "))
    }

    fn frame(&self, out: &mut String, id: FuncId, f: &Function) {
        let types = self.image.types();
        let Some(layout) = FrameLayout::of(types, f.signature(), f.regs()) else {
            return;
        };
        let _ = writeln!(out, "{id} {}: {} words", f.name(), layout.words());
        let _ = writeln!(out, "  @0   the caller's frame");
        let _ = writeln!(out, "  @1   function and site");
        for (i, t) in f.signature().results.iter().enumerate() {
            let at = layout.result(i).unwrap_or(0);
            let _ = writeln!(out, "  @{at:<3} result {i}: {}", type_name(types, *t));
        }
        for (i, d) in f.regs().iter().enumerate() {
            let r = Reg(i as u32);
            let at = layout.reg(r).unwrap_or(0);
            let _ = writeln!(
                out,
                "  @{at:<3} {:<4} {}{}",
                r.to_string(),
                reg_type(types, d.ty),
                hold_name(*d)
            );
        }
    }

    fn sites(&self, out: &mut String, id: FuncId, f: &Function) {
        let _ = writeln!(out, "{id} {}", f.name());
        for (i, h) in f.handlers().iter().enumerate() {
            let kind = match h.kind {
                HandlerKind::Catch { faults: false } => "catches errors",
                HandlerKind::Catch { faults: true } => "catches errors and faults",
                HandlerKind::Cleanup => "cleans up",
            };
            let outer = h.outer.map_or("caller".into(), |o| o.to_string());
            let _ = writeln!(
                out,
                "  {} {kind} at {}, failure in {}, then {outer}; keeps {}",
                HandlerId(i as u32),
                h.entry,
                h.failure,
                reg_list(f.kept().to_vec(i)),
            );
        }
        for (i, s) in f.sites().iter().enumerate() {
            let op = f.instr(s.at).map_or("?", |i| i.inst.info().name);
            let handler = s.handler.map_or("caller".into(), |h| h.to_string());
            let at = format!("{}:{}", s.pos.at.line + 1, s.pos.at.column + 1);
            let mut line = format!(
                "  {:<4}{op:<18}{at:<6}fails to {handler}; full {}",
                SiteId(i as u32).to_string(),
                reg_list(f.owned().to_vec(i)),
            );
            if let Some(w) = s.wait {
                let _ = write!(
                    line,
                    "; read later {}",
                    reg_list(f.live().to_vec(w as usize))
                );
            }
            let _ = writeln!(out, "{line}");
        }
        if f.sites().is_empty() {
            let _ = writeln!(out, "  none");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lir::ty::Kind;

    /// The text of a constant is short, also where constants are nested as
    /// deep as a file can nest them, or each names the one before twice.
    #[test]
    fn a_nested_constant_is_shown_by_its_parts() {
        let mut b = ImageBuilder::new([0; 32]);
        let list = |of| Kind::List {
            elem: TyRef::of(of),
        };
        let mut ty = b.add_type("[int]", list(TypeId::INT));
        let one = b.add_constant(Constant::new(TypeId::INT, ConstValue::Int(1)));
        let mut k = b.add_constant(Constant::new(ty, ConstValue::List([one, one].into())));
        for _ in 0..100_000 {
            ty = b.add_type("list", list(ty));
            k = b.add_constant(Constant::new(ty, ConstValue::List([k, k].into())));
        }
        let image = b.finish().unwrap();
        assert_eq!(constant_text(&image, ConstId(1)), "[1, 1]");
        assert_eq!(constant_text(&image, k), "[k100000, k100000]");
    }
}
