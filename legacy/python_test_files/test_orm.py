#!/usr/bin/env python3
"""
Ryo ORM — Endpoint Test Suite
Uses: httpx (sync), rich (pretty output)
Install: pip install httpx rich
"""

import httpx
import sys
from rich.console import Console
from rich.table import Table
from rich import box

BASE_URL = "http://localhost:8080"
console = Console()

PASS = "[bold green]PASS[/]"
FAIL = "[bold red]FAIL[/]"
SKIP = "[bold yellow]SKIP[/]"

results = []   # (endpoint, test_name, status, detail)

# ── helpers ───────────────────────────────────────────────────────────────────


def get(path: str, expected_status: int = 200):
    try:
        r = httpx.get(f"{BASE_URL}{path}", timeout=10)
        return r
    except Exception as e:
        return None


def check(endpoint, name, condition, detail=""):
    status = PASS if condition else FAIL
    results.append((endpoint, name, status, detail))


def try_json(r):
    try:
        return r.json()
    except Exception:
        return None

# ── /orders/{id} ──────────────────────────────────────────────────────────────


def test_orders():
    ep = "/orders/{id}"

    # Happy path
    r = get("/orders/1")
    j = try_json(r) if r else None
    check(ep, "status 200 on /orders/1",          r and r.status_code == 200)
    check(ep, "response is object",                j and isinstance(j, dict))
    check(ep, "alias: field is 'state' not 'status'",
          j and "state" in j and "status" not in j,
          f"keys={list(j.keys()) if j else '—'}")
    check(ep, "has 'total' field",                 j and "total" in j)
    check(ep, "user.name present",
          j and isinstance(j.get("user"), dict) and "name" in j["user"])
    check(ep, "items is list",
          j and isinstance(j.get("items"), list))
    check(ep, "items[0].qty present",
          j and len(j.get("items", [])) > 0 and "qty" in j["items"][0])
    check(ep, "items[0].product.name present",
          j and len(j.get("items", [])) > 0
          and isinstance(j["items"][0].get("product"), dict)
          and "name" in j["items"][0]["product"])
    check(ep, "items[0].product.price present",
          j and len(j.get("items", [])) > 0
          and "price" in j["items"][0].get("product", {}))
    check(ep, "no 'status' field leaked (projection)",
          j and "status" not in j)
    check(ep, "no 'user_id' field leaked (projection)",
          j and "user_id" not in j)

    # Boundary — last record
    r2 = get("/orders/50000")
    check(ep, "status 200 on /orders/50000 (boundary)",
          r2 and r2.status_code == 200)

    # Non-existent
    r3 = get("/orders/99999999")
    check(ep, "404 or null on non-existent id",
          r3 and (r3.status_code == 404 or try_json(r3) is None or try_json(r3) == {}))

    # Invalid IDs
    r4 = get("/orders/0")
    check(ep, "graceful response on id=0",
          r4 and r4.status_code in (400, 404, 200))

    r5 = get("/orders/abc")
    check(ep, "graceful response on id=abc (to_number coercion)",
          r5 and r5.status_code in (400, 404, 422, 500))

    # Order with items=[] edge case
    # We can't guarantee which order has 0 items, so we scan a few
    items_never_null = True

    for oid in range(1, 51):
        rx = get(f"/orders/{oid}")
        jx = try_json(rx) if rx else None
        if jx and "items" in jx and jx["items"] is None:
            items_never_null = False
            break

    check(ep, "items is never null (always [] not null)",
          items_never_null, "scanned orders 1-50")

# ── /users/{id} ───────────────────────────────────────────────────────────────


def test_users():
    ep = "/users/{id}"

    r = get("/users/1")
    j = try_json(r) if r else None
    check(ep, "status 200 on /users/1",            r and r.status_code == 200)
    check(ep, "response is object",                j and isinstance(j, dict))
    check(ep, "has 'name' field",                  j and "name" in j)
    check(ep, "orders is list",
          j and isinstance(j.get("orders"), list))
    check(ep, "orders length <= 20 (first:20 cap)",
          j and len(j.get("orders", [])) <= 20,
          f"got {len(j.get('orders', [])) if j else '—'}")

    orders = j.get("orders", []) if j else []
    valid_statuses = {"completed", "paid"}
    check(ep, "all orders have status in [completed, paid]",
          all(o.get("status") in valid_statuses for o in orders),
          f"statuses={list({o.get('status') for o in orders})}")

    if len(orders) >= 2:
        dates = [o.get("created_at", "") for o in orders]
        check(ep, "orders sorted created_at DESC",
              dates == sorted(dates, reverse=True),
              f"first={dates[0]}, last={dates[-1]}")
    else:
        check(ep, "orders sorted created_at DESC", True, "SKIP — <2 orders")

    check(ep, "orders[0] has 'id' and 'total'",
          len(orders) == 0 or ("id" in orders[0] and "total" in orders[0]))
    check(ep, "orders[0].items is list",
          len(orders) == 0 or isinstance(orders[0].get("items"), list))

    items0 = orders[0].get("items", []) if orders else []
    check(ep, "items[0].product.name present (3-level deep)",
          len(items0) == 0 or (
              isinstance(items0[0].get("product"), dict)
              and "name" in items0[0]["product"]
          ))

    # Non-existent user
    r2 = get("/users/99999999")
    check(ep, "404 or null on non-existent user",
          r2 and (r2.status_code == 404 or try_json(r2) is None))

    # User with 0 matching orders
    # Find a user whose orders are all pending/cancelled
    found_empty_orders = False
    for uid in range(1, 101):
        rx = get(f"/users/{uid}")
        jx = try_json(rx) if rx else None
        if jx and jx.get("orders") == []:
            found_empty_orders = True
            break
    check(ep, "orders:[] returns [] not null",
          found_empty_orders, "scanned users 1-100")

    # Cache: hit same endpoint twice, both must succeed
    r_a = get("/users/2")
    r_b = get("/users/2")
    check(ep, "ttl:30s — two rapid hits both 200",
          r_a and r_b
          and r_a.status_code == 200
          and r_b.status_code == 200)

# ── /paid ─────────────────────────────────────────────────────────────────────


def test_paid():
    ep = "/paid"

    r = get("/paid")
    j = try_json(r) if r else None
    check(ep, "status 200",                        r and r.status_code == 200)
    check(ep, "response is array",                 isinstance(j, list))
    check(ep, "length <= 10 (first:10 cap)",
          isinstance(j, list) and len(j) <= 10,
          f"got {len(j) if isinstance(j, list) else '—'}")
    check(ep, "all items status == 'paid'",
          isinstance(j, list) and all(i.get("status") == "paid" for i in j),
          f"statuses={list({i.get('status') for i in j}) if isinstance(j, list) else '—'}")

    if isinstance(j, list) and len(j) >= 2:
        dates = [i.get("created_at", "") for i in j]
        check(ep, "sorted created_at DESC",
              dates == sorted(dates, reverse=True))
    else:
        check(ep, "sorted created_at DESC", True, "SKIP — <2 results")

    check(ep, "each item has user.name",
          isinstance(j, list) and all(
              isinstance(i.get("user"), dict) and "name" in i["user"]
              for i in j
          ))
    check(ep, "no 'user_id' field leaked (projection)",
          isinstance(j, list) and all("user_id" not in i for i in j))
    check(ep, "no 'id' field present (not selected)",
          isinstance(j, list) and all("id" not in i for i in j))

# ── /recent/{uid} ─────────────────────────────────────────────────────────────


def test_recent():
    ep = "/recent/{uid}"

    uid = 1
    r = get(f"/recent/{uid}")
    j = try_json(r) if r else None
    check(ep, f"status 200 on /recent/{uid}",      r and r.status_code == 200)
    check(ep, "response is array",                 isinstance(j, list))
    check(ep, f"all rows have user_id == {uid}",
          isinstance(j, list) and all(i.get("user_id") == uid for i in j),
          "note: user_id may be projected out")
    check(ep, "each row has 'total'",
          isinstance(j, list) and all("total" in i for i in j))
    check(ep, "each row has user.name",
          isinstance(j, list) and all(
              isinstance(i.get("user"), dict) and "name" in i["user"]
              for i in j
          ))

    if isinstance(j, list) and len(j) >= 2:
        dates = [i.get("created_at", "") for i in j]
        check(ep, "sorted created_at DESC",
              dates == sorted(dates, reverse=True))
    else:
        check(ep, "sorted created_at DESC", True, "SKIP — <2 results")

    # Unknown user
    r2 = get("/recent/99999999")
    j2 = try_json(r2) if r2 else None
    check(ep, "unknown uid returns [] not error",
          r2 and r2.status_code == 200 and j2 == [])

    # to_number coercion
    r3 = get("/recent/abc")
    check(ep, "graceful on uid=abc",
          r3 and r3.status_code in (400, 404, 422, 500))

# ── /exists/{id} ──────────────────────────────────────────────────────────────


def test_exists():
    ep = "/exists/{id}"

    # Existing
    r = get("/exists/1")
    j = try_json(r) if r else None
    check(ep, "status 200 on /exists/1",           r and r.status_code == 200)
    check(ep, "{ found: true } for existing id",   j == {"found": True})
    check(ep, "response has ONLY 'found' key (no data leak)",
          isinstance(j, dict) and list(j.keys()) == ["found"])

    # Non-existent
    r2 = get("/exists/99999999")
    j2 = try_json(r2) if r2 else None
    check(ep, "{ found: false } for non-existent", j2 == {"found": False})
    check(ep, "no Order fields leaked on false",
          isinstance(j2, dict) and list(j2.keys()) == ["found"])

    # id=0
    r3 = get("/exists/0")
    j3 = try_json(r3) if r3 else None
    check(ep, "{ found: false } for id=0",
          j3 == {"found": False} or (r3 and r3.status_code in (400, 404)))

    # id=abc — parser regression: `{` must NOT be selection set
    r4 = get("/exists/abc")
    check(ep, "graceful on id=abc (to_number coercion)",
          r4 and r4.status_code in (400, 404, 422, 500))

    # Regression: response must never contain Order fields
    for oid in [1, 2, 3]:
        rx = get(f"/exists/{oid}")
        jx = try_json(rx) if rx else {}
        order_fields = {"total", "status", "user_id", "items", "user", "state"}
        leaked = order_fields & set(jx.keys() if isinstance(jx, dict) else [])
        check(ep, f"no Order fields in /exists/{oid} response",
              not leaked, f"leaked={leaked}")

# ── run all ───────────────────────────────────────────────────────────────────


def run():
    console.print(f"\n[bold cyan]Ryo ORM Test Suite[/] → [dim]{BASE_URL}[/]\n")

    test_orders()
    test_users()
    test_paid()
    test_recent()
    test_exists()

    # ── summary table ─────────────────────────────────────────────────────────
    table = Table(box=box.ROUNDED, show_lines=True)
    table.add_column("Endpoint",   style="cyan",  no_wrap=True)
    table.add_column("Test",       style="white")
    table.add_column("Result",     justify="center")
    table.add_column("Detail",     style="dim")

    passed = failed = 0
    for (ep, name, status, detail) in results:
        table.add_row(ep, name, status, detail)
        if "PASS" in status:
            passed += 1
        else:
            failed += 1

    console.print(table)
    console.print(
        f"\n  [bold green]{passed} passed[/]  "
        f"[bold red]{failed} failed[/]  "
        f"[dim]{passed+failed} total[/]\n"
    )
    sys.exit(0 if failed == 0 else 1)


if __name__ == "__main__":
    run()
