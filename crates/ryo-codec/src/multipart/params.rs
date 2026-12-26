//! The parameters behind a media type or a disposition: `; name=value`.
//!
//! All *interim*. A value ends at a blank or a `;`, or is quoted. Between the
//! quotes a backslash has a meaning only in front of a quote, because old
//! browsers send whole paths there and escape nothing else. So a quoted path
//! that ends with a backslash is not closed, and is refused with the rest.

use std::borrow::Cow;

/// A blank: what may stand around the parts of a line.
pub(super) const BLANKS: [char; 2] = [' ', '\t'];

/// Where a value without quotes ends.
const ENDS: [char; 3] = [';', ' ', '\t'];

/// It is no list of parameters.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) struct NotWellFormed;

/// Whether `b` may stand in a token, as the names of headers and parameters
/// are (RFC 9110 §5.6.2).
pub(super) const fn in_token(b: u8) -> bool {
    b.is_ascii_alphanumeric()
        || matches!(
            b,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

/// What stands in front of the parameters, and the parameters.
pub(super) fn parted(text: &str) -> (&str, Params<'_>) {
    let end = text.find(ENDS).unwrap_or(text.len());
    let (first, rest) = text.split_at(end);
    (first, Params(rest))
}

/// Parameters that are still to be read. Where one is not well formed, the
/// ones behind it have no meaning either.
#[derive(Debug)]
pub(super) struct Params<'a>(&'a str);

impl<'a> Params<'a> {
    /// All of the parameters in `text`, which begins with a `;` if there are
    /// any.
    pub(super) fn new(text: &'a str) -> Params<'a> {
        Params(text)
    }

    /// The name and the value of the next one.
    pub(super) fn next(&mut self) -> Result<Option<(&'a str, Cow<'a, str>)>, NotWellFormed> {
        loop {
            let rest = self.0.trim_start_matches(BLANKS);
            if rest.is_empty() {
                return Ok(None);
            }
            let rest = rest.strip_prefix(';').ok_or(NotWellFormed)?;
            let rest = rest.trim_start_matches(BLANKS);
            if !rest.is_empty() && !rest.starts_with(';') {
                let (name, rest) = rest.split_once('=').ok_or(NotWellFormed)?;
                if name.is_empty() || !name.bytes().all(in_token) || rest.starts_with(BLANKS) {
                    return Err(NotWellFormed);
                }
                let (value, rest) = value(rest)?;
                self.0 = rest;
                return Ok(Some((name, value)));
            }
            self.0 = rest;
        }
    }
}

/// Takes a value from the front of `text`.
fn value(text: &str) -> Result<(Cow<'_, str>, &str), NotWellFormed> {
    let Some(text) = text.strip_prefix('"') else {
        let (value, rest) = text.split_at(text.find(ENDS).unwrap_or(text.len()));
        return Ok((value.into(), rest));
    };
    let mut value = Cow::Borrowed("");
    let mut rest = text;
    loop {
        let (before, behind) = rest.split_once('"').ok_or(NotWellFormed)?;
        rest = behind;
        let Some(kept) = before.strip_suffix('\\') else {
            // Without an escape it is not copied.
            value += before;
            return Ok((value, rest));
        };
        value += kept;
        value += "\"";
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn all(text: &str) -> Result<Vec<(&str, String)>, NotWellFormed> {
        let (_, mut params) = parted(text);
        let mut all = Vec::new();
        while let Some((name, value)) = params.next()? {
            all.push((name, value.into_owned()));
        }
        Ok(all)
    }

    #[track_caller]
    fn gives(text: &str, expected: &[(&str, &str)]) {
        let expected: Vec<_> = expected.iter().map(|&(n, v)| (n, v.to_owned())).collect();
        assert_eq!(all(text), Ok(expected), "{text}");
    }

    #[test]
    fn parameters_are_parted_by_semicolons_with_blanks_around_them() {
        assert_eq!(parted("form-data; a=b").0, "form-data");
        assert_eq!(parted("form-data").0, "form-data");
        assert_eq!(parted("; a=b").0, "");
        gives("x", &[]);
        gives("x;a=b;c=d", &[("a", "b"), ("c", "d")]);
        gives("x \t; \ta=b\t ;c=d \t", &[("a", "b"), ("c", "d")]);
        // Those that are empty do nothing.
        gives("x;;; a=b;\t;", &[("a", "b")]);
        gives("x;", &[]);
        // The same name again is for the caller to judge.
        gives("x; a=b; A=c", &[("a", "b"), ("A", "c")]);
    }

    #[test]
    fn a_value_without_quotes_goes_up_to_a_blank_or_a_semicolon() {
        gives(
            "x; a=b=c/d:e\"f\\\"; g=",
            &[("a", "b=c/d:e\"f\\\""), ("g", "")],
        );
        gives("x; a=;b=é", &[("a", ""), ("b", "é")]);
    }

    #[test]
    fn between_quotes_only_an_escaped_quote_is_changed() {
        gives(r#"x; a="b; c=d" ;e="""#, &[("a", "b; c=d"), ("e", "")]);
        gives(r#"x; a="\"b\"%22\c""#, &[("a", r#""b"%22\c"#)]);
        gives(r#"x; a="C:\new\\b.txt""#, &[("a", r"C:\new\\b.txt")]);
        // Of two backslashes the first is one, and the second escapes.
        gives(r#"x; a="b\\"c""#, &[("a", r#"b\"c"#)]);
        gives("x; a=\"\tb \"", &[("a", "\tb ")]);
    }

    #[test]
    fn what_is_not_well_formed() {
        for text in [
            "x; a",
            "x; a; b=c",
            "x; a =b",
            "x; a= b",
            "x; a=\tb",
            "x; a= ; c=d",
            "x; a=\t",
            "x; =b",
            "x; a(=b",
            "x; é=b",
            "x a=b",
            "x; a=b c",
            "x; a=b c=d",
            r#"x; a="b"#,
            r#"x; a="b\""#,
            r#"x; a="C:\dir\""#,
            r#"x; a="b"c"#,
            r#"x; a="b""c""#,
            r#"x; a="b" "c""#,
            // White space that is no blank.
            "x;\u{a0}a=b",
            "x; a=\"b\"\u{a0}; c=d",
        ] {
            assert_eq!(all(text), Err(NotWellFormed), "{text}");
        }
    }
}
