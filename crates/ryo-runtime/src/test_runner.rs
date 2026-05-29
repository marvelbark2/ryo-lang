use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::exec::{Executor, VarRef};
use ryo_compiler::ast::{Block, FixtureDecl, Param, Program, TestDecl};
use ryo_compiler::resolver::Resolver;
use ryo_value::functions::{FunctionRegistry, build_registry_with_jit_blocked};
use ryo_value::value::Value;

// ── Configuration ──────────────────────────────────────────────────────────

pub struct TestRunConfig {
    pub filter: Option<String>,
    pub serial: bool,
    pub default_timeout_ms: u64,
    pub verbose: bool,
    pub fail_fast: bool,
}

impl Default for TestRunConfig {
    fn default() -> Self {
        Self {
            filter: None,
            serial: false,
            default_timeout_ms: 5000,
            verbose: false,
            fail_fast: false,
        }
    }
}

// ── Result types ───────────────────────────────────────────────────────────

#[derive(Debug)]
pub struct TestResult {
    pub name: String,
    pub passed: bool,
    pub duration: Duration,
    pub error: Option<String>,
}

pub struct TestRunSummary {
    pub results: Vec<TestResult>,
    pub total_duration: Duration,
}

impl TestRunSummary {
    pub fn passed(&self) -> usize {
        self.results.iter().filter(|r| r.passed).count()
    }
    pub fn failed(&self) -> usize {
        self.results.iter().filter(|r| !r.passed).count()
    }
    pub fn total(&self) -> usize {
        self.results.len()
    }
    pub fn all_passed(&self) -> bool {
        self.results.iter().all(|r| r.passed)
    }
}

// ── Test Runner ────────────────────────────────────────────────────────────

pub async fn run_tests(
    program: &Program,
    resolver: &Resolver,
    config: &TestRunConfig,
) -> TestRunSummary {
    let start = Instant::now();

    let funcs = build_registry_with_jit_blocked(
        program,
        &resolver.blocking_fn_names,
        &resolver.jit_blocked_fn_names,
    );
    let (flat_res, flat_call) = resolver.build_flat_arrays();

    // Build fixture registry: name -> &FixtureDecl
    let fixture_map: HashMap<&str, &FixtureDecl> = program
        .fixtures
        .iter()
        .map(|f| (f.name.as_str(), f))
        .collect();

    // Collect tests, optionally filtering by name substring
    let tests: Vec<&TestDecl> = program
        .tests
        .iter()
        .filter(|t| {
            if let Some(ref filter) = config.filter {
                t.name.contains(filter.as_str())
            } else {
                true
            }
        })
        .collect();

    // Expand parameterized tests into individual cases
    let mut cases: Vec<TestCase> = Vec::new();
    for test in &tests {
        if test.with_cases.is_empty() {
            cases.push(TestCase {
                test,
                case_index: None,
                case_expr: None,
            });
        } else {
            for (i, _case) in test.with_cases.iter().enumerate() {
                cases.push(TestCase {
                    test,
                    case_index: Some(i),
                    case_expr: Some(&test.with_cases[i]),
                });
            }
        }
    }

    let mut results: Vec<TestResult> = Vec::new();

    // Shared fixture cache: name -> Value (for `shared` fixtures)
    let mut shared_cache: HashMap<String, Value> = HashMap::new();

    for case in &cases {
        let timeout_ms = case.test.timeout.unwrap_or(config.default_timeout_ms);
        let timeout = Duration::from_millis(timeout_ms);

        let display_name = case.display_name();

        let result = tokio::time::timeout(
            timeout,
            execute_single_test(
                case,
                &fixture_map,
                &mut shared_cache,
                &funcs,
                &flat_res,
                &flat_call,
                program,
            ),
        )
        .await;

        let test_result = match result {
            Ok(Ok(duration)) => TestResult {
                name: display_name,
                passed: true,
                duration,
                error: None,
            },
            Ok(Err(err)) => TestResult {
                name: display_name,
                passed: false,
                duration: Duration::ZERO,
                error: Some(err),
            },
            Err(_) => TestResult {
                name: display_name,
                passed: false,
                duration: timeout,
                error: Some(format!("test timed out after {}ms", timeout_ms)),
            },
        };

        // Print result immediately
        print_result(&test_result, config.verbose);

        let failed = !test_result.passed;
        results.push(test_result);

        if config.fail_fast && failed {
            break;
        }
    }

    let summary = TestRunSummary {
        results,
        total_duration: start.elapsed(),
    };

    print_summary(&summary);
    summary
}

// ── Internal types ─────────────────────────────────────────────────────────

struct TestCase<'a> {
    test: &'a TestDecl,
    case_index: Option<usize>,
    case_expr: Option<&'a ryo_compiler::ast::Expr>,
}

impl<'a> TestCase<'a> {
    fn display_name(&self) -> String {
        match self.case_index {
            Some(i) => format!("{} [{}]", self.test.name, i),
            None => self.test.name.clone(),
        }
    }
}

// ── Single test execution ──────────────────────────────────────────────────

async fn execute_single_test(
    case: &TestCase<'_>,
    fixture_map: &HashMap<&str, &FixtureDecl>,
    shared_cache: &mut HashMap<String, Value>,
    funcs: &Arc<FunctionRegistry>,
    flat_res: &Arc<[Option<VarRef>]>,
    flat_call: &Arc<[Option<usize>]>,
    program: &Program,
) -> Result<Duration, String> {
    let start = Instant::now();

    let mut exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
    exec.define_module_bindings(&program.module_bindings);

    // Evaluate and inject parameterized case value
    if let Some(case_expr) = case.case_expr {
        let case_val = exec
            .eval_one_expr(case_expr)
            .await
            .map_err(|e| format!("failed to evaluate test case: {e}"))?;
        if let Some(ref name) = case.test.case_binding {
            exec.env_set(name, case_val);
        }
    }

    // Resolve and inject fixtures in dependency order
    let fixture_values = resolve_fixtures(
        &case.test.params,
        fixture_map,
        shared_cache,
        funcs,
        flat_res,
        flat_call,
        program,
    )
    .await?;

    for (name, val) in &fixture_values {
        exec.env_set(name, val.clone());
    }

    // Execute the test body
    let body_ptr: *const Block = &case.test.body;
    let result = exec.execute_block_pub(unsafe { &*body_ptr }).await;

    match result {
        Ok(_) => Ok(start.elapsed()),
        Err(e) => Err(e),
    }
}

// ── Fixture resolution ─────────────────────────────────────────────────────

fn resolve_fixtures<'a>(
    params: &'a [Param],
    fixture_map: &'a HashMap<&'a str, &'a FixtureDecl>,
    shared_cache: &'a mut HashMap<String, Value>,
    funcs: &'a Arc<FunctionRegistry>,
    flat_res: &'a Arc<[Option<VarRef>]>,
    flat_call: &'a Arc<[Option<usize>]>,
    program: &'a Program,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<(String, Value)>, String>> + 'a>>
{
    Box::pin(async move {
        let mut result = Vec::new();

        for param in params {
            let type_name = match &param.type_ann {
                Some(ryo_compiler::ast::TypeAnnotation::Struct(name)) => name.as_str(),
                _ => continue,
            };

            let fixture = fixture_map
                .get(type_name)
                .ok_or_else(|| format!("unknown fixture '{type_name}'"))?;

            // Check shared cache first
            if fixture.shared {
                if let Some(cached) = shared_cache.get(type_name) {
                    result.push((param.name.clone(), cached.clone()));
                    continue;
                }
            }

            // Instantiate the fixture (recursively resolve its own dependencies)
            let val = instantiate_fixture(
                fixture,
                fixture_map,
                shared_cache,
                funcs,
                flat_res,
                flat_call,
                program,
            )
            .await?;

            if fixture.shared {
                shared_cache.insert(type_name.to_string(), val.clone());
            }

            result.push((param.name.clone(), val));
        }

        Ok(result)
    })
}

fn instantiate_fixture<'a>(
    fixture: &'a FixtureDecl,
    fixture_map: &'a HashMap<&'a str, &'a FixtureDecl>,
    shared_cache: &'a mut HashMap<String, Value>,
    funcs: &'a Arc<FunctionRegistry>,
    flat_res: &'a Arc<[Option<VarRef>]>,
    flat_call: &'a Arc<[Option<usize>]>,
    program: &'a Program,
) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Value, String>> + 'a>> {
    Box::pin(async move {
        let mut exec = Executor::new_fast(funcs.clone(), flat_res.clone(), flat_call.clone());
        exec.define_module_bindings(&program.module_bindings);

        // Recursively resolve fixture dependencies
        let dep_values = resolve_fixtures(
            &fixture.params,
            fixture_map,
            shared_cache,
            funcs,
            flat_res,
            flat_call,
            program,
        )
        .await?;

        for (name, val) in &dep_values {
            exec.env_set(name, val.clone());
        }

        // Execute fixture body — the last expression is the fixture value
        let body_ptr: *const Block = &fixture.body;
        exec.execute_block_pub(unsafe { &*body_ptr }).await
    })
}

// ── Output formatting ──────────────────────────────────────────────────────

fn print_result(result: &TestResult, verbose: bool) {
    if result.passed {
        if verbose {
            println!(
                "  \x1b[32m✓\x1b[0m {} ({:.1}ms)",
                result.name,
                result.duration.as_secs_f64() * 1000.0
            );
        }
    } else {
        println!(
            "  \x1b[31m✗\x1b[0m {} ({:.1}ms)",
            result.name,
            result.duration.as_secs_f64() * 1000.0
        );
        if let Some(ref err) = result.error {
            println!();
            println!("    \x1b[31mFAIL\x1b[0m  {}", err);
            println!();
        }
    }
}

fn print_summary(summary: &TestRunSummary) {
    println!();
    let passed = summary.passed();
    let failed = summary.failed();
    let total = summary.total();
    let ms = summary.total_duration.as_secs_f64() * 1000.0;

    if failed == 0 {
        println!("  \x1b[32m{passed} passed\x1b[0m · 0 failed · {total} total ({ms:.0}ms)");
    } else {
        println!(
            "  \x1b[32m{passed} passed\x1b[0m · \x1b[31m{failed} failed\x1b[0m · {total} total ({ms:.0}ms)"
        );
    }
}
