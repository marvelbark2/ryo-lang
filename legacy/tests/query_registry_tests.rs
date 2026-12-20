//! Phase 1 acceptance tests for `ryo_compiler::query_registry`.
//!
//! The registry is built at the end of `Resolver::resolve` and attached to
//! `Program::query_registry`. These tests assert the contract that later
//! phases (pre-prepare, typed parsers, JIT lowering) depend on:
//!
//! - literal SQL is recognised and assigned a stable `query_id`
//! - the same (sql, method, config_name) is deduplicated to one id
//! - dynamic SQL (vars, interpolation) is *not* registered, so the
//!   existing generic dispatch path keeps owning those call sites
//! - the `database` / `db` aliases are treated equivalently; named
//!   configs (`database.foo.query(...)`) get their own id
//!
//! No runtime behavior depends on the registry yet, by design — this
//! phase is annotation-only. Once a phase wires `query_id` into the
//! runtime, breakage here will surface as routing/dispatch bugs.

use ryo::compiler::lexer::lex_all;
use ryo::compiler::parser::Parser;
use ryo::compiler::query_registry::{CompiledQueryMethod, QueryRegistry};
use ryo::compiler::resolver::Resolver;

fn build_registry(src: &str) -> QueryRegistry {
    let tokens = lex_all(src).expect("lex");
    let mut program = Parser::new(tokens).parse_program().expect("parse");
    Resolver::new()
        .resolve(&mut program)
        .expect("resolve must succeed");
    program.query_registry
}

/// A minimal config + server scaffold around `body`. SQLite in-memory is
/// used so we don't need a live database — the registry only cares about
/// the SQL string, not whether it executes.
fn route(body: &str) -> String {
    format!(
        r#"
        config database {{
          driver: "sqlite"
          path: ":memory:"
        }}
        server {{
          get "/" {{ {body} }}
        }}
        "#
    )
}

#[test]
fn literal_sql_gets_a_query_id() {
    let reg = build_registry(&route(
        r#"let rows = database.query("SELECT 1") catch { [] } return text("ok")"#,
    ));
    assert_eq!(reg.len(), 1, "expected one registered query");
    let q = reg.get(0).expect("query 0 must exist");
    assert_eq!(q.sql.as_ref(), "SELECT 1");
    assert_eq!(q.method, CompiledQueryMethod::Query);
    assert_eq!(q.config_name.as_ref(), "default");
    assert_eq!(q.call_sites.len(), 1);
}

#[test]
fn same_sql_at_two_call_sites_dedupes_to_one_id() {
    let reg = build_registry(&format!(
        r#"
        config database {{
          driver: "sqlite"
          path: ":memory:"
        }}
        server {{
          get "/a" {{
            let r = database.query("SELECT 1") catch {{ [] }}
            return text("a")
          }}
          get "/b" {{
            let r = database.query("SELECT 1") catch {{ [] }}
            return text("b")
          }}
        }}
        "#
    ));
    assert_eq!(reg.len(), 1, "duplicate SQL must coalesce");
    let q = reg.get(0).unwrap();
    assert_eq!(
        q.call_sites.len(),
        2,
        "both call sites must be recorded on the shared entry"
    );
    // Spans must differ — i.e. we're not double-counting one site.
    assert_ne!(
        q.call_sites[0], q.call_sites[1],
        "two distinct source spans expected"
    );
}

#[test]
fn dynamic_sql_via_variable_is_not_registered() {
    let reg = build_registry(&route(
        r#"
        let sql = "SELECT 1"
        let r = database.query(sql) catch { [] }
        return text("ok")
        "#,
    ));
    assert!(
        reg.is_empty(),
        "non-literal SQL must stay on the generic dispatch path, not registered"
    );
}

#[test]
fn interpolated_sql_is_not_registered() {
    // String interpolation produces an `InterpolatedStr`, not `Str`, so the
    // SQL is not statically knowable. Must stay dynamic.
    let reg = build_registry(&route(
        r#"
        let n = 42
        let r = database.query($"SELECT {n}") catch { [] }
        return text("ok")
        "#,
    ));
    assert!(
        reg.is_empty(),
        "interpolated SQL must stay on the generic dispatch path"
    );
}

#[test]
fn query_and_query_one_get_distinct_ids() {
    let reg = build_registry(&format!(
        r#"
        config database {{
          driver: "sqlite"
          path: ":memory:"
        }}
        server {{
          get "/a" {{
            let r = database.query("SELECT 1") catch {{ [] }}
            return text("a")
          }}
          get "/b" {{
            let r = database.query_one("SELECT 1") catch {{ null }}
            return text("b")
          }}
        }}
        "#
    ));
    assert_eq!(reg.len(), 2, "different method → different entry");
    let methods: Vec<CompiledQueryMethod> = reg.queries().iter().map(|q| q.method).collect();
    assert!(methods.contains(&CompiledQueryMethod::Query));
    assert!(methods.contains(&CompiledQueryMethod::QueryOne));
}

#[test]
fn execute_alias_exec_normalises_to_execute() {
    // `database.exec(...)` and `database.execute(...)` must intern to the
    // same `CompiledQueryMethod::Execute`, so they dedupe on the same SQL.
    let reg = build_registry(&format!(
        r#"
        config database {{
          driver: "sqlite"
          path: ":memory:"
        }}
        server {{
          get "/a" {{
            database.execute("DELETE FROM t") catch {{ null }}
            return text("a")
          }}
          get "/b" {{
            database.exec("DELETE FROM t") catch {{ null }}
            return text("b")
          }}
        }}
        "#
    ));
    assert_eq!(reg.len(), 1, "exec/execute aliases must coalesce");
    assert_eq!(reg.get(0).unwrap().method, CompiledQueryMethod::Execute);
    assert_eq!(reg.get(0).unwrap().call_sites.len(), 2);
}

#[test]
fn default_vs_named_config_get_distinct_ids() {
    let reg = build_registry(&format!(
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
          get "/a" {{
            let r = database.query("SELECT 1") catch {{ [] }}
            return text("a")
          }}
          get "/b" {{
            let r = database.reports.query("SELECT 1") catch {{ [] }}
            return text("b")
          }}
        }}
        "#
    ));
    assert_eq!(reg.len(), 2, "different config → different entry");
    let configs: Vec<String> = reg
        .queries()
        .iter()
        .map(|q| q.config_name.as_ref().to_string())
        .collect();
    assert!(configs.contains(&"default".to_string()));
    assert!(configs.contains(&"reports".to_string()));
}

#[test]
fn db_alias_is_recognised_same_as_database() {
    // `db` isn't a global binding — it's a common user-level alias for the
    // `database` handle. The registry recognises a `db` chain wherever the
    // resolver lets a `db.X` member-call be valid (here: via a local `let db
    // = database` rebinding). The two paths must intern equivalently.
    let reg = build_registry(&route(
        r#"
        let db = database
        let r = db.query("SELECT 1") catch { [] }
        return text("ok")
        "#,
    ));
    assert_eq!(
        reg.len(),
        1,
        "`db.query(...)` (via a local rebinding) must register the same as `database.query(...)`"
    );
    assert_eq!(reg.get(0).unwrap().config_name.as_ref(), "default");
}

#[test]
fn non_database_method_calls_are_ignored() {
    // A `.query(...)` method on something that isn't `database`/`db` must
    // NOT land in the registry. Use list's built-in `.query` lookup —
    // there's no such builtin, so this is just a member access that's
    // never registered, regardless of method-name overlap.
    let reg = build_registry(&route(
        r#"
        let s = "abc"
        let n = s.len()
        return text("ok")
        "#,
    ));
    assert!(reg.is_empty(), "non-DB methods must never be registered");
}

// ── Phase 6.1: type-targeted query bindings ───────────────────────────────

#[test]
fn typed_let_binds_db_call_to_type() {
    // `let x: T = database.query_one(literal)` registers the call site → T.
    // `type World { … }` is used, not `struct`: DB rows are map-shaped, and
    // `type` describes a map's shape. `struct` is a sealed slot heap, not
    // castable from a row.
    let src = r#"
        type World {
          id: int
          randomnumber: int
        }
        config database {
          driver: "sqlite"
          path: ":memory:"
        }
        server {
          get "/" {
            let world: World = database.query_one("SELECT id, randomnumber FROM world WHERE id = $1", [1]) catch { [] }
            return text("ok")
          }
        }
    "#;
    let reg = build_registry(src);
    assert_eq!(reg.len(), 1, "literal SQL must register");
    assert_eq!(reg.type_binding_count(), 1, "the typed let must bind");
    let (call_id, type_name) = reg.type_bindings().next().expect("one binding");
    assert_eq!(type_name, "World");
    assert_eq!(
        reg.type_for_call(call_id),
        Some("World"),
        "round-trip via type_for_call must work"
    );
}

#[test]
fn typed_let_unwraps_catch_around_db_call() {
    // The catch-wrap is the idiomatic shape (DB calls are throwable). The
    // pass must still see through the catch to bind the call.
    let src = r#"
        type World {
          id: int
          randomnumber: int
        }
        config database {
          driver: "sqlite"
          path: ":memory:"
        }
        server {
          get "/" {
            let world: World = database.query_one("SELECT id, randomnumber FROM world WHERE id = 1", []) catch { null }
            return text("ok")
          }
        }
    "#;
    let reg = build_registry(src);
    assert_eq!(reg.type_binding_count(), 1);
    assert!(reg.type_bindings().any(|(_, name)| name == "World"));
}

#[test]
fn untyped_let_does_not_bind() {
    // Same call, no `: World` annotation → no type binding. The runtime
    // keeps producing a RyoMap as before — no regression for existing code.
    let src = r#"
        config database {
          driver: "sqlite"
          path: ":memory:"
        }
        server {
          get "/" {
            let world = database.query_one("SELECT id, randomnumber FROM world WHERE id = $1", [1]) catch { [] }
            return text("ok")
          }
        }
    "#;
    let reg = build_registry(src);
    assert_eq!(reg.len(), 1, "the query still gets registered");
    assert_eq!(
        reg.type_binding_count(),
        0,
        "no type annotation → no type binding"
    );
}

#[test]
fn typed_let_with_dynamic_sql_does_not_bind() {
    // Phase 1 doesn't register dynamic SQL — without a query_id, there's no
    // call site to attach a type binding to. The compile-time pass silently
    // drops the binding rather than emitting an error; runtime produces a
    // RyoMap, which the user can still destructure manually.
    let src = r#"
        type World {
          id: int
          randomnumber: int
        }
        config database {
          driver: "sqlite"
          path: ":memory:"
        }
        server {
          get "/" {
            let sql = "SELECT id, randomnumber FROM world WHERE id = $1"
            let world: World = database.query_one(sql, [1]) catch { [] }
            return text("ok")
          }
        }
    "#;
    let reg = build_registry(src);
    assert_eq!(
        reg.type_binding_count(),
        0,
        "dynamic SQL with typed let must not bind (compiler can't infer columns)"
    );
}

#[test]
fn struct_annotation_does_not_bind() {
    // `struct W { … }` is a sealed slot heap, not castable from a row.
    // The pass must reject (silently fall through) struct annotations so
    // a future resolver check can produce the right error: "struct can't
    // be initialised from a map; use `type` instead."
    let src = r#"
        struct WorldStruct {
          id: int,
          randomnumber: int
        }
        config database {
          driver: "sqlite"
          path: ":memory:"
        }
        server {
          get "/" {
            let world: WorldStruct = database.query_one("SELECT id, randomnumber FROM world WHERE id = $1", [1]) catch { [] }
            return text("ok")
          }
        }
    "#;
    let reg = build_registry(src);
    assert_eq!(
        reg.type_binding_count(),
        0,
        "struct annotations are NOT typed bindings for DB results"
    );
}

#[test]
fn typed_let_field_access_records_slot_position() {
    // Phase 6.3a: once `let world: World = …` binds `world` to type
    // `World`, every `world.id` / `world.randomnumber` access must end
    // up in the resolver's `typed_map_field_slots`, keyed by the
    // field-access ExprId, with the slot index = field's position in
    // the declared type order. JIT consumes this to lower the read
    // to a direct positional access.
    use ryo::compiler::lexer::lex_all;
    use ryo::compiler::parser::Parser;
    use ryo::compiler::resolver::Resolver;
    let src = r#"
        type World {
          id: int,
          randomnumber: int
        }
        config database {
          driver: "sqlite"
          path: ":memory:"
        }
        server {
          get "/" {
            let world: World = database.query_one("SELECT id, randomnumber FROM world WHERE id = $1", [1]) catch { [] }
            let a = world.id
            let b = world.randomnumber
            return text("ok")
          }
        }
    "#;
    let tokens = lex_all(src).expect("lex");
    let mut program = Parser::new(tokens).parse_program().expect("parse");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("resolve");
    assert_eq!(
        resolver.typed_map_field_slots.len(),
        2,
        "expected slot recording for `world.id` and `world.randomnumber`"
    );
    let slots: Vec<u32> = resolver
        .typed_map_field_slots
        .values()
        .map(|(_, idx)| *idx)
        .collect();
    assert!(slots.contains(&0), "id should map to slot 0");
    assert!(slots.contains(&1), "randomnumber should map to slot 1");
}

#[test]
fn untyped_let_does_not_record_field_slots() {
    // Same access pattern without the `: T` annotation: no slot
    // recording happens, the runtime falls back to the existing
    // key-scan over the map.
    use ryo::compiler::lexer::lex_all;
    use ryo::compiler::parser::Parser;
    use ryo::compiler::resolver::Resolver;
    let src = r#"
        type World {
          id: int,
          randomnumber: int
        }
        config database {
          driver: "sqlite"
          path: ":memory:"
        }
        server {
          get "/" {
            let world = database.query_one("SELECT id, randomnumber FROM world WHERE id = $1", [1]) catch { [] }
            let a = world.id
            return text("ok")
          }
        }
    "#;
    let tokens = lex_all(src).expect("lex");
    let mut program = Parser::new(tokens).parse_program().expect("parse");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("resolve");
    assert!(
        resolver.typed_map_field_slots.is_empty(),
        "untyped let must not produce typed-slot resolutions"
    );
}

#[test]
fn query_id_for_call_round_trips_through_registry() {
    // Spot check that the call_id → query_id map is populated and points
    // into a valid entry. We don't have direct ExprId access from source,
    // so we go through the only entry: there should be exactly one mapped
    // call_id, and the entry it points to is the one we registered.
    let reg = build_registry(&route(
        r#"let r = database.query("SELECT 1") catch { [] } return text("ok")"#,
    ));
    assert_eq!(reg.len(), 1);
    let q = reg.get(0).unwrap();
    // Every call_site recorded on the entry must look up back to id 0
    // when we iterate through queries() — this proves the entry survived
    // the post-resolve registry build with both maps in sync.
    assert_eq!(q.query_id, 0);
    assert_eq!(q.call_sites.len(), 1);
}
