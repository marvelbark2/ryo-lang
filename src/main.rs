use clap::{Parser, Subcommand};
use std::{net::SocketAddr, sync::Arc};

use ryo_lang::compiler::{ast, lexer, loader, parser, pretty, resolver};
use ryo_lang::core::{diagnostic, error};
use ryo_lang::server::{routes, server as http_server};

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
        /// Port to listen on
        #[arg(short, long, default_value = "8080")]
        port: u16,
    },
    /// Start in development mode (interpreter only, no JIT)
    Dev {
        /// Path to the .ryo source file
        file: String,
        /// Port to listen on
        #[arg(short, long, default_value = "8080")]
        port: u16,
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
    Test {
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
) {
    let program = Arc::new(program);
    let resolver = Arc::new(resolver);

    let router = Arc::new(routes::Router::compile(&program));

    if let Err(e) = http_server::serve(program, router, resolver, addr, use_jit, None).await {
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
            use ryo_lang::runtime::value::ValueKind;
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

    res.resolve(&mut program)?;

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
    res.resolve(&mut program)?;

    Ok((program, res, module_loader))
}

fn build_binary(
    program: ast::Program,
    _resolver: resolver::Resolver,
    module_loader: loader::ModuleLoader,
    source_file: &str,
    output: Option<&str>,
) {
    use ryo_lang::runtime::functions::build_registry;
    use ryo_lang::runtime::jit::aot;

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
    let cc_status = std::process::Command::new("cc")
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

    // Locate libryo_lang.a
    let lib_path = find_libryo_lang().unwrap_or_else(|| {
        eprintln!("error: cannot find libryo_lang.a");
        eprintln!("  Build it first with: cargo build --release");
        eprintln!("  Or set RYOLIB=/path/to/dir/containing/libryo_lang.a");
        let _ = std::fs::remove_dir_all(&tmpdir);
        std::process::exit(1);
    });

    // Link: entry.o + routes.o + libryo_lang.a → output
    let mut link_cmd = std::process::Command::new("cc");
    link_cmd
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
    compiled_routes: &[ryo_lang::runtime::jit::aot::CompiledRoute],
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

/// Search for libryo_lang.a in standard locations.
fn find_libryo_lang() -> Option<std::path::PathBuf> {
    // 1. RYOLIB env var
    if let Ok(dir) = std::env::var("RYOLIB") {
        let p = std::path::PathBuf::from(&dir).join("libryo_lang.a");
        if p.exists() {
            return Some(p);
        }
    }

    // 2. Next to the ryo binary
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let p = dir.join("libryo_lang.a");
            if p.exists() {
                return Some(p);
            }
            // 3. ../lib/ relative to binary
            let p = dir.join("../lib/libryo_lang.a");
            if p.exists() {
                return Some(p);
            }
        }
    }

    // 4. target/release and target/debug in current working dir
    for profile in &["release", "debug"] {
        let p = std::path::PathBuf::from(format!("target/{profile}/libryo_lang.a"));
        if p.exists() {
            return Some(p);
        }
    }

    None
}

// Single-threaded async runtime — Value is !Send (uses Rc), so all request
// handling must stay on one OS thread. Async I/O still provides full
// concurrency (like Node.js). The blocking thread-pool remains multi-threaded
// for spawn_blocking (e.g. EventBus handlers).
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let cli = Cli::parse();

    match cli.command {
        Commands::Run { file, port } => {
            let (program, resolver) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            run_server(program, resolver, addr, true).await;
        }
        Commands::Dev { file, port } => {
            let (program, resolver) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            run_server(program, resolver, addr, false).await;
        }
        Commands::Build { file, output } => {
            let (program, resolver, module_loader) =
                get_program_for_build(&file).unwrap_or_else(|e| {
                    eprintln!("Semantic error: {}", e.message);
                    std::process::exit(1);
                });
            build_binary(program, resolver, module_loader, &file, output.as_deref());
        }
        Commands::Test { file, method, path } => {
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
    }
}
