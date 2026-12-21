//! Type classes and the standard type `Error` (T-RT-01): a value may be
//! held where the static type is another descriptor of its own type, all
//! the way down (§5.4(1), §5.11, §24.3 "Field order"), and an error of any
//! declared type where the static type is `Error` (§5.7(4), §5.11 row 9,
//! §9.4(1)).

#![forbid(unsafe_code)]

use ryo_rt::abi::testing::{TestArena, TestReply};
use ryo_rt::abi::{CallArg, Called, NativeCx, NewObj, Owned, ResultShape, Results, Value};
use ryo_rt::desc::{
    Body, Compare, DescBuilder, DescId, DescTable, FieldDecl, IdKey, Kind, OpaqueClass, Release,
    Ret, TyRef,
};
use ryo_rt::layout::{Scalar, Slot, Word};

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

fn func(params: Vec<TyRef>, result: Ret) -> Kind {
    Kind::Function {
        params: params.into(),
        result,
    }
}

fn error(status: u16, fields: Vec<FieldDecl>, message: &str) -> Kind {
    Kind::Error {
        status,
        fields: fields.into(),
        default_message: message.into(),
    }
}

fn int() -> TyRef {
    TyRef::of(DescId::INT)
}

fn str_() -> TyRef {
    TyRef::of(DescId::STR)
}

/// The ids of [`table`].
struct Ids {
    /// `type Card { title: str, id: int }`.
    card: DescId,
    /// The projection `p.{ id, title }`: the same type, another order.
    proj: DescId,
    cards: DescId,
    projs: DescId,
    /// `{ cards: [Card] }` and `{ cards: [{ id, title }] }`.
    deck: DescId,
    deck_proj: DescId,
    card_map: DescId,
    proj_map: DescId,
    card_fn: DescId,
    proj_fn: DescId,
    /// The environment of a lambda of type `({ id, title }) -> int`.
    proj_env: DescId,
    /// The environment of a lambda of type `(Card) -> int`.
    card_env: DescId,
    card_query: DescId,
    proj_query: DescId,
    card_stream: DescId,
    proj_stream: DescId,
    /// `{ title: str, id?: int }`, `{ title: str?, id: int }`, `{ title }`.
    card_opt: DescId,
    card_null: DescId,
    title_only: DescId,
    /// The row type of a table with Card's fields.
    card_row: DescId,
    /// `type Tree { label: str, kids: [Tree] }`, declared twice in two
    /// orders, and a tree with one more field.
    tree1: DescId,
    tree2: DescId,
    trees2: DescId,
    tree3: DescId,
    /// `id<Post>` twice, `id<User>`.
    post_id: DescId,
    post_id2: DescId,
    user_id: DescId,
    /// Two errors and two plain enums of one shape, and two opaque types.
    e1: DescId,
    e2: DescId,
    enum1: DescId,
    enum2: DescId,
    path: DescId,
    url: DescId,
}

fn table() -> (DescTable, Ids) {
    let mut b = DescBuilder::new();
    let card = b.add(
        "Card",
        record(vec![
            FieldDecl::new("title", str_()),
            FieldDecl::new("id", int()),
        ]),
    );
    let proj = b.add(
        "{ id, title }",
        record(vec![
            FieldDecl::new("id", int()),
            FieldDecl::new("title", str_()),
        ]),
    );
    let cards = b.add("[Card]", list(card));
    let projs = b.add("[{ id, title }]", list(proj));
    let deck = b.add(
        "Deck",
        record(vec![FieldDecl::new("cards", TyRef::of(cards))]),
    );
    let deck_proj = b.add(
        "{ cards: [{ id, title }] }",
        record(vec![FieldDecl::new("cards", TyRef::of(projs))]),
    );
    let card_map = b.add(
        "map<str, Card>",
        Kind::Map {
            key: str_(),
            value: TyRef::of(card),
        },
    );
    let proj_map = b.add(
        "map<str, { id, title }>",
        Kind::Map {
            key: str_(),
            value: TyRef::of(proj),
        },
    );
    let card_fn = b.add(
        "(Card) -> int",
        func(vec![TyRef::of(card)], Ret::Value(int())),
    );
    let proj_fn = b.add(
        "({ id, title }) -> int",
        func(vec![TyRef::of(proj)], Ret::Value(int())),
    );
    let proj_env = b.add(
        "env of a lambda on projections",
        Kind::Closure {
            function: proj_fn,
            captures: Box::new([]),
        },
    );
    let card_env = b.add(
        "env of a lambda on cards",
        Kind::Closure {
            function: card_fn,
            captures: Box::new([]),
        },
    );
    let card_query = b.add(
        "query<Card>",
        Kind::Query {
            row: TyRef::of(card),
        },
    );
    let proj_query = b.add(
        "query<{ id, title }>",
        Kind::Query {
            row: TyRef::of(proj),
        },
    );
    let card_stream = b.add(
        "stream<Card>",
        Kind::Stream {
            item: TyRef::of(card),
        },
    );
    let proj_stream = b.add(
        "stream<{ id, title }>",
        Kind::Stream {
            item: TyRef::of(proj),
        },
    );
    let card_opt = b.add(
        "{ title, id? }",
        record(vec![
            FieldDecl::new("title", str_()),
            FieldDecl::optional("id", int()),
        ]),
    );
    let card_null = b.add(
        "{ title: str?, id }",
        record(vec![
            FieldDecl::new("title", TyRef::nullable(DescId::STR)),
            FieldDecl::new("id", int()),
        ]),
    );
    let title_only = b.add("{ title }", record(vec![FieldDecl::new("title", str_())]));
    let card_row = b.add(
        "row of cards",
        Kind::Record {
            fields: vec![FieldDecl::new("title", str_()), FieldDecl::new("id", int())].into(),
            row_of: Some("cards".into()),
        },
    );
    let tree1 = b.reserve("Tree");
    let trees1 = b.add("[Tree]", list(tree1));
    b.define(
        tree1,
        record(vec![
            FieldDecl::new("label", str_()),
            FieldDecl::new("kids", TyRef::of(trees1)),
        ]),
    )
    .unwrap();
    let tree2 = b.reserve("{ kids, label }");
    let trees2 = b.add("[{ kids, label }]", list(tree2));
    b.define(
        tree2,
        record(vec![
            FieldDecl::new("kids", TyRef::of(trees2)),
            FieldDecl::new("label", str_()),
        ]),
    )
    .unwrap();
    let tree3 = b.reserve("Tree3");
    let trees3 = b.add("[Tree3]", list(tree3));
    b.define(
        tree3,
        record(vec![
            FieldDecl::new("label", str_()),
            FieldDecl::new("kids", TyRef::of(trees3)),
            FieldDecl::new("extra", TyRef::nullable(DescId::INT)),
        ]),
    )
    .unwrap();
    let id_of = |b: &mut DescBuilder, table: &str| {
        b.add(
            format!("id<{table}>"),
            Kind::Id {
                table: table.into(),
                key: IdKey::Generated,
            },
        )
    };
    let post_id = id_of(&mut b, "Post");
    let post_id2 = id_of(&mut b, "Post");
    let user_id = id_of(&mut b, "User");
    let e1 = b.add("E1", error(400, vec![FieldDecl::new("x", int())], "e1"));
    let e2 = b.add("E2", error(400, vec![FieldDecl::new("x", int())], "e2"));
    let plain = |b: &mut DescBuilder, name: &str| {
        b.add(
            name,
            Kind::PlainEnum {
                cases: vec!["a".into(), "b".into()].into(),
            },
        )
    };
    let enum1 = plain(&mut b, "A");
    let enum2 = plain(&mut b, "B");
    let opaque = Kind::Opaque {
        class: OpaqueClass::Data {
            encodable: true,
            constant_time: false,
        },
    };
    let path = b.add("Path", opaque.clone());
    let url = b.add("Url", opaque);
    let t = b.build().expect("the table builds");
    let ids = Ids {
        card,
        proj,
        cards,
        projs,
        deck,
        deck_proj,
        card_map,
        proj_map,
        card_fn,
        proj_fn,
        proj_env,
        card_env,
        card_query,
        proj_query,
        card_stream,
        proj_stream,
        card_opt,
        card_null,
        title_only,
        card_row,
        tree1,
        tree2,
        trees2,
        tree3,
        post_id,
        post_id2,
        user_id,
        e1,
        e2,
        enum1,
        enum2,
        path,
        url,
    };
    (t, ids)
}

/// §5.4(1): two record types with the same fields are one type, whatever
/// the order, and so are the types built from them; §5.11: function types
/// with identical parameter and result types are one type.
#[test]
fn structural_types_are_one_type_all_the_way_down() {
    let (t, x) = table();
    let same = [
        (x.card, x.proj, "a record in two orders"),
        (x.cards, x.projs, "lists of it"),
        (x.deck, x.deck_proj, "a record holding a list of it"),
        (x.card_map, x.proj_map, "maps to it"),
        (x.card_fn, x.proj_fn, "functions taking it"),
        (x.card_query, x.proj_query, "queries of it"),
        (x.card_stream, x.proj_stream, "streams of it"),
        (x.tree1, x.tree2, "a recursive type declared twice"),
        (x.post_id, x.post_id2, "ids of one table"),
    ];
    for (a, b, why) in same {
        assert!(t.same_type(a, b) && t.same_type(b, a), "{why}");
        assert!(
            t.accepts(a, &t[b]) && t.accepts(b, &t[a]),
            "{why}: each accepts the other"
        );
    }
    let different = [
        (x.card, x.card_opt, "an optional field"),
        (x.card, x.card_null, "a nullable field"),
        (
            x.card,
            x.title_only,
            "a missing field (width converts, §5.11 row 8)",
        ),
        (x.card, x.card_row, "a row is not a plain record"),
        (x.tree1, x.tree3, "a recursive type with one more field"),
        (x.post_id, x.user_id, "ids of two tables (§17.4(1))"),
        (x.e1, x.e2, "errors are nominal (§5.7(1))"),
        (x.enum1, x.enum2, "enums are nominal (§5.6(1))"),
        (x.path, x.url, "opaque standard types are nominal"),
        (x.card_env, x.proj_env, "two lambdas' environments"),
        (x.cards, x.card, "a list is not its element"),
        (
            DescId::INT,
            DescId::DECIMAL,
            "int converts to decimal (§5.11 row 4)",
        ),
    ];
    for (a, b, why) in different {
        assert!(!t.same_type(a, b) && !t.same_type(b, a), "{why}");
        assert!(
            !t.accepts(a, &t[b]) && !t.accepts(b, &t[a]),
            "{why}: neither accepts the other"
        );
    }
    // The list inside the recursive type is one type too.
    let Kind::Record { fields, .. } = t[x.tree1].kind() else {
        panic!("Tree is a record");
    };
    let kids1 = fields[1].ty.desc;
    assert!(t.same_type(kids1, x.trees2));
    // Every descriptor is its own type; ids outside the table are none.
    for d in t.iter() {
        assert!(t.same_type(d.id(), d.id()), "{}", d.name());
    }
    assert!(!t.same_type(DescId(100_000), DescId::INT));
    // A closure is accepted by its function type and by every descriptor
    // of that type, not by another function type.
    assert!(t.accepts(x.card_fn, &t[x.proj_env]) && t.accepts(x.proj_fn, &t[x.card_env]));
    assert!(!t.accepts(x.card_fn, &t[x.card]));
}

/// `accepts` lets an object of one descriptor be held where another of its
/// type is declared, and compiled code reads it by the declared one's
/// layout. So one type has one layout, whatever its descriptors: the same
/// words, and each field (found by name) at the same place with the same
/// presence bits. Only the numbering of fields follows each descriptor's
/// own order.
#[test]
fn one_type_has_one_layout() {
    let (t, _) = table();
    let mut pairs = 0;
    for a in t.iter() {
        for b in t.iter() {
            if a.id() == b.id() || !t.same_type(a.id(), b.id()) {
                continue;
            }
            pairs += 1;
            let why = format!("{} and {}", a.name(), b.name());
            assert_eq!(a.repr(), b.repr(), "{why}");
            assert_eq!(a.storage(), b.storage(), "{why}");
            assert_eq!(a.slot(false), b.slot(false), "{why}");
            assert_eq!(a.slot(true), b.slot(true), "{why}");
            assert_eq!(a.release(), b.release(), "{why}");
            match (a.fields_layout(), b.fields_layout()) {
                (None, None) => assert_eq!(a.body(), b.body(), "{why}"),
                (Some(la), Some(lb)) => {
                    assert_eq!(la.size(), lb.size(), "{why}");
                    assert_eq!(la.refs(), lb.refs(), "{why}");
                    assert_eq!(la.bit_count(), lb.bit_count(), "{why}");
                    assert_eq!(la.aux_bits(), lb.aux_bits(), "{why}");
                    assert_eq!(la.bitmap_words(), lb.bitmap_words(), "{why}");
                    assert_eq!(a.field_decls().len(), b.field_decls().len(), "{why}");
                    for (i, f) in a.field_decls().iter().enumerate() {
                        let j = b.field_index(&f.name).expect("the same field names");
                        assert_eq!(la.field(i), lb.field(j), "{why}: field {}", f.name);
                    }
                }
                _ => panic!("{why}: one has fields and the other not"),
            }
        }
    }
    assert!(pairs >= 18, "the fixture has same-type pairs: {pairs}");
}

/// The defect the review found: a valid program builds a `[{ id, title }]`
/// for a static type `[Card]`, stores a projection where a `Card` is
/// declared, and passes one to a `(Card) -> int`. All of these must work.
#[test]
fn nested_structural_values_are_stored_returned_and_passed() {
    let (t, x) = table();
    let arena = TestArena::new();
    let mut host = arena.host(&t).with_call(Box::new(|_, args| {
        TestReply::Done(Value::Scalar(Scalar::Int(args.len() as i64)))
    }));
    let mut cx = NativeCx::new(&mut host);
    let title = NewObj::byte_string(&mut cx, &t[DescId::STR], b"T").unwrap();
    let mut p = NewObj::fields(&mut cx, &t[x.proj]).unwrap();
    p.set_scalar(0, Scalar::Int(7)).unwrap();
    p.set(1, title).unwrap();
    let p = p.finish().unwrap();

    // An element of a `[Card]`.
    let mut l = NewObj::list(&mut cx, &t[x.cards], 1).unwrap();
    l.push(p.clone()).unwrap();
    let cards = l.finish().unwrap();
    // A list of projections where `[Card]` is declared: a field and a result.
    let mut l = NewObj::list(&mut cx, &t[x.projs], 1).unwrap();
    l.push(p.clone()).unwrap();
    let projs = l.finish().unwrap();
    let mut d = NewObj::fields(&mut cx, &t[x.deck]).unwrap();
    d.set(0, projs.clone()).unwrap();
    let deck = d.finish().unwrap();
    assert!(
        deck.val()
            .field(0)
            .unwrap()
            .as_obj()
            .unwrap()
            .ptr_eq(projs.val())
    );
    let mut out = [Word::ZERO];
    let mut r = Results::new(&mut out, ResultShape::Value(Slot::REF)).expecting(&t, x.cards);
    r.put(projs.clone()).unwrap();
    let mut out = [Word::ZERO];
    let mut r = Results::new(&mut out, ResultShape::Value(Slot::REF)).expecting(&t, x.projs);
    r.put(cards.clone()).unwrap();
    // A closure on projections where `(Card) -> int` is declared.
    let env = NewObj::closure(&mut cx, &t[x.proj_env], 3)
        .unwrap()
        .finish()
        .unwrap();
    let mut out = [Word::ZERO];
    let mut r = Results::new(&mut out, ResultShape::Value(Slot::REF)).expecting(&t, x.card_fn);
    r.put(env.clone()).unwrap();
    // Calling a `(Card) -> int` closure with a projection.
    let card_env = NewObj::closure(&mut cx, &t[x.card_env], 4)
        .unwrap()
        .finish()
        .unwrap();
    assert!(matches!(
        cx.call_fn(CallArg::owned(&card_env), &[CallArg::owned(&p)]),
        Ok(Called::Done(Value::Scalar(Scalar::Int(1))))
    ));
    assert!(matches!(
        cx.call_fn(CallArg::owned(&env), &[CallArg::owned(&p)]),
        Ok(Called::Done(Value::Scalar(Scalar::Int(1))))
    ));
    // Types that differ are still refused.
    let only = NewObj::fields(&mut cx, &t[x.title_only]);
    let mut only = only.unwrap();
    only.set(
        0,
        NewObj::byte_string(&mut cx, &t[DescId::STR], b"x").unwrap(),
    )
    .unwrap();
    let only = only.finish().unwrap();
    let mut l = NewObj::list(&mut cx, &t[x.cards], 1).unwrap();
    assert_eq!(
        l.push(only.clone()),
        Err(ryo_rt::abi::WriteError::WrongType)
    );
    assert!(matches!(
        cx.call_fn(CallArg::owned(&card_env), &[CallArg::owned(&only)]),
        Err(ryo_rt::abi::WriteError::WrongType)
    ));
}

/// Building is deterministic, type classes included.
#[test]
fn type_classes_are_deterministic() {
    let (a, _) = table();
    let (b, _) = table();
    assert_eq!(a, b);
}

/// A table whose shapes are all distinct, a long chain, and a cycle of
/// many records each naming the next: classes are found for each.
#[test]
fn chains_and_cycles() {
    let mut b = DescBuilder::new();
    // [[[...[int]...]]] twice: 50 levels each.
    let mut l1 = DescId::INT;
    let mut l2 = DescId::INT;
    for i in 0..50 {
        l1 = b.add(format!("l1 {i}"), list(l1));
        l2 = b.add(format!("l2 {i}"), list(l2));
    }
    let mut l3 = DescId::DECIMAL;
    for i in 0..50 {
        l3 = b.add(format!("l3 {i}"), list(l3));
    }
    // Two cycles of 20 records, R_i { next: R_(i+1 mod 20), v: int }, one
    // with the fields in the other order.
    let cycle = |b: &mut DescBuilder, tag: &str, flip: bool| {
        let ids: Vec<DescId> = (0..20).map(|i| b.reserve(format!("{tag}{i}"))).collect();
        for i in 0..20 {
            let next = FieldDecl::new("next", TyRef::nullable(ids[(i + 1) % 20]));
            let v = FieldDecl::new("v", int());
            let fields = if flip { vec![v, next] } else { vec![next, v] };
            b.define(ids[i], record(fields)).unwrap();
        }
        ids
    };
    let c1 = cycle(&mut b, "a", false);
    let c2 = cycle(&mut b, "b", true);
    let t = b.build().unwrap();
    assert!(t.same_type(l1, l2));
    assert!(!t.same_type(l1, l3), "the innermost element differs");
    for i in 0..20 {
        for j in 0..20 {
            assert!(t.same_type(c1[i], c2[j]) && t.same_type(c1[i], c1[j]));
        }
    }
}

// ------------------------------------------------------------- Error

fn error_table() -> (DescTable, DescId, DescId, DescId, DescId, DescId) {
    let mut b = DescBuilder::new();
    let not_found = b.add(
        "NotFound",
        error(404, vec![FieldDecl::new("what", str_())], "not found"),
    );
    let conflict = b.add(
        "Conflict",
        error(
            409,
            vec![
                FieldDecl::new("field", TyRef::nullable(DescId::STR)),
                FieldDecl::new("message", str_()),
            ],
            "conflict",
        ),
    );
    let errors = b.add("[Error]", list(DescId::ERROR));
    let holder = b.add(
        "{ last: Error, maybe: Error? }",
        record(vec![
            FieldDecl::new("last", TyRef::of(DescId::ERROR)),
            FieldDecl::new("maybe", TyRef::nullable(DescId::ERROR)),
        ]),
    );
    // §9.3(1): `Fault` has `name` and `message` and is not an `Error`.
    let fault = b.add(
        "Fault",
        record(vec![
            FieldDecl::new("name", str_()),
            FieldDecl::new("message", str_()),
        ]),
    );
    (
        b.build().unwrap(),
        not_found,
        conflict,
        errors,
        holder,
        fault,
    )
}

/// §5.11, row 9 (`R-5.11-T1-9`): only an error value itself may stand
/// where `Error` is expected. A list, map, record or function built from a
/// declared error type is a different type from the same built from
/// `Error`.
#[test]
fn error_is_not_assignable_inside_a_type() {
    let mut b = DescBuilder::new();
    let nf = b.add(
        "NotFound",
        error(404, vec![FieldDecl::new("what", str_())], "not found"),
    );
    let pairs = [
        (list(DescId::ERROR), list(nf), "lists"),
        (
            Kind::Map {
                key: str_(),
                value: TyRef::of(DescId::ERROR),
            },
            Kind::Map {
                key: str_(),
                value: TyRef::of(nf),
            },
            "maps",
        ),
        (
            record(vec![FieldDecl::new("last", TyRef::of(DescId::ERROR))]),
            record(vec![FieldDecl::new("last", TyRef::of(nf))]),
            "records",
        ),
        (
            func(vec![], Ret::Value(TyRef::of(DescId::ERROR))),
            func(vec![], Ret::Value(TyRef::of(nf))),
            "function results",
        ),
        (
            func(vec![TyRef::of(DescId::ERROR)], Ret::Void),
            func(vec![TyRef::of(nf)], Ret::Void),
            "function parameters",
        ),
    ];
    let ids: Vec<(DescId, DescId, &str)> = pairs
        .into_iter()
        .enumerate()
        .map(|(i, (of_error, of_nf, why))| {
            (
                b.add(format!("of Error {i}"), of_error),
                b.add(format!("of NotFound {i}"), of_nf),
                why,
            )
        })
        .collect();
    let t = b.build().unwrap();
    assert!(t.accepts(DescId::ERROR, &t[nf]), "the value itself");
    for (of_error, of_nf, why) in ids {
        assert!(!t.same_type(of_error, of_nf), "{why}");
        assert!(
            !t.accepts(of_error, &t[of_nf]) && !t.accepts(of_nf, &t[of_error]),
            "{why}: neither accepts the other"
        );
    }
}

/// A `str` object holding `s`.
fn text<'r>(cx: &mut NativeCx<'_, 'r>, t: &'r DescTable, s: &str) -> Owned<'r> {
    NewObj::byte_string(cx, &t[DescId::STR], s.as_bytes()).unwrap()
}

/// §5.7(4), §5.14: the standard type `Error` is a built-in descriptor.
#[test]
fn the_standard_type_error() {
    let (t, ..) = error_table();
    let e = &t[DescId::ERROR];
    assert_eq!(e.name(), "Error");
    assert_eq!(e.kind(), &Kind::AnyError);
    assert_eq!(e.slot(false), Slot::REF, "a reference to an error object");
    assert_eq!(e.body(), &Body::Abstract, "it never appears in a header");
    assert_eq!(e.release(), &Release::Abstract);
    assert!(e.is_data(), "errors are data (§6.1)");
    assert_eq!(e.compare(), Compare::Fields, "§6.3: record, row, error");
    assert!(e.hashable() && !e.ordered());
    assert!(
        e.error().is_none(),
        "the common fields come from the object"
    );
}

/// §5.11 row 9 and §9.4(1): an error of every declared type may be held as
/// `Error`: in a list, a field and a result, and passed to a function.
#[test]
fn every_error_type_is_an_error() {
    let (t, not_found, conflict, errors, holder, fault) = error_table();
    assert!(t.accepts(DescId::ERROR, &t[not_found]));
    assert!(t.accepts(DescId::ERROR, &t[conflict]));
    assert!(t.accepts(DescId::ERROR, &t[DescId::ERROR]));
    assert!(
        !t.accepts(DescId::ERROR, &t[fault]),
        "a fault is not an error"
    );
    assert!(!t.accepts(DescId::ERROR, &t[DescId::STR]));
    assert!(
        !t.accepts(not_found, &t[conflict]),
        "but errors stay nominal"
    );
    assert!(
        !t.accepts(not_found, &t[DescId::ERROR]),
        "never the reverse"
    );

    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let mut nf = NewObj::fields(&mut cx, &t[not_found]).unwrap();
    nf.set(0, text(&mut cx, &t, "user")).unwrap();
    let nf = nf.finish().unwrap();
    let mut cf = NewObj::fields(&mut cx, &t[conflict]).unwrap();
    cf.set_null(0).unwrap();
    cf.set(1, text(&mut cx, &t, "taken")).unwrap();
    let cf = cf.finish().unwrap();
    let ff = {
        let mut f = NewObj::fields(&mut cx, &t[fault]).unwrap();
        f.set(0, text(&mut cx, &t, "overflow")).unwrap();
        f.set(1, text(&mut cx, &t, "int addition")).unwrap();
        f.finish().unwrap()
    };

    // `var errs: [Error] = []; errs.push(x)` for two error types.
    let mut l = NewObj::list(&mut cx, &t[errors], 3).unwrap();
    l.push(nf.clone()).unwrap();
    l.push(cf.clone()).unwrap();
    assert_eq!(l.push(ff.clone()), Err(ryo_rt::abi::WriteError::WrongType));
    let errs = l.finish().unwrap();
    let read: Vec<_> = (0..2)
        .map(|i| {
            let v = errs.val().list_get(i).unwrap().as_obj().unwrap();
            let info = v.desc().error().unwrap();
            (info.name, info.status, v.error_message().unwrap())
        })
        .collect();
    assert_eq!(
        read,
        vec![("NotFound", 404, "not found"), ("Conflict", 409, "taken")],
        "§5.7(2): the default message, or the declared field"
    );
    assert_eq!(ff.val().error_message(), None, "a fault is not an error");

    // A field of type `Error`, and one of type `Error?`.
    let mut h = NewObj::fields(&mut cx, &t[holder]).unwrap();
    h.set(0, cf.clone()).unwrap();
    h.set_null(1).unwrap();
    let h = h.finish().unwrap();
    assert!(h.val().field(0).unwrap().as_obj().unwrap().ptr_eq(cf.val()));
    let mut h2 = NewObj::fields(&mut cx, &t[holder]).unwrap();
    assert_eq!(
        h2.set(0, ff.clone()),
        Err(ryo_rt::abi::WriteError::WrongType)
    );
    h2.set(0, nf.clone()).unwrap();
    h2.set(1, cf.clone()).unwrap();
    let _complete = h2.finish().unwrap();

    // A result of type `Error`.
    let mut out = [Word::ZERO];
    let mut r = Results::new(&mut out, ResultShape::Value(Slot::REF)).expecting(&t, DescId::ERROR);
    r.put(nf.clone()).unwrap();
    let mut out = [Word::ZERO];
    let mut r = Results::new(&mut out, ResultShape::Value(Slot::REF)).expecting(&t, DescId::ERROR);
    assert_eq!(r.put(ff), Err(ryo_rt::abi::WriteError::WrongType));
}

/// A function taking an `Error` is called with any error (§9.4(1) binds a
/// caught error with type `Error`).
#[test]
fn errors_are_passed_as_error() {
    let mut b = DescBuilder::new();
    let not_found = b.add(
        "NotFound",
        error(404, vec![FieldDecl::new("what", str_())], "not found"),
    );
    let handler = b.add(
        "(Error) -> int",
        func(vec![TyRef::of(DescId::ERROR)], Ret::Value(int())),
    );
    let env = b.add(
        "env of a handler",
        Kind::Closure {
            function: handler,
            captures: Box::new([]),
        },
    );
    let t = b.build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&t).with_call(Box::new(|_, args| {
        TestReply::Done(Value::Scalar(Scalar::Int(
            (args[0].as_ptr() as usize != 0) as i64,
        )))
    }));
    let mut cx = NativeCx::new(&mut host);
    let mut nf = NewObj::fields(&mut cx, &t[not_found]).unwrap();
    nf.set(
        0,
        NewObj::byte_string(&mut cx, &t[DescId::STR], b"x").unwrap(),
    )
    .unwrap();
    let nf = nf.finish().unwrap();
    let f = NewObj::closure(&mut cx, &t[env], 0)
        .unwrap()
        .finish()
        .unwrap();
    assert!(matches!(
        cx.call_fn(CallArg::owned(&f), &[CallArg::owned(&nf)]),
        Ok(Called::Done(Value::Scalar(Scalar::Int(1))))
    ));
    let s = NewObj::byte_string(&mut cx, &t[DescId::STR], b"no").unwrap();
    assert!(matches!(
        cx.call_fn(CallArg::owned(&f), &[CallArg::owned(&s)]),
        Err(ryo_rt::abi::WriteError::WrongType)
    ));
}

/// An error whose `message` field names a second `str` descriptor builds,
/// takes a `str` object of the built-in descriptor (one type), and reads
/// back through `Val::error_message`.
#[test]
fn an_error_message_of_a_second_str_descriptor() {
    let mut b = DescBuilder::new();
    let str2 = b.add("str (a second descriptor)", Kind::Str);
    let invalid = b.add(
        "Invalid",
        error(
            422,
            vec![FieldDecl::new("message", TyRef::of(str2))],
            "invalid",
        ),
    );
    let t = b.build().unwrap();
    let arena = TestArena::new();
    let mut host = arena.host(&t);
    let mut cx = NativeCx::new(&mut host);
    let mut e = NewObj::fields(&mut cx, &t[invalid]).unwrap();
    e.set(0, text(&mut cx, &t, "too long")).unwrap();
    let e = e.finish().unwrap();
    assert_eq!(e.val().error_message(), Some("too long"));
    assert!(t.accepts(DescId::ERROR, e.val().desc()));
}
