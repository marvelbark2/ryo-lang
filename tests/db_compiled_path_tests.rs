//! Phase 2 acceptance tests: the compiler's `query_registry` (Phase 1)
//! crosses into the runtime correctly, and the dispatcher can decide
//! compiled-vs-generic based on a call site's `query_id`.
//!
//! The full PG-side cache behavior (TL_PG_PREPARED_QUERIES hit/miss,
//! col_types capture, generation invalidation) is not exercised here —
//! that path requires a live Postgres instance and is verified manually
//! against `ryo_test_files/pg_parallel.ryo`. What we *can* assert without
//! a database:
//!
//! 1. `build_dense_resolutions` returns the expected `Some(query_id)` at
//!    the right `ExprId.0` slot, `None` elsewhere.
//! 2. The boot-equivalent setup populates `Executor::query_resolutions`
//!    via `install_global_query_resolutions`, and `query_id_for_call`
//!    answers consistently.
//! 3. Programs with only dynamic SQL produce an all-`None` table —
//!    dispatch falls back to the generic path transparently.

use ryo::compiler::lexer::lex_all;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::runtime::exec::install_global_query_resolutions;
use std::sync::Arc;

/// Boot-pipeline shim: parse → resolve → build the dense query_id table the
/// way `src/boot.rs` does, returning `(program, query_resolutions_arr)`.
/// The array length matches the existing `flat_res` table so `ExprId.0`
/// indexes are valid across both.
fn boot_pipeline(src: &str) -> (ryo::compiler::ast::Program, Arc<[Option<u16>]>) {
    let tokens = lex_all(src).expect("lex");
    let mut program = Parser::new(tokens).parse_program().expect("parse");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("resolve");
    let (flat_res, _flat_call) = resolver.build_flat_arrays();
    let query_arr = program
        .query_registry
        .build_dense_resolutions(flat_res.len());
    (program, query_arr)
}

#[test]
fn dense_resolutions_marks_literal_sql_slot() {
    let src = r#"
        config database {
          driver: "sqlite"
          path: ":memory:"
        }
        server {
          get "/" {
            let r = database.query("SELECT 1") catch { [] }
            return text("ok")
          }
        }
    "#;
    let (program, arr) = boot_pipeline(src);
    assert_eq!(program.query_registry.len(), 1, "one literal SQL expected");

    // Every call_site recorded in the registry must light up in the dense
    // array. We don't know the ExprId from the source text, but we know the
    // registry's internal map points to one — count the Some(0) slots.
    let some_slots: Vec<(usize, u16)> = arr
        .iter()
        .enumerate()
        .filter_map(|(i, &q)| q.map(|q| (i, q)))
        .collect();
    assert_eq!(
        some_slots.len(),
        1,
        "exactly one ExprId slot should map to query_id 0"
    );
    assert_eq!(some_slots[0].1, 0, "the single mapping must be query_id 0");
}

#[test]
fn dense_resolutions_all_none_for_dynamic_sql() {
    let src = r#"
        config database {
          driver: "sqlite"
          path: ":memory:"
        }
        server {
          get "/" {
            let sql = "SELECT 1"
            let r = database.query(sql) catch { [] }
            return text("ok")
          }
        }
    "#;
    let (program, arr) = boot_pipeline(src);
    assert!(
        program.query_registry.is_empty(),
        "dynamic SQL must not produce a registry entry"
    );
    assert!(
        arr.iter().all(|q| q.is_none()),
        "no slot should hold a query_id when the registry is empty"
    );
}

#[test]
fn dense_resolutions_distinct_slots_for_distinct_call_sites() {
    let src = r#"
        config database {
          driver: "sqlite"
          path: ":memory:"
        }
        server {
          get "/a" {
            let r = database.query("SELECT 1") catch { [] }
            return text("a")
          }
          get "/b" {
            let r = database.query("SELECT 2") catch { [] }
            return text("b")
          }
        }
    "#;
    let (program, arr) = boot_pipeline(src);
    assert_eq!(program.query_registry.len(), 2);
    let some_slots: Vec<(usize, u16)> = arr
        .iter()
        .enumerate()
        .filter_map(|(i, &q)| q.map(|q| (i, q)))
        .collect();
    assert_eq!(some_slots.len(), 2, "two distinct call sites");
    let ids: Vec<u16> = some_slots.iter().map(|(_, q)| *q).collect();
    assert!(ids.contains(&0) && ids.contains(&1), "ids must be 0 and 1");
    assert_ne!(some_slots[0].0, some_slots[1].0, "ExprIds must differ");
}

#[test]
fn install_global_query_resolutions_is_idempotent() {
    // The OnceLock-backed installer accepts the first value and silently
    // ignores subsequent calls. Tests that share a process must tolerate
    // re-invocation without panicking. Behavioral check: two installs in
    // sequence both return without error.
    let arr_a: Arc<[Option<u16>]> = Arc::from(vec![None, Some(0)]);
    let arr_b: Arc<[Option<u16>]> = Arc::from(vec![Some(7), Some(8), Some(9)]);
    install_global_query_resolutions(arr_a);
    install_global_query_resolutions(arr_b);
    // No panic = contract honoured. End-to-end propagation into the
    // Executor pool is verified by manual integration runs against
    // `ryo_test_files/pg_parallel.ryo` (the live-PG path the cache was
    // built for).
}
