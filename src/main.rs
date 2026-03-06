use clap::{Parser, Subcommand};
use std::{net::SocketAddr, sync::Arc};

use ryo_lang::compiler::{ast, lexer, loader, parser, pretty, resolver};
use ryo_lang::core::{diagnostic, error};
use ryo_lang::server::{routes, server as http_server};

#[derive(Parser)]
#[command(name = "myapp")]
#[command(about = "A CLI application with subcommands", long_about = None)]
struct Cli {
    #[command(subcommand)]
    command: Commands,

    file: String,
}

#[derive(Subcommand)]
enum Commands {
    /// Start the server
    Serve {
        /// Port to listen on
        #[arg(short, long, default_value = "8080")]
        port: u16,
    },
    /// Print the abstract syntax tree
    PrintAst,

    Test {
        method: String,
        path: String,
    },
}

fn print_program(program: &ast::Program) {
    let str_p = pretty::format_program(program);
    println!("{str_p}");
}

async fn run_server(program: ast::Program, resolver: resolver::Resolver, addr: SocketAddr) {
    let program = Arc::new(program);
    let resolver = Arc::new(resolver);

    let router = Arc::new(routes::Router::compile(&program));

    if let Err(e) = http_server::serve(program, router, resolver, addr).await {
        eprintln!("server error: {e}");
        std::process::exit(1);
    }
}

fn execute_path(program: ast::Program, resolver: resolver::Resolver, method: String, path: String) {
    let program = Arc::new(program);
    let resolver = Arc::new(resolver);

    let router = Arc::new(routes::Router::compile(&program));

    let method_h = http_server::string_to_method(&method).unwrap_or_else(|| {
        eprintln!("Unsupported HTTP method: {method}");
        std::process::exit(1);
    });

    match http_server::execute_route(program, router, resolver, path, method_h, None) {
        Ok((v, _pending)) => println!("Response: {:?}", v),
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

// Single-threaded async runtime — Value is !Send (uses Rc), so all request
// handling must stay on one OS thread. Async I/O still provides full
// concurrency (like Node.js). The blocking thread-pool remains multi-threaded
// for spawn_blocking (e.g. EventBus handlers).
#[tokio::main(flavor = "current_thread")]
async fn main() {
    let cli = Cli::parse();

    match cli.command {
        Commands::Serve { port } => {
            let path = cli.file;
            let (program, resolver) = get_program_from_file(&path).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            run_server(program, resolver, addr).await;
        }
        Commands::PrintAst => {
            let path = cli.file;
            let (program, _) = get_program_from_file(&path).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e);
                std::process::exit(1);
            });
            print_program(&program);
        }
        Commands::Test { method, path } => {
            let file = cli.file;
            let (program, resolver) = get_program_from_file(&file).unwrap_or_else(|e| {
                eprintln!("Semantic error: {}", e.message);
                std::process::exit(1);
            });
            execute_path(program, resolver, method, path);
        }
    }
}
