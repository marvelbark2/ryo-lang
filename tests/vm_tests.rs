use ryo_lang::compiler::lexer::lex_all;
use ryo_lang::compiler::parser::Parser;
use ryo_lang::runtime::functions::build_registry;
use ryo_lang::runtime::value::Value;
use ryo_lang::runtime::vm::{Vm, compile_fn_expr};

fn parse_first_route_handler(src: &str) -> ryo_lang::compiler::ast::FnExpr {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("Parse failed");
    program
        .server
        .routes
        .first()
        .expect("No routes")
        .handler
        .clone()
}

fn parse_program(src: &str) -> ryo_lang::compiler::ast::Program {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    parser.parse_program().expect("Parse failed")
}

#[test]
fn vm_exec_arithmetic_return() {
    let handler = parse_first_route_handler(
        r#"
        server { get "/" { return 1 + 2 * 3 } }
    "#,
    );

    let chunk = compile_fn_expr(&handler).expect("Compile failed");
    let mut vm = Vm::new();
    let out = vm.execute(&chunk).expect("VM execute failed");

    match out {
        Value::Number(n) => assert_eq!(n, 7.0),
        other => panic!("Expected Number, got {:?}", other),
    }
}

#[test]
fn vm_exec_string_concat_return() {
    let handler = parse_first_route_handler(
        r#"
        server { get "/" { return "ryo" + "-lang" } }
    "#,
    );

    let chunk = compile_fn_expr(&handler).expect("Compile failed");
    let mut vm = Vm::new();
    let out = vm.execute(&chunk).expect("VM execute failed");

    match out {
        Value::Str(s) => assert_eq!(s.as_ref(), "ryo-lang"),
        other => panic!("Expected Str, got {:?}", other),
    }
}

#[test]
fn vm_exec_for_in_supported() {
    let handler = parse_first_route_handler(
        r#"
        server { get "/" { let sum = 0; for x in [1,2,3] { sum = sum + x } return sum } }
    "#,
    );

    let chunk = compile_fn_expr(&handler).expect("Compile failed");
    let mut vm = Vm::new();
    let out = vm.execute(&chunk).expect("VM execute failed");

    match out {
        Value::Number(n) => assert_eq!(n, 6.0),
        other => panic!("Expected Number, got {:?}", other),
    }
}

#[test]
fn vm_exec_let_and_assign() {
    let handler = parse_first_route_handler(
        r#"
        server { get "/" { let x = 1; x = x + 2; return x } }
    "#,
    );

    let chunk = compile_fn_expr(&handler).expect("Compile failed");
    let mut vm = Vm::new();
    let out = vm.execute(&chunk).expect("VM execute failed");

    match out {
        Value::Number(n) => assert_eq!(n, 3.0),
        other => panic!("Expected Number, got {:?}", other),
    }
}

#[test]
fn vm_exec_if_else_branching() {
    let handler = parse_first_route_handler(
        r#"
        server { get "/" { if (1 < 2) { return 10 } else { return 20 } } }
    "#,
    );

    let chunk = compile_fn_expr(&handler).expect("Compile failed");
    let mut vm = Vm::new();
    let out = vm.execute(&chunk).expect("VM execute failed");

    match out {
        Value::Number(n) => assert_eq!(n, 10.0),
        other => panic!("Expected Number, got {:?}", other),
    }
}

#[test]
fn vm_exec_while_loop_continue_break() {
    let handler = parse_first_route_handler(
        r#"
        server {
          get "/" {
            let i = 0
            let sum = 0
            while (i < 10) {
              i = i + 1
              if (i == 5) { continue }
              if (i == 8) { break }
              sum = sum + i
            }
            return sum
          }
        }
    "#,
    );

    let chunk = compile_fn_expr(&handler).expect("Compile failed");
    let mut vm = Vm::new();
    let out = vm.execute(&chunk).expect("VM execute failed");

    match out {
        Value::Number(n) => assert_eq!(n, 23.0),
        other => panic!("Expected Number, got {:?}", other),
    }
}

#[test]
fn vm_exec_builtin_call_text() {
    let handler = parse_first_route_handler(
        r#"
        server { get "/" { return text("hello") } }
    "#,
    );

    let chunk = compile_fn_expr(&handler).expect("Compile failed");
    let mut vm = Vm::new();
    let out = vm.execute(&chunk).expect("VM execute failed");

    match out {
        Value::Response(r) => assert_eq!(r.body.as_ref(), "hello"),
        other => panic!("Expected Response, got {:?}", other),
    }
}

#[test]
fn vm_exec_user_function_call() {
    let program = parse_program(
        r#"
        fn add(a, b) {
          return a + b
        }

        server { get "/" { return add(20, 22) } }
    "#,
    );

    let route = program.server.routes.first().expect("No routes");
    let funcs = build_registry(&program);

    let mut vm = Vm::with_functions(funcs);
    let out = vm
        .execute_fn_expr(&route.handler)
        .expect("VM execute failed");

    match out {
        Value::Number(n) => assert_eq!(n, 42.0),
        other => panic!("Expected Number, got {:?}", other),
    }
}
