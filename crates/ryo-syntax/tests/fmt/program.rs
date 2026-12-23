//! The program that the speed of the formatter is measured with, by `limits`
//! and by `benches/fmt.rs`.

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

/// A program of many items, of at least `len` bytes, formatted already.
pub fn long(len: usize) -> String {
    PROGRAM.repeat(len.div_ceil(PROGRAM.len()))
}

/// The same with no line indented as the layout has it.
pub fn to_lay_out(len: usize) -> String {
    long(len).replace("\n  ", "\n")
}
