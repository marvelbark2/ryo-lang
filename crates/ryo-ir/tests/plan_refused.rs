//! What `ryo_ir::plan` refuses, on both ways, and where it says that the
//! fault is.

#[path = "plan_image.rs"]
mod image;
#[path = "plan_small.rs"]
mod small;

use image::{Raw, finished, with};
use ryo_ir::image::{Image, ImageBuilder, ImageErrorKind, Section};
use ryo_ir::lir::abi::PlanSig;
use ryo_ir::lir::id::{PlanId, TypeId as LirType};
use ryo_ir::lir::rules::Env;
use ryo_ir::lir::ty::{Direction, Format, TyRef};
use ryo_ir::lir::wire::Malformed;
use ryo_ir::plan::{read, write};
use ryo_plan::codec::CodecPlan;
use ryo_plan::common::Setting;
use ryo_plan::id::{FuncId, SqlId, TableId, TypeId};
use ryo_plan::literal::SqlPiece;
use ryo_plan::{Counts, Plans};
use small::{COUNTS, small};

fn raw() -> Raw {
    Raw::written(&small(), &COUNTS)
}

/// What reading says of an image: the section, the entry, the byte and why.
type Refused = (Option<Section>, Option<u32>, u64, ImageErrorKind);

fn refused(image: &Image) -> Refused {
    let e = read(image).expect_err("it is wrong");
    assert!(!e.to_string().is_empty());
    (e.section, e.entry, e.at, e.kind)
}

/// Of a changed plan, table or literal.
fn changed(change: impl FnOnce(&mut Raw)) -> Refused {
    let mut raw = raw();
    change(&mut raw);
    refused(&raw.image(&COUNTS))
}

fn on_plan(n: u32, at: usize, kind: ImageErrorKind) -> Refused {
    (Some(Section::Plans), Some(n), at as u64, kind)
}

/// An index that is just past the end is refused by reading and not by
/// writing, which cannot know how many there will be.
#[test]
fn a_count_that_is_one_too_small() {
    type Of = fn(&mut Counts) -> &mut u32;
    let fewer: [(&str, Of, u32, u32); 6] = [
        ("type", |c| &mut c.types, 19, 2),
        ("function", |c| &mut c.functions, 8, 3),
        ("constant", |c| &mut c.constants, 3, 0),
        ("let", |c| &mut c.lets, 8, 9),
        ("context", |c| &mut c.contexts, 2, 3),
        ("pattern", |c| &mut c.patterns, 2, 0),
    ];
    for (what, of, found, plan) in fewer {
        let mut counts = COUNTS;
        *of(&mut counts) = found + 1;
        let mut b = with(&counts);
        write(&small(), &mut b).unwrap();
        assert_eq!(read(&finished(b)).unwrap(), small(), "{what}");

        *of(&mut counts) = found;
        let mut b = with(&counts);
        write(&small(), &mut b).unwrap();
        let found = u64::from(found);
        if what == "type" {
            // The image looks at the types of signatures by itself.
            let e = b.finish().unwrap_err();
            assert_eq!((e.section, e.entry), (Section::Plans, plan));
            assert_eq!(e.kind, ImageErrorKind::Index { what, found });
        } else {
            let kind = ImageErrorKind::Index { what, found };
            assert_eq!(refused(&finished(b)), on_plan(plan, 0, kind));
        }
    }
}

/// A type inside a plan, which the image knows nothing of.
#[test]
fn a_type_that_only_a_plan_names() {
    let refused = changed(|r| {
        let codec = &mut r.plans[0].2;
        assert_eq!(codec[5], 4);
        codec[5] = 99;
    });
    let kind = ImageErrorKind::Index {
        what: "type",
        found: 99,
    };
    assert_eq!(refused, on_plan(0, 0, kind));
}

#[test]
fn an_unknown_kind() {
    for number in [0, 16, u32::MAX] {
        let refused = changed(|r| r.plans[7].1 = number);
        let kind = ImageErrorKind::Malformed(Malformed::BadCase {
            what: "kind of plan",
            found: number.into(),
        });
        assert_eq!(refused, on_plan(7, 0, kind));
    }
}

/// The bytes of one kind under the number of another do not pass, not even
/// where they could be read: something else names the plan.
#[test]
fn another_kind() {
    let refused = changed(|r| r.plans[1].1 = 1);
    assert_eq!((refused.0, refused.1), (Some(Section::Plans), Some(1)));
}

/// A signature belongs to the kinds that code runs, and to no other.
#[test]
fn a_signature_where_none_belongs() {
    let types = || [TyRef::of(LirType::INT)].into();
    let signatures = [
        PlanSig {
            params: types(),
            ..PlanSig::default()
        },
        PlanSig {
            results: types(),
            ..PlanSig::default()
        },
        PlanSig {
            waits: true,
            ..PlanSig::default()
        },
    ];
    let mut seen = 0;
    for (n, entry) in (0..).zip(raw().plans) {
        if (4..=9).contains(&entry.1) {
            continue;
        }
        for signature in &signatures {
            let refused = changed(|r| r.plans[n as usize].0 = signature.clone());
            let what = "a signature of a plan that no code runs";
            assert_eq!(refused, on_plan(n, 0, ImageErrorKind::Structure(what)));
        }
        seen += 1;
    }
    // Nine kinds, and two of them twice.
    assert_eq!(seen, 11);
}

/// A signature is not in the bytes, but what the bytes say must fit it.
#[test]
fn an_operand_that_the_signature_does_not_have() {
    let refused = changed(|r| r.plans[6].0.params = [].into());
    let kind = ImageErrorKind::Index {
        what: "operand",
        found: 0,
    };
    assert_eq!(refused, on_plan(6, 0, kind));
}

#[test]
fn bytes_after_the_end() {
    for n in 0..raw().plans.len() as u32 {
        let len = raw().plans[n as usize].2.len();
        let refused = changed(|r| r.plans[n as usize].2.push(0));
        assert_eq!(refused, on_plan(n, len, ImageErrorKind::Trailing));
    }
    let (tables, literals) = (raw().tables.len() as u64, raw().literals.len() as u64);
    let refused = changed(|r| r.tables.push(0));
    let expected = (
        Some(Section::Tables),
        None,
        tables,
        ImageErrorKind::Trailing,
    );
    assert_eq!(refused, expected);
    let refused = changed(|r| r.literals.push(0));
    let expected = (Some(Section::Sql), None, literals, ImageErrorKind::Trailing);
    assert_eq!(refused, expected);
}

/// Where the bytes stop being a plan is counted from the start of the entry.
#[test]
fn the_place_of_a_fault() {
    // The verb of the route, after the place of four bytes.
    let refused = changed(|r| r.plans[3].2[4] = 5);
    let bad = ImageErrorKind::Malformed(Malformed::BadCase {
        what: "method",
        found: 5,
    });
    assert_eq!(refused, on_plan(3, 5, bad));
    // The second table is not there.
    let refused = changed(|r| r.tables[0] = 2);
    let at = raw().tables.len() as u64;
    let ends = ImageErrorKind::Malformed(Malformed::Ends);
    assert_eq!(refused, (Some(Section::Tables), Some(1), at, ends));
}

/// A section is empty if there is nothing in it, and not one byte long.
#[test]
fn a_section_that_counts_nothing() {
    let what = "a section that is not empty and has no entry";
    for section in [Section::Tables, Section::Sql] {
        let mut b = with(&COUNTS);
        b.set_bytes(section, [0]);
        let kind = ImageErrorKind::Structure(what);
        assert_eq!(refused(&finished(b)), (Some(section), None, 1, kind));
        // A count of more than there are bytes is not believed.
        let mut b = with(&COUNTS);
        b.set_bytes(section, [0xff, 0xff, 3, 0]);
        let kind = ImageErrorKind::Malformed(Malformed::Count { count: 0xffff });
        assert_eq!(refused(&finished(b)), (Some(section), None, 3, kind));
    }
}

/// The slots of a type for its codecs are for codecs.
#[test]
fn a_codec_of_a_type_that_is_something_else() {
    let slots = [
        (Format::Text, Direction::Encode),
        (Format::Json, Direction::Decode),
        (Format::Column, Direction::Decode),
    ];
    let what = "a codec of a type that is another plan";
    for (format, direction) in slots {
        for (t, plan, good) in [(4, 0, true), (17, 0, true), (4, 1, false), (17, 2, false)] {
            let mut b = with(&COUNTS);
            write(&small(), &mut b).unwrap();
            b.set_codec(LirType(t), format, direction, PlanId(plan));
            let image = finished(b);
            if good {
                assert_eq!(read(&image).unwrap(), small());
            } else {
                let kind = ImageErrorKind::Structure(what);
                assert_eq!(refused(&image), (Some(Section::Types), Some(t), 0, kind));
            }
        }
    }
}

/// What the check says of plans, tables and literals is said of their
/// sections.
#[test]
fn what_the_check_refuses() {
    // A name of no letters.
    let refused = changed(|r| {
        let job = &mut r.plans[9].2;
        assert_eq!(job[4..6], *b"\x01j");
        job.splice(4..6, [0]);
    });
    assert_eq!(
        (refused.0, refused.1, refused.2),
        (Some(Section::Plans), Some(9), 0)
    );
    assert!(matches!(refused.3, ImageErrorKind::Structure(_)));
    // A table that refers to one that is not there.
    let refused = changed(|r| {
        // The pattern of the second column, and then the table it refers to.
        let end = *b"\x01\x01p\x01\0";
        let last = r.tables.windows(5).position(|w| w == end).unwrap() + 4;
        r.tables[last] = 3;
    });
    let kind = ImageErrorKind::Index {
        what: "table",
        found: 3,
    };
    assert_eq!(refused, (Some(Section::Tables), Some(0), 0, kind));
    // A literal inside itself.
    let refused = changed(|r| {
        let last = r.literals.len() - 11;
        assert_eq!(r.literals[last - 3..=last], [1, 2, 1, 0]);
        r.literals[last] = 1;
    });
    let what = "an `sql` literal that is a part of itself";
    let kind = ImageErrorKind::Structure(what);
    assert_eq!(refused, (Some(Section::Sql), Some(1), 0, kind));
}

/// Writing refuses what is wrong in every image, and then writes nothing.
#[test]
fn plans_that_no_image_can_have() {
    let unwritten = |plans: &Plans| {
        let mut b = with(&COUNTS);
        let e = write(plans, &mut b).expect_err("it is wrong");
        let image = finished(b);
        assert!(image.plans().is_empty());
        assert!(image.section_bytes(Section::Tables).is_empty());
        assert!(image.section_bytes(Section::Sql).is_empty());
        (e.section, e.entry, e.kind)
    };

    let mut plans = small();
    plans.reserve::<CodecPlan>();
    let what = "a plan that is reserved and not defined";
    let kind = ImageErrorKind::Structure(what);
    assert_eq!(unwritten(&plans), (Section::Plans, 17, kind));

    let mut plans = Plans::new();
    for (_, plan) in small().iter() {
        plans.add(plan.clone());
    }
    let kind = ImageErrorKind::Index {
        what: "table",
        found: 0,
    };
    assert_eq!(unwritten(&plans), (Section::Plans, 0, kind));

    let mut plans = small();
    let mut table = plans.table(TableId(0)).unwrap().clone();
    table.name = "S".into();
    plans.add_table(table);
    let (section, entry, kind) = unwritten(&plans);
    assert_eq!((section, entry), (Section::Tables, 1));
    assert!(matches!(kind, ImageErrorKind::Structure(_)));

    let mut plans = small();
    let mut literal = plans.literal(SqlId(1)).unwrap().clone();
    literal.pieces = [SqlPiece::Splice(Some(SqlId(2)))].into();
    plans.add_literal(literal);
    let what = "an `sql` literal that is a part of itself";
    let kind = ImageErrorKind::Structure(what);
    assert_eq!(unwritten(&plans), (Section::Sql, 2, kind));
}

/// The place of a plan is its id only if it is the first that comes.
#[test]
fn an_image_that_has_plans() {
    let mut b = ImageBuilder::new([0; 32]);
    b.add_plan(PlanSig::default(), 1, b"");
    for plans in [Plans::new(), small()] {
        let e = write(&plans, &mut b).unwrap_err();
        assert_eq!((e.section, e.entry), (Section::Plans, 0));
        assert!(matches!(e.kind, ImageErrorKind::Structure(_)));
    }
    assert!(b.plan_sig(PlanId(1)).is_none());
    // Twice into one builder, then, is refused too.
    let mut b = with(&COUNTS);
    write(&small(), &mut b).unwrap();
    assert!(write(&small(), &mut b).is_err());
    assert_eq!(read(&finished(b)).unwrap(), small());
}

/// The builder may get what plans name after the plans.
#[test]
fn plans_that_are_written_first() {
    let mut b = ImageBuilder::new([0; 32]);
    write(&small(), &mut b).unwrap();
    assert!(b.finish().is_err());

    let mut plans = small();
    let route = plans.route(ryo_plan::id::RouteId(3)).unwrap();
    let mut route = route.clone();
    route.handler = FuncId(u32::MAX);
    route.endpoint.timeout = Setting::Known(i64::MIN);
    plans.add(route);
    let mut b = with(&COUNTS);
    // No image has a function of the last number.
    let e = write(&plans, &mut b).unwrap_err();
    let kind = ImageErrorKind::Index {
        what: "function",
        found: u32::MAX.into(),
    };
    assert_eq!((e.section, e.entry, e.kind), (Section::Plans, 17, kind));
}

/// Numbers that are written longer than they need to be, or do not fit.
#[test]
fn numbers_with_another_form() {
    let entry = 11;
    let bytes = raw().plans[entry].2.clone();
    // The event of the handler, after the place and the name.
    assert_eq!(bytes[6], 10);
    let with_event = |event: &[u8]| {
        let refused = changed(|r| {
            r.plans[entry].2.splice(6..7, event.iter().copied());
        });
        (refused.2, refused.3)
    };
    let overlong = ImageErrorKind::Malformed(Malformed::Overlong);
    assert_eq!(with_event(&[0x8a, 0]), (8, overlong));
    let large = ImageErrorKind::Malformed(Malformed::TooLarge);
    assert_eq!(with_event(&[0xff, 0xff, 0xff, 0xff, 0x1f]), (11, large));
}

/// `TypeId` 0 to 12 are there in every image.
#[test]
fn an_image_with_built_in_types_only() {
    let mut plans = Plans::new();
    let mut codec = small().codec(ryo_plan::id::CodecId(15)).unwrap().clone();
    codec.nodes[0].ty.id = TypeId::ERROR;
    codec.nodes[0].shape = ryo_plan::codec::Shape::Leaf;
    plans.add(codec);
    let mut b = ImageBuilder::new([0; 32]);
    write(&plans, &mut b).unwrap();
    assert_eq!(read(&finished(b)).unwrap(), plans);
}
