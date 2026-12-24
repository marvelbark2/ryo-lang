//! The rules of the type table: identity and writing (§5.4, §5.5), declared
//! types and their contents, substitution, kind and encodability (§6.1), the
//! printed form, and moving types between tables.

#![forbid(unsafe_code)]

use ryo_sema::ty::{
    CaseDecl, Column, ColumnKind, Condition, Contents, DeclKind, DefId, Encoding, EntryRef,
    ErrorDecl, Field, FloatBits, INSTANCE_LIMIT, Id, IdMap, Invariant, Kind, LibraryPart, MapIds,
    Merge, Number, OpaqueDecl, ParamOwner, Presence, RecordDecl, Scalar, SiteId, TableDecl,
    TableKey, Ty, TyKind, TypeParam, Types,
};
use std::panic::resume_unwind;
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

/// Runs `test` on a thread of its own, and fails if that takes much longer than
/// it can: work without an end is a failure like others.
fn in_time(test: fn()) {
    let (done, is_done) = mpsc::channel();
    let thread = thread::spawn(move || {
        test();
        done.send(()).expect("somebody waits for it");
    });
    match is_done.recv_timeout(Duration::from_secs(20)) {
        Ok(()) => {}
        Err(mpsc::RecvTimeoutError::Timeout) => panic!("there is no end to it"),
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            resume_unwind(thread.join().expect_err("it has not said that it is done"));
        }
    }
}

fn declare(types: &mut Types, name: &str, kind: DeclKind, params: &[&str]) -> DefId {
    let def = types.add_def(name);
    types.declare(def, kind, name, params);
    def
}

fn fields(types: &mut Types, list: &[(&str, Ty)]) -> Ty {
    let list: Vec<Field> = list
        .iter()
        .map(|&(name, ty)| Field::required(types.name(name), ty))
        .collect();
    types.record(&list)
}

fn record(types: &mut Types, name: &str, list: &[(&str, Ty)]) -> DefId {
    let def = declare(types, name, DeclKind::Record, &[]);
    let fields = fields(types, list);
    types.set_contents(
        def,
        Contents::Record(RecordDecl {
            fields,
            invariants: Vec::new(),
        }),
    );
    def
}

fn table(types: &mut Types, name: &str, columns: &[(&str, Ty)]) -> DefId {
    let def = declare(types, name, DeclKind::Table, &[]);
    let columns = columns
        .iter()
        .map(|&(name, ty)| Column {
            name: types.name(name),
            ty,
            kind: ColumnKind::Stored,
            default: None,
            unique: false,
            stored_name: None,
        })
        .collect();
    types.set_contents(
        def,
        Contents::Table(TableDecl {
            stored_name: None,
            key: TableKey::Generated,
            columns,
            many: Vec::new(),
            uniques: Vec::new(),
            indexes: Vec::new(),
            policies: Vec::new(),
            invariants: Vec::new(),
        }),
    );
    def
}

fn opaque(types: &mut Types, name: &str, params: &[&str], kind: Kind, encodable: bool) -> DefId {
    let def = declare(types, name, DeclKind::Opaque, params);
    types.set_contents(
        def,
        Contents::Opaque(OpaqueDecl {
            kind,
            encodable,
            fields: None,
        }),
    );
    def
}

fn int_range(low: i64, high: i64, inclusive: bool) -> Condition {
    Condition::Range {
        low: Some(Number::Int(low)),
        high: Some(Number::Int(high)),
        inclusive,
    }
}

fn names(types: &Types, ty: Ty) -> Vec<&str> {
    types
        .fields(ty)
        .expect("a type with fields")
        .iter()
        .map(|f| types.text(f.name))
        .collect()
}

#[test]
fn the_constants_are_what_their_names_say() {
    let types = Types::new();
    for scalar in Scalar::ALL {
        assert_eq!(types.kind(scalar.ty()), TyKind::Scalar(scalar));
        assert_eq!(types.show(scalar.ty()).to_string(), scalar.name());
    }
    assert_eq!(types.kind(Ty::SECRET), TyKind::Scalar(Scalar::Secret));
    assert_eq!(types.kind(Ty::VOID), TyKind::Void);
    let made_by_the_compiler = [Ty::NEVER, Ty::NULL, Ty::ERROR, Ty::PLACEHOLDER];
    for (n, &a) in made_by_the_compiler.iter().enumerate() {
        assert_eq!(types.identity(a).as_ty(), a);
        assert!(
            made_by_the_compiler[n + 1..]
                .iter()
                .all(|&b| !types.same(a, b))
        );
    }
}

#[test]
fn records_are_one_type_whatever_their_name_order_and_defaults() {
    let mut types = Types::new();
    let site = types.add_site("Point.y");
    let default = types.site_use(site, &[]);
    let (x, y) = (types.name("x"), types.name("y"));
    let point = declare(&mut types, "Point", DeclKind::Record, &[]);
    let written = types.record(&[
        Field::required(y, Ty::INT),
        Field::defaulted(x, Ty::STR, default),
    ]);
    types.set_contents(
        point,
        Contents::Record(RecordDecl {
            fields: written,
            invariants: vec![],
        }),
    );
    let point = types.declared(point, &[]);
    let plain = types.record(&[Field::required(x, Ty::STR), Field::required(y, Ty::INT)]);
    assert!(types.settle().is_empty());

    assert_ne!(point, written);
    assert_ne!(written, plain);
    assert!(types.same(point, written) && types.same(written, plain));
    assert_eq!(
        names(&types, point),
        ["y", "x"],
        "the writing keeps its order"
    );
    assert_eq!(
        types.field(point, x).unwrap().presence(),
        Presence::Default(default)
    );

    // Inside other types too.
    let (a, b) = (types.list(point), types.list(plain));
    let (a, b) = (
        types.function(&[a], Ty::VOID),
        types.function(&[b], Ty::VOID),
    );
    assert_ne!(a, b);
    assert!(types.same(a, b));

    // Optional, missing, further and other fields make other types.
    let optional = types.record(&[Field::required(x, Ty::STR), Field::optional(y, Ty::INT)]);
    let fewer = types.record(&[Field::required(x, Ty::STR)]);
    let other = types.record(&[Field::required(x, Ty::STR), Field::required(y, Ty::FLOAT)]);
    assert!(
        [optional, fewer, other]
            .iter()
            .all(|&ty| !types.same(ty, plain))
    );
}

#[test]
fn a_nullable_type_is_nullable_once() {
    let mut types = Types::new();
    let once = types.nullable(Ty::INT);
    assert_eq!(types.nullable(once), once);

    // Through an alias, and by substitution.
    let maybe = declare(&mut types, "Maybe", DeclKind::Alias, &["T"]);
    let param = types.decl_param(maybe, 0);
    let target = types.nullable(param);
    types.set_contents(maybe, Contents::Alias(target));
    let early = types.declared(maybe, &[Ty::INT]);
    let early = types.nullable(early);
    types.settle();
    let of_int = types.declared(maybe, &[Ty::INT]);
    let of_nullable = types.declared(maybe, &[once]);
    assert_eq!(types.nullable(of_int), of_int);
    assert!(
        [early, of_int, of_nullable]
            .iter()
            .all(|&ty| types.same(ty, once))
    );
    assert_eq!(
        types.substitute(target, ParamOwner::Def(maybe), &[once]),
        once
    );
    assert_eq!(types.without_null(early), Ty::INT);
    assert!(types.is_nullable(of_int) && !types.is_nullable(Ty::INT));
}

#[test]
fn conditions_are_a_set_and_are_not_merged() {
    let mut types = Types::new();
    let closed = types.refined(Ty::INT, &[int_range(1, 9, true)]);
    let open = types.refined(Ty::INT, &[int_range(1, 10, false)]);
    assert!(!types.same(closed, open));
    assert!(!types.same(closed, Ty::INT));

    let both = types.refined(Ty::INT, &[int_range(1, 9, true), int_range(1, 10, false)]);
    let turned = types.refined(Ty::INT, &[int_range(1, 10, false), int_range(1, 9, true)]);
    let again = types.refined(closed, &[int_range(1, 10, false)]);
    let twice = types.refined(again, &[int_range(1, 9, true)]);
    assert!(
        [turned, again, twice]
            .iter()
            .all(|&ty| types.same(ty, both))
    );
    assert_eq!(types.conditions(twice).len(), 2);
    assert_eq!(types.base(twice), Ty::INT);
    assert_eq!(types.refined(Ty::INT, &[]), Ty::INT);

    let half = Number::Float(FloatBits::new(0.5).unwrap());
    let long = types.name("[a-z]+");
    let kinds = [
        Condition::Range {
            low: Some(half),
            high: None,
            inclusive: true,
        },
        Condition::Count {
            low: None,
            high: Some(80),
            inclusive: true,
        },
        Condition::Scale(2),
        Condition::Pattern(long),
    ];
    let shown: Vec<String> = kinds
        .iter()
        .map(|&condition| {
            let ty = types.refined(Ty::STR, &[condition]);
            types.show(ty).to_string()
        })
        .collect();
    assert_eq!(
        shown,
        [
            "str(0.5f..)",
            "str(..80)",
            "str(scale: 2)",
            "str(re\"[a-z]+\")"
        ]
    );
    assert_eq!(FloatBits::new(-0.0), FloatBits::new(0.0));
    assert_eq!(FloatBits::new(f64::NAN), None);
}

#[test]
fn one_line_with_the_same_arguments_is_one_invariant() {
    let mut types = Types::new();
    let mut make = |name: &str| {
        let def = declare(&mut types, name, DeclKind::Record, &["T"]);
        let param = types.decl_param(def, 0);
        let fields = fields(&mut types, &[("low", param), ("high", param)]);
        let site = types.add_site(&format!("{name}.require"));
        let invariants = vec![Invariant {
            site,
            message: "low first".into(),
        }];
        types.set_contents(def, Contents::Record(RecordDecl { fields, invariants }));
        def
    };
    let (span, gap) = (make("Span"), make("Gap"));
    types.settle();
    let int = types.declared(span, &[Ty::INT]);
    let date = types.declared(span, &[Ty::DATE]);
    let other = types.declared(gap, &[Ty::INT]);
    let plain = fields(&mut types, &[("high", Ty::INT), ("low", Ty::INT)]);
    assert!(!types.same(int, date) && !types.same(int, other) && !types.same(int, plain));
    assert!(types.same(types.base(int), plain));
    assert_eq!(types.conditions(int).len(), 1);

    let named = declare(&mut types, "Named", DeclKind::Alias, &[]);
    types.set_contents(named, Contents::Alias(int));
    let named = types.declared(named, &[]);
    types.settle();
    assert!(types.same(named, int));

    // Two uses of one line are a set too, whichever was named first.
    let site = types.add_site("line");
    let [of_str, of_int] = [Ty::STR, Ty::INT].map(|arg| {
        let line = types.site_use(site, &[arg]);
        Condition::Invariant(line)
    });
    let one = types.refined(plain, &[of_str, of_int]);
    let two = types.refined(plain, &[of_int, of_str]);
    assert!(types.same(one, two));
    assert_eq!(types.conditions(one).len(), 2);
}

#[test]
fn enums_errors_rows_and_opaque_types_are_known_by_declaration_at_any_time() {
    let mut types = Types::new();
    let form = declare(&mut types, "Form", DeclKind::Opaque, &["T"]);
    let color = declare(&mut types, "Color", DeclKind::Enum, &[]);
    let shade = declare(&mut types, "Shade", DeclKind::Enum, &[]);
    let gone = declare(&mut types, "Gone", DeclKind::Error, &[]);
    let book = declare(&mut types, "Book", DeclKind::Table, &[]);
    let pair = declare(&mut types, "Pair", DeclKind::Record, &[]);
    let [color, shade, gone, book] = [color, shade, gone, book].map(|d| types.declared(d, &[]));
    assert!(!types.same(color, shade) && !types.same(gone, book));
    let id = types.id(book);
    let of_id = types.declared(form, &[id]);
    assert!(types.try_identity(of_id).is_some());

    // A record type and what holds it wait for its contents.
    let pair_ty = types.declared(pair, &[]);
    let of_pair = types.declared(form, &[pair_ty]);
    let list = types.list(pair_ty);
    assert!(
        [pair_ty, of_pair, list]
            .iter()
            .all(|&ty| types.try_identity(ty).is_none())
    );
    for (def, contents) in [
        (
            form,
            Contents::Opaque(OpaqueDecl {
                kind: Kind::Data,
                encodable: false,
                fields: None,
            }),
        ),
        (pair, Contents::Alias(Ty::INT)),
    ] {
        if def == form {
            types.set_contents(def, contents);
        }
    }
    let plain = fields(&mut types, &[("a", Ty::INT)]);
    types.set_contents(
        pair,
        Contents::Record(RecordDecl {
            fields: plain,
            invariants: vec![],
        }),
    );
    for (n, ty) in [color, shade].into_iter().enumerate() {
        let TyKind::Declared(def, _) = types.kind(ty) else {
            panic!()
        };
        let payload = types.record(&[]);
        let name = types.name(&format!("c{n}"));
        types.set_contents(def, Contents::Enum(vec![CaseDecl { name, payload }]));
    }
    let TyKind::Declared(gone, _) = types.kind(gone) else {
        panic!()
    };
    types.set_contents(
        gone,
        Contents::Error(ErrorDecl {
            status: 410,
            fields: plain,
        }),
    );
    let TyKind::Declared(book, _) = types.kind(book) else {
        panic!()
    };
    types.set_contents(
        book,
        Contents::Table(TableDecl {
            stored_name: None,
            key: TableKey::Generated,
            columns: vec![],
            many: vec![],
            uniques: vec![],
            indexes: vec![],
            policies: vec![],
            invariants: vec![],
        }),
    );
    types.settle();
    let plain_list = types.list(plain);
    let of_plain = types.declared(form, &[plain]);
    assert!(types.same(list, plain_list) && types.same(of_pair, of_plain));
    assert!(types.is_plain_enum(color));
}

#[test]
#[should_panic(expected = "before its contents are settled")]
fn an_identity_that_is_not_known_is_not_made_up() {
    let mut types = Types::new();
    let def = declare(&mut types, "Later", DeclKind::Record, &[]);
    let ty = types.declared(def, &[]);
    let _ = types.identity(ty);
}

#[test]
fn a_record_type_that_reaches_itself_is_known_by_its_declaration() {
    let mut types = Types::new();
    let make = |types: &mut Types, name: &str| {
        let def = declare(types, name, DeclKind::Record, &[]);
        let ty = types.declared(def, &[]);
        let (list, map) = (types.list(ty), types.map(Ty::STR, ty));
        let next = types.nullable(ty);
        let fields = fields(
            types,
            &[
                ("next", next),
                ("all", list),
                ("by_name", map),
                ("n", Ty::INT),
            ],
        );
        types.set_contents(
            def,
            Contents::Record(RecordDecl {
                fields,
                invariants: vec![],
            }),
        );
        (def, ty)
    };
    let (node, node_ty) = make(&mut types, "Node");
    let (_, twin_ty) = make(&mut types, "Twin");
    // Three declarations, one of them an alias, that lead to each other.
    let folder = declare(&mut types, "Folder", DeclKind::Record, &[]);
    let entries = declare(&mut types, "Entries", DeclKind::Alias, &[]);
    let file = record(&mut types, "File", &[("size", Ty::INT)]);
    let folder_ty = types.declared(folder, &[]);
    let entries_ty = types.declared(entries, &[]);
    let list = types.list(folder_ty);
    types.set_contents(entries, Contents::Alias(list));
    let inner = fields(&mut types, &[("entries", entries_ty)]);
    types.set_contents(
        folder,
        Contents::Record(RecordDecl {
            fields: inner,
            invariants: vec![],
        }),
    );
    assert!(types.settle().is_empty());

    assert!(types.is_recursive(node) && types.is_recursive(folder));
    assert!(!types.is_recursive(file) && !types.is_recursive(entries));
    assert!(!types.same(node_ty, twin_ty));
    assert!(
        types.same(entries_ty, list),
        "an alias in the cycle is still an alias"
    );
    assert_eq!(
        types.show(types.identity(node_ty).as_ty()).to_string(),
        "<rec Node>"
    );
    let next = types.name("next");
    let next = types
        .field(types.identity(node_ty).as_ty(), next)
        .unwrap()
        .ty;
    assert_eq!(types.without_null(next), node_ty);
    assert_eq!(types.value_kind(node_ty).answer, Kind::Data);
    assert_eq!(types.encoding(folder_ty).answer, Encoding::Yes);
}

#[test]
fn a_type_that_names_itself_with_other_arguments_ends() {
    in_time(|| {
        let mut types = Types::new();
        let nest = declare(&mut types, "Nest", DeclKind::Record, &["T"]);
        let param = types.decl_param(nest, 0);
        let deeper = types.list(param);
        let deeper = types.declared(nest, &[deeper]);
        let deeper = types.nullable(deeper);
        let inner = fields(&mut types, &[("value", param), ("deeper", deeper)]);
        types.set_contents(
            nest,
            Contents::Record(RecordDecl {
                fields: inner,
                invariants: vec![],
            }),
        );
        types.settle();
        let mut ty = types.declared(nest, &[Ty::INT]);
        assert_eq!(types.value_kind(ty).answer, Kind::Data);
        assert_eq!(types.encoding(ty).answer, Encoding::Yes);
        let secret = types.declared(nest, &[Ty::SECRET]);
        assert_eq!(types.encoding(secret).answer, Encoding::Secret);
        let name = types.name("deeper");
        for _ in 0..5 {
            ty = types.without_null(types.field(ty, name).unwrap().ty);
            types.expand(ty);
        }
        assert_eq!(types.show(ty).to_string(), "Nest<[[[[[int]]]]]>");

        // The same declaration twice with different arguments is no such case.
        let both = declare(&mut types, "Both", DeclKind::Record, &["T"]);
        let one = declare(&mut types, "One", DeclKind::Record, &["T"]);
        let of_one = types.decl_param(one, 0);
        let inner = fields(&mut types, &[("it", of_one)]);
        types.set_contents(
            one,
            Contents::Record(RecordDecl {
                fields: inner,
                invariants: vec![],
            }),
        );
        let param = types.decl_param(both, 0);
        let list = types.list(param);
        let (a, b) = (types.declared(one, &[param]), types.declared(one, &[list]));
        let (a_in_a, _) = (types.declared(one, &[a]), b);
        let inner = fields(&mut types, &[("a", a), ("b", b), ("c", a_in_a)]);
        types.set_contents(
            both,
            Contents::Record(RecordDecl {
                fields: inner,
                invariants: vec![],
            }),
        );
        types.settle();
        let ty = types.declared(both, &[Ty::INT]);
        let all: Vec<Ty> = types.fields(ty).unwrap().iter().map(|f| f.ty).collect();
        let inside: Vec<String> = all
            .iter()
            .map(|&ty| types.show(types.fields(ty).unwrap()[0].ty).to_string())
            .collect();
        assert_eq!(inside, ["int", "[int]", "One<int>"]);
    });
}

/// Declares a record type with type parameters. `make` gets the parameters.
fn generic(
    types: &mut Types,
    name: &str,
    params: &[&str],
    make: impl FnOnce(&mut Types, DefId, &[Ty]) -> Contents,
    kind: DeclKind,
) -> DefId {
    let def = declare(types, name, kind, params);
    let params: Vec<Ty> = (0..params.len())
        .map(|n| types.decl_param(def, u32::try_from(n).unwrap()))
        .collect();
    let contents = make(types, def, &params);
    types.set_contents(def, contents);
    def
}

fn body(types: &mut Types, list: &[(&str, Ty)]) -> Contents {
    let fields = fields(types, list);
    Contents::Record(RecordDecl {
        fields,
        invariants: Vec::new(),
    })
}

/// Reads all that the reading methods lead to from `root`: every field and
/// payload, of the type as written, of its identity and of its base. The
/// number of types met is returned.
fn read_all(types: &Types, root: Ty) -> usize {
    let mut seen = std::collections::BTreeSet::new();
    let mut stack = vec![root];
    while let Some(ty) = stack.pop() {
        if !seen.insert(ty) {
            continue;
        }
        assert!(seen.len() < 10_000, "no end below {}", types.show(root));
        let identity = types.identity(ty).as_ty();
        stack.extend([
            identity,
            types.base(ty),
            types.resolve(ty),
            types.without_null(ty),
        ]);
        types.each_part(ty, &mut |part| stack.push(part));
        let written = types.fields(ty);
        assert_eq!(
            written.map(<[Field]>::len),
            types.fields(identity).map(<[Field]>::len),
            "the fields of {}",
            types.show(ty)
        );
        stack.extend(written.unwrap_or_default().iter().map(|field| field.ty));
        for case in 0..u32::try_from(types.cases(ty).map_or(0, <[CaseDecl]>::len)).unwrap() {
            let payload = types.payload(ty, case).expect("a payload");
            assert_eq!(payload.len(), types.payload(identity, case).unwrap().len());
            stack.extend(payload.iter().map(|field| field.ty));
        }
    }
    seen.len()
}

/// Declared types with type parameters that name each other and themselves.
struct Shapes {
    person: DefId,
    tree: DefId,
    node: DefId,
    maybe: DefId,
    page: DefId,
    even: DefId,
}

fn shapes(types: &mut Types) -> Shapes {
    let person = record(types, "Person", &[("name", Ty::STR), ("born", Ty::DATE)]);
    let tree = generic(
        types,
        "Tree",
        &["T"],
        |types, tree, p| {
            let below = types.declared(tree, p);
            let below = types.list(below);
            body(types, &[("value", p[0]), ("children", below)])
        },
        DeclKind::Record,
    );
    let line = types.add_site("Node.require");
    let node = generic(
        types,
        "Node",
        &["T"],
        |types, node, p| {
            let next = types.declared(node, p);
            let next = types.nullable(next);
            let fields = fields(types, &[("value", p[0]), ("next", next)]);
            Contents::Record(RecordDecl {
                fields,
                invariants: vec![Invariant {
                    site: line,
                    message: "a message".into(),
                }],
            })
        },
        DeclKind::Record,
    );
    let maybe = generic(
        types,
        "Maybe",
        &["T"],
        |types, _, p| {
            let payloads = [fields(types, &[("value", p[0])]), types.record(&[])];
            Contents::Enum(
                ["some", "none"]
                    .iter()
                    .zip(payloads)
                    .map(|(name, payload)| CaseDecl {
                        name: types.name(name),
                        payload,
                    })
                    .collect(),
            )
        },
        DeclKind::Enum,
    );
    let page = generic(
        types,
        "Page",
        &["T"],
        |types, _, p| {
            let first = types.declared(maybe, p);
            let rows = types.declared(tree, p);
            let rows = types.map(Ty::STR, rows);
            body(types, &[("rows", rows), ("first", first)])
        },
        DeclKind::Record,
    );
    // Two that lead to each other, one of them with an argument that does
    // not depend on its own.
    let odd = declare(types, "Odd", DeclKind::Record, &["U"]);
    let even = generic(
        types,
        "Even",
        &["T"],
        |types, _, p| {
            let odd = types.declared(odd, &[Ty::INT]);
            let odd = types.nullable(odd);
            body(types, &[("value", p[0]), ("odd", odd)])
        },
        DeclKind::Record,
    );
    let param = types.decl_param(odd, 0);
    let back = types.declared(even, &[param]);
    let back = types.nullable(back);
    let contents = body(types, &[("even", back)]);
    types.set_contents(odd, contents);
    Shapes {
        person,
        tree,
        node,
        maybe,
        page,
        even,
    }
}

#[test]
fn all_that_a_type_leads_to_can_be_read() {
    let mut types = Types::new();
    let shapes = shapes(&mut types);
    assert!(types.settle().is_empty());
    let person = types.declared(shapes.person, &[]);
    let mut args = vec![Ty::INT, person];
    for def in [
        shapes.tree,
        shapes.node,
        shapes.maybe,
        shapes.page,
        shapes.even,
    ] {
        for arg in args.clone() {
            let ty = types.declared(def, &[arg]);
            assert!(read_all(&types, ty) > 1, "{}", types.show(ty));
            args.push(ty);
        }
    }
    // The places in which the arguments of an identity show.
    let tree = types.declared(shapes.tree, &[person]);
    let maybe = types.declared(shapes.maybe, &[tree]);
    let node = types.declared(shapes.node, &[person]);
    let shown = |ty| types.show(ty).to_string();
    assert_eq!(names(&types, types.identity(tree).as_ty()).len(), 2);
    assert_eq!(names(&types, types.base(node)).len(), 2);
    let value = types.payload(types.identity(maybe).as_ty(), 0).unwrap()[0].ty;
    assert_eq!(shown(value), "<rec Tree><{ born: date, name: str }>");
}

#[test]
fn a_type_made_before_its_argument_is_settled_can_be_read_afterwards() {
    let mut types = Types::new();
    let shapes = shapes(&mut types);
    types.settle();
    let late = declare(&mut types, "Late", DeclKind::Record, &[]);
    let late_ty = types.declared(late, &[]);
    let all: Vec<Ty> = [shapes.tree, shapes.node, shapes.maybe, shapes.page]
        .map(|def| types.declared(def, &[late_ty]))
        .into();
    let lists: Vec<Ty> = all.iter().map(|&ty| types.list(ty)).collect();
    let contents = body(&mut types, &[("when", Ty::TIME)]);
    types.set_contents(late, contents);
    types.settle();
    for ty in all.into_iter().chain(lists) {
        read_all(&types, ty);
    }
}

#[test]
fn types_that_were_mapped_can_be_read() {
    let mut types = Types::new();
    let shapes = shapes(&mut types);
    types.settle();
    let person = types.declared(shapes.person, &[]);
    let f = types.add_def("f");
    let name = types.name("T");
    let param = types.param(TypeParam {
        owner: ParamOwner::Def(f),
        index: 0,
        name,
    });
    let inner = types.declared(shapes.page, &[param]);
    let open = types.declared(shapes.maybe, &[inner]);
    read_all(&types, open);
    let closed = types.substitute(open, ParamOwner::Def(f), &[person]);
    read_all(&types, closed);

    let mut fork = types.fork();
    let made = fork.types.declared(shapes.tree, &[person]);
    let made = fork.types.declared(shapes.page, &[made]);
    let taken = Merge::fork(&fork, &mut types).ty(made);
    read_all(&types, taken);
}

#[test]
fn only_a_declaration_with_growing_arguments_needs_expand() {
    in_time(|| {
        let mut types = Types::new();
        let shapes = shapes(&mut types);
        let nest = generic(
            &mut types,
            "Nest",
            &["T"],
            |types, nest, p| {
                let deeper = types.list(p[0]);
                let deeper = types.declared(nest, &[deeper]);
                let deeper = types.nullable(deeper);
                body(types, &[("value", p[0]), ("deeper", deeper)])
            },
            DeclKind::Record,
        );
        let twice = generic(
            &mut types,
            "Twice",
            &["T"],
            |types, _, p| {
                let inner = types.declared(nest, p);
                Contents::Alias(types.declared(nest, &[inner]))
            },
            DeclKind::Alias,
        );
        types.settle();
        assert!(types.grows(nest));
        for def in [
            twice,
            shapes.tree,
            shapes.node,
            shapes.maybe,
            shapes.page,
            shapes.even,
        ] {
            assert!(!types.grows(def), "{}", types.path(def));
        }

        // A type that a method made can be read, through an alias too.
        let ty = types.declared(twice, &[Ty::STR]);
        assert_eq!(names(&types, ty), ["value", "deeper"]);
        let value = types.fields(ty).unwrap()[0].ty;
        assert_eq!(types.show(value).to_string(), "Nest<str>");
        assert_eq!(names(&types, value), ["value", "deeper"]);
        assert_eq!(
            names(&types, types.identity(ty).as_ty()),
            ["value", "deeper"]
        );
        // One that was read out of the contents, after `expand`.
        let deeper = types.without_null(types.fields(value).unwrap()[1].ty);
        types.expand(deeper);
        assert_eq!(
            types.show(types.fields(deeper).unwrap()[0].ty).to_string(),
            "[str]"
        );
    });
}

/// A second `?` changes nothing (§5.2(2)), so a parameter that gets one on the
/// way leads to one more type, and not to types without end.
#[test]
fn a_question_mark_on_a_parameter_is_no_growth() {
    in_time(|| {
        let mut types = Types::new();
        let around = |types: &mut Types, of: DefId, arg: Ty| {
            let next = types.declared(of, &[arg]);
            types.nullable(next)
        };
        let record = generic(
            &mut types,
            "Record",
            &["T"],
            |types, own, p| {
                let arg = types.nullable(p[0]);
                let next = around(types, own, arg);
                body(types, &[("of", p[0]), ("next", next)])
            },
            DeclKind::Record,
        );
        let alias = generic(
            &mut types,
            "Alias",
            &["T"],
            |types, own, p| {
                let arg = types.nullable(p[0]);
                let next = around(types, own, arg);
                Contents::Alias(fields(types, &[("of", p[0]), ("next", next)]))
            },
            DeclKind::Alias,
        );
        let cases = generic(
            &mut types,
            "Cases",
            &["T"],
            |types, own, p| {
                let arg = types.nullable(p[0]);
                let next = types.declared(own, &[arg]);
                let payload = fields(types, &[("of", p[0]), ("next", next)]);
                let name = types.name("more");
                Contents::Enum(vec![CaseDecl { name, payload }])
            },
            DeclKind::Enum,
        );
        // Two that lead to each other, and change places on the way.
        let left = declare(&mut types, "Left", DeclKind::Record, &["A", "B"]);
        let right = declare(&mut types, "Right", DeclKind::Record, &["A", "B"]);
        for (own, other) in [(left, right), (right, left)] {
            let [a, b] = [0, 1].map(|n| types.decl_param(own, n));
            let a_or_null = types.nullable(a);
            let next = types.declared(other, &[b, a_or_null]);
            let next = types.nullable(next);
            let contents = body(&mut types, &[("a", a), ("next", next)]);
            types.set_contents(own, contents);
        }
        // An alias of a nullable type is the same as an argument.
        let maybe = declare(&mut types, "Maybe", DeclKind::Alias, &[]);
        let target = types.nullable(Ty::INT);
        types.set_contents(maybe, Contents::Alias(target));
        assert_eq!(types.settle(), []);
        let maybe = types.declared(maybe, &[]);
        for def in [record, alias, cases, left, right] {
            assert!(!types.grows(def), "{}", types.path(def));
            for arg in [Ty::INT, target, maybe] {
                let args = vec![arg; types.decl_params(def).len()];
                let ty = types.declared(def, &args);
                assert!(read_all(&types, ty) < 20, "{}", types.show(ty));
            }
        }
        let of_int = types.declared(record, &[Ty::INT]);
        let next = types.without_null(types.fields(of_int).unwrap()[1].ty);
        assert_eq!(types.show(next).to_string(), "Record<int?>");
        let last = types.without_null(types.fields(next).unwrap()[1].ty);
        assert_eq!(last, next);
    });
}

/// A parameter that is nullable inside of something else grows with it, and
/// so does one behind the name of an alias.
#[test]
fn what_is_around_a_nullable_parameter_grows() {
    in_time(|| {
        let mut types = Types::new();
        let maybe = generic(
            &mut types,
            "Maybe",
            &["T"],
            |types, _, p| Contents::Alias(types.nullable(p[0])),
            DeclKind::Alias,
        );
        let make = |types: &mut Types, name: &str, arg: fn(&mut Types, DefId, Ty) -> Ty| {
            generic(
                types,
                name,
                &["T"],
                |types, own, p| {
                    let arg = arg(types, maybe, p[0]);
                    let next = types.declared(own, &[arg]);
                    let next = types.nullable(next);
                    body(types, &[("next", next)])
                },
                DeclKind::Record,
            )
        };
        let inside = make(&mut types, "Inside", |types, _, param| {
            let part = types.nullable(param);
            types.list(part)
        });
        let outside = make(&mut types, "Outside", |types, _, param| {
            let part = types.list(param);
            types.nullable(part)
        });
        let named = make(&mut types, "Named", |types, maybe, param| {
            types.declared(maybe, &[param])
        });
        types.settle();
        for def in [inside, outside, named] {
            assert!(types.grows(def), "{}", types.path(def));
        }
        assert!(!types.grows(maybe));
    });
}

/// Eight declarations that lead to each other with larger arguments: what is
/// prepared at once grows with their text, and not with the orders in which
/// they can follow each other.
#[test]
fn declarations_that_grow_in_many_ways_are_expanded_one_step_at_a_time() {
    in_time(|| {
        const COUNT: usize = 8;
        let mut types = Types::new();
        let all: Vec<DefId> = (0..COUNT)
            .map(|n| declare(&mut types, &format!("D{n}"), DeclKind::Record, &["T"]))
            .collect();
        for (n, &def) in all.iter().enumerate() {
            let param = types.decl_param(def, 0);
            let texts: Vec<String> = (0..COUNT).map(|other| format!("f{other}")).collect();
            let mut parts = Vec::new();
            for (m, &other) in all.iter().enumerate() {
                // The argument tells which declarations led to it, in order.
                let deeper = fields(&mut types, &[(&*texts[n], param)]);
                let used = types.declared(other, &[deeper]);
                parts.push((&*texts[m], types.nullable(used)));
            }
            let contents = body(&mut types, &parts);
            types.set_contents(def, contents);
        }
        types.settle();
        let before = types.len();
        let ty = types.declared(all[0], &[Ty::STR]);
        assert!(types.len() < before + 200, "{}", types.len() - before);
        let next = types.without_null(types.fields(ty).unwrap()[5].ty);
        types.expand(next);
        assert_eq!(types.show(next).to_string(), "D5<{ f0: str }>");
        assert_eq!(types.fields(next).unwrap().len(), COUNT);
    });
}

/// Every question about a type of 256 levels, each of which names the one
/// below it twice, looks at each level once.
#[test]
fn types_that_share_their_parts_cost_no_more_than_others() {
    in_time(|| {
        const LEVELS: usize = 256;
        let mut types = Types::new();
        let pair = generic(
            &mut types,
            "Pair",
            &["T"],
            |types, _, p| body(types, &[("a", p[0]), ("b", p[0])]),
            DeclKind::Record,
        );
        types.settle();
        let f = types.add_def("f");
        let name = types.name("T");
        let (owner, index) = (ParamOwner::Def(f), 0);
        let open = types.param(TypeParam { owner, index, name });
        let doubled = |types: &mut Types, bottom| {
            (0..LEVELS).fold(bottom, |ty, _| fields(types, &[("a", ty), ("b", ty)]))
        };
        let refined = types.refined(Ty::INT, &[int_range(1, 9, true)]);
        let shared = doubled(&mut types, refined);
        let named = (0..LEVELS).fold(refined, |ty, _| types.declared(pair, &[ty]));
        assert!(types.same(shared, named));
        let with_param = doubled(&mut types, open);
        let kind = |ty| types.value_kind(ty).answer;
        assert_eq!(kind(with_param), kind(open));
        let put_in = types.substitute(with_param, owner, &[refined]);
        assert_eq!(put_in, shared);
        for ty in [shared, named] {
            assert_eq!(types.value_kind(ty).answer, Kind::Data);
            assert_eq!(types.encoding(ty).answer, Encoding::Yes);
            types.expand(ty);
            assert_eq!(names(&types, ty), ["a", "b"]);
        }
        let mut other = types.fork();
        let deeper = other.types.list(shared);
        assert_eq!(
            Merge::fork(&other, &mut types).ty(deeper),
            types.list(shared)
        );
        // Conditions are put in order by the arguments of their lines.
        let line = types.add_site("line");
        let uses = [shared, with_param].map(|ty| types.site_use(line, &[ty]));
        let conditions = uses.map(Condition::Invariant);
        let one = types.refined(Ty::STR, &conditions);
        let [a, b] = conditions;
        let other = types.refined(Ty::STR, &[b, a]);
        assert!(types.same(one, other));
    });
}

/// A type with many parts is printed with a number for each that is there
/// again, and as long as it has different ones.
#[test]
fn a_type_that_shares_its_parts_is_printed_once() {
    in_time(|| {
        let mut types = Types::new();
        let ints = types.list(Ty::INT);
        let doubled = |types: &mut Types, levels: usize, bottom| {
            (0..levels).fold(bottom, |ty, _| fields(types, &[("a", ty), ("b", ty)]))
        };
        let short = doubled(&mut types, 2, ints);
        assert_eq!(
            types.show(short).to_string(),
            "{ a: { a: [int], b: [int] }, b: { a: [int], b: [int] } }"
        );
        let long = doubled(&mut types, 9, ints);
        let text = types.show(long).to_string();
        let start = "{ a: #1={ a: #2={ a: #3={ a: #4={ a: #5={ a: #6={ a: #7={ a: ";
        assert!(text.starts_with(start), "{text}");
        let end = "#8={ a: #9=[int], b: #9 }, b: #8 }, b: #7 }, b: #6 }, b: #5 }, \
               b: #4 }, b: #3 }, b: #2 }, b: #1 }";
        assert!(text.ends_with(end), "{text}");
        // A type is still known by its text.
        let strs = types.list(Ty::STR);
        let deep = [ints, strs].map(|bottom| {
            let ty = doubled(&mut types, 256, bottom);
            types.show(ty).to_string()
        });
        assert_ne!(deep[0], deep[1]);
        assert!(deep[0].len() < 10_000, "{}", deep[0].len());
        // One that is long and has nothing twice is printed as it is written.
        let nested = (0..5000).fold(Ty::INT, |ty, _| types.list(ty));
        let text = types.show(nested).to_string();
        assert_eq!(text.len(), 10_003);
        assert!(!text.contains('#'));
    });
}

#[test]
fn aliases_that_lead_nowhere_are_returned_and_stand_for_the_error_type() {
    let mut types = Types::new();
    let [a, b, c] = ["A", "B", "C"].map(|n| declare(&mut types, n, DeclKind::Alias, &[]));
    let [a_ty, b_ty] = [a, b].map(|d| types.declared(d, &[]));
    let list = types.list(b_ty);
    types.set_contents(a, Contents::Alias(list));
    types.set_contents(b, Contents::Alias(a_ty));
    types.set_contents(c, Contents::Alias(list));
    let cycles = types.settle();
    assert_eq!(cycles.len(), 1);
    assert_eq!(cycles[0].aliases, [a, b]);
    let c_ty = types.declared(c, &[]);
    assert!(types.has_error(a_ty) && types.has_error(c_ty));
    assert_eq!(types.resolve(b_ty), Ty::ERROR);
}

#[test]
fn a_row_has_its_id_beside_a_declared_key() {
    let mut types = Types::new();
    let shelf = table(&mut types, "Shelf", &[("code", Ty::STR)]);
    types.settle();
    let row = types.declared(shelf, &[]);
    assert_eq!(names(&types, row), ["id", "code"]);
    let id = types.fields(row).unwrap()[0].ty;
    assert_eq!(types.show(id).to_string(), "id<Shelf>");
    assert_eq!(types.row_table(row), Some(shelf));
    assert_eq!(types.constructor_fields(row), None);
}

#[test]
fn an_error_has_the_three_common_fields_once() {
    let mut types = Types::new();
    let make = |types: &mut Types, name: &str, list: &[(&str, Ty)]| {
        let def = declare(types, name, DeclKind::Error, &[]);
        let fields = fields(types, list);
        types.set_contents(
            def,
            Contents::Error(ErrorDecl {
                status: 409,
                fields,
            }),
        );
        types.declared(def, &[])
    };
    let taken = make(&mut types, "Taken", &[("seat", Ty::INT)]);
    let told = make(
        &mut types,
        "Told",
        &[("message", Ty::STR), ("seat", Ty::INT)],
    );
    types.settle();
    assert_eq!(names(&types, taken), ["seat", "status", "name", "message"]);
    assert_eq!(names(&types, told), ["message", "seat", "status", "name"]);
    assert_eq!(types.constructor_fields(told).unwrap().len(), 2);
}

#[test]
fn payloads_and_fields_have_their_type_arguments() {
    let mut types = Types::new();
    let outcome = declare(&mut types, "Outcome", DeclKind::Enum, &["T", "E"]);
    let (ok, bad) = (types.decl_param(outcome, 0), types.decl_param(outcome, 1));
    let list = types.list(ok);
    let payloads = [
        fields(&mut types, &[("values", list), ("first", ok)]),
        fields(&mut types, &[("why", bad)]),
        types.record(&[]),
    ];
    let cases = ["Ok", "Bad", "None"]
        .iter()
        .zip(payloads)
        .map(|(name, payload)| CaseDecl {
            name: types.name(name),
            payload,
        })
        .collect();
    types.set_contents(outcome, Contents::Enum(cases));
    types.settle();
    let ty = types.declared(outcome, &[Ty::INT, Ty::STR]);
    let shown = |case| {
        let payload = types.payload(ty, case)?;
        Some(
            payload
                .iter()
                .map(|f| types.show(f.ty).to_string())
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(shown(0).unwrap(), ["[int]", "int"]);
    assert_eq!(shown(1).unwrap(), ["str"]);
    assert_eq!(shown(2).unwrap().len(), 0);
    assert_eq!(shown(3), None);
    assert!(!types.is_plain_enum(ty));
}

#[test]
fn substitution_reaches_defaults_and_leaves_other_parameters() {
    let mut types = Types::new();
    let (f, g) = (types.add_def("f"), types.add_def("g"));
    let name = types.name("T");
    let of = |owner| TypeParam {
        owner: ParamOwner::Def(owner),
        index: 0,
        name,
    };
    let (t, u) = (types.param(of(f)), types.param(of(g)));
    let site = types.add_site("f.size");
    let default = types.site_use(site, &[t]);
    let (a, b) = (types.name("a"), types.name("b"));
    let ty = types.record(&[Field::defaulted(a, t, default), Field::required(b, u)]);
    assert!(types.has_param(ty));
    let new = types.substitute(ty, ParamOwner::Def(f), &[Ty::INT]);
    let Presence::Default(default) = types.fields(new).unwrap()[0].presence() else {
        panic!()
    };
    assert_eq!(types.used_site(default), (site, &[Ty::INT][..]));
    assert_eq!(
        types.show(new).to_string(),
        "{ a: int = f.size<int>, b: g.T }"
    );
    assert!(types.has_param(new));
    let whole = types.substitute(new, ParamOwner::Def(g), &[Ty::PLACEHOLDER]);
    assert!(!types.has_param(whole));
}

#[test]
fn a_part_that_is_no_data_decides_and_is_named() {
    let mut types = Types::new();
    let upload = opaque(&mut types, "Upload", &[], Kind::Handle, false);
    let upload = types.declared(upload, &[]);
    let list = types.list(upload);
    let holder = record(&mut types, "Holder", &[("name", Ty::STR), ("files", list)]);
    let holder_ty = types.declared(holder, &[]);
    let event = declare(&mut types, "Event", DeclKind::Enum, &["T"]);
    let param = types.decl_param(event, 0);
    let case = CaseDecl {
        name: types.name("With"),
        payload: fields(&mut types, &[("it", param)]),
    };
    types.set_contents(event, Contents::Enum(vec![case]));
    types.settle();

    let of_holder = types.declared(event, &[holder_ty]);
    let found = types.value_kind(of_holder);
    assert_eq!((found.answer, found.part), (Kind::Handle, upload));
    assert_eq!(found.within, Some(holder));
    assert_eq!(types.text(found.field.unwrap()), "files");
    assert_eq!(
        types.encoding(of_holder).answer,
        Encoding::NotData(Kind::Handle)
    );

    let function = types.function(&[Ty::INT], Ty::INT);
    let of_function = types.declared(event, &[function]);
    let found = types.value_kind(of_function);
    assert_eq!(
        (found.answer, found.part, found.within),
        (Kind::Function, function, None)
    );
    let query = types.query(Ty::INT);
    let stream = types.stream(Ty::INT);
    assert_eq!(types.value_kind(query).answer, Kind::Function);
    assert_eq!(types.value_kind(stream).answer, Kind::Handle);
    assert_eq!(types.value_kind(Ty::VOID).answer, Kind::NoValue);
    assert_eq!(types.value_kind(param).answer, Kind::Open);
    let open_or_not = types.map(param, query);
    assert_eq!(
        types.value_kind(open_or_not).answer,
        Kind::Function,
        "whatever is bound"
    );
}

#[test]
fn what_cannot_be_encoded_is_named() {
    let mut types = Types::new();
    let password = opaque(&mut types, "Password", &[], Kind::Data, false);
    let password = types.declared(password, &[]);
    let row = table(&mut types, "Member", &[("login", Ty::STR)]);
    let row = types.declared(row, &[]);
    let color = declare(&mut types, "Color", DeclKind::Enum, &[]);
    let payload = types.record(&[]);
    let case = CaseDecl {
        name: types.name("Red"),
        payload,
    };
    types.set_contents(color, Contents::Enum(vec![case]));
    let color = types.declared(color, &[]);
    types.settle();
    let id = types.id(row);
    let mut answer = |make: &mut dyn FnMut(&mut Types) -> Ty| {
        let ty = make(&mut types);
        types.encoding(ty).answer
    };
    assert_eq!(answer(&mut |_| Ty::JSON), Encoding::Yes);
    assert_eq!(answer(&mut |t| t.list(Ty::SECRET)), Encoding::Secret);
    assert_eq!(answer(&mut |t| t.nullable(row)), Encoding::Row);
    assert_eq!(
        answer(&mut |t| fields(t, &[("pass", password)])),
        Encoding::Opaque
    );
    assert_eq!(answer(&mut |_| Ty::VOID), Encoding::NotData(Kind::NoValue));
    for key in [Ty::STR, Ty::INT, Ty::DATE, id, color] {
        assert_eq!(answer(&mut |t| t.map(key, Ty::INT)), Encoding::Yes);
        let refined = |t: &mut Types| {
            let key = t.refined(key, &[Condition::Scale(0)]);
            t.map(key, Ty::INT)
        };
        assert_eq!(answer(&mut { refined }), Encoding::Yes);
    }
    for key in [Ty::BOOL, Ty::DECIMAL, Ty::TIME, Ty::DURATION] {
        assert_eq!(answer(&mut |t| t.map(key, Ty::INT)), Encoding::MapKey);
    }
    assert_eq!(
        answer(&mut |t| t.map(Ty::STR, Ty::SECRET)),
        Encoding::Secret
    );
}

#[test]
fn printing_tells_writings_apart() {
    let mut types = Types::new();
    let (a, a_again) = (types.add_def("Point"), types.add_def("Point"));
    for def in [a, a_again] {
        types.declare(def, DeclKind::Enum, "Point", &[]);
    }
    let [a, a_again] = [a, a_again].map(|d| types.declared(d, &[]));
    let entry = EntryRef {
        part: LibraryPart::Prelude(types.name("lists")),
        name: types.name("len"),
        overload: 1,
    };
    let name = types.name("T");
    let param = types.param(TypeParam {
        owner: ParamOwner::Entry(entry),
        index: 0,
        name,
    });
    let function = types.function(&[Ty::INT, a], Ty::VOID);
    let maybe = types.nullable(function);
    let returns = types.nullable(Ty::VOID);
    let returns = types.function(&[Ty::INT, a], returns);
    let list = types.list(param);
    let map = types.map(Ty::STR, list);
    let shown: Vec<String> = [a, a_again, maybe, returns, map]
        .iter()
        .map(|&ty| types.show(ty).to_string())
        .collect();
    assert_eq!(
        shown,
        [
            "Point",
            "Point~2",
            "((int, Point) -> void)?",
            "(int, Point) -> void?",
            "map<str, [[lists]len#1.T]>",
        ]
    );
}

/// Types interned by two threads come out under the same ids, whichever is
/// merged from which copy, as long as the order of the bodies is the same.
#[test]
fn merging_follows_the_bodies_and_not_the_threads() {
    let mut base = Types::new();
    let point = record(&mut base, "Point", &[("x", Ty::INT)]);
    base.settle();
    let work = |types: &mut Types, n: usize| {
        let point = types.declared(point, &[]);
        let field = types.name(&format!("part{n}"));
        let inner = types.record(&[Field::required(field, point)]);
        types.list(inner)
    };
    let run = |swap: bool| {
        let mut main = base.clone();
        let mut forks = [main.fork(), main.fork()];
        // Body 0 and body 1 are checked by either thread, after other work.
        let (zero, one) = if swap { (1, 0) } else { (0, 1) };
        work(&mut forks[1].types, 7);
        let zero_ty = work(&mut forks[zero].types, 0);
        let one_ty = work(&mut forks[one].types, 1);
        let zero_ty = Merge::fork(&forks[zero], &mut main).ty(zero_ty);
        let one_ty = Merge::fork(&forks[one], &mut main).ty(one_ty);
        let shown = main.show(zero_ty).to_string() + &main.show(one_ty).to_string();
        (zero_ty, one_ty, shown, main.len())
    };
    assert_eq!(run(false), run(true));
    assert_eq!(run(false).2, "[{ part0: Point }][{ part1: Point }]");
}

#[test]
fn types_of_another_program_keep_their_meaning() {
    let make = |extra: bool| {
        let mut types = Types::new();
        if extra {
            types.name("zebra");
            types.add_site("other");
            record(&mut types, "First", &[("q", Ty::DATE)]);
        }
        let point = declare(&mut types, "Point", DeclKind::Record, &["T"]);
        let param = types.decl_param(point, 0);
        let site = types.add_site("Point.y");
        let default = types.site_use(site, &[param]);
        let (x, y) = (types.name("x"), types.name("y"));
        let next = types.declared(point, &[param]);
        let next = types.nullable(next);
        let inner = types.record(&[
            Field::defaulted(y, param, default),
            Field::optional(x, next),
        ]);
        types.set_contents(
            point,
            Contents::Record(RecordDecl {
                fields: inner,
                invariants: vec![Invariant {
                    site,
                    message: "".into(),
                }],
            }),
        );
        types.settle();
        let pattern = types.name("[0-9]");
        let text = types.refined(Ty::STR, &[Condition::Pattern(pattern)]);
        let ty = types.declared(point, &[text]);
        (types, point, site, ty)
    };
    let (from, from_def, from_site, ty) = make(false);
    let (mut into, into_def, into_site, expected) = make(true);
    let before = into.len();
    let defs: IdMap<DefId, DefId> = [(from_def, into_def)].into_iter().collect();
    let sites: IdMap<SiteId, SiteId> = [(from_site, into_site)].into_iter().collect();
    let mut merge = Merge::across(&from, &mut into, defs, sites);
    assert_eq!(merge.ty(ty), expected);
    assert!(merge.ty(from.identity(ty).as_ty()).index() < before);
    let record = from.fields(ty).unwrap()[1].ty;
    let mapped = merge.ty(record);
    assert_eq!(into.show(mapped).to_string(), from.show(record).to_string());
    assert_eq!(into.len(), before, "everything was there");
}

/// Types nested 100,000 deep are interned, identified, printed, substituted,
/// searched and merged on a small stack.
#[test]
fn depth_needs_no_stack() {
    let work = || {
        const DEPTH: usize = 100_000;
        let mut types = Types::new();
        let f = types.add_def("f");
        let name = types.name("T");
        let owner = ParamOwner::Def(f);
        let mut ty = types.param(TypeParam {
            owner,
            index: 0,
            name,
        });
        let mut other = Ty::STR;
        for _ in 0..DEPTH {
            ty = types.list(ty);
            other = types.list(other);
        }
        assert_eq!(types.substitute(ty, owner, &[Ty::STR]), other);
        assert_eq!(types.show(other).to_string().len(), 2 * DEPTH + 3);
        assert_eq!(types.value_kind(other).answer, Kind::Data);
        assert_eq!(types.encoding(ty).answer, Encoding::Open);
        let mut into = Types::new();
        let mapped = Merge::across(&types, &mut into, IdMap::new(), IdMap::new()).ty(other);
        assert_eq!(into.show(mapped).to_string().len(), 2 * DEPTH + 3);
    };
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(work)
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn the_table_can_be_shared() {
    fn shared<T: Send + Sync + 'static>() {}
    shared::<Types>();
    assert!(!Types::new().is_empty());
    assert_eq!(Ty::BOOL.index(), 0);
}

/// Names of types stand for other names: `type Maybe<T> = Step<T>?` and
/// `type Step<T> = Nest<[T]>`. What a field of a `Nest<T>` with such a type is
/// called can be asked before anyone expands it: whether it is nullable, what
/// it is without `null`, and which type that is.
#[test]
fn what_a_name_in_a_growing_declaration_stands_for_is_known_before() {
    in_time(|| {
        let mut types = Types::new();
        let nest = declare(&mut types, "Nest", DeclKind::Record, &["T"]);
        let maybe = declare(&mut types, "Maybe", DeclKind::Alias, &["T"]);
        let step = declare(&mut types, "Step", DeclKind::Alias, &["T"]);
        let param = types.decl_param(nest, 0);
        let below = types.declared(maybe, &[param]);
        let own = fields(&mut types, &[("below", below)]);
        let contents = Contents::Record(RecordDecl {
            fields: own,
            invariants: Vec::new(),
        });
        types.set_contents(nest, contents);
        let param = types.decl_param(maybe, 0);
        let one = types.declared(step, &[param]);
        let one = types.nullable(one);
        types.set_contents(maybe, Contents::Alias(one));
        let param = types.decl_param(step, 0);
        let list = types.list(param);
        let deeper = types.declared(nest, &[list]);
        types.set_contents(step, Contents::Alias(deeper));
        assert_eq!(types.settle(), []);

        let mut ty = types.declared(nest, &[Ty::INT]);
        let name = types.name("below");
        let mut arg = Ty::INT;
        for _ in 0..5 {
            let below = types.field(ty, name).expect("the field").ty;
            let some = types.without_null(below);
            assert!(types.is_nullable(below) && !types.is_nullable(some));
            let made = (types.resolve(some), types.try_identity(some));
            arg = types.list(arg);
            ty = types.declared(nest, &[arg]);
            assert_eq!(made, (ty, types.try_identity(ty)));
            assert!(made.1.is_some());
        }
    });
}

/// Generic declarations at random: every type that a method makes of one that
/// does not grow can be read to its end, which comes after fewer than a
/// hundred types here, and one that grows has no end.
#[test]
fn a_declaration_grows_exactly_if_there_is_no_end_to_read() {
    in_time(|| {
        let mut state = 1_u64;
        let mut random = |below: usize| {
            state = state
                .wrapping_mul(6_364_136_223_846_793_005)
                .wrapping_add(1_442_695_040_888_963_407);
            usize::try_from(state >> 33).unwrap() % below
        };
        let (mut growing, mut ending) = (0, 0);
        for _ in 0..120 {
            let mut types = Types::new();
            let kinds = [
                DeclKind::Record,
                DeclKind::Record,
                DeclKind::Enum,
                DeclKind::Alias,
            ];
            let made: Vec<(DefId, DeclKind)> = (0..3)
                .map(|n| {
                    let kind = kinds[random(kinds.len())];
                    let name = format!("D{n}");
                    (declare(&mut types, &name, kind, &["T", "U"]), kind)
                })
                .collect();
            for &(def, kind) in &made {
                let params = [types.decl_param(def, 0), types.decl_param(def, 1)];
                let mut parts = Vec::new();
                for _ in 0..2 {
                    let mut args = Vec::new();
                    for _ in 0..2 {
                        let param = params[random(2)];
                        args.push(match random(8) {
                            0 => types.list(param),
                            1 => Ty::INT,
                            2 => types.declared(made[random(3)].0, &params),
                            3 => types.nullable(param),
                            _ => param,
                        });
                    }
                    let used = types.declared(made[random(3)].0, &args);
                    parts.push(types.nullable(used));
                }
                let fields = fields(&mut types, &[("a", parts[0]), ("b", parts[1])]);
                let contents = match kind {
                    DeclKind::Enum => Contents::Enum(vec![CaseDecl {
                        name: types.name("only"),
                        payload: fields,
                    }]),
                    DeclKind::Alias => {
                        Contents::Alias(if random(2) == 0 { parts[0] } else { fields })
                    }
                    _ => Contents::Record(RecordDecl {
                        fields,
                        invariants: Vec::new(),
                    }),
                };
                types.set_contents(def, contents);
            }
            types.settle();
            for &(def, _) in &made {
                let ty = types.declared(def, &[Ty::STR, Ty::BOOL]);
                if !types.grows(def) {
                    // What it names may grow all the same.
                    if made.iter().all(|&(other, _)| !types.grows(other)) {
                        ending += 1;
                        read_all(&types, ty);
                    }
                    continue;
                }
                growing += 1;
                let mut seen = std::collections::BTreeSet::new();
                let mut next = std::collections::VecDeque::from([ty]);
                // A type that a method made can be read, `null` aside.
                let some = types.without_null(ty);
                assert!(types.cases(some).is_some() || types.fields(some).is_some());
                while seen.len() < 150 {
                    let ty = next.pop_front().expect("it grows");
                    if !seen.insert(ty) {
                        continue;
                    }
                    // What a name stands for is known before.
                    let is_nullable = matches!(types.kind(types.resolve(ty)), TyKind::Nullable(_));
                    assert_eq!(types.is_nullable(ty), is_nullable);
                    assert!(!types.is_nullable(types.without_null(ty)));
                    types.expand(ty);
                    types.each_part(ty, &mut |part| next.push_back(part));
                    let behind = types.resolve(ty);
                    next.push_back(behind);
                    next.extend(types.fields(ty).into_iter().flatten().map(|f| f.ty));
                    if types.cases(ty).is_some() {
                        next.extend(types.payload(ty, 0).unwrap().iter().map(|f| f.ty));
                    }
                }
            }
        }
        assert!(growing > 40 && ending > 40, "{growing} and {ending}");
    });
}

#[test]
fn an_order_of_conditions_does_not_show_what_was_interned_first() {
    /// The conditions of a type refined by one line used with each of the
    /// type arguments, as they print, after others were interned.
    fn shown(first: &[usize]) -> Vec<String> {
        let mut types = Types::new();
        let line = types.add_site("line");
        let person = record(&mut types, "Person", &[("name", Ty::STR)]);
        let place = record(&mut types, "Place", &[("name", Ty::STR), ("in", Ty::STR)]);
        types.settle();
        let make = |types: &mut Types, n: usize| match n {
            0 => Ty::STR,
            1 => types.list(Ty::STR),
            2 => {
                let person = types.declared(person, &[]);
                types.map(Ty::INT, person)
            }
            3 => {
                let place = types.declared(place, &[]);
                types.map(Ty::INT, place)
            }
            4 => types.refined(Ty::INT, &[int_range(1, 9, true)]),
            5 => types.refined(Ty::INT, &[int_range(1, 8, true)]),
            6 => types.function(&[Ty::INT], Ty::STR),
            7 => types.function(&[Ty::INT, Ty::INT], Ty::STR),
            _ => unreachable!(),
        };
        for &n in first {
            make(&mut types, n);
        }
        let lines: Vec<Condition> = first
            .iter()
            .map(|&n| {
                let arg = make(&mut types, n);
                Condition::Invariant(types.site_use(line, &[arg]))
            })
            .collect();
        let ty = types.refined(Ty::INT, &lines);
        let identity = types.identity(ty).as_ty();
        types
            .conditions(identity)
            .map(|condition| match condition {
                Condition::Invariant(line) => types.show(types.used_site(*line).1[0]).to_string(),
                _ => unreachable!(),
            })
            .collect()
    }

    let one = shown(&[0, 1, 2, 3, 4, 5, 6, 7]);
    assert_eq!(one.len(), 8);
    assert_eq!(one, shown(&[7, 6, 5, 4, 3, 2, 1, 0]));
    assert_eq!(one, shown(&[3, 5, 0, 7, 1, 6, 2, 4]));
}

// ── The number of instances ────────────────────────────────────────────────

/// `T0<P> { of: P }`, and then each with twice as many instances as the one
/// before: `T1<P> { x: T0<[P]>, y: T0<{ of: P }> }`. Each has `more` fields
/// besides.
fn doubling(types: &mut Types, count: usize, more: usize) -> Vec<DefId> {
    let mut all: Vec<DefId> = Vec::new();
    for n in 0..count {
        let before = all.last().copied();
        let def = generic(
            types,
            &format!("T{n}"),
            &["P"],
            |types, _, p| {
                let Some(before) = before else {
                    return body(types, &[("of", p[0])]);
                };
                let list = types.list(p[0]);
                let record = fields(types, &[("of", p[0])]);
                let [x, y] = [list, record].map(|arg| types.declared(before, &[arg]));
                let names: Vec<String> = (0..more).map(|n| format!("f{n}")).collect();
                let mut all = vec![("x", x), ("y", y)];
                all.extend(names.iter().map(|name| (name.as_str(), list)));
                body(types, &all)
            },
            DeclKind::Record,
        );
        all.push(def);
    }
    all
}

fn instances(types: &Types, defs: &[DefId]) -> usize {
    defs.iter().map(|&def| types.instances(def)).sum()
}

/// Reads some of what a type leads to, and gives how many types that were and
/// how many of them were the error type.
fn read_some(types: &Types, root: Ty) -> (usize, usize) {
    let mut seen = std::collections::BTreeSet::new();
    let mut stack = vec![root];
    let mut errors = 0;
    while let Some(ty) = stack.pop() {
        if seen.len() == 20_000 {
            break;
        }
        if !seen.insert(ty) {
            continue;
        }
        errors += usize::from(types.resolve(ty) == Ty::ERROR);
        assert!(types.has_error(ty) || types.resolve(ty) != Ty::ERROR);
        stack.extend([types.identity(ty).as_ty(), types.base(ty)]);
        stack.push(types.without_null(ty));
        types.each_part(ty, &mut |part| stack.push(part));
        stack.extend(types.fields(ty).into_iter().flatten().map(|field| field.ty));
        for case in 0..types.cases(ty).map_or(0, <[CaseDecl]>::len) {
            let payload = types.payload(ty, u32::try_from(case).unwrap());
            stack.extend(payload.into_iter().flatten().map(|field| field.ty));
        }
    }
    (seen.len(), errors)
}

/// Forty declarations would lead to more types than there are bytes in the
/// machine. What is beyond the limit is the error type, and all of the rest
/// can be read.
#[test]
fn what_is_beyond_the_limit_is_the_error_type() {
    in_time(|| {
        let mut types = Types::new();
        let below = doubling(&mut types, 12, 0);
        types.settle();
        assert!(!types.is_over_limit());
        let prepared = instances(&types, &below);
        assert!(
            (4_000..INSTANCE_LIMIT / 10).contains(&prepared),
            "{prepared}"
        );
        let last = types.declared(below[11], &[Ty::INT]);
        assert_eq!(read_some(&types, last).1, 0);

        let all = doubling(&mut types, 40, 0);
        assert!(types.settle().is_empty(), "these are no aliases");
        assert!(types.is_over_limit());
        let prepared = instances(&types, &below) + instances(&types, &all);
        assert!(prepared <= INSTANCE_LIMIT, "{prepared}");
        let param = types.decl_param(all[39], 0);
        let generic = types.declared(all[39], &[param]);
        let last = types.declared(all[39], &[Ty::INT]);
        for ty in [generic, last] {
            assert!(types.has_error(ty), "{}", types.show(ty));
            assert_eq!(types.resolve(ty), Ty::ERROR);
            assert_eq!(types.fields(ty), None);
            assert_eq!(types.base(ty), Ty::ERROR);
            assert!(types.same(ty, Ty::ERROR));
            let around = types.list(ty);
            assert!(types.has_error(around), "{}", types.show(around));
        }
        // One that was prepared before leads to others that are not.
        let contents = match types.contents(all[39]) {
            Some(Contents::Record(record)) => record.fields,
            other => panic!("{other:?}"),
        };
        let (read, errors) = read_some(&types, contents);
        assert!(read > 1 && errors > 0, "{read} {errors}");
        // A type without type arguments is no instance.
        let plain = declare(&mut types, "Plain", DeclKind::Record, &[]);
        let contents = body(&mut types, &[("a", Ty::INT), ("b", last)]);
        types.set_contents(plain, contents);
        types.settle();
        let plain = types.declared(plain, &[]);
        assert_eq!(types.fields(plain).unwrap()[0].ty, Ty::INT);
        assert!(types.has_error(types.fields(plain).unwrap()[1].ty));
    });
}

/// The kinds of declarations that are known by their names keep them beyond
/// the limit, but have no contents there.
#[test]
fn every_kind_of_declaration_can_be_beyond_the_limit() {
    in_time(|| {
        let mut types = Types::new();
        let own = |types: &mut Types, name: &str, kind: DeclKind| {
            generic(
                types,
                name,
                &["T"],
                |types, own, p| {
                    let next = types.declared(own, &[p[0]]);
                    let next = types.nullable(next);
                    let record = fields(types, &[("of", p[0]), ("next", next)]);
                    match kind {
                        DeclKind::Alias => Contents::Alias(record),
                        DeclKind::Enum => Contents::Enum(vec![CaseDecl {
                            name: types.name("one"),
                            payload: record,
                        }]),
                        _ => Contents::Record(RecordDecl {
                            fields: record,
                            invariants: Vec::new(),
                        }),
                    }
                },
                kind,
            )
        };
        let kinds = [DeclKind::Record, DeclKind::Alias, DeclKind::Enum];
        let defs = kinds.map(|kind| own(&mut types, &format!("{kind:?}"), kind));
        let list = generic(
            &mut types,
            "List",
            &["T"],
            |types, _, p| Contents::Alias(types.list(p[0])),
            DeclKind::Alias,
        );
        types.settle();
        let before = defs.map(|def| types.declared(def, &[Ty::INT]));
        doubling(&mut types, 40, 0);
        types.settle();
        assert!(types.is_over_limit());
        for def in defs.into_iter().chain([list]) {
            let ty = types.declared(def, &[Ty::STR]);
            assert!(types.has_error(ty), "{}", types.show(ty));
            assert_eq!(types.fields(ty), None);
            assert_eq!(types.payload(ty, 0), None);
            read_some(&types, ty);
            types.expand(ty);
            assert!(types.is_settled());
        }
        for ty in before {
            assert!(!types.has_error(ty), "{}", types.show(ty));
            assert_eq!(read_some(&types, ty).1, 0);
        }
    });
}

/// The last instance that fits in: a type is never prepared without the one
/// that its identity names, so nobody finds half of it.
#[test]
fn a_type_at_the_limit_is_whole_or_not_there() {
    in_time(|| {
        let mut types = Types::new();
        let own = generic(
            &mut types,
            "Own",
            &["T"],
            |types, _, p| {
                let payload = fields(types, &[("of", p[0])]);
                let name = types.name("one");
                Contents::Enum(vec![CaseDecl { name, payload }])
            },
            DeclKind::Enum,
        );
        let age = declare(&mut types, "Age", DeclKind::Alias, &[]);
        types.set_contents(age, Contents::Alias(Ty::INT));
        types.settle();
        let mut arg = Ty::STR;
        while types.instances(own) < INSTANCE_LIMIT - 1 {
            types.declared(own, &[arg]);
            arg = types.list(arg);
        }
        assert!(!types.is_over_limit());
        let age = types.declared(age, &[]);
        let written = types.declared(own, &[age]);
        assert!(types.is_over_limit());
        assert!(types.has_error(written));
        assert_eq!(types.payload(written, 0), None);
        // The one that its identity names came first, and can be read.
        let plain = types.declared(own, &[Ty::INT]);
        assert_eq!(types.payload(plain, 0).unwrap()[0].ty, Ty::INT);
    });
}

/// The limit is one on memory: an instance of a long declaration counts more
/// than once.
#[test]
fn an_instance_of_a_long_declaration_counts_more() {
    in_time(|| {
        let mut types = Types::new();
        let short = doubling(&mut types, 8, 0);
        let long = doubling(&mut types, 8, 320);
        types.settle();
        let (short, long) = (types.instances(short[1]), types.instances(long[1]));
        assert!(
            short > 50 && long > 9 * short && long < 40 * short,
            "{short} {long}"
        );
    });
}

/// The checks of bodies make types in forks, each with the whole limit. If one
/// goes beyond it, the table that takes its types back knows of it.
#[test]
fn a_fork_beyond_the_limit_is_known_to_the_table() {
    in_time(|| {
        let mut types = Types::new();
        let all = doubling(&mut types, 14, 0);
        types.settle();
        let mut fork = types.fork();
        let own = &mut fork.types;
        let mut arg = Ty::INT;
        while !own.is_over_limit() {
            arg = own.list(arg);
            own.declared(all[13], &[arg]);
        }
        let made = own.declared(all[13], &[Ty::STR]);
        assert!(own.has_error(made));
        assert!(!types.is_over_limit());
        let taken = Merge::fork(&fork, &mut types).ty(made);
        assert!(types.is_over_limit());
        read_some(&types, taken);
    });
}

/// What stands behind the names of aliases, found by putting type arguments
/// into the contents of one after the other.
fn behind(types: &mut Types, mut ty: Ty) -> Ty {
    loop {
        let TyKind::Declared(def, args) = types.kind(ty) else {
            return ty;
        };
        let Some(&Contents::Alias(next)) = types.contents(def) else {
            return ty;
        };
        let args = args.to_vec();
        let identity = types.identity(ty).as_ty();
        if matches!(types.kind(identity), TyKind::Recursive(own, _) if own == def) {
            return ty;
        }
        ty = types.substitute(next, ParamOwner::Def(def), &args);
    }
}

/// Compares what the table says of a type with what is found step by step.
#[track_caller]
fn agrees(types: &mut Types, ty: Ty) {
    let mut names = behind(types, ty);
    let shown = types.show(ty).to_string();
    assert_eq!(types.resolve(ty), names, "{shown}");
    let is_nullable = matches!(types.kind(names), TyKind::Nullable(_) | TyKind::Null);
    assert_eq!(types.is_nullable(ty), is_nullable, "{shown}");
    let mut some = ty;
    while let TyKind::Nullable(part) = types.kind(names) {
        some = part;
        names = behind(types, part);
    }
    assert_eq!(types.without_null(ty), some, "{shown}");
    // A second `?` is none.
    let twice = types.nullable(ty);
    assert_eq!(twice == ty, is_nullable, "{shown}");
    assert!(types.is_nullable(twice), "{shown}");
}

/// Numbers that are the same in each run.
struct Numbers(u32);

impl Numbers {
    fn below(&mut self, end: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 17;
        self.0 ^= self.0 << 5;
        self.0 as usize % end
    }

    /// A type that names some of `defs`, each with the number of its type
    /// parameters.
    fn ty(&mut self, types: &mut Types, defs: &[(DefId, usize)], own: &[Ty], deep: usize) -> Ty {
        let what = self.below(if deep == 0 { 3 } else { 9 });
        match what {
            0 if !own.is_empty() => own[self.below(own.len())],
            0..=1 => [Ty::INT, Ty::STR][self.below(2)],
            2 => {
                let plain: Vec<_> = defs.iter().filter(|one| one.1 == 0).collect();
                match plain.len() {
                    0 => Ty::INT,
                    some => types.declared(plain[self.below(some)].0, &[]),
                }
            }
            3..=4 => {
                let part = self.ty(types, defs, own, deep - 1);
                types.nullable(part)
            }
            5 => {
                let part = self.ty(types, defs, own, deep - 1);
                match self.below(2) {
                    0 => types.list(part),
                    _ => fields(types, &[("a", part)]),
                }
            }
            _ => {
                let (def, count) = defs[self.below(defs.len())];
                let args: Vec<Ty> = (0..count)
                    .map(|_| self.ty(types, defs, own, deep - 1))
                    .collect();
                types.declared(def, &args)
            }
        }
    }
}

/// Aliases that name each other in every way, declared in two steps: also
/// those that reach themselves, that name what is declared behind them, and
/// that lead to one of their type arguments.
#[test]
fn what_is_behind_an_alias_is_what_its_contents_say() {
    in_time(|| {
        let mut numbers = Numbers(7);
        let (mut rings, mut errors) = (0, 0);
        for _ in 0..600 {
            let mut types = Types::new();
            let mut defs: Vec<(DefId, usize)> = Vec::new();
            let mut made: Vec<Ty> = Vec::new();
            for step in 0..2 {
                let new = defs.len();
                for n in 0..5 {
                    let count = numbers.below(3);
                    let name = format!("A{step}x{n}");
                    let params = &["T", "U"][..count];
                    let def = declare(&mut types, &name, DeclKind::Alias, params);
                    defs.push((def, count));
                }
                for &(def, count) in &defs[new..] {
                    let own: Vec<Ty> = (0..count)
                        .map(|n| types.decl_param(def, u32::try_from(n).unwrap()))
                        .collect();
                    let contents = numbers.ty(&mut types, &defs, &own, 2);
                    made.push(contents);
                    types.set_contents(def, Contents::Alias(contents));
                }
                rings += types.settle().len();
                // Those of before, and some that are made now.
                for _ in 0..10 {
                    made.push(numbers.ty(&mut types, &defs, &[], 3));
                }
                for &ty in &made {
                    agrees(&mut types, ty);
                    errors += usize::from(types.resolve(ty) == Ty::ERROR);
                }
            }
            let mut fork = types.fork();
            let own = &mut fork.types;
            let ty = numbers.ty(own, &defs, &[], 3);
            agrees(own, ty);
            let taken = Merge::fork(&fork, &mut types).ty(ty);
            agrees(&mut types, taken);
        }
        assert!(rings > 100 && errors > 100, "{rings} {errors}");
    });
}

/// Whether a type argument gets a `?` depends on what is behind the alias that
/// it is put into, also if nobody has asked for that before.
#[test]
fn a_question_mark_is_left_out_where_an_alias_has_one() {
    let mut types = Types::new();
    let second = |_: &mut Types, _: DefId, p: &[Ty]| Contents::Alias(p[1]);
    let second = generic(&mut types, "Second", &["T", "U"], second, DeclKind::Alias);
    let through = |types: &mut Types, _: DefId, p: &[Ty]| {
        Contents::Alias(types.declared(second, &[Ty::INT, p[0]]))
    };
    let through = generic(&mut types, "Through", &["T"], through, DeclKind::Alias);
    let always = |types: &mut Types, _: DefId, p: &[Ty]| {
        let list = types.list(p[0]);
        Contents::Alias(types.nullable(list))
    };
    let always = generic(&mut types, "Always", &["T"], always, DeclKind::Alias);
    let never = |_: &mut Types, _: DefId, _: &[Ty]| Contents::Alias(Ty::INT);
    let never = generic(&mut types, "Never", &["T"], never, DeclKind::Alias);
    let holder = |types: &mut Types, _: DefId, p: &[Ty]| {
        let null = types.nullable(p[0]);
        let all = [
            types.declared(second, &[Ty::INT, null]),
            types.declared(second, &[null, Ty::INT]),
            types.declared(through, &[null]),
            types.declared(through, &[p[0]]),
            types.declared(always, &[p[0]]),
            types.declared(never, &[null]),
        ];
        let all = all.map(|ty| types.nullable(ty));
        let names = ["a", "b", "c", "d", "e", "f"];
        let list: Vec<(&str, Ty)> = names.into_iter().zip(all).collect();
        body(types, &list)
    };
    let holder = generic(&mut types, "Holder", &["T"], holder, DeclKind::Record);
    types.settle();
    let ty = types.declared(holder, &[Ty::STR]);
    let shown: Vec<String> = types
        .fields(ty)
        .expect("a record")
        .iter()
        .map(|field| types.show(field.ty).to_string())
        .collect();
    let expected = [
        "Second<int, str?>",
        "Second<str?, int>?",
        "Through<str?>",
        "Through<str>?",
        "Always<str>",
        "Never<str?>?",
    ];
    assert_eq!(shown, expected);
}

/// Aliases that are the type argument of an alias that adds a `?`, the first
/// one last and the other way round.
#[test]
fn aliases_behind_question_marks_need_no_stack() {
    let work = |is_first_last: bool| {
        const COUNT: usize = 20_000;
        let mut types = Types::new();
        let add = |types: &mut Types, _: DefId, p: &[Ty]| Contents::Alias(types.nullable(p[0]));
        let add = generic(&mut types, "Add", &["T"], add, DeclKind::Alias);
        let all: Vec<DefId> = (0..COUNT)
            .map(|n| declare(&mut types, &format!("A{n}"), DeclKind::Alias, &[]))
            .collect();
        let mut order: Vec<usize> = (0..COUNT).collect();
        if is_first_last {
            order.reverse();
        }
        for n in order {
            let contents = match n.checked_sub(1) {
                None => Ty::INT,
                Some(before) => {
                    let before = types.declared(all[before], &[]);
                    types.declared(add, &[before])
                }
            };
            types.set_contents(all[n], Contents::Alias(contents));
        }
        assert!(types.settle().is_empty());
        let last = types.declared(all[COUNT - 1], &[]);
        let int = types.nullable(Ty::INT);
        assert!(types.same(last, int));
        assert!(types.is_nullable(last));
        // The first of them is no more than another name of `int`.
        let first = types.declared(all[0], &[]);
        assert_eq!(types.without_null(last), first);
        let around = types.declared(add, &[last]);
        assert!(types.same(around, int));
    };
    for is_first_last in [true, false] {
        std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || work(is_first_last))
            .unwrap()
            .join()
            .unwrap();
    }
}

/// An enum is known by its name before it is prepared. If it does not fit in,
/// no alias of it does.
#[test]
fn an_alias_of_a_type_beyond_the_limit_is_the_error_type() {
    in_time(|| {
        let mut types = Types::new();
        let contents = |types: &mut Types, _: DefId, p: &[Ty]| {
            let payload = fields(types, &[("of", p[0])]);
            let name = types.name("one");
            Contents::Enum(vec![CaseDecl { name, payload }])
        };
        let own = generic(&mut types, "Own", &["T"], contents, DeclKind::Enum);
        let contents =
            |types: &mut Types, _: DefId, p: &[Ty]| Contents::Alias(types.declared(own, &[p[0]]));
        let same = generic(&mut types, "Same", &["T"], contents, DeclKind::Alias);
        types.settle();
        let mut arg = Ty::STR;
        while instances(&types, &[own, same]) < INSTANCE_LIMIT - 1 {
            types.declared(own, &[arg]);
            arg = types.list(arg);
        }
        let ty = types.declared(same, &[Ty::INT]);
        assert!(types.is_over_limit());
        assert_eq!(types.instances(own) + types.instances(same), INSTANCE_LIMIT);
        assert_eq!(types.resolve(ty), Ty::ERROR);
        assert_eq!(types.cases(ty), None);
    });
}
