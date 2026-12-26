//! What each hole takes and what it writes, byte by byte (§14.3, §14.8).
#![forbid(unsafe_code)]

mod markup_support;

use markup_support::*;
use ryo_codec::text::location::{CLASS, Location, PATH_HOOKS};
use ryo_plan::Plan;
use ryo_plan::common::{Place, Verb};
use ryo_plan::examples::names::types;
use ryo_plan::examples::nursery;
use ryo_plan::id::{BUILTIN_TYPES, FuncId, TypeId};
use ryo_plan::markup::{AttributeKind, Escape, MarkupPiece};
use ryo_rt::abi::{Fault, FaultKind, Item, NewBody, NewObj, Owned, Value};
use ryo_rt::desc::{DescBuilder, DescId, IdKey, Kind, OpaqueClass, TyRef};
use ryo_rt::layout::{Scalar, Uuid};
use ryo_rt::region::{Region, RegionHost};
use ryo_rt::text::value::new_str;
use ryo_web::markup::{
    Builder, HTML_HOOKS, Html, Markup, Operands, RAW_HOOKS, argument, fallback, new_raw,
};

/// A page of these pieces is written as this.
#[track_caller]
fn writes(pieces: impl Into<Vec<Piece>>, expected: &str) {
    let page = page(pieces);
    inside(|at| assert_eq!(whole(&at.page(&page)), expected, "{page:?}"));
}

/// What a page of these pieces writes.
fn written(pieces: impl Into<Vec<Piece>>) -> String {
    let page = page(pieces);
    inside(|at| whole(&at.page(&page)))
}

/// Every character with an escape, some without one that a parser of HTML
/// changes, and some that are escapes already.
const HOSTILE: &str = "&<>\"'`&amp;&lt\0\r\n\u{2028}\u{1f333}";

// ── the escapes, by position ─────────────────────────────────────────────────

#[test]
fn between_tags_three_characters_are_escaped() {
    // §14.8(10): not the quote, and nothing else.
    writes(
        [hole(T::Str, text(HOSTILE))],
        "&amp;&lt;&gt;\"'`&amp;amp;&amp;lt\0\r\n\u{2028}\u{1f333}",
    );
}

#[test]
fn in_an_attribute_four_characters_are_escaped() {
    let expected = "&amp;&lt;&gt;&quot;'`&amp;amp;&amp;lt\0\r\n\u{2028}\u{1f333}";
    for (kind, ty) in [
        (AttributeKind::Plain, T::Str),
        (AttributeKind::Plain, T::IdStr),
        (AttributeKind::Class, T::Str),
    ] {
        writes(
            [attribute("title", kind, ty, text(HOSTILE))],
            &format!(" title=\"{expected}\""),
        );
    }
}

#[test]
fn what_is_trusted_is_written_as_it_is_between_tags() {
    // §14.3(4).
    writes([raw(HOSTILE)], HOSTILE);
}

#[test]
fn what_is_trusted_has_two_characters_escaped_in_an_attribute() {
    // §14.3(4): `<` and `>` stay.
    writes(
        [attribute(
            "onclick",
            AttributeKind::Raw,
            T::Raw,
            text(HOSTILE),
        )],
        " onclick=\"&amp;<>&quot;'`&amp;amp;&amp;lt\0\r\n\u{2028}\u{1f333}\"",
    );
}

#[test]
fn constants_are_written_as_they_are() {
    // They are escaped already, so an escape in one stays one.
    writes(
        [
            constant("<b title=\"a &amp; b\">1 &lt; 2</b>"),
            hole(T::Str, text("&amp;")),
            constant("&quot;"),
        ],
        "<b title=\"a &amp; b\">1 &lt; 2</b>&amp;amp;&quot;",
    );
}

#[test]
fn an_escape_is_found_wherever_it_stands() {
    // At each place of a text that is longer than two steps of the search, and
    // next to another.
    for length in [1, 2, 15, 16, 17, 31, 32, 33, 40] {
        for at in 0..length {
            for (c, escaped) in [
                ('&', "&amp;"),
                ('<', "&lt;"),
                ('>', "&gt;"),
                ('"', "&quot;"),
            ] {
                for twice in [false, at + 1 < length] {
                    let mut plain = vec!["é"; length];
                    let c = c.to_string();
                    plain[at] = &c;
                    let mut expected = plain.clone();
                    expected[at] = escaped;
                    if twice {
                        plain[at + 1] = "<";
                        expected[at + 1] = "&lt;";
                    }
                    let title = [attribute(
                        "title",
                        AttributeKind::Plain,
                        T::Str,
                        text(plain.concat()),
                    )];
                    writes(title, &format!(" title=\"{}\"", expected.concat()));
                }
            }
        }
    }
}

// ── the types of a hole between tags ─────────────────────────────────────────

/// Of each type with a text form, a value and that form.
fn forms() -> Vec<(T, &'static str)> {
    vec![
        (T::Str, "oak"),
        (T::Int, "-9223372036854775808"),
        (T::Decimal, "12.5"),
        (T::Float, "0.1"),
        (T::Float, "-Infinity"),
        (T::Date, "2024-02-29"),
        (T::Time, "2024-02-29T07:05:00.000000Z"),
        (T::Id, "tree_01h2xcejqtf2nbrexx3vqjhp41"),
        (T::IdStr, "north-7"),
        (T::IdInt, "42"),
        (T::Size, "extra_large"),
        (T::Path, "/trees/42?by=age"),
        (T::Url, "https://park.test/a?b=c#d"),
    ]
}

#[test]
fn the_ten_types_are_written_in_their_text_form() {
    for (ty, form) in forms() {
        writes([hole(ty.clone(), text(form))], form);
        writes([hole(null(ty.clone()), text(form))], form);
        writes(
            [attribute("value", AttributeKind::Plain, ty, text(form))],
            &format!(" value=\"{form}\""),
        );
    }
}

#[test]
fn text_forms_are_escaped_too() {
    // Of these a `Path` and a `Url` can hold a character that is escaped, and an
    // `id` whose key is a text.
    writes(
        [
            hole(T::Path, text("/a?by=age&at=\"<2>\"")),
            hole(T::Url, text("http://a.test/?x&\"<y>\"")),
            hole(T::IdStr, text("<&>\"")),
        ],
        "/a?by=age&amp;at=\"&lt;2&gt;\"http://a.test/?x&amp;\"&lt;y&gt;\"&lt;&amp;&gt;\"",
    );
}

#[test]
fn a_scale_gives_a_decimal_its_digits() {
    let price = |scale, value: &str| {
        let ty = T::Decimal;
        written([
            Piece::Content(Escape::Text, scale, ty.clone(), text(value)),
            Piece::Attribute(
                "data-price".into(),
                AttributeKind::Plain,
                scale,
                ty,
                text(value),
            ),
        ])
    };
    assert_eq!(price(None, "12.5"), "12.5 data-price=\"12.5\"");
    assert_eq!(price(Some(2), "12.5"), "12.50 data-price=\"12.50\"");
    assert_eq!(price(Some(0), "12"), "12 data-price=\"12\"");
    assert_eq!(
        price(Some(18), "-0.5"),
        "-0.500000000000000000 data-price=\"-0.500000000000000000\""
    );
    // In a list as well.
    let prices = V::List(vec![text("1"), V::Null, text("2.5")]);
    writes(
        [Piece::Content(
            Escape::Text,
            Some(1),
            list(null(T::Decimal)),
            prices,
        )],
        "1.02.5",
    );
}

#[test]
fn null_and_an_empty_list_write_nothing_between_tags() {
    for (ty, _) in forms() {
        let ty = null(ty);
        writes([constant("a"), hole(ty, V::Null), constant("b")], "ab");
    }
    writes(
        [
            nodes(null(T::Html), V::Null),
            Piece::Content(Escape::Raw, None, null(T::Raw), V::Null),
            hole(null(list(T::Str)), V::Null),
            hole(list(T::Str), V::List(vec![])),
            nodes(list(list(T::Html)), V::List(vec![V::List(vec![])])),
            hole(T::Str, text("")),
        ],
        "",
    );
}

#[test]
fn a_list_is_written_with_nothing_between_its_elements() {
    writes([hole(list(T::Str), texts(["a", "<", "", "b"]))], "a&lt;b");
    writes([hole(list(T::Int), texts(["1", "-2", "3"]))], "1-23");
    let item = |s: &str| {
        html(page([
            constant("<li>"),
            hole(T::Str, text(s)),
            constant("</li>"),
        ]))
    };
    writes(
        [nodes(list(T::Html), V::List(vec![item("&"), item("b")]))],
        "<li>&amp;</li><li>b</li>",
    );
    let trusted = Piece::Content(Escape::Raw, None, list(T::Raw), texts(["<i>", "</i>"]));
    writes([trusted], "<i></i>");
}

#[test]
fn lists_in_lists_are_written_in_order() {
    // What an `if` and a `for` in a `for` give.
    let b = |s: &str| html(page([constant(format!("<b>{s}</b>"))]));
    let rows = V::List(vec![
        V::List(vec![b("1"), b("2")]),
        V::List(vec![]),
        V::Null,
        V::List(vec![b("3")]),
    ]);
    writes(
        [nodes(list(null(list(T::Html))), rows)],
        "<b>1</b><b>2</b><b>3</b>",
    );
    let sometimes = V::List(vec![b("1"), V::Null, b("2"), V::Null]);
    writes([nodes(list(null(T::Html)), sometimes)], "<b>1</b><b>2</b>");
    let deep = V::List(vec![
        V::List(vec![texts(["a", "b"]), texts([]), texts(["c"])]),
        V::List(vec![]),
        V::List(vec![texts(["d"])]),
    ]);
    writes([hole(list(list(list(T::Str))), deep)], "abcd");
}

#[test]
fn nested_markup_is_not_escaped_again() {
    let inner = page([constant("<i>"), hole(T::Str, text("<&>")), constant("</i>")]);
    let outer = page([
        constant("<p>"),
        nodes(T::Html, html(inner)),
        constant("</p>"),
    ]);
    writes([nodes(T::Html, html(outer))], "<p><i>&lt;&amp;&gt;</i></p>");
}

// ── attributes ───────────────────────────────────────────────────────────────

#[test]
fn an_attribute_without_a_value_is_not_there() {
    // §14.8(3): neither its name nor its blank.
    use AttributeKind as K;
    for (kind, ty) in [
        (K::Address, T::Path),
        (K::Address, T::Url),
        (K::Class, T::Str),
        (K::Class, list(T::Str)),
        (K::Plain, T::Str),
        (K::Plain, T::Int),
        (K::Plain, T::Size),
    ] {
        writes(
            [
                constant("<p"),
                attribute("x", kind, null(ty), V::Null),
                constant(">"),
            ],
            "<p>",
        );
    }
}

#[test]
fn an_empty_value_is_a_value() {
    use AttributeKind as K;
    writes(
        [attribute("title", K::Plain, T::Str, text(""))],
        " title=\"\"",
    );
    writes(
        [attribute("title", K::Plain, null(T::Str), text(""))],
        " title=\"\"",
    );
    writes(
        [attribute("class", K::Class, T::Str, text(""))],
        " class=\"\"",
    );
    writes(
        [attribute("class", K::Class, list(T::Str), texts([]))],
        " class=\"\"",
    );
    writes(
        [attribute("style", K::Raw, T::Raw, text(""))],
        " style=\"\"",
    );
}

#[test]
fn a_flag_is_its_bare_name() {
    let flag = |b| {
        [
            constant("<input"),
            attribute("checked", AttributeKind::Flag, T::Bool, V::Bool(b)),
            constant(">"),
        ]
    };
    writes(flag(true), "<input checked>");
    writes(flag(false), "<input>");
}

#[test]
fn an_address_is_escaped() {
    let address = |ty, v| [attribute("href", AttributeKind::Address, ty, text(v))];
    writes(
        address(T::Path, "/a?by=age&at=\"<2>\""),
        " href=\"/a?by=age&amp;at=&quot;&lt;2&gt;&quot;\"",
    );
    writes(
        address(null(T::Url), "mailto:a@b.test?subject=<&>"),
        " href=\"mailto:a@b.test?subject=&lt;&amp;&gt;\"",
    );
}

#[test]
fn classes_are_joined_with_one_blank() {
    let class = |v| [attribute("class", AttributeKind::Class, list(T::Str), v)];
    writes(
        class(texts(["a", "b c", "<&>\""])),
        " class=\"a b c &lt;&amp;&gt;&quot;\"",
    );
    writes(class(texts(["a"])), " class=\"a\"");
    // An empty one is one more element (interim).
    writes(class(texts(["a", "", "b"])), " class=\"a  b\"");
    writes(class(texts(["", ""])), " class=\" \"");
}

#[test]
fn attributes_are_written_in_the_order_of_the_plan() {
    use AttributeKind as K;
    writes(
        [
            constant("<a id=\"x\""),
            attribute("title", K::Plain, T::Int, text("5")),
            attribute("hidden", K::Flag, T::Bool, V::Bool(true)),
            attribute("lang", K::Plain, null(T::Str), V::Null),
            attribute("href", K::Address, T::Path, text("/")),
            attribute("onclick", K::Raw, T::Raw, text("a<b&&c(\"\")")),
            constant("></a>"),
        ],
        "<a id=\"x\" title=\"5\" hidden href=\"/\" onclick=\"a<b&amp;&amp;c(&quot;&quot;)\"></a>",
    );
}

// ── the method of a form ─────────────────────────────────────────────────────

const VERBS: [(Verb, &str); 5] = [
    (Verb::Get, "get"),
    (Verb::Post, "post"),
    (Verb::Put, "put"),
    (Verb::Patch, "patch"),
    (Verb::Delete, "delete"),
];

#[test]
fn a_form_has_its_method_at_the_end_of_its_query() {
    // §14.8(8). The address, and what is before and after the method.
    let paths = [
        ("/a", "/a?", ""),
        ("/", "/?", ""),
        ("/a?", "/a?", ""),
        ("/a?x=1", "/a?x=1&amp;", ""),
        ("/a?by=age&at=9", "/a?by=age&amp;at=9&amp;", ""),
        ("/a?x=1&", "/a?x=1&amp;&amp;", ""),
        ("/a?x?", "/a?x?&amp;", ""),
        ("/a??", "/a??&amp;", ""),
        ("/a?_method=get", "/a?_method=get&amp;", ""),
        ("/\"<b>\"", "/&quot;&lt;b&gt;&quot;?", ""),
    ];
    let urls = [
        ("https://a.test", "https://a.test?", ""),
        ("https://a.test/b#c", "https://a.test/b?", "#c"),
        ("https://a.test/b?#c", "https://a.test/b?", "#c"),
        ("https://a.test/b?x=1#c", "https://a.test/b?x=1&amp;", "#c"),
        // A question mark in the fragment begins no query.
        ("https://a.test/b#c?d&e", "https://a.test/b?", "#c?d&amp;e"),
        ("https://a.test/b?x#", "https://a.test/b?x&amp;", "#"),
    ];
    let paths = paths.map(|row| (T::Path, row));
    let urls = urls.map(|row| (T::Url, row));
    for (verb, name) in VERBS {
        for (ty, (address, before, after)) in paths.iter().chain(&urls) {
            let kind = AttributeKind::Action(verb);
            writes(
                [attribute("action", kind, ty.clone(), text(*address))],
                &format!(" action=\"{before}_method={name}{after}\""),
            );
        }
    }
}

// ── files ────────────────────────────────────────────────────────────────────

#[test]
fn the_address_of_a_file_is_escaped_into_the_constants() {
    let file = |kind, file: &str| {
        [
            constant("<x"),
            Piece::Asset("src".into(), kind, file.into()),
        ]
    };
    let address = AttributeKind::Address;
    writes(file(address, "park.css"), "<x src=\"/assets/park.31c.css\"");
    writes(
        file(address, "odd.svg"),
        "<x src=\"/assets/odd.svg?a=1&amp;b=&quot;&lt;2&gt;&quot;#top\"",
    );
    let put = AttributeKind::Action(Verb::Put);
    writes(
        file(put, "park.css"),
        "<x src=\"/assets/park.31c.css?_method=put\"",
    );
    writes(
        file(put, "odd.svg"),
        "<x src=\"/assets/odd.svg?a=1&amp;b=&quot;&lt;2&gt;&quot;&amp;_method=put#top\"",
    );
    writes(
        file(put, "elsewhere.js"),
        "<x src=\"https://files.test/x.js?_method=put\"",
    );
}

#[test]
fn a_file_is_asked_for_once_for_each_place_and_never_in_a_run() {
    let asked = std::cell::RefCell::new(Vec::new());
    let page = page([
        constant("<link"),
        Piece::Asset("href".into(), AttributeKind::Address, "park.css".into()),
        constant("><script"),
        Piece::Asset("src".into(), AttributeKind::Address, "elsewhere.js".into()),
        constant("></script>"),
    ]);
    inside(|at| {
        let (plan, _) = lowered(at.world, &page);
        let ready = Markup::new(&plan, &at.world.descs, &|file| {
            asked.borrow_mut().push(file.to_owned());
            asset(file)
        });
        let ready = ready.unwrap();
        assert_eq!(asked.take(), ["park.css", "elsewhere.js"]);
        for _ in 0..2 {
            let made = ready.build(&mut at.host().cx(), &Ops(vec![])).unwrap();
            assert_eq!(
                whole(&made),
                "<link href=\"/assets/park.31c.css\">\
                 <script src=\"https://files.test/x.js?\"></script>"
            );
        }
        assert!(asked.take().is_empty());
        // One step is left, since all of it is constant.
        assert_eq!(format!("{ready:?}"), "Markup(park.ryo:7:3, 1 steps)");
    });
}

#[test]
fn one_plan_serves_all_workers() {
    fn shared<T: Send + Sync + 'static>(_: &T) {}
    let plan = plan_of(&WORLD, &[T::Str], vec![]);
    let ready = Markup::new(&plan, &WORLD.descs, &asset).unwrap();
    shared(&ready);
}

// ── plans that are refused ───────────────────────────────────────────────────

/// Making a page of this piece ready fails.
#[track_caller]
fn refused(piece: Piece) -> String {
    let world = &WORLD;
    let (plan, _) = lowered(world, &page([constant("<p"), piece]));
    let message = internal(Markup::new(&plan, &world.descs, &asset));
    let after = message.strip_prefix("park.ryo:7:3: ");
    after.unwrap_or_else(|| panic!("{message}")).to_owned()
}

/// All types without parts.
fn leaves() -> impl Iterator<Item = T> {
    TEXTS.into_iter().chain(OTHERS)
}

fn ready(piece: Piece) -> Result<Markup, Fault> {
    let world = &WORLD;
    let (plan, _) = lowered(world, &page([constant("<p"), piece]));
    Markup::new(&plan, &world.descs, &asset)
}

#[test]
fn a_hole_between_tags_takes_the_types_of_its_escape() {
    for ty in leaves() {
        let takes = |escape| match escape {
            Escape::Text => TEXTS.contains(&ty),
            Escape::Markup => ty == T::Html,
            Escape::Raw => ty == T::Raw,
        };
        for escape in [Escape::Text, Escape::Markup, Escape::Raw] {
            // In a list and nullable as well, in any order.
            let lists = [list(ty.clone()), list(null(ty.clone()))];
            let types = [
                ty.clone(),
                null(ty.clone()),
                null(lists[0].clone()),
                list(null(lists[1].clone())),
                list(list(lists[0].clone())),
            ];
            for ty in types.into_iter().chain(lists) {
                let piece = Piece::Content(escape, None, ty.clone(), V::Null);
                if takes(escape) {
                    ready(piece).unwrap_or_else(|e| panic!("{ty:?} {escape:?}: {e:?}"));
                } else {
                    assert!(refused(piece).contains("cannot stand between tags"));
                }
            }
        }
    }
}

#[test]
fn an_attribute_takes_the_types_of_its_kind() {
    use AttributeKind as K;
    for ty in leaves() {
        let address = matches!(ty, T::Path | T::Url);
        let is_text = TEXTS.contains(&ty);
        // Whether it takes the type, one that can be `null`, a list, and a list
        // of what can be `null`.
        let rows = [
            (K::Address, [address, address, false, false]),
            (K::Action(Verb::Put), [address, false, false, false]),
            (K::Flag, [ty == T::Bool, false, false, false]),
            (K::Class, [ty == T::Str, ty == T::Str, ty == T::Str, false]),
            (K::Plain, [is_text, is_text, false, false]),
            (K::Raw, [ty == T::Raw, false, false, false]),
        ];
        let types = [
            ty.clone(),
            null(ty.clone()),
            list(ty.clone()),
            list(null(ty.clone())),
        ];
        for (kind, takes) in rows {
            for (ty, takes) in types.iter().zip(takes) {
                let piece = attribute("x", kind, ty.clone(), V::Null);
                if takes {
                    ready(piece).unwrap_or_else(|e| panic!("{ty:?} as {kind:?}: {e:?}"));
                } else {
                    let message = refused(piece);
                    assert!(message.contains("cannot stand in the attribute \"x\""));
                }
            }
        }
        // A list in a list is no list of classes.
        let deep = attribute("x", K::Class, list(list(ty.clone())), V::Null);
        assert!(ready(deep).is_err());
        assert_eq!(
            ready(attribute("x", K::Class, null(list(ty.clone())), V::Null)).is_ok(),
            ty == T::Str
        );
    }
}

#[test]
fn a_refusal_names_the_type_and_the_place() {
    assert_eq!(
        refused(hole(null(T::Bool), V::Null)),
        "operand 0, a `bool?`, cannot stand between tags"
    );
    assert_eq!(
        refused(attribute("href", AttributeKind::Address, T::Str, text(""))),
        "operand 0, a `str`, cannot stand in the attribute \"href\""
    );
    let file = |kind, file: &str| refused(Piece::Asset("src".into(), kind, file.into()));
    assert_eq!(
        file(AttributeKind::Address, "none.css"),
        "no address for the file \"none.css\""
    );
    for kind in [
        AttributeKind::Flag,
        AttributeKind::Class,
        AttributeKind::Plain,
        AttributeKind::Raw,
    ] {
        assert_eq!(file(kind, "park.css"), "a file in the attribute \"src\"");
    }
    let scale = Piece::Content(Escape::Text, Some(19), T::Decimal, text("1"));
    assert_eq!(refused(scale), "operand 0 has too many digits");
}

#[test]
fn a_fallback_is_markup() {
    let world = &WORLD;
    let deferred = |fallback, arguments: &[u32]| MarkupPiece::Deferred {
        component: FuncId(1),
        name: "park.Weather".into(),
        arguments: arguments.into(),
        fallback,
    };
    let new = |types: &[T], piece| {
        let plan = plan_of(world, types, vec![piece]);
        Markup::new(&plan, &world.descs, &asset)
    };
    new(&[T::Html], deferred(Some(0), &[])).unwrap();
    for ty in [null(T::Html), list(T::Html), T::Str, T::Raw] {
        let message = internal(new(&[ty], deferred(Some(0), &[])));
        assert!(message.ends_with("cannot stand for a deferred part"));
    }
    // Any type is an argument.
    for ty in leaves() {
        new(&[ty.clone(), null(list(ty))], deferred(None, &[0, 1, 0])).unwrap();
    }
    let message = internal(new(&[T::Html], deferred(Some(1), &[])));
    assert_eq!(message, "park.ryo:7:3: there is no operand 1");
    let message = internal(new(&[T::Html], deferred(None, &[0, 7])));
    assert_eq!(message, "park.ryo:7:3: there is no operand 7");
}

#[test]
fn a_list_of_itself_has_no_place() {
    // Each of these two types is a list of the other, and nothing else is in them.
    let mut b = DescBuilder::new();
    b.set_hooks(DescId::HTML, &HTML_HOOKS).unwrap();
    let (one, two) = (b.reserve("One"), b.reserve("Two"));
    for (list, elem) in [(one, two), (two, one)] {
        let elem = TyRef::nullable(elem);
        b.define(list, Kind::List { elem }).unwrap();
    }
    let descs = b.build().unwrap();
    for escape in [Escape::Text, Escape::Markup, Escape::Raw] {
        let hole = MarkupPiece::Content {
            operand: 0,
            escape,
            scale: None,
        };
        let mut plan = plan_of(&WORLD, &[T::Int], vec![hole]);
        plan.signature.params[0].id = TypeId(one.0);
        let message = internal(Markup::new(&plan, &descs, &asset));
        let said = "park.ryo:7:3: operand 0, a `One`, cannot stand between tags";
        assert_eq!(message, said);
    }
}

#[test]
fn an_operand_has_to_be_in_the_signature() {
    let world = &WORLD;
    let hole = |operand| MarkupPiece::Content {
        operand,
        escape: Escape::Text,
        scale: None,
    };
    let plan = plan_of(world, &[T::Int], vec![hole(0), hole(1)]);
    let message = internal(Markup::new(&plan, &world.descs, &asset));
    assert_eq!(message, "park.ryo:7:3: there is no operand 1");
    let mut plan = plan_of(world, &[T::Int], vec![hole(0)]);
    plan.signature.params[0].id = TypeId(u32::MAX);
    plan.place = Place::new("odd\nname.ryo", 0, 0);
    let message = internal(Markup::new(&plan, &world.descs, &asset));
    assert_eq!(
        message,
        "odd\\nname.ryo:1:1: operand 0 has a type without a descriptor"
    );
}

// ── operands that are not what the plan says ─────────────────────────────────

/// Runs a plan of the one hole `piece`, whose operand has the type `ty`, with
/// this value of another type.
#[track_caller]
fn misled(piece: &Piece, other: &T, v: &V) {
    inside(|at| {
        let (plan, _) = lowered(at.world, &page([constant("<p"), piece.clone()]));
        let operand = at.make(other, v);
        let fault = at.run(&plan, &Ops(vec![operand]));
        let message = internal(fault);
        assert_eq!(message, "park.ryo:7:3: operand 0 is not of its type");
    });
}

/// One value of each type.
fn values() -> Vec<(T, V)> {
    let mut values: Vec<_> = forms().into_iter().map(|(ty, s)| (ty, text(s))).collect();
    values.extend([
        (T::Bool, V::Bool(true)),
        (T::Duration, text("PT5S")),
        (T::Html, html(page([constant("<b>")]))),
        (T::Html, html(page([part(1, "a.B", [])]))),
        (T::Raw, text("<b>")),
        (T::Tree, V::Tree("oak".into(), 9)),
        (T::Slow, V::Slow(0, false)),
        (T::Door, V::Door),
        (T::Twin, text("<b>")),
        (null(T::Str), V::Null),
        (list(T::Str), texts(["a"])),
        (list(T::Int), texts(["1"])),
        (list(T::Html), V::List(vec![html(page([constant("<b>")]))])),
        (list(T::Raw), texts(["<b>"])),
        (list(list(T::Str)), V::List(vec![texts(["a"])])),
    ]);
    values
}

/// The key of a table is stored as what it is declared to be, so nothing in the
/// value says that it is one.
fn stored(ty: &T) -> T {
    match ty {
        T::IdStr => T::Str,
        T::IdInt => T::Int,
        ty => ty.clone(),
    }
}

#[test]
fn a_value_of_another_type_is_never_written() {
    use AttributeKind as K;
    for (ty, v) in values() {
        for (other, w) in values() {
            if stored(&ty) == stored(&other) || v == V::Null {
                continue;
            }
            let pieces = match &ty {
                T::Html => vec![nodes(ty.clone(), v.clone())],
                T::List(t) if **t == T::Html => vec![nodes(ty.clone(), v.clone())],
                T::Raw => vec![
                    Piece::Content(Escape::Raw, None, T::Raw, v.clone()),
                    attribute("x", K::Raw, T::Raw, v.clone()),
                ],
                T::List(t) if **t == T::Raw => {
                    vec![Piece::Content(Escape::Raw, None, ty.clone(), v.clone())]
                }
                T::Bool => vec![attribute("x", K::Flag, T::Bool, v.clone())],
                T::Duration | T::Tree | T::Card | T::Slow | T::Door | T::Twin => vec![],
                T::List(t) => {
                    let mut pieces = vec![hole(ty.clone(), v.clone())];
                    if **t == T::Str {
                        pieces.push(attribute("x", K::Class, ty.clone(), v.clone()));
                    }
                    pieces
                }
                _ => {
                    let mut pieces = vec![
                        hole(ty.clone(), v.clone()),
                        attribute("x", K::Plain, ty.clone(), v.clone()),
                    ];
                    if matches!(ty, T::Path | T::Url) {
                        let kinds = [K::Address, K::Action(Verb::Put)];
                        pieces.extend(kinds.map(|k| attribute("x", k, ty.clone(), v.clone())));
                    }
                    if ty == T::Str {
                        pieces.push(attribute("x", K::Class, T::Str, v.clone()));
                    }
                    pieces
                }
            };
            for piece in pieces {
                misled(&piece, &other, &w);
            }
        }
    }
}

#[test]
fn a_type_without_the_hooks_of_raw_is_no_raw() {
    // The library calls `Raw` a handle, and its class is that of a function. But
    // no handle is one, and no other type of that class. A plan in which one
    // stands for a `Raw` is refused, and so is a value that comes in its place.
    let holes = |ty: &T| {
        [
            Piece::Content(Escape::Raw, None, ty.clone(), V::Null),
            attribute("style", AttributeKind::Raw, ty.clone(), V::Null),
        ]
    };
    for (ty, name, v) in [
        (T::Door, "Door", V::Door),
        (T::Twin, "Twin", text("<b>")),
        (T::Path, "Path", text("/<b>")),
    ] {
        let [between, inside] = holes(&ty).map(refused);
        let of = format!("operand 0, a `{name}`, cannot stand");
        assert_eq!(between, format!("{of} between tags"));
        assert_eq!(inside, format!("{of} in the attribute \"style\""));
        for piece in holes(&T::Raw) {
            misled(&piece, &ty, &v);
        }
    }
}

#[test]
fn a_raw_whose_bytes_are_no_text_is_not_written() {
    // No native makes one, but anybody can who has the descriptor.
    inside(|at| {
        for piece in [
            raw(""),
            attribute("style", AttributeKind::Raw, T::Raw, text("")),
        ] {
            let (plan, _) = lowered(at.world, &page([piece]));
            let desc = at.world.desc(&T::Raw);
            let mut body = NewBody::new(&mut at.host().cx(), desc, 0, 2).unwrap();
            body.bytes_mut().copy_from_slice(b"a\xff");
            let made = at.run(&plan, &Ops(vec![Value::Obj(body.finish())]));
            assert_eq!(internal(made), "park.ryo:7:3: operand 0 is not of its type");
        }
    });
}

#[test]
fn an_operand_that_is_missing_is_a_fault() {
    use AttributeKind as K;
    let fallback = page([constant("<i>")]);
    let pieces = [
        hole(T::Str, text("a")),
        hole(null(T::Str), V::Null),
        nodes(T::Html, html(fallback.clone())),
        attribute("x", K::Plain, null(T::Str), V::Null),
        attribute("x", K::Flag, T::Bool, V::Bool(true)),
        part(1, "a.B", [(T::Int, text("1"))]),
        part_or(1, "a.B", fallback),
    ];
    inside(|at| {
        for piece in pieces {
            let (plan, _) = lowered(at.world, &page([constant("<p>"), piece]));
            let message = internal(at.run(&plan, &Ops(vec![])));
            assert_eq!(message, "park.ryo:7:3: operand 0 is not of its type");
        }
    });
}

#[test]
fn the_arguments_of_a_part_are_of_their_types() {
    inside(|at| {
        for (ty, v) in values() {
            let mut piece = part(1, "a.B", [(ty.clone(), v.clone())]);
            let (plan, _) = lowered(at.world, &page([piece.clone()]));
            for (other, w) in values() {
                let fits = match (&ty, &w) {
                    (_, V::Null) => matches!(ty, T::Null(_)),
                    (T::Null(t), _) => stored(t) == stored(&other),
                    (ty, _) => stored(ty) == stored(&other),
                };
                let made = at.run(&plan, &Ops(vec![at.make(&other, &w)]));
                assert_eq!(made.is_ok(), fits, "{other:?} for {ty:?}: {made:?}");
            }
            // The fallback of another type.
            if ty != T::Html {
                let Piece::Deferred(part) = &mut piece else {
                    unreachable!("made above")
                };
                part.arguments.clear();
                part.fallback = Some(page([]));
                let (plan, _) = lowered(at.world, &page([piece]));
                internal(at.run(&plan, &Ops(vec![at.make(&ty, &v)])));
            }
        }
    });
}

#[test]
fn a_list_of_nothing_is_of_its_type_too() {
    // It writes nothing whatever it is, and so nothing else would notice.
    let empty = V::List(vec![]);
    for ty in [list(T::Str), null(list(T::Str))] {
        let class = attribute("class", AttributeKind::Class, ty.clone(), empty.clone());
        for piece in [class, hole(ty, empty.clone())] {
            misled(&piece, &list(T::Int), &empty);
            misled(&piece, &list(list(T::Str)), &empty);
        }
    }
    for ty in [list(list(T::Str)), null(list(list(T::Str)))] {
        let piece = hole(ty, empty.clone());
        misled(&piece, &list(T::Str), &empty);
        misled(&piece, &list(list(T::Int)), &empty);
    }
}

/// Operands that say one thing and give another.
struct Lying<'r>(Owned<'r>, Owned<'r>);

impl<'r> Operands<'r> for Lying<'r> {
    fn item(&self, _: u32) -> Option<Item<'_>> {
        Some(Item::Obj(self.0.val()))
    }

    fn own(&self, _: u32) -> Option<Owned<'r>> {
        Some(self.1.clone())
    }
}

#[test]
fn an_operand_is_one_value() {
    inside(|at| {
        let with_part = page([part(1, "a.B", [(T::Str, text("x"))])]);
        let (one, two) = (at.page(&with_part), at.page(&with_part));
        let (plan, _) = lowered(at.world, &page([nodes(T::Html, html(page([])))]));
        let ready = Markup::new(&plan, &at.world.descs, &asset).unwrap();
        internal(ready.build(&mut at.host().cx(), &Lying(one.clone(), two)));
        let made = ready.build(&mut at.host().cx(), &Lying(one.clone(), one));
        assert_eq!(Html::of(made.unwrap().val()).unwrap().parts(), 1);
    });
}

// ── lengths ──────────────────────────────────────────────────────────────────

#[test]
fn a_page_longer_than_a_text_can_be_is_an_overflow() {
    // The same MiB again and again, so that nothing of 2 GiB is ever there: the
    // lengths are added up before the text is copied.
    let mib = || "a".repeat(1 << 20);
    let between = |escape, ty| Piece::Content(escape, None, list(ty), V::List(vec![]));
    let class = attribute("class", AttributeKind::Class, list(T::Str), V::List(vec![]));
    let path = || text(format!("/{}", mib()));
    let cases = [
        (
            T::Html,
            html(page([constant(mib())])),
            between(Escape::Markup, T::Html),
        ),
        (T::Str, text(mib()), between(Escape::Text, T::Str)),
        (T::Path, path(), between(Escape::Text, T::Path)),
        (T::Raw, text(mib()), between(Escape::Raw, T::Raw)),
        (T::Str, text(mib()), class),
    ];
    for (ty, v, piece) in cases {
        inside(|at| {
            let Value::Obj(one) = at.make(&ty, &v) else {
                panic!("an object")
            };
            let ty = list(ty);
            let (plan, _) = lowered(at.world, &page([piece]));
            let all = (0..2048).map(|_| Value::Obj(one.clone())).collect();
            let all = at.list(at.world.desc(&ty), all);
            let fault = at.run(&plan, &Ops(vec![Value::Obj(all)])).unwrap_err();
            assert_eq!(fault.kind, FaultKind::Overflow);
            assert_eq!(fault.message, "the result is longer than 2147483647 bytes");
        });
    }
}

// ── the examples of `ryo-plan` ───────────────────────────────────────────────

#[test]
fn the_plans_of_an_image_are_written() {
    let plans = nursery().plans;
    let plans = plans.iter().filter_map(|(_, plan)| match plan {
        Plan::Markup(plan) => Some(plan),
        _ => None,
    });
    let plans: Vec<_> = plans.collect();
    let [office, rule, line, price] = plans[..] else {
        panic!("{} plans of markup", plans.len())
    };
    // A table in which the types of these plans have their numbers.
    let of = |id: TypeId| match id {
        types::BED_ID => {
            let (table, key) = ("park.Bed".into(), IdKey::Generated);
            (Kind::Id { table, key }, None)
        }
        types::PAGES => {
            let elem = TyRef::of(DescId::HTML);
            (Kind::List { elem }, None)
        }
        types::PATH => (Kind::Opaque { class: CLASS }, Some(&PATH_HOOKS)),
        types::RAW => {
            let class = OpaqueClass::Function;
            (Kind::Opaque { class }, Some(RAW_HOOKS))
        }
        _ => {
            let (fields, row_of) = ([].into(), None);
            (Kind::Record { fields, row_of }, None)
        }
    };
    let mut b = DescBuilder::new();
    b.set_hooks(DescId::HTML, &HTML_HOOKS).unwrap();
    for id in BUILTIN_TYPES..=types::RAW.0 {
        let (kind, hooks) = of(TypeId(id));
        let desc = b.add(format!("t{id}"), kind);
        assert_eq!(desc.0, id);
        if let Some(hooks) = hooks {
            b.set_hooks(desc, hooks).unwrap();
        }
    }
    let descs = b.build().unwrap();

    let region = Region::new();
    {
        let mut host = RegionHost::new(&region, &descs);
        let new = |plan| {
            let address = |file: &str| (file == "office.css").then(|| "/a/office.1.css".into());
            Markup::new(plan, &descs, &address).unwrap()
        };
        fn path<'r>(host: &mut RegionHost<'r>, s: &str) -> Value<'r> {
            let desc = &host.descs()[DescId(types::PATH.0)];
            let checked = Location::Path.check(s).unwrap();
            Value::Obj(checked.make(&mut host.cx(), desc).unwrap())
        }
        fn str<'r>(host: &mut RegionHost<'r>, s: &str) -> Value<'r> {
            Value::Obj(new_str(&mut host.cx(), s).unwrap())
        }

        let ruler = new(rule).build(&mut host.cx(), &Ops(vec![])).unwrap();
        assert_eq!(whole(&ruler), "<hr>");

        let operands = Ops(vec![
            str(&mut host, "tree-\"7\""),
            str(&mut host, "Elm & ash"),
            path(&mut host, "/trees/7?from=office"),
        ]);
        let line = new(line).build(&mut host.cx(), &operands).unwrap();
        let written = "<li id=\"tree-&quot;7&quot;\"><b>Elm &amp; ash</b>\
                       <form action=\"/trees/7?from=office&amp;_method=delete\" method=\"post\">\
                       <button>Fell it</button></form></li>";
        assert_eq!(whole(&line), written);

        let price = new(price);
        let vouched = new_raw(&host, &descs[DescId(types::RAW.0)], " <i>each</i>").unwrap();
        let operands = Ops(vec![
            Value::Scalar(Scalar::Decimal("4.5".parse().unwrap())),
            Value::Obj(vouched),
        ]);
        let price = price.build(&mut host.cx(), &operands).unwrap();
        assert_eq!(whole(&price), "<p data-price=\"4.50\">4.50 <i>each</i></p>");

        let lines = &descs[DescId(types::PAGES.0)];
        let mut list = NewObj::list(&mut host.cx(), lines, 2).unwrap();
        list.push(line.clone()).unwrap();
        list.push(line).unwrap();
        let bed = Uuid::from_bytes([7; 16]);
        let operands = Ops(vec![
            str(&mut host, "Beds <all>"),
            str(&mut host, "wide"),
            Value::Scalar(Scalar::Bool(true)),
            path(&mut host, "/beds"),
            Value::Obj(list.finish().unwrap()),
            Value::Scalar(Scalar::Uuid(bed)),
            Value::Obj(ruler),
        ]);
        let made = new(office).build(&mut host.cx(), &operands).unwrap();
        let html = Html::of(made.val()).unwrap();
        assert!(html.is_document());
        assert_eq!(html.whole(), None);
        assert_eq!(html.parts(), 2);
        assert_eq!(
            html.text(0),
            format!(
                "<html lang=\"en\"><head><title>Beds &lt;all&gt;</title>\
                 <link rel=\"stylesheet\" href=\"/a/office.1.css\"></head>\
                 <body class=\"wide\"><h1>Beds &lt;all&gt;</h1>\
                 <input type=\"checkbox\" checked disabled>\
                 <a href=\"/beds\">All of it</a><ul>{written}{written}</ul>"
            )
        );
        assert_eq!([html.text(1), html.text(2)], ["", "</body></html>"]);
        for (i, name) in ["Growing", "Keeping"].into_iter().enumerate() {
            let i = i as u32;
            assert_eq!(html.part(i).unwrap().name, name);
            let Some(Value::Scalar(id)) = argument(&made, i, 0) else {
                panic!("the bed")
            };
            assert_eq!(id, Scalar::Uuid(bed));
        }
        assert!(fallback(&made, 0).is_none());
        assert_eq!(whole(&fallback(&made, 1).unwrap()), "<hr>");
    }
    assert_eq!(region.stats().live(), 0);
    assert_eq!(region.open_handles(), 0);
}

// ── made by hand ─────────────────────────────────────────────────────────────

#[test]
fn a_builder_writes_as_a_plan_does() {
    inside(|at| {
        let mut b = Builder::new();
        b.markup("<i title=\"&amp;\"");
        b.attribute("class", HOSTILE);
        b.attribute("id", "");
        b.markup(">");
        b.text(HOSTILE);
        b.text("");
        let inner = at.page(&page([constant("<b>&lt;</b>")]));
        b.html(&inner).unwrap();
        b.markup("</i>");
        let made = b.finish(&mut at.host().cx()).unwrap();
        assert_eq!(
            whole(&made),
            "<i title=\"&amp;\" \
             class=\"&amp;&lt;&gt;&quot;'`&amp;amp;&amp;lt\0\r\n\u{2028}\u{1f333}\" id=\"\">\
             &amp;&lt;&gt;\"'`&amp;amp;&amp;lt\0\r\n\u{2028}\u{1f333}<b>&lt;</b></i>"
        );
        let empty = Builder::default().finish(&mut at.host().cx()).unwrap();
        assert_eq!(whole(&empty), "");
        assert_eq!(Html::of(empty.val()).unwrap().text(1), "");
    });
}

#[test]
fn a_builder_takes_markup_only() {
    inside(|at| {
        let Value::Obj(text) = at.make(&T::Str, &text("<b>")) else {
            panic!("an object")
        };
        let mut b = Builder::new();
        b.markup("<p>");
        internal(b.html(&text));
        // What went wrong stays wrong.
        b.markup("</p>");
        internal(b.finish(&mut at.host().cx()));
    });
}
