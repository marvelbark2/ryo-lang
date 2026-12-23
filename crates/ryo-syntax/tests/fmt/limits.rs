//! Size: trees a million nodes deep, and the time that a long text takes.

use std::hint::black_box;
use std::time::{Duration, Instant};

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::fmt::{format_root, same};
use ryo_syntax::tree::{GreenBuilder, SyntaxNode};

use super::grammar;
use super::program::{PROGRAM, long, to_lay_out};

/// How deep the trees are.
const DEEP: usize = 1_000_000;

/// How long either may take, in a build that is not optimised, on a machine
/// that has other things to do.
const PATIENCE: Duration = Duration::from_secs(120);

/// How often a text is timed anew, and how long after the last time.
const ROUNDS: usize = 4;
const PAUSE: Duration = Duration::from_millis(500);

/// How long the runs may take together: those of the programs that are to be
/// fast, those of a text that is only not to grow too fast, and all of them. A
/// good result ends them long before.
const FOR_SPEED: Duration = Duration::from_secs(25);
const FOR_GROWTH: Duration = Duration::from_secs(5);
const FOR_ALL: Duration = Duration::from_secs(50);

/// A `let` whose value `value` builds.
fn a_let(value: impl FnOnce(&mut GreenBuilder)) -> SyntaxNode {
    let mut builder = GreenBuilder::new();
    builder.start_node(K::PROGRAM);
    builder.start_node(K::ITEM);
    builder.start_node(K::LET_DECL);
    builder.token(K::LET_KW, "", "let");
    builder.token(K::LOWER, "  ", "a");
    builder.token(K::EQ, "", "=");
    value(&mut builder);
    builder.finish_node();
    builder.finish_node();
    builder.token(K::EOF, "", "");
    builder.finish_node();
    SyntaxNode::new_root(builder.finish())
}

/// `levels`, each of which `open` begins and `close` ends, around a `b` of
/// kind `core`.
fn nested(
    core: K,
    levels: usize,
    open: fn(&mut GreenBuilder),
    close: fn(&mut GreenBuilder),
) -> SyntaxNode {
    a_let(|builder| {
        for _ in 0..levels {
            open(builder);
        }
        builder.token(core, "", "b");
        for _ in 0..levels {
            close(builder);
        }
    })
}

/// Formats a deep tree on a stack of a few pages: whatever recurses over it
/// would need a hundred times as much.
fn deep(tree: fn() -> SyntaxNode, look: fn(&str)) {
    let run = move || {
        let tree = tree();
        let start = Instant::now();
        let out = format_root(&tree).expect("a tree without an error");
        same(&tree, &tree).expect("a tree is the same as itself");
        assert!(start.elapsed() < PATIENCE, "{:?}", start.elapsed());
        look(&out);
    };
    let thread = std::thread::Builder::new().stack_size(256 * 1024);
    thread
        .spawn(run)
        .expect("a thread")
        .join()
        .expect("no panic");
}

#[test]
fn operators_to_the_left() {
    let tree = || {
        nested(
            K::LOWER,
            DEEP,
            |b| b.start_node(K::ADDITIVE),
            |b| {
                b.token(K::PLUS, "", "+");
                b.token(K::LOWER, "", "c");
                b.finish_node();
            },
        )
    };
    deep(tree, |out| {
        assert!(out.starts_with("let a = b +\n  c +\n  c +\n"));
        assert_eq!(out.lines().count(), DEEP + 1);
    });
}

#[test]
fn operators_to_the_right() {
    let tree = || {
        nested(
            K::LOWER,
            DEEP,
            |b| {
                b.start_node(K::COALESCE);
                b.token(K::LOWER, "", "c");
                b.token(K::QUESTION_QUESTION, "", "??");
            },
            GreenBuilder::finish_node,
        )
    };
    deep(tree, |out| {
        assert!(out.starts_with("let a = c\n  ?? c\n  ?? c\n"));
        assert_eq!(out.lines().count(), DEEP + 1);
    });
}

#[test]
fn a_chain() {
    let tree = || {
        nested(
            K::LOWER,
            DEEP / 2,
            |b| {
                b.start_node(K::POSTFIX);
                b.start_node(K::POSTFIX);
            },
            |b| {
                b.token(K::DOT, "", ".");
                b.token(K::LOWER, "", "c");
                b.finish_node();
                b.start_node(K::CALL_ARGS);
                b.token(K::L_PAREN, "", "(");
                b.token(K::R_PAREN, "", ")");
                b.finish_node();
                b.finish_node();
            },
        )
    };
    deep(tree, |out| {
        assert!(out.starts_with("let a = b.c()\n  .c()\n  .c()\n"));
        assert_eq!(out.lines().count(), DEEP / 2);
    });
}

#[test]
fn unary_operators() {
    let tree = || {
        nested(
            K::LOWER,
            DEEP,
            |b| {
                b.start_node(K::UNARY);
                b.token(K::BANG, "", "!");
            },
            GreenBuilder::finish_node,
        )
    };
    deep(tree, |out| {
        assert_eq!(out.len(), "let a = b\n".len() + DEEP)
    });
}

#[test]
fn elements() {
    let tree = || {
        nested(
            K::TEXT,
            DEEP,
            |b| {
                b.start_node(K::ELEMENT);
                b.token(K::TAG_START, "", "<");
                b.token(K::HTML_NAME, "", "i");
                b.token(K::TAG_END, " ", ">");
            },
            |b| {
                b.token(K::END_TAG_START, "", "</");
                b.token(K::HTML_NAME, "", "i");
                b.token(K::TAG_END, "\n", ">");
                b.finish_node();
            },
        )
    };
    // All on one line, which only the start tags could break, and they hold
    // nothing.
    deep(tree, |out| {
        assert_eq!(out.len(), "let a = b\n".len() + 7 * DEEP)
    });
}

#[test]
fn parentheses() {
    // Each level is indented further, so the text grows with the square of
    // the depth, and no more than that. The parser stops at 512 levels.
    const LEVELS: usize = 2000;
    let tree = || {
        nested(
            K::LOWER,
            LEVELS,
            |b| {
                b.start_node(K::PRIMARY);
                b.token(K::L_PAREN, "", "(");
            },
            |b| {
                b.token(K::R_PAREN, "", ")");
                b.finish_node();
            },
        )
    };
    deep(tree, |out| {
        assert!(out.starts_with("let a = (\n  (\n    (\n"));
        assert!(out.ends_with("\n    )\n  )\n)\n"));
        assert!(out.len() < 2 * LEVELS * LEVELS + 10 * LEVELS);
    });
}

/// The shortest time that `format_root` takes for each of `texts`. Other work on
/// the machine can slow all of a few runs down, so if `good` does not accept
/// them, there are more after a pause: [`ROUNDS`] times `runs` at most, and only
/// the first of them begins later than `until`.
fn times<const N: usize>(
    texts: [&str; N],
    runs: usize,
    until: Instant,
    good: impl Fn([Duration; N]) -> bool,
) -> [Duration; N] {
    let roots = texts.map(grammar::parse);
    let mut best = [Duration::MAX; N];
    for round in 0..ROUNDS {
        if round > 0 {
            std::thread::sleep(PAUSE);
        }
        for run in 0..runs {
            if (round, run) != (0, 0) && Instant::now() > until {
                return best;
            }
            for (root, best) in roots.iter().zip(&mut best) {
                let start = Instant::now();
                black_box(format_root(black_box(root))).expect("a program without an error");
                *best = start.elapsed().min(*best);
            }
        }
        if good(best) {
            break;
        }
    }
    best
}

#[test]
fn the_long_program_is_formatted_already() {
    assert_eq!(
        super::check::format(PROGRAM),
        PROGRAM.trim_end().to_owned() + "\n"
    );
}

/// The time grows as the length does, and a program of many items is formatted
/// at the floor of the plan or faster once its tree is there. Only an optimised
/// build can reach that floor, and only there it is asked for:
/// `cargo test --release -p ryo-syntax --test fmt -- --ignored --nocapture`.
///
/// The best of the runs counts, for other work slows some of them down.
#[test]
#[ignore = "long: up to 4 MiB, many times; a release build with --ignored"]
fn speed() {
    const MIB: usize = 1024 * 1024;
    const FLOOR: f64 = if cfg!(debug_assertions) { 0.0 } else { 20.0 };
    let speed = |text: &str, took: Duration| text.len() as f64 / MIB as f64 / took.as_secs_f64();
    let print = |what: &str, text: &str, took: Duration| {
        let (len, speed) = (text.len(), speed(text, took));
        println!("{what}: {len} bytes in {took:.3?}, {speed:.1} MiB/s");
    };
    let start = Instant::now();
    let until = |limit: Duration| (Instant::now() + limit).min(start + FOR_ALL);
    // Four times the text takes four times as long, with room for caches that
    // it no longer fits into. Were it the square, it would take sixteen.
    let grows = |quarter: Duration, whole: Duration| whole <= quarter * 8;

    let texts = [long(MIB), long(4 * MIB), to_lay_out(4 * MIB)];
    let texts = texts.each_ref().map(String::as_str);
    let good = |took: [Duration; 3]| {
        let fast = |i: usize| speed(texts[i], took[i]) >= FLOOR;
        fast(1) && fast(2) && grows(took[0], took[1])
    };
    let took = times(texts, 10, until(FOR_SPEED), good);
    print("a program", texts[0], took[0]);
    print("a program", texts[1], took[1]);
    print("one to lay out", texts[2], took[2]);
    assert!(
        good(took),
        "below {FLOOR} MiB/s, or it grows faster than the length"
    );

    // One item as long as the file, of the shortest tokens there are. Nobody
    // writes such a file, so no speed is asked for, only that
    // the time does not grow faster than the length. They are shorter than the
    // programs and timed less often: all of a long expression is held in memory
    // at once, some two hundred times its text, and the allocator keeps part of
    // that from one run to the next.
    let shapes = [
        // These are printed entry by entry.
        ("one function", "fn f() {\n", "  a(b, c.d) + e\n", "}\n"),
        ("one list", "let a = [\n", "  a(b, c.d) + e,\n", "]\n"),
        ("one record", "let a = {\n", "  b: c(d) + e\n", "}\n"),
        (
            "one match",
            "let a = match b {\n",
            "  C(d) => e + f\n",
            "}\n",
        ),
        ("one table", "table T {\n", "  a: int = b + c\n", "}\n"),
        // These are measured as a whole before any of it is printed.
        ("one sum", "let a = b", " +\n  b(c)", "\n"),
        ("one chain", "let a = b", "\n  .c(d, e)", "\n"),
        (
            "one block in a call",
            "let a = b(c => {\n",
            "  a(b) + e\n",
            "})\n",
        ),
        (
            "one element",
            "let a = <p>\n",
            "  <i>{b(c)}</i>\n",
            "</p>\n",
        ),
        ("one tag", "let a = <p\n", "  b={c(d)}\n", "/>\n"),
        (
            "many nests",
            "let a = b",
            " +\n  ((((((((((c))))))))))",
            "\n",
        ),
    ];
    for (what, first, entry, last) in shapes {
        let text = |len: usize| format!("{first}{}{last}", entry.repeat(len / entry.len()));
        let (quarter, whole) = (text(MIB / 8), text(MIB / 2));
        let took = times([&quarter, &whole], 3, until(FOR_GROWTH), |took| {
            grows(took[0], took[1])
        });
        print(what, &quarter, took[0]);
        print(what, &whole, took[1]);
        assert!(
            grows(took[0], took[1]),
            "{what} grows faster than its length"
        );
    }
}
