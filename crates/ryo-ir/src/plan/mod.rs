//! Plans, tables and `sql` literals in an image: [`write()`] puts a
//! [`Plans`] into an [`ImageBuilder`], and [`read()`] takes it out of an
//! [`Image`].
//!
//! What a plan *is* stands in `ryo_plan`, which knows nothing of images. What
//! is here is how one becomes bytes, how bytes are refused, and that the
//! indices of the two crates are the same numbers.
//!
//! # Where they are
//!
//! | Of [`Plans`] | In the image |
//! |---|---|
//! | the plans | entries of [`Section::Plans`], the plan `p3` as entry 3 |
//! | the tables | [`Section::Tables`] |
//! | the `sql` literals | [`Section::Sql`] |
//!
//! An entry has the number of the plan's kind ([`PlanKind`]), its signature
//! and its bytes. Six kinds are run by code, and have a signature: it is the
//! [`PlanSig`] of the entry, by which a function that runs the plan is
//! checked, and is not in the bytes again. The entries of all others have the
//! signature without operands, results and waiting.
//!
//! A section of tables or literals is their number and then each of them.
//! Without any it is empty.
//!
//! # The bytes
//!
//! They are packed as [`crate::lir::wire`] says:
//!
//! | Value | Form |
//! |---|---|
//! | an index, a number without sign | an unsigned integer |
//! | an `i64` | a signed integer |
//! | an `i128` | its sign made the lowest bit, then the lower and the upper 64 bits, each an unsigned integer |
//! | the bits of a `float` | eight bytes, the lowest first |
//! | a `bool` | a byte, 0 or 1 |
//! | a text, a list | the length, then what is in it |
//! | something that may be absent | a `bool`, then the thing if it is there |
//! | a struct | its fields, in the order of the lists in this module |
//! | an enum | the number of the case, then its fields |
//!
//! Every value has one form, so what was read is written with the same bytes.
//! The numbers of the cases are written out beside their names, and moving a
//! case in `ryo_plan` changes no byte.
//!
//! These bytes have no version of their own. [`crate::image::VERSION`]
//! covers them, and a change to a list here, or to the meaning of a field,
//! needs a new one.
//!
//! # What is refused
//!
//! [`read()`] gives plans that keep the rules of [`ryo_plan::check`] in this
//! image, or an [`ImageError`]. It panics for no bytes, believes no length
//! before there are bytes for it, and does not recurse. [`write()`] refuses
//! what no image could hold: it knows all plans, but functions and types may
//! still be added to the builder, so whether an index of those is in range is
//! left to [`read()`].
//!
//! ## Alternatives rejected
//!
//! - **`Wire` implemented beside the types**: `ryo-plan` would depend on the
//!   image, or the image's integers would move to `ryo-base` for the sake of
//!   a crate that never writes one.
//! - **A derive macro**: a crate more, whose output nobody reads, where each
//!   type is one line here. Those lines are also the documentation of the
//!   order of the bytes, and the compiler refuses one that forgets a field
//!   or a case.
//! - **A name or a number for each field**, so that readers can skip what they
//!   do not know: an image is read by the release that wrote it.
//! - **The place of a plan as an index into the image's files**: a few bytes
//!   less for each plan, but then no plan could be written before its file is
//!   added, and tables, which exist without an image, would have two forms.
//! - **The signature in the bytes as well**: it could differ from that by
//!   which the code was checked.
//! - **Reading a plan when somebody asks for it**: a fault would be found
//!   when a request comes, and not when the program is loaded.

use ryo_plan::check::{Entry, Problem};
use ryo_plan::common::{Signature, Ty};
use ryo_plan::id as plan_id;
use ryo_plan::literal::SqlLiteral;
use ryo_plan::table::Table;
use ryo_plan::{Counts, Plan, PlanError, PlanKind, Plans};

use crate::image::{Image, ImageBuilder, ImageError, ImageErrorKind, PartError, Section};
use crate::lir::abi::PlanSig;
use crate::lir::id;
use crate::lir::rules::Env;
use crate::lir::ty::TyRef;
use crate::lir::wire::{Bytes, Malformed, Wire, put_uint};

mod codec;
mod data;
mod pack;
mod web;
mod work;

use pack::Body;

/// Puts `plans` into an image: each plan at the place that is its id, and the
/// tables and the literals into their sections.
///
/// # Errors
///
/// If the builder has a plan already, since then no plan would be at its
/// place, and if `plans` break a rule of [`ryo_plan::check`] that they would
/// break in every image. In both cases nothing is written.
pub fn write(plans: &Plans, image: &mut ImageBuilder) -> Result<(), PartError> {
    if image.plan_sig(id::PlanId(0)).is_some() {
        return Err(PartError {
            section: Section::Plans,
            entry: 0,
            kind: ImageErrorKind::Structure("plans for an image that has some already"),
        });
    }
    let whatever_comes = Counts {
        types: u32::MAX,
        functions: u32::MAX,
        constants: u32::MAX,
        lets: u32::MAX,
        contexts: u32::MAX,
        patterns: u32::MAX,
    };
    plans.check(&whatever_comes).map_err(|e| {
        let (section, entry, kind) = parts_of(&e);
        PartError {
            section,
            entry,
            kind,
        }
    })?;
    let mut bytes = Vec::new();
    for (_, plan) in plans.iter() {
        bytes.clear();
        let signature = put_plan(plan, &mut bytes);
        let signature = signature.map_or_else(PlanSig::default, PlanSig::from);
        image.add_plan(signature, plan.kind() as u32, &bytes);
    }
    image.set_bytes(Section::Tables, section_of(plans.tables()));
    image.set_bytes(Section::Sql, section_of(plans.literals()));
    Ok(())
}

/// The plans, the tables and the literals of an image.
///
/// # Errors
///
/// If the bytes are not those of plans, if these break a rule of
/// [`ryo_plan::check`], or if a type of the image names a codec that is none.
/// [`ImageError::at`] is a place in what [`Image::plan_bytes`] or
/// [`Image::section_bytes`] gives; for a plan, a table or a literal that was
/// read and is wrong in itself, and for a type, it is 0.
pub fn read(image: &Image) -> Result<Plans, ImageError> {
    let mut plans = Plans::new();
    for (n, entry) in (0u32..).zip(image.plans()) {
        let mut b = Bytes::new(image.plan_bytes(id::PlanId(n)).unwrap_or_default());
        let plan = get_plan(entry.kind, &entry.sig, &mut b).map_err(|kind| ImageError {
            at: b.at() as u64,
            section: Some(Section::Plans),
            entry: Some(n),
            kind,
        })?;
        plans.add(plan);
    }
    read_section::<Table>(image, Section::Tables, |t| {
        plans.add_table(t);
    })?;
    read_section::<SqlLiteral>(image, Section::Sql, |s| {
        plans.add_literal(s);
    })?;
    let wrong = |section, entry, kind| ImageError {
        at: 0,
        section: Some(section),
        entry: Some(entry),
        kind,
    };
    for (t, entry) in image.types().iter() {
        let mut codecs = entry.codecs.iter();
        if !codecs.all(|(_, _, p)| plans.codec(plan_id::CodecId(p.0)).is_some()) {
            let what = ImageErrorKind::Structure("a codec of a type that is another plan");
            return Err(wrong(Section::Types, t.0, what));
        }
    }
    plans.check(&counts(image)).map_err(|e| {
        let (section, entry, kind) = parts_of(&e);
        wrong(section, entry, kind)
    })?;
    Ok(plans)
}

/// How many of each thing that a plan can name an image has.
pub fn counts(image: &Image) -> Counts {
    Counts {
        types: image.types().len() as u32,
        functions: image.functions().len() as u32,
        constants: image.constants().len() as u32,
        lets: image.lets().len() as u32,
        contexts: image.contexts().len() as u32,
        patterns: image.patterns().len() as u32,
    }
}

/// What [`Plans::check`] says, in the words of an image.
fn parts_of(e: &PlanError) -> (Section, u32, ImageErrorKind) {
    let (section, entry) = match e.entry {
        Entry::Plan(p) => (Section::Plans, p.0),
        Entry::Table(t) => (Section::Tables, t.0),
        Entry::Literal(s) => (Section::Sql, s.0),
    };
    let kind = match e.problem {
        Problem::Index { what, found } => ImageErrorKind::Index { what, found },
        Problem::Rule(what) => ImageErrorKind::Structure(what),
    };
    (section, entry, kind)
}

macro_rules! plans {
    ($($kind:ident)*) => {
        /// Appends a plan, without its signature, which it gives.
        fn put_plan<'p>(plan: &'p Plan, out: &mut Vec<u8>) -> Option<&'p Signature> {
            match plan {
                $(Plan::$kind(p) => p.put_body(out),)*
            }
        }

        /// Reads the plan of a kind, which has this signature if it has one.
        fn get_body(
            kind: PlanKind,
            signature: Signature,
            b: &mut Bytes<'_>,
        ) -> Result<Plan, Malformed> {
            match kind {
                $(PlanKind::$kind => Body::get_body(b, signature).map(Plan::$kind),)*
            }
        }
    };
}

plans! {
    Codec Route Socket Result Statement Part Markup Env Client Job Handler Schedule Event Topic
    ErrorPage
}

/// Reads an entry, all of it.
fn get_plan(kind: u32, signature: &PlanSig, b: &mut Bytes<'_>) -> Result<Plan, ImageErrorKind> {
    let Some(kind) = PlanKind::from_number(kind) else {
        return Err(ImageErrorKind::Malformed(Malformed::BadCase {
            what: "kind of plan",
            found: u64::from(kind),
        }));
    };
    if !kind.is_run() && *signature != PlanSig::default() {
        let what = "a signature of a plan that no code runs";
        return Err(ImageErrorKind::Structure(what));
    }
    let plan = get_body(kind, signature.into(), b)?;
    if b.is_end() {
        Ok(plan)
    } else {
        Err(ImageErrorKind::Trailing)
    }
}

/// The bytes of a section with these entries.
fn section_of<'a, T: Wire<'a>>(entries: &[T]) -> Vec<u8> {
    let mut out = Vec::new();
    if !entries.is_empty() {
        put_uint(&mut out, entries.len() as u64);
        entries.iter().for_each(|e| e.put(&mut out));
    }
    out
}

/// Reads a section and passes its entries on.
fn read_section<'i, T: Wire<'i>>(
    image: &'i Image,
    section: Section,
    mut add: impl FnMut(T),
) -> Result<(), ImageError> {
    let mut b = Bytes::new(image.section_bytes(section));
    if b.is_end() {
        return Ok(());
    }
    let wrong = |at: usize, entry, kind| ImageError {
        at: at as u64,
        section: Some(section),
        entry,
        kind,
    };
    let count = b.count().map_err(|m| wrong(b.at(), None, m.into()))?;
    if count == 0 {
        let what = ImageErrorKind::Structure("a section that is not empty and has no entry");
        return Err(wrong(b.at(), None, what));
    }
    for n in 0..count {
        let entry = T::get(&mut b);
        add(entry.map_err(|m| wrong(b.at(), Some(n as u32), m.into()))?);
    }
    if b.is_end() {
        Ok(())
    } else {
        Err(wrong(b.at(), None, ImageErrorKind::Trailing))
    }
}

macro_rules! same_number {
    ($($name:ident)*) => {$(
        impl From<plan_id::$name> for id::$name {
            #[inline]
            fn from(id: plan_id::$name) -> id::$name {
                id::$name(id.0)
            }
        }

        impl From<id::$name> for plan_id::$name {
            #[inline]
            fn from(id: id::$name) -> plan_id::$name {
                plan_id::$name(id.0)
            }
        }
    )*};
}

same_number! { TypeId FuncId ConstId LetId ContextId PatternId PlanId }

macro_rules! names_a_plan {
    ($($name:ident)*) => {$(
        impl From<plan_id::$name> for id::PlanId {
            #[inline]
            fn from(id: plan_id::$name) -> id::PlanId {
                id::PlanId(id.0)
            }
        }
    )*};
}

names_a_plan! {
    CodecId RouteId SocketId ResultId StatementId PartId MarkupId EnvId ClientId JobId
    HandlerPlanId ScheduleId EventId TopicId ErrorPageId
}

impl From<Ty> for TyRef {
    #[inline]
    fn from(t: Ty) -> TyRef {
        TyRef {
            ty: t.id.into(),
            nullable: t.nullable,
        }
    }
}

impl From<TyRef> for Ty {
    #[inline]
    fn from(t: TyRef) -> Ty {
        Ty {
            id: t.ty.into(),
            nullable: t.nullable,
        }
    }
}

impl From<&Signature> for PlanSig {
    fn from(s: &Signature) -> PlanSig {
        PlanSig {
            params: s.params.iter().map(|t| TyRef::from(*t)).collect(),
            results: s.results.iter().map(|t| TyRef::from(*t)).collect(),
            waits: s.waits,
        }
    }
}

impl From<&PlanSig> for Signature {
    fn from(s: &PlanSig) -> Signature {
        Signature {
            params: s.params.iter().map(|t| Ty::from(*t)).collect(),
            results: s.results.iter().map(|t| Ty::from(*t)).collect(),
            waits: s.waits,
        }
    }
}
