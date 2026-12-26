//! Headers written by hand. What §12.4, §12.8 and §14.9(1) ask is tried from
//! both sides, with a header that does it and one that does not, and so is
//! each reading that is ours for now.
//!
//! In a source, `^` marks a place at which a report begins. A test names one
//! rule for each mark, from the first to the last, and fails if there is a
//! report more or less.

#![forbid(unsafe_code)]

#[path = "routes_support.rs"]
mod support;

use ryo_base::Diagnostic;
use ryo_sema::hir::{DefKind, Origin, Program, SiteKind};
use ryo_sema::ty::SiteId;
use ryo_sema::web::routes::{
    MAX_SEGMENTS, Piece, Route, RouteOption, Routes, Segment, check, fill_origins, origin,
    site_type,
};
use std::collections::BTreeSet;

/// What the programs of these tests are about.
const HEAD: &str = "\
let closed = true
let main_host = \"a.example\"
let other_host = \"a.example\"
table Shelf { room: str unique, floor: int, wing: str, unique(floor, wing), books: [Book] }
table Book { isbn: str key, title: str, shelf: Shelf }
type Wish { title: str, copies: int = 1 }
type Trip { day: date, note?: str }
type Code = str(1..8)
type Count = int(1..9)
type Maybe = str?
type MaybeWish = Wish?
type Bytes = stream<bytes>
type Blob = bytes
type Flow = Bytes?
type Pass = LinkToken?
type Sheet = html
type Sheets = Sheet
type ShelfId = id<Shelf>
enum Size { small, large }
enum Shape { round(width: int), flat }
error Lost(what: str) -> 404
fn page(wish: str) -> html { <p>{wish}</p> }
fn all() -> query<Book> { Book }
fn on(shelf: Shelf) -> query<Book> { Book }
fn by(code: str) -> query<Book> { Book }
fn like(wish: Wish) -> query<Book> { Book }
fn told(data: json) -> query<Book> { Book }
fn with(token: LinkToken) -> query<Book> { Book }
fn both(one: str, other: str) -> query<Book> { Book }
";

struct Made {
    program: Program,
    routes: Routes,
    reports: Vec<Diagnostic>,
    /// What stands at each site of a route or a group, and the type that it
    /// is asked to have.
    asked: Vec<(String, Option<String>)>,
    /// The rules that the steps before have reported.
    earlier: Vec<String>,
    marks: Vec<u32>,
}

fn make(text: &str) -> Made {
    let marked = format!("{HEAD}{text}\n");
    let mut draft = support::draft(&marked);
    let source = marked.replace('^', "");
    let mut asked = Vec::new();
    for site in draft.sites() {
        let ty = site_type(&mut draft.builder, site);
        let types = draft.builder.types();
        let shown = ty.map(|ty| types.show(ty).to_string().replace("app.", ""));
        let site = draft.builder.program().sites()[site];
        let own = &source[site.span.start() as usize..site.span.end() as usize];
        asked.push((own.to_owned(), shown));
    }
    let marks = draft.marks.iter().map(|&(_, at)| at).collect();
    let rule = |one: &String| {
        let mut words = one.split([' ', ':']);
        let rule = words.find(|word| word.starts_with("R-"));
        rule.unwrap_or_default().to_owned()
    };
    let earlier = draft.earlier.iter().map(rule).collect();
    let program = draft.finish(draft.builder.clone());
    let mut program = program.expect("the program is whole");
    fill_origins(&mut program);
    let (routes, reports) = check(&program);
    let (_, again) = check(&program);
    assert_eq!(
        format!("{reports:?}"),
        format!("{again:?}"),
        "both say the same"
    );
    Made {
        program,
        routes,
        reports,
        asked,
        earlier,
        marks,
    }
}

/// Checks a program in which others have found mistakes, by their rules.
#[track_caller]
fn beside(text: &str, earlier: &[&str], rules: &[&str]) -> Made {
    let made = make(text);
    assert_eq!(made.earlier, earlier, "{text}");
    let given: Vec<(u32, &str)> = made
        .reports
        .iter()
        .map(|one| (one.span().start(), one.rule()))
        .collect();
    let messages: Vec<&str> = made.reports.iter().map(|one| one.message()).collect();
    assert_eq!(
        made.marks.len(),
        rules.len(),
        "{text}: a rule for each mark; {messages:#?}"
    );
    let wanted: Vec<(u32, &str)> = made
        .marks
        .iter()
        .copied()
        .zip(rules.iter().copied())
        .collect();
    assert_eq!(given, wanted, "{text}: {messages:#?}");
    made
}

#[track_caller]
fn refused(text: &str, rules: &[&str]) -> Made {
    beside(text, &[], rules)
}

#[track_caller]
fn accepted(text: &str) -> Made {
    beside(text, &[], &[])
}

/// Each alone, so that none of them hides another.
#[track_caller]
fn all_accepted(texts: &[&str]) {
    for text in texts {
        accepted(text);
    }
}

#[track_caller]
fn all_refused(rule: &str, texts: &[&str]) {
    for text in texts {
        refused(text, &[rule]);
    }
}

impl Made {
    /// The first route.
    fn route(&self) -> &Route {
        &self.routes.all()[0]
    }

    /// The texts of the options of this kind that hold for the first route.
    fn in_force(&self, option: RouteOption) -> Vec<String> {
        let all = self.route().option(option);
        all.map(|one| self.site_text(one.site)).collect()
    }

    fn site_text(&self, site: SiteId) -> String {
        let types = &self.program.types;
        let site = self.program.sites()[site];
        let what = match site.kind {
            SiteKind::Option(name) => types.text(name),
            _ => "",
        };
        format!("{} of {}", what, types.path(site.owner))
    }

    /// The types that the sites with this text are asked to have.
    #[track_caller]
    fn asks(&self, text: &str) -> Option<&str> {
        let mut all = self.asked.iter().filter(|one| one.0 == text);
        let one = all.next().expect("there is such a site");
        assert!(all.next().is_none(), "there is one such site");
        one.1.as_deref()
    }
}

// ── Paths (§12.2) ──────────────────────────────────────────────────────────

#[test]
fn a_group_has_no_parameters_in_its_path() {
    accepted("group \"/shop/new\" { get \"/{x}\" (x: str) { x } }");
    all_refused(
        "R-12.2-1",
        &[
            "group \"/{^x}\" { get \"/a\" { \"\" } }",
            "group \"/a/{^x...}\" { get \"/a\" { \"\" } }",
            "group \"/{^shelf.room}/a\" { get \"/a\" (shelf: str) { \"\" } }",
            // The same group is judged once, however many routes it has.
            "group \"/{^x}\" { get \"/a\" { \"\" }\n get \"/b\" { \"\" }\n get \"/c\" (x: str) { x } }",
        ],
    );
    refused(
        "group \"/{^x}/{^x}/{^x...}\" { get \"/a\" { \"\" } }",
        &["R-12.2-1"; 3],
    );
}

/// The groups count, and the first segment that is too many has the one report.
#[test]
fn a_full_path_has_a_limit() {
    let of = |count: usize| "/a".repeat(count);
    let max = MAX_SEGMENTS;
    let (all, half) = (of(max), of(max / 2));
    for text in [
        format!("get \"{all}\" {{ \"\" }}"),
        format!("group \"{all}\" {{ get \"/\" {{ \"\" }} }}"),
        format!("group \"{half}\" {{ group \"/\" {{ get \"{half}\" {{ \"\" }} }} }}"),
    ] {
        assert_eq!(accepted(&text).route().path.len(), max);
    }
    let limit = &["R-1.4-P1"];
    for text in [
        format!("get \"{all}/^a\" {{ \"\" }}"),
        format!("get \"{all}/^a/a/{{y}}/{{x...}}\" (x: str) {{ x }}"),
        format!("get \"{all}/{{^x}}\" (x: str) {{ x }}"),
        format!("get \"{all}/{{^x...}}\" (x: str) {{ x }}"),
        format!("group \"{half}\" {{ group \"/a\" {{ get \"{half}\" {{ \"\" }} }} }}")
            .replace("/a\" { \"\"", "/^a\" { \"\""),
        // The groups together, and the group has the report.
        format!(
            "group \"{half}\" {{ group \"{half}/^a\" {{ get \"/\" {{ \"\" }}\n\
             get \"/b\" {{ \"\" }} }} }}"
        ),
        // `x` is one of the path: no `in` can have a key of the query string.
        format!("get \"{all}/{{^x}}/{{book}}\" (x: str, book: Book in by(x)) {{ \"\" }}"),
        // One report for the group, and none for what is in it.
        format!(
            "group \"{all}/^a/{{y}}\" {{ get \"/b\" {{ \"\" }}\n\
             group \"/c\" {{ get \"/{{x}}\" (x: str) {{ x }}\nget \"/{{z}}\" {{ \"\" }} }} }}"
        ),
    ] {
        let made = refused(&text, limit);
        // They are kept, as far as the limit goes, and are not equal by that.
        // What follows is not known.
        for route in made.routes.all() {
            assert_eq!(route.path.len(), max + 1, "{text}");
            assert_eq!(route.path[max], Segment::Rest(None), "{text}");
        }
    }
    // Beside one that is too long, a `/` in a full group is right and whole.
    let text = format!("group \"{all}\" {{ get \"/^a\" {{ \"\" }}\nget \"/\" {{ \"\" }} }}");
    let made = refused(&text, limit);
    let lengths = made.routes.all().iter().map(|route| route.path.len());
    assert_eq!(lengths.collect::<Vec<usize>>(), [max + 1, max]);
    // Each of two is too long by itself. What stands before the limit is judged.
    let two = format!("group \"{all}\" {{ get \"/^a\" {{ \"\" }}\nget \"/^b\" {{ \"\" }} }}");
    refused(&two, &["R-1.4-P1"; 2]);
    let name = format!("get \"/{{^y}}{all}\" {{ \"\" }}");
    let last = name.rfind("/a").unwrap();
    let name = format!("{}/^a{}", &name[..last], &name[last + 2..]);
    refused(&name, &["R-12.2-3", "R-1.4-P1"]);
    // A name behind the limit is one of the path, where no `T?` can stand.
    let name = format!("get \"{all}/{{^x}}\" (^x: Shelf?) {{ \"\" }}");
    refused(&name, &["R-1.4-P1", "R-12.4-1"]);
}

/// A link that is written in full leads to a route whose path is too long, and
/// one with as many segments as are kept of it does not.
#[test]
fn a_link_to_a_path_that_is_too_long() {
    let rest = "/a".repeat(MAX_SEGMENTS - 1);
    let text = format!(
        "get \"/{{x}}{rest}/^b\" (x: str) {{ x }}\nget \"/{{y}}{rest}\" (y: int) {{ \"\" }}"
    );
    let made = refused(&text, &["R-1.4-P1"]);
    let [long, right] = made.routes.all() else {
        panic!("two routes");
    };
    let mut link = vec![Piece::Hole];
    link.extend([Piece::Literal("a"); MAX_SEGMENTS - 1]);
    let led = made.routes.led(&link).expect("it leads to the one");
    assert_eq!((led.route, led.holes), (right.def, vec![Some(0)]));
    link.push(Piece::Literal("b"));
    let led = made.routes.led(&link).expect("it leads to the other");
    assert_eq!((led.route, led.holes), (long.def, vec![Some(0)]));
    // What a hole behind the limit fills is not known.
    link.push(Piece::Hole);
    let led = made.routes.led(&link).expect("it leads there too");
    assert_eq!((led.route, led.holes), (long.def, vec![Some(0), None]));
}

#[test]
fn the_rest_is_the_last_segment_and_a_text() {
    all_accepted(&[
        "get \"/a/{x...}\" (x: str) { x }",
        "get \"/{x...}\" (x: Code) { x }",
        "get \"/{x...}\" (x: str(1..5) = \"a\") { x }",
    ]);
    all_refused(
        "R-12.2-2",
        &[
            "get \"/{^x...}/a\" (x: str) { x }",
            "get \"/{^x...}/{y}\" (x: str, y: str) { x }",
            "get \"/{x...}\" (^x: int) { x }",
            "get \"/{x...}\" (^x: str?) { x }",
            "get \"/{x...}\" (^x: Maybe) { x }",
            "get \"/{x...}\" (^x: Shelf) { x.room }",
            "get \"/{x...}\" (^x: [str]) { x }",
            "get \"/{x...}\" (^x: Wish) { x }",
            "get \"/{x...}\" (^x: LinkToken) { \"\" }",
        ],
    );
    // The segment and the parameter are two things.
    refused("get \"/{^x...}/a\" (^x: int) { x }", &["R-12.2-2"; 2]);
}

#[test]
fn each_name_in_a_path_is_a_parameter_and_there_once() {
    accepted("get \"/{x}/{y}/{z...}\" (z: str, x: str, y: int, w: str) { x }");
    all_refused(
        "R-12.2-3",
        &[
            "get \"/{^x}\" { \"\" }",
            "get \"/{^x}\" (y: str) { y }",
            "get \"/{^x...}\" (y: str) { y }",
            "get \"/{^x.room}\" { \"\" }",
            "get \"/{x}/{^x}\" (x: str) { x }",
            "get \"/{x}/{^x...}\" (x: str) { x }",
            // By its key and by a column is twice, too.
            "get \"/{shelf}/{^shelf.room}\" (shelf: Shelf) { \"\" }",
            "get \"/{shelf.room}/{^shelf}\" (shelf: Shelf) { \"\" }",
            "get \"/{shelf.room}/{^shelf.room}\" (shelf: Shelf) { \"\" }",
        ],
    );
    refused("get \"/{^x}/{^x}\" { \"\" }", &["R-12.2-3"; 2]);
    // However often it is there, the first time is shown beside it.
    let made = refused("get \"/a/{x}/{^x}/{^x}\" (x: str) { x }", &["R-12.2-3"; 2]);
    let first = made.marks[0] - "x}/{".len() as u32;
    for report in &made.reports {
        assert_eq!(report.related()[0].span.start(), first);
    }
    // What a group names is refused there and is no parameter of the route.
    refused(
        "group \"/{^x}\" { get \"/{x}\" (x: str) { x } }",
        &["R-12.2-1"],
    );
}

#[test]
fn two_routes_answer_different_requests() {
    let twice = |first: &str, second: &str| {
        let made = refused(&format!("{first}\n{second}"), &["R-12.2-8"]);
        let related = made.reports[0].related();
        assert_eq!(related.len(), 1);
        let first = &made.routes.all()[0];
        assert_eq!(related[0].span, first.span, "the first one is named");
    };
    twice("get \"/a\" { \"\" }", "get ^\"/a\" { \"\" }");
    twice(
        "ws \"/a\" (c: Socket<str, str>) { }",
        "ws ^\"/a\" (d: Socket<int, int>) { }",
    );
    twice(
        "get \"/{x}\" (x: str) { x }",
        "get ^\"/{y}\" (y: int) { y }",
    );
    twice(
        "get \"/{x...}\" (x: str) { x }",
        "get ^\"/{y...}\" (y: str) { y }",
    );
    twice(
        "get \"/{shelf}\" (shelf: Shelf) { \"\" }",
        "get ^\"/{shelf.room}\" (shelf: Shelf) { \"\" }",
    );
    twice(
        "group \"/a\" { get \"/b\" { \"\" } }",
        "get ^\"/a/b\" { \"\" }",
    );
    twice(
        "get \"/a/b\" { \"\" }",
        "group \"/a/b\" { get ^\"/\" { \"\" } }",
    );
    twice("get \"/\" { \"\" }", "group { get ^\"/\" { \"\" } }");
    // Each later one is reported, and always beside the first.
    let made = refused(
        "get \"/a\" { \"\" }\nget ^\"/a\" { \"\" }\nget ^\"/a\" { \"\" }",
        &["R-12.2-8"; 2],
    );
    let first = made.routes.all()[0].span;
    assert!(
        made.reports
            .iter()
            .all(|one| one.related()[0].span == first)
    );

    all_accepted(&[
        "get \"/a\" { \"\" }\npost \"/a\" { \"\" }",
        "get \"/a\" { \"\" }\nws \"/a\" (c: Socket<str, str>) { }",
        "get \"/a\" { \"\" }\nget \"/A\" { \"\" }",
        "get \"/a\" { \"\" }\nget \"/{x}\" (x: str) { x }",
        "get \"/{x}\" (x: str) { x }\nget \"/{x...}\" (x: str) { x }",
        "get \"/a/{x}\" (x: str) { x }\nget \"/{x}/a\" (x: str) { x }",
        "get \"/%41\" { \"\" }\nget \"/A\" { \"\" }",
        "get \"/a\" { \"\" }\nget \"/a/a\" { \"\" }",
        "get \"/ab\" { \"\" }\nget \"/a/b\" { \"\" }",
    ]);
}

/// Two texts can be told apart here, and two values of `let` cannot.
#[test]
fn a_host_tells_two_routes_apart() {
    let same = |first: &str, second: &str| {
        let text = format!(
            "get \"/a\" with {{ host: {first} }} {{ \"\" }}\nget ^\"/a\" with {{ host: {second} }} {{ \"\" }}"
        );
        refused(&text, &["R-12.2-8"]);
    };
    same("\"a.example\"", "\"a.example\"");
    same("\"a.example\"", "\"A.EXAMPLE\"");
    same("\"a.example\"", "\"a.example:8080\"");
    same("\"a.example:\"", "\"a.example:8080\"");
    same("\"a.example\"", "'a.example'");
    same("\"[::1]\"", "\"[::1]:80\"");
    same("main_host", "main_host");
    same("\"a\\u{2e}example\"", "\"a.example\"");
    let different = |first: &str, second: &str| {
        let text = format!(
            "get \"/a\" with {{ host: {first} }} {{ \"\" }}\nget \"/a\" with {{ host: {second} }} {{ \"\" }}"
        );
        accepted(&text);
    };
    different("\"a.example\"", "\"b.example\"");
    different("\"a.example\"", "\"a.example.\"");
    different("\"[::1]\"", "\"[::2]\"");
    // The start of the program compares these.
    different("main_host", "other_host");
    different("main_host", "\"a.example\"");
    different("main_host + \"a\"", "main_host + \"a\"");
    accepted("get \"/a\" with { host: \"a.example\" } { \"\" }\nget \"/a\" { \"\" }");
    // Of one group, two routes have the same one.
    refused(
        "group with { host: main_host + \"a\" } { get \"/a\" { \"\" }\n get ^\"/a\" { \"\" } }",
        &["R-12.2-8"],
    );
    accepted(
        "group with { host: \"a.example\" } { get \"/a\" { \"\" }\n \
         get \"/a\" with { host: \"b.example\" } { \"\" } }",
    );
    // One that is refused is still not every host.
    refused(
        "get \"/a\" { \"\" }\nget \"/a\" with { host: ^\":80\" } { \"\" }\n\
         get \"/a\" with { host: ^\":80\" } { \"\" }",
        &["R-12.8-T1-14"; 2],
    );
    refused(
        "group with { host: ^\"\" } { get \"/a\" { \"\" }\n get ^\"/a\" { \"\" } }",
        &["R-12.8-T1-14", "R-12.2-8"],
    );
}

#[test]
fn what_lies_below_the_assets_is_no_route() {
    all_accepted(&[
        "get \"/assets\" { \"\" }",
        "get \"/{x}/y\" (x: str) { x }",
        "get \"/a/assets/b\" { \"\" }",
        "get \"/Assets/b\" { \"\" }",
        "get \"/%61ssets/b\" { \"\" }",
        "get \"/{x...}\" (x: str) { x }",
        "group \"/assets\" { get \"/\" { \"\" } }",
    ]);
    all_refused(
        "R-14.9-1",
        &[
            "get ^\"/assets/a\" { \"\" }",
            "post ^\"/assets/a\" { \"\" }",
            "ws ^\"/assets/a\" (c: Socket<str, str>) { }",
            "get ^\"/assets/{x}\" (x: str) { x }",
            "get ^\"/assets/{x...}\" (x: str) { x }",
            "group \"/assets\" { get ^\"/a\" { \"\" } }",
            "group \"/assets/a\" { get ^\"/\" { \"\" } }",
            "group \"/\" { group \"/assets\" { delete ^\"/a/b\" { \"\" } } }",
            "get ^\"/assets/a\" with { host: \"a.example\" } { \"\" }",
        ],
    );
}

// ── The table of §12.4 ─────────────────────────────────────────────────────

/// The first row of the table, by rule 1.
#[test]
fn a_parameter_of_the_path_has_a_type_that_a_segment_can_give() {
    for ty in [
        "str",
        "int",
        "date",
        "id<Shelf>",
        "id<Book>",
        "Size",
        "str(1..9)",
        "Code",
        "Count",
        "ShelfId",
    ] {
        accepted(&format!("get \"/{{x}}\" (x: {ty}) {{ \"\" }}"));
        accepted(&format!(
            "ws \"/{{x}}\" (x: {ty}, c: Socket<str, str>) {{ }}"
        ));
    }
    accepted("get \"/{x}\" (x: str = \"a\") { x }");
    for ty in [
        "str?",
        "int?",
        "Maybe",
        "Shelf?",
        "Size?",
        "bool",
        "decimal",
        "float",
        "bytes",
        "time",
        "duration",
        "json",
        "html",
        "secret",
        "Shape",
        "Wish",
        "MaybeWish",
        "{ a: int }",
        "[str]",
        "map<str, str>",
        "stream<bytes>",
        "query<Shelf>",
        "() -> str",
        "LinkToken",
        "Path",
        "Url",
        "Upload",
        "Lost",
        "Error",
        "Socket<str, str>",
        "Request",
    ] {
        let made = refused(
            &format!("get \"/{{x}}\" (^x: {ty}) {{ \"\" }}"),
            &["R-12.4-1"],
        );
        assert!(!made.reports[0].hints().is_empty(), "{ty}");
    }
    // The place is that of the whole parameter.
    let text = "get \"/{x}\" (^x: Shelf?) { \"\" }";
    let place = refused(text, &["R-12.4-1"]).reports[0].span();
    assert_eq!((place.end() - place.start()) as usize, "x: Shelf?".len());
}

/// A type that refines one that refines a third is what the last of them is, with
/// a `?` around it or without, and wherever it stands.
#[test]
fn a_chain_of_refinements_is_what_its_end_is() {
    let chain = |first: &str| {
        format!("type First = {first}(..9)\ntype Second = First(..8)\ntype Third = Second(..7)\n")
    };
    let [text, number, list, other] = ["str", "int", "[Wish]", "[html]"].map(chain);
    for ty in ["Second", "Third", "Third(..6)"] {
        for (first, is_segment, is_rest) in [
            (&text, true, true),
            (&number, true, false),
            (&list, false, false),
            (&other, false, false),
        ] {
            let of = |is_right: bool| ["", "^"][usize::from(!is_right)];
            let rules = |is_right: bool, rule: &'static str| vec![rule; usize::from(!is_right)];
            let mark = of(is_segment);
            refused(
                &format!("{first}get \"/{{x}}\" ({mark}x: {ty}) {{ \"\" }}"),
                &rules(is_segment, "R-12.4-1"),
            );
            let mark = of(is_rest);
            refused(
                &format!("{first}get \"/{{x...}}\" ({mark}x: {ty}) {{ \"\" }}"),
                &rules(is_rest, "R-12.2-2"),
            );
            let is_given = !std::ptr::eq(first, &other);
            let mark = of(is_given);
            for null in ["", "?"] {
                refused(
                    &format!("{first}post \"/a\" ({mark}x: {ty}{null}, y: Wish) {{ \"\" }}"),
                    &rules(is_given, "R-12.4-10"),
                );
            }
        }
        // It is always there.
        refused(
            &format!("{text}get \"/{{x}}\" (^x: {ty}?) {{ \"\" }}"),
            &["R-12.4-1"],
        );
    }
}

/// What is filled in is what the header says as it is written.
#[test]
fn an_origin_is_that_of_the_header_as_it_is_written() {
    let types = [
        "str",
        "Count(..5)?",
        "Code(..4)",
        "json",
        "json?",
        "Bytes",
        "Flow",
        "Pass",
        "Wish",
        "MaybeWish",
        "Shelf",
        "Shelf?",
        "Book",
        "Lost",
        "Error",
        "Upload",
        "Size",
        "Shape",
        "Sheets",
        "Kept",
        "Kept?",
        "[Kept](..3)",
        "Socket<str, str>",
        "LinkToken",
        "Below",
        "Below?",
        "[Code(..4)](..5)",
        "map<Code, Below>(..9)",
    ];
    let params: Vec<String> = types
        .iter()
        .enumerate()
        .flat_map(|(n, ty)| ["a", "b"].map(|name| format!("{name}{n}: {ty}")))
        .collect();
    let path: String = (0..types.len()).map(|n| format!("/{{a{n}}}")).collect();
    // The first segment with a name counts, though the second is refused.
    let path = format!("{path}/{{b10.room}}/{{b10}}/{{b11}}/{{b11.room}}");
    let mut seen = Vec::new();
    for verb in ["get", "post", "ws"] {
        let made = make(&format!(
            "type Kept {{ a: int\nrequire a > 0 else \"\"\n}}\ntype Below {{ a: Below?, b: Code }}\n\
             {verb} \"{path}/{{b0...}}\" ({}) {{ \"\" }}",
            params.join(", ")
        ));
        assert_eq!(made.earlier, [""; 0]);
        let DefKind::Route(route) = &made.program.def(made.route().def).kind else {
            panic!("it is a route");
        };
        assert_eq!(route.params.len(), params.len());
        for (n, param) in route.params.iter().enumerate() {
            let written = origin::of_param(&made.program, route, n);
            assert_eq!(param.origin, Some(written), "{verb}: {}", params[n]);
            let kind = std::mem::discriminant(&written);
            if !seen.contains(&kind) {
                seen.push(kind);
            }
        }
    }
    assert_eq!(seen.len(), 11, "there is one from each place");
    // Those of a function that the route only names have one as well.
    let made = accepted("fn found(x: str, y: str, w: Wish) -> str { x }\npost \"/a/{x}\" => found");
    let DefKind::Route(route) = &made.program.def(made.route().def).kind else {
        panic!("it is a route");
    };
    let origins: Vec<_> = route.params.iter().map(|param| param.origin).collect();
    let written = (0..3).map(|n| Some(origin::of_param(&made.program, route, n)));
    assert_eq!(origins, written.collect::<Vec<_>>());
    assert!(matches!(
        origins[..],
        [
            Some(Origin::Path),
            Some(Origin::QueryKey),
            Some(Origin::RecordBody)
        ]
    ));
}

/// The second row, by rule 2.
#[test]
fn a_row_of_the_path_is_found_by_its_key_or_a_unique_column() {
    all_accepted(&[
        "get \"/{shelf}\" (shelf: Shelf) { \"\" }",
        "get \"/{shelf.room}\" (shelf: Shelf) { \"\" }",
        "get \"/{book}/{shelf}\" (shelf: Shelf, book: Book) { \"\" }",
    ]);
    all_refused(
        "R-12.4-2",
        &[
            "get \"/{shelf.^floor}\" (shelf: Shelf) { \"\" }",
            "get \"/{shelf.^wing}\" (shelf: Shelf) { \"\" }",
            "get \"/{shelf.^id}\" (shelf: Shelf) { \"\" }",
            "get \"/{shelf.^books}\" (shelf: Shelf) { \"\" }",
            "get \"/{shelf.^nothing}\" (shelf: Shelf) { \"\" }",
            "get \"/{book.^isbn}\" (book: Book) { \"\" }",
            "get \"/{book.^title}\" (book: Book) { \"\" }",
            "get \"/{x.^room}\" (x: str) { x }",
            "get \"/{x.^room}\" (x: id<Shelf>) { \"\" }",
        ],
    );
    // A type that is refused is refused once.
    refused("get \"/{x.room}\" (^x: Wish) { \"\" }", &["R-12.4-1"]);
    refused(
        "get \"/{x.^floor}\" (^x: Shelf?) { \"\" }",
        &["R-12.4-2", "R-12.4-1"],
    );
    // Each table has columns of its own, whatever their names are.
    let rack = "table Rack { room: str, floor: int unique }\n";
    refused(
        &format!(
            "{rack}get \"/a/{{shelf.room}}/{{rack.^room}}\" (shelf: Shelf, rack: Rack) {{ \"\" }}\n\
             get \"/b/{{rack.floor}}/{{shelf.^floor}}\" (shelf: Shelf, rack: Rack) {{ \"\" }}"
        ),
        &["R-12.4-2"; 2],
    );
    // One that is the key and `unique` as well can be written out.
    accepted("table Rack { code: str key unique }\nget \"/{rack.code}\" (rack: Rack) { \"\" }");
    // The second column with one name is a mistake of its own, and is none.
    beside(
        "table Rack { room: str unique, room: str }\nget \"/{rack.room}\" (rack: Rack) { \"\" }",
        &["R-5.4-5"],
        &[],
    );
    beside(
        "table Rack { room: str, room: str unique }\nget \"/{rack.^room}\" (rack: Rack) { \"\" }",
        &["R-5.4-5"],
        &["R-12.4-2"],
    );
}

/// Rule 3.
#[test]
fn a_scope_narrows_a_row_by_what_is_there_before_it() {
    all_accepted(&[
        "get \"/{shelf}/{book}\" (shelf: Shelf, book: Book in on(shelf)) { \"\" }",
        "get \"/{book}\" (shelf: Shelf, book: Book in on(shelf)) { \"\" }",
        "get \"/{code}/{book}\" (code: str, book: Book in by(code)) { \"\" }",
        "get \"/{book}/{code...}\" (code: str, book: Book in by(code)) { \"\" }",
        "get \"/a\" (book: Book in all()) { \"\" }",
        "get \"/a\" (book: Book? in all()) { \"\" }",
        "get \"/{book}\" (wish: Wish, book: Book in all()) { \"\" }",
    ]);
    all_refused(
        "R-12.4-3",
        &[
            "get \"/{x}\" (^x: str in all()) { x }",
            "get \"/{x...}\" (^x: str in all()) { x }",
            "get \"/\" (^x: str in all()) { x }",
            "get \"/\" (^x: Wish in all()) { \"\" }",
            "get \"/\" (^x: id<Book> in all()) { \"\" }",
            "get \"/\" (^x: [Book] in all()) { \"\" }",
            "get \"/\" (^x: LinkToken in all()) { \"\" }",
            "get \"/\" (^book: Book in all() = null) { \"\" }",
            "get \"/\" (^book: Book? in all() = null) { \"\" }",
            // The query string, a body and a token are read later.
            "get \"/{book}\" (code: str, book: Book in ^by(code)) { \"\" }",
            "get \"/{book}\" (wish: Wish, book: Book in ^like(wish)) { \"\" }",
            "post \"/{book}\" (data: json, book: Book in ^told(data)) { \"\" }",
            "get \"/{book}\" (token: LinkToken, book: Book in ^with(token)) { \"\" }",
            // Whichever of those that it reads is the one.
            "get \"/{one}/{book}\" (one: str, other: str, book: Book in ^both(one, other)) { \"\" }",
            "get \"/{one}/{book}\" (one: str, other: str, book: Book in ^both(other, one)) { \"\" }",
        ],
    );
    // The type is wrong already, and its query is not looked at.
    refused("get \"/{x}\" (^x: Shelf? in all()) { \"\" }", &["R-12.4-1"]);
}

/// The third row.
#[test]
fn a_ws_has_one_connection_and_nothing_else_has_one() {
    accepted("ws \"/a\" (c: Socket<str, str>) { }");
    accepted("ws \"/{x}\" (x: str, c: Socket<Wish, Shape>, day: date?) { }");
    all_refused(
        "R-12.4-T1-3",
        &[
            "ws ^\"/a\" { }",
            "ws ^\"/a\" (x: str) { }",
            "ws \"/a\" (c: Socket<str, str>, ^d: Socket<str, str>) { }",
            "ws \"/a\" (^c: Socket<str, str>?) { }",
            "get \"/a\" (^c: Socket<str, str>) { \"\" }",
            "post \"/a\" (^c: Socket<str, str>) { \"\" }",
        ],
    );
    // One in the path is there, though it cannot be.
    refused("ws \"/{c}\" (^c: Socket<str, str>) { }", &["R-12.4-1"]);
}

/// The fourth row.
#[test]
fn a_link_token_stands_alone() {
    all_accepted(&[
        "get \"/a\" (token: LinkToken) { \"\" }",
        "post \"/a\" (token: LinkToken) { \"\" }",
        "get \"/a\" (a: LinkToken, b: LinkToken) { \"\" }",
        "ws \"/a\" (token: LinkToken, c: Socket<str, str>) { }",
    ]);
    all_refused(
        "R-12.4-10",
        &[
            "get \"/a\" (^token: LinkToken?) { \"\" }",
            "get \"/a\" (^tokens: [LinkToken]) { \"\" }",
            "post \"/a\" (^input: { token: LinkToken }) { \"\" }",
        ],
    );
}

/// The fifth row.
#[test]
fn a_request_gives_one_record() {
    for verb in ["get", "post", "put", "patch", "delete"] {
        accepted(&format!("{verb} \"/a\" (wish: Wish) {{ \"\" }}"));
        accepted(&format!("{verb} \"/a\" (wish: Wish?) {{ \"\" }}"));
        for ty in ["Trip", "Wish?", "MaybeWish", "{ a: int }"] {
            refused(
                &format!("{verb} \"/a\" (wish: Wish, ^more: {ty}) {{ \"\" }}"),
                &["R-12.4-T1-5"],
            );
        }
    }
    accepted("ws \"/a\" (wish: Wish, c: Socket<str, str>) { }");
    refused(
        "ws \"/a\" (wish: Wish, c: Socket<str, str>, ^trip: Trip) { }",
        &["R-12.4-T1-5"],
    );
    refused(
        "post \"/a\" (wish: Wish?, ^trip: Trip, ^more: Trip) { \"\" }",
        &["R-12.4-T1-5"; 2],
    );
    // One that is a record by an alias which reaches itself.
    let ring = "type Ring = { next: Ring? }\n";
    refused(
        &format!("{ring}post \"/a\" (ring: Ring, ^wish: Wish) {{ \"\" }}"),
        &["R-12.4-T1-5"],
    );
    refused(
        &format!("{ring}post \"/a\" (ring: Ring, ^data: json) {{ \"\" }}"),
        &["R-12.4-T1-7"],
    );
    let made = accepted(&format!(
        "{ring}post \"/a\" (ring: Ring) with {{ invalid: page }} {{ \"\" }}"
    ));
    assert_eq!(made.asks("page"), Some("(Form<Ring>) -> html"));
    // An error has fields and is no record.
    refused(
        "post \"/a\" (^lost: Lost, wish: Wish, ^any: Error) { \"\" }",
        &["R-12.4-10"; 2],
    );
}

/// The sixth row, and rule 8.
#[test]
fn a_raw_body_is_the_only_one_and_in_no_transaction() {
    all_accepted(&[
        "post \"/a\" (data: stream<bytes>) with { transaction: false } { \"\" }",
        "put \"/a\" (x: str, data: Bytes) with { transaction: false } { \"\" }",
        "put \"/a\" (data: stream<Blob>) with { transaction: false } { \"\" }",
        "get \"/a\" (data: stream<bytes>) with { safe: false, transaction: false } { \"\" }",
        "group with { transaction: false } { post \"/a\" (data: stream<bytes>) { \"\" } }",
    ]);
    all_refused(
        "R-12.4-T1-6",
        &[
            "get \"/a\" (^data: stream<bytes>) { \"\" }",
            "get \"/a\" (^data: Bytes) with { safe: true } { \"\" }",
            "ws \"/a\" (c: Socket<str, str>, ^data: stream<bytes>) { }",
            "group with { transaction: false } { get \"/a\" (^data: stream<bytes>) { \"\" } }",
        ],
    );
    all_refused(
        "R-12.4-8",
        &[
            "post \"/a\" (^data: stream<bytes>) { \"\" }",
            "post \"/a\" (^data: stream<bytes>) with { transaction: true } { \"\" }",
            "group with { transaction: false } { \
             post \"/a\" (^data: stream<bytes>) with { transaction: true } { \"\" } }",
            "post \"/a\" (^data: stream<bytes>, wish: Wish) with { transaction: false } { \"\" }",
            "post \"/a\" (wish: Wish?, ^data: stream<bytes>) with { transaction: false } { \"\" }",
            "post \"/a\" (^data: stream<bytes>, more: json) with { transaction: false } { \"\" }",
            "post \"/a\" (a: stream<bytes>, ^b: stream<bytes>) with { transaction: false } { \"\" }",
        ],
    );
    // What is refused is not in force.
    refused(
        "post \"/a\" (^data: stream<bytes>) with { transaction: ^closed } { \"\" }",
        &["R-12.4-8", "R-12.8-T1-3"],
    );
    refused(
        "group with { transaction: false } { \
         post \"/a\" (^data: stream<bytes>) with { transaction: ^closed } { \"\" } }",
        &["R-12.4-8", "R-12.8-T1-3"],
    );
    all_refused(
        "R-12.4-10",
        &[
            "post \"/a\" (^data: stream<str>) with { transaction: false } { \"\" }",
            "post \"/a\" (^data: stream<bytes>?) with { transaction: false } { \"\" }",
            "post \"/a\" (^data: [stream<bytes>]) with { transaction: false } { \"\" }",
        ],
    );
}

/// The seventh row.
#[test]
fn a_json_body_is_the_only_one() {
    all_accepted(&[
        "post \"/a\" (data: json) { \"\" }",
        "delete \"/a\" (data: json, x: str) { \"\" }",
        "get \"/a\" (data: json) with { safe: false } { \"\" }",
        "post \"/a\" (wish: { data: json }) { \"\" }",
    ]);
    all_refused(
        "R-12.4-T1-7",
        &[
            "get \"/a\" (^data: json) { \"\" }",
            "ws \"/a\" (^data: json, c: Socket<str, str>) { }",
            "post \"/a\" (data: json, ^more: json) { \"\" }",
            "post \"/a\" (wish: Wish, ^data: json) { \"\" }",
            "post \"/a\" (^data: json, wish: Wish) { \"\" }",
        ],
    );
}

/// The last row, with rules 7 and 10.
#[test]
fn anything_else_is_a_key_of_the_query_string() {
    for ty in [
        "str",
        "str?",
        "bool",
        "int",
        "decimal",
        "float",
        "bytes",
        "time",
        "date",
        "duration",
        "secret",
        "id<Shelf>",
        "id<Shelf>?",
        "Shelf",
        "Shelf?",
        "Size",
        "Shape",
        "Code",
        "Maybe",
        "Path",
        "Url",
        "[str]",
        "[[int]]",
        "[Wish]",
        "[Shape]",
        "map<str, int>",
        "map<str, Wish>",
        "[Path]?",
        "[Page<str>]",
        "Weekday",
    ] {
        accepted(&format!("get \"/a\" (x: {ty}) {{ \"\" }}"));
        accepted(&format!("post \"/a\" (x: {ty}) {{ \"\" }}"));
    }
    for ty in [
        "() -> str",
        "(int) -> int",
        "query<Shelf>",
        "stream<str>",
        "stream<Shelf>",
        "html",
        "Lost",
        "Error",
        "Fault",
        "[Shelf]",
        "[Shelf?]",
        "[Shelf](1..3)",
        "map<str, Shelf>",
        "Upload",
        "[Upload]",
        "Request",
        "Response",
        "Rate",
        "Cors",
        "CachePolicy",
        "Password",
        "Form<Wish>",
        "Sql",
        "Regex",
        "Raw",
        "[() -> str]?",
        "map<str, html>",
        "[stream<bytes>]",
        "[LinkToken]",
        "NotFound",
        "Database",
    ] {
        refused(&format!("get \"/a\" (^x: {ty}) {{ \"\" }}"), &["R-12.4-10"]);
        refused(
            &format!("post \"/a\" (^x: {ty}) {{ \"\" }}"),
            &["R-12.4-10"],
        );
    }
}

#[test]
fn a_record_holds_only_what_a_request_can_give() {
    for ty in [
        "str?",
        "json",
        "secret",
        "bytes",
        "id<Shelf>",
        "Path",
        "Url",
        "[Wish]",
        "map<str, [Shape]>",
        "Trip",
        "{ a: { b: int } }",
    ] {
        accepted(&format!("get \"/a\" (x: {{ a: {ty} }}) {{ \"\" }}"));
        accepted(&format!("post \"/a\" (x: {{ a: {ty} }}) {{ \"\" }}"));
    }
    for ty in [
        "() -> str",
        "Shelf",
        "Shelf?",
        "[Shelf]",
        "query<Shelf>",
        "stream<bytes>",
        "html",
        "Lost",
        "Socket<str, str>",
        "LinkToken",
        "Password",
        "Request",
        "map<str, { b: [Shelf] }>",
    ] {
        refused(
            &format!("get \"/a\" (^x: {{ a: {ty} }}) {{ \"\" }}"),
            &["R-12.4-10"],
        );
        refused(
            &format!("post \"/a\" (^x: {{ a: {ty} }}) {{ \"\" }}"),
            &["R-12.4-10"],
        );
    }
    // The payload of a case is looked at, too.
    refused(
        "enum Bad { none, some(shelf: Shelf) }\nget \"/a\" (^x: Bad) { \"\" }",
        &["R-12.4-10"],
    );
    refused(
        "enum Bad { none, some(count: int, shelf: Shelf) }\nget \"/a\" (^x: Bad) { \"\" }",
        &["R-12.4-10"],
    );
    // A file comes in a body, at any depth of its record.
    for ty in ["Upload", "Upload?", "[Upload]", "{ b: [{ c: Upload }] }"] {
        accepted(&format!("post \"/a\" (x: {{ a: {ty} }}) {{ \"\" }}"));
        refused(
            &format!("get \"/a\" (^x: {{ a: {ty} }}) {{ \"\" }}"),
            &["R-12.4-10"],
        );
        refused(
            &format!("ws \"/a\" (c: Socket<str, str>, ^x: {{ a: {ty} }}) {{ }}"),
            &["R-12.4-10"],
        );
    }
    for verb in ["post", "put", "patch", "delete"] {
        accepted(&format!("{verb} \"/a\" (x: {{ a: Upload }}) {{ \"\" }}"));
    }
    let text = "post \"/a\" (x: { a: Upload }) { \"\" }\nget \"/a\" (^x: { a: Upload }) { \"\" }\n\
                post \"/b\" (x: { a: Upload }) { \"\" }";
    refused(text, &["R-12.4-10"]);
}

/// What is known of a type from an earlier route holds for all that have it.
#[test]
fn a_type_is_refused_for_what_an_earlier_route_has_shown() {
    let types = "type Outer { a: Middle }\ntype Middle { a: Inner }\ntype Inner { a: html }\n";
    refused(
        &format!(
            "{types}post \"/a\" (^x: Inner) {{ \"\" }}\npost \"/b\" (^x: Outer) {{ \"\" }}\n\
             post \"/c\" (^x: Middle) {{ \"\" }}"
        ),
        &["R-12.4-10"; 3],
    );
}

#[test]
fn a_record_can_contain_itself() {
    let types = "type Tree { name: str, below: [Tree] }\n\
                 type Left { right: Right? }\ntype Right { left: Left?, shelf: Shelf? }\n\
                 enum Term { leaf(n: int), node(a: [Term]) }\n";
    accepted(&format!(
        "{types}post \"/a\" (x: Tree) {{ \"\" }}\nget \"/a\" (x: Term) {{ \"\" }}"
    ));
    // Whichever of the two comes first, both are refused.
    for (one, two) in [("Left", "Right"), ("Right", "Left")] {
        refused(
            &format!(
                "{types}post \"/a\" (^x: {one}) {{ \"\" }}\npost \"/b\" (^x: {two}) {{ \"\" }}\n\
                 post \"/c\" (^x: {one}) {{ \"\" }}\npost \"/d\" (x: Tree) {{ \"\" }}"
            ),
            &["R-12.4-10"; 3],
        );
    }
}

// ── The table of §12.8 ─────────────────────────────────────────────────────

/// What each option asks of its value, wherever it is written.
#[test]
fn an_option_asks_for_its_type() {
    let options = [
        ("public", "bool"),
        ("safe", "bool"),
        ("transaction", "bool"),
        ("isolation", "Isolation"),
        ("timeout", "duration"),
        ("max_body", "int"),
        ("rate_limit", "Rate"),
        ("idempotent", "bool"),
        ("cors", "Cors"),
        ("cache", "CachePolicy"),
        ("error_page", "(Error) -> html"),
        ("use", "[(Request, () -> Response) -> Response]"),
        ("host", "str"),
    ];
    for (name, ty) in options {
        for text in [
            format!("get \"/a\" with {{ {name}: [1] }} {{ \"\" }}"),
            format!("post \"/a\" with {{ {name}: [1] }} {{ \"\" }}"),
            format!("ws \"/a\" with {{ {name}: [1] }} {{ }}"),
            format!("group with {{ {name}: [1] }} {{ get \"/a\" {{ \"\" }} }}"),
        ] {
            assert_eq!(make(&text).asks("[1]"), Some(ty), "{text}");
        }
    }
    assert_eq!(
        make("get \"/a\" with { hosts: [1] } { \"\" }").asks("[1]"),
        None
    );
    assert_eq!(make("group with { invalid: [1] } { }").asks("[1]"), None);
}

#[test]
fn a_refused_record_is_shown_with_a_form() {
    let asked = |params: &str| {
        let made = make(&format!(
            "post \"/{{n}}\" ({params}) with {{ invalid: [1] }} {{ \"\" }}"
        ));
        made.asks("[1]").map(str::to_owned)
    };
    let is = |params: &str, ty: &str| assert_eq!(asked(params).as_deref(), Some(ty), "{params}");
    is("n: int, wish: Wish", "(int, Form<Wish>) -> html");
    is(
        "wish: Wish?, n: int, x: str?",
        "(Form<Wish>, int, str?) -> html",
    );
    is("wish: MaybeWish, n: int", "(Form<Wish>, int) -> html");
    is(
        "n: int, x: { a: int }, shelf: Shelf",
        "(int, Form<{ a: int }>, Shelf) -> html",
    );
    is(
        "n: int, wish: Wish, lost: Lost",
        "(int, Form<Wish>, Lost) -> html",
    );
    // The record that a path names is none.
    is("n: Trip, wish: Wish", "(Trip, Form<Wish>) -> html");
    for params in [
        "n: int",
        "n: int, wish: Wish, trip: Trip",
        "n: Wish",
        "n: int, lost: Lost",
    ] {
        assert_eq!(asked(params), None, "{params}");
    }
}

#[test]
fn a_scope_asks_for_a_query_of_its_row() {
    let asked = |params: &str| {
        let made = make(&format!("get \"/{{book}}\" ({params}) {{ \"\" }}"));
        made.asks("[1]").map(str::to_owned)
    };
    assert_eq!(asked("book: Book in [1]").as_deref(), Some("query<Book>"));
    assert_eq!(
        asked("x: Shelf? in [1], book: Book").as_deref(),
        Some("query<Shelf>")
    );
    assert_eq!(asked("book: str in [1]"), None);
    assert_eq!(asked("book: [Book] in [1]"), None);
    // A default and a guard are asked elsewhere.
    let made = make("group { require closed\n get \"/{x}\" (x: str = \"b\") { x } }");
    assert_eq!(made.asks("\"b\""), None);
    assert_eq!(made.asks("require closed"), None);
}

/// These say nothing that depends on the verb.
#[test]
fn eight_options_stand_at_every_route_and_group() {
    let all = "public: true, timeout: 5s, max_body: 7, rate_limit: [], cors: [], \
               error_page: page, use: [], host: \"a.example\"";
    accepted(&format!(
        "group with {{ {all} }} {{ get \"/a\" {{ \"\" }} }}"
    ));
    for verb in ["get", "post", "put", "patch", "delete"] {
        accepted(&format!("{verb} \"/a\" with {{ {all} }} {{ \"\" }}"));
    }
    accepted(&format!(
        "ws \"/a\" (c: Socket<str, str>) with {{ {all} }} {{ }}"
    ));
}

#[test]
fn public_is_a_word() {
    all_accepted(&[
        "get \"/a\" with { public: true } { \"\" }",
        "group with { public: false } { get \"/a\" { \"\" } }",
        "get \"/a\" with { public: (true) } { \"\" }",
    ]);
    all_refused(
        "R-12.8-T1-1",
        &[
            "get \"/a\" with { public: ^closed } { \"\" }",
            "get \"/a\" with { public: ^!closed } { \"\" }",
            "get \"/a\" with { public: ^!true } { \"\" }",
            // By what the type is, and not by what it is called.
            "type Flag = bool\nlet shown: Flag = true\nget \"/a\" with { public: ^shown } { \"\" }",
            "group with { public: ^closed } { get \"/a\" { \"\" }\n get \"/b\" { \"\" } }",
        ],
    );
}

#[test]
fn safe_is_for_a_get() {
    accepted("get \"/a\" with { safe: false } { \"\" }");
    accepted("get \"/a\" with { safe: true } { \"\" }");
    all_refused(
        "R-12.8-T1-2",
        &[
            "post \"/a\" with { ^safe: true } { \"\" }",
            "delete \"/a\" with { ^safe: false } { \"\" }",
            "ws \"/a\" (c: Socket<str, str>) with { ^safe: true } { }",
            "group with { ^safe: false } { get \"/a\" { \"\" } }",
            "get \"/a\" with { safe: ^closed } { \"\" }",
            // It is out of place, and nobody asks what it says.
            "post \"/a\" with { ^safe: closed } { \"\" }",
        ],
    );
}

/// For all that comes later the route is safe, and has nothing that a safe one
/// cannot have.
#[track_caller]
fn counts_as_safe(route: &Route) {
    assert!(route.is_safe && !route.has_transaction && !route.is_idempotent);
    let has = |option| route.options.iter().any(|one| one.option == option);
    assert!(!has(RouteOption::Transaction));
    assert!(!has(RouteOption::Isolation) && !has(RouteOption::Idempotent));
}

/// A `safe` that is no word is one mistake. Nobody knows then whether the route
/// is safe, and nothing is said that depends on it.
#[test]
fn a_safe_that_is_no_word_is_one_mistake() {
    for value in ["closed", "!closed", "!true"] {
        for (params, options) in [
            ("", "transaction: false"),
            ("", "idempotent: true"),
            ("", "isolation: []"),
            ("(data: json) ", "timeout: 5s"),
            ("(data: stream<bytes>) ", "timeout: 5s"),
            ("(data: json) ", "transaction: false"),
            (
                "(data: stream<bytes>) ",
                "transaction: false, idempotent: true, isolation: []",
            ),
            ("(data: stream<bytes>, wish: Wish) ", "timeout: 5s"),
        ] {
            let text =
                format!("get \"/a\" {params}with {{ safe: ^{value}, {options} }} {{ \"\" }}");
            let made = refused(&text, &["R-12.8-T1-2"]);
            counts_as_safe(made.route());
        }
    }
    // The same holds where others have reported the value.
    let options = "safe: [1], transaction: false, idempotent: true, isolation: []";
    let made = refused(&format!("get \"/a\" with {{ {options} }} {{ \"\" }}"), &[]);
    counts_as_safe(made.route());
    // What is wrong either way is said.
    refused(
        "get \"/a\" (data: json, ^more: json) with { safe: ^closed } { \"\" }",
        &["R-12.4-T1-7", "R-12.8-T1-2"],
    );
    refused(
        "get \"/a\" (^data: json, wish: Wish) with { safe: ^closed } { \"\" }",
        &["R-12.4-T1-7", "R-12.8-T1-2"],
    );
    refused(
        "get \"/a\" (data: json, ^more: json) with { safe: [1] } { \"\" }",
        &["R-12.4-T1-7"],
    );
    // An option whose place is open has a value all the same.
    for (option, rule) in [
        ("transaction", "R-12.8-T1-3"),
        ("idempotent", "R-12.8-T1-8"),
    ] {
        let text = format!("get \"/a\" with {{ safe: ^closed, {option}: ^closed }} {{ \"\" }}");
        counts_as_safe(refused(&text, &["R-12.8-T1-2", rule]).route());
    }
    // On any other verb it is out of place, and its value is not asked for.
    refused(
        "post \"/a\" (data: stream<bytes>) with { ^safe: closed, transaction: false } { \"\" }",
        &["R-12.8-T1-2"],
    );
}

#[test]
fn transaction_and_isolation_are_for_what_can_write() {
    for (option, value, rule) in [
        ("transaction", "true", "R-12.8-T1-3"),
        ("transaction", "false", "R-12.8-T1-3"),
        ("isolation", "[]", "R-12.8-T1-4"),
    ] {
        for verb in ["post", "put", "patch", "delete"] {
            accepted(&format!(
                "{verb} \"/a\" with {{ {option}: {value} }} {{ \"\" }}"
            ));
        }
        accepted(&format!(
            "get \"/a\" with {{ {option}: {value}, safe: false }} {{ \"\" }}"
        ));
        accepted(&format!(
            "group with {{ {option}: {value} }} {{ get \"/a\" {{ \"\" }}\n post \"/a\" {{ \"\" }}\n \
             ws \"/a\" (c: Socket<str, str>) {{ }} }}"
        ));
        for text in [
            format!("get \"/a\" with {{ ^{option}: {value} }} {{ \"\" }}"),
            format!("get \"/a\" with {{ safe: true, ^{option}: {value} }} {{ \"\" }}"),
            format!("ws \"/a\" (c: Socket<str, str>) with {{ ^{option}: {value} }} {{ }}"),
        ] {
            refused(&text, &[rule]);
        }
    }
    refused(
        "post \"/a\" with { transaction: ^closed } { \"\" }",
        &["R-12.8-T1-3"],
    );
    refused("group with { transaction: ^closed } { }", &["R-12.8-T1-3"]);
}

#[test]
fn idempotent_is_for_a_route_that_can_write() {
    all_accepted(&[
        "post \"/a\" with { idempotent: true } { \"\" }",
        "get \"/a\" with { idempotent: false, safe: false } { \"\" }",
    ]);
    all_refused(
        "R-12.8-T1-8",
        &[
            "get \"/a\" with { ^idempotent: true } { \"\" }",
            "ws \"/a\" (c: Socket<str, str>) with { ^idempotent: true } { }",
            "group with { ^idempotent: true } { post \"/a\" { \"\" } }",
            "post \"/a\" with { idempotent: ^closed } { \"\" }",
        ],
    );
}

#[test]
fn cache_is_for_a_get() {
    all_accepted(&[
        "get \"/a\" with { cache: [] } { \"\" }",
        "get \"/a\" with { cache: [], safe: false } { \"\" }",
        "group with { cache: [] } { get \"/a\" { \"\" }\n post \"/a\" { \"\" } }",
    ]);
    all_refused(
        "R-12.8-T1-10",
        &[
            "post \"/a\" with { ^cache: [] } { \"\" }",
            "ws \"/a\" (c: Socket<str, str>) with { ^cache: [] } { }",
        ],
    );
}

#[test]
fn invalid_is_for_a_route_with_a_record() {
    all_accepted(&[
        "post \"/a\" (wish: Wish) with { invalid: page } { \"\" }",
        "get \"/a\" (wish: Wish?) with { invalid: page } { \"\" }",
        // On a `ws` that is for a later step.
        "ws \"/a\" (wish: Wish, c: Socket<str, str>) with { invalid: page } { }",
    ]);
    all_refused(
        "R-12.8-T1-11",
        &[
            "post \"/a\" with { ^invalid: page } { \"\" }",
            "post \"/a\" (x: str, data: json) with { ^invalid: page } { \"\" }",
            "group with { ^invalid: page } { post \"/a\" (wish: Wish) { \"\" } }",
        ],
    );
    // The record is there, and something else is wrong with it.
    for record in ["Wish", "Wish?", "MaybeWish", "{ a: int }"] {
        let made = refused(
            &format!("post \"/{{wish}}\" (^wish: {record}) with {{ invalid: page }} {{ \"\" }}"),
            &["R-12.4-1"],
        );
        // It is not read as one, so there is no form to show again.
        assert_eq!(made.route().options, []);
    }
    refused(
        "post \"/{wish...}\" (^wish: Wish) with { invalid: page } { \"\" }",
        &["R-12.2-2"],
    );
    beside(
        "post \"/a\" (x: int, x: Wish) with { invalid: page } { \"\" }",
        &["R-4.4-4"],
        &[],
    );
    // An error is no record there either.
    refused(
        "post \"/{lost}\" (^lost: Lost) with { ^invalid: page } { \"\" }",
        &["R-12.4-1", "R-12.8-T1-11"],
    );
}

#[test]
fn a_host_has_a_name() {
    all_accepted(&[
        "get \"/a\" with { host: \"a.example:80\" } { \"\" }",
        "get \"/a\" with { host: main_host } { \"\" }",
        "get \"/a\" with { host: main_host + \"a\" } { \"\" }",
    ]);
    all_refused(
        "R-12.8-T1-14",
        &[
            "get \"/a\" with { host: ^\"\" } { \"\" }",
            "get \"/a\" with { host: ^\":\" } { \"\" }",
            "get \"/a\" with { host: ^\":8080\" } { \"\" }",
            "get \"/a\" with { host: ^'' } { \"\" }",
            "group with { host: ^\"\" } { get \"/a\" { \"\" } }",
        ],
    );
}

#[test]
fn an_option_has_a_known_name() {
    for text in [
        "get \"/a\" with { ^hosts: \"a\" } { \"\" }",
        "group with { ^retries: 1 } { }",
        // Whatever stands behind it.
        "post \"/a\" with { ^retries: [1] } { \"\" }",
    ] {
        let made = refused(text, &["R-12.8-P1"]);
        assert!(!made.reports[0].hints().is_empty());
    }
    refused(
        "get \"/a\" with { ^one: 1, public: true, ^two: 2 } { \"\" }",
        &["R-12.8-P1"; 2],
    );
}

// ── Groups (§12.3) ─────────────────────────────────────────────────────────

#[test]
fn the_inner_option_wins_and_uses_add_up() {
    let made = accepted(
        "group \"/a\" with { public: true, use: [], timeout: 1s, cache: [] } {\n\
         group \"/b\" with { public: false, use: [], error_page: page } {\n\
         get \"/c\" with { use: [], timeout: 2s } { \"\" } } }",
    );
    let (outer, inner) = ("app.group /a", "app.group /a.group /b");
    let route = "app.group /a.group /b.get /c";
    let is = |option, owners: &[&str]| {
        let name = made.in_force(option);
        let given: Vec<&str> = name
            .iter()
            .map(|one| one.split_once(" of ").map_or("", |two| two.1))
            .collect();
        assert_eq!(given, owners, "{option:?}");
    };
    is(RouteOption::Public, &[inner]);
    is(RouteOption::Use, &[outer, inner, route]);
    is(RouteOption::Timeout, &[route]);
    is(RouteOption::Cache, &[outer]);
    is(RouteOption::ErrorPage, &[inner]);
    is(RouteOption::Host, &[]);
    let kinds: Vec<RouteOption> = made.route().options.iter().map(|one| one.option).collect();
    assert!(kinds.is_sorted());
    assert!(!made.route().is_public);
}

/// The outer option that it would replace does not come back.
#[test]
fn a_refused_option_leaves_nothing_in_force() {
    let made = refused(
        "group with { public: true } { get \"/a\" with { public: ^closed } { \"\" } }",
        &["R-12.8-T1-1"],
    );
    assert_eq!(made.in_force(RouteOption::Public), [""; 0]);
    assert!(!made.route().is_public);
    let made = refused(
        "group with { transaction: false } { group with { transaction: ^closed } { \
         post \"/a\" { \"\" } } }",
        &["R-12.8-T1-3"],
    );
    assert_eq!(made.in_force(RouteOption::Transaction), [""; 0]);
    assert!(made.route().has_transaction);
}

#[test]
fn what_a_group_says_passes_over_routes_that_cannot_have_it() {
    let made = accepted(
        "group with { transaction: false, isolation: [], cache: [], error_page: page } {\n\
         get \"/a\" { \"\" }\npost \"/a\" { \"\" }\nws \"/a\" (c: Socket<str, str>) { }\n\
         get \"/b\" with { safe: false } { \"\" } }",
    );
    let has = |n: usize| -> Vec<RouteOption> {
        let all = made.routes.all()[n].options.iter();
        all.map(|one| one.option).collect()
    };
    use RouteOption::{Cache, ErrorPage, Isolation, Safe, Transaction};
    assert_eq!(has(0), [Cache, ErrorPage]);
    assert_eq!(has(1), [Transaction, Isolation, ErrorPage]);
    assert_eq!(has(2), []);
    assert_eq!(has(3), [Safe, Transaction, Isolation, Cache, ErrorPage]);
    let writes: Vec<bool> = made
        .routes
        .all()
        .iter()
        .map(|one| one.has_transaction)
        .collect();
    assert_eq!(writes, [false, false, true, false]);
}

#[test]
fn guards_come_from_the_outside_in_wherever_they_stand() {
    let made = accepted(
        "group \"/a\" {\nrequire closed\ngroup \"/b\" {\nget \"/c\" { \"\" }\nrequire closed\n}\n\
         require closed\nrequire closed\n}",
    );
    let guards = &made.route().guards;
    let starts: Vec<u32> = guards
        .iter()
        .map(|&site| made.program.sites()[site].span.start())
        .collect();
    let owners: Vec<&str> = guards
        .iter()
        .map(|&site| made.program.types.path(made.program.sites()[site].owner))
        .collect();
    assert_eq!(
        owners,
        [
            "app.group /a",
            "app.group /a",
            "app.group /a",
            "app.group /a.group /b"
        ]
    );
    assert!(starts[..3].is_sorted() && starts[3] < starts[1]);
}

// ── Functions behind `=>` (§12.1) ──────────────────────────────────────────

#[test]
fn a_handler_is_judged_where_it_is_named() {
    let head = "fn show(shelf: Shelf, x: str = \"a\") -> str { x }\n\
                fn save(wish: Wish, trip: Trip) -> str { \"\" }\n\
                fn find(shelf: Wish) -> str { \"\" }\n";
    accepted(&format!("{head}get \"/{{shelf.room}}\" => show"));
    let made = refused(&format!("{head}post \"/a\" => ^save"), &["R-12.4-T1-5"]);
    let related = made.reports[0].related();
    assert_eq!(related.len(), 1);
    let start = HEAD.len() + head.find("trip").expect("it is there");
    assert_eq!(related[0].span.start() as usize, start);
    refused(&format!("{head}get \"/{{shelf}}\" => ^find"), &["R-12.4-1"]);
    refused(
        &format!("{head}get \"/{{^room}}/{{shelf.^floor}}\" => show"),
        &["R-12.2-3", "R-12.4-2"],
    );
    refused(
        &format!("{head}post \"/a\" with {{ ^invalid: page }} => show"),
        &["R-12.8-T1-11"],
    );
    let made = make(&format!(
        "{head}post \"/a\" with {{ invalid: [1] }} => find"
    ));
    assert_eq!(made.asks("[1]"), Some("(Form<Wish>) -> html"));
    // Whatever is wrong with the parameter, it is shown.
    let head = "fn send(what: html) -> str { \"\" }\n";
    let made = refused(&format!("{head}get \"/a\" => ^send"), &["R-12.4-10"]);
    let related = made.reports[0].related();
    assert_eq!(related.len(), 1);
    let start = HEAD.len() + head.find("what").expect("it is there");
    let place = (related[0].span.start(), related[0].span.end());
    let end = start + "what: html".len();
    assert_eq!(place, (start as u32, end as u32));
}

/// Nothing is known of the parameters if the handler is none.
#[test]
fn an_unknown_handler_hides_the_parameters() {
    let made = make("get \"/{x}/{x}/{y.z}\" with { invalid: [1] } => nobody");
    assert_eq!(made.reports.len(), 0);
    assert_eq!(made.asks("[1]"), None);
    // All the rest of the header is judged.
    let made = make("post \"/{^x...}/a\" with { ^safe: true, ^other: 1 } => nobody");
    let rules: Vec<&str> = made.reports.iter().map(Diagnostic::rule).collect();
    assert_eq!(rules, ["R-12.2-2", "R-12.8-T1-2", "R-12.8-P1"]);
}

// ── What others have reported ──────────────────────────────────────────────

#[test]
fn nothing_is_said_because_of_a_type_that_was_reported() {
    let unknown = ["R-4.4-2"];
    for text in [
        "get \"/{x}\" (x: Nobody) { \"\" }",
        "get \"/{x}\" (x: Nobody?) { \"\" }",
        "get \"/{x...}\" (x: Nobody) { \"\" }",
        "get \"/{x.room}\" (x: Nobody) { \"\" }",
        "get \"/a\" (x: Nobody) { \"\" }",
        "get \"/a\" (x: [Nobody]) { \"\" }",
        "get \"/a\" (x: { a: Nobody }) { \"\" }",
        "get \"/a\" (x: stream<Nobody>) { \"\" }",
        "get \"/a\" (x: Nobody in all()) { \"\" }",
        "get \"/a\" (x: Nobody, book: Book in by(x)) { \"\" }",
        "fn lost(code: str) -> Nobody { code }\n\
         get \"/a\" (code: str, book: Book in lost(code)) { \"\" }",
        // It may have been the connection, or the record.
        "ws \"/a\" (c: Nobody) { }",
        "post \"/a\" (x: Nobody) with { invalid: page } { \"\" }",
        "type Alias = Nobody\nget \"/{x}\" (x: Alias) { \"\" }",
        "type Alias = Nobody?\nws \"/{x}\" (x: Alias) { \"\" }",
    ] {
        let made = beside(text, &unknown, &[]);
        assert_eq!(made.routes.all().len(), 1, "{text}");
    }
    // The other parameters are judged.
    beside(
        "get \"/{x}\" (x: Nobody, ^y: html) { \"\" }",
        &unknown,
        &["R-12.4-10"],
    );
}

#[test]
fn nothing_is_said_because_of_a_value_that_was_reported() {
    for text in [
        "get \"/a\" with { public: 1 } { \"\" }",
        "get \"/a\" with { public: [1] } { \"\" }",
        "get \"/a\" with { public: \"true\" } { \"\" }",
        "post \"/a\" with { idempotent: [1] } { \"\" }",
        "get \"/a\" with { host: 1 } { \"\" }",
        "get \"/a\" with { host: [1] } { \"\" }",
        // Whether it is safe, or has a transaction, was to be read there.
        "get \"/a\" with { safe: [1], transaction: false } { \"\" }",
        "get \"/a\" (data: json) with { safe: [1], idempotent: true } { \"\" }",
        "get \"/a\" (data: stream<bytes>) with { safe: [1] } { \"\" }",
        "post \"/a\" (data: stream<bytes>) with { transaction: [1] } { \"\" }",
        // A scope that is no query.
        "get \"/a\" (code: str, book: Book in [1]) { \"\" }",
    ] {
        accepted(text);
    }
    // Whoever reads the options has to know them.
    let made = accepted("get \"/a\" with { public: [1], timeout: 5s } { \"\" }");
    assert_eq!(made.in_force(RouteOption::Public).len(), 1);
    assert!(!made.route().is_public);
    // Neither can stand here, whatever it was to say.
    refused("post \"/a\" with { ^safe: [1] } { \"\" }", &["R-12.8-T1-2"]);
    refused("get \"/a\" (^x: str in [1]) { x }", &["R-12.4-3"]);
}

#[test]
fn a_type_without_end_is_left_alone() {
    let nest =
        "type Nest<T> { below: Nest<[T]>?, own: T }\nenum Deep<T> { end, more(a: Deep<[T]>) }\n";
    for text in [
        "post \"/a\" (x: Nest<int>) { \"\" }",
        "get \"/a\" (x: [Nest<int>]) { \"\" }",
        "get \"/a\" (x: Deep<int>) { \"\" }",
        "post \"/a\" (x: { a: Nest<Shelf>, b: Deep<str>? }) { \"\" }",
        "post \"/a\" (x: Nest<int>) with { invalid: page } { \"\" }",
    ] {
        let made = make(&format!("{nest}{text}"));
        assert!(!made.earlier.is_empty(), "it has its report");
        assert_eq!(made.reports.len(), 0, "{text}: {:?}", made.reports);
    }
    let made = make(&format!(
        "{nest}post \"/a\" (x: {{ a: Nest<int>, b: Shelf }}) {{ \"\" }}"
    ));
    let rules: Vec<&str> = made.reports.iter().map(Diagnostic::rule).collect();
    assert_eq!(rules, ["R-12.4-10"]);
}

#[test]
fn what_others_judge_is_passed_over() {
    // No guard and not `public`; a cache on a `get` that writes; a header of a
    // `ws` that has a page for errors, and layers.
    all_accepted(&[
        "get \"/a\" { \"\" }",
        "get \"/a\" with { safe: false, cache: [] } { \"\" }",
        "ws \"/a\" (c: Socket<str, str>) with { use: [], error_page: page } { }",
        "group with { use: [] } { ws \"/a\" (c: Socket<str, str>) { } }",
        "get \"/a/../b\" { \"\" }\nget \"/a/%41\" { \"\" }",
    ]);
    // Whether a `ws` can have a handler is said elsewhere, and so nothing is
    // said of the connection.
    let made = make("fn talk(x: str) { }\nws \"/{x}\" => talk");
    assert_eq!(made.reports.len(), 0);
    // Neither is what is wrong with a function behind `=>`, or beside it.
    for text in [
        "fn any<T>(x: T) -> str { \"\" }\nget \"/{x}/{x}/{y}\" => any",
        "fn show(x: str) -> str { x }\nget \"/{x}\" (y: html) => show",
        "get \"/{x}\" => closed",
    ] {
        let made = make(text);
        assert_eq!(made.reports.len(), 0, "{text}: {:?}", made.reports);
        assert_eq!(made.routes.all().len(), 1);
    }
    // Nor the shape of a path, and what a spread among options would add.
    for text in [
        "get \"/a//b\" { \"\" }",
        "get \"/a/\" { \"\" }",
        "get \"a\" { \"\" }",
        "get \"/a\" with { ...closed, public: true } { \"\" }",
    ] {
        let made = make(text);
        assert_eq!(made.reports.len(), 0, "{text}: {:?}", made.reports);
    }
    // An option twice, and a parameter twice: the first counts.
    let made = make("get \"/a\" with { public: true, public: closed } { \"\" }");
    assert_eq!(made.reports.len(), 0);
    assert!(made.route().is_public);
    let made = make("post \"/a\" (x: Wish, x: Trip, x: html) { \"\" }");
    assert_eq!(made.reports.len(), 0, "{:?}", made.reports);
    let made = make("get \"/{x}\" (x: str, x: int) { x }");
    assert_eq!(made.reports.len(), 0, "{:?}", made.reports);
    assert_eq!(made.route().path, [Segment::Param(Some(0))]);
}

/// Definitions are in the order of their files, and so are the reports, wherever
/// in its file each of them stands.
#[test]
fn reports_come_in_the_order_of_the_definitions() {
    let far = format!("{}get \"/{{x}}\" {{ \"\" }}\n", "\n".repeat(500));
    let near = "get \"/a/{y}\" { \"\" }\nget \"/a/b/{z}\" with { hosts: 1 } { \"\" }\n";
    let draft = support::draft_files(&[("a.ryo", &far), ("b.ryo", near)]);
    let program = draft.finish(draft.builder.clone());
    let (_, reports) = check(&program.expect("the program is whole"));
    let said: Vec<&str> = reports.iter().map(|one| one.message()).collect();
    assert_eq!(
        said,
        [
            "the path names `x`, and the route has no such parameter",
            "the path names `y`, and the route has no such parameter",
            "the path names `z`, and the route has no such parameter",
            "a route has no option `hosts`",
        ]
    );
}

// ── Where a path leads (§13.5) ─────────────────────────────────────────────

/// Follows a path: `*` stands for a hole.
fn led(made: &Made, path: &str) -> Option<(usize, Vec<Option<u32>>)> {
    let parts = path.split('/').skip(1);
    let pieces: Vec<Piece<'_>> = match path {
        "/" => Vec::new(),
        _ => parts
            .map(|part| {
                if part == "*" {
                    Piece::Hole
                } else {
                    Piece::Literal(part)
                }
            })
            .collect(),
    };
    let led = made.routes.led(&pieces)?;
    let place = made
        .routes
        .all()
        .iter()
        .position(|one| one.def == led.route);
    Some((place.expect("it is one of them"), led.holes))
}

#[test]
fn a_path_leads_to_the_most_specific_route() {
    let made = make(
        "get \"/\" { \"\" }\n\
         get \"/a\" { \"\" }\n\
         get \"/{x}\" (x: str) { x }\n\
         get \"/a/{x}/c\" (x: str) { x }\n\
         get \"/{x}/b/{y}\" (y: str, x: str) { x }\n\
         get \"/{x}/{rest...}\" (x: str, rest: str) { x }\n\
         post \"/a\" { \"\" }\n\
         ws \"/deep/b/c/d\" (c: Socket<str, str>) { }\n",
    );
    let is = |path: &str, route: usize, holes: &[Option<u32>]| {
        assert_eq!(led(&made, path), Some((route, holes.to_vec())), "{path}");
    };
    is("/", 0, &[]);
    is("/a", 1, &[]);
    is("/b", 2, &[]);
    is("/*", 2, &[Some(0)]);
    is("/a/b/c", 3, &[]);
    is("/a/*/c", 3, &[Some(0)]);
    // The way through `a` ends, and another is taken.
    is("/a/b/d", 4, &[]);
    is("/*/b/*", 4, &[Some(1), Some(0)]);
    is("/a/b", 5, &[]);
    is("/a/x/y/z", 5, &[]);
    is("/*/*/y/*", 5, &[Some(0), Some(1), Some(1)]);
    is("/deep/b/c/d", 7, &[]);
    is("/deep/b/c", 4, &[]);
    is("/deep/b/c/*", 5, &[Some(1)]);
    for path in ["/a//c", "/a/", "//"] {
        assert_eq!(led(&made, path), None, "{path}");
    }
    let made = make("get \"/a/b\" { \"\" }");
    for path in ["/", "/a", "/a/*", "/*/b", "/a/b/c", "/a/B"] {
        assert_eq!(led(&made, path), None, "{path}");
    }
}

/// A rest takes one piece or more, and never none.
#[test]
fn a_rest_takes_something() {
    let made = make("get \"/files/{x...}\" (x: str) { x }\nget \"/{x...}\" (x: str) { x }");
    assert_eq!(led(&made, "/files/a"), Some((0, Vec::new())));
    assert_eq!(led(&made, "/files/*/a/*"), Some((0, vec![Some(0); 2])));
    assert_eq!(led(&made, "/files"), Some((1, Vec::new())));
    assert_eq!(led(&made, "/*"), Some((1, vec![Some(0)])));
    assert_eq!(led(&made, "/"), None);
}

/// A header that is wrong leads somewhere all the same, so that a link to it
/// is not wrong, too.
#[test]
fn a_wrong_header_is_led_to() {
    let made =
        make("get \"/{a}/{x...}/b\" (x: str) { x }\nget \"/c\" { \"\" }\nget \"/c\" { \"\" }");
    assert_eq!(led(&made, "/*/*/c"), Some((0, vec![None, Some(0)])));
    assert_eq!(led(&made, "/c"), Some((1, Vec::new())));
    assert_eq!(led(&made, "/c/b"), Some((0, Vec::new())));
}

/// Every code of this area has a header that brings it.
#[test]
fn each_code_is_in_use() {
    let made = make(
        "group \"/{x}\" with { safe: true, public: closed } { }\n\
         group with { idempotent: true, invalid: page } { }\n\
         get \"/{x...}/{n}/{n}/{m}\" (x: str, n: Wish) { x }\n\
         get \"/{x...}\" (x: int) { \"\" }\nget \"/{x...}\" (x: str) { x }\n\
         get \"/{shelf.floor}\" (shelf: Shelf) with { transaction: false, isolation: [] } { \"\" }\n\
         get \"/a\" (x: str in all(), y: Book in all() = null, z: Book in by(x)) { x }\n\
         get \"/b\" (c: Socket<str, str>, a: Wish, b: Wish, d: stream<bytes>, e: json) { \"\" }\n\
         post \"/c\" (d: stream<bytes>, e: html) with { other: 1, cache: [], safe: true } { \"\" }\n\
         post \"/d\" with { transaction: closed, idempotent: closed, invalid: page } { \"\" }\n\
         get \"/e\" with { safe: closed, host: \"\", idempotent: true } { \"\" }\n\
         get \"/assets/a\" { \"\" }"
            .replace("/assets/a", &format!("/assets{}", "/a".repeat(MAX_SEGMENTS)))
            .as_str(),
    );
    let used: BTreeSet<&str> = made.reports.iter().map(|one| one.code().id()).collect();
    let all: Vec<String> = (1..=31).map(|n| format!("RTE{n:04}")).collect();
    let missing: Vec<&String> = all
        .iter()
        .filter(|one| !used.contains(one.as_str()))
        .collect();
    assert!(missing.is_empty(), "{missing:?}");
    assert_eq!(used.len(), all.len());
    // Each of them refuses the program: a warning would let it run.
    let mut reports = made.reports.iter();
    assert!(reports.all(Diagnostic::is_error));
}

/// The messages: what is wrong, and what to write.
#[test]
fn messages() {
    let made = make(
        "get \"/{x}\" (x: Shelf?) { \"\" }\nget \"/{shelf.floor}\" (shelf: Shelf) { \"\" }\n\
         post \"/a\" (data: stream<bytes>, list: { a: [Shelf] }) with { hosts: 1 } { \"\" }\n\
         ws \"/a\" with { cache: [], host: \":80\" } { }\nget \"/{y}\" (y: str) { y }",
    );
    let said: Vec<&str> = made.reports.iter().map(|one| one.message()).collect();
    assert_eq!(
        said,
        [
            "no segment of a path can be read as `x: app.Shelf?`",
            "another route has this method, host and path already",
            "`floor` is no column of `app.Shelf` that is `unique` by itself",
            "`data` is the body as it arrives, and the record of this route needs it",
            "no request can give `list: { a: [app.Shelf] }` a value, for there is `app.Shelf` in its type",
            "a route has no option `hosts`",
            "this `ws` has no parameter for its connection",
            "a `ws` cannot have `cache`",
            "\":80\" names no host",
            "another route has this method, host and path already",
        ]
    );
}

/// Every kind of mistake with all that is said about it: first what is wrong,
/// then what to write.
#[test]
fn what_is_said_of_each_mistake() {
    let said = |text: &str, expected: &[(&str, &str, &str)]| {
        let made = make(text);
        let given: Vec<(&str, &str, String)> = made
            .reports
            .iter()
            .map(|one| (one.code().id(), one.message(), one.hints().join(" | ")))
            .collect();
        let given: Vec<(&str, &str, &str)> = given
            .iter()
            .map(|(code, message, hint)| (*code, *message, hint.as_str()))
            .collect();
        assert_eq!(given, expected, "{text}");
    };
    // Paths.
    said(
        "group \"/{x}\" { get \"/a\" { \"\" } }",
        &[(
            "RTE0001",
            "the path of a group cannot have the parameter `x`",
            "write it in the paths of the routes in the group, each of which declares it",
        )],
    );
    said(
        &format!("get \"{}\" {{ \"\" }}", "/a".repeat(MAX_SEGMENTS + 1)),
        &[(
            "RTE0031",
            "the full path of this route has more than 256 segments, and here is the first that is \
             too many",
            "the segments of the groups around it count too; `{rest...}` at the end of the path of \
             a route takes any number of segments",
        )],
    );
    said(
        &format!("group \"{}\" {{ }}", "/a".repeat(MAX_SEGMENTS + 1)),
        &[(
            "RTE0031",
            "the full path of this group has more than 256 segments, and here is the first that is \
             too many",
            "the segments of the groups around it count too; `{rest...}` at the end of the path of \
             a route takes any number of segments",
        )],
    );
    said(
        "get \"/{x...}/a\" (x: str) { x }",
        &[(
            "RTE0002",
            "something follows `{x...}`, which takes the whole rest",
            "put it at the end, or write `{x}` for a single segment",
        )],
    );
    said(
        "get \"/{x...}\" (x: Wish) { \"\" }",
        &[(
            "RTE0003",
            "`x` is the rest of the path, which is a text and no `app.Wish`",
            "declare it as `x: str`",
        )],
    );
    said(
        "get \"/{x}\" { \"\" }",
        &[(
            "RTE0004",
            "the path names `x`, and the route has no such parameter",
            "declare `x` with its type behind the path, or write the segment without braces",
        )],
    );
    said(
        "get \"/{x}/{x}\" (x: str) { x }",
        &[(
            "RTE0005",
            "the path names `x` twice",
            "give each segment a parameter of its own",
        )],
    );
    let same = "another route has this method, host and path already";
    said(
        "get \"/a\" { \"\" }\nget \"/a\" { \"\" }",
        &[(
            "RTE0006",
            same,
            "no request could tell them apart: change the path or remove one of them",
        )],
    );
    // These look different.
    said(
        "get \"/{book}/a\" (book: Book) { \"\" }\nget \"/{shelf.room}/a\" (shelf: Shelf) { \"\" }",
        &[(
            "RTE0006",
            same,
            "no request could tell them apart, for the names in braces do not count: \
             change the path or remove one of them",
        )],
    );
    // So do these: a rest is a name in braces, and so is what a group names.
    let same_but_names = (
        "RTE0006",
        same,
        "no request could tell them apart, for the names in braces do not count: \
         change the path or remove one of them",
    );
    said(
        "get \"/a/{x...}\" (x: str) { x }\nget \"/a/{y...}\" (y: str) { y }",
        &[same_but_names],
    );
    let of_group = |name| {
        (
            "RTE0001",
            name,
            "write it in the paths of the routes in the group, each of which declares it",
        )
    };
    said(
        "group \"/{x}\" { get \"/a\" { \"\" } }\ngroup \"/{y}\" { get \"/a\" { \"\" } }",
        &[
            of_group("the path of a group cannot have the parameter `x`"),
            of_group("the path of a group cannot have the parameter `y`"),
            same_but_names,
        ],
    );
    said(
        "get \"/assets/a\" { \"\" }",
        &[(
            "RTE0030",
            "everything below `/assets/` is a file of the program and no route",
            "let the path begin with another word",
        )],
    );
    // Parameters of a path, and rows.
    said(
        "get \"/{x}\" (x: Shelf?) { \"\" }",
        &[(
            "RTE0007",
            "no segment of a path can be read as `x: app.Shelf?`",
            "a segment is a `str`, `int`, `date`, `id<T>`, a refinement of one, an enum without \
             payloads, or a row; it is always there, so nothing with a `?` fits",
        )],
    );
    said(
        "get \"/{shelf.floor}\" (shelf: Shelf) { \"\" }",
        &[(
            "RTE0008",
            "`floor` is no column of `app.Shelf` that is `unique` by itself",
            "write `{shelf}` to look for the key, or declare the column `unique`",
        )],
    );
    said(
        "get \"/{x.room}\" (x: str) { x }",
        &[(
            "RTE0008",
            "`x` is no row, so no `room` of it can be looked for",
            "write `{x}`, or give `x` the type of a table",
        )],
    );
    said(
        "get \"/a\" (x: str in all()) { x }",
        &[(
            "RTE0009",
            "`in` stands behind `x: str`, which is no row",
            "only a row can be looked for in a query; leave the `in` out",
        )],
    );
    said(
        "get \"/a\" (book: Book in all() = null) { \"\" }",
        &[(
            "RTE0010",
            "`book` has both an `in` and a default",
            "leave one of them out; with a `?` behind its type `book` may be absent",
        )],
    );
    said(
        "get \"/{book}\" (code: str, book: Book in by(code)) { \"\" }",
        &[(
            "RTE0011",
            "the row `book` is looked for before `code` is known",
            "behind `in` stand parameters of the path, rows, and contexts",
        )],
    );
    // Connections.
    said(
        "ws \"/a\" { }",
        &[(
            "RTE0012",
            "this `ws` has no parameter for its connection",
            "declare one, as in `(conn: Socket<str, str>)`",
        )],
    );
    said(
        "patch \"/a\" (c: Socket<str, str>) { \"\" }",
        &[(
            "RTE0012",
            "`c` is a connection, which a `patch` does not open",
            "write `ws` in place of the method",
        )],
    );
    said(
        "ws \"/a\" (c: Socket<str, str>?, d: Socket<str, str>) { }",
        &[
            (
                "RTE0012",
                "the connection `c` is never absent",
                "leave the `?` out",
            ),
            (
                "RTE0012",
                "`d` is a second connection, and a `ws` has one",
                "leave one of them out",
            ),
        ],
    );
    // Bodies.
    said(
        "post \"/a\" (wish: Wish, more: Trip) { \"\" }",
        &[(
            "RTE0013",
            "`more` is a second record, and a request gives one",
            "put the fields of both into one record type",
        )],
    );
    let elsewhere = "take it in a `post`, `put`, `patch` or `delete`";
    for (route, what) in [
        ("get \"/a\" (", "a safe `get`"),
        ("ws \"/a\" (c: Socket<str, str>, ", "a `ws`"),
    ] {
        said(
            &format!("{route}data: stream<bytes>) {{ }}"),
            &[(
                "RTE0014",
                &format!("`data` is the body as it arrives, but {what} is asked without a body"),
                elsewhere,
            )],
        );
        said(
            &format!("{route}data: json) {{ }}"),
            &[(
                "RTE0015",
                &format!("`data` is a body in JSON, but {what} is asked without a body"),
                elsewhere,
            )],
        );
    }
    let one = "leave one of them out";
    said(
        "post \"/a\" (data: json, more: json) { \"\" }",
        &[(
            "RTE0015",
            "`more` is a second `json`, and a request has one body",
            one,
        )],
    );
    said(
        "post \"/a\" (data: json, wish: Wish) { \"\" }",
        &[(
            "RTE0015",
            "`data` is the body, which the record of this route is made of",
            "leave one out; a record can have a field of the type `json`",
        )],
    );
    // This record is not made of the body.
    said(
        "get \"/a\" (data: json, wish: Wish) with { safe: false } { \"\" }",
        &[(
            "RTE0015",
            "`data` is the body in JSON, and no record can stand beside it, not even one from \
             the query string",
            "leave one out; beside a `json`, declare each key of the query string by itself",
        )],
    );
    let raw = "with { transaction: false } { \"\" }";
    said(
        &format!("post \"/a\" (data: stream<bytes>, wish: Wish) {raw}"),
        &[(
            "RTE0016",
            "`data` is the body as it arrives, and the record of this route needs it",
            one,
        )],
    );
    said(
        "get \"/a\" (data: stream<bytes>, wish: Wish) with { safe: false, transaction: false } { \"\" }",
        &[(
            "RTE0016",
            "`data` is the body as it arrives, and no record can stand beside it, not even one \
             from the query string",
            "leave one out; beside a stream, declare each key of the query string by itself",
        )],
    );
    said(
        &format!("post \"/a\" (data: stream<bytes>, more: json) {raw}"),
        &[(
            "RTE0016",
            "`data` is the body as it arrives, and the `json` of this route needs it",
            one,
        )],
    );
    said(
        &format!("post \"/a\" (data: stream<bytes>, more: stream<bytes>) {raw}"),
        &[(
            "RTE0016",
            "`more` is a second stream of the body, which arrives once",
            one,
        )],
    );
    said(
        "post \"/a\" (data: stream<bytes>) { \"\" }",
        &[(
            "RTE0016",
            "`data` is the body as it arrives, which is gone if the transaction has to run again",
            "write `with { transaction: false }`",
        )],
    );
}

/// The way out of a type that no request can give depends on what is in it.
#[test]
fn what_is_said_of_a_type_that_no_request_can_give() {
    let said = |param: &str, message: &str, hint: &str| {
        for (route, end) in [
            ("post \"/a\" ", "with { transaction: false }"),
            ("get \"/a\" ", ""),
        ] {
            // A file in a record is right in a body.
            if route.starts_with("post") && param.contains("{ a: Upload }") {
                continue;
            }
            let made = make(&format!("{route}({param}) {end} {{ \"\" }}"));
            let given: Vec<_> = made
                .reports
                .iter()
                .map(|one| (one.code().id(), one.message(), one.hints()))
                .collect();
            assert_eq!(given.len(), 1, "{param}: {given:?}");
            assert_eq!((given[0].0, given[0].1), ("RTE0017", message));
            assert_eq!(given[0].2, [hint], "{param}");
        }
    };
    let row = "only a parameter itself can be a row; write the `id<T>` of its table here";
    said(
        "x: [Shelf]",
        "no request can give `x: [app.Shelf]` a value, for there is `app.Shelf` in its type",
        row,
    );
    said(
        "x: { a: { b: Shelf? } }",
        "no request can give `x: { a: { b: app.Shelf? } }` a value, for there is `app.Shelf` in \
         its type",
        row,
    );
    let file = "a file is a field of a record that a `post`, `put`, `patch` or `delete` takes";
    said(
        "x: Upload",
        "no request can give `x` a value of the type `Upload`",
        file,
    );
    said(
        "x: [Upload]?",
        "no request can give `x: [Upload]?` a value, for there is `Upload` in its type",
        file,
    );
    said(
        "x: { a: Upload }",
        "no request can give `x: { a: Upload }` a value, for there is `Upload` in its type",
        file,
    );
    let present = "leave the `?` out: it is never absent";
    said(
        "x: LinkToken?",
        "no request can give `x` a value of the type `LinkToken?`",
        present,
    );
    said(
        "x: stream<bytes>?",
        "no request can give `x` a value of the type `stream<bytes>?`",
        present,
    );
    // Behind the name of an alias it is the same.
    said(
        "x: Pass",
        "no request can give `x` a value of the type `app.Pass`",
        present,
    );
    said(
        "x: Flow",
        "no request can give `x` a value of the type `app.Flow`",
        present,
    );
    said(
        "x: Pass?",
        "no request can give `x` a value of the type `app.Pass?`",
        present,
    );
    let alone = "only a parameter itself can have this type, and no part of one";
    said(
        "x: [LinkToken]",
        "no request can give `x: [LinkToken]` a value, for there is `LinkToken` in its type",
        alone,
    );
    said(
        "x: { a: stream<bytes> }",
        "no request can give `x: { a: stream<bytes> }` a value, for there is `stream<bytes>` in \
         its type",
        alone,
    );
    said(
        "x: { a: Socket<str, str>? }",
        "no request can give `x: { a: Socket<str, str>? }` a value, for there is \
         `Socket<str, str>` in its type",
        alone,
    );
    let data = "a request brings data: texts, numbers, `id<T>`, and lists, maps and records of \
                them; take those, and make the value of them in the route";
    for ty in [
        "() -> str",
        "query<app.Shelf>",
        "html",
        "app.Lost",
        "stream<str>",
        "stream<str>?",
        "Password",
        "Response",
        "app.Sheet",
        "app.Sheets",
    ] {
        let written = ty.replace("app.", "");
        let message = match ty {
            "stream<str>?" => {
                "no request can give `x: stream<str>?` a value, for there is `stream<str>` in its \
                 type"
                    .to_owned()
            }
            _ => format!("no request can give `x` a value of the type `{ty}`"),
        };
        said(&format!("x: {written}"), &message, data);
    }
}

/// An option in the wrong place, and one with a wrong value.
#[test]
fn what_is_said_of_each_option() {
    let said = |text: &str, code: &str, message: &str, hint: &str| {
        let made = make(text);
        let given: Vec<_> = made
            .reports
            .iter()
            .map(|one| (one.code().id(), one.message(), one.hints()))
            .collect();
        assert_eq!(given.len(), 1, "{text}: {given:?}");
        assert_eq!((given[0].0, given[0].1), (code, message), "{text}");
        assert_eq!(given[0].2, [hint], "{text}");
    };
    let all = "there are `public`, `safe`, `transaction`, `isolation`, `timeout`, `max_body`, \
               `rate_limit`, `idempotent`, `cors`, `cache`, `invalid`, `error_page`, `use` and \
               `host`";
    said(
        "get \"/a\" with { hosts: 1 } { \"\" }",
        "RTE0018",
        "a route has no option `hosts`",
        all,
    );
    said(
        "group with { hosts: 1 } { }",
        "RTE0018",
        "a group has no option `hosts`",
        all,
    );
    let socket = "ws \"/a\" (c: Socket<str, str>)";
    let safe = "leave it out; `safe: false` lets a `get` write";
    let writes = "leave it out; it is for routes that can write";
    let turns = "leave it out; each turn of a connection has a transaction of its own";
    let each = "write it at each route that can write and needs it";
    let kept = "leave it out; only the answer to a `get` is kept";
    let form = "it shows a form again whose record was refused; write it at the route that has \
                the record";
    for (place, option, code, message, hint) in [
        (
            "group",
            "safe: true",
            "RTE0020",
            "a group cannot have `safe`",
            safe,
        ),
        (
            "post \"/a\"",
            "safe: true",
            "RTE0020",
            "a `post` cannot have `safe`",
            safe,
        ),
        (
            socket,
            "safe: true",
            "RTE0020",
            "a `ws` cannot have `safe`",
            safe,
        ),
        (
            "get \"/a\"",
            "transaction: false",
            "RTE0022",
            "a safe `get` cannot have `transaction`",
            writes,
        ),
        (
            socket,
            "transaction: false",
            "RTE0022",
            "a `ws` cannot have `transaction`",
            turns,
        ),
        (
            "get \"/a\"",
            "isolation: []",
            "RTE0024",
            "a safe `get` cannot have `isolation`",
            writes,
        ),
        (
            socket,
            "isolation: []",
            "RTE0024",
            "a `ws` cannot have `isolation`",
            turns,
        ),
        (
            "group",
            "idempotent: true",
            "RTE0025",
            "a group cannot have `idempotent`",
            each,
        ),
        (
            "get \"/a\"",
            "idempotent: true",
            "RTE0025",
            "a safe `get` cannot have `idempotent`",
            each,
        ),
        (
            socket,
            "idempotent: true",
            "RTE0025",
            "a `ws` cannot have `idempotent`",
            "leave it out; a connection has no answer that could be given again",
        ),
        (
            "delete \"/a\"",
            "cache: []",
            "RTE0027",
            "a `delete` cannot have `cache`",
            kept,
        ),
        (
            socket,
            "cache: []",
            "RTE0027",
            "a `ws` cannot have `cache`",
            kept,
        ),
        (
            "group",
            "invalid: page",
            "RTE0028",
            "a group cannot have `invalid`",
            form,
        ),
        (
            "post \"/a\"",
            "invalid: page",
            "RTE0028",
            "a route without a record cannot have `invalid`",
            form,
        ),
    ] {
        said(
            &format!("{place} with {{ {option} }} {{ }}"),
            code,
            message,
            hint,
        );
    }
    let word = "write the word `true` or `false`";
    for (verb, option, code) in [
        ("get", "public", "RTE0019"),
        ("get", "safe", "RTE0021"),
        ("put", "transaction", "RTE0023"),
        ("put", "idempotent", "RTE0026"),
    ] {
        said(
            &format!("{verb} \"/a\" with {{ {option}: closed }} {{ \"\" }}"),
            code,
            &format!("the value of `{option}` has to be known when the program is checked"),
            word,
        );
    }
    said(
        "get \"/a\" with { host: \":80\" } { \"\" }",
        "RTE0029",
        "\":80\" names no host",
        "write the name alone, as in `\"shop.example\"`; a port is not looked at",
    );
}
