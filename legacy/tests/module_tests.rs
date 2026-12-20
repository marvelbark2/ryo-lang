mod common;
use common::*;

use std::fs;

use ryo::compiler::lexer::lex_all;
use ryo::compiler::loader::ModuleLoader;
use ryo::compiler::parser::Parser;

// ── Module import tests ───────────────────────────────────────────────────────

#[test]
fn module_named_import_executes_transitive_dependency() {
    let project = TestDir::new("module-named");

    fs::write(
        project.abs("helpers.ryo"),
        r#"
        fn join_name(first, last) {
            return first + " " + last
        }
    "#,
    )
    .expect("write helpers");

    fs::write(
        project.abs("users.ryo"),
        r#"
        import { join_name } from "./helpers"

        fn display_user() {
            return join_name("Ada", "Lovelace")
        }
    "#,
    )
    .expect("write users");

    fs::write(
        project.abs("main.ryo"),
        r#"
        import { display_user } from "./users"

        server {
            get "/" {
                return text(display_user())
            }
        }
    "#,
    )
    .expect("write main");

    let value = exec_route_from_file(&project.abs("main.ryo"), "GET", "/", None, false)
        .expect("execute route");
    assert_eq!(response_text(value), "Ada Lovelace");
}

#[test]
fn module_alias_import_matches_executor_and_jit() {
    let project = TestDir::new("module-alias");

    fs::write(
        project.abs("main.ryo"),
        r#"
        import math from "std/math"

        server {
            get "/math" {
                return json({
                    sqrt: math.sqrt(49),
                    floor: math.floor(3.9)
                })
            }
        }
    "#,
    )
    .expect("write main");

    let interpreted = response_json(
        exec_route_from_file(&project.abs("main.ryo"), "GET", "/math", None, false)
            .expect("executor result"),
    );
    let jitted = response_json(
        exec_route_from_file(&project.abs("main.ryo"), "GET", "/math", None, true)
            .expect("jit result"),
    );

    assert_eq!(json_f64(&interpreted, "sqrt"), 7.0);
    assert_eq!(json_f64(&interpreted, "floor"), 3.0);
    assert_eq!(interpreted, jitted);
}

#[test]
fn module_loader_reports_circular_imports() {
    let project = TestDir::new("module-cycle");
    let main_path = project.abs("main.ryo");

    fs::write(
        &main_path,
        r#"
        import { alpha } from "./a"

        server {
            get "/" {
                return text(alpha())
            }
        }
    "#,
    )
    .expect("write main");

    fs::write(
        project.abs("a.ryo"),
        r#"
        import { beta } from "./b"

        fn alpha() {
            return beta()
        }
    "#,
    )
    .expect("write a");

    fs::write(
        project.abs("b.ryo"),
        r#"
        import { alpha } from "./a"

        fn beta() {
            return alpha()
        }
    "#,
    )
    .expect("write b");

    let source = fs::read_to_string(&main_path).expect("read main");
    let tokens = lex_all(&source).expect("lex main");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("parse main");
    let canonical = main_path.canonicalize().expect("canonical main");
    let mut loader = ModuleLoader::new();
    loader.set_next_expr_id(parser.next_expr_id());

    let err = loader
        .resolve_imports(&mut program, &canonical)
        .expect_err("expected circular import error");
    assert!(
        err.contains("Circular import detected"),
        "unexpected error: {err}"
    );
}
