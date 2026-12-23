//! The printer.

use core::fmt::{self, Write};

use super::quote::{Short, quoted};
use crate::image::{ConstValue, Image};
use crate::lir::abi::Pass;
use crate::lir::examples::decimal_text;
use crate::lir::func::{FuncKind, Function, Handler, HandlerKind, Site};
use crate::lir::id::{BlockId, ConstId, FuncId, HandlerId, InlineId, NativeId, Reg, TypeId};
use crate::lir::inst::Inst;
use crate::lir::operand::{Operand, Step, TextPart};
use crate::lir::reg::RegType;
use crate::lir::table::Access;
use crate::lir::ty::{Ret, TyRef};

/// Writes all functions of an image, in the order of their ids, with an empty
/// line between two.
pub fn print(out: &mut impl Write, image: &Image) -> fmt::Result {
    let mut p = Printer::new(out, image);
    for (i, f) in image.functions().iter().enumerate() {
        if i > 0 {
            p.out.write_char('\n')?;
        }
        p.function(FuncId(i as u32), f)?;
    }
    Ok(())
}

/// Writes one function: that of the image with this id, or what a pass has
/// made of it. The image gives the names in the comments.
///
/// Like everything that walks a function, it relies on the form that a
/// function from an image, from [`parse`](super::parse()) and from
/// [`FuncBuilder`](crate::lir::builder::FuncBuilder) has.
pub fn print_function(
    out: &mut impl Write,
    image: &Image,
    id: FuncId,
    f: &Function,
) -> fmt::Result {
    Printer::new(out, image).function(id, f)
}

/// The word for a kind of function.
pub(super) const fn kind_word(kind: FuncKind) -> &'static str {
    match kind {
        FuncKind::Function => "function",
        FuncKind::Lambda => "lambda",
        FuncKind::Let => "let",
        FuncKind::Context => "context",
        FuncKind::Entry => "entry",
        FuncKind::Added => "added",
    }
}

struct Printer<'a> {
    out: &'a mut dyn Write,
    /// One set, taken out of a map.
    set: Vec<Reg>,
    /// The comment of the line that is being written.
    notes: Notes<'a>,
}

impl<'a> Printer<'a> {
    fn new(out: &'a mut impl Write, image: &'a Image) -> Printer<'a> {
        Printer {
            out,
            set: Vec::new(),
            notes: Notes {
                image,
                text: String::new(),
            },
        }
    }

    fn function(&mut self, id: FuncId, f: &Function) -> fmt::Result {
        self.head(id, f)?;
        for (i, r) in f.regs().iter().enumerate() {
            write!(self.out, "  {}: {r}", Reg(i as u32))?;
            match r.ty {
                RegType::Value(t) => self.notes.ty(t),
                RegType::Reader(t) => self.notes.ty(t.into()),
                RegType::Failure | RegType::Mark | RegType::Cursor => {}
            }
            self.end()?;
        }
        for (i, x) in f.inlined().iter().enumerate() {
            write!(
                self.out,
                "  {}: {} @ {}",
                InlineId(i as u32),
                x.func,
                x.call
            )?;
            self.notes.func(x.func);
            self.end()?;
        }
        for (i, h) in f.handlers().iter().enumerate() {
            self.handler(HandlerId(i as u32), h)?;
            f.kept().get(i, &mut self.set);
            self.map("keeps")?;
            self.end()?;
        }
        for b in (0..f.blocks()).map(BlockId) {
            writeln!(self.out, "{b}:")?;
            for i in f.code(b) {
                self.out.write_str("  ")?;
                self.inst(&i.inst)?;
                if let Some(s) = i.site
                    && let Some(site) = f.site(s)
                {
                    self.site(site)?;
                    f.owned().get(s.index(), &mut self.set);
                    self.map("owned")?;
                    if let Some(w) = site.wait {
                        f.live().get(w as usize, &mut self.set);
                        self.map("live")?;
                    }
                }
                self.notes.inst(&i.inst);
                self.end()?;
            }
        }
        Ok(())
    }

    fn head(&mut self, id: FuncId, f: &Function) -> fmt::Result {
        write!(self.out, "fn {id} ")?;
        quoted(self.out, f.name())?;
        write!(self.out, " {} {}", kind_word(f.kind()), f.pos())?;
        let sig = f.signature();
        self.out.write_str(if sig.suspending {
            " suspending ("
        } else {
            " direct ("
        })?;
        for (i, p) in sig.params.iter().enumerate() {
            let pass = match p.pass {
                Pass::Borrow => "borrow",
                Pass::Move => "move",
            };
            write!(self.out, "{}{} {pass}", comma(i), p.ty)?;
            self.notes.ty(p.ty);
        }
        self.out.write_str(") -> (")?;
        for (i, t) in sig.results.iter().enumerate() {
            write!(self.out, "{}{t}", comma(i))?;
            self.notes.ty(*t);
        }
        self.out.write_char(')')?;
        self.end()
    }

    fn handler(&mut self, id: HandlerId, h: &Handler) -> fmt::Result {
        let kind = match h.kind {
            HandlerKind::Catch { faults: false } => "catch",
            HandlerKind::Catch { faults: true } => "catch faults",
            HandlerKind::Cleanup => "cleanup",
        };
        write!(self.out, "  {id}: {kind} {} {}", h.entry, h.failure)?;
        match h.outer {
            Some(o) => write!(self.out, " outer {o}"),
            None => Ok(()),
        }
    }

    /// An instruction: what it writes, its name, and its other operands in
    /// the order of the table.
    fn inst(&mut self, inst: &Inst<'_>) -> fmt::Result {
        let out = &mut *self.out;
        let mut result = Ok(());
        let mut n = 0;
        inst.for_each_operand(|info, o| {
            if !is_written(info.access) {
                return;
            }
            let mut write = |r: Reg| {
                result = result.and_then(|()| write!(out, "{}{r}", comma(n)));
                n += 1;
            };
            match o {
                Operand::Reg(r) => write(r),
                Operand::Regs(rs) => rs.iter().for_each(write),
                _ => {}
            }
        });
        result?;
        if n > 0 {
            out.write_str(" = ")?;
        }
        out.write_str(inst.info().name)?;
        n = 0;
        inst.for_each_operand(|info, o| {
            if is_written(info.access) {
                return;
            }
            result = result.and_then(|()| {
                out.write_str(if n == 0 { " " } else { ", " })?;
                match o {
                    Operand::Flag(b) => write!(out, "{}={b}", info.name),
                    Operand::Path(steps) if steps.is_empty() => out.write_str("[]"),
                    o => write!(out, "{o}"),
                }
            });
            n += 1;
        });
        result
    }

    fn site(&mut self, s: &Site) -> fmt::Result {
        write!(self.out, " @ {}", s.pos)?;
        match s.handler {
            Some(h) => write!(self.out, " {h}"),
            None => Ok(()),
        }
    }

    /// The set that was taken out, unless it is empty.
    fn map(&mut self, name: &str) -> fmt::Result {
        if self.set.is_empty() {
            return Ok(());
        }
        write!(self.out, " {name} (")?;
        for (i, r) in self.set.iter().enumerate() {
            write!(self.out, "{}{r}", comma(i))?;
        }
        self.out.write_char(')')
    }

    /// The comment, if there is one, and the end of the line.
    fn end(&mut self) -> fmt::Result {
        let notes = &mut self.notes.text;
        if !notes.is_empty() {
            write!(self.out, " ; {notes}")?;
            notes.clear();
        }
        self.out.write_char('\n')
    }
}

/// Whether the registers of an operand stand before the name.
pub(super) const fn is_written(access: Access) -> bool {
    matches!(access, Access::Write(_) | Access::WriteOnFirst(_))
}

const fn comma(i: usize) -> &'static str {
    if i > 0 { ", " } else { "" }
}

/// What stands in the comment of a line: what its indices name.
struct Notes<'a> {
    image: &'a Image,
    text: String,
}

impl Notes<'_> {
    /// One note, of which the beginning is kept.
    fn add(&mut self, write: impl FnOnce(&Image, &mut Short<'_>) -> fmt::Result) {
        if !self.text.is_empty() {
            self.text.push_str(", ");
        }
        Short::write(&mut self.text, |s| write(self.image, s));
    }

    fn ty(&mut self, t: TyRef) {
        self.add(|image, s| type_name(image, t, s));
    }

    fn func(&mut self, f: FuncId) {
        self.add(|image, s| name(s, image.function(f).map(|f| f.name())));
    }

    fn native(&mut self, n: NativeId) {
        self.add(|image, s| name(s, image.natives().get(n.index()).map(|n| &*n.symbol)));
    }

    fn constant(&mut self, k: ConstId) {
        self.add(|image, s| constant(image, k, s));
    }

    fn ret(&mut self, r: Ret) {
        r.value().into_iter().for_each(|t| self.ty(t));
    }

    fn inst(&mut self, inst: &Inst<'_>) {
        inst.for_each_operand(|_, o| match o {
            Operand::Type(t) => self.ty(t.into()),
            Operand::Const(k) => self.constant(k),
            Operand::Func(f) => self.func(f),
            Operand::Native(n) => self.native(n),
            Operand::Let(l) => self.add(|image, s| {
                let entry = image.lets().get(l.index());
                name(s, entry.map(|l| &*l.name))
            }),
            Operand::Context(c) => self.add(|image, s| {
                let entry = image.contexts().get(c.index());
                name(s, entry.map(|c| &*c.name))
            }),
            Operand::Pattern(p) => self.add(|image, s| {
                let entry = image.patterns().get(p.index());
                name(s, entry.map(|p| &**p))
            }),
            Operand::Parts(ps) => ps.iter().for_each(|p| match p {
                TextPart::Const(k) => self.constant(k),
                TextPart::Value { .. } => {}
            }),
            Operand::Path(steps) => steps.iter().for_each(|s| match s {
                Step::Case(t) => self.ty(t.into()),
                Step::Field(_) | Step::Index { .. } | Step::Key(_) => {}
            }),
            Operand::Types(t) => {
                t.type_args.iter().for_each(|r| self.ret(r));
                t.result.into_iter().for_each(|t| self.ty(t.into()));
                t.value.into_iter().for_each(|r| self.ret(r));
            }
            Operand::Reg(_)
            | Operand::Use(_)
            | Operand::Regs(_)
            | Operand::Uses(_)
            | Operand::Fields(_)
            | Operand::Pairs(_)
            | Operand::Branches(_)
            | Operand::Block(_)
            | Operand::Blocks(_)
            | Operand::Field(_)
            | Operand::Plan(_)
            | Operand::Fault(_)
            | Operand::Check(_)
            | Operand::Flag(_) => {}
        });
    }
}

/// A name, or a mark that there is nothing with the index: a pass may have
/// made a function that is not in an image yet.
fn name(s: &mut Short<'_>, name: Option<&str>) -> fmt::Result {
    match name {
        Some(name) => quoted(s, name),
        None => s.write_char('?'),
    }
}

fn type_name(image: &Image, t: TyRef, s: &mut Short<'_>) -> fmt::Result {
    let entry = image.types().get(t.ty);
    name(s, entry.map(|e| &*e.name))?;
    s.write_str(if t.nullable { "?" } else { "" })
}

/// The value of a constant. A part that has parts itself is shown by its id
/// (the notes of the module say why), and a long one is left where `s` is
/// full, so that a constant costs the same wherever it is named.
fn constant(image: &Image, k: ConstId, s: &mut Short<'_>) -> fmt::Result {
    let Some(c) = image.constant(k) else {
        return s.write_char('?');
    };
    let part = |s: &mut Short<'_>, i: usize, k: ConstId| {
        s.write_str(comma(i))?;
        let value = image.constant(k).map(|c| &c.value);
        match value {
            Some(
                ConstValue::List(_)
                | ConstValue::Map(_)
                | ConstValue::Object(_)
                | ConstValue::Function(_),
            )
            | None => write!(s, "{k}"),
            Some(value) => scalar(image, c_type(image, k), value, s),
        }
    };
    match &c.value {
        ConstValue::List(items) => {
            s.write_char('[')?;
            for (i, k) in items.iter().enumerate() {
                part(s, i, *k)?;
            }
            s.write_char(']')
        }
        ConstValue::Map(entries) => {
            s.write_char('{')?;
            for (i, (key, value)) in entries.iter().enumerate() {
                part(s, i, *key)?;
                s.write_str(": ")?;
                part(s, 0, *value)?;
            }
            s.write_char('}')
        }
        ConstValue::Object(values) => {
            type_name(image, c.ty.not_null(), s)?;
            s.write_str(" {")?;
            for (i, k) in values.iter().enumerate() {
                match k {
                    Some(k) => part(s, i, *k)?,
                    None => write!(s, "{}absent", comma(i))?,
                }
            }
            s.write_char('}')
        }
        value => scalar(image, c.ty.ty, value, s),
    }
}

fn c_type(image: &Image, k: ConstId) -> TypeId {
    image.constant(k).map_or(TypeId::INT, |c| c.ty.ty)
}

/// A constant without parts.
fn scalar(image: &Image, ty: TypeId, value: &ConstValue, s: &mut Short<'_>) -> fmt::Result {
    let named = |s: &mut Short<'_>| type_name(image, ty.into(), s);
    match value {
        ConstValue::Null => s.write_str("null"),
        ConstValue::Bool(b) => write!(s, "{b}"),
        ConstValue::Int(n) | ConstValue::Time(n) | ConstValue::Date(n) => write!(s, "{n}"),
        ConstValue::Duration(n) => write!(s, "{n}us"),
        ConstValue::Decimal(n) => s.write_str(&decimal_text(*n)),
        ConstValue::Float(bits) => write!(s, "{:?}", f64::from_bits(*bits)),
        ConstValue::Uuid(n) => write!(s, "{n:032x}"),
        ConstValue::Str(text) => quoted(s, text),
        ConstValue::Bytes(b) => write!(s, "{} bytes", b.len()),
        ConstValue::Case(n) => {
            named(s)?;
            write!(s, " {n}")
        }
        ConstValue::Function(f) => {
            write!(s, "{f} ")?;
            name(s, image.function(*f).map(|f| f.name()))
        }
        ConstValue::FromText(text) => {
            named(s)?;
            s.write_str(" of ")?;
            quoted(s, text)
        }
        ConstValue::FromNumber(n) => {
            named(s)?;
            write!(s, " of {n}")
        }
        // `constant` has written these.
        ConstValue::List(_) | ConstValue::Map(_) | ConstValue::Object(_) => Ok(()),
    }
}
