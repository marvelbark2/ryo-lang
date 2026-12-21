//! Invariants of type descriptors (T-RT-01): derived rules (§6.1, §6.3),
//! validation, recursion and determinism.

use ryo_rt::desc::{
    BUILTIN_COUNT, Body, CodecPlanId, Compare, DescBuilder, DescError, DescId, DescTable,
    Direction, ErrorMessage, FieldDecl, Format, IdKey, Kind, OpaqueClass, Release, Ret, Thing,
    TyRef,
};
use ryo_rt::layout::{Repr, ScalarKind, Storage};

fn record(fields: Vec<FieldDecl>) -> Kind {
    Kind::Record {
        fields: fields.into(),
        row_of: None,
    }
}

fn list(elem: DescId) -> Kind {
    Kind::List {
        elem: TyRef::of(elem),
    }
}

fn func() -> Kind {
    Kind::Function {
        params: Box::new([]),
        result: Ret::Void,
    }
}

#[test]
fn builtins_have_fixed_ids() {
    let t = DescBuilder::new().build().unwrap();
    assert_eq!(t.len(), BUILTIN_COUNT as usize);
    let names = [
        "bool", "int", "decimal", "float", "str", "bytes", "time", "date", "duration", "json",
        "html", "secret", "Error",
    ];
    for (i, d) in t.iter().enumerate() {
        assert_eq!(d.id(), DescId(i as u32));
        assert_eq!(d.name(), names[i]);
        assert!(d.codecs().is_empty());
    }
    assert_eq!(t[DescId::SECRET].name(), "secret");
    assert_eq!(t[DescId::DATE].scalar(), Some(ScalarKind::Date));
    assert_eq!(t[DescId::STR].repr(), Repr::Ref);
}

/// The table of §6.3, row by row: what equality each type uses, and
/// whether it is ordered.
#[test]
fn comparison_rules_of_6_3() {
    let mut b = DescBuilder::new();
    let id = b.add(
        "id<User>",
        Kind::Id {
            table: "users".into(),
            key: IdKey::Generated,
        },
    );
    let status = b.add(
        "Status",
        Kind::PlainEnum {
            cases: vec!["active".into(), "closed".into()].into(),
        },
    );
    let ints = b.add("[int]", list(DescId::INT));
    let jsons = b.add("[json]", list(DescId::JSON));
    let map = b.add(
        "map<str, int>",
        Kind::Map {
            key: TyRef::of(DescId::STR),
            value: TyRef::of(DescId::INT),
        },
    );
    let rec = b.add(
        "{ a: int }",
        record(vec![FieldDecl::new("a", TyRef::of(DescId::INT))]),
    );
    let f = b.add("() -> void", func());
    let password = b.add(
        "Password",
        Kind::Opaque {
            class: OpaqueClass::Data {
                encodable: false,
                constant_time: true,
            },
        },
    );
    let regex = b.add(
        "Regex",
        Kind::Opaque {
            class: OpaqueClass::Data {
                encodable: true,
                constant_time: false,
            },
        },
    );
    let t = b.build().unwrap();
    let rows = [
        (DescId::BOOL, Compare::Bool, true),
        (DescId::INT, Compare::Integer, true),
        (DescId::DECIMAL, Compare::Decimal, true),
        (DescId::FLOAT, Compare::Float, true),
        (DescId::STR, Compare::Bytes, true),
        (DescId::BYTES, Compare::Bytes, true),
        (DescId::TIME, Compare::Integer, true),
        (DescId::DATE, Compare::Integer, true),
        (DescId::DURATION, Compare::Integer, true),
        (DescId::JSON, Compare::Json, false),
        (DescId::HTML, Compare::Html, false),
        (DescId::SECRET, Compare::ConstantTime, false),
        (id, Compare::Uuid, true),
        (status, Compare::EnumIndex, true),
        (ints, Compare::List, true),
        (jsons, Compare::List, false),
        (map, Compare::Map, false),
        (rec, Compare::Fields, false),
        (f, Compare::None, false),
        (password, Compare::ConstantTime, false),
        (regex, Compare::Opaque, false),
    ];
    for (id, compare, ordered) in rows {
        let d = &t[id];
        assert_eq!(d.compare(), compare, "{}", d.name());
        assert_eq!(d.ordered(), ordered, "{}", d.name());
        assert_eq!(d.hashable(), compare != Compare::None, "{}", d.name());
    }
    assert!(!t[f].is_data());
}

#[test]
fn kinds_of_things_of_6_1() {
    let mut b = DescBuilder::new();
    let f = b.add("() -> void", func());
    let s = b.add(
        "stream<int>",
        Kind::Stream {
            item: TyRef::of(DescId::INT),
        },
    );
    let has_f = b.add(
        "{ f: () -> void }",
        record(vec![FieldDecl::new("f", TyRef::of(f))]),
    );
    let fs = b.add("[() -> void]", list(f));
    let ss = b.add("[stream<int>]", list(s));
    let both = b.add(
        "{ f, s }",
        record(vec![
            FieldDecl::new("f", TyRef::of(f)),
            FieldDecl::new("s", TyRef::of(s)),
        ]),
    );
    let map_f = b.add(
        "map<str, () -> void>",
        Kind::Map {
            key: TyRef::of(DescId::STR),
            value: TyRef::of(f),
        },
    );
    let socket = b.add(
        "Socket",
        Kind::Opaque {
            class: OpaqueClass::Handle,
        },
    );
    let t = b.build().unwrap();
    assert_eq!(t[f].thing(), Thing::Function);
    assert_eq!(t[s].thing(), Thing::Handle);
    assert_eq!(t[has_f].thing(), Thing::Function);
    assert_eq!(t[fs].thing(), Thing::Function);
    assert_eq!(t[ss].thing(), Thing::Handle);
    assert_eq!(t[both].thing(), Thing::Handle);
    assert_eq!(t[map_f].thing(), Thing::Function);
    assert_eq!(t[socket].thing(), Thing::Handle);
    for id in [f, s, has_f, fs, ss, both, map_f, socket] {
        assert_eq!(t[id].compare(), Compare::None, "{}", t[id].name());
        assert!(!t[id].encodable());
    }
}

#[test]
fn encodable_data_of_6_1_3() {
    let mut b = DescBuilder::new();
    let with_secret = b.add(
        "Signup",
        record(vec![
            FieldDecl::new("email", TyRef::of(DescId::STR)),
            FieldDecl::new("password", TyRef::of(DescId::SECRET)),
        ]),
    );
    let row = b.add(
        "User",
        Kind::Record {
            fields: vec![FieldDecl::new("name", TyRef::of(DescId::STR))].into(),
            row_of: Some("users".into()),
        },
    );
    let rows = b.add("[User]", list(row));
    let nested = b.add(
        "{ s: Signup }",
        record(vec![FieldDecl::new("s", TyRef::of(with_secret))]),
    );
    let plain = b.add(
        "{ a: int }",
        record(vec![FieldDecl::new("a", TyRef::of(DescId::INT))]),
    );
    let t = b.build().unwrap();
    assert!(!t[DescId::SECRET].encodable());
    assert!(t[DescId::SECRET].is_data());
    for id in [with_secret, row, rows, nested] {
        assert!(t[id].is_data(), "{}", t[id].name());
        assert!(!t[id].encodable(), "{}", t[id].name());
    }
    assert!(t[plain].encodable());
    assert!(t[DescId::JSON].encodable());
}

#[test]
fn recursive_types() {
    let mut b = DescBuilder::new();
    let tree = b.reserve("Tree");
    let kids = b.add("[Tree]", list(tree));
    b.define(
        tree,
        record(vec![
            FieldDecl::new("label", TyRef::of(DescId::STR)),
            FieldDecl::new("kids", TyRef::of(kids)),
            FieldDecl::new("parent", TyRef::nullable(tree)),
        ]),
    )
    .unwrap();
    // A list of itself: ordered by the greatest fixpoint.
    let nest = b.reserve("Nest");
    b.define(nest, list(nest)).unwrap();
    let t = b.build().unwrap();
    assert!(t[tree].is_data());
    assert!(t[tree].encodable());
    assert!(!t[tree].ordered());
    assert!(!t[kids].ordered(), "a list of records is not ordered");
    assert!(t[nest].ordered());
    let l = t[tree].fields_layout().unwrap();
    assert_eq!(l.size(), 40);
    assert_eq!(t[tree].release(), &Release::Fields(vec![16, 24, 32].into()));
    assert_eq!(t[kids].release(), &Release::Elements);
}

#[test]
fn declared_and_generated_keys() {
    let mut b = DescBuilder::new();
    let gen_id = b.add(
        "id<A>",
        Kind::Id {
            table: "a".into(),
            key: IdKey::Generated,
        },
    );
    let int_id = b.add(
        "id<B>",
        Kind::Id {
            table: "b".into(),
            key: IdKey::Declared(DescId::INT),
        },
    );
    let str_id = b.add(
        "id<C>",
        Kind::Id {
            table: "c".into(),
            key: IdKey::Declared(DescId::STR),
        },
    );
    let t = b.build().unwrap();
    assert_eq!(t[gen_id].storage(), Storage::U128);
    assert_eq!(t[gen_id].slot(false).words(), 2);
    assert_eq!(t[int_id].scalar(), Some(ScalarKind::Int));
    assert_eq!(t[int_id].compare(), Compare::Integer);
    assert_eq!(t[str_id].repr(), Repr::Ref);
    assert_eq!(t[str_id].compare(), Compare::Bytes);
    assert!(
        matches!(t[str_id].body(), Body::Abstract),
        "the object is a `str`"
    );
    assert!(t[str_id].ordered());

    let mut b = DescBuilder::new();
    let r = b.add("R", record(vec![]));
    let bad = b.add(
        "id<R>",
        Kind::Id {
            table: "r".into(),
            key: IdKey::Declared(r),
        },
    );
    assert_eq!(b.build().unwrap_err(), DescError::BadIdKey { id: bad });

    // `R-17.2-T2-1`: a declared key is an `int` or a `str` (or a
    // refinement of one, which has its base's descriptor).
    for key in [DescId::BOOL, DescId::DECIMAL, DescId::DATE, DescId::TIME] {
        let mut b = DescBuilder::new();
        let bad = b.add(
            "id<K>",
            Kind::Id {
                table: "k".into(),
                key: IdKey::Declared(key),
            },
        );
        assert_eq!(
            b.build().unwrap_err(),
            DescError::BadIdKey { id: bad },
            "{key}"
        );
    }
    let mut b = DescBuilder::new();
    let role = b.add(
        "Role",
        Kind::PlainEnum {
            cases: vec!["a".into()].into(),
        },
    );
    let bad = b.add(
        "id<K>",
        Kind::Id {
            table: "k".into(),
            key: IdKey::Declared(role),
        },
    );
    assert_eq!(b.build().unwrap_err(), DescError::BadIdKey { id: bad });
}

#[test]
fn map_keys_must_be_ordered_data() {
    for (key, ok) in [
        (DescId::STR, true),
        (DescId::INT, true),
        (DescId::JSON, false),
        (DescId::SECRET, false),
        (DescId::FLOAT, true),
    ] {
        let mut b = DescBuilder::new();
        let m = b.add(
            "map",
            Kind::Map {
                key: TyRef::of(key),
                value: TyRef::of(DescId::INT),
            },
        );
        match b.build() {
            Ok(_) => assert!(ok, "key {key}"),
            Err(e) => {
                assert!(!ok, "key {key}: {e}");
                assert_eq!(e, DescError::MapKeyNotOrdered { id: m });
            }
        }
    }
    let mut b = DescBuilder::new();
    let ints = b.add("[int]", list(DescId::INT));
    b.add(
        "map<[int], int>",
        Kind::Map {
            key: TyRef::of(ints),
            value: TyRef::of(DescId::INT),
        },
    );
    assert!(b.build().is_ok(), "a list of ordered elements is ordered");
}

fn shape_enum(b: &mut DescBuilder) -> (DescId, DescId, DescId) {
    let shape = b.reserve("Shape");
    let circle = b.add(
        "Shape.Circle",
        Kind::Case {
            parent: shape,
            index: 0,
            fields: vec![FieldDecl::new("r", TyRef::of(DescId::FLOAT))].into(),
        },
    );
    let point = b.add(
        "Shape.Point",
        Kind::Case {
            parent: shape,
            index: 1,
            fields: Box::new([]),
        },
    );
    (shape, circle, point)
}

#[test]
fn enums_and_cases_agree() {
    let mut b = DescBuilder::new();
    let (shape, circle, point) = shape_enum(&mut b);
    b.define(
        shape,
        Kind::Enum {
            cases: vec![circle, point].into(),
        },
    )
    .unwrap();
    let t = b.build().unwrap();
    assert!(matches!(t[shape].body(), Body::Abstract));
    assert_eq!(t[shape].compare(), Compare::Cases);
    assert_eq!(t[circle].compare(), Compare::Fields);
    assert_eq!(t[point].fields_layout().unwrap().size(), 16);
    assert_eq!(t[point].release(), &Release::Leaf);

    let mut b = DescBuilder::new();
    let (shape, circle, point) = shape_enum(&mut b);
    b.define(
        shape,
        Kind::Enum {
            cases: vec![point, circle].into(),
        },
    )
    .unwrap();
    assert_eq!(b.build().unwrap_err(), DescError::BadCase { id: shape });

    let mut b = DescBuilder::new();
    let (shape, circle, _) = shape_enum(&mut b);
    b.define(
        shape,
        Kind::Enum {
            cases: vec![circle, DescId::INT].into(),
        },
    )
    .unwrap();
    assert_eq!(b.build().unwrap_err(), DescError::BadCase { id: shape });

    let mut b = DescBuilder::new();
    let (shape, _, _) = shape_enum(&mut b);
    b.define(
        shape,
        Kind::Case {
            parent: DescId::INT,
            index: 0,
            fields: Box::new([]),
        },
    )
    .unwrap();
    assert!(matches!(b.build(), Err(DescError::BadCase { .. })));

    let mut b = DescBuilder::new();
    let e = b.reserve("E");
    let c = b.add(
        "E.A",
        Kind::Case {
            parent: e,
            index: 0,
            fields: vec![FieldDecl::new("type", TyRef::of(DescId::STR))].into(),
        },
    );
    b.define(
        e,
        Kind::Enum {
            cases: vec![c].into(),
        },
    )
    .unwrap();
    assert!(matches!(
        b.build(),
        Err(DescError::ReservedField { id, field }) if id == c && &*field == "type"
    ));
}

#[test]
fn plain_enums() {
    let mut b = DescBuilder::new();
    let e = b.add(
        "Dup",
        Kind::PlainEnum {
            cases: vec!["a".into(), "b".into(), "a".into()].into(),
        },
    );
    assert!(matches!(
        b.build(),
        Err(DescError::DuplicateName { id, name }) if id == e && &*name == "a"
    ));
}

#[test]
#[cfg_attr(miri, ignore = "slow under Miri")]
fn plain_enum_case_limit() {
    let cases = |n: usize| -> Box<[Box<str>]> { (0..n).map(|i| format!("c{i}").into()).collect() };
    let mut b = DescBuilder::new();
    let big = b.add(
        "Big",
        Kind::PlainEnum {
            cases: cases(65_536),
        },
    );
    let t = b.build().unwrap();
    assert_eq!(t[big].storage(), Storage::U16);
    let mut b = DescBuilder::new();
    let e = b.add(
        "Bigger",
        Kind::PlainEnum {
            cases: cases(65_537),
        },
    );
    assert_eq!(
        b.build().unwrap_err(),
        DescError::TooManyCases {
            id: e,
            count: 65_537
        }
    );
}

fn error_kind(status: u16, fields: Vec<FieldDecl>) -> Kind {
    Kind::Error {
        status,
        fields: fields.into(),
        default_message: "not found".into(),
    }
}

#[test]
fn errors_of_5_7() {
    let mut b = DescBuilder::new();
    let nf = b.add(
        "NotFound",
        error_kind(404, vec![FieldDecl::new("what", TyRef::of(DescId::STR))]),
    );
    let custom = b.add(
        "Invalid",
        error_kind(
            422,
            vec![
                FieldDecl::new("field", TyRef::of(DescId::STR)),
                FieldDecl::new("message", TyRef::of(DescId::STR)),
            ],
        ),
    );
    let t = b.build().unwrap();
    let info = t[nf].error().unwrap();
    assert_eq!((info.name, info.status), ("NotFound", 404));
    assert_eq!(info.message, ErrorMessage::Text("not found"));
    let info = t[custom].error().unwrap();
    assert_eq!(info.message, ErrorMessage::Field(1));
    assert_eq!(t[custom].field_index("message"), Some(1));
    assert!(t[DescId::INT].error().is_none());

    for (status, fields, want) in [
        (99, vec![], "BadStatus"),
        (399, vec![], "BadStatus"),
        (600, vec![], "BadStatus"),
        (
            400,
            vec![FieldDecl::new("status", TyRef::of(DescId::INT))],
            "ReservedField",
        ),
        (
            400,
            vec![FieldDecl::new("name", TyRef::of(DescId::STR))],
            "ReservedField",
        ),
        (
            400,
            vec![FieldDecl::new("detail", TyRef::of(DescId::STR))],
            "ReservedField",
        ),
        (
            400,
            vec![FieldDecl::new("message", TyRef::of(DescId::INT))],
            "BadMessageField",
        ),
        (
            400,
            vec![FieldDecl::new("message", TyRef::nullable(DescId::STR))],
            "BadMessageField",
        ),
        (
            400,
            vec![FieldDecl::optional("message", TyRef::of(DescId::STR))],
            "BadMessageField",
        ),
    ] {
        let mut b = DescBuilder::new();
        b.add("E", error_kind(status, fields));
        let e = b.build().unwrap_err();
        assert!(format!("{e:?}").starts_with(want), "{e:?}");
    }
    // `R-3.3-3`: a status from 400 to 599, both ends included.
    for status in [400, 599] {
        let mut b = DescBuilder::new();
        b.add("E", error_kind(status, vec![]));
        assert!(b.build().is_ok(), "{status}");
    }
}

/// One type may have several descriptors: an error's `message` may name
/// any `str` descriptor, not only the built-in one, and is still refused
/// when nullable, optional, or of another kind.
#[test]
fn an_error_message_may_name_any_str_descriptor() {
    let mut b = DescBuilder::new();
    let str2 = b.add("str (a second descriptor)", Kind::Str);
    let e = b.add(
        "Invalid",
        error_kind(422, vec![FieldDecl::new("message", TyRef::of(str2))]),
    );
    let t = b.build().unwrap();
    assert!(t.same_type(str2, DescId::STR));
    assert_eq!(t[e].error().unwrap().message, ErrorMessage::Field(0));

    for why in ["nullable", "optional"] {
        let mut b = DescBuilder::new();
        let str2 = b.add("str (a second descriptor)", Kind::Str);
        let field = match why {
            "nullable" => FieldDecl::new("message", TyRef::nullable(str2)),
            _ => FieldDecl::optional("message", TyRef::of(str2)),
        };
        let e = b.add("E", error_kind(400, vec![field]));
        assert_eq!(
            b.build().unwrap_err(),
            DescError::BadMessageField { id: e },
            "{why}"
        );
    }
    let mut b = DescBuilder::new();
    let bytes2 = b.add("bytes (a second descriptor)", Kind::Bytes);
    let e = b.add(
        "E",
        error_kind(400, vec![FieldDecl::new("message", TyRef::of(bytes2))]),
    );
    assert_eq!(b.build().unwrap_err(), DescError::BadMessageField { id: e });
}

#[test]
fn closures_name_a_function_type() {
    let mut b = DescBuilder::new();
    let f = b.add(
        "(int) -> int",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT)].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let env = b.add(
        "env",
        Kind::Closure {
            function: f,
            captures: vec![
                FieldDecl::new("n", TyRef::of(DescId::INT)),
                FieldDecl::new("s", TyRef::nullable(DescId::STR)),
            ]
            .into(),
        },
    );
    let t = b.build().unwrap();
    assert_eq!(t[env].thing(), Thing::Function);
    assert_eq!(t[env].fields_layout().unwrap().size(), 32);
    assert_eq!(t[f].body(), &Body::Abstract);

    let mut b = DescBuilder::new();
    let env = b.add(
        "env",
        Kind::Closure {
            function: DescId::INT,
            captures: Box::new([]),
        },
    );
    assert_eq!(b.build().unwrap_err(), DescError::NotAFunction { id: env });
}

#[test]
fn codec_slots_of_6_1() {
    let plan = CodecPlanId(3);
    let mut b = DescBuilder::new();
    let rec = b.add(
        "R",
        record(vec![FieldDecl::new("a", TyRef::of(DescId::INT))]),
    );
    b.set_codec(rec, Format::Json, Direction::Encode, plan)
        .unwrap();
    b.set_codec(rec, Format::Json, Direction::Decode, CodecPlanId(4))
        .unwrap();
    b.set_codec(DescId::SECRET, Format::Text, Direction::Decode, plan)
        .unwrap();
    b.set_codec(DescId::SECRET, Format::Column, Direction::Encode, plan)
        .unwrap();
    let t = b.build().unwrap();
    assert_eq!(
        t[rec].codecs().get(Format::Json, Direction::Encode),
        Some(plan)
    );
    assert_eq!(
        t[rec].codecs().get(Format::Json, Direction::Decode),
        Some(CodecPlanId(4))
    );
    assert_eq!(t[rec].codecs().get(Format::Text, Direction::Encode), None);
    assert_eq!(t[rec].codecs().iter().count(), 2);
    assert_eq!(
        t[DescId::INT].codecs().iter().count(),
        0,
        "slots start empty"
    );

    let mut b = DescBuilder::new();
    b.set_codec(DescId::SECRET, Format::Json, Direction::Encode, plan)
        .unwrap();
    assert_eq!(
        b.build().unwrap_err(),
        DescError::CodecNotAllowed {
            id: DescId::SECRET,
            format: Format::Json,
            direction: Direction::Encode
        }
    );

    let mut b = DescBuilder::new();
    let f = b.add("() -> void", func());
    b.set_codec(f, Format::Json, Direction::Decode, plan)
        .unwrap();
    assert!(matches!(b.build(), Err(DescError::CodecNotAllowed { id, .. }) if id == f));
    assert_eq!(
        DescBuilder::new().set_codec(DescId(99), Format::Json, Direction::Decode, plan),
        Err(DescError::Unknown { id: DescId(99) })
    );
}

#[test]
fn builder_errors() {
    let mut b = DescBuilder::new();
    let r = b.reserve("R");
    assert_eq!(
        b.clone().build().unwrap_err(),
        DescError::Undefined { id: r }
    );
    b.define(r, record(vec![])).unwrap();
    assert_eq!(
        b.define(r, record(vec![])),
        Err(DescError::AlreadyDefined { id: r })
    );
    assert_eq!(
        b.define(DescId(500), func()),
        Err(DescError::Unknown { id: DescId(500) })
    );
    let l = b.add("[?]", list(DescId(77)));
    assert_eq!(
        b.build().unwrap_err(),
        DescError::UnknownRef {
            from: l,
            to: DescId(77)
        }
    );
    let mut b = DescBuilder::new();
    let r = b.add(
        "R",
        record(vec![
            FieldDecl::new("a", TyRef::of(DescId::INT)),
            FieldDecl::new("a", TyRef::of(DescId::STR)),
        ]),
    );
    let e = b.build().unwrap_err();
    assert!(matches!(e, DescError::Layout { id, .. } if id == r));
    assert!(e.to_string().contains("`a`"), "{e}");
}

fn sample() -> DescTable {
    let mut b = DescBuilder::new();
    let tree = b.reserve("Tree");
    let kids = b.add("[Tree]", list(tree));
    b.define(
        tree,
        record(vec![
            FieldDecl::new("label", TyRef::of(DescId::STR)),
            FieldDecl::new("kids", TyRef::of(kids)),
            FieldDecl::optional("weight", TyRef::nullable(DescId::DECIMAL)),
            FieldDecl::new("seen", TyRef::of(DescId::DATE)),
        ]),
    )
    .unwrap();
    b.build().unwrap()
}

#[test]
fn building_is_deterministic() {
    assert_eq!(sample(), sample());
    assert_eq!(format!("{:?}", sample()), format!("{:?}", sample()));
}

#[test]
fn the_table_is_shared_by_workers() {
    fn shared<T: Send + Sync>() {}
    shared::<DescTable>();
    let t = sample();
    assert!(t.contains(&t[DescId::INT]));
    let other = sample();
    assert!(!t.contains(&other[DescId::INT]), "by address, not by value");
}

#[test]
fn static_types_accept_objects() {
    let mut b = DescBuilder::new();
    let shape = b.reserve("Shape");
    let circle = b.add(
        "Shape.Circle",
        Kind::Case {
            parent: shape,
            index: 0,
            fields: Box::new([]),
        },
    );
    b.define(
        shape,
        Kind::Enum {
            cases: vec![circle].into(),
        },
    )
    .unwrap();
    let f = b.add(
        "(int) -> int",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT)].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let f2 = b.add(
        "(int) -> int again",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT)].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let env = b.add(
        "env",
        Kind::Closure {
            function: f2,
            captures: Box::new([]),
        },
    );
    let ab = b.add(
        "{ a, b }",
        record(vec![
            FieldDecl::new("a", TyRef::of(DescId::INT)),
            FieldDecl::new("b", TyRef::of(DescId::STR)),
        ]),
    );
    let ba = b.add(
        "{ b, a }",
        record(vec![
            FieldDecl::new("b", TyRef::of(DescId::STR)),
            FieldDecl::new("a", TyRef::of(DescId::INT)),
        ]),
    );
    let ac = b.add(
        "{ a, c }",
        record(vec![
            FieldDecl::new("a", TyRef::of(DescId::INT)),
            FieldDecl::new("c", TyRef::of(DescId::STR)),
        ]),
    );
    let code = b.add(
        "id<Country>",
        Kind::Id {
            table: "countries".into(),
            key: IdKey::Declared(DescId::STR),
        },
    );
    let ints = b.add("[int]", list(DescId::INT));
    let ints2 = b.add("[int] again", list(DescId::INT));
    let e1 = b.add(
        "E1",
        Kind::Error {
            status: 400,
            fields: Box::new([]),
            default_message: "e".into(),
        },
    );
    let e2 = b.add(
        "E2",
        Kind::Error {
            status: 400,
            fields: Box::new([]),
            default_message: "e".into(),
        },
    );
    let t = b.build().unwrap();
    let ok = |declared, obj: DescId| t.accepts(declared, &t[obj]);
    assert!(ok(DescId::STR, DescId::STR));
    assert!(ok(shape, circle), "a case of the declared enum");
    assert!(ok(circle, circle));
    assert!(!ok(circle, shape) && !ok(env, f), "never the reverse");
    assert!(ok(f2, env));
    assert!(ok(f, env), "a closure of an identical function type");
    assert!(ok(ab, ba), "one structural record type, two orders");
    assert!(!ok(ab, ac), "other field names");
    assert!(
        ok(code, DescId::STR),
        "a declared key holds the key's object"
    );
    assert!(!ok(code, DescId::BYTES));
    assert!(ok(ints, ints2), "two descriptors of one list type");
    assert!(!ok(ints, DescId::STR));
    assert!(!ok(e1, e2), "errors are nominal");
    assert!(!ok(DescId::STR, DescId::SECRET));
    assert!(!ok(DescId(999), DescId::STR));
    let other = DescBuilder::new().build().unwrap();
    assert!(
        !t.accepts(DescId::STR, &other[DescId::STR]),
        "a descriptor of another table"
    );
}
