
# The issue: lastrowid - chunk_size + 1 is unreliable with AUTOINCREMENT
# Fix: use INSERT and then SELECT last N ids via rowid range

import sqlite3
import random
import time
import os

DB_PATH = "/Users/younesmasaoudi/projects/labs/learn-rust/ryo-lang/fetch_smoke.db"

N_PRODUCTS = 10_000
N_USERS = 5_000
N_ORDERS = 50_000
N_ITEMS_MAX = 10

STATUSES = ["pending", "paid", "completed", "cancelled", "refunded"]

PRODUCT_ADJECTIVES = ["Premium", "Basic", "Ultra", "Lite",
                      "Pro", "Classic", "Advanced", "Standard", "Deluxe", "Mini"]
PRODUCT_NOUNS = ["Widget", "Gadget", "Gizmo", "Device", "Module",
                 "Component", "Unit", "Kit", "Pack", "Set", "Bundle", "Box", "Case"]
FIRST_NAMES = ["Alice", "Bob", "Charlie", "Diana", "Eve", "Frank", "Grace", "Hank", "Iris",
               "Jack", "Karen", "Leo", "Mia", "Nate", "Olivia", "Paul", "Quinn", "Rachel", "Sam", "Tina"]
LAST_NAMES = ["Smith", "Jones", "Williams", "Brown", "Davis", "Miller", "Wilson",
              "Moore", "Taylor", "Anderson", "Thomas", "Jackson", "White", "Harris", "Martin"]

DDL = """
PRAGMA journal_mode=WAL;
PRAGMA wal_autocheckpoint=10000;
PRAGMA busy_timeout=10000;
PRAGMA cache_size=-64000;
PRAGMA synchronous=NORMAL;
PRAGMA foreign_keys=OFF;

CREATE TABLE IF NOT EXISTS products (
    id    INTEGER PRIMARY KEY AUTOINCREMENT,
    name  TEXT    NOT NULL,
    price REAL    NOT NULL
);
CREATE TABLE IF NOT EXISTS users (
    id   INTEGER PRIMARY KEY AUTOINCREMENT,
    name TEXT    NOT NULL
);
CREATE TABLE IF NOT EXISTS orders (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    total      REAL    NOT NULL DEFAULT 0,
    status     TEXT    NOT NULL DEFAULT 'pending',
    user_id    INTEGER NOT NULL,
    created_at TEXT    NOT NULL DEFAULT (datetime('now'))
);
CREATE TABLE IF NOT EXISTS items (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    qty        INTEGER NOT NULL DEFAULT 1,
    order_id   INTEGER NOT NULL,
    product_id INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_orders_user_id    ON orders(user_id);
CREATE INDEX IF NOT EXISTS idx_orders_status     ON orders(status);
CREATE INDEX IF NOT EXISTS idx_orders_created_at ON orders(created_at);
CREATE INDEX IF NOT EXISTS idx_items_order_id    ON items(order_id);
CREATE INDEX IF NOT EXISTS idx_items_product_id  ON items(product_id);
"""


def rand_product_name(used):
    while True:
        name = f"{random.choice(PRODUCT_ADJECTIVES)} {random.choice(PRODUCT_NOUNS)} {random.randint(100, 9999)}"
        if name not in used:
            used.add(name)
            return name


def rand_name():
    return f"{random.choice(FIRST_NAMES)} {random.choice(LAST_NAMES)}"


def rand_date():
    ts = time.time() - random.randint(0, 2*365*24*3600)
    return time.strftime("%Y-%m-%d %H:%M:%S", time.localtime(ts))


def seed(db_path):
    if os.path.exists(db_path):
        os.remove(db_path)

    conn = sqlite3.connect(db_path)
    cur = conn.cursor()
    print(f"[seed] Connected → {db_path}")
    cur.executescript(DDL)
    conn.commit()
    print("[seed] Schema ready")

    # ── Products ──────────────────────────────────────────────────────────
    used_names = set()
    products = [(rand_product_name(used_names), round(random.uniform(0.99, 999.99), 2))
                for _ in range(N_PRODUCTS)]
    cur.executemany(
        "INSERT INTO products (name, price) VALUES (?, ?)", products)
    conn.commit()
    cur.execute("SELECT id, price FROM products")
    products_map = {r[0]: r[1] for r in cur.fetchall()}
    product_ids = list(products_map.keys())
    print(f"[seed]   + {len(product_ids):,} products")

    # ── Users ─────────────────────────────────────────────────────────────
    users = [(rand_name(),) for _ in range(N_USERS)]
    cur.executemany("INSERT INTO users (name) VALUES (?)", users)
    conn.commit()
    cur.execute("SELECT id FROM users")
    user_ids = [r[0] for r in cur.fetchall()]
    print(f"[seed]   + {len(user_ids):,} users")

    # ── Orders + Items ────────────────────────────────────────────────────
    total_items_inserted = 0
    CHUNK = 500

    for chunk_start in range(0, N_ORDERS, CHUNK):
        chunk_size = min(CHUNK, N_ORDERS - chunk_start)

        # Insert orders, capture IDs via returning
        order_rows = [
            (0.0, random.choice(STATUSES), random.choice(user_ids), rand_date())
            for _ in range(chunk_size)
        ]
        order_ids = []
        for row in order_rows:
            cur.execute(
                "INSERT INTO orders (total, status, user_id, created_at) VALUES (?, ?, ?, ?)",
                row
            )
            order_ids.append(cur.lastrowid)

        # Build items
        item_rows = []
        order_totals = {}
        for oid in order_ids:
            n = random.randint(1, N_ITEMS_MAX)
            total = 0.0
            for _ in range(n):
                pid = random.choice(product_ids)
                qty = random.randint(1, 10)
                item_rows.append((qty, oid, pid))
                total += qty * products_map[pid]
            order_totals[oid] = round(total, 2)
            total_items_inserted += n

        cur.executemany(
            "INSERT INTO items (qty, order_id, product_id) VALUES (?, ?, ?)",
            item_rows
        )
        cur.executemany(
            "UPDATE orders SET total=? WHERE id=?",
            [(v, k) for k, v in order_totals.items()]
        )
        conn.commit()
        print(
            f"[seed]   orders {min(chunk_start+chunk_size, N_ORDERS):,}/{N_ORDERS:,}", end="\r")

    print(f"\n[seed]   + {N_ORDERS:,} orders, {total_items_inserted:,} items")

    # ── Final counts ──────────────────────────────────────────────────────
    print()
    print("[seed] ── Final counts ─────────────────────")
    for tbl in ("products", "users", "orders", "items"):
        cur.execute(f"SELECT COUNT(*) FROM {tbl}")
        print(f"[seed]   {tbl:12s}: {cur.fetchone()[0]:>8,}")

    conn.close()
    print("[seed] Done ✓")


seed(DB_PATH)
