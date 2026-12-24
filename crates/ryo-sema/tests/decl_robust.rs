//! Damaged programs, deep ones, long ones, and the order of files.

#![forbid(unsafe_code)]

#[path = "decl_support.rs"]
mod support;

use ryo_base::{SourceDb, codes};
use ryo_sema::decl::{LOOK_LIMIT, Meaning, Meanings, Order, Read, Tree, TypeReader, order};
use ryo_sema::names::Builtin;
use ryo_sema::ty::{DefId, INSTANCE_LIMIT, Ty, TyKind, Types};
use ryo_syntax::kinds::SyntaxKind;
use ryo_syntax::tree::GreenBuilder;
use std::fmt::Write as _;
use std::io::Write as _;
use std::panic::{Location, resume_unwind};
use std::process::Command;
use std::sync::{Mutex, PoisonError, mpsc};
use std::thread;
use std::time::{Duration, Instant};
use support::{Solved, World, accepted, solve};

/// Reads a program on a thread of its own, and fails if that takes much longer
/// than it can: work that grows faster than the program does is a failure like
/// others.
#[track_caller]
fn in_time(text: String) -> Solved {
    in_time_of(move || solve(&text))
}

#[track_caller]
fn in_time_of(read: impl FnOnce() -> Solved + Send + 'static) -> Solved {
    within(Duration::from_secs(40), read)
}

/// Work without an end may fill the memory, and nothing can stop the thread
/// that does it. So all tests of this file end with it.
#[track_caller]
fn within(limit: Duration, read: impl FnOnce() -> Solved + Send + 'static) -> Solved {
    let caller = Location::caller();
    let (done, result) = mpsc::channel();
    let thread = thread::spawn(move || done.send(read()).is_ok());
    match result.recv_timeout(limit) {
        Ok(solved) => solved,
        Err(mpsc::RecvTimeoutError::Timeout) => {
            // What a test prints is kept back, but not what goes there.
            let _ = writeln!(std::io::stderr(), "{caller}: not done after {limit:?}");
            std::process::exit(101);
        }
        Err(mpsc::RecvTimeoutError::Disconnected) => {
            resume_unwind(thread.join().expect_err("it has not said that it is done"));
        }
    }
}

/// Tells a test that has started itself again how long its program is to be.
const COUNT: &str = "RYO_DECL_COUNT";

/// Fails if reading and verifying a program takes time that grows faster than
/// the program does. `name` is the test that asks.
///
/// The time is that of the processor, and each program is read by a process of
/// its own: other work on the machine does not count, and a program that ends
/// the process fails the test like others. One that is eight times as long
/// takes about eight times the time, or 64 times if the work grows with the
/// square.
#[track_caller]
fn grows_evenly(name: &str, program: fn(usize) -> String) {
    if let Ok(count) = std::env::var(COUNT) {
        let count = count.parse().expect("the test has set it");
        let solved = in_time(program(count));
        assert_eq!(solved.reports(), [""; 0]);
        assert_eq!(solved.broken(), [""; 0]);
        return;
    }
    // One of these tests at a time: together they would share the memory and the processor.
    static ALONE: Mutex<()> = Mutex::new(());
    let _alone = ALONE.lock().unwrap_or_else(PoisonError::into_inner);
    // A core that is slower than others, or shared, makes one run longer than
    // it has to be. The shortest of a few is what the work takes.
    let begin = Instant::now();
    let mut least = [Duration::MAX; 2];
    while begin.elapsed() < Duration::from_secs(15) {
        for (least, count) in least.iter_mut().zip([DEEP / 8, DEEP]) {
            *least = processor_time(name, count).min(*least);
        }
        if least[1] < 16 * least[0] {
            return;
        }
    }
    panic!("{name}: {least:?} for a program and one that is eight times as long");
}

/// How long the processor works on a test that is run alone.
#[track_caller]
fn processor_time(name: &str, count: usize) -> Duration {
    // A shell can say that of what it has run.
    let output = Command::new("sh")
        .args(["-c", r#""$0" "$@" && times"#])
        .arg(std::env::current_exe().expect("this test has a file"))
        .args(["--exact", name])
        .env(COUNT, count.to_string())
        .env("LC_ALL", "C")
        .output()
        .expect("there is a shell");
    let said = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success() && said.contains("1 passed"),
        "{name} with {count}: {}\n{said}\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
    // The last line has the time in the program and in the system for it, as
    // `0m1.25s 0m0.03s`.
    let last = said.lines().last().unwrap_or_default();
    let times = last.split_whitespace().map(|time| {
        let (minutes, seconds) = time.strip_suffix('s')?.split_once('m')?;
        let minutes: f64 = minutes.parse().ok()?;
        Some(60.0 * minutes + seconds.parse::<f64>().ok()?)
    });
    let sum: Option<f64> = times.sum();
    Duration::from_secs_f64(sum.unwrap_or_else(|| panic!("no times: {last}")))
}

/// Programs with everything that this task reads.
const PROGRAMS: &[&str] = &[
    "type A { a: int, b?: str, c: [A]?, d: str = \"x\" }
type B = A.{ a, b, d? }
type C<T> { ...A, x: T, y: map<str, T>, z: (T, int) -> T?
 require a < 3 && len(d) > 2 else \"no\" }
enum E { one, two(a: int, b: int = 3) }
error F(a: int(1..), message: str(re\"a+\")) -> 409
table User as \"users\" { name: str key, posts: [Post], at: time as \"x\" unique
 index(name, at) }
table Post { by: User? cascade, title: str = \"a\"
 policy read = true
 require title != \"\" else \"no\" }
type P = User.{ id, posts.{ title, by.{ name } } }
type Q { ...C<int>, x2: A }
fn f<T>(a: T, b: { x: int = 3 }) -> [T] { let x: { y: int = 3, q: C<T> } = 1 }
",
    "type A { ...B, x: int }
type B { ...C2, y: int }
type C2 = D
type D = B.{ y }
type N { n: N }
type M { m: [M](1..), n: N }
type Nest<T> { below: Nest<[T]>? }
type U { n: Nest<int>.{ below.{ below } }, m: map<int(1..3), id<T>> }
table T { u: U, t: T?, ts: [T], n: M? }
type R = int(1..)
type R2 = R(..5)
type X = X(..3)
enum G { a(g: G), b(x: { g: G }) }
",
    "type V { a: int = 1, b?: str }
job sweep(a: int = 1) with { every: 5m, retries: 3 } { }
get \"/a/{id}\" (id: int in who.x, q: str = \"a\") with { public: true } { 1 }
context who: V? { null }
group \"/b\" with { limit: 1 } {
  require who != null else 3
  get \"/c\" (a: int = 1) => h
  group \"/d\" { require true else 4
    get \"/e\" { let z: str = \"\" }
  }
}
fn h() { }
client c with { base: \"x\" } {
  fn a(x: int = 1) -> V = get \"/a\" with { timeout: 1s }
}
on V(u) with { retries: 1 } { }
",
];

/// Checks what has to hold of any program.
#[track_caller]
fn holds(text: &str) {
    assert_eq!(solve(text).broken(), [""; 0], "{text}");
}

#[test]
fn programs_that_are_cut_short() {
    for text in PROGRAMS {
        assert!(text.is_ascii());
        for end in 0..text.len() {
            holds(&text[..end]);
        }
    }
}

#[test]
fn programs_without_one_piece() {
    for text in PROGRAMS {
        let mut start = 0;
        for piece in text.split_inclusive(|c: char| !c.is_ascii_alphanumeric()) {
            let end = start + piece.len();
            // The word, and the sign behind it.
            holds(&format!("{}{}", &text[..start], &text[end - 1..]));
            holds(&format!("{}{}", &text[..end - 1], &text[end..]));
            start = end;
        }
    }
}

#[test]
fn programs_with_other_names() {
    // Every word that is a name takes the place of others, so that types
    // reach others in every way.
    let names = [
        "A", "B", "C<A>", "E", "F", "User", "Post", "int", "T", "[P]", "Page<Q>",
    ];
    for text in PROGRAMS {
        for (at, _) in text.match_indices(": ") {
            let from = at + 2;
            let is_part = |c: char| c.is_ascii_alphanumeric();
            let len = text[from..].find(|c| !is_part(c)).unwrap_or(0);
            for name in names {
                holds(&format!("{}{name}{}", &text[..from], &text[from + len..]));
            }
        }
    }
}

#[test]
fn the_order_of_files_changes_nothing() {
    let files = [
        ("a.ryo", "type A { ...B, a: int }\ntype L = M\n"),
        (
            "b.ryo",
            "type B { b: C?, d: Page }\ntable T { us: [U], x: A }\n",
        ),
        (
            "c.ryo",
            "type C { ...A, c: int = f() }\ntable U { t: T, z: Nope }\n",
        ),
        (
            "d.ryo",
            "type M = [L]\nfn f() -> int { let a: map<json, int> = 1 }\n",
        ),
    ];
    let expected = World::new(&files).solve().dump();
    assert!(expected.contains("R-5.1-P2"), "{expected}");
    for turn in 1..files.len() {
        let mut turned = files;
        turned.rotate_left(turn);
        assert_eq!(World::new(&turned).solve().dump(), expected);
    }
    let mut turned = files;
    turned.reverse();
    assert_eq!(World::new(&turned).solve().dump(), expected);
}

/// How many declarations a chain has. Each needs the one before it, and the
/// first is written last.
const DEEP: usize = 10_000;

/// How many parts stand side by side where each is looked up among the
/// others. That is fast work, so only a large number shows if the time grows
/// with the square of it.
const WIDE: usize = 70_000;

fn chain(first: &str, line: impl Fn(&mut String, usize)) -> String {
    chain_of(DEEP, first, line)
}

fn chain_of(count: usize, first: &str, line: impl Fn(&mut String, usize)) -> String {
    let mut text = String::new();
    for n in (1..=count).rev() {
        line(&mut text, n);
    }
    text.push_str(first);
    text
}

#[test]
fn a_long_chain_of_aliases() {
    let text = chain("type A0 { a: int }\n", |text, n| {
        let _ = writeln!(text, "type A{n} = A{}", n - 1);
    });
    let text = format!("{text}type B {{ ...A{DEEP} }}\ntype C = A{DEEP}.{{ a }}\n");
    let solved = accepted(&text);
    assert_eq!(solved.contents("B"), "{ a: int }");
    assert_eq!(solved.contents("C"), "{ a: int }");
}

#[test]
fn a_long_chain_of_spreads_and_projections() {
    let text = chain("type A0 { a: int = 1 }\n", |text, n| {
        let _ = if n % 2 == 0 {
            writeln!(text, "type A{n} {{ ...A{} }}", n - 1)
        } else {
            writeln!(text, "type A{n} = A{}.{{ a }}", n - 1)
        };
    });
    let solved = accepted(&text);
    assert_eq!(solved.contents(&format!("A{DEEP}")), "{ a: int = A0.a }");
}

#[test]
fn a_long_chain_of_records_and_refinements() {
    let solved = solve(&chain("type A0 { a: int }\n", |text, n| {
        let _ = writeln!(text, "type A{n} {{ a: A{}, b: [A{}]? }}", n - 1, n / 2);
    }));
    assert!(solved.diagnostics.is_empty());
    // An identity has every condition below it, so this one is shorter.
    let mut text = "type A0 = int\n".to_owned();
    for n in 1..500 {
        let _ = writeln!(text, "type A{n} = A{}({n}..)", n - 1);
    }
    accepted(&text);
}

#[test]
fn one_long_cycle() {
    let last = DEEP;
    for (first, step) in [
        (format!("type A0 = A{last}\n"), "type A# = A%\n"),
        (format!("type A0 {{ ...A{last} }}\n"), "type A# { ...A% }\n"),
        (format!("type A0 {{ a: A{last} }}\n"), "type A# { a: A% }\n"),
        (
            format!("enum A0 {{ a(a: A{last}) }}\n"),
            "enum A# { a(a: A%) }\n",
        ),
    ] {
        let text = chain(&first, |text, n| {
            let step = step.replace('#', &n.to_string());
            text.push_str(&step.replace('%', &(n - 1).to_string()));
        });
        let solved = solve(&text);
        assert_eq!(solved.diagnostics.len(), 1, "{step}");
        assert_eq!(solved.diagnostics[0].related().len(), DEEP, "{step}");
    }
}

#[test]
fn rings_that_show_only_behind_others() {
    // Each group is found by a look into the one before it.
    let count = 3_000;
    let mut text = "type C0 { w: A1 }\n".to_owned();
    for n in 1..=count {
        let (before, after) = (n - 1, n + 1);
        let _ = writeln!(
            text,
            "type E{n} {{ w: int, q: int, ...C{before}.{{ w.{{ q }} }} }}
type A{n} {{ q: int, ...E{n}, ...C{n} }}
type C{n} {{ ...E{n}, w: A{after} }}"
        );
    }
    let _ = writeln!(text, "type A{} {{ q: int }}", count + 1);
    let solved = in_time(text);
    let groups = solved.diagnostics.iter();
    let groups = groups.filter(|one| one.rule() == "R-5.1-P2");
    assert!(groups.clone().all(|one| one.related().len() == 2));
    assert_eq!(groups.count(), count);
    assert_eq!(solved.diagnostics.len(), 2 * count);
}

#[test]
fn a_ring_that_grows_with_each_look() {
    // Each declaration looks into the next one, and then back into the one
    // before it.
    let mut text = "type A0 { a: int, ...A1 }\n".to_owned();
    for n in 1..DEEP {
        let _ = writeln!(text, "type A{n} {{ ...A{}, ...A{} }}", n + 1, n - 1);
    }
    let _ = writeln!(text, "type A{DEEP} {{ ...A{} }}", DEEP - 1);
    let solved = in_time(text);
    assert_eq!(solved.reports(), ["R-5.1-P2 at `A0`"]);
    assert_eq!(solved.diagnostics[0].related().len(), DEEP);
}

#[test]
fn aliases_that_reach_themselves_only_behind_others() {
    // Only the first of them has its own mistake. Whatever follows from it
    // would show one after the other, if each had to be taken for the error
    // type first.
    let count = 500;
    let mut text = "type S0 = Page<S0>\n".to_owned();
    for n in 1..=count {
        let _ = writeln!(
            text,
            "type R{n} {{ ...S{}, ...Q{n} }}
type Q{n} {{ items: S{n} }}
type S{n} = Page<R{n}.{{ items }}>",
            n - 1
        );
    }
    let solved = in_time(text);
    let rings = solved.diagnostics.iter();
    let rings = rings.filter(|one| one.rule() == "R-5.1-P2");
    let places: Vec<&str> = rings.map(|one| solved.text(one.span())).collect();
    assert_eq!(places, ["S0"]);
    assert_eq!(solved.broken(), [""; 0]);
}

#[test]
fn braces_behind_a_name_that_leads_to_itself() {
    // Each of these is a few names long, so a second is far more than enough.
    let through = "type R { c: N }\ntype P = R.{ c.{ a } }\n";
    let generic = "type R { c: N<int> }\ntype P = R.{ c.{ a } }\n";
    let table = "table R { c: N, d: int }\ntype P = R.{ c.{ a } }\n";
    let list = "type R { c: [N]? }\ntype P = R.{ c.{ a } }\n";
    for (names, use_of, group) in [
        ("type N = N?\n", through, 1),
        ("type N = N?\n", table, 1),
        ("type N = N?\n", list, 1),
        ("type N = M?\ntype M = N?\n", through, 2),
        ("type N = M?\ntype M = L\ntype L = N\n", through, 3),
        ("type N<T> = N<T>?\n", generic, 1),
        ("type N<T> = M<T>\ntype M<T> = N<[T]>?\n", generic, 2),
        ("type N<T> = Opt<N<T>>\ntype Opt<T> = T?\n", generic, 1),
        ("type N = [N?]\n", through, 1),
        ("type N = [N](1..)?\n", through, 1),
    ] {
        for text in [format!("{names}{use_of}"), format!("{use_of}{names}")] {
            let shown = text.clone();
            let solved = within(Duration::from_secs(5), move || solve(&text));
            assert_eq!(solved.reports(), ["R-5.1-P2 at `N`"], "{shown}");
            assert_eq!(solved.diagnostics[0].related().len(), group - 1, "{shown}");
            assert_eq!(solved.broken(), [""; 0], "{shown}");
        }
    }
    // The parser reports the condition, and this step is silent there.
    let solved = within(Duration::from_secs(5), move || {
        solve(&format!("type N = N?(1..)\n{through}"))
    });
    assert_eq!(solved.reports(), [""; 0]);
}

/// One use of each name of a chain, and what is said of them. `#` stands for
/// the number of a name.
#[track_caller]
fn each(count: usize, chain: &str, line: &str, reports: usize) {
    let text = chain_of(count, chain, |text, n| {
        let line = line.replace('#', &n.to_string());
        text.push_str(&line.replace('%', &(n - 1).to_string()));
    });
    let solved = in_time(text);
    assert_eq!(solved.diagnostics.len(), reports, "{line}");
}

#[test]
fn a_use_of_each_name_in_a_chain() {
    // Where a name leads is found once, and not again for each use.
    let count = 2 * DEEP;
    for (last, line, reports) in [
        ("type B0 { a: int }\n", "type C# { ...B# }\n", 0),
        ("type B0 { a: int }\n", "type C# = B#.{ a }\n", 0),
        ("type B0 { a: int }\n", "type C# = B#.{ a, ...B% }\n", count),
        ("type B0 = str\n", "type C# = B#(..#)\n", 0),
        ("type B0 = json\n", "type C# = map<B#, int>\n", count),
        (
            "table B0 { a: int }\n",
            "table C# { b: B#, c: id<B#> }\n",
            0,
        ),
        (
            "type B0 = str\n",
            "error C#(message: B#, b: B#) -> 400\n",
            0,
        ),
    ] {
        each(count, last, &format!("type B# = B%\n{line}"), reports);
    }
}

/// The lines of a chain, each with its number for `#` and the one before for
/// `%`: the first one first, or last.
fn lines(count: usize, is_first_last: bool, line: &str) -> String {
    let line = |n: usize| {
        let line = line.replace('#', &n.to_string());
        line.replace('%', &(n - 1).to_string())
    };
    if is_first_last {
        (1..=count).rev().map(line).collect()
    } else {
        (1..=count).map(line).collect()
    }
}

/// Each name of a chain is a type argument that gets a `?`.
fn arguments(count: usize, is_first_last: bool) -> String {
    let lines = lines(count, is_first_last, "type C# = C%\ntype D# = I<C#>\n");
    format!("type I<T> {{ a: T? }}\ntype C0 = int\n{lines}")
}

#[test]
fn a_question_mark_on_each_name_in_a_chain() {
    let name = "a_question_mark_on_each_name_in_a_chain";
    grows_evenly(name, |count| arguments(count, false));
}

#[test]
fn a_question_mark_on_each_name_in_a_chain_from_its_end() {
    let name = "a_question_mark_on_each_name_in_a_chain_from_its_end";
    grows_evenly(name, |count| arguments(count, true));
}

/// Each name of a chain is the one before, with a `?` that an alias adds.
fn additions(count: usize, is_first_last: bool) -> String {
    let lines = lines(count, is_first_last, "type C# = I<C%>\n");
    format!("type I<T> = T?\ntype C0 = int\n{lines}")
}

#[test]
fn a_chain_of_names_that_an_alias_makes_nullable() {
    let name = "a_chain_of_names_that_an_alias_makes_nullable";
    grows_evenly(name, |count| additions(count, false));
}

#[test]
fn a_chain_of_names_that_an_alias_makes_nullable_from_its_end() {
    let name = "a_chain_of_names_that_an_alias_makes_nullable_from_its_end";
    grows_evenly(name, |count| additions(count, true));
}

#[test]
fn a_spread_of_each_name_in_a_chain_is_verified() {
    // The verifier asks the settled table for the fields of each name.
    let name = "a_spread_of_each_name_in_a_chain_is_verified";
    grows_evenly(name, |count| {
        let lines = lines(count, false, "type B# = B%\ntype C# { ...B# }\n");
        format!("type B0 {{ a: int }}\n{lines}")
    });
}

#[test]
fn a_use_of_each_name_in_a_chain_that_a_ring_is_behind() {
    // The fields of `B0` are known, though `R` cannot be looked at.
    each(
        3 * DEEP,
        "type B0 { a: int, ...R }\ntype R { ...B0 }\n",
        "type B# = B%\ntype C# { ...B# }\n",
        1,
    );
}

#[test]
fn braces_through_a_long_chain_of_question_marks() {
    // One look goes through all of them, and there is a look at each.
    let count = 2 * DEEP;
    for line in [
        "type N# = N%?\n",
        "type N# = N%?\ntype P# = { c: N# }.{ c.{ a } }\n",
        "type N# = [N0]\ntype R# { c: N# }\ntype P# = R#.{ c.{ a } }\n",
    ] {
        let last =
            format!("type N0 {{ a: int }}\ntype R {{ c: N{count} }}\ntype P = R.{{ c.{{ a }} }}\n");
        each(count, &last, line, 0);
    }
}

#[test]
fn braces_through_a_long_chain_of_conditions() {
    // A type has all of the conditions, so this chain is shorter. Many go
    // through it.
    let count = 2_000;
    let mut text = "type Row { a: int }\ntype N0 = [Row]\n".to_owned();
    for n in 1..=count {
        let _ = writeln!(text, "type N{n} = N{}(..{})", n - 1, 2 * count - n);
    }
    text.push_str("type R { ");
    for n in 0..count {
        let _ = write!(text, "c{n}: N{count}, ");
    }
    text.push_str("}\ntype P = R.{ ");
    for n in 0..count {
        let _ = write!(text, "c{n}.{{ a }}, ");
    }
    let solved = in_time(text + "}\n");
    assert_eq!(solved.reports(), [""; 0]);
}

#[test]
fn names_inside_names_that_lead_to_their_type_argument() {
    // Each step on the way through one type is a name that nobody has asked
    // for yet.
    let deep = 200;
    let mut text = "type Row { a: int }\n".to_owned();
    for n in 0..100 {
        let mut inner = "Row".to_owned();
        for m in 0..deep {
            let _ = writeln!(text, "type I{n}x{m}<T> = T{}", ["", "?"][m % 2]);
            inner = format!("I{n}x{m}<{inner}>");
        }
        let _ = writeln!(
            text,
            "type R{n} {{ c: {inner} }}\ntype P{n} = R{n}.{{ c.{{ a }} }}"
        );
    }
    let solved = in_time(text);
    assert_eq!(solved.reports(), [""; 0]);
    assert_eq!(solved.contents("P7"), "{ c: { a: int }? }");
}

#[test]
fn many_projections_of_one_wide_type() {
    // What `...U` brings is compared with the subject, whose fields are looked
    // up by name. They are the same under each name of it.
    let count = 2_000;
    let fields: String = (0..count).map(|n| format!("f{n}: int, ")).collect();
    let last = format!("type B0 {{ {fields} }}\ntype U {{ f7: int }}\n");
    each(count, &last, "type B# = B%\ntype P# = B#.{ ...U }\n", 0);
}

#[test]
fn types_that_hold_the_one_before() {
    // No declaration names another one in the end, but each type is as deep
    // as there are declarations before it. The type table goes through all of
    // it for each of them, so the chain is not as long as the others.
    let text = chain_of(3_000, "type A0 { a: int }\n", |text, n| {
        let _ = writeln!(text, "type A{n} {{ a: A{}.{{ a }} }}", n - 1);
    });
    assert!(in_time(text).diagnostics.is_empty());
}

#[test]
fn a_type_that_is_written_deep() {
    // Beyond its limit the parser reports the depth, and nothing falls over.
    let forms = [
        ("[", "]"),
        ("(", ")"),
        ("{ a: ", " }"),
        ("Page<", ">"),
        ("() -> ", ""),
    ];
    for (open, close) in forms {
        for depth in [100, 400, 600, 2_000] {
            let text = format!(
                "type A = {}int{}\n",
                open.repeat(depth),
                close.repeat(depth)
            );
            assert_eq!(solve(&text).broken(), [""; 0]);
        }
    }
}

/// Names of a tree that has only `int`.
struct Int;

impl Meanings for Int {
    fn meaning(&self, _: u32, _: &str) -> Meaning {
        Meaning::Builtin(Builtin::Int)
    }
}

#[test]
fn a_tree_that_is_deeper_than_the_parser_makes_any() {
    let deep = 300_000;
    let mut builder = GreenBuilder::new();
    for _ in 0..deep {
        builder.start_node(SyntaxKind::LIST_TYPE);
        builder.token(SyntaxKind::L_BRACK, "", "[");
    }
    builder.token(SyntaxKind::LOWER, "", "int");
    for _ in 0..deep {
        builder.token(SyntaxKind::R_BRACK, "", "]");
        builder.finish_node();
    }
    let green = builder.finish();
    let mut solved = accepted("");
    let text = green.text().to_owned();
    let file = solved.sources.add("deep", text.clone()).expect("it fits");
    let tree = Tree::new(&green, &text, file, 0);
    let types = solved.program.types_mut();
    let mut reader = solved.answers.reader();
    let read = reader.read(types, &solved.sources, &tree, 0, &Int, false);
    let read = read.expect("a type begins there");
    assert!(read.diagnostics.is_empty());
    let (mut ty, mut lists) = (read.written.ty.ty, 0);
    while let TyKind::List(part) = types.kind(ty) {
        (ty, lists) = (part, lists + 1);
    }
    assert_eq!((ty, lists), (Ty::INT, deep));
    assert_eq!(order(types, read.written.ty.ty), Order::Yes);
    assert_eq!(solved.answers.fault(types, read.written.ty.ty), None);
}

#[test]
fn a_wide_program() {
    // A field, a case or a column more costs the same each time.
    let mut fields = String::new();
    for n in 0..DEEP {
        let _ = write!(fields, "f{n}: int, ");
    }
    let solved = accepted(&format!(
        "type A {{ {fields} }}
type B {{ x: int, ...A }}
table T {{ {fields} }}
type C = A.{{ {} }}
type D = B.{{ ...A }}
enum E {{ {} }}
",
        fields.replace(": int", ""),
        fields.replace(": int", ""),
    ));
    assert!(solved.contents("B").starts_with("{ x: int, f0: int, "));
}

#[test]
fn a_long_chain_of_errors() {
    let text = chain("error A0(a: int) -> 400\n", |text, n| {
        let _ = writeln!(text, "error A{n}(b: A{}) -> 400", n - 1);
    });
    assert!(in_time(text).diagnostics.is_empty());
}

#[test]
fn many_errors_over_one_chain_of_records() {
    // What the first one holds is found by each of them, in its own field.
    let text = chain("type R0 { s: secret }\n", |text, n| {
        let _ = writeln!(text, "type R{n} {{ r: R{}? }}", n - 1);
        let _ = writeln!(text, "error E{n}(r: R{n}, l: [R{n}]) -> 400");
    });
    assert_eq!(in_time(text).diagnostics.len(), 2 * DEEP);
}

#[test]
fn a_projection_with_many_parts() {
    // Each part is compared with the subject, which has a field for each.
    let count = WIDE / 3;
    let (mut fields, mut parts, mut text) = (String::new(), String::new(), String::new());
    for n in 0..count {
        let _ = write!(fields, "f{n}: int, ");
        let _ = write!(parts, "...P{n}, ");
        let _ = writeln!(text, "type P{n} {{ f{n}: int }}");
    }
    let _ = writeln!(text, "type A {{ {fields} }}\ntype B = A.{{ {parts} }}");
    assert!(in_time(text).diagnostics.is_empty());
}

#[test]
fn keys_that_are_lists_of_each_other() {
    // Each key is the last of a chain, so all of it is behind each of them.
    let count = 2 * DEEP;
    let text = chain_of(count, "type K0 = [json]\n", |text, n| {
        let _ = writeln!(text, "type K{n} = [K{}]", n - 1);
        let _ = writeln!(text, "type M{n} = map<K{count}, int>");
    });
    let solved = in_time(text);
    assert_eq!(solved.diagnostics.len(), count);
}

#[test]
fn a_table_with_many_ways_back() {
    let (mut near, mut far) = (String::new(), String::new());
    for n in 0..WIDE {
        let _ = write!(near, "f{n}: T, ");
        let _ = write!(far, "g{n}: [U] via f{n}, ");
    }
    let solved = in_time(format!(
        "table U {{ {near} }}\ntable T {{ a: int, {far} }}\n"
    ));
    assert!(solved.diagnostics.is_empty());
    assert!(!solved.answers.is_incomplete(solved.def("T")));
}

// ── The number of types with type arguments ────────────────────────────────

/// `A0<T> { a: T }`, and then each with twice as many instances as the one
/// before.
fn doubling(count: usize) -> String {
    let mut text = "type A0<T> { a: T }\n".to_owned();
    for n in 1..count {
        let before = n - 1;
        let _ = writeln!(
            text,
            "type A{n}<T> {{ x: A{before}<[T]>, y: A{before}<{{ of: T }}> }}"
        );
    }
    text
}

#[test]
fn chains_of_generic_declarations() {
    // Each leads to all before it, with its own type parameter and with `int`:
    // some 90 000 types in all.
    let count = 300;
    let mut text = "type R0<T> { of: T }\ntype L0<T> = [T]\n".to_owned();
    for n in 1..count {
        let before = n - 1;
        let _ = writeln!(text, "type R{n}<T> {{ of: R{before}<T> }}");
        let _ = writeln!(text, "type L{n}<T> = L{before}<T>\ntype M{n} = L{n}<int>");
    }
    let solved = in_time(text);
    assert_eq!(solved.reports(), [""; 0]);
    assert_eq!(solved.contents("M299"), "L299<int>");
    let types = solved.types();
    let instances = types.instances(solved.def("L0")) + types.instances(solved.def("R0"));
    assert!(instances > 2 * (count - 1), "{instances}");
}

/// `A0<T> { a: T }`, and then each with the argument of the next one in a
/// list, by a line that has `#` for its own number and `%` for the one before.
fn nesting(count: usize, line: &str) -> String {
    let mut text = "type A0<T> { a: T }\n".to_owned();
    for n in 1..count {
        let line = line.replace('#', &n.to_string());
        text += &line.replace('%', &(n - 1).to_string());
    }
    text
}

#[test]
fn a_look_through_aliases_that_give_longer_arguments() {
    // What stands behind a name is found without going through the arguments
    // of all aliases on the way for each of them. The program leads to too
    // many types, and the look adds next to none to these.
    let count = 2_000;
    let chain = nesting(count, "type A#<T> = A%<[T]>\n");
    let last = format!("A{}<int>", count - 1);
    let deep = "[".repeat(count - 1) + "int" + &"]".repeat(count - 1);
    let before = in_time(format!("{chain}type Z = {last}\n")).types().len();
    let fields = format!("{{ a: {deep} }}");
    for (look, expected) in [
        (
            format!("type Y = {last}.{{ a }}\ntype Z {{ ...Y }}\n"),
            &*fields,
        ),
        (format!("type Z {{ ...{last} }}\n"), &*fields),
        // A record type has no range, so this refines nothing.
        (
            format!("type Y = {last}(1..)\ntype Z {{ y: Y }}\n"),
            "{ y: Y }",
        ),
    ] {
        let solved = in_time(format!("{chain}{look}"));
        assert_eq!(solved.diagnostics.len(), 1);
        assert!(solved.contents("Z") == expected, "{look}");
        let made = solved.types().len();
        assert!(made < before + 10 * count, "{made} after {before}");
    }
}

#[test]
fn a_ring_of_generic_declarations() {
    let count = 200;
    let ring = |mark: &str| {
        let mut text = format!("type R0<T> {{ next: R{}<T>{mark}, of: T }}\n", count - 1);
        for n in 1..count {
            let _ = writeln!(text, "type R{n}<T> {{ next: R{}<T>{mark} }}", n - 1);
        }
        in_time(text)
    };
    assert_eq!(ring("?").reports(), [""; 0]);
    let solved = ring("");
    assert_eq!(solved.reports(), ["R-6.2-4 at `R0`"]);
    assert_eq!(solved.diagnostics[0].related().len(), count - 1);
}

#[test]
fn type_arguments_in_every_order() {
    // Seven type parameters in 5040 orders, for each of two declarations.
    let text = |mark: &str| {
        let next = |name: &str| {
            format!(
                "type {name}<A, B, C, D, E, F, G> {{ x: {name}<B, A, C, D, E, F, G>{mark}, \
                 y: {name}<B, C, D, E, F, G, A>{mark} }}\n"
            )
        };
        next("P") + &next("Q")
    };
    let solved = in_time(text("?"));
    assert_eq!(solved.reports(), [""; 0]);
    assert_eq!(solved.types().instances(solved.def("P")), 5040);
    let solved = in_time(text(""));
    assert_eq!(solved.reports(), ["R-6.2-4 at `P`", "R-6.2-4 at `Q`"]);
}

#[test]
fn too_many_types_have_one_report() {
    // Whatever would be asked of what is beyond the limit is not said.
    let text = doubling(40)
        + "type S { ...A39<int>, z: int }
type P = A39<int>.{ x.{ x }, ...S2 }
type S2 { y: A38<{ of: int }> }
type M { m: map<str, A39<int>>, i: int }
type N = A39<int>?
type Both<K> { m: map<K, int>, a: A39<K> }
type Asks { b: Both<str> }
error E(a: A39<int>, b: [A39<str>]) -> 400
enum F<T> { none, some(a: A39<T>) }
fn f<T>(a: A39<T>, b: T) -> A39<[T]> { let x: A39<{ of: T }> = 1 }
";
    let solved = in_time(text);
    assert_eq!(solved.reports(), ["R-1.4-P1 at `A0`"]);
    assert_eq!(solved.placed(), ["main.ryo:1:6 R-1.4-P1"]);
    assert_eq!(solved.diagnostics[0].code(), codes::TYP0039);
    let said = solved.diagnostics[0].message();
    assert!(said.contains(&INSTANCE_LIMIT.to_string()), "{said}");
    // It is said once, also to those who ask later.
    assert_eq!(solved.answers.over_limit(solved.program.program()), None);
    // What a spread brings is written down, and does not depend on it.
    assert_eq!(
        solved.contents("S"),
        "{ x: A38<[int]>, y: A38<{ of: int }>, z: int }"
    );
}

/// Mistakes in declarations that do not lead to one with type parameters, and
/// mistakes in others: `Way` leads there by another name.
const MISTAKES: &str = "type T { a: int, a: str }
error E(a: secret) -> 400
type N { n: N }
type M { m: map<json, int> }
type Way { way: A9<int> }
type K { k: map<Way, int> }
type P = Way.{ way.{ nothing } }
error E2(a: secret, b: A9<int>) -> 400
type M2 { m: map<json, Way> }
type S { z: int, ...A9<int>, y: Way }
fn f(a: map<json, int>) { let x: map<json, Way> = 1 }
fn g(a: map<json, int>) { let x: map<json, int> = 1 }
";

#[test]
fn relations_and_spreads_whose_types_no_longer_fit_in() {
    // Which table a column leads to is known all the same, and the headers say
    // the same as the contents.
    let tables = "table U { a: int, vs: [Back<bool>] via s }
table V { s: Of<int>, m: Of<{ a: str }>? }
type Of<T> = U
type Back<T> = V
type Z { ...A1<A39<int>>, b: int, ...Of<[A39<int>]> }
";
    let solved = in_time(tables.to_owned() + &doubling(40));
    let [report] = &solved.reports()[..] else {
        panic!("{:?}", solved.reports());
    };
    assert!(report.starts_with("R-1.4-P1"), "{report}");
    assert_eq!(solved.types().table(solved.def("U")).unwrap().many.len(), 1);
    assert_eq!(solved.broken(), [""; 0]);
}

#[test]
fn what_is_said_beside_too_many_types() {
    // The mistakes in what leads to the declarations with type parameters
    // could show or not, by what fits in before them. So they do not, in no
    // order.
    let expected = [
        "R-5.3-2 at `json`",
        "R-5.3-2 at `json`",
        "R-5.3-2 at `json`",
        "R-5.4-5 at `a`",
        "R-6.1-3 at `secret`",
        "R-6.2-4 at `N`",
    ];
    let instances = doubling(40);
    let looks = nesting(1_100, "type A#<T> { ...A%<[T]> }\n");
    let both = instances.replace('A', "B") + &looks;
    let (first, last) = (["a.ryo", "z.ryo"], ["z.ryo", "a.ryo"]);
    for (many, names) in [
        (&instances, first),
        (&instances, last),
        (&looks, first),
        (&looks, last),
        (&both, first),
    ] {
        let many = many.clone();
        let solved =
            in_time_of(move || World::new(&[(names[0], &many), (names[1], MISTAKES)]).solve());
        let (limit, mut others): (Vec<_>, Vec<_>) = solved
            .reports()
            .into_iter()
            .partition(|one| one.starts_with("R-1.4-P1"));
        assert_eq!(limit.len(), 1, "{limit:?}");
        others.sort();
        assert_eq!(others, expected);
        assert_eq!(solved.broken(), [""; 0]);
    }
}

#[test]
fn spreads_and_projections_that_write_out_too_much() {
    // In a chain of these, each has a type as deep as the chain is long. Some
    // hundreds are no trouble.
    for (line, last) in [
        ("type A#<T> { ...A%<[T]> }\n", "{ ...A399<int> }"),
        ("type A#<T> = A%<[T]>.{ a }\n", "= A399<int>.{ a }"),
    ] {
        let deep = "[".repeat(399) + "int" + &"]".repeat(399);
        let solved = in_time(nesting(400, line) + "type Z " + last + "\n");
        assert_eq!(solved.reports(), [""; 0]);
        assert_eq!(solved.contents("Z"), format!("{{ a: {deep} }}"));

        let solved = in_time(nesting(1_500, line));
        // It names one of the last that fit in, since their types are the
        // longest.
        let [report] = &solved.reports()[..] else {
            panic!("{:?}", solved.reports());
        };
        assert!(report.starts_with("R-1.4-P1 at `A99"), "{report}");
        let report = &solved.diagnostics[0];
        assert_eq!(report.code(), codes::TYP0039);
        let said = report.message();
        assert!(said.contains(&LOOK_LIMIT.to_string()), "{said}");
        assert!(solved.types().len() < 2 * LOOK_LIMIT);
        assert_eq!(solved.answers.over_limit(solved.program.program()), None);
    }
}

#[test]
fn a_type_elsewhere_that_writes_out_too_much() {
    // Each projection has a list as deep as the chain is long. The first type
    // has a report, and the next one is read as if it were the first.
    let chain = nesting(400, "type A#<T> { ...A%<[T]> }\n");
    let mut solved = in_time(chain + "type W<T> = { w: A399<T>.{ a } }\n");
    assert_eq!(solved.reports(), [""; 0]);
    let mut many = "{ ".to_owned();
    for n in 0..LOOK_LIMIT / 700 {
        let _ = write!(many, "f{n}: A399<int>.{{ a }}, ");
    }
    many += "w: W<int>.{ w } }";
    let names = [("A399", solved.def("A399")), ("W", solved.def("W"))];
    let types = solved.program.types_mut();
    let mut reader = solved.answers.reader();
    let mut read = |text: &str| read(&mut reader, types, &mut solved.sources, &names, text);
    let one = read(&many);
    let rules: Vec<&str> = one.diagnostics.iter().map(|one| one.rule()).collect();
    assert_eq!(rules, ["R-1.4-P1"]);
    assert_eq!(one.diagnostics[0].span().start(), 9);
    let one = read("W<int>.{ w }");
    assert_eq!(one.diagnostics, []);
    assert!(!types.has_error(one.written.ty.ty));
}

#[test]
fn a_type_elsewhere_that_is_beyond_the_limit() {
    // Nobody misses a field in a type that is not there.
    let mut solved = in_time(doubling(40) + "type U { none: int }\n");
    let names = [("A39", solved.def("A39")), ("U", solved.def("U"))];
    let types = solved.program.types_mut();
    let mut reader = solved.answers.reader();
    let mut read = |text: &str| read(&mut reader, types, &mut solved.sources, &names, text);
    assert_eq!(read("A39<int>.{ ...U }").diagnostics, []);
}

/// Reads a type in a tree of its own.
fn read(
    reader: &mut TypeReader<'_>,
    types: &mut Types,
    sources: &mut SourceDb,
    names: &[(&str, DefId)],
    text: &str,
) -> Read {
    let whole = format!("type X = {text}\n");
    let name = format!("types-{}", text.len());
    let file = sources.add(&name, whole.clone()).expect("it fits");
    let parsed = ryo_syntax::parse::decl::parse(&whole, file);
    let tree = Tree::new(&parsed.tree, &whole, file, 0);
    let read = reader.read(types, sources, &tree, 9, &Declared(names), false);
    read.expect("a type begins there")
}

/// Names of a tree that has only `int` and some declarations.
struct Declared<'n>(&'n [(&'n str, DefId)]);

impl Meanings for Declared<'_> {
    fn meaning(&self, _: u32, word: &str) -> Meaning {
        let mut all = self.0.iter();
        match all.find(|one| one.0 == word) {
            Some(&(_, def)) => Meaning::Declared(def),
            None => Meaning::Builtin(Builtin::Int),
        }
    }
}

#[test]
fn the_first_of_those_that_write_out_the_most_is_named() {
    // Each line has the three types written out once more: 800 parts for each
    // of the first two, and 501 for the third. After 475 lines there are 2,025
    // left, which is not enough for the third.
    let deep = "[".repeat(400) + "T" + &"]".repeat(400);
    let wide: String = (0..500).map(|n| format!("w{n}: T, ")).collect();
    let mut text = format!("type F<T> {{ f: {deep} }}\ntype G<T> {{ g: {deep} }}\n");
    let _ = writeln!(text, "type H<T> {{ h: {{ {wide}}} }}");
    for n in 0..476 {
        let _ = writeln!(text, "type U{n} {{ ...F<int>, ...G<int>, ...H<int> }}");
    }
    text += "type Last<T> { last: [T] }\ntype V { ...Last<int> }\n";
    let solved = in_time(text);
    assert_eq!(solved.reports(), ["R-1.4-P1 at `F`"]);
    assert!(!solved.contents("U474").contains("<error>"));
    let cut = solved.contents("U475");
    assert!(cut.contains("[int]") && cut.contains("<error>"), "{cut}");
    // What comes after that is not written out at all, though there would be
    // room for something short.
    assert_eq!(solved.contents("V"), "{ last: <error> }");
}

#[test]
fn too_many_types_of_the_library_are_said_where_one_is_named() {
    // `Page` has the most instances, and nothing is wrong with it. The report
    // stands where it is named, not at the first type with type arguments.
    let mut text = "type First { a: A0<int> }\ntype A0<T> { a: T }\n".to_owned();
    for n in 1..40 {
        let before = n - 1;
        let _ = writeln!(
            text,
            "type A{n}<T> {{ a: Page<T>, b: Page<[T]>, c: Page<{{ c: T }}>, d: Page<{{ d: T }}>, \
             x: A{before}<[T]>, y: A{before}<{{ of: T }}> }}"
        );
    }
    let solved = in_time(text);
    assert_eq!(solved.reports(), ["R-1.4-P1 at `Page`"]);
    assert_eq!(solved.placed(), ["main.ryo:3:17 R-1.4-P1"]);
}

#[test]
fn types_that_are_made_later_can_be_too_many() {
    // The types of a body, say. The declarations stay below the limit.
    let mut solved = in_time(doubling(13));
    assert_eq!(solved.reports(), [""; 0]);
    let last = solved.def("A12");
    let types = solved.program.types_mut();
    let mut arg = Ty::INT;
    let mut count = 0;
    while !types.is_over_limit() {
        arg = types.list(arg);
        types.declared(last, &[arg]);
        count += 1;
    }
    assert!(count > 10, "{count}");
    let report = solved.answers.over_limit(solved.program.program());
    let report = report.expect("nobody has said it");
    assert_eq!(report.rule(), "R-1.4-P1");
    assert_eq!(solved.text(report.span()), "A0");
}

#[test]
fn too_many_types_have_a_report_where_none_is_written() {
    // All of them come from expressions, and belong to a type of the library
    // that no declaration names. The report stands at the first declaration.
    let later = |files: &[(&str, &str)]| {
        let mut solved = World::new(files).solve();
        assert_eq!(solved.reports(), [""; 0]);
        let page = solved.def("Page");
        let program = solved.program.program();
        assert_eq!(solved.answers.over_limit(program), None);
        let types = solved.program.types_mut();
        let mut arg = Ty::INT;
        while !types.is_over_limit() {
            arg = types.list(arg);
            types.declared(page, &[arg]);
        }
        let report = solved.answers.over_limit(solved.program.program());
        let report = report.expect("a program beyond the limit has a report");
        assert_eq!(report.rule(), "R-1.4-P1");
        assert!(report.message().contains("`Page`"), "{}", report.message());
        let at = report.span();
        format!("{} {}", solved.place(at.file, at.start()), solved.text(at))
    };
    let files = [
        ("b.ryo", "fn f(a: Plain) -> int { a.a }\n"),
        ("a.ryo", "\ntype Plain { a: int }\n"),
    ];
    assert_eq!(later(&files), "a.ryo:2:6 Plain");
    assert_eq!(later(&[("a.ryo", "\n"), ("b.ryo", "\n")]), "a.ryo:1:1 ");
}

#[test]
fn the_order_of_declarations_that_lead_to_too_many_types() {
    // One family leads to far more types than the other. It is the one that
    // is named, and the other mistakes have their reports, in either order.
    let small = doubling(12).replace('A', "B");
    let text = doubling(40) + &small + "type T { a: int, a: str }\ntype N { n: N }\n";
    let mut lines: Vec<&str> = text.lines().collect();
    let expected = ["R-1.4-P1 at `A0`", "R-5.4-5 at `a`", "R-6.2-4 at `N`"];
    assert_eq!(in_time(lines.join("\n")).reports(), expected);
    lines.reverse();
    let mut turned = in_time(lines.join("\n")).reports();
    turned.reverse();
    assert_eq!(turned, expected);
}
