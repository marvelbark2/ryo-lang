//! Preparing a codec program: what is put together, and what is refused.

#![forbid(unsafe_code)]

mod form_support;

use form_support::*;
use ryo_codec::text::{Condition, NodeId, Program, Shape as Ready};
use ryo_plan::codec::{Check, CodecPlan, Field, Limit, Node, Number, Shape};
use ryo_plan::common::{Place, Ty};
use ryo_plan::id::{CodecId, FuncId, PatternId, TypeId};
use ryo_rt::abi::FaultKind;
use ryo_rt::desc::{DescBuilder, DescId, DescTable, FieldDecl, Kind, TyRef};

/// The one record of a program whose root is one.
fn field(p: &Program, name: &str) -> NodeId {
    let Ready::Record(fields) = p[p.root()].shape else {
        panic!("no record")
    };
    let fields = &p[fields];
    fields.list[fields.find(name).unwrap()].node
}

#[track_caller]
fn refused(world: &World, id: CodecId) -> String {
    let fault = world.program(id).unwrap_err();
    assert_eq!(fault.kind, FaultKind::Internal);
    fault.message.into_owned()
}

/// A world whose program number 0 has these nodes.
fn by_hand(nodes: Vec<Node>) -> World {
    let r = decl("R", [req("a", T::Str), opt("b", T::Int)]);
    let mut world = World::new(vec![r], &[T::Int.list()], vec![]);
    world.codecs.push(CodecPlan {
        nodes: nodes.into(),
        place: Place::new("test.ryo", 0, 0),
    });
    world
}

fn leaf(desc: DescId, checks: Vec<Check>) -> Node {
    Node {
        ty: Ty {
            id: TypeId(desc.0),
            nullable: false,
        },
        shape: Shape::Leaf,
        checks: checks.into(),
    }
}

#[test]
fn fields_are_found_by_their_names() {
    let names = [
        "b",
        "a",
        "bb",
        "ab",
        "ba",
        "aa",
        "é",
        "a_long_name",
        "A",
        "B",
    ];
    let fields: Vec<F> = names.iter().map(|n| req(*n, T::Str)).collect();
    let world = World::new(vec![decl("R", fields)], &[], vec![]);
    let p = world.program(CodecId(0)).unwrap();
    let Ready::Record(fields) = p[p.root()].shape else {
        panic!("no record")
    };
    let fields = &p[fields];
    for (i, name) in names.iter().enumerate() {
        assert_eq!(fields.find(name), Some(i), "{name}");
        assert_eq!(
            &*fields.list[i].name, *name,
            "in the order of the declaration"
        );
    }
    for name in ["", "c", "aaa", "a_long_namf", "a.b", "e"] {
        assert_eq!(fields.find(name), None, "{name}");
    }
}

#[test]
fn a_use_and_its_program_are_one_node() {
    // `Inner` has a check of its own, and is used with a `?`.
    let inner = decl("Inner", [req("n", T::Int)]).require(0, "first");
    let outer = decl(
        "Outer",
        [
            req("plain", T::rec("Inner")),
            req("maybe", T::rec("Inner").null()),
        ],
    );
    let world = World::new(
        vec![inner, outer],
        &[],
        vec![(Some(T::rec("Inner")), T::Bool)],
    );
    let p = world.program(CodecId(1)).unwrap();
    let (plain, maybe) = (&p[field(&p, "plain")], &p[field(&p, "maybe")]);
    assert_eq!((plain.nullable, maybe.nullable), (false, true));
    assert_eq!((plain.tests.len(), maybe.tests.len()), (1, 1));
    assert_eq!(plain.shape, maybe.shape, "the fields are there once");
    assert_eq!(plain.desc, world.desc(&T::rec("Inner")));
}

#[test]
fn a_program_that_is_nullable_is_so_in_every_use() {
    let name = T::Str.with([count(1, None)]).null();
    let mut world = World::new(vec![], &[name, T::Str], vec![]);
    let mut node = leaf(DescId::STR, vec![count(0, Some(9))]);
    node.shape = Shape::Program(CodecId(0));
    world.codecs.push(CodecPlan {
        nodes: [node].into(),
        place: Place::new("test.ryo", 0, 0),
    });
    let p = world.program(CodecId(2)).unwrap();
    let root = &p[p.root()];
    assert!(root.nullable);
    // Both checks hold, that of the program first.
    let limits: Vec<_> = root.limits.iter().map(|l| (l.check, l.condition)).collect();
    let limit = |low, high| Condition::Limit(Limit::Count { low, high });
    assert_eq!(limits, [(0, limit(1, None)), (1, limit(0, Some(9)))]);
}

#[test]
fn of_two_scales_that_of_the_use_counts() {
    let price = T::Decimal.with([scale(4), scale(2)]);
    let world = World::new(vec![], &[price, T::Decimal], vec![]);
    let of = |n| {
        let p = world.program(world.root(n)).unwrap();
        p[p.root()].scale()
    };
    assert_eq!((of(0), of(1)), (Some(2), None));
}

#[test]
fn a_program_can_use_itself() {
    let tree = decl(
        "Tree",
        [req("name", T::Str), req("branches", T::rec("Tree").list())],
    );
    let world = World::new(vec![tree], &[], vec![]);
    let p = world.program(CodecId(0)).unwrap();
    let Ready::List(elem) = p[field(&p, "branches")].shape else {
        panic!("no list")
    };
    assert_eq!(p[elem].shape, p[p.root()].shape);
}

#[test]
fn a_record_that_needs_itself_has_no_value() {
    for (ty, fine) in [
        (T::rec("R"), false),
        (T::rec("R").null(), true),
        (T::rec("R").list(), true),
        (T::Map(Box::new(T::rec("R"))), true),
    ] {
        let r = decl("R", [req("a", T::Str), req("r", ty.clone())]);
        let world = World::new(vec![r], &[], vec![]);
        assert_eq!(world.program(CodecId(0)).is_ok(), fine, "{ty:?}");
    }
    // Where it may be absent, it is no need.
    for f in [opt("r", T::rec("R")), constant("r", T::rec("R"), 0)] {
        let world = World::new(vec![decl("R", [f])], &[], vec![]);
        assert!(world.program(CodecId(0)).is_ok());
    }
}

#[test]
fn a_need_can_go_round_through_others() {
    let a = decl("A", [req("b", T::rec("B"))]);
    let b = decl("B", [req("c", T::rec("C"))]);
    let c = |ty| decl("C", [req("a", ty)]);
    let user = decl("User", [opt("a", T::rec("A"))]);
    let world = World::new(
        vec![a.clone(), b.clone(), c(T::rec("A")), user.clone()],
        &[],
        vec![],
    );
    for i in 0..3 {
        assert!(refused(&world, CodecId(i)).contains("has no value"));
    }
    // It cannot be given where it may be absent either.
    assert!(refused(&world, CodecId(3)).contains("has no value"));
    let world = World::new(vec![a, b, c(T::rec("A").null()), user], &[], vec![]);
    for i in 0..4 {
        assert!(world.program(CodecId(i)).is_ok());
    }
}

#[test]
fn an_enum_ends_a_need_if_one_of_its_cases_does() {
    let r = decl("R", [req("next", T::Sum("E".into()))]);
    let e = decl("E", [req("more", T::rec("R")), req("end", T::Int)]).sum();
    let world = World::new(vec![r.clone(), e], &[], vec![]);
    assert!(world.program(CodecId(0)).is_ok());
    let e = decl("E", [req("more", T::rec("R"))]).sum();
    let world = World::new(vec![r, e], &[], vec![]);
    assert!(refused(&world, CodecId(0)).contains("has no value"));
}

#[test]
fn a_program_that_is_not_there_is_refused() {
    let mut world = World::new(vec![], &[T::Str], vec![]);
    assert!(refused(&world, CodecId(7)).contains("no codec 7"));
    world.codecs[0].nodes[0].shape = Shape::Program(CodecId(5));
    assert!(refused(&world, CodecId(0)).contains("no codec 5"));
    world.codecs[0].nodes = [].into();
    assert!(refused(&world, CodecId(0)).contains("is empty"));
}

#[test]
fn a_program_that_is_nothing_but_itself_is_refused() {
    let mut world = World::new(vec![], &[T::Str, T::Str], vec![]);
    world.codecs[0].nodes[0].shape = Shape::Program(CodecId(0));
    assert!(refused(&world, CodecId(0)).contains("nothing but itself"));
    world.codecs[0].nodes[0].shape = Shape::Program(CodecId(1));
    world.codecs[1].nodes[0].shape = Shape::Program(CodecId(0));
    assert!(refused(&world, CodecId(0)).contains("nothing but itself"));
}

#[test]
fn a_program_for_other_types_is_refused() {
    let r = DescId(DescId::ERROR.0 + 1);
    let list = DescId(r.0 + 1);
    let record = |fields: Vec<Field>| {
        let shape = Shape::Record(fields.into());
        Node {
            shape,
            ..leaf(r, vec![])
        }
    };
    let str = || leaf(DescId::STR, vec![]);
    let int = |i| Limit::Range {
        low: Some(Number::Int(i)),
        high: None,
        below: false,
    };
    let test = Check::Require {
        test: FuncId(0),
        message: "".into(),
    };
    let list_of = |n, desc| Node {
        shape: Shape::List(n),
        ..leaf(desc, vec![])
    };
    let bad = [
        vec![leaf(DescId(999), vec![])],
        vec![leaf(r, vec![])],
        vec![leaf(list, vec![])],
        vec![str(), list_of(0, DescId::STR)],
        vec![list_of(0, list)],
        vec![list_of(3, list)],
        // A field that is not there, twice there, or named twice.
        vec![str(), record(vec![Field::required("a", 2, 0)])],
        vec![str(), record(vec![Field::required("a", 0, 1)])],
        vec![
            str(),
            record(vec![Field::required("a", 0, 0), Field::required("b", 0, 0)]),
        ],
        vec![
            str(),
            record(vec![Field::required("a", 0, 0), Field::required("a", 1, 0)]),
        ],
        // Checks that do not go with their values.
        vec![leaf(DescId::STR, vec![Check::Limit(int(1))])],
        vec![leaf(DescId::FLOAT, vec![Check::Limit(int(1))])],
        vec![leaf(DescId::INT, vec![count(1, None)])],
        vec![leaf(DescId::INT, vec![scale(1)])],
        vec![leaf(DescId::DECIMAL, vec![scale(19)])],
        vec![leaf(DescId::INT, vec![Check::Pattern(PatternId(0))])],
        vec![leaf(
            DescId::BOOL,
            vec![Check::Limit(Limit::Range {
                low: None,
                high: None,
                below: false,
            })],
        )],
        vec![leaf(DescId::STR, vec![test])],
    ];
    for nodes in bad {
        let world = by_hand(nodes.clone());
        let last = CodecId(world.codecs.len() as u32 - 1);
        assert!(world.program(last).is_err(), "{nodes:?}");
    }
    let good = by_hand(vec![str(), record(vec![Field::required("a", 0, 0)])]);
    assert!(good.program(CodecId(2)).is_ok());
}

#[test]
fn a_node_is_of_the_type_that_stands_in_its_place() {
    // Each value of the one looks like one of the other.
    let pairs = [
        (
            T::Choice(vec!["red", "green"]),
            T::Choice(vec!["left", "right"]),
        ),
        (T::Id("Order"), T::Id("User")),
        (T::IdInt("Order"), T::Int),
        (T::IdStr("Order"), T::Str),
        (T::Int, T::IdInt("Order")),
    ];
    for (right, wrong) in pairs {
        for wrap in [|t: T| t, T::list, |t: T| T::Map(Box::new(t))] {
            let r = |name, ty: &T| decl(name, [req("a", wrap(ty.clone()))]);
            let world = World::new(vec![r("R", &right), r("W", &wrong)], &[], vec![]);
            assert!(world.program(CodecId(0)).is_ok());
            // The leaf is the node before that of a list, a map or the record.
            let leaf = |world: &World, i: usize| {
                let nodes = &world.codecs[i].nodes;
                let at = nodes.len() - if nodes.len() > 2 { 3 } else { 2 };
                (at, nodes[at].clone())
            };
            let mut world = world;
            let (at, other) = leaf(&world, 1);
            world.codecs[0].nodes[at] = other;
            let refused = refused(&world, CodecId(0));
            assert!(refused.contains("does not fit"), "{right:?}: {refused}");
        }
        // One that another program stands for.
        let mut world = World::new(vec![], &[right, wrong], vec![]);
        let mut used = world.codecs[0].nodes[0].clone();
        used.shape = Shape::Program(CodecId(1));
        world.codecs[0].nodes[0] = used;
        assert!(refused(&world, CodecId(0)).contains("stands for one of type"));
    }
}

#[test]
fn a_program_goes_from_thread_to_thread() {
    fn shared<T: Send + Sync + 'static>() {}
    shared::<Program>();
}

/// `error Full(status) { room: str, days: [int] }` over its descriptor, and a
/// list of these errors by another program.
fn errors(status: u16, field: u32) -> (DescTable, World) {
    let mut b = DescBuilder::new();
    let days = Kind::List {
        elem: TyRef::of(DescId::INT),
    };
    let days = b.add("list", days);
    let fields = [
        FieldDecl::new("room", TyRef::of(DescId::STR)),
        FieldDecl::new("days", TyRef::of(days)),
    ];
    let full = Kind::Error {
        status,
        fields: fields.into(),
        default_message: "full".into(),
    };
    let full = b.add("Full", full);
    let elem = TyRef::of(full);
    let all = b.add("list", Kind::List { elem });

    let node = |desc, shape| Node {
        shape,
        ..leaf(desc, vec![])
    };
    let error = Shape::Error {
        name: "Full".into(),
        status,
        fields: [
            Field::required("room", 0, 0),
            Field::required("days", field, 2),
        ]
        .into(),
    };
    let plans = [
        vec![
            leaf(DescId::STR, vec![]),
            leaf(DescId::INT, vec![]),
            node(days, Shape::List(1)),
            node(full, error),
        ],
        vec![
            node(full, Shape::Program(CodecId(0))),
            node(all, Shape::List(0)),
        ],
    ];
    let mut world = World::new(vec![], &[], vec![]);
    world.codecs = plans
        .into_iter()
        .map(|nodes| CodecPlan {
            nodes: nodes.into(),
            place: Place::new("test.ryo", 0, 0),
        })
        .collect();
    (b.build().unwrap(), world)
}

#[test]
fn an_error_keeps_its_name_its_status_and_its_fields() {
    for status in [409, 503] {
        let (descs, world) = errors(status, 1);
        let program = |id| Program::prepare(&Plans(&world), &descs, CodecId(id)).unwrap();
        let p = program(0);
        let Ready::Error {
            name,
            status: found,
            fields,
        } = &p[p.root()].shape
        else {
            panic!("no error")
        };
        assert_eq!((&**name, *found), ("Full", status));
        let fields = &p[*fields];
        assert_eq!(fields.desc, p[p.root()].desc);
        let shown = |f: &ryo_codec::text::Field| (f.name.to_string(), f.slot);
        let expected = [("room".to_owned(), 0), ("days".to_owned(), 1)];
        assert!(fields.list.iter().map(shown).eq(expected));
        assert_eq!(p[fields.list[0].node].shape, Ready::Text);
        assert!(matches!(p[fields.list[1].node].shape, Ready::List(_)));
        assert_eq!(fields.find("days"), Some(1));
        assert_eq!(fields.names_len(), "roomdays".len());
        // Where another program uses it, it is the same.
        let p = program(1);
        let Ready::List(elem) = p[p.root()].shape else {
            panic!("no list")
        };
        assert!(matches!(&p[elem].shape, Ready::Error { status: s, .. } if *s == status));
    }
}

#[test]
fn an_error_whose_fields_do_not_fit_is_refused() {
    // The list where the text is, and in a place that is not there.
    for field in [0, 2] {
        let (descs, world) = errors(409, field);
        for id in [0, 1] {
            let fault = Program::prepare(&Plans(&world), &descs, CodecId(id)).unwrap_err();
            assert!(fault.message.contains("does not fit"), "{}", fault.message);
        }
    }
}
