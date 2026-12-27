//! Random plans against a model: a page is a tree here, and one function goes
//! through it and writes each character on its own. It shares nothing with the
//! module that is tested, not even the escapes.
#![forbid(unsafe_code)]

mod markup_support;

use std::hash::{DefaultHasher, Hasher};

use markup_support::*;
use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::Config;
use ryo_plan::common::Verb;
use ryo_plan::id::FuncId;
use ryo_plan::markup::{AttributeKind, Escape};
use ryo_rt::abi::{Item, Output, Owned, Val, Value, WriteStep};
use ryo_rt::cmp;
use ryo_rt::desc::{Format, OwnerBodies};
use ryo_web::markup::{Html, argument, fallback, write};

// ── the model ────────────────────────────────────────────────────────────────

/// What a page is, one after the other.
#[derive(Clone, Debug)]
enum Sign {
    Char(char),
    Part(Part),
}

fn write_page(page: &Page) -> Vec<Sign> {
    let mut out = Vec::new();
    for piece in &page.pieces {
        match piece {
            Piece::Constant(s) => say(s, "", &mut out),
            Piece::Content(escape, scale, _, v) => {
                write_content(v, &mut out, &|v, out| match (escape, v) {
                    (Escape::Text, V::Text(s)) => say(&scaled(s, *scale), "&<>", out),
                    (Escape::Raw, V::Text(s)) => say(s, "", out),
                    (Escape::Markup, V::Html(page)) => out.extend(write_page(page)),
                    _ => panic!("{v:?} for {escape:?}"),
                });
            }
            Piece::Attribute(name, kind, scale, _, v) => {
                let (value, escaped) = match (kind, v) {
                    (_, V::Null) | (_, V::Bool(false)) => continue,
                    (_, V::Bool(true)) => {
                        say(&format!(" {name}"), "", &mut out);
                        continue;
                    }
                    (AttributeKind::Raw, V::Text(s)) => (s.clone(), "&\""),
                    (AttributeKind::Action(verb), V::Text(s)) => (with_method(s, *verb), "&<>\""),
                    (_, V::Text(s)) => (scaled(s, *scale), "&<>\""),
                    (_, V::List(classes)) => {
                        let classes = classes.iter().map(|v| match v {
                            V::Text(s) => s.clone(),
                            v => panic!("{v:?} is no class"),
                        });
                        (classes.collect::<Vec<_>>().join(" "), "&<>\"")
                    }
                    _ => panic!("{v:?} for {kind:?}"),
                };
                say(&format!(" {name}=\""), "", &mut out);
                say(&value, escaped, &mut out);
                say("\"", "", &mut out);
            }
            Piece::Asset(name, kind, file) => {
                let address = asset(file).unwrap();
                let address = match kind {
                    AttributeKind::Action(verb) => with_method(&address, *verb),
                    _ => address,
                };
                say(&format!(" {name}=\""), "", &mut out);
                say(&address, "&<>\"", &mut out);
                say("\"", "", &mut out);
            }
            Piece::Deferred(part) => out.push(Sign::Part(part.clone())),
        }
    }
    out
}

/// Writes `s`, with an escape for each character that is in `escaped`.
fn say(s: &str, escaped: &str, out: &mut Vec<Sign>) {
    for c in s.chars() {
        let entity = match c {
            '&' => "&amp;",
            '<' => "&lt;",
            '>' => "&gt;",
            '"' => "&quot;",
            _ => "",
        };
        if escaped.contains(c) {
            out.extend(entity.chars().map(Sign::Char));
        } else {
            out.push(Sign::Char(c));
        }
    }
}

fn write_content(v: &V, out: &mut Vec<Sign>, leaf: &dyn Fn(&V, &mut Vec<Sign>)) {
    match v {
        V::Null => {}
        V::List(items) => items.iter().for_each(|v| write_content(v, out, leaf)),
        v => leaf(v, out),
    }
}

/// A `decimal` with so many digits after the point; it has no more of them.
fn scaled(s: &str, scale: Option<u8>) -> String {
    let Some(scale) = scale.filter(|&n| n > 0) else {
        return s.to_owned();
    };
    let (whole, digits) = s.split_once('.').unwrap_or((s, ""));
    format!("{whole}.{digits:0<width$}", width = scale.into())
}

fn with_method(address: &str, verb: Verb) -> String {
    let verb = format!("{verb:?}").to_lowercase();
    let (address, fragment) = match address.split_once('#') {
        Some((address, fragment)) => (address, format!("#{fragment}")),
        None => (address, String::new()),
    };
    let joint = if !address.contains('?') {
        "?"
    } else if address.find('?') == Some(address.len() - 1) {
        ""
    } else {
        "&"
    };
    format!("{address}{joint}_method={verb}{fragment}")
}

/// Whether the first thing that is written makes it a document, or `None` if
/// nothing is written.
fn begins(page: &Page) -> Option<bool> {
    page.pieces.iter().find_map(|piece| match piece {
        Piece::Constant(s) if s.is_empty() => None,
        // The address of a file is constant too, once there is an image.
        Piece::Constant(_) | Piece::Asset(..) => Some(page.document),
        Piece::Content(Escape::Markup, _, _, v) => begins_with(v),
        piece => {
            let one = markup_support::page([piece.clone()]);
            let writes = !write_page(&one).is_empty();
            writes.then_some(false)
        }
    })
}

fn begins_with(v: &V) -> Option<bool> {
    match v {
        V::Html(page) => begins(page),
        V::List(items) => items.iter().find_map(begins_with),
        _ => None,
    }
}

/// Whether the two are one value (§6.3, §14.8(9)).
fn same(a: &[Sign], b: &[Sign]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b).all(|pair| match pair {
            (Sign::Char(a), Sign::Char(b)) => a == b,
            (Sign::Part(a), Sign::Part(b)) => {
                let arguments = a.arguments.iter().zip(&b.arguments);
                a.component == b.component
                    && a.name == b.name
                    && a.arguments.len() == b.arguments.len()
                    && { arguments }.all(|(a, b)| same_value(&a.1, &b.1))
            }
            _ => false,
        })
}

fn same_value(a: &V, b: &V) -> bool {
    match (a, b) {
        (V::Html(a), V::Html(b)) => same(&write_page(a), &write_page(b)),
        (V::List(a), V::List(b)) => {
            a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same_value(a, b))
        }
        // Each of the others has one text form.
        (a, b) => a == b,
    }
}

// ── the real thing beside it ─────────────────────────────────────────────────

/// The value reads as the model writes the page, down to the arguments.
fn agrees(at: At<'_>, made: &Owned<'_>, page: &Page) {
    let read = Html::of(made.val()).unwrap();
    assert_eq!(
        read.is_document(),
        begins(page).unwrap_or(false),
        "{page:?}"
    );
    let mut texts = vec![String::new()];
    let mut parts = Vec::new();
    for sign in write_page(page) {
        match sign {
            Sign::Char(c) => texts.last_mut().unwrap().push(c),
            Sign::Part(part) => {
                parts.push(part);
                texts.push(String::new());
            }
        }
    }
    assert_eq!(read.parts() as usize, parts.len());
    for (i, text) in (0..).zip(&texts) {
        assert_eq!(read.text(i), text, "text {i} of {page:?}");
    }
    assert_eq!(read.whole(), parts.is_empty().then_some(&*texts[0]));
    for (i, part) in (0..).zip(&parts) {
        let there = read.part(i).unwrap();
        assert_eq!(there.component, FuncId(part.component));
        assert_eq!(there.name, part.name);
        assert_eq!(there.arguments as usize, part.arguments.len());
        for (j, (ty, v)) in (0..).zip(&part.arguments) {
            match (argument(made, i, j).unwrap(), v) {
                (Value::Obj(inner), V::Html(page)) => agrees(at, &inner, page),
                (there, v) => {
                    let expected = at.make(ty, v);
                    let equal = cmp::eq(&OwnerBodies, item(&there), item(&expected));
                    assert_eq!(equal, Ok(true), "argument {j} of part {i}");
                }
            }
        }
        match (fallback(made, i), &part.fallback) {
            (Some(there), Some(page)) => agrees(at, &there, page),
            (there, page) => assert!(there.is_none() && page.is_none()),
        }
    }
}

fn equal(a: Val<'_>, b: Val<'_>) -> bool {
    cmp::eq(&OwnerBodies, Item::Obj(a), Item::Obj(b)).unwrap()
}

fn hash(v: Val<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    cmp::hash(&OwnerBodies, Item::Obj(v), &mut hasher).unwrap();
    hasher.finish()
}

// ── random pages ─────────────────────────────────────────────────────────────

fn any_text() -> impl Strategy<Value = String> {
    let signs = [
        "&",
        "<",
        ">",
        "\"",
        "'",
        "`",
        "a",
        " ",
        "é",
        "&amp;",
        "&lt",
        "\n",
        "\r",
        "\0",
        "\\",
        "\u{2028}",
        "\u{1f333}",
        "0123456789abcdef",
    ];
    prop::collection::vec(select(signs.to_vec()), 0..8).prop_map(|all| all.concat())
}

/// A `decimal` of at most three digits after the point, in its text form.
fn a_decimal() -> impl Strategy<Value = String> {
    (any::<i32>(), 0usize..4).prop_map(|(n, digits)| {
        let sign = if n < 0 { "-" } else { "" };
        let all = format!("{:0>4}", n.unsigned_abs());
        let (whole, digits) = all.split_at(all.len() - digits);
        let whole = whole.trim_start_matches('0');
        let whole = if whole.is_empty() { "0" } else { whole };
        match (whole, digits.trim_end_matches('0')) {
            ("0", "") => "0".into(),
            (whole, "") => format!("{sign}{whole}"),
            (whole, digits) => format!("{sign}{whole}.{digits}"),
        }
    })
}

/// A value of one of the types with a text form that §14.3 names.
fn a_leaf(ty: &T) -> BoxedStrategy<V> {
    let of = |all: &'static [&'static str]| select(all).prop_map(text).boxed();
    match ty {
        T::Str | T::IdStr => any_text().prop_map(text).boxed(),
        T::Int | T::IdInt => any::<i64>().prop_map(|n| text(n.to_string())).boxed(),
        T::Decimal => a_decimal().prop_map(text).boxed(),
        T::Float => of(&["0", "0.1", "-2.5", "NaN", "Infinity", "1000000"]),
        T::Date => of(&["2024-02-29", "0001-01-01", "9999-12-31"]),
        T::Time => of(&["2024-02-29T07:05:00.000000Z", "1969-12-31T23:59:59.999999Z"]),
        T::Id => of(&[
            "tree_01h2xcejqtf2nbrexx3vqjhp41",
            "tree_00000000000000000000000000",
        ]),
        T::Size => of(&SIZES),
        T::Path => of(&[
            "/",
            "/a",
            "/a?",
            "/a?by=age&at=9",
            "/<b>?\"",
            "/a?_method=get",
        ]),
        T::Url => of(&[
            "https://a.test",
            "https://a.test/b?x=1&y#c?d",
            "https://a.test/?#",
            "mailto:a@b.test?subject=<>",
        ]),
        ty => panic!("{ty:?} has no text form here"),
    }
}

/// Values like `leaf`, or lists of them and `null`, up to three deep.
fn shaped(ty: T, leaf: BoxedStrategy<V>) -> BoxedStrategy<(T, V)> {
    let or_null = |v: BoxedStrategy<V>| prop_oneof![1 => Just(V::Null), 3 => v].boxed();
    let many = |v: BoxedStrategy<V>| prop::collection::vec(v, 0..4).prop_map(V::List).boxed();
    (0..8)
        .prop_flat_map(move |shape| {
            let (t, v) = (ty.clone(), leaf.clone());
            let (ty, v) = match shape {
                0 | 1 => (t, v),
                2 => (null(t), or_null(v)),
                3 => (list(t), many(v)),
                4 => (null(list(t)), or_null(many(v))),
                5 => (list(null(t)), many(or_null(v))),
                6 => (list(null(list(null(t)))), many(or_null(many(or_null(v))))),
                _ => (list(list(list(t))), many(many(many(v)))),
            };
            v.prop_map(move |v| (ty.clone(), v))
        })
        .boxed()
}

fn a_constant() -> impl Strategy<Value = Piece> {
    let all = [
        "",
        "<p>",
        "</p>",
        "<html>",
        "<br>",
        "&amp;",
        "a&lt;b",
        "é",
        "<i title=\"x\"",
    ];
    select(all.to_vec()).prop_map(constant)
}

fn a_text_hole() -> impl Strategy<Value = Piece> {
    let ty = select(&TEXTS);
    let hole = ty.prop_flat_map(|ty| {
        let scale = if ty == T::Decimal {
            prop::option::of(3u8..19).boxed()
        } else {
            Just(None).boxed()
        };
        (scale, shaped(ty.clone(), a_leaf(&ty)))
    });
    hole.prop_map(|(scale, (ty, v))| Piece::Content(Escape::Text, scale, ty, v))
}

fn a_raw_hole() -> impl Strategy<Value = Piece> {
    let some = shaped(T::Raw, any_text().prop_map(text).boxed());
    some.prop_map(|(ty, v)| Piece::Content(Escape::Raw, None, ty, v))
}

fn an_attribute() -> impl Strategy<Value = Piece> {
    use AttributeKind as K;
    let verb = select(&[Verb::Get, Verb::Post, Verb::Put, Verb::Patch, Verb::Delete]);
    let name = select(&["title", "x-y", "data-a"]);
    let locations = select(&[T::Path, T::Url]);
    let some = |ty: T| (Just(ty.clone()), a_leaf(&ty));
    let maybe = |ty: T| {
        let leaf = prop_oneof![1 => Just(V::Null), 3 => a_leaf(&ty)];
        (Just(null(ty)), leaf)
    };
    let classes = prop::collection::vec(a_leaf(&T::Str), 0..4).prop_map(V::List);
    let class = prop_oneof![
        some(T::Str),
        maybe(T::Str),
        (Just(list(T::Str)), classes.clone()),
        (Just(null(list(T::Str))), classes),
    ];
    let scale = prop::option::of(3u8..19);
    let decimal =
        (scale, a_leaf(&T::Decimal)).prop_map(|(scale, v)| (K::Plain, scale, T::Decimal, v));
    let plain = |(kind, (ty, v))| (kind, None, ty, v);
    let value = prop_oneof![
        (Just(K::Address), locations.clone().prop_flat_map(maybe)).prop_map(plain),
        (
            verb.clone().prop_map(K::Action),
            locations.prop_flat_map(some)
        )
            .prop_map(plain),
        (Just(K::Flag), any::<bool>()).prop_map(|(k, b)| (k, None, T::Bool, V::Bool(b))),
        (Just(K::Class), class).prop_map(plain),
        (Just(K::Plain), select(&TEXTS).prop_flat_map(some)).prop_map(plain),
        (Just(K::Plain), select(&TEXTS).prop_flat_map(maybe)).prop_map(plain),
        decimal,
        (Just(K::Raw), any_text()).prop_map(|(k, s)| (k, None, T::Raw, text(s))),
    ];
    let asset = (
        name.clone(),
        prop_oneof![Just(K::Address), verb.prop_map(K::Action)],
        select(&ASSETS),
    );
    prop_oneof![
        8 => (name, value).prop_map(|(name, (kind, scale, ty, v))| {
            Piece::Attribute(name.into(), kind, scale, ty, v)
        }),
        1 => asset.prop_map(|(name, kind, (file, _))| {
            Piece::Asset(name.into(), kind, file.into())
        }),
    ]
}

/// A part of one of six components. Each has its own types, since values of
/// two types never meet.
fn a_part(inner: BoxedStrategy<Page>) -> impl Strategy<Value = Piece> {
    let markup = inner.clone().prop_map(html).boxed();
    let one = |ty: T, v: BoxedStrategy<V>| v.prop_map(move |v| (ty.clone(), v)).boxed();
    let or_null = |v: BoxedStrategy<V>| prop_oneof![Just(V::Null), v].boxed();
    let texts = || a_leaf(&T::Str);
    let types: [Vec<BoxedStrategy<(T, V)>>; 6] = [
        vec![],
        vec![one(T::Str, texts())],
        vec![
            one(T::Int, a_leaf(&T::Int)),
            one(null(T::Str), or_null(texts())),
        ],
        vec![
            one(T::Html, markup.clone()),
            one(T::Bool, any::<bool>().prop_map(V::Bool).boxed()),
        ],
        vec![one(null(T::Decimal), or_null(a_leaf(&T::Decimal)))],
        vec![one(
            list(T::Html),
            prop::collection::vec(markup, 0..3)
                .prop_map(V::List)
                .boxed(),
        )],
    ];
    let all = (0..).zip(types).map(|(component, arguments)| {
        let fallback = prop::option::of(inner.clone());
        (arguments, fallback)
            .prop_map(move |(arguments, fallback)| {
                Piece::Deferred(Part {
                    component,
                    name: ["a.B", "a.C"][component as usize / 3].into(),
                    arguments,
                    fallback,
                })
            })
            .boxed()
    });
    proptest::strategy::Union::new(all)
}

fn a_page() -> impl Strategy<Value = Page> {
    let of = |piece: BoxedStrategy<Piece>| {
        let pieces = prop::collection::vec(piece, 0..6);
        (pieces, any::<bool>()).prop_map(|(pieces, document)| Page { pieces, document })
    };
    let flat = prop_oneof![a_constant(), a_text_hole(), a_raw_hole(), an_attribute()].boxed();
    of(flat.clone()).prop_recursive(4, 40, 6, move |inner| {
        let markup = shaped(T::Html, inner.clone().prop_map(html).boxed());
        let markup = markup.prop_map(|(ty, v)| nodes(ty, v));
        of(prop_oneof![4 => flat.clone(), 3 => markup, 2 => a_part(inner)].boxed())
    })
}

/// A page of few signs, so that two of them are often one value.
fn a_small_page() -> impl Strategy<Value = Page> {
    let flat = prop_oneof![
        select(&["", "a", "b", "&lt;"]).prop_map(constant),
        select(&["", "a", "b", "<"]).prop_map(|s| hole(T::Str, text(s))),
        select(&["", "a", "&lt;"]).prop_map(raw),
    ];
    let argument = select(&["a", "b"]).prop_map(|s| vec![(T::Str, text(s))]);
    let part = (0u32..2, argument, any::<bool>()).prop_map(|(component, arguments, spare)| {
        Piece::Deferred(Part {
            component,
            name: "a.B".into(),
            arguments,
            fallback: spare.then(|| page([constant("x")])),
        })
    });
    let nested = prop::collection::vec(flat.clone(), 0..3);
    let nested = nested.prop_map(|pieces| nodes(T::Html, html(page(pieces))));
    let piece = prop_oneof![4 => flat, 2 => part, 1 => nested];
    let pieces = prop::collection::vec(piece, 0..4);
    (pieces, any::<bool>()).prop_map(|(pieces, document)| Page { pieces, document })
}

/// The page with its deferred parts taken out, wherever they are.
fn without_parts(page: &mut Page) {
    page.pieces
        .retain(|piece| !matches!(piece, Piece::Deferred(_)));
    for piece in &mut page.pieces {
        if let Piece::Content(_, _, _, v) = piece {
            each_page(v, &mut without_parts);
        }
    }
}

fn each_page(v: &mut V, f: &mut dyn FnMut(&mut Page)) {
    match v {
        V::Html(page) => f(page),
        V::List(items) => items.iter_mut().for_each(|v| each_page(v, f)),
        _ => {}
    }
}

/// All that is written, or `None` if there are parts.
fn text_of(signs: &[Sign]) -> Option<String> {
    let char = |sign: &Sign| match sign {
        Sign::Char(c) => Some(*c),
        Sign::Part(_) => None,
    };
    signs.iter().map(char).collect()
}

/// The same value from other pieces: what `how` says for each of them.
fn respelled(of: &Page, how: &mut impl FnMut(u32) -> u32) -> Page {
    let mut pieces = Vec::new();
    for piece in &of.pieces {
        match (piece, text_of(&write_page(&page([piece.clone()])))) {
            (Piece::Deferred(part), _) => {
                let mut part = part.clone();
                part.fallback = match how(3) {
                    0 => None,
                    1 => Some(page([constant("instead")])),
                    _ => part.fallback,
                };
                for (_, v) in &mut part.arguments {
                    if let V::Html(page) = v {
                        **page = respelled(page, how);
                    }
                }
                pieces.push(Piece::Deferred(part));
            }
            // All that it writes, in another way.
            (_, Some(written)) => match how(5) {
                0 => pieces.push(constant(written)),
                1 => pieces.push(raw(&written)),
                2 => pieces.push(nodes(T::Html, html(page([constant(written)])))),
                3 => {
                    let at = written.char_indices().map(|(i, _)| i);
                    let at = at.collect::<Vec<_>>();
                    let at = at.get(how(at.len() as u32 + 1) as usize);
                    let (a, b) = written.split_at(at.copied().unwrap_or(written.len()));
                    pieces.extend([constant(a), hole(T::Str, text("")), raw(b)]);
                }
                _ => pieces.push(piece.clone()),
            },
            (_, None) => pieces.push(piece.clone()),
        }
    }
    if how(4) == 0 {
        pieces = vec![nodes(T::Html, html(page(pieces)))];
    }
    Page {
        pieces,
        document: how(2) == 0,
    }
}

fn config(cases: u32) -> Config {
    Config {
        cases,
        failure_persistence: None,
        ..Config::default()
    }
}

proptest! {
    #![proptest_config(config(3000))]

    #[test]
    fn a_page_is_what_the_model_writes(page in a_page()) {
        inside(|at| {
            let made = at.page(&page);
            agrees(at, &made, &page);
        });
    }

    #[test]
    fn a_page_without_parts_is_written_at_once(mut page in a_page()) {
        without_parts(&mut page);
        let text = text_of(&write_page(&page)).unwrap();
        let json: String = { text.chars() }
            .map(|c| match c {
                '"' => "\\\"".into(),
                '\\' => "\\\\".into(),
                '\n' => "\\n".into(),
                '\r' => "\\r".into(),
                c if c < ' ' => format!("\\u{:04x}", u32::from(c)),
                c => c.into(),
            })
            .collect::<Vec<String>>()
            .concat();
        inside(|at| {
            let made = at.page(&page);
            let (mut a, mut b) = (at.host(), at.host());
            let steps = [
                (write(&mut a.cx(), made.clone(), Output::new()), text.clone()),
                (
                    b.cx().write_owned(made, Format::Json, Output::new()),
                    format!("\"{json}\""),
                ),
            ];
            for (step, expected) in steps {
                let WriteStep::Done(out) = step else {
                    panic!("{step:?}")
                };
                assert_eq!(String::from_utf8(out.into_bytes()).unwrap(), expected);
            }
        });
    }

    #[test]
    fn other_pieces_of_one_form_are_one_value(
        page in a_page(),
        how in prop::collection::vec(any::<u32>(), 1..40),
    ) {
        let mut i = 0;
        let other = respelled(&page, &mut |n| {
            i += 1;
            how[i % how.len()] % n
        });
        prop_assert!(same(&write_page(&page), &write_page(&other)), "the test is wrong");
        inside(|at| {
            let (a, b) = (at.page(&page), at.page(&other));
            assert!(equal(a.val(), b.val()), "{page:?} and {other:?}");
            assert!(equal(b.val(), a.val()));
            assert_eq!(hash(a.val()), hash(b.val()));
        });
    }

    #[test]
    fn two_pages_are_equal_if_the_model_says_so(a in a_small_page(), b in a_small_page()) {
        let expected = same(&write_page(&a), &write_page(&b));
        inside(|at| {
            let (x, y) = (at.page(&a), at.page(&b));
            assert_eq!(equal(x.val(), y.val()), expected, "{a:?} and {b:?}");
            assert_eq!(equal(y.val(), x.val()), expected);
            if expected {
                assert_eq!(hash(x.val()), hash(y.val()));
            }
        });
    }
}

/// The last property says something of both answers.
#[test]
fn small_pages_are_often_one_value() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    let mut runner = TestRunner::deterministic();
    let mut draw = || {
        let tree = a_small_page().new_tree(&mut runner).unwrap();
        write_page(&tree.current())
    };
    let equal = (0..2000).filter(|_| same(&draw(), &draw())).count();
    assert!((60..1000).contains(&equal), "{equal} of 2000");
}
