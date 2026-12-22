//! Size: trees a million nodes deep, and the time that a long text takes.

use std::hint::black_box;
use std::time::{Duration, Instant};

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::fmt::{format_root, same};
use ryo_syntax::tree::{GreenBuilder, SyntaxNode};

use super::grammar;

/// How deep the trees are.
const DEEP: usize = 1_000_000;

/// How long either may take, in a build that is not optimised, on a machine
/// that has other things to do.
const PATIENCE: Duration = Duration::from_secs(120);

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

/// Code and markup as programs have them, formatted already.
pub const PROGRAM: &str = r#"use shop.pricing
use shop.stock.{ stock_level, reserve }

/// What a customer pays for one line of an order, before any voucher.
type LinePrice {
  sku: str
  quantity: int
  unit: decimal
  currency: str
}

enum Shipping { standard, express(hours: int), pickup(store: str) }

error TooUrgent(order: id<Order>, limit: int) -> 422

pub fn line_total(line: LinePrice, rate: decimal = 0.20) -> decimal {
  // Rounding happens once, on the whole order.
  let net = line.unit * line.quantity
  return net + net * rate
}

fn choose_shipping(order: Order, now: time) -> Shipping? {
  if order.lines.is_empty() || order.cancelled { return null }
  let weight = order.lines.map { it.weight * it.quantity }.sum()
  var best = Shipping.standard
  for store, i in order.nearby_stores {
    if i >= 3 && weight < 20.5 { break }
    if store.open_until - now > 90m { best = Shipping.pickup(store: store.name) }
  }
  return match order.priority {
    0 | 1 => best
    2..5 => Shipping.express(hours: 24)
    _ => throw TooUrgent(order.id, limit: 5)
  }
}

table Order {
  reference: str(1..40) unique
  customer: User cascade
  placed_at: time = now()
  total: decimal
  index(placed_at, customer)
}

post "/orders" (input: NewOrder, user: User) with { timeout: 5s } {
  require input.lines.length <= 100 else TooLong(limit: 100)
  let lines = input.lines.map(l => { sku: l.sku, quantity: l.quantity, total: line_total(l) })
  let order = Order.insert({ customer: user.id, lines: lines, total: 0.00 })
  defer audit.record("order.created {order.id}", order.id, retries: 3)
  return order?.reload() ?? throw NotFound("order")
}

let page = <main class="layout" id="orders">
  <h1>Your orders</h1>
  <p class="lead">
    Everything you bought in the last twelve months, the newest first. Orders that have not
    left the warehouse yet can still be changed or cancelled; for the others, write to us
    &amp; we will see what we can do.
  </p>
  <!-- One card for each order; the list is paged on the server. -->
  {for order in orders {
      <OrderCard id={order.id} class="order {order.status}" on:open={open_order}>
        <a href="/orders/{order.id}">Order {order.id}, placed on {order.placed_at.date()}</a>
        <img src={order.preview} alt="" width="64" height="64" loading="lazy">
        <span class="total">{order.total} {order.currency}</span>
      </OrderCard>
  }}
  <footer>Questions? Our team answers from Monday to Friday, 9 a.m. to 6 p.m.<br />
    Write to <a href="mailto:help@shop.example">help@shop.example</a>.</footer>
</main>

"#;

/// A program of at least `len` bytes.
fn long(len: usize) -> String {
    PROGRAM.repeat(len.div_ceil(PROGRAM.len()))
}

/// The shortest time that `format_root` takes for `text`, in a few runs.
fn time(text: &str, runs: usize) -> Duration {
    let root = grammar::parse(text);
    let run = || {
        let start = Instant::now();
        black_box(format_root(black_box(&root))).expect("a program without an error");
        start.elapsed()
    };
    (0..runs).map(|_| run()).min().expect("a run")
}

#[test]
fn the_long_program_is_formatted_already() {
    assert_eq!(
        super::check::format(PROGRAM),
        PROGRAM.trim_end().to_owned() + "\n"
    );
}

/// The floor of the plan, for a file whose tree is there. Only an optimised
/// build can reach it:
/// `cargo test --release -p ryo-syntax --test fmt -- --ignored --nocapture`.
#[test]
#[ignore = "long: 4 MiB, many times; a release build with --ignored"]
fn speed() {
    const MIB: usize = 1024 * 1024;
    const FLOOR: f64 = 20.0;
    let speed = |what: &str, text: &str| {
        let took = time(text, 10);
        let speed = text.len() as f64 / MIB as f64 / took.as_secs_f64();
        println!(
            "{what}: {} bytes in {took:.3?}, {speed:.1} MiB/s",
            text.len()
        );
        speed
    };
    let quarter = speed("a program", &long(MIB));
    let whole = speed("a program", &long(4 * MIB));
    // The same with nothing where the layout has it.
    let flat = speed("one to lay out", &long(4 * MIB).replace("\n  ", "\n"));
    assert!(
        whole >= FLOOR && flat >= FLOOR,
        "{whole:.1} and {flat:.1} MiB/s"
    );
    // Four times the text takes four times as long, with room for caches that
    // it no longer fits into. Were it the square, it would take sixteen.
    let grows = |what: &str, quarter: f64, whole: f64| {
        assert!(
            whole * 2.0 >= quarter,
            "{what}: {whole:.1} MiB/s, but {quarter:.1} for a quarter"
        );
    };
    grows("a program", quarter, whole);
    // One item as long as the file, of the shortest tokens there are. What is
    // printed entry by entry is as fast as many items.
    let lists = [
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
    ];
    // One expression is measured as a whole before any of it is printed.
    let wholes = [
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
    let lists = lists.map(|shape| (shape, FLOOR));
    let wholes = wholes.map(|shape| (shape, 0.0));
    for ((what, first, entry, last), floor) in lists.into_iter().chain(wholes) {
        let text = |len: usize| format!("{first}{}{last}", entry.repeat(len / entry.len()));
        let quarter = speed(what, &text(MIB));
        let whole = speed(what, &text(4 * MIB));
        assert!(whole >= floor, "{what}: {whole:.1} MiB/s");
        grows(what, quarter, whole);
    }
}
