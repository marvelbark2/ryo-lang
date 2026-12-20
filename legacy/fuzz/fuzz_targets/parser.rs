#![no_main]

//! Parser fuzz target (roadmap #51).
//!
//! Feeds arbitrary UTF-8 strings into the lexer + parser.
//! Any panic (including unwrap/expect) fails the target; graceful
//! `ParseError` / `LexError` returns are ignored.

use libfuzzer_sys::fuzz_target;
use ryo::compiler::lexer::lex_all;
use ryo::compiler::parser::Parser;

fuzz_target!(|data: &[u8]| {
    let Ok(src) = std::str::from_utf8(data) else {
        return;
    };

    let tokens = match lex_all(src) {
        Ok(t) => t,
        Err(_) => return,
    };

    let mut p = Parser::new(tokens);
    let _ = p.parse_program();
});
