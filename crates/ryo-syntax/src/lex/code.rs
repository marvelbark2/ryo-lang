//! Code mode: white space and comments, names and words, numbers, operators
//! (§2.3 to §2.6, §2.8).

use ryo_base::codes;

use super::Lexer;
use super::bytes::{
    self, DIGIT, LETTER, LOWER, UNDERSCORE, UPPER, WIDE, WORD, char_at, class, class_at,
    is_lone_return, plain, run, wide_run,
};
use super::errors::{self, error};
use super::modes::Mode;
use super::strings::Raw;
use crate::kinds::SyntaxKind as K;
use crate::token::{LexContext, Token};

/// The reserved word `text` is, if any (§2.5(1)). The same words as
/// [`K::reserved_word`] (a test compares them), decided by the compiler's
/// comparison of length and bytes, since this runs for every name.
#[inline]
fn reserved(text: &[u8]) -> Option<K> {
    Some(match text {
        b"let" => K::LET_KW,
        b"var" => K::VAR_KW,
        b"fn" => K::FN_KW,
        b"return" => K::RETURN_KW,
        b"if" => K::IF_KW,
        b"else" => K::ELSE_KW,
        b"for" => K::FOR_KW,
        b"in" => K::IN_KW,
        b"while" => K::WHILE_KW,
        b"break" => K::BREAK_KW,
        b"continue" => K::CONTINUE_KW,
        b"match" => K::MATCH_KW,
        b"is" => K::IS_KW,
        b"true" => K::TRUE_KW,
        b"false" => K::FALSE_KW,
        b"null" => K::NULL_KW,
        b"throw" => K::THROW_KW,
        b"catch" => K::CATCH_KW,
        b"require" => K::REQUIRE_KW,
        b"defer" => K::DEFER_KW,
        b"parallel" => K::PARALLEL_KW,
        b"it" => K::IT_KW,
        _ => return None,
    })
}

/// The kind of `text`, a run of the classes [`WORD`] that does not begin with
/// a digit and in which `found` are: a name, a reserved word or the
/// wildcard; `None` when it is none of them (§2.4).
#[inline]
fn word_kind(text: &[u8], found: u8) -> Option<K> {
    if class_at(text, 0) & UPPER != 0 {
        return (found & UNDERSCORE == 0).then_some(K::UPPER);
    }
    if found == LOWER {
        return Some(reserved(text).unwrap_or(K::LOWER));
    }
    if found & UPPER != 0 {
        return None;
    }
    Some(if text == b"_" {
        K::UNDERSCORE
    } else {
        K::LOWER
    })
}

/// The kind of `text` as a name of code: `LOWER`, `UPPER`, a reserved word
/// or the wildcard; `None` when it is none of them.
pub(super) fn name_kind(text: &str) -> Option<K> {
    let b = text.as_bytes();
    let (end, found) = run(b, 0, WORD);
    if end != b.len() || class_at(b, 0) & (LETTER | UNDERSCORE) == 0 {
        return None;
    }
    word_kind(b, found)
}

/// The trivia before a token of code.
#[derive(Clone, Copy, Debug)]
struct Trivia {
    end: usize,
    /// Whether it holds no control character.
    clean: bool,
    /// Whether it ends in a comment that a lone carriage return cuts.
    cut: bool,
}

/// Reads white space, line terminators and comments from `i` (§2.1(4),
/// §2.3(1)).
#[inline]
fn trivia(b: &[u8], mut i: usize) -> Trivia {
    let mut clean = true;
    let mut cut = false;
    loop {
        match b.get(i) {
            Some(b' ' | b'\t' | b'\n') => i += 1,
            Some(b'\r') if b.get(i + 1) == Some(&b'\n') => i += 2,
            Some(b'/') if b.get(i + 1) == Some(&b'/') => loop {
                i = plain(b, i, bytes::IN_LINE);
                match b.get(i) {
                    None | Some(b'\n') => break,
                    Some(b'\r') => {
                        cut = is_lone_return(b, i);
                        break;
                    }
                    Some(_) => {
                        clean = false;
                        i += 1;
                    }
                }
            },
            _ => break,
        }
        if cut {
            break;
        }
    }
    Trivia { end: i, clean, cut }
}

impl Lexer<'_> {
    /// Reads the next token of code, in `ctx`.
    #[inline]
    pub(super) fn code(&mut self, ctx: LexContext) -> Token {
        let gap = self.state.pos;
        let t = trivia(self.text.as_bytes(), gap as usize);
        let mut token = if t.cut {
            self.cut_comment(gap, t.end)
        } else {
            self.code_token(ctx, gap, t.end)
        };
        if !t.clean {
            self.report_gap(&mut token);
        }
        token
    }

    /// Adds the errors in the gap of `token` before its own.
    #[cold]
    fn report_gap(&self, token: &mut Token) {
        let mut found = Vec::new();
        let (start, end) = (token.gap.start() as usize, token.gap.end() as usize);
        errors::bad_characters(self.text.as_bytes(), start, end, &mut found);
        token.errors.splice(..0, found);
        // An empty hole's error begins where the gap does.
        token.errors.sort_by_key(|e| e.range.start());
    }

    /// The rest of a comment from the lone carriage return at `start`, up to
    /// the line's end: one error token with one error (protocol item 8).
    #[cold]
    fn cut_comment(&mut self, gap: u32, start: usize) -> Token {
        let b = self.text.as_bytes();
        let mut end = start + 1;
        loop {
            end = plain(b, end, bytes::IN_LINE);
            match b.get(end) {
                None | Some(b'\n') => break,
                Some(b'\r') if !is_lone_return(b, end) => break,
                Some(_) => end += 1,
            }
        }
        let mut token = self.token(K::ERROR_TOKEN, gap, start, end);
        token.errors.push(errors::lone_return(token.range));
        token
    }

    #[inline]
    fn code_token(&mut self, ctx: LexContext, gap: u32, start: usize) -> Token {
        let b = self.text.as_bytes();
        let Some(&first) = b.get(start) else {
            return self.token(K::EOF, gap, start, start);
        };
        let next = b.get(start + 1).copied().unwrap_or(0);
        // A token of `2` bytes when `next` is this byte, else of one.
        let two = |second: u8, long: K, short: K| {
            if next == second {
                (long, 2)
            } else {
                (short, 1)
            }
        };
        let (kind, len) = match first {
            b'a'..=b'z' | b'A'..=b'Z' | b'_' => return self.name(gap, start),
            b'0'..=b'9' => return self.number(gap, start),
            b'(' => (K::L_PAREN, 1),
            b')' => (K::R_PAREN, 1),
            b',' => (K::COMMA, 1),
            b':' => (K::COLON, 1),
            b';' => (K::SEMICOLON, 1),
            b'[' => (K::L_BRACK, 1),
            b']' => (K::R_BRACK, 1),
            b'{' => {
                self.open_brace();
                (K::L_BRACE, 1)
            }
            b'}' => {
                if self.state.mode == Mode::Hole {
                    if self.state.braces == 0 {
                        return self.close_hole(gap, start);
                    }
                    self.state.braces -= 1;
                }
                (K::R_BRACE, 1)
            }
            b'"' if ctx == LexContext::Path => return self.path(gap, start),
            b'"' => return self.string(gap, start, 1, [K::STRING, K::STRING_START]),
            b'\'' => return self.raw(gap, start, 1, Raw::String),
            b'.' => match next {
                b'.' => match b.get(start + 2) {
                    Some(b'<') => (K::DOT_DOT_LT, 3),
                    Some(b'.') => (K::DOT_DOT_DOT, 3),
                    _ => (K::DOT_DOT, 2),
                },
                b'{' => {
                    self.open_brace();
                    (K::DOT_L_BRACE, 2)
                }
                _ => (K::DOT, 1),
            },
            b'=' => match next {
                b'=' => (K::EQ_EQ, 2),
                b'>' => (K::FAT_ARROW, 2),
                _ => (K::EQ, 1),
            },
            b'<' => {
                if ctx == LexContext::Operand {
                    if class(next) & LETTER != 0 {
                        return self.open_tag(gap, start);
                    }
                    if next == b'>' {
                        return self.open_fragment(gap, start);
                    }
                }
                two(b'=', K::LT_EQ, K::LT)
            }
            b'>' if ctx == LexContext::Type => (K::GT, 1),
            b'>' => two(b'=', K::GT_EQ, K::GT),
            b'+' => two(b'=', K::PLUS_EQ, K::PLUS),
            b'-' => match next {
                b'>' => (K::THIN_ARROW, 2),
                b'=' => (K::MINUS_EQ, 2),
                _ => (K::MINUS, 1),
            },
            b'*' => two(b'=', K::STAR_EQ, K::STAR),
            b'/' => two(b'=', K::SLASH_EQ, K::SLASH),
            b'%' => two(b'=', K::PERCENT_EQ, K::PERCENT),
            b'!' => two(b'=', K::BANG_EQ, K::BANG),
            b'?' => match next {
                b'?' => (K::QUESTION_QUESTION, 2),
                b'.' => (K::QUESTION_DOT, 2),
                _ => (K::QUESTION, 1),
            },
            b'|' => two(b'|', K::PIPE_PIPE, K::PIPE),
            b'&' if next == b'&' => (K::AMP_AMP, 2),
            _ => return self.no_token(gap, start),
        };
        self.token(kind, gap, start, start + len)
    }

    /// Counts a `{` or `.{` of code, whose `}` does not close the hole.
    #[inline]
    fn open_brace(&mut self) {
        if self.state.mode == Mode::Hole {
            self.state.braces += 1;
        }
    }

    /// Characters that begin no token of code: a run shaped like a name with
    /// a character outside ASCII, or one character.
    #[cold]
    fn no_token(&mut self, gap: u32, start: usize) -> Token {
        let text = self.text;
        let b = text.as_bytes();
        let end = wide_run(text, start, WORD);
        if end > start {
            return self.wide_name(gap, start, end);
        }
        let c = char_at(text, start).unwrap_or('\0');
        let mut token = self.token(K::ERROR_TOKEN, gap, start, start + c.len_utf8());
        token.errors.push(if bytes::is_control(b[start]) {
            errors::control(start, b[start])
        } else if c == '\r' {
            errors::lone_return(token.range)
        } else {
            errors::no_code_token(start, c)
        });
        token
    }

    #[cold]
    fn wide_name(&mut self, gap: u32, start: usize, end: usize) -> Token {
        let mut token = self.token(K::ERROR_TOKEN, gap, start, end);
        token
            .errors
            .push(errors::wide_name(token.range, &self.text[start..end]));
        token
    }

    /// Reads a name, a word, the wildcard, or a literal with a tag.
    #[inline]
    fn name(&mut self, gap: u32, start: usize) -> Token {
        let b = self.text.as_bytes();
        let (end, found) = run(b, start, WORD);
        let after = b.get(end).copied().unwrap_or(0);
        if class(after) & WIDE != 0 {
            let wide = wide_run(self.text, end, WORD);
            if wide > end {
                return self.wide_name(gap, start, wide);
            }
        }
        let word = &b[start..end];
        let Some(kind) = word_kind(word, found) else {
            let mut token = self.token(K::ERROR_TOKEN, gap, start, end);
            token
                .errors
                .push(errors::not_a_name(token.range, &self.text[start..end]));
            return token;
        };
        if after == b'"' && matches!(kind, K::LOWER | K::UPPER) {
            return self.tagged(gap, start, end, kind);
        }
        self.token(kind, gap, start, end)
    }

    /// Reads the name `start..end`, directly before a quote: a tag, and its
    /// literal with it, or an error (§2.7).
    fn tagged(&mut self, gap: u32, start: usize, end: usize, kind: K) -> Token {
        let name = &self.text[start..end];
        let opening = end + 1 - start;
        match name {
            "sql" => return self.string(gap, start, opening, [K::SQL, K::SQL_START]),
            "sh" => return self.string(gap, start, opening, [K::SH, K::SH_START]),
            "re" => return self.raw(gap, start, opening, Raw::Regex),
            "cron" => return self.raw(gap, start, opening, Raw::Cron),
            _ => {}
        }
        // A word of §2.5 is more likely to lack a space than to be a tag, and
        // the parser needs it: it stays a name. Any other name is dropped,
        // and the literal is read alone.
        let word = K::word(name).is_some();
        let kind = if word { kind } else { K::ERROR_TOKEN };
        let mut token = self.token(kind, gap, start, end);
        let r = token.range;
        token.errors.push(if name == "t" {
            error(
                codes::LEX0028,
                r,
                "the tag `t` is reserved for a later release (1.2)",
            )
        } else if word {
            error(
                codes::LEX0027,
                r,
                format!("`{name}` is directly before a quote: write a space between them"),
            )
        } else {
            error(
                codes::LEX0027,
                r,
                format!(
                    "`{}` is not a literal's tag: the tags are `sql`, `sh`, `re` and `cron`",
                    errors::echo(name)
                ),
            )
        });
        token
    }

    /// Reads a number, a duration or a size (§2.6).
    #[inline]
    fn number(&mut self, gap: u32, start: usize) -> Token {
        let b = self.text.as_bytes();
        let (kind, end) = longest_number(b, start);
        if class_at(b, end) & (WORD | WIDE) != 0 {
            let run = number_run(self.text, start, end);
            if run > end {
                let mut token = self.token(kind, gap, start, run);
                token
                    .errors
                    .push(errors::number(token.range, &self.text[start..run]));
                return token;
            }
        }
        self.token(kind, gap, start, end)
    }
}

/// The end of the digits, with single underscores between them, that begin
/// at `i`; `i` when no digit is there.
#[inline]
fn digits(b: &[u8], mut i: usize, is_digit: impl Fn(u8) -> bool) -> usize {
    let is = |i: usize| b.get(i).is_some_and(|c| is_digit(*c));
    if !is(i) {
        return i;
    }
    loop {
        i += 1;
        if is(i) {
            continue;
        }
        if b.get(i) == Some(&b'_') && is(i + 1) {
            continue;
        }
        return i;
    }
}

/// The longest numeric literal that begins with the digit at `start`: its
/// kind and its end (§2.6(7)).
#[inline]
fn longest_number(b: &[u8], start: usize) -> (K, usize) {
    if b[start] == b'0' {
        let end = match b.get(start + 1) {
            Some(b'x') => digits(b, start + 2, |c| c.is_ascii_hexdigit()),
            Some(b'b') => digits(b, start + 2, |c| matches!(c, b'0' | b'1')),
            _ => start,
        };
        if end > start + 2 {
            return (K::INT, end);
        }
    }
    let is_digit = |c: u8| c.is_ascii_digit();
    let whole = digits(b, start, is_digit);
    let (mut kind, mut end) = (K::INT, whole);
    if b.get(whole) == Some(&b'.') {
        let fraction = digits(b, whole + 1, is_digit);
        if fraction > whole + 1 {
            (kind, end) = (K::DECIMAL, fraction);
        }
    }
    if class_at(b, end) & LETTER == 0 {
        return (kind, end);
    }
    let next = b.get(end + 1).copied();
    match b[end] {
        b'f' => (K::FLOAT, end + 1),
        b'e' | b'E' => {
            let power = end + 1 + usize::from(matches!(next, Some(b'+' | b'-')));
            let stop = digits(b, power, is_digit);
            if stop > power && b.get(stop) == Some(&b'f') {
                (K::FLOAT, stop + 1)
            } else {
                (kind, end)
            }
        }
        _ if kind == K::DECIMAL => (kind, end),
        b'm' if next == Some(b's') => (K::DURATION, end + 2),
        b'k' | b'm' | b'g' if next == Some(b'b') => (K::SIZE, end + 2),
        b's' | b'm' | b'h' | b'd' => (K::DURATION, end + 1),
        _ => (kind, end),
    }
}

/// The end of the malformed run that the literal `start..end` begins: the
/// letters, digits and underscores after it and, in a number with an
/// exponent but no `f`, the exponent's sign and digits.
#[cold]
fn number_run(text: &str, start: usize, end: usize) -> usize {
    let b = text.as_bytes();
    let exponent = matches!(b[end], b'e' | b'E')
        && b[start..end].iter().all(|c| class(*c) & LETTER == 0)
        && matches!(b.get(end + 1), Some(b'+' | b'-'))
        && class_at(b, end + 2) & DIGIT != 0;
    wide_run(text, if exponent { end + 2 } else { end }, WORD)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_reserved_words_are_those_of_the_kinds() {
        for &kind in K::all() {
            let Some(text) = kind.fixed_text() else {
                continue;
            };
            assert_eq!(
                reserved(text.as_bytes()),
                K::reserved_word(text),
                "{text:?}"
            );
        }
        for text in ["", "Let", "lets", "le", "parallels", "_"] {
            assert_eq!(reserved(text.as_bytes()), None, "{text:?}");
        }
    }
}
