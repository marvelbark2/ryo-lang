//! The modal lexer (task T-FE-02): the speed of reading every token of at
//! least 1 MiB of code, of string literals, of markup, and of the three
//! mixed as a program mixes them.
//!
//! It enforces the floor of the plan: each of the four texts, timed after a
//! warm-up, must be read at 150 MiB/s or more on one core, or the binary
//! panics and `cargo bench` fails (the gate's `bench` job runs every
//! benchmark target).
//!
//! A text is read as the parser core reads it: a checkpoint before every
//! token, and each token in the context a grammar would choose. The contexts
//! are chosen before the clock starts (`tests/lex/support.rs`), so that the
//! lexer alone is timed.
//!
//! Run with `cargo bench -p ryo-syntax --bench lex`.

#![forbid(unsafe_code)]

#[path = "../tests/lex/support.rs"]
mod support;

use criterion::{Criterion, Throughput, criterion_group, criterion_main};
use ryo_syntax::SyntaxKind;
use ryo_syntax::lex::Lexer;
use ryo_syntax::token::{LexContext, TokenSource};
use std::hint::black_box;
use std::time::{Duration, Instant};

/// The least speed, in MiB of source per second on one core.
const FLOOR_MIB_PER_S: f64 = 150.0;

/// How long a text is read untimed before the floor is measured.
const WARM_UP: Duration = Duration::from_secs(1);

/// How many timed readings the floor takes the best of, after the warm-up.
const RUNS: usize = 100;

/// The least length of each text.
const LENGTH: usize = 1024 * 1024;

/// Declarations and statements, in the syntax of §3: names, words,
/// operators, numbers, short strings and comments. Not all of the names in
/// it are declared.
const CODE: &str = r#"
use shop.pricing
use shop.stock.{ stock_level, reserve }

/// What a customer pays for one line of an order, before any voucher.
type LinePrice { sku: str, quantity: int, unit: decimal, currency: str }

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
    let lines = input.lines.map(l => { sku: l.sku, quantity: l.quantity })
    let order = Order.insert({ customer: user.id, lines, total: 0.00 })
    defer audit.record("order.created", order.id, retries: 3)
    return order?.reload() ?? throw NotFound("order")
}
"#;

/// Literals of every kind, most with holes, as messages, queries and
/// commands have them.
const STRINGS: &str = r#"
let greeting = "Hello {user.first_name}, you have {inbox.unread} unread messages."
let mail = "
    Dear {customer.name},

    Your order {order.id} of {order.placed_at.date()} left our warehouse this morning.
    It holds {order.lines.length} articles and should reach you within {days} days.
    You can follow it at https://shop.example/orders/{order.id}/tracking at any time.

    Kind regards,
    the team
"
let recent = sql"
    select o.id, o.total, c.name as customer, count(l.id) as lines
    from orders o
    join customers c on c.id = o.customer_id
    left join order_lines l on l.order_id = o.id
    where o.placed_at > {since} and o.status = {status} and c.country = 'FR'
    group by o.id, c.name
    order by o.placed_at desc
    limit {page_size}
"
let path = "C:\\exports\\{year}\\report \"{title}\"\t(final)\n"
let words = re"^[a-z0-9]+(?:[-_.][a-z0-9]+)*@[a-z0-9-]+(?:\.[a-z0-9-]+)+$"
let nightly = cron"30 3 * * 1-5"
let license = 'Permission is granted, free of charge, to any person obtaining a copy of this
    software, to deal in it without restriction: {this is no hole} and \n is no escape.'
let archive = sh"tar --create --gzip --file {target} --directory {source} --exclude '*.tmp' ."
"#;

/// A page: elements, components, attributes, holes, text and a raw body.
const MARKUP: &str = r#"
let page = <main class="layout" id="orders">
    <style>
        .order { display: grid; grid-template-columns: 1fr auto; gap: 1rem; }
        .order > .total { font-variant-numeric: tabular-nums; text-align: right; }
    </style>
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
            {if order.can_cancel { <ui.Button kind='danger' disabled>Cancel this order</ui.Button> }}
        </OrderCard>
    }}
    <footer>Questions? Our team answers from Monday to Friday, 9 a.m. to 6 p.m.<br/>
        Write to <a href="mailto:help@shop.example">help@shop.example</a>.</footer>
</main>
"#;

/// `parts` in turn, up to [`LENGTH`] or a little more.
fn corpus(parts: &[&str]) -> String {
    let mut text = String::with_capacity(LENGTH + 8192);
    while text.len() < LENGTH {
        for part in parts {
            text.push_str(part);
        }
    }
    text
}

/// The context of each token of `text`, which must be well formed: errors
/// take other paths.
fn contexts(text: &str) -> Vec<LexContext> {
    let mut contexts = Vec::new();
    let tokens = support::tokens_by(text, |_, last| {
        let ctx = support::context_after(last, text);
        contexts.push(ctx);
        ctx
    });
    assert!(tokens.iter().all(|t| t.errors.is_empty()));
    contexts
}

/// Reads every token of `text` and returns how many there are.
fn read(text: &str, contexts: &[LexContext]) -> usize {
    let mut lexer = Lexer::new(text);
    let mut count = 0;
    for ctx in contexts {
        black_box(lexer.checkpoint());
        let token = black_box(lexer.next_token(*ctx));
        count += usize::from(token.kind != SyntaxKind::EOF);
    }
    count
}

/// Times the reading of `text` and panics below the floor: after
/// [`WARM_UP`], the best of [`RUNS`] counts, as in `benches/tree.rs`.
fn floor(name: &str, text: &str, contexts: &[LexContext]) {
    let warm = Instant::now();
    while warm.elapsed() < WARM_UP {
        black_box(read(black_box(text), contexts));
    }
    let mut best = f64::MAX;
    for _ in 0..RUNS {
        let start = Instant::now();
        black_box(read(black_box(text), contexts));
        best = best.min(start.elapsed().as_secs_f64());
    }
    let speed = text.len() as f64 / best / (1024.0 * 1024.0);
    let tokens = contexts.len() as f64;
    eprintln!(
        "lex: {name}: {} bytes, {:.1} bytes a token, {speed:.0} MiB/s, {:.1} ns a token \
         (floor {FLOOR_MIB_PER_S} MiB/s)",
        text.len(),
        text.len() as f64 / tokens,
        best * 1e9 / tokens
    );
    assert!(
        speed >= FLOOR_MIB_PER_S,
        "the lexer reads {name} at {speed:.1} MiB/s, below the floor of {FLOOR_MIB_PER_S}"
    );
}

fn reading(c: &mut Criterion) {
    let mut group = c.benchmark_group("lex");
    for (name, parts) in [
        ("code", &[CODE][..]),
        ("strings", &[STRINGS]),
        ("markup", &[MARKUP]),
        ("mixed", &[CODE, STRINGS, MARKUP]),
    ] {
        let text = corpus(parts);
        let contexts = contexts(&text);
        floor(name, &text, &contexts);
        group.throughput(Throughput::Bytes(text.len() as u64));
        group.bench_function(name, |b| b.iter(|| read(black_box(&text), &contexts)));
    }
    group.finish();
}

criterion_group!(benches, reading);
criterion_main!(benches);
