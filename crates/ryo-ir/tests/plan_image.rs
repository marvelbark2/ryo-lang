//! Images that have as many types, functions and so on as plans need, for the
//! other `plan_*.rs`. It has no tests of its own.
#![allow(dead_code)]

use ryo_ir::image::{ConstValue, Constant, Image, ImageBuilder, Section};
use ryo_ir::lir::abi::PlanSig;
use ryo_ir::lir::builder::FuncBuilder;
use ryo_ir::lir::func::{FuncKind, Pos, Signature};
use ryo_ir::lir::id::{ConstId, PlanId, TypeId};
use ryo_ir::lir::inst::Inst;
use ryo_ir::lir::ty::{BUILTIN_TYPES, Kind, TyRef};
use ryo_ir::lir::wire::List;
use ryo_ir::plan::write;
use ryo_plan::{Counts, Plans};

/// An image in the making that has this many of each, and no plans. Beyond
/// their number they mean nothing: the types are lists, every function gives
/// a number, and the constants are numbers.
///
/// There is a constant at least, for the functions.
pub fn with(counts: &Counts) -> ImageBuilder {
    assert!(counts.types >= BUILTIN_TYPES && counts.constants > 0);
    assert!(counts.functions > 0 || counts.lets == 0);
    let int = TyRef::of(TypeId::INT);
    let mut b = ImageBuilder::new([7; 32]);
    let file = b.add_file("nursery.ryo");
    for n in BUILTIN_TYPES..counts.types {
        b.add_type(format!("T{n}"), Kind::List { elem: int });
    }
    for n in 0..counts.constants {
        b.add_constant(Constant::new(int, ConstValue::Int(n.into())));
    }
    let functions: Vec<_> = (0..counts.functions)
        .map(|n| {
            let id = b.declare(Signature::direct([], [int]));
            let sig = Signature::direct([], [int]);
            let at = Pos::new(file, n, 0);
            let mut f = FuncBuilder::new(&b, format!("f{n}"), FuncKind::Let, at, sig);
            let r = f.plain(int);
            let value = ConstId(0);
            f.push(Inst::Const { dst: r, value });
            f.push(Inst::Return {
                values: List::of(&[r]),
            });
            let f = f.finish(&b).unwrap_or_else(|e| panic!("{e}"));
            b.define(id, f);
            id
        })
        .collect();
    for n in 0..counts.lets {
        b.add_let(format!("l{n}"), int, functions[0]);
    }
    for n in 0..counts.contexts {
        b.add_context(format!("c{n}"), int, None);
    }
    for n in 0..counts.patterns {
        b.add_pattern(format!("a{n}"));
    }
    b
}

/// The image of what [`with`] began.
pub fn finished(b: ImageBuilder) -> Image {
    b.finish().unwrap_or_else(|e| panic!("{e}"))
}

/// What an image has of plans: bytes that a test can change.
#[derive(Clone, PartialEq, Debug)]
pub struct Raw {
    /// The signature, the number of the kind and the bytes of each plan.
    pub plans: Vec<(PlanSig, u32, Vec<u8>)>,
    pub tables: Vec<u8>,
    pub literals: Vec<u8>,
}

impl Raw {
    /// Of an image.
    pub fn of(image: &Image) -> Raw {
        let plans = (0..).zip(image.plans()).map(|(n, p)| {
            let bytes = image.plan_bytes(PlanId(n)).unwrap();
            (p.sig.clone(), p.kind, bytes.to_vec())
        });
        Raw {
            plans: plans.collect(),
            tables: image.section_bytes(Section::Tables).to_vec(),
            literals: image.section_bytes(Section::Sql).to_vec(),
        }
    }

    /// Of these plans, in an image with these counts.
    pub fn written(plans: &Plans, counts: &Counts) -> Raw {
        Raw::written_to(plans, with(counts))
    }

    /// Of these plans, in an image that has none yet.
    pub fn written_to(plans: &Plans, mut b: ImageBuilder) -> Raw {
        write(plans, &mut b).unwrap_or_else(|e| panic!("{e}"));
        Raw::of(&finished(b))
    }

    /// Puts it into an image that has no plans.
    pub fn put(&self, b: &mut ImageBuilder) {
        for (sig, kind, bytes) in &self.plans {
            b.add_plan(sig.clone(), *kind, bytes);
        }
        b.set_bytes(Section::Tables, self.tables.clone());
        b.set_bytes(Section::Sql, self.literals.clone());
    }

    /// The image with it and with these counts.
    pub fn image(&self, counts: &Counts) -> Image {
        self.image_of(with(counts))
    }

    /// The image with it and with what `b` has, which is no plans.
    pub fn image_of(&self, mut b: ImageBuilder) -> Image {
        self.put(&mut b);
        finished(b)
    }
}
