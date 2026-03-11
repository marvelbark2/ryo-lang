use ryo_lang::compiler::lexer::lex_all;
use ryo_lang::compiler::parser::Parser;
use ryo_lang::compiler::resolver::Resolver;
use ryo_lang::runtime::exec::Executor;
use ryo_lang::runtime::functions::build_registry;
use ryo_lang::runtime::value::Value;
use ryo_lang::runtime::vm::{Vm, compile_fn_expr};

fn run_exec(src: &str) -> Result<Value, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");

    let funcs = build_registry(&program);
    let route = program.server.routes.first().expect("No routes");

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    futures::executor::block_on(exec.execute_fn(&route.handler))
}

async fn run_vm(src: &str) -> Result<Value, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let program = parser.parse_program().expect("Parse failed");
    let route = program.server.routes.first().expect("No routes");

    let chunk = compile_fn_expr(&route.handler).expect("Compile failed");
    let mut vm = Vm::new();
    vm.execute(&chunk).await.map_err(|e| e.to_string())
}

async fn assert_same_result(src: &str) {
    let exec_out = run_exec(src);
    let vm_out = run_vm(src).await;

    match (exec_out, vm_out) {
        (Ok(exec_val), Ok(vm_val)) => {
            assert_eq!(
                exec_val.stringify(),
                vm_val.stringify(),
                "Executor/VM mismatch for source:\n{}",
                src
            );
        }
        (Err(exec_err), Err(vm_err)) => {
            // Keep this check loose to avoid coupling to exact error phrasing.
            assert!(
                !exec_err.is_empty() && !vm_err.is_empty(),
                "Both backends should provide non-empty error messages"
            );
        }
        (left, right) => {
            panic!(
                "Executor/VM result kind mismatch. exec={:?}, vm={:?}\nsource:\n{}",
                left, right, src
            );
        }
    }
}

#[tokio::test]
async fn vm_exec_parity_arithmetic() {
    assert_same_result(
        r#"
        server { get "/" { return (2 + 3) * 4 - 1 } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_for_in_sum() {
    assert_same_result(
        r#"
        server { get "/" {
            let total = 0
            for x in [1, 2, 3, 4] {
                total = total + x
            }
            return total
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_while_break_continue() {
    assert_same_result(
        r#"
        server {
          get "/" {
            let i = 0
            let sum = 0
            while i < 10 {
              i = i + 1
              if i == 5 { continue }
              if i == 8 { break }
              sum = sum + i
            }
            return sum
          }
        }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_while_simple() {
    assert_same_result(
        r#"
                server {
                    get "/" {
                        let i = 0
                        while i < 5 {
                            i = i + 1
                        }
                        return i
                    }
                }
        "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_coalesce_false_is_not_null() {
    assert_same_result(
        r#"
        server { get "/" {
            let x = false
            return x ?? true
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_logical_rhs_side_effect_case() {
    assert_same_result(
        r#"
        server { get "/" {
            return false && (1 / 0)
        } }
    "#,
    )
    .await;
}
