//! Paths and addresses in a program (§13.5): where each path leads, which of
//! them lead nowhere, and what is said about those.

#![forbid(unsafe_code)]

#[path = "results_support.rs"]
mod support;

use ryo_base::{Diagnostic, Span, TextRange};
use ryo_sema::hir::{
    ExprKind, Literal, LiteralKind, Template, TemplateKind, TemplatePart, Text, Value,
};
use ryo_sema::ty::Ty;
use support::{World, walked, world};

const DEAD: &str = "R-13.5-3";
const URL: &str = "R-13.5-4";

/// Routes of every shape, and what the tests call.
const HEAD: &str = "\
get \"/\" with { public: true } { 1 }
get \"/kelp\" with { public: true } { 1 }
post \"/send\" with { public: true } { 1 }
get \"/reef/{weed}\" (weed: str) with { public: true } { 1 }
get \"/reef/{weed}/near\" (weed: str) with { public: true } { 1 }
get \"/deep/{trail...}\" (trail: str) with { public: true } { 1 }
get \"/assets/{file}\" (file: str) with { public: true } { 1 }
ws \"/live\" (conn: Socket<str, str>) with { public: true } { let n = 1 }
get \"/%C3%A9t%C3%A9\" with { public: true } { 1 }
group \"/shore\" with { public: true } {
  delete \"/{name}/shell\" (name: str) { 1 }
  get \"/\" { 1 }
}
";

const FILES: &[&str] = &["logo.svg", "css/site.css", "a b.txt", "%41.txt"];

/// A program with a function that gives this path.
fn there(literal: &str) -> World {
    world(&format!(
        "{HEAD}fn there(a: str, b: int) -> Path {{ ^{literal} }}\n"
    ))
}

/// The path leads to this route or file.
fn leads(literal: &str, target: &str) {
    let mut world = there(literal);
    let reports = world.check(FILES);
    assert_eq!(world.reports(&reports), [], "{literal}");
    assert_eq!(world.links(), [(literal.to_owned(), target.to_owned())]);
}

/// The path leads nowhere, and this is said.
fn dead(literal: &str) -> Diagnostic {
    let mut world = there(literal);
    let mut reports = world.check(FILES);
    world.expect(&reports, &[(DEAD, literal)]);
    assert_eq!(world.links(), []);
    // While a route may be missing nothing is said, and nothing is linked.
    let is_asset = |file: &str| FILES.contains(&file);
    assert_eq!(world.check_with(false, &is_asset), []);
    assert_eq!(world.links(), []);
    reports.remove(0)
}

/// Another pass says what is wrong with the path, so nothing is said here.
fn unread(literal: &str) {
    let mut world = there(literal);
    let reports = world.check(FILES);
    assert_eq!(world.reports(&reports), [], "{literal}");
    assert_eq!(world.links(), [], "{literal}");
}

#[test]
fn a_path_leads_to_the_route_that_fits() {
    leads("\"/\"", "get /");
    leads("\"/kelp\"", "get /kelp");
    leads("\"/reef/kelp\"", "get /reef/{weed}");
    leads("\"/reef/near/near\"", "get /reef/{weed}/near");
    // Through a group, which may have a route at its own path.
    leads("\"/shore/1/shell\"", "delete /{name}/shell");
    leads("\"/shore\"", "get /");
}

/// Of any verb.
#[test]
fn the_verb_of_the_route_plays_no_part() {
    leads("\"/send\"", "post /send");
    leads("\"/live\"", "ws /live");
}

#[test]
fn a_hole_faces_a_parameter() {
    leads("\"/reef/{a}\"", "get /reef/{weed}");
    leads("\"/reef/{b}/near\"", "get /reef/{weed}/near");
    leads("\"/shore/{ a }/shell\"", "delete /{name}/shell");
    dead("\"/{a}\"");
    dead("\"/{a}/kelp\"");
    dead("\"/reef/{a}/{b}\"");
    dead("\"/shore/1/{a}\"");
}

/// A rest takes one segment or more; a hole in it is one (SFI-390).
#[test]
fn a_rest_takes_every_segment_behind_it() {
    leads("\"/deep/kelp\"", "get /deep/{trail...}");
    leads("\"/deep/a/b/c\"", "get /deep/{trail...}");
    leads("\"/deep/{a}\"", "get /deep/{trail...}");
    leads("\"/deep/a/{b}/c/{a}\"", "get /deep/{trail...}");
    dead("\"/deep\"");
    dead("\"/deep/\"");
    dead("\"/deep/a/\"");
    dead("\"/deep/a//b\"");
}

/// The part behind the first `?` is not looked at.
#[test]
fn the_query_plays_no_part() {
    leads("\"/kelp?\"", "get /kelp");
    leads("\"/kelp?a=1&b={b}&c={a}\"", "get /kelp");
    leads("\"/reef/{a}?a={a}{b}\"", "get /reef/{weed}");
    leads("\"/kelp?/reef//{b}/../?x\"", "get /kelp");
    leads("\"/?a={a}\"", "get /");
    leads("\"/kelp?{a}\"", "get /kelp");
    dead("\"/dulse?a={a}\"");
    dead("\"/kelp/?a=1\"");
    // What is wrong in it is said elsewhere.
    leads("\"/kelp?a=&&=\"", "get /kelp");
}

/// Nothing is decoded (SFI-379).
#[test]
fn the_text_is_compared_as_it_is() {
    leads("\"/%C3%A9t%C3%A9\"", "get /%C3%A9t%C3%A9");
    dead("\"/%c3%a9t%c3%a9\"");
    dead("\"/%6Belp\"");
    dead("\"/Kelp\"");
    dead("\"/kelp \"");
    // An escape of the string is part of how it is written.
    leads("\"/k\\u{65}lp\"", "get /kelp");
    leads("\"/reef/\\u{7B}\"", "get /reef/{weed}");
}

/// A raw string is a path like any other, an interim reading.
#[test]
fn a_raw_string_is_a_path() {
    leads("'/kelp'", "get /kelp");
    leads("'/reef/{a}'", "get /reef/{weed}");
    dead("'/dulse'");
    unread("'/ke\\u{6c}p'");
}

/// §13.5(2) is told by whoever reads literals.
#[test]
fn what_is_not_well_formed_is_left_to_another_pass() {
    let texts = [
        "\"\"",
        "\"kelp\"",
        "\"//kelp\"",
        "\"//\"",
        "\"/kelp#top\"",
        "\"/kelp?a=1#top\"",
        "\"/ke\\\\lp\"",
        "\"/kelp?a=\\\\\"",
        "\"https://a.test/\"",
        "\"{a}/kelp\"",
        "\"{a}\"",
        "\"/reef/a{a}\"",
        "\"/reef/{a}b\"",
        "\"/reef/{a}{b}\"",
        "\"/reef/a-{b}/near\"",
        "\"/dulse/{a}.html\"",
    ];
    for text in texts {
        unread(text);
    }
}

/// No request for such a path finds a route, an interim reading.
#[test]
fn a_path_with_dots_leads_nowhere() {
    for text in [
        "\"/reef/.\"",
        "\"/reef/..\"",
        "\"/deep/../kelp\"",
        "\"/deep/./{a}\"",
    ] {
        let report = dead(text);
        assert!(
            report.hints().iter().any(|hint| hint.contains("`..`")),
            "{report:?}"
        );
    }
    leads("\"/reef/...\"", "get /reef/{weed}");
    leads("\"/reef/.kelp\"", "get /reef/{weed}");
    // Neither does a file with such a name.
    let mut own = there("\"/assets/../kelp\"");
    let reports = own.check(&["../kelp"]);
    own.expect(&reports, &[(DEAD, "\"/assets/../kelp\"")]);
}

/// A file goes before a route, and where there is none the route has the path
/// (SFI-389).
#[test]
fn an_asset_goes_before_a_route() {
    leads("\"/assets/logo.svg\"", "asset logo.svg");
    leads("\"/assets/logo.svg?v=2\"", "asset logo.svg");
    leads("\"/assets/css/site.css\"", "asset css/site.css");
    leads("\"/assets/a b.txt\"", "asset a b.txt");
    leads("\"/assets/%41.txt\"", "asset %41.txt");
    leads("\"/assets/Logo.svg\"", "get /assets/{file}");
    leads("\"/assets/{a}\"", "get /assets/{file}");
    leads("\"/assets/css\"", "get /assets/{file}");
    let report = dead("\"/assets/css/Site.css\"");
    assert!(
        report.message().contains("neither an asset nor a route"),
        "{report:?}"
    );
    assert!(
        report
            .hints()
            .iter()
            .any(|hint| hint.contains("`css/Site.css`")),
        "{report:?}"
    );
    // The hole might be the name of a file, but nobody knows.
    dead("\"/assets/css/{a}\"");
    dead("\"/assets\"");
    dead("\"/assets/\"");
    dead("\"/logo.svg\"");
    dead("\"/Assets/css/site.css\"");
}

/// The first of equal patterns has the link, on whatever host and by whatever
/// verb it is (SFI-602).
#[test]
fn of_equal_routes_the_first_has_the_link() {
    let mut own = world(
        "post \"/a/{x}\" (x: int) with { host: \"one.test\" } { 1 }\n\
         get \"/a/{y}\" (y: str) with { host: \"two.test\" } { 1 }\n\
         get \"/a/b\" { 1 }\n\
         fn f() -> [Path] { [\"/a/c\", \"/a/b\", \"/a/{1}\"] }\n",
    );
    assert_eq!(own.check(&[]), []);
    let targets: Vec<String> = own.links().into_iter().map(|(_, target)| target).collect();
    assert_eq!(targets, ["post /a/{x}", "get /a/b", "post /a/{x}"]);
}

/// Where a `Path?` is expected the link is inside of the conversion, and in a
/// list, a map, a record or a call it is at its own place.
#[test]
fn a_link_stands_wherever_a_path_is_expected() {
    let mut own = world(&format!(
        "{HEAD}type Place {{ at: Path, or: Path? }}\n\
         fn all(a: str) -> [Path] {{ [\"/kelp\", if a == \"\" {{ \"/\" }} else {{ \"/reef/{{a}}\" }}] }}\n\
         fn named() -> map<str, Path?> {{ [\"/x\": \"/kelp\", \"y\": \"/send\", \"z\": null] }}\n\
         fn one(a: str) -> Path? {{ if a == \"\" {{ return \"/kelp\" }}\n null }}\n\
         fn two(a: str) -> Place {{ {{ at: \"/kelp\", or: \"/send\" }} }}\n\
         fn go() -> Response {{ redirect(\"/reef/{{one(\"/kelp\") ?? \"/live\"}}\") }}\n\
         fn made() -> Response {{ created(1, \"/reef/1\") }}\n\
         fn far() -> Url {{ absolute(\"/kelp\") }}\n\
         fn page(a: str) -> html {{ <nav><a href=\"/kelp\">k</a><img src=\"/assets/logo.svg\"/>\
         <form action=\"/reef/{{a}}\"/><b title=\"/dulse\">\"/dulse\"</b></nav> }}\n"
    ));
    let reports = own.check(FILES);
    assert_eq!(own.reports(&reports), []);
    let expected = [
        ("\"/kelp\"", "get /kelp"),
        ("\"/\"", "get /"),
        ("\"/reef/{a}\"", "get /reef/{weed}"),
        ("\"/kelp\"", "get /kelp"),
        ("\"/send\"", "post /send"),
        ("\"/kelp\"", "get /kelp"),
        ("\"/kelp\"", "get /kelp"),
        ("\"/send\"", "post /send"),
        (
            "\"/reef/{one(\"/kelp\") ?? \"/live\"}\"",
            "get /reef/{weed}",
        ),
        ("\"/live\"", "ws /live"),
        ("\"/reef/1\"", "get /reef/{weed}"),
        ("\"/kelp\"", "get /kelp"),
        ("\"/kelp\"", "get /kelp"),
        ("\"/assets/logo.svg\"", "asset logo.svg"),
        ("\"/reef/{a}\"", "get /reef/{weed}"),
    ];
    let mut expected = expected.map(|(link, target)| (link.to_owned(), target.to_owned()));
    let mut links = own.links();
    // The bodies stand in an order that is not that of the text.
    links.sort();
    expected.sort();
    assert_eq!(links, expected);
    // In the function whose result may be `null` it is inside.
    let body = own.body("one");
    let wrapped = walked(body).into_iter().filter(|(_, expr)| {
        let ExprKind::Convert { operand, .. } = &expr.kind else {
            return false;
        };
        matches!(body.expr(*operand).kind, ExprKind::Link { .. })
    });
    assert_eq!(wrapped.count(), 1);
}

/// What is a `str` is no path, whatever it looks like, and neither is a text
/// that is read when the program runs.
#[test]
fn a_text_that_is_no_path_is_left_alone() {
    let mut own = world(
        "get \"/kelp\" { 1 }\n\
         fn f(a: str) -> str { match a { x => \"/nowhere/{x}\" } }\n\
         fn g() -> Path { Path.parse(\"/nowhere\") }\n\
         fn h() -> html { <p title=\"/nowhere\">/nowhere</p> }\n",
    );
    assert_eq!(own.check(&[]), []);
    assert_eq!(own.links(), []);
}

/// Every kind of body.
#[test]
fn a_renamed_route_is_reported_at_every_link() {
    let text = |word: &str| {
        format!(
            "use std.log\n\
             get \"/{word}/{{n}}\" (n: int) with {{ public: true }} {{ 1 }}\n\
             fn leads(p: Path) -> bool {{ true }}\n\
             fn size(p: Path) -> int {{ 1 }}\n\
             fn some(p: Path) -> query<Shelf> {{ Shelf }}\n\
             table Shelf {{ room: str\n floor: int = size(^\"/reef/1\")\n policy read = leads(^\"/reef/2\") }}\n\
             type Wish {{ title: str = \"x\", copies: int = size(^\"/reef/3\")\n require leads(^\"/reef/4\") else \"no\" }}\n\
             error Lost(n: int = size(^\"/reef/5\")) -> 404\n\
             enum Shape {{ dot, box(width: int = size(^\"/reef/6\")) }}\n\
             let home: Path = ^\"/reef/7\"\n\
             context where_from: Path {{ ^\"/reef/8\" }}\n\
             fn there(n: int = size(^\"/reef/9\")) -> Path {{ ^\"/reef/{{n}}?a={{n}}\" }}\n\
             fn page() -> html {{ <a href=^\"/reef/11\">x</a> }}\n\
             fn show<T>(value: T) -> Response {{ created(value, ^\"/reef/12\") }}\n\
             fn each(f: (int) -> Path) -> int {{ 1 }}\n\
             fn all() -> int {{ each(n => {{ let m = n\n ^\"/reef/{{m}}\" }}) }}\n\
             job sweep() with {{ retries: size(p: ^\"/reef/14\") }} {{ size(^\"/reef/15\") }}\n\
             on Wish(w) {{ size(^\"/reef/16\") }}\n\
             test \"it\" {{ size(^\"/reef/17\") }}\n\
             get \"/other/{{id}}\" (id: int in some(p: ^\"/reef/18\"), q: int = size(^\"/reef/19\"))\
              with {{ limit: size(p: ^\"/reef/20\") }} {{ show(1)\n show(\"x\")\n redirect(^\"/reef/21\") }}\n\
             group \"/b\" {{ require leads(p: ^\"/reef/22\")\n\
              ws \"/live\" (conn: Socket<str, str>) {{ size(^\"/reef/23\") }} }}\n"
        )
    };
    let mut before = world(&text("reef"));
    let count = before.marks.len();
    let reports = before.check(&[]);
    assert_eq!(before.reports(&reports), []);
    // The function with a type parameter has two bodies.
    assert_eq!(before.links().len(), count + 1);
    let mut after = world(&text("rock"));
    let reports = after.check(&[]);
    assert_eq!(after.links(), []);
    let mut places: Vec<u32> = reports.iter().map(|one| one.span().start()).collect();
    places.sort_unstable();
    assert_eq!(places, after.marks);
    assert_eq!(count, 23);
    for report in &reports {
        assert_eq!(report.rule().to_string(), DEAD);
        assert!(after.at(report.span()).starts_with("\"/reef/"));
        assert_eq!(report.hints()[0], "the nearest is get `/rock/{n}`");
    }
}

/// The hints of a dead link.
fn hints(routes: &str, literal: &str) -> Vec<String> {
    let mut own = world(&format!(
        "{routes}fn there(a: str, b: int) -> Path {{ ^{literal} }}\n"
    ));
    let reports = own.check(&["logo.svg"]);
    own.expect(&reports, &[(DEAD, literal)]);
    reports[0].hints().to_vec()
}

#[test]
fn the_nearest_route_is_named() {
    let routes = "\
        get \"/kelp\" { 1 }\n\
        get \"/reef/{weed}\" (weed: str) { 1 }\n\
        group \"/shore\" { put \"/{name}/shell\" (name: str) { 1 } }\n\
        get \"/deep/{trail...}\" (trail: str) { 1 }\n";
    let near = |literal: &str, route: &str| {
        let hints = hints(routes, literal);
        assert_eq!(hints[0], format!("the nearest is {route}"), "{literal}");
    };
    near("\"/kelb\"", "get `/kelp`");
    near("\"/reaf/x\"", "get `/reef/{weed}`");
    near("\"/reef/x/y\"", "get `/reef/{weed}`");
    // A rest is as long as it has to be, so only the first segment is wrong.
    near("\"/dee/x/y\"", "get `/deep/{trail...}`");
    // A value in braces has to face a parameter.
    near("\"/{a}\"", "get `/reef/{weed}`");
    near("\"/shore/x/shall\"", "put `/shore/{name}/shell`");
    // Both lack one segment, and a word is nearer than none.
    near("\"/shore/x\"", "get `/reef/{weed}`");
    near("\"/deep\"", "get `/deep/{trail...}`");
    near("\"/kelp/x\"", "get `/kelp`");
    near("\"/deap/a/b/c/d\"", "get `/deep/{trail...}`");
    near("\"/x/kelp\"", "get `/kelp`");
    // Equally far and equally like: the first.
    let hints = hints("get \"/ab\" { 1 }\nget \"/ac\" { 1 }\n", "\"/ad\"");
    assert_eq!(hints, ["the nearest is get `/ab`"]);
}

#[test]
fn what_can_be_seen_to_be_wrong_is_said() {
    let routes = "get \"/kelp\" { 1 }\nget \"/reef/{weed}\" (weed: str) { 1 }\n";
    let says = |literal: &str, part: &str| {
        let hints = hints(routes, literal);
        assert!(
            hints.iter().any(|hint| hint.contains(part)),
            "{literal}: {hints:?}"
        );
    };
    says("\"/kelp/\"", "a `/` too many");
    says("\"/reef//x\"", "two `/`");
    says("\"/Kelp\"", "capitals");
    says("\"/{a}/x\"", "the word `reef`");
    says("\"/{a}/{b}\"", "the word `reef`");
    says("\"/assets/logo.png\"", "no file `logo.png`");
    // Without a route there is none to name.
    let alone = hints("", "\"/kelp\"");
    assert_eq!(alone.len(), 1, "{alone:?}");
    assert!(alone[0].contains("no routes"));
    // A test may want an address that no route has.
    let mut own = world(
        "get \"/kelp\" { 1 }\nfn size(p: Path) -> int { 1 }\ntest \"it\" { size(^\"/dulse\") }\n",
    );
    let reports = own.check(&[]);
    own.expect(&reports, &[(DEAD, "\"/dulse\"")]);
    let last = reports[0].hints().last().expect("it has hints");
    assert!(last.contains("Path.parse"), "{last}");
}

/// The text of a literal is its value where that is known already, and what
/// the source says where it is not. Reports come by their places, whatever the
/// order of the nodes is.
#[test]
fn a_value_that_is_known_goes_before_the_source() {
    let mut own = world(
        "get \"/kelp\" { 1 }\nget \"/reef/{weed}\" (weed: str) { 1 }\n\
         fn one() -> Path { \"/kelp\" }\nfn all() -> [Path] { [\"/kelp\"] }\n",
    );
    let (one, all) = (own.body("one").result, own.body("all").result);
    let file = own.body("all").span.file;
    let at = |n: u32| Span::new(file, TextRange::at(n, 1));
    let text = |text: &str, value: Option<&str>, n: u32| Text {
        text: text.into(),
        value: value.map(Into::into),
        span: at(n),
    };
    own.rewrite("all", |edit, _| {
        let mut items = Vec::new();
        for (n, source, value) in [
            // Each has a place before that of the last.
            (90, "\"/x\"", Some("/kelp")),
            (80, "\"/kelp\"", Some("/x")),
            (70, "\"/kelp\"", None),
            (60, "\"/y\"", None),
        ] {
            let literal = Literal {
                kind: LiteralKind::Str,
                text: source.into(),
                value: value.map(|own| Value::Text(own.into())),
            };
            items.push(edit.add(one, at(n), ExprKind::Literal(literal)));
        }
        for (n, source, value) in [
            (50, "/x/", Some("/reef/")),
            (40, "/reef/", Some("/x/")),
            (30, "/reef/", None),
            (20, "/y/", None),
        ] {
            let hole = Literal {
                kind: LiteralKind::Str,
                text: "\"a\"".into(),
                value: None,
            };
            let hole = edit.add(Ty::STR, at(n + 2), ExprKind::Literal(hole));
            let parts = vec![
                TemplatePart::Text(text(source, value, n + 1)),
                TemplatePart::Hole(hole),
            ];
            let kind = TemplateKind::Str;
            let template = ExprKind::Template(Template { kind, parts });
            items.push(edit.add(one, at(n), template));
        }
        edit.add(all, at(100), ExprKind::List(items))
    });
    let reports = own.check(&[]);
    let found: Vec<_> = reports
        .iter()
        .map(|one| (one.span().start(), one.message()))
        .collect();
    let expected = [
        (20, "no route has the path `/y/{…}`"),
        (40, "no route has the path `/x/{…}`"),
        (60, "no route has the path `/y`"),
        (80, "no route has the path `/x`"),
    ];
    assert_eq!(found, expected);
    let mut led: Vec<_> = walked(own.body("all"))
        .into_iter()
        .filter(|(_, expr)| matches!(expr.kind, ExprKind::Link { .. }))
        .map(|(_, expr)| expr.span.start())
        .collect();
    led.sort_unstable();
    assert_eq!(led, [30, 50, 70, 90]);
}

/// Only what was looked for is said to be missing. Where a path has dots, no
/// file was, whatever the directory has.
#[test]
fn no_file_is_missed_that_was_not_looked_for() {
    for literal in ["\"/assets/../logo.svg\"", "\"/assets/./logo.svg\""] {
        let report = dead(literal);
        assert!(
            report.message().starts_with("no route has the path"),
            "{report:?}"
        );
        let all = report.hints().join("\n");
        assert!(all.contains("`.` and `..` mean nothing"), "{all}");
        assert!(!all.contains("assets;"), "{all}");
        let asked = std::cell::Cell::new(false);
        let reports = there(literal).check_with(true, &|_| {
            asked.set(true);
            true
        });
        assert_eq!(reports, [report]);
        assert!(!asked.get(), "{literal}");
    }
}

/// Nobody is told to declare a route that cannot be written, or that no
/// request would reach.
#[test]
fn a_route_is_asked_for_only_where_one_can_be() {
    let declare = "declare one with this path";
    let long = |count: usize| format!("\"{}\"", "/a".repeat(count));
    for (literal, can_be) in [
        ("\"/\"", true),
        ("\"/kelp\"", true),
        ("\"/kelp/{a}?page=2\"", true),
        ("\"/kelp/{a}?q=a b\"", true),
        ("\"/名/%20\"", true),
        ("\"/kelp/\"", false),
        ("\"/a//b\"", false),
        ("\"/a/..\"", false),
        ("\"/./a\"", false),
        ("\"/a b\"", false),
        ("\"/a\\tb\"", false),
        ("\"/a\\nb\"", false),
        ("\"/a\\\"b\"", false),
        ("\"/a\\u{7B}b\"", false),
        ("\"/a\\u{7D}b\"", false),
        (long(256).as_str(), true),
        (long(257).as_str(), false),
    ] {
        let hints = hints("", literal);
        let last = hints.last().expect("it says that there are none");
        assert!(
            last.starts_with("the program has no routes"),
            "{literal}: {hints:?}"
        );
        assert_eq!(last.contains(declare), can_be, "{literal}: {hints:?}");
    }
}

/// Dead links do not cost routes times links.
#[test]
fn only_a_hundred_reports_look_for_a_route() {
    use std::fmt::Write as _;
    let mut text = String::from("get \"/kelp\" { 1 }\nfn all() -> [Path] { [\n");
    for n in 0..150 {
        writeln!(text, "^\"/dulse/{n}\",").expect("a string takes everything");
    }
    text.push_str("] }\n");
    let mut own = world(&text);
    let reports = own.check(&[]);
    assert_eq!(reports.len(), 150);
    for (n, report) in reports.iter().enumerate() {
        assert_eq!(report.span().start(), own.marks[n]);
        assert_eq!(report.hints().is_empty(), n >= 100, "{n}");
    }
}

/// A function is reported once, and one report does not hide another.
#[test]
fn each_place_is_reported_once_in_the_order_of_the_source() {
    let mut own = world(
        "get \"/kelp\" { 1 }\n\
         fn show<T>(value: T) -> Response { let a = absolute(^\"/a\")\n\
           let b = url(^\"/b\")\n created(value, ^\"/c/{ absolute(^\"/d\") }\") }\n\
         fn url(u: Url) -> Url { u }\n\
         fn both() -> Response { show(1)\n show(\"x\")\n show([1]) }\n",
    );
    // Where a `Url` alone is expected this is one that is wrong.
    let reports = own.check(&[]);
    own.expect(
        &reports,
        &[
            (DEAD, "\"/a\""),
            (URL, "\"/b\""),
            (DEAD, "\"/c/{ absolute(\"/d\") }\""),
            (DEAD, "\"/d\""),
        ],
    );
}

/// An address and what is wrong with it.
fn address(literal: &str, code: Option<&str>) {
    let mut own = world(&format!(
        "get \"/kelp\" {{ 1 }}\nfn there(a: str, b: int) -> Url {{ ^{literal} }}\n"
    ));
    for knows_all_routes in [true, false] {
        let reports = own.check_with(knows_all_routes, &|_| true);
        assert_eq!(own.links(), [], "{literal}");
        match code {
            Some(code) => {
                own.expect(&reports, &[(URL, literal)]);
                assert_eq!(
                    reports[0].code().to_string(),
                    code,
                    "{literal}: {reports:?}"
                );
                assert!(!reports[0].hints().is_empty());
            }
            None => assert_eq!(reports, [], "{literal}"),
        }
    }
}

/// What is said about an address, with the hint.
fn said(literal: &str) -> (String, String) {
    let mut own = world(&format!("fn there(a: str) -> Url {{ ^{literal} }}\n"));
    let reports = own.check(&[]);
    own.expect(&reports, &[(URL, literal)]);
    let [hint] = reports[0].hints() else {
        panic!("it has one hint: {reports:?}");
    };
    (reports[0].message().to_owned(), hint.clone())
}

/// What is said is true of the address, and the hint is about its mistake.
#[test]
fn the_mistake_in_an_address_is_said() {
    for scheme in ["http://", "https://"] {
        for rest in ["", "/a", "?a", "#a", "/{a}"] {
            let (message, hint) = said(&format!("\"{scheme}{rest}\""));
            assert_eq!(message, format!("no host stands behind `{scheme}`"));
            assert!(hint.contains("`https://example.com/`"), "{hint}");
        }
    }
    let (message, hint) = said("\"mailto:\"");
    assert_eq!(message, "nothing stands behind `mailto:`");
    assert!(hint.contains("whom"), "{hint}");
    let (message, hint) = said("\"tel:\"");
    assert_eq!(message, "nothing stands behind `tel:`");
    assert!(hint.contains("number"), "{hint}");
    for (literal, part) in [
        ("\"/kelp\"", "`absolute(…)`"),
        ("\"/{a}\"", "`absolute(…)`"),
        // The host of another place, and none in the program.
        ("\"//a.test/x\"", "in front of the `//`"),
        ("\"{a}\"", "`Url.parse(…)`"),
        ("\"http{a}://b.test\"", "`Url.parse(…)`"),
        ("\"https:/{a}\"", "`Url.parse(…)`"),
        ("\"tel{a}\"", "`Url.parse(…)`"),
        ("\"//{a}/x\"", "`Url.parse(…)`"),
        ("\"//a{a}\"", "`Url.parse(…)`"),
        ("\"//a.test/{a}\"", "in front of the `//`"),
        ("\"HTTPS://a.test\"", "small letters"),
        ("\"Mailto:{a}\"", "small letters"),
        ("\"\"", "has to begin with one of these"),
        ("\"http\"", "has to begin with one of these"),
        ("\"https:/a.test\"", "has to begin with one of these"),
        ("\"a.test/{a}\"", "has to begin with one of these"),
        ("\"ftp://a.test\"", "has to begin with one of these"),
        ("\"名名名名\"", "has to begin with one of these"),
    ] {
        let (_, hint) = said(literal);
        assert!(hint.contains(part), "{literal}: {hint}");
    }
}

#[test]
fn an_address_has_one_of_the_schemes_and_a_host_without_holes() {
    let good = [
        "\"http://a.test\"",
        "\"https://a.test\"",
        "\"https://a.test/\"",
        "\"https://a.test/{a}\"",
        "\"https://a.test?a={a}\"",
        "\"https://a.test#{a}\"",
        "\"https://a.test:80/{a}{b}/x{a}\"",
        "\"mailto:a@b.test\"",
        "\"mailto:{a}\"",
        "\"mailto:{a}@b.test?subject={a}\"",
        "\"tel:+1\"",
        "\"tel:{a}\"",
        "\"tel:+{a}\"",
        "'https://a.test{a}'",
        "\"\\u{68}ttp://a.test\"",
        // Left to a later pass.
        "\"https://u:p@a.test\"",
        "\"https://a.test:x\"",
        "\"https://a b\"",
        "\"tel:x\"",
    ];
    for literal in good {
        address(literal, None);
    }
    let schemes = [
        "\"\"",
        "\"a.test\"",
        "\"ftp://a.test\"",
        "\"HTTPS://a.test\"",
        "\"Mailto:a@b.test\"",
        "\"//a.test\"",
        "\"/kelp\"",
        "\"https:/a.test\"",
        "\"https:\"",
        "\"http:a.test\"",
        "\" https://a.test\"",
        "\"javascript:x\"",
        "\"{a}\"",
        "\"{a}://b.test\"",
        "\"http{a}\"",
        "\"https:{a}\"",
        "\"https:/{a}/a.test\"",
        "\"mail{a}:x\"",
        "'kelp'",
    ];
    for literal in schemes {
        address(literal, Some("RSP0009"));
    }
    let nothing = [
        "\"http://\"",
        "\"https://\"",
        "\"https:///a\"",
        "\"https:///{a}\"",
        "\"https://?a\"",
        "\"https://#a\"",
        "\"mailto:\"",
        "\"tel:\"",
    ];
    for literal in nothing {
        address(literal, Some("RSP0010"));
    }
    let hosts = [
        "\"https://{a}\"",
        "\"https://{a}/b\"",
        "\"https://{a}.test/\"",
        "\"https://a.{a}.test\"",
        "\"https://a.test{a}\"",
        "\"https://a.test{a}/\"",
        "\"http://a.test:{b}/\"",
        "\"https://a.test{a}?b\"",
        "\"https://{a}#b\"",
    ];
    for literal in hosts {
        address(literal, Some("RSP0011"));
    }
}

/// Where either would do, as in `redirect`, the first character decides.
#[test]
fn a_text_for_a_path_or_an_address_is_one_of_them() {
    let mut own = world(
        "get \"/kelp\" { redirect(\"/kelp\")\n redirect(\"https://a.test/\")\n\
           redirect(^\"/dulse\")\n redirect(^\"dulse\") }\n\
         fn page() -> html { <p><a href=\"mailto:a@b.test\">x</a><a href=^\"dulse\">x</a>\
         <a href=^\"/dulse\">x</a></p> }\n",
    );
    let mut reports = own.check(&[]);
    // The function stands before or behind the route, as the bodies do.
    reports.sort_by_key(Diagnostic::span);
    own.expect(
        &reports,
        &[
            (DEAD, "\"/dulse\""),
            (URL, "\"dulse\""),
            (URL, "\"dulse\""),
            (DEAD, "\"/dulse\""),
        ],
    );
    assert_eq!(
        own.links(),
        [("\"/kelp\"".to_owned(), "get /kelp".to_owned())]
    );
}

/// A message stays short however long the names in it are.
#[test]
fn long_names_are_cut() {
    let long = "x".repeat(5_000);
    let route = format!(
        "get \"/{long}/{{{long}}}/b/{{a{long}...}}\" ({long}: str, a{long}: str) {{ 1 }}\n"
    );
    for literal in [
        format!("\"/{long}\""),
        format!("\"/{long}/{{a}}/{long}\""),
        "\"/{a}\"".into(),
    ] {
        let hints = hints(&route, &literal);
        assert!(hints.iter().all(|hint| hint.len() < 1_200), "{hints:?}");
        assert!(
            hints[0].starts_with("the nearest is get `/xxx"),
            "{hints:?}"
        );
    }
}

/// Neither does one of characters that take several bytes make it long, with
/// as many hints as one report can have. `check` measures them all.
#[test]
fn long_paths_in_any_script_are_cut() {
    for one in ["x", "é", "名", "🐚"] {
        let long = one.repeat(3_000);
        let (small, large) = (format!("é{long}"), format!("É{long}"));
        let route = format!("get \"/assets/{small}/{long}/x\" {{ 1 }}\n");
        for path in [
            format!("/assets/{large}/{long}/"),
            format!("/assets/{large}//{long}/y"),
            format!("/{long}/../{long}//y"),
            format!("/assets/{{p}}/{long}"),
        ] {
            let mut own = world(&format!(
                "{route}fn there(p: str) -> Path {{ ^\"{path}\" }}\n\
                 fn size(p: Path) -> int {{ 1 }}\n\
                 test \"it\" {{ let p = \"a\"\n size(^\"{path}\") }}\n"
            ));
            let reports = own.check(&[]);
            assert_eq!(reports.len(), 2, "{reports:?}");
            for report in &reports {
                let start = path
                    .replace("{p}", "{…}")
                    .chars()
                    .take(60)
                    .collect::<String>();
                assert!(report.message().contains(&start), "{report:?}");
                assert!(report.hints()[0].contains("`/assets/é"), "{report:?}");
            }
        }
    }
}
