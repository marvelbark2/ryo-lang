use clap::{Parser, Subcommand};
use std::{net::SocketAddr, sync::Arc};

use ryo::compiler::{ast, fmt, lexer, loader, optimize, parser, pretty, resolver};
use ryo::core::{diagnostic, error};
use ryo::server::{routes, server as http_server};

#[derive(Parser)]
#[command(name = "ryo")]
#[command(version)]
#[command(about = "The Ryo language runtime", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the HTTP server (JIT-enabled)
    Run {
        /// Path to the .ryo source file
        file: String,
        /// Host/interface to bind to
        #[arg(long)]
        host: Option<String>,
        /// Port to listen on
        #[arg(short, long)]
        port: Option<u16>,
        /// Print startup and per-request logs
        #[arg(long, visible_alias = "debug")]
        verbose: bool,
        /// Start the admin server on the default admin port
        #[arg(long)]
        admin: bool,
    },
    /// Start in development mode (interpreter only, no JIT)
    Dev {
        /// Path to the .ryo source file
        file: String,
        /// Host/interface to bind to
        #[arg(long)]
        host: Option<String>,
        /// Port to listen on
        #[arg(short, long)]
        port: Option<u16>,
        /// Print startup and per-request logs
        #[arg(long, visible_alias = "debug")]
        verbose: bool,
        /// Start the admin server on the default admin port
        #[arg(long)]
        admin: bool,
    },
    /// Compile a .ryo file to a native executable
    Build {
        /// Path to the .ryo source file
        file: String,
        /// Output binary path (defaults to the source file stem)
        #[arg(short, long)]
        output: Option<String>,
    },
    /// Send a one-shot HTTP request to a route and print the response
    Call {
        /// Path to the .ryo source file
        file: String,
        /// HTTP method (GET, POST, …)
        method: String,
        /// Request path, optionally with query string (e.g. /hello?name=world)
        path: String,
    },
    /// Print the abstract syntax tree
    #[command(name = "ast")]
    PrintAst {
        /// Path to the .ryo source file
        file: String,
    },
    /// Format .ryo source files
    #[command(name = "format")]
    Format {
        /// Path to the .ryo source file (omit when using --stdin)
        file: Option<String>,
        /// Read from stdin, write formatted output to stdout
        #[arg(long)]
        stdin: bool,
        /// Check if file is already formatted (exit 1 if not)
        #[arg(long)]
        check: bool,
    },
    /// Start the LSP server (stdin/stdout)
    Lsp,
    /// Run tests in .ryo files
    Test {
        /// Path to a .ryo file or directory (defaults to current directory)
        file: Option<String>,
        /// Only run tests whose name contains the pattern
        #[arg(long)]
        filter: Option<String>,
        /// Disable parallelism, run tests sequentially
        #[arg(long)]
        serial: bool,
        /// Per-test timeout in milliseconds (default: 5000)
        #[arg(long, default_value = "5000")]
        timeout: u64,
        /// Print all test names, not just failures
        #[arg(long)]
        verbose: bool,
        /// Stop on the first failure
        #[arg(long)]
        fail_fast: bool,
    },
}

fn print_program(program: &ast::Program) {
    let str_p = pretty::format_program(program);
    println!("{str_p}");
}

async fn run_server(
    program: ast::Program,
    resolver: resolver::Resolver,
    addr: SocketAddr,
    use_jit: bool,
    options: http_server::ServeOptions,
) {
    let program = Arc::new(program);
    let resolver = Arc::new(resolver);

    let router = Arc::new(routes::Router::compile(&program));

    if let Err(e) =
        http_server::serve(program, router, resolver, addr, use_jit, None, options).await
    {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}

async fn execute_path(
    program: ast::Program,
    resolver: resolver::Resolver,
    method: String,
    path: String,
) {
    let program = Arc::new(program);
    let resolver = Arc::new(resolver);
    let router = Arc::new(routes::Router::compile(&program));

    // Boot config services for the call context
    ryo::runtime::config_registry::clear();
    for cfg in &program.configs {
        if let Ok(svc) = ryo::runtime::config_registry::build_from_decl(cfg) {
            ryo::runtime::config_registry::register(svc);
        }
    }

    let method_h = http_server::string_to_method(&method).unwrap_or_else(|| {
        eprintln!("Unsupported HTTP method: {method}");
        std::process::exit(1);
    });

    // Parse path and query string the same way the real server does.
    let (clean_path, query) = match path.split_once('?') {
        Some((p, q)) => (p.to_string(), Some(q.to_string())),
        None => (path, None),
    };

    match http_server::execute_route_for_test(
        program, router, resolver, clean_path, method_h, query, None, true,
    )
    .await
    {
        Ok((value, html_chunks, pending)) => {
            use ryo::runtime::value::ValueKind;
            match value.kind() {
                ValueKind::Response(r) => {
                    println!("HTTP {}", r.status);
                    println!("Content-Type: {}", r.content_type);
                    if let Some(loc) = &r.redirect_location {
                        println!("Location: {loc}");
                    }
                    println!();
                    println!("{}", r.body);
                }
                ValueKind::Null => {
                    println!("HTTP 204 No Content");
                }
                ValueKind::Str(s) => {
                    println!("HTTP 200");
                    println!("Content-Type: text/plain");
                    println!();
                    println!("{s}");
                }
                _ => {
                    // HTML or any other value — print chunks if any, else debug
                    if !html_chunks.is_empty() {
                        println!("HTTP 200");
                        println!("Content-Type: text/html");
                        println!();
                        for chunk in &html_chunks {
                            print!("{chunk}");
                        }
                        println!();
                    } else {
                        println!("HTTP 200");
                        println!();
                        println!("{value:?}");
                    }
                }
            }
            if !pending.is_empty() {
                eprintln!(
                    "({} pending event(s) not dispatched in test mode)",
                    pending.len()
                );
            }
        }
        Err(e) => eprintln!("Error: {e}"),
    }
}

fn get_program_from_file(
    path: &str,
) -> Result<(ast::Program, resolver::Resolver), error::SemanticError> {
    let src = std::fs::read_to_string(path).expect("failed to read file");

    let tokens = match lexer::lex_all(&src) {
        Ok(t) => t,
        Err(e) => {
            diagnostic::print_diagnostic(path, &src, e.span, &e.message, "LexError");
            std::process::exit(1);
        }
    };

    let mut p = parser::Parser::new(tokens);
    let mut program = match p.parse_program() {
        Ok(p) => p,
        Err(e) => {
            diagnostic::print_diagnostic(path, &src, e.span, &e.message, "ParseError");
            std::process::exit(1);
        }
    };

    // Resolve imports before semantic resolution
    let abs_path = std::path::Path::new(path)
        .canonicalize()
        .unwrap_or_else(|_| std::path::PathBuf::from(path));
    let mut module_loader = loader::ModuleLoader::new();
    module_loader.set_next_expr_id(p.next_expr_id());
    if let Err(e) = module_loader.resolve_imports(&mut program, &abs_path) {
        eprintln!("Import error: {e}");
        std::process::exit(1);
    }

    let mut res = resolver::Resolver::new();

    if let Err(e) = res.resolve(&mut program) {
        diagnostic::print_semantic_error(path, &src, &e);
        std::process::exit(1);
    }

    // Print any non-fatal resolver warnings.
    for w in &res.warnings {
        eprintln!("{w}");
    }

    optimize::optimize_program(&mut program);

    Ok((program, res))
}

fn get_program_for_build(
    path: &str,
) -> Result<(ast::Program, resolver::Resolver, loader::ModuleLoader), error::SemanticError> {
    let src = std::fs::read_to_string(path).expect("failed to read file");

    let tokens = match lexer::lex_all(&src) {
        Ok(t) => t,
        Err(e) => {
            diagnostic::print_diagnostic(path, &src, e.span, &e.message, "LexError");
            std::process::exit(1);
        }
    };

    let mut p = parser::Parser::new(tokens);
    let mut program = match p.parse_program() {
        Ok(p) => p,
        Err(e) => {
            diagnostic::print_diagnostic(path, &src, e.span, &e.message, "ParseError");
            std::process::exit(1);
        }
    };

    let abs_path = std::path::Path::new(path)
        .canonicalize()
        .unwrap_or_else(|_| std::path::PathBuf::from(path));
    let mut module_loader = loader::ModuleLoader::new();
    module_loader.set_next_expr_id(p.next_expr_id());
    if let Err(e) = module_loader.resolve_imports(&mut program, &abs_path) {
        eprintln!("Import error: {e}");
        std::process::exit(1);
    }

    let mut res = resolver::Resolver::new();

    if let Err(e) = res.resolve(&mut program) {
        diagnostic::print_semantic_error(path, &src, &e);
        std::process::exit(1);
    }

    for w in &res.warnings {
        eprintln!("{w}");
    }

    optimize::optimize_program(&mut program);

    Ok((program, res, module_loader))
}

fn build_binary(
    program: ast::Program,
    _resolver: resolver::Resolver,
    module_loader: loader::ModuleLoader,
    source_file: &str,
    output: Option<&str>,
) {
    use ryo::runtime::functions::build_registry;
    use ryo::runtime::jit::aot;

    // Determine output path: -o flag, or stem of source file.
    let out_path = match output {
        Some(o) => o.to_string(),
        None => {
            let stem = std::path::Path::new(source_file)
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("out");
            stem.to_string()
        }
    };

    println!("   Compiling  {source_file}");

    // Build function registry.
    let funcs = build_registry(&program);

    // AOT compile all eligible route handlers.
    let aot_output = match aot::compile(&program.server.routes, &funcs) {
        Ok(o) => o,
        Err(e) => {
            eprintln!("error: AOT compilation failed: {e}");
            std::process::exit(1);
        }
    };

    let aot_count = aot_output.compiled.len();
    let interp_count = aot_output.total_routes - aot_count;
    println!(
        "   Routes     {} total  ({aot_count} native, {interp_count} interpreter)",
        aot_output.total_routes
    );

    // Create a temp directory for intermediate files.
    let tmpdir = std::env::temp_dir().join(format!("ryo_build_{}", std::process::id()));
    std::fs::create_dir_all(&tmpdir).unwrap_or_else(|e| {
        eprintln!("error: cannot create temp dir: {e}");
        std::process::exit(1);
    });

    let routes_o = tmpdir.join("routes.o");
    let entry_c = tmpdir.join("entry.c");
    let entry_o = tmpdir.join("entry.o");

    // Write the object file.
    if let Err(e) = std::fs::write(&routes_o, &aot_output.object_bytes) {
        eprintln!("error: cannot write routes.o: {e}");
        std::process::exit(1);
    }

    // Collect source files for embedding.
    let main_source = std::fs::read_to_string(source_file).expect("failed to read source file");
    let mut imports_map = std::collections::HashMap::<String, String>::new();
    for path in module_loader.loaded_sources() {
        if let Ok(src) = std::fs::read_to_string(path) {
            imports_map.insert(path.display().to_string(), src);
        }
    }
    let imports_json = serde_json::to_string(&imports_map).unwrap_or_else(|_| "{}".to_string());

    // Generate entry.c
    let entry_source = generate_entry_c(&main_source, &imports_json, &aot_output.compiled);
    if let Err(e) = std::fs::write(&entry_c, &entry_source) {
        eprintln!("error: cannot write entry.c: {e}");
        std::process::exit(1);
    }

    // Compile entry.c → entry.o
    let cc_flags = platform_cc_flags();
    let cc_status = std::process::Command::new("cc")
        .args(&cc_flags)
        .args(["-c", "-o"])
        .arg(&entry_o)
        .arg(&entry_c)
        .status();

    match cc_status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!("error: cc failed with {s}");
            let _ = std::fs::remove_dir_all(&tmpdir);
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("error: cannot run cc: {e}");
            let _ = std::fs::remove_dir_all(&tmpdir);
            std::process::exit(1);
        }
    }

    // Locate libryo.a
    let lib_path = find_libryo().unwrap_or_else(|| {
        eprintln!("error: cannot find libryo.a");
        eprintln!("  Build it first with: cargo build --release");
        eprintln!("  Or set RYOLIB=/path/to/dir/containing/libryo.a");
        let _ = std::fs::remove_dir_all(&tmpdir);
        std::process::exit(1);
    });

    // Link: entry.o + routes.o + libryo.a → output
    let mut link_cmd = std::process::Command::new("cc");
    link_cmd
        .args(&cc_flags)
        .arg("-o")
        .arg(&out_path)
        .arg(&entry_o)
        .arg(&routes_o)
        .arg(&lib_path);

    // Add platform-specific system libraries.
    #[cfg(target_os = "macos")]
    {
        link_cmd.args([
            "-framework",
            "CoreFoundation",
            "-framework",
            "Security",
            "-framework",
            "SystemConfiguration",
            "-liconv",
            "-lm",
            "-lresolv",
        ]);
    }
    #[cfg(target_os = "linux")]
    {
        link_cmd.args(["-lpthread", "-ldl", "-lm", "-lgcc_s"]);
    }

    let link_status = link_cmd.status();
    match link_status {
        Ok(s) if s.success() => {}
        Ok(s) => {
            eprintln!("error: link failed with {s}");
            let _ = std::fs::remove_dir_all(&tmpdir);
            std::process::exit(1);
        }
        Err(e) => {
            eprintln!("error: cannot run linker: {e}");
            let _ = std::fs::remove_dir_all(&tmpdir);
            std::process::exit(1);
        }
    }

    // Cleanup temp files.
    let _ = std::fs::remove_dir_all(&tmpdir);

    println!("   Output     ./{out_path}");
    println!("   Done");
}

/// Generate the C entry stub that embeds source + AOT route table.
fn generate_entry_c(
    source: &str,
    imports_json: &str,
    compiled_routes: &[ryo::runtime::jit::aot::CompiledRoute],
) -> String {
    let mut c = String::new();

    c.push_str("#include <stdlib.h>\n#include <string.h>\n#include <stdio.h>\n\n");

    // Embed main source as a byte array.
    c.push_str("static const unsigned char _source[] = {");
    for (i, b) in source.as_bytes().iter().enumerate() {
        if i % 16 == 0 {
            c.push_str("\n  ");
        }
        c.push_str(&format!("0x{b:02x},"));
    }
    c.push_str("\n};\n");
    c.push_str(&format!(
        "static const unsigned long _source_len = {};\n\n",
        source.len()
    ));

    // Embed imports JSON as a byte array.
    c.push_str("static const unsigned char _imports[] = {");
    for (i, b) in imports_json.as_bytes().iter().enumerate() {
        if i % 16 == 0 {
            c.push_str("\n  ");
        }
        c.push_str(&format!("0x{b:02x},"));
    }
    c.push_str("\n};\n");
    c.push_str(&format!(
        "static const unsigned long _imports_len = {};\n\n",
        imports_json.len()
    ));

    // Declare AOT route symbols.
    for route in compiled_routes {
        c.push_str(&format!(
            "extern unsigned long {}(void*, const unsigned long*, unsigned int);\n",
            route.symbol_name
        ));
    }
    c.push('\n');

    // Route entry struct + table.
    c.push_str("struct ryo_aot_entry { unsigned long span_start; unsigned long span_end; void* fn_ptr; };\n");

    if compiled_routes.is_empty() {
        c.push_str("static struct ryo_aot_entry _routes[] = {{0,0,0}};\n");
        c.push_str("static const unsigned long _routes_count = 0;\n\n");
    } else {
        c.push_str("static struct ryo_aot_entry _routes[] = {\n");
        for route in compiled_routes {
            c.push_str(&format!(
                "  {{{}, {}, (void*){}}},\n",
                route.span_start, route.span_end, route.symbol_name
            ));
        }
        c.push_str("};\n");
        c.push_str(&format!(
            "static const unsigned long _routes_count = {};\n\n",
            compiled_routes.len()
        ));
    }

    // Declare ryo_boot.
    c.push_str("extern int ryo_boot(\n");
    c.push_str("    const unsigned char* src, unsigned long src_len,\n");
    c.push_str("    const unsigned char* imports, unsigned long imports_len,\n");
    c.push_str("    unsigned short port,\n");
    c.push_str("    const struct ryo_aot_entry* routes, unsigned long route_count\n");
    c.push_str(");\n\n");

    // main()
    c.push_str("int main(int argc, char** argv) {\n");
    c.push_str("    unsigned short port = 8080;\n");
    c.push_str("    const char* pe = getenv(\"PORT\");\n");
    c.push_str("    if (pe) port = (unsigned short)atoi(pe);\n");
    c.push_str("    for (int i = 1; i < argc; i++) {\n");
    c.push_str("        if (strcmp(argv[i], \"--port\") == 0 && i+1 < argc) {\n");
    c.push_str("            port = (unsigned short)atoi(argv[++i]);\n");
    c.push_str("            break;\n");
    c.push_str("        }\n");
    c.push_str("    }\n");
    c.push_str("    return ryo_boot(_source, _source_len, _imports, _imports_len, port, _routes, _routes_count);\n");
    c.push_str("}\n");

    c
}

/// Detect platform-specific flags for cc/linker invocations.
/// On macOS: passes -mmacosx-version-min to suppress platform warnings.
/// On other platforms: returns nothing.
#[cfg(target_os = "macos")]
fn platform_cc_flags() -> Vec<String> {
    if let Ok(v) = std::env::var("MACOSX_DEPLOYMENT_TARGET") {
        return vec![format!("-mmacosx-version-min={v}")];
    }
    // Prefer the SDK version — this matches what `cc` uses when compiling
    // bundled C code (e.g. sqlite3), so the linker won't warn about a
    // version mismatch between objects.
    if let Ok(out) = std::process::Command::new("xcrun")
        .args(["--show-sdk-version"])
        .output()
    {
        let ver = String::from_utf8_lossy(&out.stdout).trim().to_string();
        if !ver.is_empty() {
            return vec![format!("-mmacosx-version-min={ver}")];
        }
    }
    vec![]
}

#[cfg(not(target_os = "macos"))]
fn platform_cc_flags() -> Vec<String> {
    vec![]
}

/// Search for libryo.a in standard locations.
fn find_libryo() -> Option<std::path::PathBuf> {
    // 1. RYOLIB env var
    if let Ok(dir) = std::env::var("RYOLIB") {
        let p = std::path::PathBuf::from(&dir).join("libryo.a");
        if p.exists() {
            return Some(p);
        }
    }

    // 2. Next to the ryo binary
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let p = dir.join("libryo.a");
        if p.exists() {
            return Some(p);
        }
        // 3. ../lib/ relative to binary
        let p = dir.join("../lib/libryo.a");
        if p.exists() {
            return Some(p);
        }
    }

    // 4. target/release and target/debug in current working dir
    for profile in &["release", "debug"] {
        let p = std::path::PathBuf::from(format!("target/{profile}/libryo.a"));
        if p.exists() {
            return Some(p);
        }
    }

    None
}

// Multi-threaded runtime — HTTP request handling stays on the main thread
// via LocalSet + spawn_local (Value is !Send / Rc-based), while WS
// connections (tokio::spawn) distribute across worker threads for higher
// throughput.  The blocking thread-pool is also multi-threaded.
#[tokio::main(flavor = "multi_thread")]
async fn main() {
    let cli = Cli::parse();

    match cli.command {
        Commands::Run {
            file,
            host,
            port,
            verbose,
            admin,
        } => {
            let (program, resolver) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });
            let addr = http_server::resolve_listen_addr(&program, host, port).unwrap_or_else(|e| {
                eprintln!("Server config error: {e}");
                std::process::exit(1);
            });
            run_server(
                program,
                resolver,
                addr,
                true,
                http_server::ServeOptions::for_cli(verbose, admin),
            )
            .await;
        }
        Commands::Dev {
            file,
            host,
            port,
            verbose,
            admin,
        } => {
            let (program, resolver) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });
            let addr = http_server::resolve_listen_addr(&program, host, port).unwrap_or_else(|e| {
                eprintln!("Server config error: {e}");
                std::process::exit(1);
            });
            run_server(
                program,
                resolver,
                addr,
                false,
                http_server::ServeOptions::for_cli(verbose, admin),
            )
            .await;
        }
        Commands::Build { file, output } => {
            let (program, resolver, module_loader) =
                get_program_for_build(&file).unwrap_or_else(|e| {
                    eprintln!("Semantic error: {}", e.message);
                    std::process::exit(1);
                });
            build_binary(program, resolver, module_loader, &file, output.as_deref());
        }
        Commands::Call { file, method, path } => {
            let (program, resolver) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });
            execute_path(program, resolver, method, path).await;
        }
        Commands::PrintAst { file } => {
            let (program, _) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e);
                std::process::exit(1);
            });
            print_program(&program);
        }
        Commands::Format { file, stdin, check } => {
            let (source, path) = if stdin {
                use std::io::Read;
                let mut buf = String::new();
                std::io::stdin()
                    .read_to_string(&mut buf)
                    .unwrap_or_else(|e| {
                        eprintln!("Failed to read stdin: {e}");
                        std::process::exit(1);
                    });
                (buf, None)
            } else {
                let p = file.unwrap_or_else(|| {
                    eprintln!("Either provide a file path or use --stdin");
                    std::process::exit(1);
                });
                let src = std::fs::read_to_string(&p).unwrap_or_else(|e| {
                    eprintln!("Cannot read {p}: {e}");
                    std::process::exit(1);
                });
                (src, Some(p))
            };
            let formatted = fmt::format_source(&source);
            if check {
                if formatted != source {
                    std::process::exit(1);
                }
            } else if stdin {
                print!("{formatted}");
            } else if let Some(p) = path {
                std::fs::write(&p, &formatted).unwrap_or_else(|e| {
                    eprintln!("Cannot write {p}: {e}");
                    std::process::exit(1);
                });
                println!("Formatted {p}");
            }
        }
        Commands::Lsp => {
            ryo::lsp::run_lsp().unwrap_or_else(|e| {
                eprintln!("LSP error: {e}");
                std::process::exit(1);
            });
        }
        Commands::Test {
            file,
            filter,
            serial,
            timeout,
            verbose,
            fail_fast,
        } => {
            use ryo::runtime::test_runner::{TestRunConfig, run_tests};

            let target = file.unwrap_or_else(|| ".".to_string());

            // Collect .ryo files to test
            let paths = collect_test_files(&target);
            if paths.is_empty() {
                eprintln!("No .ryo test files found in '{target}'");
                std::process::exit(1);
            }

            let config = TestRunConfig {
                filter,
                serial,
                default_timeout_ms: timeout,
                verbose,
                fail_fast,
            };

            let mut total_passed = 0usize;
            let mut total_failed = 0usize;
            let mut any_failure = false;

            for path in &paths {
                let (program, resolver) = get_program_from_file(path).unwrap_or_else(|e| {
                    eprintln!("Semantic error in {path}: {}", e.message);
                    std::process::exit(1);
                });

                if program.tests.is_empty() {
                    continue;
                }

                if paths.len() > 1 && verbose {
                    println!("\n  {path}");
                }

                let summary = run_tests(&program, &resolver, &config).await;
                total_passed += summary.passed();
                total_failed += summary.failed();
                if !summary.all_passed() {
                    any_failure = true;
                    if fail_fast {
                        break;
                    }
                }
            }

            if paths.len() > 1 {
                println!();
                if total_failed == 0 {
                    println!(
                        "  \x1b[32m{total_passed} passed\x1b[0m · 0 failed · {} total",
                        total_passed + total_failed
                    );
                } else {
                    println!(
                        "  \x1b[32m{total_passed} passed\x1b[0m · \x1b[31m{total_failed} failed\x1b[0m · {} total",
                        total_passed + total_failed
                    );
                }
            }

            if any_failure {
                std::process::exit(1);
            }
        }
    }
}

/// Collect `.ryo` files for testing. If `target` is a file, return it directly.
/// If a directory, recursively find all `*_test.ryo` files and files in `tests/` dirs.
fn collect_test_files(target: &str) -> Vec<String> {
    let path = std::path::Path::new(target);
    if path.is_file() {
        return vec![target.to_string()];
    }
    if !path.is_dir() {
        return vec![];
    }

    let mut files = Vec::new();
    collect_ryo_files_recursive(path, &mut files);
    files.sort();
    files
}

fn collect_ryo_files_recursive(dir: &std::path::Path, out: &mut Vec<String>) {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(_) => return,
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            // Skip target/ and hidden directories
            let name = entry.file_name();
            let name_str = name.to_string_lossy();
            if name_str.starts_with('.') || name_str == "target" {
                continue;
            }
            collect_ryo_files_recursive(&path, out);
        } else if let Some(ext) = path.extension() {
            if ext == "ryo" {
                // Include files named *_test.ryo, or any .ryo files in a tests/ directory
                let file_name = path.file_name().unwrap_or_default().to_string_lossy();
                let in_tests_dir = path
                    .parent()
                    .and_then(|p| p.file_name())
                    .map(|n| n == "tests")
                    .unwrap_or(false);
                if file_name.ends_with("_test.ryo") || in_tests_dir {
                    out.push(path.to_string_lossy().to_string());
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn run_command_accepts_verbose_and_admin_flags() {
        let cli = Cli::try_parse_from(["ryo", "run", "app.ryo", "--verbose", "--admin"])
            .expect("run cli parse");

        match cli.command {
            Commands::Run { verbose, admin, .. } => {
                assert!(verbose);
                assert!(admin);
            }
            _ => panic!("expected run command"),
        }
    }

    #[test]
    fn dev_command_accepts_debug_alias_for_verbose() {
        let cli = Cli::try_parse_from(["ryo", "dev", "app.ryo", "--debug"]).expect("dev cli parse");

        match cli.command {
            Commands::Dev { verbose, admin, .. } => {
                assert!(verbose);
                assert!(!admin);
            }
            _ => panic!("expected dev command"),
        }
    }
}
