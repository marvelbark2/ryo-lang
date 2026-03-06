use ryo_lang::compiler::lexer::lex_all;
use ryo_lang::compiler::token::TokenKind;

// ═══════════════════════════════════════════════════════════════════════════
// LEXER TESTS
// ═══════════════════════════════════════════════════════════════════════════

// ── Literals ───────────────────────────────────────────────────────────────

#[test]
fn lex_integer() {
    let tokens = lex_all("42").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Number(42.0));
    assert_eq!(tokens[1].kind, TokenKind::Eof);
}

#[test]
fn lex_float() {
    let tokens = lex_all("3.14").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Number(3.14));
}

#[test]
fn lex_zero() {
    let tokens = lex_all("0").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Number(0.0));
}

#[test]
fn lex_large_number() {
    let tokens = lex_all("999999999").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Number(999999999.0));
}

#[test]
fn lex_float_with_leading_zero() {
    let tokens = lex_all("0.5").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Number(0.5));
}

#[test]
fn lex_string_double_quotes() {
    let tokens = lex_all(r#""hello""#).unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Str("hello".into()));
}

#[test]
fn lex_string_single_quotes() {
    let tokens = lex_all("'hello'").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Str("hello".into()));
}

#[test]
fn lex_empty_string() {
    let tokens = lex_all(r#""""#).unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Str("".into()));
}

#[test]
fn lex_string_with_escapes() {
    let tokens = lex_all(r#""line\nnew""#).unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Str("line\nnew".into()));
}

#[test]
fn lex_string_with_tab_escape() {
    let tokens = lex_all(r#""col\tcol""#).unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Str("col\tcol".into()));
}

#[test]
fn lex_string_with_escaped_quote() {
    let tokens = lex_all(r#""say \"hi\"""#).unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Str("say \"hi\"".into()));
}

#[test]
fn lex_string_with_backslash_escape() {
    let tokens = lex_all(r#""path\\dir""#).unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Str("path\\dir".into()));
}

#[test]
fn lex_string_with_interpolation_syntax() {
    // Lexer itself just captures the raw string, interpolation is parsed later
    let tokens = lex_all(r#""Hello ${name}""#).unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Str("Hello ${name}".into()));
}

// ── Identifiers ────────────────────────────────────────────────────────────

#[test]
fn lex_simple_ident() {
    let tokens = lex_all("foo").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("foo".into()));
}

#[test]
fn lex_ident_with_underscore() {
    let tokens = lex_all("my_var").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("my_var".into()));
}

#[test]
fn lex_ident_starting_with_underscore() {
    let tokens = lex_all("_private").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("_private".into()));
}

#[test]
fn lex_ident_with_digits() {
    let tokens = lex_all("x2").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("x2".into()));
}

#[test]
fn lex_underscore_alone() {
    let tokens = lex_all("_").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Underscore);
}

// ── Keywords ───────────────────────────────────────────────────────────────

#[test]
fn lex_all_keywords() {
    let keywords = vec![
        ("server", TokenKind::KwServer),
        ("fn", TokenKind::KwFn),
        ("return", TokenKind::KwReturn),
        ("continue", TokenKind::KwContinue),
        ("break", TokenKind::KwBreak),
        ("let", TokenKind::KwLet),
        ("mut", TokenKind::KwMut),
        ("if", TokenKind::KwIf),
        ("else", TokenKind::KwElse),
        ("catch", TokenKind::KwCatch),
        ("while", TokenKind::KwWhile),
        ("for", TokenKind::KwFor),
        ("in", TokenKind::KwIn),
        ("match", TokenKind::KwMatch),
        ("get", TokenKind::KwGet),
        ("post", TokenKind::KwPost),
        ("put", TokenKind::KwPut),
        ("patch", TokenKind::KwPatch),
        ("delete", TokenKind::KwDelete),
        ("head", TokenKind::KwHead),
        ("options", TokenKind::KwOptions),
        ("true", TokenKind::KwTrue),
        ("false", TokenKind::KwFalse),
        ("null", TokenKind::KwNull),
    ];

    for (src, expected) in keywords {
        let tokens = lex_all(src).unwrap();
        assert_eq!(tokens[0].kind, expected, "Failed for keyword: {}", src);
    }
}

#[test]
fn lex_keyword_like_ident() {
    // "server_name" should be an ident, not a keyword
    let tokens = lex_all("server_name").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("server_name".into()));
}

#[test]
fn lex_bool_true() {
    let tokens = lex_all("true").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::KwTrue);
}

#[test]
fn lex_bool_false() {
    let tokens = lex_all("false").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::KwFalse);
}

#[test]
fn lex_null() {
    let tokens = lex_all("null").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::KwNull);
}

// ── Operators ──────────────────────────────────────────────────────────────

#[test]
fn lex_single_char_operators() {
    let ops = vec![
        ("+", TokenKind::Plus),
        ("-", TokenKind::Minus),
        ("*", TokenKind::Star),
        ("/", TokenKind::Slash),
        ("%", TokenKind::Percent),
        (".", TokenKind::Dot),
        ("!", TokenKind::Bang),
    ];
    for (src, expected) in ops {
        let tokens = lex_all(src).unwrap();
        assert_eq!(tokens[0].kind, expected, "Failed for op: {}", src);
    }
}

#[test]
fn lex_double_char_operators() {
    let ops = vec![
        ("==", TokenKind::EqEq),
        ("!=", TokenKind::Neq),
        ("<=", TokenKind::Lte),
        (">=", TokenKind::Gte),
        ("&&", TokenKind::AndAnd),
        ("||", TokenKind::OrOr),
        ("=>", TokenKind::Arrow),
        ("??", TokenKind::QQ),
        ("?.", TokenKind::QDot),
    ];
    for (src, expected) in ops {
        let tokens = lex_all(src).unwrap();
        assert_eq!(tokens[0].kind, expected, "Failed for op: {}", src);
    }
}

#[test]
fn lex_comparison_lt() {
    let tokens = lex_all("<").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Lt);
}

#[test]
fn lex_comparison_gt() {
    let tokens = lex_all(">").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Gt);
}

#[test]
fn lex_assignment() {
    let tokens = lex_all("=").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Eq);
}

// ── Punctuation ────────────────────────────────────────────────────────────

#[test]
fn lex_punctuation() {
    let puncts = vec![
        ("{", TokenKind::LBrace),
        ("}", TokenKind::RBrace),
        ("(", TokenKind::LParen),
        (")", TokenKind::RParen),
        ("[", TokenKind::LBracket),
        ("]", TokenKind::RBracket),
        (",", TokenKind::Comma),
        (":", TokenKind::Colon),
        (";", TokenKind::Semi),
    ];
    for (src, expected) in puncts {
        let tokens = lex_all(src).unwrap();
        assert_eq!(tokens[0].kind, expected, "Failed for punct: {}", src);
    }
}

// ── Whitespace & Comments ──────────────────────────────────────────────────

#[test]
fn lex_skips_whitespace() {
    let tokens = lex_all("  \t\n  42  \n\n").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Number(42.0));
    assert_eq!(tokens[1].kind, TokenKind::Eof);
}

#[test]
fn lex_skips_line_comment() {
    let tokens = lex_all("// this is a comment\n42").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Number(42.0));
}

#[test]
fn lex_skips_block_comment() {
    let tokens = lex_all("/* block comment */ 42").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Number(42.0));
}

#[test]
fn lex_skips_multiline_block_comment() {
    let tokens = lex_all("/* multi\nline\ncomment */ 42").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Number(42.0));
}

#[test]
fn lex_empty_input() {
    let tokens = lex_all("").unwrap();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].kind, TokenKind::Eof);
}

#[test]
fn lex_only_whitespace() {
    let tokens = lex_all("   \n\t  ").unwrap();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].kind, TokenKind::Eof);
}

#[test]
fn lex_only_comment() {
    let tokens = lex_all("// just a comment").unwrap();
    assert_eq!(tokens.len(), 1);
    assert_eq!(tokens[0].kind, TokenKind::Eof);
}

// ── Compound Expressions ───────────────────────────────────────────────────

#[test]
fn lex_let_statement() {
    let tokens = lex_all("let x = 42").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::KwLet);
    assert_eq!(tokens[1].kind, TokenKind::Ident("x".into()));
    assert_eq!(tokens[2].kind, TokenKind::Eq);
    assert_eq!(tokens[3].kind, TokenKind::Number(42.0));
    assert_eq!(tokens[4].kind, TokenKind::Eof);
}

#[test]
fn lex_function_call() {
    let tokens = lex_all("foo(1, 2)").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("foo".into()));
    assert_eq!(tokens[1].kind, TokenKind::LParen);
    assert_eq!(tokens[2].kind, TokenKind::Number(1.0));
    assert_eq!(tokens[3].kind, TokenKind::Comma);
    assert_eq!(tokens[4].kind, TokenKind::Number(2.0));
    assert_eq!(tokens[5].kind, TokenKind::RParen);
}

#[test]
fn lex_binary_expression() {
    let tokens = lex_all("a + b * c").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("a".into()));
    assert_eq!(tokens[1].kind, TokenKind::Plus);
    assert_eq!(tokens[2].kind, TokenKind::Ident("b".into()));
    assert_eq!(tokens[3].kind, TokenKind::Star);
    assert_eq!(tokens[4].kind, TokenKind::Ident("c".into()));
}

#[test]
fn lex_comparison_expression() {
    let tokens = lex_all("x >= 10 && y < 20").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("x".into()));
    assert_eq!(tokens[1].kind, TokenKind::Gte);
    assert_eq!(tokens[2].kind, TokenKind::Number(10.0));
    assert_eq!(tokens[3].kind, TokenKind::AndAnd);
    assert_eq!(tokens[4].kind, TokenKind::Ident("y".into()));
    assert_eq!(tokens[5].kind, TokenKind::Lt);
    assert_eq!(tokens[6].kind, TokenKind::Number(20.0));
}

#[test]
fn lex_server_block_intro() {
    let tokens = lex_all("server { get \"/ping\" { } }").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::KwServer);
    assert_eq!(tokens[1].kind, TokenKind::LBrace);
    assert_eq!(tokens[2].kind, TokenKind::KwGet);
    assert_eq!(tokens[3].kind, TokenKind::Str("/ping".into()));
    assert_eq!(tokens[4].kind, TokenKind::LBrace);
    assert_eq!(tokens[5].kind, TokenKind::RBrace);
    assert_eq!(tokens[6].kind, TokenKind::RBrace);
}

#[test]
fn lex_all_http_methods() {
    let methods = vec![
        ("get", TokenKind::KwGet),
        ("post", TokenKind::KwPost),
        ("put", TokenKind::KwPut),
        ("patch", TokenKind::KwPatch),
        ("delete", TokenKind::KwDelete),
        ("head", TokenKind::KwHead),
        ("options", TokenKind::KwOptions),
    ];
    for (src, expected) in methods {
        let tokens = lex_all(src).unwrap();
        assert_eq!(tokens[0].kind, expected, "Failed for method: {}", src);
    }
}

#[test]
fn lex_object_literal() {
    let tokens = lex_all("{ a: 1, b: 2 }").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::LBrace);
    assert_eq!(tokens[1].kind, TokenKind::Ident("a".into()));
    assert_eq!(tokens[2].kind, TokenKind::Colon);
    assert_eq!(tokens[3].kind, TokenKind::Number(1.0));
    assert_eq!(tokens[4].kind, TokenKind::Comma);
    assert_eq!(tokens[5].kind, TokenKind::Ident("b".into()));
    assert_eq!(tokens[6].kind, TokenKind::Colon);
    assert_eq!(tokens[7].kind, TokenKind::Number(2.0));
    assert_eq!(tokens[8].kind, TokenKind::RBrace);
}

#[test]
fn lex_array_literal() {
    let tokens = lex_all("[1, 2, 3]").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::LBracket);
    assert_eq!(tokens[1].kind, TokenKind::Number(1.0));
    assert_eq!(tokens[2].kind, TokenKind::Comma);
    assert_eq!(tokens[3].kind, TokenKind::Number(2.0));
    assert_eq!(tokens[4].kind, TokenKind::Comma);
    assert_eq!(tokens[5].kind, TokenKind::Number(3.0));
    assert_eq!(tokens[6].kind, TokenKind::RBracket);
}

#[test]
fn lex_null_coalesce() {
    let tokens = lex_all("a ?? b").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("a".into()));
    assert_eq!(tokens[1].kind, TokenKind::QQ);
    assert_eq!(tokens[2].kind, TokenKind::Ident("b".into()));
}

#[test]
fn lex_optional_chaining() {
    let tokens = lex_all("a?.b").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("a".into()));
    assert_eq!(tokens[1].kind, TokenKind::QDot);
    assert_eq!(tokens[2].kind, TokenKind::Ident("b".into()));
}

#[test]
fn lex_match_arrow() {
    let tokens = lex_all("_ => x").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Underscore);
    assert_eq!(tokens[1].kind, TokenKind::Arrow);
    assert_eq!(tokens[2].kind, TokenKind::Ident("x".into()));
}

// ── Span tracking ──────────────────────────────────────────────────────────

#[test]
fn lex_span_tracking() {
    let tokens = lex_all("let x = 42").unwrap();
    // "let" at 0..3
    assert_eq!(tokens[0].span.start, 0);
    assert_eq!(tokens[0].span.end, 3);
    // "x" at 4..5
    assert_eq!(tokens[1].span.start, 4);
    assert_eq!(tokens[1].span.end, 5);
    // "=" at 6..7
    assert_eq!(tokens[2].span.start, 6);
    assert_eq!(tokens[2].span.end, 7);
    // "42" at 8..10
    assert_eq!(tokens[3].span.start, 8);
    assert_eq!(tokens[3].span.end, 10);
}

// ── Error cases ────────────────────────────────────────────────────────────

#[test]
fn lex_unexpected_char_error() {
    let result = lex_all("@");
    assert!(result.is_err());
    let err = result.unwrap_err();
    assert!(err.message.contains("Unexpected char"));
}

#[test]
fn lex_single_ampersand_error() {
    let result = lex_all("& ");
    assert!(result.is_err());
}

#[test]
fn lex_single_pipe_error() {
    let result = lex_all("| ");
    assert!(result.is_err());
}

#[test]
fn lex_single_question_mark_token() {
    let tokens = lex_all("?").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Question);
}

// ── Multiple tokens ────────────────────────────────────────────────────────

#[test]
fn lex_fn_declaration() {
    let tokens = lex_all("fn add(a, b) { return a + b }").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::KwFn);
    assert_eq!(tokens[1].kind, TokenKind::Ident("add".into()));
    assert_eq!(tokens[2].kind, TokenKind::LParen);
    assert_eq!(tokens[3].kind, TokenKind::Ident("a".into()));
    assert_eq!(tokens[4].kind, TokenKind::Comma);
    assert_eq!(tokens[5].kind, TokenKind::Ident("b".into()));
    assert_eq!(tokens[6].kind, TokenKind::RParen);
    assert_eq!(tokens[7].kind, TokenKind::LBrace);
    assert_eq!(tokens[8].kind, TokenKind::KwReturn);
}

#[test]
fn lex_if_else() {
    let tokens = lex_all("if x > 0 { } else { }").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::KwIf);
    assert_eq!(tokens[1].kind, TokenKind::Ident("x".into()));
    assert_eq!(tokens[2].kind, TokenKind::Gt);
    assert_eq!(tokens[3].kind, TokenKind::Number(0.0));
    assert_eq!(tokens[4].kind, TokenKind::LBrace);
    assert_eq!(tokens[5].kind, TokenKind::RBrace);
    assert_eq!(tokens[6].kind, TokenKind::KwElse);
}

#[test]
fn lex_while_loop() {
    let tokens = lex_all("while i < 10 { i = i + 1 }").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::KwWhile);
    assert_eq!(tokens[1].kind, TokenKind::Ident("i".into()));
    assert_eq!(tokens[2].kind, TokenKind::Lt);
    assert_eq!(tokens[3].kind, TokenKind::Number(10.0));
}

#[test]
fn lex_for_in() {
    let tokens = lex_all("for item in items { }").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::KwFor);
    assert_eq!(tokens[1].kind, TokenKind::Ident("item".into()));
    assert_eq!(tokens[2].kind, TokenKind::KwIn);
    assert_eq!(tokens[3].kind, TokenKind::Ident("items".into()));
}

#[test]
fn lex_catch_arrow() {
    let tokens = lex_all("x catch => 0").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("x".into()));
    assert_eq!(tokens[1].kind, TokenKind::KwCatch);
    assert_eq!(tokens[2].kind, TokenKind::Arrow);
    assert_eq!(tokens[3].kind, TokenKind::Number(0.0));
}

#[test]
fn lex_negative_number() {
    let tokens = lex_all("-42").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Minus);
    assert_eq!(tokens[1].kind, TokenKind::Number(42.0));
}

#[test]
fn lex_multiple_strings() {
    let tokens = lex_all(r#""hello" "world""#).unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Str("hello".into()));
    assert_eq!(tokens[1].kind, TokenKind::Str("world".into()));
}

#[test]
fn lex_dot_member_access() {
    let tokens = lex_all("user.name").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("user".into()));
    assert_eq!(tokens[1].kind, TokenKind::Dot);
    assert_eq!(tokens[2].kind, TokenKind::Ident("name".into()));
}

#[test]
fn lex_chained_member_access() {
    let tokens = lex_all("a.b.c").unwrap();
    assert_eq!(tokens.len(), 6); // a . b . c EOF
    assert_eq!(tokens[0].kind, TokenKind::Ident("a".into()));
    assert_eq!(tokens[1].kind, TokenKind::Dot);
    assert_eq!(tokens[2].kind, TokenKind::Ident("b".into()));
    assert_eq!(tokens[3].kind, TokenKind::Dot);
    assert_eq!(tokens[4].kind, TokenKind::Ident("c".into()));
}

#[test]
fn lex_index_access() {
    let tokens = lex_all("arr[0]").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Ident("arr".into()));
    assert_eq!(tokens[1].kind, TokenKind::LBracket);
    assert_eq!(tokens[2].kind, TokenKind::Number(0.0));
    assert_eq!(tokens[3].kind, TokenKind::RBracket);
}

#[test]
fn lex_unary_not() {
    let tokens = lex_all("!true").unwrap();
    assert_eq!(tokens[0].kind, TokenKind::Bang);
    assert_eq!(tokens[1].kind, TokenKind::KwTrue);
}

#[test]
fn lex_semicolons() {
    let tokens = lex_all("let x = 1;").unwrap();
    assert!(tokens.iter().any(|t| t.kind == TokenKind::Semi));
}
