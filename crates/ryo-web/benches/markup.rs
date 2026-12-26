//! Writing pages with 50 holes: one of 200 elements, some 8 KiB, and a smaller
//! one in which every type and every kind of attribute has its turn. Run with
//! `cargo bench -p ryo-web --bench markup`.
//!
//! | Name | What it does |
//! |---|---|
//! | `page` | one plan, from its operands to the value, and its bytes into a buffer |
//! | `rows` | the same bytes, but every row is a value of its own, put into a list |
//! | `copy` | the same bytes from one buffer into another, and nothing else |
//! | `mixed` | the page of all types, as `page` does it |
//!
//! The bound of 15 µs is for `page`. `copy` says how fast the machine is just
//! then: of two runs, compare what the others are to it.

#[path = "../tests/markup_support/mod.rs"]
mod markup_support;

use std::hint::black_box;
use std::time::Duration;

use criterion::{BenchmarkId, Criterion, Throughput, criterion_group, criterion_main};
use markup_support::*;
use ryo_plan::common::Verb;
use ryo_plan::markup::{AttributeKind, Escape};
use ryo_rt::abi::Value;
use ryo_web::markup::{Html, Markup};

/// Hole `i` of 30 between tags. Eighteen are a `str`, and nine of these have a
/// character that is escaped. The rest are numbers and days, four of each type.
fn content(i: usize) -> Piece {
    let (scale, ty, v) = match i % 15 {
        0 | 7 => (None, T::Int, format!("{}", 1200 + 37 * i)),
        3 | 10 => (Some(2), T::Decimal, format!("{}.5", 80 + i)),
        5 | 12 => (None, T::Date, format!("2024-03-{:02}", 1 + i % 28)),
        1 | 4 | 8 | 13 => (None, T::Str, format!("Ash & elm, {i} m < 40 m")),
        // The ninth that is escaped.
        2 if i > 15 => (None, T::Str, format!("the \"old\" oak > {i}")),
        _ => (None, T::Str, format!("Planted by the north gate {i}")),
    };
    Piece::Content(Escape::Text, scale, ty, text(v))
}

/// Hole `i` of 20 in a tag, five of each kind.
fn in_a_tag(i: usize) -> Piece {
    use AttributeKind as K;
    let (name, kind, ty, v) = match (i % 4, i) {
        (0, 0..=8) => (
            "href",
            K::Address,
            T::Path,
            text(format!("/trees/{i}?by=age&at=2")),
        ),
        (0, _) => (
            "href",
            K::Address,
            T::Url,
            text(format!("https://park.test/map#t{i}")),
        ),
        (1, 0..=9) => (
            "class",
            K::Class,
            list(T::Str),
            texts(["wide", "of-the-north", "old"]),
        ),
        (1, _) => ("class", K::Class, T::Str, text("narrow of-the-south")),
        (2, _) => ("hidden", K::Flag, T::Bool, V::Bool(i % 8 == 2)),
        (_, 0..=8) => ("title", K::Plain, T::Str, text("seen \"twice\" a year")),
        _ => ("data-n", K::Plain, T::Int, text((i * 1000).to_string())),
    };
    attribute(name, kind, ty, v)
}

/// The page: what is before the rows, the rows, and what is after them.
fn the_page() -> [Vec<Vec<Piece>>; 3] {
    let mut before =
        String::from("<main class=\"park\"><nav aria-label=\"Parts of the park\"><ul>");
    for i in 0..18 {
        before += &format!("<li><a href=\"/parts/{i}\">Part {i}</a></li>");
    }
    before += "</ul></nav><ol>";
    let row = |i: usize| {
        let mut row = vec![constant("<li class=\"tree\"")];
        if i >= 20 {
            row.push(in_a_tag(i - 20));
        }
        row.push(constant(
            "><h3 class=\"name of-the-tree\">A tree of the park</h3>\
             <p class=\"about\">Last seen on the way around the lake: ",
        ));
        if i < 30 {
            row.push(content(i));
        }
        row.push(constant(
            "</p><img class=\"leaf\" src=\"/leaf.svg\" alt=\"\"></li>",
        ));
        row
    };
    let after = "</ol></main>";
    [
        vec![vec![constant(before)]],
        (0..40).map(row).collect(),
        vec![vec![constant(after)]],
    ]
}

/// Hole `i` of 50 of the page of all types, two for each kind of hole, with the
/// element that it is in.
fn mixed(i: usize) -> Vec<Piece> {
    use AttributeKind as K;
    let component = || {
        let row = [constant("<i>"), hole(T::Str, text("ash")), constant("</i>")];
        html(page(row))
    };
    let between = |piece| vec![constant("<p class=\"of\">"), piece, constant("</p>")];
    let tag = |name, kind, ty, v| {
        let hole = attribute(name, kind, ty, v);
        vec![constant("<b lang=\"en\""), hole, constant(">tree</b>")]
    };
    let method = K::Action(Verb::Delete);
    match i % 25 {
        0 => between(hole(T::Str, text("Ash & elm"))),
        1 => tag("href", K::Address, T::Path, text("/trees/7?by=age&at=2")),
        2 => between(hole(T::Int, text("1200"))),
        3 => tag("class", K::Class, list(T::Str), texts(["wide", "old"])),
        4 => between(hole(T::Decimal, text("80.25"))),
        5 => tag("hidden", K::Flag, T::Bool, V::Bool(i < 25)),
        6 => between(hole(T::Float, text("0.125"))),
        7 => tag("title", K::Plain, T::Str, text("the \"old\" one")),
        8 => between(hole(T::Date, text("2024-02-29"))),
        9 => tag("title", K::Plain, null(T::Str), V::Null),
        10 => between(hole(T::Time, text("2024-02-29T07:05:00.000000Z"))),
        11 => tag(
            "href",
            K::Address,
            null(T::Url),
            text("https://park.test/map#t7"),
        ),
        12 => between(hole(T::Id, text("tree_01h2xcejqtf2nbrexx3vqjhp41"))),
        13 => tag("class", K::Class, null(T::Str), text("narrow")),
        14 => between(hole(T::Size, text("large"))),
        15 => tag("data-n", K::Plain, T::Int, text("12")),
        16 => between(hole(T::Path, text("/trees/7"))),
        17 => tag("style", K::Raw, T::Raw, text("color: green")),
        18 => between(hole(null(T::Str), V::Null)),
        19 => tag("action", method, T::Path, text("/trees/7?by=age")),
        20 => between(hole(list(T::Str), texts(["oak", "elm"]))),
        21 => tag("value", K::Plain, T::IdStr, text("north<7>")),
        22 => between(nodes(T::Html, component())),
        23 => between(raw("<b>old</b>")),
        _ => between(nodes(
            list(null(T::Html)),
            V::List(vec![component(), V::Null]),
        )),
    }
}

/// A plan made ready, with its operands.
fn ready<'r>(at: At<'r>, of: &Page) -> (Markup, Ops<'r>) {
    let (plan, values) = lowered(at.world, of);
    let markup = Markup::new(&plan, &at.world.descs, &asset).unwrap();
    let values = values.iter().map(|(t, v)| at.make(t, v)).collect();
    (markup, Ops(values))
}

fn bench(c: &mut Criterion) {
    let [before, rows, after] = the_page();
    let all = [before.concat(), rows.concat(), after.concat()].concat();
    let holes = all.iter().filter(|p| !matches!(p, Piece::Constant(_)));
    assert_eq!(holes.count(), 50);
    let whole = page(all);

    inside(|at| {
        let (markup, operands) = ready(at, &whole);
        let rows: Vec<_> = rows.into_iter().map(|row| ready(at, &page(row))).collect();
        let around = page(
            [
                before.concat(),
                vec![nodes(list(T::Html), V::List(vec![]))],
                after.concat(),
            ]
            .concat(),
        );
        let (around, _) = ready(at, &around);
        let html_list = at.world.desc(&list(T::Html));
        let all: Vec<_> = (0..50).flat_map(mixed).collect();
        let holes = all.iter().filter(|p| !matches!(p, Piece::Constant(_)));
        assert_eq!(holes.count(), 50);
        let (mixed, of_mixed) = ready(at, &page(all));

        // What a response does with the value.
        let mut buffer = Vec::with_capacity(1 << 14);
        let write = |markup: &Markup, operands: &Ops<'_>, buffer: &mut Vec<u8>| {
            let made = markup.build(&mut at.host().cx(), operands).unwrap();
            let html = Html::of(made.val()).unwrap();
            buffer.clear();
            buffer.extend_from_slice(html.whole().unwrap().as_bytes());
        };
        let one = |buffer: &mut Vec<u8>| write(&markup, black_box(&operands), buffer);
        let many = |buffer: &mut Vec<u8>| {
            let rows = rows.iter().map(|(markup, operands)| {
                let row = markup.build(&mut at.host().cx(), black_box(operands));
                Value::Obj(row.unwrap())
            });
            let rows = at.list(html_list, rows.collect());
            write(&around, &Ops(vec![Value::Obj(rows)]), buffer);
        };

        one(&mut buffer);
        let bytes = buffer.clone();
        many(&mut buffer);
        assert!(bytes == buffer, "the two pages differ");
        let elements = bytes.windows(2).filter(|w| w[0] == b'<' && w[1] != b'/');
        assert_eq!(elements.count(), 200);
        write(&mixed, &of_mixed, &mut buffer);
        println!("{} bytes, and {} of all types", bytes.len(), buffer.len());
        let of_all_types = buffer.len() as u64;

        let mut group = c.benchmark_group("markup");
        group.measurement_time(Duration::from_secs(4));
        group.throughput(Throughput::Bytes(bytes.len() as u64));
        let id = |name| BenchmarkId::from_parameter(name);
        group.bench_function(id("page"), |b| b.iter(|| one(black_box(&mut buffer))));
        group.bench_function(id("rows"), |b| b.iter(|| many(black_box(&mut buffer))));
        group.bench_function(id("copy"), |b| {
            b.iter(|| {
                buffer.clear();
                buffer.extend_from_slice(black_box(&bytes));
                black_box(&mut buffer);
            });
        });
        group.throughput(Throughput::Bytes(of_all_types));
        group.bench_function(id("mixed"), |b| {
            b.iter(|| write(&mixed, black_box(&of_mixed), black_box(&mut buffer)));
        });
        group.finish();
    });
}

criterion_group!(benches, bench);
criterion_main!(benches);
