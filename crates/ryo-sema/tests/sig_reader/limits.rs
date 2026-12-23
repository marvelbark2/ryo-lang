//! Libraries that ask much of the reader: declarations that name others twice,
//! again and again, long chains of them, and types that lie deep in one
//! another. None needs a stack that grows with the number of declarations.
//! Nearly all are read or compared in full, and a comparison that is given up
//! says so.

use super::support::{library, native};
use ryo_sema::sig::{AliasEnd, SignatureErrorKind as K, Signatures, TypeForm};
use std::fmt::Write;

/// The stack of a thread, unless its maker asks for more.
const STACK: usize = 2 << 20;

/// What the reader says about a part `t` with these functions, beside a part
/// with the declarations `types`: the first fault of a signature, or that of
/// the overloads.
fn fault(types: &str, functions: &[&str]) -> Option<K> {
    let mut text = "prelude t\n".to_owned();
    for (i, function) in functions.iter().enumerate() {
        write!(text, "\n{function}\n{}", native(&format!("t_{i}"))).unwrap();
    }
    let types = format!("prelude types\n{types}");
    std::thread::scope(|s| {
        let read = || {
            let library = library(&[("t.sig", &text), ("types.sig", &types)]);
            let read = Signatures::new(&library);
            read.check_overloads().err().map(|e| e.kind().clone())
        };
        let thread = std::thread::Builder::new().stack_size(STACK);
        thread.spawn_scoped(s, read).unwrap().join().unwrap()
    })
}

/// What is wrong with two overloads that begin with these types.
fn overloads(types: &str, one: &str, other: &str) -> Option<K> {
    let one = format!("fn f(x: {one}) -> str");
    // `ryo-sig` refuses two signatures that are the same text.
    let other = format!("fn f(x: {other}) -> int");
    fault(types, &[&one, &other])
}

/// Whether two overloads may begin with these types.
fn differ(types: &str, one: &str, other: &str) -> bool {
    match overloads(types, one, other) {
        None => true,
        Some(K::SameFirstParameter { .. }) => false,
        Some(other) => panic!("{other}"),
    }
}

/// Whether the comparison of these types is given up.
fn undecided(types: &str, one: &str, other: &str) -> bool {
    let found = overloads(types, one, other);
    matches!(found, Some(K::UndecidedFirstParameter { .. }))
}

/// What is wrong with the choice `members`.
fn choice(types: &str, members: &str) -> Option<K> {
    let line = format!("fn f(y: str, x: {members}) -> str");
    // Both overloads are read, for the choice is no first parameter.
    fault(types, &[&line, "fn f(y: int) -> str"])
}

/// The declarations that `each` writes for 1 to `n`, after `first`.
fn declared(first: &str, n: usize, each: impl Fn(usize) -> String) -> String {
    let mut text = format!("\n{first}\n");
    for i in 1..=n {
        write!(text, "\n{}\n", each(i)).unwrap();
    }
    text
}

/// `inner` as the argument of `name`, `n` times.
fn nested(name: &str, n: usize, inner: &str) -> String {
    format!("{}{inner}{}", format!("{name}<").repeat(n), ">".repeat(n))
}

#[test]
fn an_alias_may_pass_its_argument_through_the_one_before_it_twice() {
    // `S40<T>` is `T` by way of 2^40 aliases.
    let types = declared("type S0<T> = T", 40, |i| {
        format!("type S{i}<T> = S{0}<S{0}<T>>", i - 1)
    });
    assert_eq!(choice(&types, "bytes | S13<str>"), None);
    assert_eq!(choice(&types, "bytes | S40<str>"), None);
    assert_eq!(choice(&types, "str | S40<str>"), Some(K::RepeatedMember));
    let end = ryo_sema::sig::AliasEnd::Scalar;
    let name = "S40".into();
    assert_eq!(
        choice(&types, "str | S40<int>"),
        Some(K::AliasMember { name, end })
    );
    assert!(differ(&types, "S16<int>", "str"));
    assert!(differ(&types, "S40<int>", "S40<str>"));
    assert!(!differ(&types, "S40<int>", "S39<int>"));
}

#[test]
fn a_record_that_holds_itself_may_be_its_own_argument() {
    let types = "\ntype Chain<T> { next: Chain<T>?, item: T }\n";
    for depth in [1, 5, 20, 200] {
        let one = nested("Chain", depth, "int");
        assert!(!differ(types, &one, &one), "{depth}");
        assert!(differ(types, &one, "str"), "{depth}");
        // The difference is at the very inside.
        assert!(differ(types, &one, &nested("Chain", depth, "str")));
        assert!(differ(types, &one, &nested("Chain", depth + 1, "int")));
        assert_eq!(choice(types, &format!("{one} | str")), None);
        assert_eq!(
            choice(types, &format!("{one} | str | {one}")),
            Some(K::RepeatedMember)
        );
    }
}

#[test]
fn a_record_may_spread_the_one_before_it_twice() {
    // The first with no field, so that none is there twice (§5.4(5)).
    for (first, fields) in [("", "{}"), (" a: str ", "{ a: str }")] {
        let types = declared(&format!("type A0 {{{first}}}"), 40, |i| {
            format!("type A{i} {{ ...A{0}, ...A{0} }}", i - 1)
        });
        assert!(!differ(&types, "A40", fields));
        assert!(differ(&types, "A40", "{ b: str }"));
        assert!(differ(&types, "A40", "str"));
    }
}

#[test]
fn a_record_may_hold_the_next_one_with_itself_as_argument() {
    let types = declared("type Z { n: int }", 30, |i| {
        let next = if i == 30 { 1 } else { i + 1 };
        format!("type A{i}<T> {{ n: [A{next}<{{ p: A{i}<T>, q: A{i}<T> }}>] }}")
    });
    assert!(!differ(&types, "A1<int>", "A1<int>"));
    assert!(differ(&types, "A1<int>", "{ n: str }"));
    // Each of them holds the next one, a list, and nothing else, so these are
    // one type; but no pair of the two ever comes back.
    assert!(undecided(&types, "A1<int>", "A2<str>"));
}

#[test]
fn a_chain_of_declarations_may_be_long() {
    const N: usize = 3_000;
    let aliases = declared("type A0 = str", N, |i| format!("type A{i} = A{}", i - 1));
    assert_eq!(choice(&aliases, "bytes | A3000"), None);
    assert_eq!(choice(&aliases, "str | A3000"), Some(K::RepeatedMember));
    assert!(!differ(&aliases, "A3000", "str"));
    assert!(differ(&aliases, "A3000", "bytes"));

    let circle = declared("type A0 = A3000", N, |i| format!("type A{i} = A{}", i - 1));
    let name = "A3000".into();
    assert_eq!(
        choice(&circle, "bytes | A3000"),
        Some(K::AliasCycle { name })
    );
    assert!(differ(&circle, "A3000", "bytes"));

    let passed = declared("type A0<T> = T", N, |i| {
        format!("type A{i}<T> = A{}<T>", i - 1)
    });
    assert_eq!(choice(&passed, "bytes | A3000<str>"), None);
    assert!(!differ(&passed, "A3000<int>", "int"));

    let spreads = declared("type A0 { a: str }", N, |i| {
        format!("type A{i} {{ ...A{} }}", i - 1)
    });
    assert!(!differ(&spreads, "A3000", "{ a: str }"));
    assert!(differ(&spreads, "A3000", "{ a: int }"));

    let records = declared("type A0 { a: str }", N, |i| {
        format!("type A{i} {{ a: A{} }}", i - 1)
    });
    assert!(!differ(&records, "A3000", "{ a: A2999 }"));
    assert!(differ(&records, "A3000", "A2999"));
}

#[test]
fn a_type_may_lie_deep_in_others() {
    let types = "\ntype Bobbin<T>\n    kind data\n    native t_bobbin\n";
    // Nearly as deep as the language's parser goes.
    for (open, close) in [
        ("Bobbin<", ">"),
        ("[", "]"),
        ("{ a: ", " }"),
        ("(", ")"),
        ("(", ") -> str"),
        ("() -> ", ""),
        ("map<str, ", ">"),
    ] {
        let deep = |n: usize, inner| format!("{}{inner}{}", open.repeat(n), close.repeat(n));
        let int = deep(500, "int");
        assert!(!differ(types, &int, &int), "{open}");
        assert!(differ(types, &int, &deep(500, "str")), "{open}");
        // Deeper, the parser refuses it.
        let deeper = format!("fn f(x: {}) -> str", deep(600, "int"));
        let found = fault(types, &["fn f(x: str) -> int", &deeper]);
        assert!(matches!(found, Some(K::Syntax { .. })), "{open}: {found:?}");
    }
    let deep = nested("Bobbin", 500, "int");
    assert_eq!(choice(types, &format!("str | {deep}")), None);
    let twice = format!("{deep} | str | {deep}");
    assert_eq!(choice(types, &twice), Some(K::RepeatedMember));
}

#[test]
fn a_record_may_spread_projections_of_the_one_before_it() {
    // Each is `{ a: int }`, by one projection more than the one before it.
    let types = declared("type P0 { a: int }", 3_000, |i| {
        format!("type P{i} {{ ...P{}.{{ a }} }}", i - 1)
    });
    for name in ["P150", "P300", "P3000"] {
        assert!(!differ(&types, name, "{ a: int }"), "{name}");
        assert!(differ(&types, name, "{ a: str }"), "{name}");
        assert!(differ(&types, name, "str"), "{name}");
    }

    // Each is `{ a: int, b: int }`, by two projections of the one before it.
    let types = declared("type Q0 { a: int, b: int }", 40, |i| {
        format!("type Q{i} {{ ...Q{0}.{{ a }}, ...Q{0}.{{ b }} }}", i - 1)
    });
    for name in ["Q5", "Q12", "Q40"] {
        assert!(!differ(&types, name, "{ b: int, a: int }"), "{name}");
        assert!(differ(&types, name, "{ a: int, b: str }"), "{name}");
        assert!(differ(&types, name, "[int]"), "{name}");
        assert!(differ(&types, name, "str"), "{name}");
        assert_eq!(choice(&types, &format!("str | {name}")), None);
        assert_eq!(choice(&types, &format!("{name} | bytes")), None);
    }
    assert!(!differ(&types, "Q40", "Q39"));
    assert_eq!(choice(&types, "Q40 | str | Q39"), Some(K::RepeatedMember));
}

#[test]
fn records_that_take_fields_of_one_another_are_the_same_from_every_side() {
    // A program may have none of these (§5.4(5)): the checker reports them.
    // What one of them has does not depend on which is looked at first.
    let found = |types: &str, firsts: [&str; 3]| {
        let functions = firsts.iter().zip(["str", "int", "bool"]);
        let functions = functions.map(|(ty, ret)| format!("fn f(x: {ty}) -> {ret}"));
        let functions: Vec<_> = functions.collect();
        fault(
            types,
            &functions.iter().map(String::as_str).collect::<Vec<_>>(),
        )
    };
    let same = |found: Option<K>| matches!(found, Some(K::SameFirstParameter { .. }));
    let two = "
type A { ...B.{ p, q }, x: int, z: int }

type B { ...A.{ x }, p: int, q: int }
";
    let small = "{ p: int, q: int }";
    let whole = "{ p: int, q: int, x: int }";
    assert_eq!(found(two, ["A", "B", small]), None);
    assert_eq!(found(two, ["B", "A", small]), None);
    assert!(same(found(two, ["A", "B", whole])));

    let three = "
type A { ...B.{ p, q }, x: int, z: int }

type B { ...C.{ q, x }, p: int }

type C { ...A.{ x }, q: int }
";
    assert!(same(found(three, ["A", "B", whole])));
}

#[test]
fn an_alias_may_project_what_the_one_before_it_projects_twice() {
    // `S40<T>` is `T.{ a }` by way of 2^40 projections.
    let types = declared(
        "type Base { a: str, b: int }\n\ntype S0<T> = T.{ a }",
        40,
        |i| format!("type S{i}<T> = S{0}<S{0}<T>>", i - 1),
    );
    assert!(!differ(&types, "S40<Base>", "{ a: str }"));
    assert!(differ(&types, "S40<Base>", "{ a: int }"));
    assert!(differ(&types, "S40<Base>", "Base"));
    assert!(differ(&types, "S40<Base>", "str"));
    assert!(!differ(&types, "S40<[Base]>", "[{ a: str }]"));
    assert!(!differ(&types, "S40<Base?>", "S39<Base>?"));
}

/// `C40<int>` holds 2^40 types, no two of them one, and an `int` in each.
/// `D40<int>` is the same type.
fn wide() -> String {
    let tree = |name: char| {
        declared(&format!("type {name}0<T> {{ x: T }}"), 40, |i| {
            let below = i - 1;
            format!(
                "type {name}{i}<T> {{ l: {name}{below}<{{ p: T }}>, r: {name}{below}<{{ q: T }}> }}"
            )
        })
    };
    [tree('C'), tree('D')].concat()
}

/// Each takes its fields from the one before it, one by one. The reader does
/// not come to the first of so many.
fn long() -> String {
    declared("type L0 { a: int, b: int, c: str }", 2_500, |i| {
        let below = i - 1;
        format!("type L{i} {{ ...L{below}.{{ a }}, ...L{below}.{{ b }}, ...L{below}.{{ c }} }}")
    })
}

#[test]
fn a_difference_is_found_beside_what_is_too_large_to_compare() {
    let types = wide();
    // Forty records in, which is as far as there is to go.
    assert!(differ(&types, "C40<int>", "D40<str>"));
    // A record type is no other type, whatever its fields are.
    let types = long();
    assert!(undecided(&types, "L2500", "{ a: int }"));
    assert!(differ(&types, "L2500", "str"));
    assert!(differ(&types, "L2500", "[int]"));
    assert_eq!(choice(&types, "str | L2500 | bytes"), None);
    // The fields around it can be compared, and one is enough.
    assert!(differ(
        &types,
        "{ a: L2500, b: int, c: L2500 }",
        "{ a: L2499, b: str, c: L2499 }"
    ));
}

#[test]
fn a_record_may_spread_projections_with_other_arguments() {
    // `x` lies in a list for each of the declarations.
    let types = declared("type E0<T> { x: T, y: T }", 40, |i| {
        let below = i - 1;
        format!("type E{i}<T> {{ ...E{below}<[T]>.{{ x }}, ...E{below}<T?>.{{ y }} }}")
    });
    for n in [1, 12, 40] {
        let lists = |n| format!("{}int{}", "[".repeat(n), "]".repeat(n));
        let taken = format!("E{n}<int>");
        let record = |n, y: &str| format!("{{ y: {y}, x: {} }}", lists(n));
        assert!(!differ(&types, &taken, &record(n, "int?")));
        assert!(differ(&types, &taken, &record(n - 1, "int?")));
        assert!(differ(&types, &record(n, "int"), &taken));
        assert!(differ(&types, &taken, "{ x: int, y: int }"));
    }
}

#[test]
fn a_field_may_be_taken_from_a_record_that_spreads_a_deep_projection() {
    let types = "
type Row<T> { base: { x: T, y: int }, n: T }

type Low<T> { ...Row<T>.{ base.{ x }, n } }

type Up<T> { ...Low<[T]>.{ base }, ...Low<T?>.{ n } }

type Flat<T> { base: { x: [T] }, n: T? }
";
    assert!(!differ(types, "Up<int>", "Flat<int>"));
    assert_eq!(
        choice(types, "Up<int> | Flat<int>"),
        Some(K::RepeatedMember)
    );
    assert!(differ(types, "Up<int>", "Flat<str>"));
    assert_eq!(choice(types, "Up<int> | Flat<str>"), None);
}

#[test]
fn a_family_of_declarations_may_be_written_twice() {
    // Each of these is `C` under another name: with its type parameters in
    // another order, without the one that is `int`, with an alias for each
    // record, and `O`, with another leaf on one way from the last to the first.
    let first = "type C0<T, K> { v: T, w: K }\n\ntype S0<K, T> { v: T, w: K }\n\n\
                 type P0<T> { v: T, w: int }\n\ntype A0<T, K> = { v: T, w: K }\n\n\
                 type O0<T, K> { v: T, w: [K] }";
    let record = |head: String, field: &dyn Fn(usize, &str) -> String| {
        let args = [
            "[T]",
            "T?",
            "stream<T>",
            "{ x: T }",
            "() -> T",
            "(T) -> int",
        ];
        let fields = args.iter().enumerate();
        let fields = fields.map(|(at, arg)| format!("f{at}: {}", field(at, arg)));
        format!(
            "type {head} {{ {} }}",
            fields.collect::<Vec<_>>().join(", ")
        )
    };
    let types = declared(first, 12, |i| {
        let below = i - 1;
        let turned = |arg: &str| format!("S{below}<K, {arg}>");
        [
            record(format!("C{i}<T, K>"), &|_, arg| {
                format!("C{below}<{arg}, K>")
            }),
            record(format!("S{i}<K, T>"), &|_, arg| turned(arg)),
            record(format!("P{i}<T>"), &|_, arg| format!("P{below}<{arg}>")),
            record(format!("A{i}<T, K> ="), &|_, arg| {
                format!("A{below}<{arg}, K>")
            }),
            record(format!("O{i}<T, K>"), &|at, arg| match at == i % 6 {
                true => format!("O{below}<{arg}, K>"),
                false => turned(arg),
            }),
        ]
        .join("\n\n")
    });
    let same = |found: Option<K>| matches!(found, Some(K::SameFirstParameter { .. }));
    for n in [2, 6, 12] {
        let c = format!("C{n}<str, int>");
        for copy in [
            format!("S{n}<int, str>"),
            format!("P{n}<str>"),
            format!("A{n}<str, int>"),
        ] {
            assert!(!differ(&types, &c, &copy), "{copy}");
            assert!(!differ(&types, &copy, &c), "{copy}");
        }
        assert!(differ(&types, &c, &format!("S{n}<str, int>")));
        assert!(differ(&types, &c, &format!("O{n}<str, int>")));
        // With type parameters, which any letters may name.
        let c = format!("<T, K>(x: C{n}<T, K>, y: (T) -> K)");
        let with = |copy: &str| functions(&types, &c, &format!("<T, K>(x: {copy})"));
        assert!(same(with(&format!("S{n}<T, K>"))));
        assert!(same(with(&format!("A{n}<K, T>"))));
        assert_eq!(with(&format!("O{n}<T, K>")), None);
        assert_eq!(with(&format!("A{n}<T, T>")), None);
        assert_eq!(with(&format!("P{n}<T>")), None);
    }
}

#[test]
fn a_record_that_holds_itself_may_wrap_its_argument() {
    // Every turn adds what makes no other type, so there is one type and not
    // one for each turn.
    let types = "
type Alone<T> = (T)

type Ring<T> { item: T, next: Ring<Alone<T>>? }

type Band<T> { item: T, next: Band<((T))>? }

type Link<T> { item: T, next: Link<T>? }

type Maybe<T> { item: T?, next: Maybe<T?>? }

type Perhaps<T> { item: T?, next: Perhaps<T>? }
";
    for (one, other) in [
        ("Ring<int>", "Link<int>"),
        ("Band<int>", "Link<int>"),
        ("Ring<(int)>", "Band<Alone<int>>"),
        ("Maybe<int>", "Perhaps<int>"),
        ("Maybe<int?>", "Perhaps<int>"),
    ] {
        assert!(!differ(types, one, other), "{one} {other}");
        assert!(!differ(types, other, one), "{other} {one}");
    }
    assert!(differ(types, "Ring<int>", "Link<str>"));
    assert!(!differ(types, "Maybe<int>", "Link<int?>"));
    assert!(differ(types, "Maybe<int>", "Link<int>"));
    // What a member is written as still counts, behind an alias too, and if
    // that passes it on to another.
    let types = "
type Alone<T> = (T)

type Held<T> = T

type Passed = Held<(str)>
";
    for (member, name) in [("Alone<str>", "Alone"), ("Passed", "Passed")] {
        let end = AliasEnd::Form(TypeForm::Parenthesised);
        let name = name.into();
        assert_eq!(
            choice(types, &format!("bytes | json | {member}")),
            Some(K::AliasMember { name, end })
        );
    }
}

#[test]
fn a_family_of_declarations_may_go_through_aliases() {
    // Each alias puts a list around its argument, where `D` names the list.
    let types = declared(
        "type C0<T> { v: T }\n\ntype L0<T> = C0<[T]>\n\ntype D0<T> { v: T }",
        15,
        |i| {
            let below = i - 1;
            format!(
                "type C{i}<T> {{ a: L{below}<T>, b: L{below}<T?> }}\n\n\
                 type L{i}<T> = C{i}<[T]>\n\n\
                 type D{i}<T> {{ a: D{below}<[T]>, b: D{below}<[T?]> }}"
            )
        },
    );
    assert!(!differ(&types, "C15<int>", "D15<int>"));
    assert!(!differ(&types, "D15<[int]>", "L15<int>"));
    assert!(differ(&types, "D15<int>", "L15<int>"));
}

#[test]
fn a_family_of_declarations_may_spread_its_type_parameters() {
    // `D` spreads the two in the other order.
    let first = "type C0<A, B, T> { v: T, w: Both<A, B> }\n\n\
                 type D0<B, A, T> { v: T, w: Both<B, A> }\n\n\
                 type Both<T, K> { ...T, ...K }";
    let types = declared(first, 15, |i| {
        let below = i - 1;
        format!(
            "type C{i}<A, B, T> {{ a: C{below}<A, B, [T]>, b: C{below}<A, B, stream<T>> }}\n\n\
             type D{i}<B, A, T> {{ a: D{below}<B, A, [T]>, b: D{below}<B, A, stream<T>> }}"
        )
    });
    let c = "C15<{ x: int }, { y: int }, str>";
    assert!(!differ(&types, c, "D15<{ y: int }, { x: int }, str>"));
    assert!(!differ(&types, c, "D15<{ x: int }, { y: int }, str>"));
    assert!(differ(&types, c, "D15<{ x: int }, { z: int }, str>"));
}

#[test]
fn what_tells_two_type_parameters_apart_may_be_far_away() {
    // `H5` names its parameters one by one in one of 8^5 places, and spreads
    // both in the others.
    let first = "type G0<A, B> { ...A, ...B }\n\ntype H0<A, B> { a: A, b: B }\n\n\
                 type Swap<A, B> = H5<B, A>\n\ntype Extra<A, B, C> { x: H5<A, B> }";
    let types = declared(first, 5, |i| {
        let below = i - 1;
        let fields = |first: char| {
            let field = |at| {
                let name = if at == 0 { first } else { 'G' };
                format!("f{at}: {name}{below}<A, B>")
            };
            (0..8).map(field).collect::<Vec<_>>().join(", ")
        };
        format!(
            "type G{i}<A, B> {{ {} }}\n\ntype H{i}<A, B> {{ {} }}",
            fields('G'),
            fields('H')
        )
    });
    let same = |one: &str, other: &str| {
        let ask = |one, other| match functions(&types, one, other) {
            None => false,
            Some(K::SameFirstParameter { .. }) => true,
            Some(other) => panic!("{other:?}"),
        };
        let found = ask(one, other);
        assert_eq!(ask(other, one), found, "{one} {other}");
        found
    };
    let one = "<T, K>(x: H5<T, K>)";
    assert!(same(one, "<T, K>(x: Swap<T, K>)"));
    assert!(same(one, "<T, K>(x: Swap<K, T>)"));
    assert!(!same(one, "<T, K>(x: G5<T, K>)"));
    assert!(!same(one, "<T>(x: Swap<T, T>)"));
    let one = "<T, K, M>(x: { l: H5<T, K>, m: M, r: H5<T, K> })";
    assert!(same(
        one,
        "<T, K, M>(x: { l: Swap<T, K>, m: M, r: Swap<T, K> })"
    ));
    assert!(!same(
        one,
        "<T, K, M>(x: { l: Swap<T, K>, m: M, r: Swap<K, T> })"
    ));
    // One type names a parameter that it has no use for.
    let one = "<T, K, M>(x: Extra<T, K, M>)";
    assert!(same(one, "<T, K>(x: { x: Swap<T, K> })"));
}

/// `A5<T>` holds 32,768 types, no two of them one, and `B5<T>` the same but
/// for one of them.
fn eight_fields() -> String {
    let each = |i: usize| {
        let below = i - 1;
        let fields = |first: &str| {
            format!(
                "f0: {first}{below}<[T]>, f1: A{below}<T?>, f2: A{below}<map<str, T>>, \
                 f3: A{below}<stream<T>>, f4: A{below}<query<T>>, f5: A{below}<{{ x: T }}>, \
                 f6: A{below}<() -> T>, f7: A{below}<(T) -> int>"
            )
        };
        format!(
            "type A{i}<T> {{ {} }}\n\ntype B{i}<T> {{ {} }}",
            fields("A"),
            fields("B")
        )
    };
    let first =
        "type A0<T> { v: T }\n\ntype B0<T> { v: { z: T } }\n\ntype Both<T, K> { ...T, ...K }";
    declared(first, 5, each)
}

/// What is wrong with two overloads that begin like this.
fn functions(types: &str, one: &str, other: &str) -> Option<K> {
    let one = format!("fn f{one} -> str");
    let other = format!("fn f{other} -> int");
    fault(types, &[&one, &other])
}

#[test]
fn what_two_large_types_share_is_not_looked_into() {
    let types = eight_fields();
    let same = |found: Option<K>| matches!(found, Some(K::SameFirstParameter { .. }));
    assert_eq!(functions(&types, "(x: A5<int>)", "(x: B5<int>)"), None);
    // Nor if a type parameter is in it, by whatever name.
    assert_eq!(functions(&types, "<T>(x: A5<T>)", "<T>(x: B5<T>)"), None);
    assert_eq!(functions(&types, "<T>(x: B5<T>)", "<K>(x: A5<K>)"), None);
    let one = "<T, K>(x: { a: A5<T>, b: K })";
    let other = "<T, K>(x: { b: T, a: B5<K> })";
    assert_eq!(functions(&types, one, other), None);
    let other = "<T, K>(x: { b: T, a: A5<K> })";
    assert!(same(functions(&types, one, other)));
    // Nor if nothing says which of two type parameters is which.
    let one = "<T, K>(x: A5<Both<T, K>>)";
    assert_eq!(functions(&types, one, "<T, K>(x: B5<Both<T, K>>)"), None);
    assert_eq!(functions(&types, one, "<T, K>(x: B5<Both<K, T>>)"), None);
    assert!(same(functions(&types, one, "<T, K>(x: A5<Both<K, T>>)")));
}

#[test]
fn what_two_large_types_share_may_be_written_with_an_alias() {
    // `D16` is `R16` but for one of 2^16 fields, behind `a` or `b` by turns.
    let types = declared(
        "type Num = int\n\ntype R0<T> { v: T }\n\ntype D0<T> { v: { z: T } }",
        16,
        |i| {
            let below = i - 1;
            let [a, b] = if i % 2 == 0 { ["D", "R"] } else { ["R", "D"] };
            format!(
                "type R{i}<T> {{ a: R{below}<[T]>, b: R{below}<T?> }}\n\n\
                 type D{i}<T> {{ a: {a}{below}<[T]>, b: {b}{below}<T?> }}"
            )
        },
    );
    for n in [13, 16] {
        assert!(differ(&types, &format!("D{n}<Num>"), &format!("R{n}<int>")));
        assert!(differ(
            &types,
            &format!("R{n}<{{ a: Num }}>"),
            &format!("D{n}<{{ a: int }}>")
        ));
        assert!(!differ(
            &types,
            &format!("R{n}<Num>"),
            &format!("R{n}<int>")
        ));
        assert!(differ(&types, &format!("R{n}<Num>"), &format!("R{n}<str>")));
    }
}

#[test]
fn a_member_that_spreads_the_same_type_parameters_is_the_same() {
    let types = "\ntype Both<T, K> { ...T, ...K }\n";
    let choice = |members: &str| {
        let line = format!("fn f<T, K>(y: (T) -> K, x: {members}) -> str");
        fault(types, &[&line, "fn f(y: int) -> str"])
    };
    // The letters are those of one signature, so `T` is no `K`.
    assert_eq!(choice("Both<T, K> | Both<K, T>"), Some(K::RepeatedMember));
    assert_eq!(choice("Both<T, K> | Both<T, T>"), None);
    assert_eq!(choice("Both<T, T> | Both<K, K>"), None);
}

#[test]
fn a_comparison_that_is_given_up_says_so() {
    // Each holds itself with a larger argument, so no pair comes twice.
    let growing = "
type Grow<T> { next: Grow<[T]>?, item: T }

type Swell<T> { next: Swell<[T]>?, item: T }
";
    assert!(undecided(growing, "Grow<int>", "Swell<int>"));
    assert!(differ(growing, "Grow<int>", "Swell<str>"));
    assert_eq!(
        choice(growing, "Grow<int> | str | Swell<int>"),
        Some(K::UndecidedMember)
    );
    // The first fault in the text is reported, not the member written twice.
    assert_eq!(
        choice(growing, "Grow<int> | Swell<int> | Grow<int>"),
        Some(K::UndecidedMember)
    );
    assert_eq!(
        choice(growing, "Grow<int> | Grow<int>"),
        Some(K::RepeatedMember)
    );

    // The next round is 3,000 aliases away, and each of them counts.
    let far = |name: char, next: char| {
        let first = format!(
            "type {name}<T> {{ next: {next}3000<[T]>?, item: T }}\n\ntype {next}0<T> = {name}<T>"
        );
        declared(&first, 3_000, |i| {
            format!("type {next}{i}<T> = {next}{}<T>", i - 1)
        })
    };
    let types = [far('G', 'M'), far('H', 'N')].concat();
    assert!(undecided(&types, "G<int>", "H<int>"));
    assert!(differ(&types, "G<int>", "H<str>"));

    // Too many pairs to look at.
    assert!(undecided(&wide(), "C40<int>", "D40<int>"));
}
