//! Black-box tests of the type descriptors of the T-RT-01 contract,
//! written by the case writer from the specification and the plan.
//!
//! Sources: plan ch. 4.5 (each runtime type has a descriptor, held as
//! data in the image, that gives its layout, its §6.3 comparison, order
//! and hash, its release, and its §24 codec slots); §5.3 to §5.7, §6.1,
//! §6.3 and §17.4 of the specification.
//!
//! The central check, `descriptors_agree_with_layouts`, recomputes every
//! descriptor's layout from its kind through the public layout API and
//! compares: a table cannot describe a type one way and lay it out another.

use std::hint::black_box;
use std::ptr;

use ryo_rt::desc::{
    BUILTIN_COUNT, Body, CodecPlanId, Compare, DescBuilder, DescError, DescId, DescTable,
    Direction, ErrorInfo, ErrorMessage, FieldDecl, Format, IdKey, Kind, OpaqueClass, Release, Ret,
    Thing, TyRef,
};
use ryo_rt::layout::{BodyLayout, FieldSpec, HEADER_SIZE, MAX_ENUM_CASES, Repr, ScalarKind, Slot};

// ------------------------------------------------------------- a table of every kind

fn record(fields: Vec<FieldDecl>) -> Kind {
    Kind::Record {
        fields: fields.into(),
        row_of: None,
    }
}

fn list(elem: TyRef) -> Kind {
    Kind::List { elem }
}

fn names(n: &[&str]) -> Box<[Box<str>]> {
    n.iter().map(|s| Box::<str>::from(*s)).collect()
}

/// The ids of [`rich`]'s table.
#[allow(dead_code)] // every id is used by some test, not every test uses every id
struct Ids {
    id_gen: DescId,
    id_str: DescId,
    id_int: DescId,
    role: DescId,
    big: DescId,
    ints: DescId,
    ints_n: DescId,
    decs_n: DescId,
    bools: DescId,
    strs: DescId,
    strs_n: DescId,
    intss: DescId,
    roles: DescId,
    address: DescId,
    addresses: DescId,
    customer: DescId,
    post: DescId,
    posts: DescId,
    not_found: DescId,
    conflict: DescId,
    shape: DescId,
    circle: DescId,
    square: DescId,
    dot: DescId,
    token_enum: DescId,
    token_case: DescId,
    func: DescId,
    func_void: DescId,
    func_never: DescId,
    env: DescId,
    query: DescId,
    stream: DescId,
    streams: DescId,
    map: DescId,
    map_fn: DescId,
    map_pw: DescId,
    funcs: DescId,
    password: DescId,
    path: DescId,
    socket: DescId,
    tree: DescId,
    trees: DescId,
    with_secret: DescId,
    with_fn: DescId,
    with_stream: DescId,
}

/// A table with every kind of descriptor: every type of §5.1, nullable and
/// optional uses, records with nested records, rows, errors, enums with
/// and without payloads, function types and closures, opaque standard
/// types and a recursive type.
fn rich() -> (DescTable, Ids) {
    let mut b = DescBuilder::new();
    let id_gen = b.add(
        "id<Post>",
        Kind::Id {
            table: "Post".into(),
            key: IdKey::Generated,
        },
    );
    let id_str = b.add(
        "id<Country>",
        Kind::Id {
            table: "Country".into(),
            key: IdKey::Declared(DescId::STR),
        },
    );
    let id_int = b.add(
        "id<Legacy>",
        Kind::Id {
            table: "Legacy".into(),
            key: IdKey::Declared(DescId::INT),
        },
    );
    let role = b.add(
        "Role",
        Kind::PlainEnum {
            cases: names(&["viewer", "engineer", "admin"]),
        },
    );
    let big = b.add(
        "Big",
        Kind::PlainEnum {
            cases: (0..300).map(|i| format!("c{i}").into()).collect(),
        },
    );
    let ints = b.add("[int]", list(TyRef::of(DescId::INT)));
    let ints_n = b.add("[int?]", list(TyRef::nullable(DescId::INT)));
    let decs_n = b.add("[decimal?]", list(TyRef::nullable(DescId::DECIMAL)));
    let bools = b.add("[bool]", list(TyRef::of(DescId::BOOL)));
    let strs = b.add("[str]", list(TyRef::of(DescId::STR)));
    let strs_n = b.add("[str?]", list(TyRef::nullable(DescId::STR)));
    let intss = b.add("[[int]]", list(TyRef::of(ints)));
    let roles = b.add("[Role]", list(TyRef::of(role)));
    let address = b.add(
        "Address",
        record(vec![
            FieldDecl::new("city", TyRef::of(DescId::STR)),
            FieldDecl::new("zip", TyRef::nullable(DescId::INT)),
        ]),
    );
    let addresses = b.add("[Address]", list(TyRef::of(address)));
    let customer = b.add(
        "Customer",
        record(vec![
            FieldDecl::new("name", TyRef::of(DescId::STR)),
            FieldDecl::new("vip", TyRef::of(DescId::BOOL)),
            FieldDecl::new("since", TyRef::of(DescId::DATE)),
            FieldDecl::new("address", TyRef::of(address)),
            FieldDecl::new("credit", TyRef::nullable(DescId::DECIMAL)),
            FieldDecl::optional("nick", TyRef::of(DescId::STR)),
            FieldDecl::optional("note", TyRef::nullable(DescId::STR)),
            FieldDecl::optional("score", TyRef::nullable(DescId::FLOAT)),
            FieldDecl::new("tags", TyRef::of(strs)),
            FieldDecl::new("role", TyRef::of(role)),
            FieldDecl::new("key", TyRef::of(id_gen)),
            FieldDecl::new("seen", TyRef::nullable(DescId::TIME)),
            FieldDecl::new("ttl", TyRef::of(DescId::DURATION)),
        ]),
    );
    let post = b.add(
        "Post",
        Kind::Record {
            fields: vec![
                FieldDecl::new("id", TyRef::of(id_gen)),
                FieldDecl::new("title", TyRef::of(DescId::STR)),
                FieldDecl::new("views", TyRef::of(DescId::INT)),
            ]
            .into(),
            row_of: Some("Post".into()),
        },
    );
    let posts = b.add("[Post]", list(TyRef::of(post)));
    let not_found = b.add(
        "NotFound",
        Kind::Error {
            status: 404,
            fields: vec![FieldDecl::new("what", TyRef::of(DescId::STR))].into(),
            default_message: "not found".into(),
        },
    );
    let conflict = b.add(
        "Conflict",
        Kind::Error {
            status: 409,
            fields: vec![
                FieldDecl::new("field", TyRef::nullable(DescId::STR)),
                FieldDecl::new("message", TyRef::of(DescId::STR)),
            ]
            .into(),
            default_message: "conflict".into(),
        },
    );
    let shape = b.reserve("Shape");
    let circle = b.add(
        "Shape.circle",
        Kind::Case {
            parent: shape,
            index: 0,
            fields: vec![FieldDecl::new("radius", TyRef::of(DescId::FLOAT))].into(),
        },
    );
    let square = b.add(
        "Shape.square",
        Kind::Case {
            parent: shape,
            index: 1,
            fields: vec![
                FieldDecl::new("side", TyRef::of(DescId::DECIMAL)),
                FieldDecl::optional("label", TyRef::of(DescId::STR)),
            ]
            .into(),
        },
    );
    let dot = b.add(
        "Shape.dot",
        Kind::Case {
            parent: shape,
            index: 2,
            fields: Box::new([]),
        },
    );
    b.define(
        shape,
        Kind::Enum {
            cases: vec![circle, square, dot].into(),
        },
    )
    .unwrap();
    let token_enum = b.reserve("Auth");
    let token_case = b.add(
        "Auth.token",
        Kind::Case {
            parent: token_enum,
            index: 0,
            fields: vec![FieldDecl::new("value", TyRef::of(DescId::SECRET))].into(),
        },
    );
    b.define(
        token_enum,
        Kind::Enum {
            cases: vec![token_case].into(),
        },
    )
    .unwrap();
    let func = b.add(
        "(int) -> int",
        Kind::Function {
            params: vec![TyRef::of(DescId::INT)].into(),
            result: Ret::Value(TyRef::of(DescId::INT)),
        },
    );
    let func_void = b.add(
        "(str, decimal?) -> void",
        Kind::Function {
            params: vec![TyRef::of(DescId::STR), TyRef::nullable(DescId::DECIMAL)].into(),
            result: Ret::Void,
        },
    );
    let func_never = b.add(
        "() -> never",
        Kind::Function {
            params: Box::new([]),
            result: Ret::Never,
        },
    );
    let env = b.add(
        "env of quote",
        Kind::Closure {
            function: func,
            captures: vec![
                FieldDecl::new("customer", TyRef::of(customer)),
                FieldDecl::new("prices", TyRef::of(decs_n)),
                FieldDecl::new("k", TyRef::nullable(DescId::INT)),
                FieldDecl::new("flag", TyRef::of(DescId::BOOL)),
            ]
            .into(),
        },
    );
    let query = b.add(
        "query<Post>",
        Kind::Query {
            row: TyRef::of(post),
        },
    );
    let stream = b.add(
        "stream<str>",
        Kind::Stream {
            item: TyRef::of(DescId::STR),
        },
    );
    let streams = b.add("[stream<str>]", list(TyRef::of(stream)));
    let map = b.add(
        "map<str, [int]>",
        Kind::Map {
            key: TyRef::of(DescId::STR),
            value: TyRef::of(ints),
        },
    );
    let map_fn = b.add(
        "map<int, (int) -> int>",
        Kind::Map {
            key: TyRef::of(DescId::INT),
            value: TyRef::of(func),
        },
    );
    let funcs = b.add("[(int) -> int]", list(TyRef::of(func)));
    let password = b.add(
        "Password",
        Kind::Opaque {
            class: OpaqueClass::Data {
                encodable: false,
                constant_time: true,
            },
        },
    );
    let map_pw = b.add(
        "map<str, Password>",
        Kind::Map {
            key: TyRef::of(DescId::STR),
            value: TyRef::of(password),
        },
    );
    let path = b.add(
        "Path",
        Kind::Opaque {
            class: OpaqueClass::Data {
                encodable: true,
                constant_time: false,
            },
        },
    );
    let socket = b.add(
        "Socket<str, str>",
        Kind::Opaque {
            class: OpaqueClass::Handle,
        },
    );
    let tree = b.reserve("Tree");
    let trees = b.add("[Tree]", list(TyRef::of(tree)));
    b.define(
        tree,
        record(vec![
            FieldDecl::new("label", TyRef::of(DescId::STR)),
            FieldDecl::new("kids", TyRef::of(trees)),
        ]),
    )
    .unwrap();
    let with_secret = b.add(
        "Login",
        record(vec![
            FieldDecl::new("user", TyRef::of(DescId::STR)),
            FieldDecl::new("token", TyRef::of(DescId::SECRET)),
        ]),
    );
    let with_fn = b.add(
        "Handler",
        record(vec![FieldDecl::new("run", TyRef::nullable(func))]),
    );
    let with_stream = b.add(
        "Feed",
        record(vec![FieldDecl::optional("items", TyRef::of(stream))]),
    );
    let t = b.build().expect("the rich table builds");
    let ids = Ids {
        id_gen,
        id_str,
        id_int,
        role,
        big,
        ints,
        ints_n,
        decs_n,
        bools,
        strs,
        strs_n,
        intss,
        roles,
        address,
        addresses,
        customer,
        post,
        posts,
        not_found,
        conflict,
        shape,
        circle,
        square,
        dot,
        token_enum,
        token_case,
        func,
        func_void,
        func_never,
        env,
        query,
        stream,
        streams,
        map,
        map_fn,
        map_pw,
        funcs,
        password,
        path,
        socket,
        tree,
        trees,
        with_secret,
        with_fn,
        with_stream,
    };
    (t, ids)
}

/// The representation plan ch. 4.5 gives a kind, computed here from the
/// kind alone (a declared key has its key's representation, §17.4(3)).
fn expected_repr(t: &DescTable, k: &Kind) -> Repr {
    match k {
        Kind::Bool => Repr::Scalar(ScalarKind::Bool),
        Kind::Int => Repr::Scalar(ScalarKind::Int),
        Kind::Decimal => Repr::Scalar(ScalarKind::Decimal),
        Kind::Float => Repr::Scalar(ScalarKind::Float),
        Kind::Time => Repr::Scalar(ScalarKind::Time),
        Kind::Date => Repr::Scalar(ScalarKind::Date),
        Kind::Duration => Repr::Scalar(ScalarKind::Duration),
        Kind::PlainEnum { cases } => Repr::Scalar(ScalarKind::Enum {
            cases: cases.len() as u32,
        }),
        Kind::Id {
            key: IdKey::Generated,
            ..
        } => Repr::Scalar(ScalarKind::Uuid),
        Kind::Id {
            key: IdKey::Declared(key),
            ..
        } => expected_repr(t, t[*key].kind()),
        _ => Repr::Ref,
    }
}

fn specs<'a>(t: &DescTable, fields: &'a [FieldDecl]) -> Vec<FieldSpec<'a>> {
    fields
        .iter()
        .map(|f| FieldSpec {
            key: &f.name,
            slot: Slot::new(expected_repr(t, t[f.ty.desc].kind()), f.ty.nullable),
            optional: f.optional,
        })
        .collect()
}

fn ref_offsets(b: &BodyLayout) -> Vec<u32> {
    let mut v: Vec<u32> = b
        .fields()
        .iter()
        .filter(|f| f.slot.storage().is_ref())
        .map(|f| f.offset)
        .collect();
    v.sort_unstable();
    v
}

// ------------------------------------------------------------- agreement

/// Plan ch. 4.5: a descriptor holds the type's layout. Each descriptor's
/// slot, body and release are recomputed from its kind and compared.
#[test]
fn descriptors_agree_with_layouts() {
    let (t, _) = rich();
    assert!(t.len() > BUILTIN_COUNT as usize);
    for (i, d) in t.iter().enumerate() {
        let name = d.name();
        assert_eq!(d.id(), DescId(i as u32), "{name}: ids are table positions");
        assert!(ptr::eq(&t[d.id()], d) && t.contains(d), "{name}");
        let repr = expected_repr(&t, d.kind());
        assert_eq!(d.repr(), repr, "{name}: representation");
        assert_eq!(d.storage(), repr.storage(), "{name}");
        for n in [false, true] {
            assert_eq!(d.slot(n), Slot::new(repr, n), "{name}");
        }
        assert_eq!(
            d.scalar().is_some(),
            matches!(repr, Repr::Scalar(_)),
            "{name}"
        );
        assert!(
            d.codecs().is_empty(),
            "{name}: codec slots start empty (§24)"
        );

        if let Repr::Scalar(_) = repr {
            assert_eq!(d.body(), &Body::Scalar, "{name}: a scalar is no object");
            assert_eq!(d.release(), &Release::Scalar, "{name}");
            assert!(d.fields_layout().is_none(), "{name}");
            continue;
        }
        match d.kind() {
            Kind::Str | Kind::Bytes | Kind::Secret => {
                assert_eq!(d.body(), &Body::Bytes, "{name}");
                assert_eq!(
                    d.release(),
                    &Release::Leaf,
                    "{name}: bytes hold no references"
                );
            }
            Kind::List { elem } => {
                let Body::List(l) = d.body() else {
                    panic!("{name}: a list has a list body");
                };
                let slot = Slot::new(expected_repr(&t, t[elem.desc].kind()), elem.nullable);
                assert_eq!(l.elem(), slot, "{name}: the element slot");
                let want = if slot.storage().is_ref() {
                    Release::Elements
                } else {
                    Release::Leaf
                };
                assert_eq!(d.release(), &want, "{name}");
            }
            Kind::Record { fields, .. }
            | Kind::Case { fields, .. }
            | Kind::Error { fields, .. } => {
                let want = BodyLayout::record(&specs(&t, fields)).unwrap();
                let got = d.fields_layout().expect("a body of fields");
                assert_eq!(got, &want, "{name}: the layout of its fields");
                check_release(name, d.release(), got);
                assert_eq!(d.field_decls(), &fields[..], "{name}: the static order");
                for (i, f) in fields.iter().enumerate() {
                    assert_eq!(d.field_index(&f.name), Some(i), "{name}.{}", f.name);
                }
                assert_eq!(d.field_index("no such field"), None);
            }
            Kind::Closure { captures, .. } => {
                let want = BodyLayout::closure(&specs(&t, captures)).unwrap();
                let got = d.fields_layout().expect("a closure has captured fields");
                assert_eq!(got, &want, "{name}: the layout of its captures");
                check_release(name, d.release(), got);
                assert_eq!(d.field_decls(), &captures[..], "{name}");
            }
            Kind::Function { .. } | Kind::Enum { .. } | Kind::Id { .. } | Kind::AnyError => {
                // Values of these types are objects of other descriptors
                // (closures, cases, the key's type, declared errors): no
                // layout of their own.
                assert!(d.fields_layout().is_none(), "{name}");
                assert!(!matches!(d.body(), Body::List(_) | Body::Bytes), "{name}");
                assert_eq!(d.release(), &Release::Abstract, "{name}");
            }
            Kind::Map { .. }
            | Kind::Json
            | Kind::Html
            | Kind::Query { .. }
            | Kind::Stream { .. }
            | Kind::Opaque { .. } => {
                // Their bodies belong to the tasks that own them (plan
                // ch. 4.5 leaves them to T-RT-07, T-RT-08 and later): only
                // the agreement of body and release is checked here.
                assert_eq!(
                    d.body() == &Body::Owner,
                    d.release() == &Release::Owner,
                    "{name}: body and release are defined together"
                );
                assert!(!matches!(d.body(), Body::Scalar), "{name}");
            }
            k => panic!("{name}: unexpected kind {k:?} for a reference"),
        }
    }
}

/// Release must release exactly the references an object holds.
fn check_release(name: &str, release: &Release, b: &BodyLayout) {
    let refs = ref_offsets(b);
    match release {
        Release::Leaf => assert!(refs.is_empty(), "{name}: Leaf but holds {refs:?}"),
        Release::Fields(offsets) => {
            assert!(!refs.is_empty(), "{name}");
            assert_eq!(&offsets[..], &refs[..], "{name}: released offsets");
        }
        other => panic!("{name}: a body of fields released as {other:?}"),
    }
}

// ------------------------------------------------------------- §6.1

/// §6.1's table (rows `R-6.1-T1-1..3`) and rule 1: a list, map or record
/// is data only if every part is; a map is "as `V`" (§5.1).
#[test]
fn kinds_of_thing_of_6_1() {
    let (t, x) = rich();
    let data = [
        DescId::BOOL,
        DescId::INT,
        DescId::DECIMAL,
        DescId::FLOAT,
        DescId::STR,
        DescId::BYTES,
        DescId::TIME,
        DescId::DATE,
        DescId::DURATION,
        DescId::JSON,
        DescId::HTML,
        DescId::SECRET,
        x.id_gen,
        x.id_str,
        x.role,
        x.ints,
        x.intss,
        x.address,
        x.customer,
        x.post,
        x.posts,
        x.not_found,
        x.shape,
        x.circle,
        x.dot,
        x.map,
        x.map_pw,
        x.password,
        x.path,
        x.tree,
        x.trees,
        x.with_secret,
    ];
    for id in data {
        assert_eq!(t[id].thing(), Thing::Data, "{} is data", t[id].name());
        assert!(t[id].is_data());
    }
    let functions = [
        x.func,
        x.func_void,
        x.func_never,
        x.env,
        x.query,
        x.funcs,
        x.map_fn,
        x.with_fn,
    ];
    for id in functions {
        assert_eq!(
            t[id].thing(),
            Thing::Function,
            "{} is a function",
            t[id].name()
        );
        assert!(!t[id].is_data());
    }
    for id in [x.stream, x.streams, x.socket, x.with_stream] {
        assert_eq!(t[id].thing(), Thing::Handle, "{} is a handle", t[id].name());
        assert!(!t[id].is_data());
    }
}

/// §6.3(4) with §6.1: only data has `==`, and a hash exists exactly where
/// equality does.
#[test]
fn hashes_exist_exactly_where_equality_does() {
    let (t, _) = rich();
    for d in t.iter() {
        assert_eq!(d.hashable(), d.is_data(), "{}", d.name());
        assert_eq!(d.compare() == Compare::None, !d.is_data(), "{}", d.name());
        if !d.is_data() {
            assert!(!d.ordered(), "{}: no order without equality", d.name());
        }
    }
}

// ------------------------------------------------------------- §6.3

/// §6.3's table, row by row (`R-6.3-T1-1..16`): which rule decides
/// equality, and which types are ordered.
#[test]
fn equality_and_order_of_6_3() {
    let (t, x) = rich();
    let rows: Vec<(&str, DescId, Compare, bool)> = vec![
        ("R-6.3-T1-1", DescId::BOOL, Compare::Bool, true),
        ("R-6.3-T1-2", DescId::INT, Compare::Integer, true),
        ("R-6.3-T1-2", DescId::DECIMAL, Compare::Decimal, true),
        ("R-6.3-T1-3", DescId::FLOAT, Compare::Float, true),
        ("R-6.3-T1-4", DescId::STR, Compare::Bytes, true),
        ("R-6.3-T1-5", DescId::BYTES, Compare::Bytes, true),
        ("R-6.3-T1-6", DescId::TIME, Compare::Integer, true),
        ("R-6.3-T1-6", DescId::DATE, Compare::Integer, true),
        ("R-6.3-T1-6", DescId::DURATION, Compare::Integer, true),
        ("R-6.3-T1-7", x.id_gen, Compare::Uuid, true),
        ("R-6.3-T1-7", x.id_str, Compare::Bytes, true),
        ("R-6.3-T1-7", x.id_int, Compare::Integer, true),
        ("R-6.3-T1-8", x.role, Compare::EnumIndex, true),
        ("R-6.3-T1-8", x.big, Compare::EnumIndex, true),
        ("R-6.3-T1-9", x.shape, Compare::Cases, false),
        ("R-6.3-T1-10", x.ints, Compare::List, true),
        ("R-6.3-T1-10", x.intss, Compare::List, true),
        ("R-6.3-T1-10", x.strs, Compare::List, true),
        ("R-6.3-T1-10", x.roles, Compare::List, true),
        ("R-6.3-T1-10", x.addresses, Compare::List, false),
        ("R-6.3-T1-10", x.trees, Compare::List, false),
        ("R-6.3-T1-11", x.map, Compare::Map, false),
        ("R-6.3-T1-12", x.address, Compare::Fields, false),
        ("R-6.3-T1-12", x.post, Compare::Fields, false),
        ("R-6.3-T1-12", x.not_found, Compare::Fields, false),
        ("R-6.3-T1-14", DescId::JSON, Compare::Json, false),
        ("R-6.3-T1-15", DescId::HTML, Compare::Html, false),
        ("R-6.3-T1-16", DescId::SECRET, Compare::ConstantTime, false),
        ("R-6.3-T1-16", x.password, Compare::ConstantTime, false),
    ];
    for (rule, id, compare, ordered) in rows {
        let d = &t[id];
        assert_eq!(d.compare(), compare, "{rule}: {}", d.name());
        assert_eq!(d.ordered(), ordered, "{rule}: {} ordered", d.name());
    }
    // Row `T?` (R-6.3-T1-13): `null` first, then by `T`, so a list of a
    // nullable ordered type is ordered.
    for id in [x.ints_n, x.decs_n, x.strs_n] {
        assert_eq!(t[id].compare(), Compare::List, "{}", t[id].name());
        assert!(t[id].ordered(), "R-6.3-T1-13: {} is ordered", t[id].name());
    }
    // A case of an enum with payloads compares by content and is not
    // ordered (row 9); an opaque standard data type compares by content.
    for id in [x.circle, x.square, x.dot] {
        assert!(t[id].hashable() && !t[id].ordered(), "{}", t[id].name());
    }
    assert!(t[x.path].hashable(), "an opaque data type has equality");
}

// ------------------------------------------------------------- §6.1(3), §24 slots

/// §6.1(3): `secret`, `Password` and rows cannot be encoded except at the
/// database, nor can any type containing one.
#[test]
fn encodability_of_6_1_3() {
    let (t, x) = rich();
    for id in [
        DescId::SECRET,
        x.password,
        x.post,
        x.posts,
        x.with_secret,
        x.map_pw,
        x.token_case,
        x.token_enum,
    ] {
        assert!(!t[id].encodable(), "{} cannot be encoded", t[id].name());
        assert!(t[id].is_data(), "{} is still data", t[id].name());
    }
    for id in [
        DescId::INT,
        DescId::DECIMAL,
        DescId::STR,
        DescId::JSON,
        DescId::HTML,
        x.id_gen,
        x.role,
        x.ints,
        x.decs_n,
        x.address,
        x.customer,
        x.not_found,
        x.shape,
        x.map,
        x.path,
        x.tree,
    ] {
        assert!(t[id].encodable(), "{} can be encoded", t[id].name());
    }
    for d in t.iter().filter(|d| !d.is_data()) {
        assert!(!d.encodable(), "{} is not data", d.name());
    }
}

fn with_codec(id_of: impl Fn(&mut DescBuilder) -> DescId, f: Format, dir: Direction) -> bool {
    let mut b = DescBuilder::new();
    let id = id_of(&mut b);
    b.set_codec(id, f, dir, CodecPlanId(7)).unwrap();
    match b.build() {
        Ok(t) => {
            assert_eq!(t[id].codecs().get(f, dir), Some(CodecPlanId(7)));
            true
        }
        Err(DescError::CodecNotAllowed {
            id: bad,
            format,
            direction,
        }) => {
            assert_eq!((bad, format, direction), (id, f, dir));
            false
        }
        Err(e) => panic!("unexpected {e:?}"),
    }
}

/// Plan ch. 4.5 and §24: descriptors carry codec slots that later tasks
/// fill; a slot may hold a plan only where §6.1 allows encoding.
#[test]
fn codec_slots_follow_6_1() {
    let all = [
        (Format::Text, Direction::Encode),
        (Format::Text, Direction::Decode),
        (Format::Json, Direction::Encode),
        (Format::Json, Direction::Decode),
        (Format::Column, Direction::Encode),
        (Format::Column, Direction::Decode),
    ];
    let int = |_: &mut DescBuilder| DescId::INT;
    let secret = |_: &mut DescBuilder| DescId::SECRET;
    let row = |b: &mut DescBuilder| {
        b.add(
            "Post",
            Kind::Record {
                fields: vec![FieldDecl::new("title", TyRef::of(DescId::STR))].into(),
                row_of: Some("Post".into()),
            },
        )
    };
    let func = |b: &mut DescBuilder| {
        b.add(
            "() -> int",
            Kind::Function {
                params: Box::new([]),
                result: Ret::Value(TyRef::of(DescId::INT)),
            },
        )
    };
    let stream = |b: &mut DescBuilder| {
        b.add(
            "stream<int>",
            Kind::Stream {
                item: TyRef::of(DescId::INT),
            },
        )
    };
    for (f, d) in all {
        assert!(with_codec(int, f, d), "int: {f:?} {d:?}");
        // Functions and handles are never encoded or decoded (§6.1).
        assert!(!with_codec(func, f, d), "function: {f:?} {d:?}");
        assert!(!with_codec(stream, f, d), "stream: {f:?} {d:?}");
    }
    for (mk, what) in [
        (&secret as &dyn Fn(&mut DescBuilder) -> DescId, "secret"),
        (&row, "row"),
    ] {
        assert!(!with_codec(mk, Format::Text, Direction::Encode), "{what}");
        assert!(!with_codec(mk, Format::Json, Direction::Encode), "{what}");
        assert!(
            with_codec(mk, Format::Column, Direction::Encode),
            "{what}: the database"
        );
        assert!(
            with_codec(mk, Format::Column, Direction::Decode),
            "{what}: the database"
        );
    }
    // Every slot of one descriptor, listed in a fixed order.
    let mut b = DescBuilder::new();
    for (i, (f, d)) in all.iter().enumerate() {
        b.set_codec(DescId::STR, *f, *d, CodecPlanId(i as u32))
            .unwrap();
    }
    let t = b.build().unwrap();
    let listed: Vec<_> = t[DescId::STR].codecs().iter().collect();
    assert_eq!(listed.len(), 6);
    for (i, (f, d)) in all.iter().enumerate() {
        assert!(listed.contains(&(*f, *d, CodecPlanId(i as u32))));
    }
    assert_eq!(
        DescBuilder::new().set_codec(
            DescId(9_999),
            Format::Text,
            Direction::Decode,
            CodecPlanId(0)
        ),
        Err(DescError::Unknown { id: DescId(9_999) })
    );
}

// ------------------------------------------------------------- §5.3, §5.4

/// §5.3(2) and §6.1(2): a map's key is a data type that has an order.
#[test]
fn map_keys_are_ordered_data() {
    let try_key = |key: &dyn Fn(&mut DescBuilder) -> TyRef| -> Result<(), DescError> {
        let mut b = DescBuilder::new();
        let k = key(&mut b);
        b.add(
            "map",
            Kind::Map {
                key: k,
                value: TyRef::of(DescId::INT),
            },
        );
        b.build().map(|_| ())
    };
    let of = |id: DescId| move |_: &mut DescBuilder| TyRef::of(id);
    for id in [
        DescId::BOOL,
        DescId::INT,
        DescId::DECIMAL,
        DescId::FLOAT,
        DescId::STR,
        DescId::BYTES,
        DescId::TIME,
        DescId::DATE,
        DescId::DURATION,
    ] {
        assert_eq!(try_key(&of(id)), Ok(()), "map<{id}, int>");
    }
    let ok: [&dyn Fn(&mut DescBuilder) -> TyRef; 3] = [
        &|b| TyRef::of(b.add("[int]", list(TyRef::of(DescId::INT)))),
        &|b| {
            TyRef::of(b.add(
                "Role",
                Kind::PlainEnum {
                    cases: names(&["a", "b"]),
                },
            ))
        },
        &|b| {
            TyRef::of(b.add(
                "id<Post>",
                Kind::Id {
                    table: "Post".into(),
                    key: IdKey::Generated,
                },
            ))
        },
    ];
    for k in ok {
        assert_eq!(try_key(k), Ok(()));
    }
    let bad: [&dyn Fn(&mut DescBuilder) -> TyRef; 7] = [
        &|_| TyRef::of(DescId::JSON),
        &|_| TyRef::of(DescId::HTML),
        &|_| TyRef::of(DescId::SECRET),
        &|b| {
            TyRef::of(b.add(
                "{a}",
                record(vec![FieldDecl::new("a", TyRef::of(DescId::INT))]),
            ))
        },
        &|b| {
            let r = b.add(
                "{a}",
                record(vec![FieldDecl::new("a", TyRef::of(DescId::INT))]),
            );
            TyRef::of(b.add("[{a}]", list(TyRef::of(r))))
        },
        &|b| {
            TyRef::of(b.add(
                "map<str, int>",
                Kind::Map {
                    key: TyRef::of(DescId::STR),
                    value: TyRef::of(DescId::INT),
                },
            ))
        },
        &|b| {
            TyRef::of(b.add(
                "() -> int",
                Kind::Function {
                    params: Box::new([]),
                    result: Ret::Value(TyRef::of(DescId::INT)),
                },
            ))
        },
    ];
    for (i, k) in bad.into_iter().enumerate() {
        assert!(
            matches!(try_key(k), Err(DescError::MapKeyNotOrdered { .. })),
            "bad key {i} accepted"
        );
    }
}

/// §5.4(1) and (2): record types are structural and exact. Two
/// descriptors of `{ a: int, b: str }` written in different orders are one
/// type with one layout, and each accepts the other's objects; a record
/// with another field, another optionality or another nullability is a
/// different type.
#[test]
fn record_types_are_structural_and_exact() {
    let mut b = DescBuilder::new();
    let a = |ty| FieldDecl::new("a", ty);
    let ab = b.add(
        "{a, b}",
        record(vec![
            a(TyRef::of(DescId::INT)),
            FieldDecl::new("b", TyRef::of(DescId::STR)),
        ]),
    );
    let ba = b.add(
        "{b, a}",
        record(vec![
            FieldDecl::new("b", TyRef::of(DescId::STR)),
            a(TyRef::of(DescId::INT)),
        ]),
    );
    let b_null = b.add(
        "{a, b?}",
        record(vec![
            a(TyRef::of(DescId::INT)),
            FieldDecl::new("b", TyRef::nullable(DescId::STR)),
        ]),
    );
    let b_opt = b.add(
        "{a, b optional}",
        record(vec![
            a(TyRef::of(DescId::INT)),
            FieldDecl::optional("b", TyRef::of(DescId::STR)),
        ]),
    );
    let only_a = b.add("{a}", record(vec![a(TyRef::of(DescId::INT))]));
    let abc = b.add(
        "{a, b, c}",
        record(vec![
            a(TyRef::of(DescId::INT)),
            FieldDecl::new("b", TyRef::of(DescId::STR)),
            FieldDecl::new("c", TyRef::of(DescId::INT)),
        ]),
    );
    let err_ab = b.add(
        "E",
        Kind::Error {
            status: 400,
            fields: vec![
                a(TyRef::of(DescId::INT)),
                FieldDecl::new("b", TyRef::of(DescId::STR)),
            ]
            .into(),
            default_message: "e".into(),
        },
    );
    let err_ab2 = b.add(
        "F",
        Kind::Error {
            status: 400,
            fields: vec![
                a(TyRef::of(DescId::INT)),
                FieldDecl::new("b", TyRef::of(DescId::STR)),
            ]
            .into(),
            default_message: "f".into(),
        },
    );
    let ints1 = b.add("[int]", list(TyRef::of(DescId::INT)));
    let ints2 = b.add("[int] again", list(TyRef::of(DescId::INT)));
    let ints_n = b.add("[int?]", list(TyRef::nullable(DescId::INT)));
    let t = b.build().unwrap();

    let l1 = t[ab].fields_layout().unwrap();
    let l2 = t[ba].fields_layout().unwrap();
    assert_eq!(l1.size(), l2.size());
    assert_eq!(l1.refs(), l2.refs());
    for name in ["a", "b"] {
        let f1 = l1.field(t[ab].field_index(name).unwrap()).unwrap();
        let f2 = l2.field(t[ba].field_index(name).unwrap()).unwrap();
        assert_eq!(f1, f2, "field {name} sits in one place");
    }
    assert!(
        t.accepts(ab, &t[ba]) && t.accepts(ba, &t[ab]),
        "one structural type"
    );
    for other in [b_null, b_opt, only_a, abc] {
        assert!(
            !t.accepts(ab, &t[other]),
            "{} is another type",
            t[other].name()
        );
        assert!(
            !t.accepts(other, &t[ab]),
            "{} is another type",
            t[other].name()
        );
    }
    // Errors are nominal (§5.7(1): "a new type").
    assert!(!t.accepts(err_ab, &t[err_ab2]) && !t.accepts(err_ab, &t[ab]));
    assert!(t.accepts(err_ab, &t[err_ab]));
    // Lists are structural: two descriptors of `[int]` are one type.
    assert!(t.accepts(ints1, &t[ints2]) && t.accepts(ints2, &t[ints1]));
    assert!(!t.accepts(ints1, &t[ints_n]) && !t.accepts(ints_n, &t[ints1]));
    // A descriptor of another table is never accepted.
    let other = DescBuilder::new().build().unwrap();
    assert!(!t.accepts(DescId::STR, &other[DescId::STR]));
}

// ------------------------------------------------------------- §5.6, §5.7

/// §5.6: plain enums are one-word scalars ordered by declaration; an enum
/// with payloads is a reference to an object of one of its cases, and a
/// payload field may not be named `type` (rule 4).
#[test]
fn enums_of_5_6() {
    let (t, x) = rich();
    assert_eq!(
        t[x.role].repr(),
        Repr::Scalar(ScalarKind::Enum { cases: 3 })
    );
    assert_eq!(
        t[x.big].repr(),
        Repr::Scalar(ScalarKind::Enum { cases: 300 })
    );
    assert_eq!(t[x.shape].repr(), Repr::Ref);
    for (i, c) in [x.circle, x.square, x.dot].into_iter().enumerate() {
        assert!(
            matches!(t[c].kind(), Kind::Case { parent, index, .. } if *parent == x.shape && *index as usize == i)
        );
        assert!(t.accepts(x.shape, &t[c]), "{} is a Shape", t[c].name());
        assert_eq!(t[c].repr(), Repr::Ref);
    }
    assert!(!t.accepts(x.circle, &t[x.square]), "cases are distinct");
    assert!(!t.accepts(x.token_enum, &t[x.circle]), "enums are distinct");
    // A case without a payload is a header and nothing else.
    assert_eq!(
        t[x.dot].fields_layout().unwrap().size() as usize,
        HEADER_SIZE
    );
    assert!(black_box(MAX_ENUM_CASES) >= 255, "§1.4: at least 255 cases");

    let reserved = |field: &str| {
        let mut b = DescBuilder::new();
        let e = b.reserve("E");
        let c = b.add(
            "E.c",
            Kind::Case {
                parent: e,
                index: 0,
                fields: vec![FieldDecl::new(field, TyRef::of(DescId::STR))].into(),
            },
        );
        b.define(
            e,
            Kind::Enum {
                cases: vec![c].into(),
            },
        )
        .unwrap();
        b.build()
    };
    assert!(reserved("kind").is_ok());
    assert!(matches!(
        reserved("type"),
        Err(DescError::ReservedField { ref field, .. }) if &**field == "type"
    ));

    let mut b = DescBuilder::new();
    b.add(
        "Dup",
        Kind::PlainEnum {
            cases: names(&["a", "b", "a"]),
        },
    );
    assert!(matches!(b.build(), Err(DescError::DuplicateName { .. })));

    // An enum and its cases must name each other.
    let mut b = DescBuilder::new();
    let e = b.reserve("E");
    let other = b.reserve("Other");
    let c = b.add(
        "E.c",
        Kind::Case {
            parent: other,
            index: 0,
            fields: Box::new([]),
        },
    );
    b.define(
        e,
        Kind::Enum {
            cases: vec![c].into(),
        },
    )
    .unwrap();
    b.define(
        other,
        Kind::Enum {
            cases: Box::new([]),
        },
    )
    .unwrap();
    assert!(matches!(b.build(), Err(DescError::BadCase { .. })));
}

/// §5.7: an error carries `status`, `name` and `message` beside its own
/// fields; `R-5.7-2` takes `message` from a declared field so named, and
/// from the descriptor's default text when there is none; `R-5.7-3`
/// reserves six field names.
#[test]
fn errors_of_5_7() {
    let (t, x) = rich();
    assert_eq!(
        t[x.not_found].error(),
        Some(ErrorInfo {
            name: "NotFound",
            status: 404,
            message: ErrorMessage::Text("not found"),
        })
    );
    assert_eq!(
        t[x.conflict].error(),
        Some(ErrorInfo {
            name: "Conflict",
            status: 409,
            message: ErrorMessage::Field(1),
        })
    );
    assert_eq!(t[x.address].error(), None, "a record is not an error");
    assert!(t[x.not_found].is_data() && t[x.not_found].encodable());

    let error = |fields: Vec<FieldDecl>| {
        let mut b = DescBuilder::new();
        b.add(
            "E",
            Kind::Error {
                status: 400,
                fields: fields.into(),
                default_message: "e".into(),
            },
        );
        b.build()
    };
    for name in ["status", "name", "type", "title", "detail", "instance"] {
        assert!(
            matches!(
                error(vec![FieldDecl::new(name, TyRef::of(DescId::STR))]),
                Err(DescError::ReservedField { ref field, .. }) if &**field == name
            ),
            "§5.7(3): `{name}` is reserved"
        );
    }
    assert!(error(vec![FieldDecl::new("what", TyRef::of(DescId::STR))]).is_ok());
    // §5.7(1): every error's `message` is a `str`.
    assert!(error(vec![FieldDecl::new("message", TyRef::of(DescId::INT))]).is_err());
    assert!(error(vec![FieldDecl::new("message", TyRef::of(DescId::STR))]).is_ok());
}

// ------------------------------------------------------------- §17.4

/// §17.4: a generated key is a UUID (two words, ordered by its bytes); a
/// declared key's id has the key's representation and order.
#[test]
fn keys_of_17_4() {
    let (t, x) = rich();
    assert_eq!(t[x.id_gen].slot(false), Slot::scalar(ScalarKind::Uuid));
    assert_eq!(t[x.id_gen].slot(false).words(), 2);
    assert_eq!(t[x.id_str].repr(), Repr::Ref);
    assert_eq!(t[x.id_int].repr(), Repr::Scalar(ScalarKind::Int));
    for id in [x.id_gen, x.id_str, x.id_int] {
        assert!(
            t[id].is_data() && t[id].ordered() && t[id].encodable(),
            "{}",
            t[id].name()
        );
    }
    // §6.3 orders an id by "the order of the key's own type": a key must
    // have one.
    let declared = |key: &dyn Fn(&mut DescBuilder) -> DescId| {
        let mut b = DescBuilder::new();
        let k = key(&mut b);
        b.add(
            "id<T>",
            Kind::Id {
                table: "T".into(),
                key: IdKey::Declared(k),
            },
        );
        b.build()
    };
    assert!(matches!(
        declared(&|_| DescId::JSON),
        Err(DescError::BadIdKey { .. })
    ));
    // `R-17.2-T2-1`: a declared key has the type `int` or `str` (a
    // refinement of either has its base's descriptor). No other ordered
    // scalar is a key.
    for key in [
        DescId::BOOL,
        DescId::DECIMAL,
        DescId::FLOAT,
        DescId::BYTES,
        DescId::TIME,
        DescId::DATE,
        DescId::DURATION,
    ] {
        assert!(
            matches!(declared(&|_| key), Err(DescError::BadIdKey { .. })),
            "a {:?} key",
            key
        );
    }
    assert!(matches!(
        declared(&|b| b.add(
            "Role",
            Kind::PlainEnum {
                cases: names(&["viewer", "admin"]),
            }
        )),
        Err(DescError::BadIdKey { .. })
    ));
    assert!(declared(&|_| DescId::INT).is_ok() && declared(&|_| DescId::STR).is_ok());
    assert!(matches!(
        declared(&|b| b.add(
            "{a}",
            record(vec![FieldDecl::new("a", TyRef::of(DescId::INT))])
        )),
        Err(DescError::BadIdKey { .. })
    ));
}

// ------------------------------------------------------------- tables

/// A recursive type of data is data, and its layout refers to itself by
/// pointer.
#[test]
fn recursive_types_are_data() {
    let (t, x) = rich();
    let tree = &t[x.tree];
    assert!(tree.is_data() && tree.encodable() && !tree.ordered());
    let l = tree.fields_layout().unwrap();
    assert_eq!(l.refs().len(), 2, "label and kids are references");
    assert_eq!(t[x.trees].release(), &Release::Elements);
}

/// Descriptors are data in the image: building the same kinds in the same
/// order gives the same table (determinism, common brief rule 7).
#[test]
fn building_is_deterministic() {
    let (a, _) = rich();
    let (b, _) = rich();
    assert_eq!(a, b);
    let names_a: Vec<&str> = a.iter().map(|d| d.name()).collect();
    let names_b: Vec<&str> = b.iter().map(|d| d.name()).collect();
    assert_eq!(names_a, names_b);
}

/// A table never refers to a descriptor it does not hold.
#[test]
fn malformed_tables_are_rejected() {
    let mut b = DescBuilder::new();
    let r = b.reserve("Never defined");
    assert_eq!(b.build().unwrap_err(), DescError::Undefined { id: r });

    let mut b = DescBuilder::new();
    b.add("[?]", list(TyRef::of(DescId(10_000))));
    assert!(matches!(b.build(), Err(DescError::UnknownRef { to, .. }) if to == DescId(10_000)));

    let mut b = DescBuilder::new();
    let r = b.reserve("Twice");
    b.define(r, Kind::Int).unwrap();
    assert_eq!(
        b.define(r, Kind::Int),
        Err(DescError::AlreadyDefined { id: r })
    );
    assert_eq!(
        b.define(DescId(10_000), Kind::Int),
        Err(DescError::Unknown { id: DescId(10_000) })
    );

    let mut b = DescBuilder::new();
    b.add(
        "env",
        Kind::Closure {
            function: DescId::INT,
            captures: Box::new([]),
        },
    );
    assert!(matches!(b.build(), Err(DescError::NotAFunction { .. })));

    // The built-ins are always present, at their fixed ids.
    let t = DescBuilder::new().build().unwrap();
    assert_eq!(t.len(), BUILTIN_COUNT as usize);
    assert!(!t.is_empty());
    let builtins = [
        (DescId::BOOL, Kind::Bool),
        (DescId::INT, Kind::Int),
        (DescId::DECIMAL, Kind::Decimal),
        (DescId::FLOAT, Kind::Float),
        (DescId::STR, Kind::Str),
        (DescId::BYTES, Kind::Bytes),
        (DescId::TIME, Kind::Time),
        (DescId::DATE, Kind::Date),
        (DescId::DURATION, Kind::Duration),
        (DescId::JSON, Kind::Json),
        (DescId::HTML, Kind::Html),
        (DescId::SECRET, Kind::Secret),
        (DescId::ERROR, Kind::AnyError),
    ];
    for (id, kind) in builtins {
        assert_eq!(t[id].kind(), &kind);
    }
}
