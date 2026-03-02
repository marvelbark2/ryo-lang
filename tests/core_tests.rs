use ryo_lang::core::span::Span;

// ═══════════════════════════════════════════════════════════════════════════
// SPAN TESTS
// ═══════════════════════════════════════════════════════════════════════════

#[test]
fn span_creation() {
    let s = Span { start: 0, end: 5 };
    assert_eq!(s.start, 0);
    assert_eq!(s.end, 5);
}

#[test]
fn span_join_adjacent() {
    let a = Span { start: 0, end: 5 };
    let b = Span { start: 5, end: 10 };
    let joined = Span::join(a, b);
    assert_eq!(joined.start, 0);
    assert_eq!(joined.end, 10);
}

#[test]
fn span_join_overlapping() {
    let a = Span { start: 0, end: 7 };
    let b = Span { start: 3, end: 10 };
    let joined = Span::join(a, b);
    assert_eq!(joined.start, 0);
    assert_eq!(joined.end, 10);
}

#[test]
fn span_join_reversed() {
    let a = Span { start: 5, end: 10 };
    let b = Span { start: 0, end: 5 };
    let joined = Span::join(a, b);
    assert_eq!(joined.start, 0);
    assert_eq!(joined.end, 10);
}

#[test]
fn span_join_same() {
    let a = Span { start: 3, end: 7 };
    let b = Span { start: 3, end: 7 };
    let joined = Span::join(a, b);
    assert_eq!(joined.start, 3);
    assert_eq!(joined.end, 7);
}

#[test]
fn span_join_contained() {
    let a = Span { start: 0, end: 20 };
    let b = Span { start: 5, end: 10 };
    let joined = Span::join(a, b);
    assert_eq!(joined.start, 0);
    assert_eq!(joined.end, 20);
}

#[test]
fn span_join_disjoint() {
    let a = Span { start: 0, end: 5 };
    let b = Span { start: 10, end: 15 };
    let joined = Span::join(a, b);
    assert_eq!(joined.start, 0);
    assert_eq!(joined.end, 15);
}

#[test]
fn span_equality() {
    let a = Span { start: 0, end: 5 };
    let b = Span { start: 0, end: 5 };
    assert_eq!(a, b);
}

#[test]
fn span_inequality() {
    let a = Span { start: 0, end: 5 };
    let b = Span { start: 0, end: 6 };
    assert_ne!(a, b);
}

#[test]
fn span_clone() {
    let a = Span { start: 0, end: 5 };
    let b = a;
    assert_eq!(a, b);
}

#[test]
fn span_debug_format() {
    let s = Span { start: 10, end: 20 };
    let dbg = format!("{:?}", s);
    assert!(dbg.contains("10"));
    assert!(dbg.contains("20"));
}

// ═══════════════════════════════════════════════════════════════════════════
// ERROR TYPE TESTS
// ═══════════════════════════════════════════════════════════════════════════

use ryo_lang::core::error::{LexError, ParseError, SemanticError, SemanticErrorCode};

#[test]
fn lex_error_fields() {
    let e = LexError {
        span: Span { start: 0, end: 1 },
        message: "bad char".into(),
    };
    assert_eq!(e.message, "bad char");
    assert_eq!(e.span.start, 0);
}

#[test]
fn parse_error_fields() {
    let e = ParseError {
        span: Span { start: 5, end: 10 },
        message: "unexpected".into(),
    };
    assert_eq!(e.message, "unexpected");
    assert_eq!(e.span.start, 5);
}

#[test]
fn semantic_error_display() {
    let e = SemanticError {
        span: Span { start: 0, end: 3 },
        code: SemanticErrorCode::UndefinedVariable,
        message: "variable 'x' not defined".into(),
    };
    let display = format!("{}", e);
    assert!(display.contains("UndefinedVariable"));
    assert!(display.contains("variable 'x' not defined"));
}

#[test]
fn semantic_error_codes() {
    assert_eq!(
        SemanticErrorCode::UndefinedVariable,
        SemanticErrorCode::UndefinedVariable
    );
    assert_ne!(
        SemanticErrorCode::UndefinedVariable,
        SemanticErrorCode::DuplicateVariable
    );
    assert_ne!(
        SemanticErrorCode::ReturnOutsideFunction,
        SemanticErrorCode::InvalidServerShape
    );
}

#[test]
fn semantic_error_all_codes_exist() {
    // Just ensure they compile and are distinct
    let codes = [
        SemanticErrorCode::UndefinedVariable,
        SemanticErrorCode::DuplicateVariable,
        SemanticErrorCode::ReturnOutsideFunction,
        SemanticErrorCode::InvalidServerShape,
        SemanticErrorCode::TooManyLocals,
        SemanticErrorCode::InvalidAssignmentTarget,
    ];
    for (i, a) in codes.iter().enumerate() {
        for (j, b) in codes.iter().enumerate() {
            if i == j {
                assert_eq!(a, b);
            } else {
                assert_ne!(a, b);
            }
        }
    }
}
