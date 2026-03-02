use ryo_lang::compiler::token::TokenKind;

// ═══════════════════════════════════════════════════════════════════════════
// is_route_method() TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn is_route_method_get() {
    assert!(TokenKind::KwGet.is_route_method());
}

#[test]
fn is_route_method_post() {
    assert!(TokenKind::KwPost.is_route_method());
}

#[test]
fn is_route_method_put() {
    assert!(TokenKind::KwPut.is_route_method());
}

#[test]
fn is_route_method_patch() {
    assert!(TokenKind::KwPatch.is_route_method());
}

#[test]
fn is_route_method_delete() {
    assert!(TokenKind::KwDelete.is_route_method());
}

#[test]
fn is_route_method_head() {
    assert!(TokenKind::KwHead.is_route_method());
}

#[test]
fn is_route_method_options() {
    assert!(TokenKind::KwOptions.is_route_method());
}

// ── Non-method keywords should NOT be route methods ────────────────────────

#[test]
fn not_route_method_server() {
    assert!(!TokenKind::KwServer.is_route_method());
}

#[test]
fn not_route_method_fn() {
    assert!(!TokenKind::KwFn.is_route_method());
}

#[test]
fn not_route_method_return() {
    assert!(!TokenKind::KwReturn.is_route_method());
}

#[test]
fn not_route_method_let() {
    assert!(!TokenKind::KwLet.is_route_method());
}

#[test]
fn not_route_method_if() {
    assert!(!TokenKind::KwIf.is_route_method());
}

#[test]
fn not_route_method_else() {
    assert!(!TokenKind::KwElse.is_route_method());
}

#[test]
fn not_route_method_while() {
    assert!(!TokenKind::KwWhile.is_route_method());
}

#[test]
fn not_route_method_for() {
    assert!(!TokenKind::KwFor.is_route_method());
}

#[test]
fn not_route_method_match() {
    assert!(!TokenKind::KwMatch.is_route_method());
}

#[test]
fn not_route_method_true() {
    assert!(!TokenKind::KwTrue.is_route_method());
}

#[test]
fn not_route_method_false() {
    assert!(!TokenKind::KwFalse.is_route_method());
}

#[test]
fn not_route_method_null() {
    assert!(!TokenKind::KwNull.is_route_method());
}

#[test]
fn not_route_method_ident() {
    assert!(!TokenKind::Ident("hello".into()).is_route_method());
}

#[test]
fn not_route_method_number() {
    assert!(!TokenKind::Number(42.0).is_route_method());
}

#[test]
fn not_route_method_str() {
    assert!(!TokenKind::Str("hello".into()).is_route_method());
}

#[test]
fn not_route_method_punctuation() {
    assert!(!TokenKind::LBrace.is_route_method());
    assert!(!TokenKind::RBrace.is_route_method());
    assert!(!TokenKind::LParen.is_route_method());
    assert!(!TokenKind::RParen.is_route_method());
    assert!(!TokenKind::Comma.is_route_method());
    assert!(!TokenKind::Colon.is_route_method());
    assert!(!TokenKind::Dot.is_route_method());
    assert!(!TokenKind::Arrow.is_route_method());
    assert!(!TokenKind::Eof.is_route_method());
}

// ═══════════════════════════════════════════════════════════════════════════
// TokenKind equality tests
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn token_kind_eq_ident() {
    assert_eq!(
        TokenKind::Ident("foo".into()),
        TokenKind::Ident("foo".into())
    );
}

#[test]
fn token_kind_ne_ident() {
    assert_ne!(
        TokenKind::Ident("foo".into()),
        TokenKind::Ident("bar".into())
    );
}

#[test]
fn token_kind_eq_number() {
    assert_eq!(TokenKind::Number(3.14), TokenKind::Number(3.14));
}

#[test]
fn token_kind_eq_string() {
    assert_eq!(
        TokenKind::Str("hello".into()),
        TokenKind::Str("hello".into())
    );
}

#[test]
fn token_kind_eq_keywords() {
    assert_eq!(TokenKind::KwServer, TokenKind::KwServer);
    assert_eq!(TokenKind::KwFn, TokenKind::KwFn);
    assert_eq!(TokenKind::KwReturn, TokenKind::KwReturn);
}

#[test]
fn token_kind_ne_different_kinds() {
    assert_ne!(TokenKind::KwGet, TokenKind::KwPost);
    assert_ne!(TokenKind::Number(1.0), TokenKind::Str("1".into()));
    assert_ne!(TokenKind::KwTrue, TokenKind::KwFalse);
}

// ═══════════════════════════════════════════════════════════════════════════
// Token clone and debug
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn token_kind_clone() {
    let kind = TokenKind::KwGet;
    let cloned = kind.clone();
    assert_eq!(kind, cloned);
}

#[test]
fn token_kind_debug() {
    let s = format!("{:?}", TokenKind::KwServer);
    assert!(s.contains("KwServer"));
}

#[test]
fn token_kind_debug_ident() {
    let s = format!("{:?}", TokenKind::Ident("hello".into()));
    assert!(s.contains("Ident"));
    assert!(s.contains("hello"));
}
