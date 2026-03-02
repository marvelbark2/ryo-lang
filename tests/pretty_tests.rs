use ryo_lang::compiler::lexer::lex_all;
use ryo_lang::compiler::parser::Parser;
use ryo_lang::compiler::pretty::format_program;

// ═══════════════════════════════════════════════════════════════════════════
// HELPERS
// ═══════════════════════════════════════════════════════════════════════════

fn pretty(src: &str) -> String {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("Parse failed");
    format_program(&program)
}

// ═══════════════════════════════════════════════════════════════════════════
// BASIC STRUCTURE
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn pretty_empty_server() {
    let out = pretty(r#"server { get "/" { return null } }"#);
    assert!(out.contains("Program"));
    assert!(out.contains("ServerDecl"));
    assert!(out.contains("Route GET /"));
}

#[test]
fn pretty_fn_decl() {
    let out = pretty(
        r#"
        fn greet(name) { return name }
        server { get "/" { return null } }
    "#,
    );
    assert!(out.contains("FnDecl greet(name)"));
}

#[test]
fn pretty_fn_multiple_params() {
    let out = pretty(
        r#"
        fn add(a, b) { return a + b }
        server { get "/" { return null } }
    "#,
    );
    assert!(out.contains("FnDecl add(a, b)"));
}

#[test]
fn pretty_route_method() {
    let out = pretty(r#"server { get "/ping" { return null } }"#);
    assert!(out.contains("Route GET /ping"));
}

#[test]
fn pretty_post_route() {
    let out = pretty(r#"server { post "/data" { return null } }"#);
    assert!(out.contains("Route POST /data"));
}

#[test]
fn pretty_put_route() {
    let out = pretty(r#"server { put "/data" { return null } }"#);
    assert!(out.contains("Route PUT /data"));
}

#[test]
fn pretty_delete_route() {
    let out = pretty(r#"server { delete "/data" { return null } }"#);
    assert!(out.contains("Route DELETE /data"));
}

#[test]
fn pretty_patch_route() {
    let out = pretty(r#"server { patch "/data" { return null } }"#);
    assert!(out.contains("Route PATCH /data"));
}

// ═══════════════════════════════════════════════════════════════════════════
// STATEMENTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn pretty_let() {
    let out = pretty(
        r#"
        server { get "/" {
            let x = 42
            return x
        } }
    "#,
    );
    assert!(out.contains("Let x"));
    assert!(out.contains("Number(42)"));
}

#[test]
fn pretty_return() {
    let out = pretty(r#"server { get "/" { return 1 } }"#);
    assert!(out.contains("Return"));
    assert!(out.contains("Number(1)"));
}

#[test]
fn pretty_if() {
    let out = pretty(
        r#"
        server { get "/" {
            if true { return 1 }
            return 0
        } }
    "#,
    );
    assert!(out.contains("If"));
    assert!(out.contains("Cond"));
    assert!(out.contains("Then"));
}

#[test]
fn pretty_if_else() {
    let out = pretty(
        r#"
        server { get "/" {
            if true { return 1 } else { return 2 }
        } }
    "#,
    );
    assert!(out.contains("If"));
    assert!(out.contains("Then"));
    assert!(out.contains("Else"));
}

#[test]
fn pretty_while() {
    let out = pretty(
        r#"
        server { get "/" {
            let i = 0
            while i < 10 { i = i + 1 }
            return i
        } }
    "#,
    );
    assert!(out.contains("While"));
    assert!(out.contains("Cond"));
    assert!(out.contains("Body"));
}

#[test]
fn pretty_break() {
    let out = pretty(
        r#"
        server { get "/" {
            while true { break }
            return 0
        } }
    "#,
    );
    assert!(out.contains("Break"));
}

#[test]
fn pretty_continue() {
    let out = pretty(
        r#"
        server { get "/" {
            let i = 0
            while i < 5 {
                i = i + 1
                continue
            }
            return i
        } }
    "#,
    );
    assert!(out.contains("Continue"));
}

#[test]
fn pretty_for_in() {
    let out = pretty(
        r#"
        fn loop_it() {
            for item in [1, 2, 3] {
                let x = item
            }
            return 0
        }
        server { get "/" { return loop_it() } }
    "#,
    );
    assert!(out.contains("ForIn"));
    assert!(out.contains("Iterable"));
    assert!(out.contains("Body"));
}

// ═══════════════════════════════════════════════════════════════════════════
// EXPRESSIONS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn pretty_null() {
    let out = pretty(r#"server { get "/" { return null } }"#);
    assert!(out.contains("Null"));
}

#[test]
fn pretty_bool_true() {
    let out = pretty(r#"server { get "/" { return true } }"#);
    assert!(out.contains("Bool(true)"));
}

#[test]
fn pretty_bool_false() {
    let out = pretty(r#"server { get "/" { return false } }"#);
    assert!(out.contains("Bool(false)"));
}

#[test]
fn pretty_number() {
    let out = pretty(r#"server { get "/" { return 3.14 } }"#);
    assert!(out.contains("Number(3.14)"));
}

#[test]
fn pretty_string() {
    let out = pretty(r#"server { get "/" { return "hello" } }"#);
    assert!(out.contains("String(\"hello\")"));
}

#[test]
fn pretty_ident() {
    let out = pretty(
        r#"
        server { get "/" {
            let x = 1
            return x
        } }
    "#,
    );
    assert!(out.contains("Ident(x)"));
}

#[test]
fn pretty_binary_add() {
    let out = pretty(r#"server { get "/" { return 1 + 2 } }"#);
    assert!(out.contains("Binary(+)"));
    assert!(out.contains("Left"));
    assert!(out.contains("Right"));
}

#[test]
fn pretty_binary_compare() {
    let out = pretty(r#"server { get "/" { return 1 < 2 } }"#);
    assert!(out.contains("Binary(<)"));
}

#[test]
fn pretty_unary_neg() {
    let out = pretty(r#"server { get "/" { return -5 } }"#);
    assert!(out.contains("Unary(-)"));
}

#[test]
fn pretty_unary_not() {
    let out = pretty(r#"server { get "/" { return !true } }"#);
    assert!(out.contains("Unary(!)"));
}

#[test]
fn pretty_call() {
    let out = pretty(
        r#"
        fn foo(x) { return x }
        server { get "/" { return foo(42) } }
    "#,
    );
    assert!(out.contains("Call"));
    assert!(out.contains("Callee"));
    assert!(out.contains("Args"));
}

#[test]
fn pretty_member() {
    let out = pretty(
        r#"
        server { get "/" {
            let obj = { x: 1 }
            return obj.x
        } }
    "#,
    );
    assert!(out.contains("Member(.x)"));
}

#[test]
fn pretty_opt_member() {
    let out = pretty(
        r#"
        server { get "/" {
            let obj = null
            return obj?.x
        } }
    "#,
    );
    assert!(out.contains("OptMember(?.x)"));
}

#[test]
fn pretty_assign() {
    let out = pretty(
        r#"
        server { get "/" {
            let x = 1
            x = 2
            return x
        } }
    "#,
    );
    assert!(out.contains("Assign(x)"));
}

#[test]
fn pretty_coalesce() {
    let out = pretty(
        r#"
        server { get "/" {
            let x = null
            return x ?? 0
        } }
    "#,
    );
    assert!(out.contains("Coalesce(??)"));
}

#[test]
fn pretty_catch_arrow() {
    let out = pretty(
        r#"
        server { get "/" {
            let x = 42 catch => 0
            return x
        } }
    "#,
    );
    assert!(out.contains("Catch"));
    assert!(out.contains("Handler(=>)"));
}

#[test]
fn pretty_list() {
    let out = pretty(
        r#"
        server { get "/" { return [1, 2, 3] } }
    "#,
    );
    assert!(out.contains("List"));
}

#[test]
fn pretty_map() {
    let out = pretty(
        r#"
        server { get "/" { return { a: 1 } } }
    "#,
    );
    assert!(out.contains("Map"));
    assert!(out.contains("Key(a)"));
}

#[test]
fn pretty_index() {
    let out = pretty(
        r#"
        server { get "/" {
            let arr = [1, 2, 3]
            return arr[0]
        } }
    "#,
    );
    assert!(out.contains("Index"));
}

#[test]
fn pretty_match() {
    let out = pretty(
        r#"
        server { get "/" {
            let x = "a"
            return match x {
                "a" => 1
                _ => 2
            }
        } }
    "#,
    );
    assert!(out.contains("Match"));
    assert!(out.contains("Value"));
    assert!(out.contains("Arms"));
    assert!(out.contains("Pattern"));
}

#[test]
fn pretty_interpolated_string() {
    let out = pretty(
        r#"
        server { get "/" {
            let name = "world"
            return "hello ${name}"
        } }
    "#,
    );
    assert!(out.contains("InterpolatedStr"));
}

// ═══════════════════════════════════════════════════════════════════════════
// COMPLEX PROGRAMS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn pretty_complex_program() {
    let out = pretty(
        r#"
        fn greet(name) { return "hello" }
        fn add(a, b) { return a + b }
        server {
            get "/ping" { return text("pong") }
            get "/users" { return json({ users: [] }) }
        }
    "#,
    );
    assert!(out.contains("FnDecl greet(name)"));
    assert!(out.contains("FnDecl add(a, b)"));
    assert!(out.contains("Route GET /ping"));
    assert!(out.contains("Route GET /users"));
}

#[test]
fn pretty_indentation_structure() {
    let out = pretty(r#"server { get "/" { return 1 } }"#);
    // Check that the output has proper indentation with 2 spaces per level
    let lines: Vec<&str> = out.lines().collect();
    // Program is at level 0 (no indent)
    assert!(lines[0].starts_with("Program"));
    // ServerDecl at level 1 (2 spaces)
    let server_line = lines.iter().find(|l| l.contains("ServerDecl")).unwrap();
    assert!(server_line.starts_with("  "));
}
