//! What the reader finds in a text before the parser sees it: bars, the end
//! of a bracket, the parts of a parameter.
//!
//! It knows a text as section 5.1 of the README does, by its brackets and its
//! string literals. `ryo-sig` splits a signature with a scan of its own that
//! it does not export; this one agrees with it on every text it accepted, and
//! where the grammar does not agree with either, the reader refuses the entry
//! ([`OtherSplit`](super::SignatureErrorKind::OtherSplit)).

/// A character that divides a text, outside string literals.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Token {
    /// `(`, `[`, `{` or `<`.
    Open,
    /// `)`, `]`, `}` or `>`.
    Close,
    /// `,`
    Comma,
    /// `=`
    Equals,
    /// `|`
    Bar,
}

/// The tokens of a text, each with its offset and the number of brackets it
/// stands in (a bracket does not stand in itself). `->` and `..<` hold no
/// bracket. Allocates nothing.
#[derive(Debug, Clone)]
pub(super) struct Scan<'a> {
    text: &'a [u8],
    at: usize,
    depth: usize,
    /// Whether `'…'` is skipped as a literal. `ryo-sig` does not know it.
    raw_strings: bool,
}

impl<'a> Scan<'a> {
    /// The tokens as `ryo-sig` finds them.
    pub(super) fn new(text: &'a str) -> Scan<'a> {
        Scan {
            text: text.as_bytes(),
            at: 0,
            depth: 0,
            raw_strings: false,
        }
    }

    /// The same, but with nothing in a raw string (§2.7).
    fn skipping_raw_strings(text: &'a str) -> Scan<'a> {
        Scan {
            raw_strings: true,
            ..Scan::new(text)
        }
    }

    /// Moves past the string that began at `start`, or past its quote if
    /// nothing closes it.
    fn skip_string(&mut self, start: usize) {
        let quote = self.text[start];
        let mut at = start + 1;
        while let Some(&byte) = self.text.get(at) {
            if byte == b'\\' && quote == b'"' {
                at += 2;
            } else if byte == quote {
                self.at = at + 1;
                return;
            } else {
                at += 1;
            }
        }
    }
}

impl Iterator for Scan<'_> {
    type Item = (usize, usize, Token);

    fn next(&mut self) -> Option<(usize, usize, Token)> {
        loop {
            let start = self.at;
            let byte = *self.text.get(start)?;
            self.at += 1;
            let token = match byte {
                b'(' | b'[' | b'{' | b'<' => Token::Open,
                b')' | b']' | b'}' | b'>' => Token::Close,
                b',' => Token::Comma,
                b'=' => Token::Equals,
                b'|' => Token::Bar,
                b'-' if self.text[start..].starts_with(b"->") => {
                    self.at = start + 2;
                    continue;
                }
                b'.' if self.text[start..].starts_with(b"..<") => {
                    self.at = start + 3;
                    continue;
                }
                b'"' => {
                    self.skip_string(start);
                    continue;
                }
                b'\'' if self.raw_strings => {
                    self.skip_string(start);
                    continue;
                }
                _ => continue,
            };
            if token == Token::Close {
                self.depth = self.depth.saturating_sub(1);
            }
            let found = (start, self.depth, token);
            if token == Token::Open {
                self.depth += 1;
            }
            return Some(found);
        }
    }
}

/// The offsets of the bars of a type's text that stand in no bracket. Each
/// one divides a choice. One in brackets may be a choice inside another type,
/// but also a part of a default or of a pattern; the parser tells them apart.
pub(super) fn bars(ty: &str) -> impl Iterator<Item = usize> {
    Scan::skipping_raw_strings(ty)
        .filter(|(_, depth, token)| *depth == 0 && *token == Token::Bar)
        .map(|(at, ..)| at)
}

/// The offset of the bracket that closes the one `text` begins with, or the
/// end of the text.
pub(super) fn closing(text: &str) -> usize {
    Scan::new(text)
        .find(|(_, depth, token)| *token == Token::Close && *depth == 0)
        .map_or(text.len(), |(at, ..)| at)
}

/// Where the parts of a parameter with a name stand in its text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct Parts {
    /// The name's first byte: 0, or that after `var `.
    pub name: usize,
    /// The byte after the name.
    pub name_end: usize,
    /// The type's first byte.
    pub ty: usize,
    /// The byte after the type.
    pub ty_end: usize,
    /// Whether a default follows.
    pub default: bool,
}

/// The parts of `param`, a text that `ryo-sig` accepted as `name: type` or
/// `name: type = default`, with a `var ` before it if `var`.
pub(super) fn parts(param: &str, var: bool) -> Parts {
    let name = if var { "var ".len() } else { 0 };
    let name_end = param.find(':').unwrap_or(param.len());
    let ty = (name_end + ": ".len()).min(param.len());
    let equals = Scan::new(&param[ty..]).find(|(_, d, token)| *d == 0 && *token == Token::Equals);
    let end = equals.map_or(param.len(), |(at, ..)| ty + at);
    Parts {
        name,
        name_end,
        ty,
        ty_end: ty + param[ty..end].trim_end_matches(' ').len(),
        default: equals.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use super::{Parts, bars, closing, parts};

    #[test]
    fn bars_are_found_outside_literals_and_brackets() {
        let found = |ty| bars(ty).collect::<Vec<_>>();
        assert_eq!(found("a | b|c"), [2, 5]);
        assert_eq!(found("[a | b] | c"), [8]);
        assert_eq!(found("{ a: bool = b || c } | d"), [21]);
        assert_eq!(found("str(re\"a|\\\"|b\") | c"), [16]);
        assert_eq!(found("str(re'a|b') | c"), [13]);
        assert_eq!(found("(a) -> b | c"), [9]);
        assert_eq!(found("float(0..<1) | c"), [13]);
        // A quote that nothing closes is one character.
        assert_eq!(found("a' | b"), [3]);
        assert_eq!(found("a\" | b\\"), [3]);
    }

    #[test]
    fn a_bracket_is_closed_by_its_own() {
        assert_eq!(closing("<T: [a], K>(x: T)"), 10);
        assert_eq!(closing("<>()"), 1);
        assert_eq!(closing("<T"), 2);
    }

    #[test]
    fn the_parts_of_a_parameter() {
        let of = |param, var| {
            let Parts {
                name,
                name_end,
                ty,
                ty_end,
                default,
            } = parts(param, var);
            (&param[name..name_end], &param[ty..ty_end], default)
        };
        assert_eq!(of("x: int", false), ("x", "int", false));
        assert_eq!(of("var xs: [T]", true), ("xs", "[T]", false));
        assert_eq!(of("s: str = \"a = b\"", false), ("s", "str", true));
        let record = "r: { a: int = 1 } | str = b";
        assert_eq!(of(record, false), ("r", "{ a: int = 1 } | str", true));
    }
}
