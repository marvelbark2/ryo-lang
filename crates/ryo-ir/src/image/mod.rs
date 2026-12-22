//! The image: a checked program as one file.
//!
//! An image holds everything a run needs beside the program's data and its
//! settings: the code, the types, the constants, and the plans and tables
//! that other parts of the system own. `ryo build` writes one, `ryo check`
//! keeps one, and a release is one with the runtime before it.
//!
//! # The file
//!
//! All integers are little-endian. Those inside a section are packed as
//! [`crate::lir::wire`] says, each in its one shortest form.
//!
//! | Bytes | What |
//! |---|---|
//! | 0 to 7 | [`MAGIC`] |
//! | 8 to 11 | [`VERSION`] |
//! | 12 to 43 | the identity of the standard library, as the caller gave it |
//! | 44 to 75 | SHA-256 of all other bytes, before and after |
//! | 76 to 79 | the number of sections |
//! | 12 for each | the section's number (4) and its length (8) |
//! | the rest | the sections, one after the other |
//!
//! Every section is there exactly once, in the order of [`Section::ALL`],
//! empty or not. Nothing is aligned and nothing is an address: things refer
//! to each other by [index](crate::lir::id), so the same file serves every
//! target, and equal programs have equal files.
//!
//! The version changes with the format, and with the meaning of anything in
//! it: a new instruction is a new version. There is no reading of older
//! versions. An image is made by the same release that runs it, and one that
//! is not is made again.
//!
//! # Reading
//!
//! [`Image::read`] checks the header, the hash and the structure, in this
//! order. After that no accessor can fail for what the bytes say: every
//! index is in range, every list has its length, every instruction is one,
//! and entries fit together where the format has a rule for them (a case
//! and its enum, a constant and its type, a `let` and its initialiser). A
//! wrong file is an [`ImageError`] that says where. No count is believed
//! before there are bytes for it, so a wrong file cannot ask for much memory
//! either: about a hundred times its own size at the very most.
//!
//! What is not checked is whether the code of a function keeps the rules of
//! [`crate::lir`]: whether a register is full where it is read, whether the
//! types of its operands fit. The builder did, and the verifier can.
//!
//! # What the load does with it
//!
//! It builds the descriptor table from [`Image::types`], with the layouts
//! that the target has; then the constants, one after the other, frozen;
//! then it resolves the natives by name. It evaluates each `let` by running
//! its initialiser. The code needs no change: instructions name types,
//! fields and constants by index, and whoever executes them looks the index
//! up once, when it translates the function.
//!
//! # Decoded or read in place
//!
//! The tables are decoded into plain structures; the code, which is most of
//! the file, stays the bytes it is, and is walked in place.
//!
//! ## Alternatives rejected
//!
//! - **Everything in place**, by offsets into a mapped file: each access
//!   would check or trust an offset, and the format would be bound to one
//!   layout of its structures in memory. The tables are small, and their
//!   readers want them as structures.
//! - **Everything decoded**: see [`crate::lir::func`] for what a vector of
//!   instructions costs.
//! - **A general serialisation format**: none has one form for each value
//!   and a place in the file for each error, and its version would be a
//!   second one. The format here is a few hundred lines.
//! - **Compression**: the file is small as it is, and reading would take
//!   longer than the disk needs.
//! - **Sections that a reader may skip if it does not know them**: a program
//!   without one of its parts is another program.
//! - **A faster checksum** in place of SHA-256: the hash is also the name of
//!   the program, by which deployments and caches tell two apart.

use core::fmt;
use core::ops::Range;

mod builder;
mod constant;
mod error;
mod section;
mod write;

pub use builder::ImageBuilder;
pub use constant::{ConstValue, Constant};
pub use error::{ImageError, ImageErrorKind, PartError};
pub use section::Section;
pub use write::ReadTimes;

use crate::lir::abi::{NativeDecl, PlanSig};
use crate::lir::func::{Function, Signature};
use crate::lir::id::{
    ConstId, ContextId, FuncId, LetId, NativeId, PatternId, PlanId, SourceId, TypeId,
};
use crate::lir::limits::Counts;
use crate::lir::rules::Env;
use crate::lir::ty::{IdKey, Kind, TyRef, TypeTable};

/// The first bytes of every image. The line ends in it are damaged by a
/// transfer that takes the file for text.
pub const MAGIC: [u8; 8] = *b"RYO\x1a\r\n\0\n";

/// The version of the format.
pub const VERSION: u32 = 1;

/// A top-level `let`.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LetEntry {
    /// Its name.
    pub name: Box<str>,
    /// Its type.
    pub ty: TyRef,
    /// The function that computes its value: no parameters, one result.
    pub init: FuncId,
}

/// A context.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct ContextEntry {
    /// Its name.
    pub name: Box<str>,
    /// The type of its value.
    pub ty: TyRef,
    /// The function that computes its value: no parameters, one result. The
    /// context `req` has none.
    pub body: Option<FuncId>,
}

/// A plan. Its bytes are [`Image::plan_bytes`].
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PlanEntry {
    /// What a site has to know of it.
    pub sig: PlanSig,
    /// What its bytes are: a number that the owner of the plans gives out.
    pub kind: u32,
    /// Where its bytes are among those of all plans.
    pub range: Range<usize>,
}

/// What an image is made of.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
struct Parts {
    library: [u8; 32],
    files: Vec<Box<str>>,
    types: TypeTable,
    functions: Vec<Function>,
    consts: Vec<Constant>,
    lets: Vec<LetEntry>,
    contexts: Vec<ContextEntry>,
    natives: Vec<NativeDecl>,
    patterns: Vec<Box<str>>,
    plans: Vec<PlanEntry>,
    plan_bytes: Vec<u8>,
    surface: Vec<u8>,
    tables: Vec<u8>,
    sql: Vec<u8>,
    assets: Vec<u8>,
}

/// A checked program (this module's notes). It comes from an
/// [`ImageBuilder`] or from a file, and does not change.
#[derive(Clone, PartialEq, Eq)]
pub struct Image(Box<Parts>);

impl Parts {
    fn bytes_mut(&mut self, section: Section) -> Option<&mut Vec<u8>> {
        match section {
            Section::Surface => Some(&mut self.surface),
            Section::Tables => Some(&mut self.tables),
            Section::Sql => Some(&mut self.sql),
            Section::Assets => Some(&mut self.assets),
            Section::Files
            | Section::Types
            | Section::Functions
            | Section::Constants
            | Section::Lets
            | Section::Contexts
            | Section::Natives
            | Section::Patterns
            | Section::Plans => None,
        }
    }

    fn bytes(&self, section: Section) -> &[u8] {
        match section {
            Section::Surface => &self.surface,
            Section::Tables => &self.tables,
            Section::Sql => &self.sql,
            Section::Assets => &self.assets,
            Section::Files
            | Section::Types
            | Section::Functions
            | Section::Constants
            | Section::Lets
            | Section::Contexts
            | Section::Natives
            | Section::Patterns
            | Section::Plans => &[],
        }
    }

    fn context(&self, c: ContextId, waits: impl Fn(FuncId) -> bool) -> Option<(TyRef, bool)> {
        let c = self.contexts.get(c.index())?;
        Some((c.ty, c.body.is_some_and(waits)))
    }

    fn counts(&self) -> Counts {
        Counts {
            files: self.files.len() as u32,
            types: self.types.len() as u32,
            funcs: self.functions.len() as u32,
            consts: self.consts.len() as u32,
            lets: self.lets.len() as u32,
            contexts: self.contexts.len() as u32,
            natives: self.natives.len() as u32,
            patterns: self.patterns.len() as u32,
            plans: self.plans.len() as u32,
        }
    }

    /// Whether every index is in range and the entries fit together.
    fn check(&mut self) -> Result<(), PartError> {
        let counts = self.counts();
        let too_many = [
            (Section::Files, self.files.len()),
            (Section::Types, self.types.len()),
            (Section::Functions, self.functions.len()),
            (Section::Constants, self.consts.len()),
        ]
        .into_iter()
        .find(|(_, n)| *n > u32::MAX as usize);
        if let Some((section, _)) = too_many {
            return Err(PartError {
                section,
                entry: u32::MAX,
                kind: ImageErrorKind::Structure("more entries than an index can name"),
            });
        }
        each(Section::Types, self.types.iter(), |(t, e)| {
            check_type(&self.types, t, &e.kind)?;
            e.codecs
                .iter()
                .try_for_each(|(_, _, p)| there("plan", p.0, counts.plans))
        })?;
        each(Section::Functions, self.functions.iter_mut(), |f| {
            f.check(&counts, &self.types).map_err(write::bad_function)
        })?;
        let mut known = 0;
        each(Section::Constants, self.consts.iter(), |k| {
            there("type", k.ty.ty.0, counts.types)?;
            let earlier = &self.consts[..known];
            known += 1;
            k.check(
                &self.types,
                |k| earlier.get(k.index()).map(|k| k.ty),
                |f| self.functions.get(f.index()).map(Function::signature),
            )
            .map_err(ImageErrorKind::Structure)
        })?;
        let gives = |f: FuncId, ty: TyRef| {
            there("type", ty.ty.0, counts.types)?;
            there("function", f.0, counts.funcs)?;
            let sig = self.functions[f.index()].signature();
            let fits = sig.params.is_empty()
                && matches!(*sig.results, [r] if self.types.accepts_use(ty, r));
            fits.then_some(()).ok_or(ImageErrorKind::Structure(
                "a function that does not give the value",
            ))
        };
        each(Section::Lets, self.lets.iter(), |l| gives(l.init, l.ty))?;
        each(Section::Contexts, self.contexts.iter(), |c| match c.body {
            Some(f) => gives(f, c.ty),
            None => there("type", c.ty.ty.0, counts.types),
        })?;
        each(Section::Natives, self.natives.iter(), |n| {
            let mut result = Ok(());
            n.for_each_type(|t| {
                if result.is_ok() {
                    result = there("type", t.0, counts.types);
                }
            });
            result?;
            n.check().map_err(ImageErrorKind::Structure)
        })?;
        each(Section::Plans, self.plans.iter(), |p| {
            if p.sig.results.len() > write::MAX_PLAN_RESULTS {
                return Err(ImageErrorKind::Structure("a plan with too many results"));
            }
            let mut types = p.sig.params.iter().chain(&p.sig.results);
            types.try_for_each(|t| there("type", t.ty.0, counts.types))
        })
    }
}

/// Calls `check` with each entry of a section.
fn each<T>(
    section: Section,
    entries: impl Iterator<Item = T>,
    mut check: impl FnMut(T) -> Result<(), ImageErrorKind>,
) -> Result<(), PartError> {
    for (i, e) in entries.enumerate() {
        check(e).map_err(|kind| PartError {
            section,
            entry: i as u32,
            kind,
        })?;
    }
    Ok(())
}

fn there(what: &'static str, n: u32, count: u32) -> Result<(), ImageErrorKind> {
    if n < count {
        Ok(())
    } else {
        Err(ImageErrorKind::Index {
            what,
            found: u64::from(n),
        })
    }
}

/// Whether what a type names is there and refers back where it has to. What
/// a descriptor needs beyond that (an ordered key, a valid status) is
/// checked by the runtime when the table is built.
fn check_type(types: &TypeTable, t: TypeId, kind: &Kind) -> Result<(), ImageErrorKind> {
    let mut result = Ok(());
    kind.for_each_type(|p| {
        if result.is_ok() {
            result = there("type", p.0, types.len() as u32);
        }
    });
    result?;
    if kind.builtin().is_some_and(|own| own != t) {
        return Err(ImageErrorKind::Structure(
            "a built-in type under an id that is not its own",
        ));
    }
    let ok = match kind {
        Kind::Enum { cases } => cases.iter().enumerate().all(|(i, c)| {
            matches!(types.kind(*c), Some(Kind::Case { parent, index, .. })
                if *parent == t && *index as usize == i)
        }),
        Kind::Case { parent, index, .. } => matches!(
            types.kind(*parent),
            Some(Kind::Enum { cases }) if cases.get(*index as usize) == Some(&t)
        ),
        Kind::Closure { function, .. } => {
            matches!(types.kind(*function), Some(Kind::Function { .. }))
        }
        Kind::Id {
            key: IdKey::Declared(k),
            ..
        } => matches!(types.kind(*k), Some(Kind::Int | Kind::Str)),
        _ => true,
    };
    if ok {
        Ok(())
    } else {
        Err(ImageErrorKind::Structure(
            "a type that does not fit what it names",
        ))
    }
}

impl Image {
    fn of(parts: Parts) -> Image {
        Image(Box::new(parts))
    }

    fn parts(&self) -> &Parts {
        &self.0
    }

    /// The identity of the standard library for which it was made.
    pub fn library(&self) -> &[u8; 32] {
        &self.0.library
    }

    /// The names of the source files, relative to their packages.
    pub fn files(&self) -> &[Box<str>] {
        &self.0.files
    }

    /// The name of a source file.
    pub fn file(&self, f: SourceId) -> Option<&str> {
        self.0.files.get(f.index()).map(|s| &**s)
    }

    /// The types.
    pub fn types(&self) -> &TypeTable {
        &self.0.types
    }

    /// The functions.
    pub fn functions(&self) -> &[Function] {
        &self.0.functions
    }

    /// A function.
    pub fn function(&self, f: FuncId) -> Option<&Function> {
        self.0.functions.get(f.index())
    }

    /// The constants.
    pub fn constants(&self) -> &[Constant] {
        &self.0.consts
    }

    /// A constant.
    pub fn constant(&self, k: ConstId) -> Option<&Constant> {
        self.0.consts.get(k.index())
    }

    /// The top-level `let`s. The load evaluates them in this order.
    pub fn lets(&self) -> &[LetEntry] {
        &self.0.lets
    }

    /// The contexts.
    pub fn contexts(&self) -> &[ContextEntry] {
        &self.0.contexts
    }

    /// The natives.
    pub fn natives(&self) -> &[NativeDecl] {
        &self.0.natives
    }

    /// The patterns of `re` literals, by their numbers.
    pub fn patterns(&self) -> &[Box<str>] {
        &self.0.patterns
    }

    /// The plans.
    pub fn plans(&self) -> &[PlanEntry] {
        &self.0.plans
    }

    /// The bytes of a plan.
    pub fn plan_bytes(&self, p: PlanId) -> Option<&[u8]> {
        let range = self.0.plans.get(p.index())?.range.clone();
        self.0.plan_bytes.get(range)
    }

    /// The bytes of a section that is not looked into: the surface, the
    /// stored tables, the `sql` literals or the assets. For any other, none.
    pub fn section_bytes(&self, section: Section) -> &[u8] {
        self.0.bytes(section)
    }

    /// A builder that has everything this image has, with the same ids: for
    /// a pass that gives functions other bodies.
    pub fn into_builder(self) -> ImageBuilder {
        ImageBuilder::of(*self.0)
    }
}

impl fmt::Debug for Image {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}

impl Env for Image {
    fn types(&self) -> &TypeTable {
        &self.0.types
    }

    fn signature(&self, f: FuncId) -> Option<&Signature> {
        self.function(f).map(Function::signature)
    }

    fn const_type(&self, k: ConstId) -> Option<TyRef> {
        self.constant(k).map(|k| k.ty)
    }

    fn let_type(&self, l: LetId) -> Option<TyRef> {
        self.0.lets.get(l.index()).map(|l| l.ty)
    }

    fn context(&self, c: ContextId) -> Option<(TyRef, bool)> {
        self.0
            .context(c, |f| self.signature(f).is_some_and(|s| s.suspending))
    }

    fn native(&self, n: NativeId) -> Option<&NativeDecl> {
        self.0.natives.get(n.index())
    }

    fn plan_sig(&self, p: PlanId) -> Option<&PlanSig> {
        self.0.plans.get(p.index()).map(|p| &p.sig)
    }

    fn has_pattern(&self, p: PatternId) -> bool {
        p.index() < self.0.patterns.len()
    }
}
