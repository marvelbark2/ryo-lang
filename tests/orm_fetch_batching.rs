//! Regression test for batched relation resolution in GraphQL-style fetch
//! blocks (crates/ryo-runtime/src/exec/fetch.rs). A fetch over a collection must
//! load each selected relation **once across all rows** (one `… WHERE fk IN (…)`)
//! and still map/group every row to its *own* related data — i.e. kill the N+1
//! without corrupting the result. These assertions fail if batching either
//! regresses to per-row queries (still correct, just slow — not caught here) or,
//! worse, mis-maps rows to the wrong parent (which the per-parent checks below
//! would catch).

mod common;
use common::*;

use serde_json::Value as JsonValue;

/// Seed a file-backed SQLite DB the server will open via its `database { }` block.
/// (`:memory:` can't be shared across the seed and server connections, so we use
/// a real file in the test's temp dir.)
async fn seed(path: &str) {
    use ryo::runtime::value::Value;
    let db = ryo_db::sqlite::call("__sqlite_open", &[Value::str(path), Value::number(1.0)])
        .await
        .expect("__sqlite_open returned Some")
        .expect("open ok");
    let stmts = [
        "CREATE TABLE users (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT)",
        "CREATE TABLE products (id INTEGER PRIMARY KEY AUTOINCREMENT, name TEXT, price REAL)",
        "CREATE TABLE orders (id INTEGER PRIMARY KEY AUTOINCREMENT, total REAL, status TEXT, user_id INTEGER, created_at TEXT)",
        "CREATE TABLE items (id INTEGER PRIMARY KEY AUTOINCREMENT, qty INTEGER, order_id INTEGER, product_id INTEGER)",
        "INSERT INTO users (name) VALUES ('alice'),('bob')",
        "INSERT INTO products (name,price) VALUES ('widget',9.99),('gadget',19.5)",
        // orders 1 & 2 -> alice (id 1); order 3 -> bob (id 2)
        "INSERT INTO orders (total,status,user_id,created_at) VALUES (29.49,'paid',1,'2026-01-01'),(19.5,'paid',1,'2026-02-01'),(9.99,'completed',2,'2026-01-15')",
        // order 1 -> widget + gadget; order 2 -> gadget; order 3 -> widget
        "INSERT INTO items (qty,order_id,product_id) VALUES (2,1,1),(1,1,2),(1,2,2),(1,3,1)",
    ];
    for sql in stmts {
        let stmt = ryo_db::sqlite::call("__sqlite_prepare", &[db.clone(), Value::str(sql)])
            .await
            .expect("prepare Some")
            .expect("prepare ok");
        ryo_db::sqlite::call("__sqlite_run", &[stmt, Value::list(vec![])])
            .await
            .expect("run Some")
            .expect("run ok");
    }
    drop(db); // close the seed connection before the server opens the file
}

const RYO_SRC: &str = r#"
database { url: "__DB__" }

struct Product {
  id: num, name: str, price: num
  model { table "products"  id => primary_key auto_increment  cache { ttl 1h } }
}
struct Item {
  id: num, qty: num, order_id: num, product_id: num
  model {
    table "items"
    id         => primary_key auto_increment
    product    => belongs_to(Product, "product_id")
    cache { ttl 1h }
  }
}
struct Order {
  id: num, total: num, status: str, user_id: num, created_at: str
  model {
    table "orders"
    id      => primary_key auto_increment
    user    => belongs_to(User, "user_id")
    items   => has_many(Item, "order_id")
    cache { ttl 1h }
  }
}
struct User {
  id: num, name: str
  model {
    table "users"
    id     => primary_key auto_increment
    orders => has_many(Order, "user_id")
    cache { ttl 1h }
  }
}

server {
  // belongs_to across a collection — each order must resolve to ITS OWN user.
  get "/orders" {
    let rows = Order.all(sort: "created_at") { total user { name } }
    return json(rows)
  }
  // nested has_many -> has_many -> belongs_to — grouped per parent.
  get "/u/{id}" {
    let u = User.find(to_number(id)) {
      name
      orders(sort: "created_at") { id total items { qty product { name } } }
    }
    return json(u)
  }
}
"#;

#[tokio::test]
async fn batched_fetch_maps_each_row_to_its_own_relations() {
    let dir = TestDir::new("orm_fetch_batch");
    let db_str = dir.abs("fetch.db").to_str().unwrap().to_string();
    seed(&db_str).await;

    let src = RYO_SRC.replace("__DB__", &db_str);

    with_server(&src, false, |addr| async move {
        // ── belongs_to batch: per-parent mapping ──
        let resp = send_http_request(addr, "GET", "/orders", &[], None).await;
        assert_eq!(resp.status, 200, "/orders status; body={}", resp.body);
        let orders: JsonValue = serde_json::from_str(&resp.body).expect("orders json");
        let arr = orders.as_array().expect("orders is an array");
        assert_eq!(arr.len(), 3, "expected 3 orders; body={}", resp.body);
        for o in arr {
            let total = o["total"].as_f64().expect("order total");
            let uname = o["user"]["name"].as_str().unwrap_or("");
            // The 9.99 order belongs to bob; everything else to alice. A naive
            // batch that gave every row the first user would fail this.
            if (total - 9.99).abs() < 1e-6 {
                assert_eq!(uname, "bob", "9.99 order -> bob; body={}", resp.body);
            } else {
                assert_eq!(uname, "alice", "other orders -> alice; body={}", resp.body);
            }
        }

        // ── nested has_many -> has_many -> belongs_to, grouped per parent ──
        let resp = send_http_request(addr, "GET", "/u/1", &[], None).await;
        assert_eq!(resp.status, 200, "/u/1 status; body={}", resp.body);
        let u: JsonValue = serde_json::from_str(&resp.body).expect("u json");
        assert_eq!(u["name"].as_str(), Some("alice"));
        let user_orders = u["orders"].as_array().expect("orders array");
        assert_eq!(user_orders.len(), 2, "alice has 2 orders; body={}", resp.body);
        for o in user_orders {
            let total = o["total"].as_f64().expect("total");
            let items = o["items"].as_array().expect("items array");
            let names: Vec<&str> = items
                .iter()
                .map(|it| it["product"]["name"].as_str().unwrap_or(""))
                .collect();
            if (total - 29.49).abs() < 1e-6 {
                // order 1: two items, widget + gadget — items must not bleed
                // across orders, and each product must resolve correctly.
                assert_eq!(items.len(), 2, "29.49 order has 2 items; body={}", resp.body);
                assert!(
                    names.contains(&"widget") && names.contains(&"gadget"),
                    "29.49 order products = {names:?}"
                );
            } else {
                // order 2: single gadget
                assert_eq!(items.len(), 1, "19.5 order has 1 item; body={}", resp.body);
                assert_eq!(names, vec!["gadget"], "19.5 order products");
            }
        }
    })
    .await;
}
