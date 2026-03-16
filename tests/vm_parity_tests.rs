use ryo_lang::compiler::lexer::lex_all;
use ryo_lang::compiler::parser::Parser;
use ryo_lang::compiler::resolver::Resolver;
use ryo_lang::runtime::exec::Executor;
use ryo_lang::runtime::functions::build_registry;
use ryo_lang::runtime::value::Value;
use ryo_lang::runtime::vm::Vm;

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

    // Build the function registry so named functions are available to the VM.
    let funcs = build_registry(&program);
    let route = program.server.routes.first().expect("No routes");

    let mut vm = Vm::with_functions(funcs);
    vm.execute_fn_expr(&route.handler)
        .await
        .map_err(|e| e.to_string())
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

// ── Phase 1 parity tests ───────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_map_field_assign() {
    assert_same_result(
        r#"
        server { get "/" {
            let obj = { x: 1, y: 2 }
            obj.x = 99
            return obj.x
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_list_index_assign() {
    assert_same_result(
        r#"
        server { get "/" {
            let arr = [10, 20, 30]
            arr[1] = 99
            return arr[1]
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_map_index_assign() {
    assert_same_result(
        r#"
        server { get "/" {
            let m = { a: 1 }
            m["b"] = 42
            return m["b"]
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_throw_uncaught_error() {
    // Both backends should fail — just verify they both report an error.
    assert_same_result(
        r#"
        server { get "/" {
            throw "something went wrong"
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_catch_runtime_error() {
    // catch wraps expression errors — the handler receives { code, message }
    assert_same_result(
        r#"
        server { get "/" {
            let result = (1 / 0) catch => "caught"
            return result
        } }
    "#,
    )
    .await;
}

// ── Phase 2 parity tests ───────────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_struct_init_and_member() {
    assert_same_result(
        r#"
        struct Point { x: number, y: number }
        server { get "/" {
            let p = Point { x: 3, y: 4 }
            return p.x + p.y
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_struct_field_assign() {
    assert_same_result(
        r#"
        struct Counter { value: number }
        server { get "/" {
            let c = Counter { value: 0 }
            c.value = 42
            return c.value
        } }
    "#,
    )
    .await;
}

// ── Phase 3: Lambda / Closure ──────────────────────────────────────────────

#[tokio::test]
async fn vm_exec_parity_lambda_basic_call() {
    assert_same_result(
        r#"
        server { get "/" {
            let double = x => x * 2
            return double(7)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_lambda_no_capture() {
    assert_same_result(
        r#"
        server { get "/" {
            let add = (a, b) => a + b
            return add(3, 5)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_lambda_captures_outer() {
    assert_same_result(
        r#"
        server { get "/" {
            let n = 10
            let add_n = x => x + n
            return add_n(5)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_lambda_capture_multiple() {
    assert_same_result(
        r#"
        server { get "/" {
            let a = 2
            let b = 3
            let f = x => x * a + b
            return f(4)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_higher_order_fn_returns_lambda() {
    assert_same_result(
        r#"
        fn make_adder(n) {
            return x => x + n
        }
        server { get "/" {
            let add5 = make_adder(5)
            return add5(10)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_lambda_iife() {
    // Immediately-invoked lambda expression
    assert_same_result(
        r#"
        server { get "/" {
            return (x => x * x)(9)
        } }
    "#,
    )
    .await;
}

#[tokio::test]
async fn vm_exec_parity_lambda_in_condition() {
    assert_same_result(
        r#"
        server { get "/" {
            let is_even = x => x % 2 == 0
            let result = is_even(4)
            return result
        } }
    "#,
    )
    .await;
}

