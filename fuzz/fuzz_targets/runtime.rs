#![no_main]

//! Runtime / compile-pipeline fuzz target (roadmap #52).
//!
//! Exercises the full pre-execution pipeline on arbitrary source:
//! lexer → parser → optimizer → resolver. A panic or unwrap anywhere
//! in those passes fails the target. Graceful `Err(...)` returns are
//! silently ignored — only crashes count.
//!
//! We deliberately stop short of `Executor::run()` because full
//! execution can touch disk / network / spawn threads, which breaks
//! libFuzzer's determinism.

use libfuzzer_sys::fuzz_target;
use ryo::compiler::lexer::lex_all;
use ryo::compiler::optimize;
use ryo::compiler::parser::Parser;
use ryo::compiler::resolver::Resolver;

fuzz_target!(|data: &[u8]| {
    let Ok(src) = std::str::from_utf8(data) else {
        return;
    };

    // Bound source size to keep each iteration cheap.
    if src.len() > 64 * 1024 {
        return;
    }

    let tokens = match lex_all(src) {
        Ok(t) => t,
        Err(_) => return,
    };

    let mut parser = Parser::new(tokens);
    let mut program = match parser.parse_program() {
        Ok(p) => p,
        Err(_) => return,
    };

    optimize::optimize_program(&mut program);

    let mut resolver = Resolver::new();
    let _ = resolver.resolve(&mut program);
});
