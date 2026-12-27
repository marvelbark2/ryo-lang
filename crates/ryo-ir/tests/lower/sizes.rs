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
use std::fmt::Write as _;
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
        let missing: Vec<&Missing> = whole.missing.iter().collect();
        assert_eq!(missing, [] as [&Missing; 0]);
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
    doubles("conditions behind names that a `defer` uses", |n| {
        let terms = lines(n, &|k| format!(" && s + \"{k}\" is x{k} && x{k} == s"));
        let names = lines(n, &|k| format!(" + x{k}"));
        let body = format!("{{ defer {{ log.info(x{names}) }} 1 }} else {{ 0 }}");
        format!("fn it(s: str) -> int {{ if s is x{terms} {body} }}\n")
    });
    doubles("ifs in ifs", |n| {
        let (open, close) = (
            lines(n, &|k| format!("if n > {k} {{ ")),
            " s } else { t }".repeat(n),
        );
        format!("fn it(n: int, s: str, t: str) -> str {{ {open}{close} }}\n")
    });
    doubles("breaks and continues in turn", |n| {
        let ways = lines(n, &|k| {
            let way = ["break", "continue"][k % 2];
            format!("  let v{k} = x + s\n  if v{k} == s {{ {way} }}\n")
        });
        format!("fn it(xs: [str], s: str) -> str {{ for x in xs {{\n{ways}}} s }}\n")
    });
    doubles("loops in loops with a way out", |n| {
        let open = lines(n, &|_| "for x in xs { if x == s { return x } ".into());
        let close = "}".repeat(n);
        format!("fn it(xs: [str], s: str) -> str {{ {open}{close} s }}\n")
    });
}

/// Ways out share what they run, and each deferred expression is there at most
/// twice.
#[test]
fn what_fails_grows_with_the_program() {
    let lines = |n: usize, line: &dyn Fn(usize) -> String| -> String { (0..n).map(line).collect() };
    let errors = "error Gone -> 410\nfn risky(n: int) -> int { if n == 0 { throw Gone() } n }\n";
    doubles("returns with defers", |n| {
        let lines = lines(n, &|k| {
            format!("  defer log.info(s)\n  if n == {k} {{ return s + t }}\n")
        });
        format!("fn it(n: int, s: str) -> str {{\n  let t = s + s\n{lines}  s\n}}\n")
    });
    doubles("returns with defers in branches", |n| {
        let lines = lines(n, &|k| {
            format!("  if n > {k} {{ defer log.info(s) if n == {k} {{ return s + t }} }}\n")
        });
        format!("fn it(n: int, s: str) -> str {{\n  let t = s + s\n{lines}  s\n}}\n")
    });
    doubles("variables of defers with ways out", |n| {
        let lines = lines(n, &|k| {
            let way = ["break", "continue", "return v0"][k % 3];
            format!(
                "  var v{k} = x\n  defer log.info(v{k})\n  v{k} += s\n  if v{k} == s {{ {way} }}\n"
            )
        });
        format!("fn it(xs: [str], s: str) -> str {{ for x in xs {{\n{lines}}} s }}\n")
    });
    doubles("returns in operands with marks", |n| {
        let returns = lines(n, &|k| format!("  if n == {k} {{ return n }}\n"));
        let open = "{ write_row(\"a\")\n".repeat(20);
        let close = " } catch _ => 0".repeat(20);
        format!("fn it(n: int) -> int {{ {open}{returns} n{close} }}\n")
    });
    doubles("arms for errors and faults", |n| {
        let arms = lines(n, &|k| {
            format!("  Gone(message) | Fault(message) if n == {k} => message.len(),\n")
        });
        format!("fn it(n: int) -> int {{ risky(n) catch {{\n{arms}}} }}\n{errors}")
    });
    doubles("catches in a row", |n| {
        let all = lines(n, &|k| {
            format!("  sum += risky(n - {k}) catch {{ Gone => {k}, Fault => {{ return sum }} }}\n")
        });
        format!("fn it(n: int) -> int {{ var sum = 0\n{all} sum }}\n{errors}")
    });
    // As code over registers, and as entries of lists.
    for (open, close) in [
        ("defer { log.info(s) ", " }"),
        ("defer { if s != \"\" { log.info(s) ", " } }"),
    ] {
        let defers = |n: usize| {
            let (open, close) = (open.repeat(n), close.repeat(n));
            let text = format!("fn it(s: str) {{ {open}{close} }}\n");
            lowered(&text, programs::program).0
        };
        let sizes = [defers(20), defers(40)];
        assert!(sizes[1] * 10 <= sizes[0] * 22, "{open}: {sizes:?}");
    }
}

/// How long a chain is, in nodes. [`functions`] and the builder take less than a
/// tenth of a millisecond for each in a debug build.
const LONG: usize = 100_000;

/// A chain is lowered in little stack, and in a time that grows with it.
fn is_deep(name: &str, text: impl Fn(usize) -> String) {
    is_linear(name, LONG, programs::plain_program, text);
}

/// Eight times as much takes some eight times as long, and not 64 times. Other
/// work of the machine can make one run slow, so there are three.
fn is_linear(
    name: &str,
    size: usize,
    program: fn(&'static str, &str) -> Fixture,
    text: impl Fn(usize) -> String,
) {
    let mut seen = Vec::new();
    for _ in 0..3 {
        let (_, short) = lowered(&text(size / 8), program);
        let (code, long) = lowered(&text(size), program);
        assert!(code > size, "{name}: {code}");
        if long < (short * 24).max(Duration::from_millis(500)) {
            return;
        }
        seen.push((short, long));
    }
    panic!("{name}: {seen:?}");
}

/// Whether a `catch` is a savepoint hangs on all that is in its operand, and that
/// is looked at once for all those around it.
#[test]
fn operands_in_operands_take_linear_time() {
    for (name, call) in [
        ("operands that do not wait", "s.len()"),
        ("operands that wait", "fetch(s)"),
        ("operands that send", "write_row(s)"),
    ] {
        is_linear(name, 2_000, programs::program, |n| {
            let open = format!("{{ {call}\n ").repeat(n);
            let close = " } catch _ => 1".repeat(n);
            format!("fn it(n: int, s: str) -> int {{ {open}n{close} }}\n")
        });
    }
}

/// What the functions of a program do is found once, not for each `catch`.
#[test]
fn a_catch_in_each_function_takes_linear_time() {
    is_linear("functions with a catch", 1_000, programs::program, |n| {
        let mut text = String::from("fn all(s: str) -> int { 0");
        for k in 0..n {
            write!(text, " + f{k}(s)").expect("a string takes everything");
        }
        text.push_str(" }\n");
        for k in 0..n {
            let one = "(s: str) -> int { write_row(s) catch _ => 1 }";
            writeln!(text, "fn f{k}{one}").expect("a string takes everything");
        }
        text
    });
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
fn chains_of_several_kinds_need_no_stack() {
    let steps = [" + n.v", " + (b ?? n.v)", " + one(n.v)", " + n.next!.v"];
    is_deep("+, ??, a call and .f", |n| {
        let chain: String = steps.iter().cycle().take(n / 4).copied().collect();
        let types = "type N { next: N?, v: int }";
        let one = "fn one(a: int) -> int { a }";
        format!("{types}\nfn it(n: N, b: int?) -> int {{ 1{chain} }}\n{one}\n")
    });
    is_deep("&& with names", |n| {
        let more: String = (0..n / 4)
            .map(|k| format!(" && r is {{ a: x{k} }}"))
            .collect();
        let types = "type R { a: int }";
        format!("{types}\nfn it(r: R) -> int {{ if r is {{ a: x }}{more} {{ x }} else {{ 0 }} }}\n")
    });
    let steps = [" && a == b", " || !(a is null)", " && a in [b]"];
    is_deep("&&, || and !", |n| {
        let chain: String = steps.iter().cycle().take(n / 4).copied().collect();
        format!("fn it(a: int?, b: int?) -> bool {{ true{chain} }}\n")
    });
}

/// What is wrong at the bottom of a chain is found, and the chain is given up
/// without a stack for it.
#[test]
fn a_defect_in_the_depth() {
    let text = format!(
        "fn it(a: int) -> int {{ {{ break 1 }}{} }}\n",
        " + a".repeat(LONG)
    );
    let fixture = on_stack(6 << 30, || programs::plain_program("sizes", &text));
    let library = programs::library(&fixture);
    let calls = Calls::new(&fixture.program, &library);
    on_stack(STACK, || {
        let mut image = ImageBuilder::new([0; 32]);
        let mut whole = programs::lowering(&fixture, &calls, &mut image);
        let error = functions(&mut whole).expect_err("a way out of no loop");
        assert!(
            error.to_string().contains("a way out of no loop"),
            "{error}"
        );
    });
}

#[test]
fn fields_are_found_by_their_names() {
    let names =
        |n: usize, field: &dyn Fn(usize) -> String| -> String { (0..n).rev().map(field).collect() };
    let record = |n: usize| {
        let fields: String = (0..n).map(|k| format!("f{k}: str, ")).collect();
        format!("type R {{ {fields} }}\n")
    };
    is_linear("a record", 16_000, programs::program, |n| {
        let given = names(n, &|k| format!("f{k}: s, "));
        format!("fn it(s: str) -> R {{ {{ {given} }} }}\n{}", record(n))
    });
    is_linear("a spread", 16_000, programs::program, |n| {
        let given = names(n / 2, &|k| format!("f{}: s, ", 2 * k));
        format!(
            "fn it(s: str, r: R) -> R {{ {{ ...r, {given} }} }}\n{}",
            record(n)
        )
    });
    is_linear("a pattern", 16_000, programs::program, |n| {
        let bound = names(n, &|k| format!("f{k}, "));
        format!(
            "fn it(r: R) -> str {{ let {{ {bound} }} = r f0 }}\n{}",
            record(n)
        )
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
        ("{ for x in 0..a { ", " } a }"),
        ("{ while a > 1 { ", " } a }"),
        ("{ var b = [a] b[0] += ", " b[0] }"),
        ("two(a, ", ")"),
        ("if a in [", "] { a } else { a }"),
        ("\"{", "}\".len()"),
        ("[", "][0]"),
    ] {
        let (open, close) = (open.repeat(n), close.repeat(n));
        let text = format!(
            "fn it(a: int) -> int {{ {open}a{close} }}\nfn one(f: () -> int) -> int {{ f() }}
fn two(a: int, b: int) -> int {{ a - b }}\n"
        );
        lowered(&text, programs::program);
    }
}

/// The same for what handles failures, one in another and mixed.
#[test]
fn handlers_need_no_stack() {
    let n = 500;
    let mixed = (
        "{ require a > 0 else { defer { let b = one(a) catch { Gone => ",
        " , Fault => 1 } log.info(\"{b}\") } \"none\" } a }",
    );
    for (open, close) in [
        ("{ one(", ") } catch _ => a"),
        (
            "one(a) catch { Gone => ",
            ", Fault(name) | Late(name) if name == \"a\" => 1 }",
        ),
        ("{ require a > 1 else Gone()\n ", " } catch _ => a"),
        ("one(a) catch { Gone => { require a > 1\n ", " } }"),
        ("{ defer { one(", ") } a }"),
        (
            "{ if a > 1 { defer { var b = one(a) defer log.info(\"{b}\") b += ",
            " } } a }",
        ),
        (
            "{ for x in 0..a { defer log.info(\"{x}\") if x == ",
            " { return x } } a }",
        ),
        (
            "{ for x in 0..a { var b = x defer { b += { ",
            " } } log.info(\"{b}\") } a }",
        ),
        ("{ write_row(\"a\")\n ", " } catch { Late => a }"),
        ("{ throw { defer log.info(\"a\") made(", ") } }"),
        ("{ while (one(", ") catch _ => a) > 1 { break } a }"),
        (
            "one(a) catch { Gone if (one(",
            ") catch _ => 1) > 0 => 1, Fault => 2 }",
        ),
        (
            "{ defer { parallel { let b = one(",
            ") let c = 1 } log.info(\"{b}\") } a }",
        ),
        mixed,
    ] {
        let (open, close) = (open.repeat(n), close.repeat(n));
        let text = format!(
            "fn it(a: int) -> int {{ {open}a{close} }}\nerror Gone -> 410\nerror Late -> 503
fn one(a: int) -> int {{ if a > 7 {{ throw Gone() }} a }}\nfn made(a: int) -> Gone {{ Gone() }}\n"
        );
        lowered(&text, programs::program);
    }
}
