//! How the code grows with the program, and programs that nest deeply.
//!
//! What reads the texts here, and what completes and checks the programs, goes
//! as deep as the program does. So it has a thread with a stack for that. The
//! lowering has one of [`STACK`] bytes.

use crate::programs;
use ryo_ir::image::ImageBuilder;
use ryo_ir::lir::id::FuncId;
use ryo_ir::lower::call::{close, functions};
use ryo_ir::lower::{Lowering, Missing};
use ryo_sema::calls::Calls;
use ryo_sema::hir::fixtures::Fixture;
use std::thread;
use std::time::{Duration, Instant};

const STACK: usize = 256 << 10;

/// Lowers a text. Gives the bytes of code of its first function, and the time
/// that it took.
fn lowered(text: &str, program: fn(&'static str, &str) -> Fixture) -> (usize, Duration) {
    // The large stack is given back before the lowering begins.
    let fixture = on_stack(6 << 30, || program("sizes", text));
    let library = programs::library(&fixture);
    let calls = Calls::new(&fixture.program, &library);
    on_stack(STACK, || {
        let begin = Instant::now();
        let mut image = ImageBuilder::new([0; 32]);
        let mut whole: Lowering<'_, '_> = programs::lowering(&fixture, &calls, &mut image);
        functions(&mut whole).expect("functions");
        close(&mut whole).expect("plans");
        assert_eq!(whole.missing, [] as [Missing; 0]);
        let time = begin.elapsed();
        let function = image.function(FuncId(0)).expect("a function");
        (function.code_len(), time)
    })
}

fn on_stack<R: Send>(size: usize, run: impl FnOnce() -> R + Send) -> R {
    thread::scope(|scope| {
        let thread = thread::Builder::new().stack_size(size);
        let thread = thread.spawn_scoped(scope, run).expect("a thread");
        thread.join().expect("it comes to its end")
    })
}

/// The code for twice as much is twice as long, but for what is there once and
/// for numbers of registers and blocks that need a byte more.
fn doubles(name: &str, text: impl Fn(usize) -> String) {
    let sizes = [200, 400, 800].map(|n| lowered(&text(n), programs::program).0);
    for pair in sizes.windows(2) {
        let more = pair[1] as f64 / pair[0] as f64;
        assert!((1.8..2.2).contains(&more), "{name}: {sizes:?}");
    }
}

#[test]
fn the_code_grows_with_the_program() {
    let lines = |n: usize, line: &dyn Fn(usize) -> String| -> String { (0..n).map(line).collect() };
    doubles("returns", |n| {
        let returns = lines(n, &|k| format!("  if n == {k} {{ return s + t }}\n"));
        format!("fn it(n: int, s: str) -> str {{\n  let t = s + s\n{returns}  s\n}}\n")
    });
    doubles("returns in an operand", |n| {
        let returns = lines(n, &|k| {
            format!(" + (if n == {k} {{ return s }} else {{ s }})")
        });
        format!("fn it(n: int, s: str) -> str {{ s{returns} }}\n")
    });
    doubles("arms", |n| {
        let arms = lines(n, &|k| format!("  {k} => s,\n"));
        format!("fn it(n: int, s: str) -> str {{ match n {{\n{arms}  _ => s,\n}} }}\n")
    });
    doubles("arms with a guard", |n| {
        let arms = lines(n, &|k| format!("  {k} | -{k} if s == \"a\" => s,\n"));
        format!("fn it(n: int, s: str) -> str {{ match n {{\n{arms}  _ => s,\n}} }}\n")
    });
    doubles("cases", |n| {
        let cases = lines(n, &|k| format!("c{k}(n: int), "));
        let arms = lines(n, &|k| format!("  .c{k}(n) => n,\n"));
        format!("enum E {{ {cases} }}\nfn it(e: E) -> int {{ match e {{\n{arms}}} }}\n")
    });
    doubles("sides", |n| {
        let sides = lines(n, &|k| format!(" | {}", k + 1000));
        format!("fn it(n: int) -> int {{ match n {{ 999{sides} => 1, _ => 2 }} }}\n")
    });
    doubles("terms", |n| {
        let terms = lines(n, &|_| " + s".into());
        format!("fn it(s: str) -> str {{ s{terms} }}\n")
    });
    doubles("conditions", |n| {
        let terms = lines(n, &|k| format!(" || a == {k} && !(b == {k})"));
        format!("fn it(a: int, b: int) -> int {{ if a > b{terms} {{ 1 }} else {{ 2 }} }}\n")
    });
    doubles("ifs in ifs", |n| {
        let (open, close) = (
            lines(n, &|k| format!("if n > {k} {{ ")),
            " s } else { t }".repeat(n),
        );
        format!("fn it(n: int, s: str, t: str) -> str {{ {open}{close} }}\n")
    });
    doubles("loops in loops with a way out", |n| {
        let open = lines(n, &|_| "for x in xs { if x == s { return x } ".into());
        let close = "}".repeat(n);
        format!("fn it(xs: [str], s: str) -> str {{ {open}{close} s }}\n")
    });
}

/// How long a chain is, in nodes. [`functions`] and the builder take less than a
/// tenth of a millisecond for each in a debug build.
const LONG: usize = 100_000;

/// A chain is lowered in little stack, and in a time that grows with it.
fn is_deep(name: &str, text: impl Fn(usize) -> String) {
    let (_, short) = lowered(&text(LONG / 8), programs::plain_program);
    let (size, long) = lowered(&text(LONG), programs::plain_program);
    assert!(size > LONG, "{name}: {size}");
    let most = (short * 24).max(Duration::from_millis(500));
    assert!(long < most, "{name}: {short:?}, then {long:?}");
}

#[test]
fn chains_need_no_stack() {
    is_deep("+", |n| {
        format!("fn it(a: int) -> int {{ a{} }}\n", " + a".repeat(n))
    });
    is_deep("+ of texts", |n| {
        format!("fn it(a: str) -> str {{ a{} }}\n", " + a".repeat(n))
    });
    is_deep("&&", |n| {
        format!("fn it(a: bool) -> bool {{ a{} }}\n", " && a".repeat(n))
    });
    is_deep("??", |n| {
        format!("fn it(a: int?) -> int? {{ a{} }}\n", " ?? a".repeat(n))
    });
    // Each step is two nodes: a field, and that it is not `null`.
    is_deep(".f", |n| {
        let steps = ".next!".repeat(n / 2);
        format!("type N {{ next: N? }}\nfn it(a: N) -> N? {{ a{steps}.next }}\n")
    });
    is_deep("?.f", |n| {
        format!(
            "type N {{ next: N? }}\nfn it(a: N?) -> N? {{ a{} }}\n",
            "?.next".repeat(n)
        )
    });
    is_deep("else if", |n| {
        let more = "else if a == b { a } ".repeat(n);
        format!("fn it(a: int, b: int) -> int {{ if a > b {{ b }} {more}else {{ a }} }}\n")
    });
    is_deep("|", |n| {
        let sides: String = (0..n).map(|k| format!(" | {k}")).collect();
        format!("fn it(a: int, b: int) -> int {{ match a {{ 7{sides} => a, _ => b }} }}\n")
    });
}

#[test]
fn blocks_need_no_stack() {
    let n = 500;
    for (open, close) in [
        ("{ ", " }"),
        ("if a > 1 { ", " } else { a }"),
        ("match a { 1 => 2, _ => ", " }"),
        ("a + ({ let a = ", " a })"),
        ("one({ () => ", " })"),
        ("[", "][0]"),
    ] {
        let (open, close) = (open.repeat(n), close.repeat(n));
        let text = format!(
            "fn it(a: int) -> int {{ {open}a{close} }}\nfn one(f: () -> int) -> int {{ f() }}\n"
        );
        lowered(&text, programs::program);
    }
}
