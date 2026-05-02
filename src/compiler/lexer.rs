use crate::compiler::token::{Token, TokenKind};
use crate::core::error::LexError;
use crate::core::span::Span;

pub fn lex_all(src: &str) -> Result<Vec<Token>, LexError> {
    let mut lx = Lexer::new(src);
    let mut out = Vec::new();
    loop {
        let t = lx.next_token()?;
        let is_eof = matches!(t.kind, TokenKind::Eof);
        out.push(t);
        if is_eof {
            break;
        }
    }
    Ok(out)
}

pub fn lex(src: &str, start: usize) -> Result<Vec<Token>, LexError> {
    let mut lx = Lexer::lux(src, start);
    let mut out = Vec::new();
    loop {
        let t = lx.next_token()?;
        let is_eof = matches!(t.kind, TokenKind::Eof);
        out.push(t);
        if is_eof {
            break;
        }
    }
    Ok(out)
}

pub struct Lexer<'a> {
    src: &'a str,
    bytes: &'a [u8],
    i: usize,
    /// Current 1-based source line number (incremented on each '\n' consumed).
    line: u32,
}

impl<'a> Lexer<'a> {
    pub fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            i: 0,
            line: 1,
        }
    }

    pub fn lux(src: &'a str, start: usize) -> Self {
        let mut lexer = Self::new(src);
        lexer.i = start;
        lexer
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.i).copied()
    }

    fn peek2(&self) -> Option<u8> {
        self.bytes.get(self.i + 1).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.i += 1;
        Some(b)
    }

    fn span_from(&self, start: usize) -> Span {
        Span { start, end: self.i }
    }

    fn skip_ws_and_comments(&mut self) {
        loop {
            // whitespace
            while matches!(self.peek(), Some(b' ' | b'\t' | b'\r')) {
                self.i += 1;
            }
            // newline — track line number
            if self.peek() == Some(b'\n') {
                self.i += 1;
                self.line += 1;
                continue;
            }
            // line comment //
            if self.peek() == Some(b'/') && self.peek2() == Some(b'/') {
                self.i += 2;
                while let Some(c) = self.peek() {
                    self.i += 1;
                    if c == b'\n' {
                        self.line += 1;
                        break;
                    }
                }
                continue;
            }
            // block comment /* ... */
            if self.peek() == Some(b'/') && self.peek2() == Some(b'*') {
                self.i += 2;
                while self.i + 1 < self.bytes.len() {
                    if self.bytes[self.i] == b'*' && self.bytes[self.i + 1] == b'/' {
                        self.i += 2;
                        break;
                    }
                    self.i += 1;
                }
                continue;
            }
            break;
        }
    }

    pub fn next_token(&mut self) -> Result<Token, LexError> {
        self.skip_ws_and_comments();
        let start = self.i;
        let token_line = self.line;

        let Some(c) = self.bump() else {
            return Ok(Token {
                kind: TokenKind::Eof,
                span: Span { start, end: start },
                line: token_line,
            });
        };

        let kind = match c {
            b'{' => TokenKind::LBrace,
            b'}' => TokenKind::RBrace,
            b'(' => TokenKind::LParen,
            b')' => TokenKind::RParen,
            b'[' => TokenKind::LBracket,
            b']' => TokenKind::RBracket,
            b',' => TokenKind::Comma,
            b':' => TokenKind::Colon,
            b';' => TokenKind::Semi,
            b'.' => TokenKind::Dot,
            b'@' => TokenKind::At,
            b'#' => TokenKind::Hash,

            b'?' => {
                if self.peek() == Some(b'.') {
                    self.i += 1;
                    TokenKind::QDot
                } else if self.peek() == Some(b'?') {
                    self.i += 1;
                    TokenKind::QQ
                } else {
                    TokenKind::Question
                }
            }

            b'=' => {
                if self.peek() == Some(b'=') {
                    self.i += 1;
                    TokenKind::EqEq
                } else if self.peek() == Some(b'>') {
                    self.i += 1;
                    TokenKind::Arrow
                } else {
                    TokenKind::Eq
                }
            }
            b'!' => {
                if self.peek() == Some(b'=') {
                    self.i += 1;
                    TokenKind::Neq
                } else {
                    TokenKind::Bang
                }
            }
            b'<' => {
                if self.peek() == Some(b'=') {
                    self.i += 1;
                    TokenKind::Lte
                } else {
                    TokenKind::Lt
                }
            }
            b'>' => {
                if self.peek() == Some(b'=') {
                    self.i += 1;
                    TokenKind::Gte
                } else {
                    TokenKind::Gt
                }
            }
            b'&' => {
                if self.peek() == Some(b'&') {
                    self.i += 1;
                    TokenKind::AndAnd
                } else {
                    return Err(LexError {
                        span: self.span_from(start),
                        message: "Expected '&'".into(),
                    });
                }
            }
            b'|' => {
                if self.peek() == Some(b'|') {
                    self.i += 1;
                    TokenKind::OrOr
                } else if self.peek() == Some(b'>') {
                    self.i += 1;
                    TokenKind::Pipe
                } else {
                    return Err(LexError {
                        span: self.span_from(start),
                        message: "Expected '|' or '>'".into(),
                    });
                }
            }

            b'+' => {
                if self.peek() == Some(b'=') {
                    self.i += 1;
                    TokenKind::PlusEq
                } else {
                    TokenKind::Plus
                }
            }
            b'-' => TokenKind::Minus,
            b'*' => TokenKind::Star,
            b'/' => TokenKind::Slash,
            b'%' => TokenKind::Percent,
            b'$' => {
                // Expect $"..." or $'...' or ${expr}
                let quote = match self.peek() {
                    Some(b'"') => b'"',
                    Some(b'\'') => b'\'',
                    Some(b'{') => {
                        // ${expr} interpolation (used in html blocks)
                        return Ok(Token {
                            kind: TokenKind::Dollar,
                            span: self.span_from(start),
                            line: token_line,
                        });
                    }
                    _ => {
                        return Err(LexError {
                            span: self.span_from(start),
                            message: "Unexpected '$'".into(),
                        });
                    }
                };

                // consume the opening quote
                self.i += 1;

                let mut s = String::new();
                while let Some(ch) = self.peek() {
                    self.i += 1;

                    if ch == quote {
                        // end of interpolated string
                        break;
                    }

                    if ch == b'\\' {
                        // minimal escapes
                        if let Some(esc) = self.peek() {
                            self.i += 1;
                            s.push(match esc {
                                b'n' => '\n',
                                b'r' => '\r',
                                b't' => '\t',
                                b'\\' => '\\',
                                b'"' => '"',
                                b'\'' => '\'',
                                other => other as char,
                            });
                        } else {
                            // trailing backslash at EOF
                            return Err(LexError {
                                span: self.span_from(start),
                                message: ("Unterminated escape in interpolated string".into()),
                            });
                        }
                        continue;
                    }

                    // Handle multi-byte UTF-8 sequences properly
                    if ch >= 0x80 {
                        let char_start = self.i - 1;
                        while self.i < self.bytes.len() && (self.bytes[self.i] & 0xC0) == 0x80 {
                            self.i += 1;
                        }
                        s.push_str(&self.src[char_start..self.i]);
                    } else {
                        s.push(ch as char);
                    }
                }

                TokenKind::IStr(s)
            }

            b'"' | b'\'' => {
                let quote = c;
                let mut s = String::new();
                while let Some(n) = self.peek() {
                    self.i += 1;
                    if n == quote {
                        break;
                    }
                    if n == b'\\' {
                        // minimal escapes
                        if let Some(esc) = self.peek() {
                            self.i += 1;
                            s.push(match esc {
                                b'n' => '\n',
                                b'r' => '\r',
                                b't' => '\t',
                                b'\\' => '\\',
                                b'"' => '"',
                                b'\'' => '\'',
                                other => other as char,
                            });
                        }
                        continue;
                    }
                    // Handle multi-byte UTF-8 sequences properly
                    if n >= 0x80 {
                        let char_start = self.i - 1;
                        while self.i < self.bytes.len() && (self.bytes[self.i] & 0xC0) == 0x80 {
                            self.i += 1;
                        }
                        s.push_str(&self.src[char_start..self.i]);
                    } else {
                        s.push(n as char);
                    }
                }
                TokenKind::Str(s)
            }

            d if (d as char).is_ascii_digit() => {
                while matches!(self.peek(), Some(b'0'..=b'9') | Some(b'_')) {
                    self.i += 1;
                }
                if self.peek() == Some(b'.')
                    && matches!(self.peek2(), Some(b'0'..=b'9') | Some(b'_'))
                {
                    self.i += 1;
                    while matches!(self.peek(), Some(b'0'..=b'9') | Some(b'_')) {
                        self.i += 1;
                    }
                }
                let text = &self.src[start..self.i];
                let text = text.replace('_', "");
                let num = text.parse::<f64>().map_err(|_| LexError {
                    span: self.span_from(start),
                    message: format!("Bad number literal: {text}"),
                })?;

                if matches!(
                    self.peek(),
                    Some(b'n' | b'u' | b's' | b'm' | b'h' | b'd' | b'k' | b'g' | b'b')
                ) {
                    let mut unit = String::new();
                    while let Some(ch) = self.peek() {
                        if ch.is_ascii_alphabetic() {
                            unit.push(ch as char);
                            self.i += 1;
                        } else {
                            break;
                        }
                    }
                    match unit.as_str() {
                        "ns" | "us" | "ms" | "s" | "m" | "h" | "d" => {
                            TokenKind::Duration(num, unit)
                        }
                        "b" => TokenKind::ByteSize(num as usize),
                        "kb" => TokenKind::ByteSize(num as usize * 1024),
                        "mb" => TokenKind::ByteSize(num as usize * 1024 * 1024),
                        "gb" => TokenKind::ByteSize(num as usize * 1024 * 1024 * 1024),
                        _ => {
                            return Err(LexError {
                                span: self.span_from(start),
                                message: format!("Invalid suffix: {unit} for number {num}"),
                            });
                        }
                    }
                } else {
                    TokenKind::Number(num)
                }
            }

            a if is_ident_start(a) => {
                while matches!(self.peek(), Some(ch) if is_ident_part(ch)) {
                    self.i += 1;
                }
                let text = &self.src[start..self.i];
                keyword_or_ident(text)
            }

            _ => {
                return Err(LexError {
                    span: self.span_from(start),
                    message: format!("Unexpected char: {}", c as char),
                });
            }
        };

        Ok(Token {
            kind,
            span: self.span_from(start),
            line: token_line,
        })
    }
}

fn is_ident_start(c: u8) -> bool {
    (c as char).is_ascii_alphabetic() || c == b'_'
}
fn is_ident_part(c: u8) -> bool {
    is_ident_start(c) || (c as char).is_ascii_digit()
}

fn keyword_or_ident(s: &str) -> TokenKind {
    use TokenKind::*;
    match s {
        "server" => KwServer,
        "fn" => KwFn,
        "memo" => KwMemo,
        "return" => KwReturn,
        "continue" => KwContinue,
        "break" => KwBreak,
        "let" => KwLet,
        "mut" => KwMut,
        "if" => KwIf,
        "else" => KwElse,
        "catch" => KwCatch,
        "while" => KwWhile,
        "for" => KwFor,
        "in" => KwIn,
        "match" => KwMatch,

        "get" => KwGet,
        "post" => KwPost,
        "put" => KwPut,
        "patch" => KwPatch,
        "delete" => KwDelete,
        "head" => KwHead,
        "options" => KwOptions,

        "true" => KwTrue,
        "false" => KwFalse,
        "null" => KwNull,
        "stream" => KwStream,
        "emit" => KwEmit,
        "loop" => KwLoop,
        "import" => KwImport,
        "from" => KwFrom,
        "defer" => KwDefer,
        "type" => KwType,
        "struct" => KwStruct,
        "event" => KwEvent,
        "where" => KwWhere,
        "html" => KwHtml,
        "state" => KwState,
        "throw" => KwThrow,
        "use" => KwUse,
        "static" => KwStatic,
        "ws" => KwWs,
        "upgrade" => KwUpgrade,
        "cleanup" => KwCleanup,
        "on" => KwOn,
        "subscribe" => KwSubscribe,
        "reject" => KwReject,
        "protocol" => KwProtocol,
        "config" => KwConfig,
        "parallel" => KwParallel,
        "interface" => KwInterface,
        "headers" => KwHeaders,
        "cookies" => KwCookies,
        "client" => KwClient,
        "schedule" => KwSchedule,
        "every" => KwEvery,
        "cron" => KwCron,
        "test" => KwTest,
        "fixture" => KwFixture,
        "assert" => KwAssert,
        "assert_approx" => KwAssertApprox,
        "middleware" => KwMiddleware,
        "provide" => KwProvide,
        "group" => KwGroup,
        "with" => KwWith,
        "without" => KwWithout,
        "store" => KwStore,
        "resource" => KwResource,
        "is" => KwIs,
        "telemetry" => KwTelemetry,
        "trace" => KwTrace,
        "sh" => KwSh,
        "shell" => KwShell,
        "_" => Underscore,

        _ => Ident(s.to_string()),
    }
}
