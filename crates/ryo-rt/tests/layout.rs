//! Invariants of slots, headers and layouts (T-RT-01).

use std::collections::BTreeSet;

use ryo_rt::abi::ResultShape;
use ryo_rt::desc::{Body, DescBuilder, DescId, IdKey, Kind, Ret, TyRef};
use ryo_rt::layout::{
    AUX_BITS, BYTES_DATA_OFFSET, BitLoc, BodyLayout, COUNT_FROZEN, COUNT_MAX, FieldSpec,
    HEADER_SIZE, LIST_CAP_OFFSET, LIST_ELEMS_OFFSET, LayoutError, ListLayout, MAX_ENUM_CASES,
    ObjHeader, Repr, ScalarKind, Slot, Storage, Word, bytes_size,
};

const INT: Slot = Slot::scalar(ScalarKind::Int);
const INT_N: Slot = Slot::new(Repr::Scalar(ScalarKind::Int), true);
const DEC: Slot = Slot::scalar(ScalarKind::Decimal);
const DEC_N: Slot = Slot::new(Repr::Scalar(ScalarKind::Decimal), true);
const BOOL: Slot = Slot::scalar(ScalarKind::Bool);
const DATE: Slot = Slot::scalar(ScalarKind::Date);

fn spec(key: &str, slot: Slot) -> FieldSpec<'_> {
    FieldSpec {
        key,
        slot,
        optional: false,
    }
}

fn opt(key: &str, slot: Slot) -> FieldSpec<'_> {
    FieldSpec {
        key,
        slot,
        optional: true,
    }
}

#[test]
fn storage_widths() {
    let cases = [
        (ScalarKind::Bool, Storage::U8, 1, 1),
        (ScalarKind::Int, Storage::I64, 8, 1),
        (ScalarKind::Float, Storage::F64, 8, 1),
        (ScalarKind::Time, Storage::I64, 8, 1),
        (ScalarKind::Date, Storage::I32, 4, 1),
        (ScalarKind::Duration, Storage::I64, 8, 1),
        (ScalarKind::Enum { cases: 3 }, Storage::U8, 1, 1),
        (ScalarKind::Enum { cases: 256 }, Storage::U8, 1, 1),
        (ScalarKind::Enum { cases: 257 }, Storage::U16, 2, 1),
        (
            ScalarKind::Enum {
                cases: MAX_ENUM_CASES,
            },
            Storage::U16,
            2,
            1,
        ),
        (ScalarKind::Decimal, Storage::I128, 16, 2),
        (ScalarKind::Uuid, Storage::U128, 16, 2),
    ];
    for (kind, storage, size, words) in cases {
        assert_eq!(kind.storage(), storage, "{kind:?}");
        assert_eq!(storage.size(), size, "{kind:?}");
        assert_eq!(storage.words(), words, "{kind:?}");
        assert!(storage.align() <= 8 && storage.align() <= storage.size().max(1));
        assert_eq!(Slot::scalar(kind).words(), words);
        assert_eq!(
            Slot::new(Repr::Scalar(kind), true).words(),
            words + 1,
            "a nullable scalar adds a presence word"
        );
    }
    assert_eq!(Storage::Ptr.size(), 8);
    assert_eq!(Slot::REF.words(), 1);
    assert_eq!(Slot::NULLABLE_REF.words(), 1, "null is the null pointer");
    assert!(!Slot::NULLABLE_REF.has_presence());
    assert!(INT_N.has_presence());
    assert_eq!(size_of::<Word>(), 8);
}

#[test]
fn header_is_sixteen_bytes() {
    assert_eq!(size_of::<ObjHeader>(), HEADER_SIZE);
    assert_eq!(align_of::<ObjHeader>(), 8);
    assert_eq!(HEADER_SIZE, 16);
    assert_eq!(COUNT_FROZEN, u32::MAX);
    const { assert!(COUNT_MAX < COUNT_FROZEN) };
}

/// The plan's bench: a record of 8 scalar fields takes at most 80 bytes,
/// header included.
#[test]
fn eight_scalar_fields_fit_in_80_bytes() {
    let names = ["a", "b", "c", "d", "e", "f", "g", "h"];
    let ints: Vec<_> = names.iter().map(|n| spec(n, INT)).collect();
    assert_eq!(BodyLayout::record(&ints).unwrap().size(), 80);
    let nullable: Vec<_> = names.iter().map(|n| spec(n, INT_N)).collect();
    let l = BodyLayout::record(&nullable).unwrap();
    assert_eq!(l.size(), 80, "presence bits ride in the header");
    assert_eq!(l.bitmap_words(), 0);
    let kinds = [
        ScalarKind::Bool,
        ScalarKind::Int,
        ScalarKind::Float,
        ScalarKind::Time,
        ScalarKind::Date,
        ScalarKind::Duration,
        ScalarKind::Enum { cases: 4 },
        ScalarKind::Int,
    ];
    let mixed: Vec<_> = names
        .iter()
        .zip(kinds)
        .map(|(n, k)| spec(n, Slot::new(Repr::Scalar(k), true)))
        .collect();
    assert!(BodyLayout::record(&mixed).unwrap().size() <= 80);
}

#[test]
fn layout_does_not_depend_on_written_order() {
    let fields = [
        spec("name", Slot::REF),
        spec("vip", BOOL),
        spec("since", DATE),
        spec("address", Slot::REF),
        spec("credit", DEC_N),
        opt("note", Slot::NULLABLE_REF),
        opt("score", INT_N),
    ];
    let base = BodyLayout::record(&fields).unwrap();
    let by_key = |l: &BodyLayout, order: &[FieldSpec<'_>]| {
        let mut v: Vec<_> = order
            .iter()
            .enumerate()
            .map(|(i, f)| (f.key.to_owned(), *l.field(i).unwrap()))
            .collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    };
    let want = by_key(&base, &fields);
    // Every rotation and the reverse.
    for r in 0..fields.len() {
        let mut p = fields.to_vec();
        p.rotate_left(r);
        let l = BodyLayout::record(&p).unwrap();
        assert_eq!(l.size(), base.size());
        assert_eq!(by_key(&l, &p), want, "rotation {r}");
        p.reverse();
        let l = BodyLayout::record(&p).unwrap();
        assert_eq!(by_key(&l, &p), want, "reversed rotation {r}");
    }
}

#[test]
fn fields_are_aligned_and_disjoint() {
    let fields = [
        spec("a", BOOL),
        spec("b", DEC),
        spec("c", DATE),
        spec("d", Slot::REF),
        spec("e", Slot::scalar(ScalarKind::Enum { cases: 1000 })),
        spec("f", INT),
        spec("g", BOOL),
    ];
    let l = BodyLayout::record(&fields).unwrap();
    let mut spans: Vec<(u32, u32)> = l
        .fields()
        .iter()
        .map(|f| {
            let s = f.slot.storage();
            assert_eq!(f.offset % s.align(), 0, "{f:?}");
            assert!(f.offset as usize >= HEADER_SIZE);
            (f.offset, f.offset + s.size())
        })
        .collect();
    spans.sort();
    for w in spans.windows(2) {
        assert!(w[0].1 <= w[1].0, "overlap {w:?}");
    }
    assert!(spans.last().unwrap().1 <= l.size());
    assert_eq!(l.size() % 8, 0);
    // The canonical order: 8-aligned by name, then 4, 2, 1.
    let order: Vec<&str> = l
        .placement()
        .iter()
        .map(|&i| fields[i as usize].key)
        .collect();
    assert_eq!(order, ["b", "d", "f", "c", "e", "a", "g"]);
    assert_eq!(l.refs(), &[l.field(3).unwrap().offset]);
}

#[test]
fn presence_bits_overflow_into_bitmap_words() {
    let names: Vec<String> = (0..70).map(|i| format!("f{i:02}")).collect();
    for (n, words, size) in [
        (32, 0, 16 + 32 * 8),
        (33, 1, 16 + 8 + 33 * 8),
        (70, 1, 16 + 8 + 70 * 8),
    ] {
        let fields: Vec<_> = names[..n].iter().map(|k| spec(k, INT_N)).collect();
        let l = BodyLayout::record(&fields).unwrap();
        assert_eq!(l.bit_count(), n as u32);
        assert_eq!(l.aux_bits(), (n as u32).min(AUX_BITS));
        assert_eq!(l.bitmap_words(), words, "{n} fields");
        assert_eq!(l.size() as usize, size, "{n} fields");
        let mut seen = std::collections::HashSet::new();
        for f in l.fields() {
            assert!(seen.insert(f.value_bit.unwrap()), "bits are distinct");
        }
    }
    // A closure keeps no presence bits in `aux`, which holds its function.
    let fields: Vec<_> = names[..2].iter().map(|k| spec(k, INT_N)).collect();
    let c = BodyLayout::closure(&fields).unwrap();
    assert_eq!(c.aux_bits(), 0);
    assert_eq!(c.bitmap_words(), 1);
    assert!(matches!(
        c.field(0).unwrap().value_bit,
        Some(BitLoc::Word { offset: 16, .. })
    ));
}

#[test]
fn optional_and_nullable_fields() {
    let fields = [
        spec("a", INT),                // f: int
        spec("b", INT_N),              // f: int?
        opt("c", INT),                 // f?: int
        opt("d", INT_N),               // f?: int?
        spec("e", Slot::REF),          // f: str
        spec("f", Slot::NULLABLE_REF), // f: str?
        opt("g", Slot::REF),           // f?: str
        opt("h", Slot::NULLABLE_REF),  // f?: str?
    ];
    let l = BodyLayout::record(&fields).unwrap();
    let bits = |i: usize| {
        let f = l.field(i).unwrap();
        (f.value_bit.is_some(), f.present_bit.is_some())
    };
    assert_eq!(bits(0), (false, false));
    assert_eq!(bits(1), (true, false), "a nullable scalar has a value bit");
    assert_eq!(bits(2), (true, false), "absent reads as no value");
    assert_eq!(bits(3), (true, true), "three states: absent, null, a value");
    assert_eq!(bits(4), (false, false));
    assert_eq!(bits(5), (false, false), "null is the null pointer");
    assert_eq!(bits(6), (false, false), "absent is the null pointer");
    assert_eq!(bits(7), (false, true), "null pointer plus a present bit");
    assert_eq!(l.bit_count(), 5);
    assert!(l.field(4).unwrap().is_required_ref());
    assert!(!l.field(5).unwrap().is_required_ref());
    assert!(!l.field(6).unwrap().is_required_ref());
}

#[test]
fn layout_errors() {
    let dup = [spec("a", INT), spec("a", BOOL)];
    assert!(matches!(
        BodyLayout::record(&dup),
        Err(LayoutError::DuplicateField { key }) if &*key == "a"
    ));
    assert_eq!(
        BodyLayout::record(&[]).unwrap().size() as usize,
        HEADER_SIZE
    );
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
fn too_many_fields() {
    let names: Vec<String> = (0..65_536).map(|i| format!("f{i}")).collect();
    let many: Vec<_> = names.iter().map(|k| spec(k, BOOL)).collect();
    assert!(matches!(
        BodyLayout::record(&many),
        Err(LayoutError::TooManyFields { count: 65_536 })
    ));
    assert!(BodyLayout::record(&many[..65_535]).is_ok());
}

#[test]
fn list_layouts() {
    let ints = ListLayout::new(INT);
    assert_eq!(LIST_CAP_OFFSET, 16);
    assert_eq!(LIST_ELEMS_OFFSET, 24);
    assert!(!ints.has_bitmap());
    assert_eq!(ints.elem_offset(2), 24 + 16);
    assert_eq!(ints.size(0), Some(24));
    assert_eq!(ints.size(4), Some(24 + 32));

    let bools = ListLayout::new(BOOL);
    assert_eq!(bools.elem_size(), 1, "elements take their storage width");
    assert_eq!(bools.size(3), Some(32), "rounded to 8");

    let decs = ListLayout::new(DEC_N);
    assert!(decs.has_bitmap());
    assert_eq!(decs.bitmap_offset(3), 72);
    assert_eq!(decs.size(3), Some(80));
    assert_eq!(decs.bit_of(3, 2), (72, 2));
    assert_eq!(decs.bit_of(70, 65), (24 + 70 * 16 + 8, 1));
    assert_eq!(decs.size(64), Some(24 + 64 * 16 + 8));
    assert_eq!(decs.size(65), Some(24 + 65 * 16 + 16));

    let strs = ListLayout::new(Slot::NULLABLE_REF);
    assert!(!strs.has_bitmap(), "null references need no bitmap");
    assert_eq!(strs.size(1usize << 40), None, "over the length limit");

    assert_eq!(BYTES_DATA_OFFSET, 16);
    assert_eq!(bytes_size(0), Some(16));
    assert_eq!(bytes_size(1), Some(24));
    assert_eq!(bytes_size(8), Some(24));
    assert_eq!(bytes_size(9), Some(32));
    assert_eq!(bytes_size(1 << 31), None);
}

/// What a §5.1 type looks like in this contract.
#[derive(Debug, PartialEq)]
enum Shape {
    Scalar(Storage),
    Bytes,
    List,
    Owner,
    NoValue,
}

/// One row per row of the table of §5.1, by rule id, built through the
/// descriptor builder.
fn table_5_1() -> Vec<(&'static str, &'static str, Shape, u32)> {
    let mut b = DescBuilder::new();
    let user = b.add(
        "User",
        Kind::Record {
            fields: Box::new([]),
            row_of: Some("users".into()),
        },
    );
    let id = b.add(
        "id<User>",
        Kind::Id {
            table: "users".into(),
            key: IdKey::Generated,
        },
    );
    let list = b.add(
        "[int]",
        Kind::List {
            elem: TyRef::of(DescId::INT),
        },
    );
    let map = b.add(
        "map<str, int>",
        Kind::Map {
            key: TyRef::of(DescId::STR),
            value: TyRef::of(DescId::INT),
        },
    );
    let stream = b.add(
        "stream<int>",
        Kind::Stream {
            item: TyRef::of(DescId::INT),
        },
    );
    let query = b.add(
        "query<User>",
        Kind::Query {
            row: TyRef::of(user),
        },
    );
    let void_fn = b.add(
        "() -> void",
        Kind::Function {
            params: Box::new([]),
            result: Ret::Void,
        },
    );
    let t = b.build().unwrap();
    let shape = |id: DescId| {
        let d = &t[id];
        let s = match d.body() {
            Body::Scalar => Shape::Scalar(d.storage()),
            Body::Bytes => Shape::Bytes,
            Body::List(_) => Shape::List,
            Body::Owner => Shape::Owner,
            b => panic!("unexpected body {b:?}"),
        };
        (s, d.slot(false).words())
    };
    let row = |rule, ty, id| {
        let (s, w) = shape(id);
        (rule, ty, s, w)
    };
    assert!(matches!(
        t[void_fn].kind(),
        Kind::Function {
            result: Ret::Void,
            ..
        }
    ));
    vec![
        row("R-5.1-T1-1", "bool", DescId::BOOL),
        row("R-5.1-T1-2", "int", DescId::INT),
        row("R-5.1-T1-3", "decimal", DescId::DECIMAL),
        row("R-5.1-T1-4", "float", DescId::FLOAT),
        row("R-5.1-T1-5", "str", DescId::STR),
        row("R-5.1-T1-6", "bytes", DescId::BYTES),
        row("R-5.1-T1-7", "time", DescId::TIME),
        row("R-5.1-T1-8", "date", DescId::DATE),
        row("R-5.1-T1-9", "duration", DescId::DURATION),
        row("R-5.1-T1-10", "id<T>", id),
        row("R-5.1-T1-11", "json", DescId::JSON),
        row("R-5.1-T1-12", "html", DescId::HTML),
        row("R-5.1-T1-13", "secret", DescId::SECRET),
        row("R-5.1-T1-14", "[T]", list),
        row("R-5.1-T1-15", "map<K, V>", map),
        row("R-5.1-T1-16", "stream<T>", stream),
        row("R-5.1-T1-17", "query<T>", query),
        (
            "R-5.1-T1-18",
            "void",
            Shape::NoValue,
            ResultShape::Void.words(),
        ),
    ]
}

#[test]
fn every_type_of_5_1_has_a_layout() {
    use Shape::*;
    let want = [
        Scalar(Storage::U8),
        Scalar(Storage::I64),
        Scalar(Storage::I128),
        Scalar(Storage::F64),
        Bytes,
        Bytes,
        Scalar(Storage::I64),
        Scalar(Storage::I32),
        Scalar(Storage::I64),
        Scalar(Storage::U128),
        Owner,
        Owner,
        Bytes,
        List,
        Owner,
        Owner,
        Owner,
        NoValue,
    ];
    let words = [1, 1, 2, 1, 1, 1, 1, 1, 1, 2, 1, 1, 1, 1, 1, 1, 1, 0];
    let rows = table_5_1();
    assert_eq!(rows.len(), 18);
    for (i, (rule, ty, shape, w)) in rows.into_iter().enumerate() {
        assert_eq!(shape, want[i], "{rule} {ty}");
        assert_eq!(w, words[i], "{rule} {ty}");
    }
}

/// The rows above, the table in the `layout` module's documentation, and
/// the rule ids of `spec/rules.json` name the same rows of §5.1.
#[test]
#[cfg_attr(miri, ignore = "reads files")]
fn the_5_1_table_matches_the_rule_ids() {
    let root = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let rules: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(format!("{root}/spec/rules.json")).unwrap())
            .unwrap();
    let in_spec: BTreeSet<String> = rules["rules"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["id"].as_str())
        .filter(|id| id.starts_with("R-5.1-T1-"))
        .map(str::to_owned)
        .collect();
    let in_test: BTreeSet<String> = table_5_1().iter().map(|r| r.0.to_owned()).collect();
    assert_eq!(in_spec, in_test);
    let docs =
        std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/src/layout/mod.rs")).unwrap();
    for (rule, ty, ..) in table_5_1() {
        let line = docs
            .lines()
            .find(|l| l.contains(&format!("| `{rule}` |")))
            .unwrap_or_else(|| panic!("{rule} is not in the layout table"));
        assert!(line.contains(&format!("| `{ty}` |")), "{rule}: {line}");
    }
}
