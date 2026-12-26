//! Words, numbers, texts and marks.

use super::Reader;
use ryo_base::Span;
use ryo_sema::ty::Name;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Tok {
    Word,
    Number,
    Text,
    Mark,
    End,
}

const MARKS: [&str; 22] = [
    "...", "..<", "..", "=>", "==", "=", "->", "!=", "<=", ">=", "&&", "||", "??", "?.", "+=",
    "-=", "*=", "/=", "%=", "!", "<", ">",
];

fn text_end(text: &str, at: usize, has_holes: bool) -> usize {
    let bytes = text.as_bytes();
    let mut at = at + 1;
    loop {
        match bytes[at] {
            b'\\' => at += 2,
            b'{' if has_holes => at = closing(text, at),
            b'"' => return at + 1,
            _ => at += 1,
        }
    }
}

/// The end of what the bracket at `at` opens.
pub(super) fn closing(text: &str, mut at: usize) -> usize {
    let mut depth = 0;
    loop {
        let (tok, start, end) = token(text, at);
        assert!(tok != Tok::End, "a bracket is not closed");
        match &text[start..end] {
            "(" | "[" | "{" => depth += 1,
            ")" | "]" | "}" => depth -= 1,
            _ => {}
        }
        at = end;
        if depth == 0 {
            return at;
        }
    }
}

/// What stands in the holes of the quoted text from `start` to `end`.
pub(super) fn holes(text: &str, start: usize, end: usize) -> Vec<(usize, usize)> {
    let mut at = start + 1;
    let mut holes = Vec::new();
    while at < end - 1 {
        at = match text.as_bytes()[at] {
            b'\\' => at + 2,
            b'{' => {
                let end = closing(text, at);
                holes.push((at + 1, end - 1));
                end
            }
            _ => at + 1,
        }
    }
    holes
}

/// The next token at or after `at`: its kind, start and end.
pub(super) fn token(text: &str, mut at: usize) -> (Tok, usize, usize) {
    let bytes = text.as_bytes();
    loop {
        if at >= bytes.len() {
            return (Tok::End, bytes.len(), bytes.len());
        }
        if bytes[at].is_ascii_whitespace() {
            at += 1;
        } else if text[at..].starts_with("//") {
            at += text[at..].find('\n').unwrap_or(text.len() - at);
        } else {
            break;
        }
    }
    let word = |from: usize, has_dots: bool| {
        let rest = &bytes[from..];
        let is_in = |n: usize| {
            let is_dot = || rest[n] == b'.' && rest.get(n + 1).is_some_and(u8::is_ascii_digit);
            rest[n].is_ascii_alphanumeric() || rest[n] == b'_' || has_dots && is_dot()
        };
        from + (0..rest.len()).find(|&n| !is_in(n)).unwrap_or(rest.len())
    };
    let first = bytes[at];
    if first.is_ascii_digit() {
        return (Tok::Number, at, word(at, true));
    }
    if first.is_ascii_alphabetic() || first == b'_' {
        let end = word(at, false);
        if bytes.get(end) == Some(&b'"') && ["re", "cron"].contains(&&text[at..end]) {
            return (Tok::Text, at, text_end(text, end, false));
        }
        return (Tok::Word, at, end);
    }
    if first == b'\'' {
        let end = text[at + 1..].find('\'').expect("the end of a text");
        return (Tok::Text, at, at + end + 2);
    }
    if first == b'"' {
        return (Tok::Text, at, text_end(text, at, true));
    }
    let mark = MARKS.iter().find(|mark| text[at..].starts_with(**mark));
    let len = mark.map_or_else(
        || text[at..].chars().next().map_or(0, char::len_utf8),
        |mark| mark.len(),
    );
    (Tok::Mark, at, at + len)
}

impl Reader {
    pub(super) fn peek(&self) -> (Tok, String) {
        let (tok, start, end) = token(&self.text, self.at);
        (tok, self.text[start..end].to_owned())
    }

    /// Whether the next token is this one.
    pub(super) fn is_next(&self, text: &str) -> bool {
        let (_, start, end) = token(&self.text, self.at);
        &self.text[start..end] == text
    }

    pub(super) fn next(&mut self) -> (Tok, String, Span) {
        let (tok, start, end) = token(&self.text, self.at);
        self.at = end;
        (tok, self.text[start..end].to_owned(), self.span(start, end))
    }

    pub(super) fn eat(&mut self, text: &str) -> bool {
        let (_, start, end) = token(&self.text, self.at);
        let is_it = &self.text[start..end] == text;
        if is_it {
            self.at = end;
        }
        is_it
    }

    pub(super) fn expect(&mut self, text: &str) -> Span {
        let (_, found, span) = self.next();
        assert!(found == text, "{text:?} at {}", self.place(span));
        span
    }

    /// Where a span is, for a panic.
    pub(super) fn place(&self, span: Span) -> String {
        let at = span.range.start() as usize;
        let line = self.text[..at].matches('\n').count() + 1;
        let rest = self.text[at..].lines().next().unwrap_or_default();
        format!("line {line}: {rest}")
    }

    pub(super) fn fail(&self, what: &str) -> ! {
        let at = self.here();
        panic!("{what} at {}", self.place(self.span(at, at)))
    }

    pub(super) fn word(&mut self) -> Name {
        let (tok, text, span) = self.next();
        assert!(tok == Tok::Word, "a name at {}", self.place(span));
        let symbol = self.types().name(&text);
        Name { symbol, span }
    }

    /// The end of the expression that begins here: where something follows at
    /// this depth that cannot be in one.
    pub(super) fn skip_expr(&mut self, until: &[&str]) -> (usize, usize) {
        let start = self.here();
        let mut at = start;
        loop {
            let (tok, from, to) = token(&self.text, at);
            let text = &self.text[from..to];
            let is_line = at > start && self.text[at..from].contains('\n');
            if tok == Tok::End || is_line || [",", ")", "}", "]"].contains(&text) {
                break;
            }
            if until.contains(&text) {
                break;
            }
            at = match text {
                "(" | "[" | "{" => closing(&self.text, from),
                _ => to,
            };
        }
        self.at = at;
        (start, at)
    }
}

/// The microseconds of a duration such as `90m`.
pub(super) fn micros(text: &str) -> i64 {
    let digits = text
        .find(|c: char| c.is_ascii_alphabetic())
        .unwrap_or(text.len());
    let unit = match &text[digits..] {
        "ms" => 1_000,
        "s" => 1_000_000,
        "m" => 60_000_000,
        "h" => 3_600_000_000,
        "d" => 86_400_000_000,
        other => panic!("no unit is called {other}"),
    };
    text[..digits].parse::<i64>().expect("a number") * unit
}

/// Units of 10⁻¹⁸.
pub(super) fn decimal_units(text: &str) -> i128 {
    let (whole, fraction) = text.split_once('.').unwrap_or((text, ""));
    let digits = format!("{whole}{fraction:0<18}").replace('_', "");
    digits.parse().expect("a decimal")
}
