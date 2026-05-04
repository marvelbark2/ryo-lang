use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;
use ryo::runtime::exec::Executor;
use ryo::runtime::functions::build_registry;
use ryo::runtime::value::Value;

// ── Helpers ──────────────────────────────────────────────────────────────────

fn run_route(src: &str) -> Result<Value, String> {
    let tokens = lex_all(src).expect("Lex failed");
    let mut parser = Parser::new(tokens);
    let mut program = parser.parse_program().expect("Parse failed");
    let mut resolver = Resolver::new();
    resolver.resolve(&mut program).expect("Resolve failed");
    optimize::optimize_program(&mut program);

    let funcs = build_registry(&program, &std::collections::HashSet::new());
    let route = program.server.routes.first().expect("No routes in program");

    let mut exec = Executor::new(
        funcs,
        resolver.resolutions.clone(),
        resolver.call_resolutions.clone(),
    );
    futures::executor::block_on(exec.execute_fn(&route.handler))
}

// ── §46 GC Builtins ───────────────────────────────────────────────────────────

#[test]
fn ext_gc_returns_non_negative_number() {
    let val = run_route(r#"server { get "/" { return gc() } }"#).unwrap();
    let n = val.as_number().expect("gc() should return a number");
    assert!(n >= 0.0, "gc() result should be >= 0, got {}", n);
}

#[test]
fn ext_gc_count_returns_non_negative_number() {
    let val = run_route(r#"server { get "/" { return gc_count() } }"#).unwrap();
    let n = val.as_number().expect("gc_count() should return a number");
    assert!(n >= 0.0, "gc_count() result should be >= 0, got {}", n);
}

#[test]
fn ext_gc_after_allocations() {
    // Create some containers so there's something to potentially collect
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2, 3]
            let b = { x: 1 }
            let c = [a, b]
            let collected = gc()
            return collected
        } }"#,
    )
    .unwrap();
    let n = val.as_number().expect("gc() should return a number");
    assert!(n >= 0.0);
}

#[test]
fn ext_gc_count_after_allocations() {
    let val = run_route(
        r#"server { get "/" {
            let a = [1, 2, 3]
            let b = [4, 5]
            let count = gc_count()
            return count
        } }"#,
    )
    .unwrap();
    let n = val.as_number().expect("gc_count() should return a number");
    assert!(n >= 0.0);
}
