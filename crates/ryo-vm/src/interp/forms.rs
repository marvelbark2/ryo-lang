//! The text forms (§24.2, §17.4(2)) that `ryo-rt` does not have: ids and
//! plain enums, written and read, and `bool`, `int` and `float`, read.
//!
//! This module uses no other part of the interpreter. Compiled code is to call
//! it too, and it can become a part of a crate that both back ends use.
//!
//! Reading undoes writing and accepts no second spelling: `-0`, `+1`, `007`
//! and `True` give nothing, and the same goes for enums and ids. The exception
//! is `float`, which takes every number that JSON has, and the words for the
//! three values that are no numbers there. What lies beyond the largest
//! `float` gives nothing (interim). The digits of an id stand for 128 bits, and
//! nothing asks whether these are a UUID of some version (interim).
//!
//! ## Alternatives rejected
//!
//! - **The parsers of the standard library alone**: `i64` reads `+1` and
//!   `007`, `f64` reads `1.`, `.5`, `inf` and `nan`. They are used behind a
//!   check of the grammar.
//! - **The prefix of an id made anew for each id**: it is a property of the
//!   type, so [`id_prefix`] is called once, when a function is translated.

use ryo_rt::layout::Uuid;

/// The digits of an id: Crockford's base 32, in lower case. They have no `i`,
/// `l`, `o` and `u`.
const DIGITS: &[u8; 32] = b"0123456789abcdefghjkmnpqrstvwxyz";

/// The number of digits of an id. They have room for 130 bits, so the first
/// one is at most `7`.
pub const ID_DIGITS: usize = 26;

/// The snake-case form of a name.
pub fn snake_case(name: &str) -> String {
    let mut out = String::with_capacity(name.len() + 4);
    let mut before: Option<char> = None;
    let mut rest = name.chars().peekable();
    while let Some(c) = rest.next() {
        if c.is_ascii_uppercase()
            && let Some(b) = before
        {
            let after_word = b.is_ascii_lowercase() || b.is_ascii_digit();
            if after_word || rest.peek().is_some_and(char::is_ascii_lowercase) {
                out.push('_');
            }
        }
        out.push(c.to_ascii_lowercase());
        before = Some(c);
    }
    out
}

/// What stands before the digits of the generated ids of a table (Annex B.2).
/// `table` is the qualified name that the type states: a module is set off by
/// a dot, and the package of a dependency by a colon. Neither is a part of the
/// name of the table, which follows the last one of both.
pub fn id_prefix(table: &str) -> String {
    let name = table.rsplit(['.', ':']).next().unwrap_or(table);
    let mut prefix = snake_case(name);
    prefix.push('_');
    prefix
}

/// The digits of an id.
pub fn id_digits(id: Uuid) -> [u8; ID_DIGITS] {
    let mut rest = id.0;
    let mut out = [0; ID_DIGITS];
    for d in out.iter_mut().rev() {
        *d = DIGITS[(rest & 31) as usize];
        rest >>= 5;
    }
    out
}

/// The generated id whose text form this is, for a table with this
/// [`id_prefix`].
pub fn read_id(prefix: &str, text: &str) -> Option<Uuid> {
    let digits = text.strip_prefix(prefix)?.as_bytes();
    if digits.len() != ID_DIGITS || digits[0] > b'7' {
        return None;
    }
    let mut id = 0u128;
    for d in digits {
        let value = DIGITS.iter().position(|x| x == d)?;
        id = id << 5 | value as u128;
    }
    Some(Uuid(id))
}

/// The number of the case of a plain enum whose text form this is.
pub fn read_case(cases: &[Box<str>], text: &str) -> Option<u32> {
    let i = cases.iter().position(|c| &**c == text)?;
    u32::try_from(i).ok()
}

/// The `bool` whose text form this is.
pub fn read_bool(text: &str) -> Option<bool> {
    match text {
        "true" => Some(true),
        "false" => Some(false),
        _ => None,
    }
}

/// The `int` whose text form this is.
pub fn read_int(text: &str) -> Option<i64> {
    let digits = text.strip_prefix('-').unwrap_or(text);
    let plain = match digits.as_bytes() {
        [b'0'] => digits.len() == text.len(),
        [b'1'..=b'9', rest @ ..] => rest.iter().all(u8::is_ascii_digit),
        _ => false,
    };
    // The digits are checked, so what is left to refuse is the range.
    if plain { text.parse().ok() } else { None }
}

/// The `float` that this text is read as.
pub fn read_float(text: &str) -> Option<f64> {
    match text {
        "NaN" => return Some(f64::NAN),
        "Infinity" => return Some(f64::INFINITY),
        "-Infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    if !is_json_number(text.as_bytes()) {
        return None;
    }
    text.parse().ok().filter(|x: &f64| x.is_finite())
}

/// Whether `text` is a number by the grammar of JSON (RFC 8259, section 6).
fn is_json_number(text: &[u8]) -> bool {
    /// What follows the digits at the start, if there is at least one.
    fn digits(b: &[u8]) -> Option<&[u8]> {
        let n = b.iter().take_while(|c| c.is_ascii_digit()).count();
        (n > 0).then(|| &b[n..])
    }
    let unsigned = text.strip_prefix(b"-").unwrap_or(text);
    let whole = match unsigned {
        [b'0', rest @ ..] => Some(rest),
        b => digits(b),
    };
    let Some(mut rest) = whole else {
        return false;
    };
    if let [b'.', fraction @ ..] = rest {
        match digits(fraction) {
            Some(r) => rest = r,
            None => return false,
        }
    }
    if let [b'e' | b'E', exponent @ ..] = rest {
        let unsigned = match exponent {
            [b'+' | b'-', b @ ..] => b,
            b => b,
        };
        match digits(unsigned) {
            Some(r) => rest = r,
            None => return false,
        }
    }
    rest.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_in_snake_case() {
        // Each is a use of one part of the rule (Annex B.2).
        for (name, snake) in [
            ("Post", "post"),
            ("BlogPost", "blog_post"),
            ("HTTPServer", "http_server"),
            ("UserID", "user_id"),
            ("Oauth2Token", "oauth2_token"),
            ("Ab1C", "ab1_c"),
            ("A", "a"),
            ("ABc", "a_bc"),
            ("XMLHttpRequest2", "xml_http_request2"),
        ] {
            assert_eq!(snake_case(name), snake);
        }
        assert_eq!(id_prefix("BlogPost"), "blog_post_");
        assert_eq!(id_prefix("blog.posts.BlogPost"), "blog_post_");
        // Those of a dependency.
        assert_eq!(id_prefix("tidy:Note"), "note_");
        assert_eq!(id_prefix("tidy:notes.Note"), "note_");
    }

    #[test]
    fn ids_there_and_back() {
        for (id, digits) in [
            (0, "00000000000000000000000000"),
            (1, "00000000000000000000000001"),
            (31, "0000000000000000000000000z"),
            (32, "00000000000000000000000010"),
            (u128::MAX, "7zzzzzzzzzzzzzzzzzzzzzzzzz"),
            (1 << 127, "40000000000000000000000000"),
            (0x0123_4567_89ab_cdef, "0000000000000028t5cy4tqkff"),
        ] {
            assert_eq!(id_digits(Uuid(id)), digits.as_bytes(), "{id:#x}");
            let text = format!("post_{digits}");
            assert_eq!(read_id("post_", &text), Some(Uuid(id)), "{text}");
        }
    }

    #[test]
    fn ids_are_read_only_as_they_are_written() {
        for text in [
            "",
            "post_",
            "post_0000000000000000000000000",
            "post_000000000000000000000000000",
            "post_80000000000000000000000000",
            "post_0000000000000000000000000Z",
            "post_0000000000000000000000000i",
            "post_0000000000000000000000000l",
            "post_0000000000000000000000000o",
            "post_0000000000000000000000000u",
            "post_0000000000000000000000000é",
            "Post_00000000000000000000000000",
            "user_00000000000000000000000000",
            "00000000000000000000000000",
            " post_00000000000000000000000000",
        ] {
            assert_eq!(read_id("post_", text), None, "{text:?}");
        }
    }

    #[test]
    fn enums_and_bools_by_their_names() {
        let cases: [Box<str>; 2] = ["draft".into(), "sent".into()];
        assert_eq!(read_case(&cases, "sent"), Some(1));
        for text in ["", "Sent", "sent ", "1"] {
            assert_eq!(read_case(&cases, text), None, "{text:?}");
        }
        assert_eq!(read_bool("true"), Some(true));
        assert_eq!(read_bool("false"), Some(false));
        for text in ["", "True", "1", "on", " true"] {
            assert_eq!(read_bool(text), None, "{text:?}");
        }
    }

    #[test]
    fn ints_as_they_are_written() {
        for n in [0, 1, -1, 10, -10, 1_234_567, i64::MAX, i64::MIN] {
            assert_eq!(read_int(&n.to_string()), Some(n));
        }
        for text in [
            "",
            "-",
            "-0",
            "+1",
            "01",
            "-01",
            "00",
            "1.0",
            "1e3",
            " 1",
            "1 ",
            "1_000",
            "--1",
            "٣",
            "9223372036854775808",
            "-9223372036854775809",
        ] {
            assert_eq!(read_int(text), None, "{text:?}");
        }
    }

    #[test]
    fn floats_by_the_grammar_of_json() {
        for (text, x) in [
            ("0", 0.0),
            ("-0", -0.0),
            ("1", 1.0),
            ("1.5", 1.5),
            ("-0.25", -0.25),
            ("1e3", 1000.0),
            ("1E+3", 1000.0),
            ("12.5e-1", 1.25),
            ("1e400000000000000000000000000000000", f64::NAN),
            ("5e-324", 5e-324),
            ("1e-400", 0.0),
            ("Infinity", f64::INFINITY),
            ("-Infinity", f64::NEG_INFINITY),
        ] {
            let read = read_float(text);
            match x.is_nan() {
                // Too large: no value (interim).
                true => assert_eq!(read, None, "{text}"),
                false => assert_eq!(read.map(f64::to_bits), Some(x.to_bits()), "{text}"),
            }
        }
        assert!(read_float("NaN").is_some_and(f64::is_nan));
        for text in [
            "",
            "-",
            ".5",
            "1.",
            "01",
            "+1",
            "1e",
            "1e+",
            "inf",
            "nan",
            "infinity",
            "+Infinity",
            "0x1",
            "1_0",
            " 1",
            "1 ",
            "1.e3",
            "--1",
            "1e3.5",
        ] {
            assert_eq!(read_float(text), None, "{text:?}");
        }
    }
}
