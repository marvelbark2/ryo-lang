//! Damaged images: each is refused, or is an image that can be walked.
//! Nothing panics, whatever the bytes are.

#[path = "image_small.rs"]
mod small;

use ryo_ir::image::{Image, ImageErrorKind};
use ryo_ir::lir::abi::FailureClass;
use ryo_ir::lir::frame::FrameLayout;
use ryo_ir::lir::func::Function;
use ryo_ir::lir::id::{BlockId, SiteId};
use ryo_ir::lir::operand::{Operand, Step, TextPart};
use ryo_ir::lir::rules::Scope;
use ryo_ir::lir::ty::TypeTable;

/// Looks at everything that a reader of an image can ask for.
fn walk(image: &Image) {
    let types: &TypeTable = image.types();
    for (t, e) in types.iter() {
        types.repr(t);
        types.is_data(t);
        types.is_comparable(t);
        types.is_ordered(t);
        e.kind.for_each_type(|p| assert!(types.kind(p).is_some()));
        assert!(types.accepts(t, t));
        for (_, _, p) in e.codecs.iter() {
            assert!(image.plan_bytes(p).is_some());
        }
    }
    for f in image.functions() {
        walk_function(image, f);
    }
    for l in image.lets() {
        assert_eq!(image.function(l.init).unwrap().signature().results.len(), 1);
    }
    for k in image.constants() {
        assert!(types.kind(k.ty.ty).is_some());
    }
}

/// Whether what an operand names is there.
fn is_there(image: &Image, o: Operand<'_>) -> bool {
    let ty = |t| image.types().kind(t).is_some();
    match o {
        Operand::Type(t) => ty(t),
        Operand::Const(k) => image.constant(k).is_some(),
        Operand::Let(l) => image.lets().get(l.index()).is_some(),
        Operand::Context(c) => image.contexts().get(c.index()).is_some(),
        Operand::Func(f) => image.function(f).is_some(),
        Operand::Native(n) => image.natives().get(n.index()).is_some(),
        Operand::Pattern(p) => image.patterns().get(p.index()).is_some(),
        Operand::Plan(p) => image.plans().get(p.index()).is_some(),
        Operand::Parts(ps) => ps.iter().all(|p| match p {
            TextPart::Const(k) => image.constant(k).is_some(),
            TextPart::Value { .. } => true,
        }),
        Operand::Path(ps) => ps.iter().all(|p| match p {
            Step::Case(t) => ty(t),
            Step::Field(_) | Step::Index(_) | Step::Key(_) => true,
        }),
        Operand::Types(c) => {
            let results = c.type_args.iter().chain(c.value);
            let mut types = results.filter_map(|r| r.value().map(|t| t.ty));
            types.all(ty) && c.result.is_none_or(ty)
        }
        _ => true,
    }
}

fn walk_function(image: &Image, f: &Function) {
    let scope = Scope {
        env: image,
        regs: f.regs(),
        sig: f.signature(),
    };
    let _ = scope.check_params();
    let layout = FrameLayout::of(image.types(), f.signature(), f.regs());
    for r in (0..f.regs().len()).map(|r| ryo_ir::lir::id::Reg(r as u32)) {
        let _ = scope.check_decl(r);
        if let Some(l) = &layout {
            assert!(l.reg(r).unwrap() <= l.words());
        }
    }
    let mut sites = 0;
    for b in 0..f.blocks() {
        let mut last = None;
        for i in f.code(BlockId(b)) {
            // Well typed or not, the rules have an answer.
            let _ = scope.check(&i.inst);
            assert!(!i.inst.to_string().is_empty());
            i.inst
                .for_each_operand(|_, o| assert!(is_there(image, o), "{}", i.inst));
            i.inst.for_each_reg(|r, _, _| assert!(f.reg(r).is_some()));
            i.inst.for_each_successor(|b| assert!(b.0 < f.blocks()));
            if let Some(s) = i.site {
                assert_eq!(s.0, sites);
                assert_eq!(f.site(s).unwrap().at, i.at);
                assert!(f.instr(i.at).is_some_and(|j| j.site == Some(s)));
                sites += 1;
            }
            last = Some(i.inst.info().ends);
        }
        assert_eq!(last, Some(true));
    }
    assert_eq!(sites as usize, f.sites().len());
    let known = |rs: Vec<_>| assert!(rs.into_iter().all(|r| f.reg(r).is_some()));
    for (i, s) in f.sites().iter().enumerate() {
        assert!(image.file(s.pos.file).is_some());
        if let Some(call) = s.pos.inlined {
            assert!(image.function(f.inlined()[call.index()].func).is_some());
        }
        known(f.owned().to_vec(i));
        if let Some(w) = s.wait {
            known(f.live().to_vec(w as usize));
        }
        for class in [
            FailureClass::Error,
            FailureClass::Fault,
            FailureClass::Signal,
        ] {
            let h = f.handler_for(SiteId(i as u32), class);
            assert!(h.is_none_or(|h| h.index() < f.handlers().len()));
        }
    }
    (0..f.handlers().len()).for_each(|h| known(f.kept().to_vec(h)));
}

/// Reads a damaged file. What is taken for an image has one form, so it is
/// written as it was read.
fn try_one(bytes: &[u8], what: impl Fn() -> String) -> bool {
    match Image::read(bytes) {
        Ok(image) => {
            walk(&image);
            assert!(image.to_bytes() == bytes, "{}: another form", what());
            true
        }
        Err(e) => {
            assert!(e.at <= bytes.len() as u64, "{}: {e}", what());
            assert!(!e.to_string().is_empty());
            false
        }
    }
}

#[test]
fn the_small_image_is_right() {
    let image = small::small();
    let bytes = image.to_bytes();
    assert!(Image::read(&bytes).unwrap() == image);
    walk(&image);
    assert!(small::Taken::of(&bytes).bytes() == bytes);
    // Small enough to try every change.
    assert!(bytes.len() < 1200, "{}", bytes.len());
}

#[test]
fn a_file_that_ends_too_soon_is_refused() {
    let bytes = small::small().to_bytes();
    for n in 0..bytes.len() {
        assert!(!try_one(&bytes[..n], || format!("{n} bytes")));
        if n >= small::HASH.end {
            let mut cut = bytes[..n].to_vec();
            small::correct(&mut cut);
            assert!(!try_one(&cut, || format!("{n} bytes")));
        }
    }
    // Each section by itself, with a length that fits.
    for s in 0..13 {
        let len = small::Taken::of(&bytes).sections[s].1.len();
        for n in 0..len {
            let mut taken = small::Taken::of(&bytes);
            taken.sections[s].1.truncate(n);
            // What is only bytes to this crate can have any length.
            let taken = try_one(&taken.bytes(), || format!("{n} bytes of section {s}"));
            assert_eq!(taken, s >= 9, "{n} bytes of section {s}");
        }
    }
}

/// Every byte with every other value. The work is split by the value, so
/// that the parts are alike.
#[test]
fn a_file_with_a_wrong_byte_is_refused_or_is_an_image() {
    let bytes = small::small().to_bytes();
    let changed = |change: u8| {
        let mut taken = 0;
        let mut file = bytes.clone();
        for at in 0..bytes.len() {
            file[at] ^= change;
            let what = || format!("byte {at} changed by {change:#04x}");
            // As it is, the hash tells; or what stands before the hash.
            let e = Image::read(&file).expect_err("the hash is wrong");
            let expected = match at {
                0..8 => matches!(e.kind, ImageErrorKind::NotAnImage),
                8..12 => matches!(e.kind, ImageErrorKind::Version { .. }),
                _ => matches!(e.kind, ImageErrorKind::Hash),
            };
            assert!(expected, "{}: {e}", what());
            if !small::HASH.contains(&at) {
                small::correct(&mut file);
                taken += usize::from(try_one(&file, what));
                file[small::HASH].copy_from_slice(&bytes[small::HASH]);
            }
            file[at] = bytes[at];
        }
        taken
    };
    let taken: usize = std::thread::scope(|s| {
        let run = |first: u8| {
            let changed = &changed;
            s.spawn(move || (first..=255).step_by(4).map(changed).sum::<usize>())
        };
        let parts: Vec<_> = (1..=4).map(run).collect();
        parts.into_iter().map(|p| p.join().unwrap()).sum()
    });
    // Another name or number is another image, so many changes are taken.
    assert!(taken > 1000, "{taken}");
}
