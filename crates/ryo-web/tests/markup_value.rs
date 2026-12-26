//! An `html` as a value: its parts, whether it is a document, and what its
//! hooks do (§6.3, §14.7, §14.8, §24.3).
#![forbid(unsafe_code)]

mod markup_support;

use std::hash::{DefaultHasher, Hasher};

use markup_support::*;
use ryo_plan::id::FuncId;
use ryo_plan::markup::{AttributeKind, Escape};
use ryo_rt::abi::{Failure, FaultKind, Item, Output, Owned, Val, Value, WriteStep};
use ryo_rt::cmp::{self, CmpError};
use ryo_rt::desc::{Format, OwnerBodies};
use ryo_rt::layout::Scalar;
use ryo_rt::rc::copy_out;
use ryo_rt::region::{FrozenHeap, Region, RegionHost};
use ryo_web::markup::{Builder, DOCTYPE, Html, argument, fallback, write};

fn read<'v>(v: &'v Owned<'_>) -> Html<'v> {
    Html::of(v.val()).expect("an `html`")
}

// ── what a value is made of ──────────────────────────────────────────────────

/// Two parts, and text before, between and after them.
fn weather() -> Page {
    let some = [
        (T::Str, text("Lisbon")),
        (T::Int, text("7")),
        (null(T::Str), V::Null),
        (T::Decimal, text("-1.5")),
        (list(T::Str), texts(["a", "b"])),
        (null(T::Bool), V::Bool(true)),
        (T::Size, text("large")),
        (T::Id, text("tree_01h2xcejqtf2nbrexx3vqjhp41")),
        (T::Html, html(page([constant("<i>")]))),
    ];
    let mut second = part(9, "park.Tides", []);
    if let Piece::Deferred(part) = &mut second {
        part.fallback = Some(page([constant("<p>no tides</p>")]));
        part.arguments = vec![(T::Str, text("north"))];
    }
    page([
        constant("<main>"),
        part(4, "park.Weather", some),
        hole(T::Str, text("a&b")),
        second,
        constant("</main>"),
    ])
}

#[test]
fn a_value_is_text_with_parts_between() {
    inside(|at| {
        let made = at.page(&weather());
        let read = read(&made);
        assert_eq!(read.parts(), 2);
        assert_eq!(read.whole(), None);
        let pieces = [0, 1, 2, 3, u32::MAX].map(|i| read.text(i));
        assert_eq!(pieces, ["<main>", "a&amp;b", "</main>", "", ""]);

        let first = read.part(0).unwrap();
        assert_eq!(first.component, FuncId(4));
        assert_eq!((first.name, first.arguments), ("park.Weather", 9));
        let second = read.part(1).unwrap();
        assert_eq!(second.component, FuncId(9));
        assert_eq!((second.name, second.arguments), ("park.Tides", 1));
        assert!(read.part(2).is_none());
        assert!(read.part(u32::MAX).is_none());

        let text = |part, i| match argument(&made, part, i) {
            Some(Value::Obj(v)) => v.val().str().unwrap().to_owned(),
            other => panic!("{other:?} is no text"),
        };
        assert_eq!([text(0, 0), text(1, 0)], ["Lisbon", "north"]);
        let scalar = |i| match argument(&made, 0, i) {
            Some(Value::Scalar(s)) => s,
            other => panic!("{other:?} is no scalar"),
        };
        assert_eq!(scalar(1), Scalar::Int(7));
        assert_eq!(scalar(3), Scalar::Decimal("-1.5".parse().unwrap()));
        assert_eq!(scalar(5), Scalar::Bool(true));
        assert_eq!(scalar(6), Scalar::Enum(1));
        assert!(matches!(scalar(7), Scalar::Uuid(_)));
        assert!(matches!(argument(&made, 0, 2), Some(Value::Null)));
        let Some(Value::Obj(names)) = argument(&made, 0, 4) else {
            panic!("a list")
        };
        assert_eq!(names.val().list_len(), Some(2));
        let Some(Value::Obj(inner)) = argument(&made, 0, 8) else {
            panic!("an `html`")
        };
        assert_eq!(whole(&inner), "<i>");
        for (part, i) in [(0, 9), (1, 1), (2, 0), (0, u32::MAX), (u32::MAX, 0)] {
            assert!(argument(&made, part, i).is_none());
        }

        assert!(fallback(&made, 0).is_none());
        assert_eq!(whole(&fallback(&made, 1).unwrap()), "<p>no tides</p>");
        assert!(fallback(&made, 2).is_none());
    });
}

#[test]
fn an_argument_belongs_to_one_part() {
    // Without a name between them, the arguments of the next part follow at once.
    inside(|at| {
        let one = |n: &str| part(1, "", [(T::Int, text(n))]);
        let made = at.page(&page([part(1, "", []), one("1"), one("2")]));
        let first = |part| match argument(&made, part, 0) {
            Some(Value::Scalar(Scalar::Int(n))) => Some(n),
            None => None,
            other => panic!("{other:?}"),
        };
        assert_eq!([0, 1, 2, 3].map(first), [None, Some(1), Some(2), None]);
        assert!(argument(&made, 1, 1).is_none());
    });
}

#[test]
fn parts_can_meet_and_stand_at_the_ends() {
    inside(|at| {
        let made = at.page(&page([part(1, "a.B", []), part(1, "a.B", [])]));
        let read = read(&made);
        assert_eq!((read.parts(), read.whole()), (2, None));
        assert_eq!([0, 1, 2, 3].map(|i| read.text(i)), [""; 4]);
    });
}

#[test]
fn parts_move_along_with_the_markup_around_them() {
    // Twice into other markup, once beside itself, with the arguments and the
    // fallback of each.
    let inner = weather();
    let twice = page([
        constant("<a>"),
        nodes(T::Html, html(inner.clone())),
        constant("é"),
        nodes(
            list(T::Html),
            V::List(vec![html(inner.clone()), html(inner)]),
        ),
    ]);
    let outer = page([
        constant("<b>"),
        part(77, "park.First", [(T::Str, text("first"))]),
        nodes(list(null(list(null(T::Html)))), {
            V::List(vec![V::List(vec![V::Null, html(twice)]), V::List(vec![])])
        }),
        constant("</b>"),
    ]);
    inside(|at| {
        let made = at.page(&outer);
        let read = read(&made);
        assert_eq!(read.parts(), 7);
        let texts: Vec<_> = (0..=7).map(|i| read.text(i)).collect();
        let expected = [
            "<b>",
            "<a><main>",
            "a&amp;b",
            "</main>é<main>",
            "a&amp;b",
            "</main><main>",
            "a&amp;b",
            "</main></b>",
        ];
        assert_eq!(texts, expected);
        let first = |part| match argument(&made, part, 0) {
            Some(Value::Obj(v)) => v.val().str().unwrap().to_owned(),
            other => panic!("{other:?}"),
        };
        for i in 0..7 {
            let (name, city) = match i {
                0 => ("park.First", "first"),
                i if i % 2 == 1 => ("park.Weather", "Lisbon"),
                _ => ("park.Tides", "north"),
            };
            assert_eq!(read.part(i).unwrap().name, name);
            assert_eq!(first(i), city);
            let spare = fallback(&made, i).map(|v| whole(&v));
            let expected = (name == "park.Tides").then(|| "<p>no tides</p>".to_owned());
            assert_eq!(spare, expected);
        }
    });
}

#[test]
fn a_builder_moves_parts_along_too() {
    inside(|at| {
        let inner = at.page(&weather());
        let mut b = Builder::new();
        b.markup("<p>");
        b.html(&inner).unwrap();
        b.html(&inner).unwrap();
        let made = b.finish(&mut at.host().cx()).unwrap();
        let read = read(&made);
        let texts: Vec<_> = (0..=4).map(|i| read.text(i)).collect();
        let joint = "</main><main>";
        assert_eq!(texts, ["<p><main>", "a&amp;b", joint, "a&amp;b", "</main>"]);
        assert_eq!(whole(&fallback(&made, 3).unwrap()), "<p>no tides</p>");
    });
}

#[test]
fn other_values_are_no_html() {
    // Not even those whose bytes would do: these say, no document and no parts,
    // and a text of one byte.
    let as_html = "\0\0\0\0\0\0\0\0\u{1}\0\0\0a";
    inside(|at| {
        for (ty, v) in [
            (T::Str, text("<b>")),
            (T::Str, text(as_html)),
            (T::Tree, V::Tree("oak".into(), 9)),
            (T::Path, text("/thirteen/byt")),
            (T::Raw, text("<b>")),
            (T::Raw, text(as_html)),
            (T::Twin, text(as_html)),
            (list(T::Html), V::List(vec![])),
        ] {
            let Value::Obj(v) = at.make(&ty, &v) else {
                panic!("an object")
            };
            assert!(Html::of(v.val()).is_none());
            assert!(argument(&v, 0, 0).is_none());
            assert!(fallback(&v, 0).is_none());
            let mut host = at.host();
            let step = write(&mut host.cx(), v, Output::new());
            let WriteStep::Failed(Failure::Fault(fault)) = step else {
                panic!("{step:?}")
            };
            assert_eq!(fault.kind, FaultKind::Internal);
        }
    });
}

#[test]
fn what_is_shown_of_a_value_tells_nothing_of_the_page() {
    inside(|at| {
        let made = at.page(&page([
            hole(T::Str, text("a password")),
            part(1, "a.B", []),
        ]));
        assert_eq!(format!("{:?}", read(&made)), "Html(10 bytes, 1 parts)");
        let mut b = Builder::new();
        b.text("a password");
        assert!(!format!("{b:?}").contains("password"));
    });
}

// ── whether it is a document ─────────────────────────────────────────────────

#[test]
fn the_first_piece_that_writes_something_decides_about_a_document() {
    // §14.8(7).
    use AttributeKind as K;
    let whole = || document([constant("<html></html>")]);
    let nothing = || {
        vec![
            hole(null(T::Str), V::Null),
            hole(T::Str, text("")),
            hole(list(T::Str), texts([])),
            hole(list(T::Str), texts(["", ""])),
            raw(""),
            nodes(null(T::Html), V::Null),
            nodes(T::Html, html(page([]))),
            nodes(T::Html, html(document([constant("")]))),
            nodes(list(null(T::Html)), V::List(vec![V::Null, html(page([]))])),
            attribute("title", K::Plain, null(T::Str), V::Null),
            attribute("hidden", K::Flag, T::Bool, V::Bool(false)),
        ]
    };
    let then = |piece| {
        let mut pieces = nothing();
        pieces.push(piece);
        pieces
    };
    let list_of = |pages: Vec<Page>| {
        nodes(list(T::Html), {
            V::List(pages.into_iter().map(html).collect())
        })
    };
    let yes = [
        whole(),
        document(then(constant("<html>"))),
        page([nodes(T::Html, html(whole()))]),
        page([nodes(T::Html, html(page([nodes(T::Html, html(whole()))])))]),
        page(then(nodes(T::Html, html(whole())))),
        page(then(list_of(vec![
            page([]),
            whole(),
            page([constant("<p>")]),
        ]))),
        page([nodes(T::Html, html(whole())), constant("<p>")]),
        document([constant("<html>"), part(1, "a.B", [])]),
        // One that has parts is another way through the code.
        page([nodes(
            T::Html,
            html(document([constant("<html>"), part(1, "a.B", [])])),
        )]),
    ];
    let no = [
        page([]),
        // Nothing is written, whatever the plan says.
        document([]),
        document(nothing()),
        page([constant("<html></html>")]),
        page(nothing()),
        // The bytes are not asked.
        page([raw("<html></html>")]),
        document([raw("<html>"), constant("<html>")]),
        document([hole(T::Str, text("a")), constant("<html>")]),
        document([part(1, "a.B", []), constant("<html>")]),
        page([part(1, "a.B", []), nodes(T::Html, html(whole()))]),
        page([constant("<p>"), nodes(T::Html, html(whole()))]),
        document([
            nodes(T::Html, html(page([constant("<p>")]))),
            constant("<html>"),
        ]),
        page([part_or(1, "a.B", whole())]),
        page([part(1, "a.B", [(T::Html, html(whole()))])]),
        document([
            attribute("hidden", K::Flag, T::Bool, V::Bool(true)),
            constant("<html>"),
        ]),
    ];
    inside(|at| {
        for p in &yes {
            assert!(read(&at.page(p)).is_document(), "{p:?}");
        }
        for p in &no {
            assert!(!read(&at.page(p)).is_document(), "{p:?}");
        }
    });
}

#[test]
fn a_builder_makes_a_document_of_none_but_of_what_it_is_given() {
    inside(|at| {
        let whole = at.page(&document([constant("<html></html>")]));
        let empty = at.page(&document([]));
        let is = |fill: &dyn Fn(&mut Builder<'_>)| {
            let mut b = Builder::new();
            fill(&mut b);
            read(&b.finish(&mut at.host().cx()).unwrap()).is_document()
        };
        assert!(!is(&|_| {}));
        assert!(!is(&|b| b.markup("<html>")));
        let with = |before: &str| {
            let mut b = Builder::new();
            b.markup(before);
            b.text(before);
            b.html(&empty).unwrap();
            b.html(&whole).unwrap();
            read(&b.finish(&mut at.host().cx()).unwrap()).is_document()
        };
        assert!(with(""));
        assert!(!with(" "));
    });
}

#[test]
fn only_a_response_writes_a_doctype() {
    assert_eq!(DOCTYPE, "<!doctype html>\n");
    inside(|at| {
        let made = at.page(&document([constant("<html></html>")]));
        assert_eq!(whole(&made), "<html></html>");
        assert_eq!(written(at, &made, None), "<html></html>");
        assert_eq!(written(at, &made, Some(Format::Json)), "\"<html></html>\"");
    });
}

// ── the forms ────────────────────────────────────────────────────────────────

/// What is written behind what the output has already: by [`write`], or by the
/// hook in this format.
fn written<'r>(at: At<'r>, v: &Owned<'r>, format: Option<Format>) -> String {
    let mut out = Output::new();
    out.push_str("before ");
    let (mut host, v) = (at.host(), v.clone());
    let step = match format {
        None => write(&mut host.cx(), v, out),
        Some(format) => host.cx().write_owned(v, format, out),
    };
    let WriteStep::Done(out) = step else {
        panic!("{step:?}")
    };
    let all = String::from_utf8(out.into_bytes()).unwrap();
    all.strip_prefix("before ")
        .expect("what was there")
        .to_owned()
}

#[test]
fn in_json_it_is_one_string() {
    // §24.3: every character below the blank, the two that JSON escapes, and
    // those that some encoders escape and this one does not.
    let controls: String = (0..0x20).map(char::from).collect();
    let all = format!("{controls} \"\\/<b>\u{7f}\u{2028}\u{2029}é\u{1f333}'");
    let expected = concat!(
        r#""\u0000\u0001\u0002\u0003\u0004\u0005\u0006\u0007\b\t\n\u000b\f\r\u000e\u000f"#,
        r#"\u0010\u0011\u0012\u0013\u0014\u0015\u0016\u0017"#,
        r#"\u0018\u0019\u001a\u001b\u001c\u001d\u001e\u001f"#,
        " \\\"\\\\/<b>\u{7f}\u{2028}\u{2029}é\u{1f333}'\"",
    );
    inside(|at| {
        let made = at.page(&page([raw(&all)]));
        assert_eq!(written(at, &made, Some(Format::Json)), expected);
        assert_eq!(written(at, &made, None), all);
        // Each control character on its own, at the ends of longer texts.
        for c in controls.chars() {
            let long = "x".repeat(40);
            let escape = match c {
                '\u{8}' => "\\b".into(),
                '\t' => "\\t".into(),
                '\n' => "\\n".into(),
                '\u{c}' => "\\f".into(),
                '\r' => "\\r".into(),
                c => format!("\\u{:04x}", u32::from(c)),
            };
            let made = at.page(&page([raw(&format!("{c}{long}{c}"))]));
            let json = written(at, &made, Some(Format::Json));
            assert_eq!(json, format!("\"{escape}{long}{escape}\""));
        }
        let empty = at.page(&page([]));
        assert_eq!(written(at, &empty, Some(Format::Json)), "\"\"");
        assert_eq!(written(at, &empty, None), "");
    });
}

#[test]
fn it_has_no_text_form_and_is_no_column() {
    inside(|at| {
        for format in [Format::Text, Format::Column] {
            for page in [page([constant("<b>")]), weather()] {
                let mut out = Output::new();
                out.push_str("before");
                let made = at.page(&page);
                let step = at.host().cx().write_owned(made, format, out);
                let WriteStep::NoForm(out) = step else {
                    panic!("{step:?}")
                };
                assert_eq!(out.as_bytes(), b"before");
            }
        }
    });
}

#[test]
fn a_part_is_asked_for_where_it_is_written() {
    // Nobody evaluates parts yet, so the whole ends with that fault, and the
    // output with it.
    inside(|at| {
        let made = at.page(&weather());
        let (mut a, mut b) = (at.host(), at.host());
        let steps = [
            write(&mut a.cx(), made.clone(), Output::new()),
            b.cx().write_owned(made, Format::Json, Output::new()),
        ];
        for step in steps {
            let WriteStep::Failed(Failure::Fault(fault)) = step else {
                panic!("{step:?}")
            };
            assert_eq!(fault.kind, FaultKind::Internal);
            assert_eq!(fault.message, "deferred parts are not built yet");
        }
    });
}

// ── equality and hash ────────────────────────────────────────────────────────

fn equal(a: Val<'_>, b: Val<'_>) -> bool {
    let there = cmp::eq(&OwnerBodies, Item::Obj(a), Item::Obj(b)).unwrap();
    let back = cmp::eq(&OwnerBodies, Item::Obj(b), Item::Obj(a)).unwrap();
    assert_eq!(there, back);
    there
}

fn hash(v: Val<'_>) -> u64 {
    let mut hasher = DefaultHasher::new();
    cmp::hash(&OwnerBodies, Item::Obj(v), &mut hasher).unwrap();
    hasher.finish()
}

/// The pages of a group are equal to each other and to none of another group.
#[track_caller]
fn groups(groups: &[Vec<Page>]) {
    inside(|at| {
        let mut all = Vec::new();
        for (i, group) in groups.iter().enumerate() {
            all.extend(group.iter().map(|page| (i, page, at.page(page))));
        }
        for (i, x, a) in &all {
            for (j, y, b) in &all {
                assert_eq!(equal(a.val(), b.val()), i == j, "{x:?} and {y:?}");
                let same = hash(a.val()) == hash(b.val());
                assert_eq!(same, i == j, "the hashes of {x:?} and {y:?}");
            }
        }
    });
}

#[test]
fn equality_sees_the_serialised_form() {
    // §6.3: not the pieces, and not whether it is a document.
    groups(&[
        vec![
            page([constant("<b>x</b>")]),
            page([constant("<b>"), hole(T::Str, text("x")), constant("</b>")]),
            page([raw("<b>x</b>")]),
            document([constant("<b>x</b>")]),
            page([nodes(T::Html, html(page([constant("<b>x</b>")])))]),
            page([
                constant("<b>x"),
                hole(null(T::Str), V::Null),
                constant("</b>"),
            ]),
        ],
        vec![page([constant("<b>y</b>")])],
        vec![page([constant("<b>x</b> ")])],
        vec![
            page([constant("&lt;")]),
            page([hole(T::Str, text("<"))]),
            page([raw("&lt;")]),
        ],
        vec![page([raw("<")])],
        vec![page([]), page([hole(T::Str, text(""))]), document([])],
    ]);
}

/// Writes down what it is given, and in how many pieces.
#[derive(Default)]
struct Told(Vec<u8>, u32);

impl Hasher for Told {
    fn finish(&self) -> u64 {
        unreachable!("nobody asks for the hash")
    }

    fn write(&mut self, bytes: &[u8]) {
        self.0.extend_from_slice(bytes);
        self.1 += 1;
    }
}

fn told(v: Val<'_>) -> Told {
    let mut told = Told::default();
    cmp::hash(&OwnerBodies, Item::Obj(v), &mut told).unwrap();
    told
}

#[test]
fn the_hash_of_a_value_says_where_the_value_ends() {
    // §6.3(4). If what one page tells the hasher began what another one does,
    // two lists of pages could tell the same: so each length comes before what
    // it is the length of.
    let one = |name: &str, arguments: Vec<(T, V)>| page([constant("t"), part(1, name, arguments)]);
    let flag = |v| one("a.B", vec![(null(T::Bool), v)]);
    let pages = [
        page([]),
        page([constant("t")]),
        page([constant("tt")]),
        page([constant("t\0\0\0\0")]),
        // The numbers of a part, as a text.
        page([constant("t\u{1}\0\0\0\u{1}\0\0\0a.B\0\0\0\0")]),
        page([constant("t"), part(1, "a.B", []), part(1, "a.B", [])]),
        page([part(1, "a.B", []), constant("t")]),
        one("a.B", vec![]),
        one("a.Bc", vec![]),
        one("a.B\0\0\0\0", vec![]),
        one("", vec![]),
        flag(V::Null),
        flag(V::Bool(false)),
        flag(V::Bool(true)),
    ];
    inside(|at| {
        let all: Vec<_> = pages.iter().map(|p| told(at.page(p).val()).0).collect();
        for (i, a) in all.iter().enumerate() {
            for (j, b) in all.iter().enumerate() {
                assert!(
                    i == j || !b.starts_with(a),
                    "{:?} begins {:?}",
                    pages[i],
                    pages[j]
                );
            }
        }
        // Without parts it is one piece.
        for page in &pages[..5] {
            assert_eq!(told(at.page(page).val()).1, 1, "{page:?}");
        }
        // So these are told apart, though their texts are the same in a row.
        let lists = [["ab", ""], ["a", "b"], ["", "ab"]].map(|texts| {
            let pages = texts.map(|s| html(page([constant(s)])));
            match at.make(&list(T::Html), &V::List(pages.into())) {
                Value::Obj(v) => v,
                other => panic!("{other:?}"),
            }
        });
        let [a, b, c] = lists.each_ref().map(|v| hash(v.val()));
        assert!(a != b && b != c && a != c);
    });
}

#[test]
fn a_part_counts_as_its_name_and_its_arguments() {
    // §14.8(9).
    let one = |component, name, arguments: Vec<(T, V)>| {
        page([
            constant("<p>"),
            part(component, name, arguments),
            constant("</p>"),
        ])
    };
    let mut with_fallback = one(1, "a.B", vec![]);
    let mut with_another = with_fallback.clone();
    for (page, spare) in [(&mut with_fallback, "<i>"), (&mut with_another, "<u>")] {
        let Piece::Deferred(part) = &mut page.pieces[1] else {
            unreachable!("made above")
        };
        part.fallback = Some(markup_support::page([constant(spare)]));
    }
    let strings = |all: &[&str]| all.iter().map(|s| (T::Str, text(*s))).collect();
    groups(&[
        // The fallback is not seen.
        vec![one(1, "a.B", vec![]), with_fallback, with_another],
        vec![one(1, "a.C", vec![])],
        vec![one(2, "a.B", vec![])],
        vec![
            one(1, "a.B", strings(&["x"])),
            one(1, "a.B", strings(&["x"])),
        ],
        vec![one(1, "a.B", strings(&["y"]))],
        vec![one(1, "a.B", strings(&["x", "x"]))],
        vec![one(1, "a.B", strings(&["xx"]))],
        vec![one(1, "a.B", vec![(null(T::Str), V::Null)])],
        vec![one(3, "a.B", vec![(T::Int, text("1"))])],
        vec![one(3, "a.B", vec![(T::Int, text("2"))])],
        vec![one(3, "a.B", vec![(null(T::Int), V::Null)])],
        // Where it stands is part of the form.
        vec![page([constant("<p></p>"), part(1, "a.B", [])])],
        vec![page([part(1, "a.B", []), constant("<p></p>")])],
        // And that there is one, once or twice.
        vec![page([constant("<p></p>")])],
        vec![page([
            constant("<p>"),
            part(1, "a.B", []),
            part(1, "a.B", []),
            constant("</p>"),
        ])],
    ]);
}

#[test]
fn arguments_are_compared_as_values() {
    let one = |ty: T, v: V| page([part(1, "a.B", [(T::Bool, V::Bool(true)), (ty, v)])]);
    let float = |s: &str| one(T::Float, text(s));
    groups(&[
        vec![float("0"), float("-0")],
        vec![float("1")],
        vec![float("NaN")],
    ]);
    // The digits that a type asks for are no part of the number.
    let decimal = |s: &str| one(T::Decimal, text(s));
    groups(&[
        vec![decimal("1.5"), decimal("1.50"), decimal("1.500")],
        vec![decimal("15")],
        vec![decimal("0"), decimal("0.00")],
    ]);
    let inner = |s: &str| html(page([hole(T::Str, text(s)), part(5, "a.In", [])]));
    groups(&[
        vec![one(T::Html, inner("x")), one(T::Html, inner("x"))],
        vec![one(T::Html, inner("y"))],
    ]);
    let names = |all: [&str; 2]| one(list(T::Str), texts(all));
    groups(&[
        vec![names(["a", "b"]), names(["a", "b"])],
        vec![names(["ab", ""])],
        vec![names(["a", "c"])],
    ]);
}

#[test]
fn an_argument_of_every_type_is_kept_and_counts() {
    let some = |ty, one: &str, other: &str| (ty, text(one), text(other));
    let tree = |height| V::Tree("oak".into(), height);
    let card = |title: &str| V::Card(title.into(), page([part(2, "a.In", [])]));
    let of_types = [
        (T::Bool, V::Bool(true), V::Bool(false)),
        some(T::Int, "0", "-9223372036854775808"),
        some(T::Decimal, "0.001", "0.01"),
        some(T::Float, "1e300", "Infinity"),
        some(T::Str, "", "\0"),
        some(T::Date, "2024-02-29", "2024-03-01"),
        some(
            T::Time,
            "2024-02-29T07:05:00.000000Z",
            "2024-02-29T07:05:00.000001Z",
        ),
        some(T::Duration, "PT1S", "PT2S"),
        some(T::Size, "small", "extra_large"),
        some(
            T::Id,
            "tree_01h2xcejqtf2nbrexx3vqjhp41",
            "tree_01h2xcejqtf2nbrexx3vqjhp42",
        ),
        some(T::IdStr, "7", "07"),
        some(T::IdInt, "7", "-7"),
        some(T::Path, "/a", "/a?"),
        some(T::Url, "https://park.test/a", "https://park.test/a#"),
        some(T::Json, "[1]", r#"{"a":[1]}"#),
        (T::Html, html(page([])), html(page([constant("<b>")]))),
        (T::Tree, tree(1), tree(2)),
        (T::Card, card("a"), card("b")),
        (list(T::Int), V::List(vec![]), V::List(vec![text("0")])),
    ];
    let one = |ty: &T, v: &V| page([part(1, "a.B", [(ty.clone(), v.clone())])]);
    for (ty, a, b) in &of_types {
        groups(&[vec![one(ty, a), one(ty, a)], vec![one(ty, b)]]);
        let ty = null(ty.clone());
        let all = [a, b, &V::Null].map(|v| vec![one(&ty, v), one(&ty, v)]);
        groups(&all);
        inside(|at| {
            // It comes out as it went in, of its type.
            for v in [a, b, &V::Null] {
                let made = at.page(&one(&ty, v));
                let [there, here] = [argument(&made, 0, 0).unwrap(), at.make(&ty, v)];
                let is_one = cmp::eq(&OwnerBodies, item(&there), item(&here));
                assert!(matches!(is_one, Ok(true)), "{v:?} of {ty:?}: {is_one:?}");
            }
            let heap = FrozenHeap::new(&at.world.descs);
            for page in all.iter().flatten() {
                let made = at.page(page);
                let copy = copy_out(made.val(), &at.host(), &[]).unwrap();
                let frozen = heap.freeze(made.val()).unwrap().owned();
                for other in [copy, frozen] {
                    assert!(equal(made.val(), other.val()), "{page:?}");
                    assert_eq!(hash(made.val()), hash(other.val()), "{page:?}");
                }
            }
        });
    }
}

#[test]
fn parts_of_other_types_differ_before_their_arguments_meet() {
    // The instances of a generic component share a name and not their types.
    // Comparing an `int` with a `str` would be an error.
    let one = |component, ty, v| page([part(component, "a.Row", [(ty, v)])]);
    let two = |ty, v: V| {
        page([
            part(1, "a.Row", [(T::Int, text("1"))]),
            part(2, "a.R", [(ty, v)]),
        ])
    };
    inside(|at| {
        let (a, b) = (
            at.page(&one(1, T::Int, text("1"))),
            at.page(&one(2, T::Str, text("1"))),
        );
        assert!(!equal(a.val(), b.val()));
        // Of one component, it is that error.
        let (a, b) = (
            at.page(&two(T::Int, text("1"))),
            at.page(&two(T::Str, text("1"))),
        );
        let met = cmp::eq(&OwnerBodies, Item::Obj(a.val()), Item::Obj(b.val()));
        assert_eq!(met, Err(CmpError::Mismatch));
    });
}

#[test]
fn an_argument_that_is_no_data_is_an_error() {
    inside(|at| {
        let one = || at.page(&page([part(1, "a.B", [(T::Raw, text("<b>"))])]));
        let (a, b) = (one(), one());
        let met = cmp::eq(&OwnerBodies, Item::Obj(a.val()), Item::Obj(b.val()));
        assert!(matches!(met, Err(CmpError::NotData { .. })), "{met:?}");
        let mut hasher = DefaultHasher::new();
        let met = cmp::hash(&OwnerBodies, Item::Obj(a.val()), &mut hasher);
        assert!(matches!(met, Err(CmpError::NotData { .. })), "{met:?}");
        // It can leave the region all the same.
        let other = Region::new();
        let host = RegionHost::new(&other, &at.world.descs);
        let heap = FrozenHeap::new(&at.world.descs);
        let copy = copy_out(a.val(), &host, &[]).unwrap();
        let frozen = heap.freeze(a.val()).unwrap();
        for v in [copy, frozen.owned()] {
            assert!(matches!(argument(&v, 0, 0), Some(Value::Obj(_))));
        }
        assert_eq!(other.stats().live(), 0);
    });
}

#[test]
fn a_part_with_a_handle_stays_in_its_region() {
    inside(|at| {
        let given = [(T::Str, text("x")), (T::Door, V::Door)];
        let made = at.page(&page([part(1, "a.B", given)]));
        // What was copied before the handle was met is given back.
        let other = Region::new();
        let host = RegionHost::new(&other, &at.world.descs);
        assert!(copy_out(made.val(), &host, &[]).is_err());
        assert_eq!(other.stats().live(), 0);
        assert!(FrozenHeap::new(&at.world.descs).freeze(made.val()).is_err());
    });
}

#[test]
fn it_is_compared_and_hashed_inside_of_other_values() {
    inside(|at| {
        let ty = list(T::Html);
        let made = |pages: Vec<Page>| {
            let v = V::List(pages.into_iter().map(html).collect());
            match at.make(&ty, &v) {
                Value::Obj(v) => v,
                other => panic!("{other:?}"),
            }
        };
        let a = made(vec![page([constant("&amp;")]), weather()]);
        let b = made(vec![page([hole(T::Str, text("&"))]), weather()]);
        let c = made(vec![weather(), page([hole(T::Str, text("&"))])]);
        assert!(equal(a.val(), b.val()));
        assert_eq!(hash(a.val()), hash(b.val()));
        assert!(!equal(a.val(), c.val()));
    });
}

// ── released, copied out, frozen ─────────────────────────────────────────────

/// Asserts that the two read the same, down to the arguments.
fn same(a: &Owned<'_>, b: &Owned<'_>) {
    let (x, y) = (read(a), read(b));
    assert_eq!(x.is_document(), y.is_document());
    assert_eq!(x.parts(), y.parts());
    for i in 0..=x.parts() {
        assert_eq!(x.text(i), y.text(i));
        assert_eq!(x.part(i), y.part(i));
        let spare = (fallback(a, i), fallback(b, i));
        match spare {
            (Some(a), Some(b)) => same(&a, &b),
            (a, b) => assert!(a.is_none() && b.is_none()),
        }
    }
    assert!(equal(a.val(), b.val()));
    assert_eq!(hash(a.val()), hash(b.val()));
}

#[test]
fn a_value_is_copied_out_of_its_region() {
    let pages = [
        page([]),
        document([constant("<html>é</html>")]),
        weather(),
        page([
            nodes(T::Html, html(weather())),
            nodes(T::Html, html(weather())),
        ]),
    ];
    for page in &pages {
        let to = Region::new();
        inside(|at| {
            let host = RegionHost::new(&to, &at.world.descs);
            let made = at.page(page);
            let copy = copy_out(made.val(), &host, &[]).unwrap();
            same(&made, &copy);
            // The copy stands when the first is gone, and is given back alone.
            drop(made);
            assert_eq!(at.region.stats().live(), 0);
            same(&copy, &copy.clone());
        });
        assert_eq!(to.stats().live(), 0);
    }
}

#[test]
fn a_value_is_frozen() {
    for page in [page([]), document([constant("<html>")]), weather()] {
        inside(|at| {
            let heap = FrozenHeap::new(&at.world.descs);
            let made = at.page(&page);
            let frozen = heap.freeze(made.val()).unwrap();
            same(&made, &frozen.owned());
            drop(made);
            assert_eq!(at.region.stats().live(), 0);
            // It goes into other markup of any region, from there.
            let frozen = frozen.owned();
            let mut b = Builder::new();
            b.markup("<p>");
            b.html(&frozen).unwrap();
            let outer = b.finish(&mut at.host().cx()).unwrap();
            assert_eq!(read(&outer).parts(), read(&frozen).parts());
            assert_eq!(
                read(&outer).text(0),
                format!("<p>{}", read(&frozen).text(0))
            );
        });
    }
}

#[test]
fn what_failed_half_way_gives_all_back() {
    // The second operand is of another type, after counts of the first were
    // taken.
    inside(|at| {
        let page = page([
            nodes(T::Html, html(weather())),
            part(1, "a.B", [(T::Str, text("a"))]),
            hole(T::Str, text("b")),
        ]);
        let (plan, values) = lowered(at.world, &page);
        let mut values: Vec<_> = values.iter().map(|(t, v)| at.make(t, v)).collect();
        values[2] = Value::Scalar(Scalar::Int(5));
        internal(at.run(&plan, &Ops(values)));
    });
}

/// 100,000 values, each in the one before it: by turns as its fallback and as
/// an argument.
fn deep<'r>(at: At<'r>) -> Owned<'r> {
    let (by_fallback, _) = lowered(
        at.world,
        &page([constant("<p>"), part_or(1, "a.B", page([]))]),
    );
    let argument = [(T::Html, html(page([])))];
    let (by_argument, _) = lowered(
        at.world,
        &page([part(2, "a.C", argument), constant("</p>")]),
    );
    let mut v = at.page(&page([constant("<i>")]));
    for i in 0..100_000 {
        let plan = if i % 2 == 0 {
            &by_fallback
        } else {
            &by_argument
        };
        v = at.run(plan, &Ops(vec![Value::Obj(v)])).unwrap();
    }
    v
}

#[test]
fn values_far_in_one_another_take_no_stack() {
    on_a_small_stack(|| {
        let to = Region::new();
        inside(|at| {
            let v = deep(at);
            let host = RegionHost::new(&to, &at.world.descs);
            let copy = copy_out(v.val(), &host, &[]).unwrap();
            assert_eq!(to.stats().live(), 100_001);
            let heap = FrozenHeap::new(&at.world.descs);
            let frozen = heap.freeze(v.val()).unwrap();
            assert_eq!(heap.objects(), 100_001);
            // The fallbacks are not seen, so a comparison ends at the first; all
            // by arguments is the other case.
            assert!(equal(v.val(), copy.val()));
            assert_eq!(hash(v.val()), hash(frozen.val()));
        });
        assert_eq!(to.stats().live(), 0);
    });
}

#[test]
fn arguments_far_in_one_another_are_compared_without_stack() {
    on_a_small_stack(|| {
        inside(|at| {
            let argument = [(T::Html, html(page([])))];
            let (plan, _) = lowered(at.world, &page([part(2, "a.C", argument)]));
            let deep = |inner: &str| {
                let mut v = at.page(&page([constant(inner)]));
                for _ in 0..100_000 {
                    v = at.run(&plan, &Ops(vec![Value::Obj(v)])).unwrap();
                }
                v
            };
            let (a, b, c) = (deep("<i>"), deep("<i>"), deep("<b>"));
            assert!(equal(a.val(), b.val()));
            assert!(!equal(a.val(), c.val()));
            assert_eq!(hash(a.val()), hash(b.val()));
            assert_ne!(hash(a.val()), hash(c.val()));
        });
    });
}

#[test]
fn a_page_of_many_parts_is_one_value() {
    // As many as a list of rows gives, each moved to its place.
    inside(|at| {
        let row = |i: usize| {
            let arguments = [(T::Int, text(i.to_string())), (T::Str, text("x"))];
            html(page([constant("<li>"), part(1, "a.Row", arguments)]))
        };
        let rows = V::List((0..2000).map(row).collect());
        let made = at.page(&page([Piece::Content(
            Escape::Markup,
            None,
            list(T::Html),
            rows,
        )]));
        let read = read(&made);
        assert_eq!(read.parts(), 2000);
        for i in 0..2000 {
            assert_eq!(read.text(i), "<li>");
            let Some(Value::Scalar(Scalar::Int(n))) = argument(&made, i, 0) else {
                panic!("a number")
            };
            assert_eq!(n, i64::from(i));
        }
    });
}
