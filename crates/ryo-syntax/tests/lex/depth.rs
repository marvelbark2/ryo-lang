//! Nesting of strings, holes and markup: to depth 256, which §1.4 asks for,
//! token by token; and to 100,000, for stack and time.

use std::time::{Duration, Instant};

use ryo_syntax::SyntaxKind as K;
use ryo_syntax::lex::Lexer;
use ryo_syntax::token::{LexContext, Token, TokenSource};

use crate::support::{CONTEXTS, context_after, tokens};

/// A level of nesting: its text before and after the next level, and the
/// kinds of the tokens of each.
type Level = (&'static str, &'static [K], &'static str, &'static [K]);

const LEVELS: [Level; 8] = [
    (
        "\"a{",
        &[K::STRING_START, K::STRING_PART, K::L_BRACE],
        "}\"",
        &[K::R_BRACE, K::STRING_END],
    ),
    (
        "<p>{",
        &[K::TAG_START, K::HTML_NAME, K::TAG_END, K::L_BRACE],
        "}b</p>",
        &[
            K::R_BRACE,
            K::TEXT,
            K::END_TAG_START,
            K::HTML_NAME,
            K::TAG_END,
        ],
    ),
    (
        "<P a={",
        &[K::TAG_START, K::UPPER, K::ATTR_NAME, K::EQ, K::L_BRACE],
        "} />",
        &[K::R_BRACE, K::TAG_SELF_CLOSE],
    ),
    ("{", &[K::L_BRACE], "}", &[K::R_BRACE]),
    (
        "<>\n{",
        &[K::FRAGMENT_START, K::TEXT, K::L_BRACE],
        "}</>",
        &[K::R_BRACE, K::FRAGMENT_END],
    ),
    (
        ".{ c: (",
        &[K::DOT_L_BRACE, K::LOWER, K::COLON, K::L_PAREN],
        ") }",
        &[K::R_PAREN, K::R_BRACE],
    ),
    (
        "<img b=\"{",
        &[
            K::TAG_START,
            K::HTML_NAME,
            K::ATTR_NAME,
            K::EQ,
            K::STRING_START,
            K::L_BRACE,
        ],
        "}\">",
        &[K::R_BRACE, K::STRING_END, K::TAG_END],
    ),
    (
        "sql\"{",
        &[K::SQL_START, K::L_BRACE],
        " }}\"",
        &[K::R_BRACE, K::STRING_PART, K::STRING_END],
    ),
];

/// `depth` levels, chosen by `pick`, around the name `x`: the text and the
/// kinds of its tokens.
fn nested(depth: usize, pick: impl Fn(usize) -> usize) -> (String, Vec<K>) {
    let levels: Vec<&Level> = (0..depth)
        .map(|i| &LEVELS[pick(i) % LEVELS.len()])
        .collect();
    let mut text = String::new();
    let mut kinds = Vec::new();
    for level in &levels {
        text.push_str(level.0);
        kinds.extend(level.1);
    }
    text.push('x');
    kinds.push(K::LOWER);
    for level in levels.iter().rev() {
        text.push_str(level.2);
        kinds.extend(level.3);
    }
    (text, kinds)
}

/// Ways to choose the levels: each alone, in turn, and scattered.
fn picks() -> Vec<Box<dyn Fn(usize) -> usize>> {
    let mut picks: Vec<Box<dyn Fn(usize) -> usize>> = Vec::new();
    for one in 0..LEVELS.len() {
        picks.push(Box::new(move |_| one));
    }
    picks.push(Box::new(|i| i));
    picks.push(Box::new(|i| i * i / 3 + i % 5));
    picks
}

#[test]
fn every_nesting_to_depth_256_is_read_exactly() {
    for (n, pick) in picks().iter().enumerate() {
        for depth in [1, 2, 3, 7, 64, 255, 256, 257] {
            let (text, kinds) = nested(depth, pick);
            let t = tokens(&format!("{text} y"));
            let read: Vec<K> = t.iter().map(|t| t.kind).collect();
            assert_eq!(read[..kinds.len()], kinds, "pick {n}, depth {depth}");
            assert_eq!(read[kinds.len()..], [K::LOWER, K::EOF]);
            assert!(t.iter().all(|t| t.errors.is_empty()));
        }
    }
}

const DEEP: usize = 100_000;

/// Runs `f` on a thread with a stack of 128 KiB, far too small for one call
/// per level, and checks that it takes no more than 20 seconds: a time per
/// token that grew with the depth would take hours.
fn on_a_small_stack(f: impl FnOnce() + Send + 'static) {
    let begun = Instant::now();
    let done = std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(f)
        .expect("a thread")
        .join();
    assert!(done.is_ok(), "the thread panicked");
    let took = begun.elapsed();
    assert!(took < Duration::from_secs(20), "{took:?}");
}

#[test]
fn nesting_to_depth_100_000_takes_no_stack_and_linear_time() {
    on_a_small_stack(|| {
        for pick in picks() {
            let (text, kinds) = nested(DEEP, pick);
            let t = tokens(&text);
            assert!(
                t.iter()
                    .map(|t| t.kind)
                    .eq(kinds.into_iter().chain([K::EOF]))
            );
            assert!(t.iter().all(|t| t.errors.is_empty()));
        }
    });
}

#[test]
fn going_back_at_depth_100_000_takes_constant_time_and_no_memory() {
    on_a_small_stack(|| {
        let (text, _) = nested(DEEP, |i| i);
        let mut lexer = Lexer::new(&text);
        let mut last: Option<Token> = None;
        let mut marks = Vec::new();
        loop {
            // As the parser core does: a checkpoint before every token, and
            // the token read twice.
            let before = lexer.checkpoint();
            let ctx = context_after(last.as_ref(), &text);
            let first = lexer.next_token(ctx);
            lexer.rewind(before);
            let token = lexer.next_token(ctx);
            assert_eq!(first, token);
            marks.push((before, ctx, token.kind));
            if token.kind == K::EOF {
                break;
            }
            last = Some(token);
        }
        let held = lexer.heap_bytes();
        // At most a frame of 16 bytes, at twice its capacity, for each of
        // the at most 3 modes a level enters.
        assert!(held <= DEEP * 3 * 32, "{held}");
        for (before, ctx, kind) in marks.iter().rev() {
            lexer.rewind(*before);
            assert_eq!(lexer.next_token(*ctx).kind, *kind);
        }
        assert_eq!(lexer.heap_bytes(), held);
    });
}

#[test]
fn the_end_of_a_long_text_costs_nothing_to_read_again() {
    // What a grammar does that unwinds from many levels, each in another
    // context: `EOF` names the line of the string it was found in.
    on_a_small_stack(|| {
        let text = format!("{}\"{{x}}", "a\n".repeat(2 * 1024 * 1024));
        let mut lexer = Lexer::new(&text);
        while lexer.next_token(LexContext::Code).kind != K::EOF {}
        let begun = Instant::now();
        for ctx in CONTEXTS.iter().cycle().take(DEEP) {
            let before = lexer.checkpoint();
            let end = lexer.next_token(*ctx);
            assert!(end.errors[0].message.contains("line 2097153 "));
            lexer.rewind(before);
            // Not only at the end: counting the lines each time takes minutes.
            assert!(begun.elapsed() < Duration::from_secs(20));
        }
    });
}

#[test]
fn deep_text_that_is_never_closed_ends() {
    on_a_small_stack(|| {
        for level in LEVELS {
            let text = level.0.repeat(DEEP);
            let t = tokens(&text);
            assert_eq!(t.len(), level.1.len() * DEEP + 1);
            // And closed without having been opened.
            let text = level.2.repeat(DEEP);
            assert!(tokens(&text).len() > 1);
        }
    });
}
