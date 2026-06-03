//! Phase 5 acceptance tests for `ast::block_contains_db_call`.
//!
//! The predicate is the trigger for the parallel runtime's pipelined mode
//! (`crates/ryo-runtime/src/exec/iter.rs`). If it under-reports, an
//! I/O-bound body silently runs serially and loses the Bun-gap win. If it
//! over-reports, a pure-CPU body pays the FuturesUnordered overhead with
//! no benefit. The shapes below pin both directions.

use ryo::compiler::ast::{block_contains_db_call, ExprKind, Stmt};
use ryo::compiler::lexer::lex_all;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;

/// Parse + resolve a route source, then locate the first `parallel(...)
/// { … }` body in the route handler. Returns the body so tests can run
/// `block_contains_db_call` on the exact AST the runtime would see.
fn body_of_first_parallel(src: &str) -> ryo::compiler::ast::Block {
    let tokens = lex_all(src).expect("lex");
    let mut program = Parser::new(tokens).parse_program().expect("parse");
    Resolver::new()
        .resolve(&mut program)
        .expect("resolve must succeed");
    let route = program.server.routes.first().expect("no route");
    for stmt in &route.handler.body.stmts {
        if let Some(b) = find_parallel_body(stmt) {
            return b;
        }
    }
    panic!("no parallel(...) call in the route handler");
}

fn find_parallel_body(stmt: &Stmt) -> Option<ryo::compiler::ast::Block> {
    let expr = match stmt {
        Stmt::Let { init, .. } => init,
        Stmt::Expr { expr, .. } => expr,
        Stmt::Return { value, .. } => value,
        _ => return None,
    };
    if let ExprKind::ParallelStream { body, .. } = &expr.kind {
        return Some(body.clone());
    }
    None
}

fn scaffold(parallel_body: &str) -> String {
    // Wrap the parallel in `let _out = …` so a body that emits values
    // (the non-pipelined cases below) satisfies the resolver's emit⟺assign
    // rule. For db-call bodies that emit `null`, the assignment is harmless.
    format!(
        r#"
        config database {{
          driver: "sqlite"
          path: ":memory:"
        }}
        server {{
          get "/" {{
            let _out = parallel(range(0, 10)) {{ n =>
              {parallel_body}
            }}
            return text("ok")
          }}
        }}
        "#
    )
}

#[test]
fn detects_direct_database_query_call() {
    let body = body_of_first_parallel(&scaffold(
        r#"
        let r = database.query("SELECT 1") catch {{ [] }}
        emit null
        "#,
    ));
    assert!(
        block_contains_db_call(&body),
        "literal database.query call must be detected"
    );
}

#[test]
fn detects_db_alias_call() {
    // `db` is accepted as a Ryo idiom for the database handle in member
    // chains the resolver recognises; the detector must accept it too.
    let body = body_of_first_parallel(&scaffold(
        r#"
        let db = database
        let r = db.query("SELECT 1") catch {{ [] }}
        emit null
        "#,
    ));
    assert!(
        block_contains_db_call(&body),
        "db.query alias must be detected"
    );
}

#[test]
fn detects_call_nested_in_if() {
    let body = body_of_first_parallel(&scaffold(
        r#"
        if n > 0 {{
          let r = database.query("SELECT 1") catch {{ [] }}
        }}
        emit null
        "#,
    ));
    assert!(
        block_contains_db_call(&body),
        "DB call inside `if` must be detected"
    );
}

#[test]
fn detects_named_config_call() {
    // `database.reports.query(...)` is the named-config form — still a DB
    // call rooted at `database`, must be detected.
    let body = body_of_first_parallel(&format!(
        r#"
        config database {{
          driver: "sqlite"
          path: ":memory:"
        }}
        config database reports {{
          driver: "sqlite"
          path: ":memory:"
        }}
        server {{
          get "/" {{
            parallel(range(0, 10)) {{ n =>
              let r = database.reports.query("SELECT 1") catch {{ [] }}
              emit null
            }}
            return text("ok")
          }}
        }}
        "#
    ));
    assert!(
        block_contains_db_call(&body),
        "database.<name>.query must be detected"
    );
}

#[test]
fn does_not_flag_pure_arithmetic_body() {
    let body = body_of_first_parallel(&scaffold(
        r#"
        let doubled = n * 2
        emit doubled
        "#,
    ));
    assert!(
        !block_contains_db_call(&body),
        "pure arithmetic body must NOT trigger pipelined mode"
    );
}

#[test]
fn does_not_flag_call_to_unrelated_method() {
    let body = body_of_first_parallel(&scaffold(
        r#"
        let s = "abc"
        let len = s.len()
        emit len
        "#,
    ));
    assert!(
        !block_contains_db_call(&body),
        ".len() on a string is not a DB call"
    );
}
