//! Plans that go into an image and come out of it: the same values, the same
//! bytes, and the same plan behind every id.

#[path = "plan_image.rs"]
mod image;

use image::{finished, with};
use ryo_ir::image::{Image, ImageBuilder, Section};
use ryo_ir::lir::abi::PlanSig;
use ryo_ir::lir::id as lir;
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::ty::{BUILTIN_TYPES, BUILTINS, Direction, Format, TyRef, TypeTable};
use ryo_ir::plan::{counts, read, write};
use ryo_plan::examples::names::{literals, types};
use ryo_plan::examples::{COUNTS, nursery};
use ryo_plan::id::{ConstId, ContextId, FuncId, LetId, PatternId, PlanId, TypeId};
use ryo_plan::{PlanKind, Plans};

/// The example in an image.
fn nursery_image() -> Image {
    let mut b = with(&COUNTS);
    write(&nursery().plans, &mut b).unwrap();
    finished(b)
}

#[test]
fn the_example_comes_out_as_it_went_in() {
    let n = nursery();
    let image = nursery_image();
    assert_eq!(counts(&image), COUNTS);
    let back = read(&image).unwrap();
    assert_eq!(back, n.plans);

    // Through a file, too, and into another image with the same bytes.
    let file = image.to_bytes();
    let again = Image::read(&file).unwrap();
    assert_eq!(read(&again).unwrap(), n.plans);
    let mut b = with(&COUNTS);
    write(&back, &mut b).unwrap();
    assert!(finished(b).to_bytes() == file);
}

/// The three routes, and every kind of value.
#[test]
fn each_value_of_the_example_is_behind_its_id() {
    let n = nursery();
    let back = read(&nursery_image()).unwrap();
    for id in [n.trees, n.bed_page, n.order] {
        let (route, before) = (back.route(id).unwrap(), n.plans.route(id).unwrap());
        assert_eq!(route, before);
        assert!(route.stages().eq(before.stages()));
    }
    let mut seen = Vec::new();
    for (id, plan) in n.plans.iter() {
        assert_eq!(back.get(id), Some(plan), "{id}");
        seen.push(plan.kind());
    }
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(seen, PlanKind::ALL);
    assert_eq!(back.tables(), n.plans.tables());
    assert_eq!(back.tables().len(), 7);
    assert_eq!(
        back.literal(literals::GROWTH),
        n.plans.literal(literals::GROWTH)
    );
    assert_eq!(back.literals().len(), literals::END as usize);
}

/// What a worker does with the name in a stored run.
#[test]
fn a_job_and_a_handler_are_found_by_name() {
    let n = nursery();
    let back = read(&nursery_image()).unwrap();
    let (id, job) = back.job("orders.confirm").unwrap();
    assert_eq!(id, n.confirm);
    assert_eq!(Some(job), n.plans.job_plan(n.confirm));
    let names = |plans: &Plans| -> Vec<_> {
        let all = plans.iter().filter_map(|(_, p)| match p {
            ryo_plan::Plan::Handler(h) => Some(h.name.clone()),
            _ => None,
        });
        all.collect()
    };
    assert_eq!(names(&back).len(), 3);
    for name in names(&back) {
        let (id, handler) = back.handler(&name).unwrap();
        assert_eq!(handler.name, name);
        assert_eq!(n.plans.handler(&name), Some((id, handler)));
    }
    assert_eq!(back.job("confirm"), None);
    assert_eq!(back.handler("orders.confirm"), None);
}

/// An entry says what a function that runs the plan has to know: its kind has
/// the fixed number, and the signature is that of the plan.
#[test]
fn the_entries_say_what_code_needs() {
    let n = nursery();
    let image = nursery_image();
    let numbers: Vec<u32> = PlanKind::ALL.iter().map(|k| *k as u32).collect();
    assert_eq!(numbers, (1..=15).collect::<Vec<_>>());
    assert_eq!(image.plans().len(), n.plans.len());
    let mut waiting = 0;
    for ((id, plan), entry) in n.plans.iter().zip(image.plans()) {
        assert_eq!(entry.kind, plan.kind() as u32, "{id}");
        assert_eq!(image.plan_sig(id.into()), Some(&entry.sig));
        if !(4..=9).contains(&entry.kind) {
            assert_eq!(entry.sig, PlanSig::default(), "{id}");
        }
        waiting += usize::from(entry.sig.waits);
    }
    assert!(waiting > 10);
    let find = n.plans.statement(n.find_bed).unwrap();
    let sig = image.plan_sig(n.find_bed.into()).unwrap();
    assert_eq!(*sig, PlanSig::from(&find.signature));
    assert_eq!(*sig.params, [TyRef::from(find.signature.params[0])]);
    let bed = lir::TypeId::from(types::BED);
    assert_eq!(*sig.results, [TyRef::nullable(bed)]);
    assert!(sig.waits);
}

/// The first types of every image are those of the plans' constants.
#[test]
fn the_built_in_types_are_the_same() {
    let ours = [
        (TypeId::BOOL, "bool"),
        (TypeId::INT, "int"),
        (TypeId::DECIMAL, "decimal"),
        (TypeId::FLOAT, "float"),
        (TypeId::STR, "str"),
        (TypeId::BYTES, "bytes"),
        (TypeId::TIME, "time"),
        (TypeId::DATE, "date"),
        (TypeId::DURATION, "duration"),
        (TypeId::JSON, "json"),
        (TypeId::HTML, "html"),
        (TypeId::SECRET, "secret"),
        (TypeId::ERROR, "Error"),
    ];
    assert_eq!(ryo_plan::id::BUILTIN_TYPES, BUILTIN_TYPES);
    assert_eq!(ours.len(), BUILTINS.len());
    for ((t, name), (theirs, _)) in ours.into_iter().zip(BUILTINS) {
        assert_eq!(name, theirs);
        assert_eq!(BUILTINS[t.index()].0, name);
    }
    assert_eq!(TypeTable::new().len(), ours.len());
}

/// An index has one number and one text in both crates.
#[test]
fn ids_are_the_same_on_both_sides() {
    macro_rules! same {
        ($($name:ident)*) => {$(
            let id = $name(5);
            let there = lir::$name::from(id);
            assert_eq!(there, lir::$name(5));
            assert_eq!($name::from(there), id);
            assert_eq!(there.to_string(), id.to_string());
        )*};
    }
    same!(TypeId FuncId ConstId LetId ContextId PatternId PlanId);
    let ty = ryo_plan::common::Ty {
        id: TypeId(3),
        nullable: true,
    };
    assert_eq!(TyRef::from(ty), TyRef::nullable(lir::TypeId(3)));
    assert_eq!(ryo_plan::common::Ty::from(TyRef::from(ty)), ty);
}

/// What the image knows of the type of a value is found with the number that
/// a plan has for it.
#[test]
fn a_type_names_its_codec_program() {
    let n = nursery();
    let mut b = with(&COUNTS);
    let slots = [
        (Format::Json, Direction::Encode),
        (Format::Json, Direction::Decode),
    ];
    for (format, direction) in slots {
        b.set_codec(types::BRANCH.into(), format, direction, n.branch.into());
    }
    write(&n.plans, &mut b).unwrap();
    let image = finished(b);
    let back = read(&image).unwrap();
    let entry = image.types().get(types::BRANCH.into()).unwrap();
    for (_, _, plan) in entry.codecs.iter() {
        assert_eq!(plan, n.branch.into());
        let codec = ryo_plan::id::CodecId(plan.0);
        assert_eq!(back.codec(codec), n.plans.codec(n.branch));
    }
}

/// Nothing gives no entries and no bytes.
#[test]
fn an_image_without_plans() {
    let mut b = with(&COUNTS);
    write(&Plans::new(), &mut b).unwrap();
    let image = finished(b);
    assert!(image.plans().is_empty());
    assert!(image.section_bytes(Section::Tables).is_empty());
    assert!(image.section_bytes(Section::Sql).is_empty());
    assert_eq!(read(&image).unwrap(), Plans::new());
    // So does an image that nobody wrote plans into.
    let bare = finished(ImageBuilder::new([0; 32]));
    assert_eq!(read(&bare).unwrap(), Plans::new());
}
