//! Going back (protocol item 9), the independence of `ERROR_TOKEN` from the
//! context (item 8), and the bound on the mode state.

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::lex::{Checkpoint, Lexer};
use ryo_syntax::token::{LexContext, Token, TokenSource};

use crate::support::{CONTEXTS, context_after, tokens};

/// Texts that enter every mode, well formed and not.
pub const TEXTS: [&str; 14] = [
    "let x = f(1.5, 'a') // c\n/// d\nreturn x ?? y?.z",
    "\"a{b(\"{c}\")}d{.{ e: { f } }}\" + sql\"{g}\" sh\"h\"",
    "<a b=\"c{d}\" e={f} g='h'>i{<j/>}<!-- k --><>l</></a> < m",
    "<ui.Card><br><script>a < b</script><pre>{c}</pre></ui.Card>",
    "Map<str, List<int>>= \"/{a}\" </b> <> <c>",
    "\"{a",
    "\"{}\" \"\\q{b}\\u{}\" 'c\rd'",
    "<p \u{1}>\u{2}< {#}\u{3}</p é>",
    "a // \u{1}\r b\nc\rd",
    "camelCase 1__0 é t\"x\" html\"{y}\" get\"z\"",
    "}}}{{{ \"{}}}\" <a>}}</a>}",
    "<a.b.c-d></a.b",
    "<style></script>",
    "<!doctype html> <a><!doctype></a><!--",
];

/// Every token of `src` with the checkpoint taken before it.
fn walk<'a>(src: &'a str) -> (Lexer<'a>, Vec<(Checkpoint, LexContext, Token)>) {
    let mut lexer = Lexer::new(src);
    let mut read: Vec<(Checkpoint, LexContext, Token)> = Vec::new();
    loop {
        let ctx = context_after(read.last().map(|(_, _, t)| t), src);
        let before = lexer.checkpoint();
        let token = lexer.next_token(ctx);
        let end = token.kind == K::EOF;
        read.push((before, ctx, token));
        if end {
            return (lexer, read);
        }
    }
}

#[test]
fn a_checkpoint_is_a_small_copy() {
    fn is_copy<T: Copy>() {}
    is_copy::<Checkpoint>();
    assert_eq!(size_of::<Checkpoint>(), 16);
}

#[test]
fn a_token_read_again_is_the_same_in_any_order() {
    for src in TEXTS {
        let (mut lexer, read) = walk(src);
        assert_eq!(
            read.iter().map(|(_, _, t)| t).collect::<Vec<_>>(),
            tokens(src).iter().collect::<Vec<_>>()
        );
        let held = lexer.heap_bytes();
        let n = read.len();
        // Backwards, then in a scattered order, each token and the next.
        let order = (0..n).rev().chain((0..n * 7).map(|i| i * 5 % n));
        for i in order {
            let (before, ctx, token) = &read[i];
            lexer.rewind(*before);
            assert_eq!(lexer.checkpoint(), *before);
            assert_eq!(lexer.next_token(*ctx), *token, "{src:?}");
            if let Some((_, ctx, next)) = read.get(i + 1) {
                assert_eq!(lexer.next_token(*ctx), *next, "{src:?}");
            }
        }
        assert_eq!(lexer.heap_bytes(), held, "reading again holds nothing more");
    }
}

#[test]
fn a_lookahead_in_other_contexts_leaves_no_trace() {
    for src in TEXTS {
        let expected = tokens(src);
        let mut lexer = Lexer::new(src);
        let mut last: Option<Token> = None;
        for token in &expected {
            let before = lexer.checkpoint();
            for ctx in CONTEXTS {
                // Three tokens on in this context, then back.
                for _ in 0..3 {
                    lexer.next_token(ctx);
                }
                lexer.rewind(before);
            }
            let read = lexer.next_token(context_after(last.as_ref(), src));
            assert_eq!(read, *token, "{src:?}");
            last = Some(read);
        }
    }
}

#[test]
fn an_error_token_is_one_in_every_context() {
    for src in TEXTS {
        let (mut lexer, read) = walk(src);
        let mut errors = 0;
        for (before, _, token) in &read {
            for ctx in CONTEXTS {
                lexer.rewind(*before);
                let other = lexer.next_token(ctx);
                assert_eq!(
                    other.kind == K::ERROR_TOKEN,
                    token.kind == K::ERROR_TOKEN,
                    "{src:?} at {:?} in {ctx:?}",
                    token.range
                );
                if token.kind == K::ERROR_TOKEN {
                    errors += 1;
                    assert_eq!(other, *token, "{src:?} in {ctx:?}");
                }
            }
        }
        assert!(errors % 4 == 0);
    }
}

#[test]
fn reading_one_token_a_million_times_holds_no_more() {
    // The opener of a string, of an element and of a hole, each deep in
    // others: what a parser does that reads each token in two contexts.
    let src = "\"{<a b={\"{<c>{d}</c>}\"}/>}\"";
    let (mut lexer, read) = walk(src);
    let mut most = 0;
    for round in 0..100_000 {
        for (before, ctx, token) in &read {
            lexer.rewind(*before);
            lexer.next_token(LexContext::Type);
            lexer.rewind(*before);
            assert_eq!(lexer.next_token(*ctx).kind, token.kind);
        }
        if round == 0 {
            most = lexer.heap_bytes();
        }
    }
    assert_eq!(lexer.heap_bytes(), most);
    assert!(most < 1024, "{most}");
}

#[test]
fn a_text_without_modes_holds_nothing() {
    let src = "let x = f(1, \"a\", 'b', re\"c\", [d]) { return .{ e: 2 } }\n".repeat(100);
    let (lexer, read) = walk(&src);
    assert_eq!(lexer.heap_bytes(), 0);
    assert!(read.iter().all(|(_, _, t)| t.errors.capacity() == 0));
}

#[test]
fn each_reading_names_the_string_it_ends_in() {
    // Read as a string, the first quote holds the second line's in a hole;
    // read as a path, it ends at the next, and a string opens on line 2.
    let src = "\"{'\"'}\n{'\"{b}c'}";
    let mut lexer = Lexer::new(src);
    let start = lexer.checkpoint();
    for (first, line) in [
        (LexContext::Code, "line 1 "),
        (LexContext::Path, "line 2 "),
        (LexContext::Code, "line 1 "),
    ] {
        lexer.rewind(start);
        let mut token = lexer.next_token(first);
        while token.kind != K::EOF {
            token = lexer.next_token(LexContext::Code);
        }
        for _ in 0..2 {
            let message = &token.errors[0].message;
            assert!(message.contains(line), "{first:?}: {message}");
            token = lexer.next_token(LexContext::Code);
        }
    }
}

#[test]
fn the_end_is_returned_again_and_again() {
    for src in TEXTS.into_iter().chain(["", " ", "// a"]) {
        let (mut lexer, read) = walk(src);
        let end = &read.last().expect("the end").2;
        assert_eq!(end.range.end() as usize, src.len());
        for ctx in CONTEXTS.iter().cycle().take(8) {
            let again = lexer.next_token(*ctx);
            assert_eq!(again.kind, K::EOF);
            assert_eq!(again.range, end.range);
            assert!(again.gap.is_empty());
        }
    }
}
