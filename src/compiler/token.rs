use crate::core::span::Span;

#[derive(Debug, Clone, PartialEq)]
pub struct Token {
    pub kind: TokenKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TokenKind {
    // literals
    Ident(String),
    Number(f64),
    Str(String),
    IStr(String), // interpolated string, e.g. $"Hello {name}"
    // keywords
    KwServer,
    KwFn,
    KwMemo,
    KwReturn,
    KwContinue,
    KwBreak,
    KwLet,
    KwMut,
    KwIf,
    KwElse,
    KwCatch,
    KwWhile,
    KwFor,
    KwIn,
    KwMatch,

    KwGet,
    KwPost,
    KwPut,
    KwPatch,
    KwDelete,
    KwHead,
    KwOptions,

    KwTrue,
    KwFalse,
    KwNull,

    KwStream,
    KwEmit,
    KwLoop,
    KwFrom,
    KwDefer,

    // punctuation / operators
    LBrace,
    RBrace,
    LParen,
    RParen,
    LBracket,
    RBracket,
    Comma,
    Colon,
    Semi,
    Underscore,

    Dot,
    QDot, // ?.
    QQ,   // ??
    Bang,
    Minus,
    Plus,
    Star,
    Slash,
    Percent,

    Eq,
    EqEq,
    Neq,
    Lt,
    Lte,
    Gt,
    Gte,

    AndAnd,
    OrOr,

    Arrow,  // =>
    Pipe,   // |>
    PlusEq, // +=
    Eof,
}

impl TokenKind {
    pub fn is_route_method(&self) -> bool {
        matches!(
            self,
            TokenKind::KwGet
                | TokenKind::KwPost
                | TokenKind::KwPut
                | TokenKind::KwPatch
                | TokenKind::KwDelete
                | TokenKind::KwHead
                | TokenKind::KwOptions
        )
    }
}
